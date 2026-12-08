use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;
use thiserror::Error;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Error)]
pub enum LegadoError {
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("http error: {0}")]
    Http(String),
    #[error("js sandbox error: {0}")]
    JsSandbox(String),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("timeout")]
    Timeout,
    #[error("internal error: {0}")]
    Internal(#[from] anyhow::Error),
}

impl LegadoError {
    fn http(error: impl std::fmt::Display) -> Self {
        Self::Http(error.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImportError {
    pub index: usize,
    pub url: Option<String>,
    pub message: String,
}

pub use model::{
    book::Book, book_chapter::BookChapter, book_source::BookSource, rule::*, search::SearchBook,
};

pub mod concurrency;
pub mod crawler;
pub mod model;
pub mod parser;
mod service;
pub mod util;

pub use concurrency::{
    acquire_with_budget_pause, current_request_context, with_request_context, ExecutionBudget,
    JsCancelSignal, PriorityGate, PriorityPermit, RequestContext, RequestPriority,
};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ChapterContent {
    pub content: String,
    pub title: Option<String>,
    pub next_content_urls: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct LoginResult {
    pub login_info_json: Option<String>,
    pub login_header_json: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct JsSandboxConfig {
    pub timeout: Duration,
    pub verification_timeout: Duration,
    pub memory_limit_bytes: usize,
    pub max_stack_size_bytes: usize,
}

impl Default for JsSandboxConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            verification_timeout: Duration::from_secs(180),
            memory_limit_bytes: 32 * 1024 * 1024,
            max_stack_size_bytes: 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub request_timeout: Duration,
    pub min_request_interval: Duration,
    pub default_request_interval: Option<Duration>,
    pub js_concurrency: usize,
    pub sandbox: JsSandboxConfig,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(15),
            min_request_interval: Duration::ZERO,
            default_request_interval: None,
            js_concurrency: 4,
            sandbox: JsSandboxConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HttpRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub body_bytes: Option<Vec<u8>>,
    pub charset: Option<String>,
    pub follow_redirects: bool,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct HttpResponse {
    pub url: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub trait HttpTransport: Send + Sync {
    fn send<'a>(&'a self, req: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, LegadoError>>;
}

pub trait CookieStoreProvider: Send + Sync {
    fn get_header(&self, source_url: &str, url: &str) -> Option<String>;
    fn set_from_header(&self, source_url: &str, url: &str, set_cookie: &str);
    fn remove(&self, source_url: &str, url: &str, name: &str);
    fn clear(&self, source_url: &str);
    fn clear_url(&self, source_url: &str, url: &str) {
        if let Some(header) = self.get_header(source_url, url) {
            for (name, _) in header
                .split(';')
                .filter_map(|item| item.trim().split_once('='))
            {
                self.remove(source_url, url, name);
            }
        }
    }
}

pub use crawler::http_client::MemoryCookieStore;

#[derive(Debug, Clone, Default)]
pub struct BrowserRequest {
    pub url: String,
    pub html: Option<String>,
    pub preload_js: Option<String>,
    pub title: Option<String>,
    pub await_result: bool,
    pub source_url: String,
}

#[derive(Debug, Clone, Default)]
pub struct BrowserResponse {
    pub url: String,
    pub body: String,
}

pub trait BrowserProvider: Send + Sync {
    fn open<'a>(
        &'a self,
        req: BrowserRequest,
    ) -> BoxFuture<'a, Result<BrowserResponse, LegadoError>>;
}

#[derive(Debug, Default)]
pub struct SimulatedBrowserProvider;

impl BrowserProvider for SimulatedBrowserProvider {
    fn open<'a>(
        &'a self,
        req: BrowserRequest,
    ) -> BoxFuture<'a, Result<BrowserResponse, LegadoError>> {
        Box::pin(async move {
            Ok(BrowserResponse {
                url: req.url,
                body: req.html.unwrap_or_default(),
            })
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct VerificationRequest {
    pub image_url: String,
    pub source_url: String,
}

pub trait VerificationCodeProvider: Send + Sync {
    fn solve<'a>(&'a self, req: VerificationRequest) -> BoxFuture<'a, Result<String, LegadoError>>;
}

#[derive(Debug, Default)]
pub struct RejectVerificationCodeProvider;

impl VerificationCodeProvider for RejectVerificationCodeProvider {
    fn solve<'a>(
        &'a self,
        _req: VerificationRequest,
    ) -> BoxFuture<'a, Result<String, LegadoError>> {
        Box::pin(async { Err(LegadoError::BadRequest("未配置验证码提供者".into())) })
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchContext {
    pub keyword: String,
    pub page: i32,
}

#[derive(Debug, Clone, Default)]
pub struct ExploreContext {
    pub explore_url: String,
    pub page: i32,
}

#[derive(Debug, Clone, Default)]
pub struct BookInfoContext {
    pub book_url: String,
    pub name: Option<String>,
    pub author: Option<String>,
    pub variable: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TocContext {
    pub book_url: String,
    pub toc_url: Option<String>,
    pub book_name: Option<String>,
    pub variable: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ContentContext {
    pub book_url: String,
    pub chapter_url: String,
    pub chapter_title: Option<String>,
    pub chapter_index: i32,
    pub next_chapter_url: Option<String>,
    pub variable: Option<String>,
}

pub use service::book_service::LegadoEngine;

pub fn import_sources(json: &str) -> Vec<Result<BookSource, ImportError>> {
    match serde_json::from_str(json.trim_start_matches('\u{feff}')) {
        Ok(Value::Array(items)) => items
            .into_iter()
            .enumerate()
            .map(|(i, v)| import_value(i, v))
            .collect(),
        Ok(value) => vec![import_value(0, value)],
        Err(err) => vec![Err(ImportError {
            index: 0,
            url: None,
            message: err.to_string(),
        })],
    }
}

fn import_value(index: usize, value: Value) -> Result<BookSource, ImportError> {
    let url = value
        .get("bookSourceUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let Some(url) = url else {
        return Err(ImportError {
            index,
            url: None,
            message: "缺少有效的 bookSourceUrl".into(),
        });
    };
    let mut source =
        model::book_source::book_source_from_value(value).map_err(|err| ImportError {
            index,
            url: Some(url.clone()),
            message: err.to_string(),
        })?;
    source.book_source_url = url;
    Ok(source)
}

pub use service::local_txt_book as txt;

pub mod corpus;
