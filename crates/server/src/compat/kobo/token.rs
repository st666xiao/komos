use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "KOMGA.";

#[derive(Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Token {
    pub version: i32,
    pub raw_kobo_sync_token: String,
    pub ongoing_sync_point_id: Option<String>,
    pub last_successful_sync_point_id: Option<String>,
}

impl Default for Token {
    fn default() -> Self {
        Self {
            version: 1,
            raw_kobo_sync_token: String::new(),
            ongoing_sync_point_id: None,
            last_successful_sync_point_id: None,
        }
    }
}

impl Token {
    pub fn decode(value: &str) -> Self {
        if let Some(encoded) = value.strip_prefix(PREFIX) {
            return decode64(encoded)
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
        }
        let raw_kobo_sync_token = if value.contains('.') {
            value.to_owned()
        } else {
            decode64(value)
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .and_then(|json| {
                    json["data"]["raw_kobo_store_token"]
                        .as_str()
                        .map(str::to_owned)
                })
                .unwrap_or_default()
        };
        Self {
            raw_kobo_sync_token,
            ..Self::default()
        }
    }

    pub fn encode(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("sync token only has serializable fields");
        format!("{PREFIX}{}", STANDARD_NO_PAD.encode(bytes))
    }
}

fn decode64(encoded: &str) -> Option<Vec<u8>> {
    STANDARD_NO_PAD.decode(encoded.trim_end_matches('=')).ok()
}
