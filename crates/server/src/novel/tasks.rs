use crate::{
    novel::{
        purify,
        sources::{hydrate_source_login, load_source_by_url},
    },
    state::AppState,
};
use komga_core::events::Event;
use komga_legado::{
    BookChapter, BookSource, ContentContext, RequestContext, RequestPriority, TocContext,
    with_request_context,
};
use serde_json::json;
use sqlx::FromRow;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

pub(crate) fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn chapter_cache_abs_path(state: &AppState, rel: &str) -> PathBuf {
    state.config.novel_cache_dir().join(rel)
}

pub(crate) fn chapter_cache_rel_path(book_id: &str, chapter_index: i64) -> String {
    format!("{book_id}/{chapter_index}.txt")
}

pub(crate) fn source_for_content_fetch(source: &BookSource) -> BookSource {
    if purify::source_has_js_replace_regex(source) {
        return source.clone();
    }
    let mut cloned = source.clone();
    if let Some(ref mut content_rule) = cloned.rule_content {
        content_rule.replace_regex = None;
    }
    cloned
}

pub(crate) struct FetchChapterRequest<'a> {
    pub(crate) book_id: &'a str,
    pub(crate) source_id: Option<&'a str>,
    pub(crate) source: &'a BookSource,
    pub(crate) book_url: &'a str,
    pub(crate) book_variable: Option<&'a str>,
    pub(crate) chapter_index: i64,
    pub(crate) chapter_title: &'a str,
    pub(crate) chapter_url: &'a str,
    pub(crate) next_chapter_url: Option<&'a str>,
}

pub(crate) async fn fetch_and_cache_chapter(
    state: &AppState,
    req: FetchChapterRequest<'_>,
) -> anyhow::Result<(String, usize)> {
    hydrate_source_login(state, req.source).await;
    let fetch_src = source_for_content_fetch(req.source);
    let fetched = state
        .novel
        .engine
        .content(
            &fetch_src,
            &ContentContext {
                book_url: req.book_url.to_owned(),
                chapter_url: req.chapter_url.to_owned(),
                chapter_title: Some(req.chapter_title.to_owned()),
                chapter_index: req.chapter_index as i32,
                next_chapter_url: req.next_chapter_url.map(str::to_owned),
                variable: req.book_variable.map(str::to_owned),
            },
        )
        .await?;

    let rules = purify::load_applicable_rules(&state.pools, req.source_id, req.book_id).await?;
    let (purified, removed_count) = purify::apply_purify_rules(&fetched.content, &rules);

    let rel = chapter_cache_rel_path(req.book_id, req.chapter_index);
    let abs = chapter_cache_abs_path(state, &rel);
    if let Some(parent) = abs.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let bytes = purified.as_bytes();
    tokio::fs::write(&abs, bytes).await?;
    let now_ms = unix_now_ms();

    sqlx::query(
        "UPDATE novel_chapter
         SET is_cached = 1, cache_path = ?, cache_bytes = ?, cache_accessed_at = ?, purify_removed_count = ?
         WHERE book_id = ? AND chapter_index = ?",
    )
    .bind(&rel)
    .bind(bytes.len() as i64)
    .bind(now_ms)
    .bind(removed_count as i64)
    .bind(req.book_id)
    .bind(req.chapter_index)
    .execute(&state.pools.writer)
    .await?;

    evict_cache_if_needed(state).await;
    Ok((purified, removed_count))
}

#[derive(FromRow)]
struct CacheEvictRow {
    book_id: String,
    chapter_index: i64,
    cache_path: Option<String>,
    cache_bytes: i64,
}

pub(crate) async fn evict_cache_if_needed(state: &AppState) {
    let _guard = state.novel.cache_evict_lock.lock().await;
    let max_bytes = state.config.novel.cache_max_bytes as i64;
    let Ok(mut total) = sqlx::query_scalar::<_, i64>(
        "SELECT COALESCE(SUM(cache_bytes), 0) FROM novel_chapter WHERE is_cached = 1",
    )
    .fetch_one(&state.pools.reader)
    .await
    else {
        return;
    };
    if total <= max_bytes {
        return;
    }

    let Ok(candidates) = sqlx::query_as::<_, CacheEvictRow>(
        "SELECT book_id, chapter_index, cache_path, cache_bytes
         FROM novel_chapter
         WHERE is_cached = 1
         ORDER BY cache_accessed_at ASC, book_id ASC, chapter_index ASC",
    )
    .fetch_all(&state.pools.reader)
    .await
    else {
        return;
    };

    for row in candidates {
        if total <= max_bytes {
            break;
        }
        if let Some(rel) = row.cache_path.as_deref() {
            let abs = chapter_cache_abs_path(state, rel);
            let _ = tokio::fs::remove_file(abs).await;
        }
        let _ = sqlx::query(
            "UPDATE novel_chapter
             SET is_cached = 0, cache_path = NULL, cache_bytes = 0, cache_accessed_at = 0
             WHERE book_id = ? AND chapter_index = ?",
        )
        .bind(&row.book_id)
        .bind(row.chapter_index)
        .execute(&state.pools.writer)
        .await;
        total -= row.cache_bytes;
    }
}

struct PrefetchGuard {
    state: AppState,
    book_id: String,
}

impl Drop for PrefetchGuard {
    fn drop(&mut self) {
        self.state
            .novel
            .prefetch_inflight
            .lock()
            .unwrap()
            .remove(&self.book_id);
    }
}

#[derive(FromRow)]
struct PrefetchChapterRow {
    chapter_index: i64,
    title: String,
    chapter_url: String,
    is_cached: bool,
}

pub(crate) fn spawn_prefetch_next_chapters(state: AppState, book_id: String, current_index: i64) {
    {
        let mut inflight = state.novel.prefetch_inflight.lock().unwrap();
        if !inflight.insert(book_id.clone()) {
            return;
        }
    }

    tokio::spawn(async move {
        let bg_ctx = RequestContext {
            priority: RequestPriority::Background,
            budget: None,
        };
        with_request_context(bg_ctx, async move {
            let _guard = PrefetchGuard {
                state: state.clone(),
                book_id: book_id.clone(),
            };
            let book_row: Option<(String, Option<String>, String, Option<String>)> =
                sqlx::query_as(
                    "SELECT kind, source_url, book_url, variable FROM novel_book WHERE id = ?",
                )
                .bind(&book_id)
                .fetch_optional(&state.pools.reader)
                .await
                .ok()
                .flatten();
            let Some((kind, Some(source_url), book_url, variable)) = book_row else {
                return;
            };
            if kind != "network" {
                return;
            }
            let Ok(Some(src_row)) = load_source_by_url(&state, &source_url).await else {
                return;
            };
            if !src_row.enabled {
                return;
            }
            let Ok(source) = src_row.parse_book_source() else {
                return;
            };
            let Ok(rows) = sqlx::query_as::<_, PrefetchChapterRow>(
                "SELECT chapter_index, title, chapter_url, is_cached
                 FROM novel_chapter
                 WHERE book_id = ? AND chapter_index > ? AND is_volume = 0
                 ORDER BY chapter_index ASC
                 LIMIT 6",
            )
            .bind(&book_id)
            .bind(current_index)
            .fetch_all(&state.pools.reader)
            .await
            else {
                return;
            };

            for idx in 0..rows.len().min(5) {
                let ch = &rows[idx];
                if ch.is_cached || ch.chapter_url.trim().is_empty() {
                    continue;
                }
                let next_url = rows.get(idx + 1).map(|c| c.chapter_url.as_str());
                let bg_guard = state.novel.memory_gate.acquire_background().await;
                let res = fetch_and_cache_chapter(
                    &state,
                    FetchChapterRequest {
                        book_id: &book_id,
                        source_id: Some(&src_row.id),
                        source: &source,
                        book_url: &book_url,
                        book_variable: variable.as_deref(),
                        chapter_index: ch.chapter_index,
                        chapter_title: &ch.title,
                        chapter_url: &ch.chapter_url,
                        next_chapter_url: next_url,
                    },
                )
                .await;
                drop(bg_guard);
                if let Err(err) = res {
                    tracing::debug!(book_id, chapter = ch.chapter_index, error = %err, "prefetch failed");
                    break;
                }
            }
        })
        .await;
    });
}

#[derive(FromRow)]
struct NetworkBookCheckRow {
    id: String,
    user_id: String,
    source_url: String,
    book_url: String,
    toc_url: Option<String>,
    title: String,
    total_chapters: i64,
    unread_new_chapters: i64,
    variable: Option<String>,
}

pub(crate) async fn check_shelf_updates_for_user(
    state: &AppState,
    user_id: Option<&str>,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
        "SELECT id, user_id, source_url, book_url, toc_url, title, total_chapters, unread_new_chapters, variable
         FROM novel_book
         WHERE kind = 'network' AND source_url IS NOT NULL",
    );
    if let Some(uid) = user_id {
        qb.push(" AND user_id = ").push_bind(uid);
    }
    let books = qb
        .build_query_as::<NetworkBookCheckRow>()
        .fetch_all(&state.pools.reader)
        .await?;

    let mut updates_by_user: std::collections::HashMap<String, Vec<serde_json::Value>> =
        std::collections::HashMap::new();
    let mut updated_items = Vec::new();

    for book in books {
        let Ok(Some(src_row)) = load_source_by_url(state, &book.source_url).await else {
            continue;
        };
        if !src_row.enabled {
            continue;
        }
        let Ok(source) = src_row.parse_book_source() else {
            continue;
        };
        hydrate_source_login(state, &source).await;
        let bg_guard =
            if komga_legado::current_request_context().priority == RequestPriority::Background {
                Some(state.novel.memory_gate.acquire_background().await)
            } else {
                None
            };
        let toc_res = state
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
            .await;
        drop(bg_guard);
        let Ok(chapters) = toc_res else {
            continue;
        };
        let new_total = chapters.len() as i64;
        let delta = (new_total - book.total_chapters).max(0);
        let latest = chapters
            .iter()
            .rev()
            .find(|c| !c.is_volume)
            .map(|c| c.title.clone());

        if delta > 0 {
            insert_new_toc_chapters(state, &book.id, &chapters, book.total_chapters).await?;
            let new_unread = book.unread_new_chapters + delta;
            sqlx::query(
                "UPDATE novel_book
                 SET total_chapters = ?, unread_new_chapters = ?, latest_chapter_title = COALESCE(?, latest_chapter_title),
                     last_checked_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
                     updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                 WHERE id = ?",
            )
            .bind(new_total)
            .bind(new_unread)
            .bind(&latest)
            .bind(&book.id)
            .execute(&state.pools.writer)
            .await?;

            let item = json!({
                "bookId": book.id,
                "title": book.title,
                "newChapters": delta,
                "unreadNewChapters": new_unread,
                "latestChapterTitle": latest,
            });
            updates_by_user
                .entry(book.user_id.clone())
                .or_default()
                .push(item.clone());
            updated_items.push(item);
        } else {
            sqlx::query(
                "UPDATE novel_book SET last_checked_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
            )
            .bind(&book.id)
            .execute(&state.pools.writer)
            .await?;
        }
    }

    for (uid, items) in updates_by_user {
        let total_new: i64 = items.iter().filter_map(|i| i["newChapters"].as_i64()).sum();
        state.events.publish(Event::novel_books_updated(
            &uid,
            json!({
                "books": items,
                "totalNewChapters": total_new,
            }),
        ));
    }

    Ok(updated_items)
}

async fn insert_new_toc_chapters(
    state: &AppState,
    book_id: &str,
    chapters: &[BookChapter],
    from_len: i64,
) -> anyhow::Result<()> {
    let mut tx = state.pools.writer.begin().await?;
    let mut current_volume: Option<String> = None;
    for (idx, ch) in chapters.iter().enumerate() {
        if ch.is_volume {
            current_volume = Some(ch.title.clone());
        }
        if (idx as i64) < from_len {
            continue;
        }
        sqlx::query(
            "INSERT OR IGNORE INTO novel_chapter (
                book_id, chapter_index, title, chapter_url, volume_name, is_volume, is_vip, is_pay
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(book_id)
        .bind(idx as i64)
        .bind(&ch.title)
        .bind(&ch.url)
        .bind(&current_volume)
        .bind(ch.is_volume)
        .bind(ch.is_vip)
        .bind(ch.is_pay)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn check_all_shelf_updates(state: &AppState) -> anyhow::Result<usize> {
    if !state.config.novel.enabled {
        return Ok(0);
    }
    let bg_ctx = RequestContext {
        priority: RequestPriority::Background,
        budget: None,
    };
    let updated = with_request_context(bg_ctx, check_shelf_updates_for_user(state, None)).await?;
    Ok(updated.len())
}

pub async fn run(state: AppState, mut shutdown: watch::Receiver<bool>) {
    if !state.config.novel.enabled {
        return;
    }
    let interval = Duration::from_secs(state.config.novel.update_interval_hours.max(1) * 3600);
    let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);

    while !*shutdown.borrow_and_update() && shutdown.has_changed().is_ok() {
        tokio::select! {
            biased;
            _ = shutdown.changed() => {}
            _ = state.novel.cookies.notify_handle().notified() => {
                if let Err(err) = state.novel.cookies.flush().await {
                    tracing::warn!(error = %err, "failed to flush novel cookies");
                }
            }
            _ = timer.tick() => {
                if let Err(err) = check_all_shelf_updates(&state).await {
                    tracing::warn!(error = %err, "periodic novel shelf update check failed");
                }
            }
        }
    }
    let _ = state.novel.cookies.flush().await;
}
