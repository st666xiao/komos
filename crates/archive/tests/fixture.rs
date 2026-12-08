use komga_archive::{Archive, InspectOptions, NameEncoding, inspect};
use serde::Deserialize;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::process::Command;

#[derive(Deserialize)]
struct Manifest {
    series: Vec<Series>,
}

#[derive(Deserialize)]
struct Series {
    books: Vec<Book>,
}

#[derive(Deserialize)]
struct Book {
    path: String,
    status: String,
    encoding: String,
    pages: Vec<String>,
}

#[test]
fn central_directory_and_page_analysis_match_fixture() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/generate.py");
    assert!(
        Command::new("python3")
            .arg(fixture)
            .arg(temp.path())
            .status()
            .unwrap()
            .success()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            temp.path().join("root/Series_Locked"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }
    let expected: Manifest =
        serde_json::from_slice(&std::fs::read(temp.path().join("expected.json")).unwrap()).unwrap();
    for book in expected.series.into_iter().flat_map(|series| series.books) {
        let path = temp.path().join(&book.path);
        let encoding: NameEncoding = book.encoding.parse().unwrap();
        let inspected = inspect(
            &path,
            InspectOptions {
                encoding,
                dimensions: true,
                hash_pages: true,
            },
        )
        .unwrap();
        assert_eq!(inspected.status.as_str(), book.status, "{}", book.path);
        assert_eq!(
            inspected
                .pages
                .iter()
                .map(|page| &page.name)
                .collect::<Vec<_>>(),
            book.pages.iter().collect::<Vec<_>>(),
            "{}",
            book.path
        );
        if inspected.pages.is_empty() {
            continue;
        }
        let mut archive = Archive::open(&path, encoding).unwrap();
        let mut indices = HashSet::new();
        let page_count = inspected.pages.len();
        for (number, page) in inspected.pages.into_iter().enumerate() {
            assert!(indices.insert(page.index));
            assert_eq!(archive.entries()[page.index].raw_name, page.raw_name);
            assert!(page.width.unwrap() > 0 && page.height.unwrap() > 0);
            let mut bytes = Vec::new();
            archive
                .read_entry(page.index)
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            if number < 3 || number + 3 >= page_count {
                let expected = format!("{:032x}", xxhash_rust::xxh3::xxh3_128(&bytes));
                assert_eq!(page.hash.as_deref(), Some(expected.as_str()));
            } else {
                assert!(page.hash.is_none());
            }
        }
    }
}
