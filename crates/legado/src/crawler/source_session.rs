use super::fetcher::{
    data_uri_response, decode_body, is_xml_response, FetchResponse, HttpMethod, RequestSpec,
};
use super::http_client::MAX_RESPONSE_BYTES;
use crate::{
    CookieStoreProvider, EngineConfig, HttpRequest, HttpResponse, HttpTransport, LegadoError,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::{sleep_until, Instant};

pub(crate) struct SourceSession {
    pub source_url: String,
    pub cookies: Arc<dyn CookieStoreProvider>,
    state: Mutex<HashMap<String, String>>,
    store: Mutex<HashMap<String, String>>,
    next_request: tokio::sync::Mutex<Instant>,
}

impl SourceSession {
    pub fn new(source_url: String, cookies: Arc<dyn CookieStoreProvider>) -> Self {
        Self {
            source_url,
            cookies,
            state: Mutex::default(),
            store: Mutex::default(),
            next_request: tokio::sync::Mutex::new(Instant::now()),
        }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.state.lock().unwrap().get(key).cloned()
    }

    pub fn store_get(&self, key: &str) -> Option<String> {
        self.store.lock().unwrap().get(key).cloned()
    }

    pub fn update_store(&self, update: impl FnOnce(&mut HashMap<String, String>)) {
        let mut store = self.store.lock().unwrap();
        update(&mut store);
        store.retain(|key, value| key.len() <= 4096 && value.len() <= 1024 * 1024);
        if store.len() > 128 {
            store.clear();
        }
    }

    pub fn put(&self, key: &str, value: Option<&str>) -> bool {
        let mut state = self.state.lock().unwrap();
        if let Some(value) = value {
            if key.len() > 4096
                || value.len() > 1024 * 1024
                || (state.len() >= 128 && !state.contains_key(key))
            {
                return false;
            }
            state.insert(key.to_owned(), value.to_owned());
        } else {
            state.remove(key);
        }
        true
    }
}

#[derive(Clone)]
pub(crate) struct SourceHttpContext {
    pub session: Arc<SourceSession>,
    pub config: EngineConfig,
    pub transport: Arc<dyn HttpTransport>,
    pub browser: Arc<dyn crate::BrowserProvider>,
    pub verification: Arc<dyn crate::VerificationCodeProvider>,
    pub cookie_jar_enabled: bool,
    pub rate: Option<String>,
}

impl SourceHttpContext {
    pub async fn request(
        &self,
        spec: RequestSpec,
        raw: bool,
    ) -> Result<FetchResponse, LegadoError> {
        if let Some(response) = data_uri_response(&spec)? {
            return Ok(response);
        }
        let timeout = spec.timeout.map_or(self.config.request_timeout, |t| {
            t.min(self.config.request_timeout)
        });
        crate::concurrency::run_with_pausable_timeout(
            timeout,
            self.request_inner(spec, raw, timeout),
        )
        .await
        .map_err(|_| LegadoError::Timeout)?
    }

    async fn request_inner(
        &self,
        spec: RequestSpec,
        raw: bool,
        timeout: Duration,
    ) -> Result<FetchResponse, LegadoError> {
        let mut req = HttpRequest {
            url: spec.url,
            method: match spec.method {
                HttpMethod::GET => "GET",
                HttpMethod::POST => "POST",
                HttpMethod::HEAD => "HEAD",
                HttpMethod::PUT => "PUT",
                HttpMethod::PATCH => "PATCH",
                HttpMethod::DELETE => "DELETE",
            }
            .into(),
            headers: spec.headers,
            body: spec.body,
            body_bytes: spec.body_bytes,
            charset: spec.charset,
            follow_redirects: spec.follow_redirects,
            timeout,
        };
        req.headers.retain(|(key, _)| {
            !key.eq_ignore_ascii_case("host") && !key.eq_ignore_ascii_case("proxy")
        });
        if req.method == "POST"
            && !req
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        {
            req.headers.push((
                "Content-Type".into(),
                "application/x-www-form-urlencoded".into(),
            ));
        }
        let mut result = self.send_with_redirects(&req).await;
        for _ in 0..spec.retry.min(2) {
            if result
                .as_ref()
                .is_ok_and(|response| (200..400).contains(&response.status))
            {
                break;
            }
            result = self.send_with_redirects(&req).await;
        }
        let HttpResponse {
            url,
            status,
            headers,
            body,
        } = result?;
        let content_type = headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("content-type"))
            .map(|(_, val)| val.clone());
        let mut decoded = if spec
            .response_type
            .as_ref()
            .is_some_and(|v| !v.trim().is_empty())
        {
            hex::encode(&body)
        } else if raw {
            String::new()
        } else {
            decode_body(&body, req.charset.as_deref(), content_type.as_deref())
        };
        if is_xml_response(content_type.as_deref(), &decoded)
            && !decoded.trim_start().starts_with("<?xml")
        {
            decoded.insert_str(0, "<?xml version=\"1.0\"?>");
        }
        Ok(FetchResponse {
            url,
            status,
            headers,
            body: decoded,
            raw_body: if raw { body } else { Vec::new() },
            content_type,
            is_successful: (200..300).contains(&status),
        })
    }

    async fn send_with_redirects(
        &self,
        original: &HttpRequest,
    ) -> Result<HttpResponse, LegadoError> {
        let mut request = original.clone();
        let mut current = url::Url::parse(&request.url).map_err(LegadoError::http)?;
        request.url = current.to_string();
        for _ in 0..=10 {
            if !matches!(current.scheme(), "http" | "https") {
                return Err(LegadoError::Http("仅支持 HTTP 和 HTTPS 请求".into()));
            }
            self.wait_for_slot().await;
            let mut outgoing = request.clone();
            if self.cookie_jar_enabled
                && !outgoing
                    .headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("cookie"))
            {
                if let Some(value) = self
                    .session
                    .cookies
                    .get_header(&self.session.source_url, &outgoing.url)
                {
                    outgoing.headers.push(("Cookie".into(), value));
                }
            }
            let mut response = self.transport.send(outgoing).await?;
            if response.body.len() > MAX_RESPONSE_BYTES {
                return Err(LegadoError::Http("HTTP 响应超过 16 MiB".into()));
            }
            if response.url.is_empty() {
                response.url.clone_from(&request.url);
            }
            if self.cookie_jar_enabled {
                for (_, value) in response
                    .headers
                    .iter()
                    .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
                {
                    self.session.cookies.set_from_header(
                        &self.session.source_url,
                        &response.url,
                        value,
                    );
                }
            }
            let location = response
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("location"));
            let Some((_, location)) = location.filter(|_| {
                request.follow_redirects && matches!(response.status, 301 | 302 | 303 | 307 | 308)
            }) else {
                return Ok(response);
            };
            let next = current.join(location).map_err(LegadoError::http)?;
            if next.origin() != current.origin() {
                request.headers.retain(|(key, _)| {
                    !["authorization", "proxy-authorization", "cookie"]
                        .iter()
                        .any(|name| key.eq_ignore_ascii_case(name))
                });
            }
            if response.status == 303 && request.method != "HEAD"
                || matches!(response.status, 301 | 302) && request.method == "POST"
            {
                request.method = "GET".into();
                request.body = None;
                request.body_bytes = None;
                request.headers.retain(|(key, _)| {
                    !key.eq_ignore_ascii_case("content-type")
                        && !key.eq_ignore_ascii_case("content-length")
                });
            }
            request.url = next.to_string();
            current = next;
        }
        Err(LegadoError::Http("HTTP 重定向次数超限".into()))
    }

    async fn wait_for_slot(&self) {
        let parsed_rate = self.rate.as_deref().and_then(parse_concurrent_rate);
        let interval = match parsed_rate {
            Some(rate) => rate.max(self.config.min_request_interval),
            None => self
                .config
                .default_request_interval
                .unwrap_or(self.config.min_request_interval),
        };
        if interval.is_zero() {
            return;
        }
        let mut next = self.session.next_request.lock().await;
        sleep_until(*next).await;
        *next = Instant::now() + interval.min(Duration::from_secs(3600));
    }
}

fn parse_concurrent_rate(raw: &str) -> Option<Duration> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((count, ms)) = trimmed.split_once('/') {
        let count = count.trim().parse::<u64>().ok()?.max(1);
        let ms = ms.trim().parse::<u64>().ok()?;
        return Some(Duration::from_millis(ms / count));
    }
    trimmed.parse::<u64>().ok().map(Duration::from_millis)
}
