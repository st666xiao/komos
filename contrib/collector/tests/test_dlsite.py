from pathlib import Path

from app.dlsite import DlsiteError, keyword_path, find_workno, format_product, parse_search, score_work, work_core
from app.dlsite_service import DlsiteService, parse_work_ref
from app.store import Store

FIX = Path(__file__).parent / "fixtures"
BOOK = "(C108) [霧灯工房 (みすと)] 星屑旅行記Ver.5.0 ナタ編 (原神) [中国翻訳]"


def work(workno, title, maker="霧灯工房", authors=("みすと（MS-1）",), wt="MNG"):
    return {"workno": workno, "title": title, "maker": maker, "authors": list(authors), "work_type": wt}


def test_find_workno():
    assert find_workno(["[RJ01701359] 星屑旅行記"]) == "RJ01701359"
    assert find_workno(["foo rj123456 bar"]) == "RJ123456"
    assert find_workno(["no code", "ABRJ123456"]) is None
    assert parse_work_ref("https://www.dlsite.com/maniax/work/=/product_id/RJ01701359.html") == "RJ01701359"


def test_parse_search_fixture():
    items = parse_search((FIX / "dlsite_search.html").read_text())
    assert [i["workno"] for i in items] == ["RJ01701359", "RJ01305648"]
    assert items[0]["maker"] == "霧灯工房" and items[0]["work_type"] == "MNG"


def test_work_core_strips_promo_brackets():
    assert work_core("【耳かき・吐息】ねこぐらし。異世界転生篇【CV:佐倉綾音】") == "ねこぐらし。異世界転生篇"


def test_version_number_decides():
    right, _ = score_work([BOOK], ["霧灯工房", "みすと"], work("RJ1", "星屑旅行記Ver.5.0 ナタ編"))
    wrong, ev = score_work([BOOK], ["霧灯工房", "みすと"], work("RJ2", "星屑旅行記Ver.3.0 スメール編"))
    assert right >= 0.8 and wrong < 0.8 and ev["numbers"] < 0


def test_voice_work_penalized_and_romaji_not_conflict():
    s, ev = score_work(["星屑旅行記"], [], work("RJ1", "星屑旅行記", wt="SOU"))
    assert ev["work_type"] < 0
    _, ev = score_work(["[Panda no Kanzume] 星屑旅行記"], ["Panda no Kanzume"], work("RJ1", "星屑旅行記"))
    assert "names" not in ev


def test_format_product():
    raw = {"product": {"workno": "RJ1", "work_name": "T", "maker_name": "C", "regist_date": "2024-01-02 00:00:00",
                       "age_category": 3, "intro_s": "a", "genres": [{"name": "搞笑"}], "series_name": "S",
                       "creaters": {"created_by": [{"name": "A"}]}, "image_main": {"url": "//img/x.jpg"}, "work_type": "MNG"},
           "stats": {"rate_average_2dp": 4.8, "rate_count": 11, "dl_count": 438}}
    f = format_product(raw)
    assert f["date"] == "2024-01-02" and f["age"] == "R18" and f["cover"] == "https://img/x.jpg"
    assert f["authors"] == [{"name": "A", "role": "作者"}] and f["genres"] == ["搞笑"] and f["rating_count"] == 11


class FakeDl:
    def __init__(self, results, fail=False):
        self.results, self.fail, self.searches = results, fail, []

    def search(self, q, floor="maniax"):
        self.searches.append(q)
        if self.fail:
            raise DlsiteError("down")
        return self.results.get(q, []) if floor == "maniax" else []

    def product(self, workno):
        if self.fail:
            raise DlsiteError("down")
        return {"product": {"workno": workno, "work_name": "X", "work_type": "MNG"}, "stats": {}}


def test_workno_in_title_binds_without_search(tmp_path):
    svc = DlsiteService(Store(str(tmp_path / "d.sqlite")), FakeDl({}))
    out = svc.match("b1", ["[RJ01701359] whatever"])
    assert out["matched"] and out["workno"] == "RJ01701359" and svc.client.searches == []


def test_borrows_eh_japanese_title(tmp_path):
    store = Store(str(tmp_path / "d.sqlite"))
    store.set_binding("b1", 1, "0123456789")
    store.set_cached(1, {"gid": 1, "title_jpn": BOOK, "title": "[Panda no Kanzume (Nain)] Tabibito Haibokuki Ver.5.0"}, 0)
    fake = FakeDl({"星屑旅行記Ver.5.0 ナタ編": [work("RJ01701359", "星屑旅行記Ver.5.0 ナタ編")]})
    svc = DlsiteService(store, fake)
    # 书名是中文译名，DLsite 搜不到；靠 E-Hentai 日文标题找到
    out = svc.match("b1", ["[熊猫罐头 (みすと)] 旅人败北记5.0 纳塔篇 [中国翻訳]"])
    assert out["matched"] and out["workno"] == "RJ01701359"


def test_keyword_path_uses_plus():
    assert keyword_path("星屑旅行記Ver.5.0  ナタ編") == "%E6%98%9F%E5%B1%91%E6%97%85%E8%A1%8C%E8%A8%98Ver.5.0+%E3%83%8A%E3%82%BF%E7%B7%A8"
