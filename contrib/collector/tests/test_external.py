"""ext_attempts / 未匹配列表 / 计数 / 图片转发（全部 mock，不联网）。"""
import os
import time

import httpx
import pytest


from fastapi.testclient import TestClient  # noqa: E402

from app import imgproxy as ip  # noqa: E402
from app.bangumi import BangumiError  # noqa: E402
from app.bangumi_service import BangumiService  # noqa: E402
from app.dlsite import DlsiteError, parse_search  # noqa: E402
from app.dlsite_service import DlsiteService  # noqa: E402
from app.service import ScraperService  # noqa: E402
from app.store import Store  # noqa: E402
from tests.test_bangumi import FakeBgm, subj  # noqa: E402
from tests.test_dlsite import BOOK, FIX, FakeDl, work  # noqa: E402
from tests.test_service import FakeClient, meta  # noqa: E402


@pytest.fixture
def store(tmp_path):
    return Store(str(tmp_path / "db.sqlite"))


def test_migration_idempotent_on_existing_db(tmp_path):
    path = str(tmp_path / "old.sqlite")
    Store(path).set_ext_attempt("b1", "dlsite", {"reason": "needs_review"})
    s = Store(path)  # 第二次打开同一个库不报错、数据保留
    assert s.get_ext_attempt("b1", "dlsite")["reason"] == "needs_review"


# ---- DLsite ----
def test_dlsite_unattempted_then_attempted_then_bound(store):
    svc = DlsiteService(store, FakeDl({}))
    assert svc.get("b1") == {"matched": False, "attempted": False}
    out = svc.match("b1", [BOOK])
    assert not out["matched"] and out["reason"] == "no_results"
    got = svc.get("b1")
    assert got["matched"] is False and got["attempted"] is True and isinstance(got["attempted_at"], int)
    assert set(got) >= {"reason", "score", "candidates"}
    # 手动绑定后记录被清掉，GET 返回已绑定数据
    svc.bind("b1", "RJ01701359")
    assert store.get_ext_attempt("b1", "dlsite") is None
    assert svc.get("b1")["matched"] is True
    # 解绑后没有旧记录残留
    svc.unbind("b1")
    assert svc.get("b1") == {"matched": False, "attempted": False}


def test_dlsite_no_results_recorded_and_network_failure_not(store):
    svc = DlsiteService(store, FakeDl({}))
    assert svc.match("b1", ["[A] 何もない作品"])["reason"] == "no_results"
    assert store.get_ext_attempt("b1", "dlsite")["reason"] == "no_results"
    failing = DlsiteService(store, FakeDl({}, fail=True))
    assert failing.match("b2", ["[A] 何もない作品"])["errors"]
    assert store.get_ext_attempt("b2", "dlsite") is None


def test_dlsite_auto_bind_removes_attempt(store):
    svc = DlsiteService(store, FakeDl({}))
    svc.match("b1", ["[A] 何もない作品"])
    assert store.get_ext_attempt("b1", "dlsite")
    svc.match("b1", ["[RJ01701359] x"])  # 编号直接绑定
    assert store.get_ext_attempt("b1", "dlsite") is None


def test_dlsite_search_cover_parsed():
    items = {i["workno"]: i for i in parse_search((FIX / "dlsite_search.html").read_text())}
    assert items["RJ01305648"]["cover"] == "https://img.dlsite.jp/modpub/images2/work/doujin/RJ01306000/RJ01305648_img_main.jpg"
    assert "cover" in items["RJ01701359"]


# ---- Bangumi ----
def test_bangumi_attempt_lifecycle(store):
    svc = BangumiService(store, FakeBgm({"海贼王": [subj(2, "航海王 完全版总集篇")]}))
    assert svc.get("s1") == {"matched": False, "attempted": False}
    out = svc.match("s1", ["海贼王"])
    assert not out["matched"]
    got = svc.get("s1")
    assert got["attempted"] is True and got["reason"] == out["reason"] and "attempted_at" in got
    assert got["candidates"] == out["candidates"]
    svc.client = FakeBgm({"葬送のフリーレン": [subj(9, "葬送のフリーレン", "葬送的芙莉莲")]})
    assert svc.match("s1", ["葬送のフリーレン 第01巻"])["matched"]
    assert store.get_ext_attempt("s1", "bangumi") is None


def test_bangumi_network_failure_not_recorded(store):
    svc = BangumiService(store, FakeBgm({}, fail=True))
    assert svc.match("s1", ["x"])["errors"]
    assert store.get_ext_attempt("s1", "bangumi") is None


# ---- E-Hentai ----
def test_ehentai_get_attempted_fields_and_bind_clears(store):
    metas = {1: meta(1, "[Artist] Title Special Extended Collection", tags=["artist:artist"])}
    svc = ScraperService(store, FakeClient({"Artist Title Special": [1], "Title Special": [1]}, metas))
    assert svc.get_book("b1") == {"matched": False, "attempted": False}
    svc.auto_match("b1", ["[Artist] Title Special"])
    got = svc.get_book("b1")
    assert got["attempted"] is True and isinstance(got["attempted_at"], int) and got["candidates"]
    assert got["reason"] == "needs_review"
    svc.bind("b1", "1/0000000001")
    assert store.get_attempt("b1") is None
    assert store.list_attempts() == []


# ---- 未匹配列表 / 计数 ----
def seed(store):
    store.set_attempt("b-eh", {"reason": "needs_review", "score": 0.7, "candidates": [{"gid": 1}], "titles": ["t"]})
    store.set_attempt("b-eh2", {"reason": "no_results", "score": 0.0, "candidates": []})
    store.set_ext_attempt("b-dl", "dlsite", {"reason": "needs_review", "score": 0.6, "candidates": [{"workno": "RJ1"}]})
    store.set_ext_attempt("s-bgm", "bangumi", {"reason": "low_confidence", "score": 0.3, "candidates": []})
    with store._lock:  # 固定时间，验证倒序
        for tbl, key, at in (("match_attempts", "b-eh", 100), ("match_attempts", "b-eh2", 200)):
            store._conn.execute(f"UPDATE {tbl} SET at = ? WHERE book_id = ?", (at, key))
        store._conn.execute("UPDATE ext_attempts SET at = 300 WHERE target_id = 'b-dl'")
        store._conn.execute("UPDATE ext_attempts SET at = 400 WHERE target_id = 's-bgm'")
        store._conn.commit()


def test_list_unmatched_merged_sorted_and_filtered(store):
    seed(store)
    items = store.list_unmatched("all", 100)
    assert [i["target_id"] for i in items] == ["s-bgm", "b-dl", "b-eh2", "b-eh"]
    assert [i["source"] for i in items] == ["bangumi", "dlsite", "ehentai", "ehentai"]
    eh = next(i for i in items if i["target_id"] == "b-eh")
    assert eh["book_id"] == "b-eh" and eh["at"] == 100 and eh["candidates"] == [{"gid": 1}]
    assert [i["target_id"] for i in store.list_unmatched("dlsite")] == ["b-dl"]
    assert len(store.list_unmatched("all", 2)) == 2


def test_bound_targets_excluded_even_with_stale_rows(store):
    seed(store)
    # 模拟脏数据：绑定表有记录、尝试表也残留（正常流程绑定会删，这里验证查询兜底）
    with store._lock:
        store._conn.execute("INSERT INTO bindings(book_id, gid, token) VALUES ('b-eh', 1, 'x')")
        store._conn.execute("INSERT INTO ext_bindings(target_id, source, ext_id) VALUES ('b-dl', 'dlsite', 'RJ1')")
        store._conn.commit()
    ids = [i["target_id"] for i in store.list_unmatched("all")]
    assert "b-eh" not in ids and "b-dl" not in ids
    assert store.count_needs_review() == {"ehentai": 0, "dlsite": 0, "bangumi": 0, "total": 0}


def test_count_only_needs_review(store):
    seed(store)
    assert store.count_needs_review() == {"ehentai": 1, "dlsite": 1, "bangumi": 0, "total": 2}


def test_unmatched_endpoints(store):
    from app import main

    seed(store)
    old = main.store
    main.store = store
    try:
        c = TestClient(main.app)
        assert [i["book_id"] for i in c.get("/api/unmatched").json()] == ["b-eh2", "b-eh"]  # 默认 v1 行为
        allv = c.get("/api/unmatched?source=all&limit=3").json()
        assert [i["source"] for i in allv] == ["bangumi", "dlsite", "ehentai"]
        assert c.get("/api/unmatched?source=nope").status_code == 400
        assert c.get("/api/unmatched/count").json() == {"ehentai": 1, "dlsite": 1, "bangumi": 0, "total": 2}
    finally:
        main.store = old


# ---- 图片转发 ----
@pytest.mark.parametrize(
    "url",
    [
        "https://ehgt.org/a.jpg", "https://s.ehgt.org/a.jpg", "https://a.b.ehgt.org/a.jpg",
        "http://e-hentai.org/x.png", "https://exhentai.org/x", "https://img.dlsite.jp/a.jpg", "https://lain.bgm.tv/a.jpg",
    ],
)
def test_allowed_urls(url):
    assert ip.validate_url(url) == url


@pytest.mark.parametrize(
    "url",
    [
        "https://evilehgt.org/a.jpg", "https://ehgt.org.evil.com/a.jpg", "https://evil.com/ehgt.org",
        "https://ehgt.org@evil.com/a.jpg", "https://evil.com@ehgt.org/a.jpg", "ftp://ehgt.org/a", "file:///etc/passwd",
        "//ehgt.org/a.jpg", "https://www.e-hentai.org/x", "https://ehgt.org:8080/a", "https://127.0.0.1/a", "", "not a url",
    ],
)
def test_rejected_urls(url):
    with pytest.raises(ip.ImgError) as e:
        ip.validate_url(url)
    assert e.value.status == 400


def make_proxy(tmp_path, handler):
    calls = []

    def wrapped(req):
        calls.append(str(req.url))
        return handler(req)

    return ip.ImageProxy(str(tmp_path / "img"), httpx.Client(transport=httpx.MockTransport(wrapped))), calls


def img_ok(req):
    return httpx.Response(200, content=b"\x89PNGdata", headers={"content-type": "image/png; charset=binary"})


def test_img_fetch_and_disk_cache(tmp_path):
    p, calls = make_proxy(tmp_path, img_ok)
    assert p.get("https://ehgt.org/a.png") == (b"\x89PNGdata", "image/png")
    assert p.get("https://ehgt.org/a.png") == (b"\x89PNGdata", "image/png")
    assert len(calls) == 1  # 第二次走磁盘缓存
    files = os.listdir(tmp_path / "img")
    assert len(files) == 2 and any(f.endswith(".ct") for f in files)


def test_img_cache_expires_after_30_days(tmp_path):
    p, calls = make_proxy(tmp_path, img_ok)
    p.get("https://ehgt.org/a.png")
    path, _ = p._paths("https://ehgt.org/a.png")
    old = time.time() - 31 * 86400
    os.utime(path, (old, old))
    p.get("https://ehgt.org/a.png")
    assert len(calls) == 2


def test_img_rejects_non_image_and_upstream_errors(tmp_path):
    p, _ = make_proxy(tmp_path, lambda r: httpx.Response(200, content=b"<html>", headers={"content-type": "text/html"}))
    with pytest.raises(ip.ImgError) as e:
        p.get("https://ehgt.org/a")
    assert e.value.status == 502
    p, _ = make_proxy(tmp_path, lambda r: httpx.Response(200, content=b"<svg/>", headers={"content-type": "image/svg+xml"}))
    with pytest.raises(ip.ImgError) as e:
        p.get("https://ehgt.org/a.svg")
    assert e.value.status == 502
    p, _ = make_proxy(tmp_path, lambda r: httpx.Response(404))
    with pytest.raises(ip.ImgError) as e:
        p.get("https://ehgt.org/a")
    assert e.value.status == 502

    def boom(req):
        raise httpx.ConnectError("down")

    p, _ = make_proxy(tmp_path, boom)
    with pytest.raises(ip.ImgError) as e:
        p.get("https://ehgt.org/a")
    assert e.value.status == 502
    assert not os.path.isdir(tmp_path / "img") or not os.listdir(tmp_path / "img")  # 失败不落缓存


def test_img_redirects_validated_each_hop(tmp_path):
    def handler(req):
        if req.url.host == "ehgt.org":
            return httpx.Response(302, headers={"location": "https://evil.com/x.png"})
        return img_ok(req)

    p, calls = make_proxy(tmp_path, handler)
    with pytest.raises(ip.ImgError) as e:
        p.get("https://ehgt.org/a.png")
    assert e.value.status == 502 and calls == ["https://ehgt.org/a.png"]  # 没有请求 evil.com

    def ok_redirect(req):
        if req.url.host == "ehgt.org":
            return httpx.Response(301, headers={"location": "https://s.ehgt.org/b.png"})
        return img_ok(req)

    p, calls = make_proxy(tmp_path / "2", ok_redirect)
    assert p.get("https://ehgt.org/a.png")[1] == "image/png" and len(calls) == 2


def test_img_redirect_loop_capped(tmp_path):
    p, calls = make_proxy(tmp_path, lambda r: httpx.Response(302, headers={"location": "https://ehgt.org/again"}))
    with pytest.raises(ip.ImgError):
        p.get("https://ehgt.org/a")
    assert len(calls) == ip.MAX_REDIRECTS + 1


def test_img_concurrency_capped_at_4(tmp_path):
    import threading

    lock, state = threading.Lock(), {"now": 0, "max": 0}
    barrier = threading.Barrier(4)

    def slow(req):
        with lock:
            state["now"] += 1
            state["max"] = max(state["max"], state["now"])
        barrier.wait(timeout=1)
        with lock:
            state["now"] -= 1
        return img_ok(req)

    p, _ = make_proxy(tmp_path, slow)
    # E 站图片必须串行占用全局限流槽；这里专门验证非 E 站图片代理仍保持并发上限。
    ts = [threading.Thread(target=p.get, args=(f"https://img.dlsite.jp/{i}.png",)) for i in range(12)]
    [t.start() for t in ts]
    [t.join() for t in ts]
    assert 1 < state["max"] <= 4


def test_img_endpoint(tmp_path):
    from app import main

    old = main.imgproxy
    main.imgproxy, _ = make_proxy(tmp_path, img_ok)
    try:
        c = TestClient(main.app)
        r = c.get("/api/img", params={"url": "https://ehgt.org/a.png"})
        assert r.status_code == 200 and r.content == b"\x89PNGdata"
        assert r.headers["content-type"] == "image/png"
        assert r.headers["cache-control"] == "public, max-age=2592000"
        assert c.get("/api/img", params={"url": "https://evilehgt.org/a.png"}).status_code == 400
        assert c.get("/api/img").status_code == 422
        main.imgproxy, _ = make_proxy(tmp_path / "x", lambda r: httpx.Response(500))
        assert c.get("/api/img", params={"url": "https://ehgt.org/z.png"}).status_code == 502
    finally:
        main.imgproxy = old
