use komga_legado::txt::{default_txt_rules, read_txt_chapter, split_txt};

struct Chapter {
    title: String,
    content: String,
    url: String,
    is_volume: bool,
}

fn parse_txt_chapters(book_url: &str, text: &str) -> Vec<Chapter> {
    let split = split_txt(text.as_bytes(), &default_txt_rules()).unwrap();
    split
        .chapters
        .iter()
        .map(|chapter| Chapter {
            title: chapter.title.clone(),
            content: read_txt_chapter(text.as_bytes(), &split.encoding, chapter).unwrap(),
            url: format!("{book_url}#{}", chapter.index),
            is_volume: chapter.is_volume,
        })
        .collect()
}

#[test]
fn txt_parser_splits_common_chapter_headings() {
    let text = "序言\n这里是序言。\n第1章 初见\n第一章正文。\n第二章 重逢\n第二章正文。\n";

    let chapters = parse_txt_chapters("local-txt:abc123", text);

    assert_eq!(chapters.len(), 3);
    assert_eq!(chapters[0].title, "序章");
    assert_eq!(chapters[0].url, "local-txt:abc123#0");
    assert_eq!(chapters[0].content.trim(), "序言\n这里是序言。");
    assert_eq!(chapters[1].title, "第1章 初见");
    assert_eq!(chapters[1].content.trim(), "第一章正文。");
    assert_eq!(chapters[2].title, "第二章 重逢");
    assert_eq!(chapters[2].content.trim(), "第二章正文。");
}

#[test]
fn txt_parser_splits_no_space_chapter_headings() {
    let text = "第一章初见\n第一章正文。\n第2章重逢\n第二章正文。\n";

    let chapters = parse_txt_chapters("local-txt:nospace", text);

    assert_eq!(chapters.len(), 2);
    assert_eq!(chapters[0].title, "第一章初见");
    assert_eq!(chapters[0].content.trim(), "第一章正文。");
    assert_eq!(chapters[1].title, "第2章重逢");
    assert_eq!(chapters[1].content.trim(), "第二章正文。");
}

#[test]
fn txt_parser_falls_back_to_single_body_chapter() {
    let text = "没有章节标题\n只有正文\n";

    let chapters = parse_txt_chapters("local-txt:book", text);

    assert_eq!(chapters.len(), 1);
    assert_eq!(chapters[0].title, "正文");
    assert_eq!(chapters[0].url, "local-txt:book#0");
    assert_eq!(chapters[0].content, text.trim_end_matches('\n'));
}

#[test]
fn txt_parser_allows_empty_chapters_between_adjacent_headings() {
    let text = "第1章 空章\n第二章 正文\n第二章内容。\n";

    let chapters = parse_txt_chapters("local-txt:empty", text);

    assert_eq!(chapters.len(), 2);
    assert_eq!(chapters[0].title, "第1章 空章");
    assert_eq!(chapters[0].content, "");
    assert_eq!(chapters[1].title, "第二章 正文");
    assert_eq!(chapters[1].content.trim(), "第二章内容。");
}

#[test]
fn txt_parser_marks_volume_headings_as_volume_chapters() {
    let text = "序章正文。\n\n第一卷\n\n第一章 初见\n第一章正文。\n\n第二章 重逢\n第二章正文。\n";
    let chapters = parse_txt_chapters("local-txt:volume", text);

    assert_eq!(chapters.len(), 4);
    assert_eq!(chapters[0].title, "序章");
    assert!(!chapters[0].is_volume);

    assert_eq!(chapters[1].title, "第一卷");
    assert!(chapters[1].is_volume, "卷标题必须标 isVolume");
    assert_eq!(chapters[1].content, "", "卷标题章正文为空");

    assert_eq!(chapters[2].title, "第一章 初见");
    assert!(!chapters[2].is_volume, "普通章节不能被误标成卷");
}

#[test]
fn txt_parser_marks_volume_with_subtitle() {
    let text = "第一卷 风起云涌\n\n第一章 初见\n正文。\n";
    let chapters = parse_txt_chapters("local-txt:volume-sub", text);

    assert_eq!(chapters.len(), 2);
    assert_eq!(chapters[0].title, "第一卷 风起云涌");
    assert!(chapters[0].is_volume);
}

#[test]
fn txt_parser_marks_other_volume_units() {
    for title in ["第二部", "第三篇", "第四集", "卷五"] {
        let text = format!("{title}\n\n第一章 正文\n内容。\n");
        let chapters = parse_txt_chapters("local-txt:unit", &text);
        assert!(chapters[0].is_volume, "{title} 应识别为卷级标题");
    }
}

#[test]
fn txt_parser_does_not_mark_empty_chapter_as_volume() {
    let text = "第一章 空章\n第二章 正文\n第二章内容。\n";
    let chapters = parse_txt_chapters("local-txt:empty-not-volume", text);

    assert_eq!(chapters.len(), 2);
    assert!(!chapters[0].is_volume, "章级空章节不是卷标签");
    assert_eq!(chapters[0].content, "");
}

#[test]
fn txt_parser_volume_with_intro_is_not_empty() {
    let text = "第一卷 风起\n本卷引子。\n\n第一章 初见\n正文。\n";
    let chapters = parse_txt_chapters("local-txt:volume-intro", text);

    assert_eq!(chapters[0].title, "第一卷 风起");
    assert!(!chapters[0].is_volume, "有正文时不该被当成空白卷页");
    assert_eq!(chapters[0].content.trim(), "本卷引子。");
}

#[test]
fn txt_parser_recognises_bracketed_headings() {
    let text = "序章正文。\n\n【第一卷】\n\n第一章 初见\n第一章正文。\n";
    let chapters = parse_txt_chapters("local-txt:bracket", text);

    assert_eq!(chapters.len(), 3, "【第一卷】必须单独成章，不能被吞进序章");
    assert_eq!(chapters[0].title, "序章");
    assert_eq!(chapters[0].content.trim(), "序章正文。");
    assert_eq!(chapters[1].title, "【第一卷】");
    assert!(chapters[1].is_volume, "括号包裹的卷名同样是卷");
    assert_eq!(chapters[1].content, "");
    assert_eq!(chapters[2].title, "第一章 初见");
}

#[test]
fn txt_parser_recognises_bracketed_normal_chapters() {
    let text = "（第一章 开始）\n正文一。\n（第二章 继续）\n正文二。\n";
    let chapters = parse_txt_chapters("local-txt:bracket-ch", text);

    assert_eq!(chapters.len(), 2);
    assert_eq!(chapters[0].title, "（第一章 开始）");
    assert!(!chapters[0].is_volume);
    assert_eq!(chapters[0].content.trim(), "正文一。");
}

#[test]
fn txt_parser_ignores_bracketed_prose() {
    let text = "第一章 开始\n他看了一眼【此处删除】然后继续。\n第二章 结束\n正文二。\n";
    let chapters = parse_txt_chapters("local-txt:bracket-prose", text);

    assert_eq!(chapters.len(), 2, "正文中的【此处删除】不是标题");
    assert!(chapters[0].content.contains("【此处删除】"));
}

#[test]
#[ignore = "需旧 TXT 书架存储或本地 URL 约定"]
fn txt_chapter_urls_are_stable_by_book_url_and_index() {
    panic!("原用例见 third_party/hadc188-reader/tests/local_txt_book.rs");
}

#[test]
#[ignore = "需旧 TXT 书架存储或本地 URL 约定"]
fn txt_import_saves_book_index_and_content_for_server_bookshelf() {
    panic!("原用例见 third_party/hadc188-reader/tests/local_txt_book.rs");
}

#[test]
#[ignore = "需旧 TXT 书架存储或本地 URL 约定"]
fn txt_import_rejects_non_txt_files() {
    panic!("原用例见 third_party/hadc188-reader/tests/local_txt_book.rs");
}

#[test]
#[ignore = "需旧 TXT 书架存储或本地 URL 约定"]
fn txt_service_rejects_non_hash_local_txt_urls() {
    panic!("原用例见 third_party/hadc188-reader/tests/local_txt_book.rs");
}

#[test]
#[ignore = "需旧 TXT 书架存储或本地 URL 约定"]
fn txt_delete_removes_imported_book_files() {
    panic!("原用例见 third_party/hadc188-reader/tests/local_txt_book.rs");
}

#[test]
#[ignore = "需旧 TXT 书架存储或本地 URL 约定"]
fn txt_reimport_reuses_url_and_still_reads_the_new_file() {
    panic!("原用例见 third_party/hadc188-reader/tests/local_txt_book.rs");
}

#[test]
#[ignore = "需旧 TXT 书架存储或本地 URL 约定"]
fn txt_content_reads_only_the_chapter_byte_range() {
    panic!("原用例见 third_party/hadc188-reader/tests/local_txt_book.rs");
}

#[test]
#[ignore = "需旧 TXT 书架存储或本地 URL 约定"]
fn saving_same_named_local_txt_books_keeps_distinct_book_urls() {
    panic!("原用例见 third_party/hadc188-reader/tests/local_txt_book.rs");
}

#[test]
#[ignore = "需旧 TXT 书架存储或本地 URL 约定"]
fn legacy_index_without_is_volume_is_upgraded_on_read() {
    panic!("原用例见 third_party/hadc188-reader/tests/local_txt_book.rs");
}
