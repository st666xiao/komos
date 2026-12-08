use axum::{
    Json, Router,
    body::Body,
    extract::Request,
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use tower::ServiceExt;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const ADMIN_KEY: &str = "m7c-admin-key";
const USER_KEY: &str = "m7c-user-key";

const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn write_cbz(path: &Path, entries: &[(&str, &[u8])]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let file = fs::File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, data) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

async fn api(
    app: &Router,
    method: Method,
    path: &str,
    key: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("X-API-Key", key);
    let payload = if let Some(body) = body {
        req = req.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(req.body(payload).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
    };
    (status, json)
}

async fn setup_server(dir: &Path, ext_base_url: Option<String>) -> (AppState, Router) {
    let mut config: AppConfig = serde_json::from_value(json!({
        "database": {"path": dir.join("app.sqlite")},
        "ext": {"base_url": ext_base_url}
    }))
    .unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    let pools = DbPools::connect(&config.database).await.unwrap();
    let state = AppState::new(config, pools);
    state
        .auth_repo
        .create_user(
            "admin",
            "admin@example.invalid",
            "unused",
            &[Role::Admin, Role::PageStreaming, Role::FileDownload],
            true,
        )
        .await
        .unwrap();
    state
        .auth_repo
        .create_user(
            "reader",
            "reader@example.invalid",
            "unused",
            &[Role::PageStreaming],
            true,
        )
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("admin-key", "admin", &sha512_hex(ADMIN_KEY), "admin")
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("user-key", "reader", &sha512_hex(USER_KEY), "reader")
        .await
        .unwrap();
    let app = build_app_router(state.clone());
    (state, app)
}

async fn drain_jobs(state: &AppState) {
    while state
        .jobs
        .run_once(|claim| state.execute_job(claim))
        .await
        .unwrap()
    {}
}

#[tokio::test]
async fn m7c_creator_index_detail_events_suggestions_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let main_root = dir.path().join("main");
    let secret_root = dir.path().join("secret");

    write_cbz(
        &main_root.join("S1/(C105) [MizunoDou (水野みずの)] Summer Sea (Original) [Chinese].cbz"),
        &[("01.png", PNG), ("02.png", PNG)],
    );
    write_cbz(
        &main_root.join("S2/(C104) [MizunoDou (みずの)] Rainy Day (Original) [Chinese].cbz"),
        &[("01.png", PNG)],
    );
    write_cbz(
        &main_root.join("S3/[MizunoDou (ゲスト)] Guest Book [Chinese].cbz"),
        &[("01.png", PNG)],
    );
    write_cbz(
        &main_root.join("S4/(C103) [OtherCircle (みず)] Different Circle [Chinese].cbz"),
        &[("01.png", PNG)],
    );
    write_cbz(
        &main_root.join("S5/(COMIC1☆24) [AlphaCircle (Alice)] Latin Work [Chinese].cbz"),
        &[("01.png", PNG)],
    );
    write_cbz(
        &main_root.join("S6/[AlphaCircle (Mizuno Mizuno)] Hanzi Work [Chinese].cbz"),
        &[("01.png", PNG)],
    );
    write_cbz(
        &secret_root.join("Secret/(C105) [MizunoDou (SecretOnly)] Hidden Lib Work.cbz"),
        &[("01.png", PNG)],
    );

    // Mock ext server returning artist tag "水野みずの" on S6 ("Mizuno Mizuno") so ext_tag suggestion hits.
    async fn mock_book(req: Request) -> Response {
        let path = req.uri().path();
        if path.ends_with("/ext-target") {
            return (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                Json(json!({
                    "matched": true,
                    "tags": [{"namespace": "artist", "value": "水野みずの"}]
                })),
            )
                .into_response();
        }
        (StatusCode::NOT_FOUND, Json(json!({"matched": false}))).into_response()
    }
    let mock_app = Router::new().route("/api/books/{id}", get(mock_book));
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ext_url = format!("http://{}", tcp.local_addr().unwrap());
    let server_task = tokio::spawn(async move { axum::serve(tcp, mock_app).await.unwrap() });

    let (state, app) = setup_server(dir.path(), Some(ext_url)).await;

    let (status, lib_main) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "Main", "root": main_root.to_str().unwrap()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let main_id = lib_main["id"].as_str().unwrap().to_owned();

    let (status, lib_secret) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "Secret", "root": secret_root.to_str().unwrap()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let _secret_id = lib_secret["id"].as_str().unwrap().to_owned();
    drain_jobs(&state).await;

    // Grant reader access ONLY to main_id.
    let (status, _) = api(
        &app,
        Method::PATCH,
        "/api/v2/users/reader",
        ADMIN_KEY,
        Some(json!({"sharedLibraries": {"all": false, "libraryIds": [main_id]}})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Find books to mark one read and hide one series for reader, plus seed ext_book_tag.
    let (status, books_resp) = api(
        &app,
        Method::GET,
        "/api/v1/books?unpaged=true",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let books = books_resp["content"].as_array().unwrap();
    let s1_book = books
        .iter()
        .find(|b| b["url"].as_str().unwrap().contains("Summer Sea"))
        .unwrap();
    let s1_id = s1_book["id"].as_str().unwrap();
    let s2_book = books
        .iter()
        .find(|b| b["url"].as_str().unwrap().contains("Rainy Day"))
        .unwrap();
    let s2_id = s2_book["id"].as_str().unwrap();
    let s3_book = books
        .iter()
        .find(|b| b["url"].as_str().unwrap().contains("Guest Book"))
        .unwrap();
    let s3_series_id = s3_book["seriesId"].as_str().unwrap();
    let s6_book = books
        .iter()
        .find(|b| b["url"].as_str().unwrap().contains("Hanzi Work"))
        .unwrap();
    let s6_id = s6_book["id"].as_str().unwrap();

    // Seed ext_book_tag for s6_book -> artist: "水野みずの".
    sqlx::query("INSERT INTO ext_book_tag(book_id, namespace, value, ord) VALUES (?, 'artist', '水野みずの', 0)")
        .bind(s6_id)
        .execute(&state.pools.writer)
        .await
        .unwrap();

    // Mark S1 read for admin; hide S3 for reader.
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/v1/books/{s1_id}/read-progress"),
        ADMIN_KEY,
        Some(json!({"completed": true})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/series/{s3_series_id}/state"),
        USER_KEY,
        Some(json!({"hidden": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 1. Index list returns coverBookIds, coverSeriesIds, primaryCircle, members, membersCount, latestDate, initials.
    let (status, authors_idx) = api(
        &app,
        Method::GET,
        "/api/rr/v1/authors?sort=latestDate,desc&size=60",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let initials = authors_idx["initials"]
        .as_array()
        .expect("initials missing");
    assert!(initials.iter().any(|x| x["key"] == "A"));
    assert!(initials.iter().any(|x| x["key"] == "M"));
    assert!(initials.iter().any(|x| x["key"] == "ま"));
    assert!(initials.iter().any(|x| x["key"] == "other"));

    let mizuno_card = authors_idx["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "水野みずの")
        .unwrap();
    assert_eq!(mizuno_card["primaryCircle"], json!("MizunoDou"));
    assert!(!mizuno_card["coverBookIds"].as_array().unwrap().is_empty());
    assert!(!mizuno_card["coverSeriesIds"].as_array().unwrap().is_empty());
    assert!(mizuno_card["latestDate"].as_str().is_some());

    // Initial filter: A -> Alice, か -> ゲスト, other -> 水野みずの.
    let (status, initial_a) = api(
        &app,
        Method::GET,
        "/api/rr/v1/authors?initial=A",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(initial_a["content"].as_array().unwrap().len(), 1);
    assert_eq!(initial_a["content"][0]["name"], json!("Alice"));

    let (status, initial_ka) = api(
        &app,
        Method::GET,
        "/api/rr/v1/authors?initial=%E3%81%8B",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(initial_ka["content"][0]["name"], json!("ゲスト"));

    let (status, initial_other) = api(
        &app,
        Method::GET,
        "/api/rr/v1/authors?initial=other",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(initial_other["content"][0]["name"], json!("水野みずの"));

    // Circles index includes members & membersCount.
    let (status, circles_idx) = api(
        &app,
        Method::GET,
        "/api/rr/v1/circles?sort=booksCount,desc",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let dou = circles_idx["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "MizunoDou")
        .unwrap();
    assert_eq!(dou["membersCount"], json!(4));
    assert_eq!(dou["members"].as_array().unwrap().len(), 3);

    // Reader cannot see SecretOnly or hidden Guest!
    let (status, reader_authors) =
        api(&app, Method::GET, "/api/rr/v1/authors", USER_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    let reader_names: Vec<_> = reader_authors["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert!(!reader_names.contains(&"SecretOnly"));
    assert!(!reader_names.contains(&"ゲスト"));

    // 2. Detail endpoints & unread filtering & events.
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-aliases",
        ADMIN_KEY,
        Some(json!({"kind": "author", "alias": "みずの", "canonical": "水野みずの"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, author_detail) = api(
        &app,
        Method::GET,
        "/api/rr/v1/authors/detail?name=%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(author_detail["booksCount"], json!(2));
    assert_eq!(author_detail["seriesCount"], json!(2));
    assert_eq!(author_detail["readBooksCount"], json!(1));
    assert_eq!(author_detail["unreadBooksCount"], json!(1));
    assert_eq!(author_detail["firstUnreadBookId"], json!(s2_id));
    assert_eq!(author_detail["circles"][0]["name"], json!("MizunoDou"));

    let (status, circle_detail) = api(
        &app,
        Method::GET,
        "/api/rr/v1/circles/detail?name=MizunoDou",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(circle_detail["booksCount"], json!(4));
    assert_eq!(circle_detail["latestEvent"], json!("C105"));
    assert!(
        circle_detail["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == "水野みずの")
    );

    // Reader circle detail excludes hidden Guest and SecretOnly -> 2 books.
    let (status, reader_circle_detail) = api(
        &app,
        Method::GET,
        "/api/rr/v1/circles/detail?name=MizunoDou",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reader_circle_detail["booksCount"], json!(2));

    // Works endpoints include event + publisher (books) and support unread=true.
    let (status, unread_books) = api(
        &app,
        Method::GET,
        "/api/rr/v1/authors/books?name=%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE&unread=true",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ub = unread_books["content"].as_array().unwrap();
    assert_eq!(ub.len(), 1);
    assert_eq!(ub[0]["id"], json!(s2_id));
    assert_eq!(ub[0]["event"], json!("C104"));
    assert_eq!(ub[0]["publisher"], json!("MizunoDou"));

    let (status, circle_series) = api(
        &app,
        Method::GET,
        "/api/rr/v1/circles/series?name=MizunoDou",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        circle_series["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["event"] == "C105")
    );

    // 3. Suggestions endpoint:
    // Remove alias first so みずの becomes a candidate for 水野みずの.
    let (status, _) = api(
        &app,
        Method::DELETE,
        "/api/rr/v1/creator-aliases?kind=author&alias=%E3%81%BF%E3%81%9A%E3%81%AE",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, sugg) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-aliases/suggestions?kind=author&name=%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let suggestions = sugg["suggestions"].as_array().unwrap();

    // みずの: similar_name + same_circle => defaultChecked = true
    let mizuno_kana = suggestions.iter().find(|s| s["name"] == "みずの").unwrap();
    assert_eq!(mizuno_kana["defaultChecked"], json!(true));
    assert!(
        mizuno_kana["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("same_circle"))
    );
    assert!(
        mizuno_kana["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("similar_name"))
    );

    // みず: similar_name only, different circle => defaultChecked = false
    let mizu = suggestions.iter().find(|s| s["name"] == "みず").unwrap();
    assert_eq!(mizu["defaultChecked"], json!(false));
    assert!(
        mizu["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("similar_name"))
    );
    assert!(
        mizu["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("different_circle"))
    );

    // Mizuno Mizuno: ext_book_tag artist = 水野みずの => defaultChecked = true
    let romaji = suggestions
        .iter()
        .find(|s| s["name"] == "Mizuno Mizuno")
        .unwrap();
    assert_eq!(romaji["defaultChecked"], json!(true));
    assert!(
        romaji["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("ext_tag"))
    );

    // ゲスト: same_circle only (not similar name) => defaultChecked = false
    let guest = suggestions.iter().find(|s| s["name"] == "ゲスト").unwrap();
    assert_eq!(guest["defaultChecked"], json!(false));

    // Reader must NOT see SecretOnly (no library access) or ゲスト (hidden series) in suggestions!
    let (status, user_sugg) = api(
        &app,
        Method::GET,
        "/api/rr/v1/creator-aliases/suggestions?kind=author&name=%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let user_suggestions = user_sugg["suggestions"].as_array().unwrap();
    assert!(!user_suggestions.iter().any(|s| s["name"] == "SecretOnly"));
    assert!(!user_suggestions.iter().any(|s| s["name"] == "ゲスト"));

    // 4. Compat endpoints MUST NOT gain event or merged names.
    let (status, compat_books) =
        api(&app, Method::GET, "/api/v1/books?size=20", ADMIN_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    for b in compat_books["content"].as_array().unwrap() {
        assert!(b.get("event").is_none());
    }
    let (status, compat_series) =
        api(&app, Method::GET, "/api/v1/series?size=20", ADMIN_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    for s in compat_series["content"].as_array().unwrap() {
        assert!(s.get("event").is_none());
    }

    server_task.abort();
}
