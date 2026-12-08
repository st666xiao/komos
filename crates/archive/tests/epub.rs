use komga_archive::{InspectOptions, Status, epub, inspect};
use std::io::Write;
use zip::{ZipWriter, write::SimpleFileOptions};

#[test]
fn recognizes_epub_and_rejects_doctype() {
    for (declaration, expected) in [
        ("", Status::Ready),
        (
            r#"<!DOCTYPE package [<!ENTITY outside SYSTEM "file:///nonexistent-synthetic-entity">]>"#,
            Status::Error,
        ),
    ] {
        let result = inspect_opf(package(declaration, ""));
        assert_eq!(result.media_type, Some("application/epub+zip"));
        assert_eq!(result.status, expected);
    }
}

#[test]
fn rejects_oversized_or_deep_package_xml() {
    for opf in [
        package("", &" ".repeat(2 * 1024 * 1024)),
        package(
            "",
            &format!("{}{}", "<tag>".repeat(64), "</tag>".repeat(64)),
        ),
        package("", &"<meta/>".repeat(131_072)),
    ] {
        assert_eq!(inspect_opf(opf).status, Status::Error);
    }
}

#[test]
fn rejects_unsafe_exact_resource_names() {
    for name in [
        "",
        "/OPS/page.xhtml",
        "C:/outside",
        "OPS/../outside",
        "OPS//page",
        "OPS/./page",
        "OPS/\\page",
    ] {
        assert!(!epub::safe_name(name), "{name}");
    }
    assert!(epub::safe_name("OPS/style sheet.css"));
    assert_eq!(
        epub::decode_href("OPS/style%20sheet.css").as_deref(),
        Some("OPS/style sheet.css")
    );
    assert!(epub::decode_href("OPS/%ff").is_none());
    assert!(epub::decode_href("OPS/path%").is_none());
}

#[test]
fn parses_large_epub2_ncx_with_3000_nav_points() {
    let mut ncx = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE ncx PUBLIC \"-//NISO//DTD ncx 2005-1//EN\"\n   \"http://www.daisy.org/z3986/2005/ncx-2005-1.dtd\">\n<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\">\n  <navMap>\n",
    );
    for i in 1..=3_000 {
        ncx.push_str(&format!(
            "    <navPoint id=\"np-{i}\" playOrder=\"{i}\">\n      <navLabel>\n        <text>Chapter {i}</text>\n      </navLabel>\n      <content src=\"ch.xhtml#c{i}\"/>\n    </navPoint>\n"
        ));
    }
    ncx.push_str("  </navMap>\n</ncx>\n");

    let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="ch" href="ch.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="ch"/>
  </spine>
</package>"#;

    let result = inspect_epub_files(&[
        ("OEBPS/content.opf", opf),
        ("OEBPS/toc.ncx", &ncx),
        (
            "OEBPS/ch.xhtml",
            "<html><body>Synthetic EPUB2 chapter body for testing large NCX navigation.</body></html>",
        ),
    ]);
    assert_eq!(result.status, Status::Ready);
    let toc = &result.epub.expect("epub analysis").extension.toc;
    assert_eq!(toc.len(), 3_000);
    assert_eq!(toc[0].title, "Chapter 1");
    assert_eq!(toc[0].href.as_deref(), Some("OEBPS/ch.xhtml#c1"));
    assert_eq!(toc[2_999].title, "Chapter 3000");
    assert_eq!(toc[2_999].href.as_deref(), Some("OEBPS/ch.xhtml#c3000"));
}

#[test]
fn oversized_ncx_falls_back_to_empty_toc_without_panic() {
    let ncx = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><ncx><navMap>{}</navMap></ncx>",
        "<x/>".repeat(131_100)
    );
    let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="ch" href="ch.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="ch"/>
  </spine>
</package>"#;

    let result = inspect_epub_files(&[
        ("OEBPS/content.opf", opf),
        ("OEBPS/toc.ncx", &ncx),
        (
            "OEBPS/ch.xhtml",
            "<html><body>Synthetic EPUB2 chapter body for oversized NCX fallback test.</body></html>",
        ),
    ]);
    assert_eq!(result.status, Status::Ready);
    let toc = &result.epub.expect("epub analysis").extension.toc;
    assert!(
        toc.is_empty(),
        "oversized NCX should fall back to empty toc"
    );
}

#[test]
fn rejects_ncx_with_internal_subset_or_system_doctype() {
    let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="ch" href="ch.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="ch"/>
  </spine>
</package>"#;

    for doctype in [
        r#"<!DOCTYPE ncx [<!ENTITY x "y">]>"#,
        r#"<!DOCTYPE ncx SYSTEM "file:///etc/passwd">"#,
    ] {
        let ncx = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{doctype}\n<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\"><navMap><navPoint id=\"np-1\" playOrder=\"1\"><navLabel><text>Chapter 1</text></navLabel><content src=\"ch.xhtml\"/></navPoint></navMap></ncx>"
        );
        let result = inspect_epub_files(&[
            ("OEBPS/content.opf", opf),
            ("OEBPS/toc.ncx", &ncx),
            (
                "OEBPS/ch.xhtml",
                "<html><body>Synthetic EPUB2 chapter body for unsafe doctype fallback test.</body></html>",
            ),
        ]);
        assert_eq!(result.status, Status::Ready);
        let toc = &result.epub.expect("epub analysis").extension.toc;
        assert!(
            toc.is_empty(),
            "unsafe NCX doctype should fall back to empty toc: {doctype}"
        );
    }
}

fn inspect_epub_files(files: &[(&str, &str)]) -> komga_archive::Inspection {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut zip = ZipWriter::new(file.reopen().unwrap());
    zip.start_file("mimetype", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"application/epub+zip").unwrap();
    zip.start_file("META-INF/container.xml", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(br#"<container><rootfile full-path="OEBPS/content.opf"/></container>"#)
        .unwrap();
    for (name, data) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    inspect(file.path(), InspectOptions::default()).unwrap()
}

fn package(declaration: &str, content: &str) -> String {
    format!(
        r#"{declaration}<package><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine>{content}</package>"#
    )
}

fn inspect_opf(opf: String) -> komga_archive::Inspection {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut zip = ZipWriter::new(file.reopen().unwrap());
    for (name, data) in [
        ("mimetype", "application/epub+zip".to_owned()),
        (
            "META-INF/container.xml",
            r#"<container><rootfile full-path="book.opf"/></container>"#.into(),
        ),
        ("book.opf", opf),
        (
            "a.xhtml",
            "<html><body>Synthetic text with more than fifteen letters.</body></html>".into(),
        ),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    inspect(file.path(), InspectOptions::default()).unwrap()
}
