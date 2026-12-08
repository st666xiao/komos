use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{Method, Request, StatusCode, header},
    routing::get,
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path as StdPath;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;

const ADMIN_KEY: &str = "l4b-admin-key";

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
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
    };
    (status, json)
}

async fn setup_server(dir: &StdPath) -> (AppState, Router) {
    let mut config: AppConfig = serde_json::from_value(json!({
        "database": {"path": dir.join("app.sqlite")},
    }))
    .unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    config.novel.enabled = true;
    config.novel.allow_private_networks = true;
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
        .insert_api_key("k-admin", "admin", &sha512_hex(ADMIN_KEY), "admin")
        .await
        .unwrap();
    let app = build_app_router(state.clone());
    (state, app)
}

async fn import_sources(app: &Router, sources: Value) -> Value {
    let (st, prev) = api(
        app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/preview",
        ADMIN_KEY,
        Some(json!({ "json": sources.to_string() })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "preview failed: {prev}");
    let preview_id = prev["previewId"].as_str().unwrap();
    let (st, conf) = api(
        app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/confirm",
        ADMIN_KEY,
        Some(json!({
            "previewId": preview_id,
            "duplicateStrategy": "overwrite",
            "testAfterImport": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "confirm failed: {conf}");
    conf
}

#[derive(Clone)]
struct MockCatalogState {
    search_responses: Arc<HashMap<String, Vec<Value>>>,
    explore_items: Arc<Vec<Value>>,
}

async fn start_mock_catalog_site(state: MockCatalogState) -> String {
    let router = Router::new()
        .route(
            "/api/search/{site}",
            get(
                |State(st): State<MockCatalogState>,
                 Path(site): Path<String>,
                 Query(_q): Query<HashMap<String, String>>| async move {
                    let items = st.search_responses.get(&site).cloned().unwrap_or_default();
                    if site == "cat_slow" {
                        tokio::time::sleep(Duration::from_millis(80)).await;
                    }
                    Json(json!({ "items": items }))
                },
            ),
        )
        .route(
            "/api/explore/{site}",
            get(|State(st): State<MockCatalogState>| async move {
                Json(json!({ "items": *st.explore_items }))
            }),
        )
        .route(
            "/book/{id}",
            get(|Path(id): Path<String>| async move {
                let html = format!(
                    r#"<html>
                        <h1 class="title">凡人修仙传</h1>
                        <div class="author">忘语</div>
                        <a class="toc" href="/book/{id}/toc">目录</a>
                    </html>"#
                );
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
            }),
        )
        .route(
            "/book/{id}/toc",
            get(|Path(id): Path<String>| async move {
                let html = format!(
                    r#"<ul id="toc">
                        <li><a href="/book/{id}/ch/1">第 1 章 七玄门</a></li>
                        <li><a href="/book/{id}/ch/2">第 2 章 墨大夫</a></li>
                    </ul>"#
                );
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
            }),
        )
        .route(
            "/book/{id}/ch/{n}",
            get(|| async move {
                (
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    r#"<div id="content">这是正文内容。</div>"#,
                )
            }),
        )
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

fn make_json_source(name: &str, base_url: &str, site_key: &str, order: i32) -> Value {
    json!({
        "bookSourceName": name,
        "bookSourceUrl": format!("{base_url}#{site_key}"),
        "bookSourceGroup": "测试",
        "customOrder": order,
        "concurrentRate": "0",
        "enabled": true,
        "searchUrl": format!("{base_url}/api/search/{site_key}?q={{{{key}}}}"),
        "exploreUrl": format!("测试分类::{base_url}/api/explore/{site_key}"),
        "ruleSearch": {
            "bookList": "$.items",
            "name": "$.name",
            "author": "$.author",
            "lastChapter": "$.lastChapter",
            "bookUrl": "$.bookUrl"
        },
        "ruleExplore": {
            "bookList": "$.items",
            "name": "$.name",
            "author": "$.author",
            "lastChapter": "$.lastChapter",
            "bookUrl": "$.bookUrl"
        },
        "ruleBookInfo": {
            "name": "h1.title@text",
            "author": "div.author@text",
            "tocUrl": "a.toc@href"
        },
        "ruleToc": {
            "chapterList": "#toc li",
            "chapterName": "a@text",
            "chapterUrl": "a@href"
        },
        "ruleContent": {
            "content": "#content@text"
        }
    })
}

async fn collect_sse_frames(app: &Router, path: &str) -> Vec<(String, Value)> {
    let req = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header("X-API-Key", ADMIN_KEY)
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    let mut frames = Vec::new();
    for block in text.split("\n\n") {
        let mut ev_type = String::new();
        let mut data_lines = Vec::new();
        for line in block.lines() {
            if let Some(ev) = line.strip_prefix("event:") {
                ev_type = ev.trim().to_string();
            } else if let Some(d) = line.strip_prefix("data:") {
                data_lines.push(d.trim());
            }
        }
        if data_lines.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(&data_lines.join("\n")) {
            frames.push((ev_type, val));
        }
    }
    frames
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn swap_candidates_cleans_matches_loose_ranks_and_rejects_negatives() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let mut responses = HashMap::new();
    responses.insert(
        "cur".to_string(),
        vec![json!({
            "name": "凡人修仙传",
            "author": "忘语",
            "lastChapter": "第 2000 章",
            "bookUrl": "/book/cur"
        })],
    );
    responses.insert(
        "html_dirty".to_string(),
        vec![json!({
            "name": "<font color=\"RED\">凡人修仙传</font>",
            "author": "<span>忘语</span>",
            "lastChapter": "第 2000 章",
            "bookUrl": "/book/html"
        })],
    );
    responses.insert(
        "cat_prefix".to_string(),
        vec![json!({
            "name": "[玄幻]凡人修仙传",
            "author": "忘语",
            "lastChapter": "第 2000 章",
            "bookUrl": "/book/cat"
        })],
    );
    responses.insert(
        "bracket_with_author".to_string(),
        vec![json!({
            "name": "凡人修仙传（杨洋、金晨主演同名影视原著）",
            "author": "忘语",
            "lastChapter": "第 2000 章",
            "bookUrl": "/book/bauth"
        })],
    );
    responses.insert(
        "space_no_author".to_string(),
        vec![json!({
            "name": "凡人 修仙 传",
            "author": "",
            "lastChapter": "第 2000 章",
            "bookUrl": "/book/spacenoauth"
        })],
    );
    responses.insert(
        "bracket_no_author".to_string(),
        vec![json!({
            "name": "凡人修仙传（精校版）",
            "author": "",
            "lastChapter": "第 2000 章",
            "bookUrl": "/book/bnoauth"
        })],
    );
    responses.insert(
        "multi_hit".to_string(),
        vec![
            json!({
                "name": "[玄幻]凡人修仙传",
                "author": "忘语",
                "lastChapter": "第 2000 章",
                "bookUrl": "/book/multi-loose"
            }),
            json!({
                "name": "凡人修仙传",
                "author": "",
                "lastChapter": "第 2000 章",
                "bookUrl": "/book/multi-exact"
            }),
        ],
    );
    responses.insert(
        "neg_xianjie".to_string(),
        vec![json!({
            "name": "凡人修仙传（仙界篇）",
            "author": "忘语",
            "lastChapter": "第 100 章",
            "bookUrl": "/book/neg1"
        })],
    );
    responses.insert(
        "neg_xianjie_plain".to_string(),
        vec![json!({
            "name": "凡人修仙传仙界篇",
            "author": "忘语",
            "lastChapter": "第 100 章",
            "bookUrl": "/book/neg2"
        })],
    );
    responses.insert(
        "neg_sub".to_string(),
        vec![json!({
            "name": "凡人修仙传之五行灵根开始",
            "author": "忘语",
            "lastChapter": "第 100 章",
            "bookUrl": "/book/neg3"
        })],
    );
    responses.insert(
        "neg_prefix".to_string(),
        vec![json!({
            "name": "小小凡人修仙传",
            "author": "忘语",
            "lastChapter": "第 100 章",
            "bookUrl": "/book/neg4"
        })],
    );
    responses.insert(
        "neg_tongren".to_string(),
        vec![json!({
            "name": "[同人]凡人修仙传",
            "author": "忘语",
            "lastChapter": "第 100 章",
            "bookUrl": "/book/neg5"
        })],
    );
    responses.insert(
        "neg_wrong_author".to_string(),
        vec![json!({
            "name": "凡人修仙传（精校版）",
            "author": "李四",
            "lastChapter": "第 100 章",
            "bookUrl": "/book/neg6"
        })],
    );

    let base = start_mock_catalog_site(MockCatalogState {
        search_responses: Arc::new(responses),
        explore_items: Arc::new(Vec::new()),
    })
    .await;

    let sources = json!([
        make_json_source("当前源", &base, "cur", 1),
        make_json_source("脏HTML源", &base, "html_dirty", 2),
        make_json_source("分类前缀源", &base, "cat_prefix", 3),
        make_json_source("括号作者源", &base, "bracket_with_author", 4),
        make_json_source("空格缺作者源", &base, "space_no_author", 5),
        make_json_source("括号缺作者源", &base, "bracket_no_author", 6),
        make_json_source("单源多命中源", &base, "multi_hit", 7),
        make_json_source("负例仙界括号", &base, "neg_xianjie", 8),
        make_json_source("负例仙界篇", &base, "neg_xianjie_plain", 9),
        make_json_source("负例衍生", &base, "neg_sub", 10),
        make_json_source("负例前缀", &base, "neg_prefix", 11),
        make_json_source("负例同人", &base, "neg_tongren", 12),
        make_json_source("负例作者错", &base, "neg_wrong_author", 13),
    ]);
    import_sources(&app, sources).await;

    let (st, added) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        ADMIN_KEY,
        Some(json!({
            "sourceUrl": format!("{base}#cur"),
            "bookUrl": format!("{base}/book/cur"),
            "name": "凡人修仙传",
            "author": "忘语",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "add shelf failed: {added}");
    let book_id = added["book"]["id"].as_str().unwrap().to_string();

    let (st, cands_res) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-candidates"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cands = cands_res["candidates"].as_array().unwrap();
    let by_name: HashMap<String, &Value> = cands
        .iter()
        .map(|c| (c["sourceName"].as_str().unwrap().to_string(), c))
        .collect();

    assert!(by_name.contains_key("脏HTML源"), "dirty HTML should match");
    assert_eq!(by_name["脏HTML源"]["titleMatch"], "exact");
    assert_eq!(by_name["脏HTML源"]["sourceTitle"], "凡人修仙传");
    assert_eq!(by_name["脏HTML源"]["authorMatched"], true);

    assert!(
        by_name.contains_key("分类前缀源"),
        "[玄幻] prefix should match"
    );
    assert_eq!(by_name["分类前缀源"]["titleMatch"], "loose");
    assert_eq!(by_name["分类前缀源"]["sourceTitle"], "[玄幻]凡人修仙传");
    assert_eq!(by_name["分类前缀源"]["authorMatched"], true);

    assert!(
        by_name.contains_key("括号作者源"),
        "trailing bracket with same author should match"
    );
    assert_eq!(by_name["括号作者源"]["titleMatch"], "loose");
    assert_eq!(by_name["括号作者源"]["authorMatched"], true);

    assert!(by_name.contains_key("空格缺作者源"), "spaces should match");
    assert_eq!(by_name["空格缺作者源"]["titleMatch"], "loose");
    assert_eq!(by_name["空格缺作者源"]["authorMatched"], false);

    assert!(
        by_name.contains_key("括号缺作者源"),
        "trailing bracket with empty author should enter candidates"
    );
    assert_eq!(by_name["括号缺作者源"]["titleMatch"], "loose");
    assert_eq!(by_name["括号缺作者源"]["authorMatched"], false);

    assert!(by_name.contains_key("单源多命中源"));
    assert_eq!(
        by_name["单源多命中源"]["titleMatch"], "exact",
        "multi-hit source should prefer exact over loose"
    );
    assert_eq!(by_name["单源多命中源"]["sourceTitle"], "凡人修仙传");

    for neg in [
        "负例仙界括号",
        "负例仙界篇",
        "负例衍生",
        "负例前缀",
        "负例同人",
        "负例作者错",
    ] {
        assert!(
            !by_name.contains_key(neg),
            "negative source {neg} must not enter candidates: {by_name:?}"
        );
    }

    let ordered_names: Vec<&str> = cands
        .iter()
        .map(|c| c["sourceName"].as_str().unwrap())
        .collect();
    assert_eq!(ordered_names[0], "当前源");
    let pos_html = ordered_names.iter().position(|n| *n == "脏HTML源").unwrap();
    let pos_cat = ordered_names
        .iter()
        .position(|n| *n == "分类前缀源")
        .unwrap();
    let pos_bauth = ordered_names
        .iter()
        .position(|n| *n == "括号作者源")
        .unwrap();
    let pos_multi = ordered_names
        .iter()
        .position(|n| *n == "单源多命中源")
        .unwrap();
    let pos_space = ordered_names
        .iter()
        .position(|n| *n == "空格缺作者源")
        .unwrap();
    let pos_bnoauth = ordered_names
        .iter()
        .position(|n| *n == "括号缺作者源")
        .unwrap();

    assert!(
        pos_html < pos_cat && pos_html < pos_bauth,
        "exact+author before loose+author: {ordered_names:?}"
    );
    assert!(
        pos_cat < pos_multi && pos_bauth < pos_multi,
        "loose+author before exact+noauthor: {ordered_names:?}"
    );
    assert!(
        pos_multi < pos_space,
        "exact+noauthor before loose+noauthor: {ordered_names:?}"
    );
    assert_eq!(
        pos_bnoauth,
        ordered_names.len() - 1,
        "bracket-stripped + empty author must rank last: {ordered_names:?}"
    );

    let frames = collect_sse_frames(
        &app,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-candidates/stream"),
    )
    .await;
    let stream_cands: Vec<Value> = frames
        .into_iter()
        .filter(|(ev, _)| ev == "candidate")
        .map(|(_, val)| val)
        .collect();
    assert_eq!(stream_cands.len(), cands.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn search_exact_merge_key_and_explore_cleaning() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let mut responses = HashMap::new();
    responses.insert(
        "cat_slow".to_string(),
        vec![json!({
            "name": "[玄幻]凡人修仙传",
            "author": "忘语",
            "lastChapter": "第 100 章",
            "bookUrl": "/book/cat-slow"
        })],
    );
    responses.insert(
        "clean_src".to_string(),
        vec![
            json!({
                "name": "<font color=\"RED\">凡人修仙传</font>",
                "author": "忘语",
                "lastChapter": "第 200 章",
                "bookUrl": "/book/exact"
            }),
            json!({
                "name": "凡人修仙传（杨洋、金晨主演同名影视原著）",
                "author": "忘语",
                "lastChapter": "第 200 章",
                "bookUrl": "/book/bracket-same-author"
            }),
            json!({
                "name": "凡人 修仙 传",
                "author": "",
                "lastChapter": "第 50 章",
                "bookUrl": "/book/space-no-author"
            }),
            json!({
                "name": "[玄幻]凡人修仙传",
                "author": "",
                "lastChapter": "第 50 章",
                "bookUrl": "/book/cat-no-author"
            }),
            json!({
                "name": "凡人修仙传（仙界篇）",
                "author": "忘语",
                "lastChapter": "第 50 章",
                "bookUrl": "/book/neg-xianjie"
            }),
            json!({
                "name": "凡人修仙传仙界篇",
                "author": "忘语",
                "lastChapter": "第 50 章",
                "bookUrl": "/book/neg-xianjie-plain"
            }),
            json!({
                "name": "凡人修仙传之五行灵根开始",
                "author": "他",
                "lastChapter": "第 50 章",
                "bookUrl": "/book/neg-sub"
            }),
            json!({
                "name": "小小凡人修仙传",
                "author": "他",
                "lastChapter": "第 50 章",
                "bookUrl": "/book/neg-prefix"
            }),
        ],
    );

    let explore_items = vec![
        json!({
            "name": "<font color=\"RED\">凡人</font> &amp; <b>修仙</b>",
            "author": "<i>忘语</i>&#39;s",
            "lastChapter": "第 1 章",
            "bookUrl": "/book/exp1"
        }),
        json!({
            "name": "数学 < 3 与 <测试>",
            "author": "a < b",
            "lastChapter": "第 2 章",
            "bookUrl": "/book/exp2"
        }),
    ];

    let base = start_mock_catalog_site(MockCatalogState {
        search_responses: Arc::new(responses),
        explore_items: Arc::new(explore_items),
    })
    .await;

    let sources = json!([
        make_json_source("分类慢源", &base, "cat_slow", 1),
        make_json_source("主搜索源", &base, "clean_src", 2),
    ]);
    let conf = import_sources(&app, sources).await;
    let source_id = conf["sources"][0]["id"].as_str().unwrap().to_string();

    let exact_frames = collect_sse_frames(
        &app,
        "/api/rr/v1/novel/search?q=%E5%87%A1%E4%BA%BA%E4%BF%AE%E4%BB%99%E4%BC%A0&exact=true",
    )
    .await;
    let mut final_by_key: HashMap<String, Value> = HashMap::new();
    for (ev, val) in exact_frames {
        if ev == "result" {
            let key = val["mergeKey"].as_str().unwrap().to_string();
            final_by_key.insert(key, val);
        }
    }
    let names: Vec<&str> = final_by_key
        .values()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"凡人修仙传"),
        "clean exact result should pass: {names:?}"
    );
    assert!(
        names.iter().any(|n| n.contains("杨洋")),
        "exact search should allow trailing bracket loose match: {names:?}"
    );
    assert!(
        names.contains(&"凡人 修仙 传"),
        "exact search should allow space loose match even without author: {names:?}"
    );
    for neg in [
        "凡人修仙传（仙界篇）",
        "凡人修仙传仙界篇",
        "凡人修仙传之五行灵根开始",
        "小小凡人修仙传",
    ] {
        assert!(!names.contains(&neg), "exact search should reject {neg}");
    }

    // Ordinary search merge_key behavior:
    // 1) [玄幻]凡人修仙传 + 忘语 merges with 凡人修仙传 + 忘语 and displays unstripped "凡人修仙传"
    // 2) 凡人修仙传（杨洋、金晨主演同名影视原著） + 忘语 does NOT merge with 凡人修仙传 + 忘语
    // 3) [玄幻]凡人修仙传 + "" does NOT merge with 凡人 修仙 传 + ""
    let normal_frames = collect_sse_frames(
        &app,
        "/api/rr/v1/novel/search?q=%E5%87%A1%E4%BA%BA%E4%BF%AE%E4%BB%99%E4%BC%A0",
    )
    .await;
    let mut normal_by_key: HashMap<String, Value> = HashMap::new();
    for (ev, val) in normal_frames {
        if ev == "result" {
            let key = val["mergeKey"].as_str().unwrap().to_string();
            normal_by_key.insert(key, val);
        }
    }
    let merged_fanren = normal_by_key
        .values()
        .find(|v| v["author"] == "忘语" && v["name"] == "凡人修仙传")
        .expect("should have merged 凡人修仙传");
    assert_eq!(
        merged_fanren["sources"].as_array().unwrap().len(),
        2,
        "[玄幻]凡人修仙传 and 凡人修仙传 with same author should merge into 2 sources: {merged_fanren}"
    );
    assert!(
        normal_by_key
            .values()
            .any(|v| v["name"] == "凡人修仙传（杨洋、金晨主演同名影视原著）"),
        "bracket-stripped entry must stay separate from main book"
    );
    assert!(
        normal_by_key
            .values()
            .any(|v| v["name"] == "[玄幻]凡人修仙传" && v["author"] == ""),
        "empty-author entries must not normalize-merge"
    );

    // Explore cleaning check
    let raw_explore_url = format!("{base}/api/explore/cat_slow");
    let explore_url: String = raw_explore_url
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect();
    let (st, exp_res) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/explore/{source_id}/books?url={explore_url}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "explore failed: {exp_res}");
    let items = exp_res["items"].as_array().unwrap();
    assert_eq!(items[0]["name"], "凡人 & 修仙");
    assert_eq!(items[0]["author"], "忘语's");
    assert_eq!(items[1]["name"], "数学 < 3 与 <测试>");
    assert_eq!(items[1]["author"], "a < b");
}
