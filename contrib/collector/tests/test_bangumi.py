import pytest

from app.bangumi import BangumiError, format_subject, score_subject, series_query
from app.bangumi_service import BangumiService, parse_subject_ref
from app.store import Store


def subj(sid, name, name_cn="", platform="漫画", series=True, aliases=()):
    infobox = [{"key": "中文名", "value": name_cn}, {"key": "原作", "value": "作者A"}, {"key": "出版社", "value": "小学館"}]
    if aliases:
        infobox.append({"key": "别名", "value": [{"v": a} for a in aliases]})
    return {"id": sid, "name": name, "name_cn": name_cn, "platform": platform, "series": series,
            "infobox": infobox, "rating": {"score": 8, "total": 100, "rank": 5}, "tags": [{"name": "奇幻", "count": 9}],
            "summary": "a\r\nb", "images": {"large": "L"}, "type": 1}


@pytest.mark.parametrize("title,expected", [
    ("葬送のフリーレン 第01巻", "葬送のフリーレン"),
    ("[山田鐘人×アベツカサ] 葬送のフリーレン Vol.3", "葬送のフリーレン"),
    ("海贼王 第100卷", "海贼王"),
    ("Chainsaw Man v02", "Chainsaw Man"),
    ("间谍过家家", "间谍过家家"),
])
def test_series_query(title, expected):
    assert series_query(title) == expected


def test_novel_and_artbook_penalized():
    titles = ["葬送のフリーレン"]
    manga, _ = score_subject(titles, subj(1, "葬送のフリーレン"))
    artbook, ev = score_subject(titles, subj(2, "葬送のフリーレン", platform="画集", series=False))
    assert manga > artbook and ev["platform"] < 0


def test_alias_matches():
    s, _ = score_subject(["海贼王"], subj(1, "ONE PIECE", "航海王", aliases=["海贼王"]))
    assert s >= 0.8


def test_format_subject():
    f = format_subject(subj(1, "X", "中文X", aliases=["别名1"]))
    assert f["title_cn"] == "中文X" and f["aliases"] == ["别名1"]
    assert f["authors"] == [{"name": "作者A", "role": "原作"}]
    assert f["publisher"] == "小学館" and f["summary"] == "a\nb" and f["rank"] == 5


def test_parse_subject_ref():
    assert parse_subject_ref("https://bgm.tv/subject/305429") == 305429
    assert parse_subject_ref("305429") == 305429
    with pytest.raises(ValueError):
        parse_subject_ref("abc")


class FakeBgm:
    def __init__(self, results, fail=False):
        self.results, self.fail = results, fail

    def search(self, q, limit=10):
        if self.fail:
            raise BangumiError("down")
        return self.results.get(q, [])

    def subject(self, sid):
        if self.fail:
            raise BangumiError("down")
        return next(s for v in self.results.values() for s in v if s["id"] == sid)


def test_service_auto_bind_and_stale_fallback(tmp_path):
    store = Store(str(tmp_path / "db.sqlite"))
    svc = BangumiService(store, FakeBgm({"葬送のフリーレン": [subj(9, "葬送のフリーレン", "葬送的芙莉莲")]}))
    out = svc.match("s1", ["葬送のフリーレン 第01巻"])
    assert out["matched"] and out["id"] == 9 and out["bind_method"] == "auto"
    svc.client = FakeBgm({}, fail=True)
    out = svc.get("s1", force=True)
    assert out["matched"] and out["stale"] and out["error"] == "down"


def test_service_no_false_bind(tmp_path):
    store = Store(str(tmp_path / "db.sqlite"))
    svc = BangumiService(store, FakeBgm({"海贼王": [subj(1, "海賊王の求婚", platform="小说")]}))
    out = svc.match("s1", ["海贼王"])
    assert not out["matched"] and store.get_ext_binding("s1", "bangumi") is None
