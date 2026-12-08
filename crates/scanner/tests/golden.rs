use komga_core::{DatabaseConfig, HeavyWorkGate, TsidGenerator};
use komga_db::DbPools;
use komga_jobs::JobQueue;
use komga_scanner::tree::{ScanOptions, discover};
use komga_scanner::{DEFAULT_DIRECTORY_EXCLUSIONS, Scanner};
use serde::Deserialize;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

#[derive(Deserialize)]
struct Manifest {
    series: Vec<ExpectedSeries>,
    unreadable: Vec<String>,
}

#[derive(Deserialize)]
struct ExpectedSeries {
    path: String,
    oneshot: bool,
    cover: Option<String>,
    books: Vec<ExpectedBook>,
}

#[derive(Deserialize)]
struct ExpectedBook {
    path: String,
    status: String,
    encoding: String,
    pages: Vec<String>,
    metadata: Value,
}

#[tokio::test]
async fn scans_generated_cbz_library_against_the_golden_manifest() {
    let workspace = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let destination = workspace.path();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/generate.py");
    let child = Command::new("python3")
        .arg(&script)
        .arg(destination)
        .output()
        .expect("the golden fixture generator requires Python 3");
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    let manifest: Manifest =
        serde_json::from_slice(&fs::read(destination.join("expected.json")).unwrap()).unwrap();

    let tree = discover(
        &destination.join("root"),
        &ScanOptions {
            exclusions: DEFAULT_DIRECTORY_EXCLUSIONS
                .iter()
                .map(|pattern| (*pattern).to_owned())
                .collect(),
            oneshots_directory: Some("oneshots".into()),
            ..Default::default()
        },
    )
    .unwrap();

    let pools = DbPools::connect(&DatabaseConfig {
        path: destination.join("library.sqlite"),
        ..Default::default()
    })
    .await
    .unwrap();
    let queue = JobQueue::new(pools.clone());
    let scanner = Scanner::new(
        pools.clone(),
        Arc::new(TsidGenerator::default()),
        2,
        HeavyWorkGate::new(2),
    );

    add_library(&pools, "default", &destination.join("root"), "cp437").await;
    for pattern in DEFAULT_DIRECTORY_EXCLUSIONS {
        exclude(&pools, pattern).await;
    }
    // Encoding is a per-library policy. Partition the legacy series into
    // their own library roots and leave the fixture paths intact.
    for (index, series) in manifest.series.iter().enumerate() {
        let encoding = &series.books[0].encoding;
        assert!(series.books.iter().all(|book| &book.encoding == encoding));
        if encoding != "cp437" {
            assert!(!series.oneshot);
            let root = destination.join(&series.path);
            exclude(&pools, root.to_str().unwrap()).await;
            let id = format!("encoded-{index}");
            add_library(&pools, &id, &root, encoding).await;
            queue.request_scan(&id, false).await.unwrap();
        }
    }

    queue.request_scan("default", false).await.unwrap();
    while queue
        .run_once(|claim| scanner.execute(claim))
        .await
        .unwrap()
    {}
    #[cfg(unix)]
    for relative in &manifest.unreadable {
        unlock_fixture_directory(&destination.join(relative));
    }
    let unreadable = tree
        .unreadable
        .iter()
        .map(|path| relative(path.to_str().unwrap(), destination));
    assert_eq!(unreadable.collect::<Vec<_>>(), manifest.unreadable);

    let unfinished: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT kind, last_error FROM job ORDER BY key")
            .fetch_all(&pools.reader)
            .await
            .unwrap();
    assert!(
        unfinished.is_empty(),
        "unfinished fixture jobs: {unfinished:?}"
    );

    let actual: Vec<(String, String, bool, i64, Option<String>)> = sqlx::query_as(
        "SELECT s.id, s.path, s.oneshot, s.book_count, a.path
         FROM series s LEFT JOIN series_artwork a ON a.series_id=s.id
         WHERE s.deleted_at IS NULL ORDER BY s.path",
    )
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    let actual_paths = actual
        .iter()
        .map(|(_, path, ..)| relative(path, destination));
    assert_eq!(
        actual_paths.collect::<Vec<_>>(),
        manifest
            .series
            .iter()
            .map(|series| series.path.as_str())
            .collect::<Vec<_>>()
    );

    let book_count: i64 = sqlx::query_scalar("SELECT count(*) FROM book WHERE deleted_at IS NULL")
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    assert_eq!(
        book_count as usize,
        manifest.series.iter().map(|s| s.books.len()).sum::<usize>()
    );

    for ((id, _, oneshot, count, cover), expected) in actual.iter().zip(&manifest.series) {
        assert_eq!(*oneshot, expected.oneshot, "{}", expected.path);
        assert_eq!(*count as usize, expected.books.len(), "{}", expected.path);
        assert_eq!(
            cover.as_deref().map(|path| relative(path, destination)),
            expected.cover.as_deref(),
            "{}",
            expected.path
        );
        assert_series_metadata(&pools, id, expected).await;
        let books: Vec<(String, String, String, i64, i64)> = sqlx::query_as(
            "SELECT b.id, b.path, m.status, m.page_count, b.number
             FROM book b JOIN media m ON m.book_id=b.id
             WHERE b.series_id=? AND b.deleted_at IS NULL ORDER BY b.path",
        )
        .bind(id)
        .fetch_all(&pools.reader)
        .await
        .unwrap();
        assert_eq!(
            books
                .iter()
                .map(|(_, path, ..)| relative(path, destination))
                .collect::<Vec<_>>(),
            expected
                .books
                .iter()
                .map(|book| book.path.as_str())
                .collect::<Vec<_>>(),
            "{}",
            expected.path
        );

        for ((id, _, status, pages, number), expected) in books.iter().zip(&expected.books) {
            assert_eq!(status, &expected.status, "{}", expected.path);
            assert_eq!(*pages as usize, expected.pages.len(), "{}", expected.path);
            let actual_pages: Vec<(i64, String, String, Option<String>)> = sqlx::query_as(
                "SELECT page_number, file_name, file_hash, hash_version FROM book_page
                 WHERE book_id=? ORDER BY page_number",
            )
            .bind(id)
            .fetch_all(&pools.reader)
            .await
            .unwrap();
            let expected_pages = expected
                .pages
                .iter()
                .enumerate()
                .map(|(index, name)| ((index + 1) as i64, name.clone()))
                .collect::<Vec<_>>();
            assert_eq!(
                actual_pages
                    .iter()
                    .map(|(n, name, ..)| (*n, name.clone()))
                    .collect::<Vec<_>>(),
                expected_pages,
                "{}",
                expected.path
            );
            for (index, (_, _, hash, version)) in actual_pages.iter().enumerate() {
                if index < 3 || actual_pages.len() - index <= 3 {
                    assert_eq!(version.as_deref(), Some("rr-v1"), "{}", expected.path);
                    assert_eq!(hash.len(), 32, "{}", expected.path);
                    assert!(
                        hash.bytes()
                            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                    );
                } else {
                    assert!(hash.is_empty());
                    assert!(version.is_none());
                }
            }
            assert_book_metadata(&pools, id, *number, expected).await;
        }
    }
    pools.close().await;
}

async fn add_library(pools: &DbPools, id: &str, root: &Path, encoding: &str) {
    sqlx::query(
        "INSERT INTO library(id,name,root,archive_name_encoding,oneshots_directory,hash_pages)
         VALUES (?1,?1,?2,?3,'oneshots',1)",
    )
    .bind(id)
    .bind(root.to_str().unwrap())
    .bind(encoding)
    .execute(&pools.writer)
    .await
    .unwrap();
}

async fn exclude(pools: &DbPools, pattern: &str) {
    sqlx::query("INSERT INTO library_exclusion(library_id, pattern) VALUES ('default',?)")
        .bind(pattern)
        .execute(&pools.writer)
        .await
        .unwrap();
}

#[cfg(unix)]
fn unlock_fixture_directory(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if path.is_dir() {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn relative<'a>(path: &'a str, base: &Path) -> &'a str {
    Path::new(path)
        .strip_prefix(base)
        .unwrap()
        .to_str()
        .unwrap()
}

fn stem(path: &str) -> &str {
    Path::new(path).file_stem().unwrap().to_str().unwrap()
}

fn field<'a>(xml: &'a Value, name: &str) -> Option<&'a str> {
    xml[name].as_str()
}

fn list<'a>(xml: &'a Value, name: &str) -> impl Iterator<Item = &'a str> {
    field(xml, name)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

async fn assert_series_metadata(pools: &DbPools, id: &str, expected: &ExpectedSeries) {
    let mut metadata = expected
        .books
        .iter()
        .filter(|book| !book.metadata.is_null());
    let xml = metadata
        .next()
        .map(|book| &book.metadata)
        .unwrap_or(&Value::Null);
    assert!(
        metadata.next().is_none(),
        "manifest contains more than one ComicInfo patch per series"
    );
    let name = if expected.oneshot {
        stem(&expected.path)
    } else {
        Path::new(&expected.path)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
    };
    let title = if expected.oneshot {
        field(xml, "Title").unwrap_or(name).to_owned()
    } else {
        let title = field(xml, "Series").unwrap_or(name);
        match xml["Volume"].as_i64() {
            Some(volume) if volume != 1 => format!("{title} ({volume})"),
            _ => title.to_owned(),
        }
    };
    let reading_direction = match field(xml, "Manga") {
        Some("YesAndRightToLeft") => Some("RIGHT_TO_LEFT".to_owned()),
        Some("No") => Some("LEFT_TO_RIGHT".to_owned()),
        _ => None,
    };
    let age = field(xml, "AgeRating").map(|value| match value {
        "Teen" => 13,
        other => panic!("add fixture expectation for age rating {other}"),
    });
    let status = if expected.oneshot { "ENDED" } else { "ONGOING" };
    let summary = if expected.oneshot {
        field(xml, "Summary").unwrap_or_default().to_owned()
    } else {
        String::new()
    };
    let total_count = if expected.oneshot {
        Some(1)
    } else {
        xml["Count"].as_i64()
    };
    #[derive(Debug, PartialEq, sqlx::FromRow)]
    struct SeriesMetadata {
        title: String,
        title_sort: String,
        status: String,
        summary: String,
        reading_direction: Option<String>,
        publisher: String,
        age_rating: Option<i64>,
        language: String,
        total_book_count: Option<i64>,
    }
    let row: SeriesMetadata = sqlx::query_as(
        "SELECT title,title_sort,status,summary,reading_direction,publisher,age_rating,language,total_book_count
         FROM series_metadata WHERE series_id=?",
    )
    .bind(id)
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(
        row,
        SeriesMetadata {
            title_sort: title.clone(),
            title,
            status: status.into(),
            summary,
            reading_direction,
            publisher: field(xml, "Publisher").unwrap_or_default().into(),
            age_rating: age,
            language: field(xml, "LanguageISO").unwrap_or_default().into(),
            total_book_count: total_count,
        },
        "{}",
        expected.path
    );
    let actual_genres: Vec<String> =
        sqlx::query_scalar("SELECT genre FROM series_genre WHERE series_id=? ORDER BY genre")
            .bind(id)
            .fetch_all(&pools.reader)
            .await
            .unwrap();
    let mut genres = list(xml, "Genre")
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
    genres.sort();
    assert_eq!(actual_genres, genres, "{}", expected.path);
    let actual_groups: Vec<String> = sqlx::query_scalar(
        "SELECT c.name FROM collection c JOIN collection_series cs ON cs.collection_id=c.id
         WHERE cs.series_id=? ORDER BY c.name",
    )
    .bind(id)
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    let mut groups = list(xml, "SeriesGroup").collect::<Vec<_>>();
    groups.sort();
    assert_eq!(actual_groups, groups, "{}", expected.path);
}

async fn assert_book_metadata(pools: &DbPools, id: &str, number: i64, expected: &ExpectedBook) {
    let xml = &expected.metadata;
    let book_title = field(xml, "Title").unwrap_or_else(|| stem(&expected.path));
    let default_number = number.to_string();
    let book_number = field(xml, "Number").unwrap_or(&default_number);
    let date = xml["Year"].as_i64().map(|year| {
        let month = xml["Month"].as_i64().unwrap_or(1);
        let day = xml["Day"].as_i64().unwrap_or(1);
        format!("{year:04}-{month:02}-{day:02}")
    });
    let row: (String, String, String, f64, Option<String>, String) = sqlx::query_as(
        "SELECT title,summary,number,number_sort,release_date,isbn FROM book_metadata WHERE book_id=?",
    )
    .bind(id)
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            book_title.to_owned(),
            field(xml, "Summary").unwrap_or_default().to_owned(),
            book_number.to_owned(),
            book_number.parse::<f64>().unwrap_or(number as f64),
            date,
            field(xml, "GTIN").unwrap_or_default().to_owned(),
        ),
        "{}",
        expected.path
    );
    let actual_authors: Vec<(String, String)> =
        sqlx::query_as("SELECT role,name FROM book_author WHERE book_id=? ORDER BY role,name")
            .bind(id)
            .fetch_all(&pools.reader)
            .await
            .unwrap();
    let roles = [
        ("Writer", "writer"),
        ("Penciller", "penciller"),
        ("Inker", "inker"),
        ("Colorist", "colorist"),
        ("Letterer", "letterer"),
        ("CoverArtist", "cover"),
        ("Editor", "editor"),
        ("Translator", "translator"),
    ];
    assert_eq!(actual_authors, pairs(xml, &roles), "{}", expected.path);
    let actual_entities: Vec<(String, String)> = sqlx::query_as(
        "SELECT kind,name FROM book_notable_entity WHERE book_id=? ORDER BY kind,name",
    )
    .bind(id)
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    let kinds = [
        ("Locations", "location"),
        ("Teams", "team"),
        ("Characters", "character"),
    ];
    assert_eq!(actual_entities, pairs(xml, &kinds), "{}", expected.path);
    let actual_tags: Vec<String> =
        sqlx::query_scalar("SELECT tag FROM book_tag WHERE book_id=? ORDER BY tag")
            .bind(id)
            .fetch_all(&pools.reader)
            .await
            .unwrap();
    let mut tags = list(xml, "Tags").map(str::to_lowercase).collect::<Vec<_>>();
    tags.sort();
    assert_eq!(actual_tags, tags, "{}", expected.path);
    let actual_links: Vec<(String, String)> =
        sqlx::query_as("SELECT label,url FROM book_link WHERE book_id=? ORDER BY ord")
            .bind(id)
            .fetch_all(&pools.reader)
            .await
            .unwrap();
    let links = field(xml, "Web")
        .unwrap_or_default()
        .split_ascii_whitespace()
        .map(|url| {
            let host = url.split("://").nth(1).unwrap().split('/').next().unwrap();
            (host.to_owned(), url.to_owned())
        })
        .collect::<Vec<_>>();
    assert_eq!(actual_links, links, "{}", expected.path);
}

fn pairs(xml: &Value, mapping: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut expected = mapping
        .iter()
        .flat_map(|(field, kind)| {
            list(xml, field).map(|value| ((*kind).to_owned(), value.to_owned()))
        })
        .collect::<Vec<_>>();
    expected.sort();
    expected
}
