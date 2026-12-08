use crate::tree::select_series_cover;
use sqlx::{FromRow, SqlitePool};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverSource {
    Sidecar(PathBuf),
    Epub { book_id: String },
    Page { book_id: String, page_number: u32 },
}

pub(crate) async fn book_cover(
    reader: &SqlitePool,
    book_id: &str,
) -> sqlx::Result<Option<CoverSource>> {
    let choice: Option<BookCover> = sqlx::query_as(
        "SELECT b.id,a.path,EXISTS(SELECT 1 FROM book_page WHERE book_id=b.id AND page_number=1) AS first_page,
                EXISTS(SELECT 1 FROM epub_extension e WHERE e.book_id=b.id AND e.cover_name IS NOT NULL) AS epub_cover,
                0 AS completed
         FROM book b LEFT JOIN book_artwork a ON a.book_id=b.id
         WHERE b.id=? AND b.deleted_at IS NULL",
    )
    .bind(book_id)
    .fetch_optional(reader)
    .await?;
    Ok(choice.as_ref().and_then(BookCover::source))
}

pub(crate) async fn series_cover(
    reader: &SqlitePool,
    series_id: &str,
    user_id: Option<&str>,
) -> sqlx::Result<Option<CoverSource>> {
    Ok(
        match series_cover_choice(reader, series_id, user_id, true).await? {
            Some(SeriesCoverChoice::Sidecar(path)) => Some(CoverSource::Sidecar(path)),
            Some(SeriesCoverChoice::Book(book)) => book.source(),
            None => None,
        },
    )
}

pub(crate) async fn series_cover_book(
    reader: &SqlitePool,
    series_id: &str,
    user_id: &str,
) -> sqlx::Result<Option<String>> {
    Ok(
        match series_cover_choice(reader, series_id, Some(user_id), false).await? {
            Some(SeriesCoverChoice::Book(book)) => Some(book.id),
            _ => None,
        },
    )
}

enum SeriesCoverChoice {
    Sidecar(PathBuf),
    Book(BookCover),
}

async fn series_cover_choice(
    reader: &SqlitePool,
    series_id: &str,
    user_id: Option<&str>,
    prefer_sidecar: bool,
) -> sqlx::Result<Option<SeriesCoverChoice>> {
    let mut tx = reader.begin().await?;
    let choice: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT l.series_cover, a.path FROM series s JOIN library l ON s.library_id=l.id
         LEFT JOIN series_artwork a ON a.series_id=s.id WHERE s.id=? AND s.deleted_at IS NULL",
    )
    .bind(series_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((preference, sidecar)) = choice else {
        return Ok(None);
    };
    if prefer_sidecar && let Some(path) = sidecar {
        return Ok(Some(SeriesCoverChoice::Sidecar(path.into())));
    }
    let books: Vec<BookCover> = sqlx::query_as(
        "SELECT b.id,a.path,EXISTS(SELECT 1 FROM book_page WHERE book_id=b.id AND page_number=1) AS first_page,
                EXISTS(SELECT 1 FROM epub_extension e WHERE e.book_id=b.id AND e.cover_name IS NOT NULL) AS epub_cover,
                COALESCE(p.completed,0) AS completed
         FROM book b LEFT JOIN book_metadata m ON m.book_id=b.id
         LEFT JOIN book_artwork a ON a.book_id=b.id
         LEFT JOIN read_progress p ON p.book_id=b.id AND p.user_id=?
         WHERE b.series_id=? AND b.deleted_at IS NULL
         ORDER BY COALESCE(m.number_sort,b.number),b.number,b.id",
    )
    .bind(user_id)
    .bind(series_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(
        select_series_cover(&books, &preference, |book| book.completed)
            .cloned()
            .map(SeriesCoverChoice::Book),
    )
}

#[derive(Clone, FromRow)]
struct BookCover {
    id: String,
    path: Option<String>,
    first_page: bool,
    epub_cover: bool,
    completed: bool,
}

impl BookCover {
    fn source(&self) -> Option<CoverSource> {
        self.path.as_ref().map_or_else(
            || {
                if self.epub_cover {
                    return Some(CoverSource::Epub {
                        book_id: self.id.clone(),
                    });
                }
                self.first_page.then(|| CoverSource::Page {
                    book_id: self.id.clone(),
                    page_number: 1,
                })
            },
            |path| Some(CoverSource::Sidecar(path.into())),
        )
    }
}
