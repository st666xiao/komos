use anyhow::{Result, ensure};
use axum::{
    Router,
    body::Body,
    extract::Request,
    http::{Method, StatusCode},
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_metadata::parse_event_key;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::time::Instant;
use tower::ServiceExt;

const USER_KEY: &str = "g6a-bench-key";
const LIB_ID: &str = "g6a-bench-lib";
const BOOK_COUNT: usize = 3200;

async fn get_json(app: &Router, path: &str) -> Result<(u128, Value)> {
    let started = Instant::now();
    let req = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header("X-API-Key", USER_KEY)
        .body(Body::empty())?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let elapsed_ms = started.elapsed().as_millis();
    ensure!(
        status == StatusCode::OK,
        "GET {path} failed with HTTP {status}: {}",
        String::from_utf8_lossy(&bytes)
    );
    let json: Value = serde_json::from_slice(&bytes)?;
    Ok((elapsed_ms, json))
}

#[tokio::main]
async fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut config: AppConfig = serde_json::from_value(json!({
        "database": {"path": dir.path().join("bench.sqlite")},
    }))?;
    config.storage.cache_dir = dir.path().join("cache");
    config.storage.data_dir = dir.path().join("data");

    let pools = DbPools::connect(&config.database).await?;
    let state = AppState::new(config, pools.clone());
    state
        .auth_repo
        .create_user(
            "bench-user",
            "bench@example.invalid",
            "unused",
            &[Role::Admin, Role::PageStreaming],
            true,
        )
        .await?;
    state
        .auth_repo
        .insert_api_key("bench-key", "bench-user", &sha512_hex(USER_KEY), "bench")
        .await?;

    let seed_started = Instant::now();
    let mut tx = pools.writer.begin().await?;
    sqlx::query(
        "INSERT INTO library(id, name, root, rr_kind) VALUES (?, 'Doujin Bench', ?, 'doujin')",
    )
    .bind(LIB_ID)
    .bind(dir.path().to_str().unwrap())
    .execute(&mut *tx)
    .await?;

    let parodies = [
        ("genshin impact", "原神"),
        ("honkai star rail", "崩坏：星穹铁道"),
        ("blue archive", "碧蓝档案"),
        ("touhou project", "东方Project"),
        ("fate grand order", "Fate/Grand Order"),
        ("azur lane", "碧蓝航线"),
        ("arknights", "明日方舟"),
        ("original", "原创"),
    ];
    let characters = [
        ("raiden shogun", "雷电将军"),
        ("hu tao", "胡桃"),
        ("furina", "芙宁娜"),
        ("ganyu", "甘雨"),
        ("reimu hakurei", "博丽灵梦"),
        ("marisa kirisame", "雾雨魔理沙"),
        ("hoshino", "星野"),
        ("shiroko", "白子"),
    ];
    let females = [
        ("swimsuit", "泳装"),
        ("glasses", "眼镜"),
        ("maid", "女仆"),
        ("stockings", "丝袜"),
        ("twintails", "双马尾"),
        ("schoolgirl uniform", "校服"),
    ];
    let others = [
        ("full color", "全彩"),
        ("digital", "DL 版"),
        ("uncensored", "无修正"),
        ("ai generated", "AI 生成"),
    ];
    let languages = [
        ("chinese", "中文"),
        ("japanese", "日文"),
        ("english", "英文"),
    ];
    let events = [
        "C105",
        "C104",
        "C103",
        "C102",
        "COMITIA150",
        "COMITIA145",
        "例大祭21",
        "FF42",
    ];

    for (tag, zh) in parodies {
        sqlx::query(
            "INSERT INTO rr_ehtag_tag_name(namespace, tag, name_zh) VALUES ('parody', ?, ?)",
        )
        .bind(tag)
        .bind(zh)
        .execute(&mut *tx)
        .await?;
    }
    for (tag, zh) in characters {
        sqlx::query(
            "INSERT INTO rr_ehtag_tag_name(namespace, tag, name_zh) VALUES ('character', ?, ?)",
        )
        .bind(tag)
        .bind(zh)
        .execute(&mut *tx)
        .await?;
    }
    for (tag, zh) in females {
        sqlx::query(
            "INSERT INTO rr_ehtag_tag_name(namespace, tag, name_zh) VALUES ('female', ?, ?)",
        )
        .bind(tag)
        .bind(zh)
        .execute(&mut *tx)
        .await?;
    }
    for (tag, zh) in others {
        sqlx::query(
            "INSERT INTO rr_ehtag_tag_name(namespace, tag, name_zh) VALUES ('other', ?, ?)",
        )
        .bind(tag)
        .bind(zh)
        .execute(&mut *tx)
        .await?;
    }
    for (tag, zh) in languages {
        sqlx::query(
            "INSERT INTO rr_ehtag_tag_name(namespace, tag, name_zh) VALUES ('language', ?, ?)",
        )
        .bind(tag)
        .bind(zh)
        .execute(&mut *tx)
        .await?;
    }

    for i in 0..BOOK_COUNT {
        let sid = format!("s-{i:05}");
        let bid = format!("b-{i:05}");
        let circle = format!("Circle-{:03}", i % 120);
        let author = format!("Author-{:03}", i % 80);
        let (parody, parody_zh) = parodies[i % parodies.len()];
        let (ch1, _) = characters[i % characters.len()];
        let (ch2, _) = characters[(i + 3) % characters.len()];
        let (fem1, _) = females[i % females.len()];
        let (fem2, _) = females[(i + 2) % females.len()];
        let (lang, _) = languages[i % languages.len()];
        let ev = if i % 10 == 0 {
            None
        } else {
            Some(events[i % events.len()])
        };
        let ev_info = ev.and_then(parse_event_key);
        let title = format!("Synthetic Doujin Title {i:04}");
        let fname = format!("[{circle} ({author})] {title} ({parody_zh}).cbz");

        sqlx::query(
            "INSERT INTO series(id, library_id, name, path, file_last_modified, book_count, oneshot)
             VALUES (?, ?, ?, ?, '2026-01-01T00:00:00Z', 1, 1)",
        )
        .bind(&sid)
        .bind(LIB_ID)
        .bind(&title)
        .bind(format!("/bench/{sid}"))
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO series_metadata(series_id, title, title_sort, publisher)
             VALUES (?, ?, ?, ?)",
        )
        .bind(&sid)
        .bind(&title)
        .bind(&title)
        .bind(&circle)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO book(id, series_id, library_id, name, path, number, file_size, file_last_modified, oneshot)
             VALUES (?, ?, ?, ?, ?, 1, 1024, '2026-01-01T00:00:00Z', 1)",
        )
        .bind(&bid)
        .bind(&sid)
        .bind(LIB_ID)
        .bind(&fname)
        .bind(format!("/bench/{sid}/{fname}"))
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO book_metadata(book_id, title, number, number_sort, release_date)
             VALUES (?, ?, '1', 1.0, '2025-01-01')",
        )
        .bind(&bid)
        .bind(&title)
        .execute(&mut *tx)
        .await?;

        sqlx::query("INSERT INTO book_author(book_id, name, role, ord) VALUES (?, ?, 'writer', 0)")
            .bind(&bid)
            .bind(&author)
            .execute(&mut *tx)
            .await?;

        sqlx::query(
            "INSERT INTO media(book_id, media_type, status, page_count) VALUES (?, 'application/zip', 'READY', ?)",
        )
        .bind(&bid)
        .bind(20 + (i % 60) as i64)
        .execute(&mut *tx)
        .await?;

        let is_ai = i % 11 == 0;
        let flags_json = if is_ai { r#"["ai"]"# } else { r#"["digital"]"# };
        sqlx::query(
            "INSERT INTO rr_book_doujin(
                book_id, event, event_kind, event_num, event_key, event_sort,
                parody, language, translators_json, flags_json, groups_json, artists_json, clean_title
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&bid)
        .bind(ev_info.as_ref().map(|e| e.display.as_str()))
        .bind(ev_info.as_ref().map(|e| e.kind.as_str()))
        .bind(ev_info.as_ref().and_then(|e| e.num))
        .bind(ev_info.as_ref().map(|e| e.key.as_str()))
        .bind(ev_info.as_ref().map(|e| e.sort_order))
        .bind(parody)
        .bind(lang)
        .bind(if lang == "chinese" { r#"["汉化组A"]"# } else { "[]" })
        .bind(flags_json)
        .bind(json!([circle]).to_string())
        .bind(json!([author]).to_string())
        .bind(format!("syntheticdoujintitle{i:04}"))
        .execute(&mut *tx)
        .await?;

        if lang == "chinese" {
            sqlx::query("INSERT INTO rr_book_doujin_translator(book_id, name) VALUES (?, ?)")
                .bind(&bid)
                .bind(format!("汉化组-{}", i % 15))
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("INSERT INTO rr_book_doujin_flag(book_id, flag) VALUES (?, ?)")
            .bind(&bid)
            .bind(if is_ai { "ai" } else { "digital" })
            .execute(&mut *tx)
            .await?;

        let book_tags = [
            ("parody", parody),
            ("character", ch1),
            ("character", ch2),
            ("female", fem1),
            ("female", fem2),
            ("language", lang),
            ("other", if is_ai { "ai generated" } else { "digital" }),
            ("group", &circle.to_lowercase()),
            ("artist", &author.to_lowercase()),
            ("reclass", "doujinshi"),
        ];
        for (ord, (ns, val)) in book_tags.iter().enumerate() {
            sqlx::query(
                "INSERT OR IGNORE INTO rr_book_tag(book_id, namespace, value, ord) VALUES (?, ?, ?, ?)",
            )
            .bind(&bid)
            .bind(ns)
            .bind(val)
            .bind(ord as i64)
            .execute(&mut *tx)
            .await?;
        }
    }

    sqlx::query(
        "INSERT INTO user_pref(user_id, key, value) VALUES ('bench-user', 'doujinBlockedTags', ?)",
    )
    .bind(json!([{"namespace": "other", "value": "ai generated"}]).to_string())
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    println!(
        "seeded {BOOK_COUNT} books in {} ms",
        seed_started.elapsed().as_millis()
    );

    let app = build_app_router(state);
    let queries = [
        (
            "books_default",
            format!("/api/rr/v1/doujin/books?libraryId={LIB_ID}&sort=event,desc&size=24"),
        ),
        (
            "books_query_str",
            format!(
                "/api/rr/v1/doujin/books?libraryId={LIB_ID}&q=parody%3A%E5%8E%9F%E7%A5%9E+language%3A%E4%B8%AD%E6%96%87+-other%3Aai%E7%94%9F%E6%88%90"
            ),
        ),
        (
            "books_group_circle",
            format!(
                "/api/rr/v1/doujin/books?libraryId={LIB_ID}&parody=%E5%8E%9F%E7%A5%9E&groupBy=circle"
            ),
        ),
        (
            "facets_all",
            format!("/api/rr/v1/doujin/facets?libraryId={LIB_ID}"),
        ),
        (
            "facets_filtered",
            format!(
                "/api/rr/v1/doujin/facets?libraryId={LIB_ID}&parody=%E5%8E%9F%E7%A5%9E&language=%E4%B8%AD%E6%96%87"
            ),
        ),
        (
            "parodies_list",
            format!("/api/rr/v1/doujin/parodies?libraryId={LIB_ID}"),
        ),
    ];

    for (label, path) in &queries {
        let (cold_ms, _) = get_json(&app, path).await?;
        let (warm_ms, body) = get_json(&app, path).await?;
        println!(
            "{label}: cold={cold_ms}ms warm={warm_ms}ms total={:?}",
            body.get("totalElements").or_else(|| body.get("totalBooks"))
        );
        if label.starts_with("books_") || label.starts_with("facets_") {
            ensure!(
                warm_ms < 200,
                "{label} warm latency {warm_ms}ms exceeded 200ms"
            );
        }
    }
    Ok(())
}
