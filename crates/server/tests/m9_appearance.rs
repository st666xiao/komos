use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::{Router, response::Response};
use http_body_util::BodyExt;
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use tower::ServiceExt;

const ADMIN: &str = "fixture-admin-key";
const READER: &str = "fixture-reader-key";
const PREFS: &str = "/api/rr/v1/preferences";
const GLOBAL_CLIENT_SETTINGS: &str = "/api/v1/client-settings/global";
const GLOBAL_CLIENT_SETTINGS_LIST: &str = "/api/v1/client-settings/global/list";
const USER_CLIENT_SETTINGS: &str = "/api/v1/client-settings/user";
const USER_CLIENT_SETTINGS_LIST: &str = "/api/v1/client-settings/user/list";

async fn setup() -> (Router, DbPools, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let mut config = AppConfig::default();
    config.database.path = directory.path().join("db.sqlite");
    config.storage.cache_dir = directory.path().join("cache");
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO "user"(id,email,password_hash,shared_all_libraries)
        VALUES('a','admin@example.invalid','!',1),('u','reader@example.invalid','!',1);
        INSERT INTO user_role(user_id,role)
        VALUES('a','ADMIN'),('a','PAGE_STREAMING'),('u','PAGE_STREAMING');
        "#,
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    for (user, key) in [("a", ADMIN), ("u", READER)] {
        sqlx::query("INSERT INTO api_key(id,user_id,key_hash) VALUES(?1,?1,?2)")
            .bind(user)
            .bind(sha512_hex(key))
            .execute(&pools.writer)
            .await
            .unwrap();
    }
    (
        build_app_router(AppState::new(config, pools.clone())),
        pools,
        directory,
    )
}

async fn request(
    app: &Router,
    method: Method,
    path: &str,
    key: Option<&str>,
    payload: Option<Value>,
) -> Response {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(key) = key {
        req = req.header("X-API-Key", key);
    }
    let body = match payload {
        Some(payload) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(payload.to_string())
        }
        None => Body::empty(),
    };
    app.clone().oneshot(req.body(body).unwrap()).await.unwrap()
}

async fn json_body(response: Response, expected: StatusCode) -> Value {
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn user_preferences_validates_appearance_and_preserves_other_keys() {
    let (app, _pools, _dir) = setup().await;

    // 合法写入：空对象、部分字段、不存在的主题包 id（只校验格式，不要求包存在）、完整字段
    let valid_cases = [
        json!({"appearance": {}, "theme": "ink", "customKey": "keep-me"}),
        json!({"appearance": {"style": "slate"}}),
        json!({"appearance": {"style": "old-bookshop", "button": "thin", "density": "tight"}}),
        json!({"appearance": {
            "style": "plain",
            "button": "round",
            "density": "loose",
            "background": {"kind": "plain", "sheet": 90, "fit": "tile"}
        }}),
        json!({"appearance": {"background": {"kind": "theme", "sheet": 100, "fit": "cover"}}}),
        json!({"appearance": {"background": {"kind": "own"}}}),
    ];
    for payload in valid_cases {
        let resp = request(&app, Method::PATCH, PREFS, Some(READER), Some(payload)).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    let current = json_body(
        request(&app, Method::GET, PREFS, Some(READER), None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(current["theme"], "ink");
    assert_eq!(current["customKey"], "keep-me");
    assert_eq!(current["appearance"]["background"]["kind"], "own");

    // 非法 payload 一律 400 且不覆盖之前有效值
    let invalid_cases = [
        json!({"appearance": "slate"}),
        json!({"appearance": []}),
        json!({"appearance": true}),
        json!({"appearance": {"style": "slate", "extra": 1}}),
        json!({"appearance": {"style": "GENKOU"}}),
        json!({"appearance": {"style": "-bad"}}),
        json!({"appearance": {"style": "a"}}),
        json!({"appearance": {"style": "a".repeat(40)}}),
        json!({"appearance": {"style": "../x"}}),
        json!({"appearance": {"style": null}}),
        json!({"appearance": {"style": 123}}),
        json!({"appearance": {"button": "flat"}}),
        json!({"appearance": {"button": null}}),
        json!({"appearance": {"density": "huge"}}),
        json!({"appearance": {"background": "grid"}}),
        json!({"appearance": {"background": {"kind": "grid", "extra": 1}}}),
        json!({"appearance": {"background": {"kind": "video"}}}),
        json!({"appearance": {"background": {"sheet": 89}}}),
        json!({"appearance": {"background": {"sheet": 101}}}),
        json!({"appearance": {"background": {"sheet": 94.5}}}),
        json!({"appearance": {"background": {"sheet": "94"}}}),
        json!({"appearance": {"background": {"sheet": null}}}),
        json!({"appearance": {"background": {"fit": "repeat"}}}),
    ];
    for payload in invalid_cases {
        let resp = request(
            &app,
            Method::PATCH,
            PREFS,
            Some(READER),
            Some(payload.clone()),
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for {payload}"
        );
    }

    let after_invalid = json_body(
        request(&app, Method::GET, PREFS, Some(READER), None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(after_invalid["appearance"], current["appearance"]);
    assert_eq!(after_invalid["theme"], "ink");
    assert_eq!(after_invalid["customKey"], "keep-me");

    // null 可以删除 appearance，不影响别的键
    let cleared = json_body(
        request(
            &app,
            Method::PATCH,
            PREFS,
            Some(READER),
            Some(json!({"appearance": null, "motion": false})),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(cleared.get("appearance").is_none());
    assert_eq!(cleared["motion"], false);
    assert_eq!(cleared["customKey"], "keep-me");
}

#[tokio::test]
async fn global_rr_appearance_requires_admin_validates_and_is_publicly_readable() {
    let (app, _pools, _dir) = setup().await;

    // 普通用户无权写 rr.appearance
    let forbidden = request(
        &app,
        Method::PATCH,
        GLOBAL_CLIENT_SETTINGS,
        Some(READER),
        Some(json!({
            "rr.appearance": {
                "value": json!({"style": "slate"}).to_string(),
                "allowUnauthorized": true
            }
        })),
    )
    .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    // 管理员写入合法 rr.appearance（即使未传 allowUnauthorized，也必须保持 allowUnauthorized=true）
    let ok_write = request(
        &app,
        Method::PATCH,
        GLOBAL_CLIENT_SETTINGS,
        Some(ADMIN),
        Some(json!({
            "rr.appearance": {
                "value": json!({
                    "style": "old-bookshop",
                    "button": "thin",
                    "background": {"kind": "plain", "sheet": 94, "fit": "cover"}
                }).to_string(),
                "allowUnauthorized": false
            },
            "webui.poster.stretch": {
                "value": "true",
                "allowUnauthorized": false
            }
        })),
    )
    .await;
    assert_eq!(ok_write.status(), StatusCode::NO_CONTENT);

    // 未登录可读 rr.appearance，但读不到私有键 webui.poster.stretch
    let public_list = json_body(
        request(&app, Method::GET, GLOBAL_CLIENT_SETTINGS_LIST, None, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(public_list["rr.appearance"]["allowUnauthorized"], true);
    let parsed: Value =
        serde_json::from_str(public_list["rr.appearance"]["value"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["style"], "old-bookshop");
    assert_eq!(parsed["button"], "thin");
    assert!(public_list.get("webui.poster.stretch").is_none());

    // 管理员已登录可以读到全部键
    let admin_list = json_body(
        request(
            &app,
            Method::GET,
            GLOBAL_CLIENT_SETTINGS_LIST,
            Some(ADMIN),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(admin_list["webui.poster.stretch"]["value"], "true");

    // 非法 rr.appearance 返回 400 并保留原值
    let bad_global_values = [
        "not-json".to_owned(),
        json!(["bad"]).to_string(),
        json!({"style": "plain", "unknown": 1}).to_string(),
        json!({"style": "INVALID"}).to_string(),
        json!({"background": {"sheet": 80}}).to_string(),
    ];
    for bad in bad_global_values {
        let resp = request(
            &app,
            Method::PATCH,
            GLOBAL_CLIENT_SETTINGS,
            Some(ADMIN),
            Some(json!({
                "rr.appearance": {
                    "value": bad,
                    "allowUnauthorized": true
                }
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    let public_after = json_body(
        request(&app, Method::GET, GLOBAL_CLIENT_SETTINGS_LIST, None, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(public_after["rr.appearance"], public_list["rr.appearance"]);

    // 兼容 user client-settings 写入 appearance 键也同样校验，其他键原样
    let bad_user_cs = request(
        &app,
        Method::PATCH,
        USER_CLIENT_SETTINGS,
        Some(READER),
        Some(json!({
            "appearance": { "value": "{\"style\":\"BAD\"}" }
        })),
    )
    .await;
    assert_eq!(bad_user_cs.status(), StatusCode::BAD_REQUEST);

    let ok_user_cs = request(
        &app,
        Method::PATCH,
        USER_CLIENT_SETTINGS,
        Some(READER),
        Some(json!({
            "appearance": { "value": "{\"style\":\"slate\"}" },
            "webui.libraries": { "value": "[\"l1\"]" }
        })),
    )
    .await;
    assert_eq!(ok_user_cs.status(), StatusCode::NO_CONTENT);

    let user_cs_list = json_body(
        request(
            &app,
            Method::GET,
            USER_CLIENT_SETTINGS_LIST,
            Some(READER),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(user_cs_list["webui.libraries"]["value"], "[\"l1\"]");
}
