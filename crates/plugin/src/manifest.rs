//! Parses `plugin.json`. Unknown fields are errors, so a misspelt permission never goes unnoticed.

use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;
use url::{Host, Url};

pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
pub const MAX_WASM_BYTES: u64 = 8 * 1024 * 1024;
pub const WIT_VERSION: &str = "0.1";
pub const DEFAULT_LIMITS: Limits = Limits {
    memory_mb: 32,
    call_secs: 20,
    requests: 30,
};
pub const MAX_LIMITS: Limits = Limits {
    memory_mb: 64,
    call_secs: 60,
    requests: 100,
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Issue {
    /// JSON pointer.
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    pub issues: Vec<Issue>,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, issue) in self.issues.iter().enumerate() {
            let sep = if index == 0 { "" } else { "; " };
            write!(f, "{sep}{}: {}", issue.path, issue.message)?;
        }
        Ok(())
    }
}

impl std::error::Error for ManifestError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.split('.').map(|part| {
            let plain = part.bytes().all(|byte| byte.is_ascii_digit());
            (plain && (part == "0" || !part.starts_with('0')))
                .then(|| part.parse::<u32>().ok())
                .flatten()
        });
        let version = Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next()??,
        };
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub memory_mb: u32,
    pub call_secs: u32,
    pub requests: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: Version,
    pub description: String,
    pub author: String,
    pub license: String,
    pub homepage: Option<String>,
    pub languages: Vec<String>,
    pub adult: bool,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Source(Source),
    Service(Service),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub wasm: Wasm,
    pub domains: Vec<Domain>,
    pub insecure_http: bool,
    pub storage: bool,
    pub secrets: bool,
    pub limits: Limits,
    pub login: Vec<LoginField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wasm {
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginField {
    pub id: String,
    pub label: String,
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Domain {
    host: String,
    wildcard: bool,
    port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub routes: Vec<Route>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub method: String,
    pub path: String,
    pub access: Access,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    User,
    Admin,
}

impl Wasm {
    pub fn verify(&self, bytes: &[u8]) -> Result<(), &'static str> {
        if bytes.len() as u64 != self.size {
            return Err("size does not match the manifest");
        }
        if hex::encode(Sha256::digest(bytes)) != self.sha256 {
            return Err("SHA-256 does not match the manifest");
        }
        Ok(())
    }
}

impl Domain {
    fn parse(raw: &str) -> Result<Self, &'static str> {
        let (name, port) = match raw.split_once(':') {
            Some((name, port)) => (name, Some(parse_port(port).ok_or("bad port")?)),
            None => (raw, None),
        };
        let (wildcard, host) = match name.strip_prefix("*.") {
            Some(host) => (true, host),
            None => (false, name),
        };
        let labels: Vec<&str> = host.split('.').collect();
        let label_ok = |label: &&str| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
        };
        if host.len() > 253 || labels.len() < 2 || !labels.iter().all(label_ok) {
            return Err("must be a lower-case domain name such as example.org or *.example.org");
        }
        // Anything the URL parser reads as a number (127.1, 0x7f.1) is an address, not a name.
        if !matches!(Host::parse(host), Ok(Host::Domain(_))) {
            return Err("addresses are not allowed");
        }
        let last = labels[labels.len() - 1];
        if matches!(
            last,
            "localhost" | "local" | "internal" | "lan" | "home" | "arpa" | "onion"
        ) || host == "localhost.localdomain"
        {
            return Err("local names are not allowed");
        }
        let shared_suffix = last.len() == 2
            && labels.len() == 2
            && matches!(
                labels[0],
                "co" | "com" | "net" | "org" | "gov" | "edu" | "ac" | "or" | "ne" | "go"
            );
        if wildcard && shared_suffix {
            return Err("the wildcard is too wide");
        }
        Ok(Self {
            host: host.to_owned(),
            wildcard,
            port,
        })
    }

    fn covers_host(&self, host: &str) -> bool {
        if self.wildcard {
            host.strip_suffix(self.host.as_str())
                .is_some_and(|rest| rest.len() > 1 && rest.ends_with('.'))
        } else {
            host == self.host
        }
    }

    fn matches(&self, host: &str, port: u16, default_port: u16) -> bool {
        self.covers_host(host) && port == self.port.unwrap_or(default_port)
    }

    fn covers(&self, other: &Self) -> bool {
        let host = if other.wildcard && self.wildcard {
            other.host == self.host || self.covers_host(&other.host)
        } else {
            !other.wildcard && self.covers_host(&other.host)
        };
        host && self.port == other.port
    }
}

impl fmt::Display for Domain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.wildcard {
            f.write_str("*.")?;
        }
        f.write_str(&self.host)?;
        match self.port {
            Some(port) => write!(f, ":{port}"),
            None => Ok(()),
        }
    }
}

fn parse_port(raw: &str) -> Option<u16> {
    let plain = !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_digit());
    (plain && !raw.starts_with('0'))
        .then(|| raw.parse().ok())
        .flatten()
}

impl Source {
    /// Scheme, host and port only; the resolved address is checked when connecting.
    pub fn allows(&self, url: &Url) -> bool {
        let default_port = match url.scheme() {
            "https" => 443,
            "http" if self.insecure_http => 80,
            _ => return false,
        };
        let Some(Host::Domain(host)) = url.host() else {
            return false;
        };
        let port = url.port().unwrap_or(default_port);
        url.username().is_empty()
            && url.password().is_none()
            && self
                .domains
                .iter()
                .any(|domain| domain.matches(host, port, default_port))
    }
}

impl Service {
    /// `path` is the raw request path, still percent-encoded.
    pub fn access(&self, method: &str, path: &str) -> Option<Access> {
        let segments: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
        if !segments.iter().all(|segment| safe_segment(segment)) {
            return None;
        }
        self.routes
            .iter()
            .find(|route| {
                let pattern = route.path[1..].split('/');
                route.method == method
                    && pattern.clone().count() == segments.len()
                    && pattern
                        .zip(&segments)
                        .all(|(want, got)| want.starts_with('{') || want == *got)
            })
            .map(|route| route.access)
    }
}

/// Rejects anything a service behind us could read as another path.
fn safe_segment(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = raw.get(index + 1..index + 3);
            let Some(byte) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) else {
                return false;
            };
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    !decoded.is_empty()
        && decoded != b"."
        && decoded != b".."
        && !decoded.iter().any(|&byte| {
            matches!(byte, b'/' | b'\\' | b'%' | b'?' | b'#') || byte < 0x20 || byte == 0x7f
        })
}

impl Manifest {
    pub fn parse(raw: &[u8]) -> Result<Self, ManifestError> {
        let fatal = |message: &str| ManifestError {
            issues: vec![Issue {
                path: String::new(),
                message: message.to_owned(),
            }],
        };
        if raw.len() > MAX_MANIFEST_BYTES {
            return Err(fatal("the manifest is larger than 64 KiB"));
        }
        let Value::Object(root) =
            strict_json(raw).map_err(|_| fatal("not valid JSON, or a key appears twice"))?
        else {
            return Err(fatal("the manifest must be a JSON object"));
        };
        let mut reader = Reader::default();
        let manifest = reader.manifest(&root);
        match manifest {
            Some(manifest) if reader.issues.is_empty() => Ok(manifest),
            _ => Err(ManifestError {
                issues: reader.issues,
            }),
        }
    }

    /// What this version may do that `old` could not. Empty when an upgrade needs no new consent.
    pub fn widened_from(&self, old: &Self) -> Vec<String> {
        let mut found = Vec::new();
        if self.adult && !old.adult {
            found.push("adult".to_owned());
        }
        match (&self.kind, &old.kind) {
            (Kind::Source(new), Kind::Source(old)) => {
                for domain in &new.domains {
                    if !old.domains.iter().any(|known| known.covers(domain)) {
                        found.push(format!("domain {domain}"));
                    }
                }
                for (name, new, old) in [
                    ("insecureHttp", new.insecure_http, old.insecure_http),
                    ("storage", new.storage, old.storage),
                    ("secrets", new.secrets, old.secrets),
                ] {
                    if new && !old {
                        found.push(name.to_owned());
                    }
                }
                for (name, new, old) in [
                    ("memoryMb", new.limits.memory_mb, old.limits.memory_mb),
                    ("callSecs", new.limits.call_secs, old.limits.call_secs),
                    ("requests", new.limits.requests, old.limits.requests),
                ] {
                    if new > old {
                        found.push(format!("{name} {old} -> {new}"));
                    }
                }
            }
            (Kind::Service(new), Kind::Service(old)) => {
                for route in &new.routes {
                    let known = old.routes.iter().any(|known| {
                        known.method == route.method
                            && route_shape(&known.path) == route_shape(&route.path)
                            && (known.access == Access::User || route.access == Access::Admin)
                    });
                    if !known {
                        let who = match route.access {
                            Access::User => "user",
                            Access::Admin => "admin",
                        };
                        found.push(format!("route {} {} for {who}", route.method, route.path));
                    }
                }
            }
            _ => found.push("kind".to_owned()),
        }
        found
    }
}

fn route_shape(path: &str) -> Vec<&str> {
    path.split('/')
        .map(|part| if part.starts_with('{') { "{}" } else { part })
        .collect()
}

fn route_path_ok(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    let mut names = HashSet::new();
    rest.len() <= 200
        && rest.split('/').all(|part| {
            let word = |text: &str| {
                !text.is_empty()
                    && text
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            };
            match part
                .strip_prefix('{')
                .and_then(|part| part.strip_suffix('}'))
            {
                Some(name) => word(name) && names.insert(name.to_owned()),
                None => word(part),
            }
        })
}

pub fn valid_id(raw: &str) -> bool {
    (2..=40).contains(&raw.len())
        && raw.starts_with(|first: char| first.is_ascii_lowercase())
        && !raw.ends_with('-')
        && !raw.contains("--")
        && raw
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// Text shown to admins when they decide whether to trust a plugin.
fn plain_text(raw: &str) -> bool {
    !raw.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    })
}

#[derive(Default)]
struct Reader {
    issues: Vec<Issue>,
}

type Object = Map<String, Value>;

impl Reader {
    fn fail(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.issues.push(Issue {
            path: path.into(),
            message: message.into(),
        });
    }

    fn keys(&mut self, object: &Object, at: &str, known: &[&str]) {
        for key in object.keys() {
            if !known.contains(&key.as_str()) {
                self.fail(format!("{at}/{key}"), "unknown field");
            }
        }
    }

    fn need<'a>(&mut self, object: &'a Object, at: &str, key: &str) -> Option<&'a Value> {
        let value = object.get(key);
        if value.is_none() {
            self.fail(format!("{at}/{key}"), "missing");
        }
        value
    }

    fn object<'a>(&mut self, value: &'a Value, path: &str) -> Option<&'a Object> {
        let object = value.as_object();
        if object.is_none() {
            self.fail(path, "must be an object");
        }
        object
    }

    fn list<'a>(&mut self, value: &'a Value, path: &str, max: usize) -> Option<&'a [Value]> {
        match value.as_array() {
            Some(list) if (1..=max).contains(&list.len()) => Some(list),
            _ => {
                self.fail(path, format!("must be a list of 1 to {max} entries"));
                None
            }
        }
    }

    fn text(&mut self, object: &Object, at: &str, key: &str, min: usize, max: usize) -> String {
        let path = format!("{at}/{key}");
        let Some(value) = object.get(key) else {
            if min > 0 {
                self.fail(path, "missing");
            }
            return String::new();
        };
        match value.as_str() {
            Some(text)
                if (min..=max).contains(&text.chars().count())
                    && text.trim() == text
                    && plain_text(text) =>
            {
                text.to_owned()
            }
            _ => {
                self.fail(
                    path,
                    format!("must be {min} to {max} characters of plain text"),
                );
                String::new()
            }
        }
    }

    fn flag(&mut self, object: &Object, at: &str, key: &str) -> bool {
        match object.get(key) {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                self.fail(format!("{at}/{key}"), "must be true or false");
                false
            }
        }
    }

    fn number(&mut self, value: &Value, path: &str, min: u64, max: u64) -> Option<u64> {
        match value.as_u64() {
            Some(number) if (min..=max).contains(&number) => Some(number),
            _ => {
                self.fail(path, format!("must be a whole number from {min} to {max}"));
                None
            }
        }
    }

    fn manifest(&mut self, root: &Object) -> Option<Manifest> {
        if let Some(schema) = self.need(root, "", "schema")
            && schema.as_u64() != Some(1)
        {
            self.fail("/schema", "must be 1");
        }
        let id = self.text(root, "", "id", 1, 40);
        if !id.is_empty() && !valid_id(&id) {
            self.fail("/id", "must be 2 to 40 of a-z, 0-9 and single hyphens");
        }
        let name = self.text(root, "", "name", 1, 60);
        let version = match self.need(root, "", "version").map(Value::as_str) {
            Some(Some(raw)) if let Some(version) = Version::parse(raw) => Some(version),
            Some(_) => {
                self.fail("/version", "must look like 1.2.3");
                None
            }
            None => None,
        };
        let description = self.text(root, "", "description", 0, 500);
        let author = self.text(root, "", "author", 0, 100);
        let license = self.text(root, "", "license", 0, 60);
        let homepage = root.get("homepage").and_then(|value| {
            let raw = value.as_str().filter(|raw| raw.len() <= 500);
            let ok = raw.and_then(|raw| Url::parse(raw).ok()).is_some_and(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none()
            });
            if !ok {
                self.fail("/homepage", "must be a web address");
            }
            raw.filter(|_| ok).map(str::to_owned)
        });
        let mut languages = Vec::new();
        if let Some(value) = root.get("languages") {
            for (index, value) in self
                .list(value, "/languages", 20)
                .unwrap_or_default()
                .iter()
                .enumerate()
            {
                let tag = value.as_str().filter(|tag| {
                    (2..=20).contains(&tag.len())
                        && tag.split('-').all(|part| {
                            !part.is_empty()
                                && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
                        })
                });
                match tag {
                    Some(tag) => languages.push(tag.to_owned()),
                    None => self.fail(format!("/languages/{index}"), "must be a language tag"),
                }
            }
        }
        let adult = self.flag(root, "", "adult");
        let common = [
            "schema",
            "id",
            "name",
            "version",
            "description",
            "author",
            "license",
            "homepage",
            "languages",
            "adult",
            "kind",
        ];
        let kind = match self.need(root, "", "kind")?.as_str() {
            Some("source") => {
                let own = ["wit", "wasm", "permissions", "limits", "login"];
                self.keys(root, "", &[&common[..], &own].concat());
                self.source(root).map(Kind::Source)
            }
            Some("service") => {
                self.keys(root, "", &[&common[..], &["service"]].concat());
                self.service(root).map(Kind::Service)
            }
            _ => {
                self.fail("/kind", "must be source or service");
                None
            }
        };
        Some(Manifest {
            id,
            name,
            version: version?,
            description,
            author,
            license,
            homepage,
            languages,
            adult,
            kind: kind?,
        })
    }

    fn source(&mut self, root: &Object) -> Option<Source> {
        if let Some(wit) = self.need(root, "", "wit")
            && wit.as_str() != Some(WIT_VERSION)
        {
            self.fail("/wit", format!("must be {WIT_VERSION}"));
        }
        let wasm = self.need(root, "", "wasm").and_then(|value| {
            let object = self.object(value, "/wasm")?;
            self.keys(object, "/wasm", &["sha256", "size"]);
            let sha256 = self.text(object, "/wasm", "sha256", 64, 64);
            if !sha256.is_empty()
                && !sha256
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            {
                self.fail("/wasm/sha256", "must be lower-case hexadecimal");
            }
            let size = self.need(object, "/wasm", "size")?;
            let size = self.number(size, "/wasm/size", 1, MAX_WASM_BYTES)?;
            Some(Wasm { sha256, size })
        });
        let (mut domains, mut insecure_http, mut storage, mut secrets) =
            (Vec::new(), false, false, false);
        if let Some(object) = self
            .need(root, "", "permissions")
            .and_then(|value| self.object(value, "/permissions"))
        {
            let at = "/permissions";
            self.keys(
                object,
                at,
                &["domains", "insecureHttp", "storage", "secrets"],
            );
            insecure_http = self.flag(object, at, "insecureHttp");
            storage = self.flag(object, at, "storage");
            secrets = self.flag(object, at, "secrets");
            if let Some(list) = self
                .need(object, at, "domains")
                .and_then(|value| self.list(value, "/permissions/domains", 50))
            {
                for (index, value) in list.iter().enumerate() {
                    let path = format!("/permissions/domains/{index}");
                    match Domain::parse(value.as_str().unwrap_or_default()) {
                        Ok(domain) if domains.contains(&domain) => self.fail(path, "listed twice"),
                        Ok(domain) => domains.push(domain),
                        Err(message) => self.fail(path, message),
                    }
                }
            }
        }
        let mut limits = DEFAULT_LIMITS;
        if let Some(object) = root
            .get("limits")
            .and_then(|value| self.object(value, "/limits"))
        {
            self.keys(object, "/limits", &["memoryMb", "callSecs", "requests"]);
            for (key, slot, min, max) in [
                ("memoryMb", &mut limits.memory_mb, 8, MAX_LIMITS.memory_mb),
                ("callSecs", &mut limits.call_secs, 1, MAX_LIMITS.call_secs),
                ("requests", &mut limits.requests, 1, MAX_LIMITS.requests),
            ] {
                if let Some(value) = object.get(key)
                    && let Some(number) =
                        self.number(value, &format!("/limits/{key}"), min, u64::from(max))
                {
                    *slot = number as u32;
                }
            }
        }
        let login = match root.get("login") {
            Some(value) => {
                if !secrets {
                    self.fail("/login", "needs permissions.secrets");
                }
                self.login(value)
            }
            None => Vec::new(),
        };
        Some(Source {
            wasm: wasm?,
            domains,
            insecure_http,
            storage,
            secrets,
            limits,
            login,
        })
    }

    fn login(&mut self, value: &Value) -> Vec<LoginField> {
        let mut fields: Vec<LoginField> = Vec::new();
        let Some(object) = self.object(value, "/login") else {
            return fields;
        };
        self.keys(object, "/login", &["fields"]);
        let Some(list) = self
            .need(object, "/login", "fields")
            .and_then(|value| self.list(value, "/login/fields", 8))
        else {
            return fields;
        };
        for (index, value) in list.iter().enumerate() {
            let at = format!("/login/fields/{index}");
            let Some(object) = self.object(value, &at) else {
                continue;
            };
            self.keys(object, &at, &["id", "label", "secret"]);
            let id = self.text(object, &at, "id", 1, 40);
            let label = self.text(object, &at, "label", 1, 40);
            let secret = self.flag(object, &at, "secret");
            let word = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
            if !id.bytes().all(word) {
                self.fail(format!("{at}/id"), "must be letters, digits, - or _");
            } else if fields.iter().any(|field| field.id == id) {
                self.fail(format!("{at}/id"), "listed twice");
            }
            fields.push(LoginField { id, label, secret });
        }
        fields
    }

    fn service(&mut self, root: &Object) -> Option<Service> {
        let value = self.need(root, "", "service")?;
        let object = self.object(value, "/service")?;
        self.keys(object, "/service", &["routes"]);
        let list = self.need(object, "/service", "routes")?;
        let list = self.list(list, "/service/routes", 100)?;
        let mut routes: Vec<Route> = Vec::new();
        for (index, value) in list.iter().enumerate() {
            let at = format!("/service/routes/{index}");
            let Some(object) = self.object(value, &at) else {
                continue;
            };
            self.keys(object, &at, &["method", "path", "access"]);
            let method = self.text(object, &at, "method", 1, 10);
            if !matches!(
                method.as_str(),
                "" | "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
            ) {
                self.fail(
                    format!("{at}/method"),
                    "must be GET, POST, PUT, PATCH or DELETE",
                );
            }
            let path = match self.need(object, &at, "path").map(Value::as_str) {
                Some(Some(path)) if route_path_ok(path) => path.to_owned(),
                Some(_) => {
                    self.fail(
                        format!("{at}/path"),
                        "must look like /items/{id}, with letters, digits, - and _",
                    );
                    continue;
                }
                None => continue,
            };
            let access = match self.need(object, &at, "access").map(Value::as_str) {
                Some(Some("user")) => Access::User,
                Some(Some("admin")) => Access::Admin,
                Some(_) => {
                    self.fail(format!("{at}/access"), "must be user or admin");
                    continue;
                }
                None => continue,
            };
            // Two routes that match the same request could disagree about who may call it.
            let overlaps = routes.iter().any(|known| {
                known.method == method
                    && known.path.split('/').count() == path.split('/').count()
                    && known
                        .path
                        .split('/')
                        .zip(path.split('/'))
                        .all(|(a, b)| a == b || a.starts_with('{') || b.starts_with('{'))
            });
            if overlaps {
                self.fail(at, "matches the same requests as another route");
                continue;
            }
            routes.push(Route {
                method,
                path,
                access,
            });
        }
        Some(Service { routes })
    }
}

/// `serde_json` keeps the last of two equal keys; a reviewer may have read the first.
fn strict_json(raw: &[u8]) -> serde_json::Result<Value> {
    let mut deserializer = serde_json::Deserializer::from_slice(raw);
    let value = Strict.deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

struct Strict;

impl<'de> DeserializeSeed<'de> for Strict {
    type Value = Value;

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Strict {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut list = Vec::new();
        while let Some(value) = seq.next_element_seed(Strict)? {
            list.push(value);
        }
        Ok(Value::Array(list))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value_seed(Strict)?;
            if object.contains_key(&key) {
                return Err(serde::de::Error::custom("duplicate key"));
            }
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}
