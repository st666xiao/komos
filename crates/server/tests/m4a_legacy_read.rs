use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine;
use http_body_util::BodyExt;
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_imaging::FileStamp;
use komga_importer::{ImportOptions, import};
use komga_server::{AppState, build_app_router};
use serde_json::{Value, json};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, SqliteConnection};
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;
use std::process::Command;
use tower::ServiceExt;

const TS: &str = "2026-01-02 03:04:05.000";

async fn request(
    app: &Router,
    method: Method,
    path: &str,
    credential: (String, String),
    payload: Option<Value>,
) -> axum::response::Response {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(credential.0, credential.1);
    let body = if let Some(payload) = payload {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(payload.to_string())
    } else {
        Body::empty()
    };
    app.clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

const BCRYPT_PASSWORD: &str = "synthetic-pass";

async fn fixture(dir: &Path) -> (AppState, Vec<u8>, ImportOptions) {
    let source = dir.join("source.sqlite");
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
    let shelf = dir.join("books");
    let shelf_series = shelf.join("Series");
    fs::create_dir_all(&shelf_series).unwrap();
    let archive = shelf_series.join("issue.cbz");
    let raw_image = dir.join("page.png");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    assert!(
        Command::new("python3")
            .args([
                "-B",
                "-c",
                "
import sys, zipfile
from pathlib import Path
from generate import PNG, WEBP
Path(sys.argv[2]).write_bytes(PNG)
with zipfile.ZipFile(sys.argv[1], 'w', zipfile.ZIP_DEFLATED) as archive:
    archive.writestr('01.png', PNG)
    archive.writestr('02.png', PNG)
    archive.writestr('03.webp', WEBP)
"
            ])
            .env("PYTHONPATH", fixtures)
            .arg(&archive)
            .arg(&raw_image)
            .status()
            .unwrap()
            .success()
    );
    let original = fs::read(raw_image).unwrap();
    let stamp = FileStamp::observed(&fs::metadata(&archive).unwrap()).unwrap();
    let modified = chrono::DateTime::from_timestamp_millis(stamp.modified_ms)
        .unwrap()
        .to_rfc3339();
    sqlx::query("INSERT INTO LIBRARY(ID,NAME,ROOT,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('l','Library','file:/old%20shelf',?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO SERIES(ID,NAME,URL,LIBRARY_ID,BOOK_COUNT,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('s','Series','file:/old%20shelf/Series','l',1,?1,?2,?2)")
        .bind(&modified).bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO BOOK(ID,NAME,URL,LIBRARY_ID,SERIES_ID,NUMBER,FILE_SIZE,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('b','issue','file:/old%20shelf/Series/issue.cbz','l','s',1,?1,?2,?3,?3)")
        .bind(stamp.size as i64).bind(&modified).bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO MEDIA(BOOK_ID,MEDIA_TYPE,STATUS,PAGE_COUNT,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('b','application/zip','READY',3,?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO MEDIA_PAGE(BOOK_ID,NUMBER,FILE_NAME,MEDIA_TYPE,FILE_SIZE) VALUES ('b',0,'01.png','image/png',?1),('b',1,'02.png','image/png',?1),('b',2,'03.webp','image/webp',36)")
        .bind(original.len() as i64).execute(&mut db).await.unwrap();
    sqlx::query(
        "UPDATE BOOK SET FILE_HASH_KOREADER='d41d8cd98f00b204e9800998ecf8427e' WHERE ID='b'",
    )
    .execute(&mut db)
    .await
    .unwrap();
    let hash = bcrypt::hash(BCRYPT_PASSWORD, 4).unwrap();
    sqlx::query("INSERT INTO USER(ID,EMAIL,PASSWORD,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('u','reader@example.invalid',?1,?2,?2),('v','other@example.invalid',?1,?2,?2)")
        .bind(&hash).bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO USER_ROLE VALUES ('u','PAGE_STREAMING'),('v','PAGE_STREAMING')")
        .execute(&mut db)
        .await
        .unwrap();
    sqlx::query("UPDATE USER SET SHARED_ALL_LIBRARIES=0 WHERE ID='v'")
        .execute(&mut db)
        .await
        .unwrap();
    let locator = Command::new("python3").args(["-c",
        "import gzip, sys; sys.stdout.buffer.write(gzip.compress(sys.argv[1].encode()))",
        r#"{"href":"01.png","type":"image/png","locations":{"position":1},"title":"Imported page"}"#,
    ]).output().unwrap();
    assert!(locator.status.success());
    sqlx::query("INSERT INTO READ_PROGRESS(BOOK_ID,USER_ID,PAGE,COMPLETED,READ_DATE,CREATED_DATE,LAST_MODIFIED_DATE,DEVICE_ID,DEVICE_NAME,LOCATOR) VALUES ('b','u',1,0,?1,?1,?1,'old-device','Legacy reader',?2)")
        .bind(TS).bind(locator.stdout).execute(&mut db).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO USER_ROLE VALUES ('u','FILE_DOWNLOAD');
         INSERT INTO COLLECTION(ID,NAME,SERIES_COUNT) VALUES ('c','Demo collection',1);
         INSERT INTO COLLECTION_SERIES VALUES ('c','s',0);
         INSERT INTO READLIST(ID,NAME,SUMMARY,BOOK_COUNT) VALUES ('r','Demo list','For reader',1);
         INSERT INTO READLIST_BOOK VALUES ('r','b',0);
         INSERT INTO READLIST(ID,NAME,SUMMARY,BOOK_COUNT) VALUES ('f','♥ 喜欢','Original favorite',1);
         INSERT INTO READLIST_BOOK VALUES ('f','b',0);
         INSERT INTO SERIES_METADATA_GENRE VALUES ('adventure','s');
         INSERT INTO SERIES_METADATA_TAG VALUES ('testing','s');
         INSERT INTO BOOK_METADATA_AUTHOR VALUES ('Synthetic Author','writer','b');
         INSERT INTO BOOK_METADATA_AGGREGATION
             (SERIES_ID,SUMMARY,LAST_MODIFIED_DATE)
           VALUES ('s','Aggregate from Komga','2026-01-03 03:04:05.000');
         INSERT INTO BOOK_METADATA_AGGREGATION_AUTHOR VALUES ('Synthetic Author','writer','s');
         INSERT INTO BOOK_METADATA_AGGREGATION_TAG VALUES ('testing','s');",
    )
    .execute(&mut db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO CLIENT_SETTINGS_USER(USER_ID,KEY,VALUE) VALUES ('u','readingroom.pages.pinned',?)")
        .bind(json!([{"b":"b","p":1,"t":1767259000000_i64},{"b":"b","p":4},false]).to_string())
        .execute(&mut db).await.unwrap();
    db.close().await.unwrap();
    let target = dir.join("target.sqlite");
    let opts = || ImportOptions {
        source: source.clone(),
        target: target.clone(),
        data_dir: dir.join("data"),
        path_rewrite: Some(("/old shelf".into(), shelf.clone())),
        owner_id: Some("u".into()),
    };
    let untouched = fs::read(&source).unwrap();
    let report = import(opts()).await.unwrap();
    assert_eq!(report.counts["books"], 1);
    assert_eq!(report.counts["reading_progress"], 1);
    assert_eq!(report.counts["book_state"], 1);
    assert_eq!(report.counts["pinned_pages"], 1);
    assert_eq!(report.invalid_pins_skipped, 2);
    assert_eq!(fs::read(&source).unwrap(), untouched);
    let mut config = AppConfig::default();
    config.database.path = target.clone();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    config.auth.upgrade_legacy_bcrypt = false;
    let pools = DbPools::connect(&config.database).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT password_hash FROM user WHERE id='u'")
            .fetch_one(&pools.reader)
            .await
            .unwrap(),
        hash
    );
    (AppState::new(config, pools), original, opts())
}

fn basic(email: &str) -> (String, String) {
    (
        "Authorization".to_owned(),
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{email}:{BCRYPT_PASSWORD}"))
        ),
    )
}

#[tokio::test]
async fn imported_user_reads_resumes_and_saves_through_compatible_routes() {
    let dir = tempfile::tempdir().unwrap();
    let (state, original, options) = fixture(dir.path()).await;
    let app = build_app_router(state);
    let libraries = request(
        &app,
        Method::GET,
        "/api/v1/libraries",
        basic("reader@example.invalid"),
        None,
    )
    .await;
    assert_eq!(libraries.status(), StatusCode::OK);
    let cookie = libraries.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let credential = || ("Cookie".to_owned(), cookie.clone());
    let detail = request(&app, Method::GET, "/api/v1/books/b", credential(), None).await;
    assert_eq!(detail.status(), StatusCode::OK);
    let detail: Value =
        serde_json::from_slice(&detail.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(detail["id"], "b");
    assert_eq!(detail["readProgress"]["page"], 1);

    let route = "/api/v1/books/b/progression";
    let progression = request(&app, Method::GET, route, credential(), None).await;
    assert_eq!(
        progression.headers()[header::CONTENT_TYPE],
        "application/vnd.readium.progression+json"
    );
    let progression = json_body(progression).await;
    assert_eq!(
        progression["device"],
        json!({"id":"old-device","name":"Legacy reader"})
    );
    assert_eq!(progression["locator"]["title"], "Imported page");
    assert_eq!(progression["locator"]["locations"]["position"], 1);

    let pages = request(
        &app,
        Method::GET,
        "/api/v1/books/b/pages/2",
        credential(),
        None,
    )
    .await;
    assert_eq!(pages.status(), StatusCode::OK);
    assert_eq!(
        pages.into_body().collect().await.unwrap().to_bytes(),
        original
    );
    let denied = request(
        &app,
        Method::GET,
        "/api/v1/books/b/pages/2",
        basic("other@example.invalid"),
        None,
    )
    .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let raw = request(
        &app,
        Method::GET,
        "/api/v1/books/b/pages/2/raw",
        credential(),
        None,
    )
    .await;
    assert_eq!(raw.status(), StatusCode::OK);
    let etag = raw.headers()[header::ETAG].clone();
    let forbidden = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/books/b/pages/2/raw")
                .header(header::AUTHORIZATION, basic("other@example.invalid").1)
                .header(header::IF_NONE_MATCH, etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    for protected in [
        "/api/v1/books/b/manifest",
        "/api/v1/books/b/manifest/divina",
        route,
    ] {
        let response = request(
            &app,
            Method::GET,
            protected,
            basic("other@example.invalid"),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    let progress = request(
        &app,
        Method::PATCH,
        "/api/v1/books/b/read-progress",
        credential(),
        Some(json!({"page": 2})),
    )
    .await;
    assert_eq!(progress.status(), StatusCode::NO_CONTENT);
    let progression = json_body(request(&app, Method::GET, route, credential(), None).await).await;
    assert_eq!(progression["device"], json!({"id":"","name":""}));
    assert_eq!(progression["locator"]["locations"]["position"], 2);
    assert_eq!(progression["locator"]["href"], "02.png");

    assert!(import(options).await.unwrap().already_imported);
    let series =
        json_body(request(&app, Method::GET, "/api/v1/series/s", credential(), None).await).await;
    assert_eq!(series["booksMetadata"]["summary"], "Aggregate from Komga");
    assert_eq!(
        series["booksMetadata"]["lastModified"],
        "2026-01-03T03:04:05Z"
    );

    let feed = request(
        &app,
        Method::GET,
        "http://fixture.invalid/opds/v1.2/series/s",
        credential(),
        None,
    )
    .await;
    assert_eq!(feed.status(), StatusCode::OK);
    let xml = String::from_utf8(
        feed.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(xml.contains("pse:lastRead=\"2\""), "{xml}");
    assert!(
        xml.contains("http://fixture.invalid/opds/v1.2/books/b/file/issue.cbz"),
        "{xml}"
    );
    assert!(xml.contains("pages/{pageNumber}?convert=jpeg"), "{xml}");
}

async fn json_body(response: axum::response::Response) -> Value {
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn mihon_can_browse_search_and_track_and_opds_can_open_the_same_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let (state, original, _) = fixture(dir.path()).await;
    let app = build_app_router(state.clone());
    let auth = || basic("reader@example.invalid");
    let to_list = json_body(request(&app, Method::POST, "/api/v1/series/list?size=1&sort=metadata.title,asc", auth(),
        Some(json!({"condition":{"allOf":[{"libraryId":{"operator":"is","value":"l"}},{"genre":{"operator":"is","value":"adventure"}},{"deleted":{"operator":"isFalse"}}]},"fullTextSearch":"Ser"}))).await).await;
    assert_eq!(to_list["totalElements"], 1);
    assert_eq!(to_list["content"][0]["id"], "s");
    assert_eq!(to_list["content"][0]["metadata"]["readingDirection"], "");
    let books = json_body(
        request(
            &app,
            Method::GET,
            "/api/v1/series/s/books?unpaged=true&media_status=READY&deleted=false",
            auth(),
            None,
        )
        .await,
    )
    .await;
    assert_eq!(books["content"][0]["id"], "b");
    assert_eq!(books["size"], 20);
    let authors =
        json_body(request(&app, Method::GET, "/api/v1/authors", auth(), None).await).await;
    assert_eq!(authors[0]["role"], "writer");
    let groups = json_body(
        request(
            &app,
            Method::GET,
            "/api/v1/collections?unpaged=true",
            auth(),
            None,
        )
        .await,
    )
    .await;
    assert_eq!(groups["content"][0]["seriesIds"], json!(["s"]));
    let groups = json_body(
        request(
            &app,
            Method::GET,
            "/api/v1/readlists?unpaged=true",
            auth(),
            None,
        )
        .await,
    )
    .await;
    assert_eq!(groups["content"][0]["bookIds"], json!(["b"]));
    let tracking = "/api/v2/series/s/read-progress/tachiyomi";
    assert_eq!(
        request(
            &app,
            Method::PUT,
            tracking,
            auth(),
            Some(json!({"lastBookNumberSortRead":1.0}))
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let data = json_body(request(&app, Method::GET, tracking, auth(), None).await).await;
    assert_eq!(data["booksReadCount"], 1);
    assert_eq!(data["lastReadContinuousNumberSort"], 1.0);
    assert_eq!(
        request(
            &app,
            Method::PUT,
            tracking,
            auth(),
            Some(json!({"lastBookNumberSortRead":0.0}))
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let data = json_body(request(&app, Method::GET, tracking, auth(), None).await).await;
    assert_eq!(data["booksReadCount"], 1);

    let invalid = request(
        &app,
        Method::GET,
        "/opds/v1.2/catalog",
        ("X-API-Key".into(), "invalid".into()),
        None,
    )
    .await;
    assert_eq!(invalid.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        invalid.headers()[header::WWW_AUTHENTICATE],
        "Basic realm=\"Realm\""
    );
    for path in [
        "/opds/v1.2/catalog",
        "/opds/v1.2/search",
        "/opds/v1.2/readlists/r",
        "/opds/v1.2/collections/c",
        "/opds/v1.2/series/s",
    ] {
        let response = request(&app, Method::GET, path, auth(), None).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let xml = response.into_body().collect().await.unwrap().to_bytes();
        let mut parser = quick_xml::Reader::from_reader(xml.as_ref());
        loop {
            if matches!(parser.read_event().unwrap(), quick_xml::events::Event::Eof) {
                break;
            }
        }
    }
    let page = request(
        &app,
        Method::GET,
        "/opds/v1.2/books/b/pages/0",
        auth(),
        None,
    )
    .await;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(
        page.into_body().collect().await.unwrap().to_bytes(),
        original
    );
    let download = request(
        &app,
        Method::GET,
        "/opds/v1.2/books/b/file/issue.cbz",
        auth(),
        None,
    )
    .await;
    assert_eq!(download.status(), StatusCode::OK);
    assert!(
        download
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .starts_with(b"PK")
    );

    sqlx::query("INSERT INTO user_series_state(user_id,series_id,hidden) VALUES ('u','s',1)")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    let list = json_body(
        request(
            &app,
            Method::POST,
            "/api/v1/series/list",
            auth(),
            Some(json!({})),
        )
        .await,
    )
    .await;
    assert_eq!(list["totalElements"], 0);
    assert_eq!(
        request(&app, Method::GET, "/api/v1/books/b", auth(), None)
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
#[ignore = "requires the actual libvips shared library"]
async fn compatibility_png_conversion_reads_an_imported_webp_page() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    let app = build_app_router(state);
    let response = request(
        &app,
        Method::GET,
        "/api/v1/books/b/pages/3?convert=png",
        basic("reader@example.invalid"),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[tokio::test]
async fn mihon_readlist_filters_and_sorts_across_two_libraries() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    sqlx::raw_sql(
        "INSERT INTO library(id,name,root) VALUES ('other','Other','/example/other');
         INSERT INTO series(id,library_id,name,path,file_last_modified)
           VALUES ('s2','other','Other series','/example/other/Series','2026-01-04');
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
           VALUES ('b2','s2','other','Other book','/example/other/Series/issue.cbz','2026-01-04');
         INSERT INTO readlist(id,name,created_at,updated_at) VALUES
           ('only','Shelf Z','2026-01-04','2026-01-04'),
           ('mixed','Shelf A','2026-01-05','2026-01-05');
         INSERT INTO readlist_book VALUES ('only','b2',0),('mixed','b',0),('mixed','b2',1);
         INSERT INTO user_library_access VALUES ('v','l');",
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    let app = build_app_router(state);
    let admin_scope = basic("reader@example.invalid");
    let limited = basic("other@example.invalid");

    let first_page = json_body(
        request(
            &app,
            Method::GET,
            "/api/v1/readlists?search=Shelf&library_id=l%2Cother&sort=name,desc&size=1",
            admin_scope.clone(),
            None,
        )
        .await,
    )
    .await;
    assert_eq!(first_page["totalElements"], 2);
    assert_eq!(first_page["content"][0]["id"], "only");

    let first_by_creation = json_body(
        request(
            &app,
            Method::GET,
            "/api/v1/readlists?search=Shelf&library_id=other&sort=createdDate,desc&size=1",
            admin_scope,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(first_by_creation["content"][0]["id"], "mixed");
    assert_eq!(
        first_by_creation["content"][0]["bookIds"],
        json!(["b", "b2"])
    );

    let denied = json_body(
        request(
            &app,
            Method::GET,
            "/api/v1/readlists?search=Shelf&library_id=other",
            limited.clone(),
            None,
        )
        .await,
    )
    .await;
    assert_eq!(denied["totalElements"], 0);

    let allowed = json_body(
        request(
            &app,
            Method::GET,
            "/api/v1/readlists?search=Shelf&library_id=l",
            limited,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(allowed["totalElements"], 1);
    assert_eq!(allowed["content"][0]["bookIds"], json!(["b"]));
    assert_eq!(allowed["content"][0]["filtered"], true);
}

#[tokio::test]
async fn mihon_series_filters_accept_read_status_and_book_tags() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    sqlx::raw_sql("INSERT INTO book_tag (book_id,tag) VALUES ('b','book-only');
      INSERT INTO series_alternate_title (series_id,label,title) VALUES ('s','Chinese','漫画别名');")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    let app = build_app_router(state);
    let auth = || basic("reader@example.invalid");
    let filters = |status: &str| {
        json!({"condition":{"allOf":[
            {"deleted":{"operator":"isFalse"}},
            {"anyOf":[{"readStatus":{"operator":"is","value":status}}]},
            {"tag":{"operator":"is","value":"book-only"}}
        ]}})
    };
    let tags = json_body(request(&app, Method::GET, "/api/v1/tags", auth(), None).await).await;
    assert_eq!(tags, json!(["book-only", "testing"]));
    let alias = json_body(
        request(
            &app,
            Method::POST,
            "/api/v1/series/list",
            auth(),
            Some(json!({"fullTextSearch":"漫画别名"})),
        )
        .await,
    )
    .await;
    assert_eq!(alias["content"][0]["id"], "s");
    let before = json_body(
        request(
            &app,
            Method::POST,
            "/api/v1/series/list",
            auth(),
            Some(filters("IN_PROGRESS")),
        )
        .await,
    )
    .await;
    assert_eq!(before["content"][0]["id"], "s");

    let write = request(
        &app,
        Method::PUT,
        "/api/v2/series/s/read-progress/tachiyomi",
        auth(),
        Some(json!({"lastBookNumberSortRead":1.0})),
    )
    .await;
    assert_eq!(write.status(), StatusCode::NO_CONTENT);
    let after = json_body(
        request(
            &app,
            Method::POST,
            "/api/v1/series/list",
            auth(),
            Some(filters("READ")),
        )
        .await,
    )
    .await;
    assert_eq!(after["content"][0]["id"], "s");
}

#[tokio::test]
async fn compatibility_visibility_is_per_user_and_does_not_lock_direct_access() {
    let dir = tempfile::tempdir().unwrap();
    let (state, original, _) = fixture(dir.path()).await;
    let app = build_app_router(state.clone());
    let reader = || basic("reader@example.invalid");
    let other = || basic("other@example.invalid");
    sqlx::raw_sql(
        "INSERT INTO user_role VALUES ('u','ADMIN');
         UPDATE user SET shared_all_libraries=1 WHERE id='v';
         INSERT INTO book_tag(book_id,tag) VALUES ('b','hidden-book-tag');
         INSERT INTO series_sharing_label(series_id,label) VALUES ('s','hidden-series-label');
         UPDATE user_book_state SET hidden=1 WHERE user_id='u' AND book_id='b';",
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();

    let tags = request(
        &app,
        Method::GET,
        "/api/v1/tags/book?series_id=s",
        reader(),
        None,
    )
    .await;
    assert_eq!(json_body(tags).await, json!([]));
    for path in [
        "/api/v1/books?unpaged=true",
        "/api/v1/books/latest",
        "/api/v1/series/s/books",
        "/api/v1/readlists/r/books",
    ] {
        let hidden = request(&app, Method::GET, path, reader(), None).await;
        assert_eq!(hidden.status(), StatusCode::OK, "{path}");
        assert_eq!(json_body(hidden).await["totalElements"], 0, "{path}");
        let visible = request(&app, Method::GET, path, other(), None).await;
        assert_eq!(visible.status(), StatusCode::OK, "{path}");
        assert_eq!(json_body(visible).await["totalElements"], 1, "{path}");
    }

    sqlx::query("INSERT INTO user_series_state(user_id,series_id,hidden) VALUES ('u','s',1)")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    for endpoint in [
        "/api/v1/series/list",
        "/api/v1/series/list/alphabetical-groups",
    ] {
        let response = request(
            &app,
            Method::POST,
            endpoint,
            reader(),
            Some(json!({"fullTextSearch":"Series"})),
        )
        .await;
        let document = json_body(response).await;
        assert_eq!(document.get("content").unwrap_or(&document), &json!([]));
    }
    let labels = request(&app, Method::GET, "/api/v1/sharing-labels", reader(), None).await;
    assert_eq!(json_body(labels).await, json!([]));
    for path in [
        "/api/v1/series/latest",
        "/api/v1/series/new",
        "/api/v1/series/updated",
        "/api/v1/collections",
        "/api/v1/readlists",
    ] {
        let response = request(&app, Method::GET, path, reader(), None).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(json_body(response).await["totalElements"], 0, "{path}");
    }
    let opds = "/opds/v1.2/series";
    let catalog = request(&app, Method::GET, opds, reader(), None).await;
    assert_eq!(catalog.status(), StatusCode::OK);
    let xml = catalog.into_body().collect().await.unwrap().to_bytes();
    assert!(!String::from_utf8_lossy(&xml).contains("<entry>"));
    // Trackers address a stable ID and need the original chapter numbers.
    for path in [
        "/api/v2/series/s/read-progress/tachiyomi",
        "/api/v1/readlists/r/read-progress/tachiyomi",
    ] {
        let tracking = request(&app, Method::GET, path, reader(), None).await;
        assert_eq!(tracking.status(), StatusCode::OK, "{path}");
        assert_eq!(json_body(tracking).await["booksCount"], 1, "{path}");
    }
    for path in [
        "/api/v1/series/s",
        "/api/v1/series/s/thumbnail",
        "/api/v1/books/b",
        "/api/v1/books/b/thumbnail",
        "/api/v1/books/b/pages",
    ] {
        assert_eq!(
            request(&app, Method::GET, path, reader(), None)
                .await
                .status(),
            StatusCode::OK,
            "{path}"
        );
    }
    let page = request(&app, Method::GET, "/api/v1/books/b/pages/1", reader(), None).await;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(
        page.into_body().collect().await.unwrap().to_bytes(),
        original
    );

    sqlx::query("INSERT INTO user_pref(user_id,key,value) VALUES ('u','showHiddenInCompatibleClients','true')")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    let restored = request(&app, Method::GET, "/api/v1/books/latest", reader(), None).await;
    assert_eq!(json_body(restored).await["content"][0]["id"], "b");
    let catalog = request(&app, Method::GET, opds, reader(), None).await;
    assert_eq!(catalog.status(), StatusCode::OK);
    let xml = catalog.into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&xml).contains("<entry>"));

    sqlx::raw_sql("UPDATE user SET shared_all_libraries=0 WHERE id='v';
                   INSERT INTO user_pref(user_id,key,value) VALUES ('v','showHiddenInCompatibleClients','true');")
        .execute(&state.pools.writer).await.unwrap();
    let catalog = request(&app, Method::GET, "/api/v1/books/latest", other(), None).await;
    assert_eq!(json_body(catalog).await["totalElements"], 0);
    let detail = request(&app, Method::GET, "/api/v1/books/b", other(), None).await;
    assert_eq!(detail.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn imported_key_and_authentication_activity_keep_identity_without_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("legacy.sqlite");
    let target = dir.path().join("rust.sqlite");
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
    let email = "w2-reader@example.invalid";
    let password = format!("{:032x}", rand::random::<u128>());
    let wrong_password = format!("{:032x}", rand::random::<u128>());
    let key = format!("{:032x}", rand::random::<u128>());
    let digest = komga_server::auth::sha512_hex(&key);
    sqlx::query("INSERT INTO USER (ID,EMAIL,PASSWORD) VALUES ('reader',?,?)")
        .bind(email)
        .bind(bcrypt::hash(&password, 4).unwrap())
        .execute(&mut db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO USER_API_KEY (ID,USER_ID,API_KEY,COMMENT)
         VALUES ('legacy-key','reader',?,'Imported reader key')",
    )
    .bind(&digest)
    .execute(&mut db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO AUTHENTICATION_ACTIVITY
         (rowid,USER_ID,EMAIL,SUCCESS,DATE_TIME,SOURCE,API_KEY_ID,API_KEY_COMMENT)
         VALUES (731,'reader',?,1,'2020-11-15 13:12:11.123','ApiKey','legacy-key','Imported reader key')",
    )
    .bind(email)
    .execute(&mut db)
    .await
    .unwrap();
    db.close().await.unwrap();

    import(ImportOptions {
        source,
        target: target.clone(),
        data_dir: dir.path().join("data"),
        path_rewrite: None,
        owner_id: None,
    })
    .await
    .unwrap();
    let mut config = AppConfig::default();
    config.database.path = target;
    config.storage.cache_dir = dir.path().join("cache");
    let pools = DbPools::connect(&config.database).await.unwrap();
    let app = build_app_router(AppState::new(config, pools.clone()));
    let me = "/api/v2/users/me";
    let key_auth = ("X-Api-Key".into(), key.clone());
    let response = request(&app, Method::GET, me, key_auth.clone(), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = request(
        &app,
        Method::GET,
        "/api/v2/users/me/authentication-activity?unpaged=true",
        key_auth,
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let history = body["content"].as_array().unwrap();
    assert!(history.iter().any(|item| {
        item["dateTime"] == "2020-11-15T13:12:11Z"
            && item["apiKeyId"] == "legacy-key"
            && item["apiKeyComment"] == "Imported reader key"
            && item["userId"] == "reader"
    }));
    let (rowid, time): (i64, String) =
        sqlx::query_as("SELECT id,date_time FROM authentication_activity WHERE id=731")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert_eq!((rowid, time.as_str()), (731, "2020-11-15 13:12:11.123"));

    let rejection_header = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{email}:{wrong_password}"))
    );
    let response = request(
        &app,
        Method::GET,
        me,
        ("Authorization".into(), rejection_header.clone()),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let revoked_or_wrong_key = format!("{:032x}", rand::random::<u128>());
    let response = request(
        &app,
        Method::GET,
        me,
        ("X-Api-Key".into(), revoked_or_wrong_key.clone()),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    for (candidate, expected) in [
        (&password, StatusCode::OK),
        (&wrong_password, StatusCode::UNAUTHORIZED),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/rr/v1/auth/login")
                    .extension(axum::extract::ConnectInfo(
                        "127.0.0.1:4321".parse::<std::net::SocketAddr>().unwrap(),
                    ))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::USER_AGENT, "form-test")
                    .body(Body::from(
                        json!({"email":email,"password":candidate}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    let form_events: Vec<bool> = sqlx::query_scalar(
        "SELECT success FROM authentication_activity
         WHERE source='Password' AND user_agent='form-test' AND user_id='reader' ORDER BY id",
    )
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    assert_eq!(form_events, [true, false]);
    let basic_rejection: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM authentication_activity
         WHERE source='Password' AND user_agent IS NULL AND NOT success AND user_id='reader')",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert!(basic_rejection);
    let rejected_fingerprint: String = sqlx::query_scalar(
        "SELECT api_key_comment FROM authentication_activity WHERE source='ApiKey' AND NOT success",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(
        rejected_fingerprint,
        format!(
            "{:032x}",
            xxhash_rust::xxh3::xxh3_128(revoked_or_wrong_key.as_bytes())
        ),
    );
    let stored: String = sqlx::query_scalar(
        "SELECT json_group_array(json_array(user_id,email,api_key_id,api_key_comment,ip,user_agent,error,source))
         FROM authentication_activity",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert!(
        [
            &password,
            &wrong_password,
            &rejection_header,
            &key,
            &digest,
            &revoked_or_wrong_key
        ]
        .iter()
        .all(|secret| !stored.contains(secret.as_str())),
        "authentication activity must never include credentials"
    );
}

async fn w3_admin(state: &AppState) {
    sqlx::query("INSERT INTO user_role VALUES ('u','ADMIN')")
        .execute(&state.pools.writer)
        .await
        .unwrap();
}

async fn w3_upload(
    app: &Router,
    path: &str,
    bytes: &[u8],
    selected: bool,
) -> axum::response::Response {
    let (auth, credential) = basic("reader@example.invalid");
    let mut body = format!(
        "--w3-test\r\nContent-Disposition: form-data; name=\"selected\"\r\n\r\n{selected}\r\n\
         --w3-test\r\nContent-Disposition: form-data; name=\"file\"; filename=\"fixture\"\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n--w3-test--\r\n");
    app.clone()
        .oneshot(
            Request::post(path)
                .header(auth, credential)
                .header(
                    header::CONTENT_TYPE,
                    "multipart/form-data; boundary=w3-test",
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn w3_thumbnail_selection_cache_and_file_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let (state, png, _) = fixture(dir.path()).await;
    w3_admin(&state).await;
    let data = state.config.storage.data_dir.clone();
    let pools = state.pools.clone();
    let app = build_app_router(state);
    for (kind, owner_kind, owner) in [
        ("collections", "collection", "c"),
        ("readlists", "readlist", "r"),
    ] {
        let base = format!("/api/v1/{kind}/{owner}");
        let upload = format!("{base}/thumbnails");
        let first = w3_upload(&app, &upload, &png, true).await;
        assert_eq!(first.status(), StatusCode::OK);
        let first = json_body(first).await;
        let mut next_png = png.clone();
        next_png.push(0);
        let next = w3_upload(&app, &upload, &next_png, false).await;
        assert_eq!(next.status(), StatusCode::OK);
        let next = json_body(next).await;
        let first_id = first["id"].as_str().unwrap();
        let next_id = next["id"].as_str().unwrap();
        let files = data.join("thumbnails").join(owner_kind).join(owner);
        assert_eq!(
            fs::read(files.join(format!("{first_id}.png"))).unwrap(),
            png
        );
        let cover = format!("{base}/thumbnail");
        let image = request(
            &app,
            Method::GET,
            &cover,
            basic("reader@example.invalid"),
            None,
        )
        .await;
        assert_eq!(image.status(), StatusCode::OK);
        let etag = image.headers()[header::ETAG].clone();
        assert!(image.headers().contains_key(header::LAST_MODIFIED));
        assert_eq!(image.into_body().collect().await.unwrap().to_bytes(), png);
        let (auth, credential) = basic("reader@example.invalid");
        let cached = app
            .clone()
            .oneshot(
                Request::get(&cover)
                    .header(auth, credential)
                    .header(header::IF_NONE_MATCH, &etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
        let next_path = format!("{upload}/{next_id}");
        assert_eq!(
            request(
                &app,
                Method::PUT,
                &format!("{next_path}/selected"),
                basic("reader@example.invalid"),
                None
            )
            .await
            .status(),
            StatusCode::ACCEPTED
        );
        let image = request(
            &app,
            Method::GET,
            &cover,
            basic("reader@example.invalid"),
            None,
        )
        .await;
        assert_ne!(image.headers()[header::ETAG], etag);
        assert_eq!(
            image.into_body().collect().await.unwrap().to_bytes(),
            next_png
        );
        let (auth, credential) = basic("reader@example.invalid");
        let cached = app
            .clone()
            .oneshot(
                Request::get(&cover)
                    .header(auth, credential)
                    .header(header::IF_NONE_MATCH, etag.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cached.status(), StatusCode::OK);
        assert_eq!(
            request(
                &app,
                Method::DELETE,
                &next_path,
                basic("reader@example.invalid"),
                None
            )
            .await
            .status(),
            StatusCode::ACCEPTED
        );
        assert!(!files.join(format!("{next_id}.png")).exists());
        let image = request(
            &app,
            Method::GET,
            &cover,
            basic("reader@example.invalid"),
            None,
        )
        .await;
        assert_eq!(image.into_body().collect().await.unwrap().to_bytes(), png);
        let clear_members = if owner_kind == "collection" {
            "DELETE FROM collection_series WHERE collection_id=?"
        } else {
            "DELETE FROM readlist_book WHERE readlist_id=?"
        };
        sqlx::query(clear_members)
            .bind(owner)
            .execute(&pools.writer)
            .await
            .unwrap();
        assert_eq!(
            request(
                &app,
                Method::PATCH,
                &base,
                basic("reader@example.invalid"),
                Some(json!({"name":"Cleared members"}))
            )
            .await
            .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            request(
                &app,
                Method::DELETE,
                &base,
                basic("reader@example.invalid"),
                None
            )
            .await
            .status(),
            StatusCode::NO_CONTENT
        );
        assert!(!files.join(format!("{first_id}.png")).exists());
    }
}

#[tokio::test]
async fn w3_imports_old_thumbnail_bytes_and_metadata_idempotently() {
    let dir = tempfile::tempdir().unwrap();
    let (state, png, mut opts) = fixture(dir.path()).await;
    state.pools.close().await;
    let mut db =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&opts.source))
            .await
            .unwrap();
    for (table, column, owner, id) in [
        (
            "THUMBNAIL_COLLECTION",
            "COLLECTION_ID",
            "c",
            "legacy-collection",
        ),
        ("THUMBNAIL_READLIST", "READLIST_ID", "r", "legacy-readlist"),
    ] {
        sqlx::query(&format!("CREATE TABLE {table} (id TEXT PRIMARY KEY, {column} TEXT, thumbnail BLOB, type TEXT, selected INTEGER,
            media_type TEXT, file_size INTEGER, width INTEGER, height INTEGER, created_date TEXT, last_modified_date TEXT)"))
            .execute(&mut db).await.unwrap();
        sqlx::query(&format!("INSERT INTO {table} VALUES (?,?,?,'USER_UPLOADED',1,'image/png',?,1,1,?,'2026-01-03 03:04:05.500')"))
            .bind(id).bind(owner).bind(&png).bind(png.len() as i64).bind(TS).execute(&mut db).await.unwrap();
    }
    db.close().await.unwrap();
    opts.target = dir.path().join("with-covers.sqlite");
    let options = || ImportOptions {
        source: opts.source.clone(),
        target: opts.target.clone(),
        data_dir: opts.data_dir.clone(),
        path_rewrite: opts.path_rewrite.clone(),
        owner_id: opts.owner_id.clone(),
    };
    assert!(!import(options()).await.unwrap().already_imported);
    assert!(import(options()).await.unwrap().already_imported);
    let pools = DbPools::connect(&komga_core::DatabaseConfig {
        path: opts.target.clone(),
        ..Default::default()
    })
    .await
    .unwrap();
    let rows: Vec<(String, String, String, bool, String, String)> = sqlx::query_as(
        "SELECT id,owner_kind,owner_id,selected,created_at,updated_at FROM custom_thumbnail ORDER BY id"
    ).fetch_all(&pools.reader).await.unwrap();
    assert_eq!(rows.len(), 2);
    for (id, kind, owner, selected, created, modified) in rows {
        assert!(selected);
        assert_eq!(created, TS);
        assert_eq!(modified, "2026-01-03 03:04:05.500");
        let file = dir
            .path()
            .join("data/thumbnails")
            .join(kind)
            .join(owner)
            .join(format!("{id}.png"));
        assert_eq!(fs::read(&file).unwrap(), png);
        fs::remove_file(file).unwrap();
    }
    // Simulate a matching receipt from a version that only imported the catalog.
    sqlx::raw_sql(
        "DELETE FROM custom_thumbnail; UPDATE komga_import_receipt SET thumbnails_imported=0",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    let backfill = import(options()).await.unwrap();
    assert!(backfill.already_imported);
    assert_eq!(backfill.counts["custom_thumbnails"], 2);
    assert_eq!(
        fs::read(
            opts.data_dir
                .join("thumbnails/readlist/r/legacy-readlist.png")
        )
        .unwrap(),
        png
    );
}

#[tokio::test]
async fn w3_comicrack_rejects_a_document_declaring_entities() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    w3_admin(&state).await;
    let app = build_app_router(state);
    let xml = br#"<!DOCTYPE ReadingList [<!ENTITY sample "fixture">]>
        <ReadingList><Name>&sample;</Name><Books><Book Series="Series" Number="1"/></Books></ReadingList>"#;
    let res = w3_upload(&app, "/api/v1/readlists/match/comicrack", xml, false).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&body).contains("ERR_1015"));
}

#[tokio::test]
async fn w3_readlist_zip_has_bounded_process_rss() {
    const SIZE_KEY: &str = "KOMGA_W3_ZIP_TEST_MIB";
    if let Ok(size) = std::env::var(SIZE_KEY) {
        let size = size.parse::<u64>().unwrap() * 1024 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let (state, _, _) = fixture(dir.path()).await;
        for (index, id) in ["b", "b2", "b3"].into_iter().enumerate() {
            let path = dir.path().join(format!("book{index}.cbz"));
            fs::File::create(&path).unwrap().set_len(size).unwrap();
            if index == 0 {
                sqlx::query("UPDATE book SET path=?,file_size=? WHERE id='b'")
                    .bind(path.to_str().unwrap())
                    .bind(size as i64)
                    .execute(&state.pools.writer)
                    .await
                    .unwrap();
            } else {
                sqlx::query(
                    "INSERT INTO book(id,name,path,library_id,series_id,number,file_size,file_last_modified)
                    VALUES (?,?,?,'l','s',?,?,'2026-01-01T00:00:00Z')",
                )
                .bind(id)
                .bind(id)
                .bind(path.to_str().unwrap())
                .bind(index as i64)
                .bind(size as i64)
                .execute(&state.pools.writer)
                .await
                .unwrap();
                sqlx::query("INSERT INTO readlist_book VALUES ('r',?,?)")
                    .bind(id)
                    .bind(index as i64)
                    .execute(&state.pools.writer)
                    .await
                    .unwrap();
            }
        }
        sqlx::query("UPDATE readlist SET book_count=3 WHERE id='r'")
            .execute(&state.pools.writer)
            .await
            .unwrap();
        let app = build_app_router(state);
        let response = request(
            &app,
            Method::GET,
            "/api/v1/readlists/r/file",
            basic("reader@example.invalid"),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/zip");
        let mut body = response.into_body();
        let mut total = 0;
        while let Some(frame) = body.frame().await {
            let bytes = frame.unwrap().into_data().unwrap();
            assert!(bytes.len() <= 256 * 1024);
            total += bytes.len() as u64;
        }
        assert!(
            (size * 3 + 1..size * 3 + 4096).contains(&total),
            "archive received {total} bytes"
        );
        return;
    }

    let peak = |mib: &str| {
        let mut time = Command::new("/usr/bin/time");
        let m = if cfg!(target_os = "macos") {
            "-l"
        } else {
            "-v"
        };
        let out = time
            .arg(m)
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "w3_readlist_zip_has_bounded_process_rss",
                "--nocapture",
            ])
            .env(SIZE_KEY, mib)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        if cfg!(target_os = "macos") {
            stderr
                .lines()
                .find(|l| l.contains("maximum resident set size"))
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap()
        } else {
            stderr
                .lines()
                .find(|l| l.contains("Maximum resident set size"))
                .unwrap()
                .split_whitespace()
                .last()
                .unwrap()
                .parse::<u64>()
                .unwrap()
                * 1024
        }
    };
    let small = peak("2");
    let large = peak("192");
    println!("w3_zip_peak_rss_bytes: 3x2MiB={small}, 3x192MiB={large}");
    assert!(large <= small + 32 * 1024 * 1024);
}

#[tokio::test]
async fn w3_readlist_zip_keeps_positions_and_excludes_inaccessible_or_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    let private_path = dir.path().join("private.cbz");
    fs::write(&private_path, b"private fixture").unwrap();
    sqlx::raw_sql(
        "UPDATE user SET shared_all_libraries=0 WHERE id='u';
         INSERT INTO user_library_access VALUES('u','l');
         INSERT INTO library(id,name,root) VALUES('private','Private','/fixture');
         INSERT INTO series(id,library_id,name,path,file_last_modified)
             VALUES('private-series','private','Private','/fixture','2026-01-01T00:00:00Z');
         UPDATE readlist_book SET position=1 WHERE readlist_id='r';
         UPDATE readlist SET book_count=3 WHERE id='r';",
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    for (id, library, series, path, position) in [
        ("hidden", "private", "private-series", private_path, 0),
        ("missing", "l", "s", dir.path().join("missing.cbz"), 2),
    ] {
        sqlx::query(
            "INSERT INTO book(id,name,library_id,series_id,path,file_last_modified)
            VALUES(?,?,?,?,?,'2026-01-01T00:00:00Z')",
        )
        .bind(id)
        .bind(id)
        .bind(library)
        .bind(series)
        .bind(path.to_str().unwrap())
        .execute(&state.pools.writer)
        .await
        .unwrap();
        sqlx::query("INSERT INTO readlist_book VALUES('r',?,?)")
            .bind(id)
            .bind(position)
            .execute(&state.pools.writer)
            .await
            .unwrap();
    }
    let app = build_app_router(state);
    let response = request(
        &app,
        Method::GET,
        "/api/v1/readlists/r/file",
        basic("reader@example.invalid"),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let mut zip = zip::ZipArchive::new(Cursor::new(body)).unwrap();
    assert_eq!(zip.len(), 1);
    let mut entry = zip.by_index(0).unwrap();
    assert_eq!(entry.name().unwrap(), "2 - issue.cbz");
    assert_eq!(entry.compression(), zip::CompressionMethod::Stored);
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).unwrap();
    assert_eq!(
        bytes,
        fs::read(dir.path().join("books/Series/issue.cbz")).unwrap()
    );
}

#[tokio::test]
async fn w4_locked_metadata_survives_scan_and_reindexes_search() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    w3_admin(&state).await;
    let app = build_app_router(state.clone());
    let search = |term: &str| format!("/api/rr/v1/search?q={term}");
    let json_get = |path: String| {
        let app = &app;
        async move {
            request(
                app,
                Method::GET,
                &path,
                basic("reader@example.invalid"),
                None,
            )
            .await
        }
    };
    let results = |value: Value| value["content"].as_array().unwrap().len();
    let old = json_get(search("issue")).await;
    assert_eq!(results(json_body(old).await), 1);
    assert_eq!(
        request(
            &app,
            Method::PATCH,
            "/api/v1/books/b/metadata",
            basic("reader@example.invalid"),
            Some(
                json!({"title":"Zymurgy","titleLock":true,"summary":"manual summary",
                         "authors":[{"name":"New Author","role":"writer"}],
                         "tags":["W4"],"releaseDate":"2026-01-20"})
            ),
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        results(json_body(json_get(search("zymurgy")).await).await),
        1
    );
    // The filename is also indexed. Give the original title its own search term.
    let document: String =
        sqlx::query_scalar("SELECT document FROM rr_book_search_document WHERE book_id='b'")
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    assert!(document.contains("Zymurgy"));
    let aggregate: (String, String, String) = sqlx::query_as(
        "SELECT summary,authors_json,tags_json FROM series_book_metadata_aggregation WHERE series_id='s'"
    ).fetch_one(&state.pools.reader).await.unwrap();
    assert_eq!(aggregate.0, "manual summary");
    assert!(aggregate.1.contains("New Author"));
    assert_eq!(aggregate.2, "[\"w4\"]");

    let response = request(
        &app,
        Method::PATCH,
        "/api/v1/books/b/metadata",
        basic("reader@example.invalid"),
        Some(json!({"title":"Quincunx"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        results(json_body(json_get(search("zymurgy")).await).await),
        0
    );

    let archive = dir.path().join("books/Series/issue.cbz");
    assert!(Command::new("python3").args(["-c",
        "import sys, zipfile\nwith zipfile.ZipFile(sys.argv[1], 'a') as z: z.writestr('ComicInfo.xml', '<ComicInfo><Title>Provider title</Title><Summary>Provider summary</Summary></ComicInfo>')"
    ]).arg(&archive).status().unwrap().success());
    state.jobs.request_scan("l", true).await.unwrap();
    while state
        .jobs
        .run_once(|claim| state.scanner.execute(claim))
        .await
        .unwrap()
    {}
    let metadata = json_body(json_get("/api/v1/books/b".into()).await).await;
    assert_eq!(metadata["metadata"]["title"], "Quincunx");
    assert_eq!(metadata["metadata"]["titleLock"], true);
    assert_eq!(metadata["metadata"]["summary"], "Provider summary");
    assert_eq!(
        results(json_body(json_get(search("quincunx")).await).await),
        1
    );
}

#[tokio::test]
async fn metadata_can_be_edited_before_the_metadata_worker_has_run() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    w3_admin(&state).await;
    let app = build_app_router(state.clone());
    let edits = [
        ("/api/v1/series/s/metadata", json!({"status":"ENDED"})),
        ("/api/v1/books/b/metadata", json!({"title":"Early"})),
        ("/api/v1/books/metadata", json!({"b":{"title":"Early"}})),
    ];
    for (path, body) in edits {
        for delete in ["DELETE FROM series_metadata", "DELETE FROM book_metadata"] {
            sqlx::query(delete)
                .execute(&state.pools.writer)
                .await
                .unwrap();
        }
        let response = request(
            &app,
            Method::PATCH,
            path,
            basic("reader@example.invalid"),
            Some(body),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "{path}");
    }
    let title: String = sqlx::query_scalar("SELECT title FROM book_metadata WHERE book_id='b'")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(title, "Early");
    for path in [
        "/api/v1/series/nope/metadata",
        "/api/v1/books/nope/metadata",
    ] {
        let response = request(
            &app,
            Method::PATCH,
            path,
            basic("reader@example.invalid"),
            Some(json!({"title":"x"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn w4_bulk_book_metadata_deserialization_failure_preserves_all_books() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    w3_admin(&state).await;
    let app = build_app_router(state);
    let credentials = || basic("reader@example.invalid");
    let book = || request(&app, Method::GET, "/api/v1/books/b", credentials(), None);
    let before = json_body(book().await).await;
    let response = request(
        &app,
        Method::PATCH,
        "/api/v1/books/metadata",
        credentials(),
        Some(json!({"b":{"title":"Should not write"},"absent":{"numberSort":{}}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_body(book().await).await["metadata"],
        before["metadata"]
    );
    let response = request(
        &app,
        Method::PATCH,
        "/api/v1/books/metadata",
        credentials(),
        Some(json!({"b":{"title":"Updated"},"absent":{"title":"Ignored"}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        json_body(book().await).await["metadata"]["title"],
        "Updated"
    );
}

#[tokio::test]
async fn w4_progress_includes_hidden_book_and_preserves_completed_timestamp() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    let pools = state.pools.clone();
    sqlx::query("UPDATE user_book_state SET hidden=1 WHERE book_id='b' AND user_id='u'")
        .execute(&pools.writer)
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO book(id,series_id,library_id,name,path,file_last_modified,deleted_at)
         VALUES ('removed','s','l','Removed','/removed','2026-01-01','2026-01-02');
         INSERT INTO media(book_id,page_count) VALUES ('removed',42);
         INSERT INTO read_progress(book_id,user_id,page) VALUES ('removed','u',2),('b','v',2);",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    let app = build_app_router(state);
    let update = |method, email| {
        request(
            &app,
            method,
            "/api/v1/series/s/read-progress",
            basic(email),
            None,
        )
    };
    assert_eq!(
        update(Method::POST, "other@example.invalid").await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update(Method::POST, "reader@example.invalid")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let progress = || {
        sqlx::query_as::<_, (i64, bool, String)>(
            "SELECT page,completed,read_at FROM read_progress WHERE book_id='b' AND user_id='u'",
        )
        .fetch_optional(&pools.reader)
    };
    let completed = progress().await.unwrap().unwrap();
    assert_eq!((completed.0, completed.1), (3, true));
    assert_ne!(completed.2, TS);
    assert_eq!(
        update(Method::POST, "reader@example.invalid")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(progress().await.unwrap(), Some(completed));
    assert_eq!(
        update(Method::DELETE, "reader@example.invalid")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(progress().await.unwrap(), None);
    let preserved: Vec<(String, String, i64, bool)> =
        sqlx::query_as("SELECT book_id,user_id,page,completed FROM read_progress ORDER BY book_id")
            .fetch_all(&pools.reader)
            .await
            .unwrap();
    assert_eq!(
        preserved,
        vec![
            ("b".into(), "v".into(), 2, false),
            ("removed".into(), "u".into(), 2, false)
        ]
    );
}

#[tokio::test]
#[ignore = "requires the actual libvips shared library"]
async fn w4_thumbnail_sources_switch_and_invalidate_cover() {
    let dir = tempfile::tempdir().unwrap();
    let (state, png, _) = fixture(dir.path()).await;
    w3_admin(&state).await;
    let sidecar = dir.path().join("sidecar.png");
    fs::write(&sidecar, &png).unwrap();
    for (kind, owner) in [("book", "b"), ("series", "s")] {
        sqlx::query(&format!(
            "INSERT INTO {kind}_artwork VALUES (?,?,?,'image/png',1,1)"
        ))
        .bind(owner)
        .bind(sidecar.to_str().unwrap())
        .bind(png.len() as i64)
        .execute(&state.pools.writer)
        .await
        .unwrap();
    }
    let app = build_app_router(state.clone());
    let mut uploaded = png.clone();
    uploaded.extend_from_slice(b"uploaded");
    for base in ["/api/v1/books/b", "/api/v1/series/s"] {
        let list = format!("{base}/thumbnails");
        let cover = format!("{base}/thumbnail");
        let call = |method, path: String| {
            let app = &app;
            async move { request(app, method, &path, basic("reader@example.invalid"), None).await }
        };
        let first = call(Method::GET, cover.clone()).await;
        let first_tag = first.headers()[header::ETAG].clone();
        let added = w3_upload(&app, &list, &uploaded, false).await;
        assert_eq!(added.status(), StatusCode::OK);
        let added = json_body(added).await;
        let response = call(Method::GET, list.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let entries = json_body(response).await;
        let entries = entries.as_array().unwrap();
        let sources: &[_] = if base.contains("/series/") {
            &["SIDECAR", "USER_UPLOADED"]
        } else {
            &["GENERATED", "SIDECAR", "USER_UPLOADED"]
        };
        assert_eq!(entries.len(), sources.len());
        for &kind in sources {
            let item = entries.iter().find(|item| item["type"] == kind).unwrap();
            let path = format!("{list}/{}", item["id"].as_str().unwrap());
            assert_eq!(
                call(Method::GET, path.clone()).await.status(),
                StatusCode::OK
            );
            if kind == "USER_UPLOADED" {
                assert_eq!(item, &added);
                assert_eq!(
                    call(Method::PUT, format!("{path}/selected")).await.status(),
                    StatusCode::ACCEPTED
                );
                let (auth, credential) = basic("reader@example.invalid");
                let image = app
                    .clone()
                    .oneshot(
                        Request::get(&cover)
                            .header(auth, credential)
                            .header(header::IF_NONE_MATCH, &first_tag)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(image.status(), StatusCode::OK);
                assert_ne!(image.headers()[header::ETAG], first_tag);
                assert_eq!(image.headers()[header::CACHE_CONTROL], "private, no-cache");
                assert_eq!(
                    image
                        .into_body()
                        .collect()
                        .await
                        .unwrap()
                        .to_bytes()
                        .as_ref(),
                    uploaded
                );
                assert_eq!(
                    call(Method::DELETE, path).await.status(),
                    StatusCode::ACCEPTED
                );
            } else {
                assert_eq!(
                    call(Method::DELETE, path.clone()).await.status(),
                    StatusCode::BAD_REQUEST
                );
                assert_eq!(
                    call(Method::PUT, format!("{path}/selected")).await.status(),
                    StatusCode::ACCEPTED
                );
                let image = call(Method::GET, cover.clone()).await;
                assert_eq!(image.status(), StatusCode::OK);
                assert_ne!(image.headers()[header::ETAG], first_tag);
            }
        }
    }
    sqlx::query("DELETE FROM series_artwork WHERE series_id='s'")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    sqlx::query("UPDATE catalog_thumbnail_choice SET source='GENERATED' WHERE owner_kind='series'")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    let selected = w3_upload(&app, "/api/v1/books/b/thumbnails", &uploaded, true).await;
    assert_eq!(selected.status(), StatusCode::OK);
    let account = || basic("reader@example.invalid");
    let cover = request(
        &app,
        Method::GET,
        "/api/v1/series/s/thumbnail",
        account(),
        None,
    )
    .await;
    assert_eq!(cover.status(), StatusCode::OK);
    assert_eq!(
        cover
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .as_ref(),
        uploaded
    );
    for (method, path) in [
        (Method::GET, "/api/v1/series/s/thumbnails/generated-s"),
        (
            Method::PUT,
            "/api/v1/series/s/thumbnails/generated-s/selected",
        ),
        (Method::DELETE, "/api/v1/series/s/thumbnails/generated-s"),
    ] {
        assert_eq!(
            request(&app, method, path, account(), None).await.status(),
            StatusCode::NOT_FOUND
        );
    }
}

#[tokio::test]
async fn w4_imports_only_uploaded_book_and_series_thumbnails() {
    let dir = tempfile::tempdir().unwrap();
    let (state, png, mut opts) = fixture(dir.path()).await;
    state.pools.close().await;
    let mut source =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&opts.source))
            .await
            .unwrap();
    for (kind, owner) in [("book", "b"), ("series", "s")] {
        sqlx::raw_sql(&format!(
            "CREATE TABLE thumbnail_{kind} (id TEXT PRIMARY KEY, {kind}_id TEXT, thumbnail BLOB, type TEXT, selected INTEGER,
             media_type TEXT, file_size INTEGER, width INTEGER, height INTEGER, created_date TEXT, last_modified_date TEXT);"
        )).execute(&mut source).await.unwrap();
        for (typ, selected) in [
            ("USER_UPLOADED", true),
            ("GENERATED", false),
            ("SIDECAR", false),
        ] {
            sqlx::query(&format!(
                "INSERT INTO thumbnail_{kind} VALUES (?,?,?,?,?,'image/png',?,1,1,?7,?7)"
            ))
            .bind(format!("{kind}-{typ}"))
            .bind(owner)
            .bind(&png)
            .bind(typ)
            .bind(selected)
            .bind(png.len() as i64)
            .bind(TS)
            .execute(&mut source)
            .await
            .unwrap();
        }
    }
    source.close().await.unwrap();
    opts.target = dir.path().join("with-posters.sqlite");
    let options = || ImportOptions {
        source: opts.source.clone(),
        target: opts.target.clone(),
        data_dir: opts.data_dir.clone(),
        path_rewrite: opts.path_rewrite.clone(),
        owner_id: opts.owner_id.clone(),
    };
    assert_eq!(
        import(options()).await.unwrap().counts["custom_thumbnails"],
        2
    );
    assert!(import(options()).await.unwrap().already_imported);
    let mut cfg = AppConfig::default();
    cfg.database.path = opts.target.clone();
    cfg.storage.data_dir = opts.data_dir.clone();
    let pools = DbPools::connect(&cfg.database).await.unwrap();
    // Simulate a W3 receipt for this exact snapshot. The already copied bytes
    // must be reused without rewriting or importing other kinds again.
    sqlx::raw_sql(
        "DELETE FROM custom_thumbnail; UPDATE komga_import_receipt SET thumbnails_imported=1",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    let backfill = import(options()).await.unwrap();
    assert!(backfill.already_imported);
    assert_eq!(backfill.counts["custom_thumbnails"], 2);

    let rows: Vec<(String, String, String, bool)> = sqlx::query_as(
        "SELECT id,owner_kind,owner_id,selected FROM custom_thumbnail ORDER BY owner_kind",
    )
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            ("book-USER_UPLOADED".into(), "book".into(), "b".into(), true),
            (
                "series-USER_UPLOADED".into(),
                "series".into(),
                "s".into(),
                true
            ),
        ]
    );
    let app = build_app_router(AppState::new(cfg, pools));
    for (base, id) in [
        ("books/b", "book-USER_UPLOADED"),
        ("series/s", "series-USER_UPLOADED"),
    ] {
        for path in [
            format!("/api/v1/{base}/thumbnail"),
            format!("/api/v1/{base}/thumbnails/{id}"),
        ] {
            let response = request(
                &app,
                Method::GET,
                &path,
                basic("reader@example.invalid"),
                None,
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK, "{id}");
            assert_eq!(
                response
                    .into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .as_ref(),
                png
            );
        }
    }
}

#[tokio::test]
async fn w5_library_mutations_validate_queue_and_preserve_archive() {
    let dir = tempfile::tempdir().unwrap();
    let (state, png, _) = fixture(dir.path()).await;
    w3_admin(&state).await;
    let app = build_app_router(state.clone());
    let call = |method, path: String, payload| {
        let app = &app;
        async move { request(app, method, &path, basic("reader@example.invalid"), payload).await }
    };
    let archive = dir.path().join("books/Series/issue.cbz");
    let before = fs::read(&archive).unwrap();
    let new_root = dir.path().join("new shelf");
    fs::create_dir(&new_root).unwrap();
    let path = "/api/v1/libraries";
    for (name, root) in [
        (" ", new_root.clone()),
        ("Library", new_root.clone()),
        ("Missing", new_root.join("missing")),
        ("File", archive.clone()),
        ("Child", dir.path().join("books/Series")),
        ("Parent", dir.path().to_owned()),
    ] {
        let response = call(
            Method::POST,
            path.into(),
            Some(json!({"name":name,"root":root})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let new = call(
        Method::POST,
        path.into(),
        Some(json!({"name":"New","root":new_root})),
    )
    .await;
    assert_eq!(new.status(), StatusCode::OK);
    let new = json_body(new).await;
    assert_eq!(new["scanInterval"], "EVERY_6H");
    assert_eq!(new["scanPdf"], true);
    assert_eq!(new["scanEpub"], true);
    let id = new["id"].as_str().unwrap();
    let item = format!("{path}/{id}");
    let scan_generation = || async {
        sqlx::query_scalar::<_, i64>("SELECT generation FROM job WHERE key=?")
            .bind(format!("scan_library:{id}"))
            .fetch_one(&state.pools.reader)
            .await
            .unwrap()
    };
    assert_eq!(scan_generation().await, 1);
    assert_eq!(
        call(Method::PUT, item.clone(), Some(json!({"name":"Renamed"})))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(scan_generation().await, 1);
    assert_eq!(
        call(
            Method::PATCH,
            item.clone(),
            Some(json!({
                "scanDirectoryExclusions":["tmp","tmp"], "oneshotsDirectory":"Singles",
                "repairExtensions":true,"convertToCbz":true
            }))
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(scan_generation().await, 2);
    let row = json_body(call(Method::GET, item.clone(), None).await).await;
    assert_eq!(row["scanDirectoryExclusions"], json!(["tmp"]));
    assert_eq!(row["oneshotsDirectory"], "Singles");
    assert_eq!(row["repairExtensions"], true);
    assert_eq!(row["convertToCbz"], true);
    assert_eq!(
        call(
            Method::PATCH,
            item,
            Some(json!({
                "scanDirectoryExclusions": null, "oneshotsDirectory":null
            }))
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(scan_generation().await, 3);
    let poster = w3_upload(&app, "/api/v1/books/b/thumbnails", &png, true).await;
    assert_eq!(poster.status(), StatusCode::OK);
    let thumbnail: komga_db::custom_thumbnail::CustomThumbnail =
        sqlx::query_as("SELECT * FROM custom_thumbnail WHERE owner_kind='book' AND owner_id='b'")
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    let thumbnail_path = thumbnail.path(&state.config.storage.data_dir).unwrap();
    assert!(thumbnail_path.is_file());
    assert_eq!(
        call(Method::DELETE, format!("{path}/l"), None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(Method::GET, format!("{path}/l"), None).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(fs::read(archive).unwrap(), before);
    assert!(!thumbnail_path.exists());
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM book WHERE id='b')")
            .fetch_one(&state.pools.reader)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn w5_tasks_deduplicate_and_clear_only_queued_work() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    w3_admin(&state).await;
    let app = build_app_router(state.clone());
    let call = |method, path| request(&app, method, path, basic("reader@example.invalid"), None);
    for (method, path) in [
        (Method::POST, "/api/v1/libraries/l/scan?deep=true"),
        (Method::POST, "/api/v1/libraries/l/scan"),
        (Method::POST, "/api/v1/libraries/l/analyze"),
        (Method::POST, "/api/v1/libraries/l/metadata/refresh"),
        (Method::POST, "/api/v1/libraries/l/empty-trash"),
        (Method::POST, "/api/v1/books/b/analyze"),
        (Method::POST, "/api/v1/books/b/metadata/refresh"),
        (Method::POST, "/api/v1/series/s/analyze"),
        (Method::POST, "/api/v1/series/s/metadata/refresh"),
        (
            Method::PUT,
            "/api/v1/books/thumbnails?for_bigger_result_only=true",
        ),
    ] {
        assert_eq!(
            call(method, path).await.status(),
            StatusCode::ACCEPTED,
            "{path}"
        );
    }
    let rows: Vec<(String, bool, i64)> =
        sqlx::query_as("SELECT kind, deep, generation FROM job ORDER BY kind")
            .fetch_all(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(
        rows,
        [
            ("analyze_book".into(), true, 3),
            ("empty_trash".into(), false, 1),
            ("refresh_book".into(), false, 3),
            ("refresh_series".into(), true, 2),
            ("regenerate_thumbnails".into(), true, 1),
            ("scan_library".into(), true, 2),
        ]
    );
    assert!(
        state
            .jobs
            .run_once(|claim| async move {
                assert_eq!(
                    claim.task,
                    komga_jobs::Task::ScanLibrary {
                        library_id: "l".into(),
                        deep: true
                    }
                );
                let response = call(Method::DELETE, "/api/v1/tasks").await;
                assert_eq!(response.status(), StatusCode::OK);
                assert_eq!(json_body(response).await, 5);
                let owned: i64 =
                    sqlx::query_scalar("SELECT count(*) FROM job WHERE owner IS NOT NULL")
                        .fetch_one(&state.pools.reader)
                        .await
                        .unwrap();
                assert_eq!(owned, 1);
                Ok(())
            })
            .await
            .unwrap()
    );
    let response = call(Method::DELETE, "/api/v1/tasks").await;
    assert_eq!(json_body(response).await, 0);
}

#[tokio::test]
async fn w5_settings_import_update_and_announcements_are_persistent() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, mut options) = fixture(dir.path()).await;
    state.pools.close().await;
    let mut source =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&options.source))
            .await
            .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE SERVER_SETTINGS (KEY TEXT PRIMARY KEY, VALUE TEXT NOT NULL);
         INSERT INTO SERVER_SETTINGS VALUES ('REMEMBER_ME_DURATION','20'),('SERVER_PORT','12000');
         CREATE TABLE ANNOUNCEMENTS_READ (USER_ID TEXT, ANNOUNCEMENT_ID TEXT);
         INSERT INTO ANNOUNCEMENTS_READ VALUES ('u','imported');",
    )
    .execute(&mut source)
    .await
    .unwrap();
    source.close().await.unwrap();
    options.target = dir.path().join("with-settings.sqlite");
    let mut config = (*state.config).clone();
    config.database.path = options.target.clone();
    import(options).await.unwrap();
    let pools = DbPools::connect(&config.database).await.unwrap();
    let app_state = AppState::new(config, pools);
    w3_admin(&app_state).await;
    let app = build_app_router(app_state.clone());
    let call = |method, path, payload| {
        request(&app, method, path, basic("reader@example.invalid"), payload)
    };
    let settings = "/api/v1/settings";
    let response = call(Method::GET, settings, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["rememberMeDurationDays"], 20);
    assert_eq!(body["serverPort"]["databaseSource"], 12000);
    let response = call(Method::PATCH, settings, Some(json!({
        "serverPort":null,"thumbnailSize":"LARGE","deleteEmptyCollections":true,"renewRememberMeKey":true
    }))).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let key = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT value FROM server_setting WHERE key='REMEMBER_ME_KEY'",
        )
        .fetch_one(&app_state.pools.reader)
        .await
        .unwrap()
    };
    let previous = key().await;
    assert_eq!(previous.len(), 32);
    let response = call(
        Method::PATCH,
        settings,
        Some(json!({"renewRememberMeKey":true})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_ne!(previous, key().await);
    let reopened = build_app_router(AppState::new(
        (*app_state.config).clone(),
        app_state.pools.clone(),
    ));
    let result = json_body(
        request(
            &reopened,
            Method::GET,
            settings,
            basic("reader@example.invalid"),
            None,
        )
        .await,
    )
    .await;
    assert_eq!(result["thumbnailSize"], "LARGE");
    assert_eq!(result["deleteEmptyCollections"], true);
    assert_eq!(result["serverPort"]["databaseSource"], Value::Null);
    let result = json_body(
        request(
            &app,
            Method::GET,
            settings,
            basic("other@example.invalid"),
            None,
        )
        .await,
    )
    .await;
    assert_eq!(result, json!({"maxUploadFileSizeBytes":1048576}));
    for ids in [json!(["marked", "marked"]), json!(["marked", "second"])] {
        assert_eq!(
            call(Method::PUT, "/api/v1/announcements", Some(ids))
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    let read: Vec<String> = sqlx::query_scalar(
        "SELECT announcement_id FROM announcements_read WHERE user_id='u' ORDER BY announcement_id",
    )
    .fetch_all(&app_state.pools.reader)
    .await
    .unwrap();
    assert_eq!(read, ["imported", "marked", "second"]);

    sqlx::query("INSERT INTO collection(id,name) VALUES ('empty','Empty')")
        .execute(&app_state.pools.writer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO readlist(id,name) VALUES ('empty','Empty')")
        .execute(&app_state.pools.writer)
        .await
        .unwrap();
    assert_eq!(
        call(Method::POST, "/api/v1/libraries/l/empty-trash", None)
            .await
            .status(),
        StatusCode::ACCEPTED
    );
    assert!(
        app_state
            .jobs
            .run_once(|claim| app_state.execute_job(claim))
            .await
            .unwrap()
    );
    let empty_groups: (bool, bool) = sqlx::query_as(
        "SELECT EXISTS(SELECT 1 FROM collection WHERE id='empty'), EXISTS(SELECT 1 FROM readlist WHERE id='empty')",
    ).fetch_one(&app_state.pools.reader).await.unwrap();
    assert_eq!(empty_groups, (false, true));
}

#[cfg(unix)]
#[tokio::test]
async fn w5_filesystem_lists_only_visible_directories_with_upstream_link_semantics() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    w3_admin(&state).await;
    let listing = dir.path().join("listing");
    fs::create_dir_all(listing.join("Normal")).unwrap();
    fs::create_dir(listing.join(".Hidden")).unwrap();
    fs::write(listing.join("book.cbz"), b"never served").unwrap();
    std::os::unix::fs::symlink(dir.path().join("books"), listing.join("Alias")).unwrap();
    let app = build_app_router(state);
    let call = |path: Value| {
        request(
            &app,
            Method::POST,
            "/api/v1/filesystem",
            basic("reader@example.invalid"),
            Some(json!({"path":path,"showFiles":true})),
        )
    };
    let response = call(json!(listing)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let result = json_body(response).await;
    assert_eq!(result["files"], json!([]));
    assert_eq!(
        result["directories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Alias", "Normal"]
    );
    let response = call(json!(listing.join("Alias"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let result = json_body(response).await;
    assert_eq!(
        result["directories"][0]["path"],
        json!(listing.join("Alias/Series"))
    );
    assert_eq!(
        call(json!(listing.join("missing/unknown"))).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(json!("../relative")).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
#[ignore = "requires the actual libvips shared library"]
async fn w5_bulk_thumbnail_job_generates_the_service_cache() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    w3_admin(&state).await;
    let app = build_app_router(state.clone());
    let archive = dir.path().join("books/Series/issue.cbz");
    let before = fs::read(&archive).unwrap();
    let response = request(
        &app,
        Method::PUT,
        "/api/v1/books/thumbnails?for_bigger_result_only=true",
        basic("reader@example.invalid"),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let index = state.config.storage.cache_dir.join("images-v1/lru.sqlite");
    assert!(!index.exists());
    assert!(
        state
            .jobs
            .run_once(|claim| state.execute_job(claim))
            .await
            .unwrap()
    );
    assert!(!index.exists());
    assert!(
        state
            .jobs
            .run_once(|claim| state.execute_job(claim))
            .await
            .unwrap()
    );
    assert!(
        !state
            .jobs
            .run_once(|claim| state.execute_job(claim))
            .await
            .unwrap()
    );
    let mut db = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(index))
        .await
        .unwrap();
    let entries: i64 = sqlx::query_scalar("SELECT count(*) FROM entry")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(entries, 1);
    assert_eq!(fs::read(archive).unwrap(), before);
}

#[tokio::test]
async fn m5b1_opds_auth_document_and_host_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, _, _) = fixture(dir.path()).await;
    std::sync::Arc::make_mut(&mut state.config)
        .oauth2
        .public_url = Some("https://reader.example.invalid".into());
    let app = build_app_router(state);
    let reply = request(
        &app,
        Method::GET,
        "/opds/v2/catalog",
        ("Host".into(), "forged.example.invalid".into()),
        None,
    )
    .await;
    assert_eq!(reply.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        reply.headers()[header::WWW_AUTHENTICATE],
        "Basic realm=\"Realm\""
    );
    let auth: Value =
        serde_json::from_slice(&reply.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(auth["id"], "https://reader.example.invalid/opds/v2/auth");
    assert_eq!(auth["authentication"][0]["labels"]["login"], "Email");
    let reply = request(
        &app,
        Method::GET,
        "/opds/v2/series/s?page=0&size=1",
        basic("reader@example.invalid"),
        None,
    )
    .await;
    assert_eq!(reply.status(), StatusCode::OK);
    let feed = json_body(reply).await;
    assert_eq!(feed["metadata"]["title"], "Series");
    assert_eq!(feed["metadata"]["currentPage"], 1);
    assert_eq!(feed["publications"][0]["metadata"]["title"], "issue");
}

#[tokio::test]
async fn m5b1_koreader_upload_updates_both_reading_interfaces() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _, _) = fixture(dir.path()).await;
    let key = format!("{:032x}", rand::random::<u128>());
    sqlx::query("INSERT INTO user_role(user_id,role) VALUES ('u','KOREADER_SYNC')")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO api_key(id,user_id,key_hash,comment) VALUES ('ko','u',?,'fixture')")
        .bind(komga_server::auth::sha512_hex(&key))
        .execute(&state.pools.writer)
        .await
        .unwrap();
    let hash = "d41d8cd98f00b204e9800998ecf8427e";
    let reader = state.auth_repo.find_by_id("u").await.unwrap().unwrap().user;
    let mut events = state.events.subscribe(reader, None).unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT file_hash_koreader FROM book WHERE id='b'")
            .fetch_one(&state.pools.reader)
            .await
            .unwrap(),
        hash
    );
    let other_key = format!("{:032x}", rand::random::<u128>());
    sqlx::query("INSERT INTO user_role(user_id,role) VALUES ('v','KOREADER_SYNC')")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO api_key(id,user_id,key_hash,comment) VALUES ('ko-other','v',?,'fixture')",
    )
    .bind(komga_server::auth::sha512_hex(&other_key))
    .execute(&state.pools.writer)
    .await
    .unwrap();
    let app = build_app_router(state);
    let credential = || ("x-auth-user".into(), key.clone());
    let path = "/koreader/syncs/progress";
    assert_eq!(
        request(
            &app,
            Method::GET,
            "/koreader/users/auth",
            credential(),
            None
        )
        .await
        .status(),
        StatusCode::OK
    );
    let uploaded = json!({"document":hash,"percentage":0.6,"progress":"2",
        "device":"Fixture reader","device_id":"fixture-device"});
    assert_eq!(
        request(
            &app,
            Method::PUT,
            path,
            credential(),
            Some(uploaded.clone())
        )
        .await
        .status(),
        StatusCode::OK
    );
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.name, "ReadProgressChanged");
    assert_eq!(event.data["bookId"], "b");
    assert_eq!(
        request(
            &app,
            Method::GET,
            &format!("{path}/{hash}"),
            ("X-Auth-User".into(), other_key.clone()),
            None
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(
            &app,
            Method::PUT,
            path,
            ("X-Auth-User".into(), other_key),
            Some(uploaded.clone())
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let reply = request(
        &app,
        Method::GET,
        &format!("{path}/{hash}"),
        credential(),
        None,
    )
    .await;
    assert_eq!(reply.status(), StatusCode::OK);
    let mut downloaded = uploaded;
    downloaded["percentage"] = json!(0.6666667);
    assert_eq!(json_body(reply).await, downloaded);
    let book = request(
        &app,
        Method::GET,
        "/api/v1/books/b",
        basic("reader@example.invalid"),
        None,
    )
    .await;
    assert_eq!(json_body(book).await["readProgress"]["page"], 2);
    let progression = request(
        &app,
        Method::GET,
        "/api/v1/books/b/progression",
        basic("reader@example.invalid"),
        None,
    )
    .await;
    assert_eq!(
        json_body(progression).await["locator"]["locations"]["position"],
        2
    );
}

#[tokio::test]
async fn kobo_import_keeps_sync_points_and_tombstones_without_enabling_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("kobo-legacy.sqlite");
    let target = dir.path().join("kobo.sqlite");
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
    sqlx::raw_sql(
        "INSERT INTO user(id,email,password) VALUES ('reader','offline@example.invalid','!');
         CREATE TABLE server_settings(key,value);
         INSERT INTO server_settings(key,value) VALUES ('KOBO_PROXY','true');
         CREATE TABLE sync_point(id,user_id,api_key_id,created_date);
         CREATE TABLE sync_point_book(sync_point_id,book_id,book_created_date,book_last_modified_date,
              book_file_last_modified,book_file_size,book_file_hash,book_metadata_last_modified_date,
              book_read_progress_last_modified_date,book_thumbnail_id,synced);
         CREATE TABLE sync_point_book_removed_synced(sync_point_id,book_id);
         CREATE TABLE sync_point_readlist(sync_point_id,readlist_id,readlist_name,
              readlist_created_date,readlist_last_modified_date,synced);
         CREATE TABLE sync_point_readlist_book(sync_point_id,readlist_id,book_id);
         CREATE TABLE sync_point_readlist_removed_synced(sync_point_id,readlist_id);
         INSERT INTO sync_point VALUES ('legacy-point','reader','device-id','2026-01-02 03:04:05.000');
         INSERT INTO sync_point_book VALUES ('legacy-point','missing-file','2026-01-02 03:04:05.000',
             '2026-01-03 00:00:00','2026-01-02 03:04:05.000',7,'tag','2026-01-03 00:00:00',
             NULL,'thumbnail-id',1);
         INSERT INTO sync_point_book_removed_synced VALUES ('legacy-point','already-deleted');
         INSERT INTO sync_point_readlist VALUES ('legacy-point','deck','Deck','2026-01-03 00:00:00','2026-01-03 00:00:00',1);
         INSERT INTO sync_point_readlist_book VALUES ('legacy-point','deck','missing-file');
         INSERT INTO sync_point_readlist_removed_synced VALUES ('legacy-point','old-deck');",
    ).execute(&mut db).await.unwrap();
    db.close().await.unwrap();
    let options = ImportOptions {
        source,
        target: target.clone(),
        data_dir: dir.path().join("import-data"),
        path_rewrite: None,
        owner_id: None,
    };
    assert!(!import(options).await.unwrap().already_imported);
    let db = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(target))
        .await
        .unwrap();
    let mut db = db;
    let row: (String, String, String, String, bool) = sqlx::query_as(
        "SELECT p.id,p.api_key_id,b.book_created_date,b.book_thumbnail_id,b.synced
         FROM sync_point p JOIN sync_point_book b ON b.sync_point_id=p.id",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "legacy-point".into(),
            "device-id".into(),
            "2026-01-02T03:04:05.000Z".into(),
            "thumbnail-id".into(),
            true
        )
    );
    let state: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM sync_point_book_removed_synced),
                (SELECT count(*) FROM sync_point_readlist_book),
                (SELECT count(*) FROM sync_point_readlist_removed_synced),
                (SELECT count(*) FROM server_setting WHERE key='KOBO_PROXY')",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(state, (1, 1, 1, 0));
}
