"""闲时后台 E-Hentai 配对队列。

队列只消费 ``known_books`` 中还没有绑定、也没有匹配记录的书；另有一条「封面补查」
通道（见 ``_run_cover_retry``）。所有 E 站请求仍由 ScraperService/EhentaiClient 发出，
因此沿用全局请求槽（``request_slot``）。

关键约定
- 间隔、时间窗口、每日上限、暂停、封禁，全部在「处理一本」这唯一一处
  （``_process_one_unlocked``）强制执行：后台线程、恢复后、重启后、run-now 都走它。
  run-now 只允许绕开时间窗口。
- E 站错误只在 ``ScraperService`` 里通知一次（``note_eh_error``）；本类的后台循环不再重复通知。
  封禁以异常自带的绝对时间 ``banned_until`` 去重（±120 秒内视为同一次封禁）。
- 封禁暂停 = ``banned_until + 1 小时``，由 ``banned_until`` 直接推出，不写进 ``paused_until``；
  因此任何其它暂停都不会缩短它，手动恢复也清不掉它。
- 封面补查与常规配对 1:1 交替进行（见 ``_process_one_unlocked``）；补查不访问 E 站，但
  同样占用间隔、窗口和每日上限。
"""
from __future__ import annotations

import logging
import math
import random
import threading
import time
from datetime import datetime, timedelta, timezone

from .titleparse import parse_title
from .config import (
    IDLE_MATCH,
    IDLE_MATCH_DAILY_MAX,
    IDLE_MATCH_INTERVAL,
    IDLE_MATCH_UTC_OFFSET,
    IDLE_MATCH_WINDOW,
)
from .cover import CoverMatcher
from .ehentai import EhBannedError, EhRateLimitError

log = logging.getLogger("idle_match")

MAX_INTERVAL = 600.0
BAN_DEDUPE_SECONDS = 120          # 两次封禁报告的到期时间相差在此以内视为同一次封禁
BAN_PAUSE_MARGIN = 3600           # 封禁到期后再多停一小时
DECAY_SECONDS = 7 * 86400         # 7 天无封禁，间隔向基础值减半
LOOP_ERROR_SLEEP = 60


class IdleMatchManager:
    """控制后台配对和可持久化的暂停状态。

    ``clock``/``jitter`` 可注入，方便离线测试而不真实等待。
    """

    def __init__(self, store, service, dlsite=None, *, clock=time.time, sleeper=None, jitter=None):
        self.store = store
        self.service = service
        self.dlsite = dlsite
        self.clock = clock
        self.sleeper = sleeper or time.sleep
        self.jitter = jitter or random.random
        self.enabled = bool(IDLE_MATCH)
        self.daily_max = max(0, int(IDLE_MATCH_DAILY_MAX))
        self.utc_offset = int(IDLE_MATCH_UTC_OFFSET)
        self.window = IDLE_MATCH_WINDOW
        self.base_interval = max(0.0, float(IDLE_MATCH_INTERVAL))  # 环境变量值
        self._stop = threading.Event()
        self._wake = threading.Event()
        self._thread: threading.Thread | None = None
        self._state_lock = threading.RLock()
        self._process_lock = threading.Lock()
        self._consecutive_failures = 0
        self._turn = 0
        self._retry_skip: set[str] = set()
        if hasattr(service, "set_idle_manager"):
            service.set_idle_manager(self)

    # ---- 持久化状态 ----
    def _float_meta(self, key: str):
        try:
            raw = self.store.get_meta(key)
            return float(raw) if raw is not None else None
        except (TypeError, ValueError):
            return None

    def _int_meta(self, key: str, default: int = 0) -> int:
        try:
            raw = self.store.get_meta(key)
            return int(float(raw)) if raw is not None else default
        except (TypeError, ValueError):
            return default

    def _set(self, key: str, value):
        self.store.set_meta(key, value)

    def _now(self) -> float:
        return float(self.clock())

    def _local_now(self) -> datetime:
        return datetime.fromtimestamp(self._now(), tz=timezone.utc) + timedelta(hours=self.utc_offset)

    # ---- 时间窗口 / 每日计数 ----
    def _window_bounds(self):
        """返回 (start_minute, end_minute)；``all`` 返回 None；格式错误抛 ValueError。"""
        raw = (self.window or "").strip().lower()
        if raw == "all":
            return None
        left, right = raw.split("-", 1)
        sh, sm = (int(x) for x in left.split(":", 1)) if ":" in left else (int(left), 0)
        eh, em = (int(x) for x in right.split(":", 1)) if ":" in right else (int(right), 0)
        return sh * 60 + sm, eh * 60 + em

    def in_window(self) -> bool:
        try:
            bounds = self._window_bounds()
        except (TypeError, ValueError):
            return False
        if bounds is None:
            return True
        start, end = bounds
        now = self._local_now()
        current = now.hour * 60 + now.minute
        if start == end:
            return True
        if start < end:
            return start <= current < end
        return current >= start or current < end

    def _day_key(self) -> str:
        """每日计数的日期键：窗口起点所在的日期。

        跨午夜窗口（如 23-07）里午夜之后的时段属于前一天的计数；``all`` 用本地日历日期。
        """
        local = self._local_now()
        day = local.date()
        try:
            bounds = self._window_bounds()
        except (TypeError, ValueError):
            bounds = None
        if bounds and bounds[0] > bounds[1] and local.hour * 60 + local.minute < bounds[1]:
            day -= timedelta(days=1)
        return day.isoformat()

    def _today_done(self) -> int:
        if self.store.get_meta("idle_match_done_date") != self._day_key():
            return 0
        return self._int_meta("idle_match_today_done", 0)

    def _add_done(self):
        key = self._day_key()
        if self.store.get_meta("idle_match_done_date") != key:
            self._set("idle_match_done_date", key)
            self._set("idle_match_today_done", 0)
        self._set("idle_match_today_done", self._today_done() + 1)
        self._set("idle_match_done_total", self._int_meta("idle_match_done_total") + 1)

    # ---- 暂停 / 封禁 ----
    def _own_pause(self) -> float | None:
        raw = self._float_meta("idle_match_paused_until")
        return raw if raw and raw > self._now() else None

    def _ban_until(self) -> float | None:
        """封禁本身的到期时间（仍在封禁中才返回）。"""
        raw = self._float_meta("idle_match_banned_until")
        return raw if raw and raw > self._now() else None

    def _ban_pause_end(self) -> float | None:
        raw = self._float_meta("idle_match_banned_until")
        end = raw + BAN_PAUSE_MARGIN if raw else None
        return end if end and end > self._now() else None

    def _pause_until(self) -> float | None:
        """实际暂停到期时间 = max(普通暂停, 封禁到期 + 1 小时)。"""
        vals = [v for v in (self._own_pause(), self._ban_pause_end()) if v]
        return max(vals) if vals else None

    def _pause_reason(self) -> str | None:
        own, ban = self._own_pause(), self._ban_pause_end()
        if ban and (own is None or ban >= own):
            return "banned"
        return (self.store.get_meta("idle_match_pause_reason") or None) if own else None

    def _apply_pause(self, until: float, reason: str):
        """非手动暂停（429/503/509、连续失败）：只会延长，绝不缩短已有的暂停。"""
        with self._state_lock:
            existing = self._pause_until()
            if existing and existing >= until:
                return
            self._set("idle_match_paused_until", until)
            self._set("idle_match_pause_reason", reason)

    # ---- 间隔（含翻倍持久化与衰减） ----
    def _effective_interval(self) -> float:
        """有效间隔 = max(环境变量, 持久化值)；7 天没有封禁就向环境变量值减半（不低于它）。"""
        with self._state_lock:
            base = self.base_interval
            stored = self._float_meta("idle_match_interval") or 0.0
            if stored > base:
                now = self._now()
                ref = max(self._float_meta("idle_match_last_ban_at") or 0.0, self._float_meta("idle_match_decay_at") or 0.0)
                if ref <= 0:
                    self._set("idle_match_decay_at", now)  # 老数据没有封禁时间：从现在开始计时
                elif now - ref >= DECAY_SECONDS:
                    stored = max(base, stored / 2)
                    self._set("idle_match_interval", stored)
                    self._set("idle_match_decay_at", now)
            return min(MAX_INTERVAL, max(base, stored))

    @property
    def interval(self) -> float:
        return self._effective_interval()

    def _double_interval(self):
        eff = self._effective_interval()
        self._set("idle_match_interval", min(MAX_INTERVAL, max(eff * 2, 1.0)))
        self._set("idle_match_last_ban_at", self._now())

    # ---- E 站错误（唯一入口） ----
    def note_eh_error(self, exc: Exception):
        """记录 E 站临时错误；``ScraperService`` 是唯一调用方，每个异常对象只处理一次。"""
        if getattr(exc, "notified", False):
            return
        try:
            exc.notified = True
        except AttributeError:
            pass
        with self._state_lock:
            if isinstance(exc, EhBannedError):
                self._note_ban(exc)
            elif isinstance(exc, EhRateLimitError):
                self._apply_pause(self._now() + 3600, f"http_{getattr(exc, 'status_code', 'temporary')}")
                self._consecutive_failures = 0

    def _note_ban(self, exc: EhBannedError):
        until = float(exc.banned_until)
        active = self._ban_until()
        if active and abs(active - until) <= BAN_DEDUPE_SECONDS:
            return  # 同一次封禁：不重复翻倍、不延长
        self._set("idle_match_banned_until", max(until, active or 0.0))
        if not active:
            self._double_interval()  # 新的一次封禁才翻倍；封禁期内的更晚到期时间只延长
        self._consecutive_failures = 0

    def ensure_manual_allowed(self):
        """任何手动/前台 E 站动作前调用：封禁期间直接抛错，不发请求，也不改任何状态。"""
        until = self._ban_until()
        if until:
            err = EhBannedError(until - self._now(), banned_until=until)
            err.notified = True  # 不是新错误，无需再通知
            raise err

    # ---- 队列 ----
    def _skip(self, reason: str, **extra) -> dict:
        return {"skip": reason, **extra}

    def _process_one_unlocked(self, *, ignore_window: bool = False, ignore_enabled: bool = False) -> dict:
        """处理一本；所有节流规则都在这里。返回 ``{"skip": 原因}`` 表示没处理。"""
        if not self.enabled and not ignore_enabled:
            return self._skip("disabled")
        if not ignore_window and not self.in_window():
            return self._skip("window")
        if self._pause_until() is not None:
            return self._skip("paused")
        if self._today_done() >= self.daily_max:
            return self._skip("daily_max")
        interval = self._effective_interval()
        last_at = self._float_meta("idle_match_last_at")
        if last_at:
            wait = min(interval, last_at + interval - self._now())  # 时钟回拨时最多等一个间隔
            if wait > 0:
                return self._skip("interval", wait_seconds=int(math.ceil(wait)))

        # 常规配对与封面补查 1:1 交替；其中一边没活就让另一边做。
        order = (self._run_regular, self._run_cover_retry) if self._turn % 2 == 0 else (self._run_cover_retry, self._run_regular)
        for run in order:
            result = run()
            if result is not None:
                self._turn += 1
                return result
        return self._skip("none")

    def _finish(self, book_id: str):
        self._add_done()
        self._set("idle_match_last_book", book_id)
        self._set("idle_match_last_at", int(self._now()))

    def _run_regular(self) -> dict | None:
        # 只配对同人本命名格式的书（书名里带作者 / 社团方括号）。
        # 商业漫画的分话（如「第18章」）搜 E 站没有意义，只会浪费配额；它们打开详情页时仍可手动配对。
        books = [b for b in self.store.idle_candidates(10000) if parse_title(b.get("name") or "").names][:1]
        if not books:
            return None
        book = books[0]
        book_id, name, pages = book["book_id"], book["name"], book.get("pages")
        try:
            result = self.service.auto_match(book_id, [name], pages=pages)
        except EhBannedError:
            # service 已经通知过；这一册不写 match_attempts，封禁解除后会再次出现在队列。
            return self._skip("banned", book_id=book_id)
        except EhRateLimitError:
            return self._skip("rate_limited", book_id=book_id)
        except Exception as exc:  # noqa: BLE001 - 单册失败不能杀掉后台线程
            result = {"matched": False, "errors": [str(exc)], "searched": 0}

        # 连续三本完全失败时刹车一小时；这类结果本来不会落未匹配记录。
        full_failure = bool(result.get("errors")) and not result.get("searched") and not result.get("matched")
        self._consecutive_failures = self._consecutive_failures + 1 if full_failure else 0
        if self._consecutive_failures >= 3:
            self._apply_pause(self._now() + 3600, "consecutive_failures")
            self._consecutive_failures = 0

        if result.get("matched") and self.dlsite is not None:
            try:
                # E 站自动绑定后才尝试 DLsite；失败不影响 E 站结果。
                self.dlsite.match(book_id, [name])
            except Exception:  # noqa: BLE001
                pass
        self._finish(book_id)
        return {"book_id": book_id, **result}

    def _pick_cover_retry(self):
        if not CoverMatcher.enabled():
            return None
        for svc in (self.service, self.dlsite):
            pending = getattr(svc, "cover_retry_pending", None)
            if pending is None:
                continue
            for book_id in pending(5):
                if (id(svc), book_id) not in self._retry_skip:
                    return svc, book_id
        return None

    def _run_cover_retry(self) -> dict | None:
        """封面补查：对「待确认且封面裁决缺失/已过期」的书，用存档候选重做封面比对。

        不搜索 E 站；只取候选缩略图和 Komga 缩略图。也覆盖封面功能上线前产生的
        needs_review 记录。
        """
        picked = self._pick_cover_retry()
        if picked is None:
            return None
        svc, book_id = picked
        try:
            result = svc.cover_retry(book_id)
        except Exception:  # noqa: BLE001
            result = None
        if result is None:
            self._retry_skip.add((id(svc), book_id))  # 本进程内不再重复挑它，避免空转
            return self._run_cover_retry() if len(self._retry_skip) < 1000 else None
        self._finish(book_id)
        return {"book_id": book_id, "cover_retry": True, "matched": bool(result.get("matched"))}

    def _process_one(self, *, ignore_window: bool = False, ignore_enabled: bool = False, blocking: bool = True) -> dict:
        # run-now 与后台线程共用一把单册锁，避免一册被并发处理两次；run-now 不阻塞等待。
        if not self._process_lock.acquire(blocking=blocking):
            return self._skip("busy")
        try:
            return self._process_one_unlocked(ignore_window=ignore_window, ignore_enabled=ignore_enabled)
        finally:
            self._process_lock.release()

    def run_now(self) -> dict:
        """忽略时间窗口立即处理一本；间隔、封禁/暂停、每日上限仍然生效，锁忙时立刻返回。"""
        result = self._process_one(ignore_window=True, ignore_enabled=True, blocking=False)
        skip = result.get("skip")
        out: dict = {"processed": skip is None}
        if skip:
            out["reason"] = skip
            if "wait_seconds" in result:
                out["wait_seconds"] = result["wait_seconds"]
        return {**self.status(), **out}

    # ---- 生命周期 ----
    def _wait(self, seconds: float):
        self._wake.wait(timeout=max(0.0, seconds))
        self._wake.clear()

    def _loop_once(self):
        if not self.enabled:
            self._wait(30)
            return
        result = self._process_one()
        skip = result.get("skip")
        if skip is None:
            self._wait(self._effective_interval() + self.jitter() * 30)
        elif skip == "interval":
            self._wait(max(1, min(60, result.get("wait_seconds", 1))))
        elif skip == "paused":
            self._wait(min(60, max(1, (self._pause_until() or self._now()) - self._now())))
        elif skip == "busy":
            self._wait(5)
        else:  # window / daily_max / none / banned / rate_limited / disabled
            self._wait(30)

    def _loop(self):
        while not self._stop.is_set():
            try:
                self._loop_once()
            except Exception:  # noqa: BLE001 - 后台线程绝不能死
                log.exception("idle-match loop error; sleeping %ss", LOOP_ERROR_SLEEP)
                self._wait(LOOP_ERROR_SLEEP)

    def start(self):
        with self._state_lock:
            if self._thread and self._thread.is_alive():
                return self
            self._stop.clear()
            self._thread = threading.Thread(target=self._loop, name="idle-match", daemon=True)
            self._thread.start()
        return self

    def stop(self):
        self._stop.set()
        self._wake.set()
        thread = self._thread
        if thread and thread.is_alive():
            thread.join(timeout=2)

    # ---- 控制和状态 ----
    def pause(self, hours: int) -> dict:
        """手动暂停（显式语义）。封禁暂停独立存在，不会被它缩短。不唤醒后台线程。"""
        hours = max(1, min(168, int(hours)))
        with self._state_lock:
            self._set("idle_match_paused_until", self._now() + hours * 3600)
            self._set("idle_match_pause_reason", "manual")
        return self.status()

    def resume(self) -> dict:
        """只清除手动暂停；封禁暂停和 429/503/509、连续失败的自动暂停都不会被清掉。
        不唤醒后台线程：恢复后仍要等满间隔。"""
        with self._state_lock:
            if self._own_pause() is None or self.store.get_meta("idle_match_pause_reason") == "manual":
                self._set("idle_match_paused_until", 0)
                self._set("idle_match_pause_reason", "")
        return self.status()

    def status(self) -> dict:
        paused = self._pause_until()
        counts = self.store.idle_done_counts()
        return {
            "enabled": self.enabled,
            "in_window": self.in_window(),
            "window": self.window,
            "utc_offset": self.utc_offset,
            "paused_until": int(paused) if paused else None,
            "pause_reason": self._pause_reason(),
            "interval_base": self.base_interval,
            "interval": self._effective_interval(),
            "today_done": self._today_done(),
            "daily_max": self.daily_max,
            "pending": sum(1 for b in self.store.idle_candidates(10000) if parse_title(b.get("name") or "").names),
            "done_total": self._int_meta("idle_match_done_total", 0),
            **counts,
            "last_book": self.store.get_meta("idle_match_last_book"),
            "last_at": self._int_meta("idle_match_last_at", 0) or None,
            "cover_enabled": CoverMatcher.enabled(),
        }


def start_background(store, service, dlsite=None) -> IdleMatchManager:
    manager = IdleMatchManager(store, service, dlsite)
    manager.start()
    return manager
