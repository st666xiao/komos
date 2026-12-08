use crate::comic_info::ReadListEntry;
use komga_core::{
    TsidGenerator,
    events::{Change, Event},
};
use sqlx::SqliteConnection;
use std::sync::LazyLock;

static IDS: LazyLock<TsidGenerator> = LazyLock::new(TsidGenerator::new_random_node);

pub(crate) async fn add_to_readlist(
    db: &mut SqliteConnection,
    book_id: &str,
    entry: &ReadListEntry,
) -> sqlx::Result<Option<Event>> {
    let list_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM readlist WHERE name = ? COLLATE NOCASE ORDER BY id LIMIT 1",
    )
    .bind(&entry.name)
    .fetch_optional(&mut *db)
    .await?;
    let change = if list_id.is_some() {
        Change::Changed
    } else {
        Change::Added
    };
    let list_id = match list_id {
        Some(id) => id,
        None => {
            let id = IDS.next_id();
            sqlx::query("INSERT INTO readlist(id, name) VALUES (?, ?)")
                .bind(&id)
                .bind(&entry.name)
                .execute(&mut *db)
                .await?;
            id
        }
    };
    let membership = sqlx::query(
        "INSERT INTO readlist_book(readlist_id, book_id, position)
         SELECT ?2, ?3, CASE
             WHEN ?1 IS NOT NULL AND NOT EXISTS (
                 SELECT 1 FROM readlist_book WHERE readlist_id = ?2 AND position = ?1
             ) THEN ?1
             ELSE COALESCE((SELECT MAX(position) + 1 FROM readlist_book WHERE readlist_id = ?2), 0)
         END
         ON CONFLICT(readlist_id, book_id) DO NOTHING",
    )
    .bind(entry.position)
    .bind(&list_id)
    .bind(book_id)
    .execute(&mut *db)
    .await?;
    if membership.rows_affected() > 0 {
        sqlx::query(
            "UPDATE readlist
             SET book_count = (SELECT COUNT(*) FROM readlist_book WHERE readlist_id = readlist.id),
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?",
        )
        .bind(&list_id)
        .execute(&mut *db)
        .await?;
        let members = group_members(db, false, &list_id).await?;
        return Ok(Some(Event::group(change, false, &list_id, &members)));
    }
    Ok(None)
}

pub(crate) async fn add_to_collection(
    db: &mut SqliteConnection,
    series_id: &str,
    name: &str,
) -> sqlx::Result<Option<Event>> {
    let collection_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM collection WHERE name = ? COLLATE NOCASE ORDER BY id LIMIT 1",
    )
    .bind(name)
    .fetch_optional(&mut *db)
    .await?;
    let change = if collection_id.is_some() {
        Change::Changed
    } else {
        Change::Added
    };
    let collection_id = match collection_id {
        Some(id) => id,
        None => {
            let id = IDS.next_id();
            sqlx::query("INSERT INTO collection(id, name) VALUES (?, ?)")
                .bind(&id)
                .bind(name)
                .execute(&mut *db)
                .await?;
            id
        }
    };

    let membership = sqlx::query(
        "INSERT INTO collection_series(collection_id, series_id, position)
         SELECT ?1, ?2, COALESCE((SELECT MAX(position) + 1 FROM collection_series WHERE collection_id = ?1), 0)
         ON CONFLICT(collection_id, series_id) DO NOTHING",
    )
    .bind(&collection_id)
    .bind(series_id)
    .execute(&mut *db)
    .await?;
    if membership.rows_affected() > 0 {
        sqlx::query(
            "UPDATE collection
             SET series_count = (SELECT COUNT(*) FROM collection_series WHERE collection_id = collection.id),
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?",
        )
        .bind(&collection_id)
        .execute(&mut *db)
        .await?;
        let members = group_members(db, true, &collection_id).await?;
        return Ok(Some(Event::group(change, true, &collection_id, &members)));
    }
    Ok(None)
}

pub async fn group_members(
    db: &mut SqliteConnection,
    collection: bool,
    id: &str,
) -> sqlx::Result<Vec<String>> {
    let sql = if collection {
        "SELECT series_id FROM collection_series WHERE collection_id=? ORDER BY position,series_id"
    } else {
        "SELECT book_id FROM readlist_book WHERE readlist_id=? ORDER BY position,book_id"
    };
    sqlx::query_scalar(sql).bind(id).fetch_all(db).await
}

/// Update counts after foreign-key cascades and prepare events for affected groups.
pub async fn refresh_group_counts(
    db: &mut SqliteConnection,
    collection: bool,
) -> sqlx::Result<Vec<Event>> {
    let sql = if collection {
        "UPDATE collection SET series_count=(SELECT count(*) FROM collection_series WHERE collection_id=collection.id)
         WHERE series_count<>(SELECT count(*) FROM collection_series WHERE collection_id=collection.id)
         RETURNING id"
    } else {
        "UPDATE readlist SET book_count=(SELECT count(*) FROM readlist_book WHERE readlist_id=readlist.id)
         WHERE book_count<>(SELECT count(*) FROM readlist_book WHERE readlist_id=readlist.id)
         RETURNING id"
    };
    let groups: Vec<String> = sqlx::query_scalar(sql).fetch_all(&mut *db).await?;
    let mut events = Vec::with_capacity(groups.len());
    for id in groups {
        let members = group_members(db, collection, &id).await?;
        events.push(Event::group(Change::Changed, collection, &id, &members));
    }
    Ok(events)
}
