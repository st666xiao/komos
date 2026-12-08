use komga_legado::model::book_source::BookSource;
use komga_legado::parser::js::{
    book_read_config_override, eval_js, with_book_context, with_source, JsBookContext,
};
use serde_json::{json, Value};

#[test]
fn book_replace_rule_methods_update_read_config() {
    let context = JsBookContext {
        book: json!({"bookUrl":"https://fixture.test/book/comments","readConfig":{"fontSize":18}}),
        chapter: json!({}),
    };
    let result = with_book_context(Some(context), || eval_js(
        "book.setUseReplaceRule(false); JSON.stringify({enabled:book.getUseReplaceRule(),stored:book.readConfig.useReplaceRule,fontSize:book.readConfig.fontSize})",
        "", "https://fixture.test/book/comments",
    )).expect("Legado book reading configuration methods must be callable");
    let result: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        result,
        json!({"enabled":false,"stored":false,"fontSize":18})
    );
}

#[test]
#[ignore = "依赖旧 BookService 的 Cookie 上下文与评论面板协议"]
fn aggregate_catalog_generates_review_capable_chapter_urls() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_comments_compat.rs");
}

#[test]
fn rule_variables_are_scoped_and_do_not_issue_http_requests() {
    let source = BookSource {
        book_source_url: format!("https://variables-{}.test", uuid::Uuid::new_v4()),
        ..Default::default()
    };
    let context = JsBookContext {
        book: json!({"bookUrl":"https://fixture.test/book/variables","name":"书籍变量测试"}),
        chapter: json!({}),
    };
    with_source(&source, || {
        with_book_context(Some(context.clone()), || {
            let value = eval_js(
            "globalThis.__http=function(){throw new Error('variable operation attempted HTTP')}; var saved=java.put('book_id','fixture-book'); JSON.stringify({saved:saved,value:java.get('book_id'),bookName:java.get('bookName'),missing:java.get('absent')})",
            "", "https://fixture.test/book/variables",
        ).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&value).unwrap(),
                json!({"saved":"fixture-book","value":"fixture-book","bookName":"书籍变量测试","missing":""})
            );
            let chapter_context = JsBookContext {
                chapter: json!({"url":"https://fixture.test/chapter/variables","title":"章节变量测试"}),
                ..context.clone()
            };
            with_book_context(Some(chapter_context), || {
                let value = eval_js("globalThis.__http=function(){throw new Error('variable operation attempted HTTP')}; var inherited=java.get('book_id'); java.put('book_id','fixture-chapter'); JSON.stringify([inherited,java.get('book_id'),java.get('title')])","","").unwrap();
                assert_eq!(
                    serde_json::from_str::<Value>(&value).unwrap(),
                    json!(["fixture-book", "fixture-chapter", "章节变量测试"])
                );
            });
            assert_eq!(
                eval_js("java.get('book_id')", "", "").unwrap(),
                "fixture-book"
            );
        })
    });
}

#[test]
fn explicit_http_get_and_put_overloads_are_preserved() {
    let result=eval_js(r#"
        var calls=[];
        globalThis.__http=function(method,url,body,headers){calls.push([method,url,body,JSON.parse(headers)]);return JSON.stringify({body:'fixture response',code:200,url:url,headers:{}})};
        var a=java.get('https://fixture.test/a', {'X-Fixture':'1'}).body();
        var b=java.get('https://fixture.test/b').body();
        var c=java.put('https://fixture.test/c','fixture body',{}).body();
        JSON.stringify({bodies:[a,b,c],calls:calls})
    "#,"","").unwrap();
    let result: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        result["bodies"],
        json!(["fixture response", "fixture response", "fixture response"])
    );
    assert_eq!(result["calls"][0][0], "GET");
    assert_eq!(result["calls"][0][3]["X-Fixture"], "1");
    assert_eq!(result["calls"][1][0], "GET");
    assert_eq!(result["calls"][2][0], "PUT");
    assert_eq!(result["calls"][2][2], "fixture body");
}

#[test]
fn book_read_config_survives_subsequent_field_evaluation() {
    let book_url = format!(
        "https://fixture.test/book/read-config/{}",
        uuid::Uuid::new_v4()
    );
    let context = JsBookContext {
        book: json!({"bookUrl":book_url,"readConfig":{"fontSize":18}}),
        chapter: json!({}),
    };
    with_book_context(Some(context), || {
        eval_js("book.setUseReplaceRule(false)", "", "").unwrap();
        let result=eval_js("JSON.stringify({enabled:book.getUseReplaceRule(),stored:book.readConfig.useReplaceRule,fontSize:book.readConfig.fontSize})","","").unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&result).unwrap(),
            json!({"enabled":false,"stored":false,"fontSize":18})
        );
    });
    assert_eq!(
        book_read_config_override("", &book_url),
        Some(json!({"useReplaceRule":false}))
    );
    let other = JsBookContext {
        book: json!({"bookUrl":format!("https://fixture.test/book/other/{}",uuid::Uuid::new_v4())}),
        chapter: json!({}),
    };
    with_book_context(Some(other), || {
        assert_eq!(eval_js("book.getUseReplaceRule()", "", "").unwrap(), "true")
    });
}

#[test]
fn aggregate_platform_probe_uses_android_paragraph_comments() {
    let value=eval_js(
        "var deviceType='安卓'; try {java.deviceID();deviceType='苹果'}catch(e){}; JSON.stringify({deviceType:deviceType,androidIdType:typeof java.androidId(),sameAlias:java.androidId()===java.getAndroidId(),webViewUAType:typeof java.getWebViewUA()})",
        "", "",
    ).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&value).unwrap(),
        json!({"deviceType":"安卓","androidIdType":"string","sameAlias":true,"webViewUAType":"string"})
    );
}

#[test]
fn concurrent_rule_variables_do_not_leak_between_books_of_one_source() {
    let source = BookSource {
        book_source_url: format!("https://book-scope-{}.test", uuid::Uuid::new_v4()),
        ..Default::default()
    };
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles:Vec<_>=["fixture-book-a","fixture-book-b"].into_iter().map(|id| {
        let source=source.clone();
        let barrier=barrier.clone();
        std::thread::spawn(move || {
            let context=JsBookContext {book:json!({"bookUrl":format!("https://fixture.test/books/{id}/{}",uuid::Uuid::new_v4())}),chapter:json!({})};
            with_source(&source, || with_book_context(Some(context), || {
                let written = eval_js(&format!("globalThis.__http=function(){{throw new Error('variable operation attempted HTTP')}};java.put('book_id',{})",serde_json::to_string(id).unwrap()),"","");
                barrier.wait();
                written.unwrap();
                assert_eq!(eval_js("java.get('book_id')","","").unwrap(),id);
            }));
        })
    }).collect();
    for handle in handles {
        handle.join().unwrap();
    }
}

#[test]
fn read_config_overlay_uses_the_same_source_key_after_shelf_normalization() {
    let origin = format!("https://read-config-{}.fixture.test", uuid::Uuid::new_v4());
    let source = BookSource {
        book_source_url: format!("{origin}/"),
        ..Default::default()
    };
    let book_url = format!("https://fixture.test/book/config/{}", uuid::Uuid::new_v4());
    let context = JsBookContext {
        book: json!({"bookUrl":book_url}),
        chapter: json!({}),
    };
    with_source(&source, || {
        with_book_context(Some(context), || {
            eval_js("book.setUseReplaceRule(false)", "", "").unwrap();
        })
    });
    assert_eq!(
        book_read_config_override(&origin, &book_url),
        Some(json!({"useReplaceRule":false}))
    );
    assert_eq!(
        book_read_config_override(&format!("{origin}/"), &book_url),
        Some(json!({"useReplaceRule":false}))
    );
}

#[test]
#[ignore = "需旧网页面板网络桥"]
fn java_get_cookie_accepts_domain_tags_and_named_values() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_comments_compat.rs");
}

#[test]
#[ignore = "需旧网页面板网络桥"]
fn comment_panel_fetch_preserves_query_cookies_and_json_response() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_comments_compat.rs");
}
