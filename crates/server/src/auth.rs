use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::extract::{ConnectInfo, FromRef, FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use hashlink::{LinkedHashMap, linked_hash_map::Entry};
use ipnet::IpNet;
use komga_core::{AppError, AuthUser, Role};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use std::collections::HashMap;
use std::hash::RandomState;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::RwLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

use crate::compat::authentication_activity::{Attempt, Credential};
use crate::error::ApiError;
use crate::state::AppState;

pub(crate) mod captcha;
pub(crate) mod oauth2;
pub(crate) mod remember_me;

pub const SESSION_COOKIE_NAME: &str = "KOMGA-SESSION";
pub const API_KEY_HEADER_NAME: &str = "x-api-key";

#[derive(Debug, Clone)]
struct BasicCacheEntry {
    user_id: String,
    revision: i64,
    expires_at: Instant,
}

/// Short-lived credential digest cache (key = SHA-256 of raw Authorization header, never plaintext).
#[derive(Debug)]
pub struct BasicAuthCache {
    ttl: Duration,
    entries: RwLock<HashMap<[u8; 32], BasicCacheEntry>>,
}

impl BasicAuthCache {
    pub fn new(ttl_secs: u64) -> Self {
        Self {
            ttl: Duration::from_secs(ttl_secs.min(60)),
            entries: RwLock::new(HashMap::new()),
        }
    }

    pub fn key_for_header(auth_header: &str) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(auth_header.as_bytes());
        hasher.finalize().into()
    }

    pub fn get(&self, key: &[u8; 32]) -> Option<String> {
        self.entry(key).map(|entry| entry.user_id)
    }

    fn entry(&self, key: &[u8; 32]) -> Option<BasicCacheEntry> {
        if self.ttl.is_zero() {
            return None;
        }
        let now = Instant::now();
        let guard = self.entries.read().ok()?;
        guard.get(key).filter(|e| e.expires_at > now).cloned()
    }

    fn insert(&self, key: [u8; 32], user: &AuthUser) {
        if self.ttl.is_zero() {
            return;
        }
        let expires_at = Instant::now() + self.ttl;
        if let Ok(mut guard) = self.entries.write() {
            guard.retain(|_, v| v.expires_at > Instant::now());
            guard.insert(
                key,
                BasicCacheEntry {
                    user_id: user.id.clone(),
                    revision: user.auth_revision,
                    expires_at,
                },
            );
        }
    }

    /// Purges cached credentials when account access or credentials change.
    pub fn invalidate_user(&self, user_id: &str) {
        if let Ok(mut guard) = self.entries.write() {
            guard.retain(|_, v| v.user_id != user_id);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn len(&self) -> usize {
        self.entries
            .read()
            .map(|g| g.values().filter(|v| v.expires_at > Instant::now()).count())
            .unwrap_or(0)
    }
}

const MAX_FAILURE_BUCKETS: usize = 10_000;
const BUCKET_CLEANUP_INTERVAL: Duration = Duration::from_secs(60);
static PASSWORD_CHECKS: Semaphore = Semaphore::const_new(2);

#[derive(Debug, Default)]
struct FailureBucket {
    failures: Vec<Instant>,
    locked_until: Option<Instant>,
}

impl FailureBucket {
    fn retry_after(&self, now: Instant) -> Option<u64> {
        self.locked_until
            .filter(|&until| until > now)
            .map(|until| until.duration_since(now).as_secs().max(1))
    }

    fn is_active(&self, now: Instant, window: Duration) -> bool {
        match self.locked_until {
            Some(until) => until > now,
            None => self
                .failures
                .last()
                .is_some_and(|&last| now.duration_since(last) <= window),
        }
    }

    fn record_failure(
        &mut self,
        now: Instant,
        window: Duration,
        threshold: u32,
        lockout: Duration,
    ) -> Option<u64> {
        if let Some(retry_after) = self.retry_after(now) {
            return Some(retry_after);
        }
        self.locked_until = None;
        self.failures.retain(|&t| now.duration_since(t) <= window);
        self.failures.push(now);
        if self.failures.len() >= threshold as usize {
            self.failures.clear();
            self.locked_until = Some(now + lockout);
            return Some(lockout.as_secs());
        }
        None
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
enum FailureKey {
    Ip(String),
    // A fixed-size digest bounds the memory used by client-supplied account names.
    Account(String, [u8; 32]),
}

impl FailureKey {
    fn account(client_ip: &str, account_lower: &str) -> Self {
        Self::Account(
            client_ip.to_owned(),
            Sha256::digest(account_lower.as_bytes()).into(),
        )
    }
}

#[derive(Debug, Default)]
struct FailureBuckets {
    entries: LinkedHashMap<FailureKey, FailureBucket, RandomState>,
    last_cleanup: Option<Instant>,
}

impl FailureBuckets {
    fn purge_if_due(&mut self, now: Instant, window: Duration) {
        if self
            .last_cleanup
            .is_none_or(|last| now.duration_since(last) >= BUCKET_CLEANUP_INTERVAL)
        {
            self.entries
                .retain(|_, bucket| bucket.is_active(now, window));
            self.last_cleanup = Some(now);
        }
    }
}

/// Login rate limiter & lockout tracker by `(client_ip, account)` and `client_ip`.
#[derive(Debug)]
pub struct RateLimiter {
    window: Duration,
    max_failures: u32,
    lockout: Duration,
    buckets: RwLock<FailureBuckets>,
}

impl RateLimiter {
    pub fn new(window_secs: u64, max_failures: u32, lockout_secs: u64) -> Self {
        Self {
            window: Duration::from_secs(window_secs.max(1)),
            max_failures: max_failures.max(1),
            lockout: Duration::from_secs(lockout_secs.max(1)),
            buckets: RwLock::new(FailureBuckets::default()),
        }
    }

    fn limits(&self, client_ip: &str, account_lower: &str) -> [(FailureKey, u32); 2] {
        let source = rate_key(client_ip);
        [
            (
                FailureKey::account(&source, account_lower),
                self.max_failures,
            ),
            // The source-wide limit is 2x the per-account threshold.
            (FailureKey::Ip(source), self.max_failures.saturating_mul(2)),
        ]
    }

    pub fn check_locked(&self, client_ip: &str, account_lower: &str) -> Result<(), u64> {
        self.at_capacity(client_ip, account_lower, 0, 0).map(|_| ())
    }

    fn at_capacity(
        &self,
        client_ip: &str,
        account_lower: &str,
        pending_account: usize,
        pending_source: usize,
    ) -> Result<bool, u64> {
        let guard = self.buckets.read().map_err(|_| 1u64)?;
        let now = Instant::now();
        let mut full = false;
        for ((key, threshold), pending) in self
            .limits(client_ip, account_lower)
            .into_iter()
            .zip([pending_account, pending_source])
        {
            let mut count = 0;
            if let Some(bucket) = guard.entries.get(&key) {
                if let Some(retry_after) = bucket.retry_after(now) {
                    return Err(retry_after);
                }
                count = bucket
                    .failures
                    .iter()
                    .filter(|&&t| now.duration_since(t) <= self.window)
                    .count();
            }
            full |= count + pending >= threshold as usize;
        }
        Ok(full)
    }

    pub fn record_failure(&self, client_ip: &str, account_lower: &str) -> Option<u64> {
        let mut locked_secs = None;
        if let Ok(mut guard) = self.buckets.write() {
            let now = Instant::now();
            guard.purge_if_due(now, self.window);
            for (key, threshold) in self.limits(client_ip, account_lower) {
                let bucket = match guard.entries.entry(key) {
                    Entry::Occupied(mut entry) => {
                        entry.to_back();
                        entry.into_mut()
                    }
                    Entry::Vacant(entry) => entry.insert(FailureBucket::default()),
                };
                locked_secs = locked_secs.max(bucket.record_failure(
                    now,
                    self.window,
                    threshold,
                    self.lockout,
                ));
            }

            while guard.entries.len() > MAX_FAILURE_BUCKETS {
                guard.entries.pop_front();
            }
        }

        if let Some(secs) = locked_secs {
            tracing::warn!(
                client_ip = %client_ip,
                account = %account_lower,
                lockout_secs = secs,
                "login rate limit triggered; account/IP temporarily locked"
            );
        }
        locked_secs
    }

    pub fn record_success(&self, client_ip: &str, account_lower: &str) {
        let key = FailureKey::account(&rate_key(client_ip), account_lower);
        if let Ok(mut guard) = self.buckets.write() {
            guard.entries.remove(&key);
        }
    }
}

pub fn hash_password_argon2(password: &str) -> Result<String, AppError> {
    let mut salt_bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| AppError::Internal(format!("argon2 salt encode failed: {e}")))?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AppError::Internal(format!("argon2 hash failed: {e}")))
}

pub fn verify_password_sync(password: &str, stored_hash: &str) -> Result<bool, AppError> {
    if stored_hash.starts_with("$2a$")
        || stored_hash.starts_with("$2b$")
        || stored_hash.starts_with("$2y$")
    {
        return bcrypt::verify(password, stored_hash)
            .map_err(|e| AppError::Internal(format!("bcrypt verify failed: {e}")));
    }
    if stored_hash.starts_with("$argon2") {
        let parsed = PasswordHash::new(stored_hash)
            .map_err(|e| AppError::Internal(format!("invalid argon2 hash: {e}")))?;
        return Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok());
    }
    Ok(false)
}

pub async fn verify_password_async(
    password: String,
    stored_hash: String,
) -> Result<bool, AppError> {
    let permit = PASSWORD_CHECKS
        .acquire()
        .await
        .expect("semaphore stays open");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        verify_password_sync(&password, &stored_hash)
    })
    .await
    .map_err(|e| AppError::Internal(format!("password verify join failed: {e}")))?
}

pub fn sha512_hex(input: &str) -> String {
    let mut hasher = Sha512::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn generate_session_token() -> String {
    let mut buf = [0u8; 32];
    rand::rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

pub(crate) fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn extract_client_ip(
    headers: &HeaderMap,
    peer_addr: Option<SocketAddr>,
    trusted_proxies: &[IpNet],
) -> IpAddr {
    let Some(peer_addr) = peer_addr else {
        return Ipv4Addr::LOCALHOST.into();
    };
    let peer_ip = peer_addr.ip().to_canonical();
    let is_trusted = |ip: IpAddr| trusted_proxies.iter().any(|net| net.contains(&ip));
    if !is_trusted(peer_ip) {
        return peer_ip;
    }

    // A trusted proxy appends to the right. Inspect that end first even when XFF spans
    // several header fields. A malformed hop stops trust from extending any further.
    for value in headers.get_all("x-forwarded-for").iter().rev() {
        let Ok(value) = value.to_str() else {
            return peer_ip;
        };
        for hop in value.rsplit(',') {
            let Ok(ip) = hop.trim().parse::<IpAddr>() else {
                return peer_ip;
            };
            let ip = ip.to_canonical();
            if !is_trusted(ip) {
                return ip;
            }
        }
    }
    peer_ip
}

fn rate_key(ip: &str) -> String {
    match ip.parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(IpAddr::V6(ip)) => Ipv6Addr::from(u128::from(ip) & (u128::MAX << 64)).to_string(),
        Ok(IpAddr::V4(ip)) => ip.to_string(),
        Err(_) => ip.to_owned(),
    }
}

fn parse_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == name
        {
            let val = v.trim();
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

fn parse_basic_header(headers: &HeaderMap) -> Option<(&str, String, String)> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let b64 = raw
        .strip_prefix("Basic ")
        .or_else(|| raw.strip_prefix("basic "))?
        .trim();
    let decoded = B64_STANDARD.decode(b64).ok()?;
    let cred = String::from_utf8(decoded).ok()?;
    let (user, pass) = cred.split_once(':')?;
    Some((raw, user.trim().to_string(), pass.to_string()))
}

fn build_session_cookie_header(token: &str, max_age_secs: u64, secure: bool) -> String {
    let mut s = format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}"
    );
    if secure {
        s.push_str("; Secure");
    }
    s
}

fn build_clear_cookie_header(secure: bool) -> String {
    build_session_cookie_header("", 0, secure)
}

#[derive(Debug, Clone, Copy, Default)]
struct LoginOptions<'a> {
    captcha_header: Option<&'a str>,
    web_login: bool,
}

impl<'a> LoginOptions<'a> {
    fn from_headers(headers: &'a HeaderMap, always_web: bool) -> Self {
        let web_login = always_web
            || headers
                .get("x-rr-web-login")
                .is_some_and(|value| value == "1");
        let captcha_header = headers.get("x-rr-captcha").and_then(|v| v.to_str().ok());
        Self {
            captcha_header: captcha_header.filter(|_| web_login),
            web_login,
        }
    }
}

fn password_rate_limited(retry_after_secs: u64) -> AppError {
    AppError::RateLimited {
        retry_after_secs,
        captcha_required: false,
        captcha_error: None,
    }
}

async fn authenticate_with_password(
    state: &AppState,
    attempt: &Attempt<'_>,
    email: &str,
    password: &str,
    options: LoginOptions<'_>,
) -> Result<AuthUser, AppError> {
    use captcha::{CaptchaVerifyOutcome, PasswordMode};

    let client_ip = attempt.ip;
    let account_lower = email.trim().to_ascii_lowercase();

    let admission = async {
        state
            .login_captcha
            .check_hard_locked(client_ip)
            .map_err(password_rate_limited)?;
        let mode = if let Some(raw_captcha) = options.captcha_header {
            match state.login_captcha.verify(client_ip, raw_captcha) {
                CaptchaVerifyOutcome::Valid => PasswordMode::Captcha,
                outcome => {
                    if let Err(retry_after_secs) =
                        state.login_captcha.record_captcha_quota_hit(client_ip)
                    {
                        return Err(AppError::RateLimited {
                            retry_after_secs,
                            captcha_required: true,
                            captcha_error: Some("rate_limited"),
                        });
                    }
                    let reason = if outcome == CaptchaVerifyOutcome::Expired {
                        "expired"
                    } else {
                        "invalid"
                    };
                    return Err(AppError::CaptchaChallenge {
                        message: "Invalid or expired captcha".to_string(),
                        captcha_error: Some(reason),
                    });
                }
            }
        } else if options.web_login {
            PasswordMode::Web
        } else {
            state
                .rate_limiter
                .check_locked(client_ip, &account_lower)
                .map_err(password_rate_limited)?;
            PasswordMode::Basic
        };
        let permit = PASSWORD_CHECKS
            .acquire()
            .await
            .expect("semaphore stays open");
        let reservation = state
            .login_captcha
            .reserve_password(&state.rate_limiter, client_ip, &account_lower, mode)
            .await?;
        Ok((permit, reservation))
    }
    .await;
    let (permit, reservation) = match admission {
        Ok(admitted) => admitted,
        Err(
            error @ AppError::RateLimited {
                captcha_required: false,
                ..
            },
        ) => {
            let user = state.auth_repo.find_by_email(email).await?;
            attempt
                .record(
                    state,
                    Credential::Password {
                        user_id: user.as_ref().map(|rec| rec.user.id.as_str()),
                        email,
                    },
                    Some("Too many failed login attempts"),
                )
                .await;
            return Err(error);
        }
        Err(error) => return Err(error),
    };

    let now = unix_now_secs();
    let user_rec = state.auth_repo.find_by_email(email).await?;
    let hash = user_rec
        .as_ref()
        .filter(|rec| !rec.user.disabled)
        .map(|rec| rec.password_hash.clone());
    let legacy = state.rate_limiter.clone();
    let ip = client_ip.to_owned();
    let account = account_lower.clone();
    let password_to_verify = password.to_owned();
    let outcome = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let valid = match hash {
            Some(hash) => verify_password_sync(&password_to_verify, &hash)?,
            None => false,
        };
        Ok::<_, AppError>(reservation.complete(&legacy, &ip, &account, valid))
    })
    .await
    .map_err(|e| AppError::Internal(format!("password verify join failed: {e}")))??;

    if let Err(error) = outcome {
        attempt
            .record(
                state,
                Credential::Password {
                    user_id: user_rec.as_ref().map(|rec| rec.user.id.as_str()),
                    email,
                },
                Some("Bad credentials"),
            )
            .await;
        let _ = state
            .auth_repo
            .record_login_attempt(client_ip, &account_lower, false, now)
            .await;
        return Err(error);
    }

    let rec = user_rec.expect("valid implies record exists");
    attempt
        .record(
            state,
            Credential::Password {
                user_id: Some(&rec.user.id),
                email: &rec.user.email,
            },
            None,
        )
        .await;
    let _ = state
        .auth_repo
        .record_login_attempt(client_ip, &account_lower, true, now)
        .await;

    // Optional lazy upgrade from legacy Komga bcrypt ($2a$/$2b$/$2y$) to argon2id.
    if state.config.auth.upgrade_legacy_bcrypt && rec.password_hash.starts_with("$2") {
        let pwd = password.to_string();
        if let Ok(Ok(new_hash)) =
            tokio::task::spawn_blocking(move || hash_password_argon2(&pwd)).await
            && let Err(e) = state
                .auth_repo
                .upgrade_password_hash(&rec.user.id, &rec.password_hash, &new_hash)
                .await
        {
            tracing::warn!(error = %e, user_id = %rec.user.id, "failed to upgrade legacy bcrypt hash");
        }
    }

    Ok(rec.user)
}

#[derive(Clone)]
pub enum AuthSource {
    SessionCookie {
        token: String,
    },
    Basic {
        maybe_new_session_cookie: Option<String>,
    },
    ApiKey,
}

#[derive(Clone)]
pub struct CurrentUser {
    pub user: AuthUser,
    pub source: AuthSource,
}

impl CurrentUser {
    pub fn require_admin(&self) -> Result<(), ApiError> {
        if self.user.is_admin() {
            Ok(())
        } else {
            Err(ApiError(AppError::Forbidden(
                "Administrator role required".to_string(),
            )))
        }
    }
}

async fn authenticate_with_session(
    state: &AppState,
    headers: &HeaderMap,
    basic_email: Option<&str>,
) -> Result<Option<CurrentUser>, AppError> {
    let Some(token) = session_token(headers) else {
        return Ok(None);
    };
    let token_hash = sha256_hex(token);
    let now = unix_now_secs();
    let Some((user, expires_at)) = state
        .auth_repo
        .find_user_by_session(&token_hash, now)
        .await?
    else {
        return Ok(None);
    };
    if basic_email.is_some_and(|email| !user.email.eq_ignore_ascii_case(email)) {
        return Ok(None);
    }

    let ttl = i64::try_from(state.config.auth.session_ttl_secs).unwrap_or(i64::MAX);
    let new_expiry = now.saturating_add(ttl);
    let renewal_cutoff = new_expiry - 3600;
    if expires_at < renewal_cutoff {
        state
            .auth_repo
            .renew_session(&token_hash, now, renewal_cutoff, new_expiry)
            .await?;
    }

    Ok(Some(CurrentUser {
        user,
        source: AuthSource::SessionCookie {
            token: token.to_owned(),
        },
    }))
}

fn session_token(headers: &HeaderMap) -> Option<&str> {
    parse_cookie(headers, SESSION_COOKIE_NAME).or_else(|| {
        headers
            .get("x-auth-token")?
            .to_str()
            .ok()
            .filter(|value| !value.is_empty())
    })
}

async fn authenticate_api_key(
    state: &AppState,
    raw_key: &str,
    attempt: &Attempt<'_>,
) -> Result<Option<CurrentUser>, ApiError> {
    Ok(api_key_identity(state, raw_key, attempt)
        .await?
        .map(|key| CurrentUser {
            user: key.user,
            source: AuthSource::ApiKey,
        }))
}

async fn api_key_identity(
    state: &AppState,
    raw_key: &str,
    attempt: &Attempt<'_>,
) -> Result<Option<komga_db::auth_repo::ApiKeyIdentity>, ApiError> {
    let key_hash = sha512_hex(raw_key);
    if let Some(key) = state.auth_repo.find_by_api_key_hash(&key_hash).await? {
        attempt
            .record(
                state,
                Credential::ApiKey {
                    user: &key.user,
                    id: &key.id,
                    comment: &key.comment,
                },
                None,
            )
            .await;
        // Bookkeeping must not turn a valid key away.
        if key.use_is_stale
            && let Err(error) = state.auth_repo.record_api_key_use(&key.id).await
        {
            tracing::warn!(%error, "could not record API key use");
        }
        return Ok(Some(key));
    }
    // Match Komga's audit fingerprint separately from the credential's SHA-512.
    let fingerprint = format!("{:032x}", xxhash_rust::xxh3::xxh3_128(raw_key.as_bytes()));
    attempt
        .record(
            state,
            Credential::RejectedApiKey {
                fingerprint: &fingerprint,
            },
            Some("Bad credentials"),
        )
        .await;

    Ok(None)
}

pub(crate) async fn kobo_identity(
    state: &AppState,
    raw_key: &str,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
) -> Result<komga_db::auth_repo::ApiKeyIdentity, ApiError> {
    let forbidden = || AppError::Forbidden("Kobo sync access required".into());
    if raw_key.is_empty()
        || !raw_key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(forbidden().into());
    }
    let ip = extract_client_ip(headers, peer, &state.config.auth.trusted_proxies).to_string();
    let attempt = Attempt { ip: &ip, headers };
    let key = api_key_identity(state, raw_key, &attempt)
        .await?
        .ok_or_else(forbidden)?;
    if !key.user.roles.contains(&Role::KoboSync) {
        return Err(forbidden().into());
    }
    Ok(key)
}

pub(crate) async fn koreader_user(state: &AppState, parts: &Parts) -> Result<AuthUser, ApiError> {
    let forbidden = || AppError::Forbidden("KOReader sync access required".into());
    let raw_key = parts
        .headers
        .get("x-auth-user")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(forbidden)?;
    let client_ip = extract_client_ip(
        &parts.headers,
        parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|peer| peer.0),
        &state.config.auth.trusted_proxies,
    )
    .to_string();
    let attempt = Attempt {
        ip: &client_ip,
        headers: &parts.headers,
    };
    let current = authenticate_api_key(state, raw_key, &attempt)
        .await?
        .ok_or_else(forbidden)?;
    if !current.user.roles.contains(&Role::KoreaderSync) {
        return Err(forbidden().into());
    }
    Ok(current.user)
}

impl<S> FromRequestParts<S> for CurrentUser
where
    AppState: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        if let Some(current) = parts.extensions.get::<CurrentUser>() {
            return Ok(current.clone());
        }
        let app_state = AppState::from_ref(state);
        let cookies = parts.extensions.get::<remember_me::Cookies>();
        let peer_addr = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0);
        let client_ip = extract_client_ip(
            &parts.headers,
            peer_addr,
            &app_state.config.auth.trusted_proxies,
        )
        .to_string();

        let attempt = Attempt {
            ip: &client_ip,
            headers: &parts.headers,
        };
        // 1. Check X-API-Key (does NOT create a session cookie; key stored as SHA-512 hex).
        if let Some(raw_key) = parts
            .headers
            .get(API_KEY_HEADER_NAME)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return authenticate_api_key(&app_state, raw_key, &attempt)
                .await?
                .ok_or_else(|| AppError::Unauthorized("Invalid API key".into()).into());
        }

        // 2. Reuse a valid session, provided it matches the Basic identity when present.
        let basic = parse_basic_header(&parts.headers);
        let basic_email = basic.as_ref().map(|(_, email, _)| email.as_str());
        if let Some(current) =
            authenticate_with_session(&app_state, &parts.headers, basic_email).await?
        {
            return Ok(current);
        }

        // 3. Check the Basic cache before attempting password authentication and lockout checks.
        if let Some((raw_header, email, password)) = basic {
            let login_options = LoginOptions::from_headers(&parts.headers, false);
            let cache_key = BasicAuthCache::key_for_header(raw_header);
            if !login_options.web_login
                && let Some(cached) = app_state.basic_cache.entry(&cache_key)
            {
                if let Some(rec) = app_state.auth_repo.find_by_id(&cached.user_id).await?
                    && !rec.user.disabled
                    && rec.user.auth_revision == cached.revision
                {
                    if let Some(cookies) = cookies {
                        cookies.issue(&app_state, &rec.user).await?;
                    }
                    return Ok(Self {
                        user: rec.user,
                        source: AuthSource::Basic {
                            maybe_new_session_cookie: None,
                        },
                    });
                }
                app_state.basic_cache.invalidate_user(&cached.user_id);
            }

            let user =
                authenticate_with_password(&app_state, &attempt, &email, &password, login_options)
                    .await?;
            // Issue a cookie after password authentication so the client can reuse the session.
            let cookie_val = issue_session_cookie(&app_state, &user).await?;
            if let Some(cookies) = cookies {
                cookies.issue(&app_state, &user).await?;
            }
            if !login_options.web_login {
                app_state.basic_cache.insert(cache_key, &user);
            }

            return Ok(Self {
                user,
                source: AuthSource::Basic {
                    maybe_new_session_cookie: Some(cookie_val),
                },
            });
        }

        if let Some(cookies) = cookies
            && let Some(current) = cookies.authenticate(&app_state, &attempt).await?
        {
            parts.extensions.insert(current.clone());
            return Ok(current);
        }

        Err(ApiError(AppError::Unauthorized(
            "Authentication required".to_string(),
        )))
    }
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserDto {
    pub id: String,
    pub email: String,
    pub roles: Vec<&'static str>,
    pub shared_all_libraries: bool,
    pub shared_libraries_ids: Vec<String>,
    pub labels_allow: Vec<String>,
    pub labels_exclude: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_restriction: Option<AgeRestrictionDto>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgeRestrictionDto {
    pub age: i64,
    pub restriction: &'static str,
}

impl From<&AuthUser> for UserDto {
    fn from(u: &AuthUser) -> Self {
        let age_restriction = u.age_restriction.map(|age| AgeRestrictionDto {
            age,
            restriction: match u.age_restriction_allow_only {
                Some(true) => "ALLOW_ONLY",
                _ => "EXCLUDE",
            },
        });
        Self {
            id: u.id.clone(),
            email: u.email.clone(),
            roles: u.roles.iter().map(Role::as_str).chain(["USER"]).collect(),
            shared_all_libraries: u.shared_all_libraries,
            shared_libraries_ids: u.shared_library_ids.clone(),
            labels_allow: u.labels_allow.clone(),
            labels_exclude: u.labels_exclude.clone(),
            age_restriction,
        }
    }
}

pub(crate) async fn login_captcha_handler(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let client_ip = extract_client_ip(
        &headers,
        peer.map(|Extension(ConnectInfo(addr))| addr),
        &state.config.auth.trusted_proxies,
    )
    .to_string();
    let issued = state.login_captcha.issue(&client_ip).await?;
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(issued),
    )
        .into_response())
}

pub(crate) async fn login_handler(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    remember: Option<Extension<remember_me::Cookies>>,
    Json(body): Json<LoginRequest>,
) -> Result<Response, ApiError> {
    let client_ip =
        extract_client_ip(&headers, Some(peer), &state.config.auth.trusted_proxies).to_string();
    let attempt = Attempt {
        ip: &client_ip,
        headers: &headers,
    };
    let options = LoginOptions::from_headers(&headers, true);
    let user =
        authenticate_with_password(&state, &attempt, &body.email, &body.password, options).await?;

    let cookie = issue_session_cookie(&state, &user).await?;
    if let Some(Extension(remember)) = remember {
        remember.issue(&state, &user).await?;
    }
    let mut resp = (StatusCode::OK, Json(UserDto::from(&user))).into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

pub(crate) async fn logout_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    remember: Option<Extension<remember_me::Cookies>>,
) -> Response {
    if let Some(token) = session_token(&headers) {
        let token_hash = sha256_hex(token);
        let _ = state.auth_repo.delete_session(&token_hash).await;
    }
    if let Some(Extension(remember)) = remember {
        remember.clear();
    }
    let mut resp = StatusCode::NO_CONTENT.into_response();
    let clear = build_clear_cookie_header(state.config.auth.cookie_secure);
    if let Ok(v) = HeaderValue::from_str(&clear) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

pub(crate) async fn logout_others_handler(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    remember: Option<Extension<remember_me::Cookies>>,
) -> Result<Response, ApiError> {
    let AuthSource::SessionCookie { token } = &current.source else {
        return Err(AppError::Forbidden("A browser session is required".into()).into());
    };
    let remembered = remember_me::verify(&state, &headers)
        .await?
        .filter(|login| login.user_id() == current.user.id);
    let salt = remember_me::generate_key();
    state
        .auth_repo
        .delete_other_sessions(&current.user.id, &sha256_hex(token), &salt)
        .await?;
    let mut resp = StatusCode::NO_CONTENT.into_response();
    // The new salt also invalidates this browser's cookie, so sign it again.
    if let Some(Extension(cookies)) = remember
        && let Some(login) = remembered
        && let Some(cookie) = cookies.resign(login, &salt)
    {
        resp.headers_mut().append(header::SET_COOKIE, cookie);
    }
    Ok(resp)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ApiKeyUseDto {
    id: String,
    last_used_at: Option<String>,
}

pub(crate) async fn api_key_use_handler(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Json<Vec<ApiKeyUseDto>>, ApiError> {
    let keys = state.auth_repo.list_api_key_use(&current.user.id).await?;
    Ok(Json(
        keys.into_iter()
            .map(|key| ApiKeyUseDto {
                id: key.id,
                last_used_at: key.last_used_at,
            })
            .collect(),
    ))
}

pub async fn me_handler(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Response, ApiError> {
    let mut resp = (StatusCode::OK, Json(UserDto::from(&current.user))).into_response();
    if let AuthSource::Basic {
        maybe_new_session_cookie,
    } = current.source
    {
        // The legacy web client uses /users/me to log in before dropping Basic auth.
        let cookie = match maybe_new_session_cookie {
            Some(cookie) => cookie,
            None => issue_session_cookie(&state, &current.user).await?,
        };
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().insert(header::SET_COOKIE, value);
        }
    }
    Ok(resp)
}

pub async fn set_cookie_handler(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Response, ApiError> {
    let cookie = issue_session_cookie(&state, &current.user).await?;
    let mut resp = StatusCode::NO_CONTENT.into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

async fn issue_session_cookie(state: &AppState, user: &AuthUser) -> Result<String, AppError> {
    let token = generate_session_token();
    let token_hash = sha256_hex(&token);
    let ttl = state.config.auth.session_ttl_secs;
    state
        .auth_repo
        .create_session_for_user(&token_hash, user, unix_now_secs() + ttl as i64)
        .await?;
    Ok(build_session_cookie_header(
        &token,
        ttl,
        state.config.auth.cookie_secure,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

pub async fn change_own_password_handler(
    State(state): State<AppState>,
    current: CurrentUser,
    Json(body): Json<ChangePasswordRequest>,
) -> Result<Response, ApiError> {
    if body.new_password.len() < 6 {
        return Err(ApiError(AppError::BadRequest(
            "newPassword must be at least 6 characters".to_string(),
        )));
    }
    let rec = state
        .auth_repo
        .find_by_id(&current.user.id)
        .await?
        .ok_or_else(|| ApiError(AppError::NotFound("user not found".into())))?;

    let ok = verify_password_async(body.current_password, rec.password_hash).await?;
    if !ok {
        return Err(ApiError(AppError::Unauthorized(
            "Current password is incorrect".to_string(),
        )));
    }

    replace_password(
        &state,
        &current.user.id,
        Some(rec.user.auth_revision),
        body.new_password,
    )
    .await?;

    let mut resp = StatusCode::NO_CONTENT.into_response();
    let clear = build_clear_cookie_header(state.config.auth.cookie_secure);
    if let Ok(v) = HeaderValue::from_str(&clear) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

pub(crate) async fn prepare_password(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || hash_password_argon2(&password))
        .await
        .map_err(|error| AppError::Internal(error.to_string()))?
}

pub(crate) async fn replace_password(
    state: &AppState,
    user_id: &str,
    revision: Option<i64>,
    password: String,
) -> Result<(), AppError> {
    let hash = prepare_password(password).await?;
    state
        .auth_repo
        .change_password(user_id, revision, &hash)
        .await?;
    state.basic_cache.invalidate_user(user_id);
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminUserDto {
    #[serde(flatten)]
    pub user: UserDto,
    pub disabled: bool,
}

impl From<&AuthUser> for AdminUserDto {
    fn from(u: &AuthUser) -> Self {
        Self {
            user: UserDto::from(u),
            disabled: u.disabled,
        }
    }
}

pub async fn list_admin_users_handler(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Json<Vec<AdminUserDto>>, ApiError> {
    current.require_admin()?;
    let users = state.auth_repo.list_users().await?;
    Ok(Json(users.iter().map(AdminUserDto::from).collect()))
}

#[derive(Debug, Deserialize)]
pub struct SetDisabledRequest {
    pub disabled: bool,
}

pub async fn set_user_disabled_handler(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(target_user_id): Path<String>,
    Json(body): Json<SetDisabledRequest>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    if current.user.id == target_user_id && body.disabled {
        return Err(ApiError(AppError::BadRequest(
            "Cannot disable currently authenticated admin".to_string(),
        )));
    }
    let affected = state
        .auth_repo
        .set_disabled(&target_user_id, body.disabled)
        .await?;
    if affected == 0 {
        return Err(ApiError(AppError::NotFound("user not found".into())));
    }
    // Immediately purge Basic cache regardless of enable/disable change.
    state.basic_cache.invalidate_user(&target_user_id);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct ChangeEmailRequest {
    pub email: String,
}

pub async fn change_user_email_handler(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(target_user_id): Path<String>,
    Json(body): Json<ChangeEmailRequest>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    if current.user.id == target_user_id {
        return Err(ApiError(AppError::BadRequest(
            "Cannot change the email of the currently authenticated admin".to_string(),
        )));
    }
    let email = body.email.trim();
    if !crate::compat::users::valid_email(email) {
        return Err(ApiError(AppError::BadRequest("Invalid email".to_string())));
    }
    let changed = state
        .auth_repo
        .change_email(&target_user_id, email, &remember_me::generate_key())
        .await?;
    if changed {
        state.basic_cache.invalidate_user(&target_user_id);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StartupSettingsDto {
    public_url: Option<String>,
    oauth2_account_creation: bool,
}

/// Values that only the startup configuration can change.
pub(crate) async fn startup_settings_handler(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Json<StartupSettingsDto>, ApiError> {
    current.require_admin()?;
    let config = &state.config.oauth2;
    Ok(Json(StartupSettingsDto {
        public_url: config.public_url.clone(),
        oauth2_account_creation: config.oauth2_account_creation,
    }))
}

pub async fn delete_user_handler(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(target_user_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    if current.user.id == target_user_id {
        return Err(ApiError(AppError::BadRequest(
            "Cannot delete currently authenticated admin".to_string(),
        )));
    }
    let affected = state.auth_repo.delete_user(&target_user_id).await?;
    if affected == 0 {
        return Err(ApiError(AppError::NotFound("user not found".into())));
    }
    state.basic_cache.invalidate_user(&target_user_id);
    crate::m9_themes::store::delete_user_background_best_effort(
        &state.config.storage.data_dir,
        &target_user_id,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarding_requires_a_valid_chain_from_a_trusted_peer() {
        let trusted = ["192.0.2.0/24".parse().unwrap()];
        let peer = "[::ffff:192.0.2.1]:43210".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-real-ip", HeaderValue::from_static("198.51.100.2"));

        for xff in [
            None,
            Some("192.0.2.2"),
            Some("198.51.100.2, invalid, 192.0.2.2"),
        ] {
            if let Some(value) = xff {
                headers.insert("x-forwarded-for", HeaderValue::from_static(value));
            }
            assert_eq!(
                extract_client_ip(&headers, Some(peer), &trusted),
                IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1))
            );
        }
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("::ffff:198.51.100.2"),
        );
        assert_eq!(
            extract_client_ip(&headers, Some(peer), &trusted),
            IpAddr::V4(Ipv4Addr::new(198, 51, 100, 2))
        );
    }

    #[test]
    fn bucket_cleanup_removes_expired_failures_and_locks() {
        let start = Instant::now();
        let window = Duration::from_secs(10);
        let mut buckets = FailureBuckets::default();
        for (ip, threshold, lockout) in [
            ("192.0.2.1", 2, 300),
            ("192.0.2.2", 1, 30),
            ("192.0.2.3", 1, 300),
        ] {
            let mut bucket = FailureBucket::default();
            bucket.record_failure(start, window, threshold, Duration::from_secs(lockout));
            buckets
                .entries
                .insert(FailureKey::Ip(ip.to_owned()), bucket);
        }

        buckets.purge_if_due(start, window);
        assert_eq!(buckets.entries.len(), 3);
        buckets.purge_if_due(start + BUCKET_CLEANUP_INTERVAL, window);
        assert_eq!(buckets.entries.len(), 1);
        assert!(
            buckets
                .entries
                .contains_key(&FailureKey::Ip("192.0.2.3".to_owned()))
        );
    }

    #[test]
    fn rate_limit_caps_buckets_and_evicts_oldest() {
        let limiter = RateLimiter::new(300, 1, 900);
        for n in 0..=5000 {
            let ip = Ipv4Addr::new(198, 18, (n / 256) as u8, (n % 256) as u8);
            limiter.record_failure(&ip.to_string(), "reader@example.test");
        }
        assert_eq!(limiter.buckets.read().unwrap().entries.len(), 10_000);
        assert!(
            limiter
                .check_locked("198.18.0.0", "reader@example.test")
                .is_ok()
        );
        assert!(
            limiter
                .check_locked("198.18.19.136", "reader@example.test")
                .is_err()
        );
    }
}
