use crate::Archive;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
};
use zip::{
    ZipArchive,
    result::{ZipError, ZipResult},
    unstable::{
        LittleEndianReadExt,
        format::{
            blocks::{
                Zip32CentralDirectoryEnd, Zip64CentralDirectoryEndLocator, ZipCentralEntryBlock,
            },
            magic::Magic,
        },
    },
};

impl Archive {
    /// Copy the retained local records without decoding their data or names.
    /// The central records stay in the original order, with new local offsets.
    pub fn copy_except(
        &mut self,
        removed: &BTreeSet<usize>,
        output: &mut (impl Write + Seek),
    ) -> ZipResult<()> {
        let first = self.central_entries.first().ok_or(ZipError::FileNotFound)?;
        let central_start = first.as_ref().central_header_start();
        let comment = ZipArchive::new(&mut self.file)?.comment().into();

        let mut offsets = BTreeSet::new();
        let mut retained = BTreeMap::new();
        for (index, entry) in self.central_entries.iter().enumerate() {
            let local = entry.as_ref().header_start();
            if local >= central_start {
                return Err(invalid("local ZIP record overlaps the central directory"));
            }
            offsets.insert(local);
            if !removed.contains(&index) {
                retained.insert(local, 0);
            }
        }

        let mut offsets = offsets.into_iter().peekable();
        while let Some(local) = offsets.next() {
            if let Some(destination) = retained.get_mut(&local) {
                *destination = output.stream_position()?;
                let end = offsets.peek().copied().unwrap_or(central_start);
                self.file.seek(SeekFrom::Start(local))?;
                let mut signature = [0; 4];
                self.file.read_exact(&mut signature)?;
                if signature != Magic::LOCAL_FILE_HEADER_SIGNATURE.to_le_bytes() || end - local < 30
                {
                    return Err(invalid("invalid local ZIP record"));
                }
                self.file.seek(SeekFrom::Start(local))?;
                if io::copy(&mut (&mut self.file).take(end - local), output)? != end - local {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
                }
            }
        }

        let start = output.stream_position()?;
        let mut count = 0;
        for (index, entry) in self.central_entries.iter().enumerate() {
            if !removed.contains(&index) {
                let entry = entry.as_ref();
                self.file
                    .seek(SeekFrom::Start(entry.central_header_start()))?;
                copy_central_record(&mut self.file, output, retained[&entry.header_start()])?;
                count += 1;
            }
        }
        let size = output.stream_position()? - start;
        finish_directory(output, start, size, count, comment)
    }
}

fn copy_central_record(
    input: &mut impl Read,
    output: &mut impl Write,
    offset: u64,
) -> ZipResult<()> {
    const LOCAL_OFFSET: std::ops::Range<usize> = 42..46;
    let mut fixed = [0; 46];
    input.read_exact(&mut fixed)?;
    let central = ZipCentralEntryBlock::parse(&mut fixed.as_slice())?;
    let name_len = usize::from(central.file_name_length);
    let extra_len = usize::from(central.extra_field_length);
    let comment_len = usize::from(central.file_comment_length);
    let mut variable = vec![0; name_len + extra_len + comment_len];
    input.read_exact(&mut variable)?;
    if central.offset == u32::MAX {
        let zip64_prefix = 8
            * (usize::from(central.uncompressed_size == u32::MAX)
                + usize::from(central.compressed_size == u32::MAX));
        let extra = &mut variable[name_len..name_len + extra_len];
        let target = zip64_offset(extra, zip64_prefix)?;
        target.copy_from_slice(&offset.to_le_bytes());
    } else {
        let offset = u32::try_from(offset)
            .ok()
            .filter(|value| *value < u32::MAX)
            .ok_or_else(|| invalid("ZIP local offset is out of range"))?;
        fixed[LOCAL_OFFSET].copy_from_slice(&offset.to_le_bytes());
    }
    output.write_all(&fixed)?;
    output.write_all(&variable)?;
    Ok(())
}

fn zip64_offset(extra: &mut [u8], prefix: usize) -> ZipResult<&mut [u8]> {
    let mut cursor = Cursor::new(&*extra);
    while (cursor.position() as usize) < extra.len() {
        let kind = cursor.read_u16_le()?;
        let len = usize::from(cursor.read_u16_le()?);
        let start = cursor.position() as usize;
        let end = start + len;
        if end > extra.len() {
            break;
        }
        if kind == 0x0001 {
            if prefix + 8 <= len {
                return Ok(&mut extra[start + prefix..start + prefix + 8]);
            }
            break;
        }
        cursor.set_position(end as u64);
    }
    Err(invalid("missing ZIP64 local offset"))
}

fn finish_directory(
    output: &mut (impl Write + Seek),
    start: u64,
    size: u64,
    count: u64,
    comment: Box<[u8]>,
) -> ZipResult<()> {
    if start >= u64::from(u32::MAX) || size >= u64::from(u32::MAX) || count >= u64::from(u16::MAX) {
        let offset = output.stream_position()?;
        output.write_all(&Magic::ZIP64_CENTRAL_DIRECTORY_END_SIGNATURE.to_le_bytes())?;
        output.write_all(&44_u64.to_le_bytes())?; // Size after the signature and size field.
        output.write_all(&45_u16.to_le_bytes())?; // ZIP 4.5 introduced ZIP64.
        output.write_all(&45_u16.to_le_bytes())?;
        output.write_all(&[0; 8])?; // Both disk numbers are zero for a single-volume zip.
        for field in [count, count, size, start] {
            output.write_all(&field.to_le_bytes())?;
        }
        Zip64CentralDirectoryEndLocator {
            disk_with_central_directory: 0,
            end_of_central_directory_offset: offset,
            number_of_disks: 1,
        }
        .write(output)?;
    }
    let count = u16::try_from(count).unwrap_or(u16::MAX);
    Zip32CentralDirectoryEnd {
        disk_number: 0,
        disk_with_central_directory: 0,
        number_of_files_on_this_disk: count,
        number_of_files: count,
        central_directory_size: u32::try_from(size).unwrap_or(u32::MAX),
        central_directory_offset: u32::try_from(start).unwrap_or(u32::MAX),
        zip_file_comment: comment,
    }
    .write(output)
}

fn invalid(message: &'static str) -> ZipError {
    io::Error::new(io::ErrorKind::InvalidData, message).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NameEncoding;
    use std::fs::{self, File};
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    #[test]
    fn raw_copy_keeps_repeated_names_and_each_original_local_record() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("source.cbz");
        let output = dir.path().join("rewritten.cbz");
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        writer.set_comment("fixture comment").unwrap();
        for (name, data) in [
            ("notes-a.txt", b"first".as_slice()),
            ("delete.png", b"remove".as_slice()),
            ("notes-b.txt", b"second".as_slice()),
        ] {
            writer.start_file(name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        let mut bytes = writer.finish().unwrap().into_inner();
        let name = b"notes-b.txt";
        for index in 0..bytes.len() - name.len() {
            if &bytes[index..index + name.len()] == name {
                bytes[index..index + name.len()].copy_from_slice(b"notes-a.txt");
            }
        }
        fs::write(&input, bytes).unwrap();

        let mut original = Archive::open(&input, NameEncoding::default()).unwrap();
        original
            .copy_except(&BTreeSet::from([1]), &mut File::create(&output).unwrap())
            .unwrap();
        let mut copied = Archive::open(&output, NameEncoding::default()).unwrap();
        assert_eq!(
            copied
                .entries()
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            ["notes-a.txt", "notes-a.txt"]
        );
        assert_eq!(
            ZipArchive::new(File::open(output).unwrap())
                .unwrap()
                .comment(),
            b"fixture comment"
        );
        for (index, expected) in [b"first".as_slice(), b"second".as_slice()]
            .into_iter()
            .enumerate()
        {
            let mut data = Vec::new();
            copied
                .read_entry(index)
                .unwrap()
                .read_to_end(&mut data)
                .unwrap();
            assert_eq!(data, expected);
        }
    }
}
