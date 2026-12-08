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
use komga_importer::{ImportOptions, import};
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use std::fs;
use std::io::Write;
use std::path::Path;
use tower::ServiceExt;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const ADMIN_KEY: &str = "m7b-admin-key";
const USER_KEY: &str = "m7b-user-key";
const TS: &str = "2026-01-02 03:04:05.000";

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
async fn creator_aliases_browse_and_compat_invariance() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shelf");
    write_cbz(
        &root.join("S1/[CircleAlpha (AuthorA)] Work 1.cbz"),
        &[("01.png", PNG)],
    );
    write_cbz(
        &root.join("S2/[CircleBeta (AuthorB)] Work 2.cbz"),
        &[("01.png", PNG)],
    );
    write_cbz(
        &root.join("S3/[CircleAlpha (AuthorC)] Work 3.cbz"),
        &[("01.png", PNG)],
    );

    let (state, app) = setup_server(dir.path(), None).await;
    let (status, lib) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "Doujin", "root": root.to_str().unwrap()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let lib_id = lib["id"].as_str().unwrap().to_owned();
    drain_jobs(&state).await;

    // 1. Compat library DTO must NOT gain parseFilenameMetadata; /api/rr/v1/libraries MUST include it.
    let (status, compat_lib) = api(
        &app,
        Method::GET,
        &format!("/api/v1/libraries/{lib_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(compat_lib.get("parseFilenameMetadata").is_none());

    let (status, rr_lib) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/libraries/{lib_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rr_lib["parseFilenameMetadata"], json!(true));

    // Non-admin cannot toggle switch or trigger reparse.
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/libraries/{lib_id}/filename-metadata"),
        USER_KEY,
        Some(json!({"parseFilenameMetadata": false})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/libraries/{lib_id}/reparse-filenames"),
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 2. Non-admin cannot create/delete aliases.
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-aliases",
        USER_KEY,
        Some(json!({"kind": "author", "alias": "AuthorB", "canonical": "AuthorA"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Self-alias rejected.
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-aliases",
        ADMIN_KEY,
        Some(json!({"kind": "author", "alias": "AuthorA", "canonical": "AuthorA"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Admin creates author alias AuthorB -> AuthorA and circle alias CircleBeta -> CircleAlpha.
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-aliases",
        ADMIN_KEY,
        Some(json!({"kind": "author", "alias": "AuthorB", "canonical": "AuthorA"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-aliases",
        ADMIN_KEY,
        Some(json!({"kind": "circle", "alias": "CircleBeta", "canonical": "CircleAlpha"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Cycle/chain check: AuthorA -> AuthorB must conflict.
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-aliases",
        ADMIN_KEY,
        Some(json!({"kind": "author", "alias": "AuthorA", "canonical": "AuthorB"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // 3. Extension browse endpoints aggregate merged works.
    let (status, rr_authors) = api(
        &app,
        Method::GET,
        "/api/rr/v1/authors?sort=booksCount,desc",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let content = rr_authors["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(content[0]["name"], json!("AuthorA"));
    assert_eq!(content[0]["aliases"], json!(["AuthorB"]));
    assert_eq!(content[0]["booksCount"], json!(2));
    assert_eq!(content[0]["seriesCount"], json!(2));

    let (status, author_books) = api(
        &app,
        Method::GET,
        "/api/rr/v1/authors/books?name=AuthorA",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(author_books["totalElements"], json!(2));

    let (status, author_series) = api(
        &app,
        Method::GET,
        "/api/rr/v1/authors/series?name=AuthorB",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(author_series["totalElements"], json!(2));

    let (status, rr_circles) = api(
        &app,
        Method::GET,
        "/api/rr/v1/circles?sort=seriesCount,desc",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let circles = rr_circles["content"].as_array().unwrap();
    assert_eq!(circles.len(), 1);
    assert_eq!(circles[0]["name"], json!("CircleAlpha"));
    assert_eq!(circles[0]["aliases"], json!(["CircleBeta"]));
    assert_eq!(circles[0]["seriesCount"], json!(3));
    assert_eq!(circles[0]["booksCount"], json!(3));

    let (status, circle_series) = api(
        &app,
        Method::GET,
        "/api/rr/v1/circles/series?name=CircleAlpha",
        USER_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(circle_series["totalElements"], json!(3));

    // 4. Compat endpoints MUST still return raw unmerged names!
    let (status, compat_authors) = api(&app, Method::GET, "/api/v1/authors", USER_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<_> = compat_authors
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["AuthorA", "AuthorB", "AuthorC"]);

    let (status, compat_pubs) = api(&app, Method::GET, "/api/v1/publishers", USER_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(compat_pubs, json!(["CircleAlpha", "CircleBeta"]));

    // 5. Delete alias restores unmerged view.
    let (status, _) = api(
        &app,
        Method::DELETE,
        "/api/rr/v1/creator-aliases?kind=author&alias=AuthorB",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, rr_authors_after) =
        api(&app, Method::GET, "/api/rr/v1/authors", USER_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rr_authors_after["totalElements"], json!(3));
}

#[tokio::test]
async fn ext_tags_override_filename_and_library_reparse_only_fills_empty() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shelf");
    write_cbz(
        &root.join("S1/[FileCircle (FileAuthor)] Target Work.cbz"),
        &[("01.png", PNG)],
    );

    // Mock scraper sidecar returning artist:ExtArtist and group:ExtGroup for any /api/books/{id}.
    async fn mock_book(_req: Request) -> Response {
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            Json(json!({
                "matched": true,
                "tags": [
                    {"namespace": "artist", "value": "ExtArtist"},
                    {"namespace": "group", "value": "ExtGroup"},
                    {"namespace": "female", "value": "glasses"}
                ]
            })),
        )
            .into_response()
    }
    let mock_app = Router::new().route("/api/books/{id}", get(mock_book));
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ext_url = format!("http://{}", tcp.local_addr().unwrap());
    let server_task = tokio::spawn(async move { axum::serve(tcp, mock_app).await.unwrap() });

    let (state, app) = setup_server(dir.path(), Some(ext_url)).await;
    let (status, lib) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "ExtLib", "root": root.to_str().unwrap()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let lib_id = lib["id"].as_str().unwrap().to_owned();
    drain_jobs(&state).await;

    // Ext tags should beat filename!
    let (status, compat_authors) = api(&app, Method::GET, "/api/v1/authors", ADMIN_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        compat_authors,
        json!([{"name": "ExtArtist", "role": "writer"}])
    );
    let (status, compat_pubs) = api(&app, Method::GET, "/api/v1/publishers", ADMIN_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(compat_pubs, json!(["ExtGroup"]));

    // Add second book with filename-parsing switch disabled -> no authors yet.
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/libraries/{lib_id}/filename-metadata"),
        ADMIN_KEY,
        Some(json!({"parseFilenameMetadata": false})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Create a second library with switch off, add a book without ext match (kill mock first).
    server_task.abort();
    let root2 = dir.path().join("shelf2");
    write_cbz(
        &root2.join("S2/[BackfillCircle (BackfillAuthor)] Delayed.cbz"),
        &[("01.png", PNG)],
    );
    let (status, lib2) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "OffLib", "root": root2.to_str().unwrap()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let lib2_id = lib2["id"].as_str().unwrap().to_owned();
    // Immediately turn off switch before draining jobs.
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/libraries/{lib2_id}/filename-metadata"),
        ADMIN_KEY,
        Some(json!({"parseFilenameMetadata": false})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    drain_jobs(&state).await;

    let (status, books2) = api(
        &app,
        Method::GET,
        &format!("/api/v1/books?library_id={lib2_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(books2["content"][0]["metadata"]["authors"], json!([]));

    // Enable switch and trigger one-shot reparse job -> fills empty fields without touching ExtLib.
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/libraries/{lib2_id}/filename-metadata"),
        ADMIN_KEY,
        Some(json!({"parseFilenameMetadata": true})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/libraries/{lib2_id}/reparse-filenames"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    drain_jobs(&state).await;

    let (status, books2_after) = api(
        &app,
        Method::GET,
        &format!("/api/v1/books?library_id={lib2_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        books2_after["content"][0]["metadata"]["authors"],
        json!([{"name": "BackfillAuthor", "role": "writer"}])
    );
}

#[tokio::test]
async fn migration_and_legacy_import_succeed_with_m7b_schema() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("legacy.sqlite");
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("m4a_legacy_schema.sql"))
        .execute(&mut db)
        .await
        .unwrap();

    let shelf = dir.path().join("shelf");
    let archive = shelf.join("S/[Circle (Author)] Book.cbz");
    write_cbz(&archive, &[("01.png", PNG)]);
    sqlx::query("INSERT INTO LIBRARY(ID,NAME,ROOT,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('l','Library','file:/old',?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO SERIES(ID,NAME,URL,LIBRARY_ID,BOOK_COUNT,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('s','S','file:/old/S','l',1,?1,?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO BOOK(ID,NAME,URL,LIBRARY_ID,SERIES_ID,NUMBER,FILE_SIZE,FILE_HASH,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('b','[Circle (Author)] Book','file:/old/S/[Circle (Author)] Book.cbz','l','s',1,10,'abc',?1,?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO MEDIA(BOOK_ID,MEDIA_TYPE,STATUS,PAGE_COUNT,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('b','application/zip','READY',1,?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO USER(ID,EMAIL,PASSWORD,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('u','reader@example.invalid','!',?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO USER_ROLE VALUES ('u','ADMIN')")
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();

    let target = dir.path().join("target.sqlite");
    import(ImportOptions {
        source,
        target: target.clone(),
        data_dir: dir.path().join("data"),
        path_rewrite: Some(("/old".into(), shelf)),
        owner_id: Some("u".into()),
    })
    .await
    .unwrap();

    let pools = DbPools::connect(&komga_core::DatabaseConfig {
        path: target,
        ..Default::default()
    })
    .await
    .unwrap();
    let switch_default: bool =
        sqlx::query_scalar("SELECT parse_filename_metadata FROM library WHERE id='l'")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert!(switch_default);
}
