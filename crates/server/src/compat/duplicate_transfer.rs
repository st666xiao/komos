//! Moves personal state from a removed duplicate file to the copy that stays.
//!
//! Order inside `file_delete::delete_files`, all in one write transaction:
//! check the pair, rename the file aside, move the state, soft-delete the book,
//! commit, and only then unlink the file. Any earlier failure rolls the
//! transaction back and renames the file back, so a move never half-applies.

use super::{db_error, file_transaction::path_error};
use crate::{error::ApiError, m5_personal::annotations};
use komga_core::AppError;
use komga_core::events::{Change, Event};
use serde_json::Value;
use sqlx::SqliteConnection;
use std::{fs, io, path::Path};

const ANNOTATIONS: &str = "epub.annotations.";

fn conflict(reason: &str) -> ApiError {
    AppError::Conflict(reason.into()).into()
}

/// Both books must still be live, confirmed byte-identical copies in the
/// catalog, and two separate files of that size on disk.
pub(super) async fn check(
    db: &mut SqliteConnection,
    removed: &str,
    kept: &str,
) -> Result<(), ApiError> {
    let row: Option<(String, String, i64)> = sqlx::query_as(
        "SELECT r.path,k.path,r.file_size FROM book r
         JOIN book k ON k.file_size=r.file_size AND k.file_hash=r.file_hash
         WHERE r.id=? AND k.id=? AND r.id<>k.id AND r.file_hash<>''
           AND r.deleted_at IS NULL AND k.deleted_at IS NULL",
    )
    .bind(removed)
    .bind(kept)
    .fetch_optional(&mut *db)
    .await
    .map_err(db_error)?;
    let Some((removed_path, kept_path, size)) = row else {
        return Err(conflict("The two books are not confirmed duplicates"));
    };
    let separate =
        tokio::task::spawn_blocking(move || separate_files(&removed_path, &kept_path, size))
            .await
            .map_err(|error| AppError::Internal(error.to_string()))?;
    match separate {
        Ok(true) => Ok(()),
        Ok(false) => Err(conflict("The duplicate files changed on disk")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(conflict("The duplicate files changed on disk"))
        }
        Err(error) => Err(path_error(error)),
    }
}

fn separate_files(removed: &str, kept: &str, size: i64) -> io::Result<bool> {
    for path in [removed, kept] {
        let metadata = fs::metadata(path)?;
        if !metadata.is_file() || i64::try_from(metadata.len()).ok() != Some(size) {
            return Ok(false);
        }
    }
    Ok(Path::new(removed).canonicalize()? != Path::new(kept).canonicalize()?)
}

pub(super) async fn move_state(
    db: &mut SqliteConnection,
    removed: &str,
    kept: &str,
) -> Result<Vec<Event>, ApiError> {
    let mut events = move_progress(db, removed, kept).await.map_err(db_error)?;
    move_book_state(db, removed, kept).await.map_err(db_error)?;
    move_annotations(db, removed, kept).await?;
    events.extend(move_rest(db, removed, kept).await.map_err(db_error)?);
    Ok(events)
}

async fn move_rest(
    db: &mut SqliteConnection,
    removed: &str,
    kept: &str,
) -> sqlx::Result<Vec<Event>> {
    for sql in [
        "UPDATE OR IGNORE pinned_page SET book_id=?2 WHERE book_id=?1",
        "UPDATE OR IGNORE read_event SET book_id=?2 WHERE book_id=?1",
    ] {
        sqlx::query(sql)
            .bind(removed)
            .bind(kept)
            .execute(&mut *db)
            .await?;
    }
    sqlx::query("DELETE FROM pinned_page WHERE book_id=?")
        .bind(removed)
        .execute(&mut *db)
        .await?;
    let mut events = move_readlists(db, removed, kept).await?;
    let (series, library): (String, String) =
        sqlx::query_as("SELECT series_id,library_id FROM book WHERE id=?")
            .bind(kept)
            .fetch_one(&mut *db)
            .await?;
    events.push(Event::book(Change::Changed, kept, &series, &library));
    Ok(events)
}

/// Completed beats unfinished, then the further page, then the later read.
/// The winning row moves whole, so every column keeps its recorded value.
async fn move_progress(
    db: &mut SqliteConnection,
    removed: &str,
    kept: &str,
) -> sqlx::Result<Vec<Event>> {
    // First, or deleting the losing row below could take its finishes with it.
    sqlx::query("UPDATE read_finish SET book_id=?2 WHERE book_id=?1")
        .bind(removed)
        .bind(kept)
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "DELETE FROM read_progress WHERE book_id=?2 AND EXISTS (
           SELECT 1 FROM read_progress r WHERE r.book_id=?1 AND r.user_id=read_progress.user_id
             AND (r.completed>read_progress.completed
               OR (r.completed=read_progress.completed AND (r.page>read_progress.page
                 OR (r.page=read_progress.page
                   AND julianday(r.read_at)>julianday(read_progress.read_at))))))",
    )
    .bind(removed)
    .bind(kept)
    .execute(&mut *db)
    .await?;
    let moved: Vec<String> = sqlx::query_scalar(
        "UPDATE read_progress SET book_id=?2,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE book_id=?1 AND user_id NOT IN (SELECT user_id FROM read_progress WHERE book_id=?2)
         RETURNING user_id",
    )
    .bind(removed)
    .bind(kept)
    .fetch_all(&mut *db)
    .await?;
    let dropped: Vec<String> =
        sqlx::query_scalar("DELETE FROM read_progress WHERE book_id=? RETURNING user_id")
            .bind(removed)
            .fetch_all(&mut *db)
            .await?;
    let mut events = Vec::new();
    for user in &moved {
        events.push(Event::progress(kept, user, false));
    }
    for user in moved.iter().chain(&dropped) {
        events.push(Event::progress(removed, user, true));
    }
    Ok(events)
}

/// Favourites and want-to-read add up. Hiding stays behind: people hide a copy
/// because it is the duplicate, and the kept one must not vanish with it.
async fn move_book_state(db: &mut SqliteConnection, removed: &str, kept: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO user_book_state(user_id,book_id,favorite,hidden,want,updated_at)
         SELECT user_id,?2,favorite,0,want,updated_at FROM user_book_state
         WHERE book_id=?1 AND (favorite=1 OR want=1)
         ON CONFLICT(user_id,book_id) DO UPDATE SET
           favorite=max(user_book_state.favorite,excluded.favorite),
           want=max(user_book_state.want,excluded.want),
           updated_at=CASE WHEN user_book_state.hidden=1 THEN user_book_state.updated_at
                           ELSE max(user_book_state.updated_at,excluded.updated_at) END",
    )
    .bind(removed)
    .bind(kept)
    .execute(&mut *db)
    .await?;
    sqlx::query("DELETE FROM user_book_state WHERE book_id=?")
        .bind(removed)
        .execute(&mut *db)
        .await?;
    Ok(())
}

/// EPUB notes live in a table; those not yet read since the upgrade are still in one preference
/// per book and become rows first. What cannot become a row stays in the kept copy's preference.
async fn move_annotations(
    db: &mut SqliteConnection,
    removed: &str,
    kept: &str,
) -> Result<(), ApiError> {
    let from = format!("{ANNOTATIONS}{removed}");
    let to = format!("{ANNOTATIONS}{kept}");
    let users: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT user_id FROM user_pref WHERE key IN (?,?)")
            .bind(&from)
            .bind(&to)
            .fetch_all(&mut *db)
            .await
            .map_err(db_error)?;
    for user in &users {
        for book in [removed, kept] {
            annotations::migrate_in(db, user, book).await?;
        }
    }
    let leftovers: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT r.user_id,r.value,k.value FROM user_pref r
         LEFT JOIN user_pref k ON k.user_id=r.user_id AND k.key=?2
         WHERE r.key=?1",
    )
    .bind(&from)
    .bind(&to)
    .fetch_all(&mut *db)
    .await
    .map_err(db_error)?;
    for (user, source, target) in leftovers {
        let value = match target {
            None => source,
            Some(target) => match merge_annotations(&target, &source) {
                Some(merged) => merged,
                None => continue,
            },
        };
        sqlx::query(
            "INSERT INTO user_pref(user_id,key,value) VALUES(?1,?2,?3)
             ON CONFLICT(user_id,key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
        )
        .bind(&user)
        .bind(&to)
        .bind(value)
        .execute(&mut *db)
        .await
        .map_err(db_error)?;
        sqlx::query("DELETE FROM user_pref WHERE user_id=? AND key=?")
            .bind(&user)
            .bind(&from)
            .execute(&mut *db)
            .await
            .map_err(db_error)?;
    }
    // An id known on both copies keeps the kept copy's entry.
    for sql in [
        "UPDATE OR IGNORE epub_annotation SET book_id=?2 WHERE book_id=?1",
        "DELETE FROM epub_annotation WHERE book_id=?1",
    ] {
        sqlx::query(sql)
            .bind(removed)
            .bind(kept)
            .execute(&mut *db)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

fn merge_annotations(target: &str, source: &str) -> Option<String> {
    let mut merged: Vec<Value> = serde_json::from_str(target).ok()?;
    let source: Vec<Value> = serde_json::from_str(source).ok()?;
    for item in source {
        if !merged.iter().any(|known| known["id"] == item["id"]) {
            merged.push(item);
        }
    }
    serde_json::to_string(&merged).ok()
}

/// The kept copy takes over the position, unless the list already has it.
async fn move_readlists(
    db: &mut SqliteConnection,
    removed: &str,
    kept: &str,
) -> sqlx::Result<Vec<Event>> {
    let lists: Vec<String> =
        sqlx::query_scalar("SELECT readlist_id FROM readlist_book WHERE book_id=?")
            .bind(removed)
            .fetch_all(&mut *db)
            .await?;
    sqlx::query("UPDATE OR IGNORE readlist_book SET book_id=?2 WHERE book_id=?1")
        .bind(removed)
        .bind(kept)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM readlist_book WHERE book_id=?")
        .bind(removed)
        .execute(&mut *db)
        .await?;
    let mut events = Vec::new();
    for id in lists {
        sqlx::query(
            "UPDATE readlist SET
               book_count=(SELECT count(*) FROM readlist_book WHERE readlist_id=readlist.id),
               updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
        )
        .bind(&id)
        .execute(&mut *db)
        .await?;
        let members = komga_metadata::group_members(&mut *db, false, &id).await?;
        events.push(Event::group(Change::Changed, false, &id, &members));
    }
    Ok(events)
}
