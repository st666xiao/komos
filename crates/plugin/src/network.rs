use crate::host::rr::source::host_http::{Request, Response, TextResponse};
use crate::manifest::Source;
use crate::{DnsResolver, LoadError, SourceError};
use cookie_store::CookieStore;
use futures_util::future::BoxFuture;
use komga_core::net_guard::{is_blocked_hostname, is_blocked_ip, is_blocked_resolved_ip};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{self, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, Proxy, StatusCode};
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::{Instant, sleep};
use url::{Host, Url};

const MAX_HEADERS: usize = 16 * 1024;
const MAX_BODY: usize = 256 * 1024;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;
const MAX_CALL_BYTES: usize = 32 * 1024 * 1024;
const MAX_COOKIES: usize = 200;
const MAX_COOKIE_BYTES: usize = 64 * 1024;
pub(crate) const MAX_URL: usize = 4096;

pub(crate) struct SystemDns;

impl DnsResolver for SystemDns {
    fn resolve<'a>(&'a self, host: &'a str) -> BoxFuture<'a, io::Result<Vec<SocketAddr>>> {
        Box::pin(async move { Ok(tokio::net::lookup_host((host, 0)).await?.collect()) })
    }
}

pub(crate) async fn resolve_checked(
    host: &str,
    test_hosts: &HashMap<String, SocketAddr>,
    resolver: &dyn DnsResolver,
    has_proxy: bool,
) -> Result<Vec<SocketAddr>, SourceError> {
    if let Some(address) = test_hosts.get(host) {
        return Ok(vec![*address]);
    }
    if is_blocked_hostname(host) {
        return Err(SourceError::Denied("local DNS name".into()));
    }
    let addresses = resolver
        .resolve(host)
        .await
        .map_err(|_| SourceError::Network("DNS lookup failed".into()))?;
    if addresses.is_empty() {
        return Err(SourceError::Network("empty DNS result".into()));
    }
    if addresses
        .iter()
        .any(|address| is_blocked_resolved_ip(address.ip(), has_proxy))
    {
        return Err(SourceError::Denied(
            "DNS includes a private or reserved address".into(),
        ));
    }
    Ok(addresses)
}

struct PinnedDns {
    host: String,
    addresses: Vec<SocketAddr>,
}

impl Resolve for PinnedDns {
    fn resolve(&self, name: Name) -> Resolving {
        if name.as_str() != self.host {
            return Box::pin(async { Err(io::Error::other("unexpected DNS name").into()) });
        }
        let addresses: Addrs = Box::new(self.addresses.clone().into_iter());
        Box::pin(async { Ok(addresses) })
    }
}

pub(crate) struct Network {
    tls: rustls::ClientConfig,
    proxy: Option<Proxy>,
}

impl Network {
    pub(crate) fn new(proxy: Option<&str>) -> Result<Self, LoadError> {
        let roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .map_err(|_| LoadError::Internal("invalid TLS configuration".into()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let proxy = proxy
            .map(str::trim)
            .filter(|proxy| !proxy.is_empty())
            .map(Proxy::all)
            .transpose()
            .map_err(|_| LoadError::Internal("invalid plugin proxy".into()))?;
        Ok(Self { tls, proxy })
    }

    pub(crate) fn has_proxy(&self) -> bool {
        self.proxy.is_some()
    }

    fn client(
        &self,
        host: &str,
        addresses: Vec<SocketAddr>,
        use_proxy: bool,
    ) -> Result<Client, SourceError> {
        let builder = Client::builder()
            .use_preconfigured_tls(self.tls.clone())
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .pool_max_idle_per_host(0);
        let builder = match self.proxy.as_ref().filter(|_| use_proxy) {
            Some(proxy) => builder.proxy(proxy.clone()),
            None => builder.dns_resolver(Arc::new(PinnedDns {
                host: host.into(),
                addresses,
            })),
        };
        builder
            .build()
            .map_err(|_| SourceError::Network("cannot create HTTP client".into()))
    }
}

pub(crate) struct Rate(Mutex<(Instant, f64)>);

impl Default for Rate {
    fn default() -> Self {
        Self(Mutex::new((Instant::now(), 8.0)))
    }
}

impl Rate {
    async fn acquire(&self) {
        loop {
            let delay = {
                let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
                let now = Instant::now();
                let tokens = (state.1 + (now - state.0).as_secs_f64() * 4.0).min(8.0);
                if tokens >= 1.0 {
                    *state = (now, tokens - 1.0);
                    return;
                }
                *state = (now, tokens);
                Duration::from_secs_f64((1.0 - tokens) / 4.0)
            };
            sleep(delay).await;
        }
    }
}

#[derive(Default)]
pub(crate) struct CookieJar(Mutex<CookieState>);

#[derive(Default)]
struct CookieState {
    store: CookieStore,
    changed: bool,
}

impl CookieJar {
    fn header(&self, url: &Url) -> Option<HeaderValue> {
        let state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let cookies = state
            .store
            .get_request_values(url)
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        if cookies.is_empty() {
            return None;
        }
        HeaderValue::from_str(&cookies).ok().map(sensitive)
    }

    fn accept(&self, headers: &HeaderMap, url: &Url) -> Result<(), SourceError> {
        if !headers.contains_key(header::SET_COOKIE) {
            return Ok(());
        }
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let mut store = CookieStore::from_cookies(
            state
                .store
                .iter_unexpired()
                .cloned()
                .map(Ok::<_, std::convert::Infallible>),
            false,
        )
        .unwrap_or_default();
        for cookie in headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
        {
            // CookieStore::store_response_cookies logs cookie values in debug mode.
            let _ = store.parse(cookie, url);
        }
        let updated = serialize_cookies(&store)?;
        if updated != serialize_cookies(&state.store)? {
            state.store = store;
            state.changed = true;
        }
        Ok(())
    }

    pub(crate) fn export(&self) -> Vec<u8> {
        let state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        serialize_cookies(&state.store).unwrap_or_default()
    }

    pub(crate) fn import(&self, bytes: &[u8]) -> Result<(), SourceError> {
        if bytes.len() > MAX_COOKIE_BYTES {
            return Err(SourceError::Limit("cookie bytes limit exceeded".into()));
        }
        let store = cookie_store::serde::json::load(bytes)
            .map_err(|_| SourceError::Parse("invalid cookie store".into()))?;
        serialize_cookies(&store)?;
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        *state = CookieState {
            store,
            changed: false,
        };
        Ok(())
    }

    pub(crate) fn changed(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .changed
    }
}

fn serialize_cookies(store: &CookieStore) -> Result<Vec<u8>, SourceError> {
    let mut entries = store.iter_unexpired().collect::<Vec<_>>();
    if entries.len() > MAX_COOKIES {
        return Err(SourceError::Limit("cookie count limit exceeded".into()));
    }
    entries.sort_unstable_by(|a, b| {
        a.domain
            .as_cow()
            .cmp(&b.domain.as_cow())
            .then_with(|| a.path.as_ref().cmp(b.path.as_ref()))
            .then_with(|| a.name().cmp(b.name()))
    });
    let data = serde_json::to_vec(&entries)
        .map_err(|_| SourceError::Other("cannot serialize cookies".into()))?;
    if data.len() > MAX_COOKIE_BYTES {
        return Err(SourceError::Limit("cookie bytes limit exceeded".into()));
    }
    Ok(data)
}

fn sensitive(mut value: HeaderValue) -> HeaderValue {
    value.set_sensitive(true);
    value
}

pub(crate) struct HttpCall {
    network: Arc<Network>,
    resolver: Arc<dyn DnsResolver>,
    test_hosts: Arc<HashMap<String, SocketAddr>>,
    jar: Arc<CookieJar>,
    rate: Arc<Rate>,
    requests: u32,
    bytes: usize,
    pub(crate) response_limit: usize,
    pub(crate) read_only: bool,
}

impl HttpCall {
    pub(crate) fn new(
        network: Arc<Network>,
        resolver: Arc<dyn DnsResolver>,
        test_hosts: Arc<HashMap<String, SocketAddr>>,
        jar: Arc<CookieJar>,
        rate: Arc<Rate>,
        requests: u32,
    ) -> Self {
        Self {
            network,
            resolver,
            test_hosts,
            jar,
            rate,
            requests,
            bytes: MAX_CALL_BYTES,
            response_limit: MAX_RESPONSE,
            read_only: false,
        }
    }

    pub(crate) fn set_total_limit(&mut self, bytes: usize) {
        self.bytes = bytes;
    }

    pub(crate) async fn fetch(
        &mut self,
        source: &Source,
        request: Request,
    ) -> Result<Response, SourceError> {
        let mut method = allowed_method(&request.method)?;
        if self.read_only && !matches!(method, Method::GET | Method::HEAD) {
            return Err(SourceError::Denied(
                "plugin test requires GET or HEAD".into(),
            ));
        }
        let mut url = checked_url(&request.url, source)?;
        let mut headers = parse_headers(request.headers)?;
        let mut body = request.body;
        if body.as_ref().is_some_and(|body| body.len() > MAX_BODY) {
            return Err(SourceError::Limit("request body limit exceeded".into()));
        }

        for hop in 0..=5 {
            if self.bytes == 0 {
                return Err(SourceError::Limit("response body limit exceeded".into()));
            }
            let host = url.host_str().ok_or_else(url_denied)?;
            let use_proxy = self.network.has_proxy() && !self.test_hosts.contains_key(host);
            let addresses =
                resolve_checked(host, &self.test_hosts, self.resolver.as_ref(), use_proxy).await?;
            self.requests = self
                .requests
                .checked_sub(1)
                .ok_or_else(|| SourceError::Limit("request count limit exceeded".into()))?;
            self.rate.acquire().await;

            let client = self.network.client(host, addresses, use_proxy)?;
            let mut outgoing = headers.clone();
            if let Some(cookie) = self.jar.header(&url) {
                outgoing.insert(header::COOKIE, cookie);
            }
            check_header_bytes(&outgoing)?;
            let mut request = client
                .request(method.clone(), url.clone())
                .headers(outgoing);
            if let Some(body) = &body {
                request = request.body(body.clone());
            }
            let mut response = request
                .send()
                .await
                .map_err(|_| SourceError::Network("HTTP request failed".into()))?;
            check_header_bytes(response.headers())?;
            self.jar.accept(response.headers(), &url)?;

            let status = response.status();
            if matches!(
                status,
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            ) && let Some(location) = response.headers().get(header::LOCATION)
            {
                if hop == 5 {
                    return Err(SourceError::Limit("redirect count limit exceeded".into()));
                }
                let location = location.to_str().map_err(|_| url_denied())?;
                let next = url.join(location).map_err(|_| url_denied())?;
                if next.as_str().len() > MAX_URL || !source.allows(&next) {
                    return Err(url_denied());
                }
                if url.host() != next.host() {
                    headers = headers
                        .iter()
                        .filter(|(name, _)| {
                            *name != header::AUTHORIZATION && !name.as_str().starts_with("x-")
                        })
                        .map(|(name, value)| (name.clone(), value.clone()))
                        .collect();
                }
                if status == StatusCode::SEE_OTHER
                    || (matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND)
                        && method == Method::POST)
                {
                    method = Method::GET;
                    body = None;
                    headers.remove(header::CONTENT_TYPE);
                    headers.remove(header::CONTENT_ENCODING);
                }
                url = next;
                continue;
            }

            let headers = response
                .headers()
                .iter()
                .filter(|(name, _)| *name != header::SET_COOKIE)
                .filter_map(|(name, value)| {
                    Some((name.to_string(), value.to_str().ok()?.to_owned()))
                })
                .collect();
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| SourceError::Network("HTTP read failed".into()))?
            {
                let exceeds_total = chunk.len() > self.bytes;
                self.bytes = self.bytes.saturating_sub(chunk.len());
                if exceeds_total || chunk.len() > self.response_limit.saturating_sub(bytes.len()) {
                    return Err(SourceError::Limit("response body limit exceeded".into()));
                }
                bytes.extend_from_slice(&chunk);
            }
            tracing::debug!(target: "plugin", domain = host, method = %method, status = status.as_u16(), bytes = bytes.len(), "plugin HTTP response");
            return Ok(Response {
                status: status.as_u16(),
                url: url.into(),
                headers,
                body: bytes,
            });
        }
        Err(SourceError::Limit("redirect count limit exceeded".into()))
    }
}

pub(crate) fn into_text(response: Response) -> TextResponse {
    let encoding = response
        .headers
        .iter()
        .find(|(name, _)| name == "content-type")
        .and_then(|(_, value)| {
            value.split(';').skip(1).find_map(|part| {
                let (name, label) = part.split_once('=')?;
                name.trim()
                    .eq_ignore_ascii_case("charset")
                    .then(|| {
                        encoding_rs::Encoding::for_label(label.trim().trim_matches('"').as_bytes())
                    })
                    .flatten()
            })
        })
        .unwrap_or(encoding_rs::UTF_8);
    let (text, _, _) = encoding.decode(&response.body);
    TextResponse {
        status: response.status,
        url: response.url,
        headers: response.headers,
        text: text.into_owned(),
    }
}

fn allowed_method(raw: &str) -> Result<Method, SourceError> {
    let method = Method::from_bytes(raw.as_bytes()).map_err(|_| method_denied())?;
    match method {
        Method::GET
        | Method::HEAD
        | Method::POST
        | Method::PUT
        | Method::DELETE
        | Method::PATCH => Ok(method),
        _ => Err(method_denied()),
    }
}

fn method_denied() -> SourceError {
    SourceError::Denied("HTTP method not permitted".into())
}

fn url_denied() -> SourceError {
    SourceError::Denied("URL not permitted by manifest".into())
}

fn checked_url(raw: &str, source: &Source) -> Result<Url, SourceError> {
    if raw.len() > MAX_URL {
        return Err(url_denied());
    }
    let url = Url::parse(raw).map_err(|_| url_denied())?;
    if !source.allows(&url) {
        return Err(url_denied());
    }
    Ok(url)
}

fn parse_headers(entries: Vec<(String, String)>) -> Result<HeaderMap, SourceError> {
    let mut remaining = MAX_HEADERS;
    let mut headers = HeaderMap::new();
    for (name, value) in entries {
        remaining = remaining
            .checked_sub(name.len() + value.len() + 4)
            .ok_or_else(headers_limit)?;
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| header_denied())?;
        if forbidden_header(&name) {
            return Err(header_denied());
        }
        let value = HeaderValue::from_str(&value).map_err(|_| header_denied())?;
        headers.append(name, sensitive(value));
    }
    Ok(headers)
}

pub(crate) fn forbidden_header(name: &HeaderName) -> bool {
    matches!(
        *name,
        header::HOST
            | header::CONTENT_LENGTH
            | header::CONNECTION
            | header::TRANSFER_ENCODING
            | header::COOKIE
    ) || name.as_str().starts_with("proxy-")
}

fn check_header_bytes(headers: &HeaderMap) -> Result<(), SourceError> {
    let bytes = headers
        .iter()
        .map(|(name, value)| name.as_str().len() + value.len() + 4)
        .sum::<usize>();
    if bytes > MAX_HEADERS {
        return Err(headers_limit());
    }
    Ok(())
}

fn header_denied() -> SourceError {
    SourceError::Denied("HTTP header not permitted".into())
}

fn headers_limit() -> SourceError {
    SourceError::Limit("HTTP header limit exceeded".into())
}

#[derive(Debug)]
pub enum RepositoryHttpError {
    Denied,
    TooLarge,
    Unavailable,
}

pub struct RepositoryHttp {
    network: Network,
    test_hosts: HashMap<String, SocketAddr>,
}

impl RepositoryHttp {
    pub fn new(
        proxy: Option<&str>,
        test_hosts: HashMap<String, SocketAddr>,
    ) -> Result<Self, LoadError> {
        Ok(Self {
            network: Network::new(proxy)?,
            test_hosts,
        })
    }

    pub fn allows(&self, url: &Url) -> bool {
        let host_allowed = match url.host() {
            Some(Host::Domain(host)) => !is_blocked_hostname(host),
            Some(Host::Ipv4(ip)) => !is_blocked_ip(ip.into()),
            Some(Host::Ipv6(ip)) => !is_blocked_ip(ip.into()),
            None => false,
        };
        url.as_str().len() <= MAX_URL
            && host_allowed
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && (url.scheme() == "https"
                || (url.scheme() == "http"
                    && url
                        .host_str()
                        .is_some_and(|host| self.test_hosts.contains_key(host))))
    }

    pub async fn get(&self, url: Url, max_bytes: usize) -> Result<Vec<u8>, RepositoryHttpError> {
        tokio::time::timeout(Duration::from_secs(15), self.fetch(url, max_bytes))
            .await
            .map_err(|_| RepositoryHttpError::Unavailable)?
    }

    async fn fetch(&self, mut url: Url, max_bytes: usize) -> Result<Vec<u8>, RepositoryHttpError> {
        use RepositoryHttpError::{Denied, TooLarge, Unavailable};

        if !self.allows(&url) {
            return Err(Denied);
        }

        for hop in 0..=3 {
            let host = url.host_str().ok_or(Denied)?;
            let use_proxy = self.network.has_proxy() && !self.test_hosts.contains_key(host);
            let addresses = match url.host().ok_or(Denied)? {
                Host::Domain(_) => resolve_checked(host, &self.test_hosts, &SystemDns, use_proxy)
                    .await
                    .map_err(|error| match error {
                        SourceError::Denied(_) => Denied,
                        _ => Unavailable,
                    })?,
                Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), 0)],
                Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), 0)],
            };
            let client = self
                .network
                .client(host, addresses, use_proxy)
                .map_err(|_| Unavailable)?;
            let mut response = client
                .get(url.clone())
                .send()
                .await
                .map_err(|_| Unavailable)?;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(Denied)?;
                let next = url.join(location).map_err(|_| Denied)?;
                if hop == 3 || next.origin() != url.origin() || !self.allows(&next) {
                    return Err(Denied);
                }
                url = next;
                continue;
            }
            if !response.status().is_success() {
                return Err(Unavailable);
            }
            if response
                .content_length()
                .is_some_and(|len| len > max_bytes as u64)
            {
                return Err(TooLarge);
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| Unavailable)? {
                if chunk.len() > max_bytes - bytes.len() {
                    return Err(TooLarge);
                }
                bytes.extend_from_slice(&chunk);
            }
            return Ok(bytes);
        }
        Err(Denied)
    }
}
