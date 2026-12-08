use crate::{Format, ImageError};
use chrono::{DateTime, Utc};
use komga_archive::{MediaArchive, NameEncoding, pdf::Pdfium};
use sha2::{Digest, Sha256};
use std::fs::{File, Metadata};
use std::io::Read;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileStamp {
    pub size: u64,
    pub modified_ms: i64,
}

impl FileStamp {
    pub fn observed(metadata: &Metadata) -> Result<Self, ImageError> {
        if !metadata.is_file() {
            return Err(ImageError::Changed);
        }
        let modified = metadata.modified()?;
        let updated = metadata
            .created()
            .map_or(modified, |created| created.max(modified));
        Ok(Self {
            size: metadata.len(),
            modified_ms: DateTime::<Utc>::from(updated).timestamp_millis(),
        })
    }

    fn verify(self, metadata: &Metadata) -> Result<(), ImageError> {
        if self == Self::observed(metadata)? {
            Ok(())
        } else {
            Err(ImageError::Changed)
        }
    }
}

#[derive(Clone, Debug)]
pub enum PageLocator {
    Indexed { index: usize, raw_name: Vec<u8> },
    LegacyName(String),
    EpubResource(String),
    Pdf { number: u32 },
}

#[derive(Clone, Debug)]
pub struct ArchivePage {
    pub book_id: String,
    pub fingerprint: String,
    pub locator: PageLocator,
    pub size: u64,
    pub encoding: NameEncoding,
    pub revision: i64,
}

#[derive(Clone, Debug)]
pub struct ImageSource {
    path: PathBuf,
    stamp: FileStamp,
    page: Option<ArchivePage>,
    content_type: String,
    cover_revision: Option<String>,
}

impl ImageSource {
    pub fn cbz(path: PathBuf, stamp: FileStamp, page: ArchivePage, content_type: String) -> Self {
        Self {
            path,
            stamp,
            page: Some(page),
            content_type,
            cover_revision: None,
        }
    }

    pub fn sidecar(path: PathBuf, stamp: FileStamp, content_type: String) -> Self {
        Self {
            path,
            stamp,
            page: None,
            content_type,
            cover_revision: None,
        }
    }

    pub fn archive_revision(&self) -> Option<i64> {
        self.page.as_ref().map(|page| page.revision)
    }

    pub fn with_cover_revision(mut self, revision: Option<String>) -> Self {
        self.cover_revision = revision;
        self
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    pub fn is_pdf(&self) -> bool {
        self.page
            .as_ref()
            .is_some_and(|page| matches!(page.locator, PageLocator::Pdf { .. }))
    }

    pub fn is_epub_resource(&self) -> bool {
        self.page
            .as_ref()
            .is_some_and(|page| matches!(page.locator, PageLocator::EpubResource(_)))
    }

    pub(crate) fn open_pdf(&self, pdfium: &Pdfium, export: bool) -> Result<File, ImageError> {
        let Some(PageLocator::Pdf { number }) = self.page.as_ref().map(|page| &page.locator) else {
            return Err(ImageError::Changed);
        };
        self.stamp.verify(&std::fs::symlink_metadata(&self.path)?)?;
        let file = if export {
            pdfium.export_page(&self.path, *number)
        } else {
            pdfium.render(&self.path, *number)
        }?;
        self.stamp.verify(&std::fs::symlink_metadata(&self.path)?)?;
        Ok(file)
    }

    pub fn size(&self) -> u64 {
        self.page.as_ref().map_or(self.stamp.size, |page| page.size)
    }

    pub async fn verify(&self) -> Result<(), ImageError> {
        self.stamp
            .verify(&tokio::fs::symlink_metadata(&self.path).await?)
    }

    pub fn key(&self, width: Option<u32>) -> String {
        self.key_as(width, Format::Jpeg)
    }

    pub fn key_as(&self, width: Option<u32>, format: Format) -> String {
        let mut digest = Sha256::new();
        match format {
            Format::Jpeg => digest.update(b"komga-rs-cbz-image-v1"),
            Format::Png => digest.update(b"komga-rs-cbz-image-png-v1"),
        }
        let path = self.path.as_os_str().as_encoded_bytes();
        digest.update((path.len() as u64).to_le_bytes());
        digest.update(path);
        digest.update(self.stamp.size.to_le_bytes());
        digest.update(self.stamp.modified_ms.to_le_bytes());
        digest.update(width.unwrap_or_default().to_le_bytes());
        digest.update([u8::from(self.page.is_some())]);
        if let Some(page) = &self.page {
            digest.update((page.book_id.len() as u64).to_le_bytes());
            digest.update(&page.book_id);
            digest.update((page.fingerprint.len() as u64).to_le_bytes());
            digest.update(&page.fingerprint);
            digest.update(page.revision.to_le_bytes());
            digest.update(page.size.to_le_bytes());
            match &page.locator {
                PageLocator::Indexed { index, raw_name } => {
                    digest.update([0]);
                    digest.update((*index as u64).to_le_bytes());
                    digest.update(raw_name);
                }
                PageLocator::LegacyName(name) => {
                    digest.update([1]);
                    digest.update(name.as_bytes());
                }
                PageLocator::EpubResource(name) => {
                    digest.update([3]);
                    digest.update(name.as_bytes());
                }
                PageLocator::Pdf { number } => {
                    digest.update(b"\x02pdfium-jpeg-v1");
                    digest.update(number.to_le_bytes());
                }
            }
        }
        if let Some(revision) = &self.cover_revision {
            digest.update(b"cover-revision");
            digest.update(revision.as_bytes());
        }
        hex::encode(digest.finalize())
    }

    pub(crate) fn read<T>(
        &self,
        consume: impl FnOnce(&mut dyn Read) -> Result<T, ImageError>,
    ) -> Result<T, ImageError> {
        let mut file = File::open(&self.path)?;
        self.stamp.verify(&file.metadata()?)?;
        if let Some(page) = &self.page {
            let name = match &page.locator {
                PageLocator::Indexed { index, raw_name } => {
                    return MediaArchive::with_indexed_entry(
                        file,
                        page.encoding,
                        *index,
                        raw_name,
                        page.size,
                        consume,
                    );
                }
                PageLocator::LegacyName(name) => name,
                PageLocator::EpubResource(name) => {
                    return komga_archive::epub::with_resource(
                        file,
                        page.encoding,
                        name,
                        page.size,
                        consume,
                    );
                }
                PageLocator::Pdf { .. } => return Err(ImageError::Changed),
            };
            let mut archive = MediaArchive::from_file(file, page.encoding)?;
            let mut matching = archive.entries().iter().filter(|entry| {
                !entry.is_directory && entry.name == *name && entry.size == page.size
            });
            let entry = matching.next().ok_or(ImageError::Changed)?;
            if matching.next().is_some() {
                return Err(ImageError::Changed);
            }
            let mut content = archive.read_page(entry.index)?;
            consume(&mut content)
        } else {
            consume(&mut file)
        }
    }
}
