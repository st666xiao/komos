use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub const URL: &str = "http://repo.test/";
pub const OTHER_URL: &str = "http://other.test/";

#[derive(Clone)]
enum Reply {
    Bytes(Vec<u8>),
    Redirect(String),
}

#[derive(Default)]
struct Feed {
    replies: HashMap<String, Reply>,
    requests: Vec<(String, bool)>,
}

pub struct Repo {
    address: SocketAddr,
    feed: Arc<Mutex<Feed>>,
    task: JoinHandle<()>,
}

impl Repo {
    pub async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let feed = Arc::new(Mutex::new(Feed::default()));
        let app = Router::new().fallback(reply).with_state(feed.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            address,
            feed,
            task,
        }
    }

    pub fn hosts(&self) -> HashMap<String, SocketAddr> {
        ["repo.test", "other.test"]
            .into_iter()
            .map(|host| (host.into(), self.address))
            .collect()
    }

    pub fn publish(&self, seed: u8, serial: u64, entries: &[(&Value, &str)]) {
        let plugins: Vec<_> = entries
            .iter()
            .map(|(manifest, path)| json!({"manifest": manifest, "wasm": path}))
            .collect();
        let index = serde_json::to_vec(&json!({"schema": 1, "serial": serial, "plugins": plugins}))
            .unwrap();
        let key = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        let descriptor = json!({
            "schema": 1,
            "name": "合成插件仓库",
            "publicKey": STANDARD.encode(key.public_key().as_ref()),
        });
        self.bytes("/repo.json", descriptor.to_string().into_bytes());
        self.signed_index(seed, index);
    }

    pub fn signed_index(&self, seed: u8, index: Vec<u8>) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        self.bytes(
            "/index.json.sig",
            STANDARD.encode(key.sign(&index).as_ref()).into_bytes(),
        );
        self.bytes("/index.json", index);
    }

    pub fn bytes(&self, path: &str, bytes: Vec<u8>) {
        self.feed
            .lock()
            .unwrap()
            .replies
            .insert(path.into(), Reply::Bytes(bytes));
    }

    pub fn redirect(&self, path: &str, target: &str) {
        self.feed
            .lock()
            .unwrap()
            .replies
            .insert(path.into(), Reply::Redirect(target.into()));
    }

    pub fn pad(&self, path: &str, size: usize) {
        let mut feed = self.feed.lock().unwrap();
        let Some(Reply::Bytes(bytes)) = feed.replies.get_mut(path) else {
            panic!("fixture is missing {path}");
        };
        bytes.resize(size, b' ');
    }

    pub fn requests(&self) -> Vec<(String, bool)> {
        self.feed.lock().unwrap().requests.clone()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn reply(State(feed): State<Arc<Mutex<Feed>>>, request: Request) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let path = request.uri().path();
    let mut feed = feed.lock().unwrap();
    feed.requests.push((
        format!("{host}{path}"),
        request.headers().contains_key(header::COOKIE),
    ));
    match feed.replies.get(path) {
        Some(Reply::Bytes(bytes)) => {
            let mut response = Response::new(Body::from(bytes.clone()));
            if path == "/repo.json" {
                response.headers_mut().insert(
                    header::SET_COOKIE,
                    "fixture-repo=synthetic; Path=/".parse().unwrap(),
                );
            }
            response
        }
        Some(Reply::Redirect(target)) => {
            (StatusCode::FOUND, [(header::LOCATION, target.as_str())]).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
