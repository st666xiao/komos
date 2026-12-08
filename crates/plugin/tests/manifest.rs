use komga_plugin::manifest::{Access, DEFAULT_LIMITS, Kind, Manifest, Version};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

fn source() -> Value {
    json!({
        "schema": 1, "id": "fake-site", "name": "合成假站", "version": "1.2.3",
        "description": "d", "author": "a", "license": "MIT", "homepage": "https://example.org/x",
        "kind": "source", "languages": ["zh", "zh-TW"], "adult": true, "wit": "0.1",
        "wasm": { "sha256": "a".repeat(64), "size": 1000 },
        "permissions": { "domains": ["site.test", "*.img.test", "api.test:8443"], "storage": true, "secrets": true },
        "limits": { "memoryMb": 48 },
        "login": { "fields": [{ "id": "user", "label": "账号" }, { "id": "pw", "label": "密码", "secret": true }] }
    })
}

fn service() -> Value {
    json!({
        "schema": 1, "id": "helper", "name": "服务", "version": "0.1.0", "kind": "service",
        "service": { "routes": [
            { "method": "GET", "path": "/items/{id}", "access": "user" },
            { "method": "POST", "path": "/items/{id}/refresh", "access": "admin" }
        ] }
    })
}

fn parse(value: &Value) -> Result<Manifest, Vec<String>> {
    Manifest::parse(value.to_string().as_bytes())
        .map_err(|error| error.issues.into_iter().map(|issue| issue.path).collect())
}

fn with(mut value: Value, pointer: &str, new: Value) -> Value {
    let (parent, key) = pointer.rsplit_once('/').unwrap();
    match value.pointer_mut(parent).unwrap() {
        Value::Array(items) => items[key.parse::<usize>().unwrap()] = new,
        other => {
            other.as_object_mut().unwrap().insert(key.into(), new);
        }
    }
    value
}

fn without(mut value: Value, key: &str) -> Value {
    value.as_object_mut().unwrap().remove(key);
    value
}

#[test]
fn accepts_a_source_and_a_service() {
    let manifest = parse(&source()).unwrap();
    assert_eq!(manifest.version, Version::parse("1.2.3").unwrap());
    assert!(manifest.adult);
    let Kind::Source(source) = &manifest.kind else {
        panic!()
    };
    assert_eq!(source.limits.memory_mb, 48);
    assert_eq!(source.limits.call_secs, DEFAULT_LIMITS.call_secs);
    assert_eq!(source.limits.requests, 30);
    assert!(source.login[1].secret && !source.login[0].secret);

    let manifest = parse(&service()).unwrap();
    let Kind::Service(service) = &manifest.kind else {
        panic!()
    };
    assert_eq!(service.routes[1].access, Access::Admin);
}

#[test]
fn rejects_each_bad_field_with_its_path() {
    let domain = "/permissions/domains/0";
    let mut cases = vec![
        ("/schema", json!(2), "/schema"),
        ("/id", json!("Fake"), "/id"),
        ("/id", json!("fake--site"), "/id"),
        ("/id", json!("fake-"), "/id"),
        ("/id", json!("f"), "/id"),
        ("/id", json!("../x"), "/id"),
        ("/name", json!(""), "/name"),
        ("/name", json!("a\nb"), "/name"),
        ("/name", json!("a\u{202e}b"), "/name"),
        ("/description", json!("x".repeat(5000)), "/description"),
        ("/version", json!("1.2"), "/version"),
        ("/version", json!("1.02.0"), "/version"),
        ("/version", json!("1.2.3-beta"), "/version"),
        ("/homepage", json!("javascript:alert(1)"), "/homepage"),
        ("/homepage", json!("https://u:p@example.org/"), "/homepage"),
        ("/kind", json!("theme"), "/kind"),
        ("/kind", json!("metadata"), "/kind"),
        ("/languages", json!(["中文"]), "/languages/0"),
        ("/adult", json!("yes"), "/adult"),
        ("/wit", json!("0.2"), "/wit"),
        ("/wasm/sha256", json!("A".repeat(64)), "/wasm/sha256"),
        ("/wasm/size", json!(0), "/wasm/size"),
        ("/wasm/size", json!(9 * 1024 * 1024), "/wasm/size"),
        ("/wasm/extra", json!(1), "/wasm/extra"),
        ("/extra", json!(1), "/extra"),
        ("/service", json!({ "routes": [] }), "/service"),
        ("/permissions/domains", json!([]), "/permissions/domains"),
        (
            "/permissions/domains/1",
            json!("site.test"),
            "/permissions/domains/1",
        ),
        ("/permissions/network", json!(true), "/permissions/network"),
        ("/limits/memoryMb", json!(65), "/limits/memoryMb"),
        ("/limits/memoryMb", json!(4), "/limits/memoryMb"),
        ("/limits/callSecs", json!(61), "/limits/callSecs"),
        ("/limits/requests", json!(101), "/limits/requests"),
        ("/limits/requests", json!(1.5), "/limits/requests"),
        ("/login/fields/0/id", json!("A b"), "/login/fields/0/id"),
        ("/login/fields/1/id", json!("user"), "/login/fields/1/id"),
        ("/login/fields", json!([]), "/login/fields"),
        ("/permissions/secrets", json!(false), "/login"),
    ];
    for bad in [
        "127.0.0.1",
        "2130706433",
        "0x7f.1",
        "a.0x7f",
        "[::1]",
        "localhost",
        "a.localhost",
        "nas.local",
        "db.internal",
        "test",
        "*.test",
        "*.co.uk",
        "*",
        "a.*.test",
        "SITE.test",
        "site.test.",
        "http://site.test",
        "site.test/x",
        "a@site.test",
        "-a.test",
        "中文.test",
        "site.test:0",
        "site.test:99999",
        "site.test:080",
        "",
    ] {
        cases.push((domain, json!(bad), domain));
    }
    for (pointer, new, path) in cases {
        let issues =
            parse(&with(source(), pointer, new.clone())).expect_err(&format!("{pointer} = {new}"));
        assert!(
            issues.iter().any(|issue| issue == path),
            "{pointer} = {new}: {issues:?}"
        );
    }
    for key in [
        "schema",
        "id",
        "name",
        "version",
        "kind",
        "wit",
        "wasm",
        "permissions",
    ] {
        assert!(
            parse(&without(source(), key))
                .unwrap_err()
                .contains(&format!("/{key}")),
            "{key}"
        );
    }
    for path in [
        "items",
        "/items/../x",
        "/a//b",
        "/a?b",
        "/{}",
        "/{id",
        "/{id}/{id}",
        "/a b",
        "/%2e",
        "/{a}{b}",
        "/",
        "",
    ] {
        let value = with(service(), "/service/routes/0/path", json!(path));
        assert_eq!(
            parse(&value).unwrap_err(),
            ["/service/routes/0/path"],
            "{path}"
        );
    }
    let value = with(service(), "/service/routes/0/method", json!("CONNECT"));
    assert_eq!(parse(&value).unwrap_err(), ["/service/routes/0/method"]);
    let twin = json!({ "method": "GET", "path": "/items/{x}", "access": "admin" });
    let value = with(service(), "/service/routes/1", twin);
    assert_eq!(parse(&value).unwrap_err(), ["/service/routes/1"]);
    let value = with(service(), "/permissions", json!({}));
    assert_eq!(parse(&value).unwrap_err(), ["/permissions"]);
}

#[test]
fn reports_every_problem_and_refuses_broken_or_duplicate_json() {
    let value = with(with(source(), "/id", json!("X")), "/version", json!("x"));
    assert_eq!(parse(&value).unwrap_err(), ["/id", "/version"]);
    let mut duplicate = service().to_string();
    duplicate.insert_str(1, r#""id":"other","#);
    for raw in [
        b"{".to_vec(),
        b"[]".to_vec(),
        b"\xff".to_vec(),
        duplicate.into_bytes(),
    ] {
        assert!(Manifest::parse(&raw).is_err());
    }
    let mut padded = service().to_string();
    padded.push_str(&" ".repeat(65 * 1024));
    assert!(Manifest::parse(padded.as_bytes()).is_err());
}

#[test]
fn matches_only_declared_hosts_and_ports() {
    let manifest = parse(&source()).unwrap();
    let Kind::Source(source) = &manifest.kind else {
        panic!()
    };
    let allows = |url: &str| source.allows(&url.parse().unwrap());
    for url in [
        "https://site.test/a",
        "https://SITE.test:443/",
        "https://a.img.test/",
        "https://b.a.img.test/",
        "https://api.test:8443/",
    ] {
        assert!(allows(url), "{url}");
    }
    for url in [
        "http://site.test/",
        "https://img.test/",
        "https://ximg.test/",
        "https://sub.site.test/",
        "https://site.test:8443/",
        "https://api.test/",
        "https://site.test.evil.test/",
        "https://127.0.0.1/",
        "https://[::1]/",
        "file:///etc/passwd",
        "ftp://site.test/",
        "https://user@site.test/",
        "https://site.test./",
    ] {
        assert!(!allows(url), "{url}");
    }
    let open = with(self::source(), "/permissions/insecureHttp", json!(true));
    let open = parse(&open).unwrap();
    let Kind::Source(open) = &open.kind else {
        panic!()
    };
    assert!(open.allows(&"http://site.test/".parse().unwrap()));
    assert!(open.allows(&"https://site.test/".parse().unwrap()));
    assert!(!open.allows(&"http://site.test:443/".parse().unwrap()));
}

#[test]
fn an_upgrade_that_asks_for_more_is_listed() {
    let old = parse(&source()).unwrap();
    let widened = |value: &Value| parse(value).unwrap().widened_from(&old);
    assert!(widened(&source()).is_empty());
    let domains = json!(["site.test", "*.img.test", "api.test:8443", "new.test"]);
    for (pointer, new, want) in [
        ("/permissions/domains", domains, "domain new.test"),
        (
            "/permissions/domains/0",
            json!("*.site.test"),
            "domain *.site.test",
        ),
        ("/permissions/insecureHttp", json!(true), "insecureHttp"),
        ("/limits/memoryMb", json!(64), "memoryMb 48 -> 64"),
        ("/limits/requests", json!(31), "requests 30 -> 31"),
        ("/limits/callSecs", json!(21), "callSecs 20 -> 21"),
    ] {
        assert_eq!(widened(&with(source(), pointer, new)), [want]);
    }
    // Fewer, or already covered by a wildcard.
    let covered = json!(["*.img.test", "a.img.test", "*.b.img.test"]);
    assert!(widened(&with(source(), "/permissions/domains", covered)).is_empty());
    assert!(widened(&with(source(), "/limits/memoryMb", json!(32))).is_empty());

    let tame = parse(&with(source(), "/adult", json!(false))).unwrap();
    assert_eq!(old.widened_from(&tame), ["adult"]);
    let bare = json!({ "domains": ["site.test", "*.img.test", "api.test:8443"] });
    let bare = with(without(source(), "login"), "/permissions", bare);
    assert_eq!(
        old.widened_from(&parse(&bare).unwrap()),
        ["storage", "secrets"]
    );

    let service = parse(&self::service()).unwrap();
    let more = with(self::service(), "/service/routes/1/access", json!("user"));
    let more = parse(&more).unwrap();
    assert_eq!(
        more.widened_from(&service),
        ["route POST /items/{id}/refresh for user"]
    );
    assert!(service.widened_from(&more).is_empty());
    assert_eq!(service.widened_from(&old), ["kind"]);
}

#[test]
fn versions_compare_numerically() {
    assert!(Version::parse("1.10.0") > Version::parse("1.9.9"));
    for bad in [
        "",
        "1",
        "1.2.3.4",
        "v1.2.3",
        "1.2.-3",
        "1.2.+3",
        "1.2.99999999999",
    ] {
        assert!(Version::parse(bad).is_none(), "{bad}");
    }
}

#[test]
fn service_routes_match_whole_segments() {
    let manifest = parse(&service()).unwrap();
    let Kind::Service(service) = &manifest.kind else {
        panic!()
    };
    assert_eq!(service.access("GET", "/items/7"), Some(Access::User));
    assert_eq!(
        service.access("POST", "/items/7/refresh"),
        Some(Access::Admin)
    );
    for (method, path) in [
        ("POST", "/items/7"),
        ("GET", "/items"),
        ("GET", "/items/"),
        ("GET", "/items/7/x"),
        ("GET", "/items/.."),
        ("GET", "/items/."),
        ("GET", "/items/%2e%2e"),
        ("GET", "/items/a%2Fb"),
        ("GET", "/items/a%5cb"),
        ("GET", "/items/a\\b"),
        ("GET", "//items/7"),
        ("get", "/items/7"),
        ("GET", "/items/a%00b"),
        ("GET", "/items/a%zz"),
    ] {
        assert_eq!(service.access(method, path), None, "{method} {path}");
    }
}

#[test]
fn the_fixtures_match_their_manifests() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/fixtures");
    for name in ["fake-rust", "fake-ts", "bad"] {
        let raw = std::fs::read(dir.join(format!("{name}.json"))).unwrap();
        let manifest = Manifest::parse(&raw).unwrap();
        let wasm = std::fs::read(dir.join(format!("{name}.wasm"))).unwrap();
        assert_eq!(manifest.id, name);
        let Kind::Source(source) = &manifest.kind else {
            panic!()
        };
        assert_eq!(source.wasm.size, wasm.len() as u64);
        assert_eq!(source.wasm.sha256, hex::encode(Sha256::digest(&wasm)));
        source.wasm.verify(&wasm).unwrap();
        assert!(source.wasm.verify(&wasm[1..]).is_err());
        let mut changed = wasm;
        changed[100] ^= 1;
        assert!(source.wasm.verify(&changed).is_err());
    }
}
