use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use tower::ServiceExt;

async fn fixture() -> (tempfile::TempDir, Router, DbPools) {
    let tmp = tempfile::tempdir().unwrap();
    let mut config = AppConfig::default();
    config.database.path = tmp.path().join("catalog.sqlite");
    config.storage.cache_dir = tmp.path().join("cache");
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO library(id,name,root) VALUES ('l','Synthetic','/synthetic');
         INSERT INTO series(id,library_id,name,path,file_last_modified,book_count) VALUES
            ('rated','l','Rated','/synthetic/rated','',2),
            ('unrated','l','Unrated','/synthetic/unrated','',1),
            ('blocked','l','Blocked','/synthetic/blocked','',1);
         INSERT INTO series_metadata(series_id,title,title_sort,age_rating,language) VALUES
            ('rated','Rated','Rated',12,'fr'),('unrated','Unrated','Unrated',NULL,'ja'),
            ('blocked','Blocked','Blocked',18,'en');
         INSERT INTO series_sharing_label VALUES ('rated','allow'),('unrated','allow'),('blocked','deny');
         INSERT INTO series_tag VALUES ('rated','visible-series'),('blocked','secret-series');
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES
            ('a','rated','l','Issue A','/synthetic/rated/a.cbz',''),
            ('b','rated','l','Issue B','/synthetic/rated/b.cbz',''),
            ('c','unrated','l','Issue C','/synthetic/unrated/c.cbz',''),
            ('d','blocked','l','Issue D','/synthetic/blocked/d.cbz','');
         INSERT INTO book_metadata(book_id,title,number_sort,release_date) VALUES
            ('a','Issue A',1,'2010-01-01'),('b','Issue B',2,NULL),
            ('c','Issue C',1,'2015-01-01'),('d','Issue D',1,'2020-01-01');
         INSERT INTO series_book_metadata_aggregation(series_id,release_date) VALUES
            ('rated','2010-01-01'),('unrated','2015-01-01'),('blocked','2020-01-01');
         INSERT INTO book_tag VALUES ('a','visible-book'),('d','secret-book');
         INSERT INTO book_author(book_id,name,role) VALUES ('a','Visible Author','writer'),('d','Secret Author','artist');
         INSERT INTO collection(id,name) VALUES ('mixed','Mixed'),('blocked','Blocked');
         INSERT INTO collection_series VALUES ('mixed','rated',0),('mixed','blocked',1),('blocked','blocked',0);
         INSERT INTO readlist(id,name,ordered) VALUES ('mixed','Mixed',1),('blocked','Blocked',1);
         INSERT INTO readlist_book VALUES ('mixed','a',0),('mixed','d',1),('mixed','b',2),('blocked','d',0);
         INSERT INTO user(id,email,password_hash,age_restriction,age_restriction_allow_only) VALUES
            ('all','all@example.invalid','!',NULL,NULL),('age-allow','aa@example.invalid','!',12,1),
            ('age-exclude','ae@example.invalid','!',12,0),('label-allow','la@example.invalid','!',NULL,NULL),
            ('label-exclude','le@example.invalid','!',NULL,NULL),('combined','co@example.invalid','!',10,1),
            ('admin','admin@example.invalid','!',12,1);
         INSERT INTO user_label_restriction VALUES
            ('label-allow','allow',1),('label-exclude','deny',0),
            ('combined','allow',1),('combined','deny',1),('combined','deny',0);
         INSERT INTO user_role SELECT id,'PAGE_STREAMING' FROM user;
         INSERT INTO user_role SELECT id,'FILE_DOWNLOAD' FROM user;
         INSERT INTO user_role VALUES ('admin','ADMIN');
         UPDATE library SET hash_pages=1 WHERE id='l';
         INSERT INTO media(book_id,status,page_count) VALUES ('a','READY',1),('d','READY',1);
         INSERT INTO book_page(book_id,page_number,file_name,media_type,file_hash) VALUES
             ('a',1,'01.png','image/png','visible-page'),('d',1,'01.png','image/png','blocked-page');
         INSERT INTO page_hash(hash,action,algorithm) VALUES
             ('visible-page','IGNORE','rr-v1'),('blocked-page','IGNORE','rr-v1');
         INSERT INTO historical_event(id,type,book_id,series_id,timestamp) VALUES
             ('visible','BOOK_IMPORT','a','rated','2026-01-01'),
             ('blocked','BOOK_IMPORT','d','blocked','2026-01-02'),
             ('removed','BOOK_DELETE',NULL,'no-longer-present','2026-01-03');",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    for id in [
        "all",
        "age-allow",
        "age-exclude",
        "label-allow",
        "label-exclude",
        "combined",
        "admin",
    ] {
        sqlx::query("INSERT INTO api_key(id,user_id,key_hash) VALUES (?1,?1,?2)")
            .bind(id)
            .bind(sha512_hex(id))
            .execute(&pools.writer)
            .await
            .unwrap();
    }
    let app = build_app_router(AppState::new(config, pools.clone()));
    (tmp, app, pools)
}

async fn request(app: &Router, user: &str, path: &str) -> (StatusCode, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(
            Request::get(path)
                .header("x-api-key", user)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    (
        response.status(),
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
}

async fn patch(
    app: &Router,
    path: &str,
    version: Option<&str>,
    payload: &Value,
) -> (StatusCode, Option<String>) {
    let mut request = Request::patch(path)
        .header("x-api-key", "admin")
        .header("content-type", "application/json");
    if let Some(version) = version {
        request = request.header("x-rr-if-version", version);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(payload.to_string())).unwrap())
        .await
        .unwrap();
    let version = response
        .headers()
        .get("x-rr-version")
        .map(|value| value.to_str().unwrap().to_owned());
    (response.status(), version)
}

async fn version(app: &Router, user: &str, path: &str) -> Option<String> {
    let request = Request::get(path)
        .header("x-api-key", user)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response
        .headers()
        .get("x-rr-version")
        .map(|value| value.to_str().unwrap().to_owned())
}

async fn get(app: &Router, user: &str, path: &str) -> Value {
    let (status, body) = request(app, user, path).await;
    assert_eq!(status, StatusCode::OK, "{path}");
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn policies_filter_books_series_and_search_totals_before_pagination() {
    let (_tmp, app, _) = fixture().await;
    for (user, expected, total_series) in [
        ("all", &["a", "b", "c", "d"][..], 3),
        ("age-allow", &["a", "b"][..], 1),
        ("age-exclude", &["c"][..], 1),
        ("label-allow", &["a", "b", "c"][..], 2),
        ("label-exclude", &["a", "b", "c"][..], 2),
        ("combined", &["a", "b", "c"][..], 2),
    ] {
        let page = get(&app, user, "/api/v1/books?unpaged=true").await;
        let mut ids: Vec<_> = page["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, expected, "{user}");
        assert_eq!(page["totalElements"], expected.len(), "{user}");
        let series = get(&app, user, "/api/v1/series?size=1").await;
        assert_eq!(series["totalElements"], total_series, "{user}");
        let search = get(&app, user, "/api/rr/v1/search?q=Issue&size=1").await;
        assert_eq!(search["totalElements"], expected.len(), "{user}");
    }
}

#[tokio::test]
async fn direct_media_groups_zip_navigation_and_opds_respect_the_policy() {
    let (_tmp, app, _) = fixture().await;
    let user = "label-exclude";
    for path in [
        "/api/v1/books/d",
        "/api/v1/books/d/pages",
        "/api/v1/books/d/pages/1",
        "/api/v1/books/d/pages/1/thumbnail",
        "/api/v1/books/d/thumbnail",
        "/api/v1/books/d/thumbnails",
        "/api/v1/books/d/file",
        "/api/v1/books/d/file/d.cbz",
        "/api/v1/series/blocked",
        "/api/v1/series/blocked/books",
        "/api/v1/series/blocked/thumbnail",
        "/api/v1/series/blocked/file",
        "/api/v1/books/d/readlists",
        "/api/v1/series/blocked/collections",
        "/opds/v1.2/series/blocked",
        "/opds/v1.2/books/d/pages/1",
        "/opds/v1.2/books/d/file/d.cbz",
        "/api/rr/v1/books/d/state",
    ] {
        assert_eq!(
            request(&app, user, path).await.0,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    assert_eq!(
        request(&app, "admin", "/api/rr/v1/books/d/pages/1").await.0,
        StatusCode::FORBIDDEN
    );
    let list = get(&app, user, "/api/v1/readlists/mixed").await;
    assert_eq!(list["bookIds"], json!(["a", "b"]));
    assert_eq!(list["filtered"], true);
    let slots = get(&app, user, "/api/rr/v1/readlists/mixed/slots").await;
    let slots = slots["slots"].as_array().unwrap();
    assert!(slots.iter().any(Value::is_null), "{slots:?}");
    let seen: Vec<_> = slots.iter().filter(|slot| !slot.is_null()).collect();
    assert_eq!(seen, ["a", "b"]);
    let blocked = request(&app, user, "/api/rr/v1/readlists/blocked/slots").await;
    assert_eq!(blocked.0, StatusCode::NOT_FOUND);
    let collection = get(&app, user, "/api/v1/collections/mixed").await;
    assert_eq!(collection["seriesIds"], json!(["rated"]));
    assert_eq!(collection["filtered"], true);
    for path in [
        "/api/v1/readlists/blocked",
        "/api/v1/readlists/blocked/books",
        "/api/v1/readlists/blocked/thumbnail",
        "/api/v1/readlists/blocked/file",
        "/api/v1/collections/blocked",
        "/api/v1/collections/blocked/series",
        "/api/v1/collections/blocked/thumbnail",
        "/opds/v1.2/readlists/blocked",
    ] {
        assert_eq!(
            request(&app, user, path).await.0,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    for path in [
        "/api/v1/books/a/next",
        "/api/v1/readlists/mixed/books/a/next",
    ] {
        assert_eq!(get(&app, user, path).await["id"], "b");
    }
    let history = get(&app, "admin", "/api/v1/history?size=1").await;
    assert_eq!(history["totalElements"], 1);
    assert_eq!(history["content"][0]["id"], "visible");
    let hashes = get(&app, "admin", "/api/v1/page-hashes?size=1").await;
    assert_eq!(hashes["totalElements"], 1);
    assert_eq!(hashes["content"][0]["hash"], "visible-page");
    let matches = get(&app, "admin", "/api/v1/page-hashes/blocked-page").await;
    assert_eq!(matches["totalElements"], 0);
    for path in [
        "/api/v1/page-hashes/blocked-page/thumbnail",
        "/api/v1/page-hashes/unknown/blocked-page/thumbnail",
    ] {
        assert_eq!(request(&app, "admin", path).await.0, StatusCode::NOT_FOUND);
    }
    let (status, feed) = request(&app, user, "/opds/v1.2/series").await;
    assert_eq!(status, StatusCode::OK);
    let feed = String::from_utf8(feed).unwrap();
    assert!(feed.contains("/series/rated"));
    assert!(!feed.contains("/series/blocked"));
}

#[tokio::test]
async fn legacy_and_paginated_dictionaries_only_count_visible_values() {
    let (_tmp, app, _) = fixture().await;
    for (path, expected) in [
        ("/api/v1/languages", json!(["fr"])),
        ("/api/v1/age-ratings", json!(["12"])),
        ("/api/v1/sharing-labels", json!(["allow"])),
        ("/api/v1/series/release-dates", json!(["2010"])),
        ("/api/v1/tags/book", json!(["visible-book"])),
        ("/api/v1/tags/series", json!(["visible-series"])),
        ("/api/v1/authors/names", json!(["Visible Author"])),
        ("/api/v1/authors/roles", json!(["writer"])),
    ] {
        assert_eq!(get(&app, "age-allow", path).await, expected, "{path}");
    }
    let languages = get(&app, "label-exclude", "/api/v2/languages?size=1").await;
    assert_eq!(languages["totalElements"], 2);
    assert_eq!(languages["content"], json!(["fr"]));
    let years = get(&app, "label-exclude", "/api/v2/series/release-years?size=1").await;
    assert_eq!(years["totalElements"], 2);
}

#[tokio::test]
#[ignore = "20,000-book synthetic timing sample"]
async fn synthetic_list_timing_with_and_without_content_policy() {
    use std::time::Instant;

    let (_tmp, app, pools) = fixture().await;
    sqlx::raw_sql(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1000)
         INSERT INTO series(id,library_id,name,path,file_last_modified,book_count)
         SELECT 'perf-s-'||i,'l','Synthetic '||i,'/synthetic/perf/'||i,'',20 FROM n;
         INSERT INTO series_metadata(series_id,title,title_sort,age_rating)
         SELECT id,name,name,CASE WHEN rowid%2=0 THEN 12 ELSE 18 END FROM series WHERE id LIKE 'perf-%';
         INSERT INTO series_sharing_label
         SELECT id,CASE WHEN rowid%2=0 THEN 'allow' ELSE 'deny' END FROM series WHERE id LIKE 'perf-%';
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<20)
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
         SELECT id||'-'||i,id,library_id,'Synthetic issue '||i,path||'/'||i||'.cbz',''
         FROM series CROSS JOIN n WHERE id LIKE 'perf-%';
         INSERT INTO book_metadata(book_id,title,number_sort)
         SELECT id,name,rowid%20 FROM book WHERE id LIKE 'perf-%';",
    )
    .execute(&pools.writer)
    .await
    .unwrap();

    for (path, totals) in [
        ("/api/v1/books?size=20", [20_004, 10_003]),
        ("/api/v1/series?size=20", [1_003, 502]),
    ] {
        let mut durations = [Vec::new(), Vec::new()];
        for iteration in 0..24 {
            for (index, user) in [(0, "all"), (1, "combined")] {
                let start = Instant::now();
                let page = get(&app, user, path).await;
                let millis = start.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(page["totalElements"], totals[index]);
                if iteration >= 4 {
                    durations[index].push(millis);
                }
            }
        }
        for (index, label) in [(0, "unrestricted"), (1, "age+labels")] {
            durations[index].sort_by(f64::total_cmp);
            let samples = &durations[index];
            println!(
                "{path} {label}: median={:.2} ms p95={:.2} ms",
                (samples[9] + samples[10]) / 2.0,
                samples[18]
            );
        }
    }
}

#[tokio::test]
async fn readlist_patch_precondition_rejects_stale_editors_without_writing() {
    let (_tmp, app, pools) = fixture().await;
    let path = "/api/v1/readlists/mixed";
    let members = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT book_id FROM readlist_book WHERE readlist_id='mixed' ORDER BY position",
        )
        .fetch_all(&pools.reader)
        .await
        .unwrap()
    };
    assert_eq!(version(&app, "all", path).await, None);
    let seen = version(&app, "admin", path).await.unwrap();

    // The first editor wins, and gets the version of what it wrote.
    let first = json!({"bookIds": ["b", "a", "d"]});
    let (status, written) = patch(&app, path, Some(&seen), &first).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let written = written.unwrap();
    assert_ne!(written, seen);
    assert_eq!(version(&app, "admin", path).await.unwrap(), written);

    // The second editor started from the same version, within the same second.
    let second = json!({"name": "Lost", "summary": "Lost", "bookIds": ["c"]});
    let (status, _) = patch(&app, path, Some(&seen), &second).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(members().await, ["b", "a", "d"]);
    let list = get(&app, "admin", path).await;
    assert_eq!(list["name"], "Mixed");
    assert_eq!(list["summary"], "");
    assert_eq!(version(&app, "admin", path).await.unwrap(), written);

    // Member changes made outside PATCH also count, even though updated_at stays put.
    sqlx::query("DELETE FROM readlist_book WHERE readlist_id='mixed' AND book_id='a'")
        .execute(&pools.writer)
        .await
        .unwrap();
    let (status, _) = patch(&app, path, Some(&written), &second).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(members().await, ["b", "d"]);

    // Two guarded editors at once: exactly one is written.
    let seen = version(&app, "admin", path).await.unwrap();
    let (left, right) = (json!({"bookIds": ["a"]}), json!({"bookIds": ["c"]}));
    let (left, right) = tokio::join!(
        patch(&app, path, Some(&seen), &left),
        patch(&app, path, Some(&seen), &right)
    );
    let mut statuses = [left.0, right.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [StatusCode::NO_CONTENT, StatusCode::CONFLICT]);

    // Without the header nothing changes: last write wins and no extra response header.
    let (status, version) = patch(&app, path, None, &json!({"bookIds": ["d", "a"]})).await;
    assert_eq!((status, version), (StatusCode::NO_CONTENT, None));
    assert_eq!(members().await, ["d", "a"]);
}
