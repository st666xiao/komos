use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct BookListRule {
    #[serde(deserialize_with = "string_rule")]
    pub book_list: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub name: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub author: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub intro: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub kind: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub last_chapter: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub update_time: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub book_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub cover_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub word_count: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct SearchRule {
    #[serde(deserialize_with = "string_rule")]
    pub check_key_word: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub book_list: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub name: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub author: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub intro: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub kind: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub last_chapter: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub update_time: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub book_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub cover_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub word_count: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

pub type ExploreRule = SearchRule;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct BookInfoRule {
    #[serde(deserialize_with = "string_rule")]
    pub init: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub name: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub author: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub intro: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub kind: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub last_chapter: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub update_time: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub cover_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub word_count: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub toc_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub can_re_name: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub download_urls: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct TocRule {
    #[serde(deserialize_with = "string_rule")]
    pub pre_update_js: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub init: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub chapter_list: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub chapter_name: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub chapter_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub format_js: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub is_volume: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub is_vip: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub is_pay: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub update_time: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub next_toc_url: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ContentRule {
    #[serde(deserialize_with = "string_rule")]
    pub content: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub title: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub next_content_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub web_js: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub source_regex: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub replace_regex: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub image_style: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub image_decode: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub pay_action: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ReviewRule {
    #[serde(deserialize_with = "string_rule")]
    pub review_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub avatar_rule: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub content_rule: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub post_time_rule: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub review_quote_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub vote_up_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub vote_down_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub post_review_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub post_quote_url: Option<String>,
    #[serde(deserialize_with = "string_rule")]
    pub delete_url: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

fn string_rule<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    use serde_json::Value;
    let value = Option::<Value>::deserialize(d)?;
    Ok(value.map(|value| match value {
        Value::String(text) => text,
        other => other.to_string(),
    }))
}
