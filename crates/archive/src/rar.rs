//! Runtime bindings for libarchive's single-volume RAR readers.

use super::{Entry, InspectionLimits};
use libloading::Library;
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
    os::fd::AsRawFd,
    ptr::NonNull,
    sync::OnceLock,
};

pub(crate) const RAR4: &[u8] = b"Rar!\x1a\x07\x00";
pub(crate) const RAR5: &[u8] = b"Rar!\x1a\x07\x01\x00";

#[derive(Clone, Copy)]
pub(crate) enum Version {
    Four,
    Five,
}

impl Version {
    pub(crate) fn detect(file: &mut File) -> io::Result<Option<Self>> {
        let mut prefix = [0; 8];
        let count = (&mut *file).take(8).read(&mut prefix)?;
        file.rewind()?;
        Ok(if prefix[..count].starts_with(RAR5) {
            Some(Self::Five)
        } else if prefix[..count].starts_with(RAR4) {
            Some(Self::Four)
        } else {
            None
        })
    }

    pub(crate) fn media_type(self) -> &'static str {
        match self {
            Self::Four => "application/x-rar-compressed; version=4",
            Self::Five => "application/x-rar-compressed; version=5",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("libarchive unavailable: {0}")]
    Unavailable(String),
    #[error("encrypted RAR archive")]
    Encrypted,
    #[error("multi-volume RAR archive")]
    MultiVolume,
    #[error("{0}")]
    Decode(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl From<Error> for io::Error {
    fn from(error: Error) -> Self {
        match error {
            Error::Io(error) => error,
            _ => Self::new(io::ErrorKind::InvalidData, error),
        }
    }
}

type Handle = *mut c_void;
type StatusFn = unsafe extern "C" fn(Handle) -> c_int;

struct Api {
    _library: Library,
    new: unsafe extern "C" fn() -> Handle,
    free: StatusFn,
    enable_rar: StatusFn,
    enable_rar5: StatusFn,
    open_fd: unsafe extern "C" fn(Handle, c_int, usize) -> c_int,
    next: unsafe extern "C" fn(Handle, *mut Handle) -> c_int,
    data: unsafe extern "C" fn(Handle, *mut c_void, usize) -> isize,
    encrypted: StatusFn,
    file_type: unsafe extern "C" fn(Handle) -> libc::mode_t,
    name_utf8: unsafe extern "C" fn(Handle) -> *const c_char,
    name: unsafe extern "C" fn(Handle) -> *const c_char,
    size: unsafe extern "C" fn(Handle) -> i64,
    error: unsafe extern "C" fn(Handle) -> *const c_char,
}

impl Api {
    fn get() -> Result<&'static Self, Error> {
        static API: OnceLock<Result<Api, String>> = OnceLock::new();
        API.get_or_init(Self::load)
            .as_ref()
            .map_err(|error| Error::Unavailable(error.clone()))
    }

    fn load() -> Result<Self, String> {
        let candidates = if let Some(path) = std::env::var_os("KOMGA_RS_LIBARCHIVE_LIBRARY") {
            vec![path]
        } else if cfg!(target_os = "macos") {
            [
                "/opt/homebrew/opt/libarchive/lib/libarchive.13.dylib",
                "/usr/local/opt/libarchive/lib/libarchive.13.dylib",
                "libarchive.13.dylib",
            ]
            .map(Into::into)
            .to_vec()
        } else {
            vec!["libarchive.so.13".into()]
        };
        let mut last_error = String::new();
        for path in candidates {
            // SAFETY: libarchive exposes the stable C ABI of the SONAME above.
            let result =
                unsafe { Library::new(&path) }.and_then(|library| unsafe { Self::bind(library) });
            match result {
                Ok(api) => return Ok(api),
                Err(error) => last_error = error.to_string(),
            }
        }
        tracing::warn!(error = %last_error, "RAR support unavailable");
        Err(last_error)
    }

    unsafe fn bind(library: Library) -> Result<Self, libloading::Error> {
        // SAFETY: signatures match archive.h and archive_entry.h. The library
        // is retained for the lifetime of all copied function pointers.
        unsafe {
            Ok(Self {
                new: *library.get(b"archive_read_new")?,
                free: *library.get(b"archive_read_free")?,
                enable_rar: *library.get(b"archive_read_support_format_rar")?,
                enable_rar5: *library.get(b"archive_read_support_format_rar5")?,
                open_fd: *library.get(b"archive_read_open_fd")?,
                next: *library.get(b"archive_read_next_header")?,
                data: *library.get(b"archive_read_data")?,
                encrypted: *library.get(b"archive_read_has_encrypted_entries")?,
                file_type: *library.get(b"archive_entry_filetype")?,
                name_utf8: *library.get(b"archive_entry_pathname_utf8")?,
                name: *library.get(b"archive_entry_pathname")?,
                size: *library.get(b"archive_entry_size")?,
                error: *library.get(b"archive_error_string")?,
                _library: library,
            })
        }
    }
}

const ARCHIVE_OK: c_int = 0;
const ARCHIVE_EOF: c_int = 1;
const ARCHIVE_WARN: c_int = -20;
const AE_IFREG: libc::mode_t = libc::S_IFREG;

pub(crate) struct Reader {
    api: &'static Api,
    handle: NonNull<c_void>,
    // archive_read_open_fd borrows the descriptor until archive_read_free.
    _file: File,
    next_index: usize,
}

impl Reader {
    pub(crate) fn open(mut file: File, version: Version) -> Result<Self, Error> {
        let api = Api::get()?;
        check_volume(&mut file, version)?;
        file.rewind()?;
        let fd = file.as_raw_fd();
        // SAFETY: free the initialized handle in Drop, including on failure.
        unsafe {
            let handle = NonNull::new((api.new)())
                .ok_or_else(|| Error::Decode("could not allocate archive reader".into()))?;
            let reader = Self {
                api,
                handle,
                _file: file,
                next_index: 0,
            };
            let enable = match version {
                Version::Four => api.enable_rar,
                Version::Five => api.enable_rar5,
            };
            reader.check(enable(handle.as_ptr()))?;
            reader.check((api.open_fd)(handle.as_ptr(), fd, 64 * 1024))?;
            Ok(reader)
        }
    }

    fn check(&self, status: c_int) -> Result<(), Error> {
        // SAFETY: the handle is live and error text is copied before another call.
        unsafe {
            if (self.api.encrypted)(self.handle.as_ptr()) > 0 {
                return Err(Error::Encrypted);
            }
            if status == ARCHIVE_OK || status == ARCHIVE_EOF {
                return Ok(());
            }
            let message = optional_string((self.api.error)(self.handle.as_ptr())).map_or_else(
                || "libarchive could not read RAR".into(),
                |s| s.to_string_lossy().into_owned(),
            );
            Err(Error::Decode(message))
        }
    }

    pub(crate) fn next(&mut self) -> Result<Option<Entry>, Error> {
        // SAFETY: the entry is owned by the reader. Copy the name and fields
        // before advancing to another header.
        unsafe {
            let mut entry = std::ptr::null_mut();
            let status = (self.api.next)(self.handle.as_ptr(), &mut entry);
            if status != ARCHIVE_WARN || entry.is_null() {
                self.check(status)?;
            } else if (self.api.encrypted)(self.handle.as_ptr()) > 0 {
                return Err(Error::Encrypted);
            }
            if status == ARCHIVE_EOF {
                return Ok(None);
            }
            if entry.is_null() {
                return Err(Error::Decode("RAR entry header is missing".into()));
            }
            let name = optional_string((self.api.name_utf8)(entry))
                .or_else(|| optional_string((self.api.name)(entry)))
                .ok_or_else(|| Error::Decode("RAR entry has no pathname".into()))?;
            let entry = Entry {
                index: self.next_index,
                name: name.to_string_lossy().into_owned(),
                raw_name: name.to_bytes().to_vec(),
                size: u64::try_from((self.api.size)(entry))
                    .map_err(|_| Error::Decode("invalid RAR entry size".into()))?,
                is_directory: (self.api.file_type)(entry) != AE_IFREG,
            };
            self.next_index += 1;
            Ok(Some(entry))
        }
    }
}

unsafe fn optional_string<'a>(pointer: *const c_char) -> Option<&'a CStr> {
    // SAFETY: the callers hold a live handle and use the value before any
    // operation that invalidates the C string.
    (!pointer.is_null()).then(|| unsafe { CStr::from_ptr(pointer) })
}

impl Read for Reader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the buffer and handle are valid for this synchronous call.
        let size = unsafe {
            (self.api.data)(
                self.handle.as_ptr(),
                output.as_mut_ptr().cast(),
                output.len(),
            )
        };
        match usize::try_from(size) {
            Ok(size) => Ok(size),
            Err(_) => {
                self.check(size as c_int)?;
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RAR read failed",
                ))
            }
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: this is the sole owner, and the descriptor is still live.
        unsafe { (self.api.free)(self.handle.as_ptr()) };
    }
}

/// libarchive can try to continue a split archive. Reject at the main header
/// while we still know that only one volume is present.
pub(crate) fn preflight(file: &mut File, version: Version) -> Result<(), Error> {
    Api::get()?;
    check_volume(file, version)?;
    if matches!(version, Version::Five) {
        check_rar5_encryption(file)?;
    }
    Ok(())
}

fn check_volume(file: &mut File, version: Version) -> Result<(), Error> {
    let mut bytes = [0; 7];
    file.rewind()?;
    match version {
        Version::Four => {
            file.read_exact(&mut bytes)?;
            file.read_exact(&mut bytes)?;
            if bytes[2] != 0x73 {
                return Err(Error::Decode("invalid RAR4 main header".into()));
            }
            let flags = u16::from_le_bytes([bytes[3], bytes[4]]);
            if flags & 0x80 != 0 {
                return Err(Error::Encrypted);
            }
            if flags & 1 != 0 {
                return Err(Error::MultiVolume);
            }
        }
        Version::Five => {
            file.seek(std::io::SeekFrom::Start(12))?;
            let mut prefix = file.take(3);
            let size = read_vint(&mut prefix)?;
            let mut header = prefix.into_inner().take(size);
            let kind = read_vint(&mut header)?;
            if kind == 4 {
                return Err(Error::Encrypted);
            }
            if kind != 1 {
                return Err(Error::Decode("invalid RAR5 main header".into()));
            }
            let flags = read_vint(&mut header)?;
            if flags & 1 != 0 {
                read_vint(&mut header)?; // Extra area size
            }
            if flags & 2 != 0 {
                read_vint(&mut header)?; // Data area size
            }
            if read_vint(&mut header)? & 1 != 0 {
                return Err(Error::MultiVolume);
            }
        }
    }
    Ok(())
}

/// Debian's libarchive 3.6 reports RAR5 encryption as unknown. The
/// per-file encryption extra record is readable without touching file data.
fn check_rar5_encryption(file: &mut File) -> Result<(), Error> {
    let length = file.metadata()?.len();
    let mut input = BufReader::new(file);
    let mut start = RAR5.len() as u64;
    while start < length {
        input.seek(SeekFrom::Start(start + 4))?; // Skip the header CRC.
        let size = read_vint(&mut (&mut input).take(3))?;
        let body = input.stream_position()?;
        let end = body
            .checked_add(size)
            .filter(|end| *end <= length)
            .ok_or_else(|| Error::Decode("truncated RAR5 header".into()))?;
        let mut fields = (&mut input).take(size);
        let kind = read_vint(&mut fields)?;
        let flags = read_vint(&mut fields)?;
        let extra = if flags & 1 != 0 {
            read_vint(&mut fields)?
        } else {
            0
        };
        let data = if flags & 2 != 0 {
            read_vint(&mut fields)?
        } else {
            0
        };
        let consumed = size - fields.limit();
        if kind == 4 {
            return Err(Error::Encrypted);
        }
        if kind == 5 {
            break;
        }
        if matches!(kind, 2 | 3) && extra != 0 {
            if extra > size - consumed {
                return Err(Error::Decode("invalid RAR5 extra area size".into()));
            }
            input.seek(SeekFrom::Start(end - extra))?;
            let mut records = (&mut input).take(extra);
            while records.limit() > 0 {
                let size = read_vint(&mut records)?;
                if size == 0 || size > records.limit() {
                    return Err(Error::Decode("invalid RAR5 extra record size".into()));
                }
                let remaining = records.limit() - size;
                if read_vint(&mut (&mut records).take(size))? == 1 {
                    return Err(Error::Encrypted);
                }
                let tail = records.limit() - remaining;
                records.get_mut().seek_relative(tail as i64)?;
                records.set_limit(remaining);
            }
        }
        start = end
            .checked_add(data)
            .filter(|next| *next <= length)
            .ok_or_else(|| Error::Decode("truncated RAR5 data".into()))?;
    }
    Ok(())
}

fn read_vint(reader: &mut impl Read) -> io::Result<u64> {
    let mut value = 0;
    for shift in (0..=63).step_by(7) {
        let mut byte = [0];
        reader.read_exact(&mut byte)?;
        if shift == 63 && byte[0] > 1 {
            break;
        }
        value |= u64::from(byte[0] & 127) << shift;
        if byte[0] & 128 == 0 {
            return Ok(value);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid RAR variable integer",
    ))
}

pub(crate) struct Archive {
    file: File,
    version: Version,
    pub(crate) entries: Vec<Entry>,
    cursor: Option<Reader>,
}

impl Archive {
    pub(crate) fn open(mut file: File, version: Version) -> Result<Self, Error> {
        preflight(&mut file, version)?;
        let mut cursor = Reader::open(file.try_clone()?, version)?;
        let mut entries = Vec::new();
        while let Some(entry) = cursor.next()? {
            entries.push(entry);
        }
        Ok(Self {
            file,
            version,
            entries,
            cursor: None,
        })
    }

    pub(crate) fn read_entry(&mut self, index: usize) -> io::Result<&mut Reader> {
        let expected = self.entries.get(index).ok_or(io::ErrorKind::NotFound)?;
        if self
            .cursor
            .as_ref()
            .is_none_or(|cursor| cursor.next_index > index)
        {
            self.cursor = None;
            self.cursor = Some(Reader::open(self.file.try_clone()?, self.version)?);
        }
        find_entry(
            self.cursor.as_mut().unwrap(),
            expected.index,
            &expected.raw_name,
            expected.size,
        )?;
        Ok(self.cursor.as_mut().unwrap())
    }
}

pub(crate) fn find_entry(
    reader: &mut Reader,
    index: usize,
    name: &[u8],
    size: u64,
) -> io::Result<()> {
    while let Some(entry) = reader.next()? {
        if entry.index == index {
            return if entry.raw_name == name && entry.size == size && !entry.is_directory {
                Ok(())
            } else {
                Err(io::ErrorKind::NotFound.into())
            };
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

#[derive(Default)]
pub(crate) struct Budget {
    names: usize,
    bytes: u64,
}

impl Budget {
    pub(crate) fn check(
        &mut self,
        entry: &Entry,
        limits: Option<InspectionLimits>,
    ) -> io::Result<()> {
        if let Some(limits) = limits {
            self.names = self
                .names
                .saturating_add(entry.name.len() + entry.raw_name.len());
            self.bytes = self.bytes.saturating_add(entry.size);
            if entry.index >= limits.entries
                || self.names > limits.name_bytes
                || self.bytes > limits.expanded_bytes
            {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "archive exceeds inspection limits",
                ));
            }
        }
        Ok(())
    }
}
