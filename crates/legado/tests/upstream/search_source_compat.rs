use komga_legado::model::book_source::{book_source_from_value, BookSource};
use komga_legado::parser::js::take_js_logs;
use komga_legado::parser::rule_engine::RuleEngine;
use serde_json::json;

fn aggregate_source() -> BookSource {
    book_source_from_value(json!({
        "bookSourceUrl": "聚合测试", "bookSourceName": "聚合测试",
        "searchUrl": "@js:'data:;base64,'+java.base64Encode(JSON.stringify({key:key,page:page}))+',{\"type\":\"gysearch\"}'",
        "jsLib": "function request(key,page){if(key!=='斗破苍穹'||page!==2)throw new Error('search context lost');return JSON.stringify({data:[{book_id:'1',book_name:'斗破苍穹',author:'天蚕土豆',source:'猫眼'},{book_id:'1',book_name:'斗破苍穹',author:'天蚕土豆',source:'百度'}]});}",
        "ruleSearch": {
            "bookList": "<js>\nconst res=JSON.parse(java.hexDecodeToString(result));\nrequest(res.key,res.page);\n</js>\n$.data",
            "name": "$.book_name", "author": "$.author", "lastChapter": "{{$.source}} {{$.last_chapter_title}}",
            "bookUrl": "<js>\nlet book_id=result.book_id;\nlet sources=result.source;\nlet tab=result.tab||'小说';\nlet url=result.toc_url||'';\nlet detail={book_id:book_id,sources:sources,tab:tab,url:url};\n'data:;base64,'+java.base64Encode(JSON.stringify(detail))+',{\"type\":\"gydetail\"}';\n</js>"
        }
    })).unwrap()
}

#[test]
fn json_field_scripts_receive_objects_and_keep_javascript_operators() {
    let mut source = aggregate_source();
    source.js_lib = None;
    source.rule_search.as_mut().unwrap().book_list = Some("$.data".to_string());
    source.rule_search.as_mut().unwrap().author =
        Some("@js:JSON.parse(result).author || '未知'".to_string());
    let body = r#"{"data":[{"book_id":"1","book_name":"斗破苍穹","source":"猫眼","author":"天蚕土豆"},{"book_id":"2","book_name":"斗破苍穹","source":"百度"}]}"#;
    take_js_logs();
    let books =
        RuleEngine::new()
            .unwrap()
            .search_books(&source, body, "https://fixture.test/search");
    assert_eq!(books.len(), 2);
    assert_eq!(books[0].author, "天蚕土豆");
    assert_eq!(books[1].author, "未知");
    assert!(
        books
            .iter()
            .all(|book| book.book_url.starts_with("data:;base64,")),
        "{:?}",
        take_js_logs()
    );
    assert_ne!(books[0].book_url, books[1].book_url);
    assert!(books
        .iter()
        .all(|book| book.book_url.ends_with(",{\"type\":\"gydetail\"}")));
}

#[test]
fn javascript_list_prelude_can_feed_html_selectors() {
    let source = book_source_from_value(json!({
        "bookSourceUrl":"https://fixture.test", "bookSourceName":"HTML pipeline",
        "ruleSearch":{
            "bookList":"<js>result.replace('placeholder','斗破苍穹')</js>\nli",
            "name":"a@text", "bookUrl":"a@href"
        }
    }))
    .unwrap();
    let books = RuleEngine::new().unwrap().search_books(
        &source,
        "<ul><li><a href='/1'>placeholder</a></li><li><a href='/2'>第二本</a></li></ul>",
        "https://fixture.test",
    );
    assert_eq!(
        books
            .iter()
            .map(|book| book.name.as_str())
            .collect::<Vec<_>>(),
        ["斗破苍穹", "第二本"]
    );
}

#[test]
fn repeated_title_links_and_empty_authors_preserve_all_matching_book_addresses() {
    let source = book_source_from_value(json!({
        "bookSourceUrl":"https://beta.example.com", "bookSourceName":"列表结构",
        "ruleSearch":{"bookList":".hotcontent .item||.novelslist2 li||dl", "name":"a@title||h3@text||a@text", "author":".s4@text||p@text##作者：", "bookUrl":"a@href"}
    })).unwrap();
    let rows = ["femn", "cjqq", "vxel", "ofrv", "ozzb"].iter().map(|id|format!(
        "<div class='generated item'><div class='image'><a href='/txt/{id}/' title='斗破苍穹'><img></a></div><dl><dt><a href='/txt/{id}/' title='斗破苍穹'>斗破苍穹</a></dt><div class='btm'>目录信息</div></dl></div>"
    )).collect::<String>();
    let books = RuleEngine::new().unwrap().search_books(
        &source,
        &format!("<div class='hotcontent'>{rows}</div>"),
        "https://beta.example.com/search/",
    );
    assert_eq!(books.len(), 5);
    assert!(books
        .iter()
        .all(|book| book.name == "斗破苍穹" && book.author.is_empty()));
    assert_eq!(
        books
            .iter()
            .map(|book| &book.book_url)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        5
    );
}

#[test]
fn explore_css_list_selection_matches_legado_jsoup() {
    let body = r#"
<div id="hotcontent"><div class="l rank">
<div class="item">推荐一</div><div class="item">推荐二</div><div class="item">推荐三</div>
<div class="item">推荐四</div><div class="item">推荐五</div><div class="item">推荐六</div>
</div></div>
<div id="newscontent"><ul>
<li>列表一</li><li>列表二</li><li>列表三</li><li>列表四</li><li>列表五</li><li>列表六</li>
<li>列表七</li><li>列表八</li><li>列表九</li><li>列表十</li><li>列表十一</li><li>列表十二</li>
<li>列表十三</li><li>列表十四</li><li>列表十五</li><li>列表十六</li><li>列表十七</li><li>列表十八</li>
<li>列表十九</li><li>列表二十</li><li>列表二十一</li><li>列表二十二</li><li>列表二十三</li><li>列表二十四</li>
<li>列表二十五</li><li>列表二十六</li><li>列表二十七</li><li>列表二十八</li><li>列表二十九</li><li>列表三十</li>
<li>列表三十一</li><li>列表三十二</li><li>列表三十三</li><li>列表三十四</li><li>列表三十五</li><li>列表三十六</li>
<li>列表三十七</li><li>列表三十八</li><li>列表三十九</li><li>列表四十</li><li>列表四十一</li><li>列表四十二</li>
<li>列表四十三</li><li>列表四十四</li>
</ul></div>
"#;
    let doc = komga_legado::parser::html::parse_document(body);
    let recommended = komga_legado::parser::html::select_list(&doc, "#hotcontent .l.rank .item");
    let complete = komga_legado::parser::html::select_list(&doc, "#newscontent ul li");
    assert_eq!(recommended.len(), 6);
    assert_eq!(complete.len(), 44);
}

#[test]
#[ignore = "需迁移旧 BookService 或磁盘缓存"]
fn aggregate_search_decodes_data_and_runs_js_then_jsonpath() {
    panic!("原用例见 third_party/hadc188-reader/tests/search_source_compat.rs");
}

#[test]
#[ignore = "需迁移旧 BookService 或磁盘缓存"]
fn aggregate_candidates_open_details_chapters_and_content() {
    panic!("原用例见 third_party/hadc188-reader/tests/search_source_compat.rs");
}

#[test]
#[ignore = "需迁移旧 BookService 或磁盘缓存"]
fn old_collapsed_source_cache_is_rebuilt_without_reimporting_sources() {
    panic!("原用例见 third_party/hadc188-reader/tests/search_source_compat.rs");
}

#[test]
#[ignore = "需迁移旧 BookService 或磁盘缓存"]
fn rejected_search_response_reports_status_instead_of_an_empty_success() {
    panic!("原用例见 third_party/hadc188-reader/tests/search_source_compat.rs");
}
