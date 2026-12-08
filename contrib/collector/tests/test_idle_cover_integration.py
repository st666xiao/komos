"""闲时后台配对 + 封面补查的离线验收：不访问网络，不真实 sleep。

全部使用真实 Store(sqlite) + 真实 ScraperService/IdleMatchManager，只把 E 站 HTTP 层换成假的。
"""
import contextlib
import io
import os
import time
from datetime import datetime, timezone

import pytest
from fastapi.testclient import TestClient
from PIL import Image, ImageDraw

from app import main
from app.cover import CoverMatcher
from app.ehentai import EhBannedError, EhRateLimitError, EhentaiClient
from app.idle_match import IdleMatchManager
from app.service import ScraperService
from app.store import Store

from .test_service import FakeClient, meta

BOOK = "book0001"
T0 = 1_700_000_000.0


class Clock:
    def __init__(self, t=T0):
        self.t = t

    def __call__(self):
        return self.t


class EhFake(FakeClient):
    """可注入封禁/限流的假 E 站客户端；记录每次调用。"""
    def __init__(self, *a, **kw):
        super().__init__(*a, **kw)
        self.error = None

    def search(self, query, page=0):
        if self.error:
            self.calls.append(("search-error", query))
            raise self.error
        return super().search(query, page)


@pytest.fixture
def store(tmp_path):
    return Store(str(tmp_path / "idle.sqlite"))


def make(store, client=None, clock=None, base=60.0, **kw):
    client = client or EhFake({}, {})
    svc = ScraperService(store, client)
    mgr = IdleMatchManager(store, svc, clock=clock or Clock(), jitter=lambda: 0, **kw)
    mgr.base_interval = base
    mgr.window = "all"
    mgr.enabled = True
    return client, svc, mgr


def reg(store, *ids):
    store.register_books([{"id": i, "name": f"[A] Title {i}", "pages": 10} for i in ids])


# ---------------------------------------------------------------- R1
def test_one_ban_doubles_interval_exactly_once_with_real_clock(store):
    reg(store, BOOK)
    client = EhFake({}, {})
    client.error = EhBannedError(3600)
    svc = ScraperService(store, client)
    mgr = IdleMatchManager(store, svc)  # 真实时钟 time.time
    mgr.base_interval, mgr.window, mgr.enabled = 60.0, "all", True
    out = mgr.run_now()
    assert out["processed"] is False and out["reason"] == "banned"
    assert mgr.interval == 120 and out["pause_reason"] == "banned"
    assert store.get_attempt(BOOK) is None  # 这一本不记未匹配
    paused = mgr.status()["paused_until"]
    # 封禁期间的手动请求：不发请求、不延长暂停、不再翻倍
    before = len(client.calls)
    with pytest.raises(EhBannedError):
        svc.auto_match(BOOK, ["[A] Title"])
    with pytest.raises(EhBannedError):
        svc.refresh(BOOK) if store.get_binding(BOOK) else svc.bind(BOOK, "1/0000000001")
    assert len(client.calls) == before
    assert mgr.interval == 120 and mgr.status()["paused_until"] == paused
    # 另一个异常对象报告同一次封禁（到期时间差 < 120 秒）也不重复翻倍
    mgr.note_eh_error(EhBannedError(3600 - 30))
    assert mgr.interval == 120 and mgr.status()["paused_until"] == paused
    mgr.note_eh_error(EhBannedError(3600))
    assert mgr.interval == 120


def test_same_exception_object_is_noted_once(store):
    _, _, mgr = make(store)
    err = EhBannedError(3600, banned_until=mgr._now() + 3600)
    mgr.note_eh_error(err)
    mgr.note_eh_error(err)
    assert mgr.interval == 120


def test_interval_doubling_persists_across_new_manager_and_store(tmp_path):
    path = str(tmp_path / "p.sqlite")
    s1 = Store(path)
    _, _, m1 = make(s1)
    m1.note_eh_error(EhBannedError(3600, banned_until=m1._now() + 3600))
    assert m1.interval == 120
    s2 = Store(path)  # 重启：全新的 Store 和 IdleMatchManager
    _, _, m2 = make(s2)
    assert m2.interval == 120 and m2.status()["interval_base"] == 60
    assert m2.status()["pause_reason"] == "banned"


def test_interval_capped_at_600_and_never_below_base(store):
    clock = Clock()
    _, _, mgr = make(store, clock=clock)
    for i in range(6):
        mgr.note_eh_error(EhBannedError(60, banned_until=clock.t + 60))
        clock.t += 10_000  # 前一次封禁早已结束
    assert mgr.interval == 600
    store.set_meta("idle_match_interval", 10)
    assert mgr.interval == 60  # max(env, stored)


def test_manual_match_during_ban_is_503_and_makes_zero_http_calls(store, monkeypatch):
    client, svc, mgr = make(store)
    mgr.note_eh_error(EhBannedError(7200, banned_until=mgr._now() + 7200))
    monkeypatch.setattr(main, "service", svc)
    monkeypatch.setattr(main, "idle_manager", mgr)
    api = TestClient(main.app)
    r = api.post("/api/books/book0009/match", json={"titles": ["[A] T"]})
    assert r.status_code == 503 and "封禁" in r.json()["detail"]
    assert api.post("/api/books/book0009/bind", json={"gallery": "1/0000000001"}).status_code == 503
    assert client.calls == []


def test_ban_expiry_auto_resumes(store):
    clock = Clock()
    client, _, mgr = make(store, clock=clock)
    reg(store, BOOK)
    mgr.note_eh_error(EhBannedError(3600, banned_until=clock.t + 3600))
    assert mgr._process_one()["skip"] == "paused"
    clock.t += 3600 + 3600 - 1
    assert mgr._process_one()["skip"] == "paused"
    clock.t += 2
    assert mgr.status()["paused_until"] is None
    out = mgr._process_one()
    assert out.get("book_id") == BOOK and "skip" not in out


# ---------------------------------------------------------------- R2
def test_interval_enforced_after_resume_restart_and_run_now(store):
    clock = Clock()
    client, _, mgr = make(store, clock=clock)
    reg(store, "book0001", "book0002", "book0003", "book0004")
    assert "skip" not in mgr._process_one()
    assert mgr._process_one() == {"skip": "interval", "wait_seconds": 60}
    # 暂停→恢复不会立刻处理（也不唤醒后台线程）
    mgr.pause(1)
    out = mgr.resume()
    assert out["paused_until"] is None and not mgr._wake.is_set()
    assert mgr._process_one()["skip"] == "interval"
    # 重启后同样要等满
    _, _, mgr2 = make(store, clock=clock)
    assert mgr2._process_one()["skip"] == "interval"
    # run-now：只绕开时间窗口
    r = mgr2.run_now()
    assert r["processed"] is False and r["reason"] == "interval" and r["wait_seconds"] == 60
    clock.t += 60
    mgr2.window = "03-04"  # 窗口外
    assert mgr2.in_window() is False
    r = mgr2.run_now()
    assert r["processed"] is True
    assert mgr2._process_one()["skip"] == "window"  # 后台线程仍受窗口限制


def test_run_now_busy_returns_immediately_and_respects_ban_and_daily_max(store):
    clock = Clock()
    _, _, mgr = make(store, clock=clock)
    reg(store, "book0001", "book0002")
    with mgr._process_lock:
        t = time.monotonic()
        r = mgr.run_now()
    assert r["processed"] is False and r["reason"] == "busy" and time.monotonic() - t < 1
    mgr.daily_max = 1
    assert mgr.run_now()["processed"] is True
    clock.t += 600
    assert mgr.run_now()["reason"] == "daily_max"
    mgr.daily_max = 500
    mgr.note_eh_error(EhBannedError(60, banned_until=clock.t + 60))
    assert mgr.run_now()["reason"] == "paused"


# ---------------------------------------------------------------- R3
def test_nonmanual_pause_never_shortens_and_resume_clears_only_manual(store):
    clock = Clock()
    _, _, mgr = make(store, clock=clock)
    mgr.pause(24)
    until = mgr.status()["paused_until"]
    mgr.note_eh_error(EhRateLimitError(503))  # 1 小时 < 24 小时：不缩短
    assert mgr.status()["paused_until"] == until and mgr.status()["pause_reason"] == "manual"
    assert mgr.resume()["paused_until"] is None  # 手动暂停可清除
    mgr.note_eh_error(EhRateLimitError(503))
    assert mgr.status()["pause_reason"] == "http_503"
    assert mgr.resume()["paused_until"] is not None  # 自动暂停不被 resume 清掉
    # 封禁暂停：手动暂停 1 小时不会缩短它，resume 也清不掉
    mgr.note_eh_error(EhBannedError(7200, banned_until=clock.t + 7200))
    ban_end = mgr.status()["paused_until"]
    assert ban_end == clock.t + 7200 + 3600
    mgr.pause(1)
    assert mgr.status()["paused_until"] == ban_end and mgr.status()["pause_reason"] == "banned"
    assert mgr.resume()["paused_until"] == ban_end


# ---------------------------------------------------------------- R9
def test_daily_counter_keyed_by_window_start_date(store):
    clock = Clock()
    _, _, mgr = make(store, clock=clock)
    mgr.window, mgr.utc_offset = "23-07", 8
    clock.t = datetime(2026, 10, 2, 15, 30, tzinfo=timezone.utc).timestamp()  # 本地 10-02 23:30
    mgr._add_done()
    clock.t = datetime(2026, 10, 2, 16, 30, tzinfo=timezone.utc).timestamp()  # 本地 10-03 00:30，仍属 10-02
    assert mgr._day_key() == "2026-10-02" and mgr._today_done() == 1
    mgr._add_done()
    assert mgr._today_done() == 2
    clock.t = datetime(2026, 10, 2, 23, 30, tzinfo=timezone.utc).timestamp()  # 本地 10-03 07:30：窗口外，日历日
    assert mgr._day_key() == "2026-10-03" and mgr._today_done() == 0
    mgr.window = "all"
    clock.t = datetime(2026, 10, 2, 16, 30, tzinfo=timezone.utc).timestamp()
    assert mgr._day_key() == "2026-10-03"


def test_window_formats_and_cross_midnight(store):
    clock = Clock()
    _, _, mgr = make(store, clock=clock)
    mgr.utc_offset = 8
    mgr.window = "23:30-07:00"
    clock.t = datetime(2026, 10, 2, 15, 29, tzinfo=timezone.utc).timestamp()
    assert mgr.in_window() is False
    clock.t += 60
    assert mgr.in_window() is True
    mgr.window = "01-09"
    clock.t = datetime(2026, 10, 2, 17, 0, tzinfo=timezone.utc).timestamp()  # 本地 01:00
    assert mgr.in_window() is True


# ---------------------------------------------------------------- R12
def test_interval_decay_halves_toward_base_after_7_days_without_ban(store):
    clock = Clock()
    _, _, mgr = make(store, clock=clock)
    store.set_meta("idle_match_interval", 240)
    store.set_meta("idle_match_last_ban_at", clock.t - 8 * 86400)
    assert mgr.interval == 120  # 减半一次
    assert mgr.interval == 120  # 不会在同一时刻连续衰减
    clock.t += 7 * 86400
    assert mgr.interval == 60  # 再 7 天 → 触底为环境变量值
    clock.t += 30 * 86400
    assert mgr.interval == 60  # 不低于环境变量
    st = mgr.status()
    assert st["interval_base"] == 60 and st["interval"] == 60


# ---------------------------------------------------------------- R11
def test_loop_survives_exceptions_and_sleeps_60(store, monkeypatch):
    _, _, mgr = make(store)
    waits = []

    def boom(**kw):
        raise RuntimeError("db exploded")

    monkeypatch.setattr(mgr, "_process_one", boom)
    monkeypatch.setattr(mgr, "_wait", lambda s: (waits.append(s), mgr._stop.set()))
    mgr._loop()  # 不抛出
    assert waits == [60]


# ---------------------------------------------------------------- R13: 闲时请求占全局槽
def test_idle_matcher_eh_requests_take_the_global_slot(store, monkeypatch):
    slots = []

    @contextlib.contextmanager
    def slot():
        slots.append(1)
        yield

    monkeypatch.setattr("app.ehentai.request_slot", slot)
    calls = []

    class Resp:
        status_code = 200

        def __init__(self, text="", data=None):
            self.text, self._data = text, data

        def json(self):
            return self._data

    class Http:
        def get(self, url):
            calls.append(("get", url))
            return Resp('<a href="https://e-hentai.org/g/1/0000000001/">x</a>')

        def post(self, url, json=None):
            calls.append(("post", url))
            return Resp("{}", {"gmetadata": [meta(1, "[Artist] Title", tags=["artist:artist"])]})

    client = object.__new__(EhentaiClient)
    client._client = Http()
    svc = ScraperService(store, client)
    mgr = IdleMatchManager(store, svc, clock=Clock(), jitter=lambda: 0)
    mgr.window, mgr.enabled = "all", True
    store.register_books([{"id": BOOK, "name": "[Artist] Title", "pages": 20}])
    out = mgr.run_now()
    assert out["processed"] is True and store.get_binding(BOOK)["gid"] == 1
    assert len(calls) == 2 and len(slots) == len(calls)  # 每个 E 站 HTTP 请求都占了一次槽


# ---------------------------------------------------------------- R13: cover_other_language
def test_cover_other_language_hides_language_tags_in_bind_get_and_refresh(store):
    metas = {1: meta(1, "[Artist] Title Special Extended Collection", tags=["artist:artist", "language:japanese", "other:full color"])}
    client = FakeClient({"Artist Title Special": [1], "Title Special": [1]}, metas)
    svc = ScraperService(store, client)

    class Stub:
        def enabled(self): return True
        def compare(self, book_id, candidates, **kw):
            return candidates[0], {"distance": 3}, "cover_other_language"

    svc.set_cover_matcher(Stub())
    bound = svc.auto_match(BOOK, ["[Artist] Title Special"])
    assert bound["matched"] and bound["bind_method"] == "cover_other_language"
    for out in (bound, svc.get_book(BOOK), svc.refresh(BOOK)):
        raws = [t["raw"] for t in out["tags"]]
        assert "artist:artist" in raws and "other:full color" in raws
        assert not any(r.startswith("language:") for r in raws)
        assert out["bind_method"] == "cover_other_language"


# ---------------------------------------------------------------- R5 (E-Hentai + DLsite)
def test_cover_compares_only_top_review_candidates_ehentai(store, monkeypatch):
    monkeypatch.setattr("app.service.REVIEW_CANDIDATES", 2)
    monkeypatch.setattr("app.service.rank", lambda book, ms: [(m, 0.7 - i * 0.01, {}) for i, m in enumerate(ms)])
    metas = {g: meta(g, f"T{g}") for g in (1, 2, 3, 4)}
    client = FakeClient({q: [1, 2, 3, 4] for q in ("Artist Title", "Title", "Artist")}, metas)
    svc = ScraperService(store, client)
    seen = []

    class Stub:
        def enabled(self): return True
        def compare(self, book_id, candidates, **kw):
            seen.append([c["gid"] for c in candidates])
            return None, {"reason": "over_threshold"}, None

    svc.set_cover_matcher(Stub())
    out = svc.auto_match(BOOK, ["[Artist] Title"])
    assert out["reason"] == "needs_review" and seen == [[1, 2]] and len(out["candidates"]) == 2


def test_cover_compares_only_top_review_candidates_dlsite(store, monkeypatch):
    from app import dlsite_service
    monkeypatch.setattr(dlsite_service, "REVIEW_CANDIDATES", 2)
    monkeypatch.setattr(dlsite_service, "score_work", lambda titles, names, w: (0.5 + int(w["workno"][-1]) / 50, {}))
    works = [{"workno": f"RJ0000000{i}", "title": f"w{i}", "cover": f"https://img.dlsite.jp/{i}"} for i in (7, 8, 9, 6)]

    class Dl:
        def search(self, q, floor): return works

    seen = []

    class Stub:
        def enabled(self): return True
        def compare(self, book_id, candidates, **kw):
            seen.append([c["workno"] for c in candidates])
            return None, {"reason": "over_threshold"}, None

    svc = dlsite_service.DlsiteService(store, Dl(), Stub())
    out = svc.match(BOOK, ["[Artist] Some Title"])
    assert out["reason"] == "needs_review" and seen == [["RJ00000009", "RJ00000008"]]


# ---------------------------------------------------------------- R7: 封面补查通道
def _png(color):
    img = Image.new("RGB", (64, 96), "white")
    ImageDraw.Draw(img).rectangle((8, 8, 55, 50), fill=color)
    out = io.BytesIO(); img.save(out, format="PNG"); return out.getvalue()


class KomgaHttp:
    def __init__(self, content, status=200):
        self.content, self.status, self.calls = content, status, 0

    def get(self, url, **kw):
        self.calls += 1
        return type("R", (), {"status_code": self.status, "content": self.content})()


class ThumbProxy:
    def __init__(self, data):
        self.data, self.urls = data, []

    def get(self, url):
        self.urls.append(url)
        return self.data, "image/png"


def _legacy_attempt(store, book_id, gid=1):
    """封面功能上线前产生的 needs_review 记录：候选摘要没有 tags，也没有任何封面裁决。"""
    store.register_books([{"id": book_id, "name": "[A] Title", "pages": 10}])
    store.set_attempt(book_id, {
        "matched": False, "reason": "needs_review", "score": 0.7, "titles": ["[A] Title"],
        "candidates": [{"gid": gid, "token": f"{gid:010x}", "url": "u", "title": "[A] Title", "title_jpn": "", "category": "Doujinshi",
                        "language": "japanese", "pages": 10, "posted": "2026-01-01", "rating": 4.0, "thumb": f"https://ehgt.org/t{gid}",
                        "score": 0.7, "evidence": {}}],
    })


def test_cover_retry_pass_binds_legacy_needs_review_without_eh_requests(store, monkeypatch):
    monkeypatch.setenv("KOMGA_API_KEY", os.urandom(8).hex())
    clock = Clock()
    eh = EhFake({}, {})
    svc = ScraperService(store, eh)
    local = _png("red")
    http, proxy = KomgaHttp(local), ThumbProxy(local)
    svc.set_cover_matcher(CoverMatcher(store, proxy, http_client=http))
    mgr = IdleMatchManager(store, svc, clock=clock, jitter=lambda: 0)
    mgr.window, mgr.enabled, mgr.base_interval = "all", True, 60.0
    _legacy_attempt(store, BOOK)
    out = mgr._process_one()
    assert out == {"book_id": BOOK, "cover_retry": True, "matched": True}
    b = store.get_binding(BOOK)
    assert b["method"] == "cover" and b["gid"] == 1 and b["evidence"]["cover"] == 0
    assert eh.calls == [] and http.calls == 1 and proxy.urls == ["https://ehgt.org/t1"]
    assert mgr.status()["today_done"] == 1
    assert mgr._process_one()["skip"] == "interval"  # 同样受间隔约束
    assert store.get_cached(1) is not None  # 占位缓存（已过期），打开详情页时会重新取完整数据


def test_cover_retry_transient_failure_retried_after_short_ttl_only(store, monkeypatch):
    monkeypatch.setenv("KOMGA_API_KEY", os.urandom(8).hex())
    clock = Clock()
    svc = ScraperService(store, EhFake({}, {}))
    http = KomgaHttp(b"", 503)
    svc.set_cover_matcher(CoverMatcher(store, ThumbProxy(_png("red")), http_client=http))
    mgr = IdleMatchManager(store, svc, clock=clock, jitter=lambda: 0)
    mgr.window, mgr.enabled, mgr.base_interval = "all", True, 60.0
    _legacy_attempt(store, BOOK)
    assert mgr._process_one()["cover_retry"] is True and store.get_binding(BOOK) is None
    clock.t += 600
    assert mgr._process_one()["skip"] == "none"  # 短 TTL 内不重复取 Komga
    assert http.calls == 1
    store._conn.execute("UPDATE cover_attempts SET updated_at = updated_at - 7200"); store._conn.commit()
    http.status, http.content = 200, _png("red")
    clock.t += 600
    assert mgr._process_one()["matched"] is True and store.get_binding(BOOK)["method"] == "cover"


def test_regular_and_cover_retry_interleave_one_to_one(store, monkeypatch):
    monkeypatch.setenv("KOMGA_API_KEY", os.urandom(8).hex())
    clock = Clock()
    eh = EhFake({}, {})
    svc = ScraperService(store, eh)
    svc.set_cover_matcher(CoverMatcher(store, ThumbProxy(_png("red")), http_client=KomgaHttp(_png("red"))))
    mgr = IdleMatchManager(store, svc, clock=clock, jitter=lambda: 0)
    mgr.window, mgr.enabled, mgr.base_interval = "all", True, 60.0
    _legacy_attempt(store, "book0100")
    reg(store, "book0201", "book0202")
    kinds = []
    for _ in range(3):
        kinds.append(bool(mgr._process_one().get("cover_retry")))
        clock.t += 60
    assert kinds == [False, True, False]


# ---------------------------------------------------------------- R10: 封禁页解析
class _R:
    def __init__(self, text, status=200, data=None):
        self.text, self.status_code, self._data = text, status, data

    def json(self):
        if self._data is None:
            raise ValueError("not json")
        return self._data


def _client_with(resp):
    client = object.__new__(EhentaiClient)
    client._client = type("H", (), {"get": lambda s, url: resp, "post": lambda s, url, json=None: resp})()
    return client


@pytest.mark.parametrize("text,seconds", [
    ("You are temporarily banned. The ban expires in 1 hours and 25 minutes.", 5100),
    ("Your IP address has been temporarily banned. The ban expires in 2 days and 3 hours", 2 * 86400 + 3 * 3600),
    ("temporarily banned. The ban expires in 12 minutes and 30 seconds.", 750),
    ("temporarily banned. The ban expires in 1 day, 1 hour, 1 minute and 1 second", 86400 + 3600 + 60 + 1),
    ("temporarily banned for excessive pageloads", 7200),
])
def test_ban_durations_and_absolute_banned_until(monkeypatch, text, seconds):
    with pytest.raises(EhBannedError) as e:
        _client_with(_R(text))._get_html("https://e-hentai.org/")
    assert e.value.remaining_seconds == seconds and abs(e.value.banned_until - (time.time() + seconds)) < 5


def test_gdata_ban_text_raises_banned(monkeypatch):
    client = _client_with(_R("Your IP address has been temporarily banned. The ban expires in 5 minutes", 200))
    with pytest.raises(EhBannedError) as e:
        client.gdata([(1, "0000000001")])
    assert e.value.remaining_seconds == 300


def test_ban_phrase_inside_a_normal_long_page_is_not_a_ban():
    page = '<html><div id="cdiv"><div class="c6">he was temporarily banned for excessive pageloads</div></div>' + "x" * 3000 + "</html>"
    assert _client_with(_R(page))._get_html("https://e-hentai.org/g/1/0000000001/") == page
    # 同样长度但没有任何正常页面标记 → 仍视为封禁页
    with pytest.raises(EhBannedError):
        _client_with(_R("temporarily banned " + "x" * 3000))._get_html("https://e-hentai.org/")


def test_idle_skips_non_doujin_names(tmp_path):
    """商业漫画分话（书名没有作者 / 社团方括号）不进后台配对队列，也不计入 pending。"""
    from app.store import Store
    from app.titleparse import parse_title
    store = Store(str(tmp_path / "skip.sqlite"))
    store.register_books([
        {"id": "MM0001", "name": "第18章：暴力袭击", "pages": 20},
        {"id": "DJ0001", "name": "[サークル (作者)] なつやすみ [中国翻訳]", "pages": 24},
    ])
    picked = [b["book_id"] for b in store.idle_candidates(10000) if parse_title(b["name"]).names]
    assert picked == ["DJ0001"]


def test_cover_retry_uses_local_language_from_titles():
    """补做封面比对时，本地书语言来自存档书名（汉化本 vs 英文画廊 → 语言冲突）。"""
    from app.matcher import BookInfo
    info = BookInfo(titles=["(C95) [TIES (タケイオーキ)] とってもおませなあかつきちゃん。 (艦隊これくしょん -艦これ-)[吸住没碎个人汉化]"])
    assert info.language == "chinese"
