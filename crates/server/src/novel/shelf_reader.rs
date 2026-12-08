use crate::{
    compat::db_error,
    error::ApiError,
    novel::{
        bad_req as bad_request, not_found as missing, purify,
        sources::{SourceRow, hydrate_source_login, load_source_by_id, load_source_by_url},
        tasks::{
            FetchChapterRequest, chapter_cache_abs_path, fetch_and_cache_chapter,
            spawn_prefetch_next_chapters, unix_now_ms,
        },
        title_match::{self, TitleMatchKind},
        toc_check::{
            TocCheck, TocCheckFailure, TocVerdict, check_toc, find_chapter_in_toc,
            normalize_chapter_title, sanitize_fetch_error,
        },
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    body::Body,
    extract::{Multipart, Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::stream;
use komga_core::{AppError, AuthUser};
use komga_legado::{
    Book, BookChapter, BookInfoContext, ContentContext, ExecutionBudget, RequestContext,
    RequestPriority, SearchContext, TocContext, with_request_context,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::{mpsc, watch};

const MAX_TXT_UPLOAD_BYTES: usize = 64 * 1024 * 1024;
const SWAP_TOC_CACHE_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub(crate) struct SwapTocCacheKey {
    user_id: String,
    book_id: String,
    source_url: String,
    book_url: String,
}

#[derive(Clone)]
pub(crate) struct SwapTocCacheEntry {
    info: Book,
    chapters: Vec<BookChapter>,
    cached_at: Instant,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CacheAheadStatus {
    pub(crate) running: bool,
    pub(crate) total: usize,
    pub(crate) completed: usize,
    pub(crate) failed: usize,
}

#[derive(Debug, Clone, FromRow)]
struct BookRow {
    id: String,
    user_id: String,
    kind: String,
    source_url: Option<String>,
    source_name: String,
    book_url: String,
    toc_url: Option<String>,
    local_file_path: Option<String>,
    local_encoding: Option<String>,
    title: String,
    author: String,
    cover_url: Option<String>,
    intro: Option<String>,
    tags_json: String,
    word_count: Option<String>,
    latest_chapter_title: Option<String>,
    total_chapters: i64,
    unread_new_chapters: i64,
    variable: Option<String>,
    added_at: String,
    updated_at: String,
    last_checked_at: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
struct ChapterRow {
    chapter_index: i64,
    title: String,
    chapter_url: String,
    volume_name: Option<String>,
    is_volume: bool,
    is_vip: bool,
    is_pay: bool,
    byte_start: Option<i64>,
    byte_end: Option<i64>,
    is_cached: bool,
    cache_path: Option<String>,
    cache_bytes: i64,
    cache_accessed_at: i64,
    purify_removed_count: i64,
}

#[derive(Debug, Clone, FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressRow {
    chapter_index: i64,
    chapter_title: String,
    chapter_offset: i64,
    updated_at: String,
}

async fn load_user_book(
    state: &AppState,
    user_id: &str,
    book_id: &str,
) -> Result<BookRow, ApiError> {
    sqlx::query_as::<_, BookRow>(
        "SELECT id, user_id, kind, source_url, source_name, book_url, toc_url,
                local_file_path, local_encoding, title, author, cover_url, intro,
                tags_json, word_count, latest_chapter_title, total_chapters,
                unread_new_chapters, variable, added_at, updated_at, last_checked_at
         FROM novel_book WHERE id = ? AND user_id = ?",
    )
    .bind(book_id)
    .bind(user_id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?
    .ok_or_else(|| missing("Novel book not found"))
}

async fn book_json(state: &AppState, book: &BookRow) -> Result<Value, ApiError> {
    let progress = sqlx::query_as::<_, ProgressRow>(
        "SELECT chapter_index, chapter_title, chapter_offset, updated_at
         FROM novel_read_progress WHERE user_id = ? AND book_id = ?",
    )
    .bind(&book.user_id)
    .bind(&book.id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let cached_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM novel_chapter WHERE book_id = ? AND is_cached = 1",
    )
    .bind(&book.id)
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let tags: Value = serde_json::from_str(&book.tags_json).unwrap_or_else(|_| json!([]));
    Ok(json!({
        "id": book.id,
        "kind": book.kind,
        "sourceUrl": book.source_url,
        "sourceName": book.source_name,
        "bookUrl": book.book_url,
        "tocUrl": book.toc_url,
        "localEncoding": book.local_encoding,
        "title": book.title,
        "author": book.author,
        "coverUrl": book.cover_url,
        "intro": book.intro,
        "tags": tags,
        "wordCount": book.word_count,
        "latestChapterTitle": book.latest_chapter_title,
        "totalChapters": book.total_chapters,
        "unreadNewChapters": book.unread_new_chapters,
        "cachedCount": cached_count,
        "progress": progress,
        "addedAt": book.added_at,
        "updatedAt": book.updated_at,
        "lastCheckedAt": book.last_checked_at,
    }))
}

async fn resolve_source(
    state: &AppState,
    source_id: Option<&str>,
    source_url: Option<&str>,
) -> Result<SourceRow, ApiError> {
    if let Some(id) = source_id.map(str::trim).filter(|s| !s.is_empty()) {
        return load_source_by_id(state, id).await;
    }
    if let Some(url) = source_url.map(str::trim).filter(|s| !s.is_empty()) {
        return load_source_by_url(state, url)
            .await?
            .ok_or_else(|| missing("Book source not found"));
    }
    Err(bad_request("必须指定 sourceId 或 sourceUrl"))
}

#[derive(Deserialize)]
pub(crate) struct ShelfListQuery {
    #[serde(default = "default_sort")]
    sort: String,
}

fn default_sort() -> String {
    "recent".into()
}

pub(crate) async fn list_shelf(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(query): Query<ShelfListQuery>,
) -> Result<Json<Value>, ApiError> {
    let order_by = match query.sort.as_str() {
        "updated" => "b.unread_new_chapters DESC, b.updated_at DESC",
        "title" => "b.title COLLATE KOMGA_SORT ASC",
        _ => "COALESCE(p.updated_at, b.updated_at) DESC",
    };
    let sql = format!(
        "SELECT b.id, b.user_id, b.kind, b.source_url, b.source_name, b.book_url, b.toc_url,
                b.local_file_path, b.local_encoding, b.title, b.author, b.cover_url, b.intro,
                b.tags_json, b.word_count, b.latest_chapter_title, b.total_chapters,
                b.unread_new_chapters, b.variable, b.added_at, b.updated_at, b.last_checked_at
         FROM novel_book b
         LEFT JOIN novel_read_progress p ON p.book_id = b.id AND p.user_id = b.user_id
         WHERE b.user_id = ?
         ORDER BY {order_by}"
    );
    let rows = sqlx::query_as::<_, BookRow>(&sql)
        .bind(&user.id)
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(book_json(&state, row).await?);
    }
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BookTargetBody {
    source_id: Option<String>,
    source_url: Option<String>,
    book_url: String,
    name: Option<String>,
    author: Option<String>,
    cover_url: Option<String>,
    intro: Option<String>,
    toc_url: Option<String>,
}

pub(crate) async fn add_to_shelf(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<BookTargetBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let book_url = body.book_url.trim().to_owned();
    if book_url.is_empty() {
        return Err(bad_request("bookUrl 不能为空"));
    }
    let src_row = resolve_source(
        &state,
        body.source_id.as_deref(),
        body.source_url.as_deref(),
    )
    .await?;

    if let Some(existing) = sqlx::query_as::<_, BookRow>(
        "SELECT id, user_id, kind, source_url, source_name, book_url, toc_url,
                local_file_path, local_encoding, title, author, cover_url, intro,
                tags_json, word_count, latest_chapter_title, total_chapters,
                unread_new_chapters, variable, added_at, updated_at, last_checked_at
         FROM novel_book WHERE user_id = ? AND kind = 'network' AND source_url = ? AND book_url = ?",
    )
    .bind(&user.id)
    .bind(&src_row.source_url)
    .bind(&book_url)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?
    {
        return Ok((StatusCode::OK, Json(json!({ "book": book_json(&state, &existing).await? }))));
    }

    let source = src_row.parse_book_source()?;
    hydrate_source_login(&state, &source).await;

    let info = state
        .novel
        .engine
        .book_info(
            &source,
            &BookInfoContext {
                book_url: book_url.clone(),
                name: body.name.clone(),
                author: body.author.clone(),
                variable: None,
            },
        )
        .await
        .map_err(|e| bad_request(format!("获取书籍详情失败: {e}")))?;

    let toc_url = info.toc_url.clone().or(body.toc_url.clone());
    let chapters = state
        .novel
        .engine
        .toc(
            &source,
            &TocContext {
                book_url: book_url.clone(),
                toc_url: toc_url.clone(),
                book_name: Some(info.name.clone()),
                variable: None,
            },
        )
        .await
        .map_err(|e| bad_request(format!("获取目录失败: {e}")))?;

    let info_title = title_match::clean_book_field(&info.name);
    let body_title = body
        .name
        .as_deref()
        .map(title_match::clean_book_field)
        .filter(|s| !s.is_empty());
    let title = if !info_title.is_empty() {
        info_title
    } else {
        body_title.unwrap_or_else(|| "未命名小说".into())
    };
    let info_author = title_match::clean_author_field(&info.author);
    let body_author = body
        .author
        .as_deref()
        .map(title_match::clean_author_field)
        .filter(|s| !s.is_empty());
    let author = if !info_author.is_empty() {
        info_author
    } else {
        body_author.unwrap_or_default()
    };
    let author = state
        .novel
        .recent_searches
        .corrected_author(&title, &author, &chapters)
        .unwrap_or(author);
    let cover_url = info.cover_url.or(body.cover_url);
    let intro = info.intro.or(body.intro);
    let latest_chapter = chapters
        .iter()
        .rev()
        .find(|c| !c.is_volume)
        .map(|c| c.title.clone())
        .or(info.latest_chapter_title);
    let tags: Vec<String> = info
        .kind
        .as_deref()
        .map(|k| {
            k.split([',', '，', ' '])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let tags_json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".into());
    let total_chapters = chapters.len() as i64;
    let book_id = state.tsid.next_id();

    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    sqlx::query(
        "INSERT INTO novel_book (
            id, user_id, kind, source_url, source_name, book_url, toc_url,
            title, author, cover_url, intro, tags_json, word_count,
            latest_chapter_title, total_chapters, last_checked_at
         ) VALUES (?, ?, 'network', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
    )
    .bind(&book_id)
    .bind(&user.id)
    .bind(&src_row.source_url)
    .bind(&src_row.name)
    .bind(&book_url)
    .bind(&toc_url)
    .bind(&title)
    .bind(&author)
    .bind(&cover_url)
    .bind(&intro)
    .bind(&tags_json)
    .bind(&info.word_count)
    .bind(&latest_chapter)
    .bind(total_chapters)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;

    let mut current_vol: Option<String> = None;
    for (idx, ch) in chapters.iter().enumerate() {
        if ch.is_volume {
            current_vol = Some(ch.title.clone());
        }
        sqlx::query(
            "INSERT INTO novel_chapter (
                book_id, chapter_index, title, chapter_url, volume_name, is_volume, is_vip, is_pay
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&book_id)
        .bind(idx as i64)
        .bind(&ch.title)
        .bind(&ch.url)
        .bind(&current_vol)
        .bind(ch.is_volume)
        .bind(ch.is_vip)
        .bind(ch.is_pay)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;

    let created = load_user_book(&state, &user.id, &book_id).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "book": book_json(&state, &created).await? })),
    ))
}

pub(crate) async fn remove_from_shelf(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    sqlx::query("DELETE FROM novel_book WHERE id = ? AND user_id = ?")
        .bind(&book_id)
        .bind(&user.id)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;

    let cache_dir = state.config.novel_cache_dir().join(&book_id);
    let _ = tokio::fs::remove_dir_all(cache_dir).await;
    if let Some(rel) = book.local_file_path.as_deref() {
        let _ = tokio::fs::remove_file(state.config.novel_txt_dir().join(rel)).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn check_updates_now(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Value>, ApiError> {
    let updated = crate::novel::tasks::check_shelf_updates_for_user(&state, Some(&user.id))
        .await
        .map_err(|e| ApiError(komga_core::AppError::Internal(e.to_string())))?;
    Ok(Json(json!({
        "updatedBooks": updated,
        "updatedCount": updated.len(),
    })))
}

pub(crate) async fn upload_local_txt(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    mut mp: Multipart,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut filename: Option<String> = None;
    let mut title_override: Option<String> = None;
    let mut author_override: Option<String> = None;

    while let Some(field) = mp
        .next_field()
        .await
        .map_err(|_| bad_request("无效的 multipart 请求"))?
    {
        match field.name() {
            Some("file") => {
                filename = field.file_name().map(str::to_owned);
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|_| bad_request("读取 TXT 文件失败"))?;
                if bytes.len() > MAX_TXT_UPLOAD_BYTES {
                    return Err(bad_request("TXT 文件超过 64 MiB 上限"));
                }
                file_bytes = Some(bytes.to_vec());
            }
            Some("title") => {
                title_override = Some(
                    field
                        .text()
                        .await
                        .map_err(|_| bad_request("读取 title 失败"))?,
                );
            }
            Some("author") => {
                author_override = Some(
                    field
                        .text()
                        .await
                        .map_err(|_| bad_request("读取 author 失败"))?,
                );
            }
            _ => {}
        }
    }

    let bytes = file_bytes.ok_or_else(|| bad_request("缺少 TXT 文件"))?;
    let split = komga_legado::txt::split_txt(&bytes, &komga_legado::txt::default_txt_rules())
        .map_err(|e| bad_request(format!("TXT 分章失败: {e}")))?;

    let book_id = state.tsid.next_id();
    let rel_path = format!("{book_id}.txt");
    let txt_dir = state.config.novel_txt_dir();
    tokio::fs::create_dir_all(&txt_dir)
        .await
        .map_err(|e| ApiError(komga_core::AppError::Internal(e.to_string())))?;
    tokio::fs::write(txt_dir.join(&rel_path), &bytes)
        .await
        .map_err(|e| ApiError(komga_core::AppError::Internal(e.to_string())))?;

    let fallback_title = filename
        .as_deref()
        .and_then(|f| f.rsplit(['/', '\\']).next())
        .map(|f| {
            f.strip_suffix(".txt")
                .or_else(|| f.strip_suffix(".TXT"))
                .unwrap_or(f)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("本地 TXT")
        .to_owned();
    let title = title_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(fallback_title);
    let author = author_override
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let latest = split
        .chapters
        .iter()
        .rev()
        .find(|c| !c.is_volume)
        .map(|c| c.title.clone());
    let total_chapters = split.chapters.len() as i64;

    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    sqlx::query(
        "INSERT INTO novel_book (
            id, user_id, kind, source_name, local_file_path, local_encoding,
            title, author, latest_chapter_title, total_chapters
         ) VALUES (?, ?, 'local_txt', '本地 TXT', ?, ?, ?, ?, ?, ?)",
    )
    .bind(&book_id)
    .bind(&user.id)
    .bind(&rel_path)
    .bind(&split.encoding)
    .bind(&title)
    .bind(&author)
    .bind(&latest)
    .bind(total_chapters)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;

    let mut current_vol: Option<String> = None;
    for ch in &split.chapters {
        if ch.is_volume {
            current_vol = Some(ch.title.clone());
        }
        sqlx::query(
            "INSERT INTO novel_chapter (
                book_id, chapter_index, title, chapter_url, volume_name, is_volume, byte_start, byte_end
             ) VALUES (?, ?, ?, '', ?, ?, ?, ?)",
        )
        .bind(&book_id)
        .bind(ch.index as i64)
        .bind(&ch.title)
        .bind(&current_vol)
        .bind(ch.is_volume)
        .bind(ch.byte_start as i64)
        .bind(ch.byte_end as i64)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;

    let created = load_user_book(&state, &user.id, &book_id).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "book": book_json(&state, &created).await?,
            "encoding": split.encoding,
            "totalChapters": total_chapters,
        })),
    ))
}

pub(crate) async fn preview_book(
    State(state): State<AppState>,
    Json(body): Json<BookTargetBody>,
) -> Result<Json<Value>, ApiError> {
    let src_row = resolve_source(
        &state,
        body.source_id.as_deref(),
        body.source_url.as_deref(),
    )
    .await?;
    let source = src_row.parse_book_source()?;
    hydrate_source_login(&state, &source).await;

    let info = state
        .novel
        .engine
        .book_info(
            &source,
            &BookInfoContext {
                book_url: body.book_url.clone(),
                name: body.name.clone(),
                author: body.author.clone(),
                variable: None,
            },
        )
        .await
        .map_err(|e| bad_request(format!("获取书籍详情失败: {e}")))?;

    let chapters = state
        .novel
        .engine
        .toc(
            &source,
            &TocContext {
                book_url: body.book_url.clone(),
                toc_url: info.toc_url.clone().or(body.toc_url),
                book_name: Some(info.name.clone()),
                variable: None,
            },
        )
        .await
        .map_err(|e| bad_request(format!("获取目录失败: {e}")))?;

    Ok(Json(json!({
        "sourceId": src_row.id,
        "sourceName": src_row.name,
        "info": info,
        "chapters": chapters,
    })))
}

pub(crate) async fn get_book(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    Ok(Json(json!({ "book": book_json(&state, &book).await? })))
}

#[derive(Deserialize)]
pub(crate) struct TocQuery {
    #[serde(default)]
    refresh: bool,
    #[serde(default = "default_asc")]
    order: String,
}

fn default_asc() -> String {
    "asc".into()
}

pub(crate) async fn get_toc(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
    Query(query): Query<TocQuery>,
) -> Result<Json<Value>, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    if query.refresh
        && book.kind == "network"
        && let Some(source_url) = book.source_url.as_deref()
        && let Some(src_row) = load_source_by_url(&state, source_url).await?
    {
        let source = src_row.parse_book_source()?;
        hydrate_source_login(&state, &source).await;
        let chapters = state
            .novel
            .engine
            .toc(
                &source,
                &TocContext {
                    book_url: book.book_url.clone(),
                    toc_url: book.toc_url.clone(),
                    book_name: Some(book.title.clone()),
                    variable: book.variable.clone(),
                },
            )
            .await
            .map_err(|e| bad_request(format!("刷新目录失败: {e}")))?;
        replace_toc_preserving_cache(&state, &book.id, &chapters, false).await?;
    }

    let order_sql = if query.order == "desc" { "DESC" } else { "ASC" };
    let sql = format!(
        "SELECT chapter_index, title, chapter_url, volume_name, is_volume, is_vip, is_pay,
                byte_start, byte_end, is_cached, cache_path, cache_bytes, cache_accessed_at, purify_removed_count
         FROM novel_chapter WHERE book_id = ? ORDER BY chapter_index {order_sql}"
    );
    let rows = sqlx::query_as::<_, ChapterRow>(&sql)
        .bind(&book_id)
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let current_index: Option<i64> = sqlx::query_scalar(
        "SELECT chapter_index FROM novel_read_progress WHERE user_id = ? AND book_id = ?",
    )
    .bind(&user.id)
    .bind(&book_id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let items: Vec<Value> = rows
        .iter()
        .map(|ch| {
            let read_state = match current_index {
                Some(cur) if ch.chapter_index < cur => "read",
                Some(cur) if ch.chapter_index == cur => "current",
                _ => "unread",
            };
            json!({
                "index": ch.chapter_index,
                "title": ch.title,
                "volumeName": ch.volume_name,
                "isVolume": ch.is_volume,
                "isVip": ch.is_vip,
                "isPay": ch.is_pay,
                "isCached": ch.is_cached,
                "readState": read_state,
            })
        })
        .collect();

    Ok(Json(json!({
        "bookId": book.id,
        "totalChapters": rows.len(),
        "currentChapterIndex": current_index,
        "items": items,
    })))
}

async fn replace_toc_preserving_cache(
    state: &AppState,
    book_id: &str,
    new_chapters: &[BookChapter],
    match_by_title_first: bool,
) -> Result<(), ApiError> {
    let old_rows = sqlx::query_as::<_, ChapterRow>(
        "SELECT chapter_index, title, chapter_url, volume_name, is_volume, is_vip, is_pay,
                byte_start, byte_end, is_cached, cache_path, cache_bytes, cache_accessed_at, purify_removed_count
         FROM novel_chapter WHERE book_id = ?",
    )
    .bind(book_id)
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let mut by_title: HashMap<String, ChapterRow> = HashMap::new();
    let mut by_url: HashMap<String, ChapterRow> = HashMap::new();
    for row in old_rows {
        if row.is_cached {
            by_title
                .entry(normalize_chapter_title(&row.title))
                .or_insert_with(|| row.clone());
            if !row.chapter_url.is_empty() {
                by_url.entry(row.chapter_url.clone()).or_insert(row);
            }
        }
    }

    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    sqlx::query("DELETE FROM novel_chapter WHERE book_id = ?")
        .bind(book_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;

    let mut current_vol: Option<String> = None;
    let mut reused_paths = std::collections::HashSet::new();
    for (idx, ch) in new_chapters.iter().enumerate() {
        if ch.is_volume {
            current_vol = Some(ch.title.clone());
        }
        let cached_match = if match_by_title_first {
            by_title.get(&normalize_chapter_title(&ch.title))
        } else {
            by_url
                .get(&ch.url)
                .or_else(|| by_title.get(&normalize_chapter_title(&ch.title)))
        };
        let (is_cached, cache_path, cache_bytes, cache_accessed_at, purify_removed_count) =
            if let Some(m) = cached_match {
                if let Some(ref p) = m.cache_path {
                    reused_paths.insert(p.clone());
                }
                (
                    true,
                    m.cache_path.clone(),
                    m.cache_bytes,
                    m.cache_accessed_at,
                    m.purify_removed_count,
                )
            } else {
                (false, None, 0, 0, 0)
            };

        sqlx::query(
            "INSERT INTO novel_chapter (
                book_id, chapter_index, title, chapter_url, volume_name, is_volume, is_vip, is_pay,
                is_cached, cache_path, cache_bytes, cache_accessed_at, purify_removed_count
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(book_id)
        .bind(idx as i64)
        .bind(&ch.title)
        .bind(&ch.url)
        .bind(&current_vol)
        .bind(ch.is_volume)
        .bind(ch.is_vip)
        .bind(ch.is_pay)
        .bind(is_cached)
        .bind(&cache_path)
        .bind(cache_bytes)
        .bind(cache_accessed_at)
        .bind(purify_removed_count)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;

    let latest = new_chapters
        .iter()
        .rev()
        .find(|c| !c.is_volume)
        .map(|c| c.title.clone());
    sqlx::query(
        "UPDATE novel_book
         SET total_chapters = ?, latest_chapter_title = COALESCE(?, latest_chapter_title),
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE id = ?",
    )
    .bind(new_chapters.len() as i64)
    .bind(&latest)
    .bind(book_id)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;

    // Clean orphaned cache files not reused
    for (_, row) in by_url {
        if let Some(p) = row.cache_path
            && !reused_paths.contains(&p)
        {
            let _ = tokio::fs::remove_file(chapter_cache_abs_path(state, &p)).await;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub(crate) struct ChapterQuery {
    #[serde(default)]
    refresh: bool,
}

async fn load_chapter_row(
    state: &AppState,
    book_id: &str,
    index: i64,
) -> Result<ChapterRow, ApiError> {
    sqlx::query_as::<_, ChapterRow>(
        "SELECT chapter_index, title, chapter_url, volume_name, is_volume, is_vip, is_pay,
                byte_start, byte_end, is_cached, cache_path, cache_bytes, cache_accessed_at, purify_removed_count
         FROM novel_chapter WHERE book_id = ? AND chapter_index = ?",
    )
    .bind(book_id)
    .bind(index)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?
    .ok_or_else(|| missing("Chapter not found"))
}

async fn read_txt_chapter_range(
    state: &AppState,
    book: &BookRow,
    ch: &ChapterRow,
) -> Result<(String, usize), ApiError> {
    let rel = book
        .local_file_path
        .as_deref()
        .ok_or_else(|| missing("Local TXT file missing"))?;
    let abs = state.config.novel_txt_dir().join(rel);
    let start = ch.byte_start.unwrap_or(0).max(0) as u64;
    let end = ch.byte_end.unwrap_or(0).max(0) as u64;
    let len = end.saturating_sub(start) as usize;
    let mut raw = vec![0u8; len];
    if len > 0 {
        let mut f = tokio::fs::File::open(&abs)
            .await
            .map_err(|e| ApiError(komga_core::AppError::Internal(e.to_string())))?;
        f.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(|e| ApiError(komga_core::AppError::Internal(e.to_string())))?;
        f.read_exact(&mut raw)
            .await
            .map_err(|e| ApiError(komga_core::AppError::Internal(e.to_string())))?;
    }
    let enc_name = book.local_encoding.as_deref().unwrap_or("UTF-8");
    let encoding =
        encoding_rs::Encoding::for_label(enc_name.as_bytes()).unwrap_or(encoding_rs::UTF_8);
    let decoded = encoding.decode_without_bom_handling(&raw).0.into_owned();
    let rules = purify::load_applicable_rules(&state.pools, None, &book.id)
        .await
        .map_err(db_error)?;
    Ok(purify::apply_purify_rules(&decoded, &rules))
}

pub(crate) async fn get_chapter(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((book_id, index)): Path<(String, i64)>,
    Query(query): Query<ChapterQuery>,
) -> Result<Json<Value>, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    let ch = load_chapter_row(&state, &book_id, index).await?;

    let prev_idx: Option<i64> = sqlx::query_scalar(
        "SELECT MAX(chapter_index) FROM novel_chapter WHERE book_id = ? AND chapter_index < ? AND is_volume = 0",
    )
    .bind(&book_id)
    .bind(index)
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;
    let next_idx: Option<i64> = sqlx::query_scalar(
        "SELECT MIN(chapter_index) FROM novel_chapter WHERE book_id = ? AND chapter_index > ? AND is_volume = 0",
    )
    .bind(&book_id)
    .bind(index)
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;

    if book.kind == "local_txt" {
        let (content, removed) = read_txt_chapter_range(&state, &book, &ch).await?;
        return Ok(Json(json!({
            "bookId": book.id,
            "chapterIndex": ch.chapter_index,
            "title": ch.title,
            "content": content,
            "fromCache": true,
            "purifyRemovedCount": removed,
            "prevChapterIndex": prev_idx,
            "nextChapterIndex": next_idx,
        })));
    }

    if !query.refresh
        && ch.is_cached
        && let Some(ref rel) = ch.cache_path
    {
        let abs = chapter_cache_abs_path(&state, rel);
        if let Ok(content) = tokio::fs::read_to_string(&abs).await {
            let now_ms = unix_now_ms();
            let _ = sqlx::query(
                "UPDATE novel_chapter SET cache_accessed_at = ? WHERE book_id = ? AND chapter_index = ?",
            )
            .bind(now_ms)
            .bind(&book_id)
            .bind(index)
            .execute(&state.pools.writer)
            .await;
            spawn_prefetch_next_chapters(state.clone(), book_id.clone(), index);
            return Ok(Json(json!({
                "bookId": book.id,
                "chapterIndex": ch.chapter_index,
                "title": ch.title,
                "content": content,
                "fromCache": true,
                "purifyRemovedCount": ch.purify_removed_count,
                "prevChapterIndex": prev_idx,
                "nextChapterIndex": next_idx,
            })));
        }
    }

    let source_url = book
        .source_url
        .as_deref()
        .ok_or_else(|| bad_request("网络书籍缺少书源地址"))?;
    let src_row = load_source_by_url(&state, source_url)
        .await?
        .ok_or_else(|| missing("Book source not found"))?;
    let source = src_row.parse_book_source()?;
    let next_url: Option<String> = if let Some(n) = next_idx {
        sqlx::query_scalar(
            "SELECT chapter_url FROM novel_chapter WHERE book_id = ? AND chapter_index = ?",
        )
        .bind(&book_id)
        .bind(n)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
    } else {
        None
    };

    let (content, removed) = fetch_and_cache_chapter(
        &state,
        FetchChapterRequest {
            book_id: &book_id,
            source_id: Some(&src_row.id),
            source: &source,
            book_url: &book.book_url,
            book_variable: book.variable.as_deref(),
            chapter_index: index,
            chapter_title: &ch.title,
            chapter_url: &ch.chapter_url,
            next_chapter_url: next_url.as_deref(),
        },
    )
    .await
    .map_err(|e| bad_request(format!("获取章节失败: {e}")))?;

    spawn_prefetch_next_chapters(state.clone(), book_id.clone(), index);

    Ok(Json(json!({
        "bookId": book.id,
        "chapterIndex": ch.chapter_index,
        "title": ch.title,
        "content": content,
        "fromCache": false,
        "purifyRemovedCount": removed,
        "prevChapterIndex": prev_idx,
        "nextChapterIndex": next_idx,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FromSourceBody {
    source_id: Option<String>,
    source_url: Option<String>,
    book_url: Option<String>,
    chapter_url: Option<String>,
}

pub(crate) async fn get_chapter_from_source(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((book_id, index)): Path<(String, i64)>,
    Json(body): Json<FromSourceBody>,
) -> Result<Json<Value>, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    let ch = load_chapter_row(&state, &book_id, index).await?;
    let src_row = resolve_source(
        &state,
        body.source_id.as_deref(),
        body.source_url.as_deref(),
    )
    .await?;
    let source = src_row.parse_book_source()?;
    let timeout_dur = state.novel.swap_fetch_timeout();

    let fetched_result = tokio::time::timeout(timeout_dur, async {
        hydrate_source_login(&state, &source).await;

        let alt_book_url = if let Some(u) = body.book_url.clone().filter(|s| !s.trim().is_empty()) {
            u
        } else {
            let hits = state
                .novel
                .engine
                .search(
                    &source,
                    &SearchContext {
                        keyword: book.title.clone(),
                        page: 1,
                    },
                )
                .await
                .map_err(|e| {
                    bad_request(format!(
                        "目标书源搜索失败: {}",
                        sanitize_fetch_error(&e.to_string())
                    ))
                })?;
            hits.into_iter()
                .find(|h| {
                    h.name.trim().eq_ignore_ascii_case(book.title.trim())
                        || h.name.trim() == book.title.trim()
                })
                .map(|h| h.book_url)
                .ok_or_else(|| missing("目标书源未找到此书"))?
        };

        let (target_ch_url, target_title, matched_by) = if let Some(cu) =
            body.chapter_url.filter(|s| !s.trim().is_empty())
        {
            (cu, ch.title.clone(), "title")
        } else {
            let (_info, toc) =
                fetch_swap_book_and_toc_inner(&state, &user.id, &book, &src_row, &alt_book_url)
                    .await
                    .map_err(|err| match err {
                        SwapTocFetchError::BookInfo(e) => bad_request(format!(
                            "获取目标书籍详情失败: {}",
                            sanitize_fetch_error(&e)
                        )),
                        SwapTocFetchError::Toc(e) => {
                            bad_request(format!("获取目标目录失败: {}", sanitize_fetch_error(&e)))
                        }
                        SwapTocFetchError::EmptyToc => bad_request("新源目录为空"),
                        SwapTocFetchError::Timeout => {
                            AppError::GatewayTimeout("这个源太慢，45 秒没拉完".into()).into()
                        }
                    })?;

            let (matched, matched_by, found) = match_chapter_in_toc(&toc, &ch.title, index)
                .ok_or_else(|| missing("目标书源未找到对应章节"))?;

            if !found {
                let (current_titles, _old_idx, _old_title) =
                    load_current_toc_and_progress(&state, &user.id, &book_id).await?;
                let candidate_titles: Vec<String> = toc
                    .iter()
                    .filter(|c| !c.is_volume)
                    .map(|c| c.title.clone())
                    .collect();
                let cur_title_opt = (!ch.title.trim().is_empty()).then_some(ch.title.as_str());
                let toc_check = check_toc(&current_titles, cur_title_opt, &candidate_titles, false);
                let allow_only_numbers_by_index = toc_check.only_numbers_fake
                    && (toc_check.candidate_chapters as f64)
                        >= (toc_check.current_chapters as f64) * 0.8;
                if toc_check.verdict == TocVerdict::Mismatch && !allow_only_numbers_by_index {
                    let reasons_text = if toc_check.reasons.is_empty() {
                        "新源目录与当前书不一致".to_string()
                    } else {
                        toc_check.reasons.join("；")
                    };
                    return Err(AppError::Conflict(format!("目录对不上：{reasons_text}")).into());
                }
            }

            let resolved_title = if matched.title.trim().is_empty() {
                ch.title.clone()
            } else {
                matched.title.clone()
            };
            (matched.url.clone(), resolved_title, matched_by)
        };

        let fetch_src = crate::novel::tasks::source_for_content_fetch(&source);
        let fetched = state
            .novel
            .engine
            .content(
                &fetch_src,
                &ContentContext {
                    book_url: alt_book_url,
                    chapter_url: target_ch_url,
                    chapter_title: Some(target_title.clone()),
                    chapter_index: index as i32,
                    next_chapter_url: None,
                    variable: None,
                },
            )
            .await
            .map_err(|e| {
                bad_request(format!(
                    "从目标书源拉取章节失败: {}",
                    sanitize_fetch_error(&e.to_string())
                ))
            })?;

        Ok::<_, ApiError>((target_title, matched_by, fetched))
    })
    .await
    .map_err(|_| ApiError(AppError::GatewayTimeout("这个源太慢，45 秒没拉完".into())))??;

    let (target_title, matched_by, fetched) = fetched_result;

    let rules = purify::load_applicable_rules(&state.pools, Some(&src_row.id), &book.id)
        .await
        .map_err(db_error)?;
    let (purified, removed) = purify::apply_purify_rules(&fetched.content, &rules);
    if purified.trim().is_empty() {
        return Err(bad_request("这个源没有这一章的正文"));
    }

    Ok(Json(json!({
        "title": target_title,
        "content": purified,
        "purifyRemovedCount": removed,
        "sourceId": src_row.id,
        "sourceName": src_row.name,
        "matchedBy": matched_by,
    })))
}

fn match_chapter_in_toc<'a>(
    chapters: &'a [BookChapter],
    old_title: &str,
    old_index: i64,
) -> Option<(&'a BookChapter, &'static str, bool)> {
    if chapters.is_empty() {
        return None;
    }
    let (idx, _title, matched_by, found) = find_chapter_in_toc(chapters, old_title, old_index);
    chapters.get(idx as usize).map(|ch| (ch, matched_by, found))
}

enum SwapCandidateEvent {
    Candidate(Value),
    Done {
        completed_sources: usize,
        unfinished_sources: usize,
        timed_out_sources: usize,
        stopped: bool,
    },
}

struct SwapStopOnDrop(watch::Sender<bool>);

impl Drop for SwapStopOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

async fn start_swap_candidate_search(
    state: AppState,
    book: &BookRow,
    stop_rx: watch::Receiver<bool>,
    ev_tx: mpsc::Sender<SwapCandidateEvent>,
) -> Result<usize, ApiError> {
    let rows = sqlx::query_as::<_, SourceRow>(
        "SELECT s.id, s.source_url, s.name, s.group_name, s.enabled, s.custom_order,
                s.last_update_time, s.raw_json, s.needs_js, s.needs_login, s.needs_browser,
                s.missing_java_apis_json, s.check_category, s.check_issues_json,
                s.last_test_status, s.last_test_ms, s.last_test_detail_json, s.last_tested_at,
                COALESCE(sec.logged_in, 0) AS logged_in
         FROM novel_source s
         LEFT JOIN novel_source_secret sec ON sec.source_url = s.source_url
         WHERE s.enabled = 1
         ORDER BY s.custom_order ASC, s.name ASC",
    )
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let cur_url = book.source_url.clone();
    let mut deferred_login = Vec::new();
    let mut active_sources = Vec::new();

    for row in rows {
        let is_current = cur_url.as_deref() == Some(row.source_url.as_str());
        if row.needs_login && !row.logged_in {
            let item = json!({
                "sourceId": row.id,
                "sourceName": row.name,
                "sourceUrl": row.source_url,
                "needsLogin": true,
                "loggedIn": false,
                "isCurrent": is_current,
            });
            if is_current {
                let _ = ev_tx.try_send(SwapCandidateEvent::Candidate(item));
            } else {
                deferred_login.push(item);
            }
            continue;
        }
        if let Ok(source) = row.parse_book_source() {
            active_sources.push((row, source));
        }
    }

    {
        let known = state.novel.recent_searches.sources_with_title(&book.title);
        let health = state.novel.source_health.lock().unwrap();
        active_sources.sort_by(|(a, _), (b, _)| {
            let a_cur = cur_url.as_deref() == Some(a.source_url.as_str());
            let b_cur = cur_url.as_deref() == Some(b.source_url.as_str());
            let ka = (
                u8::from(!a_cur),
                u8::from(!known.contains(&a.source_url)),
                health.rank_tier(&a.source_url, a.last_test_status.as_deref()),
                a.custom_order,
                a.name.as_str(),
            );
            let kb = (
                u8::from(!b_cur),
                u8::from(!known.contains(&b.source_url)),
                health.rank_tier(&b.source_url, b.last_test_status.as_deref()),
                b.custom_order,
                b.name.as_str(),
            );
            ka.cmp(&kb)
        });
    }

    let total_sources = active_sources.len();
    let kw = title_match::clean_book_field(&book.title);
    let author_target = book.author.clone();
    let title_target = book.title.clone();
    let search_timeout = state.novel.search_timeout();
    let total_timeout = state.novel.swap_candidates_total_timeout();

    tokio::spawn(async move {
        type SwapTaskOutcome = (String, Result<(bool, Option<Value>), (bool, bool)>);
        let mut remaining: VecDeque<_> = active_sources.into_iter().collect();
        let mut join_set: tokio::task::JoinSet<SwapTaskOutcome> = tokio::task::JoinSet::new();
        let search_sem = Arc::clone(&state.novel.search_semaphore);
        let total_deadline = tokio::time::Instant::now() + total_timeout;
        let mut stop_watch = stop_rx.clone();

        let mut completed_sources = 0usize;
        let mut timed_out_sources = 0usize;

        'cand_loop: loop {
            if *stop_watch.borrow()
                || ev_tx.is_closed()
                || tokio::time::Instant::now() >= total_deadline
            {
                break;
            }
            let has_remaining = !remaining.is_empty();
            let has_inflight = !join_set.is_empty();
            if !has_remaining && !has_inflight {
                break;
            }

            tokio::select! {
                biased;
                _ = stop_watch.changed() => {
                    break;
                }
                _ = ev_tx.closed() => {
                    break;
                }
                _ = tokio::time::sleep_until(total_deadline) => {
                    break;
                }
                Some(joined) = join_set.join_next(), if has_inflight => {
                    let Ok((source_url, outcome)) = joined else {
                        continue;
                    };
                    completed_sources += 1;
                    match outcome {
                        Ok((had_hits, candidate)) => {
                            state
                                .novel
                                .source_health
                                .lock()
                                .unwrap()
                                .record_success(&source_url, had_hits);
                            if let Some(item) = candidate
                                && ev_tx.send(SwapCandidateEvent::Candidate(item)).await.is_err()
                            {
                                break 'cand_loop;
                            }
                        }
                        Err((is_timeout, stopped)) => {
                            if !stopped {
                                state
                                    .novel
                                    .source_health
                                    .lock()
                                    .unwrap()
                                    .record_failure(&source_url);
                                if is_timeout {
                                    timed_out_sources += 1;
                                }
                            }
                        }
                    }
                }
                slot_res = async {
                    let permit = search_sem.clone().acquire_owned().await.ok()?;
                    let bg_guard = state.novel.search_gate.acquire_background().await;
                    Some((permit, bg_guard))
                }, if has_remaining => {
                    let Some((permit, bg_guard)) = slot_res else {
                        break;
                    };
                    let Some((row, source)) = remaining.pop_front() else {
                        drop(bg_guard);
                        drop(permit);
                        continue;
                    };
                    let st = state.clone();
                    let kw = kw.clone();
                    let author_target = author_target.clone();
                    let title_target = title_target.clone();
                    let cur_url = cur_url.clone();
                    let mut rx = stop_rx.clone();
                    join_set.spawn(async move {
                        let _permit = permit;
                        let _bg_guard = bg_guard;
                        hydrate_source_login(&st, &source).await;
                        let budget = ExecutionBudget::new(search_timeout);
                        let req_ctx = RequestContext {
                            priority: RequestPriority::Background,
                            budget: Some(Arc::clone(&budget)),
                        };
                        let ctx = SearchContext {
                            keyword: kw,
                            page: 1,
                        };
                        let res = with_request_context(req_ctx, async {
                            tokio::select! {
                                biased;
                                _ = rx.wait_for(|v| *v) => Err((false, true)),
                                out = ExecutionBudget::run_with_budget(
                                    &budget,
                                    st.novel.engine.search(&source, &ctx),
                                ) => {
                                    match out {
                                        Ok(Ok(hits)) => Ok(hits),
                                        Ok(Err(_)) => Err((false, false)),
                                        Err(_) => Err((true, false)),
                                    }
                                }
                            }
                        })
                        .await;
                        let elapsed_ms = budget.active_elapsed().as_millis() as u64;
                        let outcome = match res {
                            Ok(mut hits) => {
                                title_match::clean_search_books(&mut hits);
                                let had_hits = !hits.is_empty();
                                let matched = title_match::select_best_swap_hit(
                                    &title_target,
                                    &author_target,
                                    &hits,
                                );
                                let candidate = matched.map(|(hit, m)| {
                                    let title_match_str = match m.title_match {
                                        TitleMatchKind::Exact => "exact",
                                        TitleMatchKind::Loose { .. } => "loose",
                                    };
                                    let mut obj = json!({
                                        "authorMatched": m.author_matched,
                                        "titleMatch": title_match_str,
                                        "sourceTitle": hit.name,
                                        "sourceId": row.id,
                                        "sourceName": row.name,
                                        "sourceUrl": row.source_url,
                                        "bookUrl": hit.book_url,
                                        "latestChapter": hit.last_chapter,
                                        "elapsedMs": elapsed_ms,
                                        "needsLogin": row.needs_login,
                                        "loggedIn": row.logged_in,
                                        "isCurrent": cur_url.as_deref() == Some(row.source_url.as_str()),
                                    });
                                    if m.stripped_trailing_bracket()
                                        && let Some(map) = obj.as_object_mut()
                                    {
                                        map.insert("titleBracketStripped".into(), Value::Bool(true));
                                    }
                                    obj
                                });
                                Ok((had_hits, candidate))
                            }
                            Err(flags) => Err(flags),
                        };
                        (row.source_url, outcome)
                    });
                }
            }
        }

        drop(remaining);
        join_set.abort_all();

        let stopped = *stop_rx.borrow();
        if !stopped && !ev_tx.is_closed() {
            for item in deferred_login {
                if ev_tx
                    .send(SwapCandidateEvent::Candidate(item))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }

        let unfinished_sources = total_sources.saturating_sub(completed_sources);
        let _ = ev_tx
            .send(SwapCandidateEvent::Done {
                completed_sources,
                unfinished_sources,
                timed_out_sources,
                stopped,
            })
            .await;
    });

    Ok(total_sources)
}

pub(crate) async fn swap_candidates(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let _stop_guard = SwapStopOnDrop(stop_tx);
    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let _total_sources = start_swap_candidate_search(state, &book, stop_rx, ev_tx).await?;

    let mut candidates = Vec::new();
    let mut unfinished_sources = 0usize;
    while let Some(ev) = ev_rx.recv().await {
        match ev {
            SwapCandidateEvent::Candidate(item) => candidates.push(item),
            SwapCandidateEvent::Done {
                unfinished_sources: u,
                ..
            } => {
                unfinished_sources = u;
                break;
            }
        }
    }
    rank_swap_candidates(&mut candidates);

    Ok(Json(json!({
        "bookId": book.id,
        "currentSourceUrl": book.source_url,
        "candidates": candidates,
        "unfinishedSources": unfinished_sources,
    })))
}

pub(crate) async fn swap_candidates_stream(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
) -> Result<Response, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let total_sources = start_swap_candidate_search(state, &book, stop_rx, ev_tx).await?;

    let (sse_tx, sse_rx) = mpsc::channel::<String>(128);
    let start_frame = format!(
        "event:start\ndata:{}\n\n",
        json!({
            "bookId": book.id,
            "currentSourceUrl": book.source_url,
            "totalSources": total_sources,
        })
    );
    let _ = sse_tx.try_send(start_frame);

    let book_id_for_done = book.id.clone();
    tokio::spawn(async move {
        let mut total_candidates = 0usize;
        while let Some(ev) = ev_rx.recv().await {
            match ev {
                SwapCandidateEvent::Candidate(item) => {
                    total_candidates += 1;
                    let frame = format!("event:candidate\ndata:{item}\n\n");
                    if sse_tx.send(frame).await.is_err() {
                        return;
                    }
                }
                SwapCandidateEvent::Done {
                    completed_sources,
                    unfinished_sources,
                    timed_out_sources,
                    stopped,
                } => {
                    let done = format!(
                        "event:done\ndata:{}\n\n",
                        json!({
                            "bookId": book_id_for_done,
                            "totalCandidates": total_candidates,
                            "completedSources": completed_sources,
                            "unfinishedSources": unfinished_sources,
                            "timedOutSources": timed_out_sources,
                            "stopped": stopped,
                        })
                    );
                    let _ = sse_tx.send(done).await;
                    return;
                }
            }
        }
    });

    let guard = SwapStopOnDrop(stop_tx);
    let sse_stream = stream::unfold((sse_rx, guard), |(mut rx, guard)| async move {
        let frame = rx.recv().await?;
        Some((Ok::<_, Infallible>(frame), (rx, guard)))
    });

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/event-stream; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        Body::from_stream(sse_stream),
    )
        .into_response())
}

/// Order swap candidates so the likely-real copies come first: current source, then
/// author-matched (exact before loose), then non-bracket-stripped missing-author (exact
/// before loose), then trailing-bracket-stripped candidates whose author could not be
/// verified. Sources that still need a login go last.
fn rank_swap_candidates(candidates: &mut [Value]) {
    fn key(c: &Value) -> (u8, u8, u8, u8, u8, u8, u64) {
        let flag = |k: &str| c.get(k).and_then(Value::as_bool).unwrap_or(false);
        let needs_login_blocked =
            flag("needsLogin") && !flag("loggedIn") && c.get("bookUrl").is_none();
        let is_loose = c.get("titleMatch").and_then(Value::as_str) == Some("loose");
        let bracket_stripped = flag("titleBracketStripped")
            || (is_loose
                && c.get("sourceTitle")
                    .and_then(Value::as_str)
                    .is_some_and(|t| title_match::normalize_title(t).stripped_trailing_bracket));
        let loose_bracket_no_author = is_loose && bracket_stripped && !flag("authorMatched");
        let has_latest = c
            .get("latestChapter")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        (
            u8::from(!flag("isCurrent")),
            u8::from(needs_login_blocked),
            u8::from(loose_bracket_no_author),
            u8::from(!flag("authorMatched")),
            u8::from(is_loose),
            u8::from(!has_latest),
            c.get("elapsedMs")
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX),
        )
    }
    candidates.sort_by_key(key);
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SwapSourceBody {
    source_id: Option<String>,
    source_url: Option<String>,
    book_url: String,
    #[serde(default)]
    force: bool,
}

fn get_cached_swap_toc(
    state: &AppState,
    key: &SwapTocCacheKey,
) -> Option<(Book, Vec<BookChapter>)> {
    let mut cache = state.novel.swap_toc_cache.lock().unwrap();
    let now = Instant::now();
    cache.retain(|_, entry| now.duration_since(entry.cached_at) <= SWAP_TOC_CACHE_TTL);
    cache
        .get(key)
        .map(|entry| (entry.info.clone(), entry.chapters.clone()))
}

fn put_cached_swap_toc(
    state: &AppState,
    key: SwapTocCacheKey,
    info: &Book,
    chapters: &[BookChapter],
) {
    let mut cache = state.novel.swap_toc_cache.lock().unwrap();
    let now = Instant::now();
    cache.retain(|_, entry| now.duration_since(entry.cached_at) <= SWAP_TOC_CACHE_TTL);
    let max_entries = state.novel.swap_toc_cache_max_entries.max(1);
    if !cache.contains_key(&key)
        && cache.len() >= max_entries
        && let Some(oldest_key) = cache
            .iter()
            .min_by_key(|(_, entry)| entry.cached_at)
            .map(|(k, _)| k.clone())
    {
        cache.remove(&oldest_key);
    }
    cache.insert(
        key,
        SwapTocCacheEntry {
            info: info.clone(),
            chapters: chapters.to_vec(),
            cached_at: now,
        },
    );
}

enum SwapTocFetchError {
    BookInfo(String),
    Toc(String),
    EmptyToc,
    Timeout,
}

async fn fetch_swap_book_and_toc_inner(
    state: &AppState,
    user_id: &str,
    book: &BookRow,
    src_row: &SourceRow,
    book_url: &str,
) -> Result<(Book, Vec<BookChapter>), SwapTocFetchError> {
    let key = SwapTocCacheKey {
        user_id: user_id.to_string(),
        book_id: book.id.clone(),
        source_url: src_row.source_url.clone(),
        book_url: book_url.to_string(),
    };
    if let Some(cached) = get_cached_swap_toc(state, &key) {
        return Ok(cached);
    }

    let source = src_row
        .parse_book_source()
        .map_err(|e| SwapTocFetchError::BookInfo(format!("{e:?}")))?;
    hydrate_source_login(state, &source).await;

    let info = state
        .novel
        .engine
        .book_info(
            &source,
            &BookInfoContext {
                book_url: book_url.to_string(),
                name: Some(book.title.clone()),
                author: Some(book.author.clone()),
                variable: None,
            },
        )
        .await
        .map_err(|e| SwapTocFetchError::BookInfo(e.to_string()))?;

    let chapters = state
        .novel
        .engine
        .toc(
            &source,
            &TocContext {
                book_url: book_url.to_string(),
                toc_url: info.toc_url.clone(),
                book_name: Some(book.title.clone()),
                variable: None,
            },
        )
        .await
        .map_err(|e| SwapTocFetchError::Toc(e.to_string()))?;

    if chapters.is_empty() {
        return Err(SwapTocFetchError::EmptyToc);
    }

    put_cached_swap_toc(state, key, &info, &chapters);
    Ok((info, chapters))
}

async fn fetch_swap_book_and_toc(
    state: &AppState,
    user_id: &str,
    book: &BookRow,
    src_row: &SourceRow,
    book_url: &str,
) -> Result<(Book, Vec<BookChapter>), SwapTocFetchError> {
    tokio::time::timeout(
        state.novel.swap_fetch_timeout(),
        fetch_swap_book_and_toc_inner(state, user_id, book, src_row, book_url),
    )
    .await
    .unwrap_or(Err(SwapTocFetchError::Timeout))
}

async fn load_current_toc_and_progress(
    state: &AppState,
    user_id: &str,
    book_id: &str,
) -> Result<(Vec<String>, i64, String), ApiError> {
    let current_titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM novel_chapter
         WHERE book_id = ? AND is_volume = 0
         ORDER BY chapter_index ASC",
    )
    .bind(book_id)
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let progress = sqlx::query_as::<_, ProgressRow>(
        "SELECT chapter_index, chapter_title, chapter_offset, updated_at
         FROM novel_read_progress WHERE user_id = ? AND book_id = ?",
    )
    .bind(user_id)
    .bind(book_id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let old_index = progress.as_ref().map(|p| p.chapter_index).unwrap_or(0);
    let mut old_title = progress
        .as_ref()
        .map(|p| p.chapter_title.clone())
        .unwrap_or_default();
    if old_title.trim().is_empty() {
        let by_idx = sqlx::query_scalar::<_, String>(
            "SELECT title FROM novel_chapter
             WHERE book_id = ? AND chapter_index = ? AND is_volume = 0",
        )
        .bind(book_id)
        .bind(old_index)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?;
        if let Some(t) = by_idx {
            old_title = t;
        } else if let Some(t) = sqlx::query_scalar::<_, String>(
            "SELECT title FROM novel_chapter
             WHERE book_id = ? AND chapter_index >= ? AND is_volume = 0
             ORDER BY chapter_index ASC LIMIT 1",
        )
        .bind(book_id)
        .bind(old_index)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
        {
            old_title = t;
        }
    }

    Ok((current_titles, old_index, old_title))
}

pub(crate) async fn swap_check(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
    Json(body): Json<SwapSourceBody>,
) -> Result<Json<Value>, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    let src_row = resolve_source(
        &state,
        body.source_id.as_deref(),
        body.source_url.as_deref(),
    )
    .await?;

    let (current_titles, old_index, old_title) =
        load_current_toc_and_progress(&state, &user.id, &book_id).await?;

    let fetched = fetch_swap_book_and_toc(&state, &user.id, &book, &src_row, &body.book_url).await;
    match fetched {
        Err(err) => {
            let (failure, reason) = match err {
                SwapTocFetchError::BookInfo(e) => (
                    TocCheckFailure::Fetch,
                    format!("获取书籍详情失败：{}", sanitize_fetch_error(&e)),
                ),
                SwapTocFetchError::Toc(e) => (
                    TocCheckFailure::Fetch,
                    format!("获取目录失败：{}", sanitize_fetch_error(&e)),
                ),
                SwapTocFetchError::Timeout => (
                    TocCheckFailure::Fetch,
                    "获取目录失败：太慢，45 秒没拉完".to_string(),
                ),
                SwapTocFetchError::EmptyToc => (TocCheckFailure::Empty, "新源目录为空".to_string()),
            };
            let toc_check = TocCheck {
                verdict: TocVerdict::Mismatch,
                current_chapters: current_titles.len(),
                candidate_chapters: 0,
                current_chapter_found: false,
                title_overlap: Some(0.0),
                reasons: vec![reason],
                failure: Some(failure),
                only_numbers_fake: false,
            };
            Ok(Json(json!({
                "tocCheck": toc_check,
                "candidateChapters": 0,
                "matchedBy": "index",
                "newChapterIndex": old_index.max(0),
                "newChapterTitle": "",
            })))
        }
        Ok((_info, chapters)) => {
            let candidate_titles: Vec<String> = chapters
                .iter()
                .filter(|c| !c.is_volume)
                .map(|c| c.title.clone())
                .collect();
            let (new_index, new_title, matched_by, current_found) =
                find_chapter_in_toc(&chapters, &old_title, old_index);
            let old_title_opt = (!old_title.trim().is_empty()).then_some(old_title.as_str());
            let toc_check = check_toc(
                &current_titles,
                old_title_opt,
                &candidate_titles,
                current_found,
            );
            Ok(Json(json!({
                "tocCheck": toc_check,
                "candidateChapters": toc_check.candidate_chapters,
                "matchedBy": matched_by,
                "newChapterIndex": new_index,
                "newChapterTitle": new_title,
            })))
        }
    }
}

pub(crate) async fn swap_source(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
    Json(body): Json<SwapSourceBody>,
) -> Result<Json<Value>, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    let src_row = resolve_source(
        &state,
        body.source_id.as_deref(),
        body.source_url.as_deref(),
    )
    .await?;

    let (info, chapters) =
        fetch_swap_book_and_toc(&state, &user.id, &book, &src_row, &body.book_url)
            .await
            .map_err(|err| match err {
                SwapTocFetchError::BookInfo(e) => bad_request(format!("获取新源书籍详情失败: {e}")),
                SwapTocFetchError::Toc(e) => bad_request(format!("获取新源目录失败: {e}")),
                SwapTocFetchError::EmptyToc => bad_request("新源目录为空"),
                SwapTocFetchError::Timeout => {
                    AppError::GatewayTimeout("这个源太慢，45 秒没拉完".into()).into()
                }
            })?;

    let (current_titles, old_index, old_title) =
        load_current_toc_and_progress(&state, &user.id, &book_id).await?;
    let candidate_titles: Vec<String> = chapters
        .iter()
        .filter(|c| !c.is_volume)
        .map(|c| c.title.clone())
        .collect();
    let (new_index, new_title, matched_by, current_found) =
        find_chapter_in_toc(&chapters, &old_title, old_index);
    let old_title_opt = (!old_title.trim().is_empty()).then_some(old_title.as_str());
    let toc_check = check_toc(
        &current_titles,
        old_title_opt,
        &candidate_titles,
        current_found,
    );

    if toc_check.verdict == TocVerdict::Mismatch && !body.force {
        let reasons_text = if toc_check.reasons.is_empty() {
            "新源目录与当前书不一致".to_string()
        } else {
            toc_check.reasons.join("；")
        };
        return Err(AppError::Conflict(format!("目录对不上：{reasons_text}")).into());
    }

    sqlx::query(
        "UPDATE novel_book
         SET source_url = ?, source_name = ?, book_url = ?, toc_url = ?, unread_new_chapters = 0,
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE id = ?",
    )
    .bind(&src_row.source_url)
    .bind(&src_row.name)
    .bind(&body.book_url)
    .bind(&info.toc_url)
    .bind(&book_id)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;

    replace_toc_preserving_cache(&state, &book_id, &chapters, true).await?;

    sqlx::query(
        "INSERT INTO novel_read_progress (user_id, book_id, chapter_index, chapter_title, chapter_offset, updated_at)
         VALUES (?, ?, ?, ?, 0, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
         ON CONFLICT(user_id, book_id) DO UPDATE SET
           chapter_index = excluded.chapter_index,
           chapter_title = excluded.chapter_title,
           chapter_offset = 0,
           updated_at = excluded.updated_at",
    )
    .bind(&user.id)
    .bind(&book_id)
    .bind(new_index)
    .bind(&new_title)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;

    let updated = load_user_book(&state, &user.id, &book_id).await?;
    Ok(Json(json!({
        "book": book_json(&state, &updated).await?,
        "matchedBy": matched_by,
        "newChapterIndex": new_index,
        "newChapterTitle": new_title,
        "tocCheck": toc_check,
    })))
}

pub(crate) async fn get_progress(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let _ = load_user_book(&state, &user.id, &book_id).await?;
    let progress = sqlx::query_as::<_, ProgressRow>(
        "SELECT chapter_index, chapter_title, chapter_offset, updated_at
         FROM novel_read_progress WHERE user_id = ? AND book_id = ?",
    )
    .bind(&user.id)
    .bind(&book_id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?;

    Ok(Json(match progress {
        Some(p) => json!({
            "bookId": book_id,
            "chapterIndex": p.chapter_index,
            "chapterTitle": p.chapter_title,
            "chapterOffset": p.chapter_offset,
            "updatedAt": p.updated_at,
        }),
        None => json!({
            "bookId": book_id,
            "chapterIndex": 0,
            "chapterTitle": "",
            "chapterOffset": 0,
            "updatedAt": null,
        }),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PutProgressBody {
    chapter_index: i64,
    chapter_title: Option<String>,
    #[serde(default)]
    chapter_offset: i64,
}

pub(crate) async fn put_progress(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
    Json(body): Json<PutProgressBody>,
) -> Result<Json<Value>, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    let idx = body.chapter_index.max(0);
    let chapter_title = if let Some(t) = body.chapter_title.filter(|s| !s.trim().is_empty()) {
        t
    } else {
        sqlx::query_scalar::<_, String>(
            "SELECT title FROM novel_chapter WHERE book_id = ? AND chapter_index = ?",
        )
        .bind(&book_id)
        .bind(idx)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
        .unwrap_or_default()
    };

    sqlx::query(
        "INSERT INTO novel_read_progress (user_id, book_id, chapter_index, chapter_title, chapter_offset, updated_at)
         VALUES (?, ?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
         ON CONFLICT(user_id, book_id) DO UPDATE SET
           chapter_index = excluded.chapter_index,
           chapter_title = excluded.chapter_title,
           chapter_offset = excluded.chapter_offset,
           updated_at = excluded.updated_at",
    )
    .bind(&user.id)
    .bind(&book_id)
    .bind(idx)
    .bind(&chapter_title)
    .bind(body.chapter_offset.max(0))
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;

    if idx + 1 >= book.total_chapters {
        let _ = sqlx::query("UPDATE novel_book SET unread_new_chapters = 0 WHERE id = ?")
            .bind(&book_id)
            .execute(&state.pools.writer)
            .await;
    }

    get_progress(State(state), Extension(user), Path(book_id)).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CacheAheadBody {
    from_index: Option<i64>,
    #[serde(default = "default_cache_ahead_count")]
    count: usize,
}

fn default_cache_ahead_count() -> usize {
    50
}

pub(crate) async fn cache_ahead(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
    body: Option<Json<CacheAheadBody>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    if book.kind != "network" {
        return Err(bad_request("本地 TXT 无需缓存"));
    }
    let count = body.as_ref().map(|b| b.count).unwrap_or(50).clamp(1, 500);
    let from_index = if let Some(idx) = body.and_then(|b| b.from_index) {
        idx.max(0)
    } else {
        sqlx::query_scalar::<_, i64>(
            "SELECT chapter_index FROM novel_read_progress WHERE user_id = ? AND book_id = ?",
        )
        .bind(&user.id)
        .bind(&book_id)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
        .unwrap_or(0)
    };

    {
        let mut map = state.novel.cache_ahead_states.lock().unwrap();
        if map.get(&book_id).is_some_and(|s| s.running) {
            return Ok((
                StatusCode::ACCEPTED,
                Json(json!({ "started": false, "fromIndex": from_index, "count": count })),
            ));
        }
        map.insert(
            book_id.clone(),
            CacheAheadStatus {
                running: true,
                total: 0,
                completed: 0,
                failed: 0,
            },
        );
    }

    let bg_state = state.clone();
    let bg_book_id = book_id.clone();
    tokio::spawn(async move {
        let bg_ctx = komga_legado::RequestContext {
            priority: komga_legado::RequestPriority::Background,
            budget: None,
        };
        komga_legado::with_request_context(bg_ctx, async move {
            let rows = sqlx::query_as::<_, ChapterRow>(
                "SELECT chapter_index, title, chapter_url, volume_name, is_volume, is_vip, is_pay,
                        byte_start, byte_end, is_cached, cache_path, cache_bytes, cache_accessed_at, purify_removed_count
                 FROM novel_chapter
                 WHERE book_id = ? AND chapter_index >= ? AND is_volume = 0
                 ORDER BY chapter_index ASC
                 LIMIT ?",
            )
            .bind(&bg_book_id)
            .bind(from_index)
            .bind(count as i64)
            .fetch_all(&bg_state.pools.reader)
            .await
            .unwrap_or_default();

            {
                let mut map = bg_state.novel.cache_ahead_states.lock().unwrap();
                if let Some(st) = map.get_mut(&bg_book_id) {
                    st.total = rows.len();
                }
            }

            if let Some(source_url) = book.source_url.as_deref()
                && let Ok(Some(src_row)) = load_source_by_url(&bg_state, source_url).await
                && let Ok(source) = src_row.parse_book_source()
            {
                for idx in 0..rows.len() {
                    let ch = &rows[idx];
                    if ch.is_cached {
                        let mut map = bg_state.novel.cache_ahead_states.lock().unwrap();
                        if let Some(st) = map.get_mut(&bg_book_id) {
                            st.completed += 1;
                        }
                        continue;
                    }
                    let next_url = rows.get(idx + 1).map(|c| c.chapter_url.as_str());
                    let bg_guard = bg_state.novel.memory_gate.acquire_background().await;
                    let res = fetch_and_cache_chapter(
                        &bg_state,
                        FetchChapterRequest {
                            book_id: &bg_book_id,
                            source_id: Some(&src_row.id),
                            source: &source,
                            book_url: &book.book_url,
                            book_variable: book.variable.as_deref(),
                            chapter_index: ch.chapter_index,
                            chapter_title: &ch.title,
                            chapter_url: &ch.chapter_url,
                            next_chapter_url: next_url,
                        },
                    )
                    .await;
                    drop(bg_guard);
                    let mut map = bg_state.novel.cache_ahead_states.lock().unwrap();
                    if let Some(st) = map.get_mut(&bg_book_id) {
                        if res.is_ok() {
                            st.completed += 1;
                        } else {
                            st.failed += 1;
                        }
                    }
                }
            }

            let mut map = bg_state.novel.cache_ahead_states.lock().unwrap();
            if let Some(st) = map.get_mut(&bg_book_id) {
                st.running = false;
            }
        })
        .await;
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "started": true, "fromIndex": from_index, "count": count })),
    ))
}

pub(crate) async fn cache_ahead_status(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let _ = load_user_book(&state, &user.id, &book_id).await?;
    let status = state
        .novel
        .cache_ahead_states
        .lock()
        .unwrap()
        .get(&book_id)
        .cloned()
        .unwrap_or_default();
    Ok(Json(json!(status)))
}

pub(crate) async fn export_txt(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
) -> Result<Response, ApiError> {
    let book = load_user_book(&state, &user.id, &book_id).await?;
    let chapters = sqlx::query_as::<_, ChapterRow>(
        "SELECT chapter_index, title, chapter_url, volume_name, is_volume, is_vip, is_pay,
                byte_start, byte_end, is_cached, cache_path, cache_bytes, cache_accessed_at, purify_removed_count
         FROM novel_chapter WHERE book_id = ? ORDER BY chapter_index ASC",
    )
    .bind(&book_id)
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let src_loaded = if book.kind == "network"
        && let Some(ref su) = book.source_url
        && let Ok(Some(src_row)) = load_source_by_url(&state, su).await
        && let Ok(parsed) = src_row.parse_book_source()
    {
        Some((src_row.id, parsed))
    } else {
        None
    };

    let header_chunk = format!("{}\n作者：{}\n\n", book.title, book.author);
    let body_stream = stream::unfold(
        (
            state,
            book,
            chapters,
            src_loaded,
            0usize,
            Some(header_chunk),
        ),
        |(state, book, chapters, src_loaded, idx, pending_header)| async move {
            if let Some(hdr) = pending_header {
                return Some((
                    Ok::<_, Infallible>(hdr),
                    (state, book, chapters, src_loaded, idx, None),
                ));
            }
            if idx >= chapters.len() {
                return None;
            }
            let ch = &chapters[idx];
            let chunk = if ch.is_volume {
                format!("\n{}\n\n", ch.title)
            } else if book.kind == "local_txt" {
                let text = read_txt_chapter_range(&state, &book, ch)
                    .await
                    .map(|(c, _)| c)
                    .unwrap_or_default();
                format!("{}\n\n{}\n\n", ch.title, text)
            } else if ch.is_cached
                && let Some(ref rel) = ch.cache_path
                && let Ok(text) =
                    tokio::fs::read_to_string(chapter_cache_abs_path(&state, rel)).await
            {
                format!("{}\n\n{}\n\n", ch.title, text)
            } else if let Some((ref sid, ref source)) = src_loaded {
                let next_url = chapters.get(idx + 1).map(|c| c.chapter_url.as_str());
                let text = fetch_and_cache_chapter(
                    &state,
                    FetchChapterRequest {
                        book_id: &book.id,
                        source_id: Some(sid),
                        source,
                        book_url: &book.book_url,
                        book_variable: book.variable.as_deref(),
                        chapter_index: ch.chapter_index,
                        chapter_title: &ch.title,
                        chapter_url: &ch.chapter_url,
                        next_chapter_url: next_url,
                    },
                )
                .await
                .map(|(c, _)| c)
                .unwrap_or_else(|e| format!("[章节获取失败: {e}]"));
                format!("{}\n\n{}\n\n", ch.title, text)
            } else {
                format!("{}\n\n[未缓存]\n\n", ch.title)
            };
            Some((
                Ok::<_, Infallible>(chunk),
                (state, book, chapters, src_loaded, idx + 1, None),
            ))
        },
    );

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"novel.txt\"",
            ),
        ],
        Body::from_stream(body_stream),
    )
        .into_response())
}

#[cfg(test)]
mod swap_rank_tests {
    use super::rank_swap_candidates;
    use serde_json::json;

    #[test]
    fn author_matched_and_latest_chapter_outrank_faster_junk() {
        let mut list = vec![
            json!({"sourceName": "图片搜索", "bookUrl": "u1", "authorMatched": false, "latestChapter": "", "elapsedMs": 300, "needsLogin": false, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "要登录", "authorMatched": false, "needsLogin": true, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "慢但对", "bookUrl": "u2", "authorMatched": true, "latestChapter": "第 2400 章", "elapsedMs": 5000, "needsLogin": false, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "快且对", "bookUrl": "u3", "authorMatched": true, "latestChapter": "第 2400 章", "elapsedMs": 900, "needsLogin": false, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "作者对无最新", "bookUrl": "u4", "authorMatched": true, "latestChapter": null, "elapsedMs": 100, "needsLogin": false, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "当前", "bookUrl": "u5", "authorMatched": true, "elapsedMs": 9000, "needsLogin": false, "loggedIn": false, "isCurrent": true}),
        ];
        rank_swap_candidates(&mut list);
        let names: Vec<_> = list
            .iter()
            .map(|c| c["sourceName"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "当前",
                "快且对",
                "慢但对",
                "作者对无最新",
                "图片搜索",
                "要登录"
            ]
        );
    }

    #[test]
    fn exact_outranks_loose_and_bracket_no_author_ranks_last() {
        let mut list = vec![
            json!({"sourceName": "括号缺作者", "bookUrl": "u1", "authorMatched": false, "titleMatch": "loose", "sourceTitle": "凡人修仙传（精校版）", "titleBracketStripped": true, "latestChapter": "第 2400 章", "elapsedMs": 10, "needsLogin": false, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "分类缺作者", "bookUrl": "u2", "authorMatched": false, "titleMatch": "loose", "sourceTitle": "[玄幻]凡人修仙传", "latestChapter": "第 2400 章", "elapsedMs": 20, "needsLogin": false, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "精确缺作者", "bookUrl": "u3", "authorMatched": false, "titleMatch": "exact", "sourceTitle": "凡人修仙传", "latestChapter": "第 2400 章", "elapsedMs": 30, "needsLogin": false, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "括号有作者", "bookUrl": "u4", "authorMatched": true, "titleMatch": "loose", "sourceTitle": "凡人修仙传（精校版）", "titleBracketStripped": true, "latestChapter": "第 2400 章", "elapsedMs": 40, "needsLogin": false, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "精确有作者", "bookUrl": "u5", "authorMatched": true, "titleMatch": "exact", "sourceTitle": "凡人修仙传", "latestChapter": "第 2400 章", "elapsedMs": 50, "needsLogin": false, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "要登录", "needsLogin": true, "loggedIn": false, "isCurrent": false}),
            json!({"sourceName": "当前", "bookUrl": "u0", "authorMatched": true, "titleMatch": "exact", "elapsedMs": 900, "needsLogin": false, "loggedIn": false, "isCurrent": true}),
        ];
        rank_swap_candidates(&mut list);
        let names: Vec<_> = list
            .iter()
            .map(|c| c["sourceName"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "当前",
                "精确有作者",
                "括号有作者",
                "精确缺作者",
                "分类缺作者",
                "括号缺作者",
                "要登录"
            ]
        );
    }
}
