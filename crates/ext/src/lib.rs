//! Bounded HTTP client and transactional mirror for the Komga scraper sidecar.

mod mirror;

use http::{
    HeaderMap, HeaderValue, Method, Request, StatusCode, Uri, header,
    uri::{Authority, Scheme},
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::Duration;
use tokio::{net::TcpStream, sync::Semaphore, time::timeout};

pub use mirror::{DisplayTitles, Ratings, mirror};

pub const EXT_API_PREFIX: &str = "/api/ext";
pub const TITLES_PATH: &str = "/api/display-titles";
pub const RATINGS_PATH: &str = "/api/ratings";
pub const SNAPSHOT_LIMIT: usize = 8 * 1024 * 1024;
pub const DETAIL_LIMIT: usize = 2 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const WRITE_TIMEOUT: Duration = Duration::from_secs(45);
static SLOTS: Semaphore = Semaphore::const_new(4);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("scraper base URL must be an HTTP origin without credentials")]
    InvalidOrigin,
    #[error("scraper request target must be an absolute path on the configured origin")]
    InvalidTarget,
    #[error("invalid scraper request")]
    Request(#[from] http::Error),
    #[error("scraper connection failed")]
    Network(#[from] std::io::Error),
    #[error("scraper request failed")]
    Http(#[from] hyper::Error),
    #[error("scraper request timed out")]
    Timeout(#[from] tokio::time::error::Elapsed),
    #[error("scraper response failed or exceeded its size limit")]
    Body,
    #[error("scraper returned HTTP {0}")]
    Status(StatusCode),
    #[error("scraper returned invalid JSON or content type")]
    InvalidJson,
    #[error("scraper mirror database operation failed")]
    Database(#[from] sqlx::Error),
}

pub struct Response {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Response {
    pub fn is_json(&self) -> bool {
        self.headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T, Error> {
        if !self.status.is_success() {
            return Err(Error::Status(self.status));
        }
        if !self.is_json() {
            return Err(Error::InvalidJson);
        }
        serde_json::from_slice(&self.body).map_err(|_| Error::InvalidJson)
    }
}

#[derive(Debug, Clone)]
pub struct Scraper(Authority);

impl Scraper {
    pub fn new(origin: &str) -> Result<Self, Error> {
        let uri: Uri = origin.parse().map_err(|_| Error::InvalidOrigin)?;
        let authority = uri.authority().ok_or(Error::InvalidOrigin)?;
        if uri.scheme() != Some(&Scheme::HTTP)
            || origin.contains('#')
            || !matches!(
                uri.path_and_query().map(|part| part.as_str()),
                None | Some("/")
            )
            || authority.host().is_empty()
            || authority.as_str().contains('@')
        {
            return Err(Error::InvalidOrigin);
        }
        Ok(Self(authority.clone()))
    }

    pub async fn get(&self, path: &str, limit: usize) -> Result<Response, Error> {
        self.request_with_timeout(
            Request::builder(),
            path,
            Bytes::new(),
            limit,
            REQUEST_TIMEOUT,
        )
        .await
    }

    pub async fn post_json(
        &self,
        path: &str,
        body: Option<&Value>,
        limit: usize,
    ) -> Result<Response, Error> {
        let mut request = Request::builder().method(Method::POST);
        let body = match body {
            Some(value) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Bytes::from(serde_json::to_vec(value).map_err(|_| Error::InvalidJson)?)
            }
            None => Bytes::new(),
        };
        self.request_with_timeout(request, path, body, limit, WRITE_TIMEOUT)
            .await
    }

    pub async fn delete(&self, path: &str, limit: usize) -> Result<Response, Error> {
        self.request_with_timeout(
            Request::builder().method(Method::DELETE),
            path,
            Bytes::new(),
            limit,
            WRITE_TIMEOUT,
        )
        .await
    }

    pub async fn put_json(
        &self,
        path: &str,
        body: &Value,
        limit: usize,
    ) -> Result<Response, Error> {
        let request = Request::builder()
            .method(Method::PUT)
            .header(header::CONTENT_TYPE, "application/json");
        let body = Bytes::from(serde_json::to_vec(body).map_err(|_| Error::InvalidJson)?);
        self.request_with_timeout(request, path, body, limit, WRITE_TIMEOUT)
            .await
    }

    pub async fn forward(
        &self,
        method: Method,
        path: &str,
        content_type: Option<&HeaderValue>,
        body: Bytes,
        user_id: &str,
        admin: bool,
    ) -> Result<Response, Error> {
        let mut request = Request::builder()
            .method(method)
            .header("X-RR-User", user_id)
            .header("X-RR-Admin", if admin { "true" } else { "false" });
        if let Some(content_type) = content_type {
            request = request.header(header::CONTENT_TYPE, content_type);
        }
        self.request_with_timeout(request, path, body, SNAPSHOT_LIMIT, REQUEST_TIMEOUT)
            .await
    }

    async fn request_with_timeout(
        &self,
        request: http::request::Builder,
        path: &str,
        body: Bytes,
        limit: usize,
        req_timeout: Duration,
    ) -> Result<Response, Error> {
        let target: Uri = path.parse().map_err(|_| Error::InvalidTarget)?;
        if target.scheme().is_some()
            || target.authority().is_some()
            || !target.path().starts_with('/')
            || target.path().starts_with("//")
            || path.contains('#')
        {
            return Err(Error::InvalidTarget);
        }
        let request = request
            .uri(target)
            .header(header::HOST, self.0.as_str())
            .header(header::CONNECTION, "close")
            .body(Full::new(body))?;
        timeout(req_timeout, async {
            let _permit = SLOTS
                .acquire()
                .await
                .expect("scraper semaphore remains open");
            let host = self.0.host().trim_start_matches('[').trim_end_matches(']');
            let stream = TcpStream::connect((host, self.0.port_u16().unwrap_or(80))).await?;
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;

            let fetch = async {
                let (head, body) = sender.send_request(request).await?.into_parts();
                let body = Limited::new(body, limit)
                    .collect()
                    .await
                    .map_err(|_| Error::Body)?
                    .to_bytes();
                Ok(Response {
                    status: head.status,
                    headers: head.headers,
                    body,
                })
            };
            tokio::pin!(fetch);
            tokio::select! {
                result = &mut fetch => result,
                result = connection => {
                    result?;
                    fetch.await
                }
            }
        })
        .await?
    }

    pub async fn snapshot(&self) -> Result<(Ratings, DisplayTitles), Error> {
        let (ratings, titles) = tokio::try_join!(
            self.get(RATINGS_PATH, SNAPSHOT_LIMIT),
            self.get(TITLES_PATH, SNAPSHOT_LIMIT)
        )?;
        Ok((ratings.json()?, titles.json()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scraper_requires_a_fixed_http_origin() {
        for valid in ["http://127.0.0.1:25", "http://[::1]:80", "http://sidecar/"] {
            assert!(Scraper::new(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "sidecar",
            "https://sidecar",
            "http://caller@sidecar/",
            "http://sidecar/relay",
            "http://sidecar/?target=other",
            "http://sidecar/#fragment",
        ] {
            assert!(Scraper::new(invalid).is_err(), "{invalid}");
        }
    }

    #[tokio::test]
    async fn scraper_rejects_non_local_request_targets_before_connecting() {
        let client = Scraper::new("http://127.0.0.1:1").unwrap();
        for target in [
            "//invalid.example/relay",
            "http://invalid.example/relay",
            "/health#fragment",
            "relative",
        ] {
            assert!(matches!(
                client.get(target, DETAIL_LIMIT).await,
                Err(Error::InvalidTarget)
            ));
            assert!(matches!(
                client.post_json(target, None, DETAIL_LIMIT).await,
                Err(Error::InvalidTarget)
            ));
            assert!(matches!(
                client.delete(target, DETAIL_LIMIT).await,
                Err(Error::InvalidTarget)
            ));
        }
    }
}
