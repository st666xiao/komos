use crate::error::{AppError, AppResult};
use crate::resources::{
    MIN_MEMORY_TARGET_MB, ResolvedResources, ResourcesConfig, SystemMemoryProbe,
    detect_system_memory, resolve_resources_with,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub storage: StorageConfig,
    pub auth: AuthConfig,
    pub logging: LogConfig,
    pub worker: WorkerConfig,
    pub resources: ResourcesConfig,
    pub ext: ExtConfig,
    pub pdf: PdfConfig,
    pub fonts: FontsConfig,
    pub oauth2: OAuth2Config,
    pub kobo: KoboConfig,
    pub network: NetworkConfig,
    pub creator_profiles: CreatorProfilesConfig,
    pub poster: PosterConfig,
    pub novel: NovelConfig,
    pub art: ArtConfig,
    pub plugins: PluginsConfig,
    pub backup: BackupConfig,
}

/// Periodic online snapshots of the SQLite database (`VACUUM INTO`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupConfig {
    pub enabled: bool,
    /// Minimum hours between two snapshots.
    pub interval_hours: u32,
    /// Number of snapshots kept; older ones are deleted after a new one succeeds.
    pub keep: u32,
    /// Where snapshots go. Unset means `<storage.data_dir>/backups`.
    pub dir: Option<PathBuf>,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_hours: 24,
            keep: 7,
            dir: None,
        }
    }
}

impl BackupConfig {
    pub fn resolved_dir(&self, data_dir: &Path) -> PathBuf {
        self.dir.clone().unwrap_or_else(|| data_dir.join("backups"))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginsConfig {
    pub enabled: bool,
    #[serde(skip_serializing)]
    secret_key: Option<String>,
    pub page_cache_max_bytes: u64,
    pub page_cache_days: u64,
    pub max_concurrent_calls: usize,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            secret_key: None,
            page_cache_max_bytes: 1024 * 1024 * 1024,
            page_cache_days: 7,
            max_concurrent_calls: 4,
        }
    }
}

impl fmt::Debug for PluginsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginsConfig")
            .field("enabled", &self.enabled)
            .field("page_cache_max_bytes", &self.page_cache_max_bytes)
            .field("page_cache_days", &self.page_cache_days)
            .field("max_concurrent_calls", &self.max_concurrent_calls)
            .finish_non_exhaustive()
    }
}

impl PluginsConfig {
    pub fn secret_key(&self) -> AppResult<Option<[u8; 32]>> {
        self.secret_key
            .as_deref()
            .map(|key| {
                STANDARD
                    .decode(key)
                    .ok()
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or_else(|| {
                        AppError::Config("plugins.secret_key must be 32 bytes in base64".into())
                    })
            })
            .transpose()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ArtConfig {
    pub enabled: bool,
    pub duty_percent: u8,
    pub window: Option<String>,
}

impl Default for ArtConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            duty_percent: 30,
            window: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtWindow {
    start_min: u16,
    end_min: u16,
}

impl ArtWindow {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let (start_raw, end_raw) = raw
            .trim()
            .split_once('-')
            .ok_or_else(|| "art.window must be 'HH:MM-HH:MM'".to_owned())?;
        let start_min = parse_hhmm(start_raw.trim())?;
        let end_min = parse_hhmm(end_raw.trim())?;
        if start_min == end_min {
            return Err("art.window start and end must differ".to_owned());
        }
        Ok(Self { start_min, end_min })
    }

    pub fn contains_minute(self, minute_of_day: u16) -> bool {
        let minute = minute_of_day % 1440;
        if self.start_min < self.end_min {
            minute >= self.start_min && minute < self.end_min
        } else {
            minute >= self.start_min || minute < self.end_min
        }
    }

    pub fn contains_hm(self, hour: u8, minute: u8) -> bool {
        self.contains_minute(u16::from(hour) * 60 + u16::from(minute))
    }

    pub fn duration_until_open_hms(self, hour: u8, minute: u8, second: u8) -> std::time::Duration {
        let cur_min = u16::from(hour) * 60 + u16::from(minute);
        if self.contains_minute(cur_min) {
            return std::time::Duration::ZERO;
        }
        let cur_secs = u32::from(cur_min) * 60 + u32::from(second.min(59));
        let start_secs = u32::from(self.start_min) * 60;
        let wait_secs = if start_secs > cur_secs {
            start_secs - cur_secs
        } else {
            86_400 - cur_secs + start_secs
        };
        std::time::Duration::from_secs(u64::from(wait_secs))
    }
}

fn parse_hhmm(raw: &str) -> Result<u16, String> {
    let (h_raw, m_raw) = raw
        .split_once(':')
        .ok_or_else(|| format!("invalid time '{raw}', expected HH:MM"))?;
    if h_raw.len() != 2
        || m_raw.len() != 2
        || !h_raw.bytes().all(|b| b.is_ascii_digit())
        || !m_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!("invalid time '{raw}', expected HH:MM"));
    }
    let hour: u16 = h_raw
        .parse()
        .map_err(|_| format!("invalid hour in '{raw}'"))?;
    let minute: u16 = m_raw
        .parse()
        .map_err(|_| format!("invalid minute in '{raw}'"))?;
    if hour > 23 || minute > 59 {
        return Err(format!("time out of range in '{raw}'"));
    }
    Ok(hour * 60 + minute)
}

impl ArtConfig {
    pub fn parsed_window(&self) -> Result<Option<ArtWindow>, String> {
        let Some(raw) = self
            .window
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        ArtWindow::parse(raw).map(Some)
    }

    pub fn is_in_window_hm(&self, hour: u8, minute: u8) -> bool {
        match self.parsed_window() {
            Ok(Some(window)) => window.contains_hm(hour, minute),
            Ok(None) => true,
            Err(_) => false,
        }
    }

    pub fn duty_sleep(&self, elapsed: std::time::Duration) -> std::time::Duration {
        let duty = u32::from(self.duty_percent.clamp(1, 100));
        if duty >= 100 {
            return std::time::Duration::ZERO;
        }
        let secs = elapsed.as_secs_f64() * f64::from(100 - duty) / f64::from(duty);
        std::time::Duration::from_secs_f64(secs)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NovelConfig {
    pub enabled: bool,
    pub cache_max_bytes: u64,
    pub update_interval_hours: u64,
    pub search_timeout_secs: u64,
    pub allow_private_networks: bool,
    pub verification_timeout_secs: u64,
    pub search_concurrency: usize,
    pub http_concurrency: usize,
    pub js_concurrency: usize,
    pub search_total_secs: u64,
    pub swap_candidates_total_secs: u64,
}

impl Default for NovelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            cache_max_bytes: 512 * 1024 * 1024,
            update_interval_hours: 6,
            search_timeout_secs: 15,
            allow_private_networks: false,
            verification_timeout_secs: 180,
            search_concurrency: 0,
            http_concurrency: 0,
            js_concurrency: 0,
            search_total_secs: 60,
            swap_candidates_total_secs: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PosterConfig {
    pub blank_luma_stddev_threshold: f64,
    pub backfill_interval_ms: u64,
}

impl Default for PosterConfig {
    fn default() -> Self {
        Self {
            blank_luma_stddev_threshold: 4.0,
            backfill_interval_ms: 50,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkConfig {
    pub http_proxy: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CreatorProfilesConfig {
    pub dir: Option<PathBuf>,
    pub ehtag_db_url: String,
    pub ehtag_refresh_days: u64,
    pub pixiv_base_url: String,
    pub pixiv_min_interval_ms: u64,
}

impl Default for CreatorProfilesConfig {
    fn default() -> Self {
        Self {
            dir: None,
            ehtag_db_url:
                "https://github.com/EhTagTranslation/Database/releases/latest/download/db.raw.json.gz"
                    .to_string(),
            ehtag_refresh_days: 7,
            pixiv_base_url: "https://www.pixiv.net".to_string(),
            pixiv_min_interval_ms: 3000,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KoboConfig {
    /// Optional operator-provided converter. Never execute a path from an imported database.
    pub kepubify_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FontsConfig {
    pub data_directory: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind_addr: String,
    pub web_dist_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    pub path: PathBuf,
    pub reader_max_connections: u32,
    pub busy_timeout_ms: u64,
    pub run_migrations: bool,
    pub cache_size_mb: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub cache_max_bytes: u64,
    pub allow_file_writes: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    pub session_ttl_secs: u64,
    pub login_attempt_retention_days: u32,
    pub basic_cache_ttl_secs: u64,
    pub rate_limit_window_secs: u64,
    pub rate_limit_max_failures: u32,
    pub rate_limit_lockout_secs: u64,
    pub captcha_window_secs: u64,
    pub captcha_trigger_failures: u32,
    pub captcha_max_failures: u32,
    pub captcha_ttl_secs: u64,
    pub captcha_max_challenges: usize,
    pub captcha_max_unused_per_ip: usize,
    pub captcha_max_requests_per_minute: u32,
    /// CIDRs of proxies that append client addresses to X-Forwarded-For.
    pub trusted_proxies: Vec<IpNet>,
    pub cookie_secure: bool,
    pub upgrade_legacy_bcrypt: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    pub level: String,
    pub json: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkerConfig {
    pub heavy_permits: usize,
    pub raw_image_permits: usize,
    pub scan_io_permits: usize,
    pub image_queue_wait_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PdfConfig {
    pub library: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtConfig {
    pub base_url: Option<String>,
    pub sync_interval_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OAuth2Config {
    pub public_url: Option<String>,
    pub oauth2_account_creation: bool,
    pub oidc_email_verification: bool,
    pub providers: Vec<OAuth2Provider>,
}

impl Default for OAuth2Config {
    fn default() -> Self {
        Self {
            public_url: None,
            oauth2_account_creation: false,
            oidc_email_verification: true,
            providers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuth2Provider {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: OAuth2Kind,
    pub client_id: String,
    pub issuer: Option<String>,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OAuth2Kind {
    Oidc,
    Github,
}

/// Use HTTPS, with plain HTTP reserved for loopback fixtures and local installs.
pub fn oauth2_url(value: &str) -> Option<url::Url> {
    let url = url::Url::parse(value).ok()?;
    let loopback = match url.host()? {
        url::Host::Ipv4(address) => address.is_loopback(),
        url::Host::Ipv6(address) => address.is_loopback(),
        url::Host::Domain(domain) => domain == "localhost",
    };
    (url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https" || (url.scheme() == "http" && loopback)))
        .then_some(url)
}

impl OAuth2Config {
    fn validate(&self) -> AppResult<()> {
        if self.providers.is_empty() {
            return Ok(());
        }
        let public_url = self.public_url.as_deref().and_then(oauth2_url);
        if !public_url.is_some_and(|url| url.path() == "/" && url.query().is_none()) {
            return Err(AppError::Config(
                "oauth2.public_url must be a valid origin".into(),
            ));
        }
        let mut ids = std::collections::HashSet::new();
        for provider in &self.providers {
            // Lowercase IDs keep URL components and derived secret names unambiguous.
            if provider.id.is_empty()
                || provider.id.len() > 64
                || !provider
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                || !ids.insert(&provider.id)
                || provider.name.trim().is_empty()
                || provider.client_id.trim().is_empty()
                || provider.scopes.iter().any(|scope| {
                    scope.is_empty()
                        || scope
                            .bytes()
                            .any(|b| !matches!(b, b'!' | b'#'..=b'[' | b']'..=b'~'))
                })
            {
                return Err(AppError::Config(
                    "Invalid or duplicate OAuth2 provider configuration".into(),
                ));
            }
            let issuer = provider.issuer.as_deref().and_then(oauth2_url);
            let valid = match provider.kind {
                OAuth2Kind::Oidc => {
                    issuer.is_some_and(|url| url.query().is_none())
                        && provider.scopes.iter().any(|scope| scope == "openid")
                }
                // A loopback-only origin lets the compatibility harness run without GitHub.
                OAuth2Kind::Github => {
                    provider.issuer.is_none()
                        || issuer.is_some_and(|url| {
                            url.scheme() == "http" && url.path() == "/" && url.query().is_none()
                        })
                }
            };
            if !valid {
                return Err(AppError::Config("Invalid OAuth2 issuer or scopes".into()));
            }
        }
        Ok(())
    }
}

impl Default for ExtConfig {
    fn default() -> Self {
        Self {
            base_url: None,
            sync_interval_secs: 900,
        }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: "0.0.0.0:25620".to_string(),
            web_dist_dir: PathBuf::from("./web/dist"),
        }
    }
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            path: PathBuf::from("./data/komga-rs.sqlite"),
            reader_max_connections: 4,
            busy_timeout_ms: 15_000,
            run_migrations: true,
            cache_size_mb: 0,
        }
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data"),
            cache_dir: PathBuf::from("./cache"),
            cache_max_bytes: 4 * 1024 * 1024 * 1024,
            allow_file_writes: false,
        }
    }
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            session_ttl_secs: 7 * 24 * 3600,
            login_attempt_retention_days: 30,
            basic_cache_ttl_secs: 60,
            rate_limit_window_secs: 300,
            rate_limit_max_failures: 5,
            rate_limit_lockout_secs: 900,
            captcha_window_secs: 600,
            captcha_trigger_failures: 3,
            captcha_max_failures: 15,
            captcha_ttl_secs: 180,
            captcha_max_challenges: 1024,
            captcha_max_unused_per_ip: 10,
            captcha_max_requests_per_minute: 20,
            trusted_proxies: Vec::new(),
            cookie_secure: false,
            upgrade_legacy_bcrypt: true,
        }
    }
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: "info,komga_server=info,sqlx=warn".to_string(),
            json: false,
        }
    }
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            heavy_permits: 0,
            raw_image_permits: 0,
            image_queue_wait_ms: 3000,
            scan_io_permits: 3,
        }
    }
}

impl AppConfig {
    pub fn creator_profiles_dir(&self) -> PathBuf {
        self.creator_profiles
            .dir
            .clone()
            .unwrap_or_else(|| self.storage.data_dir.join("creator-profiles"))
    }

    pub fn novel_dir(&self) -> PathBuf {
        self.storage.data_dir.join("novel")
    }

    pub fn novel_cache_dir(&self) -> PathBuf {
        self.novel_dir().join("chapters")
    }

    pub fn novel_txt_dir(&self) -> PathBuf {
        self.novel_dir().join("txt")
    }

    pub fn novel_key_path(&self) -> PathBuf {
        self.novel_dir().join("secret.key")
    }

    pub fn resolve_resources(&self) -> ResolvedResources {
        resolve_resources_with(self, detect_system_memory())
    }

    pub fn resolve_resources_with(&self, probe: SystemMemoryProbe) -> ResolvedResources {
        resolve_resources_with(self, probe)
    }

    pub fn load(config_path: Option<&Path>) -> AppResult<Self> {
        let path_from_env = std::env::var_os("KOMGA_RS_CONFIG").map(PathBuf::from);
        let chosen = config_path.map(Path::to_path_buf).or(path_from_env);

        let default_file = Path::new("komga-rs.toml");
        let chosen = chosen.or_else(|| default_file.exists().then(|| default_file.to_path_buf()));
        let mut cfg = if let Some(path) = chosen {
            let text = std::fs::read_to_string(&path).map_err(|e| {
                AppError::Config(format!("failed to read config {}: {e}", path.display()))
            })?;
            // TOML diagnostics can include the contents of a rejected credential field.
            toml::from_str::<Self>(&text).map_err(|error| {
                let line = error.span().map_or(1, |span| {
                    text.as_bytes()[..span.start]
                        .iter()
                        .filter(|&&byte| byte == b'\n')
                        .count()
                        + 1
                });
                AppError::Config(format!(
                    "failed to parse TOML {} near line {line}",
                    path.display()
                ))
            })?
        } else {
            Self::default()
        };

        cfg.apply_env()?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn apply_env(&mut self) -> AppResult<()> {
        if let Ok(v) = std::env::var("KOMGA_RS_PLUGINS_ENABLED") {
            self.plugins.enabled = parse_bool(&v)?;
        }
        if let Some(v) = std::env::var_os("KOMGA_RS_PLUGINS_SECRET_KEY") {
            self.plugins.secret_key = Some(v.into_string().map_err(|_| {
                AppError::Config("plugins.secret_key must be 32 bytes in base64".into())
            })?);
        }
        if let Ok(v) = std::env::var("KOMGA_RS_BIND_ADDR") {
            self.server.bind_addr = v;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_WEB_DIST_DIR") {
            self.server.web_dist_dir = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("KOMGA_RS_DB_PATH") {
            self.database.path = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("KOMGA_RS_DB_READER_CONNS") {
            self.database.reader_max_connections = parse_env("KOMGA_RS_DB_READER_CONNS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_DB_CACHE_SIZE_MB") {
            self.database.cache_size_mb = parse_env("KOMGA_RS_DB_CACHE_SIZE_MB", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_DATA_DIR") {
            self.storage.data_dir = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("KOMGA_RS_FONTS_DATA_DIRECTORY") {
            self.fonts.data_directory = Some(PathBuf::from(v));
        }
        if let Ok(v) = std::env::var("KOMGA_RS_CACHE_DIR") {
            self.storage.cache_dir = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("KOMGA_RS_CACHE_MAX_BYTES") {
            self.storage.cache_max_bytes = parse_env("KOMGA_RS_CACHE_MAX_BYTES", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_ALLOW_FILE_WRITES") {
            self.storage.allow_file_writes = parse_env("KOMGA_RS_ALLOW_FILE_WRITES", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_BASIC_CACHE_TTL_SECS") {
            self.auth.basic_cache_ttl_secs = parse_env("KOMGA_RS_BASIC_CACHE_TTL_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_LOGIN_ATTEMPT_RETENTION_DAYS") {
            self.auth.login_attempt_retention_days =
                parse_env("KOMGA_RS_LOGIN_ATTEMPT_RETENTION_DAYS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_RATE_LIMIT_MAX_FAILURES") {
            self.auth.rate_limit_max_failures = parse_env("KOMGA_RS_RATE_LIMIT_MAX_FAILURES", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_RATE_LIMIT_LOCKOUT_SECS") {
            self.auth.rate_limit_lockout_secs = parse_env("KOMGA_RS_RATE_LIMIT_LOCKOUT_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_CAPTCHA_WINDOW_SECS") {
            self.auth.captcha_window_secs = parse_env("KOMGA_RS_CAPTCHA_WINDOW_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_CAPTCHA_TRIGGER_FAILURES") {
            self.auth.captcha_trigger_failures =
                parse_env("KOMGA_RS_CAPTCHA_TRIGGER_FAILURES", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_CAPTCHA_MAX_FAILURES") {
            self.auth.captcha_max_failures = parse_env("KOMGA_RS_CAPTCHA_MAX_FAILURES", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_CAPTCHA_TTL_SECS") {
            self.auth.captcha_ttl_secs = parse_env("KOMGA_RS_CAPTCHA_TTL_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_CAPTCHA_MAX_CHALLENGES") {
            self.auth.captcha_max_challenges = parse_env("KOMGA_RS_CAPTCHA_MAX_CHALLENGES", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_CAPTCHA_MAX_UNUSED_PER_IP") {
            self.auth.captcha_max_unused_per_ip =
                parse_env("KOMGA_RS_CAPTCHA_MAX_UNUSED_PER_IP", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_CAPTCHA_MAX_REQUESTS_PER_MINUTE") {
            self.auth.captcha_max_requests_per_minute =
                parse_env("KOMGA_RS_CAPTCHA_MAX_REQUESTS_PER_MINUTE", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_COOKIE_SECURE") {
            self.auth.cookie_secure = parse_bool(&v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_OAUTH2_ACCOUNT_CREATION") {
            self.oauth2.oauth2_account_creation = parse_bool(&v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_OIDC_EMAIL_VERIFICATION") {
            self.oauth2.oidc_email_verification = parse_bool(&v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_LOG_LEVEL") {
            self.logging.level = v;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_LOG_JSON") {
            self.logging.json = parse_bool(&v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_HEAVY_PERMITS") {
            self.worker.heavy_permits = parse_env("KOMGA_RS_HEAVY_PERMITS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_RAW_IMAGE_PERMITS") {
            self.worker.raw_image_permits = parse_env("KOMGA_RS_RAW_IMAGE_PERMITS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_RESOURCE_PROFILE") {
            self.resources.profile = parse_env("KOMGA_RS_RESOURCE_PROFILE", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_MEMORY_TARGET_MB") {
            self.resources.memory_target_mb = parse_env("KOMGA_RS_MEMORY_TARGET_MB", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_IMAGE_QUEUE_WAIT_MS") {
            self.worker.image_queue_wait_ms = parse_env("KOMGA_RS_IMAGE_QUEUE_WAIT_MS", &v)?;
        }
        if let Some(path) = std::env::var_os("KOMGA_RS_KOBO_KEPUBIFY_PATH") {
            self.kobo.kepubify_path = Some(path.into());
        }
        if let Some(path) = std::env::var_os("KOMGA_RS_PDFIUM_LIBRARY") {
            self.pdf.library = Some(path.into());
        }
        if let Ok(v) = std::env::var("KOMGA_RS_EXT_BASE_URL") {
            let url = v.trim();
            self.ext.base_url = (!url.is_empty()).then(|| url.to_owned());
        }
        if let Ok(v) = std::env::var("KOMGA_RS_EXT_SYNC_INTERVAL_SECS") {
            self.ext.sync_interval_secs = parse_env("KOMGA_RS_EXT_SYNC_INTERVAL_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_HTTP_PROXY") {
            let trimmed = v.trim();
            self.network.http_proxy = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
        if let Ok(v) = std::env::var("KOMGA_RS_CREATOR_PROFILES_DIR") {
            let trimmed = v.trim();
            self.creator_profiles.dir = (!trimmed.is_empty()).then(|| PathBuf::from(trimmed));
        }
        if let Ok(v) = std::env::var("KOMGA_RS_EHTAG_DB_URL") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                self.creator_profiles.ehtag_db_url = trimmed.to_owned();
            }
        }
        if let Ok(v) = std::env::var("KOMGA_RS_EHTAG_REFRESH_DAYS") {
            self.creator_profiles.ehtag_refresh_days =
                parse_env("KOMGA_RS_EHTAG_REFRESH_DAYS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_PIXIV_BASE_URL") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                self.creator_profiles.pixiv_base_url = trimmed.to_owned();
            }
        }
        if let Ok(v) = std::env::var("KOMGA_RS_PIXIV_MIN_INTERVAL_MS") {
            self.creator_profiles.pixiv_min_interval_ms =
                parse_env("KOMGA_RS_PIXIV_MIN_INTERVAL_MS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_BLANK_POSTER_STDDEV_THRESHOLD") {
            self.poster.blank_luma_stddev_threshold =
                parse_env("KOMGA_RS_BLANK_POSTER_STDDEV_THRESHOLD", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_POSTER_BACKFILL_INTERVAL_MS") {
            self.poster.backfill_interval_ms =
                parse_env("KOMGA_RS_POSTER_BACKFILL_INTERVAL_MS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_ENABLED") {
            self.novel.enabled = parse_bool(&v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_CACHE_MAX_BYTES") {
            self.novel.cache_max_bytes = parse_env("KOMGA_RS_NOVEL_CACHE_MAX_BYTES", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_UPDATE_INTERVAL_HOURS") {
            self.novel.update_interval_hours =
                parse_env("KOMGA_RS_NOVEL_UPDATE_INTERVAL_HOURS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_SEARCH_TIMEOUT_SECS") {
            self.novel.search_timeout_secs = parse_env("KOMGA_RS_NOVEL_SEARCH_TIMEOUT_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_ALLOW_PRIVATE_NETWORKS") {
            self.novel.allow_private_networks = parse_bool(&v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_VERIFICATION_TIMEOUT_SECS") {
            self.novel.verification_timeout_secs =
                parse_env("KOMGA_RS_NOVEL_VERIFICATION_TIMEOUT_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_SEARCH_CONCURRENCY") {
            self.novel.search_concurrency = parse_env("KOMGA_RS_NOVEL_SEARCH_CONCURRENCY", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_HTTP_CONCURRENCY") {
            self.novel.http_concurrency = parse_env("KOMGA_RS_NOVEL_HTTP_CONCURRENCY", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_JS_CONCURRENCY") {
            self.novel.js_concurrency = parse_env("KOMGA_RS_NOVEL_JS_CONCURRENCY", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_SEARCH_TOTAL_SECS") {
            self.novel.search_total_secs = parse_env("KOMGA_RS_NOVEL_SEARCH_TOTAL_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_NOVEL_SWAP_CANDIDATES_TOTAL_SECS") {
            self.novel.swap_candidates_total_secs =
                parse_env("KOMGA_RS_NOVEL_SWAP_CANDIDATES_TOTAL_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_ART_ENABLED") {
            self.art.enabled = parse_bool(&v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_ART_DUTY_PERCENT") {
            self.art.duty_percent = parse_env("KOMGA_RS_ART_DUTY_PERCENT", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_ART_WINDOW") {
            let trimmed = v.trim();
            self.art.window = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
        if let Ok(v) = std::env::var("KOMGA_RS_BACKUP_ENABLED") {
            self.backup.enabled = parse_bool(&v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_BACKUP_INTERVAL_HOURS") {
            self.backup.interval_hours = parse_env("KOMGA_RS_BACKUP_INTERVAL_HOURS", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_BACKUP_KEEP") {
            self.backup.keep = parse_env("KOMGA_RS_BACKUP_KEEP", &v)?;
        }
        if let Ok(v) = std::env::var("KOMGA_RS_BACKUP_DIR") {
            let trimmed = v.trim();
            self.backup.dir = (!trimmed.is_empty()).then(|| PathBuf::from(trimmed));
        }
        Ok(())
    }

    pub fn validate(&self) -> AppResult<()> {
        self.plugins.secret_key()?;
        if !(1..=8).contains(&self.plugins.max_concurrent_calls) {
            return Err(AppError::Config(
                "plugins.max_concurrent_calls must be between 1 and 8".into(),
            ));
        }
        self.oauth2.validate()?;
        if let Some(proxy) = self
            .network
            .http_proxy
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let Ok(parsed) = url::Url::parse(proxy) else {
                return Err(AppError::Config(
                    "network.http_proxy must be a valid HTTP/HTTPS proxy URL".into(),
                ));
            };
            if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                return Err(AppError::Config(
                    "network.http_proxy must use http or https with a host".into(),
                ));
            }
        }
        if self.creator_profiles.ehtag_refresh_days == 0 {
            return Err(AppError::Config(
                "creator_profiles.ehtag_refresh_days must be >= 1".into(),
            ));
        }
        if url::Url::parse(&self.creator_profiles.ehtag_db_url)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
            .is_none()
        {
            return Err(AppError::Config(
                "creator_profiles.ehtag_db_url must be a valid http/https URL".into(),
            ));
        }
        if url::Url::parse(&self.creator_profiles.pixiv_base_url)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
            .is_none()
        {
            return Err(AppError::Config(
                "creator_profiles.pixiv_base_url must be a valid http/https URL".into(),
            ));
        }
        if self
            .kobo
            .kepubify_path
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err(AppError::Config(
                "kobo.kepubify_path must be absolute".into(),
            ));
        }
        if self.auth.basic_cache_ttl_secs > 60 {
            return Err(AppError::Config(format!(
                "auth.basic_cache_ttl_secs must be <= 60 (got {})",
                self.auth.basic_cache_ttl_secs
            )));
        }
        if self.database.reader_max_connections == 0 {
            return Err(AppError::Config(
                "database.reader_max_connections must be >= 1".to_string(),
            ));
        }
        if self.database.cache_size_mb > 1024 {
            return Err(AppError::Config(format!(
                "database.cache_size_mb must be in 0..=1024 (got {})",
                self.database.cache_size_mb
            )));
        }
        if self.resources.memory_target_mb != 0
            && self.resources.memory_target_mb < MIN_MEMORY_TARGET_MB
        {
            return Err(AppError::Config(format!(
                "resources.memory_target_mb must be 0 or >= {MIN_MEMORY_TARGET_MB} (got {})",
                self.resources.memory_target_mb
            )));
        }
        if self.worker.heavy_permits > 8 {
            return Err(AppError::Config(format!(
                "worker.heavy_permits must be in 0..=8 (got {})",
                self.worker.heavy_permits
            )));
        }
        if self.worker.raw_image_permits > 32 {
            return Err(AppError::Config(format!(
                "worker.raw_image_permits must be in 0..=32 (got {})",
                self.worker.raw_image_permits
            )));
        }
        if !(1..=60_000).contains(&self.worker.image_queue_wait_ms) {
            return Err(AppError::Config(
                "worker.image_queue_wait_ms must be in 1..=60000".into(),
            ));
        }
        if self.ext.sync_interval_secs == 0 {
            return Err(AppError::Config(
                "ext.sync_interval_secs must be >= 1".into(),
            ));
        }
        if !self.poster.blank_luma_stddev_threshold.is_finite()
            || !(0.0..=128.0).contains(&self.poster.blank_luma_stddev_threshold)
        {
            return Err(AppError::Config(
                "poster.blank_luma_stddev_threshold must be in 0.0..=128.0".into(),
            ));
        }
        if self.poster.backfill_interval_ms > 60_000 {
            return Err(AppError::Config(
                "poster.backfill_interval_ms must be <= 60000".into(),
            ));
        }
        if self.novel.cache_max_bytes < 64 {
            return Err(AppError::Config(
                "novel.cache_max_bytes must be >= 64".into(),
            ));
        }
        if self.novel.update_interval_hours == 0 {
            return Err(AppError::Config(
                "novel.update_interval_hours must be >= 1".into(),
            ));
        }
        if !(1..=120).contains(&self.novel.search_timeout_secs) {
            return Err(AppError::Config(
                "novel.search_timeout_secs must be in 1..=120".into(),
            ));
        }
        if !(1..=600).contains(&self.novel.verification_timeout_secs) {
            return Err(AppError::Config(
                "novel.verification_timeout_secs must be in 1..=600".into(),
            ));
        }
        if self.novel.search_concurrency > 512 {
            return Err(AppError::Config(
                "novel.search_concurrency must be in 0..=512".into(),
            ));
        }
        if self.novel.http_concurrency > 512 {
            return Err(AppError::Config(
                "novel.http_concurrency must be in 0..=512".into(),
            ));
        }
        if self.novel.js_concurrency > 128 {
            return Err(AppError::Config(
                "novel.js_concurrency must be in 0..=128".into(),
            ));
        }
        if !(1..=600).contains(&self.novel.search_total_secs) {
            return Err(AppError::Config(
                "novel.search_total_secs must be in 1..=600".into(),
            ));
        }
        if !(1..=600).contains(&self.novel.swap_candidates_total_secs) {
            return Err(AppError::Config(
                "novel.swap_candidates_total_secs must be in 1..=600".into(),
            ));
        }
        if !(1..=100).contains(&self.art.duty_percent) {
            return Err(AppError::Config(
                "art.duty_percent must be in 1..=100".into(),
            ));
        }
        if let Err(err) = self.art.parsed_window() {
            return Err(AppError::Config(err));
        }
        if !(1..=720).contains(&self.backup.interval_hours) {
            return Err(AppError::Config(
                "backup.interval_hours must be in 1..=720".into(),
            ));
        }
        if !(1..=365).contains(&self.backup.keep) {
            return Err(AppError::Config("backup.keep must be in 1..=365".into()));
        }
        Ok(())
    }
}

fn parse_env<T: std::str::FromStr>(name: &str, raw: &str) -> AppResult<T>
where
    T::Err: std::fmt::Display,
{
    raw.trim()
        .parse::<T>()
        .map_err(|e| AppError::Config(format!("invalid {name}='{raw}': {e}")))
}

fn parse_bool(raw: &str) -> AppResult<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => Err(AppError::Config(format!("invalid bool '{other}'"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tokio::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::const_new(());

    #[tokio::test]
    async fn load_toml_and_validate_caps() {
        let _guard = ENV_LOCK.lock().await;
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        writeln!(
            tmp,
            r#"
[server]
bind_addr = "127.0.0.1:25999"

[auth]
basic_cache_ttl_secs = 45
rate_limit_max_failures = 3

[logging]
json = true

[ext]
base_url = "http://127.0.0.1:25611"
sync_interval_secs = 300
"#
        )
        .unwrap();

        let cfg = AppConfig::load(Some(tmp.path())).unwrap();
        assert_eq!(cfg.server.bind_addr, "127.0.0.1:25999");
        assert_eq!(cfg.auth.basic_cache_ttl_secs, 45);
        assert_eq!(cfg.auth.rate_limit_max_failures, 3);
        assert!(cfg.logging.json);
        assert_eq!(cfg.ext.base_url.as_deref(), Some("http://127.0.0.1:25611"));
        assert_eq!(cfg.ext.sync_interval_secs, 300);
    }

    #[test]
    fn reject_excessive_basic_cache_ttl() {
        let mut cfg = AppConfig::default();
        cfg.auth.basic_cache_ttl_secs = 61;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn trusted_proxies_default_empty_and_reject_invalid_cidrs() {
        let defaults: AppConfig = toml::from_str("[auth]").unwrap();
        assert!(defaults.auth.trusted_proxies.is_empty());
        for cidr in ["10.0.0.1", "10.0.0.1/33", "2001:db8::/129"] {
            let config = format!("[auth]\ntrusted_proxies = [\"{cidr}\"]");
            assert!(toml::from_str::<AppConfig>(&config).is_err());
        }
    }

    #[test]
    fn login_attempt_retention_defaults_to_thirty_days_and_is_configurable() {
        let defaults: AppConfig = toml::from_str("[auth]").unwrap();
        assert_eq!(defaults.auth.login_attempt_retention_days, 30);

        let custom: AppConfig =
            toml::from_str("[auth]\nlogin_attempt_retention_days = 12").unwrap();
        assert_eq!(custom.auth.login_attempt_retention_days, 12);
    }

    #[test]
    fn creator_profiles_and_network_defaults_and_validation() {
        let cfg = AppConfig::default();
        assert!(cfg.network.http_proxy.is_none());
        assert_eq!(
            cfg.creator_profiles_dir(),
            cfg.storage.data_dir.join("creator-profiles")
        );
        assert_eq!(cfg.creator_profiles.ehtag_refresh_days, 7);
        assert_eq!(cfg.creator_profiles.pixiv_min_interval_ms, 3000);
        assert!(cfg.validate().is_ok());

        let custom: AppConfig = toml::from_str(
            r#"
[network]
http_proxy = "http://127.0.0.1:7890"

[creator_profiles]
dir = "/tmp/cp"
ehtag_refresh_days = 14
pixiv_min_interval_ms = 5000
"#,
        )
        .unwrap();
        assert!(custom.validate().is_ok());
        assert_eq!(custom.creator_profiles_dir(), PathBuf::from("/tmp/cp"));
        assert_eq!(custom.creator_profiles.ehtag_refresh_days, 14);

        let mut bad_proxy = AppConfig::default();
        bad_proxy.network.http_proxy = Some("socks5://127.0.0.1:1080".into());
        assert!(bad_proxy.validate().is_err());

        let mut bad_days = AppConfig::default();
        bad_days.creator_profiles.ehtag_refresh_days = 0;
        assert!(bad_days.validate().is_err());
    }

    #[test]
    fn poster_config_defaults_and_validation() {
        let cfg = AppConfig::default();
        assert!((cfg.poster.blank_luma_stddev_threshold - 4.0).abs() < f64::EPSILON);
        assert_eq!(cfg.poster.backfill_interval_ms, 50);
        assert!(cfg.validate().is_ok());

        let custom: AppConfig = toml::from_str(
            r#"
[poster]
blank_luma_stddev_threshold = 0.0
backfill_interval_ms = 100
"#,
        )
        .unwrap();
        assert!(custom.validate().is_ok());
        assert_eq!(custom.poster.blank_luma_stddev_threshold, 0.0);
        assert_eq!(custom.poster.backfill_interval_ms, 100);

        let mut bad = AppConfig::default();
        bad.poster.blank_luma_stddev_threshold = -0.1;
        assert!(bad.validate().is_err());
        bad.poster.blank_luma_stddev_threshold = 128.1;
        assert!(bad.validate().is_err());
        bad.poster.blank_luma_stddev_threshold = 4.0;
        bad.poster.backfill_interval_ms = 60_001;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn novel_config_defaults_and_validation() {
        let cfg = AppConfig::default();
        assert!(!cfg.novel.enabled);
        assert_eq!(cfg.novel.cache_max_bytes, 512 * 1024 * 1024);
        assert_eq!(cfg.novel.update_interval_hours, 6);
        assert_eq!(cfg.novel.search_timeout_secs, 15);
        assert!(!cfg.novel.allow_private_networks);
        assert_eq!(cfg.novel.verification_timeout_secs, 180);
        assert_eq!(cfg.novel.search_concurrency, 0);
        assert_eq!(cfg.novel.http_concurrency, 0);
        assert_eq!(cfg.novel.js_concurrency, 0);
        assert_eq!(cfg.worker.heavy_permits, 0);
        assert_eq!(cfg.worker.raw_image_permits, 0);
        assert_eq!(cfg.database.cache_size_mb, 0);
        assert_eq!(cfg.novel.search_total_secs, 60);
        assert_eq!(cfg.novel.swap_candidates_total_secs, 30);
        assert_eq!(cfg.novel_dir(), cfg.storage.data_dir.join("novel"));
        assert_eq!(
            cfg.novel_cache_dir(),
            cfg.storage.data_dir.join("novel").join("chapters")
        );
        assert_eq!(
            cfg.novel_txt_dir(),
            cfg.storage.data_dir.join("novel").join("txt")
        );
        assert_eq!(
            cfg.novel_key_path(),
            cfg.storage.data_dir.join("novel").join("secret.key")
        );
        assert!(cfg.validate().is_ok());

        let custom: AppConfig = toml::from_str(
            r#"
[novel]
enabled = true
cache_max_bytes = 1048576
update_interval_hours = 12
search_timeout_secs = 20
allow_private_networks = true
verification_timeout_secs = 120
search_concurrency = 16
http_concurrency = 24
js_concurrency = 2
search_total_secs = 45
swap_candidates_total_secs = 20
"#,
        )
        .unwrap();
        assert!(custom.validate().is_ok());
        assert!(custom.novel.enabled);
        assert_eq!(custom.novel.cache_max_bytes, 1_048_576);
        assert_eq!(custom.novel.update_interval_hours, 12);
        assert_eq!(custom.novel.search_timeout_secs, 20);
        assert!(custom.novel.allow_private_networks);
        assert_eq!(custom.novel.verification_timeout_secs, 120);
        assert_eq!(custom.novel.search_concurrency, 16);
        assert_eq!(custom.novel.http_concurrency, 24);
        assert_eq!(custom.novel.js_concurrency, 2);
        assert_eq!(custom.novel.search_total_secs, 45);
        assert_eq!(custom.novel.swap_candidates_total_secs, 20);

        let mut bad = AppConfig::default();
        bad.novel.cache_max_bytes = 63;
        assert!(bad.validate().is_err());
        bad.novel.cache_max_bytes = 1024;
        bad.novel.update_interval_hours = 0;
        assert!(bad.validate().is_err());
        bad.novel.update_interval_hours = 6;
        bad.novel.search_timeout_secs = 0;
        assert!(bad.validate().is_err());
        bad.novel.search_timeout_secs = 121;
        assert!(bad.validate().is_err());
        bad.novel.search_timeout_secs = 15;
        bad.novel.verification_timeout_secs = 0;
        assert!(bad.validate().is_err());
        bad.novel.verification_timeout_secs = 601;
        assert!(bad.validate().is_err());
        bad.novel.verification_timeout_secs = 180;
        bad.novel.search_concurrency = 513;
        assert!(bad.validate().is_err());
        bad.novel.search_concurrency = 0;
        bad.novel.http_concurrency = 513;
        assert!(bad.validate().is_err());
        bad.novel.http_concurrency = 0;
        bad.novel.js_concurrency = 129;
        assert!(bad.validate().is_err());
        bad.novel.js_concurrency = 0;
        bad.resources.memory_target_mb = 128;
        assert!(bad.validate().is_err());
        bad.resources.memory_target_mb = 0;
        bad.worker.heavy_permits = 9;
        assert!(bad.validate().is_err());
        bad.worker.heavy_permits = 0;
        bad.worker.raw_image_permits = 33;
        assert!(bad.validate().is_err());
        bad.worker.raw_image_permits = 0;
        bad.database.cache_size_mb = 1025;
        assert!(bad.validate().is_err());
        bad.database.cache_size_mb = 0;
        bad.novel.search_total_secs = 0;
        assert!(bad.validate().is_err());
        bad.novel.search_total_secs = 60;
        bad.novel.swap_candidates_total_secs = 0;
        assert!(bad.validate().is_err());
    }

    #[tokio::test]
    async fn resources_env_vars_override_toml() {
        use crate::resources::ResourceProfile;
        let _guard = ENV_LOCK.lock().await;
        unsafe {
            std::env::set_var("KOMGA_RS_RESOURCE_PROFILE", "high");
            std::env::set_var("KOMGA_RS_MEMORY_TARGET_MB", "768");
            std::env::set_var("KOMGA_RS_RAW_IMAGE_PERMITS", "6");
            std::env::set_var("KOMGA_RS_DB_CACHE_SIZE_MB", "20");
        }
        let mut cfg = AppConfig::default();
        let res = cfg.apply_env();
        unsafe {
            std::env::remove_var("KOMGA_RS_RESOURCE_PROFILE");
            std::env::remove_var("KOMGA_RS_MEMORY_TARGET_MB");
            std::env::remove_var("KOMGA_RS_RAW_IMAGE_PERMITS");
            std::env::remove_var("KOMGA_RS_DB_CACHE_SIZE_MB");
        }
        res.unwrap();
        assert_eq!(cfg.resources.profile, ResourceProfile::High);
        assert_eq!(cfg.resources.memory_target_mb, 768);
        assert_eq!(cfg.worker.raw_image_permits, 6);
        assert_eq!(cfg.database.cache_size_mb, 20);
        assert!(cfg.validate().is_ok());
    }

    #[tokio::test]
    async fn art_config_defaults_env_validation_and_windows() {
        let _guard = ENV_LOCK.lock().await;
        let def = AppConfig::default();
        assert!(def.art.enabled);
        assert_eq!(def.art.duty_percent, 30);
        assert!(def.art.window.is_none());
        assert!(def.art.is_in_window_hm(14, 30));
        assert!(def.validate().is_ok());

        let custom: AppConfig = toml::from_str(
            r#"
[art]
enabled = false
duty_percent = 25
window = "23:00-06:30"
"#,
        )
        .unwrap();
        assert!(!custom.art.enabled);
        assert_eq!(custom.art.duty_percent, 25);
        assert!(custom.validate().is_ok());
        // Cross-midnight window 23:00-06:30
        assert!(custom.art.is_in_window_hm(23, 0));
        assert!(custom.art.is_in_window_hm(2, 15));
        assert!(!custom.art.is_in_window_hm(6, 30));
        assert!(!custom.art.is_in_window_hm(12, 0));

        // Normal window 01:00-07:00
        let win = ArtWindow::parse("01:00-07:00").unwrap();
        assert!(!win.contains_hm(0, 59));
        assert!(win.contains_hm(1, 0));
        assert!(win.contains_hm(6, 59));
        assert!(!win.contains_hm(7, 0));
        assert_eq!(
            win.duration_until_open_hms(0, 30, 0),
            std::time::Duration::from_secs(1800)
        );
        assert_eq!(
            win.duration_until_open_hms(23, 0, 0),
            std::time::Duration::from_secs(7200)
        );

        // Duty sleep math: d=30 -> t * 70 / 30
        let sleep_30 = def.art.duty_sleep(std::time::Duration::from_millis(300));
        assert_eq!(sleep_30.as_millis(), 700);

        // Validation bounds
        for bad_duty in [0_u8, 101] {
            let mut bad = AppConfig::default();
            bad.art.duty_percent = bad_duty;
            assert!(bad.validate().is_err());
        }
        for bad_win in ["25:00-07:00", "01:00-01:00", "01:00", "1:00-02:00"] {
            let mut bad = AppConfig::default();
            bad.art.window = Some(bad_win.into());
            assert!(
                bad.validate().is_err(),
                "expected invalid window: {bad_win}"
            );
        }

        // Env overrides
        unsafe {
            std::env::set_var("KOMGA_RS_ART_ENABLED", "false");
            std::env::set_var("KOMGA_RS_ART_DUTY_PERCENT", "50");
            std::env::set_var("KOMGA_RS_ART_WINDOW", "01:00-07:00");
        }
        let mut env_cfg = AppConfig::default();
        let res = env_cfg.apply_env();
        unsafe {
            std::env::remove_var("KOMGA_RS_ART_ENABLED");
            std::env::remove_var("KOMGA_RS_ART_DUTY_PERCENT");
            std::env::remove_var("KOMGA_RS_ART_WINDOW");
        }
        res.unwrap();
        assert!(!env_cfg.art.enabled);
        assert_eq!(env_cfg.art.duty_percent, 50);
        assert_eq!(env_cfg.art.window.as_deref(), Some("01:00-07:00"));
        assert!(env_cfg.validate().is_ok());
    }

    #[tokio::test]
    async fn backup_config_defaults_toml_env_and_bounds() {
        let _guard = ENV_LOCK.lock().await;
        let def = AppConfig::default();
        assert!(def.backup.enabled);
        assert_eq!(def.backup.interval_hours, 24);
        assert_eq!(def.backup.keep, 7);
        assert_eq!(
            def.backup.resolved_dir(Path::new("/data")),
            PathBuf::from("/data/backups")
        );
        assert!(def.validate().is_ok());

        let custom: AppConfig = toml::from_str(
            r#"
[backup]
enabled = false
interval_hours = 6
keep = 30
dir = "/mnt/backup/komos"
"#,
        )
        .unwrap();
        assert!(!custom.backup.enabled);
        assert_eq!(custom.backup.interval_hours, 6);
        assert_eq!(custom.backup.keep, 30);
        assert_eq!(
            custom.backup.resolved_dir(Path::new("/data")),
            PathBuf::from("/mnt/backup/komos")
        );
        assert!(custom.validate().is_ok());

        for (interval_hours, keep) in [(0, 7), (721, 7), (24, 0), (24, 366)] {
            let mut bad = AppConfig::default();
            bad.backup.interval_hours = interval_hours;
            bad.backup.keep = keep;
            assert!(
                bad.validate().is_err(),
                "expected invalid backup: interval {interval_hours}, keep {keep}"
            );
        }

        unsafe {
            std::env::set_var("KOMGA_RS_BACKUP_ENABLED", "false");
            std::env::set_var("KOMGA_RS_BACKUP_INTERVAL_HOURS", "12");
            std::env::set_var("KOMGA_RS_BACKUP_KEEP", "3");
            std::env::set_var("KOMGA_RS_BACKUP_DIR", " /backups ");
        }
        let mut env_cfg = AppConfig::default();
        let res = env_cfg.apply_env();
        unsafe {
            std::env::remove_var("KOMGA_RS_BACKUP_ENABLED");
            std::env::remove_var("KOMGA_RS_BACKUP_INTERVAL_HOURS");
            std::env::remove_var("KOMGA_RS_BACKUP_KEEP");
            std::env::remove_var("KOMGA_RS_BACKUP_DIR");
        }
        res.unwrap();
        assert!(!env_cfg.backup.enabled);
        assert_eq!(env_cfg.backup.interval_hours, 12);
        assert_eq!(env_cfg.backup.keep, 3);
        assert_eq!(env_cfg.backup.dir, Some(PathBuf::from("/backups")));
    }
}
