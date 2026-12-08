use crate::{
    BoxFuture, CookieStoreProvider, HttpRequest, HttpResponse, HttpTransport, LegadoError,
};
use std::collections::HashMap;
use std::sync::Mutex;
use url::Url;

#[derive(Debug, Default)]
pub struct MemoryCookieStore(Mutex<HashMap<String, cookie_store::CookieStore>>);

impl CookieStoreProvider for MemoryCookieStore {
    fn get_header(&self, source_url: &str, url: &str) -> Option<String> {
        let url = Url::parse(url).ok()?;
        let stores = self.0.lock().unwrap();
        let value = stores
            .get(source_url)?
            .get_request_values(&url)
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        (!value.is_empty()).then_some(value)
    }

    fn set_from_header(&self, source_url: &str, url: &str, set_cookie: &str) {
        if let Ok(url) = Url::parse(url) {
            let _ = self
                .0
                .lock()
                .unwrap()
                .entry(source_url.into())
                .or_default()
                .parse(set_cookie, &url);
        }
    }

    fn remove(&self, source_url: &str, url: &str, name: &str) {
        let Ok(url) = Url::parse(url) else { return };
        let mut stores = self.0.lock().unwrap();
        let Some(store) = stores.get_mut(source_url) else {
            return;
        };
        let matches: Vec<_> = store
            .matches(&url)
            .iter()
            .filter(|cookie| cookie.name() == name)
            .map(|cookie| (String::from(&cookie.domain), String::from(&cookie.path)))
            .collect();
        for (domain, path) in matches {
            store.remove(&domain, &path, name);
        }
    }

    fn clear(&self, source_url: &str) {
        self.0.lock().unwrap().remove(source_url);
    }
}

pub(crate) const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct ReqwestTransport(reqwest::Client);

impl ReqwestTransport {
    pub fn new() -> Result<Self, LegadoError> {
        let options = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .map_err(LegadoError::http)?
        .with_root_certificates(rustls::RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
        .with_no_client_auth();
        reqwest::Client::builder()
            .use_preconfigured_tls(options)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map(Self)
            .map_err(LegadoError::http)
    }
}

impl HttpTransport for ReqwestTransport {
    fn send(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, LegadoError>> {
        Box::pin(async move {
            let method =
                reqwest::Method::from_bytes(req.method.as_bytes()).map_err(LegadoError::http)?;
            let mut request = self.0.request(method, req.url).timeout(req.timeout);
            for (name, value) in req.headers {
                request = request.header(name, value);
            }
            if let Some(body) = req.body_bytes {
                request = request.body(body);
            } else if let Some(body) = req.body {
                request = request.body(body);
            }
            let mut response = request.send().await.map_err(LegadoError::http)?;
            let url = response.url().to_string();
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .filter_map(|(name, value)| {
                    Some((name.to_string(), value.to_str().ok()?.to_owned()))
                })
                .collect();
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(LegadoError::http)? {
                if chunk.len() > MAX_RESPONSE_BYTES - body.len() {
                    return Err(LegadoError::Http("HTTP 响应超过 16 MiB".into()));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(HttpResponse {
                url,
                status,
                headers,
                body,
            })
        })
    }
}
