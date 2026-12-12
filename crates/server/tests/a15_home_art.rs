use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_jobs::{BACKGROUND_PRIORITY, HIGH_PRIORITY, Task};
use komga_server::home::art::{
    ART_SCAN_VERSION, PageCandidate, run_analyze_book_art_at, select_sample_pages,
};
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tower::ServiceExt;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const HOME_ART: &str = "/api/rr/v1/home/art";

async fn setup_state(dir: &Path) -> AppState {
    let mut config: AppConfig =
        serde_json::from_value(json!({"database":{"path":dir.join("app.sqlite")}})).unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    let pools = DbPools::connect(&config.database).await.unwrap();
    let state = AppState::new(config, pools);
    for (id, role, all) in [
        ("admin", Role::Admin, true),
        ("reader", Role::PageStreaming, false),
        ("allow_reader", Role::PageStreaming, false),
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

async fn get(app: &Router, uri: &str, key: Option<&str>) -> (StatusCode, Value) {
    let mut req = Request::get(uri);
    if let Some(key) = key {
        req = req.header("X-API-Key", key);
    }
    let response = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, body)
}

async fn seed_home_art_fixture() -> (tempfile::TempDir, Router) {
    let dir = tempfile::tempdir().unwrap();
    let state = setup_state(dir.path()).await;
    sqlx::raw_sql(
        r#"INSERT INTO library(id,name,root,unavailable_at) VALUES
             ('main','Main','/main',NULL),
             ('private','Private','/private',NULL),
             ('offline','Offline','/offline','2026-01-01T00:00:00Z');
           INSERT INTO user_library_access(user_id,library_id) VALUES
             ('reader','main'),
             ('allow_reader','main');
           UPDATE user SET age_restriction=18, age_restriction_allow_only=0 WHERE id='reader';
           UPDATE user SET age_restriction=12, age_restriction_allow_only=1 WHERE id='allow_reader';
           INSERT INTO user_label_restriction(user_id,label,allow) VALUES
             ('reader','secret',0),
             ('allow_reader','kid-ok',1),
             ('allow_reader','blocked',0);

           INSERT INTO series(id,library_id,name,path,file_last_modified,book_count) VALUES
             ('s_wide_unread','main','Wide Unread','/main/wu','t',1),
             ('s_wide_read','main','Wide Read','/main/wr','t',1),
             ('s_page_a','main','Page A','/main/pa','t',2),
             ('s_page_b','main','Page B','/main/pb','t',1),
             ('s_multi','main','Multi','/main/m','t',1),
             ('s_kid','main','Kid','/main/k','t',1),
             ('s_hidden_s','main','Hidden Series','/main/hs','t',1),
             ('s_hidden_b','main','Hidden Book','/main/hb','t',1),
             ('s_adult','main','Adult','/main/ad','t',1),
             ('s_labeled','main','Labeled','/main/lb','t',1),
             ('s_deleted_s','main','Deleted Series','/main/ds','t',1),
             ('s_deleted_b','main','Deleted Book','/main/db','t',1),
             ('s_not_ready','main','Not Ready','/main/nr','t',1),
             ('s_private','private','Private','/private/p','t',1),
             ('s_offline','offline','Offline','/offline/o','t',1),
             ('s_ad_only','main','Ad Only','/main/ao','t',1),
             ('s_gray_wide','main','Gray Wide','/main/gw','t',1);
           UPDATE series SET deleted_at='2026-01-01T00:00:00Z' WHERE id='s_deleted_s';

           INSERT INTO series_metadata(series_id,title,title_sort,age_rating) VALUES
             ('s_wide_unread','Wide Unread','01',NULL),
             ('s_wide_read','Wide Read','02',NULL),
             ('s_page_a','Page A','03',NULL),
             ('s_page_b','Page B','04',NULL),
             ('s_multi','Multi','05',NULL),
             ('s_kid','Kid','06',8),
             ('s_hidden_s','Hidden Series','07',NULL),
             ('s_hidden_b','Hidden Book','08',NULL),
             ('s_adult','Adult','09',18),
             ('s_labeled','Labeled','10',NULL),
             ('s_deleted_s','Deleted Series','11',NULL),
             ('s_deleted_b','Deleted Book','12',NULL),
             ('s_not_ready','Not Ready','13',NULL),
             ('s_private','Private','14',NULL),
             ('s_offline','Offline','15',NULL),
             ('s_ad_only','Ad Only','16',NULL),
             ('s_gray_wide','Gray Wide','17',NULL);

           INSERT INTO series_sharing_label(series_id,label) VALUES
             ('s_labeled','secret'),
             ('s_adult','kid-ok'),
             ('s_kid','blocked');

           INSERT INTO book(id,series_id,library_id,name,path,number,file_last_modified) VALUES
             ('b_wu','s_wide_unread','main','wu','/main/wu/1.cbz',1,'t'),
             ('b_wr','s_wide_read','main','wr','/main/wr/1.cbz',1,'t'),
             ('b_pa1','s_page_a','main','pa1','/main/pa/1.cbz',1,'t'),
             ('b_pa2','s_page_a','main','pa2','/main/pa/2.cbz',2,'t'),
             ('b_pb','s_page_b','main','pb','/main/pb/1.cbz',1,'t'),
             ('b_m','s_multi','main','m','/main/m/1.cbz',1,'t'),
             ('b_kid','s_kid','main','k','/main/k/1.cbz',1,'t'),
             ('b_hs','s_hidden_s','main','hs','/main/hs/1.cbz',1,'t'),
             ('b_hb','s_hidden_b','main','hb','/main/hb/1.cbz',1,'t'),
             ('b_ad','s_adult','main','ad','/main/ad/1.cbz',1,'t'),
             ('b_lb','s_labeled','main','lb','/main/lb/1.cbz',1,'t'),
             ('b_ds','s_deleted_s','main','ds','/main/ds/1.cbz',1,'t'),
             ('b_db','s_deleted_b','main','db','/main/db/1.cbz',1,'t'),
             ('b_nr','s_not_ready','main','nr','/main/nr/1.cbz',1,'t'),
             ('b_priv','s_private','private','p','/private/p/1.cbz',1,'t'),
             ('b_off','s_offline','offline','o','/offline/o/1.cbz',1,'t'),
             ('b_ao','s_ad_only','main','ao','/main/ao/1.cbz',1,'t'),
             ('b_gw','s_gray_wide','main','gw','/main/gw/1.cbz',1,'t');
           UPDATE book SET deleted_at='2026-01-01T00:00:00Z' WHERE id='b_db';

           INSERT INTO media(book_id,media_type,status,page_count)
           SELECT id,'application/zip', CASE WHEN id='b_nr' THEN 'ERROR' ELSE 'READY' END, 5 FROM book;

           INSERT INTO user_series_state(user_id,series_id,hidden) VALUES
             ('admin','s_hidden_s',1),
             ('reader','s_hidden_s',1);
           INSERT INTO user_book_state(user_id,book_id,hidden) VALUES
             ('admin','b_hb',1),
             ('reader','b_hb',1);

           INSERT INTO read_progress(book_id,user_id,page,completed) VALUES
             ('b_wr','admin',5,1),
             ('b_wr','reader',5,1),
             ('b_pa1','reader',5,1);

           INSERT INTO book_page(book_id,page_number,file_name,media_type,width,height,file_size,is_color,is_ad_suspect) VALUES
             ('b_wu',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_wr',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_pa1',2,'02.png','image/png',800,1200,50000,1,0),
             ('b_pa1',3,'03.png','image/png',800,1200,50000,1,0),
             ('b_pa2',2,'02.png','image/png',800,1200,50000,1,0),
             ('b_pb',2,'02.png','image/png',800,1200,50000,1,0),
             ('b_m',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_m',3,'03.png','image/png',800,1200,50000,1,0),
             ('b_kid',2,'02.png','image/png',800,1200,50000,1,0),
             ('b_hs',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_hb',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_ad',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_lb',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_ds',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_db',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_nr',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_priv',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_off',2,'02.png','image/png',1600,1000,50000,1,0),
             ('b_ao',2,'02.png','image/png',1600,1000,4000,1,1),
             ('b_gw',2,'02.png','image/png',1600,1000,50000,0,0);"#,
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    (dir, build_app_router(state))
}

#[tokio::test]
async fn home_art_requires_auth_and_validates_day() {
    let (_dir, app) = seed_home_art_fixture().await;
    let (unauth, _) = get(&app, &format!("{HOME_ART}?day=2026-12-01"), None).await;
    assert_eq!(unauth, StatusCode::UNAUTHORIZED);

    let (bad_day, _) = get(&app, &format!("{HOME_ART}?day=not-a-date"), Some("admin")).await;
    assert_eq!(bad_day, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn home_art_respects_scope_series_dedup_ad_exclusion_and_unread_priority() {
    let (_dir, app) = seed_home_art_fixture().await;

    let (status, reader_body) = get(
        &app,
        &format!("{HOME_ART}?day=2026-12-01&limit=12"),
        Some("reader"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reader_body}");
    let lead = &reader_body["lead"];
    assert_eq!(lead["kind"], "wide");
    assert_eq!(lead["isColor"], true);
    let lead_book = lead["bookId"].as_str().unwrap();
    assert!(
        matches!(lead_book, "b_wu" | "b_m"),
        "reader lead must be unread wide in main library, got {lead_book}"
    );

    let pool = reader_body["pool"].as_array().unwrap();
    assert!(!pool.is_empty());
    let mut seen_series = HashSet::new();
    let forbidden_books: HashSet<&str> = [
        "b_hs", "b_hb", "b_ad", "b_lb", "b_ds", "b_db", "b_nr", "b_priv", "b_off", "b_ao", "b_gw",
    ]
    .into_iter()
    .collect();
    for item in pool {
        let bid = item["bookId"].as_str().unwrap();
        let sid = item["seriesId"].as_str().unwrap();
        assert!(
            !forbidden_books.contains(bid),
            "forbidden book leaked: {bid}"
        );
        assert!(
            seen_series.insert(sid.to_owned()),
            "duplicate series in pool: {sid}"
        );
        assert_eq!(item["isColor"], true);
    }
    // Unread items must precede read items in pool.
    let first_read_pos = pool
        .iter()
        .position(|it| matches!(it["bookId"].as_str(), Some("b_wr" | "b_pa1")));
    let last_unread_pos = pool
        .iter()
        .rposition(|it| !matches!(it["bookId"].as_str(), Some("b_wr" | "b_pa1")));
    if let (Some(r), Some(u)) = (first_read_pos, last_unread_pos) {
        assert!(
            u < r,
            "unread pool item at {u} after read item at {r}: {pool:?}"
        );
    }

    // allow_reader: age_rating<=12 allowed unless sharing label 'blocked'; adult allowed via 'kid-ok' label.
    let (status_allow, allow_body) = get(
        &app,
        &format!("{HOME_ART}?day=2026-12-01&limit=12"),
        Some("allow_reader"),
    )
    .await;
    assert_eq!(status_allow, StatusCode::OK, "{allow_body}");
    let allow_books: HashSet<String> = allow_body["pool"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["bookId"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        !allow_books.contains("b_kid"),
        "label 'blocked' must hide s_kid"
    );
    assert_ne!(allow_body["lead"]["bookId"].as_str(), Some("b_kid"));

    // Admin sees private library too (b_priv), still excludes hidden/deleted/offline/not-ready/ad.
    let (status_admin, admin_body) = get(
        &app,
        &format!("{HOME_ART}?day=2026-12-01&limit=12"),
        Some("admin"),
    )
    .await;
    assert_eq!(status_admin, StatusCode::OK, "{admin_body}");
    let admin_pool = admin_body["pool"].as_array().unwrap();
    for item in admin_pool {
        let bid = item["bookId"].as_str().unwrap();
        assert!(
            !matches!(
                bid,
                "b_hs" | "b_hb" | "b_ds" | "b_db" | "b_nr" | "b_off" | "b_ao" | "b_gw"
            ),
            "invalid book {bid} in admin pool"
        );
    }
}

#[tokio::test]
async fn home_art_is_stable_within_day_and_rotates_next_day() {
    let dir = tempfile::tempdir().unwrap();
    let state = setup_state(dir.path()).await;
    let mut sql = String::from("INSERT INTO library(id,name,root) VALUES ('lib','Lib','/lib');");
    for i in 0..30 {
        let sid = format!("s{i:02}");
        let bid = format!("b{i:02}");
        sql.push_str(&format!(
            "INSERT INTO series(id,library_id,name,path,file_last_modified,book_count) VALUES ('{sid}','lib','{sid}','/lib/{sid}','t',1);
             INSERT INTO series_metadata(series_id,title,title_sort) VALUES ('{sid}','{sid}','{sid}');
             INSERT INTO book(id,series_id,library_id,name,path,number,file_last_modified) VALUES ('{bid}','{sid}','lib','{bid}','/lib/{sid}/1.cbz',1,'t');
             INSERT INTO media(book_id,media_type,status,page_count) VALUES ('{bid}','application/zip','READY',5);
             INSERT INTO book_page(book_id,page_number,file_name,media_type,width,height,file_size,is_color,is_ad_suspect) VALUES
               ('{bid}',2,'02.png','image/png',1600,1000,50000,1,0),
               ('{bid}',3,'03.png','image/png',800,1200,50000,1,0);"
        ));
    }
    sqlx::raw_sql(&sql)
        .execute(&state.pools.writer)
        .await
        .unwrap();
    let app = build_app_router(state);

    let (s1, day1_a) = get(
        &app,
        &format!("{HOME_ART}?day=2026-12-01&limit=12"),
        Some("admin"),
    )
    .await;
    let (s2, day1_b) = get(
        &app,
        &format!("{HOME_ART}?day=2026-12-01&limit=12"),
        Some("admin"),
    )
    .await;
    let (s3, day2) = get(
        &app,
        &format!("{HOME_ART}?day=2026-12-02&limit=12"),
        Some("admin"),
    )
    .await;
    assert_eq!(
        (s1, s2, s3),
        (StatusCode::OK, StatusCode::OK, StatusCode::OK)
    );
    assert_eq!(day1_a, day1_b, "same user + day must be deterministic");
    assert_ne!(day1_a, day2, "next day must rotate lead/pool");
}

#[tokio::test]
async fn home_art_5719_books_280k_pages_under_150ms() {
    let dir = tempfile::tempdir().unwrap();
    let state = setup_state(dir.path()).await;

    let mut tx = state.pools.writer.begin().await.unwrap();
    sqlx::query("INSERT INTO library(id,name,root) VALUES ('lib1','Lib1','/lib1')")
        .execute(&mut *tx)
        .await
        .unwrap();
    for s in 0..4000 {
        let sid = format!("s{s:05}");
        sqlx::query("INSERT INTO series(id,library_id,name,path,file_last_modified,book_count) VALUES (?,'lib1',?,'/p','t',1)")
            .bind(&sid)
            .bind(&sid)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO series_metadata(series_id,title,title_sort) VALUES (?,?,'0')")
            .bind(&sid)
            .bind(&sid)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    for b in 0..5719 {
        let bid = format!("b{b:05}");
        let sid = format!("s{:05}", b % 4000);
        sqlx::query("INSERT INTO book(id,series_id,library_id,name,path,number,file_last_modified) VALUES (?,?,'lib1',?,'/b.cbz',1,'t')")
            .bind(&bid)
            .bind(&sid)
            .bind(&bid)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO media(book_id,media_type,status,page_count) VALUES (?,'application/zip','READY',49)")
            .bind(&bid)
            .execute(&mut *tx)
            .await
            .unwrap();
        if b % 5 == 0 {
            sqlx::query(
                "INSERT INTO read_progress(book_id,user_id,page,completed) VALUES (?,'admin',49,1)",
            )
            .bind(&bid)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
    }
    // Insert ~280,231 pages (49 pages/book) in batches using SQLite recursive CTE or multi-value inserts.
    sqlx::raw_sql(
        "WITH RECURSIVE nums(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM nums WHERE n < 49)
         INSERT INTO book_page(book_id,page_number,file_name,media_type,width,height,file_size,is_color,is_ad_suspect)
         SELECT b.id, nums.n, printf('%02d.png', nums.n), 'image/png',
                CASE WHEN nums.n IN (5, 25) THEN 1600 ELSE 800 END,
                CASE WHEN nums.n IN (5, 25) THEN 1000 ELSE 1200 END,
                50000,
                CASE WHEN nums.n IN (2,3,4,5,25,33) THEN (CAST(substr(b.id, 2) AS INTEGER) + nums.n) % 2 ELSE NULL END,
                CASE WHEN nums.n IN (2,3,4,5,25,33) THEN 0 ELSE NULL END
         FROM book b CROSS JOIN nums;",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let page_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_page")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert!(
        page_count >= 280_000,
        "expected >=280k pages, got {page_count}"
    );

    let app = build_app_router(state);
    // Warm up SQLite page cache once, then measure timed requests.
    let (warm_status, _) = get(
        &app,
        &format!("{HOME_ART}?day=2026-12-01&limit=12"),
        Some("admin"),
    )
    .await;
    assert_eq!(warm_status, StatusCode::OK);

    let t0 = Instant::now();
    let (status, body) = get(
        &app,
        &format!("{HOME_ART}?day=2026-12-02&limit=12"),
        Some("admin"),
    )
    .await;
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["lead"].is_object());
    assert_eq!(body["pool"].as_array().unwrap().len(), 12);
    eprintln!("A15_BENCH 5719_books {page_count}_pages elapsed_ms={elapsed_ms:.2}");
    assert!(
        elapsed_ms < 150.0,
        "home/art took {elapsed_ms:.2}ms >= 150ms"
    );
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1_u32;
    let mut s2 = 0_u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let mut crc_buf = Vec::with_capacity(4 + payload.len());
    crc_buf.extend_from_slice(kind);
    crc_buf.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

fn make_rgb_png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let row_bytes = (width as usize) * 3 + 1;
    let mut raw = vec![0_u8; row_bytes * (height as usize)];
    for y in 0..height as usize {
        raw[y * row_bytes] = 0;
        for x in 0..width as usize {
            let off = y * row_bytes + 1 + x * 3;
            raw[off..off + 3].copy_from_slice(&rgb);
        }
    }
    let mut zlib = Vec::new();
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (idx, chunk) in chunks.iter().enumerate() {
        zlib.push(u8::from(idx + 1 == chunks.len()));
        let len = chunk.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::from([137_u8, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn make_gray_png(width: u32, height: u32, luma: u8) -> Vec<u8> {
    let row_bytes = (width as usize) + 1;
    let mut raw = vec![0_u8; row_bytes * (height as usize)];
    for y in 0..height as usize {
        raw[y * row_bytes] = 0;
        for x in 0..width as usize {
            raw[y * row_bytes + 1 + x] = luma;
        }
    }
    let mut zlib = Vec::new();
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (idx, chunk) in chunks.iter().enumerate() {
        zlib.push(u8::from(idx + 1 == chunks.len()));
        let len = chunk.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::from([137_u8, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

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

async fn setup_art_state(dir: &Path, mut configure: impl FnMut(&mut AppConfig)) -> AppState {
    let mut config: AppConfig =
        serde_json::from_value(json!({"database":{"path":dir.join("app.sqlite")}})).unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    config.art.duty_percent = 100;
    configure(&mut config);
    config.validate().unwrap();
    let pools = DbPools::connect(&config.database).await.unwrap();
    AppState::new(config, pools)
}

#[test]
fn select_sample_pages_enforces_sampling_rules() {
    let mut pages = Vec::new();
    for p in 1..=20 {
        let (width, height) = if matches!(p, 1 | 3 | 6 | 9 | 12 | 15 | 18) {
            (Some(1600), Some(1000)) // wide (> 1.2x)
        } else {
            (Some(800), Some(1200))
        };
        let media_type = if p == 2 {
            "application/octet-stream" // non-image skipped
        } else if p == 4 {
            "image/svg+xml" // SVG non-raster skipped
        } else {
            "image/png"
        };
        let file_size = if p == 9 {
            Some(17 * 1024 * 1024) // > 16 MB skipped
        } else {
            Some(50_000)
        };
        pages.push(PageCandidate {
            page_number: p,
            media_type: media_type.into(),
            file_size,
            width,
            height,
        });
    }

    let picked = select_sample_pages(&pages);
    // Page 1, 2 (non-image), 4 (svg), 9 (>16 MB) must be skipped.
    assert!(!picked.contains(&1));
    assert!(!picked.contains(&2));
    assert!(!picked.contains(&4));
    assert!(!picked.contains(&9));
    // Page 3 is in 2..=4 and eligible.
    assert!(picked.contains(&3));
    // Eligible wide pages are [3, 6, 12, 15, 18]; evenly spaced (first, mid, last) => 3, 12, 18.
    assert!(picked.contains(&12));
    assert!(picked.contains(&18));
    // 2/3 of 20 is ceil(40/3) = 14.
    assert!(picked.contains(&14));
    assert!(picked.len() <= 8);

    // Total deduped count never exceeds 8 even with 2..=4 + 3 wide + 2/3.
    let many: Vec<PageCandidate> = (1..=30)
        .map(|p| PageCandidate {
            page_number: p,
            media_type: "image/png".into(),
            file_size: Some(1000),
            width: if p >= 10 { Some(1600) } else { Some(800) },
            height: Some(1000),
        })
        .collect();
    let many_picked = select_sample_pages(&many);
    assert!(many_picked.len() <= 8);
}

#[tokio::test]
async fn analyze_book_art_handles_color_gray_white_ad_corrupt_resume_and_rescan() {
    let dir = tempfile::tempdir().unwrap();
    let shelf = dir.path().join("shelf");
    let color_png = make_rgb_png(48, 32, [210, 40, 40]);
    let gray_png = make_gray_png(32, 48, 120);
    let white_ad_png = make_rgb_png(24, 24, [252, 252, 252]);
    assert!(white_ad_png.len() < 12 * 1024);
    let large_white_png = make_rgb_png(80, 80, [252, 252, 252]);
    assert!(large_white_png.len() >= 12 * 1024);

    let cbz1 = shelf.join("S1/01.cbz");
    write_cbz(
        &cbz1,
        &[
            ("01.png", &color_png),
            ("02.png", &color_png),
            ("03.png", &gray_png),
            ("04.png", &white_ad_png),
            ("05.png", &large_white_png),
            ("06.png", &gray_png),
            ("07.png", &gray_png),
        ],
    );

    let state = setup_art_state(dir.path(), |_| {}).await;
    sqlx::query("INSERT INTO library(id,name,root) VALUES ('lib','Lib',?)")
        .bind(shelf.to_str().unwrap())
        .execute(&state.pools.writer)
        .await
        .unwrap();

    state.jobs.request_scan("lib", false).await.unwrap();
    while state
        .jobs
        .run_once(|claim| {
            let st = state.clone();
            async move { st.execute_job(claim).await }
        })
        .await
        .unwrap()
    {}

    // Inject corrupt bytes on page 6 (scanner probed header from valid pages; corrupt page 6 in DB).
    // Wait: scanner skips corrupt images during scan if probe fails; so let's replace page 6 in zip
    // OR corrupt entry via a second book whose entry header passes probe_image_reader (PNG IHDR) but invalid IDAT!
    let mut bad_png = make_rgb_png(32, 32, [200, 50, 50]);
    let len = bad_png.len();
    // Corrupt IDAT payload bytes so PNG header probe succeeds on scan, but libvips decode fails.
    bad_png[len - 20] ^= 0xff;
    bad_png[len - 19] ^= 0xff;
    let cbz2 = shelf.join("S2/01.cbz");
    write_cbz(
        &cbz2,
        &[
            ("01.png", &gray_png),
            ("02.png", &color_png),
            ("03.png", &bad_png),
        ],
    );
    state.jobs.request_scan("lib", false).await.unwrap();
    while state
        .jobs
        .run_once(|claim| {
            let st = state.clone();
            async move { st.execute_job(claim).await }
        })
        .await
        .unwrap()
    {}

    let failures = state.jobs.failures().await.unwrap();
    assert!(
        failures.is_empty(),
        "corrupt page must not fail job: {failures:?}"
    );

    // Check book 1 pages: page 1 remains NULL (skipped), 2 color, 3 gray, 4 ad_suspect=1, 5 large white ad_suspect=0.
    let b1_id: String = sqlx::query_scalar("SELECT id FROM book WHERE path = ?")
        .bind(cbz1.to_str().unwrap())
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    let b1_pages: Vec<(i64, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT page_number, is_color, is_ad_suspect FROM book_page WHERE book_id = ? ORDER BY page_number",
    )
    .bind(&b1_id)
    .fetch_all(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(
        b1_pages,
        vec![
            (1, None, None),
            (2, Some(1), Some(0)),
            (3, Some(0), Some(0)),
            (4, Some(0), Some(1)),
            (5, Some(0), Some(0)),
            (6, None, None),
            (7, None, None),
        ]
    );

    // Check book 2: page 2 color, page 3 (corrupt IDAT) stays NULL without retry loop.
    let b2_id: String = sqlx::query_scalar("SELECT id FROM book WHERE path = ?")
        .bind(cbz2.to_str().unwrap())
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    let b2_pages: Vec<(i64, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT page_number, is_color, is_ad_suspect FROM book_page WHERE book_id = ? ORDER BY page_number",
    )
    .bind(&b2_id)
    .fetch_all(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(b2_pages[1], (2, Some(1), Some(0)));
    assert_eq!(b2_pages[2], (3, None, None));

    // Record scanned_at; running AnalyzeBookArt again must NOT re-scan already scanned books.
    let scanned_before: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT book_id, scanned_at, version FROM book_art_scan ORDER BY book_id")
            .fetch_all(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(scanned_before.len(), 2);
    assert_eq!(scanned_before[0].2, ART_SCAN_VERSION);

    state
        .jobs
        .enqueue(&Task::AnalyzeBookArt, BACKGROUND_PRIORITY)
        .await
        .unwrap();
    while state
        .jobs
        .run_once(|claim| {
            let st = state.clone();
            async move { st.execute_job(claim).await }
        })
        .await
        .unwrap()
    {}
    let scanned_after: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT book_id, scanned_at, version FROM book_art_scan ORDER BY book_id")
            .fetch_all(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(scanned_before, scanned_after);

    // Modify book 1 file (swap page 2 to gray) + rescan => file_size/fingerprint changed => re-scans book 1 only!
    write_cbz(
        &cbz1,
        &[
            ("01.png", &color_png),
            ("02.png", &gray_png),
            ("03.png", &gray_png),
            ("04.png", &color_png),
            ("05.png", &color_png),
        ],
    );
    state.jobs.request_scan("lib", false).await.unwrap();
    while state
        .jobs
        .run_once(|claim| {
            let st = state.clone();
            async move { st.execute_job(claim).await }
        })
        .await
        .unwrap()
    {}
    let b1_p2_after: Option<i64> =
        sqlx::query_scalar("SELECT is_color FROM book_page WHERE book_id = ? AND page_number = 2")
            .bind(&b1_id)
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(b1_p2_after, Some(0));

    // Version bump in book_art_scan triggers re-scan of book 2 even if file is unchanged.
    sqlx::query("UPDATE book_art_scan SET version = 0 WHERE book_id = ?")
        .bind(&b2_id)
        .execute(&state.pools.writer)
        .await
        .unwrap();
    state
        .jobs
        .enqueue(&Task::AnalyzeBookArt, BACKGROUND_PRIORITY)
        .await
        .unwrap();
    while state
        .jobs
        .run_once(|claim| {
            let st = state.clone();
            async move { st.execute_job(claim).await }
        })
        .await
        .unwrap()
    {}
    let b2_ver: i64 = sqlx::query_scalar("SELECT version FROM book_art_scan WHERE book_id = ?")
        .bind(&b2_id)
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(b2_ver, ART_SCAN_VERSION);

    // Re-analysis replaces the page rows, so the art results must come back by themselves.
    state
        .jobs
        .enqueue(
            &Task::AnalyzeBook {
                book_id: b1_id.clone(),
            },
            BACKGROUND_PRIORITY,
        )
        .await
        .unwrap();
    while state
        .jobs
        .run_once(|claim| {
            let st = state.clone();
            async move { st.execute_job(claim).await }
        })
        .await
        .unwrap()
    {}
    let refilled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM book_page WHERE book_id = ? AND is_color IS NOT NULL",
    )
    .bind(&b1_id)
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    assert!(refilled > 0);

    // With the library gone from disk nothing may be recorded as sampled.
    sqlx::query("UPDATE book_art_scan SET version = 0")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    std::fs::rename(&shelf, dir.path().join("unmounted")).unwrap();
    state
        .jobs
        .enqueue(&Task::AnalyzeBookArt, BACKGROUND_PRIORITY)
        .await
        .unwrap();
    while state
        .jobs
        .run_once(|claim| {
            let st = state.clone();
            async move { st.execute_job(claim).await }
        })
        .await
        .unwrap()
    {}
    let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM book_art_scan WHERE version <> 0")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(recorded, 0);
}

#[tokio::test]
async fn analyze_book_art_waits_for_nas_marker_when_the_mountpoint_still_exists() {
    let dir = tempfile::tempdir().unwrap();
    let shelf = dir.path().join("shelf");
    let offline = dir.path().join("offline");
    let color_png = make_rgb_png(48, 32, [200, 40, 40]);
    write_cbz(
        &shelf.join("S1/01.cbz"),
        &[("01.png", &color_png), ("02.png", &color_png)],
    );
    fs::write(shelf.join(".komos-library"), b"").unwrap();

    let state = setup_art_state(dir.path(), |cfg| {
        cfg.art.window = Some("23:00-06:00".into());
    })
    .await;
    sqlx::query("INSERT INTO library(id,name,root,scan_require_marker) VALUES ('lib','Lib',?,1)")
        .bind(shelf.to_str().unwrap())
        .execute(&state.pools.writer)
        .await
        .unwrap();
    state.jobs.request_scan("lib", false).await.unwrap();
    while state
        .jobs
        .run_once(|claim| {
            let st = state.clone();
            async move {
                match claim.task {
                    Task::AnalyzeBookArt => run_analyze_book_art_at(&st, &claim, (12, 0)).await,
                    _ => st.execute_job(claim).await,
                }
            }
        })
        .await
        .unwrap()
    {}
    let available: bool =
        sqlx::query_scalar("SELECT unavailable_at IS NULL FROM library WHERE id='lib'")
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    assert!(available);

    fs::rename(&shelf, &offline).unwrap();
    fs::create_dir(&shelf).unwrap();
    for (restored, expected) in [(false, 0_i64), (true, 1_i64)] {
        if restored {
            fs::remove_dir(&shelf).unwrap();
            fs::rename(&offline, &shelf).unwrap();
        }
        state
            .jobs
            .enqueue(&Task::AnalyzeBookArt, BACKGROUND_PRIORITY)
            .await
            .unwrap();
        assert!(
            state
                .jobs
                .run_once(|claim| {
                    let st = state.clone();
                    async move { run_analyze_book_art_at(&st, &claim, (2, 30)).await }
                })
                .await
                .unwrap()
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_art_scan")
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
        assert_eq!(count, expected, "mount restored: {restored}");
    }
}

#[tokio::test]
async fn analyze_book_art_respects_window_shutdown_preemption_and_memory_gate() {
    let dir = tempfile::tempdir().unwrap();
    let shelf = dir.path().join("shelf");
    let color_png = make_rgb_png(48, 32, [200, 40, 40]);
    let cbz = shelf.join("S1/01.cbz");
    write_cbz(&cbz, &[("01.png", &color_png), ("02.png", &color_png)]);

    // 1. Cross-midnight window 23:00-06:00: skips at 12:00, runs at 02:00.
    let state = setup_art_state(dir.path(), |cfg| {
        cfg.art.window = Some("23:00-06:00".into());
    })
    .await;
    sqlx::query("INSERT INTO library(id,name,root) VALUES ('lib','Lib',?)")
        .bind(shelf.to_str().unwrap())
        .execute(&state.pools.writer)
        .await
        .unwrap();
    state.jobs.request_scan("lib", false).await.unwrap();
    while state
        .jobs
        .run_once(|claim| {
            let st = state.clone();
            async move {
                match claim.task {
                    Task::AnalyzeBookArt => run_analyze_book_art_at(&st, &claim, (12, 0)).await,
                    _ => st.execute_job(claim).await,
                }
            }
        })
        .await
        .unwrap()
    {}
    let count_outside: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_art_scan")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(
        count_outside, 0,
        "must not run outside window 23:00-06:00 at 12:00"
    );

    state
        .jobs
        .enqueue(&Task::AnalyzeBookArt, BACKGROUND_PRIORITY)
        .await
        .unwrap();
    state
        .jobs
        .run_once(|claim| {
            let st = state.clone();
            async move { run_analyze_book_art_at(&st, &claim, (2, 30)).await }
        })
        .await
        .unwrap();
    let count_inside: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_art_scan")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(
        count_inside, 1,
        "must run inside cross-midnight window at 02:30"
    );

    // 2. Shutdown stops immediately without writing book_art_scan even with duty_percent = 1.
    let dir2 = tempfile::tempdir().unwrap();
    let shelf2 = dir2.path().join("shelf");
    let cbz2 = shelf2.join("S1/01.cbz");
    write_cbz(&cbz2, &[("01.png", &color_png), ("02.png", &color_png)]);
    let st2 = setup_art_state(dir2.path(), |cfg| {
        cfg.art.duty_percent = 1;
    })
    .await;
    sqlx::query("INSERT INTO library(id,name,root) VALUES ('lib','Lib',?)")
        .bind(shelf2.to_str().unwrap())
        .execute(&st2.pools.writer)
        .await
        .unwrap();
    st2.jobs.request_scan("lib", false).await.unwrap();
    while st2
        .jobs
        .run_once(|claim| {
            let st = st2.clone();
            async move {
                match claim.task {
                    Task::AnalyzeBookArt => Ok(()),
                    _ => st.execute_job(claim).await,
                }
            }
        })
        .await
        .unwrap()
    {}
    st2.request_shutdown();
    st2.jobs
        .enqueue(&Task::AnalyzeBookArt, BACKGROUND_PRIORITY)
        .await
        .unwrap();
    let t_shut = Instant::now();
    st2.jobs
        .run_once(|claim| {
            let st = st2.clone();
            async move { st.execute_job(claim).await }
        })
        .await
        .unwrap();
    assert!(t_shut.elapsed() < Duration::from_secs(1));
    let shut_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_art_scan")
        .fetch_one(&st2.pools.reader)
        .await
        .unwrap();
    assert_eq!(shut_count, 0);

    // 3. Higher-priority job preempts AnalyzeBookArt and re-enqueues AnalyzeBookArt.
    let dir3 = tempfile::tempdir().unwrap();
    let shelf3 = dir3.path().join("shelf");
    let cbz3 = shelf3.join("S1/01.cbz");
    write_cbz(&cbz3, &[("01.png", &color_png), ("02.png", &color_png)]);
    let st3 = setup_art_state(dir3.path(), |_| {}).await;
    sqlx::query("INSERT INTO library(id,name,root) VALUES ('lib','Lib',?)")
        .bind(shelf3.to_str().unwrap())
        .execute(&st3.pools.writer)
        .await
        .unwrap();
    st3.jobs.request_scan("lib", false).await.unwrap();
    while st3
        .jobs
        .run_once(|claim| {
            let st = st3.clone();
            async move {
                match claim.task {
                    Task::AnalyzeBookArt => Ok(()),
                    _ => st.execute_job(claim).await,
                }
            }
        })
        .await
        .unwrap()
    {}
    st3.jobs
        .enqueue(&Task::AnalyzeBookArt, BACKGROUND_PRIORITY)
        .await
        .unwrap();
    st3.jobs
        .enqueue(
            &Task::RefreshSeries {
                series_id: "nonexistent".into(),
            },
            HIGH_PRIORITY,
        )
        .await
        .unwrap();
    // Run AnalyzeBookArt directly via execute_job -> must yield to queued HIGH_PRIORITY job and re-enqueue itself.
    let claim_art = komga_jobs::JobQueue::new(st3.pools.clone());
    // Clear high priority temporarily? Wait: claim() picks highest priority first; so test preemption by inserting high-priority job right before run_analyze_book_art!
    st3.jobs.clear_queued().await.unwrap();
    st3.jobs
        .enqueue(&Task::AnalyzeBookArt, BACKGROUND_PRIORITY)
        .await
        .unwrap();
    let st3_bg = st3.clone();
    st3.jobs
        .run_once(|claim| async move {
            st3_bg
                .jobs
                .enqueue(
                    &Task::RefreshSeries {
                        series_id: "s_high".into(),
                    },
                    HIGH_PRIORITY,
                )
                .await
                .unwrap();
            st3_bg.execute_job(claim).await
        })
        .await
        .unwrap();
    let active = claim_art.list_active().await.unwrap();
    assert!(
        active
            .iter()
            .any(|j| matches!(j.task, Task::AnalyzeBookArt)),
        "preempted AnalyzeBookArt must re-enqueue itself: {active:?}"
    );
    let preempt_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_art_scan")
        .fetch_one(&st3.pools.reader)
        .await
        .unwrap();
    assert_eq!(preempt_count, 0);

    // 4. Memory pressure gate (> 85%) pauses AnalyzeBookArt until RSS drops <= 85%.
    let rss = Arc::new(AtomicU64::new(2000 * 1024 * 1024));
    let rss_reader = Arc::clone(&rss);
    st3.set_memory_pressure_reader(Arc::new(move || Some(rss_reader.load(Ordering::SeqCst))));
    // Remove high priority job so AnalyzeBookArt runs, then drop RSS after 120ms.
    st3.jobs.clear_queued().await.unwrap();
    st3.jobs
        .enqueue(&Task::AnalyzeBookArt, BACKGROUND_PRIORITY)
        .await
        .unwrap();
    let st3_mem = st3.clone();
    let task = tokio::spawn(async move {
        st3_mem
            .jobs
            .run_once(|claim| {
                let st = st3_mem.clone();
                async move { st.execute_job(claim).await }
            })
            .await
            .unwrap();
    });
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !task.is_finished(),
        "AnalyzeBookArt must wait while RSS > 85%"
    );
    rss.store(100 * 1024 * 1024, Ordering::SeqCst);
    st3.memory_gate.notify_rss_changed();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("AnalyzeBookArt must resume after RSS drops")
        .unwrap();
    let mem_done: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_art_scan")
        .fetch_one(&st3.pools.reader)
        .await
        .unwrap();
    assert_eq!(mem_done, 1);
}
