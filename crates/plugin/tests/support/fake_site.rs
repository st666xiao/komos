use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use axum::body::Body;
use axum::extract::{Form, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    pub host: String,
    pub method: Method,
    pub path: String,
}

#[derive(Clone)]
struct SiteState {
    received: Arc<Mutex<Vec<Received>>>,
    slow: Arc<Semaphore>,
}

pub struct FakeSite {
    pub address: SocketAddr,
    state: SiteState,
    server: JoinHandle<()>,
}

impl FakeSite {
    pub async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = SiteState {
            received: Arc::new(Mutex::new(Vec::new())),
            slow: Arc::new(Semaphore::new(0)),
        };
        let router = Router::new()
            .route("/list/{section}", get(list))
            .route("/search", get(search))
            .route("/book/{id}", get(book))
            .route("/api/chapters/{id}", get(chapters))
            .route("/api/pages/{id}", get(pages))
            .route("/login", post(login))
            .route("/ok", any(|| async { "ok" }))
            .route("/blob", get(blob))
            .route("/slow", get(slow))
            .route("/huge", get(huge))
            .route("/redir", any(redirect))
            .route("/gbk", get(|| async { gbk("合成正文") }))
            .route("/echo", any(echo))
            .route("/img/{file}", get(image))
            .fallback(|| async { StatusCode::NOT_FOUND })
            .layer(middleware::from_fn_with_state(state.clone(), record))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            address,
            state,
            server,
        }
    }

    pub fn test_hosts(&self) -> HashMap<String, SocketAddr> {
        ["site.test", "cdn.img.test"]
            .into_iter()
            .map(|name| (name.into(), self.address))
            .collect()
    }

    pub fn received(&self) -> Vec<Received> {
        self.state.received.lock().unwrap().clone()
    }

    pub fn release_slow(&self, count: usize) {
        self.state.slow.add_permits(count);
    }
}

impl Drop for FakeSite {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn record(State(state): State<SiteState>, request: Request, next: Next) -> Response {
    state.received.lock().unwrap().push(Received {
        host: request
            .headers()
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .into(),
        method: request.method().clone(),
        path: request.uri().path().into(),
    });
    next.run(request).await
}

#[derive(Deserialize)]
struct ListQuery {
    page: u32,
}

#[derive(Deserialize)]
struct SearchQuery {
    page: u32,
    q: String,
}

async fn list(Path(section): Path<String>, Query(query): Query<ListQuery>) -> Html<String> {
    cards(&section, query.page, false)
}

async fn search(Query(query): Query<SearchQuery>) -> Html<String> {
    cards(&query.q, query.page, query.page <= 2)
}

fn cards(label: &str, page: u32, has_more: bool) -> Html<String> {
    let label = escape_html(label);
    let next = if has_more {
        format!(r#"<a class="next" href="?page={}">下一页</a>"#, page + 1)
    } else {
        String::new()
    };
    Html(format!(
        r#"<ul>
          <li class="card">
            <a class="t" href="/book/b{page}-0">{label} {page}-0</a>
            <img class="c" src="/img/0.png"><small>副标题</small>
          </li>
          <li class="card"><a class="t" href="/book/b{page}-1">{label} {page}-1</a></li>
        </ul>{next}"#
    ))
}

async fn book(Path(id): Path<String>, headers: HeaderMap) -> Response {
    if id == "missing" {
        return StatusCode::NOT_FOUND.into_response();
    }
    if id == "locked"
        && !headers
            .get(header::COOKIE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(';')
                    .any(|cookie| cookie.trim() == "session=fixture")
            })
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let html = format!(
        r#"<h1>合成作品 {}</h1><img class="c" src="/img/0.png">
        <p class="sum">合成简介</p><a class="au">作者甲</a><a class="au">作者乙</a>
        <i class="tag">冒险</i><i class="tag">测试</i><b class="status">连载中</b>"#,
        escape_html(&id)
    );
    if id == "gbk" {
        gbk(&html)
    } else {
        Html(html).into_response()
    }
}

async fn chapters(uri: axum::http::Uri, headers: HeaderMap) -> Response {
    let Some(time) = headers
        .get("x-time")
        .and_then(|value| value.to_str().ok())
        .filter(|value| value.parse::<u64>().is_ok())
    else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Some(signature) = headers
        .get("x-sign")
        .and_then(|value| hex::decode(value.as_bytes()).ok())
    else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(b"fake-site-hmac-key").unwrap();
    mac.update(format!("{}|{time}", uri.path()).as_bytes());
    if mac.verify_slice(&signature).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    Json(json!({"list": [
        {"id": "c1", "title": "第 1 话", "group": "卷一", "at": 1_700_000_000_i64},
        {"id": "c2", "title": "第 2 话", "group": null, "at": null}
    ]}))
    .into_response()
}

async fn pages(Path(_id): Path<String>) -> Json<serde_json::Value> {
    let tiles: Vec<_> = (0..10)
        .map(|band| [0, (9 - band) * 2, 0, band * 2, 16, 2])
        .collect();
    let plain = json!({"pages": [{"u": "/img/0.png", "t": tiles}, {"u": "/img/1.png", "t": []}]});
    let ciphertext =
        cbc::Encryptor::<aes::Aes128>::new(b"fake-aes-key--16".into(), b"fake-aes-iv---16".into())
            .encrypt_padded_vec_mut::<Pkcs7>(plain.to_string().as_bytes());
    Json(json!({
        "md5": hex::encode(md5::Md5::digest(&ciphertext)),
        "data": STANDARD.encode(ciphertext)
    }))
}

async fn login(Form(fields): Form<HashMap<String, String>>) -> Response {
    if fields.get("user").map(String::as_str) != Some("fixture user")
        || fields.get("password").map(String::as_str) != Some("fixture&=密")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    (
        [(header::SET_COOKIE, "session=fixture; Path=/; HttpOnly")],
        "fixture-token",
    )
        .into_response()
}

#[derive(Deserialize)]
struct BlobQuery {
    n: usize,
}

async fn blob(Query(query): Query<BlobQuery>) -> Body {
    let remaining = query.n.min(10 * 1024 * 1024);
    Body::from_stream(futures_util::stream::unfold(
        remaining,
        |remaining| async move {
            let len = remaining.min(64 * 1024);
            (len != 0).then(|| (Ok::<_, std::io::Error>(vec![b'x'; len]), remaining - len))
        },
    ))
}

#[derive(Deserialize)]
struct SlowQuery {
    #[serde(default)]
    gate: bool,
}

async fn slow(State(state): State<SiteState>, Query(query): Query<SlowQuery>) -> &'static str {
    if query.gate {
        state.slow.acquire().await.unwrap().forget();
    } else {
        tokio::time::sleep(Duration::from_secs(8)).await;
    }
    "late"
}

async fn huge() -> Response {
    static GZIP: OnceLock<Vec<u8>> = OnceLock::new();
    let bytes = GZIP.get_or_init(|| {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        for _ in 0..144 {
            encoder.write_all(&[b'x'; 64 * 1024]).unwrap();
        }
        encoder.finish().unwrap()
    });
    ([(header::CONTENT_ENCODING, "gzip")], bytes.as_slice()).into_response()
}

#[derive(Deserialize)]
struct RedirectQuery {
    to: String,
}

async fn redirect(Query(query): Query<RedirectQuery>) -> Response {
    match HeaderValue::from_str(&query.to) {
        Ok(value) => (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, value)]).into_response(),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn echo(headers: HeaderMap) -> Json<Vec<(String, String)>> {
    Json(
        headers
            .iter()
            .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.into())))
            .collect(),
    )
}

fn gbk(text: &str) -> Response {
    let (bytes, _, _) = encoding_rs::GBK.encode(text);
    (
        [(header::CONTENT_TYPE, "text/html; charset=gbk")],
        bytes.into_owned(),
    )
        .into_response()
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

async fn image(Path(file): Path<String>) -> Response {
    if !file.ends_with(".png") {
        return StatusCode::NOT_FOUND.into_response();
    }
    // 16×20 RGB, ten two-row bands in reverse order.
    let bytes = hex::decode(concat!(
        "89504e470d0a1a0a0000000d49484452000000100000001408020000000b002a20",
        "0000004a49444154789c95d0311180401004c1b3810d6c60636d60031b242be26db",
        "c130a095d356927333ba586c14a29076f4a397852cac19d520e92520eae947270a",
        "6948323a51cccbf5652f001b417eab04edb41070000000049454e44ae426082",
    ))
    .unwrap();
    ([(header::CONTENT_TYPE, "image/png")], bytes).into_response()
}
