use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use axum::http::{Method, StatusCode};
use komga_core::{AppConfig, AuthUser};
use komga_db::DbPools;
use komga_ext::Scraper;
use komga_plugin::manifest::{Access as RouteAccess, Kind, Manifest, Version};
use komga_plugin::{
    CallError, Compiler, LoadError, Plugin, RepositoryHttp, Runtime, RuntimeOptions, SourceError,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::FromRow;
use tokio::sync::{Mutex, OnceCell, RwLock, watch};

use super::files::Files;
use super::{
    ApprovedManifest, Change, PluginDataStore, PluginError, PluginTestOptions, db_error,
    reject_reserved_id, repo, scraper,
};

const MAX_INSTALLED: i64 = 32;

fn test_hosts(options: Option<&PluginTestOptions>) -> HashMap<String, SocketAddr> {
    if let Some(options) = options {
        return options.test_hosts.clone();
    }
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var("KOMGA_RS_PLUGINS_TEST_HOSTS") {
        return raw
            .split(',')
            .filter_map(|entry| {
                let (host, address) = entry.trim().split_once('=')?;
                let host = host.trim().to_ascii_lowercase();
                let address: SocketAddr = address.trim().parse().ok()?;
                (host.contains('.')
                    && host.len() <= 253
                    && host.split('.').all(|label| {
                        (1..=63).contains(&label.len())
                            && !label.starts_with('-')
                            && !label.ends_with('-')
                            && label
                                .bytes()
                                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                    })
                    && address.ip().is_loopback()
                    && address.port() != 0)
                    .then_some((host, address))
            })
            .collect();
    }
    HashMap::new()
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Access {
    #[default]
    Admin,
    All,
}

impl Access {
    fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::All => "all",
        }
    }
}

#[derive(Default)]
pub(super) struct InstallOptions {
    pub consent: bool,
    pub force: bool,
    pub access: Option<Access>,
    pub allow_implicit_consent: bool,
}

#[derive(FromRow)]
struct Installed {
    id: String,
    kind: String,
    manifest: String,
    version: String,
    enabled: bool,
    access: String,
    granted: String,
    repo_id: Option<String>,
    origin_repo_id: Option<String>,
    origin: Option<String>,
    installed_at: String,
    updated_at: String,
    last_used_at: Option<String>,
    last_error: Option<String>,
    last_error_at: Option<String>,
    failures: i64,
}

impl Installed {
    fn approved(&self) -> Result<ApprovedManifest, PluginError> {
        let manifest =
            ApprovedManifest::parse(self.manifest.clone()).map_err(|_| PluginError::internal())?;
        let approved = self.granted()?;
        if manifest.parsed.id != self.id
            || kind_name(&manifest.parsed.kind) != self.kind
            || manifest.parsed.version.to_string() != self.version
            || !manifest.parsed.widened_from(&approved).is_empty()
        {
            return Err(PluginError::conflict(
                "unapproved-manifest",
                "Stored plugin permissions are not approved",
            ));
        }
        Ok(manifest)
    }

    fn granted(&self) -> Result<Manifest, PluginError> {
        Manifest::parse(self.granted.as_bytes()).map_err(|_| PluginError::internal())
    }

    fn repository_origin(&self) -> Option<&str> {
        self.origin_repo_id.as_deref().or(self.repo_id.as_deref())
    }

    fn describe(&self) -> Result<Value, PluginError> {
        let manifest = self.approved()?;
        let mut detail = json!({
            "id": self.id,
            "kind": self.kind,
            "name": manifest.parsed.name,
            "version": self.version,
            "adult": manifest.parsed.adult,
            "languages": manifest.parsed.languages,
            "manifest": manifest.json()?,
            "enabled": self.enabled,
            "access": self.access,
            "repoId": self.repo_id,
            "installedAt": self.installed_at,
            "updatedAt": self.updated_at,
            "lastUsedAt": self.last_used_at,
            "lastError": self.last_error,
            "lastErrorAt": self.last_error_at,
            "failures": self.failures,
        });
        if self.kind == "service" {
            detail["origin"] = json!(self.origin);
        }
        Ok(detail)
    }
}

struct InstallCandidate<'a> {
    manifest: &'a ApprovedManifest,
    installed: Option<&'a Installed>,
    origin: Option<&'a str>,
}

struct RepoTarget<'a> {
    repo: &'a repo::Repository,
    plugin_id: &'a str,
    version: Version,
}

struct Loaded {
    plugin: Plugin,
    calls: Arc<RwLock<()>>,
}

pub(crate) struct PluginService {
    pub(super) sources: super::sources::Shared,
    pub(super) saves: super::save::Saves,
    free_disk_override: std::sync::Mutex<Option<u64>>,
    config: Arc<AppConfig>,
    pools: DbPools,
    files: Files,
    registry: Mutex<HashMap<String, Loaded>>,
    runtime: OnceCell<Runtime>,
    scraper: Option<scraper::BuiltinScraper>,
}

impl PluginService {
    pub(crate) fn new(config: Arc<AppConfig>, pools: DbPools) -> Self {
        Self {
            sources: super::sources::Shared::new(&config),
            saves: super::save::Saves::default(),
            free_disk_override: std::sync::Mutex::default(),
            files: Files::new(&config.storage.data_dir),
            scraper: config
                .ext
                .base_url
                .as_deref()
                .map(scraper::BuiltinScraper::new),
            config,
            pools,
            registry: Mutex::default(),
            runtime: OnceCell::new(),
        }
    }

    pub(crate) fn scraper_enabled(&self) -> bool {
        self.scraper
            .as_ref()
            .is_none_or(scraper::BuiltinScraper::enabled)
    }

    pub(crate) fn scraper_changes(&self) -> Option<watch::Receiver<bool>> {
        self.scraper.as_ref().map(scraper::BuiltinScraper::changes)
    }

    fn data(&self) -> Result<PluginDataStore, PluginError> {
        let key = self
            .config
            .plugins
            .secret_key()
            .map_err(|_| PluginError::internal())?;
        Ok(PluginDataStore::new(self.pools.writer.clone(), key))
    }

    async fn runtime(&self, test: Option<&PluginTestOptions>) -> Result<&Runtime, PluginError> {
        self.runtime
            .get_or_try_init(|| async {
                let compiler = match test {
                    Some(test) => test.compiler.clone(),
                    None => Compiler {
                        program: std::env::current_exe().map_err(|_| PluginError::internal())?,
                        args: vec!["--plugin-compile".into()],
                    },
                };
                Ok(Runtime::new(RuntimeOptions {
                    compiled_dir: self.files.compiled(),
                    compiler,
                    http_proxy: self.config.network.http_proxy.clone(),
                    max_concurrent_calls: self.config.plugins.max_concurrent_calls,
                    data: Arc::new(self.data()?),
                    test_hosts: test_hosts(test),
                }))
            })
            .await
    }

    fn repo_http(&self, test: Option<&PluginTestOptions>) -> Result<RepositoryHttp, PluginError> {
        RepositoryHttp::new(self.config.network.http_proxy.as_deref(), test_hosts(test))
            .map_err(load_error)
    }

    pub(super) async fn startup(&self) -> Result<(), PluginError> {
        if let Some(scraper) = &self.scraper {
            scraper.load(&self.pools.reader).await?;
        }
        let rows = self.installed().await?;
        let ids = rows.iter().map(|row| row.id.as_str()).collect();
        for row in &rows {
            let (ok, error) = match row.approved() {
                Ok(manifest) => match &manifest.parsed.kind {
                    Kind::Source(source) => match self
                        .files
                        .recover(&row.id, manifest.parsed.version, &source.wasm)
                        .await
                    {
                        Ok(true) => (true, ""),
                        Ok(false) => (false, "missing-wasm"),
                        Err(_) => (false, "unsafe-plugin-path"),
                    },
                    Kind::Service(_) => (true, ""),
                },
                Err(_) => (false, "unapproved-manifest"),
            };
            if !ok {
                sqlx::query(
                    "UPDATE plugin SET enabled=0,last_error=?,
                        last_error_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
                )
                .bind(error)
                .bind(&row.id)
                .execute(&self.pools.writer)
                .await
                .map_err(db_error)?;
            }
        }
        self.files.cleanup(&ids).await?;
        self.prune(None).await;
        self.sources
            .prune_disk_older_than(self.config.plugins.page_cache_days)
            .await;
        Ok(())
    }

    pub(super) async fn list(&self) -> Result<Value, PluginError> {
        let registry = self.registry.lock().await;
        let installed = self.installed().await?;
        let repos = repo::list(&self.pools.reader).await?;
        let mut details = Vec::with_capacity(installed.len());
        for row in &installed {
            let mut detail = row.describe()?;
            detail["update"] = self.available_update(row, &repos)?;
            details.push(detail);
        }
        let installed_ids: HashSet<_> = installed.iter().map(|row| row.id.as_str()).collect();
        let available: Vec<_> = repos
            .iter()
            .filter(|repo| repo.can_install().is_ok())
            .flat_map(|repo| repo.entries.iter().map(move |entry| (repo, entry)))
            .filter(|(_, entry)| !installed_ids.contains(entry.manifest.parsed.id.as_str()))
            .map(|(repo, entry)| {
                Ok(json!({
                    "id": entry.manifest.parsed.id,
                    "name": entry.manifest.parsed.name,
                    "version": entry.manifest.parsed.version.to_string(),
                    "description": entry.manifest.parsed.description,
                    "languages": entry.manifest.parsed.languages,
                    "adult": entry.manifest.parsed.adult,
                    "repoId": repo.row.id,
                    "manifest": entry.manifest.json()?,
                }))
            })
            .collect::<Result<_, PluginError>>()?;
        let bytes = self.files.bytes().await?;
        drop(registry);
        if let Some(scraper) = &self.scraper {
            details.push(scraper.describe().await);
        }
        Ok(json!({
            "installed": details,
            "available": available,
            "secretsConfigured": self.data()?.has_key(),
            "bytes": bytes,
        }))
    }

    fn available_update(
        &self,
        row: &Installed,
        repos: &[repo::Repository],
    ) -> Result<Value, PluginError> {
        let Some(repo) = repos
            .iter()
            .find(|repo| Some(repo.row.id.as_str()) == row.repo_id.as_deref())
        else {
            return Ok(Value::Null);
        };
        let Some(entry) = repo
            .entries
            .iter()
            .find(|entry| entry.manifest.parsed.id == row.id)
        else {
            return Ok(Value::Null);
        };
        let current = Version::parse(&row.version).ok_or_else(PluginError::internal)?;
        if entry.manifest.parsed.version <= current || repo.can_install().is_err() {
            return Ok(Value::Null);
        }
        Ok(json!({
            "version": entry.manifest.parsed.version.to_string(),
            "widened": entry.manifest.parsed.widened_from(&row.granted()?),
            "manifest": entry.manifest.json()?,
        }))
    }

    pub(super) async fn detail(&self, id: &str) -> Result<Value, PluginError> {
        if id == scraper::ID
            && let Some(scraper) = &self.scraper
        {
            return Ok(scraper.describe().await);
        }
        self.get(id).await?.describe()
    }

    pub(super) async fn service_client(
        &self,
        id: &str,
        user: &AuthUser,
        method: &Method,
        path: &str,
    ) -> Result<Scraper, PluginError> {
        let row = self.get(id).await?;
        let manifest = row.approved()?.parsed;
        let Kind::Service(service) = manifest.kind else {
            return Err(plugin_not_found());
        };
        if !row.enabled || (manifest.adult && user.age_restriction.is_some()) {
            return Err(plugin_not_found());
        }
        let access = service.access(method.as_str(), path).ok_or_else(|| {
            PluginError::missing("service-route-not-found", "Service route not found")
        })?;
        if !user.is_admin() && (row.access != "all" || access == RouteAccess::Admin) {
            return Err(PluginError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Administrator role required",
            ));
        }
        let origin = row.origin.ok_or_else(|| {
            PluginError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "service-origin-missing",
                "Service origin is not configured",
            )
        })?;
        Scraper::new(&origin).map_err(|_| PluginError::internal())
    }

    pub(super) async fn check(
        &self,
        manifest: ApprovedManifest,
        wasm: Option<Vec<u8>>,
        test: Option<&PluginTestOptions>,
    ) -> Result<Value, PluginError> {
        let _registry = self.registry.lock().await;
        let id = manifest.parsed.id.as_str();
        self.files.check_id_path(id).await?;
        let current = self.find(id).await?;
        let widened = permission_changes(&manifest.parsed, current.as_ref(), None)?;
        let mut warnings = vec!["unsigned"];
        if let Kind::Source(source) = &manifest.parsed.kind {
            self.compile(
                &manifest,
                wasm.as_deref().ok_or_else(source_required)?,
                test,
            )
            .await?;
            if source.insecure_http {
                warnings.push("insecure-http");
            }
            if source.secrets && !self.data()?.has_key() {
                warnings.push("no-secret-key");
            }
        }
        if manifest.parsed.adult {
            warnings.push("adult");
        }
        Ok(json!({
            "manifest": manifest.json()?,
            "previousVersion": current.map(|row| row.version),
            "source": "local",
            "widened": widened,
            "warnings": warnings,
        }))
    }

    pub(super) async fn install_local(
        &self,
        manifest: ApprovedManifest,
        wasm: Option<Vec<u8>>,
        options: InstallOptions,
        test: Option<&PluginTestOptions>,
    ) -> Result<Value, PluginError> {
        let mut registry = self.registry.lock().await;
        let current = self.find(&manifest.parsed.id).await?;
        self.files.check_id_path(&manifest.parsed.id).await?;
        if let Some(wasm) = &wasm {
            manifest.verify(wasm)?;
        }
        let candidate = InstallCandidate {
            manifest: &manifest,
            installed: current.as_ref(),
            origin: None,
        };
        if self.should_install(&candidate, &options).await? {
            self.commit(
                &mut registry,
                candidate,
                wasm.as_deref(),
                options.access,
                test,
            )
            .await
        } else {
            current.ok_or_else(PluginError::internal)?.describe()
        }
    }

    pub(super) async fn install_from_repo(
        &self,
        repo_id: &str,
        id: &str,
        version: Version,
        options: InstallOptions,
        test: Option<&PluginTestOptions>,
    ) -> Result<Value, PluginError> {
        reject_reserved_id(id)?;
        let mut registry = self.registry.lock().await;
        let current = self.find(id).await?;
        let repo = repo::load(&self.pools.reader, repo_id).await?;
        self.install_entry(
            &mut registry,
            RepoTarget {
                repo: &repo,
                plugin_id: id,
                version,
            },
            current.as_ref(),
            &options,
            test,
        )
        .await
    }

    pub(super) async fn upgrade(
        &self,
        id: &str,
        version: Version,
        consent: bool,
        test: Option<&PluginTestOptions>,
    ) -> Result<Value, PluginError> {
        self.require_external(id)?;
        let mut registry = self.registry.lock().await;
        let current = self.get(id).await?;
        let repo_id = current.repo_id.as_deref().ok_or_else(|| {
            PluginError::conflict(
                "repository-required",
                "Plugin does not have an update repository",
            )
        })?;
        let repo = repo::load(&self.pools.reader, repo_id).await?;
        let options = InstallOptions {
            consent,
            allow_implicit_consent: true,
            ..Default::default()
        };
        self.install_entry(
            &mut registry,
            RepoTarget {
                repo: &repo,
                plugin_id: id,
                version,
            },
            Some(&current),
            &options,
            test,
        )
        .await
    }

    async fn install_entry(
        &self,
        registry: &mut HashMap<String, Loaded>,
        target: RepoTarget<'_>,
        current: Option<&Installed>,
        options: &InstallOptions,
        test: Option<&PluginTestOptions>,
    ) -> Result<Value, PluginError> {
        let RepoTarget {
            repo,
            plugin_id,
            version,
        } = target;
        repo.can_install()?;
        self.files.check_id_path(plugin_id).await?;
        let entry = repo
            .entries
            .iter()
            .find(|entry| {
                entry.manifest.parsed.id == plugin_id && entry.manifest.parsed.version == version
            })
            .ok_or_else(|| {
                PluginError::missing(
                    "version-not-found",
                    "Requested plugin version is not in the repository",
                )
            })?;
        let candidate = InstallCandidate {
            manifest: &entry.manifest,
            installed: current,
            origin: Some(repo.row.id.as_str()),
        };
        if !self.should_install(&candidate, options).await? {
            return current.ok_or_else(PluginError::internal)?.describe();
        }
        let wasm = repo.download(&self.repo_http(test)?, entry).await?;
        self.commit(registry, candidate, wasm.as_deref(), options.access, test)
            .await
    }

    async fn should_install(
        &self,
        candidate: &InstallCandidate<'_>,
        options: &InstallOptions,
    ) -> Result<bool, PluginError> {
        let InstallCandidate {
            manifest,
            installed: current,
            origin,
        } = *candidate;
        let Some(current) = current else {
            require_consent(options)?;
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM plugin")
                .fetch_one(&self.pools.reader)
                .await
                .map_err(db_error)?;
            if count >= MAX_INSTALLED {
                return Err(PluginError::conflict(
                    "plugin-limit",
                    "Installed plugin limit reached",
                ));
            }
            return Ok(true);
        };
        let old = current.approved()?;
        if current.kind != kind_name(&manifest.parsed.kind) {
            return Err(PluginError::conflict(
                "plugin-kind",
                "An installed plugin cannot change kind",
            ));
        }
        if manifest.parsed.version < old.parsed.version {
            return Err(PluginError::conflict(
                "downgrade",
                "Plugin downgrades are disallowed",
            ));
        }
        let changed_origin = origin != current.repository_origin();
        if changed_origin && !options.force {
            return Err(PluginError::conflict(
                "different-origin",
                "Changing plugin source requires force",
            ));
        }
        if manifest.parsed.version == old.parsed.version {
            let same = manifest.json()? == old.json()?;
            let can_replace = origin.is_none() && options.force;
            if !(same || can_replace) {
                return Err(PluginError::conflict(
                    "version-conflict",
                    "This version already exists with different content",
                ));
            }
            if same && !changed_origin {
                let installed = match &manifest.parsed.kind {
                    Kind::Source(_) => self
                        .files
                        .wasm_path(&current.id, manifest.parsed.version)
                        .await?
                        .is_some(),
                    Kind::Service(_) => true,
                };
                if installed {
                    require_consent(options)?;
                    return Ok(false);
                }
            }
        }
        let widened = permission_changes(&manifest.parsed, Some(current), origin)?;
        if !widened.is_empty() && !options.consent {
            return Err(PluginError::consent(widened));
        }
        require_consent(options)?;
        Ok(true)
    }

    async fn commit(
        &self,
        registry: &mut HashMap<String, Loaded>,
        candidate: InstallCandidate<'_>,
        wasm: Option<&[u8]>,
        access: Option<Access>,
        test: Option<&PluginTestOptions>,
    ) -> Result<Value, PluginError> {
        let InstallCandidate {
            manifest,
            installed: current,
            origin,
        } = candidate;
        let id = &manifest.parsed.id;
        let version = manifest.parsed.version;
        let files = if let Some(wasm) = wasm {
            let (staged, plugin) = self.compile(manifest, wasm, test).await?;
            let calls = match registry.get(id) {
                Some(active) => active.calls.clone(),
                None => {
                    self.restore_cookies(&plugin).await?;
                    Arc::default()
                }
            };
            let swap = self.files.publish(&staged, id, version).await?;
            Some((swap, Loaded { plugin, calls }))
        } else {
            None
        };
        let access = access
            .map(Access::as_str)
            .or_else(|| current.map(|row| row.access.as_str()))
            .unwrap_or("admin");
        let result = sqlx::query(
            "INSERT INTO plugin(id,kind,manifest,version,granted,repo_id,origin_repo_id,access)
             VALUES(?,?,?,?,?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET manifest=excluded.manifest,kind=excluded.kind,
                 version=excluded.version,granted=excluded.granted,repo_id=excluded.repo_id,
                 origin_repo_id=excluded.origin_repo_id,access=excluded.access,
                 updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                 last_error=NULL,last_error_at=NULL,failures=0",
        )
        .bind(id)
        .bind(kind_name(&manifest.parsed.kind))
        .bind(&manifest.raw)
        .bind(version.to_string())
        .bind(&manifest.raw)
        .bind(origin)
        .bind(origin)
        .bind(access)
        .execute(&self.pools.writer)
        .await;
        if let Err(error) = result {
            if let Some((swap, _)) = files {
                swap.rollback().await;
            }
            return Err(db_error(error));
        }
        if let Some((swap, loaded)) = files {
            registry.insert(id.clone(), loaded);
            swap.finalize().await;
            if self.files.prune_old(id, version).await.is_err() {
                tracing::warn!("old plugin files could not be removed");
            }
            if current.is_some() {
                self.prune(test).await;
            }
        }
        let action = if current.is_some() {
            "upgrade"
        } else {
            "install"
        };
        tracing::info!(plugin_id = %id, %version, action, "plugin changed");
        self.get(id).await?.describe()
    }

    async fn compile(
        &self,
        manifest: &ApprovedManifest,
        wasm: &[u8],
        test: Option<&PluginTestOptions>,
    ) -> Result<(tempfile::TempDir, Plugin), PluginError> {
        manifest.verify(wasm)?;
        let staged = self.files.stage(wasm).await?;
        let plugin = self
            .runtime(test)
            .await?
            .load(&manifest.parsed, &Files::stage_wasm(&staged))
            .await
            .map_err(load_error)?;
        Ok((staged, plugin))
    }

    async fn restore_cookies(&self, plugin: &Plugin) -> Result<(), PluginError> {
        if self
            .data()?
            .restore_cookies(plugin.id(), plugin)
            .await
            .is_err()
        {
            tracing::warn!("plugin cookies could not be read");
        }
        Ok(())
    }

    pub(super) async fn change(&self, id: &str, changes: Change) -> Result<Value, PluginError> {
        let _registry = self.registry.lock().await;
        let Change {
            enabled,
            access,
            origin,
        } = changes;
        if id == scraper::ID
            && let Some(scraper) = &self.scraper
        {
            if access.is_some() || origin.is_some() {
                return Err(builtin_fixed());
            }
            if let Some(enabled) = enabled {
                scraper.change(&self.pools.writer, enabled).await?;
            }
            return Ok(scraper.summary());
        }
        let row = self.get(id).await?;
        let enabled = enabled.unwrap_or(row.enabled);
        let access = access.map(Access::as_str).unwrap_or(&row.access);
        if let Some(origin) = &origin {
            if row.kind != "service" {
                return Err(PluginError::bad(
                    "service-required",
                    "Only service plugins accept an origin",
                ));
            }
            Scraper::new(origin).map_err(|_| {
                PluginError::bad(
                    "service-origin",
                    "Expected an HTTP origin without credentials",
                )
            })?;
        }
        let origin = origin.as_deref().or(row.origin.as_deref());
        if enabled && !row.enabled {
            let manifest = row.approved()?;
            if matches!(manifest.parsed.kind, Kind::Source(_))
                && self
                    .files
                    .wasm_path(id, manifest.parsed.version)
                    .await?
                    .is_none()
            {
                return Err(missing_wasm());
            }
        }
        if enabled != row.enabled || access != row.access || origin != row.origin.as_deref() {
            sqlx::query(
                "UPDATE plugin SET enabled=?,access=?,origin=?,
                        updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
            )
            .bind(enabled)
            .bind(access)
            .bind(origin)
            .bind(id)
            .execute(&self.pools.writer)
            .await
            .map_err(db_error)?;
            tracing::info!(plugin_id = %id, enabled, access, action = "configure", "plugin changed");
        }
        self.get(id).await?.describe()
    }

    pub(super) async fn uninstall(
        &self,
        id: &str,
        test: Option<&PluginTestOptions>,
    ) -> Result<(), PluginError> {
        self.require_external(id)?;
        let mut registry = self.registry.lock().await;
        let row = self.get(id).await?;
        if row.kind == "service" {
            sqlx::query("DELETE FROM plugin WHERE id=?")
                .bind(id)
                .execute(&self.pools.writer)
                .await
                .map_err(db_error)?;
            tracing::info!(plugin_id = %id, action = "uninstall", "plugin changed");
            return Ok(());
        }
        let _drain = match registry.get(id) {
            Some(loaded) => Some(loaded.calls.clone().write_owned().await),
            None => None,
        };
        let swap = self.files.remove(id).await?;
        let outcome = sqlx::query("DELETE FROM plugin WHERE id=?")
            .bind(id)
            .execute(&self.pools.writer)
            .await;
        if let Err(error) = outcome {
            if let Some(swap) = swap {
                swap.rollback().await;
            }
            return Err(db_error(error));
        }
        registry.remove(id);
        self.sources.forget(id).await;
        if let Some(swap) = swap {
            swap.finalize().await;
        }
        self.prune(test).await;
        tracing::info!(plugin_id = %id, action = "uninstall", "plugin changed");
        Ok(())
    }

    pub(super) async fn test(
        &self,
        id: &str,
        test: Option<&PluginTestOptions>,
    ) -> Result<Value, PluginError> {
        let mut registry = self.registry.lock().await;
        let row = self.get(id).await?;
        if !row.enabled {
            return Err(PluginError::conflict(
                "plugin-disabled",
                "Plugin is disabled",
            ));
        }
        let manifest = row.approved()?;
        if !matches!(manifest.parsed.kind, Kind::Source(_)) {
            return Err(source_required());
        }
        let runtime = self.runtime(test).await?;
        let start = Instant::now();
        if !registry.contains_key(id) {
            let path = self
                .files
                .wasm_path(id, manifest.parsed.version)
                .await?
                .ok_or_else(missing_wasm)?;
            let plugin = match runtime.load(&manifest.parsed, &path).await {
                Ok(plugin) => plugin,
                Err(error) => {
                    let error = load_error(error);
                    self.record_test(&row, Some(error.code)).await?;
                    return Err(error);
                }
            };
            self.restore_cookies(&plugin).await?;
            registry.insert(
                id.to_owned(),
                Loaded {
                    plugin,
                    calls: Arc::default(),
                },
            );
        }
        let active = registry.get(id).ok_or_else(PluginError::internal)?;
        let plugin = active.plugin.clone();
        let _lease = active.calls.clone().read_owned().await;
        drop(registry);
        let outcome = runtime.probe(&plugin).await;
        let elapsed = start.elapsed().as_millis() as u64;
        match outcome {
            Ok(count) => {
                self.record_test(&row, None).await?;
                Ok(json!({"count": count, "elapsedMs": elapsed}))
            }
            Err(error) => {
                let kind = call_error(&error);
                self.record_test(&row, Some(kind)).await?;
                Err(PluginError::test_failed(kind, elapsed))
            }
        }
    }

    /// Source plugins in id order, without loading any of them.
    pub(super) async fn source_infos(&self) -> Result<Vec<SourceInfo>, PluginError> {
        Ok(self
            .installed()
            .await?
            .iter()
            .filter_map(SourceInfo::from_row)
            .collect())
    }

    pub(super) async fn source_info(&self, id: &str) -> Result<Option<SourceInfo>, PluginError> {
        Ok(self.find(id).await?.as_ref().and_then(SourceInfo::from_row))
    }

    /// A loaded source and a lease that keeps uninstall from removing it mid-call.
    pub(super) async fn source_handle(
        &self,
        id: &str,
        test: Option<&PluginTestOptions>,
    ) -> Result<SourceHandle, PluginError> {
        let mut registry = self.registry.lock().await;
        let row = self.get(id).await?;
        let manifest = row.approved()?;
        if !row.enabled || !matches!(manifest.parsed.kind, Kind::Source(_)) {
            return Err(plugin_not_found());
        }
        let runtime = self.runtime(test).await?.clone();
        if !registry.contains_key(id) {
            let path = self
                .files
                .wasm_path(id, manifest.parsed.version)
                .await?
                .ok_or_else(missing_wasm)?;
            let plugin = runtime
                .load(&manifest.parsed, &path)
                .await
                .map_err(load_error)?;
            self.restore_cookies(&plugin).await?;
            registry.insert(
                id.to_owned(),
                Loaded {
                    plugin,
                    calls: Arc::default(),
                },
            );
        }
        let active = registry.get(id).ok_or_else(PluginError::internal)?;
        Ok(SourceHandle {
            plugin: active.plugin.clone(),
            lease: active.calls.clone().read_owned().await,
            runtime,
        })
    }

    pub(super) async fn record_call(&self, id: &str, error: Option<&str>) {
        // A success only writes when it clears failures or the last use is a minute old.
        let result = sqlx::query(
            "UPDATE plugin
             SET last_used_at=CASE WHEN last_used_at IS NULL
                     OR last_used_at < strftime('%Y-%m-%dT%H:%M:%fZ','now','-60 seconds')
                     THEN strftime('%Y-%m-%dT%H:%M:%fZ','now') ELSE last_used_at END,
                 last_error=COALESCE(?,last_error),
                 last_error_at=CASE WHEN ? IS NULL THEN last_error_at
                     ELSE strftime('%Y-%m-%dT%H:%M:%fZ','now') END,
                 failures=CASE WHEN ? IS NULL THEN 0 ELSE failures+1 END
             WHERE id=? AND (? IS NOT NULL OR failures<>0 OR last_used_at IS NULL
                 OR last_used_at < strftime('%Y-%m-%dT%H:%M:%fZ','now','-60 seconds'))",
        )
        .bind(error)
        .bind(error)
        .bind(error)
        .bind(id)
        .bind(error)
        .execute(&self.pools.writer)
        .await;
        if result.is_err() {
            tracing::warn!(plugin_id = %id, "plugin usage could not be recorded");
        }
    }

    pub(super) async fn has_login(&self, id: &str) -> Result<bool, PluginError> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM plugin_data WHERE plugin_id=? AND area IN ('cookies','secrets'))",
        )
        .bind(id)
        .fetch_one(&self.pools.reader)
        .await
        .map_err(db_error)
    }

    pub(super) async fn clear_login(&self, id: &str) -> Result<(), PluginError> {
        let registry = self.registry.lock().await;
        if let Some(loaded) = registry.get(id) {
            loaded.plugin.clear_cookies().await;
        }
        sqlx::query("DELETE FROM plugin_data WHERE plugin_id=? AND area IN ('cookies','secrets')")
            .bind(id)
            .execute(&self.pools.writer)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub(super) async fn restricted(&self, user: &AuthUser) -> Result<bool, PluginError> {
        sqlx::query_scalar(
            "SELECT age_restriction IS NOT NULL
                 OR EXISTS(SELECT 1 FROM user_label_restriction WHERE user_id=user.id)
             FROM user WHERE id=?",
        )
        .bind(&user.id)
        .fetch_optional(&self.pools.reader)
        .await
        .map(|found: Option<bool>| found.unwrap_or(true))
        .map_err(db_error)
    }

    pub(crate) fn set_free_disk_for_test(&self, bytes: Option<u64>) {
        *self
            .free_disk_override
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = bytes;
    }

    pub(super) fn free_disk_override(&self) -> Option<u64> {
        *self
            .free_disk_override
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn page_cache_limits(&self) -> (u64, u64) {
        (
            self.config.plugins.page_cache_max_bytes,
            self.config.plugins.page_cache_days,
        )
    }

    async fn record_test(&self, row: &Installed, error: Option<&str>) -> Result<(), PluginError> {
        sqlx::query(
            "UPDATE plugin
             SET last_used_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),last_error=?,
                 last_error_at=CASE WHEN ? IS NULL THEN NULL ELSE strftime('%Y-%m-%dT%H:%M:%fZ','now') END,
                 failures=CASE WHEN ? IS NULL THEN 0 ELSE failures+1 END
             WHERE id=? AND manifest=?",
        ).bind(error).bind(error).bind(error).bind(&row.id).bind(&row.manifest)
            .execute(&self.pools.writer).await.map_err(db_error)?;
        Ok(())
    }

    pub(super) async fn list_repos(&self) -> Result<Value, PluginError> {
        let repos = repo::list(&self.pools.reader).await?;
        Ok(Value::Array(
            repos.iter().map(repo::Repository::summary).collect(),
        ))
    }

    pub(super) async fn add_repo(
        &self,
        id: &str,
        url: &str,
        test: Option<&PluginTestOptions>,
    ) -> Result<Value, PluginError> {
        let _registry = self.registry.lock().await;
        let repo = repo::add(&self.pools.writer, &self.repo_http(test)?, id, url).await?;
        Ok(repo.summary())
    }

    pub(super) async fn refresh_repo(
        &self,
        id: &str,
        test: Option<&PluginTestOptions>,
    ) -> Result<Value, PluginError> {
        let _registry = self.registry.lock().await;
        let repo = repo::refresh(&self.pools.writer, &self.repo_http(test)?, id).await?;
        Ok(repo.summary())
    }

    pub(super) async fn remove_repo(&self, id: &str) -> Result<(), PluginError> {
        let _registry = self.registry.lock().await;
        repo::remove(&self.pools.writer, id).await
    }

    async fn prune(&self, test: Option<&PluginTestOptions>) {
        let result = async {
            let rows = self.installed().await?;
            let mut hashes = Vec::new();
            for row in rows {
                if let Ok(manifest) = row.approved()
                    && let Kind::Source(source) = manifest.parsed.kind
                {
                    hashes.push(source.wasm.sha256);
                }
            }
            // Pruning must not start the shared runtime before the first real use configures it.
            match self.runtime.get() {
                Some(runtime) => runtime.prune(&hashes).await,
                None => {
                    let _ = test;
                    Runtime::new(RuntimeOptions {
                        compiled_dir: self.files.compiled(),
                        compiler: Compiler {
                            program: std::path::PathBuf::new(),
                            args: Vec::new(),
                        },
                        http_proxy: None,
                        max_concurrent_calls: 1,
                        data: Arc::new(komga_plugin::MemoryData::default()),
                        test_hosts: HashMap::new(),
                    })
                    .prune(&hashes)
                    .await
                }
            }
            .map_err(load_error)
        }
        .await;
        if result.is_err() {
            tracing::warn!("plugin compiler cache could not be pruned");
        }
    }

    async fn find(&self, id: &str) -> Result<Option<Installed>, PluginError> {
        sqlx::query_as("SELECT * FROM plugin WHERE id=?")
            .bind(id)
            .fetch_optional(&self.pools.reader)
            .await
            .map_err(db_error)
    }

    async fn get(&self, id: &str) -> Result<Installed, PluginError> {
        self.find(id).await?.ok_or_else(plugin_not_found)
    }

    fn require_external(&self, id: &str) -> Result<(), PluginError> {
        if id == scraper::ID && self.scraper.is_some() {
            return Err(builtin_fixed());
        }
        Ok(())
    }

    async fn installed(&self) -> Result<Vec<Installed>, PluginError> {
        sqlx::query_as("SELECT * FROM plugin ORDER BY id")
            .fetch_all(&self.pools.reader)
            .await
            .map_err(db_error)
    }
}

pub(super) struct SourceHandle {
    pub plugin: Plugin,
    pub runtime: Runtime,
    /// Held, not read: uninstall waits for it.
    #[allow(dead_code)]
    pub lease: tokio::sync::OwnedRwLockReadGuard<()>,
}

#[derive(Clone)]
pub(super) struct SourceInfo {
    pub id: String,
    pub name: String,
    pub languages: Vec<String>,
    pub adult: bool,
    pub enabled: bool,
    pub admin_only: bool,
    /// Changes whenever the plugin is upgraded or reconfigured.
    pub revision: String,
    pub login: Vec<komga_plugin::manifest::LoginField>,
}

impl SourceInfo {
    fn from_row(row: &Installed) -> Option<Self> {
        let manifest = row.approved().ok()?;
        let Kind::Source(source) = &manifest.parsed.kind else {
            return None;
        };
        Some(Self {
            id: row.id.clone(),
            name: manifest.parsed.name.clone(),
            languages: manifest.parsed.languages.clone(),
            adult: manifest.parsed.adult,
            enabled: row.enabled,
            admin_only: row.access != "all",
            revision: format!("{}|{}", row.version, row.updated_at),
            login: source.login.clone(),
        })
    }
}

fn kind_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::Source(_) => "source",
        Kind::Service(_) => "service",
    }
}

fn builtin_fixed() -> PluginError {
    PluginError::conflict(
        "builtin-plugin",
        "Only the enabled state of a built-in plugin can be changed",
    )
}

fn plugin_not_found() -> PluginError {
    PluginError::missing("plugin-not-found", "Plugin not found")
}

fn permission_changes(
    manifest: &Manifest,
    current: Option<&Installed>,
    origin: Option<&str>,
) -> Result<Vec<String>, PluginError> {
    let Some(current) = current else {
        return Ok(Vec::new());
    };
    let mut widened = manifest.widened_from(&current.granted()?);
    if origin != current.repository_origin() {
        widened.push("origin".into());
    }
    Ok(widened)
}

fn require_consent(options: &InstallOptions) -> Result<(), PluginError> {
    if !options.consent && !options.allow_implicit_consent {
        return Err(PluginError::bad(
            "consent-required",
            "Explicit plugin installation consent is required",
        ));
    }
    Ok(())
}

pub(super) fn source_required() -> PluginError {
    PluginError::bad("source-required", "This operation requires a source plugin")
}

fn missing_wasm() -> PluginError {
    PluginError::conflict("missing-wasm", "Installed plugin file is missing")
}

fn load_error(error: LoadError) -> PluginError {
    match error {
        LoadError::Integrity(_) => {
            PluginError::bad("wasm-integrity", "Plugin file did not match its manifest")
        }
        LoadError::Compile(_) => PluginError::bad(
            "invalid-component",
            "Plugin component could not be verified",
        ),
        LoadError::CompileTimeout => {
            PluginError::bad("compile-timeout", "Plugin compilation timed out")
        }
        LoadError::Internal(_) => PluginError::internal(),
    }
}

pub(super) fn call_error(error: &CallError) -> &'static str {
    match error {
        CallError::Source(source) => match source {
            SourceError::Network(_) => "network",
            SourceError::Denied(_) => "denied",
            SourceError::Parse(_) => "parse",
            SourceError::Limit(_) => "limit",
            SourceError::NotFound(_) => "not-found",
            SourceError::LoginRequired(_) => "login-required",
            SourceError::Other(_) => "other",
        },
        CallError::Busy => "busy",
        CallError::Timeout => "timeout",
        CallError::OutOfMemory => "out-of-memory",
        CallError::OutOfFuel => "out-of-fuel",
        CallError::Trapped(_) => "trap",
        CallError::Invalid(_) => "invalid-result",
        CallError::Internal(_) => "internal",
    }
}
