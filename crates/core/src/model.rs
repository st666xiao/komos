use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Role {
    Admin,
    FileDownload,
    PageStreaming,
    KoboSync,
    KoreaderSync,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Admin => "ADMIN",
            Role::FileDownload => "FILE_DOWNLOAD",
            Role::PageStreaming => "PAGE_STREAMING",
            Role::KoboSync => "KOBO_SYNC",
            Role::KoreaderSync => "KOREADER_SYNC",
        }
    }

    pub fn from_db_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "ADMIN" => Some(Role::Admin),
            "FILE_DOWNLOAD" => Some(Role::FileDownload),
            "PAGE_STREAMING" => Some(Role::PageStreaming),
            "KOBO_SYNC" => Some(Role::KoboSync),
            "KOREADER_SYNC" => Some(Role::KoreaderSync),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthUser {
    pub id: String,
    pub email: String,
    pub roles: Vec<Role>,
    pub shared_all_libraries: bool,
    pub shared_library_ids: Vec<String>,
    pub age_restriction: Option<i64>,
    pub age_restriction_allow_only: Option<bool>,
    pub disabled: bool,
    #[serde(skip)]
    pub auth_revision: i64,
    #[serde(skip)]
    pub labels_allow: Vec<String>,
    #[serde(skip)]
    pub labels_exclude: Vec<String>,
}

impl AuthUser {
    pub fn is_admin(&self) -> bool {
        self.roles.contains(&Role::Admin)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserSummary {
    pub id: String,
    pub email: String,
    pub roles: Vec<Role>,
    pub shared_all_libraries: bool,
    pub shared_libraries_ids: Vec<String>,
}

impl From<&AuthUser> for UserSummary {
    fn from(u: &AuthUser) -> Self {
        Self {
            id: u.id.clone(),
            email: u.email.clone(),
            roles: u.roles.clone(),
            shared_all_libraries: u.shared_all_libraries,
            shared_libraries_ids: u.shared_library_ids.clone(),
        }
    }
}
