import json

import pytest

from tools import motion_allow
from tests.test_motion import BOOK_OTHER, IN_OTHER, _client


@pytest.mark.parametrize("target, expected", [
    ("https://komga.example/komga/series/ABCDEF12?x=1", ("series", "ABCDEF12")),
    ("https://komga.example/komga/book/ABCDEF12/read?x=1#page", ("book", "ABCDEF12")),
    ("/komga/series/ABCDEF12", ("series", "ABCDEF12")),
    ("/book/ABCDEF12/read?x=1", ("book", "ABCDEF12")),
    ("ABCDEF12", ("id", "ABCDEF12")),
])
def test_link_prefixes_query_and_raw_ids(target, expected):
    assert motion_allow._path_target(target) == expected


class OfflineResponse:
    def __init__(self, response):
        self.status = response.status_code
        self.body = response.content

    def read(self):
        return self.body

    def __enter__(self):
        return self

    def __exit__(self, *args):
        pass


def wire_cli_to_production(client, monkeypatch):
    calls = []

    def local_request(request, timeout):
        path = request.full_url.removeprefix("http://offline.local")
        calls.append((request.get_method(), path))
        result = client.request(request.get_method(), path)
        if result.status_code >= 400:
            from io import BytesIO
            raise motion_allow.urllib.error.HTTPError(request.full_url, result.status_code,
                                                       "local error", {}, BytesIO(result.content))
        return OfflineResponse(result)

    monkeypatch.setattr(motion_allow.urllib.request, "urlopen", local_request)
    return calls


@pytest.mark.parametrize("target", [
    IN_OTHER, BOOK_OTHER, f"http://komga.example/komga/series/{IN_OTHER}?x=1",
    f"http://komga.example/komga/book/{BOOK_OTHER}/read?x=1",
])
def test_cli_add_remove_production_service(tmp_path, monkeypatch, capsys, target):
    client, _ = _client(tmp_path, monkeypatch)
    calls = wire_cli_to_production(client, monkeypatch)
    assert motion_allow.main(["--server", "http://offline.local", "add", target]) == 0
    assert f"已加入 {IN_OTHER}" in capsys.readouterr().out
    assert client.get("/api/motion/allow").json()[0]["id"] == IN_OTHER
    if target == BOOK_OTHER:
        assert calls[:2] == [("GET", f"/api/motion/series/{BOOK_OTHER}"),
                             ("GET", f"/api/motion/series-of-book/{BOOK_OTHER}")]
    assert motion_allow.main(["--server", "http://offline.local", "remove", target]) == 0
    assert f"已移除 {IN_OTHER}" in capsys.readouterr().out
    assert client.get("/api/motion/allow").json() == []


def test_cli_does_not_fallback_on_guard_denial(tmp_path, monkeypatch, capsys):
    client, _ = _client(tmp_path, monkeypatch)
    from app import main
    main.motion.eh_store.unbind(BOOK_OTHER)
    calls = wire_cli_to_production(client, monkeypatch)
    assert motion_allow.main(["--server", "http://offline.local", "add", IN_OTHER]) == 1
    output = capsys.readouterr().out
    assert "被拒" in output and "没有 E 站绑定" in output
    assert all("series-of-book" not in path for _, path in calls)


def test_cli_probe_errors_and_invalid_resolution_do_not_mutate(monkeypatch, capsys):
    client = motion_allow.Client("http://offline.local")
    calls = []

    def error(method, path):
        calls.append((method, path))
        raise motion_allow.ApiError(503, "service unavailable")

    monkeypatch.setattr(client, "request", error)
    assert motion_allow._mutate(client, "add", "ABCDEF12".split()) == 1
    assert calls == [("GET", "/api/motion/series/ABCDEF12")]
    assert "失败" in capsys.readouterr().out
    with pytest.raises(motion_allow.ApiError):
        client._resolved_id({"series_id": "../../bad"})
    with pytest.raises(ValueError, match="系列/书籍 ID"):
        motion_allow._path_target("bad")


def test_colorfulness_separates_gray_from_color():
    from io import BytesIO

    from PIL import Image

    from tools.motion_allow import colorfulness

    def jpeg(img):
        out = BytesIO()
        img.save(out, "JPEG")
        return out.getvalue()

    gray = Image.new("RGB", (64, 96))
    color = Image.new("RGB", (64, 96))
    for x in range(64):
        for y in range(96):
            v = (x * 4 + y * 2) % 256
            gray.putpixel((x, y), (v, v, v))
            color.putpixel((x, y), (v, 255 - v, (x * 9) % 256))
    assert colorfulness(jpeg(gray)) < 10 < 20 < colorfulness(jpeg(color))
