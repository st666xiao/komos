use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/gen_pdf.py");
    assert!(
        Command::new("python3")
            .arg(script)
            .arg(temp.path())
            .args(["--many", "--oversized"])
            .status()
            .unwrap()
            .success()
    );
    temp
}

fn worker(library: &Path, mode: &str, path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_komga-server"))
        .env("KOMGA_RS_BIND_ADDR", "invalid-fixture-bind-address")
        .env("KOMGA_RS_DB_PATH", path.with_extension("sqlite"))
        .args(["--pdf-worker", mode])
        .arg(library)
        .arg(path)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn pdf_without_library_reports_unsupported() {
    let temp = fixture();
    let result = worker(
        &temp.path().join("missing-pdfium"),
        "inspect",
        &temp.path().join("Pages.pdf"),
        &["1", "0", "10000"],
    );
    assert_eq!(result.status.code(), Some(10), "{:?}", result.stderr);
}

#[test]
fn pdfium_analysis_and_page_operations() {
    let Some(library) = std::env::var_os("KOMGA_RS_PDFIUM_LIBRARY").map(PathBuf::from) else {
        eprintln!("set KOMGA_RS_PDFIUM_LIBRARY to exercise native PDF operations");
        return;
    };
    let temp = fixture();
    let path = temp.path().join("Pages.pdf");
    let result = worker(&library, "inspect", &path, &["1", "1", "10000"]);
    assert!(result.status.success(), "{:?}", result.stderr);
    let pages: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(pages.as_array().unwrap().len(), 3);
    assert_eq!(
        (pages[1]["width"].as_u64(), pages[1]["height"].as_u64()),
        (Some(200), Some(150))
    );
    let output = worker(&library, "image", &path, &["2"]);
    assert!(output.status.success(), "{:?}", output.stderr);
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    hash.update(&output.stdout);
    assert_eq!(pages[1]["hash"], format!("{:032x}", hash.digest128()));
    let exported = worker(&library, "pdf", &path, &["2"]);
    assert!(exported.status.success(), "{:?}", exported.stderr);
    assert!(exported.stdout.starts_with(b"%PDF-"));
    let single = temp.path().join("Single.pdf");
    std::fs::write(&single, exported.stdout).unwrap();
    let single = worker(&library, "inspect", &single, &["1", "0", "10000"]);
    let single: serde_json::Value = serde_json::from_slice(&single.stdout).unwrap();
    assert_eq!(single.as_array().unwrap().len(), 1);
    assert_eq!(
        (single[0]["width"].as_u64(), single[0]["height"].as_u64()),
        (Some(200), Some(150))
    );
    for name in ["Encrypted", "Damaged"] {
        let result = worker(
            &library,
            "inspect",
            &temp.path().join(format!("{name}.pdf")),
            &["1", "0", "10000"],
        );
        assert_eq!(result.status.code(), Some(11), "{name}");
    }
    let oversized = worker(
        &library,
        "image",
        &temp.path().join("Oversized.pdf"),
        &["1"],
    );
    assert_eq!(oversized.status.code(), Some(12));
    let many = worker(
        &library,
        "inspect",
        &temp.path().join("Many.pdf"),
        &["1", "0", "10000"],
    );
    let many: serde_json::Value = serde_json::from_slice(&many.stdout).unwrap();
    assert_eq!(many.as_array().unwrap().len(), 2000);
}
