use super::{
    AuthSource, CurrentUser, build_session_cookie_header, generate_session_token, parse_cookie,
    sha256_hex, unix_now_secs,
};
use crate::compat::authentication_activity::{Attempt, Credential};
use crate::{compat::db_error, error::ApiError, state::AppState};
use axum::extract::{ConnectInfo, MatchedPath, Request, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::Next;
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use komga_core::{AppError, AuthUser};
use komga_db::UserRecord;
use rand::distr::{Alphanumeric, SampleString};
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

const NAME: &str = "komga-remember-me";
const DEFAULT_DAYS: i64 = 365;
pub(crate) const MAX_DAYS: i64 = i32::MAX as i64 / 86_400;
const EPOCH: &str = "Thu, 01 Jan 1970 00:00:00 GMT";

#[derive(Clone)]
pub(crate) struct Cookies {
    requested: bool,
    secure: bool,
    pending: Arc<OnceLock<HeaderValue>>,
}

pub(super) struct Verified {
    record: UserRecord,
    expiry: i64,
    key: String,
}

impl Verified {
    pub(super) fn user_id(&self) -> &str {
        &self.record.user.id
    }
}

pub(crate) async fn layer(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let service = request
        .extensions()
        .get::<MatchedPath>()
        .is_some_and(|path| path.as_str() == crate::m8_plugins::SERVICE_ROUTE);
    let requested = !service
        && request.uri().query().is_some_and(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(name, _)| name == "remember-me")
                .is_some_and(|(_, value)| value.eq_ignore_ascii_case("true"))
        });
    let logout = matches!(
        request.uri().path(),
        "/api/logout" | "/api/rr/v1/auth/logout"
    );
    if !requested && !logout && parse_cookie(request.headers(), NAME).is_none() {
        return next.run(request).await;
    }
    let trusted = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|peer| {
            state
                .config
                .auth
                .trusted_proxies
                .iter()
                .any(|net| net.contains(&peer.0.ip()))
        });
    let secure = state.config.auth.cookie_secure
        || request.uri().scheme_str() == Some("https")
        || (trusted
            && request
                .headers()
                .get("x-forwarded-proto")
                .is_some_and(|v| v == "https"));
    let cookies = Cookies {
        requested,
        secure,
        pending: Arc::new(OnceLock::new()),
    };
    request.extensions_mut().insert(cookies.clone());
    let mut response = next.run(request).await;
    if !service
        && let Some(cookie) = cookies.pending.get()
        && !response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|existing| {
                let name =
                    |value: &HeaderValue| value.as_bytes().iter().position(|byte| *byte == b'=');
                name(cookie).is_some_and(|end| {
                    existing.as_bytes().get(..=end) == cookie.as_bytes().get(..=end)
                })
            })
    {
        response
            .headers_mut()
            .append(header::SET_COOKIE, cookie.clone());
    }
    response
}

impl Cookies {
    pub(super) async fn issue(&self, state: &AppState, user: &AuthUser) -> Result<(), ApiError> {
        if !self.requested || self.pending.get().is_some() {
            return Ok(());
        }
        let Some(record) = state
            .auth_repo
            .find_by_id(&user.id)
            .await?
            .filter(|record| {
                !record.user.disabled && record.user.auth_revision == user.auth_revision
            })
        else {
            return Ok(());
        };
        let (mut key, mut days) = settings(state).await?;
        if key.is_none() {
            let generated = generate_key();
            sqlx::query(
                "INSERT INTO server_setting(key,value) VALUES ('REMEMBER_ME_KEY',?)
                         ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE value=''",
            )
            .bind(generated)
            .execute(&state.pools.writer)
            .await
            .map_err(db_error)?;
            (key, days) = settings(state).await?;
        }
        let key = key.ok_or_else(|| AppError::Internal("Missing remember-me key".into()))?;
        let max_age = days * 86_400;
        let expiry = now_millis() + max_age * 1_000;
        self.set(remembered(&record, expiry, &key, max_age));
        Ok(())
    }

    /// Signs the same login again with a new salt, keeping its expiry.
    pub(super) fn resign(&self, mut login: Verified, salt: &str) -> Option<HeaderValue> {
        login.record.remember_me_salt = salt.to_owned();
        let max_age = (login.expiry - now_millis()).max(0) / 1_000;
        self.header_value(remembered(&login.record, login.expiry, &login.key, max_age))
    }

    pub(super) fn clear(&self) {
        self.set(format!("{NAME}=; Max-Age=0; Expires={EPOCH}; Path=/"));
    }

    fn header_value(&self, mut cookie: String) -> Option<HeaderValue> {
        if self.secure {
            cookie.push_str("; Secure");
        }
        let mut value = HeaderValue::try_from(cookie).ok()?;
        value.set_sensitive(true);
        Some(value)
    }

    fn set(&self, cookie: String) {
        if let Some(value) = self.header_value(cookie) {
            let _ = self.pending.set(value);
        }
    }

    pub(super) async fn authenticate(
        &self,
        state: &AppState,
        attempt: &Attempt<'_>,
    ) -> Result<Option<CurrentUser>, ApiError> {
        let Some(cookie) = parse_cookie(attempt.headers, NAME) else {
            return Ok(None);
        };
        let Some(Verified { record, key, .. }) = verify_value(state, cookie).await? else {
            self.clear();
            return Ok(None);
        };

        // Bind the verified key and password hash to the write so rotation and
        // account changes cannot race a successful remembered login.
        let token = generate_session_token();
        let ttl = state.config.auth.session_ttl_secs;
        let now = unix_now_secs();
        let inserted = sqlx::query(
            "INSERT INTO session(token_hash,user_id,expires_at)
             SELECT ?,u.id,? FROM user u JOIN server_setting s ON s.key='REMEMBER_ME_KEY'
             WHERE u.id=? AND u.auth_revision=? AND NOT u.disabled AND u.password_hash=?
               AND u.remember_me_salt=? AND s.value=?",
        )
        .bind(sha256_hex(&token))
        .bind(now.saturating_add(i64::try_from(ttl).unwrap_or(i64::MAX)))
        .bind(&record.user.id)
        .bind(record.user.auth_revision)
        .bind(&record.password_hash)
        .bind(&record.remember_me_salt)
        .bind(key)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?
        .rows_affected();
        if inserted == 0 {
            self.clear();
            return Ok(None);
        }
        attempt
            .record(state, Credential::RememberMe(&record.user), None)
            .await;
        self.set(build_session_cookie_header(&token, ttl, false));
        Ok(Some(CurrentUser {
            user: record.user,
            source: AuthSource::SessionCookie { token },
        }))
    }
}

pub(super) async fn verify(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<Verified>, ApiError> {
    match parse_cookie(headers, NAME) {
        Some(cookie) => verify_value(state, cookie).await,
        None => Ok(None),
    }
}

async fn verify_value(state: &AppState, cookie: &str) -> Result<Option<Verified>, ApiError> {
    let Some((name, expiry, proof)) =
        decode(cookie).filter(|(_, expiry, _)| *expiry >= now_millis())
    else {
        return Ok(None);
    };
    let Some(record) = state
        .auth_repo
        .find_by_email(&name)
        .await?
        .filter(|record| !record.user.disabled)
    else {
        return Ok(None);
    };
    let Some(key) = settings(state).await?.0 else {
        return Ok(None);
    };
    let expected = signature(&record, expiry, &key);
    Ok(
        bool::from(expected.as_bytes().ct_eq(proof.as_bytes())).then_some(Verified {
            record,
            expiry,
            key,
        }),
    )
}

async fn settings(state: &AppState) -> Result<(Option<String>, i64), ApiError> {
    let (key, days): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT (SELECT NULLIF(value,'') FROM server_setting WHERE key='REMEMBER_ME_KEY'),
                (SELECT value FROM server_setting WHERE key='REMEMBER_ME_DURATION')",
    )
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;
    Ok((key, duration_days(days.and_then(|days| days.parse().ok()))))
}

pub(crate) fn duration_days(days: Option<i64>) -> i64 {
    days.filter(|days| *days > 0)
        .unwrap_or(DEFAULT_DAYS)
        .min(MAX_DAYS)
}

pub(crate) fn generate_key() -> String {
    Alphanumeric.sample_string(&mut rand::rng(), 32)
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn remembered(record: &UserRecord, expiry: i64, key: &str, max_age: i64) -> String {
    let signature = signature(record, expiry, key);
    let username: String =
        url::form_urlencoded::byte_serialize(record.user.email.as_bytes()).collect();
    let value = STANDARD_NO_PAD.encode(format!("{username}:{expiry}:SHA256:{signature}"));
    let expires = chrono::DateTime::from_timestamp_millis(expiry)
        .expect("remember-me expiry fits in a UTC date")
        .format("%a, %d %b %Y %H:%M:%S GMT");
    format!("{NAME}={value}; Max-Age={max_age}; Expires={expires}; Path=/; HttpOnly")
}

// The salt is empty until the user logs out other devices, which keeps Komga's format.
fn signature(record: &UserRecord, expiry: i64, key: &str) -> String {
    sha256_hex(&format!(
        "{}:{expiry}:{}:{key}{}",
        record.user.email, record.password_hash, record.remember_me_salt
    ))
}

fn decode(value: &str) -> Option<(String, i64, String)> {
    let raw = STANDARD_NO_PAD
        .decode(value)
        .or_else(|_| STANDARD.decode(value))
        .ok()?;
    let raw = std::str::from_utf8(&raw).ok()?;
    let (username, rest) = raw.split_once(':')?;
    let (expiry, signature) = rest.split_once(':')?;
    // In 6.5.11 both the default signing and untagged-token algorithms are SHA256.
    let proof = signature.strip_prefix("SHA256:").unwrap_or(signature);
    if proof.len() != 64 || !proof.bytes().all(|char| char.is_ascii_hexdigit()) {
        return None;
    }
    let form = format!("username={username}");
    let (_, name) = url::form_urlencoded::parse(form.as_bytes()).next()?;
    Some((name.into_owned(), expiry.parse().ok()?, proof.to_owned()))
}
