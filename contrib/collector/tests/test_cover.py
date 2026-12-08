"""封面比对：全部走生产路径 ``CoverMatcher.compare``（不再有第二份裁决实现）。"""
import io
import os

import pytest
from PIL import Image, ImageDraw

from app import cover as cover_mod
from app.cover import CoverImageError, CoverMatcher, distance, image_hash, valid_book_id
from app.store import Store

BOOK = "book0001"


def _png(size=(64, 96), *, variant=0):
    image = Image.new("RGB", size, (245, 245, 245))
    draw = ImageDraw.Draw(image)
    draw.rectangle((8, 8, size[0] - 9, size[1] - 9), fill=(30, 80, 160))
    if variant:
        draw.rectangle((0, 0, size[0] - 1, size[1] - 1), fill=(245, 245, 245))
        for y in range(0, size[1], 8):
            for x in range(0, size[0], 8):
                if (x // 8 + y // 8) % 2:
                    draw.rectangle((x, y, min(size[0] - 1, x + 7), min(size[1] - 1, y + 7)), fill=(220, 50, 60))
    out = io.BytesIO()
    image.save(out, format="PNG")
    return out.getvalue()


class Resp:
    def __init__(self, content=b"", status=200):
        self.content, self.status_code = content, status


class Http:
    """没有 stream 属性的假 Komga 客户端（走 .get 分支）。"""
    def __init__(self, content=b"", status=200):
        self.content, self.status, self.calls = content, status, []

    def get(self, url, **kwargs):
        self.calls.append(url)
        return Resp(self.content, self.status)


class Proxy:
    def __init__(self, images):
        self.images, self.calls = images, []

    def get(self, url):
        self.calls.append(url)
        value = self.images[url]
        if isinstance(value, Exception):
            raise value
        return value, "image/png"


@pytest.fixture
def store(tmp_path):
    return Store(str(tmp_path / "c.sqlite"))


@pytest.fixture(autouse=True)
def key(monkeypatch):
    monkeypatch.setenv("KOMGA_API_KEY", os.urandom(8).hex())


def cand(gid, url=None, **extra):
    return {"gid": gid, "thumb": url or f"https://ehgt.org/{gid}", "tags": [], **extra}


def test_same_cover_different_dimensions_and_jpeg_is_close():
    resized = Image.open(io.BytesIO(_png())).resize((130, 195))
    out = io.BytesIO()
    resized.save(out, format="JPEG", quality=82)
    assert distance(_png(), out.getvalue()) <= 10


def test_unique_cover_binds_with_distance(store):
    local = _png()
    m = CoverMatcher(store, Proxy({"https://ehgt.org/1": local, "https://ehgt.org/2": _png(variant=1)}), http_client=Http(local))
    best, evidence, method = m.compare(BOOK, [cand(1), cand(2)])
    assert best["gid"] == 1 and method == "cover" and evidence["distance"] == 0 and evidence["errors"] == 0


def test_different_cover_does_not_bind(store):
    m = CoverMatcher(store, Proxy({"https://ehgt.org/1": _png(variant=1)}), http_client=Http(_png()))
    best, evidence, _ = m.compare(BOOK, [cand(1)])
    assert best is None and evidence["reason"] == "over_threshold"


def test_two_similar_candidates_need_margin(store):
    local = _png()
    almost = Image.open(io.BytesIO(local)).convert("RGB")
    ImageDraw.Draw(almost).point((20, 20), fill=(31, 81, 161))
    out = io.BytesIO(); almost.save(out, format="PNG")
    m = CoverMatcher(store, Proxy({"https://ehgt.org/1": local, "https://ehgt.org/2": out.getvalue()}), http_client=Http(local))
    best, evidence, _ = m.compare(BOOK, [cand(1), cand(2)])
    assert best is None and evidence["reason"] == "insufficient_margin"


def test_any_candidate_error_means_undecided_even_with_one_good_match(store):
    local = _png()
    http = Http(local)
    # 第二张取图失败：即使第一张完全一致也不能绑定
    m = CoverMatcher(store, Proxy({"https://ehgt.org/1": local, "https://ehgt.org/2": RuntimeError("x")}), http_client=http)
    best, evidence, _ = m.compare(BOOK, [cand(1), cand(2)])
    assert best is None and evidence["reason"] == "unavailable" and evidence["errors"] == 1
    # 缺缩略图也算错误；单候选 + 错误 ⇒ 不走单候选捷径
    m2 = CoverMatcher(store, Proxy({}), http_client=http)
    assert m2.compare("book0002", [{"gid": 9, "tags": []}])[0] is None
    # 解码失败也算错误
    m3 = CoverMatcher(store, Proxy({"https://ehgt.org/1": b"junk", "https://ehgt.org/2": local}), http_client=http)
    assert m3.compare("book0003", [cand(1), cand(2)])[0] is None


def test_transient_verdict_uses_short_ttl_and_real_mismatch_uses_long(store):
    local = _png()
    flaky = {"https://ehgt.org/1": RuntimeError("boom")}
    m = CoverMatcher(store, Proxy(flaky), http_client=Http(local))
    m.compare(BOOK, [cand(1)])  # 瞬时失败
    m_ok = CoverMatcher(store, Proxy({"https://ehgt.org/2": _png(variant=1)}), http_client=Http(local))
    m_ok.compare("book0002", [cand(2)])  # 比对过且不匹配
    assert m.has_verdict(BOOK, [cand(1)]) is True
    # 把两条结果都推到 2 小时前：瞬时的（TTL 3600）过期，真实不匹配的（TTL 30 天）仍有效
    store._conn.execute("UPDATE cover_attempts SET updated_at = updated_at - 7200")
    store._conn.commit()
    assert m.has_verdict(BOOK, [cand(1)]) is False
    assert m.has_verdict("book0002", [cand(2)]) is True


def test_komga_failures_are_transient_misses(store):
    for status in (401, 503):
        http = Http(b"", status)
        m = CoverMatcher(store, Proxy({}), http_client=http)
        best, evidence, _ = m.compare(f"book{status}", [cand(1)])
        assert best is None and evidence["reason"] == "local_unavailable"
    assert store.get_cover_attempt("book401", CoverMatcher.fingerprint([cand(1)], None, False), 99999)["transient"] is True


def test_language_and_ai_protection(store):
    local = _png()
    http = Http(local)
    proxy = Proxy({f"https://ehgt.org/{g}": local for g in (1, 2, 3, 4)})
    m = CoverMatcher(store, proxy, http_client=http)
    ai = cand(3, tags=["other:ai generated"])
    assert m.compare("book0003", [ai])[0] is None  # AI 冲突不靠封面放行
    # 存档候选没有 tags，AI 冲突写在 evidence.ai 里
    assert m.compare("book0004", [cand(4, evidence={"ai": -0.2})])[0] is None
    jp = cand(1, tags=["language:japanese"])
    best, _, method = m.compare("book0001", [jp], language="chinese")
    assert best is jp and method == "cover_other_language"
    # 存档候选用 language 字段
    best, _, method = m.compare("book0002", [cand(2, language="english")], language="chinese")
    assert method == "cover_other_language"


def test_bad_local_image_is_nonfatal(store):
    m = CoverMatcher(store, Proxy({"https://ehgt.org/1": _png()}), http_client=Http(b"not-an-image"))
    assert m.compare(BOOK, [cand(1)])[0] is None


def test_pixel_cap_rejects_before_decode():
    big = io.BytesIO()
    Image.new("L", (6000, 5000)).save(big, format="PNG")  # 30 MP，但文件很小
    with pytest.raises(CoverImageError):
        image_hash(big.getvalue())


def test_large_jpeg_is_downsampled_and_hashes():
    img = Image.open(io.BytesIO(_png((64, 96)))).resize((3000, 4500))
    out = io.BytesIO(); img.save(out, format="JPEG", quality=70)
    assert distance(out.getvalue(), _png()) <= 10


class StreamHttp:
    def __init__(self, chunks):
        self.chunks, self.consumed = chunks, 0

    def stream(self, method, url, **kwargs):
        outer = self

        class Ctx:
            def __enter__(self_inner):
                r = type("R", (), {})()
                r.status_code, r.headers = 200, {}
                def gen():
                    for c in outer.chunks:
                        outer.consumed += 1
                        yield c
                r.iter_bytes = gen
                return r
            def __exit__(self_inner, *a): return False
        return Ctx()


def test_komga_thumbnail_is_capped_at_5mb_and_aborted(store):
    http = StreamHttp(iter([b"x" * (1024 * 1024)] * 50))
    m = CoverMatcher(store, Proxy({}), http_client=http)
    assert m._local_bytes(BOOK) is None
    assert http.consumed <= 6  # 5 MB 上限，超出立即中止，没有读完 50 MB


def test_komga_stream_ok_returns_bytearray_without_copy(store):
    data = _png()
    m = CoverMatcher(store, Proxy({}), http_client=StreamHttp([data[:10], data[10:]]))
    raw = m._local_bytes(BOOK)
    assert isinstance(raw, bytearray) and bytes(raw) == data


@pytest.mark.parametrize("bad", ["", "ab", "../etc/passwd", "a/b", "x" * 33, "book 001"])
def test_invalid_book_id_never_builds_a_komga_request(store, bad):
    http = Http(_png())
    m = CoverMatcher(store, Proxy({}), http_client=http)
    assert valid_book_id(bad) is False
    assert m.compare(bad, [cand(1)])[0] is None and http.calls == []


def test_without_key_no_komga_call(store, monkeypatch):
    monkeypatch.delenv("KOMGA_API_KEY", raising=False)
    http = Http(_png())
    assert CoverMatcher(store, Proxy({}), http_client=http).compare(BOOK, [cand(1)])[0] is None
    assert http.calls == []
