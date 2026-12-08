use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, time::Instant};
use tower::ServiceExt;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const ADMIN_KEY: &str = "g2a-admin-key";
const USER_KEY: &str = "g2a-user-key";

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1_u32;
    let mut s2 = 0_u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let mut crc_buf = Vec::with_capacity(4 + payload.len());
    crc_buf.extend_from_slice(kind);
    crc_buf.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

fn make_gray_png(width: u32, height: u32, pixel_fn: impl Fn(usize, usize) -> u8) -> Vec<u8> {
    let row_bytes = (width as usize) + 1;
    let mut raw = vec![0_u8; row_bytes * (height as usize)];
    for y in 0..height as usize {
        raw[y * row_bytes] = 0;
        for x in 0..width as usize {
            raw[y * row_bytes + 1 + x] = pixel_fn(x, y);
        }
    }
    let mut zlib = Vec::new();
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = idx + 1 == chunks.len();
        zlib.push(u8::from(is_last));
        let len = chunk.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::from([137_u8, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn make_solid_png(width: u32, height: u32, luma: u8) -> Vec<u8> {
    make_gray_png(width, height, |_, _| luma)
}

fn make_contrast_png(width: u32, height: u32) -> Vec<u8> {
    make_gray_png(width, height, |x, y| {
        if ((x / 4) + (y / 4)) % 2 == 0 {
            16
        } else {
            240
        }
    })
}

fn write_cbz(path: &Path, entries: &[(&str, &[u8])]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let file = fs::File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, data) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

fn write_epub_without_cover(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:11111111-2222-3333-4444-555555555555</dc:identifier>
    <dc:title>No Cover Novel</dc:title>
    <dc:language>en</dc:language>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#;
    let container = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let ch1 = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Ch1</title></head><body><p>Hello</p></body></html>"#;

    let file = fs::File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("mimetype", stored).unwrap();
    zip.write_all(b"application/epub+zip").unwrap();
    zip.start_file("META-INF/container.xml", stored).unwrap();
    zip.write_all(container.as_bytes()).unwrap();
    zip.start_file("OEBPS/content.opf", stored).unwrap();
    zip.write_all(opf.as_bytes()).unwrap();
    zip.start_file("OEBPS/ch1.xhtml", stored).unwrap();
    zip.write_all(ch1.as_bytes()).unwrap();
    zip.finish().unwrap();
}

struct TestApp {
    dir: tempfile::TempDir,
    state: AppState,
    app: Router,
}

impl TestApp {
    async fn new_with_config(mut config: AppConfig) -> Self {
        let dir = tempfile::tempdir().unwrap();
        config.database.path = dir.path().join("komga.sqlite");
        config.storage.cache_dir = dir.path().join("cache");
        config.storage.data_dir = dir.path().join("data");
        config.auth.upgrade_legacy_bcrypt = false;
        let pools = DbPools::connect(&config.database).await.unwrap();
        let state = AppState::new(config, pools);
        for (id, email, key, roles) in [
            (
                "admin",
                "admin@g2a.test",
                ADMIN_KEY,
                vec![Role::Admin, Role::PageStreaming, Role::FileDownload],
            ),
            (
                "reader",
                "reader@g2a.test",
                USER_KEY,
                vec![Role::PageStreaming, Role::FileDownload],
            ),
        ] {
            state
                .auth_repo
                .create_user(id, email, "unused", &roles, true)
                .await
                .unwrap();
            state
                .auth_repo
                .insert_api_key(&format!("key-{id}"), id, &sha512_hex(key), id)
                .await
                .unwrap();
        }
        let app = build_app_router(state.clone());
        Self { dir, state, app }
    }

    async fn new() -> Self {
        Self::new_with_config(AppConfig::default()).await
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(key) = key {
            req = req.header("X-API-Key", key);
        }
        let payload = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let resp = self
            .app
            .clone()
            .oneshot(req.body(payload).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
        };
        (status, value)
    }

    async fn get_bytes(&self, path: &str, key: &str) -> (StatusCode, Vec<u8>) {
        let req = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header("X-API-Key", key)
            .body(Body::empty())
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, bytes.to_vec())
    }

    async fn drain_jobs(&self) {
        while self
            .state
            .jobs
            .run_once(|claim| self.state.execute_job(claim))
            .await
            .unwrap()
        {}
    }
}

#[tokio::test]
async fn g2a_admin_endpoints_enforce_auth_and_handle_empty_db() {
    let app = TestApp::new().await;

    let endpoints = [
        (Method::GET, "/api/rr/v1/admin/checkup", None),
        (Method::GET, "/api/rr/v1/admin/media-problems", None),
        (Method::GET, "/api/rr/v1/admin/duplicates", None),
        (Method::GET, "/api/rr/v1/admin/missing-posters", None),
        (
            Method::POST,
            "/api/rr/v1/admin/missing-posters/backfill",
            None,
        ),
        (
            Method::POST,
            "/api/rr/v1/admin/missing-posters/regenerate",
            Some(json!({})),
        ),
        (Method::GET, "/api/rr/v1/admin/stats", None),
    ];

    for (method, path, body) in &endpoints {
        let (anon_status, _) = app.call(method.clone(), path, None, body.clone()).await;
        assert_eq!(
            anon_status,
            StatusCode::UNAUTHORIZED,
            "{method} {path} anon"
        );
        let (user_status, _) = app
            .call(method.clone(), path, Some(USER_KEY), body.clone())
            .await;
        assert_eq!(user_status, StatusCode::FORBIDDEN, "{method} {path} user");
    }

    let (st, checkup) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/checkup",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(checkup["mediaProblems"]["total"], 0);
    assert_eq!(checkup["duplicateFiles"]["confirmedGroups"], 0);
    assert_eq!(checkup["duplicateFiles"]["pendingGroups"], 0);
    assert_eq!(checkup["missingPosters"]["total"], 0);
    assert_eq!(checkup["unavailableLibraries"], 0);
    assert_eq!(checkup["fullHashProgress"]["total"], 0);

    let (st, media) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/media-problems",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(media["totalElements"], 0);
    assert_eq!(media["content"], json!([]));

    let (st, dups) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/duplicates",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dups["totalElements"], 0);

    let (st, missing) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/missing-posters",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(missing["totalElements"], 0);

    let (st, stats) = app
        .call(Method::GET, "/api/rr/v1/admin/stats", Some(ADMIN_KEY), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stats["totals"]["bookCount"], 0);
    assert_eq!(stats["totals"]["seriesCount"], 0);
    assert_eq!(stats["libraries"], json!([]));
    assert_eq!(stats["formats"], json!([]));
    assert!(stats["process"]["uptimeSeconds"].is_number());
}

#[tokio::test]
async fn g2a_media_problems_and_compat_endpoint() {
    let app = TestApp::new().await;
    let lib_root = app.dir.path().join("lib1");
    let series_dir = lib_root.join("SeriesA");
    fs::create_dir_all(&series_dir).unwrap();

    let good_cbz = series_dir.join("good.cbz");
    write_cbz(&good_cbz, &[("01.png", &make_contrast_png(32, 48))]);
    let bad_cbz = series_dir.join("broken.cbz");
    fs::write(&bad_cbz, b"PK\x03\x04not a valid zip archive").unwrap();
    let unsup_cbz = series_dir.join("unsupported.cbz");
    fs::write(&unsup_cbz, b"not a zip archive").unwrap();
    let stale_cbz = series_dir.join("stale.cbz");
    write_cbz(&stale_cbz, &[("01.png", &make_contrast_png(32, 48))]);

    sqlx::query("INSERT INTO library(id,name,root) VALUES ('lib1','MainLib',?)")
        .bind(lib_root.to_str().unwrap())
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
    app.state.jobs.request_scan("lib1", false).await.unwrap();
    app.drain_jobs().await;

    // Mark stale.cbz as OUTDATED in DB
    sqlx::query(
        "UPDATE media SET status='OUTDATED', comment='Metadata outdated'
         WHERE book_id=(SELECT id FROM book WHERE name='stale')",
    )
    .execute(&app.state.pools.writer)
    .await
    .unwrap();

    // Compat endpoint remains intact.
    let (st, compat_err) = app
        .call(
            Method::GET,
            "/api/v1/books?media_status=ERROR&deleted=false",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(compat_err["totalElements"], 1);
    assert_eq!(compat_err["content"][0]["media"]["status"], "ERROR");

    // Checkup counts
    let (st, checkup) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/checkup",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(checkup["mediaProblems"]["error"], 1);
    assert_eq!(checkup["mediaProblems"]["unsupported"], 1);
    assert_eq!(checkup["mediaProblems"]["outdated"], 1);
    assert_eq!(checkup["mediaProblems"]["total"], 3);

    // Filter by status and pagination
    let (st, list_all) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/media-problems?status=all&size=2&page=0",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_all["totalElements"], 3);
    assert_eq!(list_all["totalPages"], 2);
    assert_eq!(list_all["content"].as_array().unwrap().len(), 2);

    let (st, list_outdated) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/media-problems?status=outdated&libraryId=lib1",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_outdated["totalElements"], 1);
    assert_eq!(list_outdated["content"][0]["libraryName"], "MainLib");

    // Modify good.cbz on disk without rescanning -> checkDisk=true detects staleOnDisk
    write_cbz(
        &good_cbz,
        &[
            ("01.png", &make_contrast_png(32, 48)),
            ("02.png", &make_contrast_png(32, 48)),
        ],
    );
    let (st, disk_outdated) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/media-problems?status=outdated&checkDisk=true",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(disk_outdated["totalElements"], 2);
    assert!(
        disk_outdated["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["staleOnDisk"] == true && item["name"] == "good")
    );
}

#[tokio::test]
async fn g2a_duplicates_confirmed_and_pending_with_recommendations() {
    let app = TestApp::new().await;
    let lib_root = app.dir.path().join("lib");
    let s1 = lib_root.join("S1");
    fs::create_dir_all(&s1).unwrap();

    sqlx::query("INSERT INTO library(id,name,root,hash_files) VALUES ('l1','Lib1',?,1)")
        .bind(lib_root.to_str().unwrap())
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO series(id,library_id,name,path,file_last_modified,book_count) VALUES ('s1','l1','S1',?,'2026-01-01T00:00:00Z',6)")
        .bind(s1.to_str().unwrap())
        .execute(&app.state.pools.writer)
        .await
        .unwrap();

    // Confirmed duplicate group (same file_size=1000, same file_hash='aaaa...')
    for (id, path, created, page) in [
        (
            "c1",
            "/lib/S1/a_very_long_folder_name/book.cbz",
            "2026-01-01T00:00:00Z",
            Some(12),
        ),
        ("c2", "/lib/S1/b.cbz", "2026-01-02T00:00:00Z", None),
    ] {
        sqlx::query(
            "INSERT INTO book(id,series_id,library_id,name,path,file_size,file_hash,file_fingerprint,file_last_modified,created_at)
             VALUES (?,'s1','l1',?,?,1000,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','fp-confirmed','2026-01-01T00:00:00Z',?)",
        )
        .bind(id)
        .bind(id)
        .bind(path)
        .bind(created)
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
        sqlx::query("INSERT INTO media(book_id,media_type,status,page_count) VALUES (?,'application/zip','READY',20)")
            .bind(id)
            .execute(&app.state.pools.writer)
            .await
            .unwrap();
        if let Some(p) = page {
            sqlx::query(
                "INSERT INTO read_progress(book_id,user_id,page,completed) VALUES (?,'admin',?,0)",
            )
            .bind(id)
            .bind(p)
            .execute(&app.state.pools.writer)
            .await
            .unwrap();
        }
    }

    // Pending duplicate group (same size=2000, same fingerprint='fp-pending', one missing file_hash)
    for (id, path, hash, created) in [
        (
            "p1",
            "/lib/S1/inbox/extra_long_copy.cbz",
            "",
            "2026-01-05T00:00:00Z",
        ),
        (
            "p2",
            "/lib/S1/clean.cbz",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "2026-01-05T00:00:00Z",
        ),
    ] {
        sqlx::query(
            "INSERT INTO book(id,series_id,library_id,name,path,file_size,file_hash,file_fingerprint,file_last_modified,created_at)
             VALUES (?,'s1','l1',?,?,2000,?,'fp-pending','2026-01-01T00:00:00Z',?)",
        )
        .bind(id)
        .bind(id)
        .bind(path)
        .bind(hash)
        .bind(created)
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
        sqlx::query("INSERT INTO media(book_id,media_type,status,page_count) VALUES (?,'application/zip','READY',15)")
            .bind(id)
            .execute(&app.state.pools.writer)
            .await
            .unwrap();
    }

    // False fingerprint collision: both have non-empty DIFFERENT file_hash -> must NOT appear in pending.
    for (id, hash) in [
        ("x1", "11111111111111111111111111111111"),
        ("x2", "22222222222222222222222222222222"),
    ] {
        sqlx::query(
            "INSERT INTO book(id,series_id,library_id,name,path,file_size,file_hash,file_fingerprint,file_last_modified)
             VALUES (?,'s1','l1',?,?,3000,?,'fp-collision','2026-01-01T00:00:00Z')",
        )
        .bind(id)
        .bind(id)
        .bind(format!("/lib/S1/{id}.cbz"))
        .bind(hash)
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
        sqlx::query("INSERT INTO media(book_id,media_type,status,page_count) VALUES (?,'application/zip','READY',10)")
            .bind(id)
            .execute(&app.state.pools.writer)
            .await
            .unwrap();
    }

    let (st, checkup) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/checkup",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(checkup["duplicateFiles"]["confirmedGroups"], 1);
    assert_eq!(checkup["duplicateFiles"]["confirmedBooks"], 2);
    assert_eq!(checkup["duplicateFiles"]["extraBytes"], 1000);
    assert_eq!(checkup["duplicateFiles"]["pendingGroups"], 1);
    assert_eq!(checkup["duplicateFiles"]["pendingBooks"], 2);
    assert_eq!(checkup["fullHashProgress"]["total"], 6);
    assert_eq!(checkup["fullHashProgress"]["hashed"], 5);
    assert_eq!(checkup["fullHashProgress"]["remaining"], 1);

    // Compat endpoint still returns only confirmed duplicates (c1, c2)
    let (st, compat_dups) = app
        .call(
            Method::GET,
            "/api/v1/books/duplicates",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(compat_dups["totalElements"], 2);

    let (st, confirmed) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/duplicates?status=confirmed",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(confirmed["totalElements"], 1);
    let grp = &confirmed["content"][0];
    assert_eq!(grp["recommendedKeepBookId"], "c1");
    assert_eq!(grp["copies"][0]["bookId"], "c1");
    assert_eq!(grp["copies"][0]["recommendedKeep"], true);
    assert_eq!(grp["copies"][0]["hasReadProgress"], true);

    let (st, pending) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/duplicates?status=pending",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pending["totalElements"], 1);
    // Equal created_at and no progress -> shorter path wins ('/lib/S1/clean.cbz')
    assert_eq!(pending["content"][0]["recommendedKeepBookId"], "p2");
}

#[tokio::test]
async fn g2a_blank_poster_detection_cache_skip_threshold_and_backfill() {
    let app = TestApp::new().await;
    let lib_root = app.dir.path().join("lib");
    let s_blank = lib_root.join("BlankSeries");
    let s_good = lib_root.join("GoodSeries");
    let s_fail = lib_root.join("FailSeries");
    let s_none = lib_root.join("NoneSeries");
    fs::create_dir_all(&s_blank).unwrap();
    fs::create_dir_all(&s_good).unwrap();
    fs::create_dir_all(&s_fail).unwrap();
    fs::create_dir_all(&s_none).unwrap();

    write_cbz(
        &s_blank.join("blank.cbz"),
        &[("01.png", &make_solid_png(64, 96, 255))],
    );
    write_cbz(
        &s_good.join("good.cbz"),
        &[("01.png", &make_contrast_png(64, 96))],
    );
    write_cbz(
        &s_fail.join("fail.cbz"),
        &[("01.png", b"\x89PNG\r\n\x1a\ncorrupt-payload")],
    );
    write_epub_without_cover(&s_none.join("nocover.epub"));

    sqlx::query("INSERT INTO library(id,name,root,scan_epub) VALUES ('lib','Lib',?,1)")
        .bind(lib_root.to_str().unwrap())
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
    app.state.jobs.request_scan("lib", false).await.unwrap();
    app.drain_jobs().await;

    let id_of = |name: &str| {
        let pool = app.state.pools.reader.clone();
        let name = name.to_owned();
        async move {
            sqlx::query_scalar::<_, String>("SELECT id FROM book WHERE name=?")
                .bind(name)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    let blank_id = id_of("blank").await;
    let good_id = id_of("good").await;
    let fail_id = id_of("fail").await;
    let none_id = id_of("nocover").await;

    // 1. Trigger thumbnail rendering for blank + good + fail
    let (st, _) = app
        .get_bytes(&format!("/api/v1/books/{blank_id}/thumbnail"), ADMIN_KEY)
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = app
        .get_bytes(&format!("/api/v1/books/{good_id}/thumbnail"), ADMIN_KEY)
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = app
        .get_bytes(&format!("/api/v1/books/{fail_id}/thumbnail"), ADMIN_KEY)
        .await;
    assert!(st.is_client_error() || st.is_server_error());

    let status_of = |id: String| {
        let pool = app.state.pools.reader.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>("SELECT poster_status FROM book WHERE id=?")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(status_of(blank_id.clone()).await.as_deref(), Some("BLANK"));
    assert_eq!(status_of(good_id.clone()).await.as_deref(), Some("OK"));
    assert_eq!(status_of(fail_id.clone()).await.as_deref(), Some("FAILED"));

    // 2. Existing cached thumbnails are NOT recomputed on cache hit.
    sqlx::query("UPDATE book SET poster_status=NULL WHERE id=?")
        .bind(&good_id)
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
    let (st, _) = app
        .get_bytes(&format!("/api/v1/books/{good_id}/thumbnail"), ADMIN_KEY)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(status_of(good_id.clone()).await, None);

    // 3. Backfill task computes missing poster_status for unchecked books (using disk cache when present).
    let (st, resp) = app
        .call(
            Method::POST,
            "/api/rr/v1/admin/missing-posters/backfill",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(resp["enqueued"], true);
    app.drain_jobs().await;
    assert_eq!(status_of(good_id.clone()).await.as_deref(), Some("OK"));
    // No-cover EPUB stays NULL (no source) and doesn't loop.
    assert_eq!(status_of(none_id.clone()).await, None);

    // 4. Missing posters list by kind & reason
    let (st, checkup) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/checkup",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(checkup["missingPosters"]["books"]["blank"], 1);
    assert_eq!(checkup["missingPosters"]["books"]["failed"], 1);
    assert_eq!(checkup["missingPosters"]["books"]["none"], 1);
    assert_eq!(checkup["missingPosters"]["books"]["total"], 3);
    assert_eq!(checkup["missingPosters"]["series"]["total"], 3);

    for (reason, expected_id) in [
        ("blank", &blank_id),
        ("failed", &fail_id),
        ("none", &none_id),
    ] {
        let (st, res) = app
            .call(
                Method::GET,
                &format!("/api/rr/v1/admin/missing-posters?kind=book&reason={reason}"),
                Some(ADMIN_KEY),
                None,
            )
            .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(res["totalElements"], 1);
        assert_eq!(res["content"][0]["bookId"], *expected_id);
        assert_eq!(res["content"][0]["reason"], reason);
    }

    let (st, series_res) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/missing-posters?kind=series&reason=blank",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(series_res["totalElements"], 1);

    // 4b. Regenerate endpoint enqueues jobs for FAILED + BLANK books
    let (st, regen_all) = app
        .call(
            Method::POST,
            "/api/rr/v1/admin/missing-posters/regenerate",
            Some(ADMIN_KEY),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(regen_all["enqueuedCount"], 2);
    // Clear queued regenerate jobs so fail.cbz doesn't log extra retries, then test single bookId.
    app.state.jobs.clear_queued().await.unwrap();
    let (st, regen_one) = app
        .call(
            Method::POST,
            "/api/rr/v1/admin/missing-posters/regenerate",
            Some(ADMIN_KEY),
            Some(json!({ "bookId": blank_id })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(regen_one["enqueuedCount"], 1);
    app.drain_jobs().await;
    assert_eq!(status_of(blank_id.clone()).await.as_deref(), Some("BLANK"));

    // 5. Configurable threshold: threshold=0.0 disables blank marking even on solid white PNG.
    let mut strict_cfg: AppConfig = serde_json::from_value(json!({
        "poster": {
            "blank_luma_stddev_threshold": 0.0,
            "backfill_interval_ms": 0
        }
    }))
    .unwrap();
    strict_cfg.database.path = Path::new("unused").to_path_buf();
    let app_strict = TestApp::new_with_config(strict_cfg).await;
    let strict_root = app_strict.dir.path().join("lib");
    write_cbz(
        &strict_root.join("S/solid.cbz"),
        &[("01.png", &make_solid_png(64, 96, 255))],
    );
    sqlx::query("INSERT INTO library(id,name,root) VALUES ('l','L',?)")
        .bind(strict_root.to_str().unwrap())
        .execute(&app_strict.state.pools.writer)
        .await
        .unwrap();
    app_strict
        .state
        .jobs
        .request_scan("l", false)
        .await
        .unwrap();
    app_strict.drain_jobs().await;
    let solid_id: String = sqlx::query_scalar("SELECT id FROM book WHERE name='solid'")
        .fetch_one(&app_strict.state.pools.reader)
        .await
        .unwrap();
    let (st, _) = app_strict
        .get_bytes(&format!("/api/v1/books/{solid_id}/thumbnail"), ADMIN_KEY)
        .await;
    assert_eq!(st, StatusCode::OK);
    let solid_status: Option<String> =
        sqlx::query_scalar("SELECT poster_status FROM book WHERE id=?")
            .bind(&solid_id)
            .fetch_one(&app_strict.state.pools.reader)
            .await
            .unwrap();
    assert_eq!(solid_status.as_deref(), Some("OK"));
}

#[tokio::test]
async fn g2a_stats_cache_formats_volumes_and_missing_root() {
    let app = TestApp::new().await;
    let existing_root = app.dir.path().join("existing_lib");
    write_cbz(
        &existing_root.join("Series/vol1.cbz"),
        &[
            ("01.png", &make_contrast_png(32, 48)),
            ("02.png", &make_contrast_png(32, 48)),
        ],
    );
    let missing_root = app.dir.path().join("nonexistent_volume_mount");

    sqlx::query("INSERT INTO library(id,name,root,last_scan_at,last_scan_status) VALUES ('l1','Existing',?,'2026-11-26T10:00:00Z','SUCCESS')")
        .bind(existing_root.to_str().unwrap())
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
    app.state.jobs.request_scan("l1", false).await.unwrap();
    app.drain_jobs().await;

    // Add a second library whose root does not exist -> volume statvfs returns None without failing.
    sqlx::query("INSERT INTO library(id,name,root,unavailable_at) VALUES ('l2','Offline',?,'2026-11-26T11:00:00Z')")
        .bind(missing_root.to_str().unwrap())
        .execute(&app.state.pools.writer)
        .await
        .unwrap();

    // Render one thumbnail so cache dir is non-empty
    let book_id: String = sqlx::query_scalar("SELECT id FROM book WHERE name='vol1'")
        .fetch_one(&app.state.pools.reader)
        .await
        .unwrap();
    let (st, _) = app
        .get_bytes(&format!("/api/v1/books/{book_id}/thumbnail"), ADMIN_KEY)
        .await;
    assert_eq!(st, StatusCode::OK);

    let (st, stats1) = app
        .call(Method::GET, "/api/rr/v1/admin/stats", Some(ADMIN_KEY), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stats1["cached"], false);
    assert_eq!(stats1["totals"]["bookCount"], 1);
    assert_eq!(stats1["totals"]["seriesCount"], 1);
    assert_eq!(stats1["totals"]["pageCount"], 2);
    assert!(stats1["totals"]["totalFileSizeBytes"].as_u64().unwrap() > 0);
    assert_eq!(stats1["libraries"].as_array().unwrap().len(), 2);
    assert_eq!(stats1["formats"][0]["mediaType"], "application/zip");
    assert_eq!(stats1["formats"][0]["bookCount"], 1);
    assert!(stats1["cache"]["sizeBytes"].as_u64().unwrap() > 0);
    assert_eq!(stats1["volumes"].as_array().unwrap().len(), 1);
    assert!(stats1["volumes"][0]["totalBytes"].as_u64().unwrap() > 0);
    assert!(stats1["process"]["rssBytes"].as_u64().unwrap() > 0);

    // Mutate DB directly: 60s cache should still serve the previous snapshot.
    sqlx::query("INSERT INTO series(id,library_id,name,path,file_last_modified,book_count) VALUES ('s-extra','l1','Extra','/x','2026-01-01T00:00:00Z',0)")
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
    let (st, stats2) = app
        .call(Method::GET, "/api/rr/v1/admin/stats", Some(ADMIN_KEY), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stats2["cached"], true);
    assert_eq!(stats2["generatedAt"], stats1["generatedAt"]);
    assert_eq!(stats2["totals"]["seriesCount"], 1);

    // ?refresh=true busts cache.
    let (st, stats3) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/stats?refresh=true",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stats3["cached"], false);
    assert_eq!(stats3["totals"]["seriesCount"], 2);
}

#[tokio::test]
async fn g2a_history_records_add_move_delete_and_thumbnail_changes() {
    let app = TestApp::new().await;
    let lib_root = app.dir.path().join("lib");
    let s1 = lib_root.join("SeriesOne");
    let src_cbz = s1.join("vol01.cbz");
    write_cbz(&src_cbz, &[("01.png", &make_contrast_png(40, 60))]);

    sqlx::query("INSERT INTO library(id,name,root) VALUES ('l1','Lib',?)")
        .bind(lib_root.to_str().unwrap())
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
    app.state.jobs.request_scan("l1", false).await.unwrap();
    app.drain_jobs().await;

    let (book_id, series_id): (String, String) =
        sqlx::query_as("SELECT id, series_id FROM book WHERE name='vol01'")
            .fetch_one(&app.state.pools.reader)
            .await
            .unwrap();

    // Move book on disk -> rescan records BookMoved
    let moved_cbz = s1.join("vol01_renamed.cbz");
    fs::rename(&src_cbz, &moved_cbz).unwrap();
    app.state.jobs.request_scan("l1", false).await.unwrap();
    app.drain_jobs().await;

    // Upload custom thumbnail via compat API -> records BookThumbnailChanged
    let png = make_contrast_png(40, 60);
    let boundary = "g2aboundary";
    let mut multipart = Vec::new();
    multipart.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"cover.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    multipart.extend_from_slice(&png);
    multipart.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let upload_req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/books/{book_id}/thumbnails?selected=true"))
        .header("X-API-Key", ADMIN_KEY)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(multipart))
        .unwrap();
    let upload_resp = app.app.clone().oneshot(upload_req).await.unwrap();
    assert_eq!(upload_resp.status(), StatusCode::OK);

    // Delete file on disk -> rescan records BookDeleted
    fs::remove_file(&moved_cbz).unwrap();
    app.state.jobs.request_scan("l1", false).await.unwrap();
    app.drain_jobs().await;

    let (st, history) = app
        .call(
            Method::GET,
            "/api/v1/history?size=20&sort=timestamp,desc",
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let rows = history["content"].as_array().unwrap();
    let types: Vec<&str> = rows.iter().filter_map(|r| r["type"].as_str()).collect();
    assert!(types.contains(&"BookAdded"), "types={types:?}");
    assert!(types.contains(&"BookMoved"), "types={types:?}");
    assert!(types.contains(&"BookThumbnailChanged"), "types={types:?}");
    assert!(types.contains(&"BookDeleted"), "types={types:?}");

    // Verify compat HistoricalEventDto shape
    let sample = &rows[0];
    assert!(sample["id"].is_string());
    assert!(sample["type"].is_string());
    assert!(sample["timestamp"].is_string());
    assert!(sample["properties"].is_object());
    let _ = series_id;
}

#[tokio::test]
#[ignore = "requires synthetic 5501-book database via KOMGA_G2A_BENCH_DB"]
async fn bench_g2a_checkup_and_stats_5501() {
    let db_path = std::env::var("KOMGA_G2A_BENCH_DB").expect("KOMGA_G2A_BENCH_DB must be set");
    let mut config = AppConfig::default();
    config.database.path = Path::new(&db_path).to_path_buf();
    config.storage.cache_dir = Path::new(&db_path).parent().unwrap().join("cache");
    let pools = DbPools::connect(&config.database).await.unwrap();
    let state = AppState::new(config, pools);
    state
        .auth_repo
        .create_user(
            "bench-admin",
            "bench@g2a.test",
            "unused",
            &[Role::Admin],
            true,
        )
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("bench-key", "bench-admin", &sha512_hex(ADMIN_KEY), "bench")
        .await
        .unwrap();
    let router = build_app_router(state.clone());

    let call_admin = |uri: &'static str| {
        let router = router.clone();
        async move {
            let t0 = Instant::now();
            let req = Request::builder()
                .method(Method::GET)
                .uri(uri)
                .header("X-API-Key", ADMIN_KEY)
                .body(Body::empty())
                .unwrap();
            let resp = router.oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            let dt = t0.elapsed();
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&bytes).unwrap();
            (dt, json)
        }
    };

    let (checkup_cold_dt, checkup_json) = call_admin("/api/rr/v1/admin/checkup").await;
    let (checkup_warm_dt, _) = call_admin("/api/rr/v1/admin/checkup").await;
    let (stats_cold_dt, stats_cold_json) = call_admin("/api/rr/v1/admin/stats").await;
    let (stats_warm_dt, stats_warm_json) = call_admin("/api/rr/v1/admin/stats").await;

    println!(
        "bench_5501 checkup_cold_ms={:.2} checkup_warm_ms={:.2} stats_cold_ms={:.2} stats_warm_ms={:.2} books={} series={}",
        checkup_cold_dt.as_secs_f64() * 1000.0,
        checkup_warm_dt.as_secs_f64() * 1000.0,
        stats_cold_dt.as_secs_f64() * 1000.0,
        stats_warm_dt.as_secs_f64() * 1000.0,
        stats_cold_json["totals"]["bookCount"],
        stats_cold_json["totals"]["seriesCount"],
    );
    assert!(
        checkup_cold_dt.as_millis() < 200,
        "checkup took {:?} (>= 200ms): {checkup_json}",
        checkup_cold_dt
    );
    assert_eq!(stats_warm_json["cached"], true);
    state.pools.close().await;
}

#[tokio::test]
async fn g5_stats_process_commit_and_series_readers() {
    let app = TestApp::new().await;
    let lib_root = app.dir.path().join("lib");
    let s1 = lib_root.join("SeriesReaders");
    write_cbz(
        &s1.join("vol01.cbz"),
        &[("01.png", &make_contrast_png(40, 60))],
    );

    sqlx::query("INSERT INTO library(id,name,root) VALUES ('l1','Lib',?)")
        .bind(lib_root.to_str().unwrap())
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
    app.state.jobs.request_scan("l1", false).await.unwrap();
    app.drain_jobs().await;

    let (series_id, book_id): (String, String) =
        sqlx::query_as("SELECT series_id, id FROM book LIMIT 1")
            .fetch_one(&app.state.pools.reader)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO read_progress(user_id, book_id, page, completed) VALUES ('admin', ?, 1, 0), ('reader', ?, 1, 1)",
    )
    .bind(&book_id)
    .bind(&book_id)
    .execute(&app.state.pools.writer)
    .await
    .unwrap();

    let (st, stats_json) = app
        .call(Method::GET, "/api/rr/v1/admin/stats", Some(ADMIN_KEY), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let commit = stats_json["process"]["commit"].as_str().unwrap_or("");
    assert!(
        !commit.is_empty() && commit != "unknown",
        "stats={stats_json}"
    );
    let build_time = stats_json["process"]["buildTime"].as_str().unwrap_or("");
    assert!(
        !build_time.is_empty() && build_time != "unknown",
        "stats={stats_json}"
    );

    let (st, readers_json) = app
        .call(
            Method::GET,
            &format!("/api/rr/v1/admin/series/{series_id}/readers"),
            Some(ADMIN_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(readers_json["readerCount"], 2);

    let (st, _) = app
        .call(
            Method::GET,
            &format!("/api/rr/v1/admin/series/{series_id}/readers"),
            Some(USER_KEY),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}
