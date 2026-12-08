use komga_archive::{InspectOptions, Status, inspect};
use std::{path::PathBuf, process::Command};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

fn stored(version: u8, padding: u64) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.cbz"); // The extension deliberately disagrees.
    assert!(
        Command::new("python3")
            .arg(fixtures().join("gen_rar.py"))
            .arg(&path)
            .args([
                "--version",
                &version.to_string(),
                "--padding-mib",
                &padding.to_string()
            ])
            .status()
            .unwrap()
            .success()
    );
    (dir, path)
}

fn upstream(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.cbr");
    assert!(Command::new("python3")
        .args(["-c", "import binascii, pathlib, sys; lines = pathlib.Path(sys.argv[1]).read_bytes().splitlines(); pathlib.Path(sys.argv[2]).write_bytes(b''.join(binascii.a2b_uu(line) for line in lines[1:-1]))"])
        .arg(fixtures().join("libarchive").join(format!("{name}.uu")))
        .arg(&path)
        .status()
        .unwrap()
        .success());
    (dir, path)
}

#[test]
fn stored_rar4_and_rar5() {
    for version in [4, 5] {
        let (_dir, path) = stored(version, 0);
        let result = inspect(
            &path,
            InspectOptions {
                dimensions: true,
                hash_pages: true,
                ..InspectOptions::default()
            },
        )
        .unwrap();
        assert_eq!(result.status, Status::Ready);
        assert_eq!(
            result.media_type.unwrap(),
            format!("application/x-rar-compressed; version={version}")
        );
        assert_eq!(
            result
                .pages
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            ["2.png", "10.png"]
        );
        assert!(
            result
                .pages
                .iter()
                .all(|p| p.width == Some(1) && p.height == Some(1) && p.hash.is_some())
        );
    }
}

#[test]
fn rejects_split_and_encrypted_archives() {
    for (name, error) in [
        ("rar_encryption_header.rar", "ERR_1002"),
        ("rar_encryption_data.rar", "ERR_1002"),
        ("rar5_encrypted_filenames.rar", "ERR_1002"),
        ("rar5_encrypted.rar", "ERR_1002"),
        ("rar_multivolume.part0001.rar", "ERR_1004"),
        ("rar5_multiarchive.part01.rar", "ERR_1004"),
    ] {
        let (_dir, path) = upstream(name);
        let result = inspect(&path, InspectOptions::default()).unwrap();
        assert_eq!(result.status, Status::Unsupported, "{name}");
        assert_eq!(result.comment.as_deref(), Some(error), "{name}");
    }
}

#[test]
#[ignore = "run in an isolated process for peak RSS"]
fn large_stored_rar() {
    let padding = std::env::var("KOMGA_M2B_RAR_TEST_MIB").map_or(64, |size| size.parse().unwrap());
    let (_dir, path) = stored(5, padding);
    let result = inspect(
        &path,
        InspectOptions {
            dimensions: true,
            hash_pages: true,
            ..InspectOptions::default()
        },
    )
    .unwrap();
    assert_eq!(result.status, Status::Ready);
    assert_eq!(result.pages.len(), 2);
    assert_eq!(result.other_entries[0].size, padding * 1024 * 1024);
    let page = &result.pages[0];
    let size = komga_archive::MediaArchive::with_indexed_entry(
        std::fs::File::open(&path).unwrap(),
        komga_archive::NameEncoding::default(),
        page.index,
        &page.raw_name,
        page.size,
        |reader| std::io::copy(reader, &mut std::io::sink()),
    )
    .unwrap();
    assert_eq!(size, page.size);
}

#[test]
fn missing_libarchive_only_disables_rar() {
    const CHILD: &str = "KOMGA_M2B_MISSING_ARCHIVE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        assert!(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "missing_libarchive_only_disables_rar"])
                .env(CHILD, "1")
                .env("KOMGA_RS_LIBARCHIVE_LIBRARY", "/nonexistent/libarchive")
                .status()
                .unwrap()
                .success()
        );
        return;
    }
    let (_dir, path) = stored(4, 0);
    let result = inspect(&path, InspectOptions::default()).unwrap();
    assert_eq!(result.status, Status::Unsupported);
    assert_eq!(
        result.media_type,
        Some("application/x-rar-compressed; version=4")
    );
    assert_eq!(result.comment.as_deref(), Some("ERR_1001"));
    let zip_path = path.with_file_name("valid.cbz");
    zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap())
        .finish()
        .unwrap();
    assert_eq!(
        inspect(&zip_path, InspectOptions::default())
            .unwrap()
            .media_type,
        Some("application/zip")
    );
}

#[test]
fn reads_last_solid_rar_entry_in_order() {
    use komga_archive::{MediaArchive, NameEncoding};
    use std::{fs::File, time::Instant};

    let (_dir, path) = upstream("rar5_multiple_files_solid.rar");
    let start = Instant::now();
    let output: Vec<u8> = MediaArchive::with_indexed_entry(
        File::open(&path).unwrap(),
        NameEncoding::default(),
        3,
        b"test4.bin",
        4096,
        |reader| {
            let mut data = Vec::new();
            reader.read_to_end(&mut data)?;
            Ok::<_, std::io::Error>(data)
        },
    )
    .unwrap();
    eprintln!("RAR5 solid last entry: {:?}", start.elapsed());
    assert_eq!(output.len(), 4096);
    for (index, bytes) in output.as_chunks::<4>().0.iter().enumerate() {
        let k = (index + 1) as u32;
        let expected = k * k + 5 - 3 * k;
        assert_eq!(u32::from_le_bytes(*bytes), expected);
    }

    let (_dir, path) = upstream("rar_compress_normal.rar");
    let mut archive = MediaArchive::open(&path, NameEncoding::default()).unwrap();
    let entry = archive
        .entries()
        .iter()
        .find(|entry| !entry.is_directory)
        .unwrap()
        .clone();
    assert_eq!(
        std::io::copy(
            &mut archive.read_entry(entry.index).unwrap(),
            &mut std::io::sink()
        )
        .unwrap(),
        entry.size
    );
}
