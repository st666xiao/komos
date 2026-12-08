"""2026-11-28：PoolTimeout 自愈 + 馆藏榜评分刷新。"""
import httpx
import pytest
from fastapi.testclient import TestClient

from app import main
from app.ehentai import EhBannedError
from app.httpheal import SelfHealingClient
from app.rating_refresh import RatingRefresher
from app.store import Store


# ---- SelfHealingClient ----
class FakeClient:
    def __init__(self, fail_times, log):
        self.fail_times, self.log, self.closed = fail_times, log, False

    def request(self, method, url, **kw):
        self.log.append((id(self), method, url))
        if self.fail_times > 0:
            self.fail_times -= 1
            raise httpx.PoolTimeout("")
        return "ok"

    def close(self):
        self.closed = True


def test_pool_timeout_rebuilds_client_and_retries_once():
    log, made = [], []

    def factory():
        c = FakeClient(1 if not made else 0, log)  # 第一个客户端是“坏池”
        made.append(c)
        return c

    h = SelfHealingClient(factory, name="t")
    assert h.get("u") == "ok"
    assert len(made) == 2 and made[0].closed and not made[1].closed
    assert h.resets == 1 and h.stats()["resets"] == 1
    assert h.post("u2") == "ok" and len(made) == 2  # 之后不再重建


def test_second_pool_timeout_propagates():
    h = SelfHealingClient(lambda: FakeClient(5, []), name="t")
    with pytest.raises(httpx.PoolTimeout):
        h.get("u")
    assert h.resets == 1


def test_other_errors_do_not_rebuild():
    class Boom(FakeClient):
        def request(self, *a, **k):
            raise httpx.ConnectError("x")

    h = SelfHealingClient(lambda: Boom(0, []), name="t")
    with pytest.raises(httpx.ConnectError):
        h.get("u")
    assert h.resets == 0


def test_stream_heals_too():
    import contextlib

    made = []

    class S:
        def __init__(self, bad):
            self.bad = bad

        @contextlib.contextmanager
        def stream(self, method, url, **kw):
            if self.bad:
                raise httpx.PoolTimeout("")
            yield "resp"

        def close(self):
            pass

    def factory():
        made.append(1)
        return S(len(made) == 1)

    h = SelfHealingClient(factory)
    with h.stream("GET", "u") as r:
        assert r == "resp"
    assert h.resets == 1


# ---- RatingRefresher ----
class FakeEh:
    def __init__(self, ratings, broken=()):
        self.ratings, self.broken, self.calls = ratings, set(broken), []

    def gdata(self, gidlist):
        self.calls.append(list(gidlist))
        out = []
        for gid, tok in gidlist:
            if gid in self.broken:
                out.append({"gid": gid, "error": "Key missing, or incorrect key provided."})
            else:
                out.append({"gid": gid, "token": tok, "title": f"g{gid}", "rating": str(self.ratings[gid]), "filecount": "10", "posted": "1700000000", "tags": []})
        return out


class FakeService:
    def __init__(self, client, banned=False):
        self.client, self.banned, self.notified = client, banned, []

    def _ensure_eh_available(self):
        if self.banned:
            raise EhBannedError(100, banned_until=9e9)

    def _notify_eh_error(self, e):
        self.notified.append(e)


def _store(tmp_path, n=30):
    s = Store(str(tmp_path / "r.sqlite"))
    for i in range(1, n + 1):
        s.set_binding(f"b{i}", i, f"t{i}")
    return s


def test_refresh_fills_missing_first_then_respects_age(tmp_path):
    s = _store(tmp_path)
    s.set_cached(30, {"rating": 1.0}, 1_000_000)  # 很旧，但比“从没拉过”的排在后面
    now = [2_000_000]
    eh = FakeEh({i: 4.0 + i / 100 for i in range(1, 31)})
    r = RatingRefresher(s, FakeService(eh), clock=lambda: now[0], age=3600)
    assert r.run_batch() == 25
    assert all(g != 30 for g, _ in eh.calls[0])  # 从没拉过的 1..29 先
    assert r.run_batch() == 5
    assert r.run_batch() is None
    assert s.get_cached(30)[0]["rating"] == pytest.approx(4.30)
    assert s.ratings_payload()["b7"]["eh"] == pytest.approx(4.07)
    # 不到 age 不再拉；过了 age 又会拉
    now[0] += 1800
    assert r.run_batch() is None
    now[0] += 3600
    assert r.run_batch() == 25


def test_broken_gallery_is_not_retried_every_batch(tmp_path):
    s = _store(tmp_path, n=3)
    eh = FakeEh({1: 4.0, 3: 3.0}, broken={2})
    r = RatingRefresher(s, FakeService(eh), clock=lambda: 5_000_000, age=3600)
    assert r.run_batch() == 2
    assert r.run_batch() is None  # gid 2 记为检查过，不会卡住
    assert s.get_cached(2) is None


def test_manual_refresh_forces_everything_due(tmp_path):
    s = _store(tmp_path, n=3)
    now = [5_000_000]
    eh = FakeEh({1: 4.0, 2: 3.0, 3: 2.0})
    r = RatingRefresher(s, FakeService(eh), clock=lambda: now[0], age=86400)
    r.sweep()
    assert r.run_batch() is None
    now[0] += 60
    r.request_refresh()
    assert r.run_batch() == 3
    assert r.run_batch() is None and r.status()["forced"] is False


def test_ban_stops_without_requests(tmp_path):
    s = _store(tmp_path, n=2)
    eh = FakeEh({1: 4.0, 2: 3.0})
    r = RatingRefresher(s, FakeService(eh, banned=True), clock=lambda: 5_000_000, age=3600)
    with pytest.raises(EhBannedError):
        r.sweep()
    assert eh.calls == [] and r.running is False


def test_snapshots_and_movers(tmp_path):
    s = _store(tmp_path, n=3)
    day = 86400
    t0 = 1_800_000_000
    s.set_cached(1, {"rating": 4.0}, t0)
    s.add_rating_snapshot(1, 4.0, t0)
    s.set_cached(2, {"rating": 0}, t0)
    s.add_rating_snapshot(2, 0, t0)      # 刚上传还没人评分
    s.set_cached(3, {"rating": 3.0}, t0)
    s.add_rating_snapshot(3, 3.0, t0)
    s.add_rating_snapshot(1, 4.0, t0 + 3600)  # 同一天覆盖，不新增行
    s.set_cached(1, {"rating": 4.6}, t0 + 3 * day)
    s.add_rating_snapshot(1, 4.6, t0 + 3 * day)
    s.set_cached(2, {"rating": 4.8}, t0 + 3 * day)
    movers = s.rating_movers(7, 10, now=t0 + 3 * day)
    assert [m["book_id"] for m in movers] == ["b2", "b1"]  # 新晋高分在前，然后按升幅
    assert movers[0]["new"] is True and movers[1]["delta"] == pytest.approx(0.6)
    assert s.rating_refresh_counts(0)["history_days"] == 2


def test_refresh_api(tmp_path, monkeypatch):
    old_store, old_ref = main.store, main.rating_refresher
    s = _store(tmp_path, n=2)
    main.store = s
    ref = RatingRefresher(s, FakeService(FakeEh({1: 4.0, 2: 3.0})), age=3600)
    monkeypatch.setattr(ref, "start", lambda: ref)
    main.rating_refresher = ref
    try:
        c = TestClient(main.app)
        st = c.get("/api/ratings/refresh/status").json()
        assert st["galleries"] == 2 and st["never_fetched"] == 2
        assert c.post("/api/ratings/refresh").json()["forced"] is True
        mv = c.get("/api/ratings/movers").json()
        assert mv["items"] == [] and mv["dir"] == "all" and mv["history_days"] == 0
        assert c.get("/api/ratings/movers?dir=sideways").status_code == 400
    finally:
        main.store, main.rating_refresher = old_store, old_ref


def test_movers_directions(tmp_path):
    s = _store(tmp_path, n=4)
    t0, day = 1_800_000_000, 86400
    for gid, old, cur in ((1, 4.0, 4.6), (2, 0, 4.8), (3, 3.0, 2.5), (4, 3.0, 3.2)):
        s.add_rating_snapshot(gid, old, t0)
        s.set_cached(gid, {"rating": cur}, t0 + 2 * day)
    now = t0 + 2 * day
    assert [m["book_id"] for m in s.rating_movers(7, 10, now=now, direction="up")] == ["b1", "b4"]
    assert [m["book_id"] for m in s.rating_movers(7, 10, now=now, direction="down")] == ["b3"]
    assert [m["book_id"] for m in s.rating_movers(7, 10, now=now, direction="new")] == ["b2"]
    assert s.rating_history_first_day() is not None


def test_sweep_records_change_counts_persistently(tmp_path):
    s = _store(tmp_path, n=3)
    s.set_cached(1, {"rating": 4.0}, 1)
    s.set_cached(2, {"rating": 0}, 1)
    s.set_cached(3, {"rating": 3.0}, 1)
    eh = FakeEh({1: 4.2, 2: 4.7, 3: 3.0})
    r = RatingRefresher(s, FakeService(eh), clock=lambda: 9_000_000, age=3600)
    assert r.sweep() == 3
    last = RatingRefresher(s, FakeService(eh), clock=lambda: 9_000_100, age=3600).status()["last"]  # 新实例 = 重启后
    assert last == {"at": 9_000_000, "refreshed": 3, "changed": 2, "new_high": 1}
    assert r.status()["newest_fetch_at"] == 9_000_000
    r.sweep()  # 没有到期的：空转不覆盖上一轮
    assert r.status()["last"]["changed"] == 2


def test_manual_refresh_clears_stale_error(tmp_path):
    s = _store(tmp_path, n=1)
    r = RatingRefresher(s, FakeService(FakeEh({1: 4.0}), banned=True), clock=lambda: 5_000_000, age=3600)
    with pytest.raises(EhBannedError):
        r.sweep()
    assert r.status()["last_error"]
    st = r.request_refresh()
    assert st["last_error"] is None and st["forced"] is True


class FlakyEh(FakeEh):
    def __init__(self, ratings, errors):
        super().__init__(ratings)
        self.errors = list(errors)

    def gdata(self, gidlist):
        if self.errors:
            self.calls.append(list(gidlist))
            raise self.errors.pop(0)
        return super().gdata(gidlist)


def test_network_error_retries_batch(tmp_path, monkeypatch):
    from app.ehentai import EhentaiError
    monkeypatch.setattr("app.rating_refresh.RETRY_PAUSE", 0)
    eh = FlakyEh({1: 4.0}, [EhentaiError("ssl"), EhentaiError("ssl")])
    r = RatingRefresher(_store(tmp_path, n=1), FakeService(eh), clock=lambda: 5_000_000, age=3600)
    assert r.run_batch() == 1 and len(eh.calls) == 3


def test_network_error_gives_up_after_limit(tmp_path, monkeypatch):
    from app.ehentai import EhentaiError
    monkeypatch.setattr("app.rating_refresh.RETRY_PAUSE", 0)
    eh = FlakyEh({1: 4.0}, [EhentaiError("ssl")] * 9)
    r = RatingRefresher(_store(tmp_path, n=1), FakeService(eh), clock=lambda: 5_000_000, age=3600)
    with pytest.raises(EhentaiError):
        r.run_batch()
    assert len(eh.calls) == 4


def test_ban_during_batch_is_never_retried(tmp_path):
    eh = FlakyEh({1: 4.0}, [EhBannedError(100, banned_until=9e9)])
    svc = FakeService(eh)
    r = RatingRefresher(_store(tmp_path, n=1), svc, clock=lambda: 5_000_000, age=3600)
    with pytest.raises(EhBannedError):
        r.run_batch()
    assert len(eh.calls) == 1 and len(svc.notified) == 1
