use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_imaging::{FileStamp, ImageSource};
use komga_server::auth::sha512_hex;
use komga_server::{AppState, build_app_router};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tower::ServiceExt;

const KEY: &str = "generated-m3-admin-key";
const READER_KEY: &str = "generated-m3-reader-key";

async fn get(
    router: &axum::Router,
    path: &str,
    key: Option<&str>,
    etag: Option<&str>,
) -> axum::response::Response {
    let mut request = Request::get(path).header(header::ACCEPT_ENCODING, "gzip");
    if let Some(key) = key {
        request = request.header("X-API-Key", key);
    }
    if let Some(etag) = etag {
        request = request.header(header::IF_NONE_MATCH, etag);
    }
    router
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn fixture() -> (tempfile::TempDir, AppState, String, String, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    let root = dir.path().join("books");
    let png = dir.path().join("page.png");
    fs::create_dir(&root).unwrap();
    assert!(
        Command::new("python3")
            .args([
                "-B",
                "-c",
                "
import sys, zipfile
from pathlib import Path
from generate import PNG
Path(sys.argv[2]).write_bytes(PNG)
with zipfile.ZipFile(sys.argv[1], 'w', zipfile.ZIP_DEFLATED) as book:
    book.writestr('002.png', PNG)
    book.writestr('001.png', PNG)
"
            ])
            .env("PYTHONPATH", fixtures)
            .arg(root.join("book.cbz"))
            .arg(&png)
            .status()
            .unwrap()
            .success()
    );
    let mut cfg = AppConfig::default();
    cfg.database.path = dir.path().join("test.sqlite");
    cfg.storage.cache_dir = dir.path().join("cache");
    cfg.worker.heavy_permits = 1;
    cfg.worker.raw_image_permits = 4;
    let pools = DbPools::connect(&cfg.database).await.unwrap();
    let state = AppState::new(cfg, pools);
    for (id, key, roles) in [
        ("admin", KEY, vec![Role::Admin]),
        ("reader", READER_KEY, vec![Role::PageStreaming]),
    ] {
        state
            .auth_repo
            .create_user(id, &format!("{id}@example.invalid"), "unused", &roles, true)
            .await
            .unwrap();
        state
            .auth_repo
            .insert_api_key(&format!("key-{id}"), id, &sha512_hex(key), "fixture")
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO library (id,name,root) VALUES ('lib','fixture',?)")
        .bind(root.to_str().unwrap())
        .execute(&state.pools.writer)
        .await
        .unwrap();
    state.jobs.request_scan("lib", false).await.unwrap();
    while state
        .jobs
        .run_once(|claim| state.scanner.execute(claim))
        .await
        .unwrap()
    {}
    let (book, series) = sqlx::query_as("SELECT id,series_id FROM book")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    (dir, state, book, series, fs::read(png).unwrap())
}

#[tokio::test]
async fn cbz_pages_are_streamed_and_require_authenticated_admin() {
    let (_dir, state, book, _, original) = fixture().await;
    let router = build_app_router(state);
    let path = format!("/api/rr/v1/books/{book}/pages/1");
    assert_eq!(
        get(&router, &path, None, None).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&router, &path, Some(READER_KEY), None).await.status(),
        StatusCode::FORBIDDEN
    );
    let response = get(&router, &path, Some(KEY), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
    assert!(!response.headers().contains_key(header::CONTENT_ENCODING));
    let etag = response.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        original
    );
    assert_eq!(
        get(&router, &path, Some(KEY), Some(&etag)).await.status(),
        StatusCode::NOT_MODIFIED
    );
    let missing = format!("/api/rr/v1/books/{book}/pages/42");
    assert_eq!(
        get(&router, &missing, Some(KEY), None).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
#[ignore = "requires the actual libvips shared library"]
async fn book_and_series_covers_and_thumbnails_are_cached_and_versioned() {
    let (dir, state, book, series, _) = fixture().await;
    let router = build_app_router(state.clone());
    let cover = format!("/api/rr/v1/books/{book}/thumbnail");
    let series_cover = format!("/api/rr/v1/series/{series}/thumbnail");
    let page_thumbnail = format!("/api/rr/v1/books/{book}/pages/1/thumbnail");

    let response = get(&router, &cover, Some(KEY), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/jpeg");
    let before = response.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let digest = before.trim_matches('"');
    let jpeg = response.into_body().collect().await.unwrap().to_bytes();
    assert!(jpeg.starts_with(&[0xff, 0xd8, 0xff]));
    let header = komga_archive::probe_image_reader(jpeg.as_ref())
        .unwrap()
        .unwrap();
    assert_eq!((header.width, header.height), (Some(1), Some(1)));
    let cached = dir
        .path()
        .join("cache/images-v1")
        .join(&digest[..2])
        .join(format!("{digest}.jpg"));
    assert_eq!(fs::read(cached).unwrap(), jpeg);

    let versioned = format!("{cover}?v={digest}");
    let response = get(&router, &versioned, Some(KEY), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        jpeg
    );
    assert_eq!(
        get(&router, &versioned, Some(KEY), Some(&before))
            .await
            .status(),
        StatusCode::NOT_MODIFIED
    );

    let response = get(&router, &series_cover, Some(KEY), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::ETAG], before);
    let response = get(&router, &page_thumbnail, Some(KEY), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_ne!(response.headers()[header::ETAG], before);

    let path = dir.path().join("books/book.cbz");
    assert!(
        Command::new("python3")
            .args([
                "-c",
                "
import sys, zipfile
with zipfile.ZipFile(sys.argv[1], 'a') as book:
    book.comment = b'the archive has changed'
"
            ])
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        get(&router, &versioned, Some(KEY), Some(&before))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    fs::write(
        dir.path().join("books/cover.webp"),
        hex::decode("524946461c000000574542505650384c0f0000002f000000000710fd8ffe0722a2ff0100")
            .unwrap(),
    )
    .unwrap();
    state.jobs.request_scan("lib", false).await.unwrap();
    while state
        .jobs
        .run_once(|claim| state.scanner.execute(claim))
        .await
        .unwrap()
    {}
    let response = get(&router, &cover, Some(KEY), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_ne!(response.headers()[header::ETAG], before);
    let page_cover = response.headers()[header::ETAG].clone();
    let response = get(&router, &series_cover, Some(KEY), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_ne!(response.headers()[header::ETAG], page_cover);
}

#[tokio::test]
async fn b1_settings_exposes_file_writes_to_admin_and_ignores_patch() {
    let (_dir, mut state, _, _, _) = fixture().await;
    for enabled in [false, true] {
        std::sync::Arc::make_mut(&mut state.config)
            .storage
            .allow_file_writes = enabled;
        let router = build_app_router(state.clone());
        let path = "/api/v1/settings";
        assert_eq!(
            get(&router, path, None, None).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let get_settings = |key| {
            router.clone().oneshot(
                Request::get(path)
                    .header("X-API-Key", key)
                    .body(Body::empty())
                    .unwrap(),
            )
        };
        let public = get_settings(READER_KEY).await.unwrap();
        assert_eq!(public.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&public.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert!(body.get("allowFileWrites").is_none());
        let patch = router
            .clone()
            .oneshot(
                Request::patch(path)
                    .header("X-API-Key", KEY)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({"allowFileWrites": !enabled}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(patch.status(), StatusCode::NO_CONTENT);
        let admin = get_settings(KEY).await.unwrap();
        assert_eq!(admin.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&admin.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(body["allowFileWrites"], enabled);
    }
}

async fn occupy_raw_streams(
    dir: &Path,
    state: &AppState,
) -> Vec<tokio::sync::mpsc::Receiver<Result<axum::body::Bytes, komga_imaging::ImageError>>> {
    let file = dir.join("large-page.png");
    let large = fs::File::create(&file).unwrap();
    large.set_len(8 * 1024 * 1024).unwrap();
    let stamp = FileStamp::observed(&large.metadata().unwrap()).unwrap();
    let source = ImageSource::sidecar(file, stamp, "image/png".into());
    let mut streams = Vec::new();
    for _ in 0..state.imaging.raw_image_permits() {
        // An unread stream keeps its permit while its bounded channel fills.
        streams.push(state.imaging.raw(source.clone()).await.unwrap());
    }
    streams
}

#[tokio::test]
async fn b1_page_waits_for_raw_capacity_then_streams() {
    let (dir, state, book, _, original) = fixture().await;
    let mut streams = occupy_raw_streams(dir.path(), &state).await;
    let router = build_app_router(state);
    let path = format!("/api/rr/v1/books/{book}/pages/1");
    let mut request = std::pin::pin!(get(&router, &path, Some(KEY), None));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut request)
            .await
            .is_err()
    );
    drop(streams.pop().unwrap());
    let response = tokio::time::timeout(Duration::from_secs(2), &mut request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        original
    );
}

#[tokio::test]
async fn b1_page_returns_retry_after_when_raw_capacity_stays_full() {
    let (dir, state, book, _, _) = fixture().await;
    let _streams = occupy_raw_streams(dir.path(), &state).await;
    let router = build_app_router(state);
    let path = format!("/api/rr/v1/books/{book}/pages/1");
    let start = std::time::Instant::now();
    let response =
        tokio::time::timeout(Duration::from_secs(6), get(&router, &path, Some(KEY), None))
            .await
            .unwrap();
    assert!(start.elapsed() >= Duration::from_secs(3));
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
}

#[tokio::test]
async fn b1_converted_page_times_out_waiting_for_heavy_capacity() {
    let (_dir, state, book, _, _) = fixture().await;
    let gate = state.heavy_gate.clone();
    let _blocked = gate.semaphore().try_acquire().unwrap();
    let router = build_app_router(state);
    let path = format!("/api/rr/v1/books/{book}/pages/1?w=300");
    let response =
        tokio::time::timeout(Duration::from_secs(6), get(&router, &path, Some(KEY), None))
            .await
            .expect("the page queue should time out while the heavy gate is occupied");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
}
