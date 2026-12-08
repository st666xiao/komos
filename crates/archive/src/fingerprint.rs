use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use xxhash_rust::xxh3::Xxh3;

pub const FILE_FINGERPRINT_VERSION: &str = "fp-v1";
const SAMPLE_CHUNK: u64 = 16 * 1024;
const SAMPLE_THRESHOLD: u64 = 48 * 1024;
const EOCD_LEN: u64 = 22;
const EOCD_SEARCH_TAIL: u64 = EOCD_LEN + 65_535;
const ZIP64_LOCATOR_LEN: u64 = 20;
const ZIP64_EOCD_MIN_LEN: u64 = 56;
const MAX_ZIP_TAIL_READ: u64 = 64 * 1024 * 1024;

static FINGERPRINT_BYTES_READ: AtomicU64 = AtomicU64::new(0);
static FULL_HASH_BYTES_READ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FingerprintKind {
    ZipCentralDirectory,
    Sampled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileFingerprint {
    pub digest: String,
    pub version: &'static str,
    pub kind: FingerprintKind,
    pub bytes_read: u64,
}

pub fn reset_read_counters() {
    FINGERPRINT_BYTES_READ.store(0, Ordering::Relaxed);
    FULL_HASH_BYTES_READ.store(0, Ordering::Relaxed);
}

pub fn read_counters() -> (u64, u64) {
    (
        FINGERPRINT_BYTES_READ.load(Ordering::Relaxed),
        FULL_HASH_BYTES_READ.load(Ordering::Relaxed),
    )
}

pub(crate) fn record_full_hash_bytes(bytes: u64) {
    FULL_HASH_BYTES_READ.fetch_add(bytes, Ordering::Relaxed);
}

pub fn fingerprint_file(path: &Path) -> io::Result<FileFingerprint> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let result = fingerprint_reader(&mut file, size)?;
    FINGERPRINT_BYTES_READ.fetch_add(result.bytes_read, Ordering::Relaxed);
    Ok(result)
}

struct ByteTracker<R> {
    inner: R,
    bytes_read: u64,
}

impl<R: Read> Read for ByteTracker<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buf)?;
        self.bytes_read += count as u64;
        Ok(count)
    }
}

impl<R: Seek> Seek for ByteTracker<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

pub fn fingerprint_reader<R: Read + Seek>(reader: R, size: u64) -> io::Result<FileFingerprint> {
    let mut tracked = ByteTracker {
        inner: reader,
        bytes_read: 0,
    };
    if size >= EOCD_LEN
        && has_zip_prefix(&mut tracked)?
        && let Some(digest) = try_zip_fingerprint(&mut tracked, size)?
    {
        return Ok(FileFingerprint {
            digest,
            version: FILE_FINGERPRINT_VERSION,
            kind: FingerprintKind::ZipCentralDirectory,
            bytes_read: tracked.bytes_read,
        });
    }
    let digest = sample_fingerprint(&mut tracked, size)?;
    Ok(FileFingerprint {
        digest,
        version: FILE_FINGERPRINT_VERSION,
        kind: FingerprintKind::Sampled,
        bytes_read: tracked.bytes_read,
    })
}

fn has_zip_prefix<R: Read + Seek>(reader: &mut R) -> io::Result<bool> {
    reader.seek(SeekFrom::Start(0))?;
    let mut prefix = [0_u8; 4];
    match read_exact_or_eof(reader, &mut prefix)? {
        true => Ok(matches!(
            &prefix,
            b"PK\x03\x04" | b"PK\x05\x06" | b"PK\x07\x08"
        )),
        false => Ok(false),
    }
}

fn try_zip_fingerprint<R: Read + Seek>(reader: &mut R, size: u64) -> io::Result<Option<String>> {
    let Some((eocd_offset, eocd)) = locate_eocd(reader, size)? else {
        return Ok(None);
    };
    let disk_num = u16::from_le_bytes([eocd[4], eocd[5]]);
    let cd_start_disk = u16::from_le_bytes([eocd[6], eocd[7]]);
    let entries_on_disk = u16::from_le_bytes([eocd[8], eocd[9]]);
    let entries_total = u16::from_le_bytes([eocd[10], eocd[11]]);
    let cd_size_32 = u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]);
    let cd_offset_32 = u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]);

    let needs_zip64 = disk_num == u16::MAX
        || cd_start_disk == u16::MAX
        || entries_on_disk == u16::MAX
        || entries_total == u16::MAX
        || cd_size_32 == u32::MAX
        || cd_offset_32 == u32::MAX;

    let (cd_offset, cd_size, cd_end) = if needs_zip64 {
        if eocd_offset < ZIP64_LOCATOR_LEN {
            return Ok(None);
        }
        let locator_offset = eocd_offset - ZIP64_LOCATOR_LEN;
        reader.seek(SeekFrom::Start(locator_offset))?;
        let mut locator = [0_u8; ZIP64_LOCATOR_LEN as usize];
        if !read_exact_or_eof(reader, &mut locator)? || &locator[0..4] != b"PK\x06\x07" {
            return Ok(None);
        }
        let z64_offset = u64::from_le_bytes(locator[8..16].try_into().unwrap());
        if z64_offset
            .checked_add(ZIP64_EOCD_MIN_LEN)
            .is_none_or(|end| end > locator_offset)
        {
            return Ok(None);
        }
        reader.seek(SeekFrom::Start(z64_offset))?;
        let mut z64 = [0_u8; ZIP64_EOCD_MIN_LEN as usize];
        if !read_exact_or_eof(reader, &mut z64)? || &z64[0..4] != b"PK\x06\x06" {
            return Ok(None);
        }
        let cd_size = u64::from_le_bytes(z64[40..48].try_into().unwrap());
        let cd_offset = u64::from_le_bytes(z64[48..56].try_into().unwrap());
        (cd_offset, cd_size, z64_offset)
    } else {
        (u64::from(cd_offset_32), u64::from(cd_size_32), eocd_offset)
    };

    if cd_offset > cd_end
        || cd_offset
            .checked_add(cd_size)
            .is_none_or(|end| end > cd_end)
        || size.saturating_sub(cd_offset) > MAX_ZIP_TAIL_READ
    {
        return Ok(None);
    }

    reader.seek(SeekFrom::Start(cd_offset))?;
    let mut hash = Xxh3::new();
    hash.update(b"komga-fp-v1:zip\0");
    hash.update(&size.to_le_bytes());

    let mut remaining = size - cd_offset;
    let mut first_chunk = true;
    let mut buffer = [0_u8; 64 * 1024];
    while remaining > 0 {
        let to_read = remaining.min(buffer.len() as u64) as usize;
        if !read_exact_or_eof(reader, &mut buffer[..to_read])? {
            return Ok(None);
        }
        if first_chunk {
            first_chunk = false;
            if cd_size > 0 && (to_read < 4 || &buffer[..4] != b"PK\x01\x02") {
                return Ok(None);
            }
        }
        hash.update(&buffer[..to_read]);
        remaining -= to_read as u64;
    }

    Ok(Some(format!("{:032x}", hash.digest128())))
}

fn locate_eocd<R: Read + Seek>(reader: &mut R, size: u64) -> io::Result<Option<(u64, [u8; 22])>> {
    let fast_offset = size - EOCD_LEN;
    reader.seek(SeekFrom::Start(fast_offset))?;
    let mut fast = [0_u8; 22];
    if !read_exact_or_eof(reader, &mut fast)? {
        return Ok(None);
    }
    if &fast[0..4] == b"PK\x05\x06" && u16::from_le_bytes([fast[20], fast[21]]) == 0 {
        return Ok(Some((fast_offset, fast)));
    }

    for search_len in [4096_u64, EOCD_SEARCH_TAIL] {
        let tail_len = size.min(search_len);
        if tail_len <= EOCD_LEN {
            continue;
        }
        let tail_start = size - tail_len;
        reader.seek(SeekFrom::Start(tail_start))?;
        let mut tail = vec![0_u8; tail_len as usize];
        if !read_exact_or_eof(reader, &mut tail)? {
            return Ok(None);
        }
        for pos in (0..=tail.len() - 22).rev() {
            if &tail[pos..pos + 4] == b"PK\x05\x06" {
                let comment_len = usize::from(u16::from_le_bytes([tail[pos + 20], tail[pos + 21]]));
                if pos + 22 + comment_len == tail.len() {
                    let mut eocd = [0_u8; 22];
                    eocd.copy_from_slice(&tail[pos..pos + 22]);
                    return Ok(Some((tail_start + pos as u64, eocd)));
                }
            }
        }
        if tail_len == size {
            break;
        }
    }
    Ok(None)
}

fn sample_fingerprint<R: Read + Seek>(reader: &mut R, size: u64) -> io::Result<String> {
    let mut hash = Xxh3::new();
    hash.update(b"komga-fp-v1:sample\0");
    hash.update(&size.to_le_bytes());

    if size < SAMPLE_THRESHOLD {
        reader.seek(SeekFrom::Start(0))?;
        let mut buf = vec![0_u8; size as usize];
        reader.read_exact(&mut buf)?;
        hash.update(&buf);
    } else {
        let mid = (size - SAMPLE_CHUNK) / 2;
        let tail = size - SAMPLE_CHUNK;
        let mut buf = [0_u8; SAMPLE_CHUNK as usize];
        for offset in [0, mid, tail] {
            reader.seek(SeekFrom::Start(offset))?;
            reader.read_exact(&mut buf)?;
            hash.update(&buf);
        }
    }

    Ok(format!("{:032x}", hash.digest128()))
}

fn read_exact_or_eof<R: Read>(reader: &mut R, mut buf: &mut [u8]) -> io::Result<bool> {
    while !buf.is_empty() {
        match reader.read(buf) {
            Ok(0) => return Ok(false),
            Ok(n) => buf = &mut buf[n..],
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(true)
}
