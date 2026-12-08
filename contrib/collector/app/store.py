"""SQLite 存储。兼容 v1 的库文件（bindings / cache / tag_dict 原样保留，缺的列自动补）。

- bindings:       bookId → gid/token（+ 匹配分数、依据、方式）
- cache:          gid → gdata 元数据 JSON（TTL 见 CACHE_TTL）
- page_cache:     gid → 画廊页解析结果（评论/收藏数/评分人数）
- match_attempts: bookId → 最近一次自动匹配结果（未匹配队列）
- ext_attempts:   (目标 ID, 数据源) → 最近一次未绑定的匹配结果（DLsite / Bangumi 的待确认队列）
- ext_bindings:   (Komga 系列/书 ID, 数据源) → 外部 ID（Bangumi 条目 / DLsite 作品号）
- source_cache:   (数据源, 外部 ID) → 元数据 JSON
- tag_zh:         (命名空间, 值) → 中文，来自 EhTagTranslation，定期整表替换
- tag_dict:       值 → 中文，手动覆盖（v1 遗留表，优先级最高）
- meta:           键值（标签库版本等）
"""
from __future__ import annotations

import json
import os
import re
import sqlite3
import threading
import time
import unicodedata

from .config import DB_PATH, IDLE_MATCH_UTC_OFFSET

_V1_SEED = {
    "chinese": "中文", "english": "英文", "japanese": "日文", "korean": "韩文", "french": "法文",
    "german": "德文", "spanish": "西班牙文", "russian": "俄文", "translated": "中文翻译",
    "original": "原版", "full color": "全彩", "fullcolor": "全彩", "non-h": "非 H", "nonh": "非 H",
    "yaoi": "耽美", "yuri": "百合", "schoolgirl uniform": "水手服", "ai generated": "AI 生成",
    "uncensored": "无修正",
}


def _gallery_source(meta: dict | None) -> str:
    meta = meta or {}
    return meta.get("title_jpn") or meta.get("title") or ""


_OPEN = {"(": ")", "[": "]", "【": "】", "{": "}"}
_CLOSE = {v: k for k, v in _OPEN.items()}
# Trailing (...) groups that tell volumes/parts apart must stay in the key.
_VOLUME = re.compile(r"\d|vol|part|前|後|后|上|中|下|総集|总集|完結|完结", re.I)


def _strip_edge_groups(title: str) -> tuple[str, list[str], list[str]]:
    """Remove bracket groups at the start/end only (event, circle, language, translator...)."""
    lead: list[str] = []
    trail: list[str] = []
    while title and title[0] in _OPEN:
        depth, end = 0, -1
        for i, ch in enumerate(title):
            if ch in _OPEN:
                depth += 1
            elif ch in _CLOSE:
                depth -= 1
                if depth == 0:
                    end = i
                    break
        if end < 0:
            break
        lead.append(title[: end + 1])
        title = title[end + 1 :].strip()
    while title and title[-1] in _CLOSE:
        depth, start = 0, -1
        for i in range(len(title) - 1, -1, -1):
            ch = title[i]
            if ch in _CLOSE:
                depth += 1
            elif ch in _OPEN:
                depth -= 1
                if depth == 0:
                    start = i
                    break
        if start <= 0:
            break
        trail.insert(0, title[start:])
        title = title[:start].strip()
    return title, lead, trail


def _squash(text: str) -> str:
    return re.sub(r"\s+", "", text).lower()


def _title_work_key(title: str) -> str | None:
    """Same work across languages/editions: circle/author + title body (+ volume marker)."""
    title = unicodedata.normalize("NFKC", title or "").strip()
    core, lead, trail = _strip_edge_groups(title)
    core = _squash(core)
    if not core or not re.search(r"[^\W\d_]", core):
        return None
    circle = next((_squash(g[1:-1]) for g in lead if g.startswith("[")), "")
    volume = "".join(_squash(g) for g in trail if g.startswith("(") and _VOLUME.search(g[1:-1]))
    # Without a circle, a very short title ("無題", "おまけ") is not specific enough to merge on.
    if not circle and len(core) < 4:
        return None
    return "t:" + circle + "|" + core + volume


class Store:
    def __init__(self, path: str = DB_PATH):
        os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
        self._lock = threading.Lock()
        self._motion_revision = 0
        self._conn = sqlite3.connect(path, check_same_thread=False)
        self._conn.row_factory = sqlite3.Row
        self._init()

    def _init(self):
        with self._lock:
            c = self._conn
            c.executescript(
                """
                CREATE TABLE IF NOT EXISTS bindings (
                    book_id    TEXT PRIMARY KEY,
                    gid        INTEGER NOT NULL,
                    token      TEXT NOT NULL,
                    created_at INTEGER,
                    updated_at INTEGER
                );
                CREATE TABLE IF NOT EXISTS cache (
                    gid        INTEGER PRIMARY KEY,
                    data_json  TEXT NOT NULL,
                    fetched_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS page_cache (
                    gid        INTEGER PRIMARY KEY,
                    data_json  TEXT NOT NULL,
                    fetched_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS match_attempts (
                    book_id     TEXT PRIMARY KEY,
                    result_json TEXT NOT NULL,
                    at          INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS tag_dict (
                    value_en TEXT PRIMARY KEY,
                    value_zh TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS tag_zh (
                    namespace TEXT NOT NULL,
                    value     TEXT NOT NULL,
                    name      TEXT NOT NULL,
                    PRIMARY KEY (namespace, value)
                );
                CREATE TABLE IF NOT EXISTS ext_bindings (
                    target_id     TEXT NOT NULL,
                    source        TEXT NOT NULL,
                    ext_id        TEXT NOT NULL,
                    score         REAL,
                    evidence_json TEXT,
                    method        TEXT,
                    updated_at    INTEGER,
                    PRIMARY KEY (target_id, source)
                );
                CREATE TABLE IF NOT EXISTS ext_attempts (
                    target_id   TEXT NOT NULL,
                    source      TEXT NOT NULL,
                    result_json TEXT NOT NULL,
                    at          INTEGER NOT NULL,
                    PRIMARY KEY (target_id, source)
                );
                CREATE TABLE IF NOT EXISTS source_cache (
                    source     TEXT NOT NULL,
                    ext_id     TEXT NOT NULL,
                    data_json  TEXT NOT NULL,
                    fetched_at INTEGER NOT NULL,
                    PRIMARY KEY (source, ext_id)
                );
                CREATE TABLE IF NOT EXISTS meta (
                    key   TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS display_titles (
                    target_id  TEXT NOT NULL,
                    kind       TEXT NOT NULL CHECK(kind IN ('book', 'series')),
                    zh         TEXT NOT NULL,
                    source     TEXT NOT NULL,
                    updated_at INTEGER NOT NULL,
                    PRIMARY KEY (target_id, kind)
                );
                CREATE TABLE IF NOT EXISTS seen_titles (
                    target_id  TEXT NOT NULL,
                    kind       TEXT NOT NULL CHECK(kind IN ('book', 'series')),
                    titles_json TEXT NOT NULL,
                    updated_at INTEGER NOT NULL,
                    PRIMARY KEY (target_id, kind)
                );
                CREATE TABLE IF NOT EXISTS mt_status (
                    target_id   TEXT PRIMARY KEY,
                    status      TEXT NOT NULL,
                    source_text TEXT,
                    error_count INTEGER NOT NULL DEFAULT 0,
                    updated_at  INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS known_books (
                    book_id  TEXT PRIMARY KEY,
                    name     TEXT NOT NULL,
                    pages    INTEGER,
                    seen_at  INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS cover_hashes (
                    book_id    TEXT PRIMARY KEY,
                    dhash      TEXT NOT NULL,
                    ahash      TEXT NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS cover_attempts (
                    book_id TEXT NOT NULL,
                    fingerprint TEXT NOT NULL,
                    result_json TEXT NOT NULL,
                    updated_at INTEGER NOT NULL,
                    PRIMARY KEY (book_id, fingerprint)
                );
                CREATE TABLE IF NOT EXISTS rating_checks (
                    gid        INTEGER PRIMARY KEY,
                    checked_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS rating_history (
                    gid    INTEGER NOT NULL,
                    day    TEXT NOT NULL,
                    rating REAL,
                    at     INTEGER NOT NULL,
                    PRIMARY KEY (gid, day)
                );
                """
            )
            cols = {r["name"] for r in c.execute("PRAGMA table_info(bindings)")}
            for col, ddl in (
                ("score", "REAL"),
                ("evidence_json", "TEXT"),
                ("method", "TEXT"),
            ):
                if col not in cols:
                    c.execute(f"ALTER TABLE bindings ADD COLUMN {col} {ddl}")
            mt_cols = {r["name"] for r in c.execute("PRAGMA table_info(mt_status)")}
            if "zh" not in mt_cols:
                c.execute("ALTER TABLE mt_status ADD COLUMN zh TEXT")
            kb_cols = {r["name"] for r in c.execute("PRAGMA table_info(known_books)")}
            if "series_id" not in kb_cols:
                c.execute("ALTER TABLE known_books ADD COLUMN series_id TEXT")
            # v1 的种子词典会盖掉 EhTagTranslation 的译名：只删和种子完全一致的条目，手动加的保留
            c.executemany("DELETE FROM tag_dict WHERE value_en = ? AND value_zh = ?", _V1_SEED.items())
            c.commit()

    # ---- 馆藏榜评分刷新 ----
    _DUE_SQL = (
        "SELECT b.gid AS gid, MIN(b.token) AS token, "
        "MAX(COALESCE(c.fetched_at, 0), COALESCE(r.checked_at, 0)) AS last_at "
        "FROM bindings b LEFT JOIN cache c ON c.gid = b.gid LEFT JOIN rating_checks r ON r.gid = b.gid "
        "GROUP BY b.gid"
    )

    def rating_refresh_due(self, cutoff: int, limit: int = 25) -> list[tuple[int, str]]:
        """到期（最后一次拉取/检查早于 cutoff）的已绑定画廊，从没拉过的最先，然后最旧的。"""
        with self._lock:
            rows = self._conn.execute(
                f"SELECT gid, token FROM ({self._DUE_SQL}) WHERE last_at < ? ORDER BY last_at, gid LIMIT ?",
                (int(cutoff), max(1, int(limit))),
            ).fetchall()
        return [(int(r["gid"]), r["token"]) for r in rows]

    def touch_cached(self, gid: int, at: int):
        """记下这次检查过（gdata 没返回它时用），不改缓存内容。"""
        with self._lock:
            self._conn.execute(
                "INSERT INTO rating_checks(gid, checked_at) VALUES (?, ?) "
                "ON CONFLICT(gid) DO UPDATE SET checked_at = excluded.checked_at",
                (int(gid), int(at)),
            )
            self._conn.commit()

    @staticmethod
    def _local_day(ts: int) -> str:
        return time.strftime("%Y-%m-%d", time.gmtime(int(ts) + IDLE_MATCH_UTC_OFFSET * 3600))

    def add_rating_snapshot(self, gid: int, rating, at: int):
        """当天（UTC+IDLE_MATCH_UTC_OFFSET）每个画廊一条，后写覆盖。"""
        try:
            value = float(rating) if rating is not None else None
        except (TypeError, ValueError):
            value = None
        with self._lock:
            self._conn.execute(
                "INSERT INTO rating_history(gid, day, rating, at) VALUES (?, ?, ?, ?) "
                "ON CONFLICT(gid, day) DO UPDATE SET rating = excluded.rating, at = excluded.at",
                (int(gid), self._local_day(at), value, int(at)),
            )
            self._conn.commit()

    def rating_newest_fetch(self) -> int | None:
        """已绑定画廊里最近一次拉到评分的时间（含打开详情页时的单本刷新）。"""
        with self._lock:
            row = self._conn.execute(
                "SELECT MAX(c.fetched_at) FROM cache c WHERE c.gid IN (SELECT gid FROM bindings)").fetchone()
        return int(row[0]) if row and row[0] else None

    def rating_history_first_day(self) -> str | None:
        with self._lock:
            row = self._conn.execute("SELECT MIN(day) FROM rating_history").fetchone()
        return row[0] if row else None

    def rating_refresh_counts(self, cutoff: int) -> dict:
        with self._lock:
            row = self._conn.execute(
                f"SELECT COUNT(*) AS total, SUM(last_at = 0) AS never, SUM(last_at < ?) AS due FROM ({self._DUE_SQL})",
                (int(cutoff),),
            ).fetchone()
            days = self._conn.execute("SELECT COUNT(DISTINCT day) FROM rating_history").fetchone()[0]
        total = int(row["total"] or 0)
        return {"galleries": total, "never_fetched": int(row["never"] or 0), "due": int(row["due"] or 0), "history_days": int(days or 0)}

    def rating_movers(self, days: int = 7, limit: int = 50, now: int | None = None, direction: str = "all") -> list[dict]:
        """最近 days 天评分变化：当前缓存评分 − 窗口内最早快照。只返回有变化的，升幅大的在前。

        早期快照为 0（当时还没人评分）的记 ``new=True``——「新出来就评分高」的本子。
        """
        now = int(time.time()) if now is None else int(now)
        since = self._local_day(now - max(1, int(days)) * 86400)
        with self._lock:
            rows = self._conn.execute(
                "SELECT b.book_id, b.gid, c.data_json, h.rating AS old_rating, h.day AS old_day "
                "FROM bindings b JOIN cache c ON c.gid = b.gid "
                "JOIN rating_history h ON h.gid = b.gid AND h.day = ("
                "  SELECT MIN(day) FROM rating_history WHERE gid = b.gid AND day >= ?)",
                (since,),
            ).fetchall()
        out = []
        for r in rows:
            try:
                cur = float(json.loads(r["data_json"]).get("rating") or 0)
            except (TypeError, ValueError, json.JSONDecodeError):
                continue
            old = float(r["old_rating"] or 0)
            if cur <= 0 or abs(cur - old) < 0.005:
                continue
            out.append({
                "book_id": r["book_id"], "gid": int(r["gid"]), "eh": round(cur, 2), "was": round(old, 2),
                "delta": round(cur - old, 2), "since": r["old_day"], "new": old <= 0,
            })
        # direction：all（新晋在前，再按升幅）/ up（只看上升，不含新晋）/ down（只看下降，跌得多的在前）/ new（只看新晋，按分数）
        if direction == "up":
            out = sorted((x for x in out if not x["new"] and x["delta"] > 0), key=lambda x: x["delta"], reverse=True)
        elif direction == "down":
            out = sorted((x for x in out if x["delta"] < 0), key=lambda x: x["delta"])
        elif direction == "new":
            out = sorted((x for x in out if x["new"]), key=lambda x: x["eh"], reverse=True)
        else:
            out.sort(key=lambda x: (x["new"], x["delta"] if not x["new"] else x["eh"]), reverse=True)
        return out[: max(1, min(int(limit), 500))]

    def motion_revision(self) -> int:
        """Local generation used to invalidate motion checks after E metadata writes."""
        with self._lock:
            return self._motion_revision

    # ---- binding ----
    def get_binding(self, book_id: str) -> dict | None:
        with self._lock:
            row = self._conn.execute("SELECT * FROM bindings WHERE book_id = ?", (book_id,)).fetchone()
        if row is None:
            return None
        out = dict(row)
        out["evidence"] = json.loads(out.pop("evidence_json") or "null")
        return out

    def set_binding(self, book_id, gid, token, *, score=None, evidence=None, method="manual"):
        now = int(time.time())
        with self._lock:
            self._conn.execute(
                """
                INSERT INTO bindings(book_id, gid, token, created_at, updated_at, score, evidence_json, method)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(book_id) DO UPDATE SET gid=excluded.gid, token=excluded.token,
                    updated_at=excluded.updated_at, score=excluded.score,
                    evidence_json=excluded.evidence_json, method=excluded.method
                """,
                (book_id, gid, token, now, now, score, json.dumps(evidence, ensure_ascii=False) if evidence else None, method),
            )
            self._conn.execute("DELETE FROM match_attempts WHERE book_id = ?", (book_id,))
            self._conn.commit()
            self._motion_revision += 1
        self._recompute_display_title(book_id, "book")

    def unbind(self, book_id: str):
        with self._lock:
            self._conn.execute("DELETE FROM bindings WHERE book_id = ?", (book_id,))
            self._conn.commit()
            self._motion_revision += 1
        self._recompute_display_title(book_id, "book")

    # ---- 通用 JSON 缓存 ----
    def _get_json(self, table: str, gid: int):
        with self._lock:
            row = self._conn.execute(f"SELECT data_json, fetched_at FROM {table} WHERE gid = ?", (gid,)).fetchone()
        return (json.loads(row["data_json"]), row["fetched_at"]) if row else None

    def _set_json(self, table: str, gid: int, data: dict, fetched_at: int):
        with self._lock:
            self._conn.execute(
                f"""INSERT INTO {table}(gid, data_json, fetched_at) VALUES (?, ?, ?)
                ON CONFLICT(gid) DO UPDATE SET data_json=excluded.data_json, fetched_at=excluded.fetched_at""",
                (gid, json.dumps(data, ensure_ascii=False), fetched_at),
            )
            self._conn.commit()
            if table == "cache":
                self._motion_revision += 1

    def get_cached(self, gid):
        return self._get_json("cache", gid)

    def set_cached(self, gid, data, fetched_at):
        old = self.get_cached(gid)
        self._set_json("cache", gid, data, fetched_at)
        with self._lock:
            ids = [r[0] for r in self._conn.execute("SELECT book_id FROM bindings WHERE gid = ?", (gid,)).fetchall()]
        changed = old is not None and _gallery_source(old[0]) != _gallery_source(data)
        for book_id in ids:
            st = self.get_mt_status(book_id)
            # 画廊原文变了，或此前因「没有可翻译的原文」被跳过：作废旧状态重新评估（R8）。
            # 首次拿到缓存不重置，否则解绑时就回落不到已有的机翻值。
            if changed or (st and st["status"] == "skipped" and not st["source_text"]):
                self.reset_mt(book_id)
            self._recompute_display_title(book_id, "book")

    def get_page(self, gid):
        return self._get_json("page_cache", gid)

    def set_page(self, gid, data, fetched_at):
        self._set_json("page_cache", gid, data, fetched_at)

    # ---- 匹配记录 ----
    def set_attempt(self, book_id: str, result: dict):
        old = self.get_attempt(book_id)
        old_title = ((old or {}).get("titles") or [None])[0]
        new_title = (result.get("titles") or [None])[0]
        if old is not None and old_title != new_title:
            self.reset_mt(book_id)  # 机翻原文变了，旧状态作废（R8）
        with self._lock:
            self._conn.execute(
                "INSERT OR REPLACE INTO match_attempts(book_id, result_json, at) VALUES (?, ?, ?)",
                (book_id, json.dumps(result, ensure_ascii=False), int(time.time())),
            )
            self._conn.commit()

    def get_attempt(self, book_id: str) -> dict | None:
        with self._lock:
            row = self._conn.execute("SELECT result_json FROM match_attempts WHERE book_id = ?", (book_id,)).fetchone()
        return json.loads(row["result_json"]) if row else None

    def get_attempt_at(self, book_id: str) -> int | None:
        with self._lock:
            row = self._conn.execute("SELECT at FROM match_attempts WHERE book_id = ?", (book_id,)).fetchone()
        return row["at"] if row else None

    def list_attempts(self, limit: int = 100) -> list[dict]:
        """E-Hentai 的未匹配列表（v1 形状，保持不变）。已绑定的书不返回。"""
        with self._lock:
            rows = self._conn.execute(
                "SELECT book_id, result_json, at FROM match_attempts"
                " WHERE book_id NOT IN (SELECT book_id FROM bindings) ORDER BY at DESC LIMIT ?",
                (limit,),
            ).fetchall()
        return [{"book_id": r["book_id"], "at": r["at"], **json.loads(r["result_json"])} for r in rows]

    # ---- DLsite / Bangumi 匹配记录 ----
    def set_ext_attempt(self, target_id: str, source: str, result: dict):
        with self._lock:
            self._conn.execute(
                "INSERT OR REPLACE INTO ext_attempts(target_id, source, result_json, at) VALUES (?, ?, ?, ?)",
                (target_id, source, json.dumps(result, ensure_ascii=False), int(time.time())),
            )
            self._conn.commit()

    def get_ext_attempt(self, target_id: str, source: str) -> dict | None:
        """返回匹配结果并附上 `at`；没有记录返回 None。"""
        with self._lock:
            row = self._conn.execute(
                "SELECT result_json, at FROM ext_attempts WHERE target_id = ? AND source = ?", (target_id, source)
            ).fetchone()
        return {**json.loads(row["result_json"]), "at": row["at"]} if row else None

    def list_ext_attempts(self, source: str, limit: int = 100) -> list[dict]:
        """已绑定的目标不返回（绑定时本来就会删记录，这里再防一层）。"""
        with self._lock:
            rows = self._conn.execute(
                "SELECT target_id, result_json, at FROM ext_attempts WHERE source = ?"
                " AND target_id NOT IN (SELECT target_id FROM ext_bindings WHERE source = ?)"
                " ORDER BY at DESC LIMIT ?",
                (source, source, limit),
            ).fetchall()
        return [
            {**json.loads(r["result_json"]), "source": source, "target_id": r["target_id"], "at": r["at"]} for r in rows
        ]

    def list_unmatched(self, source: str = "all", limit: int = 100) -> list[dict]:
        """三个数据源合并的未匹配列表，按 at 倒序。"""
        items: list[dict] = []
        if source in ("all", "ehentai"):
            for a in self.list_attempts(limit):
                items.append({**a, "source": "ehentai", "target_id": a["book_id"]})
        for src in ("dlsite", "bangumi"):
            if source in ("all", src):
                items.extend(self.list_ext_attempts(src, limit))
        items.sort(key=lambda x: x["at"], reverse=True)
        return items[:limit]

    def count_needs_review(self) -> dict:
        """只数 reason == needs_review 且未绑定的记录。"""
        def _n(sql, *args):
            with self._lock:
                return self._conn.execute(sql, args).fetchone()[0]

        eh = _n(
            "SELECT COUNT(*) FROM match_attempts WHERE json_extract(result_json, '$.reason') = 'needs_review'"
            " AND book_id NOT IN (SELECT book_id FROM bindings)"
        )
        out = {"ehentai": eh}
        for src in ("dlsite", "bangumi"):
            out[src] = _n(
                "SELECT COUNT(*) FROM ext_attempts WHERE source = ? AND json_extract(result_json, '$.reason') = 'needs_review'"
                " AND target_id NOT IN (SELECT target_id FROM ext_bindings WHERE source = ?)",
                src, src,
            )
        out["total"] = out["ehentai"] + out["dlsite"] + out["bangumi"]
        return out

    # ---- 外部源绑定：Bangumi 按系列 ID，DLsite 按书 ID ----
    def get_ext_binding(self, target_id: str, source: str) -> dict | None:
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM ext_bindings WHERE target_id = ? AND source = ?", (target_id, source)
            ).fetchone()
        if row is None:
            return None
        out = dict(row)
        out["evidence"] = json.loads(out.pop("evidence_json") or "null")
        return out

    def set_ext_binding(self, target_id, source, ext_id, *, score=None, evidence=None, method="manual"):
        with self._lock:
            self._conn.execute(
                "INSERT OR REPLACE INTO ext_bindings VALUES (?, ?, ?, ?, ?, ?, ?)",
                (target_id, source, str(ext_id), score,
                 json.dumps(evidence, ensure_ascii=False) if evidence else None, method, int(time.time())),
            )
            self._conn.execute("DELETE FROM ext_attempts WHERE target_id = ? AND source = ?", (target_id, source))
            self._conn.commit()
        self._recompute_display_title(target_id, "series" if source == "bangumi" else "book")

    def unbind_ext(self, target_id: str, source: str):
        with self._lock:
            self._conn.execute("DELETE FROM ext_bindings WHERE target_id = ? AND source = ?", (target_id, source))
            self._conn.commit()
        self._recompute_display_title(target_id, "series" if source == "bangumi" else "book")

    def get_source_cache(self, source: str, ext_id):
        with self._lock:
            row = self._conn.execute(
                "SELECT data_json, fetched_at FROM source_cache WHERE source = ? AND ext_id = ?", (source, str(ext_id))
            ).fetchone()
        return (json.loads(row["data_json"]), row["fetched_at"]) if row else None

    def ratings_payload(self) -> dict[str, dict[str, float | int | str]]:
        """Return ratings from local bindings/caches only; never refreshes an external source."""
        out: dict[str, dict[str, float | int | str]] = {}
        with self._lock:
            rows = self._conn.execute(
                "SELECT b.book_id, b.created_at, c.data_json AS eh_json, p.data_json AS page_json "
                "FROM bindings b LEFT JOIN cache c ON c.gid = b.gid "
                "LEFT JOIN page_cache p ON p.gid = b.gid"
            ).fetchall()
            dl_rows = self._conn.execute(
                "SELECT e.target_id, e.ext_id, c.data_json FROM ext_bindings e "
                "LEFT JOIN source_cache c ON c.source = 'dlsite' AND c.ext_id = e.ext_id "
                "WHERE e.source = 'dlsite'"
            ).fetchall()
        for row in rows:
            value: dict[str, float | int | str] = {}
            try:
                eh = json.loads(row["eh_json"]) if row["eh_json"] else None
                if eh:
                    work_key = _title_work_key(_gallery_source(eh))
                    if work_key:
                        value["w"] = work_key
                if eh and eh.get("rating") is not None and float(eh["rating"]) > 0:
                    value["eh"] = float(eh["rating"])
            except (TypeError, ValueError, json.JSONDecodeError):
                pass
            try:
                page = json.loads(row["page_json"]) if row["page_json"] else None
                fav = (page or {}).get("stats", {}).get("favorited_count")
                if fav is not None:
                    value["eh_fav"] = int(fav)
            except (TypeError, ValueError, json.JSONDecodeError):
                pass
            if value and row["created_at"]:
                value["ba"] = int(row["created_at"])  # 绑定时间：前端「新进榜」用
            if value:
                out[str(row["book_id"])] = value
        for row in dl_rows:
            value = out.setdefault(str(row["target_id"]), {})
            if row["ext_id"]:
                # Second key: the client joins books sharing either `w` (title) or `w2` (DLsite id).
                value["w2"] = "dl:" + str(row["ext_id"]).strip().upper()
            if not row["data_json"]:
                continue
            try:
                dl = json.loads(row["data_json"])
                if dl.get("rating") is not None and float(dl["rating"]) > 0:
                    value["dl"] = float(dl["rating"])
                if dl.get("dl_count") is not None:
                    value["dl_count"] = int(dl["dl_count"])
            except (TypeError, ValueError, json.JSONDecodeError):
                continue
        return {book_id: values for book_id, values in out.items() if values}

    def set_source_cache(self, source: str, ext_id, data: dict, fetched_at: int):
        with self._lock:
            self._conn.execute(
                "INSERT OR REPLACE INTO source_cache VALUES (?, ?, ?, ?)",
                (source, str(ext_id), json.dumps(data, ensure_ascii=False), fetched_at),
            )
            self._conn.commit()
        kind = "series" if source == "bangumi" else "book"
        with self._lock:
            rows = self._conn.execute(
                "SELECT target_id FROM ext_bindings WHERE source = ? AND ext_id = ?", (source, str(ext_id))
            ).fetchall()
        for row in rows:
            self._recompute_display_title(row[0], kind)

    # ---- 中文显示名 ----
    def get_display_title(self, target_id: str, kind: str = "book") -> dict | None:
        with self._lock:
            row = self._conn.execute(
                "SELECT target_id, kind, zh, source, updated_at FROM display_titles WHERE target_id = ? AND kind = ?",
                (str(target_id), kind),
            ).fetchone()
        return dict(row) if row else None

    def display_title_value(self, target_id: str, kind: str = "book") -> dict | None:
        row = self.get_display_title(target_id, kind)
        return {"zh": row["zh"], "source": row["source"]} if row else None

    def list_display_titles(self, kind: str | None = None) -> list[dict]:
        sql, args = "SELECT target_id, kind, zh, source, updated_at FROM display_titles", ()
        if kind:
            sql += " WHERE kind = ?"
            args = (kind,)
        sql += " ORDER BY target_id, kind"
        with self._lock:
            return [dict(r) for r in self._conn.execute(sql, args).fetchall()]

    def derived_series_titles(self) -> dict[str, dict]:
        """只含一本已知书的系列：继承该书的译名（Bangumi/手动的系列名由调用方优先）。"""
        with self._lock:
            rows = self._conn.execute(
                "SELECT k.series_id AS sid, k.book_id AS bid, d.zh AS zh, d.source AS source, d.updated_at AS ts "
                "FROM known_books k JOIN display_titles d ON d.target_id = k.book_id AND d.kind = 'book' "
                "WHERE k.series_id IS NOT NULL AND k.series_id IN "
                "(SELECT series_id FROM known_books WHERE series_id IS NOT NULL GROUP BY series_id HAVING COUNT(*) = 1)"
            ).fetchall()
        return {r["sid"]: {"zh": r["zh"], "source": r["source"], "via_book": r["bid"], "updated_at": r["ts"]} for r in rows}

    def search_display_titles(self, q: str, limit: int = 50) -> list[dict]:
        """按译名子串搜索；LIKE 通配符全部按字面量处理。"""
        q = (q or "").strip()
        if len(q) < 1:
            return []
        # ESCAPE '\\' 使用户输入的 %, _ 和反斜杠都只能匹配自身。
        escaped = q.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")
        limit = max(1, min(int(limit), 50))
        with self._lock:
            rows = self._conn.execute(
                "SELECT target_id, kind, zh, source, updated_at FROM display_titles "
                "WHERE zh LIKE ? ESCAPE '\\' COLLATE NOCASE ORDER BY updated_at DESC, target_id LIMIT ?",
                (f"%{escaped}%", limit),
            ).fetchall()
        out = [dict(r) for r in rows]
        if len(out) < limit:
            have = {r["target_id"] for r in self.list_display_titles("series")}
            needle = q.lower()
            for sid, v in self.derived_series_titles().items():
                if sid not in have and needle in v["zh"].lower():
                    out.append({"target_id": sid, "kind": "series", "zh": v["zh"], "source": v["source"], "updated_at": v["updated_at"]})
            out = out[:limit]
        return out

    def set_display_title(self, target_id: str, kind: str, zh: str, source: str = "manual"):
        """写入显示名；自动重算绝不覆盖 manual。"""
        zh = (zh or "").strip()
        if not zh:
            self.delete_display_title(target_id, kind)
            return
        with self._lock:
            old = self._conn.execute(
                "SELECT source FROM display_titles WHERE target_id = ? AND kind = ?", (str(target_id), kind)
            ).fetchone()
            if old and old["source"] == "manual" and source != "manual":
                return
            self._conn.execute(
                "INSERT OR REPLACE INTO display_titles(target_id, kind, zh, source, updated_at) VALUES (?, ?, ?, ?, ?)",
                (str(target_id), kind, zh, source, int(time.time())),
            )
            self._conn.commit()

    def delete_display_title(self, target_id: str, kind: str = "book", *, manual_only: bool = False):
        with self._lock:
            if manual_only:
                self._conn.execute(
                    "DELETE FROM display_titles WHERE target_id = ? AND kind = ? AND source = 'manual'",
                    (str(target_id), kind),
                )
            else:
                self._conn.execute("DELETE FROM display_titles WHERE target_id = ? AND kind = ?", (str(target_id), kind))
            self._conn.commit()
        if manual_only:
            self._recompute_display_title(target_id, kind)

    def set_seen_titles(self, target_id: str, kind: str, titles):
        values = [str(t).strip() for t in (titles or []) if str(t).strip()]
        with self._lock:
            self._conn.execute(
                "INSERT OR REPLACE INTO seen_titles(target_id, kind, titles_json, updated_at) VALUES (?, ?, ?, ?)",
                (str(target_id), kind, json.dumps(values, ensure_ascii=False), int(time.time())),
            )
            self._conn.commit()
        self._recompute_display_title(target_id, kind)

    def get_seen_titles(self, target_id: str, kind: str = "book") -> list[str]:
        with self._lock:
            row = self._conn.execute(
                "SELECT titles_json FROM seen_titles WHERE target_id = ? AND kind = ?", (str(target_id), kind)
            ).fetchone()
        return json.loads(row["titles_json"]) if row else []

    # ---- 机器翻译队列与持久化标记 ----
    def get_mt_status(self, target_id: str) -> dict | None:
        with self._lock:
            row = self._conn.execute("SELECT * FROM mt_status WHERE target_id = ?", (str(target_id),)).fetchone()
        return dict(row) if row else None

    def set_mt_status(self, target_id: str, status: str, source_text: str | None = None,
                      error_count: int = 0, zh: str | None = None):
        """写前先比较：内容完全没变就不写（避免每轮重写 skipped 等终态）。"""
        tid = str(target_id)
        with self._lock:
            old = self._conn.execute(
                "SELECT status, source_text, error_count, zh FROM mt_status WHERE target_id = ?", (tid,)
            ).fetchone()
            if old and (old["status"], old["source_text"], old["error_count"], old["zh"]) == (
                status, source_text, int(error_count), zh
            ):
                return
            self._conn.execute(
                "INSERT INTO mt_status(target_id,status,source_text,error_count,updated_at,zh) VALUES (?,?,?,?,?,?) "
                "ON CONFLICT(target_id) DO UPDATE SET status=excluded.status, source_text=excluded.source_text, "
                "error_count=excluded.error_count, updated_at=excluded.updated_at, zh=excluded.zh",
                (tid, status, source_text, int(error_count), int(time.time()), zh),
            )
            self._conn.commit()

    def reset_mt(self, target_id: str):
        """原文变化：丢弃旧译名与状态，让后台重新评估。手动 / 其他来源的名字不动。"""
        tid = str(target_id)
        with self._lock:
            self._conn.execute(
                "DELETE FROM display_titles WHERE target_id = ? AND kind = 'book' AND source = 'mt'", (tid,)
            )
            self._conn.execute("DELETE FROM mt_status WHERE target_id = ?", (tid,))
            self._conn.commit()

    def list_mt_status(self) -> list[dict]:
        with self._lock:
            return [dict(r) for r in self._conn.execute("SELECT * FROM mt_status ORDER BY updated_at, target_id").fetchall()]

    _MT_TARGETS = (
        "FROM (SELECT book_id AS target_id FROM bindings UNION SELECT book_id FROM match_attempts"
        " UNION SELECT book_id FROM known_books) t"
        " LEFT JOIN mt_status m ON m.target_id = t.target_id"
        " LEFT JOIN display_titles d ON d.target_id = t.target_id AND d.kind = 'book'"
        " WHERE (d.target_id IS NULL OR d.source NOT IN ('manual', 'dlsite', 'ehentai'))"
    )

    def mt_candidates(self, limit: int = 20, *, backoff_base: int = 60, now: int | None = None) -> list[str]:
        """还没有终态的翻译目标：无状态 / pending / 退避期已过的 failed。"""
        now = int(time.time()) if now is None else now
        with self._lock:
            rows = self._conn.execute(
                "SELECT t.target_id " + self._MT_TARGETS +
                " AND (m.target_id IS NULL OR m.status = 'pending' OR (m.status = 'failed'"
                "      AND m.updated_at + ? * (1 << (MIN(MAX(m.error_count, 1), 16) - 1)) <= ?))"
                " ORDER BY COALESCE(m.updated_at, 0), t.target_id LIMIT ?",
                (int(backoff_base), now, int(limit)),
            ).fetchall()
        return [r[0] for r in rows]

    def mt_counts(self) -> dict:
        with self._lock:
            by_status = {r[0]: r[1] for r in self._conn.execute(
                "SELECT status, COUNT(*) FROM mt_status GROUP BY status").fetchall()}
            pending = self._conn.execute(
                "SELECT COUNT(*) " + self._MT_TARGETS + " AND (m.target_id IS NULL OR m.status = 'pending')"
            ).fetchone()[0]
        return {
            "pending": pending,
            "translated": by_status.get("translated", 0),
            "skipped": by_status.get("skipped", 0),
            "same": by_status.get("same", 0),
            "failed": by_status.get("failed", 0),
            "invalid": by_status.get("invalid", 0),
            "gave_up": by_status.get("gave_up", 0),
        }

    # ---- T8：前端登记见过的本地书名（不触发任何匹配） ----
    BULK_SEEN_OFFSET = 30 * 86400

    def register_books(self, books: list[dict], touch: bool = True) -> int:
        """登记书名。返回新增或有变化的本数；名字没变的书不触发任何重算。

        ``touch=True``（浏览时登记）：登记即刷新 ``seen_at``，让用户刚看过的书排在队列前面。
        ``touch=False``（全库批量登记）：已有的书保持原 ``seen_at``；新行的 ``seen_at`` 取
        ``now - 30 天``，这样真正浏览过的书始终排在批量登记的书前面。
        """
        changed = 0
        renamed: list[tuple[str, str, bool]] = []  # (id, name, had_old_name)
        now = int(time.time())
        new_seen = now if touch else now - self.BULK_SEEN_OFFSET
        with self._lock:
            for book in books:
                book_id = str(book.get("id") or "").strip()
                name = str(book.get("name") or "").strip()
                if not book_id or not name:
                    continue
                pages = book.get("pages")
                pages = int(pages) if pages is not None else None
                series_id = str(book.get("series_id", book.get("seriesId")) or "").strip() or None
                old = self._conn.execute("SELECT name, pages, series_id FROM known_books WHERE book_id = ?", (book_id,)).fetchone()
                if old and old[0] == name and old[1] == pages:
                    if touch:
                        self._conn.execute("UPDATE known_books SET seen_at = ? WHERE book_id = ?", (now, book_id))
                    # 只有 series_id 变化：静默更新，不重算显示名、不重置机翻
                    if series_id and old[2] != series_id:
                        self._conn.execute("UPDATE known_books SET series_id = ? WHERE book_id = ?", (series_id, book_id))
                    continue
                if old:
                    self._conn.execute(
                        "UPDATE known_books SET name=?, pages=?, series_id=COALESCE(?, series_id)"
                        + (", seen_at=?" if touch else "") + " WHERE book_id=?",
                        (name, pages, series_id) + ((now,) if touch else ()) + (book_id,),
                    )
                else:
                    self._conn.execute(
                        "INSERT INTO known_books(book_id,name,pages,seen_at,series_id) VALUES (?,?,?,?,?)",
                        (book_id, name, pages, new_seen, series_id),
                    )
                changed += 1
                if not old or old[0] != name:
                    renamed.append((book_id, name, old is not None))
            self._conn.commit()
        for book_id, name, had_old in renamed:
            if had_old:
                self.reset_mt(book_id)
            self.set_seen_titles(book_id, "book", [name])
        return changed

    def _recompute_display_title(self, target_id: str, kind: str = "book"):
        """根据缓存中的绑定资料重选；不触发网络。"""
        from .display_title import pick

        tid = str(target_id)
        local_titles = self.get_seen_titles(tid, kind)
        current = self.get_display_title(tid, kind)
        if current and current["source"] == "manual":
            return current
        # 机翻结果必须在重算中存活：优先取 mt_status 里保存的译文（绑定后 display_titles 会被
        # 高优先级来源覆盖，解绑时要能回落），其次取当前的 mt 行。
        mt = None
        if kind == "book":
            status = self.get_mt_status(tid)
            if status and status["status"] == "translated" and status.get("zh"):
                mt = status["zh"]
        if mt is None and current and current["source"] == "mt":
            mt = current["zh"]
        eh = dl = bg = None
        if kind == "book":
            with self._lock:
                b = self._conn.execute("SELECT gid FROM bindings WHERE book_id = ?", (tid,)).fetchone()
            if b:
                cached = self.get_cached(int(b["gid"]))
                eh = cached[0] if cached else None
            with self._lock:
                eb = self._conn.execute(
                    "SELECT ext_id FROM ext_bindings WHERE target_id = ? AND source = 'dlsite'", (tid,)
                ).fetchone()
            if eb:
                cached = self.get_source_cache("dlsite", eb["ext_id"])
                dl = cached[0] if cached else None
        else:
            with self._lock:
                eb = self._conn.execute(
                    "SELECT ext_id FROM ext_bindings WHERE target_id = ? AND source = 'bangumi'", (tid,)
                ).fetchone()
            if eb:
                cached = self.get_source_cache("bangumi", eb["ext_id"])
                bg = cached[0] if cached else None
        chosen = pick(kind=kind, local_titles=local_titles, dlsite=dl, bangumi=bg, ehentai=eh, mt=mt)
        if chosen:
            self.set_display_title(tid, kind, chosen["zh"], chosen["source"])
        else:
            self.delete_display_title(tid, kind)

    def recompute_display_title(self, target_id: str, kind: str = "book") -> dict | None:
        return self._recompute_display_title(target_id, kind)

    def backfill_display_titles(self):
        """仅使用本地绑定与缓存；供启动后台线程调用。"""
        with self._lock:
            books = [r[0] for r in self._conn.execute("SELECT book_id FROM bindings").fetchall()]
            books += [r[0] for r in self._conn.execute(
                "SELECT target_id FROM ext_bindings WHERE source = 'dlsite'"
            ).fetchall()]
            series = [r[0] for r in self._conn.execute(
                "SELECT target_id FROM ext_bindings WHERE source = 'bangumi'"
            ).fetchall()]
            existing = {(r[0], r[1]) for r in self._conn.execute("SELECT target_id, kind FROM display_titles").fetchall()}
        for tid in set(books):
            if (str(tid), "book") not in existing:
                self._recompute_display_title(tid, "book")
        for tid in set(series):
            if (str(tid), "series") not in existing:
                self._recompute_display_title(tid, "series")

    # ---- 标签翻译 ----
    def translate(self, namespace: str, value: str) -> str | None:
        v = value.lower().strip()
        with self._lock:
            row = self._conn.execute("SELECT value_zh FROM tag_dict WHERE value_en = ?", (f"{namespace}:{v}",)).fetchone()
            if row is None:
                row = self._conn.execute("SELECT value_zh FROM tag_dict WHERE value_en = ?", (v,)).fetchone()
            if row is None:
                row = self._conn.execute(
                    "SELECT name AS value_zh FROM tag_zh WHERE namespace = ? AND value = ?", (namespace, v)
                ).fetchone()
        return row["value_zh"] if row else None

    def set_override(self, key: str, value_zh: str):
        """key 可以是 `值` 或 `命名空间:值`。"""
        with self._lock:
            self._conn.execute(
                "INSERT OR REPLACE INTO tag_dict(value_en, value_zh) VALUES (?, ?)",
                (key.lower().strip(), value_zh.strip()),
            )
            self._conn.commit()

    def replace_tag_db(self, rows: list[tuple[str, str, str]], version: str):
        with self._lock:
            c = self._conn
            c.execute("DELETE FROM tag_zh")
            c.executemany("INSERT OR REPLACE INTO tag_zh(namespace, value, name) VALUES (?, ?, ?)", rows)
            c.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('tagdb_version', ?)", (version,))
            c.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('tagdb_synced_at', ?)", (str(int(time.time())),))
            c.commit()

    def get_meta(self, key: str) -> str | None:
        with self._lock:
            row = self._conn.execute("SELECT value FROM meta WHERE key = ?", (key,)).fetchone()
        return row["value"] if row else None

    def set_meta(self, key: str, value) -> None:
        """写入持久化运行状态（闲时配对暂停/计数等）。"""
        with self._lock:
            self._conn.execute(
                "INSERT INTO meta(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                (str(key), str(value)),
            )
            self._conn.commit()

    # ---- 闲时配对队列 ----
    def idle_candidates(self, limit: int = 100) -> list[dict]:
        """最近浏览、但从未做过 E-Hentai 匹配且尚未绑定的书。"""
        limit = max(1, min(int(limit), 10000))
        with self._lock:
            rows = self._conn.execute(
                "SELECT k.book_id, k.name, k.pages, k.seen_at "
                "FROM known_books k LEFT JOIN bindings b ON b.book_id = k.book_id "
                "LEFT JOIN match_attempts a ON a.book_id = k.book_id "
                "WHERE b.book_id IS NULL AND a.book_id IS NULL "
                "ORDER BY k.seen_at DESC, k.book_id LIMIT ?",
                (limit,),
            ).fetchall()
        return [dict(r) for r in rows]

    def needs_review_attempts(self, source: str, limit: int = 500) -> list[dict]:
        """未绑定、最近一次匹配结果为 needs_review 且带候选的记录（封面补查用），新的在前。

        返回 ``[{"target_id", "result", "at"}]``；``source`` 为 ``ehentai`` 或 ``dlsite``。
        """
        limit = max(1, min(int(limit), 5000))
        with self._lock:
            if source == "ehentai":
                rows = self._conn.execute(
                    "SELECT book_id AS tid, result_json, at FROM match_attempts "
                    "WHERE json_extract(result_json, '$.reason') = 'needs_review' "
                    "AND book_id NOT IN (SELECT book_id FROM bindings) ORDER BY at DESC LIMIT ?",
                    (limit,),
                ).fetchall()
            else:
                rows = self._conn.execute(
                    "SELECT target_id AS tid, result_json, at FROM ext_attempts WHERE source = ? "
                    "AND json_extract(result_json, '$.reason') = 'needs_review' "
                    "AND target_id NOT IN (SELECT target_id FROM ext_bindings WHERE source = ?) ORDER BY at DESC LIMIT ?",
                    (source, source, limit),
                ).fetchall()
        out = []
        for r in rows:
            result = json.loads(r["result_json"])
            if result.get("candidates"):
                out.append({"target_id": r["tid"], "result": result, "at": r["at"]})
        return out

    def idle_pending_count(self) -> int:
        with self._lock:
            return self._conn.execute(
                "SELECT COUNT(*) FROM known_books k LEFT JOIN bindings b ON b.book_id = k.book_id "
                "LEFT JOIN match_attempts a ON a.book_id = k.book_id "
                "WHERE b.book_id IS NULL AND a.book_id IS NULL"
            ).fetchone()[0]

    def idle_done_counts(self) -> dict[str, int]:
        """按当前库状态给后台面板统计已绑定/待确认/未匹配。"""
        with self._lock:
            bound = self._conn.execute("SELECT COUNT(*) FROM bindings").fetchone()[0]
            bound_by_cover = self._conn.execute(
                "SELECT COUNT(*) FROM (SELECT book_id AS id FROM bindings WHERE method IN ('cover', 'cover_other_language') "
                "UNION SELECT target_id AS id FROM ext_bindings WHERE method IN ('cover', 'cover_other_language'))"
            ).fetchone()[0]
            needs = self._conn.execute(
                "SELECT COUNT(*) FROM match_attempts WHERE json_extract(result_json, '$.reason') = 'needs_review' "
                "AND book_id NOT IN (SELECT book_id FROM bindings)"
            ).fetchone()[0]
            unmatched = self._conn.execute(
                "SELECT COUNT(*) FROM match_attempts WHERE json_extract(result_json, '$.reason') != 'needs_review' "
                "AND book_id NOT IN (SELECT book_id FROM bindings)"
            ).fetchone()[0]
        return {
            "bound": int(bound),
            "bound_by_cover": int(bound_by_cover),
            "needs_review": int(needs),
            "unmatched": int(unmatched),
        }

    def known_book(self, book_id: str) -> dict | None:
        with self._lock:
            row = self._conn.execute("SELECT * FROM known_books WHERE book_id = ?", (str(book_id),)).fetchone()
        return dict(row) if row else None

    # ---- 本地封面哈希（只读 Komga 缩略图后的本地缓存） ----
    def get_cover_hash(self, book_id: str) -> tuple[int, int] | None:
        with self._lock:
            row = self._conn.execute(
                "SELECT dhash, ahash FROM cover_hashes WHERE book_id = ?", (str(book_id),)
            ).fetchone()
        if row is None:
            return None
        try:
            return int(row[0]), int(row[1])
        except (TypeError, ValueError):
            return None

    def set_cover_hash(self, book_id: str, dhash: int, ahash: int):
        with self._lock:
            self._conn.execute(
                "INSERT INTO cover_hashes(book_id, dhash, ahash, updated_at) VALUES (?, ?, ?, ?) "
                "ON CONFLICT(book_id) DO UPDATE SET dhash=excluded.dhash, ahash=excluded.ahash, "
                "updated_at=excluded.updated_at",
                (str(book_id), str(int(dhash)), str(int(ahash)), int(time.time())),
            )
            self._conn.commit()

    def get_cover_attempt(self, book_id: str, fingerprint: str, max_age: int, retry_age: int | None = None):
        """``transient`` 的结果（取图/解码失败）按 ``retry_age`` 过期，其余按 ``max_age``。"""
        with self._lock:
            row = self._conn.execute(
                "SELECT result_json, updated_at FROM cover_attempts WHERE book_id = ? AND fingerprint = ?",
                (str(book_id), fingerprint),
            ).fetchone()
        if row is None:
            return None
        result = json.loads(row[0])
        limit = retry_age if (result.get("transient") and retry_age is not None) else max_age
        if int(time.time()) - int(row[1]) > int(limit):
            return None
        return result

    def set_cover_attempt(self, book_id: str, fingerprint: str, result: dict):
        with self._lock:
            self._conn.execute(
                "INSERT INTO cover_attempts(book_id, fingerprint, result_json, updated_at) VALUES (?, ?, ?, ?) "
                "ON CONFLICT(book_id, fingerprint) DO UPDATE SET result_json=excluded.result_json, updated_at=excluded.updated_at",
                (str(book_id), fingerprint, json.dumps(result, ensure_ascii=False), int(time.time())),
            )
            self._conn.commit()

    def tag_db_count(self) -> int:
        with self._lock:
            return self._conn.execute("SELECT COUNT(*) FROM tag_zh").fetchone()[0]
