use komga_legado::model::book_source::book_source_from_value;
use komga_legado::parser::rule_engine::RuleEngine;
use serde_json::json;

#[test]
fn search_items_clear_bv_shared_between_html_and_json_entries() {
    let eng = RuleEngine::new().unwrap();

    // HTML 列表 3 条：第 1 条写 book.bookUrl，第 2 条不写，第 3 条写新的
    let html_source = book_source_from_value(json!({
        "bookSourceName": "HTML串值隔离",
        "bookSourceUrl": "https://shared-html.example.com",
        "ruleSearch": {
            "bookList": "ul.list > li",
            "name": "@js:\nvar t = java.getString('.title@text');\nif (t === '第一本') { book.bookUrl = '/b/1'; }\nelse if (t === '第三本') { book.bookUrl = '/b/3'; }\nt",
            "bookUrl": "@js:book.bookUrl || java.getString('a.own@href') || ''"
        }
    }))
    .unwrap();
    let html = r#"
    <ul class="list">
      <li><span class="title">第一本</span></li>
      <li><span class="title">第二本</span><a class="own" href="/b/2-own">去详情</a></li>
      <li><span class="title">第三本</span></li>
    </ul>"#;
    let books = eng.search_books(&html_source, html, "https://shared-html.example.com/s");
    assert_eq!(books.len(), 3);
    assert_eq!(books[0].book_url, "https://shared-html.example.com/b/1");
    assert_eq!(
        books[1].book_url, "https://shared-html.example.com/b/2-own",
        "第二个条目绝不能读到第一个条目的 book.bookUrl"
    );
    assert_eq!(books[2].book_url, "https://shared-html.example.com/b/3");

    // 发现/搜索 JSON 列表 3 条：第 2 条不写 book.bookUrl 时必须为空（落到 base_url 解析为 ""）
    let json_source = book_source_from_value(json!({
        "bookSourceName": "JSON串值隔离",
        "bookSourceUrl": "https://shared-json.example.com",
        "ruleExplore": {
            "bookList": "$.items[*]",
            "name": "$.title\n@js:\nif (result === '甲') { book.bookUrl = 'https://shared-json.example.com/j/1'; }\nif (result === '丙') { book.bookUrl = 'https://shared-json.example.com/j/3'; }\nresult",
            "bookUrl": "@js:book.bookUrl || ''"
        }
    }))
    .unwrap();
    let json_body = json!({
        "items": [
            {"title": "甲"},
            {"title": "乙"},
            {"title": "丙"}
        ]
    })
    .to_string();
    let explored = eng.explore_books(
        &json_source,
        &json_body,
        "https://shared-json.example.com/e",
    );
    assert_eq!(explored.len(), 3);
    assert_eq!(explored[0].book_url, "https://shared-json.example.com/j/1");
    assert_ne!(
        explored[1].book_url, "https://shared-json.example.com/j/1",
        "第二个条目不能拿到第一个条目的 /j/1"
    );
    assert_eq!(explored[2].book_url, "https://shared-json.example.com/j/3");
}

#[test]
fn parallel_toc_items_clear_cv_shared_between_chapters() {
    let eng = RuleEngine::new().unwrap();
    let toc_source = book_source_from_value(json!({
        "bookSourceName": "并行目录串值隔离",
        "bookSourceUrl": "https://shared-toc.example.com",
        "ruleToc": {
            "chapterList": "$.chapters[*]",
            "chapterName": "$.title\n@js:\nvar idx = Number(result.replace('第', ''));\nif (idx % 2 === 0) { chapter.url = 'https://shared-toc.example.com/c/' + idx; }\nresult",
            "chapterUrl": "@js:chapter.url || ('/fallback/' + JSON.parse(result).title.replace('第', ''))"
        }
    }))
    .unwrap();

    // >= 120 条触发 eval_chapter_fields_parallel 多线程分支
    let items: Vec<_> = (0..140)
        .map(|i| json!({ "title": format!("第{i}") }))
        .collect();
    let body = json!({ "chapters": items }).to_string();
    let (chapters, _) = eng.chapter_list(
        &toc_source,
        &body,
        "https://shared-toc.example.com/toc",
        Some("https://shared-toc.example.com/book/1"),
    );

    // 偶数章应拿到 /c/{idx}，所有奇数章的 chapter.url 必须为空（走自身回退路径）
    assert_eq!(chapters.len(), 140, "140 章不能因串值重复被去重吞掉");
    for ch in &chapters {
        let idx: usize = ch.title.trim_start_matches('第').parse().unwrap();
        if idx.is_multiple_of(2) {
            assert_eq!(ch.url, format!("https://shared-toc.example.com/c/{idx}"));
        } else {
            assert_eq!(
                ch.url,
                format!("https://shared-toc.example.com/fallback/{idx}"),
                "奇数章 {} 不应串到其他章节的 chapter.url，实际: {}",
                ch.title,
                ch.url
            );
        }
    }
}
