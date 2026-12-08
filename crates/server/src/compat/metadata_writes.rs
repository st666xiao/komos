use super::{bad_request, db_error, missing};
use crate::{auth::CurrentUser, error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::NaiveDate;
use komga_core::AppError;
use komga_core::events::{Change, Event};
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};
use serde_json::{Map, Value};
use sqlx::{QueryBuilder, SqliteConnection};
use std::{collections::BTreeSet, fmt};

struct Field {
    key: &'static str,
    column: &'static str,
    rule: Rule,
    lock_key: &'static str,
    lock_column: &'static str,
}

#[derive(Clone, Copy)]
enum Rule {
    NonBlank,
    Text,
    ClearText,
    Number,
    Date,
    Isbn,
    Language,
    Status,
    Direction,
    Age,
    Count,
    Set(&'static str, &'static str),
    Pairs(Pairs),
}

#[derive(Clone, Copy)]
enum Pairs {
    Authors,
    Entities,
    Links,
    AlternateTitles,
}

impl Pairs {
    fn table(self) -> &'static str {
        match self {
            Self::Authors => "author",
            Self::Entities => "notable_entity",
            Self::Links => "link",
            Self::AlternateTitles => "alternate_title",
        }
    }

    fn columns(self) -> (&'static str, &'static str) {
        match self {
            Self::Authors => ("name", "role"),
            Self::Entities => ("kind", "name"),
            Self::Links => ("label", "url"),
            Self::AlternateTitles => ("label", "title"),
        }
    }
}

macro_rules! fields {
    ($($key:literal => $column:literal: $rule:expr),+ $(,)?) => {
        &[$(Field { key: $key, column: $column, rule: $rule,
                    lock_key: concat!($key, "Lock"), lock_column: concat!($column, "_lock") }),+]
    };
}

const BOOK: &[Field] = fields![
    "title" => "title": Rule::NonBlank,
    "summary" => "summary": Rule::ClearText,
    "number" => "number": Rule::NonBlank,
    "numberSort" => "number_sort": Rule::Number,
    "releaseDate" => "release_date": Rule::Date,
    "isbn" => "isbn": Rule::Isbn,
    "authors" => "authors": Rule::Pairs(Pairs::Authors),
    "notableEntities" => "notable_entities": Rule::Pairs(Pairs::Entities),
    "tags" => "tags": Rule::Set("tag", "tag"),
    "links" => "links": Rule::Pairs(Pairs::Links),
];

const SERIES: &[Field] = fields![
    "status" => "status": Rule::Status,
    "title" => "title": Rule::NonBlank,
    "titleSort" => "title_sort": Rule::NonBlank,
    "summary" => "summary": Rule::Text,
    "publisher" => "publisher": Rule::Text,
    "readingDirection" => "reading_direction": Rule::Direction,
    "ageRating" => "age_rating": Rule::Age,
    "language" => "language": Rule::Language,
    "totalBookCount" => "total_book_count": Rule::Count,
    "genres" => "genres": Rule::Set("genre", "genre"),
    "tags" => "tags": Rule::Set("tag", "tag"),
    "sharingLabels" => "sharing_labels": Rule::Set("sharing_label", "label"),
    "links" => "links": Rule::Pairs(Pairs::Links),
    "alternateTitles" => "alternate_titles": Rule::Pairs(Pairs::AlternateTitles),
];

#[derive(Default)]
struct Patch {
    columns: Vec<(&'static str, Scalar)>,
    sets: Vec<(&'static str, &'static str, BTreeSet<String>)>,
    pairs: Vec<(Pairs, Vec<Pair>)>,
}

enum Scalar {
    Text(Option<String>),
    Integer(Option<i32>),
    Float(f32),
    Flag(bool),
}

#[derive(Deserialize)]
struct Pair {
    #[serde(flatten)]
    fields: Map<String, Value>,
}

impl Pair {
    fn get(&self, key: &str) -> &str {
        self.fields.get(key).and_then(Value::as_str).unwrap_or("")
    }
}

fn invalid(field: &str) -> ApiError {
    bad_request(&format!("Invalid metadata field: {field}"))
}

impl Patch {
    fn parse(
        mut input: Map<String, Value>,
        fields: &[Field],
        validate: bool,
    ) -> Result<Self, ApiError> {
        let mut patch = Self::default();
        for field in fields {
            let decode = |err: serde_json::Error| {
                tracing::debug!(%err, field=field.key, "metadata field could not be decoded");
                invalid(field.key)
            };
            if let Some(lock) = input.remove(field.lock_key).filter(|v| !v.is_null()) {
                let flag = serde_json::from_value(lock).map_err(|_| invalid(field.lock_key))?;
                patch.columns.push((field.lock_column, Scalar::Flag(flag)));
            }
            let Some(value) = input.remove(field.key) else {
                continue;
            };
            let scalar = match field.rule {
                Rule::Set(table, column) => {
                    let values: Option<Vec<String>> =
                        serde_json::from_value(value).map_err(decode)?;
                    patch.sets.push((
                        table,
                        column,
                        values
                            .unwrap_or_default()
                            .into_iter()
                            .map(|text| text.trim().to_lowercase())
                            .filter(|text| !text.is_empty())
                            .collect(),
                    ));
                    continue;
                }
                Rule::Pairs(kind) => {
                    let pairs: Option<Vec<Pair>> = serde_json::from_value(value).map_err(decode)?;
                    let pairs = pairs.unwrap_or_default();
                    let (first, second) = kind.columns();
                    for pair in &pairs {
                        for key in [first, second] {
                            if pair
                                .fields
                                .get(key)
                                .is_some_and(|value| !value.is_null() && !value.is_string())
                            {
                                return Err(invalid(field.key));
                            }
                        }
                        if validate
                            && (pair.get(first).trim().is_empty()
                                || match kind {
                                    Pairs::Links => !valid_link(pair.get(second)),
                                    _ => pair.get(second).trim().is_empty(),
                                })
                        {
                            return Err(invalid(field.key));
                        }
                    }
                    patch.pairs.push((kind, pairs));
                    continue;
                }
                Rule::Number => {
                    let Some(number): Option<f32> =
                        serde_json::from_value(value).map_err(decode)?
                    else {
                        continue;
                    };
                    if !number.is_finite() {
                        return Err(invalid(field.key));
                    }
                    Scalar::Float(number)
                }
                Rule::Age | Rule::Count => {
                    let number: Option<i32> = serde_json::from_value(value).map_err(decode)?;
                    let minimum = i32::from(matches!(field.rule, Rule::Count));
                    if number.is_some_and(|number| number < minimum) {
                        return Err(invalid(field.key));
                    }
                    Scalar::Integer(number)
                }
                rule => {
                    let text: Option<String> = serde_json::from_value(value).map_err(decode)?;
                    let text = match (rule, text) {
                        (Rule::ClearText | Rule::Isbn, None) => Some(String::new()),
                        (Rule::Date | Rule::Direction, None) => None,
                        (_, None) => continue,
                        (_, Some(text)) => Some(normalize_text(rule, text, field.key, validate)?),
                    };
                    Scalar::Text(text)
                }
            };
            patch.columns.push((field.column, scalar));
        }
        Ok(patch)
    }
}

fn normalize_text(
    rule: Rule,
    text: String,
    field: &str,
    validate: bool,
) -> Result<String, ApiError> {
    let trimmed = text.trim();
    let value = match rule {
        Rule::NonBlank if validate && trimmed.is_empty() => return Err(invalid(field)),
        Rule::Status if !matches!(text.as_str(), "ONGOING" | "ENDED" | "ABANDONED" | "HIATUS") => {
            return Err(invalid(field));
        }
        Rule::Direction
            if !matches!(
                text.as_str(),
                "LEFT_TO_RIGHT" | "RIGHT_TO_LEFT" | "VERTICAL" | "WEBTOON"
            ) =>
        {
            return Err(invalid(field));
        }
        Rule::Date => NaiveDate::parse_from_str(&text, "%Y-%m-%d")
            .map_err(|_| invalid(field))?
            .to_string(),
        Rule::Isbn => {
            if validate && !trimmed.is_empty() && !komga_metadata::valid_isbn13(trimmed) {
                return Err(invalid(field));
            }
            text.chars().filter(char::is_ascii_digit).collect()
        }
        Rule::Language => {
            komga_metadata::normalize_language_tag(trimmed).ok_or_else(|| invalid(field))?
        }
        _ => trimmed.to_owned(),
    };
    Ok(value)
}

fn valid_uri(value: &str) -> bool {
    !value
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control() || "<>\"{}|\\^`".contains(ch))
        && value.split('%').skip(1).all(|part| {
            part.as_bytes()
                .get(..2)
                .is_some_and(|code| code.iter().all(u8::is_ascii_hexdigit))
        })
        && url::Url::options()
            .base_url(Some(
                &url::Url::parse("https://example.invalid").expect("valid base URL"),
            ))
            .parse(value)
            .is_ok()
}

fn valid_link(value: &str) -> bool {
    valid_uri(value)
        && url::Url::parse(value).is_ok_and(|url| {
            matches!(
                url.scheme(),
                "http" | "https" | "ftp" | "file" | "jar" | "mailto" | "jrt"
            )
        })
}

type BatchEntry = (String, Map<String, Value>);

#[derive(Deserialize)]
#[serde(transparent)]
pub(super) struct Batch(#[serde(deserialize_with = "ordered_entries")] Vec<BatchEntry>);

fn ordered_entries<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<BatchEntry>, D::Error> {
    struct Entries;

    impl<'de> Visitor<'de> for Entries {
        type Value = Vec<BatchEntry>;

        fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.write_str("a map of book IDs to metadata patches")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            let mut positions = std::collections::HashMap::<String, usize>::new();
            while let Some((id, patch)) = map.next_entry::<String, Option<Map<String, Value>>>()? {
                let patch =
                    patch.ok_or_else(|| de::Error::custom("expected a book metadata object"))?;
                let index = positions.len();
                let position = *positions.entry(id.clone()).or_insert(index);
                if position == entries.len() {
                    entries.push((id, patch));
                } else {
                    entries[position] = (id, patch);
                }
            }
            Ok(entries)
        }
    }

    deserializer.deserialize_map(Entries)
}

pub(super) enum WriteError {
    Json(JsonRejection),
    Api(ApiError),
}

impl From<JsonRejection> for WriteError {
    fn from(error: JsonRejection) -> Self {
        Self::Json(error)
    }
}

impl From<ApiError> for WriteError {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

impl IntoResponse for WriteError {
    fn into_response(self) -> Response {
        match self {
            Self::Api(error) => error.into_response(),
            Self::Json(JsonRejection::MissingJsonContentType(_)) => {
                StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response()
            }
            Self::Json(_) => bad_request("Invalid metadata JSON").into_response(),
        }
    }
}

pub(super) async fn book(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    input: Result<Json<Map<String, Value>>, JsonRejection>,
) -> Result<StatusCode, WriteError> {
    current.require_admin()?;
    let Json(fields) = input?;
    let patch = Patch::parse(fields, BOOK, true)?;
    Ok(edit_one(&state, "book", &id, patch).await?)
}

pub(super) async fn series(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    input: Result<Json<Map<String, Value>>, JsonRejection>,
) -> Result<StatusCode, WriteError> {
    current.require_admin()?;
    let Json(fields) = input?;
    let patch = Patch::parse(fields, SERIES, true)?;
    Ok(edit_one(&state, "series", &id, patch).await?)
}

pub(super) async fn books(
    State(state): State<AppState>,
    current: CurrentUser,
    input: Result<Json<Batch>, JsonRejection>,
) -> Result<StatusCode, WriteError> {
    current.require_admin()?;
    let Json(batch) = input?;
    let patches: Vec<_> = batch
        .0
        .into_iter()
        .map(|(id, input)| Patch::parse(input, BOOK, false).map(|patch| (id, patch)))
        .collect::<Result<_, _>>()?;
    Ok(edit_batch(&state, patches).await?)
}

async fn edit_one(
    state: &AppState,
    kind: &str,
    id: &str,
    patch: Patch,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    // A scan commits books and series before the metadata worker writes their default rows; an
    // edit made in between must not be a 404.
    let event = if kind == "book" {
        komga_metadata::ensure_book(&mut tx, id)
            .await
            .map_err(db_error)?;
        let (series, library) = book_location(&mut tx, id).await?.ok_or_else(missing)?;
        apply(&mut tx, kind, id, patch).await?;
        komga_metadata::refresh_book_aggregation(&mut tx, &series)
            .await
            .map_err(db_error)?;
        Event::book(Change::Changed, id, &series, &library)
    } else {
        komga_metadata::ensure_series(&mut tx, id)
            .await
            .map_err(db_error)?;
        apply(&mut tx, kind, id, patch).await?;
        let library: String = sqlx::query_scalar("SELECT library_id FROM series WHERE id=?")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        Event::series(Change::Changed, id, &library)
    };
    tx.commit().await.map_err(db_error)?;
    state.events.publish(event);
    Ok(StatusCode::NO_CONTENT)
}

async fn edit_batch(
    state: &AppState,
    patches: Vec<(String, Patch)>,
) -> Result<StatusCode, ApiError> {
    let mut series_ids = BTreeSet::new();
    // Komga decodes the entire map up front, then commits each existing book in request order.
    for (id, patch) in patches {
        let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
        komga_metadata::ensure_book(&mut tx, &id)
            .await
            .map_err(db_error)?;
        if let Some((series, library)) = book_location(&mut tx, &id).await? {
            apply(&mut tx, "book", &id, patch).await?;
            tx.commit().await.map_err(db_error)?;
            state
                .events
                .publish(Event::book(Change::Changed, &id, &series, &library));
            series_ids.insert(series);
        }
    }
    if !series_ids.is_empty() {
        let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
        for id in series_ids {
            komga_metadata::refresh_book_aggregation(&mut tx, &id)
                .await
                .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn book_location(
    db: &mut SqliteConnection,
    id: &str,
) -> Result<Option<(String, String)>, ApiError> {
    sqlx::query_as(
        "SELECT b.series_id,b.library_id FROM book b JOIN book_metadata m ON m.book_id=b.id WHERE b.id=?",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(db_error)
}

async fn apply(
    db: &mut SqliteConnection,
    kind: &str,
    id: &str,
    patch: Patch,
) -> Result<(), ApiError> {
    let mut update = QueryBuilder::new(format!(
        "UPDATE {kind}_metadata SET updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')"
    ));
    for (column, value) in patch.columns {
        update.push(", ").push(column).push("=");
        match value {
            Scalar::Text(value) => update.push_bind(value),
            Scalar::Integer(value) => update.push_bind(value),
            Scalar::Float(value) => update.push_bind(value),
            Scalar::Flag(value) => update.push_bind(value),
        };
    }
    update.push(format!(" WHERE {kind}_id=")).push_bind(id);
    if update
        .build()
        .execute(&mut *db)
        .await
        .map_err(db_error)?
        .rows_affected()
        == 0
    {
        return Err(missing());
    }

    for (table, column, values) in patch.sets {
        let table = format!("{kind}_{table}");
        sqlx::query(&format!("DELETE FROM {table} WHERE {kind}_id=?"))
            .bind(id)
            .execute(&mut *db)
            .await
            .map_err(db_error)?;
        let statement = format!("INSERT INTO {table} ({kind}_id,{column}) VALUES (?,?)");
        for value in values {
            sqlx::query(&statement)
                .bind(id)
                .bind(value)
                .execute(&mut *db)
                .await
                .map_err(db_error)?;
        }
    }
    for (pair_kind, pairs) in patch.pairs {
        let table = format!("{kind}_{}", pair_kind.table());
        let (first, second) = pair_kind.columns();
        sqlx::query(&format!("DELETE FROM {table} WHERE {kind}_id=?"))
            .bind(id)
            .execute(&mut *db)
            .await
            .map_err(db_error)?;
        let statement = format!(
            "INSERT INTO {table} ({kind}_id,{first},{second},ord) VALUES (?,?,?,?)
             ON CONFLICT({kind}_id,{first},{second}) DO NOTHING"
        );
        for (index, pair) in pairs.iter().enumerate() {
            let a = pair.get(first);
            let b = pair.get(second);
            let (a, b) = match pair_kind {
                Pairs::Authors => (a.trim().to_owned(), b.trim().to_lowercase()),
                Pairs::Entities => (a.trim().to_lowercase(), b.trim().to_owned()),
                Pairs::Links => {
                    if pair.fields.get(first).and_then(Value::as_str).is_none()
                        || pair.fields.get(second).and_then(Value::as_str).is_none()
                        || !valid_uri(b)
                    {
                        return Err(AppError::Internal("Invalid metadata link".into()).into());
                    }
                    (a.to_owned(), b.to_owned())
                }
                Pairs::AlternateTitles => (a.to_owned(), b.to_owned()),
            };
            sqlx::query(&statement)
                .bind(id)
                .bind(a)
                .bind(b)
                .bind(index as i64)
                .execute(&mut *db)
                .await
                .map_err(db_error)?;
        }
    }
    Ok(())
}
