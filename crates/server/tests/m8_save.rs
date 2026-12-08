use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{Path, State},
    http::{Method, Request, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::{AuthRepo, DbPools};
use komga_plugin::Compiler;
use komga_server::{AppState, auth::sha512_hex, build_app_router, m8_plugins::PluginTestOptions};
use serde_json::{Value, json};
use sha2::Digest;
use std::{
    collections::HashMap,
    fs,
    io::Read,
    net::SocketAddr,
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{net::TcpListener, task::JoinHandle};
use tower::ServiceExt;

const ADMIN: &str = "admin";
const READER: &str = "reader";
const RUST: &str = "fake-rust";
const ROOT: &str = "/api/rr/v1/sources";

fn key(user: &str) -> String {
    format!("synthetic-m86-key-{user}")
}

fn png() -> Vec<u8> {
    hex::decode(concat!(
        "89504e470d0a1a0a0000000d49484452000000100000001408020000000b002a20",
        "0000004a49444154789c95d0311180401004c1b3810d6c60636d60031b242be26db",
        "c130a095d356927333ba586c14a29076f4a397852cac19d520e92520eae947270a",
        "6948323a51cccbf5652f001b417eab04edb41070000000049454e44ae426082",
    ))
    .unwrap()
}

#[derive(Clone)]
struct SiteState {
    paths: Arc<Mutex<Vec<String>>>,
    gate: Arc<tokio::sync::Semaphore>,
}

struct Site {
    state: SiteState,
    address: SocketAddr,
    server: JoinHandle<()>,
}

impl Drop for Site {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Site {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = SiteState {
            paths: Arc::default(),
            gate: Arc::new(tokio::sync::Semaphore::new(1000)),
        };
        let app = Router::new()
            .route("/book/{id}", get(book))
            .route("/api/chapters/{id}", get(chapters))
            .route("/api/pages/{id}", get(pages))
            .route("/img/{id}", get(image))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                |State(state): State<SiteState>,
                 req: Request<Body>,
                 next: axum::middleware::Next| async move {
                    state
                        .paths
                        .lock()
                        .unwrap()
                        .push(req.uri().path().to_owned());
                    next.run(req).await
                },
            ))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            state,
            address,
            server,
        }
    }

    fn hosts(&self) -> HashMap<String, SocketAddr> {
        HashMap::from([("site.test".to_owned(), self.address)])
    }

    fn images(&self) -> usize {
        self.state
            .paths
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.starts_with("/img/"))
            .count()
    }
}

async fn book(Path(id): Path<String>) -> Html<String> {
    let title = if id == "evil" {
        "../a/b: <x> & \"y\""
    } else {
        "灯塔看守人"
    };
    let title = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    Html(format!(
        r#"<h1>{title}</h1><p class="sum">合成简介 &amp; 更多</p><a class="au">作者甲</a><i class="tag">海</i><b class="status">连载中</b>"#
    ))
}

async fn chapters(Path(_id): Path<String>) -> Json<Value> {
    Json(json!({"list": [
        {"id": "c1", "title": "第 1 话", "group": "卷一", "at": 1_700_000_000_i64},
        {"id": "c2", "title": "第 2 话", "group": "卷一", "at": 1_700_000_100_i64},
        {"id": "bad", "title": "第 3 话", "group": null, "at": null},
        {"id": "slow", "title": "第 4 话", "group": null, "at": null},
    ]}))
}

async fn pages(Path(id): Path<String>) -> Json<Value> {
    let tiles = json!([[0, 0, 0, 10, 16, 10], [0, 10, 0, 0, 16, 10]]);
    let plain = json!({"pages": [
        {"u": format!("/img/{id}-1"), "t": tiles},
        {"u": format!("/img/{id}-2"), "t": []},
    ]})
    .to_string();
    let ciphertext =
        cbc::Encryptor::<aes::Aes128>::new(b"fake-aes-key--16".into(), b"fake-aes-iv---16".into())
            .encrypt_padded_vec_mut::<Pkcs7>(plain.as_bytes());
    Json(
        json!({"md5": hex::encode(md5::Md5::digest(&ciphertext)), "data": STANDARD.encode(ciphertext)}),
    )
}

async fn image(Path(id): Path<String>, State(state): State<SiteState>) -> Response {
    if id == "bad-2" {
        return StatusCode::FORBIDDEN.into_response();
    }
    if id.starts_with("slow") {
        let _permit = state.gate.acquire().await.unwrap();
    }
    ([(header::CONTENT_TYPE, "image/png")], png()).into_response()
}

struct Harness {
    dir: TempDir,
    pools: DbPools,
    app: Router,
    state: AppState,
    library: PathBuf,
}

impl Harness {
    async fn new(site: &Site, global_writes: bool, library_writes: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("library");
        fs::create_dir_all(&library).unwrap();
        let mut config: AppConfig = serde_json::from_value(json!({
            "plugins": {"enabled": true, "secret_key": STANDARD.encode([7; 32])},
            "storage": {"allow_file_writes": global_writes},
        }))
        .unwrap();
        config.database.path = dir.path().join("fixture.sqlite");
        config.storage.data_dir = dir.path().join("data");
        config.storage.cache_dir = dir.path().join("cache");
        config.server.web_dist_dir = dir.path().join("web");
        let pools = DbPools::connect(&config.database).await.unwrap();
        let auth = AuthRepo::new(pools.clone());
        for (id, roles) in [
            (ADMIN, &[Role::Admin][..]),
            (READER, &[Role::PageStreaming][..]),
        ] {
            auth.create_user(id, &format!("{id}@example.test"), "unused", roles, true)
                .await
                .unwrap();
            auth.insert_api_key(id, id, &sha512_hex(&key(id)), "synthetic")
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO library(id,name,root,allow_file_writes) VALUES ('lib','shelf',?,?),('ro','read only',?,0)")
            .bind(library.to_str().unwrap())
            .bind(library_writes)
            .bind(dir.path().join("ro").to_str().unwrap())
            .execute(&pools.writer)
            .await
            .unwrap();
        let state = AppState::new(config, pools.clone());
        // Never depend on the free space of the machine running the tests.
        state.plugins_set_free_disk_for_test(Some(u64::MAX));
        let app = build_app_router(state.clone()).layer(Extension(PluginTestOptions {
            compiler: Compiler {
                program: env!("CARGO_BIN_EXE_komga-server").into(),
                args: vec!["--plugin-compile".into()],
            },
            test_hosts: site.hosts(),
        }));
        let h = Self {
            dir,
            pools,
            app,
            state,
            library,
        };
        h.install().await;
        h
    }

    async fn install(&self) {
        const BOUNDARY: &str = "synthetic-m86-parts";
        let manifest = include_str!("../../../plugins/fixtures/fake-rust.json");
        let wasm: &[u8] = include_bytes!("../../../plugins/fixtures/fake-rust.wasm");
        let mut body = Vec::new();
        for (name, bytes) in [("manifest", manifest.as_bytes()), ("wasm", wasm)] {
            body.extend_from_slice(
                format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"x\"\r\n\r\n").as_bytes(),
            );
            body.extend_from_slice(bytes);
            body.extend_from_slice(b"\r\n");
        }
        for (name, value) in [("consent", "true"), ("access", "all")] {
            body.extend_from_slice(
                format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
        let request = Request::post("/api/rr/v1/admin/plugins")
            .header("x-api-key", key(ADMIN))
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={BOUNDARY}"),
            )
            .body(Body::from(body))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    async fn call(
        &self,
        method: Method,
        uri: &str,
        user: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("x-api-key", key(user));
        let body = match body {
            Some(json) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn save(&self, item: &str, chapters: &[&str], extra: Value) -> (StatusCode, Value) {
        let mut body = json!({"libraryId": "lib", "item": item, "chapters": chapters});
        if let Value::Object(extra) = extra {
            body.as_object_mut().unwrap().extend(extra);
        }
        self.call(
            Method::POST,
            &format!("{ROOT}/{RUST}/save"),
            ADMIN,
            Some(body),
        )
        .await
    }

    /// Waits until no job is queued or running and returns the job list.
    async fn settle(&self) -> Vec<Value> {
        for _ in 0..200 {
            let (status, jobs) = self
                .call(Method::GET, &format!("{ROOT}/saves"), ADMIN, None)
                .await;
            assert_eq!(status, StatusCode::OK);
            let jobs = jobs.as_array().unwrap().clone();
            if jobs
                .iter()
                .all(|job| !matches!(job["state"].as_str(), Some("queued" | "running")))
            {
                return jobs;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("save jobs did not finish");
    }

    fn files(&self) -> Vec<PathBuf> {
        fn walk(dir: &FsPath, out: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.file_type().unwrap().is_dir() {
                    walk(&entry.path(), out);
                } else {
                    out.push(entry.path());
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.library, &mut out);
        out.sort();
        out
    }

    async fn books(&self) -> Vec<(String, String, String)> {
        sqlx::query_as("SELECT id,series_id,name FROM book WHERE deleted_at IS NULL ORDER BY name")
            .fetch_all(&self.pools.reader)
            .await
            .unwrap()
    }
}

fn zip_entries(path: &FsPath) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    (0..archive.len())
        .map(|i| {
            let mut file = archive.by_index(i).unwrap();
            assert_eq!(file.compression(), zip::CompressionMethod::Stored);
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            (file.name().unwrap().into_owned(), bytes)
        })
        .collect()
}

#[tokio::test]
async fn saves_a_chapter_as_cbz_and_appends_the_next_to_the_same_series() {
    let site = Site::start().await;
    let h = Harness::new(&site, true, true).await;
    let (status, writable) = h
        .call(
            Method::GET,
            &format!("{ROOT}/writable-libraries"),
            ADMIN,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(writable, json!([{"id": "lib", "name": "shelf"}]));

    let (status, body) = h.save("b1-0", &["c1"], json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let jobs = h.settle().await;
    assert_eq!(jobs[0]["state"], "done", "{jobs:?}");
    let files = h.files();
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(
        files[0].parent().unwrap().file_name().unwrap(),
        "灯塔看守人"
    );
    assert_eq!(files[0].extension().unwrap(), "cbz");
    let entries = zip_entries(&files[0]);
    let names: Vec<_> = entries.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["ComicInfo.xml", "0001.webp", "0002.png"]);
    assert_eq!(entries[2].1, png());
    let info = String::from_utf8(entries[0].1.clone()).unwrap();
    for part in [
        "<Series>灯塔看守人</Series>",
        "<Title>第 1 话</Title>",
        "<Writer>作者甲</Writer>",
        "<Summary>合成简介 &amp; 更多</Summary>",
        "<Manga>YesAndRightToLeft</Manga>",
        "<PageCount>2</PageCount>",
    ] {
        assert!(info.contains(part), "{part} in {info}");
    }
    let books = h.books().await;
    assert_eq!(books.len(), 1);

    let (status, _) = h.save("b1-0", &["c2"], json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    h.settle().await;
    let books = h.books().await;
    assert_eq!(books.len(), 2);
    assert_eq!(books[0].1, books[1].1, "same series");
    assert_eq!(h.files().len(), 2);

    let (_, chapters) = h
        .call(
            Method::GET,
            &format!("{ROOT}/{RUST}/chapters?item=b1-0"),
            ADMIN,
            None,
        )
        .await;
    let saved: Vec<_> = chapters
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["savedBookId"].is_string())
        .collect();
    assert_eq!(saved.len(), 2);
    let (_, item) = h
        .call(
            Method::GET,
            &format!("{ROOT}/{RUST}/item?item=b1-0"),
            ADMIN,
            None,
        )
        .await;
    assert_eq!(item["saved"], true);

    sqlx::query("UPDATE book SET deleted_at='2026-01-01T00:00:00Z' WHERE name LIKE '%1 话%'")
        .execute(&h.pools.writer)
        .await
        .unwrap();
    let (_, chapters) = h
        .call(
            Method::GET,
            &format!("{ROOT}/{RUST}/chapters?item=b1-0"),
            ADMIN,
            None,
        )
        .await;
    assert_eq!(
        chapters
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["savedBookId"].is_string())
            .count(),
        1
    );
}

#[tokio::test]
async fn writes_off_at_either_level_refuse_before_downloading() {
    for (global, library) in [(false, true), (true, false)] {
        let site = Site::start().await;
        let h = Harness::new(&site, global, library).await;
        let (_, writable) = h
            .call(
                Method::GET,
                &format!("{ROOT}/writable-libraries"),
                ADMIN,
                None,
            )
            .await;
        assert_eq!(writable, json!([]));
        let (status, body) = h.save("b1-0", &["c1"], json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], "not-writable");
        let (status, body) = h
            .call(
                Method::POST,
                &format!("{ROOT}/{RUST}/save"),
                ADMIN,
                Some(json!({"libraryId": "ro", "item": "b1-0", "chapters": ["c1"]})),
            )
            .await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("not-writable"))
        );
        assert_eq!(site.images(), 0);
        assert!(h.files().is_empty());
    }
}

#[tokio::test]
async fn a_failed_page_writes_nothing_into_the_library() {
    let site = Site::start().await;
    let h = Harness::new(&site, true, true).await;
    let (status, _) = h.save("b1-0", &["bad"], json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let jobs = h.settle().await;
    assert_eq!(jobs[0]["state"], "failed");
    assert_eq!(jobs[0]["error"], "bad-image");
    assert!(h.files().is_empty());
    assert!(h.books().await.is_empty());
    let leftovers: Vec<_> = fs::read_dir(h.dir.path().join("data/plugins/tmp"))
        .into_iter()
        .flatten()
        .collect();
    assert!(leftovers.is_empty());
}

#[tokio::test]
async fn saved_chapters_need_force_and_cancel_stops_queued_work() {
    let site = Site::start().await;
    let h = Harness::new(&site, true, true).await;
    h.save("b1-0", &["c1"], json!({})).await;
    h.settle().await;
    let (status, body) = h.save("b1-0", &["c1"], json!({})).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("already-saved"))
    );

    let gate = site.state.gate.clone();
    let held = gate.acquire_many(1000).await.unwrap();
    let (status, body) = h.save("b1-0", &["slow", "c2"], json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let queued = body.as_array().unwrap()[1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, _) = h
        .call(
            Method::DELETE,
            &format!("{ROOT}/saves/{queued}"),
            ADMIN,
            None,
        )
        .await;
    assert!(status.is_success());
    drop(held);
    let jobs = h.settle().await;
    let job = |id: &str| jobs.iter().find(|job| job["id"] == id).cloned();
    assert_eq!(
        job(&queued).map(|job| job["state"].clone()),
        Some(json!("cancelled"))
    );
    assert_eq!(h.books().await.len(), 2, "c1 and slow; c2 was cancelled");

    let (status, _) = h.save("b1-0", &["c1"], json!({"force": true})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let jobs = h.settle().await;
    assert!(
        jobs.iter()
            .filter(|job| job["chapter"] == "c1")
            .all(|job| job["state"] == "done")
    );
}

#[tokio::test]
async fn titles_are_made_safe_for_folders_and_names() {
    let site = Site::start().await;
    let h = Harness::new(&site, true, true).await;
    let (status, _) = h.save("evil", &["c1"], json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let jobs = h.settle().await;
    assert_eq!(jobs[0]["state"], "done", "{jobs:?}");
    let files = h.files();
    assert_eq!(files.len(), 1);
    let folder = files[0].parent().unwrap();
    assert_eq!(
        folder.parent().unwrap(),
        h.library.as_path(),
        "stays one level below the root"
    );
    let name = folder.file_name().unwrap().to_str().unwrap();
    assert!(
        !name.contains('/') && !name.contains("..") && !name.contains(':'),
        "{name}"
    );
}

#[tokio::test]
async fn low_disk_space_and_bad_requests_are_refused() {
    let site = Site::start().await;
    let h = Harness::new(&site, true, true).await;
    for body in [
        json!({"libraryId": "lib", "item": "b1-0", "chapters": []}),
        json!({"libraryId": "lib", "item": "b1-0", "chapters": vec!["c"; 51]}),
        json!({"libraryId": "lib", "item": "", "chapters": ["c1"]}),
        json!({"libraryId": "missing", "item": "b1-0", "chapters": ["c1"]}),
    ] {
        let (status, _) = h
            .call(
                Method::POST,
                &format!("{ROOT}/{RUST}/save"),
                ADMIN,
                Some(body.clone()),
            )
            .await;
        assert!(
            status == StatusCode::BAD_REQUEST
                || status == StatusCode::CONFLICT
                || status == StatusCode::NOT_FOUND,
            "{body}: {status}"
        );
    }
    let (status, _) = h
        .call(
            Method::POST,
            &format!("{ROOT}/{RUST}/save"),
            READER,
            Some(json!({"libraryId": "lib", "item": "b1-0", "chapters": ["c1"]})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = h
        .call(Method::GET, &format!("{ROOT}/saves"), READER, None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    h.state
        .plugins_set_free_disk_for_test(Some(1024 * 1024 * 1024));
    let (status, body) = h.save("b1-0", &["c1"], json!({})).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::INSUFFICIENT_STORAGE, Some("disk-full"))
    );
    assert_eq!(site.images(), 0);
}
