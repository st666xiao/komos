use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use hashlink::{LinkedHashMap, linked_hash_map::Entry};
use komga_core::AppError;
use komga_core::config::AuthConfig;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::hash::RandomState;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use subtle::{Choice, ConstantTimeEq};
use tokio::sync::{Notify, Semaphore};

use super::{RateLimiter, password_rate_limited, rate_key};

const CAPTCHA_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CAPTCHA_LEN: usize = 4;
const IMAGE_WIDTH: usize = 312;
const IMAGE_HEIGHT: usize = 108;
const MAX_TRACKED_BUCKETS: usize = 10_000;
const QUOTA_WINDOW: Duration = Duration::from_secs(60);
const STALE_EXPIRED_GRACE: Duration = Duration::from_secs(600);
const RENDER_WAIT: Duration = Duration::from_secs(2);
// Two render workers and up to eight requests waiting for a worker.
static RENDER_SLOTS: Semaphore = Semaphore::const_new(10);
static RENDER_WORKERS: Semaphore = Semaphore::const_new(2);

const PAPER_BG: [u8; 3] = [0xf4, 0xee, 0xdf];
const INK_COLOR: [u8; 3] = [0x1c, 0x1c, 0x1c];
const HANKO_COLOR: [u8; 3] = [0xb9, 0x2b, 0x20];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedCaptcha {
    pub id: String,
    pub image: String,
    pub expires_in_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptchaVerifyOutcome {
    Valid,
    Invalid,
    Expired,
}

#[derive(Debug)]
struct CaptchaChallenge {
    source: String,
    answer: [u8; CAPTCHA_LEN],
    expires_at: Instant,
}

#[derive(Debug, Default)]
struct HardLockBucket {
    failures: Vec<Instant>,
    locked_until: Option<Instant>,
}

impl HardLockBucket {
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
        if let Some(retry) = self.retry_after(now) {
            return Some(retry);
        }
        self.locked_until = None;
        self.failures.retain(|&t| now.duration_since(t) <= window);
        self.failures.push(now);
        if self.failures.len() >= threshold as usize {
            self.failures.clear();
            self.locked_until = Some(now + lockout);
            return Some(lockout.as_secs().max(1));
        }
        None
    }
}

type FailureHistory<K, T> = LinkedHashMap<K, Vec<(Instant, T)>, RandomState>;

#[derive(Debug, Default)]
struct CaptchaStore {
    challenges: LinkedHashMap<String, CaptchaChallenge, RandomState>,
    quotas: LinkedHashMap<String, Vec<Instant>, RandomState>,
    ip_failures: FailureHistory<String, [u8; 32]>,
    account_failures: FailureHistory<[u8; 32], ()>,
    hard_locks: LinkedHashMap<String, HardLockBucket, RandomState>,
    pending: Vec<Arc<PasswordAttemptKey>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PasswordMode {
    Basic,
    Web,
    Captcha,
}

impl PasswordMode {
    fn uses_hard_budget(self) -> bool {
        // Unsolved web logins have their own lower captcha trigger.
        self != Self::Web
    }
}

#[derive(Debug)]
struct PasswordAttemptKey {
    source: String,
    account: [u8; 32],
    mode: PasswordMode,
}

pub(super) struct PasswordAttempt {
    service: Arc<LoginCaptchaService>,
    key: Option<Arc<PasswordAttemptKey>>,
}

impl PasswordAttempt {
    pub(super) fn complete(
        mut self,
        legacy: &RateLimiter,
        client_ip: &str,
        account_lower: &str,
        valid: bool,
    ) -> Result<(), AppError> {
        let key = self.key.take().expect("reserved password attempt");
        let mut store = self.service.store.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = if valid {
            legacy.record_success(client_ip, account_lower);
            store.account_failures.remove(&key.account);
            if let Some(failures) = store.ip_failures.get_mut(&key.source) {
                failures.retain(|(_, account)| *account != key.account);
                if failures.is_empty() {
                    store.ip_failures.remove(&key.source);
                }
            }
            Ok(())
        } else {
            Err(self
                .service
                .record_failure(&mut store, &key, legacy, client_ip, account_lower))
        };
        store.pending.retain(|pending| !Arc::ptr_eq(pending, &key));
        drop(store);
        self.service.attempt_finished.notify_waiters();
        outcome
    }
}

impl Drop for PasswordAttempt {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            let mut store = self.service.store.lock().unwrap_or_else(|e| e.into_inner());
            store.pending.retain(|pending| !Arc::ptr_eq(pending, &key));
            drop(store);
            self.service.attempt_finished.notify_waiters();
        }
    }
}

pub struct LoginCaptchaService {
    window: Duration,
    trigger_failures: u32,
    max_failures: u32,
    lockout: Duration,
    ttl: Duration,
    max_challenges: usize,
    max_unused_per_ip: usize,
    max_requests_per_minute: u32,
    rng: SystemRandom,
    store: Mutex<CaptchaStore>,
    attempt_finished: Notify,
}

impl std::fmt::Debug for LoginCaptchaService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginCaptchaService")
            .field("window", &self.window)
            .field("trigger_failures", &self.trigger_failures)
            .field("max_failures", &self.max_failures)
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

impl LoginCaptchaService {
    pub fn from_auth_config(cfg: &AuthConfig) -> Self {
        Self {
            window: Duration::from_secs(cfg.captcha_window_secs.max(1)),
            trigger_failures: cfg.captcha_trigger_failures.max(1),
            max_failures: cfg.captcha_max_failures.max(1),
            lockout: Duration::from_secs(cfg.rate_limit_lockout_secs.max(1)),
            ttl: Duration::from_secs(cfg.captcha_ttl_secs.max(1)),
            max_challenges: cfg.captcha_max_challenges.max(1),
            max_unused_per_ip: cfg.captcha_max_unused_per_ip.max(1),
            max_requests_per_minute: cfg.captcha_max_requests_per_minute.max(1),
            rng: SystemRandom::new(),
            store: Mutex::new(CaptchaStore::default()),
            attempt_finished: Notify::new(),
        }
    }

    pub(super) async fn issue(&self, client_ip: &str) -> Result<IssuedCaptcha, AppError> {
        let source = rate_key(client_ip);
        let slot = RENDER_SLOTS
            .try_acquire()
            .map_err(|_| issue_rate_limited(1))?;
        self.record_captcha_quota_hit(client_ip)
            .map_err(issue_rate_limited)?;
        let worker = tokio::time::timeout(RENDER_WAIT, RENDER_WORKERS.acquire())
            .await
            .map_err(|_| issue_rate_limited(1))?
            .expect("semaphore stays open");
        let answer = self.random_code();
        let id = self.random_id();
        let image = tokio::task::spawn_blocking(move || {
            let (_slot, _worker) = (slot, worker);
            let png = render_captcha_png(&answer, &SystemRandom::new());
            format!("data:image/png;base64,{}", B64_STANDARD.encode(&png))
        })
        .await
        .map_err(|e| AppError::Internal(format!("captcha render join failed: {e}")))?;

        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();

        // Drop long-expired entries while keeping recently expired ones for accurate error hints.
        guard
            .challenges
            .retain(|_, c| now < c.expires_at + STALE_EXPIRED_GRACE);

        // Enforce per-IP active unused challenge cap by evicting the oldest active one for this IP.
        let active_for_ip = guard
            .challenges
            .iter()
            .filter(|(_, c)| c.source == source && c.expires_at > now)
            .count();
        if active_for_ip >= self.max_unused_per_ip {
            let mut to_remove = active_for_ip - self.max_unused_per_ip + 1;
            let keys: Vec<String> = guard
                .challenges
                .iter()
                .filter(|(_, c)| c.source == source && c.expires_at > now)
                .take(to_remove)
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                guard.challenges.remove(&k);
                to_remove -= 1;
                if to_remove == 0 {
                    break;
                }
            }
        }

        // Enforce global memory cap, evicting expired challenges before active ones.
        while guard.challenges.len() >= self.max_challenges {
            if let Some(expired_key) = guard
                .challenges
                .iter()
                .find(|(_, c)| c.expires_at <= now)
                .map(|(k, _)| k.clone())
            {
                guard.challenges.remove(&expired_key);
            } else {
                guard.challenges.pop_front();
            }
        }

        guard.challenges.insert(
            id.clone(),
            CaptchaChallenge {
                source,
                answer,
                expires_at: now + self.ttl,
            },
        );

        Ok(IssuedCaptcha {
            id,
            image,
            expires_in_secs: self.ttl.as_secs(),
        })
    }

    pub(super) fn verify(&self, client_ip: &str, raw_header: &str) -> CaptchaVerifyOutcome {
        let Some((id, code)) = raw_header.split_once(':') else {
            return CaptchaVerifyOutcome::Invalid;
        };
        if id.is_empty() {
            return CaptchaVerifyOutcome::Invalid;
        }

        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let Some(existing) = guard.challenges.get(id) else {
            return CaptchaVerifyOutcome::Invalid;
        };
        if existing.source != rate_key(client_ip) {
            // A challenge is only consumed by a request from its own source bucket.
            return CaptchaVerifyOutcome::Invalid;
        }
        let challenge = guard.challenges.remove(id).expect("checked above");
        drop(guard);

        let now = Instant::now();
        if now >= challenge.expires_at {
            return CaptchaVerifyOutcome::Expired;
        }

        if constant_time_code_eq(code.trim(), &challenge.answer) {
            CaptchaVerifyOutcome::Valid
        } else {
            CaptchaVerifyOutcome::Invalid
        }
    }

    pub(super) fn record_captcha_quota_hit(&self, client_ip: &str) -> Result<(), u64> {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        record_quota_hit_locked(
            &mut guard.quotas,
            &rate_key(client_ip),
            Instant::now(),
            self.max_requests_per_minute,
        )
    }

    pub(super) fn check_hard_locked(&self, client_ip: &str) -> Result<(), u64> {
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if let Some(retry) = guard
            .hard_locks
            .get(&rate_key(client_ip))
            .and_then(|bucket| bucket.retry_after(now))
        {
            return Err(retry);
        }
        Ok(())
    }

    pub(super) async fn reserve_password(
        self: &Arc<Self>,
        legacy: &RateLimiter,
        client_ip: &str,
        account_lower: &str,
        mode: PasswordMode,
    ) -> Result<PasswordAttempt, AppError> {
        let key = Arc::new(PasswordAttemptKey {
            source: rate_key(client_ip),
            account: account_digest(account_lower),
            mode,
        });
        loop {
            // Register before checking capacity so notify_waiters cannot be missed.
            let changed = self.attempt_finished.notified();
            {
                let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
                if self.has_password_capacity(&store, &key, legacy, client_ip, account_lower)? {
                    store.pending.push(Arc::clone(&key));
                    return Ok(PasswordAttempt {
                        service: Arc::clone(self),
                        key: Some(key),
                    });
                }
            }
            // A pending check might succeed. Wait for the result before challenging or locking.
            changed.await;
        }
    }

    fn has_password_capacity(
        &self,
        store: &CaptchaStore,
        key: &PasswordAttemptKey,
        legacy: &RateLimiter,
        client_ip: &str,
        account_lower: &str,
    ) -> Result<bool, AppError> {
        let now = Instant::now();
        let mut hard_count = 0;
        if let Some(bucket) = store.hard_locks.get(&key.source) {
            if let Some(retry) = bucket.retry_after(now) {
                return Err(password_rate_limited(retry));
            }
            hard_count = bucket
                .failures
                .iter()
                .filter(|&&t| now.duration_since(t) <= self.window)
                .count();
        }
        let pending_hard = store
            .pending
            .iter()
            .filter(|p| p.source == key.source && p.mode.uses_hard_budget())
            .count();
        let hard_available = hard_count + pending_hard < self.max_failures as usize;
        match key.mode {
            PasswordMode::Captcha => Ok(hard_available),
            PasswordMode::Basic => {
                let pending_source = store
                    .pending
                    .iter()
                    .filter(|p| p.source == key.source && p.mode == PasswordMode::Basic);
                let pending_account = pending_source.clone().filter(|p| p.account == key.account);
                let full = legacy
                    .at_capacity(
                        client_ip,
                        account_lower,
                        pending_account.count(),
                        pending_source.count(),
                    )
                    .map_err(password_rate_limited)?;
                Ok(hard_available && !full)
            }
            PasswordMode::Web => {
                let (source_count, account_count) = self.trigger_counts(store, key, now);
                let threshold = self.trigger_failures as usize;
                if source_count >= threshold
                    || account_count >= threshold
                    || legacy.check_locked(client_ip, account_lower).is_err()
                {
                    return Err(AppError::CaptchaChallenge {
                        message: "Captcha required".to_string(),
                        captcha_error: Some("required"),
                    });
                }
                let pending_source = store
                    .pending
                    .iter()
                    .filter(|p| p.source == key.source)
                    .count();
                let pending_account = store
                    .pending
                    .iter()
                    .filter(|p| p.account == key.account)
                    .count();
                Ok(hard_available
                    && source_count + pending_source < threshold
                    && account_count + pending_account < threshold)
            }
        }
    }

    fn trigger_counts(
        &self,
        store: &CaptchaStore,
        key: &PasswordAttemptKey,
        now: Instant,
    ) -> (usize, usize) {
        (
            store
                .ip_failures
                .get(&key.source)
                .map_or(0, |v| active_count(v, now, self.window)),
            store
                .account_failures
                .get(&key.account)
                .map_or(0, |v| active_count(v, now, self.window)),
        )
    }

    fn record_failure(
        &self,
        store: &mut CaptchaStore,
        key: &PasswordAttemptKey,
        legacy: &RateLimiter,
        client_ip: &str,
        account_lower: &str,
    ) -> AppError {
        let now = Instant::now();
        push_window_event(
            &mut store.ip_failures,
            key.source.clone(),
            now,
            self.window,
            key.account,
        );
        push_window_event(
            &mut store.account_failures,
            key.account,
            now,
            self.window,
            (),
        );

        let mut lockout = None;
        if key.mode == PasswordMode::Basic {
            lockout = legacy.record_failure(client_ip, account_lower);
        }
        if key.mode.uses_hard_budget() {
            store
                .hard_locks
                .retain(|_, bucket| bucket.is_active(now, self.window));
            let bucket = match store.hard_locks.entry(key.source.clone()) {
                Entry::Occupied(mut entry) => {
                    entry.to_back();
                    entry.into_mut()
                }
                Entry::Vacant(entry) => entry.insert(HardLockBucket::default()),
            };
            lockout = lockout.max(bucket.record_failure(
                now,
                self.window,
                self.max_failures,
                self.lockout,
            ));
            while store.hard_locks.len() > MAX_TRACKED_BUCKETS {
                store.hard_locks.pop_front();
            }
        }
        if let Some(retry) = lockout {
            return password_rate_limited(retry);
        }

        if key.mode == PasswordMode::Captcha
            || (key.mode == PasswordMode::Web && {
                let (source_count, account_count) = self.trigger_counts(store, key, now);
                let threshold = self.trigger_failures as usize;
                source_count >= threshold || account_count >= threshold
            })
        {
            AppError::CaptchaChallenge {
                message: "Invalid credentials".to_string(),
                captcha_error: None,
            }
        } else {
            AppError::Unauthorized("Invalid credentials".to_string())
        }
    }

    pub fn peek_answer_for_test(&self, id: &str) -> Option<String> {
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .challenges
            .get(id)
            .map(|c| String::from_utf8_lossy(&c.answer).into_owned())
    }

    pub fn expire_for_test(&self, id: &str) -> bool {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = guard.challenges.get_mut(id) {
            c.expires_at = Instant::now() - Duration::from_secs(1);
            true
        } else {
            false
        }
    }

    pub fn challenge_count_for_test(&self) -> usize {
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.challenges.len()
    }

    fn random_code(&self) -> [u8; CAPTCHA_LEN] {
        let mut out = [0u8; CAPTCHA_LEN];
        let limit = (256 / CAPTCHA_ALPHABET.len()) * CAPTCHA_ALPHABET.len();
        for slot in &mut out {
            loop {
                let b = random_byte(&self.rng);
                if (b as usize) < limit {
                    *slot = CAPTCHA_ALPHABET[(b as usize) % CAPTCHA_ALPHABET.len()];
                    break;
                }
            }
        }
        out
    }

    fn random_id(&self) -> String {
        let mut buf = [0u8; 16];
        let _ = self.rng.fill(&mut buf);
        hex::encode(buf)
    }
}

fn random_byte(rng: &SystemRandom) -> u8 {
    let mut b = [0u8; 1];
    let _ = rng.fill(&mut b);
    b[0]
}

fn random_f32(rng: &SystemRandom, min: f32, max: f32) -> f32 {
    let mut bytes = [0u8; 4];
    let _ = rng.fill(&mut bytes);
    let unit = (u32::from_le_bytes(bytes) as f64) / (u32::MAX as f64);
    min + (max - min) * (unit as f32)
}

fn account_digest(account_lower: &str) -> [u8; 32] {
    Sha256::digest(account_lower.as_bytes()).into()
}

fn issue_rate_limited(retry_after_secs: u64) -> AppError {
    AppError::RateLimited {
        retry_after_secs,
        captcha_required: true,
        captcha_error: Some("rate_limited"),
    }
}

fn active_count<T>(events: &[(Instant, T)], now: Instant, window: Duration) -> usize {
    events
        .iter()
        .filter(|(at, _)| now.duration_since(*at) <= window)
        .count()
}

fn push_window_event<K: Eq + std::hash::Hash, T>(
    map: &mut FailureHistory<K, T>,
    key: K,
    now: Instant,
    window: Duration,
    payload: T,
) {
    let list = match map.entry(key) {
        Entry::Occupied(mut entry) => {
            entry.to_back();
            entry.into_mut()
        }
        Entry::Vacant(entry) => entry.insert(Vec::new()),
    };
    list.retain(|(at, _)| now.duration_since(*at) <= window);
    list.push((now, payload));
    while map.len() > MAX_TRACKED_BUCKETS {
        map.pop_front();
    }
}

fn record_quota_hit_locked(
    quotas: &mut LinkedHashMap<String, Vec<Instant>, RandomState>,
    client_ip: &str,
    now: Instant,
    limit: u32,
) -> Result<(), u64> {
    let list = match quotas.entry(client_ip.to_owned()) {
        Entry::Occupied(mut entry) => {
            entry.to_back();
            entry.into_mut()
        }
        Entry::Vacant(entry) => entry.insert(Vec::new()),
    };
    list.retain(|&t| now.duration_since(t) < QUOTA_WINDOW);
    if list.len() >= limit as usize {
        let oldest = list[0];
        let elapsed = now.duration_since(oldest);
        let retry = QUOTA_WINDOW.saturating_sub(elapsed).as_secs().max(1);
        return Err(retry);
    }
    list.push(now);
    while quotas.len() > MAX_TRACKED_BUCKETS {
        quotas.pop_front();
    }
    Ok(())
}

fn constant_time_code_eq(submitted: &str, expected: &[u8; CAPTCHA_LEN]) -> bool {
    let upper = submitted.trim().to_ascii_uppercase();
    let bytes = upper.as_bytes();
    let mut padded = [0u8; CAPTCHA_LEN];
    let len_ok = Choice::from(u8::from(bytes.len() == CAPTCHA_LEN));
    for (dst, src) in padded.iter_mut().zip(bytes.iter()) {
        *dst = *src;
    }
    bool::from(padded.ct_eq(expected) & len_ok)
}

// ---------------------------------------------------------------------------
// Pure-Rust PNG Captcha Renderer (312x108, vector strokes + distortion + lines)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Pt {
    x: f32,
    y: f32,
}

const fn pt(x: f32, y: f32) -> Pt {
    Pt { x, y }
}

enum Stroke {
    Line(Pt, Pt),
    Quad(Pt, Pt, Pt),
}

const fn line(x0: f32, y0: f32, x1: f32, y1: f32) -> Stroke {
    Stroke::Line(pt(x0, y0), pt(x1, y1))
}

const fn quad(x0: f32, y0: f32, cx: f32, cy: f32, x1: f32, y1: f32) -> Stroke {
    Stroke::Quad(pt(x0, y0), pt(cx, cy), pt(x1, y1))
}

fn glyph_strokes(ch: u8) -> &'static [Stroke] {
    match ch {
        b'A' => {
            const {
                &[
                    line(0.10, 1.00, 0.50, 0.00),
                    line(0.50, 0.00, 0.90, 1.00),
                    line(0.24, 0.66, 0.76, 0.66),
                ]
            }
        }
        b'B' => {
            const {
                &[
                    line(0.16, 0.00, 0.16, 1.00),
                    line(0.16, 0.00, 0.64, 0.00),
                    quad(0.64, 0.00, 0.94, 0.24, 0.64, 0.48),
                    line(0.64, 0.48, 0.16, 0.48),
                    line(0.16, 0.48, 0.68, 0.48),
                    quad(0.68, 0.48, 0.98, 0.74, 0.68, 1.00),
                    line(0.68, 1.00, 0.16, 1.00),
                ]
            }
        }
        b'C' => {
            const {
                &[
                    quad(0.88, 0.18, 0.52, -0.06, 0.20, 0.20),
                    quad(0.20, 0.20, 0.04, 0.50, 0.20, 0.80),
                    quad(0.20, 0.80, 0.52, 1.06, 0.88, 0.82),
                ]
            }
        }
        b'D' => {
            const {
                &[
                    line(0.16, 0.00, 0.16, 1.00),
                    line(0.16, 0.00, 0.52, 0.00),
                    quad(0.52, 0.00, 0.96, 0.16, 0.92, 0.50),
                    quad(0.92, 0.50, 0.96, 0.84, 0.52, 1.00),
                    line(0.52, 1.00, 0.16, 1.00),
                ]
            }
        }
        b'E' => {
            const {
                &[
                    line(0.18, 0.00, 0.18, 1.00),
                    line(0.18, 0.00, 0.86, 0.00),
                    line(0.18, 0.48, 0.74, 0.48),
                    line(0.18, 1.00, 0.86, 1.00),
                ]
            }
        }
        b'F' => {
            const {
                &[
                    line(0.18, 0.00, 0.18, 1.00),
                    line(0.18, 0.00, 0.86, 0.00),
                    line(0.18, 0.48, 0.74, 0.48),
                ]
            }
        }
        b'G' => {
            const {
                &[
                    quad(0.88, 0.18, 0.52, -0.06, 0.20, 0.20),
                    quad(0.20, 0.20, 0.04, 0.52, 0.22, 0.84),
                    quad(0.22, 0.84, 0.56, 1.06, 0.88, 0.86),
                    line(0.88, 0.86, 0.88, 0.54),
                    line(0.88, 0.54, 0.54, 0.54),
                ]
            }
        }
        b'H' => {
            const {
                &[
                    line(0.16, 0.00, 0.16, 1.00),
                    line(0.84, 0.00, 0.84, 1.00),
                    line(0.16, 0.48, 0.84, 0.48),
                ]
            }
        }
        b'J' => {
            const {
                &[
                    line(0.30, 0.00, 0.88, 0.00),
                    line(0.72, 0.00, 0.72, 0.72),
                    quad(0.72, 0.72, 0.64, 1.04, 0.34, 0.98),
                    quad(0.34, 0.98, 0.14, 0.92, 0.14, 0.74),
                ]
            }
        }
        b'K' => {
            const {
                &[
                    line(0.16, 0.00, 0.16, 1.00),
                    line(0.86, 0.00, 0.18, 0.54),
                    line(0.36, 0.40, 0.88, 1.00),
                ]
            }
        }
        b'M' => {
            const {
                &[
                    line(0.10, 1.00, 0.14, 0.00),
                    line(0.14, 0.00, 0.50, 0.62),
                    line(0.50, 0.62, 0.86, 0.00),
                    line(0.86, 0.00, 0.90, 1.00),
                ]
            }
        }
        b'N' => {
            const {
                &[
                    line(0.16, 1.00, 0.16, 0.00),
                    line(0.16, 0.00, 0.84, 1.00),
                    line(0.84, 1.00, 0.84, 0.00),
                ]
            }
        }
        b'P' => {
            const {
                &[
                    line(0.18, 0.00, 0.18, 1.00),
                    line(0.18, 0.00, 0.64, 0.00),
                    quad(0.64, 0.00, 0.94, 0.26, 0.64, 0.52),
                    line(0.64, 0.52, 0.18, 0.52),
                ]
            }
        }
        b'Q' => {
            const {
                &[
                    quad(0.50, 0.00, 0.10, 0.02, 0.12, 0.50),
                    quad(0.12, 0.50, 0.10, 0.98, 0.50, 0.98),
                    quad(0.50, 0.98, 0.90, 0.98, 0.88, 0.50),
                    quad(0.88, 0.50, 0.90, 0.02, 0.50, 0.00),
                    line(0.56, 0.68, 0.94, 1.06),
                ]
            }
        }
        b'R' => {
            const {
                &[
                    line(0.18, 0.00, 0.18, 1.00),
                    line(0.18, 0.00, 0.64, 0.00),
                    quad(0.64, 0.00, 0.94, 0.25, 0.64, 0.50),
                    line(0.64, 0.50, 0.18, 0.50),
                    line(0.52, 0.50, 0.88, 1.00),
                ]
            }
        }
        b'S' => {
            const {
                &[
                    quad(0.84, 0.16, 0.52, -0.06, 0.20, 0.14),
                    quad(0.20, 0.14, 0.08, 0.36, 0.50, 0.48),
                    quad(0.50, 0.48, 0.92, 0.60, 0.82, 0.84),
                    quad(0.82, 0.84, 0.50, 1.06, 0.14, 0.84),
                ]
            }
        }
        b'T' => const { &[line(0.08, 0.00, 0.92, 0.00), line(0.50, 0.00, 0.50, 1.00)] },
        b'U' => {
            const {
                &[
                    line(0.16, 0.00, 0.16, 0.66),
                    quad(0.16, 0.66, 0.22, 1.02, 0.50, 1.00),
                    quad(0.50, 1.00, 0.78, 1.02, 0.84, 0.66),
                    line(0.84, 0.66, 0.84, 0.00),
                ]
            }
        }
        b'V' => const { &[line(0.10, 0.00, 0.50, 1.00), line(0.50, 1.00, 0.90, 0.00)] },
        b'W' => {
            const {
                &[
                    line(0.06, 0.00, 0.28, 1.00),
                    line(0.28, 1.00, 0.50, 0.36),
                    line(0.50, 0.36, 0.72, 1.00),
                    line(0.72, 1.00, 0.94, 0.00),
                ]
            }
        }
        b'X' => const { &[line(0.14, 0.00, 0.86, 1.00), line(0.86, 0.00, 0.14, 1.00)] },
        b'Y' => {
            const {
                &[
                    line(0.12, 0.00, 0.50, 0.48),
                    line(0.88, 0.00, 0.50, 0.48),
                    line(0.50, 0.48, 0.50, 1.00),
                ]
            }
        }
        b'Z' => {
            const {
                &[
                    line(0.14, 0.00, 0.86, 0.00),
                    line(0.86, 0.00, 0.14, 1.00),
                    line(0.14, 1.00, 0.86, 1.00),
                ]
            }
        }
        b'2' => {
            const {
                &[
                    quad(0.16, 0.24, 0.48, -0.06, 0.82, 0.16),
                    quad(0.82, 0.16, 0.92, 0.38, 0.62, 0.60),
                    line(0.62, 0.60, 0.14, 1.00),
                    line(0.14, 1.00, 0.88, 1.00),
                ]
            }
        }
        b'3' => {
            const {
                &[
                    quad(0.18, 0.16, 0.52, -0.06, 0.82, 0.16),
                    quad(0.82, 0.16, 0.88, 0.42, 0.46, 0.48),
                    quad(0.46, 0.48, 0.90, 0.54, 0.84, 0.84),
                    quad(0.84, 0.84, 0.52, 1.06, 0.16, 0.84),
                ]
            }
        }
        b'4' => {
            const {
                &[
                    line(0.72, 1.00, 0.72, 0.00),
                    line(0.72, 0.00, 0.12, 0.68),
                    line(0.12, 0.68, 0.92, 0.68),
                ]
            }
        }
        b'5' => {
            const {
                &[
                    line(0.82, 0.00, 0.22, 0.00),
                    line(0.22, 0.00, 0.18, 0.44),
                    quad(0.18, 0.44, 0.58, 0.34, 0.84, 0.56),
                    quad(0.84, 0.56, 0.94, 0.84, 0.58, 1.00),
                    quad(0.58, 1.00, 0.28, 1.02, 0.16, 0.86),
                ]
            }
        }
        b'6' => {
            const {
                &[
                    quad(0.76, 0.06, 0.36, -0.04, 0.18, 0.36),
                    quad(0.18, 0.36, 0.10, 0.76, 0.32, 0.94),
                    quad(0.32, 0.94, 0.68, 1.06, 0.86, 0.76),
                    quad(0.86, 0.76, 0.88, 0.46, 0.52, 0.46),
                    quad(0.52, 0.46, 0.22, 0.46, 0.16, 0.64),
                ]
            }
        }
        b'7' => const { &[line(0.14, 0.00, 0.88, 0.00), line(0.88, 0.00, 0.38, 1.00)] },
        b'8' => {
            const {
                &[
                    quad(0.50, 0.00, 0.16, 0.02, 0.20, 0.24),
                    quad(0.20, 0.24, 0.22, 0.46, 0.50, 0.48),
                    quad(0.50, 0.48, 0.78, 0.46, 0.80, 0.24),
                    quad(0.80, 0.24, 0.84, 0.02, 0.50, 0.00),
                    quad(0.50, 0.48, 0.12, 0.54, 0.14, 0.78),
                    quad(0.14, 0.78, 0.18, 1.02, 0.50, 1.00),
                    quad(0.50, 1.00, 0.82, 1.02, 0.86, 0.78),
                    quad(0.86, 0.78, 0.88, 0.54, 0.50, 0.48),
                ]
            }
        }
        b'9' => {
            const {
                &[
                    quad(0.84, 0.32, 0.78, 0.00, 0.48, 0.00),
                    quad(0.48, 0.00, 0.14, 0.02, 0.16, 0.30),
                    quad(0.16, 0.30, 0.18, 0.58, 0.52, 0.56),
                    quad(0.52, 0.56, 0.78, 0.56, 0.84, 0.32),
                    quad(0.84, 0.32, 0.84, 0.80, 0.52, 0.98),
                    quad(0.52, 0.98, 0.30, 1.04, 0.20, 0.90),
                ]
            }
        }
        _ => &[],
    }
}

struct Canvas<'a> {
    buf: &'a mut [u8],
    w: usize,
    h: usize,
}

impl Canvas<'_> {
    fn blend(&mut self, x: i32, y: i32, color: [u8; 3], alpha: f32) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h || alpha <= 0.0 {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        let idx = (y as usize * self.w + x as usize) * 3;
        for c in 0..3 {
            let bg = self.buf[idx + c] as f32;
            let fg = color[c] as f32;
            self.buf[idx + c] = (bg * (1.0 - a) + fg * a).round().clamp(0.0, 255.0) as u8;
        }
    }

    fn draw_disc(&mut self, cx: f32, cy: f32, radius: f32, color: [u8; 3], alpha: f32) {
        let min_x = (cx - radius - 1.5).floor() as i32;
        let max_x = (cx + radius + 1.5).ceil() as i32;
        let min_y = (cy - radius - 1.5).floor() as i32;
        let max_y = (cy + radius + 1.5).ceil() as i32;
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let d = (dx * dx + dy * dy).sqrt();
                let cov = (radius + 0.6 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, color, cov * alpha);
                }
            }
        }
    }

    fn draw_capsule(&mut self, a: Pt, b: Pt, radius: f32, color: [u8; 3], alpha: f32) {
        let min_x = (a.x.min(b.x) - radius - 1.5).floor() as i32;
        let max_x = (a.x.max(b.x) + radius + 1.5).ceil() as i32;
        let min_y = (a.y.min(b.y) - radius - 1.5).floor() as i32;
        let max_y = (a.y.max(b.y) + radius + 1.5).ceil() as i32;
        let abx = b.x - a.x;
        let aby = b.y - a.y;
        let ab_len2 = abx * abx + aby * aby;

        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let px = x as f32;
                let py = y as f32;
                let t = if ab_len2 <= 1e-6 {
                    0.0
                } else {
                    (((px - a.x) * abx + (py - a.y) * aby) / ab_len2).clamp(0.0, 1.0)
                };
                let qx = a.x + abx * t;
                let qy = a.y + aby * t;
                let d = ((px - qx) * (px - qx) + (py - qy) * (py - qy)).sqrt();
                let cov = (radius + 0.6 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, color, cov * alpha);
                }
            }
        }
    }
}

fn render_captcha_rgb(code: &[u8; CAPTCHA_LEN], rng: &SystemRandom) -> Vec<u8> {
    let w = IMAGE_WIDTH;
    let h = IMAGE_HEIGHT;
    let mut bg_buf = Vec::with_capacity(w * h * 3);
    for _ in 0..(w * h) {
        bg_buf.extend_from_slice(&PAPER_BG);
    }

    // Subtle halftone background dots
    {
        let mut bg_canvas = Canvas {
            buf: &mut bg_buf,
            w,
            h,
        };
        let mut col = 0usize;
        let mut x = 4.0f32;
        while x < w as f32 {
            let mut y = if col % 2 == 1 { 5.5 } else { 1.5 };
            while y < h as f32 {
                let r = random_f32(rng, 0.9, 1.5);
                bg_canvas.draw_disc(x, y, r, INK_COLOR, 0.11);
                y += 10.0;
            }
            x += 10.0;
            col += 1;
        }
    }

    // Draw characters into separate layer so wave warp applies cleanly
    let mut glyph_buf = vec![0u8; w * h * 4]; // RGBA premultiplied-ish coverage per pixel
    let centers = [46.0f32, 118.0, 192.0, 264.0];
    for (i, &ch) in code.iter().enumerate() {
        let cx = centers[i] + random_f32(rng, -5.0, 5.0);
        let cy = 54.0 + random_f32(rng, -7.0, 7.0);
        let gw = random_f32(rng, 38.0, 44.0);
        let gh = random_f32(rng, 54.0, 62.0);
        let angle = random_f32(rng, -0.22, 0.22);
        let shear = random_f32(rng, -0.14, 0.14);
        let radius = random_f32(rng, 3.7, 4.3);
        let color = if i % 2 == 1 { INK_COLOR } else { HANKO_COLOR };
        let (sin_a, cos_a) = angle.sin_cos();

        let map_pt = |p: Pt| -> Pt {
            let lx = (p.x - 0.5) * gw;
            let ly = (p.y - 0.5) * gh;
            let sx = lx + shear * ly;
            let sy = ly;
            pt(cx + sx * cos_a - sy * sin_a, cy + sx * sin_a + sy * cos_a)
        };

        let mut layer = vec![0u8; w * h * 3];
        {
            let mut layer_canvas = Canvas {
                buf: &mut layer,
                w,
                h,
            };
            for stroke in glyph_strokes(ch) {
                match *stroke {
                    Stroke::Line(a, b) => {
                        layer_canvas.draw_capsule(
                            map_pt(a),
                            map_pt(b),
                            radius,
                            [255, 255, 255],
                            1.0,
                        );
                    }
                    Stroke::Quad(p0, p1, p2) => {
                        let steps = 14usize;
                        let mut prev = map_pt(p0);
                        for s in 1..=steps {
                            let t = s as f32 / steps as f32;
                            let u = 1.0 - t;
                            let q = pt(
                                u * u * p0.x + 2.0 * u * t * p1.x + t * t * p2.x,
                                u * u * p0.y + 2.0 * u * t * p1.y + t * t * p2.y,
                            );
                            let cur = map_pt(q);
                            layer_canvas.draw_capsule(prev, cur, radius, [255, 255, 255], 1.0);
                            prev = cur;
                        }
                    }
                }
            }
        }

        for py in 0..h {
            for px in 0..w {
                let cov = layer[(py * w + px) * 3];
                if cov > 0 {
                    let dst = (py * w + px) * 4;
                    let a = cov as f32 / 255.0;
                    let old_a = glyph_buf[dst + 3] as f32 / 255.0;
                    let out_a = (a + old_a * (1.0 - a)).clamp(0.0, 1.0);
                    if out_a > 0.0 {
                        for c in 0..3 {
                            let old_c = glyph_buf[dst + c] as f32;
                            let val = (color[c] as f32 * a + old_c * old_a * (1.0 - a)) / out_a;
                            glyph_buf[dst + c] = val.round().clamp(0.0, 255.0) as u8;
                        }
                        glyph_buf[dst + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
    }

    // Apply mild wave distortion to character layer and composite onto paper background
    let amp_x = random_f32(rng, 2.2, 3.4);
    let amp_y = random_f32(rng, 2.0, 3.2);
    let per_x = random_f32(rng, 44.0, 74.0);
    let per_y = random_f32(rng, 38.0, 62.0);
    let ph_x = random_f32(rng, 0.0, std::f32::consts::TAU);
    let ph_y = random_f32(rng, 0.0, std::f32::consts::TAU);

    for py in 0..h {
        for px in 0..w {
            let sx = px as f32 + amp_x * (py as f32 / per_y + ph_x).sin();
            let sy = py as f32 + amp_y * (px as f32 / per_x + ph_y).sin();
            let [r, g, b, a] = sample_rgba_bilinear(&glyph_buf, w, h, sx, sy);
            if a > 0.0 {
                let idx = (py * w + px) * 3;
                let alpha = a / 255.0;
                let src = [r, g, b];
                for c in 0..3 {
                    let bg = bg_buf[idx + c] as f32;
                    bg_buf[idx + c] = (bg * (1.0 - alpha) + src[c] * alpha)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    // Draw 3 thin interference cubic Bezier curves
    let mut bg_canvas = Canvas {
        buf: &mut bg_buf,
        w,
        h,
    };
    for i in 0..3 {
        let color = if i % 2 == 1 { INK_COLOR } else { HANKO_COLOR };
        let p0 = pt(0.0, random_f32(rng, 10.0, (h - 10) as f32));
        let p1 = pt(
            random_f32(rng, 70.0, 130.0),
            random_f32(rng, 6.0, (h - 6) as f32),
        );
        let p2 = pt(
            random_f32(rng, 180.0, 245.0),
            random_f32(rng, 6.0, (h - 6) as f32),
        );
        let p3 = pt(w as f32, random_f32(rng, 10.0, (h - 10) as f32));
        let steps = 28usize;
        let mut prev = p0;
        for s in 1..=steps {
            let t = s as f32 / steps as f32;
            let u = 1.0 - t;
            let cur = pt(
                u * u * u * p0.x
                    + 3.0 * u * u * t * p1.x
                    + 3.0 * u * t * t * p2.x
                    + t * t * t * p3.x,
                u * u * u * p0.y
                    + 3.0 * u * u * t * p1.y
                    + 3.0 * u * t * t * p2.y
                    + t * t * t * p3.y,
            );
            bg_canvas.draw_capsule(prev, cur, 1.05, color, 0.52);
            prev = cur;
        }
    }

    bg_buf
}

fn sample_rgba_bilinear(buf: &[u8], w: usize, h: usize, x: f32, y: f32) -> [f32; 4] {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let get = |px: i32, py: i32| -> [f32; 4] {
        if px < 0 || py < 0 || px as usize >= w || py as usize >= h {
            return [0.0; 4];
        }
        let idx = (py as usize * w + px as usize) * 4;
        [
            buf[idx] as f32,
            buf[idx + 1] as f32,
            buf[idx + 2] as f32,
            buf[idx + 3] as f32,
        ]
    };
    let c00 = get(x0, y0);
    let c10 = get(x0 + 1, y0);
    let c01 = get(x0, y0 + 1);
    let c11 = get(x0 + 1, y0 + 1);
    let mut out = [0.0f32; 4];
    for i in 0..4 {
        let top = c00[i] * (1.0 - fx) + c10[i] * fx;
        let bot = c01[i] * (1.0 - fx) + c11[i] * fx;
        out[i] = top * (1.0 - fy) + bot * fy;
    }
    out
}

fn render_captcha_png(code: &[u8; CAPTCHA_LEN], rng: &SystemRandom) -> Vec<u8> {
    let rgb = render_captcha_rgb(code, rng);
    encode_png_rgb(IMAGE_WIDTH as u32, IMAGE_HEIGHT as u32, &rgb)
}

fn encode_png_rgb(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgb.len() / 2 + 128);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // RGB
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace
    write_png_chunk(&mut out, b"IHDR", &ihdr);

    let stride = width as usize * 3;
    let mut raw = Vec::with_capacity(height as usize * (stride + 1));
    for row in 0..height as usize {
        raw.push(0); // filter type 0 (None)
        let start = row * stride;
        raw.extend_from_slice(&rgb[start..start + stride]);
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let _ = encoder.write_all(&raw);
    let compressed = encoder.finish().unwrap_or_default();
    write_png_chunk(&mut out, b"IDAT", &compressed);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let crc = crc32_ieee(tag, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32_ieee(tag: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in tag.iter().chain(data.iter()) {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_compare_is_case_insensitive_and_strict() {
        let expected = *b"A7K2";
        assert!(constant_time_code_eq("a7k2", &expected));
        assert!(constant_time_code_eq(" A7k2 ", &expected));
        assert!(!constant_time_code_eq("a7k3", &expected));
        assert!(!constant_time_code_eq("a7k", &expected));
        assert!(!constant_time_code_eq("a7k22", &expected));
        assert!(!constant_time_code_eq("", &expected));
    }

    #[test]
    #[ignore]
    fn write_20_captcha_samples_collage() {
        let Ok(out_path) = std::env::var("S3_COLLAGE_OUT") else {
            return;
        };
        let service = LoginCaptchaService::from_auth_config(&AuthConfig::default());
        let cols = 4usize;
        let rows = 5usize;
        let pad = 12usize;
        let cell_w = IMAGE_WIDTH;
        let cell_h = IMAGE_HEIGHT;
        let total_w = pad + cols * (cell_w + pad);
        let total_h = pad + rows * (cell_h + pad);
        let mut canvas = Vec::with_capacity(total_w * total_h * 3);
        let border_bg = [0xe7u8, 0xdf, 0xcc];
        for _ in 0..(total_w * total_h) {
            canvas.extend_from_slice(&border_bg);
        }

        for idx in 0..20 {
            let code = service.random_code();
            let rgb = render_captcha_rgb(&code, &service.rng);
            let col = idx % cols;
            let row = idx / cols;
            let ox = pad + col * (cell_w + pad);
            let oy = pad + row * (cell_h + pad);
            for y in 0..cell_h {
                for x in 0..cell_w {
                    let src = (y * cell_w + x) * 3;
                    let dst = ((oy + y) * total_w + (ox + x)) * 3;
                    canvas[dst..dst + 3].copy_from_slice(&rgb[src..src + 3]);
                }
            }
            println!(
                "sample {:02} (r{}, c{}): {}",
                idx + 1,
                row + 1,
                col + 1,
                String::from_utf8_lossy(&code)
            );
        }

        let png = encode_png_rgb(total_w as u32, total_h as u32, &canvas);
        if let Some(parent) = std::path::Path::new(&out_path).parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&out_path, png).unwrap();
    }
}
