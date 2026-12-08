from fastapi.testclient import TestClient

from app import main
from app.store import Store


def test_register_books_deduplicates_and_limits(tmp_path):
    old = main.store
    main.store = Store(str(tmp_path / "known.sqlite"))
    try:
        client = TestClient(main.app)
        body = {"books": [{"id": "b1", "name": "[A] Romaji", "pages": 12}, {"id": "b1", "name": "[A] Romaji", "pages": 12}]}
        assert client.post("/api/books/register", json=body).json() == {"registered": 1, "skipped": 0}
        assert client.post("/api/books/register", json=body).json() == {"registered": 0, "skipped": 0}
        assert main.store._conn.execute("SELECT name FROM known_books WHERE book_id='b1'").fetchone()[0] == "[A] Romaji"
        assert client.post("/api/books/register", json={"books": [{"id": "b1", "name": "x" * 501}, {"id": "b2", "name": "  "}, {"id": "b3", "name": "ok"}]}).json() == {"registered": 1, "skipped": 2}
        assert client.post("/api/books/register", json={"books": [{"id": str(i), "name": "x"} for i in range(201)]}).status_code == 400
    finally:
        main.store = old


def test_register_does_not_create_match_attempt(tmp_path):
    store = Store(str(tmp_path / "known2.sqlite"))
    assert store.register_books([{"id": "b1", "name": "[A] Romaji", "pages": 2}]) == 1
    assert store.get_attempt("b1") is None
    assert store.get_seen_titles("b1") == ["[A] Romaji"]


def _derived_client(tmp_path):
    from app import main as m
    m.store = Store(str(tmp_path / "d.sqlite"))
    return m, TestClient(m.app)


def test_derived_series_single_book_two_books_bangumi_and_etag(tmp_path):
    old = main.store
    try:
        m, client = _derived_client(tmp_path)
        etag0 = client.get("/api/display-titles").headers["etag"]
        client.post("/api/books/register", json={"books": [
            {"id": "b1", "name": "[A] Romaji", "seriesId": "s1"},
            {"id": "b2", "name": "[A] Other", "seriesId": "s2"},
            {"id": "b3", "name": "[A] Other2", "seriesId": "s2"},
        ]})
        for b in ("b1", "b2", "b3"):
            m.store.set_display_title(b, "book", "译名" + b, "manual")
        r = client.get("/api/display-titles")
        assert r.headers["etag"] != etag0
        series = r.json()["series"]
        assert series["s1"] == {"zh": "译名b1", "source": "manual", "via_book": "b1"}
        assert "s2" not in series  # 两本书共享系列：不派生
        hits = client.get("/api/display-titles/search", params={"q": "b1"}).json()
        assert any(h["kind"] == "series" and h["target_id"] == "s1" for h in hits)
        # Bangumi / manual 系列名优先
        m.store.set_display_title("s1", "series", "系列名", "bangumi")
        assert client.get("/api/display-titles").json()["series"]["s1"] == {"zh": "系列名", "source": "bangumi"}
    finally:
        main.store = old


def test_series_id_only_update_does_not_recompute(tmp_path):
    store = Store(str(tmp_path / "s.sqlite"))
    store.register_books([{"id": "b1", "name": "[A] Romaji", "pages": 2}])
    store.set_display_title("b1", "book", "译", "mt")
    store.register_books([{"id": "b1", "name": "[A] Romaji", "pages": 2, "series_id": "s1"}])
    assert store._conn.execute("SELECT series_id FROM known_books WHERE book_id='b1'").fetchone()[0] == "s1"
    assert store.get_display_title("b1", "book")["zh"] == "译"


def test_bulk_registration_keeps_seen_at_and_backdates_new_rows(tmp_path):
    old = main.store
    main.store = Store(str(tmp_path / "bulk.sqlite"))
    try:
        client = TestClient(main.app)
        store = main.store
        # 浏览登记：新行 seen_at = now
        client.post("/api/books/register", json={"books": [{"id": "browsed", "name": "[A] One", "pages": 1}]})
        seen = store.known_book("browsed")["seen_at"]
        store._conn.execute("UPDATE known_books SET seen_at = ? WHERE book_id='browsed'", (seen - 1000,))
        store._conn.commit()
        body = {"bulk": True, "books": [
            {"id": "browsed", "name": "[A] One", "pages": 1},          # 已有：保持 seen_at
            {"id": "renamed", "name": "[A] Two", "pages": 1},
            {"id": "fresh", "name": "[A] Three", "pages": 1},          # 新行：now - 30 天
        ]}
        client.post("/api/books/register", json={"books": [{"id": "renamed", "name": "[A] Old", "pages": 1}]})
        r_seen = store.known_book("renamed")["seen_at"]
        client.post("/api/books/register", json=body)
        assert store.known_book("browsed")["seen_at"] == seen - 1000
        assert store.known_book("renamed")["seen_at"] == r_seen and store.known_book("renamed")["name"] == "[A] Two"
        import time
        assert abs(store.known_book("fresh")["seen_at"] - (time.time() - 30 * 86400)) < 5
        # 浏览过的书排在批量登记的新书前面
        order = [b["book_id"] for b in store.idle_candidates(10)]
        assert order.index("renamed") < order.index("fresh")
        # 浏览时重新登记仍然刷新 seen_at
        client.post("/api/books/register", json={"books": [{"id": "browsed", "name": "[A] One", "pages": 1}]})
        assert store.known_book("browsed")["seen_at"] >= seen
    finally:
        main.store = old
