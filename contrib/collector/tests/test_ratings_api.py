from fastapi.testclient import TestClient

from app import main
from app.store import Store


def test_ratings_reads_only_local_cache_and_etag(tmp_path):
    old = main.store
    store = Store(str(tmp_path / "ratings.sqlite"))
    store.set_binding("b1", 1, "tok")
    store.set_cached(1, {"rating": 4.46}, 1)
    store.set_page(1, {"stats": {"favorited_count": 3210}}, 1)
    store.set_ext_binding("b1", "dlsite", "RJ1")
    store.set_source_cache("dlsite", "RJ1", {"rating": 4.52, "dl_count": 2105}, 1)
    main.store = store
    try:
        client = TestClient(main.app)
        first = client.get("/api/ratings")
        assert first.status_code == 200
        body = first.json()
        assert isinstance(body["b1"].pop("ba"), int)  # 绑定时间（新进榜用）
        assert body == {"b1": {"eh": 4.46, "eh_fav": 3210, "dl": 4.52, "dl_count": 2105, "w2": "dl:RJ1"}}
        assert client.get("/api/ratings", headers={"If-None-Match": first.headers["etag"]}).status_code == 304
    finally:
        main.store = old


def test_work_keys_merge_languages_and_separate_works(tmp_path):
    store = Store(str(tmp_path / "works.sqlite"))
    for book_id, gid, title in [
        ("jp", 1, "(C99) [Circle (Artist)] Same Work (Original)"),
        ("zh", 2, "(C99) [Circle (Artist)] same\u3000work (オリジナル) [中国翻訳] [汉化组]"),
        ("dl", 3, "［Circle （Artist）］ Same Work ［DL版］"),
        ("other", 4, "[Circle (Artist)] Other Work (English)"),
        ("empty", 5, "[Only credits] (Chinese)"),
        ("vol1", 6, "[Circle] Long Story (Vol.1) (Original) [Chinese]"),
        ("vol2", 7, "[Circle] Long Story (Vol.2) (Original) [Chinese]"),
        ("mid", 8, "[Circle] Story (Side A) Extra"),
        ("mid2", 9, "[Circle] Story (Side B) Extra"),
        ("untitled-a", 10, "[A] 無題"),
        ("untitled-b", 11, "[B] 無題"),
        ("short", 12, "無題 [Chinese]"),
        ("digits", 13, "[Circle] 1 (2)"),
    ]:
        store.set_binding(book_id, gid, "tok")
        store.set_cached(gid, {"title_jpn": title, "title": "ignored", "rating": 4.84}, 1)
    values = store.ratings_payload()
    assert values["jp"]["w"] == values["zh"]["w"] == values["dl"]["w"] == "t:circle(artist)|samework"
    assert values["other"]["w"] != values["jp"]["w"]
    assert "w" not in values["empty"]
    assert values["vol1"]["w"] != values["vol2"]["w"]
    assert values["mid"]["w"] != values["mid2"]["w"]
    assert values["untitled-a"]["w"] != values["untitled-b"]["w"]
    assert "w" not in values["short"]
    assert "w" not in values["digits"]


def test_dlsite_id_is_second_key_and_title_fallback(tmp_path):
    store = Store(str(tmp_path / "dl-works.sqlite"))
    for book_id, gid in [("jp", 1), ("zh", 2)]:
        store.set_binding(book_id, gid, "tok")
        store.set_cached(gid, {"title": "Different translated titles " + book_id, "rating": 4.84}, 1)
        store.set_ext_binding(book_id, "dlsite", "RJ12345")
    store.set_ext_binding("other", "dlsite", "RJ99999")
    store.set_binding("fallback", 3, "tok")
    store.set_cached(3, {"title": "［Circle］ Title （Language）", "rating": 4}, 1)
    store.set_binding("no-data", 4, "tok")
    values = store.ratings_payload()
    assert values["jp"]["w2"] == values["zh"]["w2"] == "dl:RJ12345"
    assert values["jp"]["w"] != values["zh"]["w"]
    assert values["other"] == {"w2": "dl:RJ99999"}
    assert values["fallback"]["w"] == "t:circle|title"
    assert "no-data" not in values


def test_ratings_omits_missing_fields(tmp_path):
    old = main.store
    store = Store(str(tmp_path / "ratings-empty.sqlite"))
    store.set_binding("b1", 1, "tok")
    main.store = store
    try:
        response = TestClient(main.app).get("/api/ratings")
        assert response.status_code == 200 and response.json() == {}
    finally:
        main.store = old
