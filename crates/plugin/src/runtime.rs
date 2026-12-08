use crate::compiler::{self, Compiler};
use crate::data::{DataError, PluginData};
use crate::epoch::Epoch;
use crate::host::{self, SourcePlugin, SourcePluginPre};
use crate::manifest::{Kind, MAX_LIMITS, Manifest, Source};
use crate::network::{self, CookieJar, HttpCall, Network, Rate, SystemDns};
use crate::types::{Chapter, Detail, Listing, Page, Section, SourceError};
use crate::validate;
use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{OnceCell, Semaphore};
use tokio::time::Instant;
use wasmtime::component::{HasSelf, Linker};
use wasmtime::{Engine, Store, Trap, UpdateDeadline};

pub struct RuntimeOptions {
    pub compiled_dir: PathBuf,
    pub compiler: Compiler,
    pub http_proxy: Option<String>,
    pub max_concurrent_calls: usize,
    pub data: Arc<dyn PluginData>,
    #[doc(hidden)]
    pub test_hosts: HashMap<String, SocketAddr>,
}

#[doc(hidden)]
pub trait DnsResolver: Send + Sync {
    fn resolve<'a>(&'a self, host: &'a str) -> BoxFuture<'a, std::io::Result<Vec<SocketAddr>>>;
}

#[derive(Clone)]
pub struct Runtime {
    inner: Arc<RuntimeInner>,
    resolver: Arc<dyn DnsResolver>,
}

struct RuntimeInner {
    compiled_dir: PathBuf,
    compiler: Compiler,
    http_proxy: Option<String>,
    data: Arc<dyn PluginData>,
    test_hosts: Arc<HashMap<String, SocketAddr>>,
    engine: OnceCell<EngineState>,
    slots: Semaphore,
    html_workers: Arc<Semaphore>,
    sessions: Mutex<HashMap<String, Weak<Session>>>,
}

struct EngineState {
    engine: Engine,
    linker: Linker<host::State>,
    epoch: Epoch,
    network: Arc<Network>,
}

#[derive(Clone)]
pub struct Plugin {
    inner: Arc<LoadedPlugin>,
}

struct LoadedPlugin {
    manifest: Arc<Manifest>,
    pre: SourcePluginPre<host::State>,
    session: Arc<Session>,
    owner: Weak<RuntimeInner>,
}

struct Session {
    slots: Semaphore,
    rate: Arc<Rate>,
    cookies: Arc<CookieJar>,
    saved_cookies: tokio::sync::Mutex<Option<[u8; 32]>>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            slots: Semaphore::new(2),
            rate: Arc::default(),
            cookies: Arc::default(),
            saved_cookies: Default::default(),
        }
    }
}

impl fmt::Debug for Plugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plugin")
            .field("id", &self.inner.manifest.id)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("plugin integrity check failed: {0}")]
    Integrity(String),
    #[error("plugin compilation failed: {0}")]
    Compile(String),
    #[error("plugin compilation timed out")]
    CompileTimeout,
    #[error("{0}")]
    Internal(String),
}

#[derive(Debug, Error)]
pub enum CallError {
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error("plugin is busy")]
    Busy,
    #[error("plugin call timed out")]
    Timeout,
    #[error("plugin memory limit exceeded")]
    OutOfMemory,
    #[error("plugin hostcall fuel exhausted")]
    OutOfFuel,
    #[error("plugin trapped: {0}")]
    Trapped(String),
    #[error("invalid plugin result: {0}")]
    Invalid(String),
    #[error("{0}")]
    Internal(String),
}

type GuestResult<T> = wasmtime::Result<Result<T, host::rr::source::types::SourceError>>;

impl Runtime {
    pub fn new(options: RuntimeOptions) -> Self {
        let slots = options.max_concurrent_calls.clamp(1, 8);
        Self {
            inner: Arc::new(RuntimeInner {
                compiled_dir: options.compiled_dir,
                compiler: options.compiler,
                http_proxy: options.http_proxy,
                data: options.data,
                test_hosts: Arc::new(options.test_hosts),
                engine: OnceCell::new(),
                slots: Semaphore::new(slots),
                html_workers: Arc::new(Semaphore::new(slots)),
                sessions: Mutex::new(HashMap::new()),
            }),
            resolver: Arc::new(SystemDns),
        }
    }

    #[doc(hidden)]
    pub fn with_resolver(mut self, resolver: Arc<dyn DnsResolver>) -> Self {
        self.resolver = resolver;
        self
    }

    #[doc(hidden)]
    pub async fn resolve_checked(&self, host: &str) -> Result<Vec<SocketAddr>, SourceError> {
        let has_proxy = self
            .inner
            .http_proxy
            .as_ref()
            .is_some_and(|proxy| !proxy.trim().is_empty());
        network::resolve_checked(
            host,
            &self.inner.test_hosts,
            self.resolver.as_ref(),
            has_proxy,
        )
        .await
    }

    pub async fn load(&self, manifest: &Manifest, wasm_path: &Path) -> Result<Plugin, LoadError> {
        let Kind::Source(source) = &manifest.kind else {
            return Err(LoadError::Integrity("manifest is not a source".into()));
        };
        let wasm = compiler::verified_wasm(wasm_path, &source.wasm).await?;
        let state = self
            .inner
            .engine
            .get_or_try_init(|| async {
                let config = compiler::engine_config().map_err(|_| engine_error())?;
                let engine = Engine::new(&config).map_err(|_| engine_error())?;
                let mut linker = Linker::new(&engine);
                SourcePlugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                    .map_err(|_| engine_error())?;
                let network = Arc::new(Network::new(self.inner.http_proxy.as_deref())?);
                let epoch = Epoch::new(engine.clone()).map_err(|_| engine_error())?;
                Ok::<_, LoadError>(EngineState {
                    engine,
                    linker,
                    epoch,
                    network,
                })
            })
            .await?;
        let component = self
            .inner
            .compiler
            .clone()
            .load_component(
                state.engine.clone(),
                self.inner.compiled_dir.clone(),
                source.wasm.sha256.clone(),
                wasm,
            )
            .await?;
        let pre = state
            .linker
            .instantiate_pre(&component)
            .and_then(SourcePluginPre::new)
            .map_err(|_| {
                LoadError::Compile("component interface does not match source WIT".into())
            })?;

        let session = {
            let mut sessions = self
                .inner
                .sessions
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            sessions.retain(|_, session| session.strong_count() != 0);
            let entry = sessions.entry(manifest.id.clone()).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let session = Arc::new(Session::default());
                *entry = Arc::downgrade(&session);
                session
            })
        };
        Ok(Plugin {
            inner: Arc::new(LoadedPlugin {
                manifest: Arc::new(manifest.clone()),
                pre,
                session,
                owner: Arc::downgrade(&self.inner),
            }),
        })
    }

    pub async fn prune(&self, keep: &[String]) -> Result<(), LoadError> {
        compiler::prune(&self.inner.compiled_dir, keep).await
    }

    pub async fn sections(&self, plugin: &Plugin) -> Result<Vec<Section>, CallError> {
        let result = self
            .run(plugin, async |instance, store| {
                instance.rr_source_source().call_sections(store).await
            })
            .await?;
        validate::sections(result)
    }

    pub async fn probe(&self, plugin: &Plugin) -> Result<usize, CallError> {
        let sections = self
            .run_with_policy(plugin, true, async |instance, store| {
                instance.rr_source_source().call_sections(store).await
            })
            .await?;
        let sections = validate::sections(sections)?;
        if !sections.is_empty() {
            return Ok(sections.len());
        }
        let listing = self
            .run_with_policy(plugin, true, async |instance, store| {
                instance
                    .rr_source_source()
                    .call_search(store, "test", 1)
                    .await
            })
            .await?;
        Ok(validate::listing(listing, plugin.source()?)?.items.len())
    }

    pub async fn browse(
        &self,
        plugin: &Plugin,
        section: &str,
        page: u32,
    ) -> Result<Listing, CallError> {
        let result = self
            .run(plugin, async |instance, store| {
                instance
                    .rr_source_source()
                    .call_browse(store, section, page)
                    .await
            })
            .await?;
        validate::listing(result, plugin.source()?)
    }

    pub async fn search(
        &self,
        plugin: &Plugin,
        query: &str,
        page: u32,
    ) -> Result<Listing, CallError> {
        let result = self
            .run(plugin, async |instance, store| {
                instance
                    .rr_source_source()
                    .call_search(store, query, page)
                    .await
            })
            .await?;
        validate::listing(result, plugin.source()?)
    }

    pub async fn detail(&self, plugin: &Plugin, item: &str) -> Result<Detail, CallError> {
        let result = self
            .run(plugin, async |instance, store| {
                instance
                    .rr_source_source()
                    .call_get_detail(store, item)
                    .await
            })
            .await?;
        validate::detail(result, plugin.source()?)
    }

    pub async fn chapters(&self, plugin: &Plugin, item: &str) -> Result<Vec<Chapter>, CallError> {
        let result = self
            .run(plugin, async |instance, store| {
                instance
                    .rr_source_source()
                    .call_get_chapters(store, item)
                    .await
            })
            .await?;
        validate::chapters(result)
    }

    pub async fn pages(
        &self,
        plugin: &Plugin,
        item: &str,
        chapter: &str,
    ) -> Result<Vec<Page>, CallError> {
        let result = self
            .run(plugin, async |instance, store| {
                instance
                    .rr_source_source()
                    .call_get_pages(store, item, chapter)
                    .await
            })
            .await?;
        validate::pages(result, plugin.source()?)
    }

    pub async fn login(
        &self,
        plugin: &Plugin,
        fields: &[(String, String)],
    ) -> Result<(), CallError> {
        let source = plugin.source()?;
        if source.login.is_empty() {
            return Err(SourceError::Other("login is not supported".into()).into());
        }
        let mut seen = HashSet::new();
        if fields.len() != source.login.len()
            || fields.iter().any(|(name, _)| {
                !seen.insert(name) || !source.login.iter().any(|field| &field.id == name)
            })
        {
            return Err(CallError::Invalid("invalid plugin login fields".into()));
        }
        self.run(plugin, async |instance, store| {
            instance.rr_source_source().call_login(store, fields).await
        })
        .await
    }

    #[doc(hidden)]
    pub fn epoch_ticks(&self) -> u64 {
        self.inner
            .engine
            .get()
            .map_or(0, |state| state.epoch.ticks())
    }

    async fn run<T>(
        &self,
        plugin: &Plugin,
        operation: impl AsyncFnOnce(&SourcePlugin, &mut Store<host::State>) -> GuestResult<T>,
    ) -> Result<T, CallError> {
        self.run_with_policy(plugin, false, operation).await
    }

    async fn run_with_policy<T>(
        &self,
        plugin: &Plugin,
        read_only: bool,
        operation: impl AsyncFnOnce(&SourcePlugin, &mut Store<host::State>) -> GuestResult<T>,
    ) -> Result<T, CallError> {
        if !plugin.inner.owner.ptr_eq(&Arc::downgrade(&self.inner)) {
            return Err(CallError::Internal(
                "plugin belongs to a different runtime".into(),
            ));
        }
        let engine = self
            .inner
            .engine
            .get()
            .ok_or_else(|| CallError::Internal("plugin engine is unavailable".into()))?;
        let session = &plugin.inner.session;
        let (_local, _global) = tokio::time::timeout(Duration::from_secs(5), async {
            let local = session.slots.acquire().await.map_err(|_| CallError::Busy)?;
            let global = self
                .inner
                .slots
                .acquire()
                .await
                .map_err(|_| CallError::Busy)?;
            Ok::<_, CallError>((local, global))
        })
        .await
        .map_err(|_| CallError::Busy)??;

        let source = plugin.source()?;
        let secs = source.limits.call_secs.clamp(1, MAX_LIMITS.call_secs);
        let deadline = Instant::now() + Duration::from_secs(secs.into());
        let jar = if source.secrets && !read_only {
            session.cookies.clone()
        } else {
            let jar = Arc::new(CookieJar::default());
            if source.secrets {
                jar.import(&session.cookies.export())?;
            }
            jar
        };
        let mut http = HttpCall::new(
            engine.network.clone(),
            self.resolver.clone(),
            self.inner.test_hosts.clone(),
            jar,
            session.rate.clone(),
            source.limits.requests.min(MAX_LIMITS.requests),
        );
        http.read_only = read_only;
        let memory = source.limits.memory_mb.min(MAX_LIMITS.memory_mb) as usize * 1024 * 1024;
        let mut store = Store::new(
            &engine.engine,
            host::State::new(
                plugin.inner.manifest.clone(),
                http,
                self.inner.data.clone(),
                self.inner.html_workers.clone(),
                deadline,
                memory,
                read_only,
            ),
        );
        store.limiter(|state| &mut state.limits);
        store.set_hostcall_fuel(8 * 1024 * 1024);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|_| Ok(UpdateDeadline::Yield(1)));

        let _active = engine.epoch.active();
        let result = tokio::time::timeout_at(deadline, async {
            let instance = plugin.inner.pre.instantiate_async(&mut store).await?;
            operation(&instance, &mut store).await
        })
        .await;
        drop(_active);
        if !read_only
            && plugin.cookies_changed()
            && plugin
                .persist_cookies(self.inner.data.as_ref())
                .await
                .is_err()
        {
            tracing::warn!("plugin cookies could not be persisted");
        }
        match result {
            Ok(Ok(value)) => value.map_err(|error| CallError::Source(error.into())),
            Ok(Err(error)) => Err(call_failure(&error, store.data().limits.memory_denied)),
            Err(_) => Err(CallError::Timeout),
        }
    }
}

impl Runtime {
    /// Downloads one page or cover image under the plugin's network rules, outside any guest call.
    pub async fn fetch_image(
        &self,
        plugin: &Plugin,
        url: &str,
        headers: &[(String, String)],
        max_bytes: usize,
    ) -> Result<Vec<u8>, CallError> {
        let engine = self
            .inner
            .engine
            .get()
            .ok_or_else(|| CallError::Internal("plugin engine is unavailable".into()))?;
        let source = plugin.source()?;
        let jar = if source.secrets {
            plugin.inner.session.cookies.clone()
        } else {
            Arc::default()
        };
        let mut http = HttpCall::new(
            engine.network.clone(),
            self.resolver.clone(),
            self.inner.test_hosts.clone(),
            jar,
            plugin.inner.session.rate.clone(),
            6,
        );
        http.response_limit = max_bytes;
        http.set_total_limit(max_bytes);
        let request = host::rr::source::host_http::Request {
            method: "GET".into(),
            url: url.into(),
            headers: headers.to_vec(),
            body: None,
        };
        let response = http.fetch(source, request).await?;
        if response.status != 200 {
            let error = match response.status {
                404 | 410 => SourceError::NotFound(format!("status {}", response.status)),
                401 => SourceError::LoginRequired(format!("status {}", response.status)),
                status => SourceError::Network(format!("status {status}")),
            };
            return Err(error.into());
        }
        Ok(response.body)
    }
}

impl Plugin {
    pub fn id(&self) -> &str {
        &self.inner.manifest.id
    }

    pub async fn persist_cookies(&self, data: &dyn PluginData) -> Result<(), DataError> {
        if self.cookies_changed() {
            let mut saved = self.inner.session.saved_cookies.lock().await;
            let cookies = self.export_cookies();
            let hash = Sha256::digest(&cookies).into();
            if *saved != Some(hash) {
                data.store_cookies(self.id(), &cookies).await?;
                *saved = Some(hash);
            }
        }
        Ok(())
    }

    fn source(&self) -> Result<&Source, CallError> {
        let Kind::Source(source) = &self.inner.manifest.kind else {
            return Err(CallError::Internal("expected a source manifest".into()));
        };
        Ok(source)
    }

    pub fn export_cookies(&self) -> Vec<u8> {
        if self.source().is_ok_and(|source| source.secrets) {
            return self.inner.session.cookies.export();
        }
        Vec::new()
    }

    pub fn import_cookies(&self, cookies: &[u8]) -> Result<(), CallError> {
        if !self.source()?.secrets {
            return Err(SourceError::Denied(
                "persistent cookies require secrets permission".into(),
            )
            .into());
        }
        Ok(self.inner.session.cookies.import(cookies)?)
    }

    /// Forgets every cookie, in memory and in the saved-copy fingerprint.
    pub async fn clear_cookies(&self) {
        let mut saved = self.inner.session.saved_cookies.lock().await;
        let _ = self.inner.session.cookies.import(b"[]");
        *saved = None;
    }

    pub fn version(&self) -> String {
        self.inner.manifest.version.to_string()
    }

    pub fn cookies_changed(&self) -> bool {
        self.source().is_ok_and(|source| source.secrets) && self.inner.session.cookies.changed()
    }
}

fn engine_error() -> LoadError {
    LoadError::Internal("cannot initialize source engine".into())
}

fn call_failure(error: &wasmtime::Error, memory_denied: bool) -> CallError {
    if memory_denied {
        return CallError::OutOfMemory;
    }
    if error.is::<host::Deadline>() {
        return CallError::Timeout;
    }
    match error.downcast_ref::<Trap>() {
        Some(Trap::HostcallFuelExhausted | Trap::OutOfFuel) => CallError::OutOfFuel,
        Some(trap) => CallError::Trapped(trap.to_string()),
        None => CallError::Trapped("host call or instantiation trapped".into()),
    }
}
