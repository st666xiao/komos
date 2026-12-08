use super::{Client, segment};
use crate::compat::{db_error, missing};
use crate::error::ApiError;
use serde_json::{Value, json};
use sqlx::SqliteConnection;

const DUMMY_ID: &str = "00000000-0000-0000-0000-000000000001";

#[derive(sqlx::FromRow)]
struct Book {
    cover: Option<String>,
    title: String,
    summary: String,
    isbn: String,
    language: String,
    publisher: String,
    series_id: String,
    series_title: String,
    number: String,
    number_sort: f64,
    publication: String,
    oneshot: bool,
    kepub: bool,
    fixed: bool,
    size: i64,
    authors: String,
}

pub(super) async fn book(
    db: &mut SqliteConnection,
    client: &Client,
    id: &str,
) -> Result<Value, ApiError> {
    let book: Book = sqlx::query_as(
        "SELECT kt.thumbnail_id AS cover,bm.title,bm.summary,bm.isbn,sm.language,sm.publisher,
                b.series_id,sm.title AS series_title,bm.number,bm.number_sort,
                coalesce(bm.release_date || 'T00:00:00Z',bm.created_at) AS publication,b.oneshot,
                coalesce(m.epub_is_kepub,0) AS kepub,
                coalesce(json_extract(e.payload,'$.isFixedLayout'),0) AS fixed,b.file_size AS size,
                (SELECT json_group_array(name) FROM
                 (SELECT name FROM book_author WHERE book_id=b.id ORDER BY ord,name)) AS authors
         FROM book b JOIN book_metadata bm ON bm.book_id=b.id
         JOIN series_metadata sm ON sm.series_id=b.series_id
         LEFT JOIN media m ON m.book_id=b.id LEFT JOIN epub_extension e ON e.book_id=b.id
         LEFT JOIN kobo_thumbnail kt ON kt.book_id=b.id WHERE b.id=?",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;

    let mut dto = base(id, &book.title, book.cover.as_deref());
    let authors: Vec<String> =
        serde_json::from_str(&book.authors).map_err(crate::compat::json_error)?;
    let (format, convert) = if book.fixed {
        ("EPUB3FL", false)
    } else if book.kepub {
        ("KEPUB", false)
    } else if client.can_convert {
        ("KEPUB", true)
    } else {
        ("EPUB3", false)
    };
    let fields = dto.as_object_mut().expect("base metadata is an object");
    fields.extend([
        ("Contributors".to_owned(), json!(authors)),
        (
            "ContributorRoles".to_owned(),
            json!(
                authors
                    .iter()
                    .map(|name| json!({"Name": name}))
                    .collect::<Vec<_>>()
            ),
        ),
        (
            "Description".to_owned(),
            json!(if book.summary.is_empty() {
                " "
            } else {
                &book.summary
            }),
        ),
        (
            "Language".to_owned(),
            json!(if book.language.trim().is_empty() {
                "en".to_owned()
            } else {
                book.language.chars().take(2).collect()
            }),
        ),
        ("PublicationDate".to_owned(), json!(book.publication)),
        (
            "Publisher".to_owned(),
            json!({"Name": book.publisher, "Imprint": ""}),
        ),
        (
            "DownloadUrls".to_owned(),
            json!([{
                "DrmType": "None", "Format": format, "Size": book.size, "Platform": "Generic",
                "Url": client.url(&format!("books/{}/file/epub?convert_kepub={convert}", segment(id))),
            }]),
        ),
    ]);
    if !book.isbn.trim().is_empty() {
        dto["Isbn"] = json!(book.isbn);
    }
    if !book.oneshot {
        dto["Series"] = json!({
            "Id": book.series_id, "Name": book.series_title,
            "Number": book.number, "NumberFloat": book.number_sort,
        });
    }
    Ok(dto)
}

pub(super) fn removed(id: &str) -> Value {
    base(id, id, Some(id))
}

fn base(id: &str, title: &str, cover: Option<&str>) -> Value {
    let mut dto = json!({
        "Categories": [DUMMY_ID], "ContributorRoles": [], "Contributors": [],
        "CrossRevisionId": id, "CurrentDisplayPrice": {"CurrencyCode":"USD","TotalAmount":0},
        "CurrentLoveDisplayPrice": {"TotalAmount":0}, "DownloadUrls": [], "EntitlementId": id,
        "ExternalIds": [], "Genre": DUMMY_ID, "IsEligibleForKoboLove": false, "IsInternetArchive": false,
        "IsPreOrder": false, "IsSocialEnabled": true, "Language": "en", "PhoneticPronunciations": {},
        "RevisionId": id, "Title": title, "WorkId": id,
    });
    if let Some(cover) = cover {
        dto["CoverImageId"] = json!(cover);
    }
    dto
}

pub(super) fn empty_reading_state(id: &str, created: &str) -> Value {
    json!({
        "Created": created, "CurrentBookmark": {"LastModified": created},
        "EntitlementId": id, "LastModified": created, "PriorityTimestamp": created,
        "Statistics": {"LastModified": created},
        "StatusInfo": {"LastModified": created, "Status": "ReadyToRead", "TimesStartedReading": 0},
    })
}
