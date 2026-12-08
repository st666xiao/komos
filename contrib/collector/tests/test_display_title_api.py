import json

from fastapi.testclient import TestClient

from app import main


def test_display_title_api_etag_manual_and_search(tmp_path):
    from app.store import Store

    old = main.store
    main.store = Store(str(tmp_path / "api.sqlite"))
    try:
        client = TestClient(main.app)
        first = client.get("/api/display-titles")
        assert first.status_code == 200 and first.headers["etag"]
        assert client.get("/api/display-titles", headers={"If-None-Match": first.headers["etag"]}).status_code == 304
        assert client.put("/api/books/b1/display-title", json={"zh": "  中文书  "}).json()["display_title"]["source"] == "manual"
        assert client.put("/api/books/b1/display-title", json={"zh": "  "}).status_code == 400
        assert client.put("/api/books/b1/display-title", json={"zh": "x" * 201}).status_code == 400
        assert client.get("/api/display-titles/search", params={"q": "中"}).json()[0]["target_id"] == "b1"
        assert client.get("/api/display-titles/search", params={"q": "%"}).json() == []
        assert client.get("/api/display-titles/search", params={"q": "_"}).json() == []
        deleted = client.delete("/api/books/b1/display-title")
        assert deleted.json() == {"display_title": None}
    finally:
        main.store = old


def test_display_title_series_manual(tmp_path):
    from app.store import Store

    old = main.store
    main.store = Store(str(tmp_path / "series.sqlite"))
    try:
        client = TestClient(main.app)
        assert client.put("/api/series/s1/display-title", json={"zh": "系列中文"}).status_code == 200
        assert client.get("/api/display-titles").json()["series"]["s1"]["zh"] == "系列中文"
        assert client.delete("/api/series/s1/display-title").json() == {"display_title": None}
    finally:
        main.store = old


def test_unbind_responses_carry_fallback_display_title(tmp_path):
    from app.bangumi_service import BangumiService
    from app.dlsite_service import DlsiteService
    from app.service import ScraperService
    from app.store import Store

    store = Store(str(tmp_path / "unbind.sqlite"))
    store.set_display_title("b1", "book", "站内名", "ehentai")
    store.set_ext_binding("b1", "dlsite", "RJ1")
    store.set_source_cache("dlsite", "RJ1", {"title": "DL 中文名"}, 1)
    assert DlsiteService(store, None).unbind("b1") == {"matched": False, "display_title": store.display_title_value("b1")}
    assert ScraperService(store, None).unbind("nobody") == {"matched": False, "display_title": None}
    assert BangumiService(store, None).unbind("s1") == {"matched": False, "display_title": None}


def test_mt_run_returns_immediately_with_counts():
    client = TestClient(main.app)
    body = client.post("/api/display-titles/mt/run").json()
    assert body["started"] is True and "pending" in body and "paused" in body
