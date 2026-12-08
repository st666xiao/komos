"""馆藏榜评分刷新：给所有已绑定 E 站的书定期重拉 gdata，让榜单跟着 E 站评分浮动。

- 只用官方 gdata 接口，一次 25 个画廊，走全局 E 站请求槽（EH_REQUEST_INTERVAL 间隔）；
  全库 ~2500 本 ≈ 100 次请求，一轮几分钟。
- 每本超过 RATING_REFRESH_AGE（默认 20 小时）没更新才会被挑中；从没拉过元数据的绑定最先补。
- 每次成功刷新顺手记一条当天的评分快照（rating_history），以后榜单可以做「最近上升」。
- 封禁 / 限流时整轮停下，交给闲时管理器的封禁刹车，不重试。
- POST /api/ratings/refresh 立即把全部绑定标记为到期并唤醒线程（页面上的「刷新」按钮用）。
"""
from __future__ import annotations

import json
import logging
import threading
import time

from .config import RATING_REFRESH, RATING_REFRESH_AGE, RATING_REFRESH_BATCH_PAUSE, RATING_REFRESH_IDLE_SLEEP
from .ehentai import GDATA_BATCH, EhBannedError, EhentaiError, EhRateLimitError
from .service import format_gallery

log = logging.getLogger(__name__)
BATCH_TRIES = 4
RETRY_PAUSE = 5.0  # 第 n 次失败后歇 n×这么多秒
NEW_HIGH_MIN = 4.5  # 「新晋高分」门槛：原来没人评分、现在 ≥ 这个分


class RatingRefresher:
    def __init__(self, store, service, *, clock=time.time, age: int | None = None):
        self.store = store
        self.service = service
        self.clock = clock
        self.age = RATING_REFRESH_AGE if age is None else int(age)
        self._wake = threading.Event()
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self._force_before: int | None = None  # 手动刷新：fetched_at 早于这个时间的都算到期
        self._lock = threading.Lock()
        self.running = False
        self.last_error: str | None = None
        self.last_sweep_done_at: int | None = None
        self.refreshed_total = 0
        self._sweep_changed = 0
        self._sweep_new_high = 0

    # ---- 单批 ----
    def _cutoff(self) -> int:
        cutoff = int(self.clock()) - self.age
        with self._lock:
            if self._force_before is not None:
                cutoff = max(cutoff, self._force_before)
        return cutoff

    def run_batch(self) -> int | None:
        """刷新一批；返回刷新条数，没有到期的返回 None。封禁/限流/网络错误向上抛。"""
        due = self.store.rating_refresh_due(self._cutoff(), GDATA_BATCH)
        if not due:
            with self._lock:
                self._force_before = None
            return None
        # 代理线路偶尔断一下：网络类错误原地重试几次，别让一批失败拖垮整轮；封禁/限流绝不重试
        for attempt in range(BATCH_TRIES):
            self.service._ensure_eh_available()
            try:
                metas = self.service.client.gdata(due)
                break
            except (EhBannedError, EhRateLimitError) as e:
                self.service._notify_eh_error(e)
                raise
            except EhentaiError:
                if attempt + 1 >= BATCH_TRIES or self._stop.wait(RETRY_PAUSE * (attempt + 1)):
                    raise
        now = int(self.clock())
        seen = set()
        changed = new_high = 0
        for meta in metas:
            if meta.get("error"):
                continue
            try:
                gid = int(meta["gid"])
            except (KeyError, TypeError, ValueError):
                continue
            data = format_gallery(meta)
            old = self.store.get_cached(gid)
            try:
                old_r = float((old[0] if old else {}).get("rating") or 0)
                new_r = float(data.get("rating") or 0)
            except (TypeError, ValueError):
                old_r = new_r = 0.0
            if old is not None and abs(new_r - old_r) >= 0.005:
                changed += 1
                if old_r <= 0 and new_r >= NEW_HIGH_MIN:
                    new_high += 1
            self.store.set_cached(gid, data, now)
            self.store.add_rating_snapshot(gid, data.get("rating"), now)
            seen.add(gid)
        # 整批都记为「检查过」：画廊被删/token 失效时 gdata 回 error，保留旧数据，免得每轮都卡在它身上。
        for gid, _token in due:
            self.store.touch_cached(int(gid), now)
        self.refreshed_total += len(seen)
        self._sweep_changed += changed
        self._sweep_new_high += new_high
        return len(seen)

    def sweep(self) -> int:
        """把当前到期的全部刷完（中途遇错就停）。"""
        total = 0
        self.running = True
        self._sweep_changed = self._sweep_new_high = 0
        try:
            while not self._stop.is_set():
                n = self.run_batch()
                if n is None:
                    self.last_sweep_done_at = int(self.clock())
                    if total:  # 真的刷过东西才记，空转不覆盖上一轮的结果
                        self.store.set_meta("rating_refresh_done_at", str(self.last_sweep_done_at))
                        self.store.set_meta("rating_refresh_last", json.dumps(
                            {"at": self.last_sweep_done_at, "refreshed": total,
                             "changed": self._sweep_changed, "new_high": self._sweep_new_high}))
                    break
                total += n
                self._stop.wait(RATING_REFRESH_BATCH_PAUSE)
            self.last_error = None
        except EhentaiError as e:
            self.last_error = str(e)
            raise
        finally:
            self.running = False
        return total

    # ---- 后台线程 ----
    def _loop(self):
        while not self._stop.is_set():
            sleep = RATING_REFRESH_IDLE_SLEEP
            try:
                self.sweep()
            except (EhBannedError, EhRateLimitError):
                sleep = 3600
            except EhentaiError:
                sleep = 900
            except Exception:  # noqa: BLE001 - 后台线程绝不能死
                log.exception("rating refresh loop error")
                sleep = 900
            self._wake.wait(timeout=sleep)
            self._wake.clear()

    def start(self):
        if self._thread and self._thread.is_alive():
            return self
        self._stop.clear()
        self._thread = threading.Thread(target=self._loop, name="rating-refresh", daemon=True)
        self._thread.start()
        return self

    def stop(self):
        self._stop.set()
        self._wake.set()

    def request_refresh(self) -> dict:
        with self._lock:
            self._force_before = int(self.clock())
            self.last_error = None  # 新的一轮：旧错误不再代表现状（前端靠它判断「刷新失败、停止轮询」）
        self._wake.set()
        return self.status()

    def status(self) -> dict:
        counts = self.store.rating_refresh_counts(int(self.clock()) - self.age)
        try:
            last = json.loads(self.store.get_meta("rating_refresh_last") or "null")
        except ValueError:
            last = None
        return {
            "last": last,  # 上一轮完整刷新：{at, refreshed, changed, new_high}（重启后也在）
            "newest_fetch_at": self.store.rating_newest_fetch(),
            "enabled": RATING_REFRESH,
            "running": self.running,
            "age_seconds": self.age,
            "forced": self._force_before is not None,
            "last_sweep_done_at": self.last_sweep_done_at,
            "last_error": self.last_error,
            "refreshed_since_start": self.refreshed_total,
            **counts,
        }


def start_background(store, service) -> RatingRefresher:
    refresher = RatingRefresher(store, service)
    if RATING_REFRESH:
        refresher.start()
    return refresher
