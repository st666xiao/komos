use super::{bad_request, missing};
use crate::{
    auth::{CurrentUser, UserDto, prepare_password, replace_password},
    error::ApiError,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
};
use komga_core::{AppError, AuthUser, Role};
use serde::{Deserialize, Deserializer};

const ROLES: [Role; 5] = [
    Role::Admin,
    Role::FileDownload,
    Role::KoboSync,
    Role::KoreaderSync,
    Role::PageStreaming,
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NewUser {
    email: String,
    password: String,
    #[serde(default)]
    roles: Vec<String>,
    shared_libraries: Option<SharedLibraries>,
    age_restriction: Option<AgeRestriction>,
    labels_allow: Option<Vec<String>>,
    labels_exclude: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UpdateUser {
    roles: Option<Vec<String>>,
    shared_libraries: Option<SharedLibraries>,
    #[serde(default, deserialize_with = "present_option")]
    age_restriction: Option<Option<AgeRestriction>>,
    #[serde(default, deserialize_with = "present_option")]
    labels_allow: Option<Option<Vec<String>>>,
    #[serde(default, deserialize_with = "present_option")]
    labels_exclude: Option<Option<Vec<String>>>,
}

fn present_option<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SharedLibraries {
    all: bool,
    library_ids: Vec<String>,
}

#[derive(Deserialize)]
struct AgeRestriction {
    age: u32,
    restriction: Restriction,
}

#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Restriction {
    AllowOnly,
    Exclude,
    None,
}

#[derive(Deserialize)]
pub(super) struct NewPassword {
    password: String,
}

fn normalize_labels(labels: Vec<String>) -> Vec<String> {
    let mut labels: Vec<_> = labels
        .into_iter()
        .map(|label| label.trim().to_lowercase())
        .filter(|label| !label.is_empty())
        .collect();
    labels.sort_unstable();
    labels.dedup();
    labels
}

impl UpdateUser {
    fn apply(self, user: &mut AuthUser) {
        if let Some(roles) = self.roles {
            user.roles = ROLES
                .into_iter()
                .filter(|role| roles.iter().any(|input| input == role.as_str()))
                .collect();
        }
        if let Some(libraries) = self.shared_libraries {
            user.shared_all_libraries = libraries.all;
            user.shared_library_ids = libraries.library_ids;
        }
        if let Some(restriction) = self.age_restriction {
            let age = restriction.and_then(|value| match value.restriction {
                Restriction::AllowOnly => Some((i64::from(value.age), true)),
                Restriction::Exclude => Some((i64::from(value.age), false)),
                Restriction::None => None,
            });
            user.age_restriction = age.map(|(years, _)| years);
            user.age_restriction_allow_only = age.map(|(_, allow)| allow);
        }
        let labels_changed = self.labels_allow.is_some() || self.labels_exclude.is_some();
        if let Some(labels) = self.labels_allow {
            user.labels_allow = normalize_labels(labels.unwrap_or_default());
        }
        if let Some(labels) = self.labels_exclude {
            user.labels_exclude = normalize_labels(labels.unwrap_or_default());
        }
        if labels_changed {
            user.labels_allow
                .retain(|label| !user.labels_exclude.contains(label));
        }
    }
}

pub(super) fn body<T>(input: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    input
        .map(|Json(value)| value)
        .map_err(|_| bad_request("Invalid request body"))
}

pub(super) async fn list(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Json<Vec<UserDto>>, ApiError> {
    current.require_admin()?;
    let users = state.auth_repo.list_users().await?;
    Ok(Json(users.iter().map(UserDto::from).collect()))
}

pub(super) async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    payload: Result<Json<NewUser>, JsonRejection>,
) -> Result<(StatusCode, Json<UserDto>), ApiError> {
    current.require_admin()?;
    let NewUser {
        email,
        password,
        roles,
        shared_libraries,
        age_restriction,
        labels_allow,
        labels_exclude,
    } = body(payload)?;
    let patch = UpdateUser {
        roles: Some(roles),
        shared_libraries,
        age_restriction: Some(age_restriction),
        labels_allow: Some(labels_allow),
        labels_exclude: Some(labels_exclude),
    };
    let dto = create_account(&state, email, password, Some(patch)).await?;
    Ok((StatusCode::CREATED, Json(dto)))
}

pub(super) async fn claim_account(
    state: &AppState,
    email: String,
    password: String,
) -> Result<UserDto, ApiError> {
    create_account(state, email, password, None).await
}

async fn create_account(
    state: &AppState,
    email: String,
    password: String,
    patch: Option<UpdateUser>,
) -> Result<UserDto, ApiError> {
    if !valid_email(&email) {
        return Err(bad_request("Invalid email"));
    }
    check_password(&password)?;
    let claim = patch.is_none();
    if claim && state.auth_repo.count_users().await? != 0 {
        return Err(bad_request("This server has already been claimed"));
    }
    let mut user = AuthUser {
        id: state.tsid.next_id(),
        email,
        roles: ROLES.to_vec(),
        shared_all_libraries: true,
        shared_library_ids: Vec::new(),
        age_restriction: None,
        age_restriction_allow_only: None,
        disabled: false,
        auth_revision: 0,
        labels_allow: Vec::new(),
        labels_exclude: Vec::new(),
    };
    if let Some(patch) = patch {
        patch.apply(&mut user);
    }
    let hash = prepare_password(password).await?;
    let created = state.auth_repo.create_account(user, &hash, claim).await?;
    Ok(UserDto::from(&created))
}

pub(crate) fn valid_email(email: &str) -> bool {
    let Some((name, domain)) = email.rsplit_once('@') else {
        return false;
    };
    !name.is_empty()
        && name.chars().count() <= 64
        && !name.contains(['@', ',', ';', ':', '<', '>', '(', ')', '[', ']', '"'])
        && name.split('.').all(|part| !part.is_empty())
        && !email.chars().any(|c| c.is_whitespace() || c.is_control())
        && domain.contains('.')
        && domain.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
}

fn check_password(password: &str) -> Result<(), ApiError> {
    if password.trim().is_empty() {
        return Err(bad_request("Password must not be blank"));
    }
    Ok(())
}

fn require_other_admin(current: &CurrentUser, id: &str) -> Result<(), ApiError> {
    current.require_admin()?;
    if current.user.id == id {
        return Err(AppError::Forbidden(
            "Cannot modify your own account with this operation".into(),
        )
        .into());
    }
    Ok(())
}

pub(super) async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    payload: Result<Json<UpdateUser>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    require_other_admin(&current, &id)?;
    let patch = body(payload)?;
    if state
        .auth_repo
        .update_account(&id, |user| patch.apply(user))
        .await?
    {
        state.basic_cache.invalidate_user(&id);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn delete(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    require_other_admin(&current, &id)?;
    if state.auth_repo.delete_user(&id).await? == 0 {
        return Err(missing());
    }
    state.basic_cache.invalidate_user(&id);
    crate::m9_themes::store::delete_user_background_best_effort(
        &state.config.storage.data_dir,
        &id,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn own_password(
    State(state): State<AppState>,
    current: CurrentUser,
    payload: Result<Json<NewPassword>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let id = current.user.id.clone();
    password(&state, &current, &id, body(payload)?).await
}

pub(super) async fn user_password(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    payload: Result<Json<NewPassword>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    if current.user.id != id {
        current.require_admin()?;
    }
    password(&state, &current, &id, body(payload)?).await
}

async fn password(
    state: &AppState,
    current: &CurrentUser,
    id: &str,
    NewPassword { password }: NewPassword,
) -> Result<StatusCode, ApiError> {
    check_password(&password)?;
    let revision = (current.user.id == id).then_some(current.user.auth_revision);
    replace_password(state, id, revision, password).await?;
    Ok(StatusCode::NO_CONTENT)
}
