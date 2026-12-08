use crate::comic_info::{Author, BookPatch, CachedPatch, NotableEntity};
use serde::Serialize;
use sqlx::SqliteConnection;

/// Create the default metadata row a scan leaves to the metadata worker.
pub async fn ensure_book(db: &mut SqliteConnection, book_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO book_metadata(book_id, title, number, number_sort)
         SELECT id, trim(name), CAST(number AS TEXT), number
         FROM book WHERE id = ?
         ON CONFLICT(book_id) DO NOTHING",
    )
    .bind(book_id)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn apply_book(
    db: &mut SqliteConnection,
    book_id: &str,
    patch: &BookPatch,
) -> sqlx::Result<()> {
    #[derive(sqlx::FromRow)]
    struct Locks {
        authors_lock: bool,
        notable_entities_lock: bool,
        tags_lock: bool,
        links_lock: bool,
    }

    let locks: Locks = sqlx::query_as(
        "UPDATE book_metadata
         SET title = COALESCE(CASE WHEN NOT title_lock THEN ? END, title),
             summary = COALESCE(CASE WHEN NOT summary_lock THEN ? END, summary),
             number = COALESCE(CASE WHEN NOT number_lock THEN ? END, number),
             number_sort = COALESCE(CASE WHEN NOT number_sort_lock THEN ? END, number_sort),
             release_date = COALESCE(CASE WHEN NOT release_date_lock THEN ? END, release_date),
             isbn = COALESCE(CASE WHEN NOT isbn_lock THEN ? END, isbn),
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE book_id = ?
         RETURNING authors_lock, notable_entities_lock, tags_lock, links_lock",
    )
    .bind(&patch.title)
    .bind(&patch.summary)
    .bind(&patch.number)
    .bind(patch.number_sort)
    .bind(&patch.release_date)
    .bind(&patch.isbn)
    .bind(book_id)
    .fetch_one(&mut *db)
    .await?;

    if !locks.authors_lock && !patch.authors.is_empty() {
        sqlx::query("DELETE FROM book_author WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *db)
            .await?;
        for (index, author) in patch.authors.iter().enumerate() {
            sqlx::query(
                "INSERT INTO book_author(book_id, name, role, ord) VALUES (?, ?, ?, ?)
                 ON CONFLICT(book_id, name, role) DO NOTHING",
            )
            .bind(book_id)
            .bind(&author.name)
            .bind(&author.role)
            .bind(index as i64)
            .execute(&mut *db)
            .await?;
        }
    }

    if !locks.notable_entities_lock && !patch.entities.is_empty() {
        sqlx::query("DELETE FROM book_notable_entity WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *db)
            .await?;
        for (index, entity) in patch.entities.iter().enumerate() {
            sqlx::query(
                "INSERT INTO book_notable_entity(book_id, kind, name, ord) VALUES (?, ?, ?, ?)
                 ON CONFLICT(book_id, kind, name) DO NOTHING",
            )
            .bind(book_id)
            .bind(&entity.kind)
            .bind(&entity.name)
            .bind(index as i64)
            .execute(&mut *db)
            .await?;
        }
    }

    if !locks.tags_lock && !patch.tags.is_empty() {
        sqlx::query("DELETE FROM book_tag WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *db)
            .await?;
        for tag in &patch.tags {
            sqlx::query("INSERT INTO book_tag(book_id, tag) VALUES (?, ?)")
                .bind(book_id)
                .bind(tag)
                .execute(&mut *db)
                .await?;
        }
    }

    if !locks.links_lock && !patch.links.is_empty() {
        sqlx::query("DELETE FROM book_link WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *db)
            .await?;
        for (index, link) in patch.links.iter().enumerate() {
            sqlx::query(
                "INSERT INTO book_link(book_id, label, url, ord) VALUES (?, ?, ?, ?)
                 ON CONFLICT(book_id, label, url) DO NOTHING",
            )
            .bind(book_id)
            .bind(&link.label)
            .bind(&link.url)
            .bind(index as i64)
            .execute(&mut *db)
            .await?;
        }
    }
    Ok(())
}

pub(crate) async fn cache_book_patch(
    db: &mut SqliteConnection,
    book_id: &str,
    patch: Option<&CachedPatch>,
) -> sqlx::Result<()> {
    if let Some(patch) = patch {
        sqlx::query(
            "INSERT INTO book_comicinfo(book_id, patch_json) VALUES (?, ?)
             ON CONFLICT(book_id) DO UPDATE SET patch_json = excluded.patch_json
             WHERE patch_json != excluded.patch_json",
        )
        .bind(book_id)
        .bind(encode(patch)?)
        .execute(db)
        .await?;
    } else {
        sqlx::query("DELETE FROM book_comicinfo WHERE book_id = ?")
            .bind(book_id)
            .execute(db)
            .await?;
    }
    Ok(())
}

pub(crate) fn read_cache(json: &str) -> sqlx::Result<CachedPatch> {
    serde_json::from_str(json).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

pub(crate) fn encode<T: Serialize + ?Sized>(value: &T) -> sqlx::Result<String> {
    serde_json::to_string(value).map_err(|error| sqlx::Error::Encode(Box::new(error)))
}

#[derive(Default)]
pub(crate) struct SeriesPatch {
    pub title: Option<String>,
    pub summary: Option<String>,
    pub publisher: Option<String>,
    pub language: Option<String>,
    pub status: Option<&'static str>,
    pub reading_direction: Option<String>,
    pub age_rating: Option<i32>,
    pub total_book_count: Option<i32>,
    pub genres: std::collections::BTreeSet<String>,
}

/// Create the default metadata row a scan leaves to the metadata worker.
pub async fn ensure_series(db: &mut SqliteConnection, series_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO series_metadata(series_id, title, title_sort)
         SELECT id, trim(name), trim(name) FROM series WHERE id = ?
         ON CONFLICT(series_id) DO NOTHING",
    )
    .bind(series_id)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn apply_series(
    db: &mut SqliteConnection,
    series_id: &str,
    patch: &SeriesPatch,
) -> sqlx::Result<()> {
    let genres_locked: bool = sqlx::query_scalar(
        "UPDATE series_metadata
         SET title = COALESCE(CASE WHEN NOT title_lock THEN ? END, title),
             title_sort = COALESCE(CASE WHEN NOT title_sort_lock THEN ? END, title_sort),
             summary = COALESCE(CASE WHEN NOT summary_lock THEN ? END, summary),
             publisher = COALESCE(CASE WHEN NOT publisher_lock THEN ? END, publisher),
             language = COALESCE(CASE WHEN NOT language_lock THEN ? END, language),
             status = COALESCE(CASE WHEN NOT status_lock THEN ? END, status),
             reading_direction = COALESCE(
                CASE WHEN NOT reading_direction_lock THEN ? END, reading_direction),
             age_rating = COALESCE(CASE WHEN NOT age_rating_lock THEN ? END, age_rating),
             total_book_count = COALESCE(
                CASE WHEN NOT total_book_count_lock THEN ? END, total_book_count),
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE series_id = ?
         RETURNING genres_lock",
    )
    .bind(&patch.title)
    .bind(&patch.title)
    .bind(&patch.summary)
    .bind(&patch.publisher)
    .bind(&patch.language)
    .bind(patch.status)
    .bind(&patch.reading_direction)
    .bind(patch.age_rating)
    .bind(patch.total_book_count)
    .bind(series_id)
    .fetch_one(&mut *db)
    .await?;
    if !genres_locked && !patch.genres.is_empty() {
        sqlx::query("DELETE FROM series_genre WHERE series_id = ?")
            .bind(series_id)
            .execute(&mut *db)
            .await?;
        for genre in &patch.genres {
            sqlx::query("INSERT INTO series_genre(series_id, genre) VALUES (?, ?)")
                .bind(series_id)
                .bind(genre)
                .execute(&mut *db)
                .await?;
        }
    }
    Ok(())
}

pub(crate) struct BookAggregation {
    pub summary: String,
    pub summary_number: String,
    pub release_date: Option<String>,
    pub authors: Vec<Author>,
    pub entities: Vec<NotableEntity>,
    pub tags: Vec<String>,
}

pub(crate) async fn apply_book_aggregation(
    db: &mut SqliteConnection,
    series_id: &str,
    aggregate: BookAggregation,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO series_book_metadata_aggregation
         (series_id, summary, summary_number, release_date, authors_json, notable_entities_json, tags_json)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(series_id) DO UPDATE SET summary = excluded.summary,
             summary_number = excluded.summary_number, release_date = excluded.release_date,
             authors_json = excluded.authors_json, notable_entities_json = excluded.notable_entities_json,
             tags_json = excluded.tags_json",
    )
    .bind(series_id)
    .bind(aggregate.summary)
    .bind(aggregate.summary_number)
    .bind(aggregate.release_date)
    .bind(encode(&aggregate.authors)?)
    .bind(encode(&aggregate.entities)?)
    .bind(encode(&aggregate.tags)?)
    .execute(db)
    .await?;
    Ok(())
}
