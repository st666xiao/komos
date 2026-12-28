use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path as FsPath;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const ADMIN_KEY: &str = "g6a-admin-key";
const USER_A_KEY: &str = "g6a-user-a-key";
const USER_B_KEY: &str = "g6a-user-b-key";

const PNG_1X1: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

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

fn gzip_bytes(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff]);
    let chunks: Vec<&[u8]> = if input.is_empty() {
        vec![&[][..]]
    } else {
        input.chunks(65_535).collect()
    };
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = idx + 1 == chunks.len();
        out.push(u8::from(is_last));
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&crc32(input).to_le_bytes());
    out.extend_from_slice(&(input.len() as u32).to_le_bytes());
    out
}

fn write_cbz(path: &FsPath, pages: usize, comic_info: Option<&str>) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let file = fs::File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for i in 1..=pages {
        zip.start_file(format!("{i:03}.png"), opts).unwrap();
        zip.write_all(PNG_1X1).unwrap();
    }
    if let Some(xml) = comic_info {
        zip.start_file("ComicInfo.xml", opts).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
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

async fn drain_jobs(state: &AppState) {
    while state
        .jobs
        .run_once(|claim| state.execute_job(claim))
        .await
        .unwrap()
    {}
}

#[derive(Clone, Default)]
struct MockExtState {
    books: Arc<Mutex<HashMap<String, Value>>>,
    ehtag_gz: Arc<Mutex<Vec<u8>>>,
}

async fn start_mock_ext() -> (String, MockExtState, tokio::task::JoinHandle<()>) {
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", tcp.local_addr().unwrap());
    let shared = MockExtState::default();

    async fn get_book(State(st): State<MockExtState>, Path(id): Path<String>) -> Response {
        let map = st.books.lock().unwrap();
        if let Some(payload) = map.get(&id) {
            Json(payload.clone()).into_response()
        } else {
            Json(json!({"matched": false})).into_response()
        }
    }

    async fn get_ratings() -> Response {
        Json(json!({})).into_response()
    }

    async fn get_titles() -> Response {
        Json(json!({"version": "v1", "books": {}, "series": {}})).into_response()
    }

    async fn get_ehtag(State(st): State<MockExtState>) -> Response {
        let bytes = st.ehtag_gz.lock().unwrap().clone();
        ([(header::CONTENT_TYPE, "application/gzip")], bytes).into_response()
    }

    let router = Router::new()
        .route("/api/books/{id}", get(get_book))
        .route("/api/ratings", get(get_ratings))
        .route("/api/display-titles", get(get_titles))
        .route("/db.raw.json.gz", get(get_ehtag))
        .with_state(shared.clone());

    let handle = tokio::spawn(async move {
        axum::serve(tcp, router).await.unwrap();
    });
    (base_url, shared, handle)
}

async fn setup_server(dir: &FsPath, ext_base_url: Option<String>) -> (AppState, Router) {
    let mut config: AppConfig = serde_json::from_value(json!({
        "database": {"path": dir.join("app.sqlite")},
        "ext": {"base_url": ext_base_url}
    }))
    .unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    if let Some(ref base) = config.ext.base_url {
        config.creator_profiles.ehtag_db_url = format!("{base}/db.raw.json.gz");
    }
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
            "user_a",
            "usera@example.invalid",
            "unused",
            &[Role::PageStreaming],
            false,
        )
        .await
        .unwrap();
    state
        .auth_repo
        .create_user(
            "user_b",
            "userb@example.invalid",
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
        .insert_api_key("user-a-key", "user_a", &sha512_hex(USER_A_KEY), "user_a")
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("user-b-key", "user_b", &sha512_hex(USER_B_KEY), "user_b")
        .await
        .unwrap();
    let app = build_app_router(state.clone());
    (state, app)
}

#[tokio::test]
async fn doujin_persistence_ehtag_library_kind_and_empty_library() {
    let dir = tempfile::tempdir().unwrap();
    let (ext_url, mock_ext, _mock_handle) = start_mock_ext().await;
    let ehtag_payload = json!({
        "version": 6,
        "head": {"sha": "abc123456789"},
        "data": [
            {
                "namespace": "artist",
                "data": {
                    "aozora minato": {"name": "青空ミナト", "intro": "画师介绍", "links": ""}
                }
            },
            {
                "namespace": "group",
                "data": {
                    "moukoubou": {"name": "某某工房", "intro": "", "links": ""}
                }
            },
            {
                "namespace": "parody",
                "data": {
                    "genshin impact": {"name": "原神", "intro": "米哈游游戏", "links": ""},
                    "honkai star rail": {"name": "崩坏：星穹铁道", "intro": "", "links": ""}
                }
            },
            {
                "namespace": "character",
                "data": {
                    "raiden shogun": {"name": "雷电将军", "intro": "", "links": ""},
                    "hu tao": {"name": "胡桃", "intro": "", "links": ""}
                }
            },
            {
                "namespace": "female",
                "data": {
                    "swimsuit": {"name": "泳装", "intro": "", "links": ""}
                }
            },
            {
                "namespace": "other",
                "data": {
                    "ai generated": {"name": "AI 生成", "intro": "", "links": ""},
                    "full color": {"name": "全彩", "intro": "", "links": ""},
                    "tankoubon": {"name": "单行本", "intro": "", "links": ""}
                }
            },
            {
                "namespace": "language",
                "data": {
                    "chinese": {"name": "中文", "intro": "", "links": ""},
                    "translated": {"name": "翻译", "intro": "", "links": ""}
                }
            },
            {
                "namespace": "rows",
                "data": {
                    "parody": {"name": "原作", "intro": "", "links": ""}
                }
            }
        ]
    });
    *mock_ext.ehtag_gz.lock().unwrap() = gzip_bytes(ehtag_payload.to_string().as_bytes());

    let (state, app) = setup_server(dir.path(), Some(ext_url)).await;

    // 1. Empty library: auto resolves to normal, doujin queries return empty 200 OK.
    let empty_root = dir.path().join("empty_lib");
    fs::create_dir_all(&empty_root).unwrap();
    let (status, empty_lib) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "Empty", "root": empty_root.to_str().unwrap()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let empty_id = empty_lib["id"].as_str().unwrap().to_owned();
    drain_jobs(&state).await;

    let (status, empty_rr) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/libraries/{empty_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty_rr["rrKind"], json!("auto"));
    assert_eq!(empty_rr["resolvedKind"], json!("normal"));
    assert_eq!(empty_rr["kindEvidence"]["totalBooks"], json!(0));

    let (status, empty_books) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/doujin/books?libraryId={empty_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty_books["totalElements"], json!(0));
    assert_eq!(empty_books["content"], json!([]));

    let (status, empty_facets) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/doujin/facets?libraryId={empty_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty_facets["totalBooks"], json!(0));

    // Compat /api/v1/libraries must NOT gain rrKind/resolvedKind/kindEvidence.
    let (status, compat_libs) = api(&app, Method::GET, "/api/v1/libraries", ADMIN_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(compat_libs[0].get("rrKind").is_none());
    assert!(compat_libs[0].get("resolvedKind").is_none());
    assert!(compat_libs[0].get("kindEvidence").is_none());

    // 2. Doujin library (>50% doujinshi filenames) + normal library (<=50% doujinshi filenames).
    let doujin_root = dir.path().join("doujin_lib");
    write_cbz(
        &doujin_root.join("S1/(C104) [某某工房 (青空ミナト)] 夏の終わりの約束 (原神) [某某汉化组] [DL版] [全彩] [无修正].cbz"),
        12,
        None,
    );
    write_cbz(
        &doujin_root
            .join("S2/(COMITIA145) [青空ラボ (白石ユウ)] 星穹の記憶 (崩坏：星穹铁道) [AI生成].cbz"),
        24,
        None,
    );
    write_cbz(
        &doujin_root.join("S3/(C105) [某某工房 (青空ミナト)] 冬コミ新作 (原神) [个人汉化].cbz"),
        16,
        None,
    );
    let (_, dj_lib) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "Doujin", "root": doujin_root.to_str().unwrap()})),
    )
    .await;
    let dj_id = dj_lib["id"].as_str().unwrap().to_owned();
    drain_jobs(&state).await;

    let (status, dj_rr) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/libraries/{dj_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dj_rr["rrKind"], json!("auto"));
    assert_eq!(dj_rr["resolvedKind"], json!("doujin"));
    assert_eq!(dj_rr["kindEvidence"]["totalBooks"], json!(3));
    assert_eq!(dj_rr["kindEvidence"]["matchedBooks"], json!(3));

    // Admin can override kind, non-admin gets 403, invalid gets 400.
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/libraries/{dj_id}/kind"),
        USER_B_KEY,
        Some(json!({"rrKind": "normal"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/libraries/{dj_id}/kind"),
        ADMIN_KEY,
        Some(json!({"rrKind": "invalid_kind"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/libraries/{dj_id}/kind"),
        ADMIN_KEY,
        Some(json!({"rrKind": "normal"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, dj_rr_manual) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/libraries/{dj_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(dj_rr_manual["rrKind"], json!("normal"));
    assert_eq!(dj_rr_manual["resolvedKind"], json!("normal"));
    // Choosing the doujin kind parses books that were imported without it.
    sqlx::raw_sql("DELETE FROM rr_book_doujin")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/libraries/{dj_id}/kind"),
        ADMIN_KEY,
        Some(json!({"rrKind": "doujin"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    drain_jobs(&state).await;
    let parsed: i64 = sqlx::query_scalar("SELECT count(*) FROM rr_book_doujin")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(parsed, 3);
    // Switch back to auto
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/libraries/{dj_id}/kind"),
        ADMIN_KEY,
        Some(json!({"rrKind": "auto"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 3. Verify rr_book_doujin, rr_book_doujin_translator, rr_book_doujin_flag persisted during scan/analyze.
    let c104_id: String = sqlx::query_scalar(
        "SELECT id FROM book WHERE library_id = ? AND name LIKE '%夏の終わりの約束%'",
    )
    .bind(&dj_id)
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    let (ev, ev_key, parody, lang): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT event, event_key, parody, language FROM rr_book_doujin WHERE book_id = ?",
    )
    .bind(&c104_id)
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(ev.as_deref(), Some("C104"));
    assert_eq!(ev_key.as_deref(), Some("comiket:000104"));
    assert_eq!(parody.as_deref(), Some("原神"));
    assert_eq!(lang.as_deref(), Some("chinese"));

    let translators: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM rr_book_doujin_translator WHERE book_id = ? ORDER BY name",
    )
    .bind(&c104_id)
    .fetch_all(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(translators, vec!["某某汉化组".to_string()]);

    let flags: Vec<String> =
        sqlx::query_scalar("SELECT flag FROM rr_book_doujin_flag WHERE book_id = ? ORDER BY flag")
            .bind(&c104_id)
            .fetch_all(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(flags, vec!["colorized", "digital", "uncensored"]);

    // 4. Verify parse_filename_metadata=0 skips rr_book_doujin, and ReparseFilenames backfills it
    // even when authors_lock=1 or book_author already exists!
    let reparse_root = dir.path().join("reparse_lib");
    write_cbz(
        &reparse_root
            .join("R1/(C103) [CircleX (ArtistX)] Backfill Work (原神) [汉化组B] [DL版].cbz"),
        8,
        None,
    );
    let (_, reparse_lib) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "Reparse", "root": reparse_root.to_str().unwrap()})),
    )
    .await;
    let reparse_id = reparse_lib["id"].as_str().unwrap().to_owned();
    sqlx::query("UPDATE library SET parse_filename_metadata = 0 WHERE id = ?")
        .bind(&reparse_id)
        .execute(&state.pools.writer)
        .await
        .unwrap();
    drain_jobs(&state).await;

    let reparse_book_id: String = sqlx::query_scalar("SELECT id FROM book WHERE library_id = ?")
        .bind(&reparse_id)
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    let count_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM rr_book_doujin WHERE book_id = ?")
            .bind(&reparse_book_id)
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(count_before, 0);

    // Lock authors and insert dummy author so ReparseFilenames must STILL backfill rr_book_doujin!
    sqlx::query("UPDATE book_metadata SET authors_lock = 1 WHERE book_id = ?")
        .bind(&reparse_book_id)
        .execute(&state.pools.writer)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO book_author(book_id, name, role, ord) VALUES (?, 'LockedAuthor', 'writer', 0)",
    )
    .bind(&reparse_book_id)
    .execute(&state.pools.writer)
    .await
    .unwrap();

    api(
        &app,
        Method::PATCH,
        &format!("/api/rr/v1/libraries/{reparse_id}/filename-metadata"),
        ADMIN_KEY,
        Some(json!({"parseFilenameMetadata": true})),
    )
    .await;
    let (status, _) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/libraries/{reparse_id}/reparse-filenames"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    drain_jobs(&state).await;

    let count_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM rr_book_doujin WHERE book_id = ?")
            .bind(&reparse_book_id)
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(count_after, 1);

    // 5. All E-Hentai namespaces persisted into rr_book_tag; unmatched books have 0 rows.
    let c105_id: String =
        sqlx::query_scalar("SELECT id FROM book WHERE library_id = ? AND name LIKE '%冬コミ新作%'")
            .bind(&dj_id)
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    mock_ext.books.lock().unwrap().insert(
        c104_id.clone(),
        json!({
            "matched": true,
            "gid": 2981001,
            "token": "deadbeef",
            "url": "https://e-hentai.org/g/2981001/deadbeef/",
            "category": "Doujinshi",
            "posted": "2024-08-11",
            "rating": 4.6,
            "tags": [
                {"namespace": "artist", "value": "aozora minato"},
                {"namespace": "group", "value": "moukoubou"},
                {"namespace": "parody", "value": "genshin impact"},
                {"namespace": "character", "value": "raiden shogun"},
                {"namespace": "character", "value": "hu tao"},
                {"namespace": "female", "value": "swimsuit"},
                {"namespace": "male", "value": "sole male"},
                {"namespace": "mixed", "value": "ffm threesome"},
                {"namespace": "other", "value": "full color"},
                {"namespace": "language", "value": "chinese"},
                {"namespace": "language", "value": "translated"},
                {"namespace": "cosplayer", "value": "sample coser"},
                {"namespace": "location", "value": "tokyo"},
                {"namespace": "reclass", "value": "doujinshi"}
            ]
        }),
    );

    let (status, _) = api(
        &app,
        Method::GET,
        &format!("/api/ext/books/{c104_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = api(
        &app,
        Method::GET,
        &format!("/api/ext/books/{c105_id}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let ext_namespaces: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT namespace FROM ext_book_tag WHERE book_id = ? ORDER BY namespace",
    )
    .bind(&c104_id)
    .fetch_all(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(ext_namespaces, vec!["artist", "group"]);

    let rr_namespaces: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT namespace FROM rr_book_tag WHERE book_id = ? ORDER BY namespace",
    )
    .bind(&c104_id)
    .fetch_all(&state.pools.reader)
    .await
    .unwrap();
    assert!(rr_namespaces.contains(&"parody".to_string()));
    assert!(rr_namespaces.contains(&"character".to_string()));
    assert!(rr_namespaces.contains(&"female".to_string()));
    assert!(rr_namespaces.contains(&"male".to_string()));
    assert!(rr_namespaces.contains(&"mixed".to_string()));
    assert!(rr_namespaces.contains(&"other".to_string()));
    assert!(rr_namespaces.contains(&"language".to_string()));
    assert!(rr_namespaces.contains(&"cosplayer".to_string()));
    assert!(rr_namespaces.contains(&"location".to_string()));
    assert!(rr_namespaces.contains(&"reclass".to_string()));

    let c105_tag_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM rr_book_tag WHERE book_id = ?")
            .bind(&c105_id)
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(c105_tag_count, 0);

    // 6. Before EhTag sync -> tagGroups fall back to original tag names.
    let (status, detail_before_ehtag) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/books/{c104_id}/doujin"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let char_group_before = detail_before_ehtag["tagGroups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["namespace"] == "character")
        .unwrap();
    assert_eq!(
        char_group_before["tags"][0]["nameZh"],
        json!("raiden shogun")
    );

    // Sync EhTag -> Chinese names populated for all namespaces; rr_ehtag_entry unchanged for artist/group.
    let (status, sync_res) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/ehtag/sync",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sync_res["entriesCount"], json!(2));
    assert!(sync_res["tagNamesCount"].as_i64().unwrap() >= 10);

    let (status, detail_after_ehtag) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/books/{c104_id}/doujin"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let char_group_after = detail_after_ehtag["tagGroups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["namespace"] == "character")
        .unwrap();
    assert_eq!(char_group_after["tags"][0]["nameZh"], json!("雷电将军"));

    // Book without E-Hentai data has empty tagGroups.
    let (status, c105_detail) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/books/{c105_id}/doujin"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(c105_detail["tagGroups"], json!([]));
}

#[tokio::test]
async fn doujin_query_facets_browse_detail_blocked_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let (ext_url, mock_ext, _mock_handle) = start_mock_ext().await;
    let ehtag_payload = json!({
        "version": 6,
        "head": {"sha": "g6afulltest01"},
        "data": [
            {
                "namespace": "parody",
                "data": {
                    "genshin impact": {"name": "原神", "intro": "", "links": ""},
                    "honkai star rail": {"name": "崩坏：星穹铁道", "intro": "", "links": ""},
                    "blue archive": {"name": "碧蓝档案", "intro": "", "links": ""}
                }
            },
            {
                "namespace": "character",
                "data": {
                    "raiden shogun": {"name": "雷电将军", "intro": "", "links": ""},
                    "hu tao": {"name": "胡桃", "intro": "", "links": ""},
                    "furina": {"name": "芙宁娜", "intro": "", "links": ""}
                }
            },
            {
                "namespace": "female",
                "data": {
                    "swimsuit": {"name": "泳装", "intro": "", "links": ""},
                    "glasses": {"name": "眼镜", "intro": "", "links": ""}
                }
            },
            {
                "namespace": "other",
                "data": {
                    "ai generated": {"name": "AI 生成", "intro": "", "links": ""},
                    "full color": {"name": "全彩", "intro": "", "links": ""},
                    "tankoubon": {"name": "单行本", "intro": "", "links": ""},
                    "anthology": {"name": "合志", "intro": "", "links": ""}
                }
            },
            {
                "namespace": "language",
                "data": {
                    "chinese": {"name": "中文", "intro": "", "links": ""},
                    "japanese": {"name": "日文", "intro": "", "links": ""}
                }
            }
        ]
    });
    *mock_ext.ehtag_gz.lock().unwrap() = gzip_bytes(ehtag_payload.to_string().as_bytes());

    let (state, app) = setup_server(dir.path(), Some(ext_url)).await;

    let lib_a_root = dir.path().join("lib_a");
    let lib_b_root = dir.path().join("lib_b");

    // Library A books:
    // 1. C104 CN + 某某汉化组 + 某某工房 (青空ミナト) + 原神 + 雷电将军 + 泳装 + 全彩 (28p)
    write_cbz(
        &lib_a_root.join("S1/(C104) [某某工房 (青空ミナト)] 夏の終わりの約束 (原神) [某某汉化组] [DL版] [全彩].cbz"),
        28,
        None,
    );
    // 2. C105 JP original of the same work! (28p)
    write_cbz(
        &lib_a_root.join("S2/(C105) [某某工房 (青空ミナト)] 夏の終わりの約束 (原神) [日本語].cbz"),
        28,
        None,
    );
    // 3. C103 CN + 汉化组B + 青空ラボ (白石ユウ) + 原神 + 胡桃 + 眼镜 (40p)
    write_cbz(
        &lib_a_root.join("S3/(C103) [青空ラボ (白石ユウ)] 胡桃の夜 (原神) [汉化组B].cbz"),
        40,
        None,
    );
    // 4. COMITIA145 CN + 某某工房 (青空ミナト) + 碧蓝档案 + AI生成 (16p) -> will be blocked!
    write_cbz(
        &lib_a_root.join("S4/(COMITIA145) [某某工房 (青空ミナト)] AI本サンプル (碧蓝档案) [中国翻訳] [AI生成].cbz"),
        16,
        None,
    );
    // 5. Tankoubon with ComicInfo (publisher, releaseDate, isbn)
    write_cbz(
        &lib_a_root.join("S5/[青空ミナト] 放課後の約束 [DL版].cbz"),
        196,
        Some(
            r#"<ComicInfo>
  <Title>放課後の約束</Title>
  <Writer>青空ミナト</Writer>
  <Publisher>ワニマガジン</Publisher>
  <Year>2024</Year><Month>3</Month><Day>29</Day>
  <GTIN>978-4-86269-999-2</GTIN>
</ComicInfo>"#,
        ),
    );

    // Library B book (not accessible by user_a!)
    write_cbz(
        &lib_b_root
            .join("SB/(C105) [SecretCircle (SecretAuthor)] 秘密の同人 (崩坏：星穹铁道) [中文].cbz"),
        30,
        None,
    );

    let (_, lib_a) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "LibA", "root": lib_a_root.to_str().unwrap()})),
    )
    .await;
    let lib_a_id = lib_a["id"].as_str().unwrap().to_owned();
    let (_, lib_b) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "LibB", "root": lib_b_root.to_str().unwrap()})),
    )
    .await;
    let lib_b_id = lib_b["id"].as_str().unwrap().to_owned();
    drain_jobs(&state).await;

    // Restrict user_a to only LibA
    sqlx::query("INSERT INTO user_library_access(user_id, library_id) VALUES ('user_a', ?)")
        .bind(&lib_a_id)
        .execute(&state.pools.writer)
        .await
        .unwrap();

    // Lookup book IDs
    let b1_id: String = sqlx::query_scalar(
        "SELECT id FROM book WHERE library_id = ? AND name LIKE '%(C104)%夏の終わりの約束%'",
    )
    .bind(&lib_a_id)
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    let b2_id: String = sqlx::query_scalar(
        "SELECT id FROM book WHERE library_id = ? AND name LIKE '%(C105)%夏の終わりの約束%'",
    )
    .bind(&lib_a_id)
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    let b3_id: String =
        sqlx::query_scalar("SELECT id FROM book WHERE library_id = ? AND name LIKE '%胡桃の夜%'")
            .bind(&lib_a_id)
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    let b4_id: String = sqlx::query_scalar(
        "SELECT id FROM book WHERE library_id = ? AND name LIKE '%AI本サンプル%'",
    )
    .bind(&lib_a_id)
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    let b5_id: String = sqlx::query_scalar(
        "SELECT id FROM book WHERE library_id = ? AND name LIKE '%放課後の約束%'",
    )
    .bind(&lib_a_id)
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    let b_secret_id: String = sqlx::query_scalar("SELECT id FROM book WHERE library_id = ?")
        .bind(&lib_b_id)
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();

    // Seed E-Hentai metadata for books & sync EhTag
    {
        let mut map = mock_ext.books.lock().unwrap();
        map.insert(
            b1_id.clone(),
            json!({
                "matched": true, "gid": 1001, "token": "t1", "rating": 4.8, "posted": "2024-08-11",
                "tags": [
                    {"namespace": "parody", "value": "genshin impact"},
                    {"namespace": "character", "value": "raiden shogun"},
                    {"namespace": "female", "value": "swimsuit"},
                    {"namespace": "female", "value": "glasses"},
                    {"namespace": "other", "value": "full color"},
                    {"namespace": "language", "value": "chinese"}
                ]
            }),
        );
        map.insert(
            b2_id.clone(),
            json!({
                "matched": true, "gid": 1002, "token": "t2", "rating": 4.2, "posted": "2024-12-30",
                "tags": [
                    {"namespace": "parody", "value": "genshin impact"},
                    {"namespace": "character", "value": "raiden shogun"},
                    {"namespace": "female", "value": "swimsuit"},
                    {"namespace": "language", "value": "japanese"}
                ]
            }),
        );
        map.insert(
            b3_id.clone(),
            json!({
                "matched": true, "gid": 1003, "token": "t3", "rating": 4.5, "posted": "2023-12-30",
                "tags": [
                    {"namespace": "parody", "value": "genshin impact"},
                    {"namespace": "character", "value": "hu tao"},
                    {"namespace": "female", "value": "glasses"},
                    {"namespace": "language", "value": "chinese"}
                ]
            }),
        );
        map.insert(
            b4_id.clone(),
            json!({
                "matched": true, "gid": 1004, "token": "t4", "rating": 2.1, "posted": "2023-09-03",
                "tags": [
                    {"namespace": "parody", "value": "blue archive"},
                    {"namespace": "other", "value": "ai generated"},
                    {"namespace": "language", "value": "chinese"}
                ]
            }),
        );
        map.insert(
            b5_id.clone(),
            json!({
                "matched": true, "gid": 1005, "token": "t5", "rating": 4.9, "posted": "2024-03-29",
                "tags": [
                    {"namespace": "artist", "value": "aozora minato"},
                    {"namespace": "other", "value": "tankoubon"},
                    {"namespace": "language", "value": "japanese"}
                ]
            }),
        );
    }
    for bid in [&b1_id, &b2_id, &b3_id, &b4_id, &b5_id] {
        let (status, _) = api(
            &app,
            Method::GET,
            &format!("/api/ext/books/{bid}"),
            ADMIN_KEY,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/creator-profiles/ehtag/sync",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Mark b1 READ, b3 IN_PROGRESS
    api(
        &app,
        Method::PATCH,
        &format!("/api/v1/books/{b1_id}/read-progress"),
        USER_A_KEY,
        Some(json!({"page": 28, "completed": true})),
    )
    .await;
    api(
        &app,
        Method::PATCH,
        &format!("/api/v1/books/{b3_id}/read-progress"),
        USER_A_KEY,
        Some(json!({"page": 10, "completed": false})),
    )
    .await;

    // 1. Parse-query endpoint (Chinese name, original name, negation)
    let (status, pq) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/parse-query?q=parody%3A%E5%8E%9F%E7%A5%9E%20language%3A%E4%B8%AD%E6%96%87%20-other%3Aai%E7%94%9F%E6%88%90",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pq["filters"]["parody"], json!(["genshin impact"]));
    assert_eq!(pq["filters"]["language"], json!(["chinese"]));
    assert_eq!(pq["filters"]["excludeTag"], json!(["other:ai generated"]));

    let (status, pq_en) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/parse-query?q=parody%3A%22genshin%20impact%22%20-other%3A%22ai%20generated%22",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pq_en["filters"]["parody"], json!(["genshin impact"]));
    assert_eq!(
        pq_en["filters"]["excludeTag"],
        json!(["other:ai generated"])
    );

    // 2. Books list: filters (parody, character, group, artist, event range, language, translator,
    //    tag include/exclude with all/any, flags, pages, readStatus) & sorts & groupBy=circle
    let (status, genshin_cn) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/books?q=parody%3A%E5%8E%9F%E7%A5%9E%20language%3A%E4%B8%AD%E6%96%87&sort=event,desc",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(genshin_cn["totalElements"], json!(2));
    assert_eq!(genshin_cn["content"][0]["id"], json!(b1_id)); // C104 before C103
    assert_eq!(genshin_cn["content"][1]["id"], json!(b3_id));
    assert_eq!(genshin_cn["content"][0]["event"], json!("C104"));
    assert_eq!(genshin_cn["content"][0]["circles"], json!(["某某工房"]));
    assert_eq!(genshin_cn["content"][0]["authors"], json!(["青空ミナト"]));
    assert_eq!(genshin_cn["content"][0]["pageCount"], json!(28));

    // Event range C103..C104 excludes C105
    let (status, ev_range) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/books?eventFrom=C103&eventTo=C104&sort=pageCount,desc",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ev_range["totalElements"], json!(2));
    assert_eq!(ev_range["content"][0]["id"], json!(b3_id)); // 40p before 28p

    // tagMode=all vs tagMode=any + excludeTag
    let (status, tag_all) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/books?tag=female:swimsuit&tag=female:glasses&tagMode=all",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tag_all["totalElements"], json!(1));
    assert_eq!(tag_all["content"][0]["id"], json!(b1_id));

    let (status, tag_any) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/books?tag=female:swimsuit&tag=female:glasses&tagMode=any&excludeTag=other:full%20color",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tag_any["totalElements"], json!(2)); // b2 + b3 (b1 excluded by full color)

    // groupBy=circle
    let (status, grouped) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/books?parody=%E5%8E%9F%E7%A5%9E&groupBy=circle",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(grouped["groupedBy"], json!("circle"));
    assert_eq!(grouped["totalGroups"], json!(2));

    // Sort by rating,desc & readStatus=READ & minPages/maxPages
    let (status, read_only) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/books?readStatus=READ&minPages=20&maxPages=35&sort=rating,desc",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read_only["totalElements"], json!(1));
    assert_eq!(read_only["content"][0]["id"], json!(b1_id));

    let (status, recent) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/books?wall_feed=read&size=1",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{recent}");
    assert_eq!(recent["content"][0]["id"], json!(b1_id));
    assert_eq!(recent["content"][0]["hasReadProgress"], json!(true));

    // 3. Facets: includes 0 counts when filtered out!
    let (status, facets) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/facets?parody=%E5%8E%9F%E7%A5%9E&language=japanese",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(facets["totalBooks"], json!(1)); // only b2 matches Genshin + Japanese
    let hu_tao = facets["characters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["value"] == "hu tao")
        .unwrap();
    assert_eq!(hu_tao["nameZh"], json!("胡桃"));
    assert_eq!(hu_tao["count"], json!(0)); // present with count 0!
    let raiden = facets["characters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["value"] == "raiden shogun")
        .unwrap();
    assert_eq!(raiden["count"], json!(1));

    // 4. Parodies / Events / Translators list & detail
    let (status, parodies) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/parodies",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let genshin_item = parodies["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "genshin impact")
        .unwrap();
    assert_eq!(genshin_item["nameZh"], json!("原神"));
    assert_eq!(genshin_item["bookCount"], json!(3));
    assert_eq!(genshin_item["latestEvent"], json!("C105"));

    let (status, parody_detail) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/parodies/%E5%8E%9F%E7%A5%9E?groupBy=event",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parody_detail["bookCount"], json!(3));
    assert!(!parody_detail["sections"].as_array().unwrap().is_empty());
    assert!(
        !parody_detail["topCharacters"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let (status, events) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/events",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!events["content"].as_array().unwrap().is_empty());

    let (status, event_detail) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/events/C104?groupBy=circle",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(event_detail["bookCount"], json!(1));

    let (status, translators) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/translators",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        translators["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "某某汉化组")
    );

    let (status, tr_detail) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/translators/%E6%9F%90%E6%9F%90%E6%B1%89%E5%8C%96%E7%BB%84",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tr_detail["bookCount"], json!(1));

    // 5. Single book detail: otherLanguages, related, tankoubon
    let (status, b1_detail) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/books/{b1_id}/doujin"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(b1_detail["kind"], json!("doujinshi"));
    assert_eq!(b1_detail["isTankoubon"], json!(false));
    assert!(
        b1_detail["otherLanguages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["id"] == b2_id)
    );
    assert!(
        !b1_detail["related"]["sameParody"]["books"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let (status, b5_detail) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/books/{b5_id}/doujin"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(b5_detail["kind"], json!("tankoubon"));
    assert_eq!(b5_detail["isTankoubon"], json!(true));
    assert_eq!(b5_detail["tankoubon"]["publisher"], json!("ワニマガジン"));
    assert_eq!(b5_detail["tankoubon"]["releaseDate"], json!("2024-03-29"));
    assert_eq!(b5_detail["tankoubon"]["isbn"], json!("9784862699992"));

    // 6. Blocked tags: invalid preference rejected, valid saved, filters books by default, ignoreBlocked=true disables it
    let (status, _) = api(
        &app,
        Method::PATCH,
        "/api/rr/v1/preferences",
        USER_A_KEY,
        Some(json!({"doujinBlockedTags": "bad"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, prefs) = api(
        &app,
        Method::PATCH,
        "/api/rr/v1/preferences",
        USER_A_KEY,
        Some(json!({"doujinBlockedTags": [{"namespace": "other", "value": "AI Generated"}]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        prefs["doujinBlockedTags"],
        json!([{"namespace": "other", "value": "ai generated"}])
    );

    let (status, books_blocked) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/books",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(books_blocked["totalElements"], json!(4)); // b4 blocked!
    assert_eq!(books_blocked["blockedCount"], json!(1));
    assert_eq!(books_blocked["blockedTagsActive"], json!(true));

    let (status, books_unblocked) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/books?ignoreBlocked=true",
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(books_unblocked["totalElements"], json!(5));
    assert_eq!(books_unblocked["blockedCount"], json!(0));
    assert_eq!(books_unblocked["blockedTagsActive"], json!(false));

    let (status, b4_detail) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/books/{b4_id}/doujin"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let other_group = b4_detail["tagGroups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["namespace"] == "other")
        .unwrap();
    assert_eq!(other_group["tags"][0]["blocked"], json!(true));

    // user_b has no blocked tags (per-user isolation) AND sees LibB.
    let (status, user_b_books) = api(
        &app,
        Method::GET,
        "/api/rr/v1/doujin/books",
        USER_B_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(user_b_books["totalElements"], json!(6));
    assert_eq!(user_b_books["blockedCount"], json!(0));

    // 7. Permissions: user_a must NOT see LibB in books, parodies, or single book detail (404).
    assert!(
        !books_unblocked["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["id"] == b_secret_id)
    );
    let (status, _) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/books/{b_secret_id}/doujin"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        !parodies["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "崩坏：星穹铁道")
    );
}
