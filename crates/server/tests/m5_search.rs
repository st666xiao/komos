use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::Value;
use tower::ServiceExt;

async fn fixture() -> (tempfile::TempDir, Router, DbPools) {
    let tmp = tempfile::tempdir().unwrap();
    let mut config = AppConfig::default();
    config.database.path = tmp.path().join("search.sqlite");
    config.storage.cache_dir = tmp.path().join("cache");
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO library(id,name,root) VALUES ('shared','Shared','/shared'),('private','Private','/private');
        INSERT INTO series(id,library_id,name,path,file_last_modified) VALUES
            ('s','shared','シリーズ','/shared/s','2026-01-01'), ('p','private','Private','/private/p','2026-01-01');
        INSERT INTO series_metadata(series_id,title,title_sort,publisher,age_rating) VALUES
            ('s','月影図鑑','月影図鑑','Fixture Circle',10), ('p','Secret','Secret','',18);
        INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES
            ('a','s','shared','archive-a','/shared/s/a.cbz','2026-01-01'),
            ('b','s','shared','archive-b','/shared/s/b.cbz','2026-01-01'),
            ('p','p','private','archive-p','/private/p/p.cbz','2026-01-01');
        INSERT INTO book_metadata(book_id,title,number_sort,isbn) VALUES
            ('a','星海紀行 [AI-generated]',1,'9780306406157'),
            ('b','星海別巻',2,''),
            ('p','星海秘密',1,'');
        INSERT INTO series_alternate_title(series_id,label,title) VALUES ('s','French','French alternate');
        INSERT INTO book_author(book_id,name,role) VALUES ('a','Author Marble','writer');
        INSERT INTO book_tag(book_id,tag) VALUES ('a','group:blue-paper'),('b','AI Generated');
        INSERT INTO display_title(entity,target_id,title,source) VALUES ('book','a','星空漫游','fixture');
        INSERT INTO user(id,email,password_hash,shared_all_libraries,age_restriction,age_restriction_allow_only) VALUES
            ('reader','reader@example.invalid','!',0,NULL,NULL),
            ('admin','admin@example.invalid','!',1,NULL,NULL),
            ('age','age@example.invalid','!',1,15,1);
        INSERT INTO user_role(user_id,role) VALUES ('admin','ADMIN');
        INSERT INTO user_library_access(user_id,library_id) VALUES ('reader','shared');
        INSERT INTO user_book_state(user_id,book_id,favorite,hidden,want) VALUES ('reader','a',1,0,1),('reader','b',0,1,0);
        INSERT INTO user_pref(user_id,key,value) VALUES ('reader','showHiddenInCompatibleClients','true');
        INSERT INTO read_progress(book_id,user_id,page,completed) VALUES ('a','reader',2,0);
        INSERT INTO ext_rating(book_id,source,score,fetched_at) VALUES ('a','fixture',4.5,'2026-01-01');",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    for user in ["reader", "admin", "age"] {
        sqlx::query("INSERT INTO api_key(id,user_id,key_hash) VALUES (?1,?1,?2)")
            .bind(user)
            .bind(sha512_hex(user))
            .execute(&pools.writer)
            .await
            .unwrap();
    }
    let app = build_app_router(AppState::new(config, pools.clone()));
    (tmp, app, pools)
}

async fn search(app: &Router, user: Option<&str>, args: &[(&str, &str)]) -> (StatusCode, Value) {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(args)
        .finish();
    let mut request = Request::get(format!("/api/rr/v1/search?{query}"));
    if let Some(token) = user {
        request = request.header("X-API-Key", token);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    if status.is_success() {
        assert_eq!(response.headers()["cache-control"], "private, no-cache");
    }
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn hits(app: &Router, user: &str, args: &[(&str, &str)]) -> Vec<String> {
    let (status, body) = search(app, Some(user), args).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn combines_trigrams_and_short_terms_across_fields() {
    let (_tmp, app, _) = fixture().await;
    for query in [
        "海紀行",
        "月影",
        "影",
        "シリーズ",
        "Marble",
        "fixture circle",
        "group:blue-paper",
        "空漫游",
        "海紀行 Marble",
        "French alternate",
        "9780306406157",
    ] {
        assert_eq!(
            hits(&app, "reader", &[("q", query)]).await,
            ["a"],
            "{query}"
        );
    }

    for query in ["*", "\" OR *", "かない", "Marble Secret"] {
        assert!(
            hits(&app, "reader", &[("q", query)]).await.is_empty(),
            "{query}"
        );
    }
    let (status, body) = search(&app, Some("reader"), &[("q", "空漫游")]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["content"][0]["displayTitle"], "星空漫游");
    assert_eq!(body["content"][0]["score"], 4.5);
}

#[tokio::test]
async fn one_title_is_found_in_simplified_traditional_and_japanese_forms() {
    let (_tmp, app, pools) = fixture().await;
    sqlx::raw_sql(
        "UPDATE series_metadata SET title='咒術迴戰',title_sort='咒術迴戰' WHERE series_id='s';
         UPDATE book_metadata SET title='第001話 兩面宿儺' WHERE book_id='a';
         UPDATE book_author SET name='芥見下下' WHERE book_id='a';",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    for query in [
        "咒术回战",
        "呪術廻戦",
        "咒術迴戰",
        "术回",
        "咒术回战 两面",
        "两面宿傩",
        "芥见下下",
    ] {
        assert_eq!(
            hits(&app, "reader", &[("q", query)]).await,
            ["a"],
            "{query}"
        );
    }
    for query in ["咒术回站", "术战", "咒术回战 Secret"] {
        assert!(
            hits(&app, "reader", &[("q", query)]).await.is_empty(),
            "{query}"
        );
    }
    for query in ["title:两面宿傩", "\"两面宿傩\"", "两面*", "author:芥见下下"] {
        assert_eq!(
            hits(&app, "reader", &[("syntax", query)]).await,
            ["a"],
            "{query}"
        );
    }

    // Too many combinations for the index: the text itself is compared.
    let long = "战斗发后台里面干钟复历发战斗";
    sqlx::query("UPDATE book_metadata SET title=? WHERE book_id='a'")
        .bind("戰鬥髮後臺裏麵乾鐘複歷發戰鬥")
        .execute(&pools.writer)
        .await
        .unwrap();
    assert_eq!(hits(&app, "reader", &[("q", long)]).await, ["a"]);

    let (_, body) = search(&app, Some("reader"), &[("q", "咒术回战")]).await;
    assert_eq!(body["content"][0]["seriesMatched"], true);
    let (_, body) = search(&app, Some("reader"), &[("q", "战斗发")]).await;
    assert_eq!(body["content"][0]["seriesMatched"], false);

    // The work itself comes before a shorter one that only mentions it.
    sqlx::raw_sql("UPDATE book_metadata SET title='00 咒術迴戰本' WHERE book_id='p'")
        .execute(&pools.writer)
        .await
        .unwrap();
    for query in ["咒术回战", "咒術迴戰"] {
        let found = hits(&app, "admin", &[("q", query)]).await;
        assert_eq!(found.len(), 3, "{query}");
        assert_eq!(found[2], "p", "{query}");
    }
    sqlx::raw_sql(
        "INSERT INTO series_metadata(series_id,title,title_sort) VALUES('p','00 咒術迴戰本','00')
         ON CONFLICT(series_id) DO UPDATE SET title=excluded.title,title_sort=excluded.title_sort",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    for query in ["咒术回战", "咒術迴戰"] {
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/v1/series/list")
                    .header("X-API-Key", "admin")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({ "fullTextSearch": query }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&body).unwrap();
        let ids: Vec<_> = body["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["s", "p"], "{query}");
    }

    // The other search boxes: series and books of the compatible API.
    for (path, id) in [
        (
            "/api/v1/series?search=%E5%92%92%E6%9C%AF%E5%9B%9E%E6%88%98",
            "s",
        ),
        ("/api/v1/books?search=%E6%88%98%E6%96%97%E5%8F%91", "a"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get(path)
                    .header("X-API-Key", "reader")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["content"][0]["id"], id, "{path}: {body}");
    }
}

#[tokio::test]
async fn legacy_book_language_search_matches_language_tags() {
    let (_tmp, app, pools) = fixture().await;
    sqlx::raw_sql(
        "UPDATE series_metadata SET language='en' WHERE series_id='s';
         INSERT INTO book_tag(book_id,tag) VALUES ('a','language:Japanese'),('b','Japanese'),('b','language:English');",
    )
    .execute(&pools.writer)
    .await
    .unwrap();

    for query in [
        "language:Japanese",
        "Language:japanese",
        "language:Jap*",
        "tag:\"language:Japanese\"",
    ] {
        assert_eq!(
            hits(
                &app,
                "reader",
                &[("syntax", query), ("includeHidden", "true")]
            )
            .await,
            ["a"],
            "{query}"
        );
    }
    assert_eq!(
        hits(
            &app,
            "reader",
            &[("syntax", "-language:Japanese"), ("includeHidden", "true")],
        )
        .await,
        ["b"]
    );
}

#[tokio::test]
async fn visibility_and_filters_are_applied_before_pagination() {
    let (_tmp, app, pools) = fixture().await;
    assert_eq!(search(&app, None, &[]).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(hits(&app, "reader", &[("q", "星海")]).await, ["a"]);
    let (status, body) = search(
        &app,
        Some("reader"),
        &[
            ("q", "星海"),
            ("includeHidden", "true"),
            ("size", "1"),
            ("page", "2"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["totalElements"], 2);
    assert_eq!(body["content"], serde_json::json!([]));
    assert_eq!(
        hits(
            &app,
            "reader",
            &[("hidden", "true"), ("libraryId", "shared")]
        )
        .await,
        ["b"]
    );
    assert!(
        hits(
            &app,
            "reader",
            &[("includeHidden", "true"), ("libraryId", "private")]
        )
        .await
        .is_empty()
    );
    assert_eq!(
        hits(&app, "age", &[("q", "秘密"), ("includeHidden", "true")]).await,
        Vec::<String>::new()
    );
    assert_eq!(
        hits(&app, "admin", &[("q", "秘密"), ("includeHidden", "true")]).await,
        ["p"]
    );
    assert_eq!(
        hits(
            &app,
            "reader",
            &[
                ("favorite", "true"),
                ("want", "true"),
                ("seriesId", "s"),
                ("tag", "group:blue-paper"),
                ("readStatus", "IN_PROGRESS"),
                ("aiGenerated", "true"),
                ("minScore", "4.5")
            ],
        )
        .await,
        ["a"],
    );
    assert!(
        hits(
            &app,
            "reader",
            &[("includeHidden", "true"), ("aiGenerated", "false")]
        )
        .await
        .is_empty()
    );

    sqlx::query("INSERT INTO user_series_state(user_id,series_id,hidden) VALUES ('reader','s',1)")
        .execute(&pools.writer)
        .await
        .unwrap();
    assert!(hits(&app, "reader", &[]).await.is_empty());
    assert_eq!(
        hits(&app, "reader", &[("hidden", "true"), ("favorite", "true")]).await,
        ["a"]
    );
    assert_eq!(
        search(&app, Some("reader"), &[("size", "0")]).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn metadata_changes_and_removals_refresh_the_index() {
    let (_tmp, app, pools) = fixture().await;
    sqlx::raw_sql(
        "UPDATE book_metadata SET title='Updated book' WHERE book_id='a';
         UPDATE series_metadata SET title='Renamed series', title_sort='Renamed series' WHERE series_id='s';
         INSERT INTO display_title(entity,target_id,title,source) VALUES ('series','s','系列译名','fixture');
         DELETE FROM book_author WHERE book_id='a';
         UPDATE book_tag SET tag='new tag' WHERE book_id='a';
         UPDATE display_title SET title='译名变更' WHERE entity='book' AND target_id='a';",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    for term in [
        "Updated book",
        "Renamed series",
        "系列译名",
        "new tag",
        "译名变更",
    ] {
        assert_eq!(hits(&app, "reader", &[("q", term)]).await, ["a"], "{term}");
    }
    for term in [
        "海紀行",
        "月影図鑑",
        "Marble",
        "group:blue-paper",
        "星空漫游",
    ] {
        assert!(
            hits(&app, "reader", &[("q", term)]).await.is_empty(),
            "{term}"
        );
    }

    sqlx::query("UPDATE book SET deleted_at='2026-06-01' WHERE id='a'")
        .execute(&pools.writer)
        .await
        .unwrap();
    assert!(
        hits(
            &app,
            "reader",
            &[("q", "Updated book"), ("includeHidden", "true")]
        )
        .await
        .is_empty()
    );
    sqlx::query("DELETE FROM book WHERE id='a'")
        .execute(&pools.writer)
        .await
        .unwrap();
    assert!(
        hits(&app, "admin", &[("q", "Updated book")])
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn bulk_import_builds_search_once_and_rolls_back_on_failure() {
    use komga_importer::{ImportOptions, import};
    use sqlx::Connection;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source.sqlite");
    let mut legacy = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("m4a_legacy_schema.sql"))
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO LIBRARY(ID,NAME,ROOT,CREATED_DATE,LAST_MODIFIED_DATE)
             VALUES ('l','Shelf','file:/shelf','2026-01-01','2026-01-01');
         INSERT INTO SERIES(ID,NAME,URL,LIBRARY_ID,BOOK_COUNT,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE)
             VALUES ('s','Series','file:/shelf/s','l',1,'2026-01-01','2026-01-01','2026-01-01');
         INSERT INTO BOOK(ID,NAME,URL,LIBRARY_ID,SERIES_ID,NUMBER,FILE_SIZE,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE)
             VALUES ('b','Original archive','file:/shelf/s/b.cbz','l','s',1,1,'2026-01-01','2026-01-01','2026-01-01');
         INSERT INTO BOOK_METADATA(BOOK_ID,TITLE,NUMBER,NUMBER_SORT) VALUES ('b','Imported metadata','1',1);",
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    legacy.close().await.unwrap();

    let mut config = AppConfig::default();
    config.database.path = tmp.path().join("target.sqlite");
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        "CREATE TRIGGER abort_m5_import BEFORE INSERT ON book_metadata
         WHEN EXISTS (SELECT 1 FROM rr_book_search_bulk) BEGIN
             SELECT RAISE(ABORT,'synthetic import failure');
         END;",
    )
    .execute(&pools.writer)
    .await
    .unwrap();

    let options = || ImportOptions {
        data_dir: tmp.path().join("data"),
        source: source.clone(),
        target: config.database.path.clone(),
        path_rewrite: None,
        owner_id: None,
    };
    let error = import(options()).await.unwrap_err();
    assert!(format!("{error:#}").contains("synthetic import failure"));
    let after_failure: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM book), (SELECT count(*) FROM rr_book_search_bulk),
                (SELECT count(*) FROM rr_book_search_document)",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(after_failure, (0, 0, 0));
    sqlx::query("DROP TRIGGER abort_m5_import")
        .execute(&pools.writer)
        .await
        .unwrap();

    assert!(!import(options()).await.unwrap().already_imported);
    assert!(import(options()).await.unwrap().already_imported);
    let hits: Vec<String> = sqlx::query_scalar(
        "SELECT d.book_id FROM rr_book_search_fts f
         JOIN rr_book_search_document d ON d.id=f.rowid
         WHERE rr_book_search_fts MATCH 'metadata'",
    )
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    assert_eq!(hits, ["b"]);
}

#[tokio::test]
async fn format_and_finished_filters_cover_all_pages_with_facets() {
    let (_tmp, app, pools) = fixture().await;
    sqlx::raw_sql(
        "INSERT INTO series(id,library_id,name,path,file_last_modified) VALUES
             ('e','shared','Ended','/shared/e','2026-01-01');
         INSERT INTO series_metadata(series_id,title,title_sort,publisher,status) VALUES
             ('e','Ended','Ended','','ENDED');
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES
             ('e1','e','shared','e1','/shared/e/e1.epub','2026-01-01'),
             ('e2','e','shared','e2','/shared/e/e2.CBR','2026-01-01'),
             ('e3','e','shared','e3','/shared/e/e3.cbz','2026-01-01');
         INSERT INTO book_metadata(book_id,title,number_sort,isbn) VALUES
             ('e1','Ended 1',1,''),('e2','Ended 2',2,''),('e3','Ended 3',3,'');
         INSERT INTO media(book_id,media_type,status) VALUES
             ('e1','application/epub+zip','READY'),
             ('e3','application/x-rar-compressed; version=5','READY');
         INSERT INTO read_progress(book_id,user_id,page,completed) VALUES ('e2','reader',9,1);",
    )
    .execute(&pools.writer)
    .await
    .unwrap();

    // Visible to the reader: a (CBZ by extension), e1 EPUB, e2 and e3 CBR.
    let (_, body) = search(
        &app,
        Some("reader"),
        &[
            ("format", "CBR"),
            ("size", "1"),
            ("page", "1"),
            ("sort", "title"),
            ("facets", "true"),
            ("countByLibrary", "true"),
        ],
    )
    .await;
    assert_eq!(body["totalElements"], 2, "{body}");
    assert_eq!(body["content"][0]["id"], "e3");
    assert_eq!(body["libraryCounts"], serde_json::json!({"shared":2}));
    assert_eq!(
        body["facets"],
        serde_json::json!({
            "series": 1,
            "readStatus": {"UNREAD":1,"READ":1},
            "formats": {"CBZ":1,"EPUB":1,"CBR":2}
        })
    );
    assert_eq!(
        hits(
            &app,
            "reader",
            &[
                ("finished", "true"),
                ("readStatus", "UNREAD"),
                ("sort", "title")
            ]
        )
        .await,
        ["e1", "e3"]
    );
    assert_eq!(
        hits(
            &app,
            "reader",
            &[("excludedReadStatus", "READ"), ("format", "CBR")]
        )
        .await,
        ["e3"]
    );
    let (_, body) = search(
        &app,
        Some("reader"),
        &[("format", "PDF"), ("finished", "true"), ("facets", "true")],
    )
    .await;
    assert_eq!(body["totalElements"], 0);
    assert_eq!(
        body["facets"]["formats"],
        serde_json::json!({"EPUB":1,"CBR":2})
    );
    assert_eq!(body["facets"]["readStatus"], serde_json::json!({}));
    // Facets and counts stay out of answers that did not ask for them.
    let (_, body) = search(&app, Some("reader"), &[]).await;
    assert!(body.get("facets").is_none() && body.get("libraryCounts").is_none());

    for (syntax, expected) in [
        ("author:Marble", vec!["a"]),
        ("title:\"Ended 2\"", vec!["e2"]),
        ("title:星海秘密", vec![]),
        ("title:(", vec![]),
    ] {
        assert_eq!(
            hits(&app, "reader", &[("syntax", syntax)]).await,
            expected,
            "{syntax}"
        );
    }
    assert_eq!(
        hits(
            &app,
            "reader",
            &[("syntax", "title:ended"), ("format", "EPUB")]
        )
        .await,
        ["e1"]
    );
    let long = "x".repeat(1025);
    assert_eq!(
        search(&app, Some("reader"), &[("syntax", long.as_str())])
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}
