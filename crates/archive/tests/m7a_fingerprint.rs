use komga_archive::{
    FILE_FINGERPRINT_VERSION, FingerprintKind, fingerprint_file, fingerprint_reader,
};
use std::fs;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const PNG_A: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

const PNG_B: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 100, 0, 0, 0, 3, 0, 2, 34,
    92, 139, 17, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

struct CountingReader<R> {
    inner: R,
    bytes_read: u64,
}

impl<R> CountingReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            bytes_read: 0,
        }
    }
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buf)?;
        self.bytes_read += count as u64;
        Ok(count)
    }
}

impl<R: Seek> Seek for CountingReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

fn build_zip(entries: &[(&str, &[u8])], large_file: bool, comment: &str) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        if !comment.is_empty() {
            writer.set_comment(comment).unwrap();
        }
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .large_file(large_file);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

#[test]
fn zip_fingerprint_changes_on_page_edit_and_ignores_path() {
    let dir = tempfile::tempdir().unwrap();
    let cbz_a = dir.path().join("a.cbz");
    let cbz_b = dir.path().join("renamed/nested/b.cbz");
    fs::create_dir_all(cbz_b.parent().unwrap()).unwrap();

    let bytes_a = build_zip(&[("01.png", PNG_A), ("02.png", PNG_A)], false, "");
    let bytes_b = build_zip(&[("01.png", PNG_A), ("02.png", PNG_B)], false, "");
    assert_eq!(bytes_a.len(), bytes_b.len());

    fs::write(&cbz_a, &bytes_a).unwrap();
    fs::copy(&cbz_a, &cbz_b).unwrap();

    let fp_a = fingerprint_file(&cbz_a).unwrap();
    let fp_renamed = fingerprint_file(&cbz_b).unwrap();
    assert_eq!(fp_a.version, FILE_FINGERPRINT_VERSION);
    assert_eq!(fp_a.kind, FingerprintKind::ZipCentralDirectory);
    assert_eq!(fp_a.digest.len(), 32);
    assert_eq!(fp_a.digest, fp_renamed.digest);

    fs::write(&cbz_a, &bytes_b).unwrap();
    let fp_modified = fingerprint_file(&cbz_a).unwrap();
    assert_eq!(fp_modified.kind, FingerprintKind::ZipCentralDirectory);
    assert_ne!(fp_a.digest, fp_modified.digest);
}

#[test]
fn zip64_and_epub_use_central_directory_with_bounded_reads() {
    let payload = vec![0x5a_u8; 2 * 1024 * 1024];
    let zip64 = build_zip(
        &[("01.png", &payload), ("02.png", PNG_A)],
        true,
        "zip64-comment",
    );
    let size = zip64.len() as u64;
    let mut reader = CountingReader::new(Cursor::new(zip64));
    let fp = fingerprint_reader(&mut reader, size).unwrap();
    assert_eq!(fp.kind, FingerprintKind::ZipCentralDirectory);
    assert!(
        reader.bytes_read < 16 * 1024,
        "expected bounded central-directory read, got {} bytes",
        reader.bytes_read
    );

    let epub = build_zip(
        &[
            ("mimetype", b"application/epub+zip"),
            ("OEBPS/ch1.xhtml", &payload[..512 * 1024]),
        ],
        false,
        "",
    );
    let epub_size = epub.len() as u64;
    let mut epub_reader = CountingReader::new(Cursor::new(epub));
    let epub_fp = fingerprint_reader(&mut epub_reader, epub_size).unwrap();
    assert_eq!(epub_fp.kind, FingerprintKind::ZipCentralDirectory);
    assert!(epub_reader.bytes_read < 16 * 1024);
}

#[test]
fn corrupt_and_sfx_zips_fall_back_to_sampling() {
    let valid = build_zip(&[("01.png", &vec![0x11_u8; 128 * 1024])], false, "");

    let truncated = &valid[..valid.len() - 10];
    let fp_truncated =
        fingerprint_reader(Cursor::new(truncated), truncated.len() as u64).unwrap();
    assert_eq!(fp_truncated.kind, FingerprintKind::Sampled);

    let mut bad_eocd = valid.clone();
    let len = bad_eocd.len();
    bad_eocd[len - 22] = b'X';
    let fp_bad_eocd = fingerprint_reader(Cursor::new(&bad_eocd), len as u64).unwrap();
    assert_eq!(fp_bad_eocd.kind, FingerprintKind::Sampled);

    let mut sfx = b"#!/bin/sh\necho sfx\n".to_vec();
    sfx.extend_from_slice(&valid);
    let sfx_len = sfx.len() as u64;
    let fp_sfx = fingerprint_reader(Cursor::new(sfx), sfx_len).unwrap();
    assert_eq!(fp_sfx.kind, FingerprintKind::Sampled);
}

#[test]
fn small_files_hash_all_bytes_and_large_non_zip_samples_head_middle_tail() {
    let mut small = vec![0x2a_u8; 32 * 1024];
    let small_len = small.len() as u64;
    let fp_small_1 = fingerprint_reader(Cursor::new(&small), small_len).unwrap();
    assert_eq!(fp_small_1.kind, FingerprintKind::Sampled);
    small[20 * 1024] ^= 0xff;
    let fp_small_2 = fingerprint_reader(Cursor::new(&small), small_len).unwrap();
    assert_ne!(fp_small_1.digest, fp_small_2.digest);

    let total = 256 * 1024_usize;
    let mut large = vec![0x33_u8; total];
    let mid_start = (total - 16 * 1024) / 2;
    let tail_start = total - 16 * 1024;

    let mut reader = CountingReader::new(Cursor::new(&large));
    let base = fingerprint_reader(&mut reader, total as u64).unwrap();
    assert_eq!(base.kind, FingerprintKind::Sampled);
    assert!(
        reader.bytes_read <= 48 * 1024 + 4,
        "expected <= 49156 bytes read, got {}",
        reader.bytes_read
    );

    // Unsampled gap byte change does not alter sampled fingerprint.
    large[20 * 1024] ^= 0x01;
    let gap_changed = fingerprint_reader(Cursor::new(&large), total as u64).unwrap();
    assert_eq!(base.digest, gap_changed.digest);

    // Head, middle, and tail 16 KiB slices all affect the fingerprint.
    let mut head_edit = large.clone();
    head_edit[100] ^= 0x01;
    assert_ne!(
        base.digest,
        fingerprint_reader(Cursor::new(&head_edit), total as u64)
            .unwrap()
            .digest
    );

    let mut mid_edit = large.clone();
    mid_edit[mid_start + 4096] ^= 0x01;
    assert_ne!(
        base.digest,
        fingerprint_reader(Cursor::new(&mid_edit), total as u64)
            .unwrap()
            .digest
    );

    let mut tail_edit = large;
    tail_edit[tail_start + 123] ^= 0x01;
    assert_ne!(
        base.digest,
        fingerprint_reader(Cursor::new(&tail_edit), total as u64)
            .unwrap()
            .digest
    );
}
