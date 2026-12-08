import httpx
import pytest
from urllib.parse import unquote

from app.display_title import definitely_chinese, pick
from app.store import Store
from app.title_mt import TitleMtService
import app.title_mt as mt


@pytest.fixture(autouse=True)
def fast_mt(monkeypatch):
    """不真的睡眠、不退避；默认开启机翻。"""
    monkeypatch.setattr(mt, "TITLE_MT", "google")
    monkeypatch.setattr(mt, "TITLE_MT_INTERVAL", 0.0)
    monkeypatch.setattr(mt, "TITLE_MT_BACKOFF_BASE", 0)
    monkeypatch.setattr(mt.time, "sleep", lambda *_: None)


class FakeTranslate:
    def __init__(self, values=None, fail=False):
        self.values = values or {}
        self.fail = fail
        self.calls = []

    def get(self, url):
        self.calls.append(url)
        if self.fail:
            raise httpx.ConnectError("offline")
        decoded = unquote(url)
        text = next((v for k, v in self.values.items() if k in decoded), "same")
        return httpx.Response(200, json=[[[text, ""]]])


def attempt(store, book_id, title):
    store.set_attempt(book_id, {"reason": "needs_review", "titles": [title]})


def test_mt_translation_and_collection_rules(tmp_path):
    store = Store(str(tmp_path / "mt.sqlite"))
    attempt(store, "ok", "[A] Romaji Title")
    attempt(store, "skip1", "[白鳥] 作品集")
    attempt(store, "skip2", "Pixiv Fanbox 2024.05")
    attempt(store, "sum", "夏の思い出 総集編")
    attempt(store, "cg", "○○学園 CG集 完全版")
    attempt(store, "cg2", "学園 CG集")
    fake = FakeTranslate({"Romaji": "罗马字标题", "夏の": "夏日回忆", "○○学園": "某某学园", "学園": "学园"})
    svc = TitleMtService(store, fake)
    assert svc.run_batch(10) == 2
    assert store.get_display_title("ok")["source"] == "mt"
    assert store.get_mt_status("skip1")["status"] == "skipped"
    assert store.get_mt_status("skip2")["status"] == "skipped"
    assert store.get_mt_status("sum")["status"] == "translated"
    # 全汉字、没有假名：看着就是中文，不翻（用户 2026-10-01 决定）
    assert store.get_mt_status("cg")["status"] == "skipped"
    assert store.get_mt_status("cg2")["status"] == "skipped"


def test_kanji_only_titles_are_not_translated(tmp_path):
    """全汉字（无假名）的标题读得懂，不机翻；带假名的才翻。"""
    store = Store(str(tmp_path / "amb.sqlite"))
    store.register_books([
        {"id": "a", "name": "淫乱教師", "pages": 1},
        {"id": "b", "name": "人妻", "pages": 1},
        {"id": "c", "name": "我的妹妹不可能这么可爱", "pages": 1},
        {"id": "d", "name": "人妻のひみつ", "pages": 1},
    ])
    fake = FakeTranslate({"人妻のひみつ": "人妻的秘密"})
    svc = TitleMtService(store, fake)
    svc.run_batch(10)
    assert len(fake.calls) == 1
    for tid in ("a", "b", "c"):
        assert store.get_mt_status(tid)["status"] == "skipped"
        assert store.get_display_title(tid) is None
    assert store.get_display_title("d") == {"zh": "人妻的秘密", "source": "mt"} or store.get_display_title("d")["zh"] == "人妻的秘密"


def test_local_chinese_never_suppresses_other_sources():
    got = pick(ehentai={"title": "Gakuen | 催眠学园 CG 集 [Chinese]"}, local_titles=["催眠学園 CG集"])
    assert got == {"zh": "催眠学园 CG 集", "source": "ehentai"}
    # 候选与本地正标题相同才被压制
    assert pick(ehentai={"title": "x | 催眠学園CG集 [Chinese]"}, local_titles=["催眠学園 CG集"]) is None


def test_mt_invalid_not_retried_and_pause(tmp_path):
    store = Store(str(tmp_path / "mt2.sqlite"))
    attempt(store, "bad", "Only English")
    fake = FakeTranslate()
    svc = TitleMtService(store, fake)
    assert svc.run_batch(1) == 0
    assert svc.run_batch(1) == 0
    assert len(fake.calls) == 1
    store2 = Store(str(tmp_path / "mt3.sqlite"))
    for i in range(5):
        attempt(store2, f"f{i}", f"Failure {i}")
    failing = FakeTranslate(fail=True)
    svc2 = TitleMtService(store2, failing)
    for _ in range(5):
        svc2.run_batch(1)
    assert svc2.paused() and len(failing.calls) == 5


def test_poison_item_gives_up_and_does_not_block_queue(tmp_path):
    store = Store(str(tmp_path / "poison.sqlite"))
    attempt(store, "a", "Poison")
    attempt(store, "b", "Good Title")

    class Flaky(FakeTranslate):
        def get(self, url):
            if "Poison" in unquote(url):
                self.calls.append(url)
                raise httpx.ConnectError("boom")
            return super().get(url)

    fake = Flaky({"Good": "好标题"})
    svc = TitleMtService(store, fake)
    for _ in range(6):
        svc._consecutive_failures = 0  # 本测试只关心单条放弃，不触发全局暂停
        svc.run_batch(1)
    st = store.get_mt_status("a")
    assert st["status"] == "gave_up" and st["error_count"] == 3
    assert sum("Poison" in unquote(c) for c in fake.calls) == 3
    assert store.get_mt_status("b")["status"] == "translated"
    # 原文变化后重新评估
    attempt(store, "a", "Poison Fixed")
    assert store.get_mt_status("a") is None


def test_terminal_rows_not_rewritten(tmp_path):
    store = Store(str(tmp_path / "noop.sqlite"))
    attempt(store, "s", "Pixiv Fanbox 2024.05")
    svc = TitleMtService(store, FakeTranslate())
    svc.run_batch(5)
    t0 = store.get_mt_status("s")["updated_at"]
    store._conn.execute("UPDATE mt_status SET updated_at = 1 WHERE target_id='s'")
    svc.run_batch(5)
    assert store.get_mt_status("s")["updated_at"] == 1 and t0 != 1
    assert svc.idle is True


def test_mt_off_never_requests(monkeypatch, tmp_path):
    for value in ("off", "false", "0", "none", "no"):
        store = Store(str(tmp_path / f"off-{value}.sqlite"))
        attempt(store, "b", "Romaji")
        fake = FakeTranslate({"Romaji": "罗马字"})
        monkeypatch.setattr(mt, "TITLE_MT", value)
        assert TitleMtService(store, fake).run_batch(1) == 0
        assert fake.calls == []


def test_drop_kanji_only_removes_old_translations(tmp_path):
    store = Store(str(tmp_path / "drop.sqlite"))
    store.register_books([{"id": "a", "name": "淫乱教師", "pages": 1}, {"id": "d", "name": "人妻のひみつ", "pages": 1}])
    store.set_display_title("a", "book", "淫乱教师", "mt")
    store.set_mt_status("a", "translated", "淫乱教師", zh="淫乱教师")
    store.set_display_title("d", "book", "人妻的秘密", "mt")
    store.set_mt_status("d", "translated", "人妻のひみつ", zh="人妻的秘密")
    svc = TitleMtService(store, FakeTranslate({}))
    assert svc.drop_kanji_only() == 1
    assert store.get_display_title("a") is None
    assert store.get_mt_status("a")["status"] == "skipped"
    assert store.get_display_title("d")["zh"] == "人妻的秘密"
