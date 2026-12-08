use crate::{
    compat::db_error,
    error::ApiError,
    novel::{
        bad_req as bad_request,
        sources::{SourceRow, hydrate_source_login, load_source_by_id},
        title_match,
    },
    state::AppState,
};
use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::stream;
use komga_legado::{
    ExecutionBudget, ExploreContext, RequestContext, RequestPriority, SearchBook, SearchContext,
    with_request_context,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::sync::{mpsc, watch};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SearchQuery {
    q: String,
    group: Option<String>,
    #[serde(default)]
    exact: bool,
    #[serde(default)]
    by_author: bool,
    #[serde(default = "default_page")]
    page: i32,
}

fn default_page() -> i32 {
    1
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MergedSourceHit {
    source_id: String,
    source_name: String,
    source_url: String,
    book_url: String,
    last_chapter: Option<String>,
    elapsed_ms: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MergedSearchItem {
    merge_key: String,
    name: String,
    #[serde(skip)]
    name_stripped: bool,
    author: String,
    cover_url: Option<String>,
    intro: Option<String>,
    kind: Option<String>,
    word_count: Option<String>,
    best_source_id: String,
    sources: Vec<MergedSourceHit>,
}

struct SearchDropGuard {
    state: AppState,
    search_id: String,
    stop_tx: watch::Sender<bool>,
}

impl Drop for SearchDropGuard {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        self.state
            .novel
            .active_searches
            .lock()
            .unwrap()
            .remove(&self.search_id);
    }
}

pub(crate) async fn search_stream(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Response, ApiError> {
    let keyword = query.q.trim().to_owned();
    if keyword.is_empty() {
        return Err(bad_request("搜索关键词不能为空"));
    }
    let page = query.page.max(1);
    let group_filter = query
        .group
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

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

    let mut active_sources = Vec::new();
    let mut skipped_need_login = Vec::new();
    for r in rows {
        if let Some(ref g) = group_filter {
            let has_group = r
                .group_name
                .split([',', '，', ';', '；'])
                .any(|part| part.trim() == g);
            if !has_group && &r.group_name != g {
                continue;
            }
        }
        if r.needs_login && !r.logged_in {
            skipped_need_login.push(json!({
                "id": r.id,
                "name": r.name,
                "sourceUrl": r.source_url,
            }));
            continue;
        }
        if let Ok(parsed) = r.parse_book_source() {
            active_sources.push((r, parsed));
        }
    }

    let search_id = state.tsid.next_id();
    let (stop_tx, stop_rx) = watch::channel(false);
    state
        .novel
        .active_searches
        .lock()
        .unwrap()
        .insert(search_id.clone(), stop_tx.clone());

    let (ev_tx, ev_rx) = mpsc::channel::<String>(128);
    let total_sources = active_sources.len();
    let start_frame = format!(
        "event:start\ndata:{}\n\n",
        json!({
            "searchId": search_id,
            "totalSources": total_sources,
            "skippedNeedLogin": skipped_need_login,
        })
    );
    let _ = ev_tx.try_send(start_frame);

    let bg_state = state.clone();
    let bg_search_id = search_id.clone();
    let votes = state.novel.recent_searches.start();
    let exact = query.exact;
    let by_author = query.by_author;
    let search_timeout = state.novel.search_timeout();
    let total_timeout = state.novel.search_total_timeout();

    {
        let health = state.novel.source_health.lock().unwrap();
        active_sources.sort_by(|(a, _), (b, _)| {
            let ka = (
                health.rank_tier(&a.source_url, a.last_test_status.as_deref()),
                a.custom_order,
                a.name.as_str(),
            );
            let kb = (
                health.rank_tier(&b.source_url, b.last_test_status.as_deref()),
                b.custom_order,
                b.name.as_str(),
            );
            ka.cmp(&kb)
        });
    }

    tokio::spawn(async move {
        type SearchTaskOutcome = (SourceRow, u64, Result<Vec<SearchBook>, (bool, String)>);
        let mut remaining: VecDeque<_> = active_sources.into_iter().collect();
        let mut join_set: tokio::task::JoinSet<SearchTaskOutcome> = tokio::task::JoinSet::new();
        let search_sem = Arc::clone(&bg_state.novel.search_semaphore);
        let total_deadline = tokio::time::Instant::now() + total_timeout;
        let mut stop_watch = stop_rx.clone();

        let mut merged: HashMap<String, MergedSearchItem> = HashMap::new();
        let mut completed_sources = 0usize;
        let mut timed_out_sources = 0usize;

        'search_loop: loop {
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
                    let Ok((row, elapsed_ms, outcome)) = joined else {
                        continue;
                    };
                    completed_sources += 1;
                    match outcome {
                        Ok(mut books) => {
                            title_match::clean_search_books(&mut books);
                            let had_hits = !books.is_empty();
                            {
                                let mut votes = votes.lock().unwrap();
                                for book in &books {
                                    votes.record(&row.source_url, book);
                                }
                            }
                            bg_state
                                .novel
                                .source_health
                                .lock()
                                .unwrap()
                                .record_success(&row.source_url, had_hits);
                            for book in books {
                                if exact && title_match::match_title(&keyword, &book.name).is_none()
                                {
                                    continue;
                                }
                                if by_author
                                    && !book.author.to_lowercase().contains(&keyword.to_lowercase())
                                {
                                    continue;
                                }
                                let (key, name_stripped) =
                                    title_match::search_merge_key(&book.name, &book.author);
                                let hit = MergedSourceHit {
                                    source_id: row.id.clone(),
                                    source_name: row.name.clone(),
                                    source_url: row.source_url.clone(),
                                    book_url: book.book_url.clone(),
                                    last_chapter: book.last_chapter.clone(),
                                    elapsed_ms,
                                };
                                let entry = merged
                                    .entry(key.clone())
                                    .or_insert_with(|| MergedSearchItem {
                                        merge_key: key,
                                        name: book.name.clone(),
                                        name_stripped,
                                        author: book.author.clone(),
                                        cover_url: book.cover_url.clone(),
                                        intro: book.intro.clone(),
                                        kind: book.kind.clone(),
                                        word_count: book.word_count.clone(),
                                        best_source_id: row.id.clone(),
                                        sources: Vec::new(),
                                    });
                                if entry.name_stripped && !name_stripped {
                                    entry.name = book.name;
                                    entry.name_stripped = false;
                                }
                                if entry.cover_url.is_none() {
                                    entry.cover_url = book.cover_url;
                                }
                                if entry.intro.is_none() {
                                    entry.intro = book.intro;
                                }
                                if entry.kind.is_none() {
                                    entry.kind = book.kind;
                                }
                                if entry.word_count.is_none() {
                                    entry.word_count = book.word_count;
                                }
                                if !entry
                                    .sources
                                    .iter()
                                    .any(|s| s.source_id == hit.source_id && s.book_url == hit.book_url)
                                {
                                    entry.sources.push(hit);
                                    entry.sources.sort_by_key(|s| {
                                        (std::cmp::Reverse(s.last_chapter.is_some()), s.elapsed_ms)
                                    });
                                    if let Some(best) = entry.sources.first() {
                                        entry.best_source_id = best.source_id.clone();
                                    }
                                }
                                let frame = format!("event:result\ndata:{}\n\n", json!(entry));
                                if ev_tx.send(frame).await.is_err() {
                                    break 'search_loop;
                                }
                            }
                        }
                        Err((is_timeout, reason)) => {
                            if reason != "stopped" {
                                bg_state
                                    .novel
                                    .source_health
                                    .lock()
                                    .unwrap()
                                    .record_failure(&row.source_url);
                                if is_timeout {
                                    timed_out_sources += 1;
                                }
                                let frame = format!(
                                    "event:source_error\ndata:{}\n\n",
                                    json!({
                                        "sourceId": row.id,
                                        "sourceName": row.name,
                                        "reason": reason,
                                        "timeout": is_timeout,
                                    })
                                );
                                if ev_tx.send(frame).await.is_err() {
                                    break 'search_loop;
                                }
                            }
                        }
                    }
                }
                slot_res = async {
                    let permit = search_sem.clone().acquire_owned().await.ok()?;
                    let bg_guard = bg_state.novel.search_gate.acquire_background().await;
                    Some((permit, bg_guard))
                }, if has_remaining => {
                    let Some((permit, bg_guard)) = slot_res else {
                        break;
                    };
                    let Some((row, src)) = remaining.pop_front() else {
                        drop(bg_guard);
                        drop(permit);
                        continue;
                    };
                    let st = bg_state.clone();
                    let kw = keyword.clone();
                    let mut rx = stop_rx.clone();
                    join_set.spawn(async move {
                        let _permit = permit;
                        let _bg_guard = bg_guard;
                        hydrate_source_login(&st, &src).await;
                        let budget = ExecutionBudget::new(search_timeout);
                        let req_ctx = RequestContext {
                            priority: RequestPriority::Background,
                            budget: Some(Arc::clone(&budget)),
                        };
                        let ctx = SearchContext { keyword: kw, page };
                        let outcome = with_request_context(req_ctx, async {
                            tokio::select! {
                                biased;
                                _ = rx.wait_for(|v| *v) => Err((true, "stopped".to_string())),
                                res = ExecutionBudget::run_with_budget(
                                    &budget,
                                    st.novel.engine.search(&src, &ctx),
                                ) => {
                                    match res {
                                        Ok(Ok(books)) => Ok(books),
                                        Ok(Err(e)) => Err((false, e.to_string())),
                                        Err(_) => Err((true, "timeout".to_string())),
                                    }
                                }
                            }
                        })
                        .await;
                        let elapsed_ms = budget.active_elapsed().as_millis() as u64;
                        (row, elapsed_ms, outcome)
                    });
                }
            }
        }

        drop(remaining);
        join_set.abort_all();

        let stopped = *stop_rx.borrow();
        let unfinished_sources = total_sources.saturating_sub(completed_sources);
        let done = format!(
            "event:done\ndata:{}\n\n",
            json!({
                "searchId": bg_search_id,
                "totalResults": merged.len(),
                "completedSources": completed_sources,
                "stopped": stopped,
                "unfinishedSources": unfinished_sources,
                "timedOutSources": timed_out_sources,
            })
        );
        let _ = ev_tx.send(done).await;
    });

    let guard = SearchDropGuard {
        state,
        search_id,
        stop_tx,
    };
    let sse_stream = stream::unfold((ev_rx, guard), |(mut rx, guard)| async move {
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

pub(crate) async fn stop_search(
    State(state): State<AppState>,
    Path(search_id): Path<String>,
) -> Json<Value> {
    let stopped = if let Some(tx) = state
        .novel
        .active_searches
        .lock()
        .unwrap()
        .get(&search_id)
        .cloned()
    {
        let _ = tx.send(true);
        true
    } else {
        false
    };
    Json(json!({ "stopped": stopped }))
}

pub(crate) async fn explore_sources(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let rows = sqlx::query_as::<_, SourceRow>(
        "SELECT s.id, s.source_url, s.name, s.group_name, s.enabled, s.custom_order,
                s.last_update_time, s.raw_json, s.needs_js, s.needs_login, s.needs_browser,
                s.missing_java_apis_json, s.check_category, s.check_issues_json,
                s.last_test_status, s.last_test_ms, s.last_test_detail_json, s.last_tested_at,
                COALESCE(sec.logged_in, 0) AS logged_in
         FROM novel_source s
         LEFT JOIN novel_source_secret sec ON sec.source_url = s.source_url
         ORDER BY s.custom_order ASC, s.name ASC",
    )
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let items: Vec<Value> = rows
        .into_iter()
        .filter_map(|r| {
            let src = r.parse_book_source().ok()?;
            let has_explore = src.enabled_explore != Some(false)
                && src
                    .explore_url
                    .as_deref()
                    .is_some_and(|u| !u.trim().is_empty());
            if !has_explore {
                return None;
            }
            Some(json!({
                "id": r.id,
                "name": r.name,
                "group": r.group_name,
                "enabled": r.enabled,
                "needsLogin": r.needs_login,
                "loggedIn": r.logged_in,
                "lastTestStatus": r.last_test_status,
            }))
        })
        .collect();

    Ok(Json(json!({ "items": items })))
}

pub(crate) async fn explore_kinds(
    State(state): State<AppState>,
    Path(source_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let row = load_source_by_id(&state, &source_id).await?;
    let source = row.parse_book_source()?;
    hydrate_source_login(&state, &source).await;
    let kinds = state
        .novel
        .engine
        .explore_kinds_async(&source)
        .await
        .map_err(|e| bad_request(format!("解析发现分类失败: {e}")))?;
    Ok(Json(json!({
        "sourceId": row.id,
        "kinds": kinds,
    })))
}

#[derive(Deserialize)]
pub(crate) struct ExploreBooksQuery {
    url: String,
    #[serde(default = "default_page")]
    page: i32,
}

pub(crate) async fn explore_books(
    State(state): State<AppState>,
    Path(source_id): Path<String>,
    Query(query): Query<ExploreBooksQuery>,
) -> Result<Json<Value>, ApiError> {
    if query.url.trim().is_empty() {
        return Err(bad_request("发现分类地址不能为空"));
    }
    let row = load_source_by_id(&state, &source_id).await?;
    let source = row.parse_book_source()?;
    hydrate_source_login(&state, &source).await;
    let mut books: Vec<SearchBook> = state
        .novel
        .engine
        .explore(
            &source,
            &ExploreContext {
                explore_url: query.url,
                page: query.page.max(1),
            },
        )
        .await
        .map_err(|e| bad_request(format!("获取发现列表失败: {e}")))?;
    title_match::clean_search_books(&mut books);
    Ok(Json(json!({ "items": books })))
}
