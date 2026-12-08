use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const ADMIN_KEY: &str = "m7d-admin-key";
const USER_KEY: &str = "m7d-user-key";

const PNG_1X1: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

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

fn make_png(width: u32, height: u32) -> Vec<u8> {
    // Grayscale 8-bit uncompressed zlib stored blocks.
    let row_bytes = (width as usize) + 1;
    let mut raw = vec![0_u8; row_bytes * (height as usize)];
    for y in 0..height as usize {
        raw[y * row_bytes] = 0;
        for x in 0..width as usize {
            raw[y * row_bytes + 1 + x] = ((x + y) & 0xff) as u8;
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

    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn gzip_bytes(input: &[u8]) -> Vec<u8> {
    // Valid RFC 1952 gzip wrapping DEFLATE stored blocks (no external crate needed in red test).
    let mut out = Vec::new();
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff]);
    let chunks: Vec<&[u8]> = if input.is_empty() {
        vec![&[][..]]
    } else {
        input.chunks(65_535).collect()
    };
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = idx + 1 == chunks.len();
        out.push(u8::from(is_last));
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&crc32(input).to_le_bytes());
    out.extend_from_slice(&(input.len() as u32).to_le_bytes());
    out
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

async fn api_raw(
    app: &Router,
    method: Method,
    path: &str,
    key: &str,
    content_type: Option<&str>,
    body: Body,
) -> (StatusCode, Vec<u8>, axum::http::HeaderMap) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("X-API-Key", key);
    if let Some(ct) = content_type {
        req = req.header(header::CONTENT_TYPE, ct);
    }
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, bytes, headers)
}

async fn api(
    app: &Router,
    method: Method,
    path: &str,
    key: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (ct, payload) = if let Some(body) = body {
        (Some("application/json"), Body::from(body.to_string()))
    } else {
        (None, Body::empty())
    };
    let (status, bytes, _) = api_raw(app, method, path, key, ct, payload).await;
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
    };
    (status, json)
}

async fn setup_server(dir: &Path, mut customize: impl FnMut(&mut AppConfig)) -> (AppState, Router) {
    let mut config: AppConfig = serde_json::from_value(json!({
        "database": {"path": dir.join("app.sqlite")},
    }))
    .unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    customize(&mut config);
    let pools = DbPools::connect(&config.database).await.unwrap();
    let state = AppState::new(config, pools);
    state
        .auth_repo
        .create_user(
            "admin",
            "admin@example.invalid",
            "unused",
            &[Role::Admin, Role::PageStreaming, Role::FileDownload],
            true,
        )
        .await
        .unwrap();
    state
        .auth_repo
        .create_user(
            "reader",
            "reader@example.invalid",
            "unused",
            &[Role::PageStreaming],
            true,
        )
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("admin-key", "admin", &sha512_hex(ADMIN_KEY), "admin")
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("user-key", "reader", &sha512_hex(USER_KEY), "reader")
        .await
        .unwrap();
    let app = build_app_router(state.clone());
    (state, app)
}

async fn drain_jobs(state: &AppState) {
    while state
        .jobs
        .run_once(|claim| state.execute_job(claim))
        .await
        .unwrap()
    {}
}

#[derive(Clone)]
struct MockExternalState {
    base_url: String,
    ehtag_version: Arc<Mutex<String>>,
    pixiv_mode: Arc<AtomicUsize>,
    pixiv_call_times: Arc<Mutex<Vec<Instant>>>,
    seen_referer_ok: Arc<AtomicUsize>,
    twitter_hits: Arc<AtomicUsize>,
}

async fn start_mock_external() -> (MockExternalState, tokio::task::JoinHandle<()>) {
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", tcp.local_addr().unwrap());
    let shared = MockExternalState {
        base_url: base_url.clone(),
        ehtag_version: Arc::new(Mutex::new("v1".into())),
        pixiv_mode: Arc::new(AtomicUsize::new(0)),
        pixiv_call_times: Arc::new(Mutex::new(Vec::new())),
        seen_referer_ok: Arc::new(AtomicUsize::new(0)),
        twitter_hits: Arc::new(AtomicUsize::new(0)),
    };

    async fn handler(State(st): State<MockExternalState>, req: Request) -> Response {
        assert!(!req.headers().contains_key("X-API-Key"));
        assert!(!req.headers().contains_key(header::COOKIE));
        assert!(!req.headers().contains_key(header::AUTHORIZATION));
        let path = req.uri().path().to_owned();
        if path.contains("twitter") || path.contains("twimg") || path.contains("x.com") {
            st.twitter_hits.fetch_add(1, Ordering::Relaxed);
            return StatusCode::FORBIDDEN.into_response();
        }
        match path.as_str() {
            "/db.raw.json.gz" => {
                let ver = st.ehtag_version.lock().unwrap().clone();
                let img_url = format!("{}/eh/avatar.png", st.base_url);
                let payload = json!({
                    "version": 6,
                    "head": {"sha": format!("sha-{ver}")},
                    "data": [
                        {
                            "namespace": "artist",
                            "data": {
                                "mizuno mizuno": {
                                    "name": format!("![bad](https://x.com/mizuno/avatar.jpg) 水野みずの ({ver})"),
                                    "intro": format!("![avatar]({img_url})\n水野みずの的简介 {ver}"),
                                    "links": "[Pixiv](https://www.pixiv.net/users/1001)\n[X](https://x.com/mizuno_eh)"
                                },
                                "kuroi kuro": {
                                    "name": "黒井くろ",
                                    "intro": "社团「くろねこ屋」主笔",
                                    "links": "[Pixiv](https://pixiv.me/kuroi_slug)\n[X](https://x.com/kuroi_k)"
                                },
                                "kuroi": {
                                    "name": "黒井",
                                    "intro": "別の作家",
                                    "links": "[Fanbox](https://kuroi.fanbox.cc)"
                                },
                                "unrelated": {
                                    "name": "全く別の人",
                                    "intro": "関係ない",
                                    "links": ""
                                }
                            }
                        },
                        {
                            "namespace": "group",
                            "data": {
                                "mizunodou": {
                                    "name": "みずのみず堂",
                                    "intro": "同人社团 MizunoDou",
                                    "links": "[DLsite](https://www.dlsite.com/maniax/circle/profile/=/maker_id/RG012345.html)"
                                },
                                "kuronekoya": {
                                    "name": "くろねこ屋",
                                    "intro": "黒井くろ 所属社团",
                                    "links": ""
                                }
                            }
                        }
                    ]
                });
                let gz = gzip_bytes(payload.to_string().as_bytes());
                ([(header::CONTENT_TYPE, "application/gzip")], gz).into_response()
            }
            "/eh/avatar.png" => {
                ([(header::CONTENT_TYPE, "image/png")], make_png(700, 500)).into_response()
            }
            "/pixiv.me/kuroi_slug" => (
                StatusCode::FOUND,
                [(header::LOCATION, format!("{}/users/2002", st.base_url))],
            )
                .into_response(),
            "/ajax/user/1001" => {
                st.pixiv_call_times.lock().unwrap().push(Instant::now());
                let mode = st.pixiv_mode.load(Ordering::Relaxed);
                if mode == 1 {
                    return (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error": true})))
                        .into_response();
                }
                Json(json!({
                    "error": false,
                    "body": {
                        "userId": "1001",
                        "name": "水野みずの",
                        "image": format!("{}/pixiv-img/1001_small.png", st.base_url),
                        "imageBig": format!("{}/pixiv-img/1001_big.png", st.base_url),
                        "comment": "Pixiv bio for 1001",
                        "webpage": "https://mizuno.example.com",
                        "social": {
                            "twitter": { "url": "https://twitter.com/mizuno_px" }
                        }
                    }
                }))
                .into_response()
            }
            "/ajax/user/2002" => {
                st.pixiv_call_times.lock().unwrap().push(Instant::now());
                let mode = st.pixiv_mode.load(Ordering::Relaxed);
                if mode == 2 {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "pixiv down").into_response();
                }
                Json(json!({
                    "error": false,
                    "body": {
                        "userId": "2002",
                        "name": "黒井くろ",
                        "image": format!("{}/pixiv-img/2002.png", st.base_url),
                        "imageBig": format!("{}/pixiv-img/2002.png", st.base_url),
                        "comment": "Pixiv bio for 2002",
                        "webpage": "",
                        "social": []
                    }
                }))
                .into_response()
            }
            "/pixiv-img/1001_big.png" | "/pixiv-img/2002.png" => {
                let referer = req
                    .headers()
                    .get(header::REFERER)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                if referer == "https://www.pixiv.net/" {
                    st.seen_referer_ok.fetch_add(1, Ordering::Relaxed);
                    ([(header::CONTENT_TYPE, "image/png")], make_png(640, 640)).into_response()
                } else {
                    StatusCode::FORBIDDEN.into_response()
                }
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    let app = Router::new().fallback(handler).with_state(shared.clone());
    let handle = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    (shared, handle)
}

async fn start_mock_http_proxy() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}", tcp.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = tcp.accept().await else {
                break;
            };
            let hits = hits_clone.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                loop {
                    let Ok(n) = client.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let header_end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                let head = String::from_utf8_lossy(&buf[..header_end]);
                let mut lines = head.lines();
                let req_line = lines.next().unwrap_or_default();
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let full_uri = parts.next().unwrap_or("/");
                if let Ok(parsed) = url::Url::parse(full_uri) {
                    hits.fetch_add(1, Ordering::Relaxed);
                    let host = parsed.host_str().unwrap_or("127.0.0.1");
                    let port = parsed.port_or_known_default().unwrap_or(80);
                    if let Ok(mut upstream) = tokio::net::TcpStream::connect((host, port)).await {
                        let path_and_query = match parsed.query() {
                            Some(q) => format!("{}?{}", parsed.path(), q),
                            None => parsed.path().to_owned(),
                        };
                        let mut rebuilt = format!("{method} {path_and_query} HTTP/1.1\r\n");
                        for line in lines {
                            if line.is_empty() {
                                continue;
                            }
                            if line.to_ascii_lowercase().starts_with("proxy-connection:") {
                                continue;
                            }
                            rebuilt.push_str(line);
                            rebuilt.push_str("\r\n");
                        }
                        rebuilt.push_str("Connection: close\r\n\r\n");
                        let _ = upstream.write_all(rebuilt.as_bytes()).await;
                        let _ = upstream.write_all(&buf[header_end..]).await;
                        let mut resp_bytes = Vec::new();
                        let _ = upstream.read_to_end(&mut resp_bytes).await;
                        let _ = client.write_all(&resp_bytes).await;
                    }
                }
            });
        }
    });
    (proxy_url, hits, handle)
}

#[tokio::test]
async fn m7d_profiles_directory_api_priority_ehtag_pixiv_candidates_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let lib_root = dir.path().join("library");
    write_cbz(
        &lib_root.join("S1/(C105) [MizunoDou (水野みずの)] Summer Sea.cbz"),
        &[("01.png", PNG_1X1)],
    );
    write_cbz(
        &lib_root.join("S2/(C104) [MizunoDou (みずの)] Rainy Day.cbz"),
        &[("01.png", PNG_1X1)],
    );
    write_cbz(
        &lib_root.join("S3/[くろねこ屋 (黒井くろ)] Kuroneko Book.cbz"),
        &[("01.png", PNG_1X1)],
    );
    write_cbz(
        &lib_root.join("S4/[SoloCircle (NoTagAuthor)] Solo Book.cbz"),
        &[("01.png", PNG_1X1)],
    );

    let (mock_ext, mock_ext_task) = start_mock_external().await;
    let (proxy_url, proxy_hits, proxy_task) = start_mock_http_proxy().await;

    let profiles_dir = dir.path().join("profiles-repo");
    fs::create_dir_all(profiles_dir.join("authors")).unwrap();
    fs::create_dir_all(profiles_dir.join("circles")).unwrap();

    // Seed an alias-named file + avatar and a broken JSON file before startup load.
    let big_avatar = make_png(800, 600);
    fs::write(profiles_dir.join("authors/みずの.png"), &big_avatar).unwrap();
    fs::write(
        profiles_dir.join("authors/みずの.json"),
        json!({
            "name": "みずの",
            "aliases": ["水野みずの"],
            "bio": "来自目录的简介",
            "links": [{"label": "X", "url": "https://x.com/from_dir"}],
            "avatar": "みずの.png",
            "source": "grok",
            "updatedAt": "2026-11-27"
        })
        .to_string(),
    )
    .unwrap();
    fs::write(profiles_dir.join("authors/broken.json"), "{ invalid json").unwrap();
    fs::write(
        profiles_dir.join("circles/MizunoDou.json"),
        json!({
            "name": "MizunoDou",
            "bio": "社团目录简介",
            "links": [{"label": "Web", "url": "https://mizunodou.example.com"}],
            "source": "manual",
            "updatedAt": "2026-11-26"
        })
        .to_string(),
    )
    .unwrap();

    let (state, app) = setup_server(dir.path(), |cfg| {
        cfg.creator_profiles.dir = Some(profiles_dir.clone());
        cfg.creator_profiles.ehtag_db_url = format!("{}/db.raw.json.gz", mock_ext.base_url);
        cfg.creator_profiles.pixiv_base_url = mock_ext.base_url.clone();
        cfg.creator_profiles.pixiv_min_interval_ms = 250;
        cfg.network.http_proxy = Some(proxy_url.clone());
    })
    .await;

    // Create library and scan books.
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "Main", "root": lib_root.to_str().unwrap()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    drain_jobs(&state).await;

    // Alias みずの -> 水野みずの.
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-aliases",
        ADMIN_KEY,
        Some(json!({"kind": "author", "alias": "みずの", "canonical": "水野みずの"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 1. Reload user profile directory: broken JSON skipped, alias file maps to canonical 水野みずの.
    let (status, reload_res) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/reload",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(reload_res["loaded"].as_u64().unwrap() >= 2);
    assert!(reload_res["skipped"].as_u64().unwrap() >= 1);

    let (status, prof) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(prof["hasProfile"], json!(true));
    assert_eq!(prof["bio"], json!("来自目录的简介"));
    assert_eq!(prof["bioSource"], json!("user"));
    assert_eq!(prof["bioSourceDetail"], json!("grok"));
    let avatar_url = prof["avatarUrl"].as_str().unwrap().to_owned();
    assert!(avatar_url.starts_with("/api/rr/v1/creator-profiles/avatars/"));

    // Fetch cached avatar and verify longest edge <= 512 px.
    let (status, avatar_bytes, headers) = api_raw(
        &app,
        Method::GET,
        &avatar_url,
        USER_KEY,
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(header::CONTENT_TYPE).unwrap().to_str().unwrap(),
        "image/jpeg"
    );
    let header_info = komga_archive::probe_image_reader(avatar_bytes.as_slice())
        .unwrap()
        .unwrap();
    assert!(header_info.width.unwrap() <= 512);
    assert!(header_info.height.unwrap() <= 512);

    // 2. Permissions: non-admin must get 403 on write/admin endpoints.
    for (method, path, body) in [
        (
            Method::PUT,
            "/api/rr/v1/creator-profiles/author/NoTagAuthor",
            Some(json!({"bio": "x"})),
        ),
        (
            Method::DELETE,
            "/api/rr/v1/creator-profiles/author/NoTagAuthor",
            None,
        ),
        (Method::POST, "/api/rr/v1/creator-profiles/reload", None),
        (Method::POST, "/api/rr/v1/creator-profiles/ehtag/sync", None),
        (
            Method::GET,
            "/api/rr/v1/creator-profiles/ehtag/status",
            None,
        ),
        (
            Method::GET,
            "/api/rr/v1/creator-profiles/missing?kind=author",
            None,
        ),
        (
            Method::GET,
            "/api/rr/v1/creator-profiles/author/NoTagAuthor/candidates",
            None,
        ),
        (
            Method::POST,
            "/api/rr/v1/creator-profiles/author/NoTagAuthor/refresh",
            None,
        ),
        (
            Method::POST,
            "/api/rr/v1/creator-profiles/author/NoTagAuthor/candidates/kuroi/accept",
            None,
        ),
        (
            Method::POST,
            "/api/rr/v1/creator-profiles/author/NoTagAuthor/candidates/kuroi/reject",
            None,
        ),
    ] {
        let (st, _) = api(&app, method, path, USER_KEY, body).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "expected 403 for {path}");
    }
    let (st, _, _) = api_raw(
        &app,
        Method::PUT,
        "/api/rr/v1/creator-profiles/author/NoTagAuthor/avatar",
        USER_KEY,
        Some("image/png"),
        Body::from(PNG_1X1.to_vec()),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 3. Missing list: 黒井くろ and NoTagAuthor lack profiles, ordered by booksCount DESC.
    let (status, missing_json) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/missing?kind=author",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let missing_names: Vec<_> = missing_json["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    assert!(missing_names.contains(&"黒井くろ"));
    assert!(missing_names.contains(&"NoTagAuthor"));
    assert!(!missing_names.contains(&"水野みずの"));

    let (status, missing_text_bytes, _) = api_raw(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/missing?kind=author&format=text",
        ADMIN_KEY,
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let missing_text = String::from_utf8(missing_text_bytes).unwrap();
    assert!(missing_text.contains("黒井くろ"));
    assert!(missing_text.contains("NoTagAuthor"));

    // 4. PUT write API syncs to directory; PUT avatar rejects non-image and resizes valid image; DELETE clears user layer only.
    let (status, put_res) = api(
        &app,
        Method::PUT,
        "/api/rr/v1/creator-profiles/author/NoTagAuthor",
        ADMIN_KEY,
        Some(json!({
            "bio": "API 写入简介",
            "links": [{"label": "Web", "url": "https://notag.example.com"}],
            "source": "grok",
            "updatedAt": "2026-11-27"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(put_res["bio"], json!("API 写入简介"));
    assert!(profiles_dir.join("authors/NoTagAuthor.json").exists());

    // Reject non-image upload.
    let (status, _, _) = api_raw(
        &app,
        Method::PUT,
        "/api/rr/v1/creator-profiles/author/NoTagAuthor/avatar",
        ADMIN_KEY,
        Some("application/octet-stream"),
        Body::from(b"not an image".to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Upload valid >512px PNG avatar via multipart/form-data and verify resizing + directory sync.
    let boundary = "----m7dAvatarBoundary";
    let mut mp_body = Vec::new();
    mp_body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"avatar.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    mp_body.extend_from_slice(&make_png(600, 700));
    mp_body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let (status, av_bytes, _) = api_raw(
        &app,
        Method::PUT,
        "/api/rr/v1/creator-profiles/author/NoTagAuthor/avatar",
        ADMIN_KEY,
        Some(&format!("multipart/form-data; boundary={boundary}")),
        Body::from(mp_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let av_json: Value = serde_json::from_slice(&av_bytes).unwrap();
    let notag_avatar_url = av_json["avatarUrl"].as_str().unwrap();
    assert!(notag_avatar_url.starts_with("/api/rr/v1/creator-profiles/avatars/"));
    assert!(profiles_dir.join("authors/NoTagAuthor.jpg").exists());
    let (st_av, notag_av_bytes, _) = api_raw(
        &app,
        Method::GET,
        notag_avatar_url,
        USER_KEY,
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(st_av, StatusCode::OK);
    let notag_hdr = komga_archive::probe_image_reader(notag_av_bytes.as_slice())
        .unwrap()
        .unwrap();
    assert!(notag_hdr.width.unwrap() <= 512 && notag_hdr.height.unwrap() <= 512);

    // Check ehtag/status before and after sync.
    let (status, st_before) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/ehtag/status",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(st_before["entriesCount"], json!(0));

    // M7c list & detail include profile summary; compat untouched.
    let (status, authors_list) = api(&app, Method::GET, "/api/rr/v1/authors", USER_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    let mizuno_row = authors_list["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "水野みずの")
        .unwrap();
    assert_eq!(mizuno_row["profile"]["hasProfile"], json!(true));
    assert_eq!(mizuno_row["profile"]["avatarUrl"], json!(avatar_url));

    let (status, author_detail) = api(
        &app,
        Method::GET,
        "/api/rr/v1/authors/detail?name=%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(author_detail["profile"]["hasProfile"], json!(true));

    let (status, compat_authors) = api(&app, Method::GET, "/api/v1/authors", USER_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(compat_authors[0].get("profile").is_none());

    // 5. Seed ext_book_tag on Summer Sea for artist="mizuno mizuno" and group="mizunodou", then sync EhTag via proxy.
    let (status, books_resp) = api(
        &app,
        Method::GET,
        "/api/v1/books?unpaged=true",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let s1_id = books_resp["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["url"].as_str().unwrap().contains("Summer Sea"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    sqlx::query(
        "INSERT INTO ext_book_tag(book_id, namespace, value, ord) VALUES (?, 'artist', 'mizuno mizuno', 0), (?, 'group', 'mizunodou', 0)",
    )
    .bind(&s1_id)
    .bind(&s1_id)
    .execute(&state.pools.writer)
    .await
    .unwrap();

    // Update S1 author name in DB? Wait: S1 has book_author "水野みずの".
    // Binding from ext_book_tag maps the book's author ("水野みずの") -> artist tag ("mizuno mizuno").
    let (status, sync_res) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/ehtag/sync",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(sync_res["entriesCount"].as_u64().unwrap() >= 6);
    assert!(proxy_hits.load(Ordering::Relaxed) >= 1);
    assert_eq!(mock_ext.twitter_hits.load(Ordering::Relaxed), 0);

    // User layer MUST win over EhTag & Pixiv for 水野みずの.
    let (status, prof_after_sync) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(prof_after_sync["bio"], json!("来自目录的简介"));
    assert_eq!(prof_after_sync["bioSource"], json!("user"));
    assert_eq!(prof_after_sync["ehtagTag"], json!("mizuno mizuno"));
    assert_eq!(prof_after_sync["pixivUserId"], json!("1001"));

    // Delete user layer for 水野みずの -> falls back to Pixiv > EhTag!
    let (status, _) = api(
        &app,
        Method::DELETE,
        "/api/rr/v1/creator-profiles/author/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, prof_fallback) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(prof_fallback["bio"], json!("Pixiv bio for 1001"));
    assert_eq!(prof_fallback["bioSource"], json!("pixiv"));
    assert_eq!(prof_fallback["avatarSource"], json!("pixiv"));
    assert!(mock_ext.seen_referer_ok.load(Ordering::Relaxed) >= 1);
    // Pixiv social + webpage links are present.
    let links = prof_fallback["links"].as_array().unwrap();
    assert!(links.iter().any(|l| {
        l["url"]
            .as_str()
            .is_some_and(|u| u.starts_with("https://mizuno.example.com"))
    }));

    // 6. Candidates for 黒井くろ (no ext_book_tag): exact_name + shared_circle ranked before kuroi.
    let (status, cand_res) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/%E9%BB%92%E4%BA%95%E3%81%8F%E3%82%8D/candidates",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cands = cand_res["candidates"].as_array().unwrap();
    assert!(!cands.is_empty());
    assert!(cands.len() <= 5);
    assert_eq!(cands[0]["tag"], json!("kuroi kuro"));
    assert!(
        cands[0]["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("exact_name"))
    );
    assert!(
        cands[0]["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("shared_circle"))
    );

    // Reject "kuroi" -> disappears from candidates.
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/author/%E9%BB%92%E4%BA%95%E3%81%8F%E3%82%8D/candidates/kuroi/reject",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, cand_after_reject) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/%E9%BB%92%E4%BA%95%E3%81%8F%E3%82%8D/candidates",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !cand_after_reject["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["tag"] == "kuroi")
    );

    // Accept "kuroi kuro" -> binds EhTag + resolves pixiv.me/kuroi_slug -> fetches Pixiv 2002 (social=[] fallback to EhTag links).
    let (status, accept_res) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/author/%E9%BB%92%E4%BA%95%E3%81%8F%E3%82%8D/candidates/kuroi%20kuro/accept",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accept_res["ehtagTag"], json!("kuroi kuro"));
    assert_eq!(accept_res["ehtagBindSource"], json!("manual"));
    assert_eq!(accept_res["pixivUserId"], json!("2002"));
    assert_eq!(accept_res["bio"], json!("Pixiv bio for 2002"));
    assert_eq!(accept_res["linksSource"], json!("ehtag"));

    // 7. Pixiv failure skips gracefully and records pixivLastError; rate limiting spaces consecutive refreshes.
    mock_ext.pixiv_mode.store(1, Ordering::Relaxed);
    let (status, refresh_err) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/author/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE/refresh",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(refresh_err["pixivLastError"].as_str().is_some());
    assert_eq!(refresh_err["bio"], json!("Pixiv bio for 1001"));

    // Consecutive refresh enforces >= 250ms rate limit.
    mock_ext.pixiv_mode.store(0, Ordering::Relaxed);
    let t0 = Instant::now();
    let (st1, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/author/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE/refresh",
        ADMIN_KEY,
        None,
    )
    .await;
    let (st2, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/author/%E9%BB%92%E4%BA%95%E3%81%8F%E3%82%8D/refresh",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(st2, StatusCode::OK);
    assert!(t0.elapsed() >= Duration::from_millis(200));

    // Never hit Twitter/X.
    assert_eq!(mock_ext.twitter_hits.load(Ordering::Relaxed), 0);

    // 8. Re-sync EhTag v2 updates EhTag layer without overwriting user layer or manual bindings.
    *mock_ext.ehtag_version.lock().unwrap() = "v2".into();
    let (status, _) = api(
        &app,
        Method::PUT,
        "/api/rr/v1/creator-profiles/author/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE",
        ADMIN_KEY,
        Some(json!({"bio": "用户置顶简介", "source": "grok"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/ehtag/sync",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, prof_v2) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(prof_v2["bio"], json!("用户置顶简介"));
    assert_eq!(prof_v2["bioSource"], json!("user"));

    // 9. Alias merge carries existing profile onto canonical name.
    let (status, _) = api(
        &app,
        Method::PUT,
        "/api/rr/v1/creator-profiles/author/TempAliasAuthor",
        ADMIN_KEY,
        Some(json!({"bio": "来自待合并别名的简介", "source": "manual"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-aliases",
        ADMIN_KEY,
        Some(json!({"kind": "author", "alias": "TempAliasAuthor", "canonical": "MergedCanonicalAuthor"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, merged_prof) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/MergedCanonicalAuthor",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(merged_prof["bio"], json!("来自待合并别名的简介"));

    // 10. Deleting a file from directory + reload clears user layer.
    fs::remove_file(profiles_dir.join("circles/MizunoDou.json")).unwrap();
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/reload",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, circle_after_rm) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/circle/MizunoDou",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(circle_after_rm["bioSource"], json!("user"));

    mock_ext_task.abort();
    proxy_task.abort();
}

#[tokio::test]
async fn m7e_pbs_twimg_avatar_allowed_x_blocked_and_404_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let lib_root = dir.path().join("library");
    write_cbz(
        &lib_root.join("S1/(C1) [Circle1 (AlphaAuthor)] Book1.cbz"),
        &[("01.png", PNG_1X1)],
    );
    write_cbz(
        &lib_root.join("S2/(C2) [Circle2 (BetaAuthor)] Book2.cbz"),
        &[("01.png", PNG_1X1)],
    );
    write_cbz(
        &lib_root.join("S3/(C3) [Circle3 (GammaAuthor)] Book3.cbz"),
        &[("01.png", PNG_1X1)],
    );
    write_cbz(
        &lib_root.join("S4/(C4) [Circle4 (BlockedAuthor)] Book4.cbz"),
        &[("01.png", PNG_1X1)],
    );

    let requested_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let request_times: Arc<Mutex<Vec<Instant>>> = Arc::new(Mutex::new(Vec::new()));
    let blocked_hits = Arc::new(AtomicUsize::new(0));
    let pbs_proxy_hits = Arc::new(AtomicUsize::new(0));

    let tcp_ext = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ext_addr = tcp_ext.local_addr().unwrap();
    let ext_base = format!("http://{ext_addr}");
    let paths_clone = requested_paths.clone();
    let times_clone = request_times.clone();

    let ext_app = Router::new().fallback(move |req: Request| {
        let paths = paths_clone.clone();
        let times = times_clone.clone();
        async move {
            let path = req.uri().path().to_owned();
            if path == "/db.raw.json.gz" {
                let payload = json!({
                    "version": 6,
                    "head": {"sha": "sha-pbs"},
                    "data": [{
                        "namespace": "artist",
                        "data": {
                            "alpha": {
                                "name": "AlphaAuthor",
                                "intro": "![m](http://pbs.twimg.com/media/alpha_m.png)\n![pf](http://pbs.twimg.com/profile_images/alpha_pf.png)\nAlpha bio",
                                "links": ""
                            },
                            "beta": {
                                "name": "BetaAuthor",
                                "intro": "![pf404](http://pbs.twimg.com/profile_images/beta_missing.png)\n![m_ok](http://pbs.twimg.com/media/beta_ok.png)\nBeta bio",
                                "links": ""
                            },
                            "gamma": {
                                "name": "GammaAuthor",
                                "intro": "![pf404](http://pbs.twimg.com/profile_images/gamma_missing.png)\n![m404](http://pbs.twimg.com/media/gamma_missing.png)\nGamma bio",
                                "links": "[Home](https://example.org/gamma)"
                            },
                            "blocked": {
                                "name": "BlockedAuthor",
                                "intro": "![x](https://x.com/a.jpg)\n![tw](https://twitter.com/b.jpg)\n![abs](https://abs.twimg.com/c.jpg)\n![tco](https://t.co/d.jpg)\nBlocked bio",
                                "links": ""
                            }
                        }
                    }]
                });
                let gz = gzip_bytes(payload.to_string().as_bytes());
                return ([(header::CONTENT_TYPE, "application/gzip")], gz).into_response();
            }

            paths.lock().unwrap().push(path.clone());
            times.lock().unwrap().push(Instant::now());
            match path.as_str() {
                "/profile_images/alpha_pf.png" | "/media/beta_ok.png" => {
                    ([(header::CONTENT_TYPE, "image/png")], make_png(300, 300)).into_response()
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
    let ext_task = tokio::spawn(async move { axum::serve(tcp_ext, ext_app).await.unwrap() });

    let tcp_proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}", tcp_proxy.local_addr().unwrap());
    let blocked_clone = blocked_hits.clone();
    let pbs_clone = pbs_proxy_hits.clone();
    let proxy_task = tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = tcp_proxy.accept().await else {
                break;
            };
            let blocked = blocked_clone.clone();
            let pbs = pbs_clone.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                loop {
                    let Ok(n) = client.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let header_end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                let head = String::from_utf8_lossy(&buf[..header_end]);
                let mut lines = head.lines();
                let req_line = lines.next().unwrap_or_default();
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let full_uri = parts.next().unwrap_or("/");
                if method.eq_ignore_ascii_case("CONNECT") {
                    blocked.fetch_add(1, Ordering::Relaxed);
                    let _ = client.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await;
                    return;
                }
                if let Ok(parsed) = url::Url::parse(full_uri) {
                    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
                    if host == "x.com"
                        || host == "twitter.com"
                        || host == "t.co"
                        || host == "abs.twimg.com"
                    {
                        blocked.fetch_add(1, Ordering::Relaxed);
                        let _ = client.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await;
                        return;
                    }
                    let target = if host == "pbs.twimg.com" {
                        pbs.fetch_add(1, Ordering::Relaxed);
                        (ext_addr.ip().to_string(), ext_addr.port())
                    } else {
                        (
                            parsed.host_str().unwrap_or("127.0.0.1").to_owned(),
                            parsed.port_or_known_default().unwrap_or(80),
                        )
                    };
                    if let Ok(mut upstream) = tokio::net::TcpStream::connect(target).await {
                        let pq = match parsed.query() {
                            Some(q) => format!("{}?{}", parsed.path(), q),
                            None => parsed.path().to_owned(),
                        };
                        let mut rebuilt = format!("{method} {pq} HTTP/1.1\r\n");
                        for line in lines {
                            if line.is_empty()
                                || line.to_ascii_lowercase().starts_with("proxy-connection:")
                            {
                                continue;
                            }
                            rebuilt.push_str(line);
                            rebuilt.push_str("\r\n");
                        }
                        rebuilt.push_str("Connection: close\r\n\r\n");
                        let _ = upstream.write_all(rebuilt.as_bytes()).await;
                        let _ = upstream.write_all(&buf[header_end..]).await;
                        let mut resp_bytes = Vec::new();
                        let _ = upstream.read_to_end(&mut resp_bytes).await;
                        let _ = client.write_all(&resp_bytes).await;
                    }
                }
            });
        }
    });

    let (state, app) = setup_server(dir.path(), |cfg| {
        cfg.creator_profiles.ehtag_db_url = format!("{ext_base}/db.raw.json.gz");
        cfg.creator_profiles.pixiv_min_interval_ms = 120;
        cfg.network.http_proxy = Some(proxy_url.clone());
    })
    .await;

    let (status, _) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "Main", "root": lib_root.to_str().unwrap()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    drain_jobs(&state).await;

    let (status, books_resp) = api(
        &app,
        Method::GET,
        "/api/v1/books?unpaged=true",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for (needle, tag) in [
        ("Book1", "alpha"),
        ("Book2", "beta"),
        ("Book3", "gamma"),
        ("Book4", "blocked"),
    ] {
        let book_id = books_resp["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["url"].as_str().unwrap().contains(needle))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        sqlx::query(
            "INSERT INTO ext_book_tag(book_id, namespace, value, ord) VALUES (?, 'artist', ?, 0)",
        )
        .bind(&book_id)
        .bind(tag)
        .execute(&state.pools.writer)
        .await
        .unwrap();
    }

    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/ehtag/sync",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_, alpha) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/AlphaAuthor",
        ADMIN_KEY,
        None,
    )
    .await;
    assert!(
        alpha["avatarUrl"].as_str().is_some(),
        "expected profile_images/ from pbs.twimg.com to succeed"
    );
    assert_eq!(alpha["avatarSource"], json!("ehtag"));

    let (_, beta) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/BetaAuthor",
        ADMIN_KEY,
        None,
    )
    .await;
    assert!(
        beta["avatarUrl"].as_str().is_some(),
        "expected 404 on profile_images/ to fall back to media/"
    );
    assert_eq!(beta["avatarSource"], json!("ehtag"));

    let (_, gamma) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/GammaAuthor",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(gamma["avatarUrl"], Value::Null);
    assert_eq!(gamma["bio"], json!("Gamma bio"));
    assert_eq!(gamma["links"].as_array().unwrap().len(), 1);

    let (_, blocked) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-profiles/author/BlockedAuthor",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(blocked["avatarUrl"], Value::Null);
    assert_eq!(blocked["bio"], json!("Blocked bio"));

    let paths = requested_paths.lock().unwrap().clone();
    assert!(paths.iter().any(|p| p == "/profile_images/alpha_pf.png"));
    assert!(
        !paths.iter().any(|p| p == "/media/alpha_m.png"),
        "should not fetch media/ when profile_images/ succeeded"
    );
    let beta_pf_pos = paths
        .iter()
        .position(|p| p == "/profile_images/beta_missing.png")
        .unwrap();
    let beta_m_pos = paths
        .iter()
        .position(|p| p == "/media/beta_ok.png")
        .unwrap();
    assert!(beta_pf_pos < beta_m_pos);

    assert!(pbs_proxy_hits.load(Ordering::Relaxed) >= 5);
    assert_eq!(blocked_hits.load(Ordering::Relaxed), 0);

    let times = request_times.lock().unwrap();
    assert!(times.len() >= 2);
    assert!(times.last().unwrap().duration_since(times[0]) >= Duration::from_millis(200));

    ext_task.abort();
    proxy_task.abort();
}
