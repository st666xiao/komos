"""后台中文名机器翻译。网络失败只影响队列，不影响采集器接口。"""
from __future__ import annotations

import logging
import re
import threading
import time
from urllib.parse import quote

import httpx

from .config import (
    TITLE_MT, TITLE_MT_BACKOFF_BASE, TITLE_MT_IDLE_INTERVAL, TITLE_MT_INTERVAL,
    TITLE_MT_MAX_ATTEMPTS, TITLE_MT_OFF_VALUES, TITLE_MT_PAUSE_SECONDS, TITLE_MT_URL,
)
from .display_title import core_title as _core, is_chinese, normalize
from .store import Store
from .titleparse import parse_title

log = logging.getLogger(__name__)
_HAN = re.compile(r"[\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]")
_COLLECTION = re.compile(
    r"作品集|画集|イラスト集|CG集|合集|まとめ|collection|artworks|art\s*book|artbook|illustrations|pixiv|fanbox|fantia|patreon|twitter|skeb|gumroad",
    re.I,
)
_NUMBERS = re.compile(r"(?:vol(?:ume)?\.?\s*\d+|\d{4}[./-]\d{1,2}(?:[./-]\d{1,2})?|#\s*\d+)", re.I)
_PUNCT = re.compile(r"[\W_]+", re.UNICODE)


def _enabled() -> bool:
    return TITLE_MT not in TITLE_MT_OFF_VALUES


def should_skip_collection(text: str, authors: list[str] | None = None) -> bool:
    """按标题是否只剩画师/合集标记判断；不使用 E 站分类。剩余不足 2 个字符才跳过。"""
    parsed = parse_title(text or "")
    compact = re.sub(r"\s+", "", _core(text)).casefold()
    for creator in (authors or []) + parsed.names:
        c = re.sub(r"\s+", "", creator or "").casefold()
        if c:
            compact = compact.replace(c, "")
    compact = _COLLECTION.sub("", compact)
    compact = _NUMBERS.sub("", compact)
    compact = _PUNCT.sub("", compact)
    return len(compact) < 2


def valid_translation(original: str, translated: str | None) -> bool:
    value = (translated or "").strip()
    return bool(value and _HAN.search(value) and value != original.strip() and len(value) <= 200)


def _translate_response(response: httpx.Response) -> str:
    if response.status_code >= 400:
        raise httpx.HTTPStatusError("translation request failed", request=response.request, response=response)
    data = response.json()
    return "".join(str(part[0]) for part in (data[0] or []) if isinstance(part, list) and part)


class TitleMtService:
    def __init__(self, store: Store, client: httpx.Client | None = None):
        self.store = store
        self.client = client or httpx.Client(timeout=20.0)
        self._lock = threading.Lock()
        self._last_request = 0.0
        self._consecutive_failures = 0
        self._wake = threading.Event()
        self.idle = False  # 上一轮是否没有可处理的目标（后台线程据此放慢节奏）

    def _paused_until(self) -> int:
        return int(self.store.get_meta("title_mt_paused_until") or 0)

    def paused(self) -> bool:
        return self._paused_until() > int(time.time())

    def wake(self):
        self._wake.set()

    def wait(self, timeout: float):
        """后台线程的可唤醒休眠。"""
        self._wake.wait(timeout)
        self._wake.clear()

    def _source_text(self, tid: str) -> str:
        """已绑定用画廊 title_jpn（回落 title），其余用匹配记录 / 登记的本地书名。"""
        binding = self.store.get_binding(tid)
        if binding:
            cached = self.store.get_cached(int(binding["gid"]))
            if cached:
                text = cached[0].get("title_jpn") or cached[0].get("title") or ""
                if text:
                    return text
        attempt = self.store.get_attempt(tid)
        if attempt and (attempt.get("titles") or []):
            return str(attempt["titles"][0] or "")
        with self.store._lock:
            row = self.store._conn.execute("SELECT name FROM known_books WHERE book_id = ?", (tid,)).fetchone()
        return str(row[0]) if row else ""

    def _next(self) -> tuple[str, str, int] | None:
        """增量挑选：SQL 只返回没有终态的目标，终态在这里写入一次后不再出现。"""
        for tid in self.store.mt_candidates(20, backoff_base=TITLE_MT_BACKOFF_BASE):
            text = self._source_text(tid)
            core = _core(text)
            status = self.store.get_mt_status(tid)
            if not core:
                self.store.set_mt_status(tid, "skipped", text)
                continue
            # 用户决定（2026-10-01）：全是汉字、没有假名的标题看着就是中文，读得懂，不翻
            if is_chinese(core):
                self.store.set_mt_status(tid, "skipped", core)
                continue
            if should_skip_collection(text, self._authors_from_text(text)):
                self.store.set_mt_status(tid, "skipped", core)
                continue
            attempts = status["error_count"] if status and status["status"] == "failed" and status["source_text"] == core else 0
            return tid, core, attempts
        return None

    @staticmethod
    def _authors_from_text(text: str) -> list[str]:
        return parse_title(text or "").names

    def _request(self, text: str) -> str:
        with self._lock:
            wait = self._last_request + TITLE_MT_INTERVAL - time.monotonic()
            if wait > 0:
                time.sleep(wait)
            self._last_request = time.monotonic()
        response = self.client.get(f"{TITLE_MT_URL}{quote(text)}")
        return _translate_response(response)

    def run_batch(self, limit: int = 10) -> int:
        if not _enabled() or self.paused():
            self.idle = True
            return 0
        done = 0
        self.idle = False
        for _ in range(max(0, min(limit, 100))):
            item = self._next()
            if not item:
                self.idle = True
                break
            tid, original, attempts = item
            try:
                translated = self._request(original)
            except Exception as exc:  # noqa: BLE001
                attempts += 1
                gave_up = attempts >= TITLE_MT_MAX_ATTEMPTS
                self.store.set_mt_status(tid, "gave_up" if gave_up else "failed", original, attempts)
                self._consecutive_failures += 1
                log.warning("机器翻译失败(%s/%s): %s", attempts, TITLE_MT_MAX_ATTEMPTS, exc)
                if self._consecutive_failures >= 5:
                    until = int(time.time()) + TITLE_MT_PAUSE_SECONDS
                    with self.store._lock:
                        self.store._conn.execute(
                            "INSERT OR REPLACE INTO meta(key,value) VALUES ('title_mt_paused_until',?)", (str(until),))
                        self.store._conn.commit()
                    break
                continue
            self._consecutive_failures = 0
            value = (translated or "").strip()
            if value and normalize(value) == normalize(original):
                self.store.set_mt_status(tid, "same", original)  # 译文等于原文：无需显示，不再重试
            elif not valid_translation(original, value):
                self.store.set_mt_status(tid, "invalid", original)
            else:
                self.store.set_mt_status(tid, "translated", original, zh=value)
                self.store.recompute_display_title(tid, "book")  # 有更高优先级来源时不会写入 mt
                done += 1
        return done

    def drop_kanji_only(self) -> int:
        """清理旧数据：全汉字标题此前被机翻过的，撤掉译名并标为跳过（规则变更后启动时跑一次）。"""
        n = 0
        for row in self.store.list_mt_status():
            src = row.get("source_text") or ""
            if row["status"] in ("translated", "same", "invalid") and is_chinese(src):
                tid = row["target_id"]
                self.store.reset_mt(tid)  # 只删 source=mt 的显示名
                self.store.set_mt_status(tid, "skipped", src)
                n += 1
        return n

    def status(self) -> dict:
        out = self.store.mt_counts()
        out["paused"] = self.paused()
        out["enabled"] = _enabled()
        return out


def start_background(service: TitleMtService):
    def loop():
        try:
            dropped = service.drop_kanji_only()
            if dropped:
                log.info("撤掉 %d 条全汉字标题的机翻", dropped)
        except Exception:  # noqa: BLE001
            log.exception("清理全汉字机翻失败")
        while True:
            try:
                service.run_batch(1)
            except Exception:  # noqa: BLE001
                log.exception("机器翻译后台线程异常")
            # 队列空时放慢；有活干时按 3 秒节奏（请求间隔另由 _request 保证）
            service.wait(TITLE_MT_IDLE_INTERVAL if service.idle else TITLE_MT_INTERVAL)
    if _enabled():
        threading.Thread(target=loop, name="title-mt", daemon=True).start()
