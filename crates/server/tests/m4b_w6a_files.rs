use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
};
use tower::ServiceExt;

const KEY: &str = "synthetic-w6a-key";

struct Fixture {
    dir: tempfile::TempDir,
    app: Router,
    state: AppState,
    series: PathBuf,
    book: PathBuf,
}

impl Fixture {
    async fn new(global: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let series = dir.path().join("shelf/Series");
        fs::create_dir_all(&series).unwrap();
        let book = series.join("book.cbz");
        cbz(&book, b"page");
        let mut config: AppConfig = serde_json::from_value(json!({
            "storage": {"allow_file_writes": global},
            "database": {"path": dir.path().join("test.sqlite")}
        }))
        .unwrap();
        config.storage.cache_dir = dir.path().join("cache");
        let pools = DbPools::connect(&config.database).await.unwrap();
        let state = AppState::new(config, pools);
        state
            .auth_repo
            .create_user(
                "admin",
                "admin@example.invalid",
                "unused",
                &[Role::Admin, Role::FileDownload],
                true,
            )
            .await
            .unwrap();
        state
            .auth_repo
            .insert_api_key("key", "admin", &sha512_hex(KEY), "fixture")
            .await
            .unwrap();
        sqlx::query("INSERT INTO library(id,name,root) VALUES ('lib','shelf',?)")
            .bind(series.parent().unwrap().to_str().unwrap())
            .execute(&state.pools.writer)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO series(id,library_id,name,path,file_last_modified,book_count)
                     VALUES ('series','lib','Series',?,'2026-01-01',1)",
        )
        .bind(series.to_str().unwrap())
        .execute(&state.pools.writer)
        .await
        .unwrap();
        sqlx::query("INSERT INTO series_metadata(series_id,title,title_sort) VALUES ('series','ZIP title','ZIP title')")
            .execute(&state.pools.writer).await.unwrap();
        sqlx::query(
            "INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
                     VALUES ('book','series','lib','book',?,'2026-01-01')",
        )
        .bind(book.to_str().unwrap())
        .execute(&state.pools.writer)
        .await
        .unwrap();
        let app = build_app_router(state.clone());
        Self {
            dir,
            app,
            state,
            series,
            book,
        }
    }

    async fn request(&self, method: &str, path: &str, body: Value) -> axum::response::Response {
        self.app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("X-API-Key", KEY)
                    .header("Content-Type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn enable(&self) {
        let response = self
            .request(
                "PATCH",
                "/api/rr/v1/libraries/lib/file-writes",
                json!({"allowFileWrites":true}),
            )
            .await;
        assert!(response.status().is_success(), "{}", response.status());
        let value = json_body(
            self.request("GET", "/api/rr/v1/libraries/lib", Value::Null)
                .await,
        )
        .await;
        assert_eq!(value["allowFileWrites"], true);
    }

    async fn import(&self, source: &Path, mode: &str, name: &str, upgrade: Option<&str>) -> u16 {
        self.request("POST", "/api/v1/books/import", json!({"copyMode":mode,"books":[{
            "sourceFile":source,"seriesId":"series","destinationName":name,"upgradeBookId":upgrade
        }]})).await.status().as_u16()
    }
}

fn cbz(path: &Path, data: &[u8]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    zip.start_file(
        "01.png",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    zip.write_all(data).unwrap();
    zip.finish().unwrap();
}

async fn json_body(response: axum::response::Response) -> Value {
    assert!(response.status().is_success(), "{}", response.status());
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

#[tokio::test]
async fn both_switches_are_required_for_delete_and_import() {
    for (global, library) in [(false, false), (false, true), (true, false), (true, true)] {
        let f = Fixture::new(global).await;
        if library {
            f.enable().await;
        }
        let source = f.dir.path().join("incoming.cbz");
        cbz(&source, b"incoming");
        let expected = if global && library { 202 } else { 403 };
        assert_eq!(f.import(&source, "COPY", "incoming", None).await, expected);
        assert_eq!(f.series.join("incoming.cbz").exists(), global && library);
        assert_eq!(
            f.request("DELETE", "/api/v1/books/book/file", Value::Null)
                .await
                .status(),
            expected
        );
        assert_eq!(f.book.exists(), !(global && library));
        let deleted: bool =
            sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM book WHERE id='book'")
                .fetch_one(&f.state.pools.reader)
                .await
                .unwrap();
        assert_eq!(deleted, global && library);
    }
}

#[tokio::test]
async fn scan_marker_setting_is_confined_to_the_komos_library_api() {
    let f = Fixture::new(false).await;
    let legacy_url = "/api/v1/libraries/lib";
    let komos_url = "/api/rr/v1/libraries/lib";
    let before = json_body(f.request("GET", komos_url, Value::Null).await).await;
    assert_eq!(before["scanRequireMarker"], false);
    let legacy = json_body(f.request("GET", legacy_url, Value::Null).await).await;
    assert!(legacy.get("scanRequireMarker").is_none());

    let response = f
        .request("PATCH", komos_url, json!({"scanRequireMarker": true}))
        .await;
    assert_eq!(response.status(), 204);
    let response = f
        .request(
            "PUT",
            legacy_url,
            json!({"name": "Renamed legacy library", "scanRequireMarker": false}),
        )
        .await;
    assert_eq!(response.status(), 204);
    let after = json_body(f.request("GET", komos_url, Value::Null).await).await;
    assert_eq!(after["name"], "Renamed legacy library");
    assert_eq!(after["scanRequireMarker"], true);

    for (url, expected) in [
        ("/api/v1/libraries", None),
        ("/api/rr/v1/libraries", Some(&Value::Bool(true))),
    ] {
        let list = json_body(f.request("GET", url, Value::Null).await).await;
        assert_eq!(list[0].get("scanRequireMarker"), expected);
    }

    assert!(
        f.state
            .jobs
            .run_once(|job| f.state.execute_job(job))
            .await
            .unwrap()
    );
    let after_scan = json_body(f.request("GET", komos_url, Value::Null).await).await;
    assert_eq!(after_scan["unavailable"], true);

    let response = f
        .request("PATCH", komos_url, json!({"scanRequireMarker": false}))
        .await;
    assert_eq!(response.status(), 204);
    let after_disable = json_body(f.request("GET", komos_url, Value::Null).await).await;
    assert_eq!(after_disable["scanRequireMarker"], false);
}

#[tokio::test]
async fn create_library_sets_the_marker_before_the_initial_scan_only_on_the_komos_api() {
    let f = Fixture::new(false).await;
    for (route, name, expected) in [
        ("/api/v1/libraries", "legacy", false),
        ("/api/rr/v1/libraries", "komos", true),
    ] {
        let root = f.dir.path().join(name);
        fs::create_dir(&root).unwrap();
        let created = json_body(
            f.request(
                "POST",
                route,
                json!({"name": name, "root": root, "scanRequireMarker": true}),
            )
            .await,
        )
        .await;
        assert_eq!(
            created.get("scanRequireMarker"),
            expected.then_some(&Value::Bool(true))
        );
        let id = created["id"].as_str().unwrap();
        let detail_url = format!("/api/rr/v1/libraries/{id}");
        let detail = json_body(f.request("GET", &detail_url, Value::Null).await).await;
        assert_eq!(detail["scanRequireMarker"], expected);
        while f
            .state
            .jobs
            .run_once(|job| f.state.execute_job(job))
            .await
            .unwrap()
        {}
        let scanned = json_body(f.request("GET", &detail_url, Value::Null).await).await;
        assert_eq!(scanned["unavailable"], expected);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn series_deletion_preflights_paths_and_removes_only_recorded_files() {
    let f = Fixture::new(true).await;
    f.enable().await;
    let external = f.dir.path().join("external");
    fs::create_dir(&external).unwrap();
    cbz(&external.join("other.cbz"), b"outside");
    std::os::unix::fs::symlink(&external, f.series.join("link")).unwrap();
    sqlx::query(
        "INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
                 VALUES ('other','series','lib','other',?,'2026-01-01')",
    )
    .bind(f.series.join("link/other.cbz").to_str().unwrap())
    .execute(&f.state.pools.writer)
    .await
    .unwrap();
    let path = "/api/v1/series/series/file";
    assert_eq!(f.request("DELETE", path, Value::Null).await.status(), 403);
    assert!(f.book.exists() && external.join("other.cbz").exists());
    sqlx::query("DELETE FROM book WHERE id='other'")
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
    fs::write(f.series.join("notes.txt"), "keep").unwrap();
    assert_eq!(f.request("DELETE", path, Value::Null).await.status(), 202);
    assert!(!f.book.exists());
    assert!(f.series.join("notes.txt").exists());
    let deleted: bool =
        sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM series WHERE id='series'")
            .fetch_one(&f.state.pools.reader)
            .await
            .unwrap();
    assert!(deleted);
}

#[tokio::test]
async fn book_delete_removes_catalog_artwork_and_leaves_library_root() {
    let f = Fixture::new(true).await;
    f.enable().await;
    let artwork = f.series.join("book.png");
    fs::write(&artwork, b"artwork").unwrap();
    sqlx::query(
        "INSERT INTO book_artwork(book_id,path,file_size,media_type)
                 VALUES ('book',?,7,'image/png')",
    )
    .bind(artwork.to_str().unwrap())
    .execute(&f.state.pools.writer)
    .await
    .unwrap();
    assert_eq!(
        f.request("DELETE", "/api/v1/books/book/file", Value::Null)
            .await
            .status(),
        202
    );
    assert!(!f.book.exists() && !artwork.exists() && !f.series.exists());
    assert!(f.series.parent().unwrap().is_dir());
    let state: (bool, bool) = sqlx::query_as(
        "SELECT b.deleted_at IS NOT NULL,s.deleted_at IS NOT NULL FROM book b JOIN series s ON s.id=b.series_id",
    ).fetch_one(&f.state.pools.reader).await.unwrap();
    assert_eq!(state, (true, false));
}

#[tokio::test]
async fn series_zip_streams_stored_entries_in_bounded_chunks() {
    let f = Fixture::new(false).await;
    let sparse_size = std::env::var("KOMGA_W6A_ZIP_TEST_MIB")
        .ok()
        .map(|size| size.parse::<u64>().unwrap() * 1024 * 1024);
    if let Some(size) = sparse_size {
        fs::File::create(&f.book).unwrap().set_len(size).unwrap();
    } else {
        cbz(&f.book, &vec![42; 3 * 1024 * 1024]);
    }
    let response = f
        .request("GET", "/api/v1/series/series/file", Value::Null)
        .await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "application/zip");
    assert!(!response.headers().contains_key("content-length"));
    let mut body = response.into_body();
    let mut bytes = Vec::new();
    let mut total = 0u64;
    while let Some(frame) = body.frame().await {
        let chunk = frame.unwrap().into_data().unwrap();
        assert!(chunk.len() <= 64 * 1024);
        total += chunk.len() as u64;
        if sparse_size.is_none() {
            bytes.extend_from_slice(&chunk);
        }
    }
    if let Some(size) = sparse_size {
        assert!(
            (size + 1..size + 4096).contains(&total),
            "archive received {total} bytes"
        );
        return;
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    assert_eq!(zip.len(), 1);
    let book = zip.by_index(0).unwrap();
    assert_eq!(book.name().unwrap(), "book.cbz");
    assert_eq!(book.compression(), zip::CompressionMethod::Stored);
    assert_eq!(book.size(), fs::metadata(&f.book).unwrap().len());
}

#[tokio::test]
async fn series_zip_keeps_all_books_when_export_names_collide() {
    let f = Fixture::new(false).await;
    let mut books = vec![("book.cbz", f.book.clone())];
    for (index, (filename, entry_name)) in [
        ("BOOK (2).CBZ", "BOOK (2).CBZ"),
        ("book.cbz", "book (3).cbz"),
        ("Book.cbz", "Book (4).cbz"),
        ("café.cbz", "café.cbz"),
        ("cafe\u{301}.cbz", "cafe\u{301} (2).cbz"),
    ]
    .into_iter()
    .enumerate()
    {
        let directory = f.series.join(index.to_string());
        fs::create_dir(&directory).unwrap();
        let file = directory.join(filename);
        cbz(&file, &[u8::try_from(index).unwrap()]);
        let id = format!("extra-{index}");
        sqlx::query(
            "INSERT INTO book(id,series_id,library_id,name,path,file_last_modified,number)
                     VALUES (?1,'series','lib',?1,?2,'2026-01-01',?3)",
        )
        .bind(&id)
        .bind(file.to_str().unwrap())
        .bind(i64::try_from(index).unwrap() + 2)
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
        books.push((entry_name, file));
    }

    let response = f
        .request("GET", "/api/v1/series/series/file", Value::Null)
        .await;
    assert_eq!(response.status(), 200);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    assert_eq!(archive.len(), books.len());
    for (entry_name, file) in books {
        let mut entry = archive.by_name(entry_name).unwrap();
        let mut contents = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut contents).unwrap();
        assert_eq!(contents, fs::read(file).unwrap());
    }
}

#[tokio::test]
async fn import_copy_move_and_upgrade_preserve_identity_and_roll_back_on_failure() {
    let f = Fixture::new(true).await;
    f.enable().await;
    let source = f.dir.path().join("source.cbz");
    cbz(&source, b"new");
    assert_eq!(f.import(&source, "COPY", "copy", None).await, 202);
    assert!(source.exists() && f.series.join("copy.cbz").exists());
    assert_eq!(f.import(&source, "COPY", "copy", None).await, 409);
    assert_eq!(f.import(&source, "MOVE", "moved", None).await, 202);
    assert!(!source.exists() && f.series.join("moved.cbz").exists());
    sqlx::query("INSERT INTO read_progress(book_id,user_id,page) VALUES ('book','admin',4)")
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
    cbz(&source, b"upgrade");
    assert_eq!(f.import(&source, "COPY", "book", Some("book")).await, 202);
    assert_eq!(fs::read(&source).unwrap(), fs::read(&f.book).unwrap());
    assert_eq!(
        f.import(&source, "COPY", "changed", Some("book")).await,
        202
    );
    assert!(!f.book.exists() && f.series.join("changed.cbz").exists());
    let path: String = sqlx::query_scalar("SELECT path FROM book WHERE id='book'")
        .fetch_one(&f.state.pools.reader)
        .await
        .unwrap();
    assert!(path.ends_with("/changed.cbz"));
    let progress: i64 = sqlx::query_scalar("SELECT page FROM read_progress WHERE book_id='book'")
        .fetch_one(&f.state.pools.reader)
        .await
        .unwrap();
    assert_eq!(progress, 4);
    assert_eq!(
        f.import(&f.series.join("copy.cbz"), "COPY", "from-library", None)
            .await,
        400
    );
    assert_eq!(f.import(&source, "COPY", "../escape", None).await, 400);
    assert!(!f.series.parent().unwrap().join("escape.cbz").exists());

    let sidecar = source.with_extension("png");
    fs::write(&sidecar, b"artwork").unwrap();
    let obstruction = f.series.join("blocked.png");
    fs::create_dir(&obstruction).unwrap();
    assert_eq!(f.import(&source, "MOVE", "blocked", None).await, 403);
    assert!(!f.series.join("blocked.cbz").exists());
    assert!(source.exists() && sidecar.exists());
    fs::remove_dir(&obstruction).unwrap();

    assert_eq!(f.import(&source, "HARDLINK", "linked", None).await, 202);
    assert_eq!(fs::read(f.series.join("linked.png")).unwrap(), b"artwork");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            fs::metadata(&source).unwrap().ino(),
            fs::metadata(f.series.join("linked.cbz")).unwrap().ino()
        );
    }

    sqlx::query(
        "CREATE TRIGGER fail_w6a BEFORE INSERT ON book
                 WHEN new.name='failure' BEGIN SELECT RAISE(ABORT,'synthetic failure'); END",
    )
    .execute(&f.state.pools.writer)
    .await
    .unwrap();
    assert_eq!(f.import(&source, "MOVE", "failure", None).await, 500);
    assert!(source.exists());
    let mut names: Vec<_> = fs::read_dir(&f.series)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "changed.cbz",
            "copy.cbz",
            "linked.cbz",
            "linked.png",
            "moved.cbz"
        ]
        .map(std::ffi::OsString::from)
    );
}

#[tokio::test]
async fn import_creates_a_new_series_folder_or_leaves_nothing_behind() {
    const URL: &str = "/api/rr/v1/libraries/lib/import-series";
    for (global, library) in [(false, false), (false, true), (true, false)] {
        let f = Fixture::new(global).await;
        if library {
            f.enable().await;
        }
        let source = f.dir.path().join("incoming.cbz");
        cbz(&source, b"incoming");
        let body = json!({"copyMode":"COPY","name":"New","books":[{"sourceFile":source}]});
        assert_eq!(f.request("POST", URL, body).await.status(), 403);
        assert!(!f.dir.path().join("shelf/New").exists());
    }

    let f = Fixture::new(true).await;
    f.enable().await;
    let shelf = f.dir.path().join("shelf");
    let source = f.dir.path().join("incoming.cbz");
    cbz(&source, b"incoming");
    let send = |name: &str, mode: &str| {
        let body = json!({"copyMode":mode,"name":name,"books":[{"sourceFile":source}]});
        f.request("POST", URL, body)
    };

    let created = send("新作 2", "COPY").await;
    assert_eq!(created.status(), 201);
    let id = json_body(created).await["seriesId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        fs::read(shelf.join("新作 2/incoming.cbz")).unwrap(),
        fs::read(&source).unwrap()
    );
    let row: (String, String, i64, String) = sqlx::query_as(
        "SELECT s.library_id,s.path,s.book_count,m.title FROM series s
         JOIN series_metadata m ON m.series_id=s.id WHERE s.id=?",
    )
    .bind(&id)
    .fetch_one(&f.state.pools.reader)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "lib".into(),
            shelf.join("新作 2").to_str().unwrap().into(),
            1,
            "新作 2".into()
        )
    );

    for name in [
        "",
        " ",
        " padded",
        "padded ",
        ".",
        "..",
        ".hidden",
        "dots.",
        "a/b",
        "../escape",
        "/abs",
        "a\\b",
        "a:b",
        "nul",
        "Com1.txt",
        "@eaDir",
        "#recycle",
        "line\nbreak",
        "zero\0byte",
    ] {
        assert_eq!(send(name, "COPY").await.status(), 400, "{name:?}");
    }
    assert_eq!(send(&"长".repeat(86), "COPY").await.status(), 400);
    assert!(!f.dir.path().join("escape").exists());

    // Existing folders, links and catalogued paths are never adopted.
    fs::create_dir(shelf.join("Empty")).unwrap();
    for name in ["Series", "新作 2", "Empty"] {
        assert_eq!(send(name, "COPY").await.status(), 409, "{name}");
    }
    assert!(shelf.join("Empty").exists());
    assert!(!f.series.join("incoming.cbz").exists());
    sqlx::query("UPDATE series SET path=? WHERE id='series'")
        .bind(shelf.join("Offline").to_str().unwrap())
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
    assert_eq!(send("Offline", "COPY").await.status(), 409);
    #[cfg(unix)]
    {
        let outside = f.dir.path().join("outside");
        std::os::unix::fs::symlink(&outside, shelf.join("Link")).unwrap();
        assert_eq!(send("Link", "COPY").await.status(), 409);
        assert!(!outside.exists());
    }

    sqlx::query("INSERT INTO library_exclusion(library_id,pattern) VALUES ('lib','skipme')")
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
    assert_eq!(send("A SkipMe B", "COPY").await.status(), 400);

    // Failures after the folder exists remove it again, and keep the source.
    sqlx::query(
        "CREATE TRIGGER fail_new BEFORE INSERT ON book
         WHEN new.name='incoming' BEGIN SELECT RAISE(ABORT,'synthetic failure'); END",
    )
    .execute(&f.state.pools.writer)
    .await
    .unwrap();
    assert_eq!(send("Failed", "MOVE").await.status(), 500);
    assert!(source.exists() && !shelf.join("Failed").exists());
    let body = json!({"copyMode":"COPY","name":"Missing","books":[
        {"sourceFile":f.dir.path().join("absent.cbz")}]});
    assert_eq!(f.request("POST", URL, body).await.status(), 404);
    assert!(!shelf.join("Missing").exists());
    let body = json!({"copyMode":"COPY","name":"None","books":[]});
    assert_eq!(f.request("POST", URL, body).await.status(), 400);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM series")
        .fetch_one(&f.state.pools.reader)
        .await
        .unwrap();
    assert_eq!(count, 2);

    let body = json!({"copyMode":"COPY","name":"Other","books":[{"sourceFile":source}]});
    let response = f
        .request(
            "POST",
            "/api/rr/v1/libraries/none/import-series",
            body.clone(),
        )
        .await;
    assert_eq!(response.status(), 404);
    sqlx::query("DELETE FROM user_role WHERE role='ADMIN'")
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
    let app = build_app_router(f.state.clone());
    let request = Request::builder()
        .method("POST")
        .uri(URL)
        .header("X-API-Key", KEY)
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    assert_eq!(app.oneshot(request).await.unwrap().status(), 403);
    assert!(!shelf.join("Other").exists());
}

#[tokio::test]
async fn transient_preview_never_registers_a_catalog_book() {
    let f = Fixture::new(false).await;
    let incoming = f.dir.path().join("incoming");
    fs::create_dir(&incoming).unwrap();
    let path = incoming.join("preview.cbz");
    let png = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0,
    ];
    cbz(&path, &png);
    let original = fs::read(&path).unwrap();
    let rows = json_body(
        f.request("POST", "/api/v1/transient-books", json!({"path":incoming}))
            .await,
    )
    .await;
    let id = rows[0]["id"].as_str().unwrap();
    assert_eq!(rows[0]["status"], "UNKNOWN");
    let page = format!("/api/v1/transient-books/{id}/pages/1");
    assert_eq!(f.request("GET", &page, Value::Null).await.status(), 404);
    let analyzed = json_body(
        f.request(
            "POST",
            &format!("/api/v1/transient-books/{id}/analyze"),
            Value::Null,
        )
        .await,
    )
    .await;
    assert_eq!(analyzed["status"], "READY");
    let response = f.request("GET", &page, Value::Null).await;
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .as_ref(),
        png
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book")
        .fetch_one(&f.state.pools.reader)
        .await
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(fs::read(path).unwrap(), original);
}

const DUPLICATE: &str = "/api/rr/v1/admin/duplicates/book/file";

async fn duplicate_fixture() -> (Fixture, PathBuf) {
    let f = Fixture::new(true).await;
    f.enable().await;
    let kept = f.series.join("kept.cbz");
    fs::copy(&f.book, &kept).unwrap();
    sqlx::query(
        "INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
         VALUES ('kept','series','lib','kept',?,'2026-01-01'),
                ('third','series','lib','third','/missing/third.cbz','2026-01-01')",
    )
    .bind(kept.to_str().unwrap())
    .execute(&f.state.pools.writer)
    .await
    .unwrap();
    sqlx::query("UPDATE book SET file_size=?,file_hash='same'")
        .bind(i64::try_from(fs::metadata(&kept).unwrap().len()).unwrap())
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
    for user in ["a", "b", "c", "d", "e"] {
        f.state
            .auth_repo
            .create_user(
                user,
                &format!("{user}@example.invalid"),
                "unused",
                &[Role::FileDownload],
                true,
            )
            .await
            .unwrap();
    }
    sqlx::raw_sql(
        r#"INSERT INTO read_progress(user_id,book_id,page,completed,read_at) VALUES
            ('a','book',5,0,'2026-01-01T00:00:00Z'),
            ('b','book',2,0,'2026-03-01T00:00:00Z'),('b','kept',9,1,'2026-01-01T00:00:00Z'),
            ('c','book',9,1,'2026-01-01T00:00:00Z'),('c','kept',3,0,'2026-03-01T00:00:00Z'),
            ('d','book',7,0,'2026-01-01T00:00:00Z'),('d','kept',4,0,'2026-03-01T00:00:00Z'),
            ('e','book',4,0,'2026-01-01T00:00:00Z'),('e','kept',4,0,'2026-03-01T00:00:00Z');
        INSERT INTO user_book_state(user_id,book_id,favorite,hidden,want,updated_at) VALUES
            ('a','book',1,1,0,'2026-01-01T00:00:00.000Z'),
            ('b','book',1,1,0,'2026-01-01T00:00:00.000Z'),
            ('b','kept',0,0,1,'2026-02-01T00:00:00.000Z'),
            ('c','book',0,0,0,'2026-03-01T00:00:00.000Z'),
            ('c','kept',1,1,1,'2026-02-01T00:00:00.000Z');
        INSERT INTO pinned_page(user_id,book_id,page) VALUES
            ('a','book',1),('a','book',2),('a','kept',2);
        INSERT INTO read_event(id,user_id,book_id,started_at,ended_at)
            VALUES ('event','a','book','2026-01-01','2026-01-01');
        INSERT INTO readlist(id,name,book_count) VALUES ('one','one',2),('both','both',3);
        INSERT INTO readlist_book(readlist_id,book_id,position) VALUES
            ('one','book',0),('one','third',1),
            ('both','book',0),('both','third',1),('both','kept',2);
        INSERT INTO user_pref(user_id,key,value) VALUES
            ('a','epub.annotations.book','[{"id":"x"}]'),
            ('b','epub.annotations.book','[{"id":"x","note":"old"},{"id":"y"}]'),
            ('b','epub.annotations.kept','[{"id":"x","note":"keep"}]'),
            ('d','epub.annotations.book',
             '[{"id":"one","k":"h","note":"old","locator":{"href":"c"}},{"id":"two","k":"b","locator":{"href":"c"}}]'),
            ('d','epub.annotations.kept','[{"id":"one","k":"h","note":"keep","locator":{"href":"c"}}]');
        INSERT INTO epub_annotation(user_id,book_id,id,data)
            VALUES ('e','book','row','{"id":"row","note":"stored"}');"#,
    )
    .execute(&f.state.pools.writer)
    .await
    .unwrap();
    (f, kept)
}

async fn rows(f: &Fixture, sql: &str) -> Vec<String> {
    sqlx::query_scalar(sql)
        .fetch_all(&f.state.pools.reader)
        .await
        .unwrap()
}

const PROGRESS: &str =
    "SELECT user_id||':'||book_id||':'||page||':'||completed FROM read_progress ORDER BY 1";

#[tokio::test]
async fn deleting_a_duplicate_moves_every_users_state_to_the_kept_copy() {
    let (f, kept) = duplicate_fixture().await;
    let path = format!("{DUPLICATE}?keepBookId=kept");
    assert_eq!(f.request("DELETE", &path, Value::Null).await.status(), 202);
    assert!(!f.book.exists() && kept.exists());
    assert_eq!(
        rows(&f, PROGRESS).await,
        [
            "a:kept:5:0",
            "b:kept:9:1",
            "c:kept:9:1",
            "d:kept:7:0",
            "e:kept:4:0"
        ]
    );
    assert_eq!(
        rows(
            &f,
            "SELECT user_id||':'||book_id||':'||favorite||hidden||want FROM user_book_state ORDER BY 1"
        )
        .await,
        ["a:kept:100", "b:kept:101", "c:kept:111"]
    );
    assert_eq!(
        rows(
            &f,
            "SELECT book_id||':'||page FROM pinned_page ORDER BY page"
        )
        .await,
        ["kept:1", "kept:2"]
    );
    assert_eq!(rows(&f, "SELECT book_id FROM read_event").await, ["kept"]);
    assert_eq!(
        rows(
            &f,
            "SELECT readlist_id||':'||book_id||':'||position FROM readlist_book
             ORDER BY readlist_id DESC,position"
        )
        .await,
        ["one:kept:0", "one:third:1", "both:third:1", "both:kept:2"]
    );
    assert_eq!(
        rows(&f, "SELECT id||':'||book_count FROM readlist ORDER BY 1").await,
        ["both:2", "one:2"]
    );
    assert_eq!(
        rows(
            &f,
            "SELECT user_id||':'||key||':'||json_array_length(value)||':'||
             coalesce(json_extract(value,'$[0].note'),'')
             FROM user_pref WHERE key LIKE 'epub.annotations.%' ORDER BY 1"
        )
        .await,
        [
            "a:epub.annotations.kept:1:",
            "b:epub.annotations.kept:2:keep"
        ]
    );
    assert_eq!(
        rows(
            &f,
            "SELECT user_id||':'||book_id||':'||id||':'||coalesce(json_extract(data,'$.note'),'')
             FROM epub_annotation ORDER BY 1"
        )
        .await,
        ["d:kept:one:keep", "d:kept:two:", "e:kept:row:stored"]
    );
    assert_eq!(
        rows(&f, "SELECT id FROM book WHERE deleted_at IS NOT NULL").await,
        ["book"]
    );
}

#[tokio::test]
async fn duplicate_state_stays_put_when_the_pair_or_caller_is_rejected() {
    let (f, _) = duplicate_fixture().await;
    let before = rows(&f, PROGRESS).await;
    let path = format!("{DUPLICATE}?keepBookId=kept");
    f.state
        .auth_repo
        .insert_api_key("reader", "a", &sha512_hex("reader-key"), "fixture")
        .await
        .unwrap();
    let denied = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(&path)
                .header("X-API-Key", "reader-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);
    // Itself, an unknown book, and a copy whose file is gone.
    for keep in ["book", "unknown", "third"] {
        let path = format!("{DUPLICATE}?keepBookId={keep}");
        assert_eq!(f.request("DELETE", &path, Value::Null).await.status(), 409);
    }
    for change in [
        "UPDATE book SET file_hash='other' WHERE id='kept'",
        "UPDATE book SET file_hash=''",
        "UPDATE book SET file_hash='same',file_size=file_size+1",
        "UPDATE book SET file_size=file_size-1,
         deleted_at=CASE WHEN id='kept' THEN '2026-01-01' END",
    ] {
        sqlx::query(change)
            .execute(&f.state.pools.writer)
            .await
            .unwrap();
        assert_eq!(
            f.request("DELETE", &path, Value::Null).await.status(),
            409,
            "{change}"
        );
    }
    // Two records of one file.
    sqlx::query("UPDATE book SET deleted_at=NULL,path=? WHERE id='kept'")
        .bind(f.book.to_str().unwrap())
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
    assert_eq!(f.request("DELETE", &path, Value::Null).await.status(), 409);
    assert!(f.book.exists());
    assert_eq!(rows(&f, PROGRESS).await, before);
}

#[tokio::test]
async fn failed_duplicate_delete_restores_the_file_and_moves_nothing() {
    let (f, kept) = duplicate_fixture().await;
    let before = rows(&f, PROGRESS).await;
    sqlx::raw_sql(
        "CREATE TRIGGER fail_delete BEFORE UPDATE OF deleted_at ON book BEGIN
           SELECT RAISE(ABORT,'synthetic failure'); END",
    )
    .execute(&f.state.pools.writer)
    .await
    .unwrap();
    let path = format!("{DUPLICATE}?keepBookId=kept");
    assert_eq!(f.request("DELETE", &path, Value::Null).await.status(), 500);
    assert!(f.book.exists() && kept.exists());
    assert_eq!(rows(&f, PROGRESS).await, before);
}

#[tokio::test]
async fn deleting_without_a_kept_copy_moves_nothing() {
    for path in ["/api/v1/books/book/file?keepBookId=kept", DUPLICATE] {
        let (f, _) = duplicate_fixture().await;
        let before = rows(&f, PROGRESS).await;
        assert_eq!(f.request("DELETE", path, Value::Null).await.status(), 202);
        assert!(!f.book.exists());
        assert_eq!(rows(&f, PROGRESS).await, before);
    }
}
