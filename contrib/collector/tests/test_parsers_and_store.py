import sqlite3
from pathlib import Path

from app.ehentai import parse_gallery_page, parse_search_results
from app.store import Store
from app.tagdb import parse_db

FIX = Path(__file__).parent / "fixtures"


def test_gallery_page_stats_and_comments():
    page = parse_gallery_page((FIX / "gallery.html").read_text())
    # v1 用 "by N votes" 正则，页面上根本没有这段文字 → 永远 None
    assert page["stats"] == {"favorited_count": 422, "rating_count": 39, "rating_avg": 4.5}
    assert len(page["comments"]) == 2
    up, normal = page["comments"]
    assert up["uploader"] and up["score"] is None
    assert normal["score"] == "+6" and normal["user"] == "mock_ink_reader" and normal["text"] == "最喜欢雾港站的那张插图。"


def test_search_results_dedup():
    html = '''<a href="https://e-hentai.org/g/1/abcdef0123/">x</a><a href="https://e-hentai.org/g/1/abcdef0123/">y</a>
              <a href="https://exhentai.org/g/2/0123456789/">z</a>'''
    assert parse_search_results(html) == [(1, "abcdef0123"), (2, "0123456789")]


def test_v1_database_migrates(tmp_path):
    db = tmp_path / "ehentai.sqlite"
    c = sqlite3.connect(db)
    c.executescript("""
        CREATE TABLE bindings (book_id TEXT PRIMARY KEY, gid INTEGER NOT NULL, token TEXT NOT NULL,
                               created_at INTEGER, updated_at INTEGER);
        CREATE TABLE tag_dict (value_en TEXT PRIMARY KEY, value_zh TEXT NOT NULL);
        INSERT INTO bindings VALUES ('book1', 123, 'abcdef0123', 1, 1);
        INSERT INTO tag_dict VALUES ('translated', '中文翻译');   -- v1 种子，应删除
        INSERT INTO tag_dict VALUES ('my tag', '我的标签');       -- 用户手加，应保留
    """)
    c.commit()
    c.close()

    s = Store(str(db))
    b = s.get_binding("book1")
    assert (b["gid"], b["token"], b["score"], b["evidence"]) == (123, "abcdef0123", None, None)
    assert s.translate("language", "translated") is None
    assert s.translate("other", "my tag") == "我的标签"


def test_tag_translation_is_namespaced(tmp_path):
    s = Store(str(tmp_path / "t.sqlite"))
    payload = {"head": {"sha": "abc123"}, "data": [
        {"namespace": "rows", "data": {"female": {"name": "女性"}}},
        {"namespace": "female", "data": {"glasses": {"name": "眼镜"}}},
        {"namespace": "other", "data": {"ai generated": {"name": "![](x.png)AI生成"}}},
    ]}
    rows, _, version = parse_db(payload)
    s.replace_tag_db(rows, version)
    assert s.translate("female", "glasses") == "眼镜"
    assert s.translate("male", "glasses") is None
    assert s.translate("other", "ai generated") == "AI生成"
    s.set_override("other:ai generated", "AI 生成")
    assert s.translate("other", "ai generated") == "AI 生成"
