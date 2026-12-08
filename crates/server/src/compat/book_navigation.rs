use super::{
    catalog::{self, BOOK_LIBRARY_ACCESS, Kind, Match, Search},
    db_error, missing,
    query::Params,
};
use crate::{error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Extension, Path, RawQuery, State},
};
use komga_core::{AppError, AuthUser};
use serde_json::Value;
use sqlx::{QueryBuilder, Sqlite};

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Next,
    Previous,
}

impl Direction {
    fn comparison(self) -> &'static str {
        match self {
            Self::Next => " > ",
            Self::Previous => " < ",
        }
    }

    fn order(self) -> &'static str {
        match self {
            Self::Next => " ASC",
            Self::Previous => " DESC",
        }
    }
}

pub(super) async fn latest(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let mut params = Params::parse(raw).pagination()?;
    params.sort = Some("lastModifiedDate,desc".into());
    Ok(Json(
        catalog::list(
            &state,
            &user,
            Kind::Book,
            Match::All,
            &params,
            &Search::default(),
        )
        .await?
        .json(),
    ))
}

pub(super) async fn on_deck(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let params = Params::parse(raw);
    let libraries = params.values("library_id");
    let filter =
        Match::OnDeck((!params.repeated("library_id").is_empty()).then_some(libraries.as_slice()));
    Ok(Json(
        catalog::list(
            &state,
            &user,
            Kind::Book,
            filter,
            &params.pageable(),
            &Search::default(),
        )
        .await?
        .json(),
    ))
}

pub(super) async fn series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Extension(direction): Extension<Direction>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if let Err(error) = catalog::require(&state, &user, Kind::Book, &id).await {
        // 1.30.1 reaches the repository's missing-anchor error only when
        // neither a library grant nor a content rule checks the anchor first.
        if matches!(&error.0, AppError::NotFound(_))
            && (user.is_admin() || user.shared_all_libraries)
            && !catalog::has_content_restrictions(&state, &user).await?
        {
            return Err(AppError::Internal("missing series navigation anchor".into()).into());
        }
        return Err(error);
    }
    let mut query = catalog::discovery_scope(&user);
    query
        .push(
            " SELECT b.id FROM book anchor
              JOIN book_metadata anchor_metadata ON anchor_metadata.book_id=anchor.id
              JOIN book b ON b.series_id=anchor.series_id
              JOIN book_metadata bm ON bm.book_id=b.id
              CROSS JOIN viewer v
              WHERE anchor.id=",
        )
        .push_bind(&id)
        .push(" AND ")
        .push(BOOK_LIBRARY_ACCESS)
        .push(
            " AND b.id NOT IN (SELECT book_id FROM hidden_books)
                AND b.series_id NOT IN (SELECT series_id FROM hidden_series)
                AND bm.number_sort",
        )
        .push(direction.comparison())
        .push("anchor_metadata.number_sort ORDER BY bm.number_sort")
        .push(direction.order())
        .push(",b.id LIMIT 1");
    sibling(&state, &user, query).await
}

pub(super) async fn readlist(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Extension(direction): Extension<Direction>,
    Path((list_id, book_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let mut query = catalog::discovery_scope(&user);
    // Ordered lists seek by the saved position. Unordered lists seek by
    // rank after filtering, so null and equal dates still have neighbors.
    query
        .push(
            ", members AS MATERIALIZED (
              SELECT b.id,b.series_id,rl.ordered,member.position,bm.release_date
              FROM readlist rl JOIN readlist_book member ON member.readlist_id=rl.id
              JOIN book b ON b.id=member.book_id
              LEFT JOIN book_metadata bm ON bm.book_id=b.id
              CROSS JOIN viewer v WHERE rl.id=",
        )
        .push_bind(&list_id)
        .push(" AND ")
        .push(BOOK_LIBRARY_ACCESS)
        .push(
            "), visible AS MATERIALIZED (
              SELECT id,series_id,CASE WHEN ordered THEN position
                   ELSE row_number() OVER (ORDER BY release_date,id) END AS ordinal
              FROM members WHERE series_id IN (SELECT id FROM series_scope)
            ), anchor AS (
              SELECT CASE WHEN m.ordered THEN m.position ELSE v.ordinal END AS ordinal
              FROM members m LEFT JOIN visible v ON v.id=m.id WHERE m.id=",
        )
        .push_bind(&book_id)
        .push(") SELECT id FROM visible WHERE ordinal")
        .push(direction.comparison())
        .push(
            "(SELECT ordinal FROM anchor)
               AND id NOT IN (SELECT book_id FROM hidden_books)
               AND series_id NOT IN (SELECT series_id FROM hidden_series)
               ORDER BY ordinal",
        )
        .push(direction.order())
        .push(",id LIMIT 1");
    sibling(&state, &user, query).await
}

async fn sibling(
    state: &AppState,
    user: &AuthUser,
    mut query: QueryBuilder<'_, Sqlite>,
) -> Result<Json<Value>, ApiError> {
    let id = query
        .build_query_scalar::<String>()
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    Ok(Json(catalog::detail(state, user, Kind::Book, &id).await?))
}
