"""FastAPI 入口 + 路由。v1 的端点和返回字段全部保留，新增字段/端点只做加法。"""
import logging
import os
import threading
import hashlib
import json

from fastapi import FastAPI, Header, HTTPException, Request
from fastapi.concurrency import run_in_threadpool
from fastapi.middleware.cors import CORSMiddleware
from fastapi.responses import FileResponse, JSONResponse, Response
from pydantic import BaseModel, Field

from . import tagdb
from .bangumi import BangumiClient, BangumiError
from .bangumi_service import BangumiService
from .dlsite import DlsiteClient, DlsiteError
from .dlsite_service import DlsiteService
from .config import BGM_TOKEN, CORS_ORIGINS, DATA_DIR, EH_COOKIES, EH_SITE
from .ehentai import EhBannedError, EhentaiClient, EhentaiError
from .imgproxy import ImageProxy, ImgError
from .cover import CoverMatcher
from .service import ScraperService
from .store import Store
from .title_mt import TitleMtService, start_background
from .idle_match import IdleMatchManager, start_background as start_idle_match
from .rating_refresh import RatingRefresher, start_background as start_rating_refresh
from .motion import MOTION_MAX_VIDEO_BYTES, MotionError, MotionService, valid_id

logging.basicConfig(level=logging.INFO)
os.makedirs(DATA_DIR, exist_ok=True)

store = Store()
client = EhentaiClient()
service = ScraperService(store, client)
bangumi = BangumiService(store, BangumiClient())
dlsite = DlsiteService(store, DlsiteClient())
imgproxy = ImageProxy()
cover_matcher = CoverMatcher(store, imgproxy)
service.set_cover_matcher(cover_matcher)
dlsite.set_cover_matcher(cover_matcher)
title_mt = TitleMtService(store)
motion = MotionService(eh_store=store)
idle_manager: IdleMatchManager | None = None

app = FastAPI(title="komos-collector", version="2.0.0")
app.add_middleware(CORSMiddleware, allow_origins=CORS_ORIGINS, allow_methods=["*"], allow_headers=["*"])

# Read-only /api/story/candidates
# /api/story/mm-candidates
# /api/story/book/{book_id}
# /api/story/book/{book_id}/page/{n}; shares motion.minor_guard.
from .story import register_routes as register_story_routes
register_story_routes(app, lambda: motion, lambda: store)


@app.on_event("startup")
def _startup():
    global idle_manager
    tagdb.sync_in_background(store)
    # 只读取已有绑定和缓存，不做任何外部请求；失败不影响服务启动。
    threading.Thread(target=store.backfill_display_titles, name="display-title-backfill", daemon=True).start()
    start_background(title_mt)
    idle_manager = start_idle_match(store, service, dlsite)
    global rating_refresher
    rating_refresher = start_rating_refresh(store, service)


@app.exception_handler(EhBannedError)
def _eh_banned_error(_: Request, exc: EhBannedError):
    # 专门的 503 让前端展示「出口 IP 暂时封禁」而不是普通网络错误。
    seconds = max(0, int(getattr(exc, "remaining_seconds", 7200)))
    hours = max(1, (seconds + 3599) // 3600)
    return JSONResponse(status_code=503, content={"detail": f"E 站暂时封禁了当前出口 IP，约 {hours} 小时后恢复"})


@app.exception_handler(EhentaiError)
def _eh_error(_: Request, exc: EhentaiError):
    return JSONResponse(status_code=502, content={"detail": str(exc)})


@app.exception_handler(BangumiError)
@app.exception_handler(DlsiteError)
def _source_error(_: Request, exc: Exception):
    return JSONResponse(status_code=502, content={"detail": str(exc)})


@app.exception_handler(ValueError)
def _value_error(_: Request, exc: ValueError):
    return JSONResponse(status_code=400, content={"detail": str(exc)})


class MatchRequest(BaseModel):
    titles: list[str] = Field(default_factory=list, description="书的多语言标题变体")
    pages: int | None = Field(default=None, description="书的页数（可选，近似特征：汉化版常多几页宣传页）")
    language: str | None = Field(default=None, description="书的语言，如 chinese（可选）")


class BindRequest(BaseModel):
    gallery: str = Field(description="gallery URL，或 gid/token，或 gid token")


class TranslateRequest(BaseModel):
    value_en: str
    value_zh: str
    namespace: str | None = None


class DisplayTitleRequest(BaseModel):
    zh: str


class RegisterBook(BaseModel):
    id: str
    name: str
    pages: int | None = None
    seriesId: str | None = None


class RegisterBooksRequest(BaseModel):
    books: list[RegisterBook] = Field(default_factory=list)
    # 全库批量登记：已有的书保持原 seen_at；新行 seen_at = now - 30 天（浏览过的书排在前面）。
    bulk: bool = False


class IdlePauseRequest(BaseModel):
    hours: int = Field(ge=1, le=168)


def _idle() -> IdleMatchManager:
    global idle_manager
    if idle_manager is None:
        idle_manager = IdleMatchManager(store, service, dlsite)
    return idle_manager


# E 站站点主机（非图片 CDN）的图片转发在封禁期间直接拒绝
imgproxy.ban_guard = lambda: _idle().ensure_manual_allowed()


@app.get("/health")
def health():
    return {
        "status": "ok",
        "version": app.version,
        "site": EH_SITE,
        "cookies": bool(EH_COOKIES),
        "bangumi_token": bool(BGM_TOKEN),
        "tagdb": {"rows": store.tag_db_count(), "version": store.get_meta("tagdb_version")},
        "http_resets": {"ehentai": client._client.stats() if hasattr(client._client, "stats") else None},
    }


@app.get("/api/books/{book_id}")
def get_book(book_id: str):
    return service.get_book(book_id)


@app.post("/api/books/register")
def register_books(req: RegisterBooksRequest):
    if len(req.books) > 200:
        raise HTTPException(status_code=400, detail="一次最多登记 200 本书")
    books, skipped = [], 0
    for book in req.books:
        name = book.name.strip()
        if not book.id.strip() or not name or len(name) > 500:
            skipped += 1  # 个别坏数据不应拖垮整批
            continue
        books.append({"id": book.id, "name": name, "pages": book.pages, "series_id": book.seriesId})
    return {"registered": store.register_books(books, touch=not req.bulk), "skipped": skipped}


def _display_title_payload():
    rows = store.list_display_titles()
    books = {r["target_id"]: {"zh": r["zh"], "source": r["source"]} for r in rows if r["kind"] == "book"}
    series = {r["target_id"]: {"zh": r["zh"], "source": r["source"]} for r in rows if r["kind"] == "series"}
    for sid, v in store.derived_series_titles().items():
        series.setdefault(sid, {"zh": v["zh"], "source": v["source"], "via_book": v["via_book"]})
    return {"books": books, "series": series}


@app.get("/api/display-titles")
def display_titles(if_none_match: str | None = Header(default=None, alias="If-None-Match")):
    payload = _display_title_payload()
    raw = json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()
    version = hashlib.sha256(raw).hexdigest()
    etag = f'"{version}"'
    headers = {"ETag": etag, "Cache-Control": "no-cache"}
    if if_none_match and if_none_match.strip() == etag:
        return Response(status_code=304, headers=headers)
    return JSONResponse(content={"version": version, **payload}, headers=headers)


@app.get("/api/ratings")
def ratings(if_none_match: str | None = Header(default=None, alias="If-None-Match")):
    """Local-only reputation data for the daily art picker."""
    payload = store.ratings_payload()
    raw = json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()
    etag = f'"{hashlib.sha256(raw).hexdigest()}"'
    headers = {"ETag": etag, "Cache-Control": "no-cache"}
    if if_none_match and if_none_match.strip() == etag:
        return Response(status_code=304, headers=headers)
    return JSONResponse(content=payload, headers=headers)


rating_refresher: RatingRefresher | None = None


def _refresher() -> RatingRefresher:
    global rating_refresher
    if rating_refresher is None:  # 测试里不跑 startup：按需建一个不启动线程的
        rating_refresher = RatingRefresher(store, service)
    return rating_refresher


@app.get("/api/ratings/refresh/status")
def ratings_refresh_status():
    return _refresher().status()


@app.post("/api/ratings/refresh")
def ratings_refresh():
    """榜单「刷新」按钮：把所有已绑定画廊标记为到期，后台线程马上开始逐批重拉。不阻塞。"""
    r = _refresher()
    if r._thread is None or not r._thread.is_alive():
        r.start()
    return r.request_refresh()


@app.get("/api/ratings/movers")
def ratings_movers(days: int = 7, limit: int = 50, dir: str = "all"):
    """最近 days 天 E 站评分变化最大的书（只读本地快照；快照从刷新功能上线那天开始积累）。

    dir=all/up/down/new；history_days 告诉前端快照攒了几天（不足 2 天时还看不出涨跌）。"""
    if dir not in ("all", "up", "down", "new"):
        raise HTTPException(status_code=400, detail="dir 只能是 all/up/down/new")
    counts = store.rating_refresh_counts(0)
    return {"days": days, "dir": dir, "history_days": counts["history_days"],
            "first_day": store.rating_history_first_day(), "items": store.rating_movers(days, limit, direction=dir)}


@app.get("/api/display-titles/search")
def display_title_search(q: str = "", limit: int = 50):
    return store.search_display_titles(q, limit)


@app.put("/api/books/{book_id}/display-title")
def set_book_display_title(book_id: str, req: DisplayTitleRequest):
    zh = req.zh.strip()
    if not zh:
        raise HTTPException(status_code=400, detail="zh 不能为空")
    if len(zh) > 200:
        raise HTTPException(status_code=400, detail="zh 长度不能超过 200")
    store.set_display_title(book_id, "book", zh, "manual")
    return {"display_title": store.display_title_value(book_id, "book")}


@app.delete("/api/books/{book_id}/display-title")
def delete_book_display_title(book_id: str):
    store.delete_display_title(book_id, "book", manual_only=True)
    return {"display_title": store.display_title_value(book_id, "book")}


@app.put("/api/series/{series_id}/display-title")
def set_series_display_title(series_id: str, req: DisplayTitleRequest):
    zh = req.zh.strip()
    if not zh:
        raise HTTPException(status_code=400, detail="zh 不能为空")
    if len(zh) > 200:
        raise HTTPException(status_code=400, detail="zh 长度不能超过 200")
    store.set_display_title(series_id, "series", zh, "manual")
    return {"display_title": store.display_title_value(series_id, "series")}


@app.delete("/api/series/{series_id}/display-title")
def delete_series_display_title(series_id: str):
    store.delete_display_title(series_id, "series", manual_only=True)
    return {"display_title": store.display_title_value(series_id, "series")}


@app.post("/api/books/{book_id}/match")
def auto_match(book_id: str, req: MatchRequest):
    return service.auto_match(book_id, req.titles, pages=req.pages, language=req.language)


@app.post("/api/books/{book_id}/bind")
def bind(book_id: str, req: BindRequest):
    return service.bind(book_id, req.gallery)


@app.delete("/api/books/{book_id}/binding")
def unbind(book_id: str):
    return service.unbind(book_id)


@app.post("/api/books/{book_id}/refresh")
def refresh(book_id: str):
    return service.refresh(book_id)


@app.get("/api/books/{book_id}/comments")
def comments(book_id: str, refresh: bool = False):
    return service.get_comments(book_id, force=refresh)


@app.get("/api/idle-match/status")
def idle_match_status():
    return _idle().status()


@app.post("/api/idle-match/pause")
def idle_match_pause(req: IdlePauseRequest):
    return _idle().pause(req.hours)


@app.post("/api/idle-match/resume")
def idle_match_resume():
    return _idle().resume()


@app.post("/api/idle-match/run-now")
def idle_match_run_now():
    return _idle().run_now()


@app.get("/api/unmatched")
def unmatched(source: str = "ehentai", limit: int = 100):
    """最近自动匹配失败/待确认的目标（含候选），按 at 倒序，已绑定的不返回。
    source=ehentai（默认，v1 行为）/ dlsite / bangumi / all；每项带 source、target_id（E 站另保留 book_id）。"""
    if source not in ("all", "ehentai", "dlsite", "bangumi"):
        raise HTTPException(status_code=400, detail="source 只能是 all/ehentai/dlsite/bangumi")
    return store.list_unmatched(source, max(1, min(limit, 500)))


@app.get("/api/unmatched/count")
def unmatched_count():
    """待确认（reason == needs_review）数量，给抽屉角标用。"""
    return store.count_needs_review()


@app.get("/api/img")
def proxy_img(url: str):
    """图片转发 + 磁盘缓存（主机白名单，见 imgproxy.py）。"""
    try:
        body, ct = imgproxy.get(url)
    except ImgError as e:
        raise HTTPException(status_code=e.status, detail=str(e)) from e
    return Response(
        content=body,
        media_type=ct,
        headers={"Cache-Control": "public, max-age=2592000", "X-Content-Type-Options": "nosniff"},
    )


# ---- 动态封面：范围 = MOTION_LIBRARIES 书库 + 手动名单（见 motion.py） ----
@app.exception_handler(MotionError)
def _motion_error(_: Request, exc: MotionError):
    return JSONResponse(status_code=exc.status, content={"detail": str(exc)})


@app.get("/api/motion")
def motion_index(if_none_match: str | None = Header(default=None, alias="If-None-Match")):
    """已有成片的系列 {系列ID: {size, mtime}}，给前端决定哪些封面能播放。"""
    payload, stale = motion.index_snapshot()
    etag = '"' + hashlib.sha1(json.dumps(payload, sort_keys=True).encode()).hexdigest() + '"'
    headers = {"ETag": etag, "Cache-Control": "no-cache"}
    if stale:
        headers["X-Motion-Stale"] = "1"
    if if_none_match == etag:
        return Response(status_code=304, headers=headers)
    return JSONResponse(content=payload, headers=headers)


@app.get("/api/motion/queue")
def motion_queue():
    """范围内还没有成片的系列，给生成脚本用。"""
    return motion.queue()


@app.get("/api/motion/allow")
def motion_allow_list():
    return motion.allow_list()


@app.put("/api/motion/allow/{series_id}")
def motion_allow(series_id: str):
    return motion.allow(series_id)


@app.delete("/api/motion/allow/{series_id}")
def motion_disallow(series_id: str):
    return motion.store.set_allowed(series_id, False)


@app.get("/api/motion/series/{series_id}")
def motion_series_lookup(series_id: str):
    """Read-only existence check for ambiguous raw IDs in the allow-list CLI."""
    if not valid_id(series_id):
        raise MotionError(400, "系列 ID 不合法")
    series = motion.komga.series(series_id)
    if not isinstance(series, dict) or series.get("id") != series_id:
        raise MotionError(502, "Komga 系列响应不合法")
    return {"series_id": series_id}


@app.get("/api/motion/series-of-book/{book_id}")
def motion_series_of_book(book_id: str):
    return {"series_id": motion.komga.series_of_book(book_id)}


@app.get("/api/motion/cover/{series_id}")
def motion_cover(series_id: str):
    body, ct = motion.cover(series_id)
    return Response(content=body, media_type=ct, headers={"Cache-Control": "no-store", "X-Content-Type-Options": "nosniff"})


@app.get("/api/motion/{series_id}")
def motion_get(series_id: str):
    path = motion.file(series_id)
    if path is None:
        raise HTTPException(status_code=404, detail="没有动态封面")
    return FileResponse(path, media_type="video/mp4", headers={"Cache-Control": "no-cache"})


@app.put("/api/motion/{series_id}")
async def motion_put(series_id: str, request: Request):
    declared = request.headers.get("content-length")
    if declared and declared.isdigit() and int(declared) > MOTION_MAX_VIDEO_BYTES:
        raise HTTPException(status_code=413, detail="视频超过 8 MB")
    body = bytearray()
    async for chunk in request.stream():
        body += chunk
        if len(body) > MOTION_MAX_VIDEO_BYTES:
            raise HTTPException(status_code=413, detail="视频超过 8 MB")
    if not await run_in_threadpool(motion.in_scope, series_id):
        raise HTTPException(status_code=403, detail="这个系列不在动态封面范围内")
    return motion.store.save(series_id, bytes(body))


@app.delete("/api/motion/{series_id}")
def motion_delete(series_id: str):
    return {"deleted": motion.store.delete(series_id)}


@app.post("/api/tags/translate")
def add_translation(req: TranslateRequest):
    en, zh = req.value_en.strip(), req.value_zh.strip()
    if not en or not zh:
        raise HTTPException(status_code=400, detail="value_en/value_zh 必填")
    store.set_override(f"{req.namespace}:{en}" if req.namespace else en, zh)
    return {"ok": True}


@app.post("/api/tags/sync")
def sync_tags():
    try:
        return tagdb.sync(store)
    except Exception as e:  # noqa: BLE001
        raise HTTPException(status_code=502, detail=f"标签库同步失败: {e!r}") from e


# ---- Bangumi：商业漫画，按 Komga 系列 ID 绑定 ----
class SeriesMatchRequest(BaseModel):
    titles: list[str] = Field(default_factory=list, description="系列名 / 书名变体")


class SeriesBindRequest(BaseModel):
    subject: str = Field(description="bgm.tv/subject/ID 链接或数字 ID")


@app.get("/api/series/{series_id}/bangumi")
def bgm_get(series_id: str):
    return bangumi.get(series_id)


@app.post("/api/series/{series_id}/bangumi/match")
def bgm_match(series_id: str, req: SeriesMatchRequest):
    return bangumi.match(series_id, req.titles)


@app.post("/api/series/{series_id}/bangumi/bind")
def bgm_bind(series_id: str, req: SeriesBindRequest):
    return bangumi.bind(series_id, req.subject)


@app.post("/api/series/{series_id}/bangumi/refresh")
def bgm_refresh(series_id: str):
    return bangumi.get(series_id, force=True)


@app.delete("/api/series/{series_id}/bangumi")
def bgm_unbind(series_id: str):
    return bangumi.unbind(series_id)


# ---- DLsite：按 Komga 书 ID 绑定 ----
class WorkBindRequest(BaseModel):
    work: str = Field(description="DLsite 作品页链接或 RJ/BJ/VJ 编号")


@app.get("/api/books/{book_id}/dlsite")
def dl_get(book_id: str):
    return dlsite.get(book_id)


@app.post("/api/books/{book_id}/dlsite/match")
def dl_match(book_id: str, req: SeriesMatchRequest):
    return dlsite.match(book_id, req.titles)


@app.post("/api/books/{book_id}/dlsite/bind")
def dl_bind(book_id: str, req: WorkBindRequest):
    return dlsite.bind(book_id, req.work)


@app.post("/api/books/{book_id}/dlsite/refresh")
def dl_refresh(book_id: str):
    return dlsite.get(book_id, force=True)


@app.delete("/api/books/{book_id}/dlsite")
def dl_unbind(book_id: str):
    return dlsite.unbind(book_id)


@app.post("/api/display-titles/mt/run")
def run_title_mt():
    # 不占用请求线程：唤醒后台线程，立即返回当前状态
    title_mt.wake()
    return {"started": True, **title_mt.status()}


@app.get("/api/display-titles/mt/status")
def title_mt_status():
    return title_mt.status()
