use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::auth::sha512_hex;
use komga_server::{AppState, build_app_router};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command};
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const EVENTS: &str = "/sse/v1/events";
const EMAIL: &str = "w8-admin@example.invalid";
const READER: &str = "w8-reader@example.invalid";
const PASSWORD: &str = "synthetic-w8-password";

struct Fixture {
    dir: tempfile::TempDir,
    state: AppState,
    app: Router,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = AppConfig::default();
        config.database.path = dir.path().join("test.sqlite");
        config.storage.cache_dir = dir.path().join("cache");
        config.auth.upgrade_legacy_bcrypt = false;
        let state = AppState::new(
            config.clone(),
            DbPools::connect(&config.database).await.unwrap(),
        );
        let hash = bcrypt::hash(PASSWORD, 4).unwrap();
        for (id, email, roles, all) in [
            (
                "admin",
                EMAIL,
                &[Role::Admin, Role::PageStreaming][..],
                true,
            ),
            ("reader", READER, &[Role::PageStreaming][..], false),
        ] {
            state
                .auth_repo
                .create_user(id, email, &hash, roles, all)
                .await
                .unwrap();
        }
        let app = build_app_router(state.clone());
        Self { dir, state, app }
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        auth: Option<(&str, &str)>,
        body: Value,
    ) -> Response {
        let mut request = Request::builder().method(method).uri(path);
        if let Some((name, value)) = auth {
            request = request.header(name, value);
        }
        self.app
            .clone()
            .oneshot(
                request
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn admin(&self, method: &str, path: &str, body: Value) -> Response {
        self.request(method, path, Some(("authorization", &basic(EMAIL))), body)
            .await
    }

    async fn stream(&self, email: &str) -> Body {
        let response = self
            .request(
                "GET",
                EVENTS,
                Some(("authorization", &basic(email))),
                Value::Null,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        response.into_body()
    }

    async fn create_library(&self) -> Response {
        let root = self.dir.path().join("library");
        std::fs::create_dir_all(&root).unwrap();
        self.admin(
            "POST",
            "/api/v1/libraries",
            json!({"name": "W8", "root": root}),
        )
        .await
    }
}

fn basic(email: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{email}:{PASSWORD}")))
}

async fn json_body(response: Response) -> Value {
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

async fn message(body: &mut Body) -> String {
    let frame = timeout(Duration::from_secs(3), body.frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap()
}

#[tokio::test]
async fn authentication_and_heartbeat() {
    let fixture = Fixture::new().await;
    assert_eq!(
        fixture
            .request("GET", EVENTS, None, Value::Null)
            .await
            .status(),
        401
    );
    let response = fixture.admin("GET", "/api/v1/users/me", Value::Null).await;
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let (_, token) = cookie.split_once('=').unwrap();
    let key = "synthetic-w8-api-key";
    fixture
        .state
        .auth_repo
        .insert_api_key("w8-key", "admin", &sha512_hex(key), "test")
        .await
        .unwrap();
    for auth in [
        ("authorization", basic(EMAIL).as_str()),
        ("cookie", cookie),
        ("x-auth-token", token),
        ("x-api-key", key),
    ] {
        let response = fixture
            .request("GET", EVENTS, Some(auth), Value::Null)
            .await;
        assert_eq!(response.status(), 200, "{}", auth.0);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
    }
    let mut body = fixture.stream(READER).await;
    assert_eq!(
        timeout(Duration::from_secs(17), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data()
            .unwrap(),
        ":heartbeat\n\n",
    );
}

#[tokio::test]
async fn scan_filters_catalog_and_progress_and_session_events() {
    let fixture = Fixture::new().await;
    let mut admin = fixture.stream(EMAIL).await;
    let mut reader = fixture.stream(READER).await;
    let series = fixture.dir.path().join("library/Series");
    std::fs::create_dir_all(&series).unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(series.join("Book.cbz")).unwrap());
    zip.start_file("01.png", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(&hex::decode("89504e470d0a1a0a0000000d49484452000000010000000108000000003a7e9b550000000a49444154789c636000000002000148afa4710000000049454e44ae426082").unwrap()).unwrap();
    zip.finish().unwrap();
    let response = fixture.create_library().await;
    assert_eq!(response.status(), 200);
    let library = json_body(response).await["id"].as_str().unwrap().to_owned();
    let state = fixture.state.clone();
    assert!(
        fixture
            .state
            .jobs
            .run_once(|claim| state.execute_job(claim))
            .await
            .unwrap()
    );
    let mut events = Vec::new();
    for _ in 0..3 {
        events.push(message(&mut admin).await);
    }
    for name in ["LibraryAdded", "SeriesAdded", "BookAdded"] {
        assert!(
            events
                .iter()
                .any(|event| event.contains(name) && event.contains(&library)),
            "{events:?}"
        );
    }
    assert!(
        timeout(Duration::from_millis(100), reader.frame())
            .await
            .is_err()
    );

    let book: String = sqlx::query_scalar("SELECT id FROM book")
        .fetch_one(&fixture.state.pools.reader)
        .await
        .unwrap();
    let state = fixture.state.clone();
    assert!(
        fixture
            .state
            .jobs
            .run_once(|claim| state.execute_job(claim))
            .await
            .unwrap()
    );
    assert!(message(&mut reader).await.contains("ThumbnailBookAdded"));
    let response = fixture
        .admin(
            "PATCH",
            &format!("/api/v1/books/{book}/read-progress"),
            json!({"completed":true}),
        )
        .await;
    assert_eq!(response.status(), 204);
    loop {
        if message(&mut admin).await.contains("ReadProgressChanged") {
            break;
        }
    }
    assert!(
        timeout(Duration::from_millis(100), reader.frame())
            .await
            .is_err()
    );
    let response = fixture
        .admin(
            "PUT",
            &format!("/api/v1/books/{book}/progression"),
            json!({
                "modified":"2099-01-01T00:00:00Z", "device":{"id":"fixture","name":"Fixture"},
                "locator":{"href":"1.png","type":"image/png","locations":{"position":1}},
            }),
        )
        .await;
    assert_eq!(response.status(), 204);
    let updated = message(&mut admin).await;
    assert!(updated.contains("ReadProgressChanged") && updated.contains(&book));
    assert!(
        timeout(Duration::from_millis(100), reader.frame())
            .await
            .is_err()
    );
    assert_eq!(
        fixture
            .admin("DELETE", "/api/v2/users/reader", Value::Null)
            .await
            .status(),
        204
    );
    assert!(message(&mut reader).await.contains("SessionExpired"));
    assert!(
        timeout(Duration::from_secs(2), reader.frame())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn rolled_back_library_write_does_not_publish() {
    let fixture = Fixture::new().await;
    let mut body = fixture.stream(EMAIL).await;
    sqlx::query(
        "CREATE TRIGGER w8_abort BEFORE INSERT ON job BEGIN SELECT RAISE(ABORT,'w8 rollback'); END",
    )
    .execute(&fixture.state.pools.writer)
    .await
    .unwrap();
    assert_eq!(fixture.create_library().await.status(), 500);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM library")
        .fetch_one(&fixture.state.pools.reader)
        .await
        .unwrap();
    assert_eq!(count, 0);
    assert!(
        timeout(Duration::from_millis(150), body.frame())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_slow_stream_is_disconnected_without_blocking_mutations() {
    let fixture = Fixture::new().await;
    let mut body = fixture.stream(EMAIL).await;
    let library = json_body(fixture.create_library().await).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    timeout(Duration::from_secs(8), async {
        for index in 0..300 {
            assert_eq!(
                fixture
                    .admin(
                        "PATCH",
                        &format!("/api/v1/libraries/{library}"),
                        json!({"name": format!("W8 {index}")})
                    )
                    .await
                    .status(),
                204
            );
        }
    })
    .await
    .unwrap();
    assert!(
        timeout(Duration::from_secs(2), body.frame())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn task_queue_snapshot_uses_upstream_names_and_admin_scope() {
    use komga_jobs::{DEFAULT_PRIORITY, Task};

    let fixture = Fixture::new().await;
    let mut admin = fixture.stream(EMAIL).await;
    let mut reader = fixture.stream(READER).await;
    for task in [
        Task::ScanLibrary {
            library_id: "library".into(),
            deep: false,
        },
        Task::AnalyzeBook {
            book_id: "book".into(),
        },
        Task::ReanalyzeBook {
            book_id: "different-book".into(),
        },
        Task::RefreshBook {
            book_id: "book".into(),
        },
        Task::RefreshSeriesWithArtwork {
            series_id: "series".into(),
        },
        Task::EmptyTrash {
            library_id: "library".into(),
        },
        Task::RegenerateThumbnails {
            for_bigger_result_only: true,
        },
        Task::RegenerateBookThumbnail {
            book_id: "book".into(),
            for_bigger_result_only: true,
        },
    ] {
        fixture
            .state
            .jobs
            .enqueue(&task, DEFAULT_PRIORITY)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE job SET failed_at_ms=1 WHERE entity_id='different-book'")
        .execute(&fixture.state.pools.writer)
        .await
        .unwrap();

    fixture
        .state
        .jobs
        .publish_status(&fixture.state.events)
        .await
        .unwrap();
    let frame = message(&mut admin).await;
    let (name, payload) = frame.split_once('\n').unwrap();
    assert_eq!(name, "event:TaskQueueStatus");
    assert_eq!(
        serde_json::from_str::<Value>(payload.strip_prefix("data:").unwrap()).unwrap(),
        json!({"count": 7, "countByType": {
            "ScanLibrary": 1, "AnalyzeBook": 1, "RefreshBookMetadata": 1,
            "RefreshSeriesMetadata": 1, "EmptyTrash": 1,
            "FindBookThumbnailsToRegenerate": 1, "GenerateBookThumbnail": 1
        }})
    );
    assert!(
        timeout(Duration::from_millis(100), reader.frame())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn logout_revokes_only_its_stream_and_shutdown_refuses_reconnect() {
    let fixture = Fixture::new().await;
    let login = || fixture.admin("GET", "/api/v1/users/me", Value::Null);
    let first = login().await;
    let second = login().await;
    let cookie = |response: &Response| {
        response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    };
    let first = cookie(&first);
    let second = cookie(&second);
    assert_ne!(first, second);

    let mut revoked = fixture
        .request("GET", EVENTS, Some(("cookie", &first)), Value::Null)
        .await
        .into_body();
    let mut retained = fixture
        .request("GET", EVENTS, Some(("cookie", &second)), Value::Null)
        .await
        .into_body();
    assert_eq!(
        fixture
            .request("POST", "/api/logout", Some(("cookie", &first)), Value::Null)
            .await
            .status(),
        204
    );
    assert!(message(&mut revoked).await.contains("SessionExpired"));
    assert!(
        timeout(Duration::from_secs(2), revoked.frame())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        timeout(Duration::from_millis(100), retained.frame())
            .await
            .is_err()
    );

    fixture.state.events.shutdown();
    assert!(
        timeout(Duration::from_secs(2), retained.frame())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .request("GET", EVENTS, Some(("cookie", &second)), Value::Null)
            .await
            .status(),
        503
    );
}

#[cfg(unix)]
struct Server(Child);

impl Server {
    fn spawn(dir: &Path, db_path: &Path, log_path: &Path) -> Self {
        let log = std::fs::File::create(log_path).unwrap();
        Self(
            Command::new(env!("CARGO_BIN_EXE_komga-server"))
                // The child picks the port, so nothing can take it before the child binds.
                .env("KOMGA_RS_BIND_ADDR", "127.0.0.1:0")
                .env("KOMGA_RS_LOG_JSON", "true")
                .env("RUST_LOG", "info")
                .env("KOMGA_RS_DB_PATH", db_path)
                .env("KOMGA_RS_CACHE_DIR", dir.join("child-cache"))
                .env("KOMGA_RS_WEB_DIST_DIR", dir.join("absent"))
                .env("KOMGA_RS_DATA_DIR", dir.join("child-data"))
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap(),
        )
    }

    fn signal(&self, signal: &str) {
        assert!(
            Command::new("kill")
                .args([signal, &self.0.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
    }

    async fn assert_clean_exit(&mut self, limit: Duration) {
        timeout(limit, async {
            loop {
                if let Some(status) = self.0.try_wait().unwrap() {
                    assert!(status.success(), "{status}");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn sigterm_exits_with_an_open_sse_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let fixture = Fixture::new().await;
    // An API key avoids bcrypt and the Argon2 upgrade, which are slow in unoptimized builds.
    let key = "synthetic-w8-sigterm-key";
    fixture
        .state
        .auth_repo
        .insert_api_key("w8-sigterm", "admin", &sha512_hex(key), "test")
        .await
        .unwrap();
    let log_path = fixture.dir.path().join("child.log");
    let mut server = Server::spawn(
        fixture.dir.path(),
        &fixture.state.config.database.path,
        &log_path,
    );
    // Start-up speed is not under test; only a hung or dead child should fail here.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let address = loop {
        let output = String::from_utf8_lossy(&std::fs::read(&log_path).unwrap()).into_owned();
        let listening = output
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find_map(|line| Some(line["fields"]["listening"].as_str()?.to_owned()));
        if let Some(address) = listening {
            break address;
        }
        if let Some(status) = server.0.try_wait().unwrap() {
            panic!("server exited during start-up with {status}:\n{output}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "server did not listen in time:\n{output}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    let mut socket = tokio::net::TcpStream::connect(&address).await.unwrap();
    socket
        .write_all(
            format!("GET {EVENTS} HTTP/1.1\r\nHost: {address}\r\nX-API-Key: {key}\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut buf = [0; 1024];
    let len = timeout(Duration::from_secs(30), socket.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert!(
        buf[..len].starts_with(b"HTTP/1.1 200"),
        "{:?}",
        String::from_utf8_lossy(&buf[..len])
    );
    server.signal("-TERM");
    server.assert_clean_exit(Duration::from_secs(4)).await;
}

#[tokio::test]
async fn signals_during_start_up_exit_cleanly() {
    use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};
    use sqlx::{ConnectOptions, Connection};

    for (signal, delay) in [("-TERM", 0), ("-TERM", 300), ("-INT", 0), ("-INT", 300)] {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.sqlite");
        // Holding the write lock keeps the child in its first migration until its 15 s busy
        // timeout, so it cannot reach serving however the two processes are scheduled.
        let mut lock = SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .connect()
            .await
            .unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut lock)
            .await
            .unwrap();
        let log_path = dir.path().join("child.log");
        let mut server = Server::spawn(dir.path(), &db_path, &log_path);
        timeout(Duration::from_secs(60), async {
            while !std::fs::read(&log_path).unwrap().contains(&b'\n') {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(delay)).await;
        server.signal(signal);
        // Waiting out the lock instead would end in a migration error, not a clean exit.
        server.assert_clean_exit(Duration::from_secs(10)).await;
        let output = std::fs::read_to_string(&log_path).unwrap();
        assert!(!output.contains("listening"), "{signal}: {output}");

        sqlx::query("ROLLBACK").execute(&mut lock).await.unwrap();
        lock.close().await.unwrap();
        let mut config = AppConfig::default();
        config.database.path = db_path;
        DbPools::connect(&config.database).await.unwrap();
    }
}

#[tokio::test]
async fn sse_content_policy_filters_entity_and_group_member_ids() {
    use komga_core::events::{Change, Event};

    let fixture = Fixture::new().await;
    sqlx::raw_sql(
        "UPDATE user SET shared_all_libraries=1,age_restriction=12,age_restriction_allow_only=1 WHERE id='reader';
         INSERT INTO user_label_restriction VALUES ('reader','blocked',0);
         INSERT INTO library(id,name,root) VALUES ('l','W9','/synthetic');
         INSERT INTO series(id,library_id,name,path,file_last_modified) VALUES
             ('open','l','Open','/synthetic/open',''),('adult','l','Adult','/synthetic/adult',''),
             ('blocked','l','Blocked','/synthetic/blocked','');
         INSERT INTO series_metadata(series_id,title,title_sort,age_rating) VALUES
             ('open','Open','Open',12),('adult','Adult','Adult',18),('blocked','Blocked','Blocked',8);
         INSERT INTO series_sharing_label VALUES ('blocked','blocked');
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES
             ('b','blocked','l','Blocked','/synthetic/blocked/b.cbz',''),
             ('a','open','l','Open','/synthetic/open/a.cbz','');",
    )
    .execute(&fixture.state.pools.writer)
    .await
    .unwrap();

    let mut reader = fixture.stream(READER).await;
    let mut admin = fixture.stream(EMAIL).await;
    fixture.state.events.publish_all([
        Event::series(Change::Changed, "adult", "l"),
        Event::book_thumbnail("b", "blocked", true, false),
        Event::group(Change::Changed, false, "mixed", &["b".into(), "a".into()]),
        Event::group(Change::Changed, false, "blocked", &["b".into()]),
        Event::series(Change::Changed, "open", "l"),
    ]);
    let group = message(&mut reader).await;
    assert!(group.contains(r#""bookIds":["a"]"#), "{group}");
    let visible = message(&mut reader).await;
    assert!(visible.contains(r#""seriesId":"open""#), "{visible}");
    assert!(message(&mut admin).await.contains(r#""seriesId":"adult""#));
    assert!(message(&mut admin).await.contains(r#""bookId":"b""#));
    assert!(message(&mut admin).await.contains(r#""bookIds":["b","a"]"#));
}
