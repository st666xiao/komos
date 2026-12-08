"""Read-only sampling and page access, sharing MotionService's fail-closed guard."""
import json
import os
import random
import threading
import time

from fastapi import HTTPException, Query
from fastapi.responses import Response

from .motion import GUARD_CACHE_SECONDS, MOTION_MAX_COVER_BYTES, MotionError, normalized, valid_id


class StoryService:
    def __init__(self, motion, store):
        self.motion, self.store = motion, store
        self._checks = {}
        self._lock = threading.Lock()

    def _read(self, function, *args, **kwargs):
        try:
            return function(*args, **kwargs)
        except MotionError as exc:
            raise HTTPException(404 if exc.status == 404 else 502, str(exc)) from exc
        except Exception as exc:
            raise HTTPException(502, "Komga 读取失败") from exc

    def checked_book(self, book_id):
        if not valid_id(book_id):
            raise HTTPException(400, "书籍 ID 不合法")
        reader = self.motion.komga
        book = self._read(reader.book, book_id)
        if not isinstance(book, dict) or not valid_id(book.get("seriesId")):
            raise HTTPException(502, "Komga 书籍没有合法关联系列")
        sid = book["seriesId"]
        series = self._read(reader.series, sid)
        libraries = self._read(reader.libraries)
        if not isinstance(series, dict) or not isinstance(libraries, dict):
            raise HTTPException(502, "Komga 系列响应不合法")
        library = libraries.get(str(book.get("libraryId") or series.get("libraryId", "")))
        if not isinstance(library, str) or not library.strip():
            raise HTTPException(502, "Komga 书库信息缺失")
        scope = {normalized(s) for s in os.environ.get("STORY_LIBRARIES", "New同人志,同人志,MM").split(",") if s.strip()}
        if normalized(library) not in scope:
            raise HTTPException(403, "不在剧情测试书库范围内")
        # Invalidate cached decisions when bindings, metadata or blacklist change.
        revision = self._read(self.motion._sync_revision)
        now = time.monotonic()
        with self._lock:
            cached = self._checks.get(book_id)
        if cached and cached[1:3] == (sid, revision) and now - cached[0] < GUARD_CACHE_SECONDS:
            blocked, reason = cached[3:]
        else:
            # Preload the exact book, rather than accidentally inspecting only the
            # series' first book. All Komga errors propagate before the guard runs.
            context = {"series": series, "library": library, "book": book,
                       "book_id": book_id, "books_loaded": True}
            blocked, reason = self._read(self.motion.minor_guard.check, sid, context=context)
            if self._read(self.motion._sync_revision) != revision:
                raise HTTPException(502, "检查期间元数据发生变化，请重试")
            with self._lock:
                self._checks[book_id] = (time.monotonic(), sid, revision, blocked, reason)
        if blocked:
            raise HTTPException(403, reason)
        media = book.get("media")
        pages = media.get("pagesCount") if isinstance(media, dict) else None
        if not isinstance(pages, int) or isinstance(pages, bool) or pages < 0:
            raise HTTPException(502, "Komga 页数响应不合法")
        return sid, pages

    def _metadata(self, book_id):
        binding = self.store.get_binding(book_id)
        cached = self.store.get_cached(binding["gid"]) if binding else None
        return cached[0] if cached else {}

    def book(self, book_id):
        sid, pages = self.checked_book(book_id)
        return {"book_id": book_id, "series_id": sid, "page_count": pages,
                "category": self._read(self._metadata, book_id).get("category")}

    def page(self, book_id, n):
        _, pages = self.checked_book(book_id)
        if not 1 <= n <= pages:
            raise HTTPException(404, "页码越界")
        response = self._read(self.motion.komga._get, f"/api/v1/books/{book_id}/pages/{n}", {"convert": "jpeg"})
        if response.status_code != 200:
            raise HTTPException(404 if response.status_code == 404 else 502, "Komga 页面读取失败")
        if len(response.content) > MOTION_MAX_COVER_BYTES:
            raise HTTPException(502, "页面超过大小限制")
        return Response(response.content, media_type="image/jpeg")

    @staticmethod
    def original(data):
        parody = [normalized(t).split(":", 1)[1].strip() for t in data.get("tags", [])
                  if isinstance(t, str) and normalized(t).startswith("parody:")]
        return all(t == "original" for t in parody)

    def candidates(self, count, categories, min_pages, max_pages, seed, original_only=False):
        wanted = {s.strip().casefold() for s in categories.split(",") if s.strip()}
        if not wanted or max_pages < min_pages:
            raise HTTPException(422, "分类或页数区间不合法")
        # Only SELECTs; no Store mutations and no metadata refresh/network access.
        with self.store._lock:
            rows = self.store._conn.execute(
                "SELECT b.book_id, c.data_json FROM bindings b LEFT JOIN cache c ON c.gid=b.gid ORDER BY b.book_id"
            ).fetchall()
        pool = []
        skipped = {"library": 0, "minor": 0, "error": 0}
        for row in rows:
            try:
                if row["data_json"] is None:
                    skipped["error"] += 1
                    continue
                data = json.loads(row["data_json"])
                pages = int(data.get("pages", 0))
                if str(data.get("category", "")).casefold() in wanted and min_pages <= pages <= max_pages and (not original_only or self.original(data)):
                    pool.append((row["book_id"], data, pages))
            except (ValueError, TypeError, AttributeError):
                continue
        random.Random(seed).shuffle(pool)
        out, checked = [], 0
        for bid, data, pages in pool[:count * 20]:
            checked += 1
            if not data or not isinstance(data.get("tags"), list) or not any(isinstance(t, str) and t.strip() for t in data["tags"]):
                skipped["error"] += 1
                continue
            try:
                sid, _ = self.checked_book(bid)
            except HTTPException as exc:
                key = "library" if exc.detail == "不在剧情测试书库范围内" else "minor" if exc.status_code == 403 else "error"
                skipped[key] += 1
                continue
            out.append({"book_id": bid, "series_id": sid, "pages": pages, "original": self.original(data),
                        **{k: data.get(k) for k in ("category", "language", "title", "title_jpn")}})
            if len(out) == count:
                break
        return {"candidates": out, "checked": checked, "skipped": skipped}

    def _series_books(self, sid):
        books, page = [], 0
        while True:
            data = self._read(self.motion.komga._json, f"/api/v1/series/{sid}/books",
                              {"size": 200, "page": page, "sort": "metadata.numberSort,asc"})
            if not isinstance(data, dict) or not isinstance(data.get("content"), list):
                raise HTTPException(502, "Komga 话列表响应不合法")
            books.extend(data["content"])
            if data.get("last", True):
                break
            page += 1
        return sorted(books, key=lambda b: (float((b.get("metadata") or {})["numberSort"]), str(b["id"])))

    def mm_candidates(self, count, chapters, max_votes, seed, max_pages=120):
        reader = self.motion.komga
        libs = self._read(reader.libraries)
        series = []
        for lid, name in libs.items():
            if normalized(name) == "mm":
                series.extend(self._read(reader.library_series, lid))
        series.sort(key=lambda s: s["id"])
        random.Random(seed).shuffle(series)
        out, checked = [], 0
        skipped = dict.fromkeys(("no_bangumi", "popular", "short", "minor", "error"), 0)
        for item in series[:count * 30]:
            checked += 1
            sid = item["id"]
            try:
                binding = self.store.get_ext_binding(sid, "bangumi")
                cached = self.store.get_source_cache("bangumi", binding["ext_id"]) if binding else None
                if not cached:
                    skipped["no_bangumi"] += 1
                    continue
                data = cached[0]
                votes = data.get("rating_count")
                if not isinstance(votes, int) or isinstance(votes, bool) or votes < 0:
                    skipped["error"] += 1
                    continue
                if votes > max_votes:
                    skipped["popular"] += 1
                    continue
                books = self._series_books(sid)
                if len(books) < chapters:
                    skipped["short"] += 1
                    continue
                chosen, total_pages = [], 0
                for book in books[:chapters]:
                    _, pages = self.checked_book(book["id"])
                    if chosen and total_pages + pages > max_pages:
                        break
                    chosen.append({"book_id": book["id"], "number": book["metadata"].get("number", book["metadata"]["numberSort"]), "pages": pages})
                    total_pages += pages
                out.append({"series_id": sid, "title": item.get("metadata", {}).get("title") or item.get("name", ""),
                            "bgm_votes": votes, "bgm_rating": data.get("rating"), "books": chosen})
                if len(out) == count:
                    break
            except HTTPException as exc:
                skipped["minor" if exc.status_code == 403 else "error"] += 1
            except (KeyError, TypeError, ValueError, AttributeError):
                skipped["error"] += 1
        return {"candidates": out, "checked": checked, "skipped": skipped}


def register_routes(app, get_motion, get_store):
    """Resolve shared instances lazily, also allowing isolated offline fixtures."""
    state = []

    def service():
        motion, store = get_motion(), get_store()
        if not state or state[0].motion is not motion or state[0].store is not store:
            state[:] = [StoryService(motion, store)]
        return state[0]

    def candidates(count: int = Query(5, ge=1, le=20), categories: str = Query(..., min_length=1),
                   min_pages: int = Query(8, ge=1), max_pages: int = Query(60, ge=1), seed: int | None = None,
                   original_only: bool = False):
        return service().candidates(count, categories, min_pages, max_pages, seed, original_only)

    def mm_candidates(count: int = Query(1, ge=1, le=10), chapters: int = Query(3, ge=1, le=10),
                      max_votes: int = Query(500, ge=0), seed: int | None = None, max_pages: int = Query(120, ge=1)):
        return service().mm_candidates(count, chapters, max_votes, seed, max_pages)

    def book(book_id: str):
        return service().book(book_id)

    def page(book_id: str, n: int):
        return service().page(book_id, n)

    app.add_api_route("/api/story/candidates", candidates, methods=["GET"])
    app.add_api_route("/api/story/mm-candidates", mm_candidates, methods=["GET"])
    app.add_api_route("/api/story/book/{book_id}", book, methods=["GET"])
    app.add_api_route("/api/story/book/{book_id}/page/{n}", page, methods=["GET"])
