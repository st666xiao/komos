"""E-Hentai 客户端：官方 JSON API（gdata）+ 搜索页 + 画廊页。

- 元数据走 `api.e-hentai.org/api.php` 的 gdata，一次最多 25 个 gid。
- 官方 API 不支持搜索，搜索解析 HTML 只取 gid/token，再批量 gdata 拿完整元数据。
- 评分人数 / 收藏数 / 评论只在画廊页上有，一次请求全部解析，由上层缓存。
- 全局串行限流，绝不并发。
"""
from __future__ import annotations

import re
import socket
import threading
import time
from contextlib import contextmanager
from urllib.parse import quote

import httpx

from .httpheal import SelfHealingClient
from bs4 import BeautifulSoup

from .config import (
    EH_API,
    EH_COOKIES,
    EH_SITE,
    REQUEST_INTERVAL,
    REQUEST_TIMEOUT,
    USER_AGENT,
)

# 强制 IPv4：NAS 容器无 IPv6，直连会报 EADDRNOTAVAIL
_orig_getaddrinfo = socket.getaddrinfo


def _getaddrinfo_ipv4(host, port, *args, **kwargs):
    infos = _orig_getaddrinfo(host, port, *args, **kwargs)
    v4 = [info for info in infos if info[0] == socket.AF_INET]
    return v4 or infos


socket.getaddrinfo = _getaddrinfo_ipv4

_GALLERY_HREF = re.compile(r"/g/(\d+)/([0-9a-f]{10})/")
GDATA_BATCH = 25
_GLOBAL_REQUEST_LOCK = threading.Lock()
_GLOBAL_LAST_REQUEST = 0.0


@contextmanager
def request_slot():
    """全进程 E 站出口串行槽；图片代理也使用它，避免绕过 EH_REQUEST_INTERVAL。"""
    global _GLOBAL_LAST_REQUEST
    with _GLOBAL_REQUEST_LOCK:
        wait = _GLOBAL_LAST_REQUEST + REQUEST_INTERVAL - time.monotonic()
        if wait > 0:
            time.sleep(wait)
        _GLOBAL_LAST_REQUEST = time.monotonic()
        yield


class EhentaiError(Exception):
    """E-Hentai 请求或解析错误。"""


class EhBannedError(EhentaiError):
    """出口 IP 被 E-Hentai 暂时封禁。

    ``banned_until`` 是绝对到期时间（epoch 秒），在解析封禁页时只算一次；后续所有
    去重 / 持久化都以它为准，而不是各自再用 ``now + remaining`` 重新推算。
    """

    def __init__(self, remaining_seconds: int = 2 * 3600, message: str | None = None, *, banned_until: float | None = None):
        self.remaining_seconds = max(0, int(remaining_seconds))
        self.banned_until = float(banned_until) if banned_until is not None else time.time() + self.remaining_seconds
        # 已经交给闲时管理器记录过；管理器据此保证「一个错误只记一次」。
        self.notified = False
        super().__init__(message or "E-Hentai 暂时封禁了当前出口 IP")


class EhRateLimitError(EhentaiError):
    """E-Hentai 返回 429/503/509 等临时限流状态。"""

    def __init__(self, status_code: int, message: str | None = None):
        self.status_code = int(status_code)
        super().__init__(message or f"E-Hentai 返回 {status_code}")


_BAN_TEXT = ("temporarily banned", "excessive pageloads")
# 正常搜索页/画廊页必有的标记；封禁页是几行纯文本，不会同时带这些。
_PAGE_MARKERS = ('id="cdiv"', 'id="favcount"', 'id="rating_count"', 'id="gdt"', 'class="itg')
_BAN_SHORT_BODY = 2000
_BAN_UNIT_SECONDS = {"day": 86400, "hour": 3600, "minute": 60, "second": 1}


def parse_ban_seconds(text: str) -> int:
    """解析 "The ban expires in 1 day, 2 hours, 3 minutes and 4 seconds"；解析不出返回 0。"""
    m = re.search(r"ban\s+expires\s+in\s+([^.<\n]*)", text, flags=re.IGNORECASE)
    if not m:
        return 0
    total = 0
    for num, unit in re.findall(r"(\d+)\s*(day|hour|minute|second)s?", m.group(1), flags=re.IGNORECASE):
        total += int(num) * _BAN_UNIT_SECONDS[unit.lower()]
    return total


def detect_ban(text: str) -> "EhBannedError | None":
    """识别封禁页 / API 封禁文本。

    为避免误判（评论里恰好出现 "temporarily banned" 之类），只有正文很短，或者缺少
    正常搜索页/画廊页标记时才算封禁。到期的绝对时间在这里一次算好。
    """
    lower = (text or "").lower()
    if not any(t in lower for t in _BAN_TEXT):
        return None
    if len(text) >= _BAN_SHORT_BODY and (_GALLERY_HREF.search(text) or any(mk in text for mk in _PAGE_MARKERS)):
        return None
    remaining = parse_ban_seconds(text) or 2 * 3600
    return EhBannedError(remaining, banned_until=time.time() + remaining)


def gallery_url(gid, token) -> str:
    return f"{EH_SITE}/g/{gid}/{token}/"


def _cookie_dict(raw: str) -> dict:
    out = {}
    for part in (raw or "").split(";"):
        if "=" in part:
            k, v = part.split("=", 1)
            out[k.strip()] = v.strip()
    return out


class EhentaiClient:
    def __init__(self):
        # PoolTimeout 时自动重建连接池（见 httpheal.py：10-18 起六周全失败的原因）
        self._client = SelfHealingClient(
            lambda: httpx.Client(
                timeout=REQUEST_TIMEOUT,
                headers={"User-Agent": USER_AGENT},
                cookies=_cookie_dict(EH_COOKIES),
                follow_redirects=True,
            ),
            name="ehentai",
        )
        self._throttle_lock = threading.Lock()
        self._last_request = 0.0

    def close(self):
        self._client.close()

    def _throttle(self):
        wait = self._last_request + REQUEST_INTERVAL - time.monotonic()
        if wait > 0:
            time.sleep(wait)
        self._last_request = time.monotonic()

    def _get_html(self, url: str) -> str:
        # 锁覆盖等待和网络调用，保证所有调用方真正串行且间隔从请求开始计算。
        with request_slot():
            try:
                resp = self._client.get(url)
            except httpx.HTTPError as e:
                raise EhentaiError(f"请求失败: {e!r}") from e
        text = resp.text
        banned = detect_ban(text)
        if banned is not None:
            raise banned
        if resp.status_code in (429, 503, 509):
            raise EhRateLimitError(resp.status_code, f"{url.split('?')[0]} 返回 {resp.status_code}")
        if resp.status_code != 200:
            raise EhentaiError(f"{url.split('?')[0]} 返回 {resp.status_code}")
        if EH_SITE.endswith("exhentai.org") and not text.strip():
            raise EhentaiError("ExHentai 返回空页：Cookie 无效或账号无权限")
        return text

    # ---- 官方 API ----
    def gdata(self, gidlist: list[tuple[int, str]]) -> list[dict]:
        """批量取元数据；返回顺序同入参，失败的条目带 error 字段。"""
        out = []
        for i in range(0, len(gidlist), GDATA_BATCH):
            chunk = [[int(g), t] for g, t in gidlist[i : i + GDATA_BATCH]]
            with request_slot():
                try:
                    resp = self._client.post(EH_API, json={"method": "gdata", "gidlist": chunk, "namespace": 1})
                except httpx.HTTPError as e:
                    raise EhentaiError(f"gdata 请求失败: {e!r}") from e
            banned = detect_ban(resp.text)
            if banned is not None:
                raise banned
            if resp.status_code in (429, 503, 509):
                raise EhRateLimitError(resp.status_code, f"gdata 返回 {resp.status_code}")
            if resp.status_code != 200:
                raise EhentaiError(f"gdata 返回 {resp.status_code}")
            try:
                data = resp.json()
            except ValueError as e:
                raise EhentaiError("gdata 返回非 JSON（可能被限流）") from e
            if "error" in data:
                raise EhentaiError(f"gdata 错误: {data['error']}")
            out.extend(data.get("gmetadata") or [])
        return out

    def gdata_one(self, gid: int, token: str) -> dict:
        metas = self.gdata([(gid, token)])
        if not metas or metas[0].get("error"):
            raise EhentaiError("画廊不存在或 token 无效")
        return metas[0]

    # ---- 搜索 ----
    def search(self, query: str, page: int = 0) -> list[tuple[int, str]]:
        """返回 [(gid, token)]，按搜索结果顺序去重。"""
        url = f"{EH_SITE}/?f_search={quote(query)}"
        if page:
            url += f"&page={page}"
        return parse_search_results(self._get_html(url))

    # ---- 画廊页 ----
    def gallery_page(self, gid: int, token: str) -> dict:
        return parse_gallery_page(self._get_html(gallery_url(gid, token)))


def parse_search_results(html: str) -> list[tuple[int, str]]:
    seen, out = set(), []
    for m in _GALLERY_HREF.finditer(html):
        gid = int(m.group(1))
        if gid not in seen:
            seen.add(gid)
            out.append((gid, m.group(2)))
    return out


def _int(text) -> int | None:
    m = re.search(r"[\d,]+", text or "")
    return int(m.group(0).replace(",", "")) if m else None


def parse_gallery_page(html: str) -> dict:
    soup = BeautifulSoup(html, "html.parser")
    stats = {"favorited_count": None, "rating_count": None, "rating_avg": None}

    fav = soup.find(id="favcount")
    if fav:
        txt = fav.get_text(" ", strip=True)
        stats["favorited_count"] = 0 if txt.lower().startswith("never") else _int(txt)
    rc = soup.find(id="rating_count")
    if rc:
        stats["rating_count"] = _int(rc.get_text())
    rl = soup.find(id="rating_label")
    if rl:
        m = re.search(r"(\d+(?:\.\d+)?)", rl.get_text())
        stats["rating_avg"] = float(m.group(1)) if m else None

    comments = []
    cdiv = soup.find(id="cdiv")
    for block in (cdiv.find_all("div", class_="c1", recursive=False) if cdiv else []):
        c3 = block.find("div", class_="c3")
        user_a = c3.find("a") if c3 else None
        posted = None
        if c3:
            m = re.search(r"Posted on (.+?) by", c3.get_text(" ", strip=True))
            posted = m.group(1) if m else None
        score_el = block.find("span", id=re.compile(r"^comment_score_"))
        body = block.find("div", class_="c6")
        is_uploader = bool(block.find("div", class_="c4") and "Uploader Comment" in block.find("div", class_="c4").get_text())
        text = body.get_text("\n", strip=True) if body else ""
        if not text:
            continue
        comments.append(
            {
                "user": user_a.get_text(strip=True) if user_a else "匿名",
                "score": score_el.get_text(strip=True) if score_el else None,
                "posted": posted,
                "uploader": is_uploader,
                "text": text,
            }
        )
    return {"stats": stats, "comments": comments}
