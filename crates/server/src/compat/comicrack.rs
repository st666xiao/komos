use super::{bad_request, catalog, db_error, json_error, multipart};
use crate::{auth::CurrentUser, error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Multipart, State, multipart::MultipartRejection},
    http::HeaderMap,
};
use quick_xml::{Reader, events::Event};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
struct ReadingList {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "Books", default)]
    books: BookList,
}

#[derive(Default, Deserialize)]
struct BookList {
    #[serde(rename = "Book", default)]
    books: Vec<Book>,
}

#[derive(Deserialize)]
struct Book {
    #[serde(rename = "@Series", alias = "Series")]
    series: Option<String>,
    #[serde(rename = "@Number", alias = "Number")]
    number: Option<String>,
    #[serde(rename = "@Volume", alias = "Volume")]
    volume: Option<String>,
}

#[derive(Serialize)]
struct BookRequest {
    series: Vec<String>,
    number: String,
}

#[derive(sqlx::FromRow)]
struct Match {
    index: i64,
    series_id: String,
    series_title: String,
    release_date: Option<String>,
    book_id: String,
    number: String,
    title: String,
}

pub(super) async fn match_list(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    upload: Result<Multipart, MultipartRejection>,
) -> Result<Json<Value>, multipart::UploadError> {
    current.require_admin()?;
    let (bytes, _) = multipart::file(upload, &headers, Some(true)).await?;
    let (name, requests) = parse(&bytes)?;
    Ok(Json(
        find_matches(&state, &current.user, name, requests).await?,
    ))
}

fn parse(bytes: &[u8]) -> Result<(String, Vec<BookRequest>), ApiError> {
    // The reader never loads external entities. Reject the entire DOCTYPE before
    // deserializing so neither external nor internal entity declarations are accepted.
    let mut reader = Reader::from_reader(bytes);
    let mut depth = 0usize;
    let mut root_seen = false;
    loop {
        match reader.read_event() {
            Ok(Event::DocType(_)) | Err(_) => return Err(bad_request("ERR_1015")),
            Ok(Event::Start(_) | Event::Empty(_)) if depth == 0 && root_seen => {
                return Err(bad_request("ERR_1015"));
            }
            Ok(Event::Start(_)) => {
                root_seen = true;
                depth += 1;
            }
            Ok(Event::Empty(_)) if depth == 0 => root_seen = true,
            Ok(Event::End(_)) if depth == 0 => return Err(bad_request("ERR_1015")),
            Ok(Event::End(_)) => depth -= 1,
            Ok(Event::CData(_) | Event::GeneralRef(_)) if depth == 0 => {
                return Err(bad_request("ERR_1015"));
            }
            Ok(Event::Text(text))
                if depth == 0 && !text.bytes().all(|byte| byte.is_ascii_whitespace()) =>
            {
                return Err(bad_request("ERR_1015"));
            }
            Ok(Event::Eof) => break,
            _ => {}
        }
    }
    if !root_seen || depth != 0 {
        return Err(bad_request("ERR_1015"));
    }
    let list: ReadingList =
        quick_xml::de::from_reader(bytes).map_err(|_| bad_request("ERR_1015"))?;
    let name = list
        .name
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| bad_request("ERR_1030"))?;
    if list.books.books.is_empty() {
        return Err(bad_request("ERR_1029"));
    }
    let requests = list
        .books
        .books
        .into_iter()
        .map(|book| {
            let series = book
                .series
                .filter(|series| !series.trim().is_empty())
                .ok_or_else(|| bad_request("ERR_1031"))?;
            let number = book.number.ok_or_else(|| bad_request("ERR_1031"))?;
            let volume: Option<i32> = book
                .volume
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::parse)
                .transpose()
                .map_err(|_| bad_request("ERR_1015"))?;
            let mut names = Vec::with_capacity(2);
            if let Some(volume) = volume.filter(|volume| *volume != 1) {
                names.push(format!("{series} ({volume})"));
            }
            names.push(series);
            Ok(BookRequest {
                series: names,
                number: number.trim().to_owned(),
            })
        })
        .collect::<Result<_, ApiError>>()?;
    Ok((name, requests))
}

async fn find_matches(
    state: &AppState,
    user: &komga_core::AuthUser,
    name: String,
    requests: Vec<BookRequest>,
) -> Result<Value, ApiError> {
    let mut tx = state.pools.reader.begin().await.map_err(db_error)?;
    let existing: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM readlist WHERE name=? COLLATE NOCASE)")
            .bind(&name)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    let input = serde_json::to_string(&requests).map_err(json_error)?;
    let books: Vec<Match> = catalog::scoped(user)
        .push(" SELECT request.key AS 'index', s.series_id, s.title AS series_title, a.release_date,
                       m.book_id, m.number, m.title FROM json_each(")
        .push_bind(input)
        .push(
            ") request JOIN json_each(request.value,'$.series') names
             JOIN series_metadata s ON s.title=names.value COLLATE NOCASE
             JOIN series_scope allowed ON allowed.id=s.series_id
             JOIN book b ON b.series_id=s.series_id
             JOIN book_metadata m ON m.book_id=b.id
               AND ltrim(m.number,'0')=ltrim(json_extract(request.value,'$.number'),'0') COLLATE NOCASE
             LEFT JOIN series_book_metadata_aggregation a ON a.series_id=s.series_id
             CROSS JOIN viewer v WHERE ",
        )
        .push(catalog::BOOK_LIBRARY_ACCESS)
        .push(" ORDER BY request.key,s.series_id,m.book_id")
        .build_query_as()
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;

    let mut books = books.into_iter().peekable();
    let matches: Vec<_> = requests.into_iter().enumerate().map(|(index, request)| {
        let mut series_matches = Vec::new();
        while books.peek().is_some_and(|book| book.index == index as i64) {
            let first = books.next().expect("match for this request");
            let series = json!({"seriesId": first.series_id, "title": first.series_title, "releaseDate": first.release_date});
            let mut book_matches = vec![book_dto(&first)];
            while books.peek().is_some_and(|book| book.index == index as i64 && book.series_id == first.series_id) {
                book_matches.push(book_dto(&books.next().expect("match for this series")));
            }
            series_matches.push(json!({"series": series, "books": book_matches}));
        }
        json!({"request": request, "matches": series_matches})
    }).collect();
    Ok(
        json!({"readListMatch": {"name": name, "errorCode": if existing { "ERR_1009" } else { "" }},
        "requests": matches, "errorCode": ""}),
    )
}

fn book_dto(book: &Match) -> Value {
    json!({"bookId": book.book_id, "number": book.number, "title": book.title})
}
