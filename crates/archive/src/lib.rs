//! Readable comic archives. Entry names are identifiers and are never used as filesystem paths.

pub mod epub;
mod fingerprint;
mod names;
pub mod pdf;
mod rar;
mod rewrite;
pub mod sys;

use imagesize::ImageType;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use xxhash_rust::xxh3::Xxh3;
use zip::ZipReadOptions;
use zip::read::{Config, OwnedZipFileEntry, ZipFile};
use zip::result::ZipError;
use zip::unstable::read::ZipIterable;

pub use fingerprint::{
    FILE_FINGERPRINT_VERSION, FileFingerprint, FingerprintKind, fingerprint_file,
    fingerprint_reader, read_counters, reset_read_counters,
};
pub use names::NameEncoding;

pub const SUPPORTED_EXTENSIONS: &[&str] = &["cbz", "zip", "cbr", "rar"];
pub const MAX_PAGE_BYTES: u64 = 256 * 1024 * 1024;
pub const PAGE_HASH_VERSION: &str = "rr-v1";
const IMAGE_HEADER_LIMIT: u64 = 256 * 1024;
// Embedded color profiles alone can exceed half a megabyte.
const LARGE_IMAGE_HEADER_LIMIT: u64 = 4 * 1024 * 1024;
const XML_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Entry {
    pub index: usize,
    pub name: String,
    pub raw_name: Vec<u8>,
    pub size: u64,
    pub is_directory: bool,
}

pub struct Archive {
    file: BufReader<File>,
    entries: Vec<Entry>,
    central_entries: Vec<OwnedZipFileEntry>,
}

impl Archive {
    pub fn open(path: &Path, encoding: NameEncoding) -> Result<Self, ZipError> {
        Self::from_file(File::open(path)?, encoding)
    }

    pub fn from_file(file: File, encoding: NameEncoding) -> Result<Self, ZipError> {
        Self::read_index(file, encoding, None)
    }

    fn read_index(
        file: File,
        encoding: NameEncoding,
        limits: Option<InspectionLimits>,
    ) -> Result<Self, ZipError> {
        let mut zip = ZipIterable::try_new(BufReader::new(file.try_clone()?), Config::default())?;
        let mut entries = Vec::new();
        let mut central_entries = Vec::new();
        let iter = zip.files()?;
        let mut name_bytes = 0usize;
        let mut expanded_bytes = 0u64;
        while let Some(entry) = iter.next() {
            let entry = entry?;
            let reader = iter.reader_mut();
            reader.seek(SeekFrom::Start(entry.central_header_start()))?;
            let (name, raw_name) = names::read_name(reader, encoding)?;
            if let Some(limits) = limits {
                name_bytes = name_bytes.saturating_add(name.len() + raw_name.len());
                expanded_bytes = expanded_bytes.saturating_add(entry.size());
                if entries.len() >= limits.entries
                    || name_bytes > limits.name_bytes
                    || expanded_bytes > limits.expanded_bytes
                {
                    return Err(io::Error::new(
                        io::ErrorKind::FileTooLarge,
                        "archive exceeds inspection limits",
                    )
                    .into());
                }
            }
            entries.push(Entry {
                index: entries.len(),
                is_directory: entry.is_dir() || name.ends_with('/'),
                name,
                raw_name,
                size: entry.size(),
            });
            central_entries.push(entry.into());
        }
        // Both readers refer to the same opened file. Only the body reader is used below.
        Ok(Self {
            file: BufReader::new(file),
            entries,
            central_entries,
        })
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Stream a single entry by central-directory index. ZIP verifies CRC at EOF.
    pub fn read_entry(&mut self, index: usize) -> Result<ZipFile<'_, BufReader<File>>, ZipError> {
        self.central_entries
            .get(index)
            .ok_or(ZipError::FileNotFound)?
            .as_ref()
            .with_reader(&mut self.file, ZipReadOptions::default())
    }

    pub fn hash_entry(&mut self, index: usize) -> io::Result<String> {
        hash_reader(self.read_entry(index)?)
    }
}

/// Read-only access to comic archives. ZIP-specific rewrites use `Archive`.
pub struct MediaArchive(Container);

enum Container {
    Zip(Archive),
    Rar(rar::Archive),
}

enum EntryReader<'a> {
    Zip(ZipFile<'a, BufReader<File>>),
    Rar(&'a mut rar::Reader),
}

impl Read for EntryReader<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Zip(reader) => reader.read(output),
            Self::Rar(reader) => reader.read(output),
        }
    }
}

impl MediaArchive {
    pub fn open(path: &Path, encoding: NameEncoding) -> io::Result<Self> {
        Self::from_file(File::open(path)?, encoding)
    }

    pub fn from_file(mut file: File, encoding: NameEncoding) -> io::Result<Self> {
        let container = match rar::Version::detect(&mut file)? {
            Some(version) => Container::Rar(rar::Archive::open(file, version)?),
            None => Container::Zip(Archive::from_file(file, encoding)?),
        };
        Ok(Self(container))
    }

    pub fn entries(&self) -> &[Entry] {
        match &self.0 {
            Container::Zip(archive) => archive.entries(),
            Container::Rar(archive) => &archive.entries,
        }
    }

    pub fn read_entry(&mut self, index: usize) -> io::Result<impl Read + '_> {
        Ok(match &mut self.0 {
            Container::Zip(archive) => EntryReader::Zip(archive.read_entry(index)?),
            Container::Rar(archive) => EntryReader::Rar(archive.read_entry(index)?),
        })
    }

    pub fn hash_entry(&mut self, index: usize) -> io::Result<String> {
        hash_reader(self.read_entry(index)?)
    }

    /// Read an indexed page on the same descriptor that the caller verified.
    pub fn with_indexed_entry<T, E: From<io::Error>>(
        mut file: File,
        encoding: NameEncoding,
        index: usize,
        raw_name: &[u8],
        size: u64,
        consume: impl FnOnce(&mut dyn Read) -> Result<T, E>,
    ) -> Result<T, E> {
        if let Some(version) = rar::Version::detect(&mut file)? {
            if size > MAX_PAGE_BYTES {
                return Err(io::Error::from(io::ErrorKind::FileTooLarge).into());
            }
            // Stop at the selected header. For solid RAR, libarchive decodes
            // preceding entries to establish the dictionary and discards them.
            let mut reader = rar::Reader::open(file, version).map_err(io::Error::from)?;
            rar::find_entry(&mut reader, index, raw_name, size)?;
            return consume(&mut reader);
        }
        let mut archive = Archive::from_file(file, encoding).map_err(io::Error::from)?;
        archive
            .entries()
            .get(index)
            .filter(|e| !e.is_directory && e.raw_name == raw_name && e.size == size)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        consume(&mut archive.read_entry(index).map_err(io::Error::from)?)
    }

    pub fn read_page(&mut self, index: usize) -> io::Result<impl Read + '_> {
        if matches!(self.0, Container::Rar(_))
            && self
                .entries()
                .get(index)
                .is_some_and(|entry| entry.size > MAX_PAGE_BYTES)
        {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.read_entry(index)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Ready,
    Error,
    Unsupported,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "READY",
            Self::Error => "ERROR",
            Self::Unsupported => "UNSUPPORTED",
        }
    }
}

#[derive(Debug)]
pub struct Page {
    pub index: usize,
    pub name: String,
    pub raw_name: Vec<u8>,
    pub image: Image,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub size: u64,
    pub hash: Option<String>,
}

#[derive(Debug)]
pub struct Inspection {
    pub status: Status,
    pub comment: Option<String>,
    pub media_type: Option<&'static str>,
    pub pages: Vec<Page>,
    pub other_entries: Vec<Entry>,
    pub comic_info: Option<Vec<u8>>,
    pub epub: Option<epub::Analysis>,
}

impl Inspection {
    pub fn page_count(&self) -> usize {
        self.epub
            .as_ref()
            .map_or(self.pages.len(), |epub| epub.page_count)
    }

    fn failed(status: Status, comment: &'static str, media_type: Option<&'static str>) -> Self {
        Self {
            status,
            comment: Some(comment.into()),
            media_type,
            pages: Vec::new(),
            other_entries: Vec::new(),
            comic_info: None,
            epub: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct InspectOptions {
    pub encoding: NameEncoding,
    pub dimensions: bool,
    pub hash_pages: bool,
}

#[derive(Clone, Copy)]
pub struct InspectionLimits {
    pub entries: usize,
    pub name_bytes: usize,
    pub expanded_bytes: u64,
}

pub fn inspect(path: &Path, options: InspectOptions) -> io::Result<Inspection> {
    inspect_with_limits(path, options, None)
}

pub fn inspect_with_limits(
    path: &Path,
    options: InspectOptions,
    limits: Option<InspectionLimits>,
) -> io::Result<Inspection> {
    inspect_with_pdf(path, options, limits, &pdf::Pdfium::default())
}

pub fn inspect_with_pdf(
    path: &Path,
    options: InspectOptions,
    limits: Option<InspectionLimits>,
    pdfium: &pdf::Pdfium,
) -> io::Result<Inspection> {
    let mut file = File::open(path)?;
    if let Some(version) = rar::Version::detect(&mut file)? {
        return inspect_rar(file, version, options, limits);
    }
    let mut signature = [0; 5];
    if file.read_exact(&mut signature).is_ok() && &signature == b"%PDF-" {
        return Ok(inspect_pdf(path, options, limits, pdfium));
    }
    file.rewind()?;
    let epub_extension = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("epub"));
    let limits = if epub_extension {
        Some(epub::archive_limits(limits))
    } else {
        limits
    };
    let mut zip = match Archive::read_index(file, options.encoding, limits) {
        Ok(archive) => archive,
        Err(ZipError::Io(error)) if error.kind() != io::ErrorKind::UnexpectedEof => {
            return Err(error);
        }
        Err(error) => {
            let mut file = File::open(path)?;
            if file.metadata()?.len() == 0 {
                return Ok(Inspection::failed(Status::Error, "ERR_1000", None));
            }
            let mut prefix = [0; 4];
            let is_zip = file.read_exact(&mut prefix).is_ok()
                && matches!(&prefix, b"PK\x03\x04" | b"PK\x05\x06" | b"PK\x07\x08");
            let result = match (is_zip, error) {
                (true, ZipError::UnsupportedArchive(_)) => {
                    Inspection::failed(Status::Error, "ERR_1008", Some("application/zip"))
                }
                (true, _) => Inspection::failed(Status::Error, "ERR_1005", Some("application/zip")),
                (false, _) => Inspection::failed(Status::Unsupported, "ERR_1001", None),
            };
            return Ok(result);
        }
    };
    if epub::is_epub(&mut zip) {
        return Ok(epub::inspect(zip, options));
    }
    if epub_extension {
        return Ok(Inspection::failed(
            Status::Error,
            "ERR_1032",
            Some("application/zip"),
        ));
    }
    if zip.central_entries.iter().any(|entry| entry.encrypted()) {
        return Ok(Inspection::failed(
            Status::Error,
            "ERR_1008",
            Some("application/zip"),
        ));
    }
    let mut archive = MediaArchive(Container::Zip(zip));
    let mut found = Findings::default();
    for index in 0..archive.entries().len() {
        let entry = archive.entries()[index].clone();
        if !entry.is_directory {
            let content = archive
                .read_entry(index)
                .and_then(|reader| inspect_entry(reader, &entry, options.dimensions, true));
            found.record(entry, content);
        }
    }
    let mut result = found.finish("application/zip");
    if options.hash_pages {
        let len = result.pages.len();
        for (position, page) in result.pages.iter_mut().enumerate() {
            if hash_position(position, len) {
                page.hash = Some(archive.hash_entry(page.index)?);
            }
        }
    }
    Ok(result)
}

fn inspect_pdf(
    path: &Path,
    options: InspectOptions,
    limits: Option<InspectionLimits>,
    pdfium: &pdf::Pdfium,
) -> Inspection {
    let pages = match pdfium.inspect(
        path,
        options.dimensions,
        options.hash_pages,
        limits.map(|limits| limits.entries),
    ) {
        Ok(pages) => pages,
        Err(pdf::Error::Unavailable) => {
            return Inspection::failed(Status::Unsupported, "ERR_1001", Some(pdf::MIME));
        }
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "could not analyze PDF");
            return Inspection::failed(Status::Error, "ERR_1005", None);
        }
    };
    Inspection {
        status: Status::Ready,
        comment: None,
        media_type: Some(pdf::MIME),
        pages: pages
            .into_iter()
            .enumerate()
            .map(|(index, page)| Page {
                index,
                name: (index + 1).to_string(),
                raw_name: Vec::new(),
                image: Image { media_type: "" },
                width: page.width,
                height: page.height,
                size: 0,
                hash: page.hash,
            })
            .collect(),
        other_entries: Vec::new(),
        comic_info: None,
        epub: None,
    }
}

fn inspect_rar(
    file: File,
    version: rar::Version,
    options: InspectOptions,
    limits: Option<InspectionLimits>,
) -> io::Result<Inspection> {
    let media_type = version.media_type();
    match inspect_rar_entries(file, version, options, limits) {
        Ok(result) => Ok(result),
        Err(error) => {
            let (status, comment) = match &error {
                rar::Error::Unavailable(_) => (Status::Unsupported, "ERR_1001"),
                rar::Error::Encrypted => (Status::Unsupported, "ERR_1002"),
                rar::Error::MultiVolume => (Status::Unsupported, "ERR_1004"),
                rar::Error::Decode(message)
                    if message == "RAR solid archive support unavailable" =>
                {
                    (Status::Unsupported, "ERR_1001")
                }
                rar::Error::Io(error) if error.kind() == io::ErrorKind::FileTooLarge => {
                    return Err(io::Error::new(error.kind(), error.to_string()));
                }
                _ => (Status::Error, "ERR_1008"),
            };
            tracing::warn!(%error, media_type, "could not analyze RAR");
            Ok(Inspection::failed(status, comment, Some(media_type)))
        }
    }
}

fn inspect_rar_entries(
    mut file: File,
    version: rar::Version,
    options: InspectOptions,
    limits: Option<InspectionLimits>,
) -> Result<Inspection, rar::Error> {
    let mut found = Findings::default();
    let mut budget = rar::Budget::default();
    if matches!(version, rar::Version::Five) {
        rar::preflight(&mut file, version)?;
    }
    let mut reader = rar::Reader::open(file.try_clone()?, version)?;
    while let Some(entry) = reader.next()? {
        budget.check(&entry, limits)?;
        if !entry.is_directory {
            let content = inspect_entry(&mut reader, &entry, options.dimensions, false);
            found.record(entry, content);
        }
    }
    drop(reader);
    let mut result = found.finish(version.media_type());
    if options.hash_pages && !result.pages.is_empty() {
        let len = result.pages.len();
        let mut to_hash: Vec<_> = result
            .pages
            .iter_mut()
            .enumerate()
            .filter(|(position, _)| hash_position(*position, len))
            .map(|(_, page)| page)
            .collect();
        to_hash.sort_unstable_by_key(|page| page.index);
        let mut reader = rar::Reader::open(file, version)?;
        for page in to_hash {
            rar::find_entry(&mut reader, page.index, &page.raw_name, page.size)?;
            let mut content = (&mut reader).take(page.size.saturating_add(1));
            let hash = hash_reader(&mut content)?;
            if content.limit() != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "incorrect RAR entry length",
                )
                .into());
            }
            page.hash = Some(hash);
        }
    }
    Ok(result)
}

fn hash_position(position: usize, len: usize) -> bool {
    position < 3 || len - position <= 3
}

#[derive(Default)]
struct Findings {
    pages: Vec<Page>,
    other_entries: Vec<Entry>,
    comic_info: Option<Vec<u8>>,
    errors: Vec<String>,
}

impl Findings {
    fn record(&mut self, entry: Entry, content: io::Result<Contents>) {
        match content {
            Ok(Contents::Image(image, width, height)) => self.pages.push(Page {
                index: entry.index,
                name: entry.name,
                raw_name: entry.raw_name,
                image,
                width,
                height,
                size: entry.size,
                hash: None,
            }),
            Ok(Contents::ComicInfo(xml)) => {
                self.comic_info.get_or_insert(xml);
                self.other_entries.push(entry);
            }
            Ok(Contents::Other) => self.other_entries.push(entry),
            Err(_) => {
                self.errors.push(entry.name.clone());
                self.other_entries.push(entry);
            }
        }
    }

    fn finish(mut self, media_type: &'static str) -> Inspection {
        self.pages
            .sort_by(|a, b| komga_core::natural::compare(&a.name, &b.name));
        let (status, comment) = if self.pages.is_empty() {
            (Status::Error, Some("ERR_1006".to_owned()))
        } else if self.errors.is_empty() {
            (Status::Ready, None)
        } else {
            (
                Status::Ready,
                Some(format!("ERR_1007 [{}]", self.errors.join(", "))),
            )
        };
        Inspection {
            status,
            comment,
            media_type: Some(media_type),
            pages: self.pages,
            other_entries: self.other_entries,
            comic_info: self.comic_info,
            epub: None,
        }
    }
}

enum Contents {
    Image(Image, Option<u32>, Option<u32>),
    ComicInfo(Vec<u8>),
    Other,
}

fn inspect_entry(
    mut reader: impl Read,
    entry: &Entry,
    dimensions: bool,
    drain: bool,
) -> io::Result<Contents> {
    // Exceeding the declared size is an error. Reading through EOF lets zip check the CRC.
    let mut bounded = (&mut reader).take(entry.size.saturating_add(1));
    let mut header = Vec::with_capacity(64);
    (&mut bounded).take(64).read_to_end(&mut header)?;
    let content = if let Some(image) = image_type(&header) {
        let (width, height) = if dimensions {
            read_dimensions(&mut bounded, &mut header)?
        } else {
            (None, None)
        };
        Contents::Image(image, width, height)
    } else if entry.name == "ComicInfo.xml" && entry.size <= XML_LIMIT {
        bounded.read_to_end(&mut header)?;
        let size = header.len() as u64;
        if size != entry.size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incorrect entry length",
            ));
        }
        return Ok(Contents::ComicInfo(header));
    } else {
        Contents::Other
    };
    if !drain {
        return Ok(content);
    }
    let size = header.len() as u64 + io::copy(&mut bounded, &mut io::sink())?;
    if size != entry.size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incorrect entry length",
        ));
    }
    Ok(content)
}

#[derive(Clone, Copy, Debug)]
pub struct Image {
    pub media_type: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct ImageHeader {
    pub image: Image,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

pub fn probe_image(path: &Path) -> io::Result<Option<ImageHeader>> {
    probe_image_reader(File::open(path)?)
}

pub fn probe_image_reader(mut reader: impl Read) -> io::Result<Option<ImageHeader>> {
    let mut header = Vec::new();
    let (width, height) = read_dimensions(&mut reader, &mut header)?;
    Ok(image_type(&header).map(|image| ImageHeader {
        image,
        width,
        height,
    }))
}

fn read_dimensions(
    reader: &mut impl Read,
    header: &mut Vec<u8>,
) -> io::Result<(Option<u32>, Option<u32>)> {
    for limit in [IMAGE_HEADER_LIMIT, LARGE_IMAGE_HEADER_LIMIT] {
        let rest = limit.saturating_sub(header.len() as u64);
        reader.by_ref().take(rest).read_to_end(header)?;
        if let Ok(dimensions) = imagesize::blob_size(header) {
            return Ok((
                u32::try_from(dimensions.width).ok(),
                u32::try_from(dimensions.height).ok(),
            ));
        }
        // Only a JPEG carries that much metadata before its dimensions.
        if (header.len() as u64) < limit || !header.starts_with(&[0xff, 0xd8]) {
            break;
        }
    }
    Ok((None, None))
}

fn image_type(header: &[u8]) -> Option<Image> {
    let media_type = match imagesize::image_type(header).ok()? {
        ImageType::Bmp => "image/bmp",
        ImageType::Gif => "image/gif",
        ImageType::Heif(imagesize::Compression::Av1) => "image/avif",
        ImageType::Heif(_) => "image/heif",
        ImageType::Ico => "image/vnd.microsoft.icon",
        ImageType::Jpeg => "image/jpeg",
        ImageType::Jxl => "image/jxl",
        ImageType::Png => "image/png",
        ImageType::Pnm => "image/x-portable-anymap",
        ImageType::Psd => "image/vnd.adobe.photoshop",
        ImageType::Qoi => "image/qoi",
        ImageType::Tiff => "image/tiff",
        ImageType::Webp => "image/webp",
        _ => return None,
    };
    Some(Image { media_type })
}

pub fn hash_file(path: &Path) -> io::Result<String> {
    let (digest, bytes) = hash_reader_counted(File::open(path)?)?;
    fingerprint::record_full_hash_bytes(bytes);
    Ok(digest)
}

fn hash_reader(reader: impl Read) -> io::Result<String> {
    hash_reader_counted(reader).map(|(digest, _)| digest)
}

fn hash_reader_counted(mut reader: impl Read) -> io::Result<(String, u64)> {
    let mut hash = Xxh3::new();
    let mut buffer = [0; 64 * 1024];
    let mut bytes = 0_u64;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok((format!("{:032x}", hash.digest128()), bytes)),
            Ok(count) => {
                bytes += count as u64;
                hash.update(&buffer[..count]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}
