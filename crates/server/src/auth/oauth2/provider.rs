use super::Failure;
use jsonwebtoken::jwk::{Jwk, KeyOperations, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use komga_core::config::{OAuth2Kind, OAuth2Provider, oauth2_url};
use reqwest::{Client, RequestBuilder};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, OnceCell};
use url::Url;

const RESPONSE_LIMIT: usize = 128 * 1024;
const JWKS_TTL: Duration = Duration::from_secs(300);
const MIN_FORCED_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const PUBLIC_ALGORITHMS: [Algorithm; 9] = [
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::EdDSA,
];

pub(super) struct Provider {
    pub(super) settings: OAuth2Provider,
    endpoints: OnceCell<Endpoints>,
    keys: Mutex<Option<CachedKeys>>,
}

struct CachedKeys {
    fetched: Instant,
    keys: Vec<Jwk>,
    missing_kid: Option<String>,
}

pub(super) struct Endpoints {
    pub(super) authorization: Url,
    token: Url,
    userinfo: Option<Url>,
    oidc: Option<Oidc>,
    post_secret: bool,
}

struct Oidc {
    issuer: String,
    jwks: Url,
    algorithms: Vec<String>,
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    userinfo_endpoint: Option<String>,
    id_token_signing_alg_values_supported: Vec<String>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    token_type: String,
    id_token: Option<String>,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct Claims {
    exp: i64,
    iat: i64,
    aud: Audience,
    azp: Option<String>,
    nonce: String,
    #[serde(flatten)]
    profile: Profile,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    Single(String),
    Multiple(Vec<String>),
}

#[derive(Deserialize)]
struct Profile {
    sub: String,
    email: Option<String>,
    email_verified: Option<bool>,
}

pub(crate) fn http_client() -> Result<Client, reqwest::Error> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .expect("TLS 1.2 and 1.3 share suites with the configured provider")
    .with_root_certificates(roots)
    .with_no_client_auth();

    Client::builder()
        .use_preconfigured_tls(tls)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .user_agent("komga-rs")
        .build()
}

impl Provider {
    pub(super) fn new(settings: OAuth2Provider) -> Self {
        Self {
            settings,
            endpoints: OnceCell::new(),
            keys: Mutex::new(None),
        }
    }

    pub(super) async fn endpoints(&self, client: &Client) -> Result<&Endpoints, Failure> {
        self.endpoints
            .get_or_try_init(|| async {
                match self.settings.kind {
                    OAuth2Kind::Oidc => {
                        discover(
                            client,
                            self.settings.issuer.as_deref().ok_or(Failure::PROVIDER)?,
                        )
                        .await
                    }
                    OAuth2Kind::Github => github_endpoints(self.settings.issuer.as_deref()),
                }
            })
            .await
    }

    pub(super) async fn email(
        &self,
        client: &Client,
        code: &str,
        redirect_uri: &str,
        verifier: &str,
        nonce: Option<&str>,
        verify_oidc_email: bool,
    ) -> Result<String, Failure> {
        let endpoints = self.endpoints(client).await?;
        let secret = super::client_secret(&self.settings.id).await?;
        let mut fields = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
        ];
        let mut request = client.post(endpoints.token.clone());
        if endpoints.post_secret {
            fields.push(("client_id", &self.settings.client_id));
            fields.push(("client_secret", &secret));
        } else {
            // OAuth client_secret_basic uses form encoding before HTTP Basic encoding.
            let encode = |value: &str| {
                url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()
            };
            request = request.basic_auth(encode(&self.settings.client_id), Some(encode(&secret)));
        }
        let token: Token = json(request.form(&fields), Failure::TOKEN).await?;
        if token.access_token.is_empty() || !token.token_type.eq_ignore_ascii_case("bearer") {
            return Err(Failure::TOKEN);
        }
        match &endpoints.oidc {
            Some(oidc) => {
                let nonce = nonce.ok_or(Failure::ID_TOKEN)?;
                let mut profile = self.validate_id_token(client, oidc, &token, nonce).await?;
                let scopes = token
                    .scope
                    .as_deref()
                    .map(|scope| scope.split_ascii_whitespace().collect::<Vec<_>>())
                    .unwrap_or_else(|| self.settings.scopes.iter().map(String::as_str).collect());
                if let Some(userinfo) = &endpoints.userinfo
                    && scopes
                        .iter()
                        .any(|scope| matches!(*scope, "profile" | "email" | "address" | "phone"))
                {
                    let info: Profile = json(
                        client
                            .get(userinfo.clone())
                            .bearer_auth(&token.access_token),
                        Failure::USER_INFO,
                    )
                    .await?;
                    if info.sub != profile.sub {
                        return Err(Failure::USER_INFO);
                    }
                    if profile.email.is_none() {
                        profile.email = info.email;
                        profile.email_verified = info.email_verified;
                    } else if profile.email == info.email {
                        profile.email_verified = profile.email_verified.or(info.email_verified);
                    }
                }
                let email = profile.email.ok_or(Failure("ERR_1028"))?;
                if verify_oidc_email {
                    match profile.email_verified {
                        Some(true) => {}
                        Some(false) => return Err(Failure("ERR_1026")),
                        None => return Err(Failure("ERR_1027")),
                    }
                }
                Ok(email)
            }
            None => github_email(client, endpoints, &token, &self.settings.scopes).await,
        }
    }

    async fn validate_id_token(
        &self,
        client: &Client,
        oidc: &Oidc,
        token: &Token,
        nonce: &str,
    ) -> Result<Profile, Failure> {
        let id_token = token
            .id_token
            .as_deref()
            .ok_or(Failure("missing_id_token"))?;
        let header = decode_header(id_token).map_err(|_| Failure::ID_TOKEN)?;
        let algorithm = header.alg;
        if header.crit.is_some()
            || !PUBLIC_ALGORITHMS.contains(&algorithm)
            || !oidc
                .algorithms
                .iter()
                .any(|name| name == &format!("{algorithm:?}"))
        {
            return Err(Failure::ID_TOKEN);
        }
        let key = self
            .decoding_key(client, &oidc.jwks, header.kid.as_deref(), algorithm)
            .await?;
        let mut validation = Validation::new(algorithm);
        validation.set_required_spec_claims(&["iss", "aud", "sub", "exp"]);
        validation.set_issuer(&[&oidc.issuer]);
        validation.set_audience(&[&self.settings.client_id]);
        validation.validate_nbf = true;
        validation.leeway = 0;
        let claims = decode::<Claims>(id_token, &key, &validation)
            .map_err(|_| Failure::ID_TOKEN)?
            .claims;
        let now = crate::auth::unix_now_secs();
        let client_id = &self.settings.client_id;
        let valid_audience = match &claims.aud {
            Audience::Single(value) => value == client_id,
            Audience::Multiple(values) if values.len() == 1 => &values[0] == client_id,
            Audience::Multiple(values) => {
                values.contains(client_id) && claims.azp.as_ref() == Some(client_id)
            }
        };
        if !valid_audience
            || claims.azp.as_ref().is_some_and(|azp| azp != client_id)
            || claims.exp <= now
            || claims.iat > now + 60
            || claims.iat >= claims.exp
            || claims.profile.sub.is_empty()
        {
            return Err(Failure::ID_TOKEN);
        }
        if !super::equal_secret(nonce, &claims.nonce) {
            return Err(Failure("invalid_nonce"));
        }
        Ok(claims.profile)
    }

    async fn decoding_key(
        &self,
        client: &Client,
        jwks: &Url,
        kid: Option<&str>,
        algorithm: Algorithm,
    ) -> Result<DecodingKey, Failure> {
        let mut cache = self.keys.lock().await;
        if let Some(current) = cache.as_ref()
            && current.fetched.elapsed() < JWKS_TTL
        {
            if let Some(key) = select_key(&current.keys, kid, algorithm) {
                return Ok(key);
            }
            if current
                .missing_kid
                .as_deref()
                .is_some_and(|missing| Some(missing) == kid)
                && current.fetched.elapsed() < MIN_FORCED_REFRESH_INTERVAL
            {
                return Err(Failure::ID_TOKEN);
            }
        }
        #[derive(Deserialize)]
        struct Jwks {
            keys: Vec<Value>,
        }
        let document: Jwks = json(client.get(jwks.clone()), Failure::ID_TOKEN).await?;
        let keys = document
            .keys
            .into_iter()
            .filter_map(|key| serde_json::from_value(key).ok())
            .collect::<Vec<Jwk>>();
        let key = select_key(&keys, kid, algorithm);
        *cache = Some(CachedKeys {
            fetched: Instant::now(),
            keys,
            missing_kid: if key.is_none() {
                kid.map(str::to_owned)
            } else {
                None
            },
        });
        key.ok_or(Failure::ID_TOKEN)
    }
}

fn select_key(keys: &[Jwk], kid: Option<&str>, algorithm: Algorithm) -> Option<DecodingKey> {
    let algorithm_name = format!("{algorithm:?}");
    let mut matching = keys.iter().filter(|key| {
        (kid.is_none() || key.common.key_id.as_deref() == kid)
            && key
                .common
                .public_key_use
                .as_ref()
                .is_none_or(|usage| usage == &PublicKeyUse::Signature)
            && key
                .common
                .key_operations
                .as_ref()
                .is_none_or(|ops| ops.contains(&KeyOperations::Verify))
            && key
                .common
                .key_algorithm
                .is_none_or(|alg| alg.to_string() == algorithm_name)
    });
    let key = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    DecodingKey::from_jwk(key).ok()
}

async fn discover(client: &Client, issuer: &str) -> Result<Endpoints, Failure> {
    let discovery = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    let discovery = oauth2_url(&discovery).ok_or(Failure::PROVIDER)?;
    let https = discovery.scheme() == "https";
    let document: Discovery = json(client.get(discovery), Failure::PROVIDER).await?;
    if document.issuer != issuer {
        return Err(Failure::PROVIDER);
    }
    let endpoint = |value: &str| {
        oauth2_url(value)
            .filter(|url| !https || url.scheme() == "https")
            .ok_or(Failure::PROVIDER)
    };
    let post_secret = match document.token_endpoint_auth_methods_supported {
        None => false, // OpenID Connect Discovery default.
        Some(methods) if methods.iter().any(|method| method == "client_secret_basic") => false,
        Some(methods) if methods.iter().any(|method| method == "client_secret_post") => true,
        _ => return Err(Failure::PROVIDER),
    };
    Ok(Endpoints {
        authorization: endpoint(&document.authorization_endpoint)?,
        token: endpoint(&document.token_endpoint)?,
        userinfo: document
            .userinfo_endpoint
            .as_deref()
            .map(endpoint)
            .transpose()?,
        oidc: Some(Oidc {
            issuer: document.issuer,
            jwks: endpoint(&document.jwks_uri)?,
            algorithms: document.id_token_signing_alg_values_supported,
        }),
        post_secret,
    })
}

fn github_endpoints(fixture: Option<&str>) -> Result<Endpoints, Failure> {
    let (authorization, token, userinfo) = match fixture {
        Some(origin) => {
            let origin = oauth2_url(origin)
                .filter(|url| url.scheme() == "http" && url.path() == "/" && url.query().is_none())
                .ok_or(Failure::PROVIDER)?;
            (
                origin.join("authorize"),
                origin.join("token"),
                origin.join("user"),
            )
        }
        None => (
            Url::parse("https://github.com/login/oauth/authorize"),
            Url::parse("https://github.com/login/oauth/access_token"),
            Url::parse("https://api.github.com/user"),
        ),
    };
    Ok(Endpoints {
        authorization: authorization.map_err(|_| Failure::PROVIDER)?,
        token: token.map_err(|_| Failure::PROVIDER)?,
        userinfo: Some(userinfo.map_err(|_| Failure::PROVIDER)?),
        oidc: None,
        post_secret: true,
    })
}

async fn github_email(
    client: &Client,
    endpoints: &Endpoints,
    token: &Token,
    scopes: &[String],
) -> Result<String, Failure> {
    #[derive(Deserialize)]
    struct User {
        email: Option<String>,
    }
    #[derive(Deserialize)]
    struct Email {
        email: String,
        verified: bool,
        primary: bool,
    }
    let user_endpoint = endpoints.userinfo.as_ref().ok_or(Failure::PROVIDER)?;
    let user: User = json(
        client
            .get(user_endpoint.clone())
            .bearer_auth(&token.access_token),
        Failure::USER_INFO,
    )
    .await?;
    if let Some(email) = user.email {
        return Ok(email);
    }
    if scopes
        .iter()
        .any(|scope| matches!(scope.as_str(), "user" | "user:email"))
    {
        let mut endpoint = user_endpoint.clone();
        endpoint
            .path_segments_mut()
            .map_err(|()| Failure::PROVIDER)?
            .push("emails");
        let emails: Result<Vec<Email>, _> = json(
            client.get(endpoint).bearer_auth(&token.access_token),
            Failure::USER_INFO,
        )
        .await;
        if let Ok(emails) = emails
            && let Some(email) = emails
                .into_iter()
                .find(|email| email.verified && email.primary)
        {
            return Ok(email.email);
        }
    }
    Err(Failure("ERR_1024"))
}

async fn json<T: DeserializeOwned>(request: RequestBuilder, error: Failure) -> Result<T, Failure> {
    let mut response = request
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| error)?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|len| len > RESPONSE_LIMIT as u64)
    {
        return Err(error);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| error)? {
        if chunk.len() > RESPONSE_LIMIT - body.len() {
            return Err(error);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| error)
}
