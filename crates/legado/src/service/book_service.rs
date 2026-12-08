use crate::crawler::{
    fetcher::{FetchResponse, RequestSpec, StrResponse},
    http_client::ReqwestTransport,
    source_session::{SourceHttpContext, SourceSession},
    url_analyzer::{analyze_url, split_url_options},
};
use crate::model::book_source::ExploreKind;
use crate::parser::{
    js::{self, JsBookContext},
    rule_engine::RuleEngine,
};
use crate::{
    acquire_with_budget_pause, current_request_context, Book, BookChapter, BookInfoContext,
    BookSource, BrowserProvider, BrowserRequest, BrowserResponse, ChapterContent, ContentContext,
    CookieStoreProvider, EngineConfig, ExploreContext, HttpTransport, JsCancelSignal, LegadoError,
    LoginResult, MemoryCookieStore, PriorityGate, RejectVerificationCodeProvider, SearchBook,
    SearchContext, SimulatedBrowserProvider, TocContext, VerificationCodeProvider,
};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

pub struct LegadoEngine {
    config: EngineConfig,
    transport: Arc<dyn HttpTransport>,
    cookies: Arc<dyn CookieStoreProvider>,
    browser: Arc<dyn BrowserProvider>,
    verification: Arc<dyn VerificationCodeProvider>,
    js_gate: Arc<PriorityGate>,
    sessions: Mutex<HashMap<String, Arc<SourceSession>>>,
}

impl LegadoEngine {
    pub fn new(config: EngineConfig) -> Result<Self, LegadoError> {
        let js_gate = Arc::new(PriorityGate::new(config.js_concurrency.max(1)));
        Ok(Self {
            config,
            transport: Arc::new(ReqwestTransport::new()?),
            cookies: Arc::new(MemoryCookieStore::default()),
            browser: Arc::new(SimulatedBrowserProvider),
            verification: Arc::new(RejectVerificationCodeProvider),
            js_gate,
            sessions: Mutex::default(),
        })
    }

    pub fn with_js_gate(mut self, js_gate: Arc<PriorityGate>) -> Self {
        self.js_gate = js_gate;
        self
    }

    pub fn with_transport(mut self, transport: Arc<dyn HttpTransport>) -> Self {
        self.transport = transport;
        self
    }

    pub fn with_cookie_store(mut self, cookies: Arc<dyn CookieStoreProvider>) -> Self {
        self.cookies = cookies;
        self.sessions = Mutex::default();
        self
    }

    pub fn with_browser_provider(mut self, browser: Arc<dyn BrowserProvider>) -> Self {
        self.browser = browser;
        self
    }

    pub fn with_verification_code_provider(
        mut self,
        verification: Arc<dyn VerificationCodeProvider>,
    ) -> Self {
        self.verification = verification;
        self
    }

    fn context(&self, source: &BookSource) -> SourceHttpContext {
        let mut sessions = self.sessions.lock().unwrap();
        let session = sessions
            .entry(source.book_source_url.clone())
            .or_insert_with(|| {
                Arc::new(SourceSession::new(
                    source.book_source_url.clone(),
                    self.cookies.clone(),
                ))
            });
        SourceHttpContext {
            session: session.clone(),
            config: self.config.clone(),
            transport: self.transport.clone(),
            browser: self.browser.clone(),
            verification: self.verification.clone(),
            cookie_jar_enabled: source.enabled_cookie_jar != Some(false),
            rate: source.concurrent_rate.clone(),
        }
    }

    async fn run_source_task<T: Send + 'static>(
        &self,
        source: &BookSource,
        f: impl FnOnce(&BookSource) -> T + Send + 'static,
    ) -> Result<T, LegadoError> {
        struct CancelOnDrop(Arc<JsCancelSignal>);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.cancel();
            }
        }

        let ctx = current_request_context();
        let permit = acquire_with_budget_pause(&self.js_gate).await;
        let js_gate = Arc::clone(&self.js_gate);
        let cancel = Arc::new(JsCancelSignal::new());
        let _cancel_guard = CancelOnDrop(Arc::clone(&cancel));

        let http = self.context(source);
        let sandbox = self.config.sandbox.clone();
        let source = source.clone();
        tokio::task::spawn_blocking(move || {
            js::take_js_logs();
            js::take_login_effects();
            js::take_explore_intents();
            js::clear_last_response();
            js::clear_thread_shared_store();
            js::clear_refresh_state();
            js::with_js_execution_context(permit, js_gate, ctx, cancel, || {
                js::with_sandbox(sandbox, || {
                    js::with_http_context(http, || js::with_source(&source, || f(&source)))
                })
            })
        })
        .await
        .map_err(|error| LegadoError::Internal(error.into()))
    }

    async fn load(
        &self,
        source: &BookSource,
        url: &str,
        base: &str,
        key: &str,
        page: i32,
        book: Option<JsBookContext>,
    ) -> Result<FetchResponse, LegadoError> {
        let (url, base, key) = (url.to_owned(), base.to_owned(), key.to_owned());
        let spec: RequestSpec = self
            .run_source_task(source, move |source| {
                js::with_book_context(book, || {
                    js::with_search_context(&key, page, || {
                        analyze_url(&url, &key, page, &base, source)
                    })
                })
            })
            .await??;
        let web_view = spec.web_view;
        let preload_js = spec.web_js.clone();
        let mut response = self.context(source).request(spec, false).await?;
        if web_view {
            let page = self
                .open_browser(BrowserRequest {
                    url: response.url.clone(),
                    html: Some(response.body),
                    preload_js: preload_js.clone(),
                    await_result: true,
                    source_url: source.book_source_url.clone(),
                    ..Default::default()
                })
                .await?;
            response.url = page.url;
            response.body = page.body;
            if let Some(script) = preload_js {
                let (html, url) = (response.body.clone(), response.url.clone());
                let result = self
                    .run_source_task(source, move |_| {
                        js::eval_js_with_bindings(
                            &format!("java.webView(result, '', {})", json!(script)),
                            &html,
                            &url,
                            &HashMap::new(),
                        )
                    })
                    .await?;
                if let Ok(value) = result {
                    if !value.is_empty() {
                        response.body = value;
                    }
                }
            }
        }
        if source
            .login_check_js
            .as_ref()
            .is_some_and(|script| !script.trim().is_empty())
        {
            response = self
                .run_source_task(source, move |source| apply_login_check_js(source, response))
                .await?;
        }
        if !response.is_successful {
            return Err(LegadoError::Http(format!("HTTP {}", response.status)));
        }
        Ok(response)
    }

    pub async fn search(
        &self,
        source: &BookSource,
        ctx: &SearchContext,
    ) -> Result<Vec<SearchBook>, LegadoError> {
        let url = source
            .search_url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| LegadoError::InvalidArgument("书源缺少搜索地址".into()))?;
        let page = ctx.page.max(1);
        let res = self
            .load(
                source,
                url,
                &source.book_source_url,
                &ctx.keyword,
                page,
                None,
            )
            .await?;
        let key = ctx.keyword.clone();
        self.run_source_task(source, move |source| {
            js::with_search_context(&key, page, || {
                RuleEngine.search_books(source, &res.body, &res.url)
            })
        })
        .await
    }

    pub fn explore_kinds(&self, source: &BookSource) -> Result<Vec<ExploreKind>, LegadoError> {
        self.explore_kinds_with_info(source, &HashMap::new())
    }

    pub async fn explore_kinds_async(
        &self,
        source: &BookSource,
    ) -> Result<Vec<ExploreKind>, LegadoError> {
        self.run_source_task(source, |source| {
            parse_explore_kinds(source, &HashMap::new())
        })
        .await?
    }

    pub fn explore_kinds_with_info(
        &self,
        source: &BookSource,
        info: &HashMap<String, String>,
    ) -> Result<Vec<ExploreKind>, LegadoError> {
        js::with_sandbox(self.config.sandbox.clone(), || {
            js::with_http_context(self.context(source), || {
                js::with_source(source, || {
                    js::take_login_effects();
                    js::take_explore_intents();
                    let result = parse_explore_kinds(source, info);
                    js::take_login_effects();
                    js::take_explore_intents();
                    result
                })
            })
        })
    }

    pub async fn explore(
        &self,
        source: &BookSource,
        ctx: &ExploreContext,
    ) -> Result<Vec<SearchBook>, LegadoError> {
        let res = self
            .load(
                source,
                &ctx.explore_url,
                &source.book_source_url,
                "",
                ctx.page.max(1),
                None,
            )
            .await?;
        let page = ctx.page.max(1);
        self.run_source_task(source, move |source| {
            js::with_search_context("", page, || {
                RuleEngine.explore_books(source, &res.body, &res.url)
            })
        })
        .await
    }

    pub async fn book_info(
        &self,
        source: &BookSource,
        ctx: &BookInfoContext,
    ) -> Result<Book, LegadoError> {
        let book = JsBookContext {
            book: json!({"bookUrl":ctx.book_url, "name":ctx.name, "author":ctx.author, "variable":ctx.variable}),
            ..Default::default()
        };
        let res = self
            .load(
                source,
                &ctx.book_url,
                &source.book_source_url,
                "",
                1,
                Some(book.clone()),
            )
            .await?;
        let ctx = ctx.clone();
        self.run_source_task(source, move |source| {
            js::with_book_context(Some(book), || {
                let mut info = RuleEngine.book_info(source, &res.body, &res.url, &ctx.book_url);
                if info.name.trim().is_empty() {
                    info.name = ctx.name.unwrap_or_default();
                }
                if info.author.trim().is_empty() {
                    info.author = ctx.author.unwrap_or_default();
                }
                if info.toc_url.as_ref().is_none_or(|url| url.is_empty()) {
                    info.toc_url = Some(ctx.book_url);
                }
                info
            })
        })
        .await
    }

    pub async fn toc(
        &self,
        source: &BookSource,
        ctx: &TocContext,
    ) -> Result<Vec<BookChapter>, LegadoError> {
        let mut first = ctx.toc_url.as_deref().unwrap_or(&ctx.book_url).to_owned();
        let book = JsBookContext {
            book: json!({"bookUrl":ctx.book_url, "tocUrl":first, "name":ctx.book_name, "variable":ctx.variable}),
            ..Default::default()
        };
        let mut pre_update_ran = false;
        if let Some(pre_js) = source
            .rule_toc
            .as_ref()
            .and_then(|r| r.pre_update_js.as_deref())
            .filter(|s| !s.trim().is_empty() && s.contains("refreshTocUrl"))
        {
            let pre_js = pre_js.to_owned();
            let book_clone = book.clone();
            let first_clone = first.clone();
            if let Some(updated) = self
                .run_source_task(source, move |_| {
                    js::with_book_context(Some(book_clone), || {
                        let _ = js::eval_js(js_body(&pre_js), "", &first_clone);
                        js::take_refreshed_toc_url()
                    })
                })
                .await?
            {
                if !updated.trim().is_empty() {
                    first = updated;
                }
            }
            pre_update_ran = true;
        }
        let mut pages = VecDeque::from([first.clone()]);
        let mut visited = HashSet::new();
        let mut seen_chapters = HashSet::new();
        let mut chapters = Vec::new();
        let book = JsBookContext {
            book: json!({"bookUrl":ctx.book_url, "tocUrl":first, "name":ctx.book_name, "variable":ctx.variable}),
            ..Default::default()
        };
        while let Some(url) = pages.pop_front() {
            if !visited.insert(url.clone()) {
                continue;
            }
            if visited.len() > 128 {
                return Err(LegadoError::Parse("目录分页超限".into()));
            }
            let res = self
                .load(
                    source,
                    &url,
                    &source.book_source_url,
                    "",
                    1,
                    Some(book.clone()),
                )
                .await?;
            let (book, book_url) = (book.clone(), ctx.book_url.clone());
            let (items, links) = self
                .run_source_task(source, move |source| {
                    js::set_pre_update_js_ran(pre_update_ran);
                    js::with_book_context(Some(book), || {
                        RuleEngine.chapter_list(source, &res.body, &res.url, Some(&book_url))
                    })
                })
                .await?;
            for mut item in items {
                if seen_chapters.insert(item.url.clone()) {
                    item.index = chapters.len() as i32;
                    chapters.push(item);
                }
            }
            pages.extend(links);
        }
        Ok(chapters)
    }

    pub async fn content(
        &self,
        source: &BookSource,
        ctx: &ContentContext,
    ) -> Result<ChapterContent, LegadoError> {
        let book = JsBookContext {
            book: json!({"bookUrl":ctx.book_url, "variable":ctx.variable}),
            chapter: json!({"url":ctx.chapter_url, "index":ctx.chapter_index, "title":ctx.chapter_title}),
        };
        let mut url = ctx.chapter_url.clone();
        let mut visited = HashSet::new();
        let mut result = ChapterContent {
            title: ctx.chapter_title.clone(),
            ..Default::default()
        };
        loop {
            if !visited.insert(url.clone()) {
                break;
            }
            if visited.len() > 128 {
                return Err(LegadoError::Parse("正文分页超限".into()));
            }
            let res = self
                .load(
                    source,
                    &url,
                    &source.book_source_url,
                    "",
                    1,
                    Some(book.clone()),
                )
                .await?;
            let (book, book_url) = (book.clone(), ctx.book_url.clone());
            let base = if split_url_options(&url).0.contains('#') {
                split_url_options(&url).0.to_owned()
            } else {
                res.url.clone()
            };
            let (body, next) = self
                .run_source_task(source, move |source| {
                    js::with_book_context(Some(book), || {
                        (
                            RuleEngine.content(source, &res.body, &base, Some(&book_url)),
                            RuleEngine.next_content_url(source, &res.body, &res.url),
                        )
                    })
                })
                .await?;
            if body.is_empty() {
                return Err(LegadoError::Parse("正文规则未取到内容".into()));
            }
            if !body.is_empty() {
                if !result.content.is_empty() {
                    result.content.push('\n');
                }
                result.content.push_str(&body);
            }
            let Some(next) = next else {
                break;
            };
            if ctx.next_chapter_url.as_ref() == Some(&next)
                || !should_follow_content_page(&ctx.chapter_url, &url, &next)
            {
                result.next_content_urls.push(next);
                break;
            }
            url = next;
        }
        Ok(result)
    }

    pub fn eval_js(
        &self,
        script: &str,
        input: Option<&str>,
        base_url: Option<&str>,
    ) -> Result<String, LegadoError> {
        js::with_sandbox(self.config.sandbox.clone(), || {
            js::eval_js(script, input.unwrap_or(""), base_url.unwrap_or(""))
        })
        .map_err(|error| LegadoError::JsSandbox(format!("{error:#}")))
    }

    pub async fn open_browser(&self, req: BrowserRequest) -> Result<BrowserResponse, LegadoError> {
        tokio::time::timeout(self.config.request_timeout, self.browser.open(req))
            .await
            .map_err(|_| LegadoError::Timeout)?
    }

    pub fn set_login_info(&self, source: &BookSource, login_info_json: &str) {
        let ctx = self.context(source);
        ctx.session.put("loginInfo", Some(login_info_json));
    }

    pub fn get_login_info(&self, source_url: &str) -> Option<String> {
        let sessions = self.sessions.lock().unwrap();
        sessions.get(source_url.trim())?.get("loginInfo")
    }

    pub fn set_login_header(&self, source: &BookSource, header_json: &str) {
        let ctx = self.context(source);
        ctx.session.put("loginHeader", Some(header_json));
    }

    pub fn get_login_header(&self, source_url: &str) -> Option<String> {
        let sessions = self.sessions.lock().unwrap();
        sessions.get(source_url.trim())?.get("loginHeader")
    }

    pub fn clear_login_state(&self, source_url: &str) {
        let key = source_url.trim();
        let sessions = self.sessions.lock().unwrap();
        if let Some(session) = sessions.get(key) {
            session.put("loginInfo", None);
            session.put("loginHeader", None);
        }
        self.cookies.clear(key);
    }

    pub async fn login(
        &self,
        source: &BookSource,
        form_data: &HashMap<String, String>,
    ) -> Result<LoginResult, LegadoError> {
        let form_json =
            serde_json::to_string(form_data).map_err(|err| LegadoError::Parse(err.to_string()))?;
        self.set_login_info(source, &form_json);

        let mut message = None;
        if let Some(login_url) = source
            .login_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let is_js_script = login_url.starts_with("@js:")
                || login_url.starts_with("<js>")
                || login_url.starts_with("js:")
                || (!login_url.starts_with("http://")
                    && !login_url.starts_with("https://")
                    && (login_url.contains("function login")
                        || login_url.contains("login(")
                        || login_url.contains("source.")
                        || login_url.contains("java.")));
            if is_js_script {
                let script = js_body(login_url).to_owned();
                let source_base = source.book_source_url.clone();
                let form_for_js = form_json.clone();
                let (output, effects) = self
                    .run_source_task(source, move |_| {
                        let wrapped =
                            format!("{script}\n;if (typeof login === 'function') {{ login(); }}");
                        let res = js::eval_js(&wrapped, &form_for_js, &source_base)
                            .map_err(|err| LegadoError::JsSandbox(format!("{err:#}")))?;
                        Ok::<_, LegadoError>((res, js::take_login_effects()))
                    })
                    .await??;
                if effects.reset {
                    self.context(source).session.put("loginInfo", None);
                } else if !effects.values.is_empty() {
                    let mut current: serde_json::Map<String, serde_json::Value> = self
                        .get_login_info(&source.book_source_url)
                        .and_then(|raw| serde_json::from_str(&raw).ok())
                        .unwrap_or_default();
                    current.extend(effects.values);
                    if let Ok(updated) = serde_json::to_string(&current) {
                        self.set_login_info(source, &updated);
                    }
                }
                let trimmed = output.trim();
                if !trimmed.is_empty() {
                    message = Some(trimmed.to_owned());
                }
            } else {
                let resp = self
                    .load(source, login_url, &source.book_source_url, "", 1, None)
                    .await?;
                let trimmed = resp.body.trim();
                if !trimmed.is_empty() && trimmed.len() <= 512 {
                    message = Some(trimmed.to_owned());
                }
            }
        }

        Ok(LoginResult {
            login_info_json: self.get_login_info(&source.book_source_url),
            login_header_json: self.get_login_header(&source.book_source_url),
            message,
        })
    }
}

pub(crate) fn js_body(rule: &str) -> &str {
    let rule = rule.trim();
    rule.strip_prefix("@js:")
        .or_else(|| {
            rule.strip_prefix("<js>")
                .and_then(|script| script.strip_suffix("</js>"))
        })
        .unwrap_or(rule)
}
fn should_follow_content_page(chapter_url: &str, current_url: &str, next_url: &str) -> bool {
    let next_url = strip_fragment(next_url);
    let current_url = strip_fragment(current_url);
    let chapter_url = strip_fragment(chapter_url);

    if next_url == current_url || next_url == chapter_url {
        return false;
    }

    match (
        url::Url::parse(chapter_url),
        url::Url::parse(current_url),
        url::Url::parse(next_url),
    ) {
        (Ok(chapter), Ok(current), Ok(next)) => {
            if chapter.scheme() != next.scheme()
                || chapter.host_str() != next.host_str()
                || chapter.port_or_known_default() != next.port_or_known_default()
            {
                return false;
            }

            let chapter_exact = content_path_exact_base(chapter.path());
            let current_exact = content_path_exact_base(current.path());
            let next_exact = content_path_exact_base(next.path());
            let next_page_base = content_path_page_base(next.path());

            next_exact == chapter_exact
                || next_exact == current_exact
                || next_page_base == chapter_exact
                || next_page_base == current_exact
        }
        _ => {
            let chapter_exact = content_path_exact_base(chapter_url);
            let current_exact = content_path_exact_base(current_url);
            let next_exact = content_path_exact_base(next_url);
            let next_page_base = content_path_page_base(next_url);

            next_exact == chapter_exact
                || next_exact == current_exact
                || next_page_base == chapter_exact
                || next_page_base == current_exact
        }
    }
}

fn strip_fragment(url: &str) -> &str {
    url.split_once('#').map(|(head, _)| head).unwrap_or(url)
}

fn content_path_exact_base(path: &str) -> String {
    content_path_base(path, false)
}

fn content_path_page_base(path: &str) -> String {
    content_path_base(path, true)
}

fn content_path_base(path: &str, strip_page_suffix: bool) -> String {
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    let (stem, _ext) = file.rsplit_once('.').unwrap_or((file, ""));
    let stem = if strip_page_suffix {
        strip_page_suffix_from_stem(stem)
    } else {
        stem
    };
    if dir.is_empty() {
        stem.to_string()
    } else {
        format!("{dir}/{stem}")
    }
}

fn strip_page_suffix_from_stem(stem: &str) -> &str {
    for sep in ['-', '_'] {
        if let Some(idx) = stem.rfind(sep) {
            let suffix = &stem[idx + sep.len_utf8()..];
            if !suffix.is_empty()
                && suffix.chars().all(|ch| ch.is_ascii_digit())
                && suffix
                    .parse::<usize>()
                    .map(|page| page >= 2)
                    .unwrap_or(false)
            {
                return &stem[..idx];
            }
        }
    }
    stem
}

/// 识别 loginCheckJs 返回的"替换响应"信封。
///
/// 判定条件(满足其一):
/// - 宿主 `Resp` 对象序列化出的信封(带 `__respEnvelope` 标记)
/// - 显式含 `code` 且是有效 HTTP 状态码(>=100)，同时带 `body`/`url` 之一
///
/// 纯书源数据(如详情 JSON `{name,author,bookUrl,...}`)两条都不满足，
/// 因此不会被误当信封把正常正文替换成空响应。
fn parse_resp_envelope(output: &str) -> Option<StrResponse> {
    let value: serde_json::Value = serde_json::from_str(output).ok()?;
    let object = value.as_object()?;
    let marked = object
        .get("__respEnvelope")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let has_code = object
        .get("code")
        .and_then(serde_json::Value::as_u64)
        .is_some_and(|code| code >= 100);
    if !marked && !(has_code && (object.contains_key("body") || object.contains_key("url"))) {
        return None;
    }
    serde_json::from_value(value).ok()
}

fn apply_login_check_js(source: &BookSource, mut response: FetchResponse) -> FetchResponse {
    let script = js_body(source.login_check_js.as_deref().unwrap_or_default());
    let raw = json!(StrResponse::from(response.clone()));
    js::set_last_response(&raw.to_string());
    let bindings = HashMap::from([("result".into(), js::resp_binding(&raw))]);
    if let Ok(output) = js::eval_js_with_bindings(script, &response.body, &response.url, &bindings)
    {
        if let Some(envelope) = parse_resp_envelope(&output) {
            return envelope.into();
        }
        if !output.trim().is_empty() {
            response.body = output;
        }
    }
    response
}

fn parse_explore_kinds(
    source: &BookSource,
    info_map: &HashMap<String, String>,
) -> Result<Vec<ExploreKind>, LegadoError> {
    let Some(raw) = source
        .explore_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(Vec::new());
    };

    let text = if let Some(script) = raw.strip_prefix("@js:") {
        crate::parser::js::eval_explore_kinds(script, &source.book_source_url, info_map)
            .map_err(|err| LegadoError::BadRequest(format!("发现规则执行失败: {err}")))?
    } else if let Some(script) = raw
        .strip_prefix("<js>")
        .and_then(|value| value.strip_suffix("</js>"))
    {
        crate::parser::js::eval_explore_kinds(script, &source.book_source_url, info_map)
            .map_err(|err| LegadoError::BadRequest(format!("发现规则执行失败: {err}")))?
    } else {
        raw.to_string()
    };

    for json_text in [&text, &normalize_relaxed_explore_json(&text)] {
        if let Ok(kinds) = serde_json::from_str::<Vec<ExploreKind>>(json_text) {
            let mut kinds: Vec<ExploreKind> = kinds
                .into_iter()
                .filter(|kind| !kind.title.trim().is_empty())
                .collect();
            resolve_explore_view_names(source, &mut kinds, info_map);
            return Ok(kinds);
        }
    }

    // 无前缀的裸 JS 对象字面量（这一类写法）：
    //   `[{'title':'我的书架','url':'...','style':{layout_flexGrow: 1}}, ...]`
    // 单引号 + 无引号键名，不是合法 JSON，`serde_json` 直接拒收。
    //
    // legado 用 GSON 解析，而 GSON 的 JsonReader 默认宽松（接受单引号与无引号
    // 键名），所以手机端能显示。这里改为交给 rquickjs 求值 —— JS 引擎天生就懂
    // JS 字面量，比拼字符串规则稳。
    //
    // 只在严格解析失败后尝试：正常书源走不到这里。求值失败也不报错，继续往下
    // 走纯文本切分，保持原有兜底行为。
    if looks_like_js_array_literal(&text) {
        if let Ok(escaped) =
            crate::parser::js::eval_explore_kinds(&text, &source.book_source_url, info_map)
        {
            if let Ok(kinds) = serde_json::from_str::<Vec<ExploreKind>>(escaped.trim()) {
                let mut kinds: Vec<ExploreKind> = kinds
                    .into_iter()
                    .filter(|kind| !kind.title.trim().is_empty())
                    .collect();
                if !kinds.is_empty() {
                    resolve_explore_view_names(source, &mut kinds, info_map);
                    return Ok(kinds);
                }
            }
        }
    }

    let splitter = regex::Regex::new(r"(&&|\n)+").unwrap();
    Ok(splitter
        .split(&text)
        .filter_map(|item| {
            let item = item.trim();
            if item.is_empty() {
                return None;
            }
            let mut parts = item.splitn(2, "::");
            let title = parts.next().unwrap_or_default().trim();
            if title.is_empty() {
                return None;
            }
            let url = parts
                .next()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            Some(ExploreKind {
                title: title.to_string(),
                url,
                ..ExploreKind::default()
            })
        })
        .collect())
}

/// 填充交互控件的显示名（legado `ExploreKind.viewName`）。
///
/// 只处理非 url 型控件：url 型就是普通分类按钮，标题即文字。求值失败时
/// 保持 `view_name` 为 None，前端回退用 `title` —— 显示名不该成为整页失败的
/// 原因。
fn resolve_explore_view_names(
    source: &BookSource,
    kinds: &mut [ExploreKind],
    info_map: &HashMap<String, String>,
) {
    for kind in kinds.iter_mut() {
        if kind.kind_type() == crate::model::book_source::ExploreKindType::Url {
            continue;
        }
        let Some(raw) = kind.view_name.as_deref().filter(|v| !v.trim().is_empty()) else {
            continue;
        };
        kind.view_name =
            crate::parser::js::eval_explore_view_name(raw, &source.book_source_url, info_map);
    }
}

/// 把"宽松 JSON"（GSON 能读、`serde_json` 读不了）归一化到严格 JSON。
///
/// 目前处理两件事：
///
/// 1. `<` / `>` 在字符串外当作 `{` / `}`（部分书源用尖括号代替花括号）。
/// 2. **字符串内的裸控制字符按转义序列改写**。这一条是刚需：书源的
///    `exploreUrl` 常把多行 JS 内嵌进 `{{ ... }}`，像这样
///
///    ```text
///    "url":"/popular/{{\n\tvar pjstr='index.html';\n\tpjstr}}"
///    ```
///
///    JSON 规范不允许字符串里出现裸换行/制表符，`serde_json` 会直接报
///    「control character found while parsing a string」；而 GSON 的宽松
///    reader 接受，所以手机端能正常显示分类。改写后字符串内容不变
///    （`\n` 仍是换行），只是变成合法 JSON —— 后续 URL 分析照常处理多行 `{{ }}`。
fn normalize_relaxed_explore_json(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    let mut in_string = false;
    let mut quote = '\0';
    let mut escaped = false;

    for ch in text.chars() {
        if in_string {
            if escaped {
                escaped = false;
                normalized.push(ch);
                continue;
            }
            match ch {
                '\\' => {
                    escaped = true;
                    normalized.push(ch);
                }
                // 裸控制字符：改写成 JSON 转义序列（内容等价，语法合法）。
                '\n' => normalized.push_str("\\n"),
                '\r' => normalized.push_str("\\r"),
                '\t' => normalized.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    normalized.push_str(&format!("\\u{:04x}", c as u32));
                }
                _ => {
                    if ch == quote {
                        in_string = false;
                    }
                    normalized.push(ch);
                }
            }
            continue;
        }

        match ch {
            '"' | '\'' => {
                in_string = true;
                quote = ch;
                normalized.push(ch);
            }
            '<' => normalized.push('{'),
            '>' => normalized.push('}'),
            _ => normalized.push(ch),
        }
    }

    normalized
}

/// 判断文本是否"看起来像 JS 数组里的对象字面量"。
///
/// 用来决定要不要动用 JS 引擎去宽松解析。判据刻意保守，只认这一种形态：
/// 整体是 `[...]`，且开头就出现 `{` 与一个带引号的键 —— 即
/// `[{'title':...}]`。普通文本分类规则（`标题::url&&标题2::url2`）不会命中。
///
/// 不命中时保持原有行为（严格 JSON → 宽松 JSON → 纯文本切分），所以这里漏判
/// 只是少了个优化，不会引入回归。
fn looks_like_js_array_literal(text: &str) -> bool {
    let trimmed = text.trim();
    if !(trimmed.starts_with('[') && trimmed.ends_with(']')) {
        return false;
    }
    let head = trimmed
        .get(1..trimmed.floor_char_boundary(trimmed.len().min(64)))
        .unwrap_or_default();
    let Some(open) = head.find('{') else {
        return false;
    };
    // `{` 之后应当紧跟（可有空白）一个被引号包起来的键名。
    let after = head[open + 1..].trim_start();
    let Some(quote) = after.chars().next() else {
        return false;
    };
    if quote != '\'' && quote != '"' {
        return false;
    }
    after[quote.len_utf8()..].contains(quote)
}
