use komga_scanner::tree::{ScanOptions, discover, select_series_cover};
use std::fs;
use std::path::Path;

fn file(root: &Path, path: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"data").unwrap();
}

#[test]
fn scans_only_direct_books_with_natural_order_and_artwork_candidates() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let library = dir.path().join("library");
    let root = library.as_path();
    for path in [
        "root.cbz",
        "The Series/Épisode 10.cbz",
        "The Series/Episode 2.CBZ",
        "The Series/Synthetic.PDF",
        "The Series/cover.jpg",
        "The Series/Child/edition.zip",
        "Outer/More/Nested/only.cbz",
        "Image folder/0001.png",
        "ONESHoTS/Short.cbz",
        "ONESHoTS/Sub/Another.zip",
        "ONESHoTS/Short-01.jpg",
        "ONESHoTS/cover.webp",
        "The Series/.hidden.cbz",
        "The Series/._sidecar.jpg",
        ".hidden/hide.cbz",
        "Foo@EADIR-extra/hide.cbz",
        "#Recycle/hide.cbz",
        "@Recycle/hide.cbz",
        "__MACOSX/hide.cbz",
    ] {
        file(root, path);
    }
    fs::create_dir(root.join("Empty")).unwrap();
    let options = ScanOptions {
        scan_cbx: true,
        scan_pdf: false,
        scan_epub: false,
        exclusions: ["@eaDir", "#recycle", "@Recycle", "__MACOSX"]
            .map(str::to_string)
            .to_vec(),
        oneshots_directory: Some("oneshots".into()),
        scan_force_modified_time: true,
    };
    let tree = discover(root, &options).unwrap();
    assert!(tree.unreadable.is_empty());
    assert_eq!(tree.series.len(), 6);

    let series = tree
        .series
        .iter()
        .find(|series| series.path == root.join("The Series"))
        .unwrap();
    assert_eq!(series.name, "The Series");
    assert!(!series.oneshot);
    assert_eq!(
        series
            .books
            .iter()
            .map(|book| book.name.as_str())
            .collect::<Vec<_>>(),
        ["Episode 2", "Épisode 10"]
    );
    assert_eq!(series.artwork, [root.join("The Series/cover.jpg")]);
    assert_eq!(series.books[0].size, 4);
    assert!(series.modified >= series.books[0].modified);
    let oneshot = tree
        .series
        .iter()
        .find(|series| series.path == root.join("ONESHoTS/Short.cbz"))
        .unwrap();
    assert!(oneshot.oneshot);
    assert_eq!(oneshot.name, "Short");
    assert_eq!(oneshot.books[0].path, oneshot.path);
    assert_eq!(oneshot.books[0].modified, oneshot.modified);
    assert!(
        oneshot
            .artwork
            .contains(&root.join("ONESHoTS/Short-01.jpg"))
    );

    let disabled = ScanOptions {
        scan_cbx: false,
        ..options
    };
    assert!(discover(root, &disabled).unwrap().series.is_empty());
    let pdf_only = ScanOptions {
        scan_pdf: true,
        scan_epub: true,
        ..disabled
    };
    let pdf_tree = discover(root, &pdf_only).unwrap();
    assert_eq!(pdf_tree.series.len(), 1);
    assert_eq!(pdf_tree.series[0].books.len(), 1);
    assert!(pdf_tree.series[0].books[0].path.ends_with("Synthetic.PDF"));
}

#[cfg(unix)]
#[test]
fn follows_directory_aliases_once_per_route_and_protects_unreadable_paths() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let library = dir.path().join("library");
    let root = library.as_path();
    file(root, "Books/title.cbz");
    file(root, "Locked/private.cbz");
    symlink(root, root.join("Books/loop")).unwrap();
    symlink("Books", root.join("Alias")).unwrap();
    symlink("Books/title.cbz", root.join("file.cbz")).unwrap();

    let locked = root.join("Locked");
    let keep = fs::metadata(&locked).unwrap().permissions();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let tree = discover(root, &ScanOptions::default());
    let unavailable = discover(&locked, &ScanOptions::default());
    fs::set_permissions(&locked, keep).unwrap();
    let tree = tree.unwrap();
    assert_eq!(
        tree.series.into_iter().map(|s| s.path).collect::<Vec<_>>(),
        [root.join("Alias"), root.join("Books")]
    );
    assert_eq!(tree.unreadable, [locked]);
    assert_eq!(
        unavailable.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[test]
fn selects_cover_using_the_first_unread_book_and_policy_fallback() {
    let ordered = [1, 2, 3];
    assert_eq!(select_series_cover(&ordered, "FIRST", |_| true), Some(&1));
    assert_eq!(select_series_cover(&ordered, "LAST", |_| true), Some(&3));
    assert_eq!(
        select_series_cover(&ordered, "FIRST_UNREAD_OR_LAST", |n| *n == 1),
        Some(&2)
    );
    assert_eq!(
        select_series_cover(&ordered, "FIRST_UNREAD_OR_FIRST", |_| true),
        Some(&1)
    );
    assert_eq!(
        select_series_cover(&ordered, "FIRST_UNREAD_OR_LAST", |_| true),
        Some(&3)
    );
    assert_eq!(select_series_cover::<i32>(&[], "FIRST", |_| true), None);
}
