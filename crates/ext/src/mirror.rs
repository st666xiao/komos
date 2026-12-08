use crate::Error;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::BTreeMap;

pub type Ratings = BTreeMap<String, BookRating>;

#[derive(Debug, Deserialize, Serialize)]
pub struct BookRating {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eh: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eh_fav: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dl: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dl_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub w: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub w2: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ba: Option<i64>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct DisplayTitles {
    pub version: String,
    pub books: BTreeMap<String, DisplayTitle>,
    pub series: BTreeMap<String, DisplayTitle>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct DisplayTitle {
    pub zh: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_book: Option<String>,
}

const RATING_INPUT: &str = "
WITH incoming AS MATERIALIZED (
    SELECT b.id AS book_id, 'ehentai' AS source,
           json_extract(j.value, '$.eh') AS score,
           json_extract(j.value, '$.eh_fav') AS fav_count,
           NULL AS sales
    FROM json_each(?) j JOIN book b ON b.id=j.key
    WHERE score IS NOT NULL OR fav_count IS NOT NULL
    UNION ALL
    SELECT b.id, 'dlsite', json_extract(j.value, '$.dl'), NULL,
           json_extract(j.value, '$.dl_count')
    FROM json_each(?) j JOIN book b ON b.id=j.key
    WHERE json_extract(j.value, '$.dl') IS NOT NULL OR json_extract(j.value, '$.dl_count') IS NOT NULL
)
";

const TITLE_INPUT: &str = "
WITH incoming AS MATERIALIZED (
    SELECT 'book' AS entity, b.id AS target_id, json_extract(j.value, '$.zh') AS title,
           json_extract(j.value, '$.source') AS source
    FROM json_each(?) j JOIN book b ON b.id=j.key
    UNION ALL
    SELECT 'series', s.id, json_extract(j.value, '$.zh'), json_extract(j.value, '$.source')
    FROM json_each(?) j JOIN series s ON s.id=j.key
)
";

/// Reconcile both complete snapshots in a single transaction. Failed or partial
/// responses are rejected before this function is called. Unchanged display
/// titles do not cause index rebuilds, and stale bindings are removed.
pub async fn mirror(
    pool: &SqlitePool,
    ratings: &Ratings,
    titles: &DisplayTitles,
) -> Result<(), Error> {
    let ratings = serde_json::to_string(ratings).map_err(|_| Error::InvalidJson)?;
    let books = serde_json::to_string(&titles.books).map_err(|_| Error::InvalidJson)?;
    let series = serde_json::to_string(&titles.series).map_err(|_| Error::InvalidJson)?;
    let mut tx = pool.begin().await?;
    sqlx::query(&format!(
        "{RATING_INPUT}
         DELETE FROM ext_rating AS old WHERE old.source IN ('ehentai', 'dlsite')
         AND NOT EXISTS (
             SELECT 1 FROM incoming i WHERE i.book_id=old.book_id AND i.source=old.source
         )"
    ))
    .bind(&ratings)
    .bind(&ratings)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&format!(
        "{RATING_INPUT}
         INSERT INTO ext_rating(book_id,source,score,fav_count,sales,fetched_at)
         SELECT book_id,source,score,fav_count,sales,strftime('%Y-%m-%dT%H:%M:%fZ','now')
         FROM incoming WHERE true
         ON CONFLICT(book_id,source) DO UPDATE SET score=excluded.score,
           fav_count=excluded.fav_count, sales=excluded.sales, fetched_at=excluded.fetched_at
         WHERE score IS NOT excluded.score OR fav_count IS NOT excluded.fav_count
               OR sales IS NOT excluded.sales"
    ))
    .bind(&ratings)
    .bind(&ratings)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&format!(
        "{TITLE_INPUT}
         DELETE FROM display_title AS old WHERE old.entity IN ('book','series') AND NOT EXISTS (
            SELECT 1 FROM incoming i WHERE i.entity=old.entity AND i.target_id=old.target_id
         )"
    ))
    .bind(&books)
    .bind(&series)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&format!(
        "{TITLE_INPUT}
         INSERT INTO display_title(entity,target_id,title,source)
         SELECT entity,target_id,title,source FROM incoming WHERE true
         ON CONFLICT(entity,target_id) DO UPDATE SET title=excluded.title, source=excluded.source
         WHERE title IS NOT excluded.title OR source IS NOT excluded.source"
    ))
    .bind(&books)
    .bind(&series)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}
