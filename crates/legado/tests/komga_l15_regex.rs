use komga_legado::model::book_source::book_source_from_value;
use komga_legado::parser::rule_engine::RuleEngine;
use komga_legado::txt::{split_txt, TxtRule};
use serde_json::json;
use std::time::{Duration, Instant};

fn engine() -> RuleEngine {
    RuleEngine::new().expect("rule engine")
}

#[test]
fn regex_rules_support_lookahead_negative_lookahead_lookbehind_and_backref() {
    let eng = engine();

    // 1. 正向前瞻 `(?=...)` 与 负向前瞻 `(?!...)`（`:` 正则规则提取）
    let source = book_source_from_value(json!({
        "bookSourceName": "前瞻测试",
        "bookSourceUrl": "https://regex.example.com",
        "ruleSearch": {
            "bookList": ":item=(?=[0-9]+)([0-9]+)(?!-skip);name=([^;]+)",
            "name": "$2",
            "bookUrl": "/book/$1"
        },
        "ruleContent": {
            // 2. 正向后顾 `(?<=...)`、负向后顾 `(?<!...)` 与反向引用 `\1`
            "content": ":(?<=<p>)(?!skip)([^<]+)(?=</p>)"
        }
    }))
    .unwrap();

    let search_body = "item=101;name=第一本; item=202-skip;name=跳过; item=303;name=第三本;";
    let books = eng.search_books(&source, search_body, "https://regex.example.com/s");
    assert_eq!(books.len(), 2, "前瞻/负前瞻应匹配 2 条，实际: {books:?}");
    assert_eq!(books[0].name, "第一本");
    assert_eq!(books[0].book_url, "https://regex.example.com/book/101");
    assert_eq!(books[1].name, "第三本");
    assert_eq!(books[1].book_url, "https://regex.example.com/book/303");

    let content_body = "<div>ignore</div><p>skip</p><p>正文内容</p>";
    let content = eng.content(
        &source,
        content_body,
        "https://regex.example.com/book/101/1",
        None,
    );
    assert_eq!(content, "正文内容");

    // 3. 反向引用 `\1`（带负向后顾与替换）与语料实测出现的占有量词 `++`/`?+`
    let backref_source = book_source_from_value(json!({
        "bookSourceName": "反向引用与占有量词",
        "bookSourceUrl": "https://backref.example.com",
        "ruleContent": {
            "content": "#body@html##<([a-z]+)>([^<]+(?<!skip))</\\1>##[$2]"
        }
    }))
    .unwrap();
    let html = r#"<div id="body"><em>skip</em><span>保留</span></div>"#;
    let out = eng.content(
        &backref_source,
        html,
        "https://backref.example.com/c/1",
        None,
    );
    assert!(
        out.contains("[保留]"),
        "反向引用与负向后顾应匹配并替换: {out:?}"
    );
    assert!(!out.contains("[skip]"), "负向后顾应跳过 skip: {out:?}");

    let possessive_source = book_source_from_value(json!({
        "bookSourceName": "占有量词",
        "bookSourceUrl": "https://possessive.example.com",
        "ruleBookInfo": {
            "intro": "class.about-text@html##(^|[。！？]++”?+)##$1<br>"
        }
    }))
    .unwrap();
    let info = eng.book_info(
        &possessive_source,
        r#"<div class="about-text">第一句。”第二句</div>"#,
        "https://possessive.example.com/b/1",
        "https://possessive.example.com/b/1",
    );
    assert!(
        info.intro.as_deref().unwrap_or("").contains("。”<br>"),
        "占有量词 ++ / ?+ 应正常编译执行，实际: {:?}",
        info.intro
    );
}

#[test]
fn hash_replacement_supports_lookaround_and_group_expansion() {
    let eng = engine();
    let source = book_source_from_value(json!({
        "bookSourceName": "替换前后查找测试",
        "bookSourceUrl": "https://replace.example.com",
        "ruleContent": {
            "content": "#body@text##(?<=第)(\\d+)(?=章)##[$1]"
        }
    }))
    .unwrap();

    let html = r#"<div id="body">第12章 风起 第34节</div>"#;
    let out = eng.content(&source, html, "https://replace.example.com/c/1", None);
    assert_eq!(out, "第[12]章 风起 第34节");
}

#[test]
fn book_url_pattern_and_txt_rules_support_lookaround() {
    let eng = engine();
    let source = book_source_from_value(json!({
        "bookSourceName": "bookUrlPattern前后查找",
        "bookSourceUrl": "https://detail.example.com",
        "bookUrlPattern": "https://detail\\.example\\.com/book/(?=\\d+$)\\d+",
        "ruleBookInfo": {
            "name": "h1@text",
            "author": ".author@text"
        }
    }))
    .unwrap();

    let html = r#"<h1>详情直达</h1><div class="author">作者甲</div>"#;
    let books = eng.search_books(&source, html, "https://detail.example.com/book/987");
    assert_eq!(books.len(), 1, "bookUrlPattern 带前瞻应命中详情页回退");
    assert_eq!(books[0].name, "详情直达");

    let txt = "序言\n第1章 初见\n第一段\n第2章 再会\n第二段\n".as_bytes();
    let rules = vec![TxtRule {
        name: "前瞻分章".into(),
        pattern: r"^第\d+章(?=\s+\S+).*$".into(),
        enabled: true,
    }];
    let split = split_txt(txt, &rules).expect("TXT 规则带前瞻应成功编译并切分");
    assert!(
        split.chapters.iter().any(|c| c.title == "第1章 初见")
            && split.chapters.iter().any(|c| c.title == "第2章 再会"),
        "应切出两章，实际: {:?}",
        split.chapters
    );
}

#[test]
fn catastrophic_backtracking_returns_quickly_without_panic() {
    let eng = engine();
    let source = book_source_from_value(json!({
        "bookSourceName": "灾难回溯测试",
        "bookSourceUrl": "https://redos.example.com",
        "ruleContent": {
            // 强制触发 fancy-regex（含前瞻 + 灾难性回溯）
            "content": "#body@text##^(?=a)(a+)+$##X"
        }
    }))
    .unwrap();

    let evil = format!("<div id=\"body\">{}!</div>", "a".repeat(35));
    let start = Instant::now();
    let out = eng.content(&source, &evil, "https://redos.example.com/c/1", None);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "灾难性回溯应在限时内返回，耗时 {elapsed:?}"
    );
    assert_eq!(out, format!("{}!", "a".repeat(35)));
}
