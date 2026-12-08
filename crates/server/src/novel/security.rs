use komga_core::net_guard::{is_blocked_hostname, is_blocked_ip, is_blocked_resolved_ip};
use komga_legado::{
    BoxFuture, HttpRequest, HttpResponse, HttpTransport, LegadoError, PriorityGate,
    acquire_with_budget_pause,
};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use url::{Host, Url};

pub(crate) const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn url_domain(raw: &str) -> String {
    Url::parse(raw.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "<invalid>".to_owned())
}

struct NovelDnsResolver {
    allow_private_networks: bool,
    has_proxy: bool,
    overrides: Arc<RwLock<HashMap<String, IpAddr>>>,
}

impl Resolve for NovelDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().trim_end_matches('.').to_ascii_lowercase();
        let allow_private = self.allow_private_networks;
        let has_proxy = self.has_proxy;
        let overrides = Arc::clone(&self.overrides);
        Box::pin(async move {
            if let Some(ip) = overrides.read().unwrap().get(&host).copied() {
                if !allow_private && is_blocked_resolved_ip(ip, has_proxy) {
                    return Err(Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "blocked private network address",
                    ))
                        as Box<dyn std::error::Error + Send + Sync>);
                }
                let addrs: Addrs = Box::new(std::iter::once(SocketAddr::new(ip, 0)));
                return Ok(addrs);
            }

            if !allow_private && is_blocked_hostname(&host) {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "blocked local hostname",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }

            let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();

            if !allow_private
                && resolved
                    .iter()
                    .any(|addr| is_blocked_resolved_ip(addr.ip(), has_proxy))
            {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "resolved to blocked private network address",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            if resolved.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "dns resolution returned no addresses",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let addrs: Addrs = Box::new(resolved.into_iter());
            Ok(addrs)
        })
    }
}

pub(crate) struct SafeHttpTransport {
    client: reqwest::Client,
    allow_private_networks: bool,
    has_proxy: bool,
    overrides: Arc<RwLock<HashMap<String, IpAddr>>>,
    http_gate: Arc<PriorityGate>,
}

impl SafeHttpTransport {
    pub(crate) fn new(
        allow_private_networks: bool,
        proxy_url: Option<&str>,
        http_concurrency: usize,
    ) -> Result<Self, LegadoError> {
        let proxy_raw = proxy_url.map(str::trim).filter(|s| !s.is_empty());
        let has_proxy = proxy_raw.is_some();
        let overrides = Arc::new(RwLock::new(HashMap::new()));
        let resolver = Arc::new(NovelDnsResolver {
            allow_private_networks,
            has_proxy,
            overrides: Arc::clone(&overrides),
        });

        let roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .map_err(|e| LegadoError::Http(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();

        let mut builder = reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(resolver)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30));

        if let Some(proxy_raw) = proxy_raw {
            let proxy = reqwest::Proxy::all(proxy_raw)
                .map_err(|e| LegadoError::Http(format!("invalid proxy: {e}")))?;
            builder = builder.proxy(proxy);
        } else {
            builder = builder.no_proxy();
        }

        let client = builder
            .build()
            .map_err(|e| LegadoError::Http(e.to_string()))?;
        Ok(Self {
            client,
            allow_private_networks,
            has_proxy,
            overrides,
            http_gate: Arc::new(PriorityGate::new(http_concurrency.max(1))),
        })
    }

    pub(crate) fn add_host_override(&self, host: &str, ip: IpAddr) {
        self.overrides
            .write()
            .unwrap()
            .insert(host.trim().to_ascii_lowercase(), ip);
    }

    pub(crate) async fn validate_url(&self, raw: &str) -> Result<Url, LegadoError> {
        let parsed = Url::parse(raw.trim()).map_err(|e| LegadoError::Http(e.to_string()))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(LegadoError::Http("仅支持 HTTP 和 HTTPS 请求".into()));
        }
        let Some(host) = parsed.host() else {
            return Err(LegadoError::Http("URL 缺少主机名".into()));
        };
        if self.allow_private_networks {
            return Ok(parsed);
        }
        match host {
            Host::Ipv4(ip) => {
                if is_blocked_ip(IpAddr::V4(ip)) {
                    return Err(LegadoError::Http("拒绝访问内网或保留地址".into()));
                }
            }
            Host::Ipv6(ip) => {
                if is_blocked_ip(IpAddr::V6(ip)) {
                    return Err(LegadoError::Http("拒绝访问内网或保留地址".into()));
                }
            }
            Host::Domain(domain) => {
                let lower = domain.trim_end_matches('.').to_ascii_lowercase();
                if is_blocked_hostname(&lower) {
                    return Err(LegadoError::Http("拒绝访问本机或内网域名".into()));
                }
                if let Some(ip) = self.overrides.read().unwrap().get(&lower).copied() {
                    if is_blocked_resolved_ip(ip, self.has_proxy) {
                        return Err(LegadoError::Http("拒绝访问内网或保留地址".into()));
                    }
                    return Ok(parsed);
                }
                let port = parsed.port_or_known_default().unwrap_or(80);
                if let Ok(addrs) = tokio::net::lookup_host((lower.as_str(), port)).await {
                    for addr in addrs {
                        if is_blocked_resolved_ip(addr.ip(), self.has_proxy) {
                            return Err(LegadoError::Http(
                                "域名解析结果包含内网或保留地址，已拒绝".into(),
                            ));
                        }
                    }
                }
            }
        }
        Ok(parsed)
    }

    pub(crate) async fn fetch_url_bytes(
        &self,
        url_raw: &str,
        max_bytes: usize,
    ) -> Result<(Vec<u8>, Option<String>), LegadoError> {
        let mut current = self.validate_url(url_raw).await?;
        for _ in 0..=5 {
            let _permit = acquire_with_budget_pause(&self.http_gate).await;
            let resp = self
                .client
                .get(current.clone())
                .timeout(Duration::from_secs(15))
                .send()
                .await
                .map_err(|e| {
                    LegadoError::Http(format!(
                        "请求 {} 失败: {}",
                        url_domain(current.as_str()),
                        e.without_url()
                    ))
                })?;
            let status = resp.status();
            if status.is_redirection()
                && let Some(loc) = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
            {
                let next = current
                    .join(loc)
                    .map_err(|e| LegadoError::Http(e.to_string()))?;
                current = self.validate_url(next.as_str()).await?;
                continue;
            }
            if !status.is_success() {
                return Err(LegadoError::Http(format!("HTTP {}", status.as_u16())));
            }
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let mut body = Vec::new();
            let mut resp = resp;
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| LegadoError::Http(e.to_string()))?
            {
                if chunk.len() > max_bytes.saturating_sub(body.len()) {
                    return Err(LegadoError::Http("响应体积超过限制".into()));
                }
                body.extend_from_slice(&chunk);
            }
            return Ok((body, content_type));
        }
        Err(LegadoError::Http("重定向次数超限".into()))
    }
}

impl HttpTransport for SafeHttpTransport {
    fn send<'a>(&'a self, req: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, LegadoError>> {
        Box::pin(async move {
            let validated = self.validate_url(&req.url).await?;
            let _permit = acquire_with_budget_pause(&self.http_gate).await;
            let method = reqwest::Method::from_bytes(req.method.as_bytes())
                .map_err(|e| LegadoError::Http(e.to_string()))?;
            let timeout = if req.timeout.is_zero() {
                Duration::from_secs(15)
            } else {
                req.timeout.min(Duration::from_secs(60))
            };
            let mut request = self.client.request(method, validated).timeout(timeout);
            for (name, value) in req.headers {
                request = request.header(name, value);
            }
            if let Some(body) = req.body_bytes {
                request = request.body(body);
            } else if let Some(body) = req.body {
                request = request.body(body);
            }
            let mut response = request.send().await.map_err(|e| {
                tracing::debug!(domain = %url_domain(&req.url), "novel upstream request failed");
                LegadoError::Http(format!(
                    "请求 {} 失败: {}",
                    url_domain(&req.url),
                    e.without_url()
                ))
            })?;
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
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| LegadoError::Http(e.to_string()))?
            {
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

#[cfg(test)]
mod tests {
    use super::*;
    use komga_legado::model::book_source::book_source_from_value;
    use komga_legado::{
        EngineConfig, ExecutionBudget, LegadoEngine, RequestContext, RequestPriority,
        SearchContext, with_request_context,
    };
    use serde_json::json;

    #[test]
    fn blocked_ips_cover_loopback_private_link_local_cgnat_and_v6_mapped() {
        for addr in [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.254",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fc00::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:100.64.0.1",
        ] {
            let ip: IpAddr = addr.parse().unwrap();
            assert!(is_blocked_ip(ip), "expected blocked: {addr}");
        }
        for addr in [
            "8.8.8.8",
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.1",
            "2606:4700:4700::1111",
        ] {
            let ip: IpAddr = addr.parse().unwrap();
            assert!(!is_blocked_ip(ip), "expected allowed: {addr}");
        }
    }

    #[tokio::test]
    async fn redirect_hop_to_private_ip_is_blocked_by_safe_transport() {
        struct RedirectToPrivateMock;
        impl HttpTransport for RedirectToPrivateMock {
            fn send<'a>(
                &'a self,
                req: HttpRequest,
            ) -> BoxFuture<'a, Result<HttpResponse, LegadoError>> {
                Box::pin(async move {
                    if req.url.starts_with("https://public.example.com/") {
                        Ok(HttpResponse {
                            url: req.url,
                            status: 302,
                            headers: vec![("Location".into(), "http://192.168.1.1/secret".into())],
                            body: Vec::new(),
                        })
                    } else {
                        Err(LegadoError::Http("unexpected direct reach".into()))
                    }
                })
            }
        }
        struct CheckedTransport {
            inner: SafeHttpTransport,
            mock: RedirectToPrivateMock,
        }
        impl HttpTransport for CheckedTransport {
            fn send<'a>(
                &'a self,
                req: HttpRequest,
            ) -> BoxFuture<'a, Result<HttpResponse, LegadoError>> {
                Box::pin(async move {
                    self.inner.validate_url(&req.url).await?;
                    self.mock.send(req).await
                })
            }
        }

        let safe = SafeHttpTransport::new(false, None, 48).unwrap();
        safe.add_host_override("public.example.com", "8.8.8.8".parse().unwrap());
        let transport = Arc::new(CheckedTransport {
            inner: safe,
            mock: RedirectToPrivateMock,
        });
        let engine = LegadoEngine::new(EngineConfig::default())
            .unwrap()
            .with_transport(transport);
        let src = book_source_from_value(json!({
            "bookSourceName": "redir",
            "bookSourceUrl": "https://public.example.com",
            "searchUrl": "https://public.example.com/s?q={{key}}",
            "ruleSearch": { "bookList": "div", "name": "text", "bookUrl": "href" }
        }))
        .unwrap();
        let err = engine
            .search(
                &src,
                &SearchContext {
                    keyword: "a".into(),
                    page: 1,
                },
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("拒绝访问内网") || err.to_string().contains("拒绝"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn proxy_allows_fake_ip_resolved_domains_but_blocks_literal_and_other_private_ips() {
        let with_proxy = SafeHttpTransport::new(false, Some("http://127.0.0.1:7897"), 48).unwrap();
        let without_proxy = SafeHttpTransport::new(false, None, 48).unwrap();

        let cases = [
            ("fakeip.example.com", "198.18.1.2"),
            ("fakeip2.example.com", "198.19.255.254"),
            ("priv10.example.com", "10.0.0.5"),
            ("priv192.example.com", "192.168.10.2"),
            ("cgnat.example.com", "100.64.1.1"),
            ("loop.example.com", "127.0.0.1"),
            ("ula.example.com", "fc00::1"),
        ];
        for (host, ip) in cases {
            let parsed: IpAddr = ip.parse().unwrap();
            with_proxy.add_host_override(host, parsed);
            without_proxy.add_host_override(host, parsed);
        }

        assert!(
            with_proxy
                .validate_url("https://fakeip.example.com/book")
                .await
                .is_ok(),
            "proxy should allow 198.18.1.2 for resolved domain"
        );
        assert!(
            with_proxy
                .validate_url("https://fakeip2.example.com/book")
                .await
                .is_ok(),
            "proxy should allow 198.19.255.254 for resolved domain"
        );
        assert!(
            without_proxy
                .validate_url("https://fakeip.example.com/book")
                .await
                .is_err(),
            "without proxy, 198.18.1.2 must still be rejected"
        );

        for blocked_host in [
            "priv10.example.com",
            "priv192.example.com",
            "cgnat.example.com",
            "loop.example.com",
            "ula.example.com",
        ] {
            let url = format!("https://{blocked_host}/");
            assert!(
                with_proxy.validate_url(&url).await.is_err(),
                "proxy must still block resolved private/reserved IP for {blocked_host}"
            );
        }

        assert!(
            with_proxy.validate_url("http://198.18.1.2/").await.is_err(),
            "literal 198.18.1.2 URL must still be rejected even with proxy"
        );
        assert!(
            without_proxy
                .validate_url("http://198.18.1.2/")
                .await
                .is_err(),
            "literal 198.18.1.2 URL must be rejected without proxy"
        );
    }

    #[tokio::test]
    async fn proxy_redirect_to_domain_resolving_to_private_ip_is_blocked() {
        struct RedirectToResolvedPrivateMock;
        impl HttpTransport for RedirectToResolvedPrivateMock {
            fn send<'a>(
                &'a self,
                req: HttpRequest,
            ) -> BoxFuture<'a, Result<HttpResponse, LegadoError>> {
                Box::pin(async move {
                    if req.url.starts_with("https://public.example.com/") {
                        Ok(HttpResponse {
                            url: req.url,
                            status: 302,
                            headers: vec![(
                                "Location".into(),
                                "https://internal.example.com/secret".into(),
                            )],
                            body: Vec::new(),
                        })
                    } else {
                        Err(LegadoError::Http("unexpected direct reach".into()))
                    }
                })
            }
        }
        struct CheckedTransport {
            inner: SafeHttpTransport,
            mock: RedirectToResolvedPrivateMock,
        }
        impl HttpTransport for CheckedTransport {
            fn send<'a>(
                &'a self,
                req: HttpRequest,
            ) -> BoxFuture<'a, Result<HttpResponse, LegadoError>> {
                Box::pin(async move {
                    self.inner.validate_url(&req.url).await?;
                    self.mock.send(req).await
                })
            }
        }

        let safe = SafeHttpTransport::new(false, Some("http://127.0.0.1:7897"), 48).unwrap();
        safe.add_host_override("public.example.com", "198.18.1.2".parse().unwrap());
        safe.add_host_override("internal.example.com", "192.168.10.2".parse().unwrap());
        let transport = Arc::new(CheckedTransport {
            inner: safe,
            mock: RedirectToResolvedPrivateMock,
        });
        let engine = LegadoEngine::new(EngineConfig::default())
            .unwrap()
            .with_transport(transport);
        let src = book_source_from_value(json!({
            "bookSourceName": "redir-proxy",
            "bookSourceUrl": "https://public.example.com",
            "searchUrl": "https://public.example.com/s?q={{key}}",
            "ruleSearch": { "bookList": "div", "name": "text", "bookUrl": "href" }
        }))
        .unwrap();
        let err = engine
            .search(
                &src,
                &SearchContext {
                    keyword: "a".into(),
                    page: 1,
                },
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("拒绝"), "{err}");
    }

    #[tokio::test]
    async fn dns_resolver_matches_proxy_fake_ip_rules() {
        use std::str::FromStr;

        let make_resolver = |has_proxy: bool| {
            let overrides = Arc::new(RwLock::new(HashMap::new()));
            overrides
                .write()
                .unwrap()
                .insert("fakeip.example.com".into(), "198.18.1.2".parse().unwrap());
            overrides
                .write()
                .unwrap()
                .insert("priv10.example.com".into(), "10.0.0.5".parse().unwrap());
            overrides
                .write()
                .unwrap()
                .insert("priv192.example.com".into(), "192.168.10.2".parse().unwrap());
            NovelDnsResolver {
                allow_private_networks: false,
                has_proxy,
                overrides,
            }
        };

        let with_proxy = make_resolver(true);
        let resolved = with_proxy
            .resolve(Name::from_str("fakeip.example.com").unwrap())
            .await
            .expect("proxy resolver should allow 198.18.1.2")
            .collect::<Vec<_>>();
        assert_eq!(
            resolved,
            vec![SocketAddr::new("198.18.1.2".parse().unwrap(), 0)]
        );

        for blocked in ["priv10.example.com", "priv192.example.com"] {
            assert!(
                with_proxy
                    .resolve(Name::from_str(blocked).unwrap())
                    .await
                    .is_err(),
                "proxy resolver must still reject {blocked}"
            );
        }

        let without_proxy = make_resolver(false);
        assert!(
            without_proxy
                .resolve(Name::from_str("fakeip.example.com").unwrap())
                .await
                .is_err(),
            "non-proxy resolver must reject 198.18.1.2"
        );
    }

    /// Minimal HTTP site: answers every request with `ok`.
    async fn ok_site() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = [0_u8; 4096];
                let _ = socket.read(&mut request).await;
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
            }
        });
        format!("http://{addr}/")
    }

    /// Polls `request` while the sole permit is taken: the budget must be paused with its
    /// elapsed time frozen, and resume once the permit is released.
    async fn assert_queue_wait_is_not_counted<T: std::fmt::Debug>(
        transport: &SafeHttpTransport,
        request: impl Future<Output = Result<T, LegadoError>>,
    ) {
        let sole = transport
            .http_gate
            .acquire(RequestPriority::Background)
            .await;
        let budget = ExecutionBudget::pause_only();
        let context = RequestContext {
            priority: RequestPriority::Background,
            budget: Some(Arc::clone(&budget)),
        };
        let mut request = std::pin::pin!(with_request_context(context, request));
        let first = std::future::poll_fn(|cx| std::task::Poll::Ready(request.as_mut().poll(cx)));
        assert!(first.await.is_pending(), "the sole permit is taken");
        assert!(budget.is_paused(), "queue wait must pause the budget");
        let frozen = budget.active_elapsed();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(budget.active_elapsed(), frozen);

        drop(sole);
        tokio::time::timeout(Duration::from_secs(30), request)
            .await
            .expect("queued request must run after release")
            .unwrap();
        assert!(!budget.is_paused());
        assert!(budget.active_elapsed() > frozen);
    }

    #[tokio::test]
    async fn waiting_for_the_http_permit_pauses_the_budget() {
        let url = ok_site().await;
        let transport = SafeHttpTransport::new(true, None, 1).unwrap();
        let request = HttpRequest {
            url: url.clone(),
            method: "GET".into(),
            ..Default::default()
        };
        assert_queue_wait_is_not_counted(&transport, transport.send(request)).await;
        assert_queue_wait_is_not_counted(&transport, transport.fetch_url_bytes(&url, 16)).await;
    }
}
