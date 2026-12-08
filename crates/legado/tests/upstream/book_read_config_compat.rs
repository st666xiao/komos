use komga_legado::model::book::Book;
use serde_json::json;

#[test]
fn absent_book_read_config_keeps_the_default_unspecified() {
    for value in [
        json!({}),
        json!({"readConfig": null}),
        json!({"readConfig": {}}),
        json!({"readConfig": {"useReplaceRule": null}}),
    ] {
        let book: Book = serde_json::from_value(value).unwrap();
        assert_eq!(
            book.read_config.and_then(|config| config.use_replace_rule),
            None
        );
    }
}

#[test]
fn book_read_config_round_trips_flags_and_other_legado_settings() {
    for enabled in [false, true] {
        let config = json!({"useReplaceRule": enabled, "imageStyle": "fit", "fontSize": 18, "futureSetting": {"enabled": true}});
        let book: Book =
            serde_json::from_value(json!({"name": "配置书", "readConfig": config})).unwrap();
        assert_eq!(
            book.read_config.as_ref().unwrap().use_replace_rule,
            Some(enabled)
        );
        assert_eq!(serde_json::to_value(book).unwrap()["readConfig"], config);
    }
}

#[test]
#[ignore = "需旧书架存储"]
fn source_read_config_reaches_details_shelf_catalog_and_content() {
    panic!("原用例见 third_party/hadc188-reader/tests/book_read_config_compat.rs");
}
