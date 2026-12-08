"""动态封面：给局域网里的生成脚本提供 Komga 原封面，并保存/分发生成好的循环短片。

范围由服务端控制：只处理 MOTION_LIBRARIES 里的书库，加上手动加入名单的系列。
对 Komga 只读（系列信息、第一本书的第 1 页 / 缩略图），绝不写 Komga。
"""
import json
import logging
import os
import re
import tempfile
import threading
import time
import unicodedata
from urllib.parse import quote

import httpx

from .config import DATA_DIR, KOMGA_BASE_URL, REQUEST_TIMEOUT
from .cover import distance, valid_book_id

MOTION_LIBRARIES = [n.strip() for n in os.environ.get("MOTION_LIBRARIES", "MM").split(",") if n.strip()]
MOTION_MAX_VIDEO_BYTES = 8 * 1024 * 1024
MOTION_MAX_COVER_BYTES = 30 * 1024 * 1024
MOTION_SAME_IMAGE_DISTANCE = 6   # 缩略图与第 1 页的哈希距离不超过它才算同一张图
_ID_RE = re.compile(r"[0-9A-Z]{8,32}")

# 这些词只用于动态封面安全兜底。不要把「幼」作为单独字符匹配；例如「幼妻」
# 是成人角色设定，按要求不因这个词单独拦截。
MINOR_E_TAG_VALUES = frozenset({
    "lolicon", "shotacon", "toddlercon", "oppai loli", "low lolicon",
    "low shotacon", "kodomo doushi",
})
MINOR_KEYWORDS = (
    "loli", "ロリ", "萝莉", "蘿莉", "幼女", "幼儿", "幼兒", "幼児", "幼童",
    "幼体", "幼體", "幼年", "小学生", "小學生", "comic lo", "ロリババア",
    "メスガキ", "雌小鬼", "ちびっこ", "園児", "ろり", "ショタ", "しょた", "正太", "shota", "kodomo doushi",
)
def normalized(value: str) -> str:
    return unicodedata.normalize("NFKC", value).strip().casefold()


def keyword_hit(value: str) -> str | None:
    text = normalized(value)
    for word in (*MINOR_KEYWORDS, "js"):
        needle = normalized(word)
        if needle.isascii():
            if needle in {"loli", "shota"}:
                pattern = r"(?<![a-z])" + re.escape(needle)
            elif needle in {"kodomo doushi", "comic lo"}:
                pattern = r"(?<![a-z])" + r"\s+".join(map(re.escape, needle.split())) + r"(?![a-z])"
            else:
                pattern = r"(?<![a-z0-9_])" + re.escape(needle) + r"(?![a-z0-9_])"
            if re.search(pattern, text):
                return word
        elif needle in text:
            return word
    return None


def automatic_library(name: str) -> bool:
    return normalized(name) in {normalized(item) for item in MOTION_LIBRARIES}


logger = logging.getLogger(__name__)
GUARD_CACHE_SECONDS = 600
MINOR_CHARACTER_EXAMPLES = ("akatsuki", "hibiki", "ikazuchi", "inazuma")


class MotionError(Exception):
    def __init__(self, status: int, detail: str):
        super().__init__(detail)
        self.status = status


def valid_id(value) -> bool:
    return valid_book_id(value) and bool(_ID_RE.fullmatch(str(value)))


class MotionStore:
    """磁盘上的成片（<DATA_DIR>/motion/<系列ID>.mp4）和手动名单（allow.json）。"""

    def __init__(self, root: str | None = None):
        self.root = root or os.path.join(DATA_DIR, "motion")
        self._lock = threading.Lock()

    def _path(self, series_id: str) -> str:
        if not valid_id(series_id):
            raise MotionError(400, "系列 ID 不合法")
        return os.path.join(self.root, f"{series_id}.mp4")

    # ---- 成片 ----
    def save(self, series_id: str, body: bytes) -> dict:
        path = self._path(series_id)
        if len(body) > MOTION_MAX_VIDEO_BYTES:
            raise MotionError(413, "视频超过 8 MB")
        if len(body) < 12 or body[4:8] != b"ftyp":
            raise MotionError(400, "不是 MP4 文件")
        os.makedirs(self.root, exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=self.root, suffix=".part")
        try:
            with os.fdopen(fd, "wb") as f:
                f.write(body)
            os.replace(tmp, path)
        except Exception:
            if os.path.exists(tmp):
                os.unlink(tmp)
            raise
        return self.info(series_id)

    def file(self, series_id: str) -> str | None:
        path = self._path(series_id)
        return path if os.path.isfile(path) else None

    def info(self, series_id: str) -> dict | None:
        path = self.file(series_id)
        if path is None:
            return None
        st = os.stat(path)
        return {"size": st.st_size, "mtime": int(st.st_mtime)}

    def delete(self, series_id: str) -> bool:
        path = self.file(series_id)
        if path is None:
            return False
        os.unlink(path)
        return True

    def index(self) -> dict:
        out = {}
        if os.path.isdir(self.root):
            for name in sorted(os.listdir(self.root)):
                stem, ext = os.path.splitext(name)
                if ext == ".mp4" and valid_id(stem):
                    st = os.stat(os.path.join(self.root, name))
                    out[stem] = {"size": st.st_size, "mtime": int(st.st_mtime)}
        return out

    # ---- 手动名单 ----
    def _allow_path(self) -> str:
        return os.path.join(self.root, "allow.json")

    def allowed(self) -> list[str]:
        try:
            with open(self._allow_path(), encoding="utf-8") as f:
                data = json.load(f)
        except (OSError, ValueError):
            return []
        return [s for s in data if valid_id(s)] if isinstance(data, list) else []

    def set_allowed(self, series_id: str, allow: bool) -> list[str]:
        if not valid_id(series_id):
            raise MotionError(400, "系列 ID 不合法")
        with self._lock:
            current = self.allowed()
            if allow and series_id not in current:
                current.append(series_id)
            if not allow and series_id in current:
                current.remove(series_id)
            os.makedirs(self.root, exist_ok=True)
            tmp = self._allow_path() + ".part"
            with open(tmp, "w", encoding="utf-8") as f:
                json.dump(current, f)
            os.replace(tmp, self._allow_path())
            return current


class KomgaReader:
    """只读 Komga 客户端。密钥在运行时从环境变量读取，不复制到别处，也不进日志。"""

    def __init__(self, http_client=None):
        self.http_client = http_client
        self._libs: tuple[float, dict] | None = None

    def _get(self, path: str, params=None):
        key = os.environ.get("KOMGA_API_KEY", "").strip()
        if not key:
            raise MotionError(503, "未配置 KOMGA_API_KEY")
        base = os.environ.get("KOMGA_BASE_URL", KOMGA_BASE_URL).rstrip("/")
        headers = {"X-API-Key": key}
        try:
            if self.http_client is not None:
                return self.http_client.get(base + path, params=params, headers=headers, timeout=REQUEST_TIMEOUT)
            with httpx.Client(timeout=REQUEST_TIMEOUT) as client:
                return client.get(base + path, params=params, headers=headers)
        except httpx.HTTPError as e:
            raise MotionError(502, "Komga 无法访问") from e

    def _json(self, path: str, params=None):
        r = self._get(path, params)
        if r.status_code == 404:
            raise MotionError(404, "Komga 里没有这个条目")
        if r.status_code != 200:
            raise MotionError(502, f"Komga 返回 {r.status_code}")
        try:
            return r.json()
        except (ValueError, UnicodeError):
            raise MotionError(502, "Komga JSON 响应不合法") from None

    def libraries(self, *, refresh: bool = False) -> dict:
        """{书库ID: 名称}，缓存 5 分钟。"""
        now = time.time()
        if not refresh and self._libs and now - self._libs[0] < 300:
            return self._libs[1]
        data = self._json("/api/v1/libraries")
        if not isinstance(data, list) or any(not isinstance(item, dict) or "id" not in item for item in data):
            raise MotionError(502, "Komga 书库列表响应不合法")
        libs = {str(x["id"]): x["name"] if isinstance(x.get("name"), str) else "" for x in data}
        self._libs = (now, libs)
        return libs

    def motion_library_ids(self) -> list[str]:
        return [lid for lid, name in self.libraries().items() if name.strip() and automatic_library(name)]

    def series(self, series_id: str) -> dict:
        return self._json(f"/api/v1/series/{quote(series_id, safe='')}")

    def book(self, book_id: str) -> dict:
        return self._json(f"/api/v1/books/{quote(book_id, safe='')}")

    def series_context(self, series_id: str, *, series: dict | None = None) -> dict:
        """Read the first book; errors must reach the fail-closed guard."""
        series = self.series(series_id) if series is None else series
        books = self._json(
            f"/api/v1/series/{quote(series_id, safe='')}/books",
            {"size": 1, "sort": "metadata.numberSort,asc"},
        )
        content = books.get("content") if isinstance(books, dict) else None
        if not isinstance(content, list) or not content or not isinstance(content[0], dict):
            raise MotionError(502, "无法确认：系列没有可读取的书籍")
        book_id = content[0].get("id")
        if not valid_id(book_id):
            raise MotionError(502, "无法确认：书籍 ID 不合法")
        book = self.book(book_id)
        if not isinstance(book, dict):
            raise MotionError(502, "无法确认：书籍信息不合法")
        return {"series": series, "book": book, "book_id": book_id}

    def series_of_book(self, book_id: str) -> str:
        if not valid_id(book_id):
            raise MotionError(400, "书籍 ID 不合法")
        book = self.book(book_id)
        for value in (
            book.get("seriesId"),
            (book.get("metadata") or {}).get("seriesId"),
            (book.get("series") or {}).get("id") if isinstance(book.get("series"), dict) else None,
        ):
            if value:
                value = str(value)
                if valid_id(value):
                    return value
        raise MotionError(502, "Komga 书籍没有关联系列")

    def library_series(self, library_id: str) -> list[dict]:
        out, page = [], 0
        while True:
            data = self._json("/api/v1/series", {"library_id": library_id, "size": 200, "page": page})
            if (not isinstance(data, dict) or not isinstance(data.get("content"), list)
                    or any(not isinstance(item, dict) or not valid_id(item.get("id")) for item in data["content"])):
                raise MotionError(502, "Komga 系列列表响应不合法")
            out += [dict(s, libraryId=library_id) for s in data["content"]]
            if data.get("last", True) or not data["content"]:
                return out
            page += 1

    def library_books(self, library_id: str) -> list[dict]:
        """Bulk book metadata for manually selected, single-book series in an index."""
        out, page = [], 0
        while True:
            data = self._json("/api/v1/books", {"library_id": library_id, "size": 200,
                                              "page": page, "sort": "metadata.numberSort,asc"})
            if not isinstance(data, dict) or not isinstance(data.get("content"), list):
                raise MotionError(502, "Komga 书籍列表响应不合法")
            out.extend(data["content"])
            if data.get("last", True) or not data["content"]:
                return out
            page += 1

    def cover(self, series_id: str) -> tuple[bytes, str]:
        """系列封面 = Komga 界面上显示的那张（系列缩略图）。

        第一本书的第 1 页只有在和缩略图是同一张图时才用来换成原尺寸；章节制的书库里
        第 1 页是正文而不是封面，这时保留缩略图。
        """
        sid = quote(series_id, safe="")
        r = self._get(f"/api/v1/series/{sid}/thumbnail")
        if r.status_code != 200 or not 0 < len(r.content) <= MOTION_MAX_COVER_BYTES:
            raise MotionError(502, "取不到封面")
        thumb, thumb_type = r.content, r.headers.get("content-type", "image/jpeg")
        try:
            books = self._json(f"/api/v1/series/{sid}/books", {"size": 1, "sort": "metadata.numberSort,asc"})
            content = books.get("content") or []
            if content:
                bid = quote(str(content[0]["id"]), safe="")
                page = self._get(f"/api/v1/books/{bid}/pages/1", {"convert": "jpeg"})
                if (page.status_code == 200 and 0 < len(page.content) <= MOTION_MAX_COVER_BYTES
                        and distance(thumb, page.content) <= MOTION_SAME_IMAGE_DISTANCE):
                    return page.content, page.headers.get("content-type", "image/jpeg")
        except Exception:  # 第 1 页取不到 / 解码失败都退回缩略图
            pass
        return thumb, thumb_type


class MotionService:
    def __init__(self, store: MotionStore | None = None, komga: KomgaReader | None = None,
                 eh_store=None, *, e_store=None, metadata_store=None):
        self.store = store or MotionStore()
        self.komga = komga or KomgaReader()
        self.eh_store = eh_store if eh_store is not None else (e_store if e_store is not None else metadata_store)
        self.minor_guard = MinorGuard(
            self.komga, self.eh_store,
            blacklist_path=os.path.join(self.store.root, "minor_characters.txt"),
        )
        self._checks = {}
        self._source_revision = None
        self._cache_generation = 0
        self._check_lock = threading.RLock()
        self._last_index = None

    def _sync_revision(self) -> int:
        # File I/O and Store access happen outside the cache lock.
        revision = (self.minor_guard.blacklist_revision(),
                    self.eh_store.motion_revision() if hasattr(self.eh_store, "motion_revision") else None)
        with self._check_lock:
            if revision != self._source_revision:
                self._checks.clear()
                self._cache_generation += 1
                self._source_revision = revision
            return self._cache_generation

    def _status(self, series_id: str, *, context: dict | None = None,
                fresh: bool = False) -> tuple[dict, bool, str]:
        if not valid_id(series_id):
            raise MotionError(400, "系列 ID 不合法")
        for _ in range(3):
            generation = self._sync_revision()
            now = time.monotonic()
            with self._check_lock:
                cached = self._checks.get(series_id)
                if not fresh and cached and now - cached[0] < GUARD_CACHE_SECONDS:
                    return cached[1:]
            # Never hold the global cache lock over a Komga request or a guard check.
            current = dict(context) if context is not None else {"series": self.komga.series(series_id)}
            series = current["series"]
            if not isinstance(series, dict):
                raise MotionError(502, "Komga 系列响应不合法")
            if "library" not in current:
                library = self.komga.libraries(refresh=fresh).get(str(series.get("libraryId", "")))
                current["library"] = library if isinstance(library, str) else ""
            blocked, reason = self.minor_guard.check(series_id, context=current)
            if self._sync_revision() != generation:
                continue
            with self._check_lock:
                if generation == self._cache_generation:
                    self._checks[series_id] = (time.monotonic(), current, blocked, reason)
                    return current, blocked, reason
        raise MotionError(503, "动态封面检查期间元数据发生变化，请重试")

    def scope_status(self, series_id: str, *, fresh: bool = False) -> tuple[bool, str | None]:
        context, blocked, reason = self._status(series_id, fresh=fresh)
        if blocked:
            return False, reason
        return (automatic_library(context["library"]) or series_id in self.store.allowed()), None

    def in_scope(self, series_id: str, *, fresh: bool = True) -> bool:
        ok, reason = self.scope_status(series_id, fresh=fresh)
        if reason:
            raise MotionError(403, reason)
        return ok

    def allow(self, series_id: str) -> list[str]:
        _, blocked, reason = self._status(series_id, fresh=True)
        if blocked:
            raise MotionError(403, reason)
        return self.store.set_allowed(series_id, True)

    def allow_list(self) -> list[dict]:
        result = []
        for sid in self.store.allowed():
            try:
                _, blocked, reason = self._status(sid)
            except MotionError as exc:
                blocked, reason = True, str(exc)
            result.append({"id": sid, "blocked": blocked, "reason": reason})
        return result

    def cover(self, series_id: str) -> tuple[bytes, str]:
        if not self.in_scope(series_id):
            raise MotionError(403, "这个系列不在动态封面范围内")
        return self.komga.cover(series_id)

    def file(self, series_id: str) -> str | None:
        path = self.store.file(series_id)
        if path is not None:
            try:
                if self.in_scope(series_id, fresh=False):
                    return path
            except MotionError:
                pass
        return None

    def _index_contexts(self, ids: set[str], allowed: set[str]) -> dict:
        libraries = self.komga.libraries(refresh=True)
        contexts = {}
        # MM takes exactly the same metadata path as queue(), including saved series.
        for lid, library in libraries.items():
            if not library.strip() or not automatic_library(library):
                continue
            for series in self.komga.library_series(lid):
                sid = series.get("id")
                if sid in ids:
                    contexts[sid] = {"series": series, "library": library}
        remaining = (ids & allowed) - contexts.keys()
        for lid, library in libraries.items():
            if not remaining:
                break
            if not library.strip() or automatic_library(library):
                continue
            selected = {series["id"]: series for series in self.komga.library_series(lid)
                        if series.get("id") in remaining}
            if not selected:
                continue
            first_books = {}
            for book in self.komga.library_books(lid):
                if not isinstance(book, dict):
                    raise MotionError(502, "Komga 书籍列表响应不合法")
                first_books.setdefault(book.get("seriesId"), book)
            for sid, series in selected.items():
                book = first_books.get(sid)
                contexts[sid] = {"series": series, "library": library, "books_loaded": True,
                                 "book": book, "book_id": book.get("id") if book else None}
            remaining -= selected.keys()
        return contexts

    def index_snapshot(self) -> tuple[dict, bool]:
        """Publish a complete success or the last success marked as stale."""
        try:
            generation = self._sync_revision()
            done = self.store.index()
            allowed = set(self.store.allowed())
            contexts = self._index_contexts(set(done), allowed) if done else {}
            result = {}
            for sid, context in contexts.items():
                current, blocked, _ = self._status(sid, context=context)
                if not blocked and (automatic_library(current["library"]) or sid in allowed):
                    result[sid] = done[sid]
            if self._sync_revision() != generation:
                raise MotionError(503, "动态封面索引期间元数据发生变化，请重试")
            with self._check_lock:
                if generation != self._cache_generation:
                    raise MotionError(503, "动态封面索引期间元数据发生变化，请重试")
                self._last_index = result
            return dict(result), False
        except MotionError:
            with self._check_lock:
                previous = self._last_index
            if previous is None:
                raise MotionError(503, "动态封面索引暂不可用，尚无成功快照") from None
            return dict(previous), True

    def index(self) -> dict:
        return self.index_snapshot()[0]

    def queue(self) -> list[dict]:
        """Only explicitly named libraries, with MM metadata read in library pages."""
        done = self.store.index()
        seen, out = set(), []
        libraries = self.komga.libraries()
        for lid in self.komga.motion_library_ids():
            library = libraries.get(lid)
            if not isinstance(library, str) or not library.strip():
                continue
            for series in self.komga.library_series(lid):
                sid = series.get("id")
                if not valid_id(sid) or sid in seen or sid in done:
                    continue
                seen.add(sid)
                # library_series retains metadata.tags/title instead of discarding it.
                series = dict(series, libraryId=lid)
                try:
                    _, blocked, _ = self._status(sid, context={"series": series, "library": library})
                    if not blocked:
                        out.append({"id": sid, "name": series.get("name", ""), "library": library})
                except MotionError:
                    continue
        for sid in self.store.allowed():
            if sid in seen or sid in done:
                continue
            seen.add(sid)
            try:
                context, blocked, _ = self._status(sid)
                if not blocked and context["library"].strip():
                    out.append({"id": sid, "name": context["series"].get("name", ""),
                                "library": context["library"]})
            except MotionError:
                continue
        return out


class MinorGuard:
    """Fail closed for manually selected libraries; MM uses series-list evidence."""

    def __init__(self, komga: KomgaReader, eh_store=None, blacklist_path: str | None = None, *,
                 e_store=None, metadata_store=None):
        self.komga = komga
        self.eh_store = eh_store if eh_store is not None else (e_store if e_store is not None else metadata_store)
        self.blacklist_path = blacklist_path or os.path.join(DATA_DIR, "motion", "minor_characters.txt")
        self._characters = set()
        self._signature = None
        self._blacklist_error = ""
        self._logged_error = None
        self._characters_lock = threading.RLock()
        self._initialized = False
        self.initialized_path = os.path.join(os.path.dirname(self.blacklist_path), "minor_characters.initialized")

    def _mark_initialized(self) -> None:
        try:
            with open(self.initialized_path, "x", encoding="ascii") as stream:
                stream.write("initialized\n")
        except FileExistsError:
            pass
        self._initialized = True

    def _load_characters(self) -> set[str]:
        with self._characters_lock:
            return self._read_characters()

    def _read_characters(self) -> set[str]:
        try:
            try:
                stat = os.stat(self.blacklist_path)
            except FileNotFoundError:
                if self._initialized or os.path.lexists(self.initialized_path):
                    raise FileNotFoundError("initialized blacklist missing") from None
                os.makedirs(os.path.dirname(self.blacklist_path) or ".", exist_ok=True)
                # Reserve initialization before writing; another service/process
                # must not interpret a missing, previously initialized file as new.
                with open(self.initialized_path, "x", encoding="ascii") as stream:
                    stream.write("initialized\n")
                self._initialized = True
                try:
                    with open(self.blacklist_path, "x", encoding="utf-8") as stream:
                        stream.write("\n".join(MINOR_CHARACTER_EXAMPLES) + "\n")
                except FileExistsError:
                    pass
                stat = os.stat(self.blacklist_path)
            if not self._initialized:
                # Migration: preserve an existing user blacklist and add only its marker.
                self._mark_initialized()
            signature = (stat.st_mtime_ns, stat.st_ctime_ns, stat.st_size, stat.st_ino)
            if signature != self._signature or self._blacklist_error:
                with open(self.blacklist_path, encoding="utf-8") as stream:
                    values = set()
                    for line in stream:
                        value = normalized(line)
                        if not value or value.startswith("#"):
                            continue
                        if value.startswith("character:"):
                            value = value.split(":", 1)[1].strip()
                        if value:
                            values.add(value)
                self._characters = values
                self._signature = signature
                self._blacklist_error = ""
                self._logged_error = None
        except (OSError, UnicodeError):
            self._characters = set()
            self._signature = None
            self._blacklist_error = "无法确认：角色黑名单无法创建或读取"
            if self._logged_error != self._blacklist_error:
                logger.warning("动态封面：角色黑名单无法创建或读取，同人库拒绝处理")
                self._logged_error = self._blacklist_error
        return self._characters

    def blacklist_revision(self):
        self._load_characters()
        return self._signature, self._blacklist_error

    @staticmethod
    def _values(value) -> list[str]:
        if isinstance(value, str):
            return [value]
        if isinstance(value, (list, tuple, set)):
            out = []
            for item in value:
                if isinstance(item, str):
                    out.append(item)
                elif isinstance(item, dict):
                    for key in ("name", "value", "tag"):
                        if isinstance(item.get(key), str):
                            out.append(item[key])
                            break
            return out
        return []

    def _e_metadata(self, book_id: str | None) -> tuple[list[str], dict, str]:
        if not book_id or self.eh_store is None:
            return [], {}, "无法确认：没有 E 站绑定"
        try:
            binding = self.eh_store.get_binding(book_id)
            if not binding:
                return [], {}, "无法确认：没有 E 站绑定"
            cached = self.eh_store.get_cached(int(binding["gid"]))
            if not cached:
                return [], {}, "无法确认：没有 E 站缓存"
            data = cached[0] if isinstance(cached, tuple) else cached
            if not isinstance(data, dict):
                return [], {}, "无法确认：E 站缓存不合法"
            tags = data.get("tags")
            if not isinstance(tags, list) or not any(isinstance(tag, str) and tag.strip() for tag in tags):
                return [], data, "无法确认：E 站缓存标签列表为空或不合法"
            return self._values(tags), data, ""
        except Exception:
            return [], {}, "无法确认：E 站绑定或缓存读取失败"

    @staticmethod
    def _tag_hit(tag: str) -> str | None:
        raw = normalized(tag).replace("_", " ").replace("-", " ")
        if ":" in raw:
            namespace, value = raw.split(":", 1)
            if namespace.strip() in {"female", "male", "other"} and value.strip() in MINOR_E_TAG_VALUES:
                return tag
        elif raw in MINOR_E_TAG_VALUES:
            return tag
        return None

    def _komga_values(self, context: dict) -> tuple[list[str], str]:
        series = context.get("series") or {}
        book = context.get("book") or {}
        metadata = series.get("metadata") or {}
        book_metadata = book.get("metadata") or {}
        tags = self._values(metadata.get("tags")) + self._values(book_metadata.get("tags"))
        title = " ".join(str(v) for v in (
            series.get("name"), series.get("title"), metadata.get("title"),
            book.get("name"), book.get("title"), book_metadata.get("title"),
        ) if v)
        return tags, title

    def check(self, series_id: str, *, context: dict | None = None) -> tuple[bool, str]:
        characters = self._load_characters()
        context = dict(context) if context is not None else {"series": self.komga.series(series_id)}
        series = context.get("series") or {}
        library = context.get("library")
        if library is None:
            library = self.komga.libraries().get(str(series.get("libraryId", "")), "")
        if not isinstance(library, str) or not library.strip():
            return True, "无法确认：系列书库名称缺失"
        is_automatic = automatic_library(library)
        unknown = ""
        e_tags, e_data = [], {}
        if not is_automatic:
            if self._blacklist_error:
                return True, self._blacklist_error
            if context.get("books_loaded"):
                if not isinstance(context.get("book"), dict) or not valid_id(context.get("book_id")):
                    return True, "无法确认：系列没有可读取的书籍"
            else:
                try:
                    context = self.komga.series_context(series_id, series=series)
                except Exception:
                    return True, "无法确认：系列书籍列表或书籍信息读取失败"
            e_tags, e_data, unknown = self._e_metadata(context.get("book_id"))
        for tag in e_tags:
            if self._tag_hit(tag):
                return True, f"E 站标签命中：{tag}"
            text = normalized(tag)
            if text.startswith("character:") and text.split(":", 1)[1].strip() in characters:
                return True, "角色黑名单命中：" + text.split(":", 1)[1].strip()
        tags, title = self._komga_values(context)
        for tag in tags:
            if self._tag_hit(tag) or keyword_hit(tag):
                return True, f"Komga 标签命中：{tag}"
        for text in [*tags, title]:
            for character in sorted(characters):
                if character in normalized(text):
                    return True, f"角色黑名单命中：{character}"
        hit = keyword_hit(title)
        if hit:
            return True, f"Komga 标题命中：{hit}"
        for key in ("title", "title_jpn"):
            hit = keyword_hit(str(e_data.get(key) or ""))
            if hit:
                return True, f"E 站标题命中：{hit}"
        if unknown:
            return True, unknown
        return False, ""

    def check_series(self, series_id: str, *, context: dict | None = None) -> tuple[bool, str]:
        return self.check(series_id, context=context)
