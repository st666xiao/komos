use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;
use tower::ServiceExt;

const FOLLOWING: &str = "/api/rr/v1/home/following";
const FINISHED: &str = "/api/rr/v1/home/finished";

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

async fn get(app: &Router, uri: &str, user: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::get(uri)
                .header("X-API-Key", user)
                .body(Body::empty())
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
             ('main','Main','/main'),
             ('private','Private','/private');
         INSERT INTO user_library_access(user_id,library_id) VALUES ('reader','main');
         UPDATE user SET age_restriction=18 WHERE id='reader';

         INSERT INTO series(id,library_id,name,path,file_last_modified,book_count,oneshot) VALUES
             ('s_follow_vol','main','Follow Vol','/main/fv','t',3,0),
             ('s_follow_ch','main','Follow Chapter','/main/fc','t',2,0),
             ('s_unread','main','Unread Series','/main/u','t',1,0),
             ('s_all_done','main','All Done','/main/ad','t',1,0),
             ('s_old_new','main','Old New','/main/on','t',2,0),
             ('s_hidden','main','Hidden Series','/main/h','t',2,0),
             ('s_adult','main','Adult Series','/main/a','t',2,0),
             ('s_private','private','Private Series','/private/p','t',2,0),
             ('s_fin_unread','main','Fin Unread','/main/fu','t',2,0),
             ('s_fin_reading','main','Fin Reading','/main/fr','t',2,0),
             ('s_fin_ended','main','Fin Ended','/main/fe','t',1,0),
             ('s_fin_await','main','Fin Await','/main/fa','t',1,0);

         INSERT INTO series_metadata(series_id,title,title_sort,status,age_rating) VALUES
             ('s_follow_vol','海港町物语','01','ONGOING',NULL),
             ('s_follow_ch','雨季研究所','02','ONGOING',NULL),
             ('s_unread','未读系列','03','ONGOING',NULL),
             ('s_all_done','全部读完','04','ONGOING',NULL),
             ('s_old_new','旧日新书','05','ONGOING',NULL),
             ('s_hidden','隐藏追更','06','ONGOING',NULL),
             ('s_adult','限制追更','07','ONGOING',18),
             ('s_private','私密追更','08','ONGOING',NULL),
             ('s_fin_unread','接下一卷系列','09','ONGOING',NULL),
             ('s_fin_reading','下一卷在读系列','10','ONGOING',NULL),
             ('s_fin_ended','已完结系列','11','ENDED',NULL),
             ('s_fin_await','下册未到系列','12','ONGOING',NULL);

         INSERT INTO book(id,series_id,library_id,name,path,number,file_last_modified,created_at) VALUES
             ('fv1','s_follow_vol','main','Vol 1','/main/fv/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('fv2','s_follow_vol','main','Vol 2','/main/fv/02.cbz',2,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-2 days')),
             ('fv3','s_follow_vol','main','Vol 3','/main/fv/03.cbz',3,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-1 days')),
             ('fv_old_unread','s_follow_vol','main','Vol 0','/main/fv/00.cbz',0,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-45 days')),

             ('fc1','s_follow_ch','main','第 40 话','/main/fc/40.cbz',40,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-10 days')),
             ('fc2','s_follow_ch','main','第 41 话','/main/fc/41.cbz',41,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-3 hours')),

             ('un1','s_unread','main','Unread 1','/main/u/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-1 hours')),

             ('ad1','s_all_done','main','Done 1','/main/ad/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-35 days')),

             ('on1','s_old_new','main','Old 1','/main/on/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-45 days')),
             ('on2','s_old_new','main','Old 2','/main/on/02.cbz',2,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-35 days')),

             ('hs1','s_hidden','main','Hidden 1','/main/h/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-20 days')),
             ('hs2','s_hidden','main','Hidden 2','/main/h/02.cbz',2,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-1 hours')),

             ('as1','s_adult','main','Adult 1','/main/a/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-20 days')),
             ('as2','s_adult','main','Adult 2','/main/a/02.cbz',2,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-1 hours')),

             ('ps1','s_private','private','Private 1','/private/p/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-20 days')),
             ('ps2','s_private','private','Private 2','/private/p/02.cbz',2,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-30 minutes')),

             ('fu1','s_fin_unread','main','FU 1','/main/fu/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-45 days')),
             ('fu2','s_fin_unread','main','FU 2','/main/fu/02.cbz',2,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),

             ('fr1','s_fin_reading','main','FR 1','/main/fr/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-15 days')),
             ('fr2','s_fin_reading','main','FR 2','/main/fr/02.cbz',2,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-10 days')),

             ('fe1','s_fin_ended','main','FE 1','/main/fe/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-15 days')),
             ('fa1','s_fin_await','main','FA 1','/main/fa/01.cbz',1,'t',strftime('%Y-%m-%dT%H:%M:%fZ','now','-15 days'));

         INSERT INTO media(book_id,media_type,status,page_count)
             SELECT id,'application/zip','READY',10 FROM book;

         INSERT INTO book_metadata(book_id,title,number,number_sort) VALUES
             ('fv1','海港町物语 1','1',1.0),
             ('fv2','海港町物语 2','2',2.0),
             ('fv3','海港町物语 3','3',3.0),
             ('fv_old_unread','海港町物语 0','0',0.0),
             ('fc1','雨季研究所 第40话','40',40.0),
             ('fc2','雨季研究所 第41话','41',41.0),
             ('un1','未读 1','1',1.0),
             ('ad1','全部读完 1','1',1.0),
             ('on1','旧日新书 1','1',1.0),
             ('on2','旧日新书 2','2',2.0),
             ('hs1','隐藏 1','1',1.0),
             ('hs2','隐藏 2','2',2.0),
             ('as1','限制 1','1',1.0),
             ('as2','限制 2','2',2.0),
             ('ps1','私密 1','1',1.0),
             ('ps2','私密 2','2',2.0),
             ('fu1','接下一卷 第1卷','1',1.0),
             ('fu2','接下一卷 第2卷','2',2.0),
             ('fr1','下一卷在读 第1卷','1',1.0),
             ('fr2','下一卷在读 第2卷','2',2.0),
             ('fe1','已完结 第1卷','1',1.0),
             ('fa1','下册未到 第1卷','1',1.0);

         INSERT INTO user_series_state(user_id,series_id,hidden) VALUES
             ('admin','s_hidden',1),
             ('reader','s_hidden',1);

         INSERT INTO read_progress(book_id,user_id,page,completed,read_at) VALUES
             ('fv1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('fc1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('ad1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('on1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('hs1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('as1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('ps1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('fu1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-1 hours')),
             ('fr1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-2 hours')),
             ('fr2','admin',3,0,strftime('%Y-%m-%dT%H:%M:%fZ','now','-30 minutes')),
             ('fe1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-3 hours')),
             ('fa1','admin',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-4 hours')),

             ('fv1','reader',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('as1','reader',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('ps1','reader',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('hs1','reader',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')),
             ('fu1','reader',10,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-1 hours'));"#,
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    (dir, build_app_router(state))
}

#[tokio::test]
async fn home_following_respects_read_history_window_permissions_and_hidden() {
    let (_dir, app) = fixture().await;

    let (status, admin_body) = get(&app, FOLLOWING, "admin").await;
    assert_eq!(status, StatusCode::OK, "{admin_body}");
    let items = admin_body["items"].as_array().unwrap();
    let ids: Vec<&str> = items
        .iter()
        .map(|item| item["seriesId"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec!["s_private", "s_adult", "s_follow_ch", "s_follow_vol"]
    );

    let ch = &items[2];
    assert_eq!(ch["newCount"], 1);
    assert_eq!(ch["unit"], "chapter");
    assert_eq!(ch["firstNewBookId"], "fc2");

    let vol = &items[3];
    assert_eq!(vol["newCount"], 2);
    assert_eq!(vol["unit"], "volume");
    assert_eq!(vol["firstNewBookId"], "fv2");
    assert_eq!(vol["firstNewNumber"], "2");
    assert_eq!(vol["lastNewNumber"], "3");

    let (status, reader_body) = get(&app, FOLLOWING, "reader").await;
    assert_eq!(status, StatusCode::OK, "{reader_body}");
    let reader_ids: Vec<&str> = reader_body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["seriesId"].as_str().unwrap())
        .collect();
    assert_eq!(reader_ids, vec!["s_follow_vol"]);
}

#[tokio::test]
async fn home_finished_returns_four_next_statuses_and_respects_permissions() {
    let (_dir, app) = fixture().await;

    let (status, admin_body) = get(&app, FINISHED, "admin").await;
    assert_eq!(status, StatusCode::OK, "{admin_body}");
    assert_eq!(admin_body["total"], 4);
    let items = admin_body["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);

    assert_eq!(items[0]["bookId"], "fu1");
    assert_eq!(items[0]["nextStatus"], "unread_next");
    assert_eq!(items[0]["nextBookId"], "fu2");
    assert_eq!(items[0]["nextBookNumber"], "2");

    assert_eq!(items[1]["bookId"], "fr1");
    assert_eq!(items[1]["nextStatus"], "reading_next");
    assert_eq!(items[1]["nextBookId"], "fr2");

    assert_eq!(items[2]["bookId"], "fe1");
    assert_eq!(items[2]["nextStatus"], "ended");
    assert!(items[2]["nextBookId"].is_null());

    assert_eq!(items[3]["bookId"], "fa1");
    assert_eq!(items[3]["nextStatus"], "awaiting_next");
    assert!(items[3]["nextBookId"].is_null());

    let (status, limited_body) = get(&app, &format!("{FINISHED}?limit=2"), "admin").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(limited_body["total"], 4);
    assert_eq!(limited_body["items"].as_array().unwrap().len(), 2);

    let (status, reader_body) = get(&app, FINISHED, "reader").await;
    assert_eq!(status, StatusCode::OK, "{reader_body}");
    assert_eq!(reader_body["total"], 1);
    assert_eq!(reader_body["items"][0]["bookId"], "fu1");
}

async fn send(app: &Router, method: &str, uri: &str, user: &str, body: Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("X-API-Key", user)
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT, "{method} {uri}");
}

async fn finished_since(app: &Router, user: &str, days: i64) -> i64 {
    let since = (chrono::Utc::now() - chrono::Duration::days(days))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let uri = format!("/api/rr/v1/me/finished-count?since={since}");
    let (status, body) = get(app, &uri, user).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["count"].as_i64().unwrap()
}

#[tokio::test]
async fn finished_count_follows_the_moment_a_book_becomes_completed() {
    let (_dir, app) = fixture().await;
    // Hidden, private and age-restricted books are left out.
    assert_eq!(finished_since(&app, "admin", 1).await, 4);
    assert_eq!(finished_since(&app, "admin", 60).await, 10);
    assert_eq!(finished_since(&app, "reader", 1).await, 1);
    assert_eq!(finished_since(&app, "reader", 60).await, 2);

    // Touching a book completed long ago does not move it into this month.
    let book = "/api/v1/books/fv1/read-progress";
    let done = json!({"completed": true});
    send(&app, "PATCH", book, "admin", done.clone()).await;
    assert_eq!(finished_since(&app, "admin", 1).await, 4);
    // Reading it again and finishing it does.
    let reading = json!({"page": 3, "completed": false});
    send(&app, "PATCH", book, "admin", reading).await;
    // The earlier finish stays in its month; a reread is one more.
    assert_eq!(finished_since(&app, "admin", 60).await, 10);
    send(&app, "PATCH", book, "admin", done).await;
    assert_eq!(finished_since(&app, "admin", 1).await, 5);
    assert_eq!(finished_since(&app, "reader", 1).await, 1);

    // Marking a series read counts; marking it unread takes it back.
    let series = "/api/v1/series/s_unread/read-progress";
    send(&app, "POST", series, "admin", json!({})).await;
    assert_eq!(finished_since(&app, "admin", 1).await, 6);
    send(&app, "DELETE", series, "admin", json!({})).await;
    assert_eq!(finished_since(&app, "admin", 1).await, 5);

    // A device may report late; its own time decides.
    let modified = (chrono::Utc::now() - chrono::Duration::days(20)).to_rfc3339();
    let progression = json!({
        "modified": modified,
        "device": {"id": "d", "name": "Device"},
        "locator": {"href": "10", "type": "image/png", "locations": {"position": 10}}
    });
    let uri = "/api/v1/books/on2/progression";
    send(&app, "PUT", uri, "admin", progression).await;
    assert_eq!(finished_since(&app, "admin", 1).await, 5);
    assert_eq!(finished_since(&app, "admin", 60).await, 12);

    let at = |days: i64| {
        (chrono::Utc::now() + chrono::Duration::days(days))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    let bounds = format!("{},{},{}", at(-60), at(-1), at(1));
    let uri = format!("/api/rr/v1/me/finished-months?bounds={bounds}");
    let (status, body) = get(&app, &uri, "admin").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["counts"], json!([7, 5]));
    assert!(body["earliest"].is_string());
    let uri = format!("/api/rr/v1/me/finished?since={}&until={}", at(-1), at(1));
    let (_, body) = get(&app, &uri, "admin").await;
    assert_eq!(body["content"].as_array().unwrap().len(), 5);
    assert_eq!(body["content"][0]["bookId"], "fv1");
    let (_, body) = get(&app, &format!("{uri}&size=2&page=2"), "admin").await;
    assert_eq!(body["content"].as_array().unwrap().len(), 1);
    let (_, body) = get(&app, &uri, "reader").await;
    assert_eq!(body["content"].as_array().unwrap().len(), 1);

    for uri in [
        "/api/rr/v1/me/finished-count",
        "/api/rr/v1/me/finished-count?since=yesterday",
        "/api/rr/v1/me/finished-months?bounds=2026-01-01T00:00:00Z",
        "/api/rr/v1/me/finished-months?bounds=2026-02-01T00:00:00Z,2026-01-01T00:00:00Z",
        "/api/rr/v1/me/finished?since=2026-01-01T00:00:00Z",
    ] {
        assert_eq!(get(&app, uri, "admin").await.0, StatusCode::BAD_REQUEST);
    }
    let uri = "/api/rr/v1/me/finished-count?since=2026-01-01T00:00:00Z";
    assert_eq!(get(&app, uri, "nobody").await.0, StatusCode::UNAUTHORIZED);
}

// Timing benchmark: run explicitly with --ignored on an idle machine.
#[tokio::test]
#[ignore]
async fn home_following_and_finished_under_100ms_on_5501_books() {
    let dir = tempfile::tempdir().unwrap();
    let state = setup(dir.path()).await;
    sqlx::raw_sql(
        r#"INSERT INTO library(id,name,root) VALUES ('main','Bench','/bench');
         CREATE TEMP TABLE bench_n(n INTEGER PRIMARY KEY);
         WITH RECURSIVE c(v) AS (VALUES(1) UNION ALL SELECT v+1 FROM c WHERE v<5501)
             INSERT INTO bench_n SELECT v FROM c;
         CREATE TEMP TABLE bench_s(s INTEGER PRIMARY KEY);
         WITH RECURSIVE c(v) AS (VALUES(0) UNION ALL SELECT v+1 FROM c WHERE v<=1833)
             INSERT INTO bench_s SELECT v FROM c;
         INSERT INTO series(id,library_id,name,path,file_last_modified,book_count)
             SELECT 's'||s,'main','Series '||s,'/bench/'||s,'t',3 FROM bench_s;
         INSERT INTO series_metadata(series_id,title,title_sort,status)
             SELECT 's'||s,'Series '||s,printf('%06d',s),CASE WHEN s%4=0 THEN 'ENDED' ELSE 'ONGOING' END FROM bench_s;
         INSERT INTO book(id,series_id,library_id,name,path,number,file_last_modified,created_at)
             SELECT 'b'||n,'s'||((n-1)/3),'main','Vol '||((n-1)%3+1),'/bench/'||n||'.cbz',((n-1)%3+1),'t',
                    CASE WHEN ((n-1)%3)=0 THEN strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days')
                         ELSE strftime('%Y-%m-%dT%H:%M:%fZ','now','-'||(n%25)||' days') END
             FROM bench_n;
         INSERT INTO media(book_id,media_type,status,page_count)
             SELECT 'b'||n,'application/zip','READY',20 FROM bench_n;
         INSERT INTO book_metadata(book_id,title,number,number_sort)
             SELECT 'b'||n,'Book '||n,CAST(((n-1)%3+1) AS TEXT),CAST(((n-1)%3+1) AS REAL) FROM bench_n;
         INSERT INTO read_progress(book_id,user_id,page,completed,read_at)
             SELECT 'b'||n,'admin',20,1,strftime('%Y-%m-%dT%H:%M:%fZ','now','-'||(n%20)||' days')
             FROM bench_n WHERE ((n-1)%3)=0 AND ((n-1)/3)<600;
         DROP TABLE bench_s;
         DROP TABLE bench_n;"#,
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();

    let app = build_app_router(state);
    for uri in [FOLLOWING, FINISHED] {
        let mut times = Vec::new();
        for _ in 0..3 {
            let start = Instant::now();
            let (status, body) = get(&app, uri, "admin").await;
            let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(!body["items"].as_array().unwrap().is_empty());
            times.push(elapsed_ms);
        }
        println!("g7a_bench_5501 uri={uri} ms={times:?}");
        let mut sorted = times.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        assert!(
            sorted[sorted.len() / 2] < 100.0,
            "{uri} median exceeded 100 ms on 5,501 books: {times:?}"
        );
    }
}

async fn book_ids(app: &Router, uri: &str) -> Vec<String> {
    let (status, body) = get(app, uri, "admin").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|book| book["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_book_left_at_the_credits_makes_room_for_the_next_one() {
    const READING: &str = "/api/v1/books?read_status=IN_PROGRESS";
    const DECK: &str = "/api/v1/books/ondeck?size=50";
    let (_dir, app) = fixture().await;
    let page = |book: &'static str, page: i64| {
        let app = app.clone();
        async move {
            send(
                &app,
                "PATCH",
                &format!("/api/v1/books/{book}/read-progress"),
                "admin",
                serde_json::json!({ "page": page }),
            )
            .await;
        }
    };
    let credits = |uri: &str| format!("{uri}&credits_as_read=true");

    // Halfway through volume 1: resumed as before, nothing on deck.
    page("un1", 5).await;
    page("fv1", 7).await;
    assert_eq!(book_ids(&app, READING).await.len(), 3);
    assert_eq!(book_ids(&app, &credits(READING)).await.len(), 3);
    assert!(!book_ids(&app, &credits(DECK)).await.contains(&"fv2".into()));

    // Two pages before the end of volume 1: volume 0 is the first unread one.
    page("fv1", 8).await;
    let reading = book_ids(&app, &credits(READING)).await;
    assert!(!reading.contains(&"fv1".into()) && reading.contains(&"un1".into()));
    assert!(
        book_ids(&app, &credits(DECK))
            .await
            .contains(&"fv_old_unread".into())
    );

    // Other clients keep Komga's answers, and the stored progress is untouched.
    assert!(book_ids(&app, READING).await.contains(&"fv1".into()));
    assert!(!book_ids(&app, DECK).await.contains(&"fv_old_unread".into()));
}
