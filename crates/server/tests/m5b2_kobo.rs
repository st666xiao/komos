use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode},
};
use http_body_util::BodyExt;
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use tower::ServiceExt;

async fn fixture() -> (tempfile::TempDir, Router, AppState) {
    let tmp = tempfile::tempdir().unwrap();
    let mut config = AppConfig::default();
    config.database.path = tmp.path().join("catalog.sqlite");
    config.storage.cache_dir = tmp.path().join("cache");
    config.oauth2.public_url = Some("https://reader.example.invalid".into());
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO library(id,name,root) VALUES ('l','Synthetic','/synthetic');
         INSERT INTO series(id,library_id,name,path,file_last_modified) VALUES
             ('visible','l','Visible','/synthetic/visible',''),
             ('restricted','l','Restricted','/synthetic/restricted','');
         INSERT INTO series_metadata(series_id,title,title_sort,age_rating)
             VALUES ('visible','Visible','Visible',12),('restricted','Restricted','Restricted',18);
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES
             ('a','visible','l','A','/synthetic/visible/a.epub','2026-01-01T00:00:00Z'),
             ('b','visible','l','B','/synthetic/visible/b.cbz','2026-01-01T00:00:00Z'),
             ('c','restricted','l','C','/synthetic/restricted/c.epub','2026-01-01T00:00:00Z');
         INSERT INTO book_metadata(book_id,title) VALUES ('a','A'),('b','B'),('c','C');
         INSERT INTO media(book_id,media_type,status,page_count) VALUES
             ('a','application/epub+zip','READY',10),
             ('b','application/zip','READY',10),
             ('c','application/epub+zip','READY',10);
         INSERT INTO user(id,email,password_hash,age_restriction,age_restriction_allow_only)
             VALUES ('reader','reader@example.invalid','!',12,1),
                    ('ordinary','ordinary@example.invalid','!',NULL,NULL);
         INSERT INTO user_role VALUES ('reader','KOBO_SYNC');",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    for id in ["reader", "ordinary", "second-key"] {
        sqlx::query("INSERT INTO api_key(id,user_id,key_hash) VALUES (?,?,?)")
            .bind(id)
            .bind(if id == "second-key" { "reader" } else { id })
            .bind(sha512_hex(id))
            .execute(&pools.writer)
            .await
            .unwrap();
    }
    let state = AppState::new(config, pools);
    let app = build_app_router(state.clone());
    (tmp, app, state)
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> (StatusCode, HeaderMap, Value) {
    let mut request = Request::builder().method(method).uri(path);
    for (key, value) in headers {
        request = request.header(*key, *value);
    }
    let reply = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let (parts, body) = reply.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    let value =
        serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body)));
    (parts.status, parts.headers, value)
}

async fn sync(app: &Router, key: &str, token: &str) -> (String, Value) {
    let (status, headers, body) = call(
        app,
        "GET",
        &format!("/kobo/{key}/v1/library/sync"),
        &[("x-kobo-synctoken", token)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let token = headers["x-kobo-synctoken"].to_str().unwrap().to_owned();
    assert!(token.starts_with("KOMGA."));
    (token, body)
}

#[tokio::test]
async fn full_delta_removal_and_key_scoped_reset() {
    let (_tmp, app, state) = fixture().await;
    let pools = &state.pools;
    let (token, initial) = sync(&app, "reader", "").await;
    assert_eq!(initial.as_array().unwrap().len(), 1);
    let metadata = &initial[0]["NewEntitlement"]["BookMetadata"];
    assert_eq!(metadata["EntitlementId"], "a");
    assert_eq!(
        metadata["DownloadUrls"][0]["Url"],
        "https://reader.example.invalid/kobo/reader/v1/books/a/file/epub?convert_kepub=false"
    );
    let (token, steady) = sync(&app, "reader", &token).await;
    assert_eq!(steady, json!([]));

    sqlx::query("UPDATE book_metadata SET title='Revised',updated_at='2026-12-01T00:00:00Z' WHERE book_id='a'")
        .execute(&pools.writer).await.unwrap();
    let (token, changed) = sync(&app, "reader", &token).await;
    assert_eq!(
        changed[0]["NewEntitlement"]["BookMetadata"]["Title"],
        "Revised"
    );
    assert_eq!(changed[1]["ChangedProductMetadata"]["Title"], "Revised");

    let (other, _) = sync(&app, "second-key", "").await;
    let (status, _, _) = call(
        &app,
        "DELETE",
        "/api/v1/syncpoints/me?key_id=second-key",
        &[("x-api-key", "reader")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, 204);
    assert_eq!(
        sync(&app, "second-key", &other).await.1[0]["NewEntitlement"]["BookMetadata"]["EntitlementId"],
        "a"
    );

    sqlx::query("DELETE FROM book WHERE id='a'")
        .execute(&pools.writer)
        .await
        .unwrap();
    let (_, removed) = sync(&app, "reader", &token).await;
    assert_eq!(
        removed[0]["ChangedEntitlement"]["BookEntitlement"]["IsRemoved"],
        true
    );
    assert_eq!(
        removed[0]["ChangedEntitlement"]["BookEntitlement"]["Id"],
        "a"
    );
}

#[tokio::test]
async fn kobo_needs_url_key_and_role_and_proxy_defaults_off() {
    let (_tmp, app, _) = fixture().await;
    for key in ["invalid", "ordinary"] {
        let (status, _, _) = call(
            &app,
            "GET",
            &format!("/kobo/{key}/ping"),
            &[("x-api-key", "reader")],
            Body::empty(),
        )
        .await;
        assert_eq!(status, 403);
    }
    let (status, _, body) = call(&app, "GET", "/kobo/reader/ping", &[], Body::empty()).await;
    assert_eq!(status, 200);
    assert_eq!(body, "pong");
    let (status, _, body) = call(&app, "PATCH", "/kobo/reader/v1/test", &[], Body::empty()).await;
    assert_eq!(status, 200);
    assert_eq!(body, json!({}));
    let (status, _, _) = call(
        &app,
        "GET",
        "/kobo/reader/v1/library/c/state",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, 403);
}

#[tokio::test]
async fn reading_state_is_returned_and_detected_incrementally() {
    let (_tmp, app, state) = fixture().await;
    let pools = &state.pools;
    let (token, _) = sync(&app, "reader", "").await;
    sqlx::query(
        "INSERT INTO read_progress(book_id,user_id,page,locator_json) VALUES ('a','reader',3,?)",
    )
    .bind(
        json!({"href":"chapter.xhtml","type":"application/xhtml+xml","koboSpan":"kobo.1.2",
            "locations":{"progression":0.25,"totalProgression":0.5}})
        .to_string(),
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    let (status, _, reading) = call(
        &app,
        "GET",
        "/kobo/reader/v1/library/a/state",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(reading[0]["CurrentBookmark"]["ProgressPercent"], 50.0);
    assert_eq!(
        reading[0]["CurrentBookmark"]["Location"]["Value"],
        "kobo.1.2"
    );
    assert_eq!(reading[0]["StatusInfo"]["Status"], "Reading");
    let (_, delta) = sync(&app, "reader", &token).await;
    assert_eq!(delta[0]["ChangedReadingState"]["ReadingState"], reading[0]);
}

#[tokio::test]
async fn paginates_additions_and_removals_and_hides_revoked_rows_mid_sync() {
    let (_tmp, app, state) = fixture().await;
    let pools = &state.pools;
    let (base, _) = sync(&app, "reader", "").await;
    sqlx::raw_sql(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<101)
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
         SELECT printf('extra%03d',i),'visible','l','Extra',printf('/synthetic/visible/%d.epub',i),'2026-01-01T00:00:00Z' FROM n;
         INSERT INTO book_metadata(book_id,title) SELECT id,'Extra' FROM book WHERE id LIKE 'extra%';
         INSERT INTO media(book_id,media_type,status) SELECT id,'application/epub+zip','READY' FROM book WHERE id LIKE 'extra%';",
    ).execute(&pools.writer).await.unwrap();

    async fn page(app: &Router, token: &str, more: bool) -> (String, Value) {
        let (status, headers, body) = call(
            app,
            "GET",
            "/kobo/reader/v1/library/sync",
            &[("x-kobo-synctoken", token)],
            Body::empty(),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(headers.contains_key("x-kobo-sync"), more);
        (
            headers["x-kobo-synctoken"].to_str().unwrap().to_owned(),
            body,
        )
    }

    let (token, first) = page(&app, &base, true).await;
    assert_eq!(first.as_array().unwrap().len(), 100);
    let (token, last) = page(&app, &token, false).await;
    assert_eq!(last.as_array().unwrap().len(), 1);
    assert_eq!(
        last[0]["NewEntitlement"]["BookEntitlement"]["Id"],
        "extra101"
    );

    sqlx::query("DELETE FROM book WHERE id LIKE 'extra%'")
        .execute(&pools.writer)
        .await
        .unwrap();
    let (next, removed) = page(&app, &token, true).await;
    assert_eq!(removed.as_array().unwrap().len(), 100);
    for item in removed.as_array().unwrap() {
        assert_eq!(
            item["ChangedEntitlement"]["BookEntitlement"]["IsRemoved"],
            true
        );
    }
    let (next, removed) = page(&app, &next, false).await;
    assert_eq!(removed.as_array().unwrap().len(), 1);
    assert_eq!(
        removed[0]["ChangedEntitlement"]["BookEntitlement"]["Id"],
        "extra101"
    );
    let (next, steady) = page(&app, &next, false).await;
    assert_eq!(steady, json!([]));

    sqlx::raw_sql(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<101)
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
         SELECT printf('new%03d',i),'visible','l','New',printf('/synthetic/visible/new%d.epub',i),'2026-01-01T00:00:00Z' FROM n;
         INSERT INTO book_metadata(book_id,title) SELECT id,'New' FROM book WHERE id LIKE 'new%';
         INSERT INTO media(book_id,media_type,status) SELECT id,'application/epub+zip','READY' FROM book WHERE id LIKE 'new%';",
    ).execute(&pools.writer).await.unwrap();
    let (next, first) = page(&app, &next, true).await;
    assert_eq!(first.as_array().unwrap().len(), 100);
    sqlx::query("UPDATE book SET series_id='restricted' WHERE id='new101'")
        .execute(&pools.writer)
        .await
        .unwrap();
    assert_eq!(page(&app, &next, false).await.1, json!([]));
}

#[tokio::test]
async fn on_deck_is_sent_as_a_tag_and_removed_when_the_next_epub_is_read() {
    let (_tmp, app, state) = fixture().await;
    let pools = &state.pools;
    sqlx::raw_sql(
        "DELETE FROM book WHERE id='b';
         UPDATE series SET book_count=2 WHERE id='visible';
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
             VALUES ('next','visible','l','Next','/synthetic/visible/next.epub','2026-01-01T00:00:00Z');
         INSERT INTO book_metadata(book_id,title,number_sort) VALUES ('next','Next',2);
         INSERT INTO media(book_id,media_type,status) VALUES ('next','application/epub+zip','READY');
         INSERT INTO read_progress(book_id,user_id,page,completed) VALUES ('a','reader',10,1);",
    ).execute(&pools.writer).await.unwrap();
    let (token, first) = sync(&app, "reader", "").await;
    assert_eq!(first[2]["NewTag"]["Tag"]["Id"], "KOMGA-ONDECK");
    assert_eq!(
        first[2]["NewTag"]["Tag"]["Items"],
        json!([
            {"RevisionId": "next", "Type": "ProductRevisionTagItem"}
        ])
    );
    sqlx::query(
        "INSERT INTO read_progress(book_id,user_id,page,completed) VALUES ('next','reader',10,1)",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    let (_, delta) = sync(&app, "reader", &token).await;
    assert_eq!(
        delta[0]["ChangedReadingState"]["ReadingState"]["EntitlementId"],
        "next"
    );
    assert_eq!(delta[1]["DeletedTag"]["Tag"]["Id"], "KOMGA-ONDECK");
}

#[tokio::test]
async fn kobo_progress_write_publishes_the_committed_user_event() {
    let (_tmp, app, state) = fixture().await;
    let user = state
        .auth_repo
        .find_by_api_key_hash(&sha512_hex("reader"))
        .await
        .unwrap()
        .unwrap()
        .user;
    let mut events = state.events.subscribe(user, None).unwrap();
    let extension = json!({
        "toc": [], "landmarks": [], "pageList": [], "isFixedLayout": true,
        "positions": [{
            "href": "chapter.xhtml", "type": "application/xhtml+xml",
            "locations": {"position": 1, "progression": 0.0, "totalProgression": 1.0}
        }],
    });
    sqlx::query("INSERT INTO epub_extension(book_id,payload) VALUES ('a',?)")
        .bind(extension.to_string())
        .execute(&state.pools.writer)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO epub_resource VALUES ('a',0,'chapter.xhtml','application/xhtml+xml',20,1)",
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    let update = json!({"ReadingStates": [{
        "LastModified": "2098-01-01T00:00:00Z",
        "CurrentBookmark": {"Location":{"Source":"ignored.xhtml"}, "ContentSourceProgressPercent":0},
        "StatusInfo":{"Status":"Finished"}
    }]});
    let (status, _, body) = call(
        &app,
        "PUT",
        "/kobo/reader/v1/library/a/state",
        &[],
        Body::from(update.to_string()),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["RequestResult"], "Success");
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.name, "ReadProgressChanged");
    assert_eq!(event.data, json!({"bookId":"a","userId":"reader"}));
    let done: bool = sqlx::query_scalar(
        "SELECT completed FROM read_progress WHERE book_id='a' AND user_id='reader'",
    )
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    assert!(done);
}

#[tokio::test]
async fn epub_last_position_completes_the_book_and_past_it_stays_invalid() {
    let (_tmp, app, state) = fixture().await;
    let position = |number: u32, href: &str, progression: f32| {
        json!({"href": href, "type": "application/xhtml+xml", "locations": {
            "position": number, "progression": progression,
            "totalProgression": number as f32 / 4.0,
        }})
    };
    let extension = json!({
        "toc": [], "landmarks": [], "pageList": [], "isFixedLayout": false,
        "positions": [position(1, "one.xhtml", 0.0), position(2, "two.xhtml", 0.0),
            position(3, "two.xhtml", 1.0 / 3.0), position(4, "two.xhtml", 2.0 / 3.0)],
    });
    sqlx::query("INSERT INTO epub_extension(book_id,payload) VALUES ('a',?)")
        .bind(extension.to_string())
        .execute(&state.pools.writer)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO epub_resource VALUES ('a',0,'one.xhtml','application/xhtml+xml',20,1),
            ('a',1,'two.xhtml','application/xhtml+xml',20,1)",
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    // Komga 1.30.1 also rejects anything past the last position; the reader clamps to it.
    for (second, progression, expected) in [
        (1, 0.5, StatusCode::NO_CONTENT),
        (2, 1.0, StatusCode::BAD_REQUEST),
        (3, 0.6666667, StatusCode::NO_CONTENT),
    ] {
        let body = json!({
            "modified": format!("2098-01-01T00:00:0{second}Z"),
            "device": {"id": "web", "name": "web"},
            "locator": {"href": "two.xhtml", "type": "application/xhtml+xml",
                "locations": {"progression": progression}},
        });
        let (status, _, _) = call(
            &app,
            "PUT",
            "/api/v1/books/a/progression",
            &[
                ("x-api-key", "reader"),
                ("content-type", "application/json"),
            ],
            Body::from(body.to_string()),
        )
        .await;
        assert_eq!(status, expected, "{progression}");
        let saved: (i64, bool) = sqlx::query_as(
            "SELECT page,completed FROM read_progress WHERE book_id='a' AND user_id='reader'",
        )
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
        assert_eq!(saved, if second == 3 { (10, true) } else { (8, false) });
    }
}

#[cfg(unix)]
#[tokio::test]
async fn configured_converter_reads_a_private_copy_and_serves_the_converted_file() {
    use std::os::unix::fs::PermissionsExt;
    let (tmp, _, mut state) = fixture().await;
    let file = tmp.path().join("Original.epub");
    std::fs::write(&file, b"original").unwrap();
    let stamp = komga_imaging::FileStamp::observed(&std::fs::metadata(&file).unwrap()).unwrap();
    let date = chrono::DateTime::from_timestamp_millis(stamp.modified_ms)
        .unwrap()
        .to_rfc3339();
    sqlx::query("UPDATE book SET path=?, file_size=?, file_last_modified=? WHERE id='a'")
        .bind(file.to_str().unwrap())
        .bind(stamp.size as i64)
        .bind(date)
        .execute(&state.pools.writer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_role VALUES ('reader','FILE_DOWNLOAD')")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    let converter = tmp.path().join("mock-kepubify");
    std::fs::write(&converter, "#!/bin/sh\n[ \"$2\" = -o ] && [ \"$(cat \"$1\")\" = original ] || exit 1\nprintf converted > \"$3\"\nprintf modified > \"$1\"\n").unwrap();
    std::fs::set_permissions(&converter, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::sync::Arc::make_mut(&mut state.config)
        .kobo
        .kepubify_path = Some(converter);
    let app = build_app_router(state);
    let (_, _, metadata) = call(
        &app,
        "GET",
        "/kobo/reader/v1/library/a/metadata",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(metadata[0]["DownloadUrls"][0]["Format"], "KEPUB");
    assert!(
        metadata[0]["DownloadUrls"][0]["Url"]
            .as_str()
            .unwrap()
            .ends_with("convert_kepub=true")
    );
    let (status, headers, body) = call(
        &app,
        "GET",
        "/kobo/reader/v1/books/a/file/epub?convert_kepub=true",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(headers["content-type"], "application/epub+zip");
    assert!(
        headers["content-disposition"]
            .to_str()
            .unwrap()
            .contains("Original.kepub.epub")
    );
    assert_eq!(body, "converted");
    assert_eq!(std::fs::read(file).unwrap(), b"original");
}
