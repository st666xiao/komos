"""R4：图片转发与 E 站全局请求槽。"""
import contextlib

import pytest
from fastapi.testclient import TestClient

from app import main
from app.ehentai import EhBannedError
from app.imgproxy import ImageProxy, ImgError


class Stream:
    def __init__(self, owner):
        self.owner = owner

    def __enter__(self):
        o = self.owner
        r = type("R", (), {})()
        r.status_code, r.headers = 200, {"content-type": "image/png"}

        def gen():
            o.held_during_body.append(o.held)  # 读取响应体时槽是否还被占着
            yield b"\x89PNG"
        r.iter_bytes = gen
        return r

    def __exit__(self, *a):
        return False


class Http:
    def __init__(self):
        self.held = False
        self.urls, self.held_during_body = [], []

    def stream(self, method, url, **kw):
        self.urls.append(url)
        return Stream(self)


@pytest.fixture
def env(tmp_path, monkeypatch):
    http = Http()
    slots = []

    @contextlib.contextmanager
    def slot():
        slots.append(1)
        http.held = True
        try:
            yield
        finally:
            http.held = False

    monkeypatch.setattr("app.imgproxy.request_slot", slot)
    return ImageProxy(str(tmp_path / "img"), client=http), http, slots


@pytest.mark.parametrize("url", ["https://ehgt.org/a.png", "https://s.exhentai.org.ehgt.org/x.png", "https://img.dlsite.jp/a.png"])
def test_image_cdn_hosts_do_not_take_the_slot(env, url):
    proxy, http, slots = env
    assert proxy.get(url)[1] == "image/png"
    assert slots == []


def test_site_hosts_take_slot_but_never_hold_it_while_streaming(env):
    proxy, http, slots = env
    proxy.get("https://e-hentai.org/img/a.png")
    proxy.get("https://exhentai.org/img/b.png")
    assert len(slots) == 2 and http.held_during_body == [False, False]


def test_site_hosts_refused_during_ban_without_any_request(env):
    proxy, http, slots = env

    def guard():
        raise EhBannedError(3600)

    proxy.ban_guard = guard
    with pytest.raises(ImgError) as e:
        proxy.get("https://e-hentai.org/img/a.png")
    assert e.value.status == 502 and http.urls == [] and slots == []
    # 图片 CDN 不受封禁影响
    assert proxy.get("https://ehgt.org/a.png")[1] == "image/png"


def test_api_img_returns_502_for_site_host_during_ban(env, monkeypatch):
    proxy, http, _ = env
    proxy.ban_guard = lambda: (_ for _ in ()).throw(EhBannedError(3600))
    monkeypatch.setattr(main, "imgproxy", proxy)
    r = TestClient(main.app).get("/api/img", params={"url": "https://e-hentai.org/x.png"})
    assert r.status_code == 502 and http.urls == []
