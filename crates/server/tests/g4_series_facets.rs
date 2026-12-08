use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;
use tower::ServiceExt;

const FACETS: &str = "/api/rr/v1/series/facets";
const LIST: &str = "/api/rr/v1/series/list";
const BOOKS: &str = "/api/v1/books/list";

async fn setup(dir: &Path) -> AppState {
    let mut config: AppConfig =
        serde_json::from_value(json!({"database":{"path":dir.join("app.sqlite")}})).unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    let pools = DbPools::connect(&config.database).await.unwrap();
    let state = AppState::new(config, pools);
    for (id, role, all) in [
        ("admin", Role::Admin, true),
        ("reader", Role::PageStreaming, false),
    ] {
        state
            .auth_repo
            .create_user(id, &format!("{id}@test.invalid"), "unused", &[role], all)
            .await
            .unwrap();
        state
            .auth_repo
            .insert_api_key(id, id, &sha512_hex(id), id)
            .await
            .unwrap();
    }
    state
}

async fn post(app: &Router, uri: &str, user: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .header("X-API-Key", user)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, body)
}

async fn fixture() -> (tempfile::TempDir, Router) {
    let dir = tempfile::tempdir().unwrap();
    let state = setup(dir.path()).await;
    sqlx::raw_sql(
        r#"INSERT INTO library(id,name,root) VALUES
             ('main','Main','/main'),('private','Private','/private'),('empty','Empty','/empty');
         INSERT INTO user_library_access(user_id,library_id) VALUES ('reader','main'),('reader','empty');
         UPDATE user SET age_restriction=18 WHERE id='reader';
         INSERT INTO series(id,library_id,name,path,file_last_modified,book_count) VALUES
             ('match','main','Matching','/main/a','t',2),('excluded','main','Excluded','/main/b','t',1),
             ('other','main','Other','/main/c','t',1),('hidden','main','Hidden','/main/d','t',1),
             ('age','main','Adult','/main/e','t',1),('private','private','Private','/private/a','t',1),
             ('deleted','main','Deleted','/main/g','t',1);
         UPDATE series SET deleted_at='t' WHERE id='deleted';
         INSERT INTO series_metadata(series_id,title,title_sort,status,publisher,language,age_rating,total_book_count) VALUES
             ('match','Matching','Matching','ENDED','A','ja',12,2),
             ('excluded','Excluded','Excluded','ONGOING','A','ja',NULL,NULL),
             ('other','Other','Other','HIATUS','B','en',NULL,NULL),
             ('hidden','Hidden','Hidden','ONGOING','Hidden Publisher','',NULL,NULL),
             ('age','Adult','Adult','ONGOING','Age Restricted','',18,NULL),
             ('private','Private','Private','ONGOING','Private Publisher','',NULL,NULL),
             ('deleted','Deleted','Deleted','ONGOING','Deleted Publisher','',NULL,NULL);
         INSERT INTO user_series_state(user_id,series_id,hidden) VALUES ('reader','hidden',1);
         INSERT INTO user_pref(user_id,key,value) VALUES ('reader','showHiddenInCompatibleClients','true');
         INSERT INTO series_tag(series_id,tag) VALUES
             ('match','school'),('excluded','school'),('excluded','comedy'),('excluded','horror'),('other','school');
         INSERT INTO series_genre(series_id,genre) VALUES ('match','manga'),('other','comic');
         INSERT INTO series_sharing_label(series_id,label) VALUES ('match','family'),('private','secret');
         INSERT INTO ext_series_motion(series_id) VALUES ('match'),('private');
         INSERT INTO series_book_metadata_aggregation(series_id,release_date,tags_json) VALUES
             ('match','2025-01-01','["school","comedy","archived-secret"]'),('excluded','2026-12-31','[]');
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES
             ('b1','match','main','1','/main/a/1.CBZ','t'),('b2','match','main','2','/main/a/2.rar','t'),
             ('b3','excluded','main','3','/main/b/3.pdf','t'),('b4','other','main','4','/main/c/4.epub','t'),
             ('b5','other','private','5','/private/5.7z','t');
         INSERT INTO user_book_state(user_id,book_id,hidden) VALUES ('reader','b2',1);
         INSERT INTO book_metadata(book_id,title,release_date) VALUES ('b1','Visible','2026-01-02'),('b2','Hidden','2025-01-01');
         INSERT INTO book_author(book_id,name,role) VALUES
             ('b1','Writer','writer'),('b2','Writer','writer'),('b2','Hidden Author','writer');
         INSERT INTO book_tag(book_id,tag) VALUES ('b1','school'),('b1','comedy'),('b2','comedy'),
             ('b2','AI生成'),('b2','hidden-tag'),('b5','private-tag');"#,
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    (dir, build_app_router(state))
}

#[tokio::test]
async fn wall_feeds_count_and_page_the_same_visible_matches() {
    let dir = tempfile::tempdir().unwrap();
    let state = setup(dir.path()).await;
    sqlx::raw_sql(
        r#"INSERT INTO library(id,name,root) VALUES ('main','Main','/main'),('private','Private','/private');
        INSERT INTO user_library_access(user_id,library_id) VALUES ('reader','main');
        INSERT INTO series(id,library_id,name,path,file_last_modified,book_count) VALUES
            ('deck','main','Deck','/main/deck','t',2),('fresh','main','Fresh','/main/fresh','t',1),
            ('done','main','Done','/main/done','t',1),('old','main','Old','/main/old','t',1),
            ('hidden','main','Hidden','/main/hidden','t',1),('private','private','Private','/private/one','t',1);
        INSERT INTO series_metadata(series_id,title,title_sort)
            SELECT id,name,name FROM series;
        INSERT INTO book(id,series_id,library_id,name,path,number,file_last_modified) VALUES
            ('deck-1','deck','main','1','/main/deck/1.cbz',1,'t'),('deck-2','deck','main','2','/main/deck/2.cbz',2,'t'),
            ('fresh-1','fresh','main','1','/main/fresh/1.cbz',1,'t'),('done-1','done','main','1','/main/done/1.cbz',1,'t'),
            ('old-1','old','main','1','/main/old/1.cbz',1,'t'),('hidden-1','hidden','main','1','/main/hidden/1.cbz',1,'t'),
            ('private-1','private','private','1','/private/one/1.cbz',1,'t');
        INSERT INTO book_metadata(book_id,title,number_sort) SELECT id,name,number FROM book;
        INSERT INTO media(book_id,status) SELECT id,'READY' FROM book;
        UPDATE series SET created_at='2000-01-01T00:00:00Z',updated_at='2000-01-01T00:00:00Z' WHERE id='old';
        UPDATE book SET created_at='2000-01-01T00:00:00Z',updated_at='2000-01-01T00:00:00Z' WHERE id='old-1';
        UPDATE book SET created_at=strftime('%Y-%m-%dT%H:%M:%fZ','now','-2 days') WHERE id='fresh-1';
        INSERT INTO read_progress(book_id,user_id,page,completed,read_at) VALUES
            ('deck-1','reader',1,1,'2026-01-03T00:00:00Z'),('done-1','reader',1,1,'2026-01-02T00:00:00Z');
        INSERT INTO user_book_state(user_id,book_id,favorite) VALUES ('reader','done-1',1),('admin','deck-1',1);
        INSERT INTO user_series_state(user_id,series_id,hidden) VALUES ('reader','hidden',1);"#,
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    let app = build_app_router(state);
    for (path, feed, total, first) in [
        (LIST, "new", 1, "fresh"),
        (BOOKS, "new", 2, "deck-2"),
        (LIST, "on-deck", 1, "deck"),
        (BOOKS, "on-deck", 1, "deck-2"),
        (LIST, "updated", 3, "deck"),
        (BOOKS, "updated", 4, "deck-1"),
        (LIST, "read", 2, "deck"),
        (BOOKS, "read", 2, "deck-1"),
    ] {
        let uri = format!("{path}?wall_feed={feed}&library_id=main,private&size=1");
        let (status, body) = post(&app, &uri, "reader", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(body["totalElements"], total, "{uri}: {body}");
        assert_eq!(body["content"][0]["id"], first, "{uri}: {body}");
        assert_eq!(body["content"].as_array().unwrap().len(), 1);
    }
    let (_, facets) = post(
        &app,
        &format!("{FACETS}?wall_feed=on-deck"),
        "reader",
        json!({}),
    )
    .await;
    assert_eq!(facets["total"], 1, "{facets}");
    let (_, books) = post(
        &app,
        &format!("{BOOKS}?hide_read_except_favorites=true"),
        "reader",
        json!({}),
    )
    .await;
    assert_eq!(books["totalElements"], 4, "{books}");
    let rows = books["content"].as_array().unwrap();
    assert!(rows.iter().any(|book| book["id"] == "done-1"));
    assert!(!rows.iter().any(|book| book["id"] == "deck-1"));
}

#[tokio::test]
async fn rr_filters_exclude_hidden_and_inaccessible_book_metadata() {
    let (_dir, app) = fixture().await;
    let (status, body) = post(&app, FACETS, "reader", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for (dimension, value) in [
        ("releaseYear", json!("2025")),
        ("format", json!("RAR")),
        ("format", json!("7Z")),
        ("author", json!({"name":"Hidden Author","role":"writer"})),
        ("tag", json!("archived-secret")),
        ("tag", json!("hidden-tag")),
        ("tag", json!("private-tag")),
    ] {
        assert_eq!(
            option_count(&body, dimension, value.clone()),
            None,
            "{dimension} {value}"
        );
        let (status, rows) = post(
            &app,
            LIST,
            "reader",
            json!({"condition":{dimension:{"operator":"is","value":value}}}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{rows}");
        assert_eq!(rows["totalElements"], 0, "{dimension}");
    }
    assert_eq!(option_count(&body, "releaseYear", json!("2026")), Some(2));
    assert_eq!(option_count(&body, "aiGenerated", json!("true")), Some(0));
    for term in [
        "tag:hidden-tag",
        "tag:private-tag",
        "tag:archived-secret",
        "author:\"Hidden Author\"",
    ] {
        let (status, rows) = post(&app, LIST, "reader", json!({"fullTextSearch":term})).await;
        assert_eq!(status, StatusCode::OK, "{rows}");
        assert_eq!(rows["totalElements"], 0, "{term}");
    }
    let (status, rows) = post(
        &app,
        LIST,
        "reader",
        json!({
            "condition": {"tag":{"operator":"is","value":"comedy"}}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let visible = rows["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "match")
        .unwrap();
    assert_eq!(visible["booksMetadata"]["releaseDate"], "2026-01-02");
    assert_eq!(visible["booksMetadata"]["tags"], json!([]));
}

fn option_count(body: &Value, dimension: &str, value: Value) -> Option<u64> {
    body["facets"][dimension]
        .as_array()
        .unwrap_or_else(|| panic!("missing facet {dimension}: {body}"))
        .iter()
        .find(|option| option["value"] == value)
        .and_then(|option| option["count"].as_u64())
}

#[tokio::test]
async fn facets_count_distinct_series_with_all_current_conditions_and_keep_zeroes() {
    let (_dir, app) = fixture().await;
    let query = json!({"condition":{"allOf":[
        {"libraryId":{"operator":"is","value":"main"}},
        {"publisher":{"operator":"is","value":"A"}},
        {"tag":{"operator":"is","value":"school"}},
        {"tag":{"operator":"is","value":"comedy"}},
        {"tag":{"operator":"isNot","value":"horror"}}
    ]}});
    let (status, body) = post(&app, FACETS, "admin", query.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    for (dimension, value, count) in [
        ("seriesStatus", json!("ENDED"), 1),
        ("publisher", json!("A"), 1),
        ("publisher", json!("B"), 0),
        ("tag", json!("school"), 1),
        ("tag", json!("comedy"), 1),
        ("tag", json!("horror"), 0),
        ("genre", json!("manga"), 1),
        ("genre", json!("comic"), 0),
        ("author", json!({"name":"Writer","role":"writer"}), 1),
        ("language", json!("ja"), 1),
        ("ageRating", json!("12"), 1),
        ("ageRating", Value::Null, 0),
        ("releaseYear", json!("2025"), 1),
        ("format", json!("CBZ"), 1),
        ("format", json!("PDF"), 0),
        ("sharingLabel", json!("family"), 1),
        ("complete", json!("true"), 1),
        ("aiGenerated", json!("true"), 1),
        ("coverAnimation", json!("true"), 1),
    ] {
        assert_eq!(
            option_count(&body, dimension, value.clone()),
            Some(count),
            "{dimension} {value}"
        );
    }
    assert_eq!(
        option_count(&body, "publisher", json!("Private Publisher")),
        None
    );
    assert_eq!(
        option_count(&body, "publisher", json!("Deleted Publisher")),
        None
    );
    let (status, rows) = post(&app, LIST, "admin", query).await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    assert_eq!(rows["totalElements"], 1);
    assert_eq!(rows["content"][0]["id"], "match");
}

#[tokio::test]
async fn facets_obey_permissions_and_personal_hides_and_accept_empty_libraries() {
    let (_dir, app) = fixture().await;
    let (status, body) = post(&app, FACETS, "reader", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 3);
    assert!(body["facets"].get("sharingLabel").is_none());
    for name in ["Hidden Publisher", "Private Publisher", "Age Restricted"] {
        assert_eq!(option_count(&body, "publisher", json!(name)), None);
    }
    let (status, rows) = post(
        &app,
        &format!("{LIST}?library_id=main&sort=metadata.titleSort,asc"),
        "reader",
        json!({"condition":{"allOf":[{"deleted":{"operator":"isFalse"}}]}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    assert_eq!(rows["totalElements"], 3);
    assert_eq!(rows["content"][0]["id"], "excluded");
    assert!(
        rows["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|series| { series["metadata"]["sharingLabels"] == json!([]) })
    );
    let (status, body) = post(
        &app,
        &format!("{FACETS}?library_id=empty"),
        "reader",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 0);
    assert!(body["facets"]["publisher"].as_array().unwrap().is_empty());

    let (status, body) = post(
        &app,
        &format!("{FACETS}?library_id=private"),
        "reader",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 0);
    assert!(body["facets"]["publisher"].as_array().unwrap().is_empty());
    let condition = json!({"condition":{"sharingLabel":{"operator":"is","value":"family"}}});
    for route in [FACETS, LIST] {
        assert_eq!(
            post(
                &app,
                route,
                "reader",
                json!({"fullTextSearch":"sharing_label:family"})
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post(&app, route, "reader", condition.clone()).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post(&app, route, "", json!({})).await.0,
            StatusCode::UNAUTHORIZED
        );
    }
}

#[tokio::test]
async fn rr_only_conditions_filter_series_with_the_facet_values() {
    let (_dir, app) = fixture().await;
    let path = format!("{LIST}?library_id=main");
    for (condition, expected) in [
        (json!({"format":{"operator":"is","value":"CBZ"}}), "match"),
        (json!({"complete":{"operator":"isTrue"}}), "match"),
        (json!({"aiGenerated":{"operator":"isTrue"}}), "match"),
        (json!({"coverAnimation":{"operator":"isTrue"}}), "match"),
        (
            json!({"releaseYear":{"operator":"atLeast","value":"2026"}}),
            "excluded",
        ),
        (
            json!({"releaseYear":{"operator":"atMost","value":"2025"}}),
            "match",
        ),
        (
            json!({"allOf":[
                {"ageRating":{"operator":"is","value":null}},
                {"publisher":{"operator":"is","value":"B"}}
            ]}),
            "other",
        ),
    ] {
        let body = json!({"condition":condition});
        let (status, rows) = post(&app, &path, "admin", body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{rows}");
        assert_eq!(rows["totalElements"], 1);
        assert_eq!(rows["content"][0]["id"], expected);
        let (status, facets) =
            post(&app, &format!("{FACETS}?library_id=main"), "admin", body).await;
        assert_eq!(status, StatusCode::OK, "{facets}");
        assert_eq!(facets["total"], 1);
    }
    assert_eq!(
        post(
            &app,
            "/api/v1/series/list",
            "admin",
            json!({"condition":{"format":{"operator":"is","value":"CBZ"}}})
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
#[ignore = "local response-time measurement with 5,501 synthetic books"]
async fn facets_5501_book_benchmark() {
    let dir = tempfile::tempdir().unwrap();
    let state = setup(dir.path()).await;
    sqlx::raw_sql(
        r#"INSERT INTO library(id,name,root) VALUES ('main','Bench','/bench');
         CREATE TEMP TABLE bench_number(n INTEGER PRIMARY KEY);
         WITH RECURSIVE n(value) AS (VALUES(1) UNION ALL SELECT value+1 FROM n WHERE value<5501)
             INSERT INTO bench_number SELECT value FROM n;
         INSERT INTO series(id,library_id,name,path,file_last_modified,book_count)
             SELECT 's'||n,'main','Series '||n,'/bench/'||n,'t',1 FROM bench_number;
         INSERT INTO series_metadata(series_id,title,title_sort,status,publisher,language,age_rating)
             SELECT 's'||n,'Series '||n,printf('%06d',n),CASE n%2 WHEN 0 THEN 'ONGOING' ELSE 'ENDED' END,
                    'Publisher '||(n%40),'ja',12+n%4 FROM bench_number;
         INSERT INTO series_book_metadata_aggregation(series_id,release_date,tags_json)
             SELECT 's'||n,printf('%d-01-01',1990+n%36),'["shared","comedy"]' FROM bench_number;
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
             SELECT 'b'||n,'s'||n,'main','Book '||n,'/bench/'||n||'/book.cbz','t' FROM bench_number;
         INSERT INTO book_author(book_id,name,role)
             SELECT 'b'||n,'Author '||(n%200),'writer' FROM bench_number;
         INSERT INTO book_tag(book_id,tag) SELECT 'b'||n,'tag '||(n%300) FROM bench_number;
         INSERT INTO series_genre(series_id,genre) SELECT 's'||n,'genre '||(n%10) FROM bench_number;
         INSERT INTO series_sharing_label(series_id,label) SELECT 's'||n,'label '||(n%3) FROM bench_number;
         DROP TABLE bench_number;"#,
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    let app = build_app_router(state);
    let uri = format!("{FACETS}?library_id=main");
    for (name, query, expected) in [
        ("unfiltered", json!({}), 5501),
        (
            "filtered",
            json!({"condition":{"allOf":[
                {"publisher":{"operator":"is","value":"Publisher 0"}},
                {"tag":{"operator":"is","value":"comedy"}},
                {"tag":{"operator":"isNot","value":"tag 0"}}
            ]}}),
            128,
        ),
    ] {
        let mut elapsed = Vec::new();
        for _ in 0..6 {
            let start = Instant::now();
            let (status, body) = post(&app, &uri, "admin", query.clone()).await;
            elapsed.push(start.elapsed());
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["total"], expected);
        }
        println!("{name} route response + JSON parse (cold first): {elapsed:?}");
        assert!(elapsed.iter().all(|time| time.as_millis() < 200));
    }
}

#[tokio::test]
async fn s4_book_format_filters_before_count_and_pagination() {
    let (_dir, app) = fixture().await;
    let condition = json!({
        "allOf": [
            {"deleted": {"operator": "isFalse"}},
            {"anyOf": [
                {"format": {"operator": "is", "value": "CBZ"}},
                {"format": {"operator": "is", "value": "PDF"}}
            ]}
        ]
    });
    for (page, id) in [(0, "b1"), (1, "b3")] {
        let (status, body) = post(
            &app,
            &format!("/api/v1/books/list?page={page}&size=1&sort=name,asc"),
            "reader",
            json!({"condition": condition}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "单本格式条件应可用: {body}");
        assert_eq!(body["totalElements"], 2, "{body}");
        assert_eq!(body["totalPages"], 2, "{body}");
        let content = body["content"].as_array().unwrap();
        assert_eq!(content.len(), 1, "{body}");
        assert_eq!(content[0]["id"], id, "{body}");
    }
}

#[tokio::test]
async fn s4_book_format_composes_with_role_and_excluded_tag() {
    let (_dir, app) = fixture().await;
    let (status, body) = post(
        &app,
        "/api/v1/books/list?size=1",
        "reader",
        json!({"condition": {"allOf": [
            {"format": {"operator": "is", "value": "CBZ"}},
            {"tag": {"operator": "is", "value": "school"}},
            {"tag": {"operator": "is", "value": "comedy"}},
            {"tag": {"operator": "isNot", "value": "AI生成"}},
            {"author": {"operator": "is", "value": {"name": "Writer", "role": "writer"}}}
        ]}}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "格式应能与作者角色和标签组合: {body}"
    );
    assert_eq!(body["totalElements"], 1, "{body}");
    assert_eq!(body["content"][0]["id"], "b1", "{body}");
}

#[tokio::test]
async fn book_format_uses_zip_and_rar_extensions_when_mime_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let state = setup(temp.path()).await;
    sqlx::raw_sql(
        "INSERT INTO library(id,name,root) VALUES ('main','Main','/main');
         INSERT INTO series(id,library_id,name,path,file_last_modified) VALUES ('s','main','S','/main/s','t');
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES
            ('zip','s','main','1','/main/s/1.ZIP','t'),
            ('rar','s','main','2','/main/s/2.RaR','t'),
            ('known','s','main','3','/main/s/3.rar','t');
         INSERT INTO media(book_id,media_type) VALUES
            ('rar',''),('known','application/zip');",
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    let app = build_app_router(state);
    for (format, expected) in [("CBZ", &["zip", "known"][..]), ("CBR", &["rar"][..])] {
        let (status, body) = post(
            &app,
            "/api/v1/books/list?sort=name,asc",
            "admin",
            json!({"condition":{"format":{"operator":"is","value":format}}}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let ids: Vec<_> = body["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|book| book["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids.as_slice(), expected);
    }
}
