use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::{Router, response::Response};
use http_body_util::BodyExt;
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_server::{
    AppState,
    auth::{SESSION_COOKIE_NAME, sha256_hex, sha512_hex},
    build_app_router,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const READER: &str = "fixture-reader-key";
const OTHER: &str = "fixture-other-key";
const SESSION: &str = "fixture-reader-session-cookie";
const BOOK: &str = "/api/rr/v1/books/b/state";
const SERIES: &str = "/api/rr/v1/series/s/state";
const PREFS: &str = "/api/rr/v1/preferences";
const PINS: &str = "/api/rr/v1/books/b/pinned-pages";
const SESSIONS: &str = "/api/rr/v1/books/b/read-sessions";
const STATS: &str = "/api/rr/v1/books/b/read-stats";

async fn setup() -> (Router, DbPools, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let mut config = AppConfig::default();
    config.database.path = directory.path().join("db.sqlite");
    config.storage.cache_dir = directory.path().join("cache");
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO "user"(id,email,password_hash,shared_all_libraries)
        VALUES('u','reader@example.invalid','!',0),('v','other@example.invalid','!',1);
        INSERT INTO user_role(user_id,role) VALUES('u','PAGE_STREAMING'),('v','PAGE_STREAMING');
        INSERT INTO library(id,name,root) VALUES('l','Shared','/shared'),('secret','Private','/private');
        INSERT INTO user_library_access(user_id,library_id) VALUES('u','l');
        INSERT INTO series(id,library_id,name,path,file_last_modified)
        VALUES('s','l','Series','/shared/series','2026-01-02T00:00:00Z'),
              ('t','secret','Private','/private/series','2026-01-02T00:00:00Z');
        INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
        VALUES('b','s','l','Book','/shared/series/book.cbz','2026-01-02T00:00:00Z'),
              ('c','t','secret','Private book','/private/series/book.cbz','2026-01-02T00:00:00Z');
        INSERT INTO media(book_id,media_type,status,page_count)
        VALUES('b','application/zip','READY',3),('c','application/zip','READY',3);
        INSERT INTO book_page(book_id,page_number,file_name,media_type,width,height,is_color)
        VALUES('b',1,'01.png','image/png',500,800,0),
              ('b',2,'02.png','image/png',500,800,1),
              ('b',3,'03.png','image/png',800,500,NULL),
              ('c',1,'01.png','image/png',800,500,NULL);
        INSERT INTO user_book_state(user_id,book_id,favorite) VALUES('u','b',1);
        INSERT INTO user_series_state(user_id,series_id,want) VALUES('u','s',1);
        INSERT INTO user_pref(user_id,key,value) VALUES('u','imported','{"order":2}');
        INSERT INTO pinned_page(user_id,book_id,page) VALUES('u','b',1),('v','c',1);
        "#,
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session(token_hash,user_id,expires_at) VALUES(?1,'u',unixepoch()+3600)",
    )
    .bind(sha256_hex(SESSION))
    .execute(&pools.writer)
    .await
    .unwrap();
    for (user, key) in [("u", READER), ("v", OTHER)] {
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
    let mut request = Request::builder().method(method).uri(path);
    if let Some(key) = key {
        request = request.header("X-API-Key", key);
    }
    let body = match payload {
        Some(payload) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(payload.to_string())
        }
        None => Body::empty(),
    };
    app.clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

async fn body(response: Response, expected: StatusCode) -> Value {
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

async fn get(app: &Router, path: &str, key: &str) -> Value {
    body(
        request(app, Method::GET, path, Some(key), None).await,
        StatusCode::OK,
    )
    .await
}

async fn patch(app: &Router, path: &str, key: &str, payload: Value) -> Value {
    body(
        request(app, Method::PATCH, path, Some(key), Some(payload)).await,
        StatusCode::OK,
    )
    .await
}

#[tokio::test]
async fn personal_book_and_series_states_keep_imported_values_and_session() {
    let (app, _pools, _directory) = setup().await;
    let book_with_cookie = || {
        app.clone().oneshot(
            Request::get(BOOK)
                .header(header::COOKIE, format!("{SESSION_COOKIE_NAME}={SESSION}"))
                .body(Body::empty())
                .unwrap(),
        )
    };
    assert_eq!(
        request(&app, Method::GET, BOOK, None, None).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        body(book_with_cookie().await.unwrap(), StatusCode::OK).await,
        json!({"favorite":true,"want":false,"hidden":false})
    );
    assert_eq!(
        patch(&app, BOOK, READER, json!({"hidden":true,"want":true})).await,
        json!({"favorite":true,"want":true,"hidden":true})
    );
    assert_eq!(
        patch(&app, BOOK, READER, json!({"favorite":false})).await,
        json!({"favorite":false,"want":true,"hidden":true})
    );
    assert_eq!(
        get(&app, BOOK, OTHER).await,
        json!({"favorite":false,"want":false,"hidden":false})
    );
    assert_eq!(
        patch(&app, SERIES, READER, json!({"hidden":true})).await,
        json!({"hidden":true,"want":true,"favorite":false})
    );
    assert_eq!(
        get(&app, SERIES, OTHER).await,
        json!({"hidden":false,"want":false,"favorite":false})
    );
    assert_eq!(
        request(
            &app,
            Method::PATCH,
            "/api/rr/v1/books/c/state",
            Some(READER),
            Some(json!({"hidden":true})),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    patch(
        &app,
        PREFS,
        READER,
        json!({"showHiddenInCompatibleClients":true}),
    )
    .await;
    assert_eq!(
        body(book_with_cookie().await.unwrap(), StatusCode::OK).await,
        json!({"favorite":false,"want":true,"hidden":true})
    );
}

#[tokio::test]
async fn preferences_patch_is_typed_atomic_and_per_user() {
    let (app, pools, _directory) = setup().await;
    assert_eq!(
        get(&app, PREFS, READER).await,
        json!({"imported":{"order":2},"showHiddenInCompatibleClients":false})
    );
    assert_eq!(
        patch(
            &app,
            PREFS,
            READER,
            json!({"showHiddenInCompatibleClients":true,"sort":"title","theme":{"mode":"system"}}),
        )
        .await,
        json!({"imported":{"order":2},"showHiddenInCompatibleClients":true,"sort":"title","theme":{"mode":"system"}})
    );
    let stored: String = sqlx::query_scalar(
        "SELECT value FROM user_pref WHERE user_id='u' AND key='showHiddenInCompatibleClients'",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(stored, "true");
    assert_eq!(
        request(
            &app,
            Method::PATCH,
            PREFS,
            Some(READER),
            Some(json!({"sort":"recent","showHiddenInCompatibleClients":"true"})),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(
            &app,
            Method::PATCH,
            PREFS,
            Some(READER),
            Some(json!({"sort":"recent","z\n":"bad key"})),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(get(&app, PREFS, READER).await["sort"], "title");
    assert_eq!(
        patch(
            &app,
            PREFS,
            READER,
            json!({"theme":null,"showHiddenInCompatibleClients":null})
        )
        .await,
        json!({"imported":{"order":2},"showHiddenInCompatibleClients":false,"sort":"title"})
    );
    assert_eq!(
        get(&app, PREFS, OTHER).await,
        json!({"showHiddenInCompatibleClients":false})
    );
}

#[tokio::test]
async fn pinned_pages_are_idempotent_and_scoped() {
    let (app, pools, _directory) = setup().await;
    assert_eq!(get(&app, PINS, READER).await[0]["page"], 1);
    assert_eq!(get(&app, PINS, OTHER).await, json!([]));
    let second = format!("{PINS}/2");
    for _ in 0..2 {
        assert_eq!(
            request(&app, Method::PUT, &second, Some(READER), None)
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    let pins = get(&app, PINS, READER).await;
    assert_eq!(pins.as_array().unwrap().len(), 2);
    let pinned = pins
        .as_array()
        .unwrap()
        .iter()
        .find(|pin| pin["page"] == 2)
        .unwrap();
    assert_eq!(pinned["width"], 500);
    assert_eq!(pinned["isColor"], true);
    assert_eq!(
        request(&app, Method::PUT, &format!("{PINS}/4"), Some(READER), None)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(&app, Method::DELETE, &second, Some(READER), None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(get(&app, PINS, READER).await.as_array().unwrap().len(), 1);

    sqlx::query("INSERT INTO user_book_state(user_id,book_id,hidden) VALUES('u','b',1) ON CONFLICT(user_id,book_id) DO UPDATE SET hidden=1")
        .execute(&pools.writer).await.unwrap();
    let all = "/api/rr/v1/pinned-pages";
    assert_eq!(get(&app, all, READER).await, json!([]));
    assert_eq!(
        get(&app, &format!("{all}?includeHidden=true"), READER).await[0]["bookId"],
        "b"
    );
    assert_eq!(get(&app, PINS, READER).await, json!([]));
    assert_eq!(
        get(&app, &format!("{PINS}?includeHidden=true"), READER).await[0]["bookId"],
        "b"
    );
    assert_eq!(get(&app, all, OTHER).await[0]["bookId"], "c");
}

#[tokio::test]
async fn read_session_retries_sampling_idle_cap_and_privacy() {
    let (app, pools, _directory) = setup().await;
    let input = json!({"page":1,"clientSessionId":"fixture-reader-session"});
    let initial = body(
        request(
            &app,
            Method::POST,
            SESSIONS,
            Some(READER),
            Some(input.clone()),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(initial["lastPage"], 1);
    assert_eq!(initial["pagesSeen"], 1);
    assert_eq!(initial["endedAt"], Value::Null);
    let id = initial["id"].as_str().unwrap();
    let path = format!("{SESSIONS}/{id}");
    assert_eq!(
        body(
            request(&app, Method::POST, SESSIONS, Some(READER), Some(input)).await,
            StatusCode::OK,
        )
        .await["id"],
        id
    );
    assert_eq!(
        request(
            &app,
            Method::PATCH,
            &path,
            Some(OTHER),
            Some(json!({"page":2})),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("UPDATE read_event SET ended_at=strftime('%Y-%m-%dT%H:%M:%fZ','now','+1 minute') WHERE id=?1")
        .bind(id).execute(&pools.writer).await.unwrap();
    assert_eq!(
        patch(&app, &path, READER, json!({"page":2})).await["lastPage"],
        1
    );
    sqlx::query("UPDATE read_event SET ended_at=strftime('%Y-%m-%dT%H:%M:%fZ','now','-10 minutes') WHERE id=?1")
        .bind(id).execute(&pools.writer).await.unwrap();
    let sample = patch(&app, &path, READER, json!({"page":2})).await;
    assert_eq!(sample["pagesSeen"], 2);
    assert_eq!(sample["lastPage"], 2);
    assert_eq!(sample["activeMillis"], 60000);

    let end = format!("{path}/end");
    for _ in 0..2 {
        let session = body(
            request(
                &app,
                Method::POST,
                &end,
                Some(READER),
                Some(json!({"page":3})),
            )
            .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(session["pagesSeen"], 3);
        assert_eq!(session["lastPage"], 3);
        assert!(session["endedAt"].is_string());
    }
    let stats = get(&app, STATS, READER).await;
    assert_eq!(stats["readCount"], 1);
    assert!(stats["lastReadAt"].is_string());
    assert!(stats["activeMillis"].as_i64().unwrap() >= 60_000);
    assert_eq!(get(&app, SESSIONS, READER).await[0]["id"], id);
    assert_eq!(get(&app, SESSIONS, OTHER).await, json!([]));
    assert_eq!(get(&app, STATS, OTHER).await["readCount"], 0);
    assert_eq!(
        get(&app, "/api/rr/v1/read-sessions", READER).await[0]["id"],
        id
    );
    patch(&app, SERIES, READER, json!({"hidden":true})).await;
    for path in [SESSIONS, "/api/rr/v1/read-sessions"] {
        assert_eq!(get(&app, path, READER).await, json!([]));
        let restored = get(&app, &format!("{path}?includeHidden=true"), READER).await;
        assert_eq!(restored[0]["id"], id);
    }
}

#[tokio::test]
async fn personal_series_lists_are_scoped_and_keep_empty_hidden_series() {
    const HIDDEN: &str = "/api/rr/v1/personal-series?state=hidden";
    const WANT: &str = "/api/rr/v1/personal-series?state=want";
    let (app, pools, _directory) = setup().await;
    let unauthenticated = request(&app, Method::GET, WANT, None, None).await;
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    for path in [
        "/api/rr/v1/personal-series",
        "/api/rr/v1/personal-series?state=other",
        "/api/rr/v1/personal-series?state=want&size=0",
        "/api/rr/v1/personal-series?state=want&size=101",
    ] {
        let rejected = request(&app, Method::GET, path, Some(READER), None).await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST, "{path}");
    }
    sqlx::raw_sql(
        "INSERT INTO display_title(entity,target_id,title,source) VALUES('series','s','译名','fixture');
         -- A choice left over from before the library was taken away.
         INSERT INTO user_series_state(user_id,series_id,hidden,want) VALUES('u','t',1,1);",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    assert_eq!(
        get(&app, WANT, READER).await,
        json!({"totalElements":1,"content":[
            {"id":"s","libraryId":"l","title":"Series","displayTitle":"译名","booksCount":1}]})
    );
    assert_eq!(get(&app, WANT, OTHER).await["totalElements"], 0);
    assert_eq!(get(&app, HIDDEN, READER).await["totalElements"], 0);
    let elsewhere = format!("{WANT}&libraryId=secret");
    assert_eq!(get(&app, &elsewhere, READER).await["totalElements"], 0);
    let past_end = get(&app, &format!("{WANT}&page=1&size=1"), READER).await;
    assert_eq!(past_end, json!({"totalElements":1,"content":[]}));

    patch(&app, SERIES, READER, json!({"hidden":true})).await;
    sqlx::raw_sql(
        "UPDATE book SET deleted_at='2026-02-01' WHERE series_id='s';
         UPDATE series SET deleted_at='2026-02-01',book_count=0 WHERE id='s';",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    let hidden = get(&app, HIDDEN, READER).await;
    assert_eq!(hidden["content"][0]["id"], "s");
    assert_eq!(hidden["content"][0]["booksCount"], 0);
    assert_eq!(get(&app, WANT, READER).await["totalElements"], 0);
    patch(&app, SERIES, READER, json!({"hidden":false})).await;
    assert_eq!(get(&app, HIDDEN, READER).await["totalElements"], 0);
}

#[tokio::test]
async fn favorite_series_are_listed_and_old_tabs_still_set_them() {
    const FAVORITE: &str = "/api/rr/v1/personal-series?state=favorite";
    const PREFERENCES: &str = "/api/rr/v1/preferences";
    let (app, pools, _directory) = setup().await;
    assert_eq!(get(&app, FAVORITE, READER).await["totalElements"], 0);
    let state = patch(&app, SERIES, READER, json!({"favorite":true})).await;
    assert_eq!(state["favorite"], true);
    let state = patch(&app, SERIES, READER, json!({"hidden":true})).await;
    assert_eq!(state["favorite"], true, "other fields keep it");
    assert_eq!(get(&app, FAVORITE, READER).await["content"][0]["id"], "s");
    assert_eq!(get(&app, FAVORITE, OTHER).await["totalElements"], 0);

    patch(&app, PREFERENCES, READER, json!({"seriesFavorite.s":null})).await;
    assert_eq!(get(&app, FAVORITE, READER).await["totalElements"], 0);
    let prefs = patch(
        &app,
        PREFERENCES,
        READER,
        json!({"seriesFavorite.s":true,"seriesFavorite.gone":true}),
    )
    .await;
    assert!(prefs.get("seriesFavorite.s").is_none());
    assert_eq!(get(&app, FAVORITE, READER).await["totalElements"], 1);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM user_series_state WHERE favorite=1")
        .fetch_one(&pools.writer)
        .await
        .unwrap();
    assert_eq!(rows, 1);
}

const ANNOTATIONS: &str = "/api/rr/v1/books/b/annotations";
const OLD_KEY: &str = "epub.annotations.b";

fn old_entry(id: &str, note: &str) -> Value {
    json!({"id":id,"k":"h","quote":"q","note":note,"t":1,"locator":{"href":"c1.xhtml","locations":{}}})
}

fn entry(id: &str, note: &str) -> Value {
    json!({"id":id,"kind":"highlight","color":"gold","quote":"q","note":note,"chapterTitle":"",
        "createdAt":"2026-01-02T00:00:00.000Z",
        "locator":{"href":"c1.xhtml","type":"application/xhtml+xml","locations":{}}})
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    key: &str,
    payload: Option<Value>,
) -> StatusCode {
    request(app, method, path, Some(key), payload)
        .await
        .status()
}

async fn set_old_key(pools: &DbPools, value: &str) {
    sqlx::query(
        "INSERT INTO user_pref(user_id,key,value) VALUES('u',?1,?2)
         ON CONFLICT(user_id,key) DO UPDATE SET value=excluded.value",
    )
    .bind(OLD_KEY)
    .bind(value)
    .execute(&pools.writer)
    .await
    .unwrap();
}

fn notes(list: &Value) -> Vec<(String, String)> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["id"].as_str().unwrap().to_owned(),
                item["note"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(id, note)| ((*id).to_owned(), (*note).to_owned()))
        .collect()
}

#[tokio::test]
async fn annotations_are_per_user_bounded_and_cascade() {
    let (app, pools, _directory) = setup().await;
    let created = send(
        &app,
        Method::POST,
        ANNOTATIONS,
        READER,
        Some(entry("a", "x")),
    )
    .await;
    assert_eq!(created, StatusCode::CREATED);
    let repeated = send(
        &app,
        Method::POST,
        ANNOTATIONS,
        READER,
        Some(entry("a", "x")),
    )
    .await;
    assert_eq!(repeated, StatusCode::OK);
    let clash = send(
        &app,
        Method::POST,
        ANNOTATIONS,
        READER,
        Some(entry("a", "y")),
    )
    .await;
    assert_eq!(clash, StatusCode::CONFLICT);
    send(
        &app,
        Method::POST,
        ANNOTATIONS,
        READER,
        Some(entry("b", "")),
    )
    .await;
    let one = format!("{ANNOTATIONS}/a");
    assert_eq!(
        patch(&app, &one, READER, json!({"note":"edited"})).await["note"],
        "edited"
    );
    assert_eq!(
        get(&app, &format!("{ANNOTATIONS}?limit=1&after=a"), READER).await,
        json!([entry("b", "")])
    );

    // Another account neither sees nor changes these rows.
    assert_eq!(get(&app, ANNOTATIONS, OTHER).await, json!([]));
    let change = Some(json!({"note":"z"}));
    assert_eq!(
        send(&app, Method::PATCH, &one, OTHER, change.clone()).await,
        StatusCode::NOT_FOUND
    );
    send(&app, Method::DELETE, &one, OTHER, None).await;
    assert_eq!(
        notes(&get(&app, ANNOTATIONS, READER).await),
        pairs(&[("a", "edited"), ("b", "")])
    );
    // A book outside the account's libraries, and no account at all.
    let secret = "/api/rr/v1/books/c/annotations";
    for (method, path, payload) in [
        (Method::GET, secret.to_owned(), None),
        (Method::POST, secret.to_owned(), Some(entry("a", ""))),
        (Method::PATCH, format!("{secret}/a"), change),
        (Method::DELETE, format!("{secret}/a"), None),
    ] {
        let status = send(&app, method, &path, READER, payload).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let anonymous = request(&app, Method::GET, ANNOTATIONS, None, None).await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    for invalid in [
        json!([]),
        json!({"id":"n"}),
        entry("", ""),
        entry(&"i".repeat(129), ""),
    ] {
        let status = send(&app, Method::POST, ANNOTATIONS, READER, Some(invalid)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let large = "n".repeat(16 * 1024);
    let error = body(
        request(
            &app,
            Method::PATCH,
            &one,
            Some(READER),
            Some(json!({"note":large})),
        )
        .await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(error["message"], "annotation is too large");
    sqlx::raw_sql(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<4998)
         INSERT INTO epub_annotation(user_id,book_id,id,data) SELECT 'u','b','n'||i,'{}' FROM n",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    let error = body(
        request(
            &app,
            Method::POST,
            ANNOTATIONS,
            Some(READER),
            Some(entry("over", "")),
        )
        .await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(error["message"], "too many annotations in this book");
    for _ in 0..2 {
        assert_eq!(
            send(&app, Method::DELETE, &one, READER, None).await,
            StatusCode::NO_CONTENT
        );
    }
    let created = send(
        &app,
        Method::POST,
        ANNOTATIONS,
        READER,
        Some(entry("over", "")),
    )
    .await;
    assert_eq!(created, StatusCode::CREATED);

    send(&app, Method::POST, ANNOTATIONS, OTHER, Some(entry("o", ""))).await;
    for (sql, left) in [
        ("DELETE FROM \"user\" WHERE id='u'", 1_i64),
        ("DELETE FROM book WHERE id='b'", 0),
    ] {
        sqlx::raw_sql(sql).execute(&pools.writer).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM epub_annotation")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
        assert_eq!(count, left);
    }
}

#[tokio::test]
async fn old_annotation_preferences_move_without_loss() {
    let (app, pools, _directory) = setup().await;
    let old = json!([old_entry("a", "one"), old_entry("a", "two"), old_entry("b", ""), {"odd":1}]);
    set_old_key(&pools, &old.to_string()).await;
    let expected = pairs(&[("a", "one"), ("a~2", "two"), ("b", "")]);
    assert_eq!(notes(&get(&app, ANNOTATIONS, READER).await), expected);
    // What cannot become a row stays in the preference; everything else has left it.
    assert_eq!(get(&app, PREFS, READER).await[OLD_KEY], json!([{"odd":1}]));
    assert_eq!(notes(&get(&app, ANNOTATIONS, READER).await), expected);

    // The same key restored (a backup, another writer) changes nothing new.
    patch(
        &app,
        &format!("{ANNOTATIONS}/a"),
        READER,
        json!({"note":"new"}),
    )
    .await;
    send(
        &app,
        Method::DELETE,
        &format!("{ANNOTATIONS}/b"),
        READER,
        None,
    )
    .await;
    set_old_key(
        &pools,
        &json!([old_entry("a", "one"), old_entry("b", "")]).to_string(),
    )
    .await;
    assert_eq!(
        notes(&get(&app, ANNOTATIONS, READER).await),
        pairs(&[("a", "new"), ("a~2", "two")])
    );
    assert_eq!(get(&app, PREFS, READER).await.get(OLD_KEY), None);
}

#[tokio::test]
async fn old_tabs_merge_into_rows_and_never_remove_them() {
    let (app, pools, _directory) = setup().await;
    let old = json!([old_entry("a", "one"), old_entry("b", "")]);
    set_old_key(&pools, &old.to_string()).await;
    // An old tab writes before anything was moved: both its list and the stored one survive.
    let reply = patch(&app, PREFS, READER, json!({OLD_KEY:[old_entry("c", "")]})).await;
    assert_eq!(reply.get(OLD_KEY), None);
    assert_eq!(
        notes(&get(&app, ANNOTATIONS, READER).await),
        pairs(&[("a", "one"), ("b", ""), ("c", "")])
    );
    patch(
        &app,
        &format!("{ANNOTATIONS}/a"),
        READER,
        json!({"note":"new"}),
    )
    .await;
    send(
        &app,
        Method::DELETE,
        &format!("{ANNOTATIONS}/b"),
        READER,
        None,
    )
    .await;
    // A stale resave neither reverts the note nor brings the deleted entry back.
    let stale = json!([
        old_entry("a", "one"),
        old_entry("b", ""),
        old_entry("d", "")
    ]);
    patch(&app, PREFS, READER, json!({OLD_KEY:stale})).await;
    let expected = pairs(&[("a", "new"), ("c", ""), ("d", "")]);
    assert_eq!(notes(&get(&app, ANNOTATIONS, READER).await), expected);
    patch(&app, PREFS, READER, json!({OLD_KEY:null})).await;
    assert_eq!(notes(&get(&app, ANNOTATIONS, READER).await), expected);
    // A note the old tab really changed is kept.
    patch(
        &app,
        PREFS,
        READER,
        json!({OLD_KEY:[old_entry("a", "typed in old tab")]}),
    )
    .await;
    assert_eq!(
        notes(&get(&app, ANNOTATIONS, READER).await)[0].1,
        "typed in old tab"
    );
    for invalid in [json!("x"), json!([{"odd":1}])] {
        let status = send(
            &app,
            Method::PATCH,
            PREFS,
            READER,
            Some(json!({OLD_KEY:invalid})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    // Same key for a book this account cannot see: an ordinary preference, as before.
    let hidden = "epub.annotations.c";
    let reply = patch(&app, PREFS, READER, json!({hidden:[old_entry("a", "")]})).await;
    assert_eq!(reply[hidden], json!([old_entry("a", "")]));
}
