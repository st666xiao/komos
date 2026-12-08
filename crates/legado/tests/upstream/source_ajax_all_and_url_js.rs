//! `ajaxAll` / `StrResponse.callTime()` / `js` 请求选项 的 legado 语义。
//!
//! 这三处都是「书源自己写的脚本靠它工作、缺了不会报错只会静默失效」的接口：
//!
//! - `java.ajaxAll(urls)` 是书源做**线路测速**的唯一入口，靠 `callTime()` 比快慢；
//! - `StrResponse.callTime()` 在 legado 里由 `AnalyzeUrl.getStrResponse` 记入
//!   `System.currentTimeMillis() - startTime`；
//! - `,{js:"…"}` 的脚本**返回值**才会覆盖 url（legado `evalJS(js, url)?.toString()?.let`）。
//!
//! 演过的现场（yckceo id 8035「手机小说」）：
//! - 一键测速全部线路被判定失效（`callTime` 不是函数 → `t` 恒为 -1）；
//! - 搜索恒失败，报 `builder error: relative URL without a base`
//!   （`js` 脚本末尾的 `try{cookie.removeCookie(u)}catch(e){}` 完成值是 `true`，
//!   被当成新 url）。
use komga_legado::{
    crawler::url_analyzer::analyze_url,
    model::book_source::book_source_from_value,
    parser::js::{eval_js, with_source},
    BookSource,
};
use serde_json::json;

#[test]
fn request_js_option_does_not_replace_url_with_closure_value() {
    let source = book_source_from_value(json!({
        "bookSourceUrl": "https://js-option.test", "bookSourceName": "js 选项",
    }))
    .unwrap();

    // 完成值为 true（副作用脚本的典型形态）→ 必须保留原 url。
    let rule = r#"@js:['https://js-option.test/search/', '{"js":"try{cookie.removeCookie(baseUrl)}catch(e){}","method":"POST","body":"searchkey={{key}}&t=1"}'].join(',')"#;
    let spec = analyze_url(rule, "测试", 1, &source.book_source_url, &source).unwrap();
    assert_eq!(
        spec.url, "https://js-option.test/search/",
        "js 选项返回非地址文本时不该覆盖 url"
    );

    // 真正返回地址时仍然要生效（这是该选项的本意）。
    let rule = r#"@js:['https://js-option.test/search/', '{"js":"\'https://js-option.test/other/\'"}'].join(',')"#;
    let spec = analyze_url(rule, "测试", 1, &source.book_source_url, &source).unwrap();
    assert_eq!(
        spec.url, "https://js-option.test/other/",
        "js 返回合法地址时应覆盖 url"
    );
}

#[test]
fn element_parent_node_is_available_to_scripts() {
    let source = BookSource {
        book_source_url: "https://parent.test".into(),
        ..Default::default()
    };
    let html = r#"<div class="list"><p><a href="/1.html">第1章</a></p><p><a href="/2.html">第2章</a></p></div>"#;
    let out = with_source(&source, || {
        eval_js(
            r#"
var D = org.jsoup.Jsoup.parse(result);
var as = D.select('div.list a');
var out = [];
for (var i = 0; i < as.size(); i++) {
  var p = as.get(i).parentNode();
  out.push(p === null ? 'null' : (String(p.tagName()) + '>' + String(p.attr('class'))));
}
out.join('|')
"#,
            html,
            "",
        )
    })
    .unwrap();
    assert_eq!(
        out, "p>|p>",
        "parentNode() 应返回包裹 <a> 的 <p>，实际 {out}"
    );
}

#[test]
fn parent_snapshot_stays_small() {
    let source = BookSource {
        book_source_url: "https://parent-size.test".into(),
        ..Default::default()
    };
    let mut html = String::from("<div class=\"list\">");
    for i in 0..60 {
        html.push_str(&format!("<p><a href=\"/{i}.html\">第{i}章</a></p>"));
    }
    html.push_str("</div>");

    let out = with_source(&source, || {
        eval_js(
            r#"
var D = org.jsoup.Jsoup.parse(result);
var as = D.select('div.list a');
var p = as.get(0).parentNode();
String(p.outerHtml().length) + '|' + String(p.html().length) + '|' + String(p.text().length)
"#,
            &html,
            "",
        )
    })
    .unwrap();
    assert_eq!(
        out, "0|0|0",
        "父快照不应携带内文，实际 outerHtml|html|text = {out}"
    );
}

#[test]
#[ignore = "需迁移 Java 桥并发计时伪站"]
fn ajax_all_exposes_call_time_in_input_order() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_ajax_all_and_url_js.rs");
}
