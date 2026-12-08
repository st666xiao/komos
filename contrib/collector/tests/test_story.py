"""Offline story endpoints, real shared MinorGuard and real temporary SQLite."""
import copy
import time
from types import SimpleNamespace
from unittest.mock import Mock

import pytest
from fastapi.testclient import TestClient

from app import main, story
from app.motion import MotionError, MotionService, MotionStore
from app.store import Store


class Reader:
    def __init__(self):
        self.books, self.all_series = {}, {}
        self.fail = None
        self.page_body = b"jpeg-fixture"
        self.calls = []

    def libraries(self):
        if self.fail == "libraries":
            raise MotionError(502, "libraries unavailable")
        return {"L": " New同人志 ", "O": "Other", "M": "MM"}

    def book(self, bid):
        if self.fail == "book":
            raise MotionError(502, "book unavailable")
        if bid not in self.books:
            raise MotionError(404, "not found")
        return copy.deepcopy(self.books[bid])

    def series(self, sid):
        if self.fail == "series":
            raise MotionError(502, "series unavailable")
        return copy.deepcopy(self.all_series[sid])

    def library_series(self, lid):
        return [copy.deepcopy(s) for s in self.all_series.values() if s["libraryId"] == lid]

    def _json(self, path, params=None):
        self.calls.append((path, params))
        sid = path.split("/")[-2]
        return {"content": [copy.deepcopy(b) for b in self.books.values() if b["seriesId"] == sid], "last": True}

    def _get(self, path, params=None):
        self.calls.append((path, params))
        if self.fail == "page":
            raise MotionError(502, "page unavailable")
        return SimpleNamespace(status_code=200, content=self.page_body)


@pytest.fixture
def env(tmp_path, monkeypatch):
    monkeypatch.delenv("STORY_LIBRARIES", raising=False)
    store = Store(str(tmp_path / "cache.sqlite"))
    reader = Reader()
    motion = MotionService(MotionStore(str(tmp_path / "motion")), reader, eh_store=store)
    monkeypatch.setattr(main, "motion", motion)
    monkeypatch.setattr(main, "store", store)

    def add(number, category="Doujinshi", pages=12, tags=None, library="L", sid=None, order=1):
        bid, sid = f"B{number:07}", sid or f"S{number:07}"
        reader.all_series[sid] = {"id": sid, "name": "adult story", "libraryId": library, "metadata": {"title": "adult story"}}
        reader.books[bid] = {"id": bid, "seriesId": sid, "libraryId": library, "name": "adult story",
                             "media": {"pagesCount": pages}, "metadata": {"numberSort": order}}
        store.set_binding(bid, number, "cached")
        store.set_cached(number, {"category": category, "pages": pages, "title": "adult story", "title_jpn": "成人の物語",
                                  "language": "japanese", "tags": ["language:japanese"] if tags is None else tags}, int(time.time()))
        return bid

    client = TestClient(main.app)
    yield SimpleNamespace(store=store, reader=reader, motion=motion, client=client, add=add)
    store._conn.close()


def candidates(env, **params):
    return env.client.get("/api/story/candidates", params={"categories": "Doujinshi", **params})


def test_categories_and_page_interval(env):
    wanted = env.add(1)
    env.add(2, category="Non-H")
    env.add(3, pages=7)
    env.add(4, pages=61)
    data = candidates(env, categories="dOuJiNsHi", count=20).json()
    assert [c["book_id"] for c in data["candidates"]] == [wanted]
    assert data["candidates"][0]["pages"] == 12


def test_seed_reproducible(env):
    for i in range(1, 15):
        env.add(i)
    first = candidates(env, count=5, seed=41).json()["candidates"]
    assert first == candidates(env, count=5, seed=41).json()["candidates"]
    assert first != candidates(env, count=5, seed=42).json()["candidates"]


def test_minor_removed_and_page_forbidden(env):
    bad = env.add(1, tags=["female:lolicon"])
    good = env.add(2)
    data = candidates(env, count=20).json()
    assert [c["book_id"] for c in data["candidates"]] == [good]
    assert data["skipped"]["minor"] == 1
    assert env.client.get(f"/api/story/book/{bad}").status_code == 403
    assert env.client.get(f"/api/story/book/{bad}/page/1").status_code == 403


def test_other_library_403(env):
    bid = env.add(1, library="O")
    assert env.client.get(f"/api/story/book/{bid}").json() == {"detail": "不在剧情测试书库范围内"}
    assert env.client.get(f"/api/story/book/{bid}/page/1").status_code == 403
    assert candidates(env).json()["skipped"]["library"] == 1


@pytest.mark.parametrize("failure", ["book", "series", "libraries", "page"])
def test_komga_failure_is_502(env, failure):
    bid = env.add(1)
    env.reader.fail = failure
    assert env.client.get(f"/api/story/book/{bid}/page/1").status_code == 502
    if failure != "page":
        assert candidates(env).json()["skipped"]["error"] == 1


@pytest.mark.parametrize("count", [0, 21, -1])
def test_count_bounds(env, count):
    assert candidates(env, count=count).status_code == 422


def test_required_categories_and_invalid_interval(env):
    assert env.client.get("/api/story/candidates").status_code == 422
    assert candidates(env, min_pages=60, max_pages=8).status_code == 422


@pytest.mark.parametrize("n", [0, -1, 13])
def test_page_bounds(env, n):
    bid = env.add(1)
    assert env.client.get(f"/api/story/book/{bid}/page/{n}").status_code == 404


def test_valid_page_and_real_page_count(env):
    bid = env.add(1)
    env.reader.books[bid]["media"]["pagesCount"] = 9
    assert env.client.get(f"/api/story/book/{bid}").json()["page_count"] == 9
    page = env.client.get(f"/api/story/book/{bid}/page/2")
    assert page.status_code == 200 and page.content == env.reader.page_body
    assert page.headers["content-type"] == "image/jpeg"
    assert env.reader.calls[-1] == (f"/api/v1/books/{bid}/pages/2", {"convert": "jpeg"})


def test_guard_cached_and_revision_invalidates(env, monkeypatch):
    bid = env.add(1)
    check = Mock(wraps=env.motion.minor_guard.check)
    monkeypatch.setattr(env.motion.minor_guard, "check", check)
    assert env.client.get(f"/api/story/book/{bid}").status_code == 200
    assert env.client.get(f"/api/story/book/{bid}/page/1").status_code == 200
    assert check.call_count == 1
    env.store.set_cached(1, {"tags": ["female:lolicon"]}, int(time.time()))
    assert env.client.get(f"/api/story/book/{bid}/page/1").status_code == 403
    assert check.call_count == 2


def test_guard_expiry(env, monkeypatch):
    bid = env.add(1)
    check = Mock(wraps=env.motion.minor_guard.check)
    monkeypatch.setattr(env.motion.minor_guard, "check", check)
    clock = [1000.]
    monkeypatch.setattr(story.time, "monotonic", lambda: clock[0])
    env.client.get(f"/api/story/book/{bid}")
    clock[0] += 601
    env.client.get(f"/api/story/book/{bid}")
    assert check.call_count == 2


def test_cached_guard_does_not_mask_komga_failure(env):
    bid = env.add(1)
    assert env.client.get(f"/api/story/book/{bid}").status_code == 200
    env.reader.fail = "book"
    assert env.client.get(f"/api/story/book/{bid}/page/1").status_code == 502


def test_guard_checks_requested_book_not_series_first_book(env):
    env.add(1, sid="S0000001")
    bad = env.add(2, tags=["female:lolicon"], sid="S0000001")
    assert env.client.get(f"/api/story/book/{bad}/page/1").status_code == 403


def test_invalid_id_and_missing_book(env):
    assert env.client.get("/api/story/book/bad").status_code == 400
    assert env.client.get("/api/story/book/B9999999").status_code == 404


def test_page_byte_limit(env, monkeypatch):
    bid = env.add(1)
    monkeypatch.setattr(story, "MOTION_MAX_COVER_BYTES", 1)
    assert env.client.get(f"/api/story/book/{bid}/page/1").status_code == 502


def test_original_only(env):
    no_parody = env.add(1)
    original = env.add(2, tags=[" PARODY:Original ", "language:japanese"])
    env.add(3, tags=["parody:original", "parody:genshin impact"])
    env.add(4, tags=["parody:kantai collection"])
    got = candidates(env, count=20, original_only="true").json()["candidates"]
    assert {c["book_id"] for c in got} == {no_parody, original}
    assert all(c["original"] for c in got)
    assert len(candidates(env, count=20).json()["candidates"]) == 4


def test_cache_missing_empty_tags_and_no_external_requests(env, monkeypatch):
    env.add(1, tags=[])
    missing = env.add(2)
    env.store._conn.execute("DELETE FROM cache WHERE gid=2")
    env.store._conn.commit()
    good = env.add(3)
    bomb = Mock(side_effect=AssertionError("External metadata request is forbidden"))
    monkeypatch.setattr(main.service, "get_book", bomb)
    monkeypatch.setattr(main.service, "_load", bomb)
    monkeypatch.setattr(main.client, "gdata", bomb, raising=False)
    before = env.store._conn.total_changes
    data = candidates(env, count=20).json()
    assert {c["book_id"] for c in data["candidates"]} == {good}
    assert data["skipped"]["error"] == 2
    assert env.client.get(f"/api/story/book/{missing}").status_code == 403
    assert env.store._conn.total_changes == before
    bomb.assert_not_called()


def add_mm(env, index, votes=20, binding=True, cache=True, chapters=3):
    sid = f"M{index:07}"
    books = [env.add(index * 10 + i, library="M", sid=sid, order=order)
             for i, order in enumerate([3, 1, 2][:chapters], 1)]
    if binding:
        env.store.set_ext_binding(sid, "bangumi", str(index))
    if cache:
        env.store.set_source_cache("bangumi", str(index), {"rating_count": votes, "rating": 6.7}, int(time.time()))
    return sid, books


def test_mm_votes_binding_cache_short_and_no_client(env, monkeypatch):
    sid, books = add_mm(env, 1)
    add_mm(env, 2, votes=501)
    add_mm(env, 3, binding=False)
    add_mm(env, 4, cache=False)
    add_mm(env, 5, chapters=2)
    bomb = Mock(side_effect=AssertionError("Bangumi client called"))
    monkeypatch.setattr(main.bangumi, "client", SimpleNamespace(get=bomb, subject=bomb, search=bomb))
    before = env.store._conn.total_changes
    response = env.client.get("/api/story/mm-candidates", params={"count": 10, "chapters": 3, "max_votes": 500, "seed": 7})
    assert response.status_code == 200
    data = response.json()
    assert [c["series_id"] for c in data["candidates"]] == [sid]
    assert [b["number"] for b in data["candidates"][0]["books"]] == [1, 2, 3]
    assert [b["book_id"] for b in data["candidates"][0]["books"]] == [books[1], books[2], books[0]]
    assert data["skipped"] == {"no_bangumi": 2, "popular": 1, "short": 1, "minor": 0, "error": 0}
    assert env.store._conn.total_changes == before
    bomb.assert_not_called()


def test_mm_guard_and_page_guard(env):
    sid, books = add_mm(env, 1)
    env.reader.all_series[sid]["metadata"]["tags"] = ["female:lolicon"]
    data = env.client.get("/api/story/mm-candidates").json()
    assert data["candidates"] == [] and data["skipped"]["minor"] == 1
    assert env.client.get(f"/api/story/book/{books[0]}/page/1").status_code == 403


def test_mm_inclusive_vote_limit_and_scan_cap(env):
    add_mm(env, 1, votes=500)
    assert len(env.client.get("/api/story/mm-candidates", params={"max_votes": 500}).json()["candidates"]) == 1
    assert not env.client.get("/api/story/mm-candidates", params={"max_votes": 499}).json()["candidates"]
    for i in range(2, 40):
        sid = f"M{i:07}"
        env.reader.all_series[sid] = {"id": sid, "libraryId": "M", "name": "adult story"}
    assert env.client.get("/api/story/mm-candidates", params={"max_votes": 499}).json()["checked"] == 30


@pytest.mark.parametrize("query", [{"count": 11}, {"chapters": 0}, {"chapters": 11}, {"max_votes": -1}])
def test_mm_bounds(env, query):
    assert env.client.get("/api/story/mm-candidates", params=query).status_code == 422


def test_scan_cap(env, monkeypatch):
    for i in range(1, 30):
        env.add(i, library="O")
    assert candidates(env, count=1).json()["checked"] == 20


def test_normalized_library_and_environment(env, monkeypatch):
    bid = env.add(1, library="M")
    monkeypatch.setenv("STORY_LIBRARIES", " ｍｍ ")
    assert env.client.get(f"/api/story/book/{bid}").status_code == 200


def test_f9_uncached_bindings_do_not_consume_candidate_scan_quota(env):
    for n in range(1, 51):
        env.store.set_binding(f"B{n:07}", n, "no cache")
    good = env.add(100)
    before = env.store._conn.total_changes
    data = candidates(env, count=1, seed=42).json()
    assert [item["book_id"] for item in data["candidates"]] == [good]
    assert data["checked"] == 1 and data["skipped"]["error"] == 50
    assert env.store._conn.total_changes == before


@pytest.mark.parametrize("max_pages,numbers", [(None, ["0", "番外"]), (60, ["0"]), (59, ["0"])])
def test_f10_mm_page_cap_keeps_sorted_prefix_and_original_numbers(env, max_pages, numbers):
    sid, books = add_mm(env, 1)
    for bid, number in zip(books, ["2", "0", "番外"]):
        env.reader.books[bid]["metadata"]["number"] = number
        env.reader.books[bid]["media"]["pagesCount"] = 60
    params = {} if max_pages is None else {"max_pages": max_pages}
    response = env.client.get("/api/story/mm-candidates", params=params)
    assert response.status_code == 200
    chosen = response.json()["candidates"][0]["books"]
    assert [b["number"] for b in chosen] == numbers
    assert [b["book_id"] for b in chosen] == [books[1], books[2]][:len(numbers)]
    assert sum(b["pages"] for b in chosen) <= (max_pages or 120) or len(chosen) == 1
    assert env.client.get("/api/story/mm-candidates", params={"max_pages": 0}).status_code == 422
