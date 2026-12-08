use komga_legado::corpus::{check_corpus_dir, parse_since_date, CorpusOptions};
use serde_json::json;

#[test]
fn corpus_check_dedupes_filters_and_reports_diagnostics_offline() {
    let dir = tempfile::tempdir().unwrap();
    let since_2025 = parse_since_date("2025-01-01").unwrap();
    assert_eq!(since_2025, 1_735_689_600_000);

    // 1. 同一 bookSourceUrl 在不同文件中出现，保留 lastUpdateTime 较新的一份；另有 2024 旧源和 2999 异常时间源应被过滤
    let file_a = dir.path().join("sources_a.json");
    std::fs::write(
        &file_a,
        serde_json::to_string(&json!([
            {
                "bookSourceName": "旧版A",
                "bookSourceUrl": "https://dup.example.com",
                "lastUpdateTime": 1_740_000_000_000_i64,
                "searchUrl": "https://dup.example.com/old"
            },
            {
                "bookSourceName": "太老的源",
                "bookSourceUrl": "https://old2024.example.com",
                "lastUpdateTime": 1_700_000_000_000_i64
            },
            {
                "bookSourceName": "未来异常时间源",
                "bookSourceUrl": "https://future2999.example.com",
                "lastUpdateTime": 32_503_680_000_000_i64
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    // 2. 子目录下的 .txt JSON 文件，含新版、未知字段、无效正则、无效 JS、以及缺失 java.* 调用
    let sub = dir.path().join("nested");
    std::fs::create_dir_all(&sub).unwrap();
    let file_b = sub.join("sources_b.txt");
    std::fs::write(
        &file_b,
        serde_json::to_string(&json!([
            {
                "bookSourceName": "新版A",
                "bookSourceUrl": "https://dup.example.com",
                "lastUpdateTime": 1_750_000_000_000_i64,
                "unknownCustomFlag": true,
                "searchUrl": "https://dup.example.com/s?q={{key}}",
                "ruleSearch": {
                    "bookList": ":[unclosed-regex",
                    "name": "@js:java.nonExistentDemoApi(result); java.ajax('https://x.test')"
                },
                "ruleContent": {
                    "content": "@js:function broken( { return 1; }"
                }
            },
            {
                "bookSourceName": "坏源",
                "bookSourceUrl": "https://broken.example.com",
                "lastUpdateTime": 1_750_000_000_000_i64,
                "ruleSearch": "not-valid-json-string",
                "unknownCustomFlag": false
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    let report = check_corpus_dir(
        dir.path(),
        &CorpusOptions {
            since_ms: Some(since_2025),
        },
    )
    .expect("corpus check");

    assert_eq!(report.files_with_sources, 2);
    assert_eq!(report.unique_sources, 4);
    assert_eq!(report.filtered_sources, 2);
    assert_eq!(report.import_failures, 1);
    assert!(!report.import_failure_reasons.is_empty());
    assert!(
        report
            .rule_compile_failures_by_kind
            .get("regex")
            .copied()
            .unwrap_or(0)
            >= 1
    );
    assert!(
        report
            .rule_compile_failures_by_kind
            .get("js")
            .copied()
            .unwrap_or(0)
            >= 1
    );
    assert!(report
        .unknown_fields_top
        .iter()
        .any(|f| f.name == "unknownCustomFlag" && f.count == 1));
    assert!(report
        .missing_java_apis
        .iter()
        .any(|f| f.name == "nonExistentDemoApi" && f.count == 1));
    assert!(
        !report.missing_java_apis.iter().any(|f| f.name == "ajax"),
        "java.ajax is implemented and must not be listed as missing"
    );
}

#[test]
fn corpus_check_filters_false_positives_and_supports_jsoup_index_list_and_dot_jsonpath() {
    use komga_legado::model::book_source::book_source_from_value;
    use komga_legado::parser::rule_engine::RuleEngine;

    // 1. 引擎行为验证：#bookinfo@p.[-1,-2] 与不带 $ 的 .[?(@.title)]
    let html_source = book_source_from_value(json!({
        "bookSourceName": "JSoup索引列表",
        "bookSourceUrl": "https://jsoup-idx.example.com",
        "ruleContent": {
            "content": "#bookinfo@p.[-1,-2]@text"
        }
    }))
    .unwrap();
    let html = r#"<div id="bookinfo"><p>第一段</p><p>第二段</p><p>第三段</p></div>"#;
    let eng = RuleEngine::new().unwrap();
    let content = eng.content(
        &html_source,
        html,
        "https://jsoup-idx.example.com/b/1",
        None,
    );
    assert!(
        content.contains("第三段") && content.contains("第二段") && !content.contains("第一段"),
        "p.[-1,-2] 应取最后两段，实际: {content:?}"
    );

    let json_source = book_source_from_value(json!({
        "bookSourceName": "简写JSONPath",
        "bookSourceUrl": "https://dot-jp.example.com",
        "ruleSearch": {
            "bookList": ".[?(@.title)]",
            "name": "$.title",
            "bookUrl": "$.url"
        }
    }))
    .unwrap();
    let json_body = json!({"nested": [{"title": "无美元简写", "url": "/book/9"}]}).to_string();
    let found = eng.search_books(&json_source, &json_body, "https://dot-jp.example.com/s");
    assert_eq!(found.len(), 1, ".[?(@.title)] 应正常匹配 JSON 节点");
    assert_eq!(found[0].name, "无美元简写");

    // 2. corpus_check 不得把以下合法写法误报为 css 失败
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("false_positives.json"),
        serde_json::to_string(&json!([
            {
                "bookSourceName": "常见非CSS写法",
                "bookSourceUrl": "https://fp.example.com",
                "lastUpdateTime": 1_750_000_000_000_i64,
                "searchUrl": "--https://fp.example.com/s?q={{key}}",
                "exploreUrl": "++https://fp.example.com/top",
                "ruleSearch": {
                    "bookList": ":<a href=\"([^\"]+)\">([^<]+)</a>",
                    "name": "$2",
                    "bookUrl": "$1",
                    "kind": "{{$.status}},{{$.score}}"
                },
                "ruleBookInfo": {
                    "intro": "#bookinfo@p.[-1,-2]@text\n{{$.extra}}",
                    "coverUrl": "--https://fp.example.com/default.jpg"
                },
                "ruleToc": {
                    "chapterList": ".[?(@.title)]",
                    "chapterName": "$.title",
                    "chapterUrl": "$.url",
                    "formatJs": "'第'+index+'章 '+title"
                },
                "ruleContent": {
                    "sourceRegex": ".*\\.(txt)"
                }
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    let report = check_corpus_dir(dir.path(), &CorpusOptions::default()).unwrap();
    assert_eq!(
        report
            .rule_compile_failures_by_kind
            .get("css")
            .copied()
            .unwrap_or(0),
        0,
        "模板/替换串/formatJs/预置地址/正则/索引列表不应被误报为 css 失败: {:?}",
        report.rule_compile_failure_samples
    );
    assert_eq!(
        report
            .rule_compile_failures_by_kind
            .get("jsonpath")
            .copied()
            .unwrap_or(0),
        0,
        "简写 JSONPath 不应报失败: {:?}",
        report.rule_compile_failure_samples
    );

    // 3. 失败样本必须带上原文且截断至 200 字以内
    let long_dir = tempfile::tempdir().unwrap();
    let long_broken_rule = format!(":[unclosed-{}", "x".repeat(250));
    std::fs::write(
        long_dir.path().join("long_sample.json"),
        serde_json::to_string(&json!([{
            "bookSourceName": "超长失败样本",
            "bookSourceUrl": "https://long-sample.example.com",
            "lastUpdateTime": 1_750_000_000_000_i64,
            "ruleSearch": {
                "bookList": long_broken_rule
            }
        }]))
        .unwrap(),
    )
    .unwrap();
    let long_report = check_corpus_dir(long_dir.path(), &CorpusOptions::default()).unwrap();
    assert_eq!(long_report.rule_compile_failure_samples.len(), 1);
    let sample = &long_report.rule_compile_failure_samples[0];
    assert!(
        sample.rule.starts_with(":[unclosed-"),
        "样本必须携带规则原文: {:?}",
        sample.rule
    );
    assert!(
        sample.rule.chars().count() <= 200,
        "规则原文必须截断至 200 字以内，实际: {}",
        sample.rule.chars().count()
    );
}
