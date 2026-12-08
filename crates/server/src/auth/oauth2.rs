mod provider;
pub(crate) use provider::http_client;

use super::{
    extract_client_ip, generate_session_token, issue_session_cookie, parse_cookie,
    prepare_password, remember_me,
};
use crate::compat::authentication_activity::{Attempt, Credential};
use crate::state::AppState;
use axum::extract::{ConnectInfo, Extension, Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use komga_core::config::{OAuth2Config, OAuth2Kind, oauth2_url};
use komga_core::{AppError, AuthUser, Role};
use provider::Provider;
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, hash_map::Entry};
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::io::AsyncReadExt;

const FLOW_COOKIE: &str = "KOMGA-OAUTH2";
const FLOW_TTL_SECS: u64 = 300;
const MAX_PENDING_FLOWS: usize = 1024;
const MAX_SECRET_BYTES: u64 = 16 * 1024;
const MAX_CALLBACK_QUERY_BYTES: usize = 16 * 1024;

pub(crate) struct OAuth2 {
    providers: HashMap<String, Provider>,
    pending: Mutex<HashMap<String, Flow>>,
    client: Option<reqwest::Client>,
    account_creation: tokio::sync::Mutex<()>,
}

struct Flow {
    expires: Instant,
    registration_id: String,
    state: String,
    verifier: String,
    nonce: Option<String>,
    redirect_uri: String,
}

#[derive(Clone, Copy)]
struct Failure(&'static str);

impl Failure {
    const PROVIDER: Self = Self("server_error");
    const TOKEN: Self = Self("invalid_token_response");
    const USER_INFO: Self = Self("invalid_user_info_response");
    const ID_TOKEN: Self = Self("invalid_id_token");
    const MISSING_FLOW: Self = Self("authorization_request_not_found");
    const NO_ACCOUNT: Self = Self("ERR_1025");
    const DISABLED: Self = Self("account_disabled");

    fn response(self) -> Response {
        redirect(&format!("/login?server_redirect=Y&error={}", self.0))
    }
}

impl OAuth2 {
    pub(crate) fn new(config: &OAuth2Config) -> Self {
        let client = if config.providers.is_empty() {
            None
        } else {
            provider::http_client()
                .inspect_err(|_| tracing::error!("could not initialize OAuth2 HTTP client"))
                .ok()
        };
        Self {
            providers: config
                .providers
                .iter()
                .map(|settings| (settings.id.clone(), Provider::new(settings.clone())))
                .collect(),
            pending: Mutex::default(),
            client,
            account_creation: tokio::sync::Mutex::default(),
        }
    }

    fn begin(&self, cookie: &str, flow: Flow) -> Option<()> {
        let mut pending = self.pending.lock().ok()?;
        let now = Instant::now();
        pending.retain(|_, entry| entry.expires > now);
        if pending.len() >= MAX_PENDING_FLOWS {
            return None;
        }
        if let Entry::Vacant(slot) = pending.entry(cookie.to_owned()) {
            slot.insert(flow);
            return Some(());
        }
        None
    }

    fn take(&self, headers: &HeaderMap, id: &str) -> Result<Flow, Failure> {
        let cookie = parse_cookie(headers, FLOW_COOKIE).ok_or(Failure::MISSING_FLOW)?;
        self.pending
            .lock()
            .map_err(|_| Failure::PROVIDER)?
            .remove(cookie)
            .filter(|flow| flow.registration_id == id && flow.expires > Instant::now())
            .ok_or(Failure::MISSING_FLOW)
    }
}

fn random_value() -> String {
    let mut bytes = [0; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn equal_secret(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

fn redirect(target: &str) -> Response {
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, target),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
    )
        .into_response()
}

fn flow_cookie(id: &str, value: &str, max_age: u64, secure: bool) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{FLOW_COOKIE}={value}; Path=/login/oauth2/code/{id}; Max-Age={max_age}; HttpOnly; SameSite=Lax{}",
        if secure { "; Secure" } else { "" },
    ))
    .expect("validated OAuth registration ID and base64url cookie")
}

fn cookie_secure(state: &AppState, peer: Option<SocketAddr>, headers: &HeaderMap) -> bool {
    // Proxy headers may tighten cookie transport security. The callback URI always
    // comes from public_url, even for an approved proxy.
    state.config.auth.cookie_secure
        || state
            .config
            .oauth2
            .public_url
            .as_deref()
            .and_then(oauth2_url)
            .is_some_and(|url| url.scheme() == "https")
        || (peer.is_some_and(|peer| {
            state
                .config
                .auth
                .trusted_proxies
                .iter()
                .any(|net| net.contains(&peer.ip().to_canonical()))
        }) && headers
            .get_all("x-forwarded-proto")
            .iter()
            .next_back()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit(',').next())
            .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https")))
}

pub(crate) async fn authorization(
    State(state): State<AppState>,
    Path(id): Path<String>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> Response {
    let Some(provider) = state.oauth2.providers.get(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match begin_authorization(
        &state,
        provider,
        peer.map(|Extension(ConnectInfo(address))| address),
        &headers,
    )
    .await
    {
        Ok(response) => response,
        Err(error) => error.response(),
    }
}

async fn begin_authorization(
    state: &AppState,
    provider: &Provider,
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
) -> Result<Response, Failure> {
    let client = state.oauth2.client.as_ref().ok_or(Failure::PROVIDER)?;
    let settings = &provider.settings;
    let public = state
        .config
        .oauth2
        .public_url
        .as_deref()
        .and_then(oauth2_url)
        .ok_or(Failure::PROVIDER)?;
    let redirect_uri = public
        .join(&format!("login/oauth2/code/{}", settings.id))
        .map_err(|_| Failure::PROVIDER)?
        .to_string();

    let mut url = provider.endpoints(client).await?.authorization.clone();

    let nonce = (settings.kind == OAuth2Kind::Oidc).then(random_value);
    let flow = Flow {
        expires: Instant::now() + Duration::from_secs(FLOW_TTL_SECS),
        registration_id: settings.id.clone(),
        state: random_value(),
        verifier: random_value(),
        nonce,
        redirect_uri,
    };
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(flow.verifier.as_bytes()));
    if url.query_pairs().any(|(name, _)| {
        matches!(
            name.as_ref(),
            "response_type"
                | "client_id"
                | "redirect_uri"
                | "scope"
                | "state"
                | "code_challenge"
                | "code_challenge_method"
                | "nonce"
        )
    }) {
        return Err(Failure::PROVIDER);
    }
    let scopes = settings.scopes.join(" ");
    {
        let mut query = url.query_pairs_mut();
        query.extend_pairs([
            ("response_type", "code"),
            ("client_id", &settings.client_id),
            ("redirect_uri", &flow.redirect_uri),
            ("scope", &scopes),
            ("state", &flow.state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        if let Some(nonce) = &flow.nonce {
            query.append_pair("nonce", nonce);
        }
    }
    let cookie = random_value();
    state.oauth2.begin(&cookie, flow).ok_or(Failure::PROVIDER)?;
    let mut response = redirect(url.as_str());
    response.headers_mut().append(
        header::SET_COOKIE,
        flow_cookie(
            &settings.id,
            &cookie,
            FLOW_TTL_SECS,
            cookie_secure(state, peer, headers),
        ),
    );
    Ok(response)
}

pub(crate) async fn callback(
    State(state): State<AppState>,
    Path(id): Path<String>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    remember: Option<Extension<remember_me::Cookies>>,
) -> Response {
    let Some(provider) = state.oauth2.providers.get(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let peer = peer.map(|Extension(ConnectInfo(address))| address);
    let client_ip =
        extract_client_ip(&headers, peer, &state.config.auth.trusted_proxies).to_string();
    let attempt = Attempt {
        ip: &client_ip,
        headers: &headers,
    };
    let mut response = match finish_login(
        &state,
        provider,
        &attempt,
        query.as_deref(),
        remember.as_ref().map(|Extension(cookies)| cookies),
    )
    .await
    {
        Ok(response) => response,
        Err(error) => error.response(),
    };
    response.headers_mut().append(
        header::SET_COOKIE,
        flow_cookie(&id, "", 0, cookie_secure(&state, peer, &headers)),
    );
    response
}

async fn finish_login(
    state: &AppState,
    provider: &Provider,
    attempt: &Attempt<'_>,
    query: Option<&str>,
    remember: Option<&remember_me::Cookies>,
) -> Result<Response, Failure> {
    let flow = state.oauth2.take(attempt.headers, &provider.settings.id)?;
    let code = callback_code(query, &flow.state)?;
    let client = state.oauth2.client.as_ref().ok_or(Failure::PROVIDER)?;
    let email = provider
        .email(
            client,
            &code,
            &flow.redirect_uri,
            &flow.verifier,
            flow.nonce.as_deref(),
            state.config.oauth2.oidc_email_verification,
        )
        .await?;
    let user = resolve_user(state, &email).await?;
    if user.disabled {
        return Err(Failure::DISABLED);
    }
    let cookie = issue_session_cookie(state, &user)
        .await
        .map_err(|error| match error {
            AppError::Unauthorized(_) => Failure::DISABLED,
            _ => Failure::PROVIDER,
        })?;
    if let Some(remember) = remember
        && remember.issue(state, &user).await.is_err()
    {
        tracing::warn!("could not issue OAuth2 remember-me cookie");
    }
    let source = format!("OAuth2:{}", provider.settings.name);
    attempt
        .record(
            state,
            Credential::OAuth2 {
                user: &user,
                source: &source,
            },
            None,
        )
        .await;
    let mut response = redirect("/?server_redirect=Y");
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie).map_err(|_| Failure::PROVIDER)?,
    );
    Ok(response)
}

async fn resolve_user(state: &AppState, email: &str) -> Result<AuthUser, Failure> {
    if email.is_empty() || email != email.trim() {
        return Err(Failure::NO_ACCOUNT);
    }
    let repo = &state.auth_repo;
    let find = || async {
        repo.find_by_email(email)
            .await
            .map(|record| record.map(|record| record.user))
            .map_err(|_| Failure::PROVIDER)
    };
    if let Some(user) = find().await? {
        return Ok(user);
    }
    if !state.config.oauth2.oauth2_account_creation {
        return Err(Failure::NO_ACCOUNT);
    }
    if !crate::compat::users::valid_email(email) {
        return Err(Failure::NO_ACCOUNT);
    }

    // Serialize automatic creation and recheck after waiting to avoid duplicate hashing.
    let _guard = state.oauth2.account_creation.lock().await;
    if let Some(user) = find().await? {
        return Ok(user);
    }
    let password_hash = prepare_password(generate_session_token())
        .await
        .map_err(|_| Failure::PROVIDER)?;
    match repo
        .create_user(
            &state.tsid.next_id(),
            email,
            &password_hash,
            &[Role::FileDownload, Role::PageStreaming],
            true,
        )
        .await
    {
        Ok(user) => Ok(user),
        // A simultaneous administrative creation can still win the uniqueness check.
        Err(AppError::BadRequest(_)) => find().await?.ok_or(Failure::PROVIDER),
        Err(_) => Err(Failure::PROVIDER),
    }
}

fn callback_code(query: Option<&str>, state: &str) -> Result<String, Failure> {
    let query = query
        .filter(|query| query.len() <= MAX_CALLBACK_QUERY_BYTES)
        .ok_or(Failure("invalid_request"))?;
    let mut parameters = HashMap::new();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if matches!(name.as_ref(), "code" | "state" | "error")
            && parameters.insert(name, value).is_some()
        {
            return Err(Failure("invalid_request"));
        }
    }
    if !parameters
        .get("state")
        .is_some_and(|value| equal_secret(state, value))
    {
        return Err(Failure::MISSING_FLOW);
    }
    let code = parameters
        .remove("code")
        .filter(|code| !code.is_empty() && !parameters.contains_key("error"))
        .ok_or(
            if parameters
                .get("error")
                .is_some_and(|value| value == "access_denied")
            {
                Failure("access_denied")
            } else {
                Failure("invalid_request")
            },
        )?;
    Ok(code.into_owned())
}

async fn client_secret(id: &str) -> Result<String, Failure> {
    let variable = format!(
        "KOMGA_RS_OAUTH2_{}_CLIENT_SECRET",
        id.replace('-', "_").to_ascii_uppercase(),
    );
    let secret = match (
        std::env::var_os(&variable),
        std::env::var_os(format!("{variable}_FILE")),
    ) {
        (Some(value), None) => value.into_string().map_err(|_| Failure::PROVIDER)?,
        (None, Some(path)) => {
            let read_file = async {
                let path = std::path::PathBuf::from(path);
                if !tokio::fs::metadata(&path).await?.is_file() {
                    return Ok(String::new());
                }
                let mut secret = String::new();
                tokio::fs::File::open(path)
                    .await?
                    .take(MAX_SECRET_BYTES + 1)
                    .read_to_string(&mut secret)
                    .await?;
                Ok::<_, std::io::Error>(secret)
            };
            let mut secret = tokio::time::timeout(Duration::from_secs(3), read_file)
                .await
                .map_err(|_| Failure::PROVIDER)?
                .map_err(|_| Failure::PROVIDER)?;
            if secret.len() as u64 > MAX_SECRET_BYTES {
                return Err(Failure::PROVIDER);
            }
            secret.truncate(secret.trim_end_matches(['\r', '\n']).len());
            secret
        }
        _ => return Err(Failure::PROVIDER),
    };
    if secret.is_empty()
        || secret.len() as u64 > MAX_SECRET_BYTES
        || secret.chars().any(char::is_control)
    {
        return Err(Failure::PROVIDER);
    }
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_and_wrong_provider_flows_are_consumed() {
        let store = OAuth2::new(&OAuth2Config::default());
        for (expires, registration_id, consumed) in [
            (Instant::now() - Duration::from_secs(1), "fixture", false),
            (Instant::now() + Duration::from_secs(60), "other", false),
            (Instant::now() + Duration::from_secs(60), "fixture", true),
        ] {
            store
                .begin(
                    "cookie",
                    Flow {
                        expires,
                        registration_id: registration_id.into(),
                        state: "state".into(),
                        verifier: "verifier".into(),
                        nonce: None,
                        redirect_uri: "http://localhost".into(),
                    },
                )
                .unwrap();
            let mut headers = HeaderMap::new();
            headers.insert(
                header::COOKIE,
                HeaderValue::from_static("KOMGA-OAUTH2=cookie"),
            );
            assert_eq!(store.take(&headers, "fixture").is_ok(), consumed);
            assert!(store.take(&headers, registration_id).is_err());
        }
    }
}
