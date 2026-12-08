import builtins
import json
import time
import copy
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pytest
from fastapi.testclient import TestClient

from app import main
from io import BytesIO

from PIL import Image

from app.motion import KomgaReader, MotionService, MotionStore, MINOR_E_TAG_VALUES
from app.store import Store


def _img(size, kind):
    """kind 相同 = 同一张图的不同尺寸；不同 = 完全不同的画面。"""
    img = Image.new("RGB", (64, 96), "white")
    for x in range(64):
        for y in range(96):
            if (kind == "cover" and x < 20 + y // 4) or (kind == "page" and (x // 8 + y // 8) % 2):
                img.putpixel((x, y), (10, 10, 10))
    out = BytesIO()
    img.resize(size).save(out, "JPEG")
    return out.getvalue()


THUMB, PAGE_SAME, PAGE_OTHER = _img((200, 300), "cover"), _img((800, 1200), "cover"), _img((800, 1200), "page")

MP4 = b"\x00\x00\x00\x18ftypisom" + b"\x00" * 64
MM, OTHER = "0R9BD63ESBMVJ", "0PQKE844Y40H6"
IN_MM, IN_OTHER = "0AAAAAAAAAAA1", "0AAAAAAAAAAA2"


class FakeResponse:
    def __init__(self, status_code=200, payload=None, content=b"", headers=None):
        self.status_code, self._payload, self.content = status_code, payload, content
        self.headers = headers or {}

    def json(self):
        return copy.deepcopy(self._payload)


BOOK_MM, BOOK_OTHER = "0BBBBBBBBBBB1", "0BBBBBBBBBBB2"


class FakeKomga:
    """HTTP fixture only: production KomgaReader and MinorGuard remain in use."""

    def __init__(self):
        self.calls = []
        self.page = PAGE_SAME
        self.libraries = [{"id": MM, "name": "MM"}, {"id": OTHER, "name": "同人志"}]
        self.series = {
            IN_MM: {"id": IN_MM, "name": "A", "libraryId": MM, "metadata": {"tags": []}},
            IN_OTHER: {"id": IN_OTHER, "name": "B", "libraryId": OTHER, "metadata": {"tags": []}},
        }
        self.books = {
            BOOK_MM: {"id": BOOK_MM, "seriesId": IN_MM, "metadata": {"tags": []}},
            BOOK_OTHER: {"id": BOOK_OTHER, "seriesId": IN_OTHER, "metadata": {"tags": []}},
        }
        self.failed_books = False
        self.failed_book_detail = False
        self.page_size = 200
        self.fail_all = False
        self.before_get = None

    def get(self, url, params=None, headers=None, timeout=None):
        assert set(headers) == {"X-API-Key"}
        path = url.split("25600", 1)[1]
        self.calls.append(path)
        if self.before_get:
            self.before_get(path)
        if self.fail_all:
            return FakeResponse(status_code=503)
        if path == "/api/v1/libraries":
            return FakeResponse(payload=self.libraries)
        if path == "/api/v1/series":
            values = [s for s in self.series.values() if s.get("libraryId") == params["library_id"]]
            start = params["page"] * self.page_size
            return FakeResponse(payload={"content": values[start:start + self.page_size],
                                         "last": start + self.page_size >= len(values)})
        if path == "/api/v1/books":
            if self.failed_books or self.failed_book_detail:
                return FakeResponse(status_code=503)
            values = [b for b in self.books.values()
                      if self.series.get(b["seriesId"], {}).get("libraryId") == params["library_id"]]
            start = params["page"] * self.page_size
            return FakeResponse(payload={"content": values[start:start + self.page_size],
                                         "last": start + self.page_size >= len(values)})
        if path.endswith("/books"):
            sid = path.split("/")[-2]
            if self.failed_books and sid == IN_OTHER:
                return FakeResponse(status_code=503)
            return FakeResponse(payload={"content": [b for b in self.books.values() if b["seriesId"] == sid]})
        if path.endswith("/pages/1"):
            return FakeResponse(content=self.page, headers={"content-type": "image/jpeg"})
        if path.endswith("/thumbnail"):
            return FakeResponse(content=THUMB, headers={"content-type": "image/jpeg"})
        if path.startswith("/api/v1/series/"):
            series = self.series.get(path.split("/")[-1])
            return FakeResponse(payload=series) if series else FakeResponse(status_code=404)
        if path.startswith("/api/v1/books/"):
            bid = path.split("/")[-1]
            if self.failed_book_detail and bid == BOOK_OTHER:
                return FakeResponse(status_code=503)
            book = self.books.get(bid)
            return FakeResponse(payload=book) if book else FakeResponse(status_code=404)
        raise AssertionError(f"Unexpected fake HTTP route: {path}")


def _client(tmp_path, monkeypatch):
    monkeypatch.setenv("KOMGA_API_KEY", "k")
    monkeypatch.setenv("KOMGA_BASE_URL", "http://127.0.0.1:25600")
    fake = FakeKomga()
    eh_store = Store(str(tmp_path / "eh.sqlite"))
    eh_store.set_binding(BOOK_OTHER, 123, "local-fixture")
    eh_store.set_cached(123, {"tags": ["language:japanese"]}, int(time.time()))
    service = MotionService(MotionStore(str(tmp_path / "motion")), KomgaReader(fake), eh_store=eh_store)
    monkeypatch.setattr(main, "motion", service)
    return TestClient(main.app), fake


def test_cover_only_for_series_in_scope(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    ok = client.get(f"/api/motion/cover/{IN_MM}")
    assert ok.status_code == 200 and ok.content == PAGE_SAME
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 403
    assert client.put(f"/api/motion/allow/{IN_OTHER}").json() == [IN_OTHER]
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 200
    assert client.delete(f"/api/motion/allow/{IN_OTHER}").json() == []
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 403


def test_upload_serve_index_queue_delete(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    assert client.get("/api/motion/queue").json() == [{"id": IN_MM, "name": "A", "library": "MM"}]
    assert client.get(f"/api/motion/{IN_MM}").status_code == 404
    assert client.put(f"/api/motion/{IN_MM}", content=MP4).json()["size"] == len(MP4)
    got = client.get(f"/api/motion/{IN_MM}")
    assert got.status_code == 200 and got.content == MP4 and got.headers["content-type"] == "video/mp4"
    index = client.get("/api/motion")
    assert list(index.json()) == [IN_MM]
    assert client.get("/api/motion", headers={"If-None-Match": index.headers["etag"]}).status_code == 304
    assert client.get("/api/motion/queue").json() == []
    assert client.delete(f"/api/motion/{IN_MM}").json() == {"deleted": True}
    assert client.get("/api/motion").json() == {}


def test_upload_rejects_bad_input(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    assert client.put(f"/api/motion/{IN_MM}", content=b"not a video").status_code == 400
    assert client.put(f"/api/motion/{IN_MM}", content=MP4 + b"\x00" * (8 * 1024 * 1024)).status_code == 413
    assert client.put(f"/api/motion/{IN_OTHER}", content=MP4).status_code == 403
    assert client.put("/api/motion/..%2Fx", content=MP4).status_code in (400, 404)
    assert client.get("/api/motion").json() == {}


def test_missing_api_key_is_503(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    monkeypatch.delenv("KOMGA_API_KEY")
    assert client.get(f"/api/motion/cover/{IN_MM}").status_code == 503


def test_cover_keeps_thumbnail_when_page_one_is_not_the_cover(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    fake.page = PAGE_OTHER
    assert client.get(f"/api/motion/cover/{IN_MM}").content == THUMB


def test_responses_never_contain_the_api_key(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    monkeypatch.setenv("KOMGA_API_KEY", "SECRETKEY123")
    for path in ("/api/motion", "/api/motion/queue", "/api/motion/allow", f"/api/motion/cover/{IN_MM}", "/api/motion/cover/bad"):
        r = client.get(path)
        assert b"SECRETKEY123" not in r.content and "SECRETKEY123" not in str(r.headers)



@pytest.mark.parametrize("state, reason", [
    ("unbound", "没有 E 站绑定"), ("uncached", "没有 E 站缓存"),
    ("empty_tags", "缓存标签列表为空"), ("books_failed", "书籍列表或书籍信息读取失败"),
    ("book_failed", "书籍列表或书籍信息读取失败"),
])
def test_doujin_unknown_rejected_at_all_six_paths(tmp_path, monkeypatch, state, reason):
    client, fake = _client(tmp_path, monkeypatch)
    service = main.motion
    # Clean Komga tags are extra evidence only; they cannot grant approval.
    fake.series[IN_OTHER]["metadata"]["tags"] = ["full color"]
    if state == "unbound":
        service.eh_store.unbind(BOOK_OTHER)
    elif state == "uncached":
        service.eh_store.set_binding(BOOK_OTHER, 999, "local-fixture")
    elif state == "empty_tags":
        service.eh_store.set_cached(123, {"tags": []}, int(time.time()))
    elif state == "books_failed":
        fake.failed_books = True
    else:
        fake.failed_book_detail = True
    service.store.set_allowed(IN_OTHER, True)  # simulate a pre-existing manual entry
    assert IN_OTHER not in [item["id"] for item in client.get("/api/motion/queue").json()]
    for method, path in [(client.get, f"/api/motion/cover/{IN_OTHER}"),
                         (client.put, f"/api/motion/{IN_OTHER}"),
                         (client.put, f"/api/motion/allow/{IN_OTHER}")]:
        result = method(path, **({"content": MP4} if method == client.put else {}))
        assert result.status_code == 403 and reason in result.json()["detail"]
    assert f"/api/v1/series/{IN_OTHER}/thumbnail" not in fake.calls
    service.store.save(IN_OTHER, MP4)  # simulate a previously generated video
    assert IN_OTHER not in client.get("/api/motion").json()
    assert client.get(f"/api/motion/{IN_OTHER}").status_code == 404
    status = client.get("/api/motion/allow").json()[0]
    assert status["blocked"] and reason in status["reason"]


def test_mm_no_tags_queue_cover_upload_and_distribution(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    assert client.get("/api/motion/queue").json() == [{"id": IN_MM, "name": "A", "library": "MM"}]
    assert not any(path.endswith("/books") for path in fake.calls)
    assert client.get(f"/api/motion/cover/{IN_MM}").status_code == 200
    assert client.put(f"/api/motion/{IN_MM}", content=MP4).status_code == 200
    assert IN_MM in client.get("/api/motion").json()
    assert client.get(f"/api/motion/{IN_MM}").content == MP4


@pytest.mark.parametrize("keyword", [
    "ＬＯＬＩ", "ＪＳ", "ﾛﾘ", "ろり", "ショタ", "しょた", "正太", "shota",
    "萝莉", "蘿莉", "幼女", "幼儿", "幼兒", "幼児", "幼童", "幼体", "幼體", "幼年",
    "小学生", "小學生", "COMIC LO", "ロリババア", "メスガキ", "雌小鬼", "ちびっこ", "園児",
])
@pytest.mark.parametrize("source", ["series_title", "series_tags", "book_title", "book_tags", "title", "title_jpn"])
def test_normalized_keywords_and_e_titles_in_production(tmp_path, monkeypatch, keyword, source):
    client, fake = _client(tmp_path, monkeypatch)
    if source == "series_title":
        fake.series[IN_OTHER]["name"] = f"Work ({keyword})"
    elif source == "series_tags":
        fake.series[IN_OTHER]["metadata"]["tags"] = [keyword]
    elif source == "book_title":
        fake.books[BOOK_OTHER]["metadata"]["title"] = keyword
    elif source == "book_tags":
        fake.books[BOOK_OTHER]["metadata"]["tags"] = [keyword]
    else:
        main.motion.eh_store.set_cached(123, {"tags": ["language:japanese"], source: keyword}, int(time.time()))
    result = client.put(f"/api/motion/allow/{IN_OTHER}")
    assert result.status_code == 403
    assert "标题命中" in result.json()["detail"] or "标签命中" in result.json()["detail"]


@pytest.mark.parametrize("text", ["Hololive", "COMIC LOVE", "JSX", "幼妻"])
def test_ascii_word_boundaries_do_not_reject_safe_titles(tmp_path, monkeypatch, text):
    client, fake = _client(tmp_path, monkeypatch)
    fake.series[IN_OTHER]["name"] = text
    fake.series[IN_OTHER]["metadata"]["tags"] = [text]
    main.motion.eh_store.set_cached(123, {"tags": ["language:japanese"], "title": text, "title_jpn": text}, int(time.time()))
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200


@pytest.mark.parametrize("namespace", ["female", "male", "other"])
@pytest.mark.parametrize("value", sorted(MINOR_E_TAG_VALUES))
def test_e_minor_tag_namespaces_in_production(tmp_path, monkeypatch, namespace, value):
    client, _ = _client(tmp_path, monkeypatch)
    main.motion.eh_store.set_cached(123, {"tags": [f"{namespace}:{value}"]}, int(time.time()))
    result = client.put(f"/api/motion/allow/{IN_OTHER}")
    assert result.status_code == 403 and "E 站标签命中" in result.json()["detail"]


@pytest.mark.parametrize("source", ["e_character", "komga_tags", "komga_title", "mm_tags", "mm_title"])
def test_blacklist_reload_prefix_normalization_and_cached_distribution(tmp_path, monkeypatch, source):
    client, fake = _client(tmp_path, monkeypatch)
    sid = IN_MM if source.startswith("mm") else IN_OTHER
    if source == "e_character":
        main.motion.eh_store.set_cached(123, {"tags": ["character:AdultHero"]}, int(time.time()))
    elif source.endswith("tags"):
        fake.series[sid]["metadata"]["tags"] = ["prefix ＡＤＵＬＴＨＥＲＯ suffix"]
    else:
        fake.series[sid]["name"] = "prefix ＡＤＵＬＴＨＥＲＯ suffix"
    assert client.put(f"/api/motion/allow/{sid}").status_code == 200
    assert sid in [row["id"] for row in client.get("/api/motion/queue").json()]
    assert client.put(f"/api/motion/{sid}", content=MP4).status_code == 200
    first = client.get("/api/motion")
    assert sid in first.json()
    assert client.get(f"/api/motion/{sid}").status_code == 200
    path = Path(main.motion.minor_guard.blacklist_path)
    assert path.read_text() == "akatsuki\nhibiki\nikazuchi\ninazuma\n"
    path.write_text("# comment\n\ncharacter: ＡＤＵＬＴＨＥＲＯ\n", encoding="utf-8")
    # File edits invalidate the ten-minute guard cache without a restart.
    assert client.get(f"/api/motion/{sid}").status_code == 404
    changed = client.get("/api/motion", headers={"If-None-Match": first.headers["etag"]})
    assert changed.status_code == 200 and sid not in changed.json()
    assert client.put(f"/api/motion/allow/{sid}").status_code == 403
    assert client.get(f"/api/motion/cover/{sid}").status_code == 403
    assert client.put(f"/api/motion/{sid}", content=MP4).status_code == 403
    assert client.get("/api/motion/allow").json()[0]["blocked"]
    main.motion.store.delete(sid)
    assert sid not in [row["id"] for row in client.get("/api/motion/queue").json()]


@pytest.mark.parametrize("mode", ["unreadable", "cannot_create"])
def test_blacklist_io_failure_refuses_doujin_and_logs_safely(tmp_path, monkeypatch, caplog, mode):
    client, _ = _client(tmp_path, monkeypatch)
    guard = main.motion.minor_guard
    if mode == "unreadable":
        assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
        # Change stat data to force a reload; simulate PermissionError even when
        # tests run with elevated privileges that could read chmod(000) files.
        Path(guard.blacklist_path).write_text("newvalue\n")
    original_open = builtins.open

    def deny(path, *args, **kwargs):
        if str(path) == guard.blacklist_path:
            raise PermissionError("SECRETKEY123 should never be logged")
        return original_open(path, *args, **kwargs)

    monkeypatch.setattr(builtins, "open", deny)
    result = client.put(f"/api/motion/allow/{IN_OTHER}")
    assert result.status_code == 403 and "黑名单" in result.json()["detail"]
    assert "角色黑名单无法创建或读取" in caplog.text
    assert "SECRETKEY123" not in caplog.text + result.text
    assert client.get(f"/api/motion/cover/{IN_MM}").status_code == 200


@pytest.mark.parametrize("bad_name", [None, "", " "])
def test_queue_omits_unknown_library_without_libraryname_fallback(tmp_path, monkeypatch, bad_name):
    client, fake = _client(tmp_path, monkeypatch)
    fake.libraries[1]["name"] = bad_name
    fake.series[IN_OTHER]["libraryName"] = "MM"  # unsupported field must not be a fallback
    main.motion.store.set_allowed(IN_OTHER, True)
    result = client.get("/api/motion/queue").json()
    assert IN_OTHER not in [row["id"] for row in result]
    assert all(row["library"].strip() for row in result)


def test_mm_queue_request_count_scales_with_library_pages(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    fake.series = {f"MM{i:08d}": {"id": f"MM{i:08d}", "name": "Clean", "libraryId": MM,
                                  "metadata": {"tags": []}} for i in range(88)}
    fake.page_size = 30
    result = client.get("/api/motion/queue").json()
    assert len(result) == 88
    assert len(fake.calls) <= 4  # libraries + three list pages; no per-series requests
    assert not any(path.endswith("/books") for path in fake.calls)
    for sid in fake.series:
        main.motion.store.set_allowed(sid, True)
    count = len(fake.calls)
    assert len(client.get("/api/motion/allow").json()) == 88
    assert len(fake.calls) == count  # same guard cache, zero extra Komga requests


def test_guard_cache_ten_minute_expiry_and_allow_list_reuse(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    fake = main.motion.komga.http_client
    count = len(fake.calls)
    assert not client.get("/api/motion/allow").json()[0]["blocked"]
    assert len(fake.calls) == count
    fake.series[IN_OTHER]["name"] = "ＬＯＬＩ"
    cached = main.motion._checks[IN_OTHER]
    main.motion._checks[IN_OTHER] = (time.monotonic() - 599, *cached[1:])
    assert not client.get("/api/motion/allow").json()[0]["blocked"]
    main.motion._checks[IN_OTHER] = (time.monotonic() - 600, *cached[1:])
    assert client.get("/api/motion/allow").json()[0]["blocked"]
    assert len(fake.calls) > count


def test_mm_list_metadata_is_preserved_for_exclusion(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    fake.series[IN_MM]["metadata"]["tags"] = ["ＬＯＬＩ"]
    assert client.get("/api/motion/queue").json() == []
    assert client.get(f"/api/motion/cover/{IN_MM}").status_code == 403
    assert client.put(f"/api/motion/{IN_MM}", content=MP4).status_code == 403


def test_series_lookup_and_book_conversion_use_production_reader(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    assert client.get(f"/api/motion/series/{IN_OTHER}").json() == {"series_id": IN_OTHER}
    assert client.get(f"/api/motion/series/{BOOK_OTHER}").status_code == 404
    assert client.get(f"/api/motion/series-of-book/{BOOK_OTHER}").json() == {"series_id": IN_OTHER}
    assert client.get("/api/motion/series/bad").status_code == 400


def test_missing_library_mapping_is_not_replaced_with_libraryname(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    fake.series[IN_OTHER]["libraryId"] = "UNKNOWNLIB"
    fake.series[IN_OTHER]["libraryName"] = "MM"
    main.motion.store.set_allowed(IN_OTHER, True)
    assert IN_OTHER not in [row["id"] for row in client.get("/api/motion/queue").json()]
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 403


@pytest.mark.parametrize("change", ["e_tags", "book_title", "series_title"])
def test_existing_files_hidden_after_metadata_cache_expires(tmp_path, monkeypatch, change):
    client, fake = _client(tmp_path, monkeypatch)
    service = main.motion
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    assert client.put(f"/api/motion/{IN_OTHER}", content=MP4).status_code == 200
    assert IN_OTHER in client.get("/api/motion").json()
    assert client.get(f"/api/motion/{IN_OTHER}").headers["cache-control"] == "no-cache"
    if change == "e_tags":
        service.eh_store.set_cached(123, {"tags": ["female:lolicon"]}, int(time.time()))
    elif change == "book_title":
        fake.books[BOOK_OTHER]["metadata"]["title"] = "ＬＯＬＩ"
    else:
        fake.series[IN_OTHER]["name"] = "ＪＳ"
    if change != "e_tags":
        cached = service._checks[IN_OTHER]
        service._checks[IN_OTHER] = (time.monotonic() - 601, *cached[1:])
    assert IN_OTHER not in client.get("/api/motion").json()
    assert client.get(f"/api/motion/{IN_OTHER}").status_code == 404


def test_mm_books_unavailable_does_not_trigger_unknown_refusal(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    del fake.books[BOOK_MM]
    del fake.series[IN_MM]["metadata"]
    assert IN_MM in [row["id"] for row in client.get("/api/motion/queue").json()]
    assert client.get(f"/api/motion/cover/{IN_MM}").status_code == 200
    assert client.put(f"/api/motion/{IN_MM}", content=MP4).status_code == 200


@pytest.mark.parametrize("title", [
    "Lolicon Hell", "Shotacon", "lolis", "LoliBaba", "SHOTAS", "ＬＯＬＩＣＯＮ", "kodomo doushi",
    "lolipop", "shotaadult", "2Loli", "_shota", "KODOMO   DOUSHI",
])
@pytest.mark.parametrize("source", ["series_title", "series_tags", "title", "title_jpn"])
def test_n1_word_start_suffixes_and_phrase_reject_in_production(tmp_path, monkeypatch, title, source):
    client, fake = _client(tmp_path, monkeypatch)
    if source == "series_title":
        fake.series[IN_OTHER]["name"] = title
    elif source == "series_tags":
        fake.series[IN_OTHER]["metadata"]["tags"] = [title]
    else:
        main.motion.eh_store.set_cached(123, {"tags": ["language:japanese"], source: title}, int(time.time()))
    rejected = client.put(f"/api/motion/allow/{IN_OTHER}")
    assert rejected.status_code == 403 and "命中" in rejected.json()["detail"]


@pytest.mark.parametrize("title", ["Hololive", "COMIC LOVE", "JSX", "jsmith", "xjs", "xkodomo doushiX"])
def test_n1_safe_adjacent_words_keep_documented_expectations(tmp_path, monkeypatch, title):
    client, fake = _client(tmp_path, monkeypatch)
    fake.series[IN_OTHER]["name"] = title
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200


@pytest.mark.parametrize("source", ["series_tag", "book_tag"])
def test_n2_generation_paths_always_recheck_komga_tags(tmp_path, monkeypatch, source):
    client, fake = _client(tmp_path, monkeypatch)
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 200
    # Change Komga without a Store write; the old guard cache remains positive.
    obj = fake.series[IN_OTHER] if source == "series_tag" else fake.books[BOOK_OTHER]
    obj["metadata"]["tags"] = ["female:lolicon"]
    for method, path in [(client.get, f"/api/motion/cover/{IN_OTHER}"),
                         (client.put, f"/api/motion/{IN_OTHER}"),
                         (client.put, f"/api/motion/allow/{IN_OTHER}")]:
        # Restore the original positive entry to prove each route bypasses it.
        main.motion._checks[IN_OTHER] = (time.monotonic(),
                                        {"series": fake.series[IN_OTHER], "library": "同人志"}, False, "")
        result = method(path, **({"content": MP4} if method == client.put else {}))
        assert result.status_code == 403 and "标签命中" in result.json()["detail"]


@pytest.mark.parametrize("operation", ["set_cached", "set_binding", "unbind"])
def test_n2_store_writes_invalidate_cached_scope_and_index(tmp_path, monkeypatch, operation):
    client, fake = _client(tmp_path, monkeypatch)
    service = main.motion
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    assert client.put(f"/api/motion/{IN_OTHER}", content=MP4).status_code == 200
    assert IN_OTHER in client.get("/api/motion").json()
    # Prepare an alternate blocked cache before priming, not after the mutation.
    service.eh_store.set_cached(999, {"tags": ["female:lolicon"]}, int(time.time()))
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 200
    before_revision = service.eh_store.motion_revision()
    if operation == "set_cached":
        service.eh_store.set_cached(123, {"tags": ["female:lolicon"]}, int(time.time()))
    elif operation == "set_binding":
        service.eh_store.set_binding(BOOK_OTHER, 999, "local-fixture")
    else:
        service.eh_store.unbind(BOOK_OTHER)
    assert service.eh_store.motion_revision() > before_revision
    # Cached read paths must immediately invalidate without waiting ten minutes.
    assert client.get("/api/motion/allow").json()[0]["blocked"]
    assert IN_OTHER not in client.get("/api/motion").json()
    assert client.get(f"/api/motion/{IN_OTHER}").status_code == 404
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 403
    assert client.put(f"/api/motion/{IN_OTHER}", content=MP4).status_code == 403
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 403


def test_n2_new_binding_and_cache_clear_previous_unknown_immediately(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    service = main.motion
    service.eh_store.unbind(BOOK_OTHER)
    service.store.set_allowed(IN_OTHER, True)
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 403
    assert client.put(f"/api/motion/{IN_OTHER}", content=MP4).status_code == 403
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 403
    service.eh_store.set_binding(BOOK_OTHER, 444, "local-fixture")
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 403  # still uncached
    service.eh_store.set_cached(444, {"tags": ["language:japanese"]}, int(time.time()))
    assert client.get("/api/motion/allow").json()[0]["blocked"] is False
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 200
    assert client.put(f"/api/motion/{IN_OTHER}", content=MP4).status_code == 200
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200


def test_n3_cold_index_2000_videos_uses_only_library_pages(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    fake.series = {f"MM{i:08d}": {"id": f"MM{i:08d}", "name": "Clean", "libraryId": MM,
                                  "metadata": {"tags": []}} for i in range(2000)}
    for sid in fake.series:
        main.motion.store.save(sid, MP4)
    assert main.motion._checks == {}

    def assert_no_global_lock(path):
        assert not main.motion._check_lock._is_owned(), path

    fake.before_get = assert_no_global_lock
    result = client.get("/api/motion")
    assert result.status_code == 200 and len(result.json()) == 2000
    assert len(fake.calls) <= 11  # libraries + ten 200-item series pages
    assert all(path in {"/api/v1/libraries", "/api/v1/series"} for path in fake.calls)
    assert "x-motion-stale" not in result.headers


def test_n3_cold_doujin_index_batches_books_and_excludes_blocked(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    fake.series = {}
    fake.books = {}
    for i in range(100):
        sid, bid = f"DOU{i:08d}", f"BOOK{i:08d}"
        fake.series[sid] = {"id": sid, "name": "Clean", "libraryId": OTHER}
        fake.books[bid] = {"id": bid, "seriesId": sid, "metadata": {"tags": []}}
        main.motion.eh_store.set_binding(bid, i, "local-fixture")
        main.motion.eh_store.set_cached(i, {"tags": ["female:lolicon"] if i == 0 else ["language:japanese"]}, int(time.time()))
        main.motion.store.set_allowed(sid, True)
        main.motion.store.save(sid, MP4)
    result = client.get("/api/motion")
    assert result.status_code == 200 and len(result.json()) == 99
    assert "DOU00000000" not in result.json()
    assert len(fake.calls) <= 4  # libraries, empty MM page, doujin page, book page
    assert all(path in {"/api/v1/libraries", "/api/v1/series", "/api/v1/books"} for path in fake.calls)


@pytest.mark.parametrize("failure", ["libraries", "series_pages"])
def test_n3_index_outage_returns_last_success_and_stable_etag(tmp_path, monkeypatch, failure):
    client, fake = _client(tmp_path, monkeypatch)
    main.motion.store.save(IN_MM, MP4)
    first = client.get("/api/motion")
    assert first.status_code == 200 and IN_MM in first.json()
    original_get = fake.get

    def broken(url, **kwargs):
        if failure == "series_pages" and url.endswith("/api/v1/series"):
            return FakeResponse(status_code=503)
        return original_get(url, **kwargs)

    fake.fail_all = failure == "libraries"
    if failure == "series_pages":
        fake.get = broken
    outage = client.get("/api/motion")
    assert outage.status_code == 200 and outage.json() == first.json()
    assert outage.headers["x-motion-stale"] == "1"
    assert outage.headers["etag"] == first.headers["etag"]
    conditional = client.get("/api/motion", headers={"If-None-Match": first.headers["etag"]})
    assert conditional.status_code == 304 and conditional.headers["x-motion-stale"] == "1"
    fake.fail_all = False
    fake.get = original_get
    recovered = client.get("/api/motion")
    assert recovered.status_code == 200 and "x-motion-stale" not in recovered.headers


def test_n3_index_failure_without_successful_snapshot_is_503(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    main.motion.store.save(IN_MM, MP4)
    fake.fail_all = True
    failed = client.get("/api/motion")
    assert failed.status_code == 503 and "尚无成功快照" in failed.json()["detail"]
    assert "x-motion-stale" not in failed.headers


def test_n3_blocked_http_does_not_block_other_series_checks(tmp_path, monkeypatch):
    _, fake = _client(tmp_path, monkeypatch)
    entered, release = threading.Event(), threading.Event()

    def block_one(path):
        if path == f"/api/v1/series/{IN_MM}":
            entered.set()
            assert release.wait(3)

    fake.before_get = block_one
    with ThreadPoolExecutor(max_workers=2) as pool:
        first = pool.submit(main.motion.scope_status, IN_MM, fresh=True)
        assert entered.wait(1)
        try:
            other = pool.submit(main.motion.scope_status, IN_OTHER, fresh=True)
            assert other.result(timeout=1) == (False, None)  # safe, outside allow list
        finally:
            release.set()
        assert first.result(timeout=1) == (True, None)


def test_n4_first_initialization_creates_examples_and_marker(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    root = tmp_path / "motion"
    assert not (root / "minor_characters.txt").exists()
    assert not (root / "minor_characters.initialized").exists()
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    assert (root / "minor_characters.txt").read_text() == "akatsuki\nhibiki\nikazuchi\ninazuma\n"
    assert (root / "minor_characters.initialized").is_file()


def test_n4_deleted_blacklist_is_refused_without_recreating_even_after_restart(tmp_path, monkeypatch, caplog):
    client, fake = _client(tmp_path, monkeypatch)
    service = main.motion
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    path = Path(service.minor_guard.blacklist_path)
    path.write_text("character: my_custom_character\n")
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 200
    path.unlink()
    for restarted in (False, True):
        if restarted:
            service = MotionService(service.store, KomgaReader(fake), eh_store=service.eh_store)
            monkeypatch.setattr(main, "motion", service)
        assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 403
        assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 403
        assert client.put(f"/api/motion/{IN_OTHER}", content=MP4).status_code == 403
        assert not path.exists()
        assert (path.parent / "minor_characters.initialized").exists()
    assert "黑名单无法创建或读取" in caplog.text
    assert client.get(f"/api/motion/cover/{IN_MM}").status_code == 200


def test_n4_existing_custom_blacklist_is_preserved_on_upgrade(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    path = Path(main.motion.minor_guard.blacklist_path)
    path.parent.mkdir()
    path.write_text("character: ＣＵＳＴＯＭ\n")
    fake.series[IN_OTHER]["name"] = "custom title"
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 403
    assert path.read_text() == "character: ＣＵＳＴＯＭ\n"
    assert (path.parent / "minor_characters.initialized").exists()


def test_removed_manual_series_hides_existing_video(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    assert client.put(f"/api/motion/{IN_OTHER}", content=MP4).status_code == 200
    assert IN_OTHER in client.get("/api/motion").json()
    assert client.delete(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    assert IN_OTHER not in client.get("/api/motion").json()
    assert client.get(f"/api/motion/{IN_OTHER}").status_code == 404
    assert main.motion.store.file(IN_OTHER)  # hidden, not deleted


def test_n3_partial_page_failure_preserves_complete_previous_snapshot(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    fake.page_size = 2
    fake.series = {f"MM{i:08d}": {"id": f"MM{i:08d}", "name": "Clean", "libraryId": MM}
                   for i in range(5)}
    for sid in fake.series:
        main.motion.store.save(sid, MP4)
    first = client.get("/api/motion")
    assert len(first.json()) == 5
    original_get = fake.get

    def fail_second_page(url, params=None, **kwargs):
        if url.endswith("/api/v1/series") and params["page"] == 1:
            return FakeResponse(status_code=503)
        return original_get(url, params=params, **kwargs)

    fake.get = fail_second_page
    result = client.get("/api/motion")
    assert result.status_code == 200 and result.json() == first.json()
    assert result.headers["x-motion-stale"] == "1"
    assert result.headers["etag"] == first.headers["etag"]


def test_n2_metadata_write_during_check_does_not_restore_old_cache(tmp_path, monkeypatch):
    client, fake = _client(tmp_path, monkeypatch)
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    mutated = False

    def change_during_request(path):
        nonlocal mutated
        if not mutated and path == f"/api/v1/series/{IN_OTHER}":
            mutated = True
            main.motion.eh_store.set_cached(123, {"tags": ["female:lolicon"]}, int(time.time()))

    fake.before_get = change_during_request
    result = client.get(f"/api/motion/cover/{IN_OTHER}")
    assert result.status_code == 403 and mutated
    assert client.get("/api/motion/allow").json()[0]["blocked"]


def test_n4_restoring_custom_blacklist_recovers_after_deletion(tmp_path, monkeypatch):
    client, _ = _client(tmp_path, monkeypatch)
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    path = Path(main.motion.minor_guard.blacklist_path)
    path.unlink()
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 403
    path.write_text("character: unrelated_custom_character\n")
    assert client.get(f"/api/motion/cover/{IN_OTHER}").status_code == 200
    assert path.read_text() == "character: unrelated_custom_character\n"


@pytest.mark.parametrize("explicit_check", [None, False, True])
def test_n5_batch_option_keeps_server_minor_guard_mandatory(tmp_path, monkeypatch, explicit_check):
    import urllib.error
    import urllib.parse

    # motion_batch 是另一个未随本参考实现发布的批处理工具；找不到就跳过。
    monkeypatch.syspath_prepend(str(Path(__file__).resolve().parents[2] / "motion-batch"))
    batch = pytest.importorskip("motion_batch")

    client, fake = _client(tmp_path, monkeypatch)
    assert client.put(f"/api/motion/allow/{IN_OTHER}").status_code == 200
    root = tmp_path / "batch"
    root.mkdir()
    if explicit_check is not None:
        (root / "motion_config.json").write_text(json.dumps({"explicit_check": explicit_check}))
    monkeypatch.setattr(batch, "ROOT", root)
    loaded, calls, rejected = [], [], []

    def detector_loader():
        loaded.append(True)
        return lambda body: []

    class Response:
        def __init__(self, content):
            self.content = content
            self.headers = {"Content-Length": str(len(content))}

        def read(self, size):
            return self.content[:size]

        def __enter__(self):
            return self

        def __exit__(self, *args):
            pass

    def transport(request, timeout=None):
        path = urllib.parse.urlsplit(request.full_url).path
        calls.append((request.get_method(), path))
        assert request.get_method() == "GET"
        assert path in {"/api/motion/queue", f"/api/motion/cover/{IN_OTHER}"}
        response = client.get(path)
        if path == "/api/motion/queue":
            assert IN_OTHER in {item["id"] for item in response.json()}
            # The series changes after queue selection; generation must check again.
            fake.series[IN_OTHER]["metadata"]["tags"] = ["female:lolicon"]
        if response.status_code >= 400:
            rejected.append(response.json())
            raise urllib.error.HTTPError(request.full_url, response.status_code,
                                         "offline fixture", {}, BytesIO(response.content))
        return Response(response.content)

    monkeypatch.setattr(batch, "load_explicit_detector", detector_loader)
    monkeypatch.setattr(batch.urllib.request, "urlopen", transport)
    assert batch.main(["--scraper", "http://scraper.local", "--comfy", "http://comfy.local",
                       "--only", IN_OTHER]) == 1
    assert loaded == ([True] if explicit_check else [])
    assert calls == [("GET", "/api/motion/queue"), ("GET", f"/api/motion/cover/{IN_OTHER}")]
    assert rejected and "lolicon" in rejected[0]["detail"].casefold()
    assert not batch.skipped_records(root)
    log = next((root / "logs").glob("motion-*.log")).read_text()
    assert "failed: 下载封面：HTTP 403" in log
    assert "skipped:" not in log
    assert main.motion.store.file(IN_OTHER) is None
