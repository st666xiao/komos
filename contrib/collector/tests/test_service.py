import pytest

from app.ehentai import EhentaiError
from app.service import ScraperService, build_queries
from app.matcher import BookInfo
from app.store import Store


def meta(gid, title, title_jpn="", pages=20, tags=()):
    return {"gid": gid, "token": f"{gid:010x}", "title": title, "title_jpn": title_jpn,
            "filecount": str(pages), "tags": list(tags), "rating": "4.5", "posted": "1700000000",
            "category": "Doujinshi", "uploader": "u", "filesize": 1, "thumb": "t", "expunged": False}


class FakeClient:
    def __init__(self, results: dict, metas: dict, fail=False):
        self.results, self.metas, self.fail = results, metas, fail
        self.calls = []

    def search(self, query, page=0):
        self.calls.append(("search", query))
        if self.fail:
            raise EhentaiError("down")
        return [(g, self.metas[g]["token"]) for g in self.results.get(query, [])]

    def gdata(self, refs):
        self.calls.append(("gdata", len(refs)))
        return [self.metas[g] for g, _ in refs]

    def gdata_one(self, gid, token):
        if self.fail:
            raise EhentaiError("down")
        return self.metas[gid]

    def gallery_page(self, gid, token):
        if self.fail:
            raise EhentaiError("down")
        return {"stats": {"favorited_count": 1, "rating_count": 2, "rating_avg": 4.0}, "comments": []}


@pytest.fixture
def store(tmp_path):
    return Store(str(tmp_path / "db.sqlite"))


def test_queries_strip_search_syntax():
    q = build_queries(BookInfo(['[Artist] Title: "Sub" -Part [Chinese]']))
    assert q[0] == "Artist Title Sub Part"
    assert all(":" not in x and '"' not in x for x in q)


def test_auto_bind_stops_early(store):
    metas = {1: meta(1, "[Artist] Title", tags=["artist:artist"]), 2: meta(2, "Other")}
    client = FakeClient({"Artist Title": [2, 1]}, metas)
    out = ScraperService(store, client).auto_match("b1", ["[Artist] Title"])
    assert out["matched"] and out["gid"] == 1 and out["bind_method"] == "auto"
    assert [c for c in client.calls if c[0] == "search"] == [("search", "Artist Title")]
    assert store.get_binding("b1")["evidence"]["score"] == out["score"]


def test_mid_score_returns_candidates_without_binding(store):
    metas = {1: meta(1, "[Artist] Title Special Extended Collection", tags=["artist:artist"])}
    client = FakeClient({"Artist Title Special": [1], "Title Special": [1]}, metas)
    svc = ScraperService(store, client)
    out = svc.auto_match("b1", ["[Artist] Title Special"])
    assert not out["matched"]
    assert out["reason"] == "needs_review"
    assert out["candidates"][0]["gid"] == 1
    assert store.get_binding("b1") is None
    # 面板再次打开时能看到上次的候选
    assert svc.get_book("b1")["candidates"][0]["gid"] == 1


def test_network_failure_not_recorded_as_unmatched(store):
    svc = ScraperService(store, FakeClient({}, {}, fail=True))
    out = svc.auto_match("b1", ["[A] T"])
    assert out["errors"] and not out["matched"]
    assert store.get_attempt("b1") is None


def test_stale_cache_fallback(store):
    metas = {1: meta(1, "[A] T")}
    svc = ScraperService(store, FakeClient({}, metas))
    svc.bind("b1", "https://e-hentai.org/g/1/0000000001/")
    svc.client = FakeClient({}, metas, fail=True)
    svc.store = store
    out = svc.refresh("b1")
    assert out["matched"] and out["stale"] and out["error"] == "down"


def test_comments_cached_and_stats_merged(store):
    metas = {1: meta(1, "[A] T")}
    svc = ScraperService(store, FakeClient({}, metas))
    svc.bind("b1", "1/0000000001")
    assert svc.get_comments("b1")["stats"]["rating_count"] == 2
    assert svc.get_book("b1")["stats"]["rating_count"] == 2
