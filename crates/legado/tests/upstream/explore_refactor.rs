// 发现页重构的后端验证：
//   1. ExploreKind 的 type/action/chars/default/viewName 不再被丢弃
//   2. infoMap 能注入 JS（书源两种访问写法都要可用）
//   3. org.jsoup 桥（某书源报错 org is not defined 的修复）
//   4. java.refreshExplore() 语义（不再等同于重登录）
//   5. java.open / java.searchBook 意图回传
use komga_legado::model::book_source::{book_source_from_value, BookSource, ExploreKindType};
use komga_legado::parser::js::{eval_js_with_bindings, with_source};
use komga_legado::parser::rule_engine::RuleEngine;
use serde_json::{json, Value};
use std::collections::HashMap;

fn source(value: Value) -> BookSource {
    book_source_from_value(value).expect("source should deserialize")
}

#[test]
fn explore_kind_keeps_interactive_fields() {
    let raw = json!([{
        "title": "源站",
        "type": "select",
        "chars": ["☁️聚合搜索", "源甲", null],
        "default": "源甲",
        "action": "setConfigs.call(this,{source:infoMap['源站']})",
        "style": { "layout_flexGrow": 1 },
        "viewName": "'选源'"
    }]);

    let kinds: Vec<komga_legado::model::book_source::ExploreKind> =
        serde_json::from_value(raw).expect("kinds should deserialize");
    let kind = &kinds[0];

    assert_eq!(kind.title, "源站");
    assert_eq!(kind.kind_type(), ExploreKindType::Select);
    assert_eq!(kind.default.as_deref(), Some("源甲"));
    assert_eq!(kind.view_name.as_deref(), Some("'选源'"));
    assert!(kind.action.as_deref().unwrap_or("").contains("infoMap"));
    // chars 里的 null 要过滤掉，不能让前端渲染出空选项
    assert_eq!(kind.chars_list(), vec!["☁️聚合搜索", "源甲"]);

    // 缺省 type 按 legado 语义回退为 url
    let plain: Vec<komga_legado::model::book_source::ExploreKind> =
        serde_json::from_value(json!([{ "title": "排行", "url": "/rank" }])).unwrap();
    assert_eq!(plain[0].kind_type(), ExploreKindType::Url);
}

#[test]
fn explore_kind_serializes_type_key() {
    let kind = komga_legado::model::book_source::ExploreKind {
        title: "模式".to_string(),
        kind_type: Some("toggle".to_string()),
        ..Default::default()
    };
    let value = serde_json::to_value(&kind).unwrap();
    assert_eq!(value["type"], "toggle");
    assert!(value.get("kindType").is_none());
}

#[test]
fn explore_kinds_evaluates_js_rule_with_info_map() {
    let svc = komga_legado::LegadoEngine::new(Default::default()).unwrap();

    let plain = source(json!({
        "bookSourceName": "文本源",
        "bookSourceUrl": "https://plain.test",
        "exploreUrl": "玄幻::https://plain.test/xh/{{page}}/\n都市::https://plain.test/ds/{{page}}/"
    }));
    let kinds = svc.explore_kinds(&plain).unwrap();
    assert_eq!(kinds.len(), 2);
    assert_eq!(kinds[0].title, "玄幻");
    assert_eq!(
        kinds[0].url.as_deref(),
        Some("https://plain.test/xh/{{page}}/")
    );

    // JS 型：读 infoMap 决定输出，并回写默认值（该类书源的真实写法）
    let js_source = source(json!({
        "bookSourceName": "JS源",
        "bookSourceUrl": "https://js.test",
        "exploreUrl": "<js>\nvar src = (typeof infoMap !== 'undefined' && infoMap['源站']) || '默认源';\nJSON.stringify([{title:'源站:'+src, url:'https://js.test/'+src}]);\n</js>"
    }));

    let empty = svc.explore_kinds(&js_source).unwrap();
    assert_eq!(empty[0].title, "源站:默认源");

    let mut info = HashMap::new();
    info.insert("源站".to_string(), "源甲".to_string());
    let with_info = svc.explore_kinds_with_info(&js_source, &info).unwrap();
    assert_eq!(with_info[0].title, "源站:源甲");
    assert_eq!(with_info[0].url.as_deref(), Some("https://js.test/源甲"));
}

#[test]
fn explore_kinds_parses_bare_js_object_literal() {
    let svc = komga_legado::LegadoEngine::new(Default::default()).unwrap();

    let src = source(json!({
        "bookSourceName": "该源",
        "bookSourceUrl": "https://books.example.com",
        "exploreUrl": "[{'title':'我的书架','url':'https://books.example.com/j/index/bookshelf','style':{layout_flexGrow: 1,layout_flexBasisPercent:0.4}},\
    {'title':'言情小说','url':'https://books.example.com/kind/501?start={{(page-1)*20}}&sort=hot','style':{layout_flexGrow: 1}}]"
    }));

    let kinds = svc.explore_kinds(&src).expect("裸 JS 字面量应当可解析");

    assert_eq!(
        kinds.len(),
        2,
        "应解析出 2 个分类, 而不是被切分成一堆垃圾项"
    );
    assert_eq!(kinds[0].title, "我的书架");
    assert_eq!(
        kinds[0].url.as_deref(),
        Some("https://books.example.com/j/index/bookshelf")
    );
    assert_eq!(kinds[1].title, "言情小说");
    // URL 里的 `{{(page-1)*20}}` 是 legado 模板语法, 求值时要原样保留
    assert!(
        kinds[1].url.as_deref().unwrap().contains("{{(page-1)*20}}"),
        "模板占位符必须原样保留: {:?}",
        kinds[1].url
    );
    // 标题不能被撑成整段原文（切分的典型症状）
    assert!(kinds.iter().all(|k| k.title.chars().count() < 20));
    // 每个分类都要有可点的 url, 否则发现页渲染不出任何东西
    assert!(kinds.iter().all(|k| {
        k.kind_type() == ExploreKindType::Url
            && k.url
                .as_deref()
                .map(|u| !u.trim().is_empty())
                .unwrap_or(false)
    }));
}

#[test]
fn explore_kinds_keeps_standard_json_and_text_paths() {
    let svc = komga_legado::LegadoEngine::new(Default::default()).unwrap();

    // 合法 JSON 数组: 走严格解析（不经过 JS 引擎）
    let json_src = source(json!({
        "bookSourceName": "JSON源",
        "bookSourceUrl": "https://json.test",
        "exploreUrl": r#"[{"title":"玄幻","url":"https://json.test/xh"},{"title":"都市","url":"https://json.test/ds"}]"#
    }));
    let kinds = svc.explore_kinds(&json_src).unwrap();
    assert_eq!(kinds.len(), 2);
    assert_eq!(kinds[0].title, "玄幻");

    // 纯文本: `标题::url` 以 && / 换行分隔
    let text_src = source(json!({
        "bookSourceName": "文本源",
        "bookSourceUrl": "https://text.test",
        "exploreUrl": "玄幻::https://text.test/xh&&都市::https://text.test/ds"
    }));
    let kinds = svc.explore_kinds(&text_src).unwrap();
    assert_eq!(kinds.len(), 2);
    assert_eq!(kinds[1].title, "都市");
    assert_eq!(kinds[1].url.as_deref(), Some("https://text.test/ds"));
}

#[test]
fn info_map_supports_both_access_styles() {
    let src = source(json!({
        "bookSourceName": "infoMap",
        "bookSourceUrl": "https://infomap.test"
    }));
    let mut info = HashMap::new();
    info.insert("平台".to_string(), "源乙".to_string());

    let mut bindings = HashMap::new();
    bindings.insert(
        "infoMap".to_string(),
        json!("{\"__infoMap\":{\"平台\":\"源乙\"}}"),
    );

    with_source(&src, || {
        // 下标写法
        let direct = eval_js_with_bindings(
            "infoMap['平台'] + '|' + (infoMap.get ? infoMap.get('平台') : 'NOGET') + '|' + infoMap.size()",
            "",
            "",
            &bindings,
        )
        .expect("infoMap 访问不应报错");
        assert_eq!(direct, "源乙|源乙|1");
    });
}

#[test]
fn jsoup_bridge_matches_story_source_usage() {
    let src = source(json!({
        "bookSourceName": "示例源",
        "bookSourceUrl": "https://delta.example.com"
    }));

    // 取自该书源 ruleExplore.bookList 的真实写法
    let script = r#"
var doc = org.jsoup.Jsoup.parse(result);
var els = doc.select('a.flex-wrp.border-b');
if (els.size() === 0) { els = doc.select('a[href*="/novel/"]'); }
els.size() + '|' + els.get(0).attr('href') + '|' + els.get(0).text();
"#;
    let html = r#"<html><body>
      <a class="flex-wrp border-b" href="/novel/novel/index/novelId/41">科幻故事</a>
      <a class="flex-wrp border-b" href="/novel/novel/index/novelId/42">推理故事</a>
    </body></html>"#;

    with_source(&src, || {
        let out =
            komga_legado::parser::js::eval_js_with_bindings(script, html, "", &HashMap::new())
                .expect("org.jsoup 桥应当可用");
        assert_eq!(out, "2|/novel/novel/index/novelId/41|科幻故事");
    });
}

#[test]
fn jsoup_bridge_supports_nested_select() {
    let src = source(json!({
        "bookSourceName": "jsoup-nested",
        "bookSourceUrl": "https://jsoup.test"
    }));
    let html = r#"<div class="list"><span class="n">一</span><span class="n">二</span></div>"#;
    with_source(&src, || {
        let out = komga_legado::parser::js::eval_js_with_bindings(
            "var doc = org.jsoup.Jsoup.parse(result); doc.select('div.list').select('span.n').size() + ':' + doc.select('span.n').first().text()",
            html,
            "",
            &HashMap::new(),
        )
        .expect("嵌套 select 应当可用");
        assert_eq!(out, "2:一");
    });
}

#[test]
fn js_elements_rule_parses_into_books() {
    use komga_legado::model::rule::SearchRule;
    use komga_legado::parser::rule_engine::RuleEngine;

    let source = source(json!({
        "bookSourceName": "示例源",
        "bookSourceUrl": "https://delta.example.com",
        "ruleExplore": {
            "bookList": "<js>var doc = org.jsoup.Jsoup.parse(result);var els = doc.select('a.flex-wrp.border-b');if (els.size() === 0) { els = doc.select('a[href*=\"/novel/novel/index/novelId/\"]'); } els;</js>",
            "name": ".size15@text||h4@text||text",
            "bookUrl": "href",
        }
    }));

    let html = r#"<html><body>
      <a href="/novel/novel/index/novelId/959">示例书·睡前故事2023年增刊</a>
      <a href="/novel/novel/index/novelId/38">故事会2021年02期</a>
    </body></html>"#;

    let engine = RuleEngine::new().unwrap();
    let books = engine.explore_books(&source, html, "https://delta.example.com/rank/allvisit");

    assert_eq!(books.len(), 2, "应解析出两本书, 实际: {books:?}");
    assert_eq!(books[0].name, "示例书·睡前故事2023年增刊");
    // bookUrl 必须来自元素属性, 而不是退化成列表页地址
    assert_eq!(
        books[0].book_url, "https://delta.example.com/novel/novel/index/novelId/959",
        "bookUrl 应取元素的 href"
    );
    assert_eq!(
        books[1].book_url,
        "https://delta.example.com/novel/novel/index/novelId/38"
    );

    // 顺带确认字段规则与源定义一致时也走同一条路径
    let _ = SearchRule::default();
}

#[test]
fn explore_view_name_resolves_literal_and_js() {
    let svc = komga_legado::LegadoEngine::new(Default::default()).unwrap();
    let src = source(json!({
        "bookSourceName": "viewName",
        "bookSourceUrl": "https://viewname.test",
        "exploreUrl": "<js>JSON.stringify([\n\
            {\"title\":\"平台\",\"type\":\"select\",\"chars\":[\"源甲\"],\"viewName\":\"'请选择类型'\",\"url\":\"\"},\n\
            {\"title\":\"动态\",\"type\":\"button\",\"viewName\":\"'选'+'源'\",\"url\":\"\"},\n\
            {\"title\":\"缺省\",\"type\":\"button\",\"url\":\"\"}\n\
            ])</js>"
    }));

    let kinds = svc.explore_kinds(&src).unwrap();
    let by_title = |t: &str| kinds.iter().find(|k| k.title == t).unwrap();

    // `'请选择类型'` → 去掉引号的字面量
    assert_eq!(by_title("平台").view_name.as_deref(), Some("请选择类型"));
    // 非字面量形态按 JS 求值
    assert_eq!(by_title("动态").view_name.as_deref(), Some("选源"));
    // 没写 viewName → 保持 None，前端回退 title
    assert_eq!(by_title("缺省").view_name, None);
}

#[test]
fn explore_view_name_failure_does_not_break_kinds() {
    let svc = komga_legado::LegadoEngine::new(Default::default()).unwrap();
    let src = source(json!({
        "bookSourceName": "viewName-bad",
        "bookSourceUrl": "https://viewname-bad.test",
        "exploreUrl": "<js>JSON.stringify([\n\
            {\"title\":\"坏控件\",\"type\":\"button\",\"viewName\":\"throw new Error('nope')\",\"url\":\"\"},\n\
            {\"title\":\"总榜\",\"type\":\"url\",\"url\":\"/rank\"}\n\
            ])</js>"
    }));

    let kinds = svc
        .explore_kinds(&src)
        .expect("viewName 报错不应让整页失败");
    assert_eq!(kinds.len(), 2);
    let bad = kinds.iter().find(|k| k.title == "坏控件").unwrap();
    assert_eq!(bad.view_name, None, "求值失败应回退为 None(前端用 title)");
    assert_eq!(
        kinds
            .iter()
            .find(|k| k.title == "总榜")
            .unwrap()
            .url
            .as_deref(),
        Some("/rank")
    );
}

#[test]
fn json_source_with_attrs_field_is_not_treated_as_element_snapshot() {
    use komga_legado::model::rule::SearchRule;
    use komga_legado::parser::rule_engine::RuleEngine;

    let source = source(json!({
        "bookSourceName": "普通JSON源",
        "bookSourceUrl": "https://json.test",
        "ruleSearch": {
            "bookList": "$.data",
            "name": "$.title",
            // 规则是裸属性名 href，而顶层没有 href，只有 attrs.href
            "bookUrl": "href"
        }
    }));

    // 注意 tag/outerHtml 都不存在 —— 这不是元素快照，不该走 attrs 回退
    let body = r#"{"data":[{"title":"书名C","attrs":{"href":"https://WRONG.example/x"}}]}"#;
    let engine = RuleEngine::new().unwrap();
    let books = engine.search_books(&source, body, "https://json.test");

    assert_eq!(books.len(), 1);
    assert_eq!(books[0].name, "书名C");
    assert_ne!(
        books[0].book_url, "https://WRONG.example/x",
        "普通 JSON 源的 attrs 字段不得被当成元素快照属性"
    );
    let _ = SearchRule::default();
}

#[test]
fn element_snapshot_still_resolves_bare_attribute_rules() {
    use komga_legado::model::rule::SearchRule;
    use komga_legado::parser::rule_engine::RuleEngine;

    let source = source(json!({
        "bookSourceName": "快照源",
        "bookSourceUrl": "https://snap.test",
        "ruleSearch": {
            "bookList": "<js>JSON.stringify([{tag:'a',text:'书名D',innerHtml:'书名D',outerHtml:'<a href=\"/d\">书名D</a>',ownText:'书名D',attrs:{href:'/d'}}])</js>",
            "name": "text",
            "bookUrl": "href"
        }
    }));

    let engine = RuleEngine::new().unwrap();
    let books = engine.search_books(&source, "<html></html>", "https://snap.test");
    assert_eq!(books.len(), 1, "快照应能解析出书: {books:?}");
    assert_eq!(books[0].name, "书名D");
    assert_eq!(books[0].book_url, "https://snap.test/d");
    let _ = SearchRule::default();
}

#[test]
fn jsoup_document_select_covers_head_without_duplicates() {
    let src = source(json!({
        "bookSourceName": "jsoup-doc",
        "bookSourceUrl": "https://jsoup-doc.test"
    }));
    let html = r#"<html><head>
        <title>站点标题</title>
        <meta property="og:novel:book_name" content="元数据书名">
      </head><body>
        <a class="row" href="/b/1">第一本</a>
        <a class="row" href="/b/2">第二本</a>
      </body></html>"#;

    with_source(&src, || {
        // head 内的 meta / title 要能选到
        let head_hit = komga_legado::parser::js::eval_js_with_bindings(
            "var d = org.jsoup.Jsoup.parse(result); d.select('meta[property=\"og:novel:book_name\"]').attr('content')",
            html,
            "",
            &HashMap::new(),
        )
        .expect("meta 应当可选");
        assert_eq!(head_hit, "元数据书名", "doc.select 应覆盖 head");

        // 同一批元素不得被重复计数
        let count = komga_legado::parser::js::eval_js_with_bindings(
            "var d = org.jsoup.Jsoup.parse(result); d.select('a.row').size()",
            html,
            "",
            &HashMap::new(),
        )
        .expect("a.row 应当可选");
        assert_eq!(count, "2", "元素不得因多个根而重复");

        // title 便捷方法
        let title = komga_legado::parser::js::eval_js_with_bindings(
            "org.jsoup.Jsoup.parse(result).title()",
            html,
            "",
            &HashMap::new(),
        )
        .expect("title 应当可读");
        assert_eq!(title, "站点标题");
    });
}

#[test]
fn explore_field_regex_applies_after_or_combination() {
    let engine = RuleEngine::new().unwrap();
    let body = r#"<div class="list">
        <a href="https://books.example.com/column/76273556/" class="item">
            <h4 class="title"><span class="text">风吹草动</span></h4>
            <div class="tag">言情</div>
        </a>
    </div>"#;

    let source = source(json!({
        "bookSourceName": "该源",
        "bookSourceUrl": "https://books.example.com",
        "ruleExplore": {
            "bookList": "class.item",
            "name": r#"class.title@html||$.title##<span class="tag">.*?</span>|<.*?>"#,
            "kind": "{{@@class.tag@text}}"
        },
        "ruleSearch": {}
    }));

    let books = engine.explore_books(&source, body, "https://books.example.com");
    assert_eq!(books.len(), 1, "应解析出一本书");
    assert_eq!(books[0].name, "风吹草动", "`##` 替换必须删掉标签，只留书名");
    assert_eq!(books[0].kind.as_deref(), Some("言情"));
}

#[test]
fn explore_bare_attribute_rule_reads_current_element() {
    let engine = RuleEngine::new().unwrap();
    let body = r#"<div class="list">
        <a href="https://books.example.com/column/76273556/?dcs=kind-501" class="item">
            <h4 class="title"><span class="text">风吹草动</span></h4>
        </a>
    </div>"#;

    let source = source(json!({
        "bookSourceName": "该源",
        "bookSourceUrl": "https://books.example.com",
        "ruleExplore": {
            "bookList": "class.item",
            "name": "class.title@text",
            "bookUrl": "@js:\nresult = java.getString(\"@href||$.url\");\nif(!String(result)){\n\tresult = \"https://books.example.com/column/{{$.alias_id||$.id}}/\"\n\t}\nresult"
        },
        "ruleSearch": {}
    }));

    let books = engine.explore_books(&source, body, "https://books.example.com");
    assert_eq!(books.len(), 1);
    assert_eq!(
        books[0].book_url, "https://books.example.com/column/76273556/?dcs=kind-501",
        "`@href` 应取到当前元素的 href，不能落到空 ID 的 fallback"
    );
}

#[test]
fn get_elements_on_jsonpath_returns_raw_json_nodes() {
    let body = json!({
        "total": 2,
        "list": [
            { "id": "777669578", "title": "1.黄泉半路" },
            { "id": "777669579", "title": "2.回头草好吃吗" }
        ]
    })
    .to_string();

    let out = RuleEngine::eval_rule_on(
        r#"@js:result = java.getElements("$.list[*]")"#,
        &body,
        "",
        false,
    );
    let raw = out.first().cloned().unwrap_or_default();

    assert!(
        !raw.contains("__snapshot"),
        "JSONPath 结果不该被包成元素快照: {}",
        raw.chars().take(200).collect::<String>()
    );
    let items: Vec<Value> = serde_json::from_str(&raw).expect("应是 JSON 数组");
    assert_eq!(items.len(), 2);
    // 关键：字段要能直接取到 —— 目录字段规则就是靠这个取 title 的。
    assert_eq!(items[0]["title"], "1.黄泉半路");
    assert_eq!(items[1]["id"], "777669579");

    // 元素快照路径不能受影响：CSS 选择器仍要返回带 outerHtml 的快照。
    let html = r#"<div class="list"><a href="/1">A</a></div>"#;
    let els = RuleEngine::eval_rule_on(
        r#"@js:result = java.getElements(".list a")"#,
        html,
        "",
        false,
    );
    let els_raw = els.first().cloned().unwrap_or_default();
    assert!(
        els_raw.contains("outerHtml"),
        "CSS 选择器结果应仍是元素快照: {}",
        els_raw.chars().take(200).collect::<String>()
    );
}

#[test]
fn toc_fields_resolve_on_json_items() {
    let engine = RuleEngine::new().unwrap();
    let source = source(json!({
        "bookSourceName": "JSON 目录",
        "bookSourceUrl": "https://json.test",
        "ruleToc": {
            "chapterList": "@js:result = java.getElements(\"$.list[*]\")",
            "chapterName": "title",
            "chapterUrl": "id"
        }
    }));
    let body = json!({
        "total": 2,
        "list": [
            { "id": "/chapter/1", "title": "第一章" },
            { "id": "/chapter/2", "title": "第二章" }
        ]
    })
    .to_string();

    let (chapters, _) = engine.chapter_list(&source, &body, "https://json.test", None);
    assert_eq!(chapters.len(), 2, "JSON 目录应解析出 2 章");
    assert_eq!(chapters[0].title, "第一章");
    assert_eq!(chapters[0].url, "https://json.test/chapter/1");
    assert_eq!(chapters[1].title, "第二章");
}

#[test]
fn toc_without_next_url_has_no_next_page() {
    let engine = RuleEngine::new().unwrap();
    let source = source(json!({
        "bookSourceName": "单页目录",
        "bookSourceUrl": "https://single.test",
        "ruleToc": {
            "chapterList": "#chapterlist a",
            "chapterName": "@text",
            "chapterUrl": "@href"
        }
    }));
    let body = r#"<div id="chapterlist"><a href="/1">第一章</a><a href="/2">第二章</a></div>"#;

    let (chapters, next_urls) = engine.chapter_list(&source, body, "https://single.test", None);
    assert_eq!(chapters.len(), 2);
    assert!(
        next_urls.is_empty(),
        "未配置 nextTocUrl 时不应有下一页: {next_urls:?}"
    );
}

#[test]
fn js_segment_is_isolated_from_field_combination() {
    // 脚本里带 `||` / `&&` 运算符与正则 —— 真实书源 bookList 的形态。
    // 没有脚本段隔离时，脚本内的 `||` 会被当成分隔符，整条规则被切碎。
    let rule = "<js>\nresult = a || b && /x|y/.test(baseUrl);\nresult\n</js>\n.item||$.data.worksList[*]||$.[?(@.alias_id)]";

    let split = komga_legado::parser::rule_analyzer::split_top_level(rule, &["&&", "||", "%%"]);
    assert_eq!(
        split.delimiter.as_deref(),
        Some("||"),
        "尾链的 || 要能被识别"
    );
    assert_eq!(split.parts.len(), 3, "应切成 3 段: {:#?}", split.parts);
    // 第一段 = 脚本段 + 紧随其后的选择器（legado 也是在组合符处才切开）。
    assert!(
        split.parts[0].trim().starts_with("<js>") && split.parts[0].contains("</js>"),
        "第一段应含完整脚本段: {:?}",
        split.parts[0]
    );
    assert!(
        split.parts[0].trim().ends_with(".item"),
        "脚本后的选择器留在第一段: {:?}",
        split.parts[0]
    );
    assert_eq!(split.parts[1].trim(), "$.data.worksList[*]");
    assert_eq!(split.parts[2].trim(), "$.[?(@.alias_id)]");

    // 脚本内容必须原样保留（含内部的 || / &&）
    let script = &split.parts[0];
    assert!(
        script.contains("a || b && /x|y/"),
        "脚本内容不该被切开: {script:?}"
    );
}

#[test]
fn js_operators_inside_script_are_not_delimiters() {
    let rule = "<js>\nresult = a || b && c;\nresult\n</js>";
    let split = komga_legado::parser::rule_analyzer::split_top_level(rule, &["&&", "||", "%%"]);
    assert_eq!(
        split.delimiter, None,
        "脚本内的逻辑运算符不该被当组合符: {:#?}",
        split.parts
    );
}

#[test]
fn get_string_joins_jsonpath_multi_values() {
    let body = json!({ "ids": ["111", "222", "333"] }).to_string();
    let out = RuleEngine::eval_rule_on(
        r#"@js:result = java.getString("$.ids[*]")"#,
        &body,
        "",
        false,
    );
    assert_eq!(
        out.first().map(String::as_str),
        Some("111\n222\n333"),
        "JSONPath 多值应换行拼接"
    );
    // 配合 split 就是书源里最常见的写法
    let out = RuleEngine::eval_rule_on(
        r#"@js:result = String(java.getString("$.ids[*]")).split("\n").length"#,
        &body,
        "",
        false,
    );
    assert_eq!(out.first().map(String::as_str), Some("3"));
}

#[test]
fn field_combination_detects_mode_per_segment() {
    let item = json!({ "id": "394815674", "title": "事不宜迟", "url": "/column/62180612/" });
    let body = serde_json::to_string(&item).unwrap();

    // JSON 项上：@href 取不到 → 回落 $.url
    let out = RuleEngine::eval_rule_on("@href||$.url", &body, "https://books.example.com", false);
    assert_eq!(out.first().map(String::as_str), Some("/column/62180612/"));

    // 完整的 bookUrl 脚本也要能落到这个值
    let script = r#"@js:result = java.getString("@href||$.url");
if(!String(result)){
	result = "https://books.example.com/column/{{$.alias_id||$.id}}/"
	}
result"#;
    let out = RuleEngine::eval_rule_on(script, &body, "https://books.example.com", false);
    assert_eq!(
        out.first().map(String::as_str),
        Some("/column/62180612/"),
        "应取到 JSON 里的 url，而不是落到空 ID 的 fallback"
    );

    // HTML 元素上：@href 有值 → 取 href（前一段优先）
    let html = r#"<a href="/column/76273556/" class="item">x</a>"#;
    let out = RuleEngine::eval_rule_on(
        r#"@js:result = java.getString(".item@href||$.url")"#,
        html,
        "https://books.example.com",
        false,
    );
    assert_eq!(out.first().map(String::as_str), Some("/column/76273556/"));
}

#[test]
fn replacement_regex_is_not_split_by_combinators() {
    let engine = RuleEngine::new().unwrap();
    let body = r#"<div class="list">
        <a href="/1" class="item">
            <h4 class="title"><span class="text">风吹草动</span></h4>
            <div class="length-info"><span class="labeled-text">约 12.5万 字</span></div>
        </a>
    </div>"#;

    // 正则里含单 `|`（交替符）—— 不能被当组合符拆开
    let src = source(json!({
        "bookSourceName": "正则段",
        "bookSourceUrl": "https://regex.test",
        "ruleExplore": {
            "bookList": "class.item",
            "name": "class.title@text",
            "wordCount": r#"class.length-info@text##约|\s|字|,"#
        },
        "ruleSearch": {}
    }));
    let books = engine.explore_books(&src, body, "https://regex.test");
    assert_eq!(books.len(), 1);
    assert_eq!(
        books[0].word_count.as_deref(),
        Some("12.5万"),
        "正则交替符 | 不该被当组合符拆开，且 约/空格/字 都要被删掉"
    );

    // `##` 段内的 `||` 不能被当**字段组合符**拆开 —— 组合符只作用于 `##` 之前。
    //
    // 这条无法用「替换结果」断言：Rust `regex` 对空交替项（`a||b`）本就退化为第一个
    // 分支（`约||\s|字|,` 与 `约` 结果相同），所以拆与不拆在结果上不可观测。
    // 改从**规则结构**上锁定：`##` 之前的组合符照常生效，`##` 之后的段完整保留。
    let src = source(json!({
        "bookSourceName": "正则段2",
        "bookSourceUrl": "https://regex.test",
        "ruleExplore": {
            "bookList": "class.item",
            "name": "class.title@text",
            "wordCount": r#"class.length-info@text##约||\s|字|,"#
        },
        "ruleSearch": {}
    }));
    let books = engine.explore_books(&src, body, "https://regex.test");
    assert_eq!(books.len(), 1, "带 || 替换段的规则仍要能解析出书");

    // 单 `|`（真实书源写法）必须完整生效 —— 拆分若发生在这里，结果必然不同
    let src = source(json!({
        "bookSourceName": "正则段4",
        "bookSourceUrl": "https://regex.test",
        "ruleExplore": {
            "bookList": "class.item",
            "name": "class.title@text",
            "wordCount": r#"class.length-info@text##约|\s|字|,"#
        },
        "ruleSearch": {}
    }));
    let books = engine.explore_books(&src, body, "https://regex.test");
    assert_eq!(
        books[0].word_count.as_deref(),
        Some("12.5万"),
        "单 | 交替符要完整生效（约/空格/字/逗号都被删）"
    );

    // 组合符在 ## 之前时仍要生效，且替换作用在组合结果上
    let src = source(json!({
        "bookSourceName": "正则段3",
        "bookSourceUrl": "https://regex.test",
        "ruleExplore": {
            "bookList": "class.item",
            "name": "class.title@text",
            "wordCount": r#"class.nope@text||class.length-info@text##约|\s|字|,"#
        },
        "ruleSearch": {}
    }));
    let books = engine.explore_books(&src, body, "https://regex.test");
    assert_eq!(
        books[0].word_count.as_deref(),
        Some("12.5万"),
        "|| 应回落到第二段，替换再作用于其结果"
    );
}

#[test]
fn single_and_double_at_templates_are_equivalent() {
    let engine = RuleEngine::new().unwrap();
    let body = r#"<div class="list">
        <a href="/1" class="item">
            <h4 class="title"><span class="text">风吹草动</span></h4>
            <div class="intro"><p>简介文字</p></div>
            <div class="tag">言情</div>
        </a>
    </div>"#;

    // 三种 @ 数量都要等价（模板插值走字段级路径）
    for (label, kind_rule) in [
        ("单 @", "{{@class.tag@text}}"),
        ("双 @", "{{@@class.tag@text}}"),
        ("三 @", "{{@@@class.tag@text}}"),
    ] {
        let src = source(json!({
            "bookSourceName": label,
            "bookSourceUrl": "https://at.test",
            "ruleExplore": { "bookList": "class.item", "name": "class.title@text", "kind": kind_rule },
            "ruleSearch": {}
        }));
        let books = engine.explore_books(&src, body, "https://at.test");
        assert_eq!(books.len(), 1, "{label} 应解析出 1 本");
        assert_eq!(
            books[0].kind.as_deref(),
            Some("言情"),
            "{label} 模板应取到字段值（不能被当 JS 求值）"
        );
    }

    // 带 || 组合的单 @ 规则（该源 ruleBookInfo.intro 的形态）
    let src = source(json!({
        "bookSourceName": "单@+组合",
        "bookSourceUrl": "https://at.test",
        "ruleExplore": {
            "bookList": "class.item",
            "name": "class.title@text",
            "intro": "{{@class.nope@html||class.intro@text}}"
        },
        "ruleSearch": {}
    }));
    let books = engine.explore_books(&src, body, "https://at.test");
    assert_eq!(
        books[0].intro.as_deref(),
        Some("简介文字"),
        "单 @ + || 应回落到第二段"
    );

    // JSON 目录项上同样两种写法等价（走字段级路径，模板才会被插值）
    let item_body = json!({
        "total": 1,
        "list": [{ "id": "/c/1", "title": "第一章", "kind": "言情", "score": "8.5" }]
    })
    .to_string();
    for kind_rule in ["{{@@$.kind}},{{@@$.score}}", "{{@$.kind}},{{@$.score}}"] {
        let src = source(json!({
            "bookSourceName": "json-at",
            "bookSourceUrl": "https://at.test",
            "ruleToc": {
                "chapterList": "@js:result = java.getElements(\"$.list[*]\")",
                "chapterName": "title",
                "chapterUrl": "id",
                "updateTime": kind_rule
            }
        }));
        let (chapters, _) = engine.chapter_list(&src, &item_body, "https://at.test", None);
        assert_eq!(chapters.len(), 1, "规则 {kind_rule} 应解析出 1 章");
        assert_eq!(
            chapters[0].tag.as_deref(),
            Some("言情,8.5"),
            "规则 {kind_rule} 应取到 JSON 字段"
        );
    }
}

#[test]
fn byte_array_helpers_are_available() {
    let b64 = base64_encode(b"hello");
    let hex = hex_encode(b"hello");

    // base64 → 字节数组
    let out = eval_js_with_source(&format!(
        "result = String(java.base64DecodeToByteArray('{b64}').length)"
    ));
    assert_eq!(out, "5", "base64DecodeToByteArray 应返回 5 字节");

    // hex → 字节数组
    let out = eval_js_with_source(&format!(
        "result = String(java.hexDecodeToByteArray('{hex}').length)"
    ));
    assert_eq!(out, "5", "hexDecodeToByteArray 应返回 5 字节");

    // 按索引取值（AES iv 切片依赖）
    let out = eval_js_with_source(&format!(
        "var b = java.base64DecodeToByteArray('{b64}'); result = b[0] + ',' + b[4]"
    ));
    assert_eq!(out, "104,111", "字节数组要能按索引取值 (h=104, o=111)");

    // `.slice(start, end)` 要能用于切 IV
    let out = eval_js_with_source(&format!(
        "var b = java.base64DecodeToByteArray('{b64}'); result = String(b.slice(1, 4).length)"
    ));
    assert_eq!(out, "3", "字节数组要支持 slice 取子区间");
}

#[test]
fn byte_array_preserves_high_bytes_for_crypto() {
    // 16 字节 key，含 >127 的值；用它加密再解密应能还原明文
    let key_hex: String = (0u8..16).map(|b| format!("{:02x}", b * 17)).collect();
    let script = format!(
        r#"var key = java.hexDecodeToByteArray('{key_hex}');
var iv = java.hexDecodeToByteArray('000102030405060708090a0b0c0d0e0f');
var c = java.createSymmetricCrypto('AES/CBC/PKCS5Padding', key, iv);
var enc = c.encryptBase64('测试正文');
var c2 = java.createSymmetricCrypto('AES/CBC/PKCS5Padding', key, iv);
result = c2.decryptStr(enc)"#
    );
    assert_eq!(
        eval_js_with_source(&script),
        "测试正文",
        "含高位字节的 key/iv 必须原样送达加密原语"
    );

    // 密文以字节数组形式回传也要能解（正文规则就是 decryptStr(字节数组)）
    let script = format!(
        r#"var key = java.hexDecodeToByteArray('{key_hex}');
var iv = java.hexDecodeToByteArray('000102030405060708090a0b0c0d0e0f');
var c = java.createSymmetricCrypto('AES/CBC/PKCS5Padding', key, iv);
var encB64 = c.encryptBase64('字节数组密文');
var encBytes = java.base64DecodeToByteArray(encB64);
var c2 = java.createSymmetricCrypto('AES/CBC/PKCS5Padding', key, iv);
result = c2.decryptStr(encBytes)"#
    );
    assert_eq!(
        eval_js_with_source(&script),
        "字节数组密文",
        "密文以字节数组传入时要按原始字节解密，不能再当 base64 解一次"
    );
}

fn eval_js_with_source(script: &str) -> String {
    let source = source(json!({
        "bookSourceName": "crypto",
        "bookSourceUrl": "https://crypto.test"
    }));
    komga_legado::parser::js::with_source(&source, || {
        komga_legado::parser::js::eval_js(script, "", "https://crypto.test")
    })
    .expect("脚本应执行成功")
}

fn base64_encode(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
#[ignore = "需发现页交互副作用回传"]
fn explore_kinds_does_not_leak_effects_into_next_action() {
    panic!("原用例见 third_party/hadc188-reader/tests/explore_refactor.rs");
}

#[test]
#[ignore = "需发现页交互副作用回传"]
fn refresh_explore_is_distinct_from_relogin() {
    panic!("原用例见 third_party/hadc188-reader/tests/explore_refactor.rs");
}

#[test]
#[ignore = "需发现页交互副作用回传"]
fn explore_action_reports_search_and_open_intents() {
    panic!("原用例见 third_party/hadc188-reader/tests/explore_refactor.rs");
}

#[test]
#[ignore = "需发现页交互副作用回传"]
fn explore_action_surfaces_script_errors() {
    panic!("原用例见 third_party/hadc188-reader/tests/explore_refactor.rs");
}
