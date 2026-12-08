"""中文显示名规则和缓存重算（完全离线）。"""
import time

from app.display_title import pick, zh_from_dlsite, zh_from_ehentai
from app.store import Store


def test_ehentai_pipe_accepts_only_hanzi_without_kana():
    assert zh_from_ehentai({"title": "Houjou Reina no Kyouji | 豐饒玲奈的驕傲。 [Chinese]"}) == "豐饒玲奈的驕傲。"
    assert zh_from_ehentai({"title": "Foo | ほうじょう [Chinese]"}) is None
    assert zh_from_ehentai({"title": "Foo | English [Chinese]"}) is None


def test_dlsite_version_prefix_and_priority():
    assert zh_from_dlsite({"title": "【日文版】我被分派到了性处理课～研修篇～"}) == "我被分派到了性处理课～研修篇～"
    assert pick(manual={"zh": "手动名"}, dlsite={"title": "日文中文名"}) == {"zh": "手动名", "source": "manual"}


def test_store_manual_survives_refresh_and_unbind_falls_back(tmp_path):
    store = Store(str(tmp_path / "titles.sqlite"))
    now = int(time.time())
    store.set_seen_titles("b1", "book", ["[A] Original"])
    store.set_binding("b1", 1, "0123456789")
    store.set_cached(1, {"gid": 1, "title": "Original | 站内中文 [Chinese]"}, now)
    assert store.get_display_title("b1")["source"] == "ehentai"
    store.set_ext_binding("b1", "dlsite", "RJ1")
    store.set_source_cache("dlsite", "RJ1", {"title": "【日文版】DL 中文名"}, now)
    assert store.get_display_title("b1")["source"] == "dlsite"
    store.set_display_title("b1", "book", "用户译名", "manual")
    store.set_cached(1, {"gid": 1, "title": "Original | 新中文 [Chinese]"}, now)
    assert store.get_display_title("b1")["zh"] == "用户译名"
    store.unbind_ext("b1", "dlsite")
    assert store.get_display_title("b1")["zh"] == "用户译名"
    store.delete_display_title("b1", "book", manual_only=True)
    assert store.get_display_title("b1")["source"] == "ehentai"


def test_mt_survives_register_and_bind_unbind_cycle(tmp_path, monkeypatch):
    """R1 回归：登记 → 机翻 → 再登记，译名仍在；绑定覆盖后解绑回落到机翻值。"""
    import app.title_mt as mt
    store = Store(str(tmp_path / "r1.sqlite"))
    book = {"id": "b1", "name": "[A] Romaji Title", "pages": 3}
    store.register_books([book])

    class Fake:
        def get(self, url):
            import httpx
            return httpx.Response(200, json=[[["罗马字标题", ""]]])

    monkeypatch.setattr(mt, "TITLE_MT_INTERVAL", 0.0)
    assert mt.TitleMtService(store, Fake()).run_batch(5) == 1
    assert store.get_display_title("b1")["source"] == "mt"
    store.register_books([book])                      # 名字没变：不重算
    store.register_books([{**book, "pages": 4}])      # 仅页数变：不重算
    assert store.get_display_title("b1")["zh"] == "罗马字标题"
    store.set_binding("b1", 1, "0123456789")
    store.set_cached(1, {"gid": 1, "title": "Romaji Title | 站内中文 [Chinese]"}, int(time.time()))
    assert store.get_display_title("b1")["source"] == "ehentai"
    store.unbind("b1")
    assert store.get_display_title("b1") == {**store.get_display_title("b1"), "zh": "罗马字标题", "source": "mt"}
