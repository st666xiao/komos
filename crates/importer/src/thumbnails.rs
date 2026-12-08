use anyhow::{Context, Result};
use komga_db::custom_thumbnail::{CustomThumbnail, PendingThumbnail};
use sqlx::SqliteConnection;
use std::path::Path;

pub(super) const IMPORT_VERSION: i64 = 2;

#[derive(sqlx::FromRow)]
struct LegacyThumbnail {
    serial: i64,
    thumbnail: Vec<u8>,
    #[sqlx(flatten)]
    metadata: CustomThumbnail,
}

pub(super) async fn import(
    db: &mut SqliteConnection,
    data_dir: &Path,
    files: &mut Vec<PendingThumbnail>,
    from_version: i64,
) -> Result<()> {
    for (introduced, kind, table, owner) in [
        (1, "collection", "thumbnail_collection", "collection_id"),
        (1, "readlist", "thumbnail_readlist", "readlist_id"),
        (2, "book", "thumbnail_book", "book_id"),
        (2, "series", "thumbnail_series", "series_id"),
    ] {
        if from_version >= introduced {
            continue;
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM legacy.sqlite_schema WHERE type='table' AND name=? COLLATE NOCASE)",
        ).bind(table).fetch_one(&mut *db).await?;
        if !exists {
            continue;
        }
        let stmt = format!(
            "SELECT t.rowid AS serial, t.id, '{kind}' AS owner_kind, t.{owner} AS owner_id,
                t.thumbnail, t.type, t.selected, t.media_type, t.file_size, t.width, t.height,
                t.created_date AS created_at, t.last_modified_date AS updated_at
             FROM legacy.{table} t JOIN main.{kind} g ON g.id=t.{owner}
             WHERE t.rowid>=? AND t.type='USER_UPLOADED' AND t.thumbnail IS NOT NULL
             ORDER BY t.rowid LIMIT 1"
        );
        let mut next = i64::MIN;
        // Only one legacy BLOB is resident at a time, even for a large catalog.
        while let Some(row) = sqlx::query_as::<_, LegacyThumbnail>(&stmt)
            .bind(next)
            .fetch_optional(&mut *db)
            .await?
        {
            let mut metadata = row.metadata;
            // Older rows can predate the metadata backfill. Keep the file length usable.
            metadata.file_size = row.thumbnail.len() as i64;
            if metadata.media_type.is_empty()
                && let Some(header) = komga_archive::probe_image_reader(row.thumbnail.as_slice())?
            {
                metadata.media_type = header.image.media_type.to_owned();
            }
            files.push(
                metadata
                    .write(data_dir, &row.thumbnail)
                    .context("writing imported thumbnail")?,
            );
            metadata.insert(db).await?;
            let Some(following) = row.serial.checked_add(1) else {
                break;
            };
            next = following;
        }
    }
    Ok(())
}
