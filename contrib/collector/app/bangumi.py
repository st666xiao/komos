"""Bangumi（bgm.tv）数据源：商业漫画的中文元数据，按「系列」匹配。

- 官方 API v0：POST /v0/search/subjects 搜索，GET /v0/subjects/{id} 取详情。
- 令牌可选（BGM_TOKEN 环境变量）：不带令牌也能搜，只是搜不到 R18 条目。
- 匹配只用书名相似度 + 条目类型（漫画、系列条目优先）；页数等同人志特征不适用。
"""
from __future__ import annotations

import re
import threading
import time

import httpx

from .httpheal import SelfHealingClient

from .config import BGM_API, BGM_REQUEST_INTERVAL, BGM_TOKEN, REQUEST_TIMEOUT, USER_AGENT
from .matcher import similarity
from .titleparse import nfkc, parse_title

SUBJECT_TYPE_BOOK = 1


class BangumiError(Exception):
    pass


# 卷号/话数标记：系列匹配时去掉（「葬送のフリーレン 第01巻」→「葬送のフリーレン」）
_VOLUME_RE = re.compile(
    r"\s*(第\s*\d+\s*[巻卷册冊話话集]|\d+\s*[巻卷册冊]|vol\.?\s*\d+|volume\s*\d+|v\d+|#\d+|\d+)\s*$", re.I
)


def series_query(title: str) -> str:
    """书名/系列名 → 用来搜 Bangumi 的系列名。"""
    core = parse_title(title).titles[0]
    prev = None
    while prev != core:
        prev, core = core, _VOLUME_RE.sub("", core).strip(" -_~")
    return core or nfkc(title).strip()


class BangumiClient:
    def __init__(self):
        headers = {"User-Agent": USER_AGENT, "Accept": "application/json"}
        if BGM_TOKEN:
            headers["Authorization"] = f"Bearer {BGM_TOKEN}"
        self._client = SelfHealingClient(lambda: httpx.Client(timeout=REQUEST_TIMEOUT, headers=headers), name="bangumi")
        self._lock = threading.Lock()
        self._last = 0.0

    def _throttle(self):
        with self._lock:
            wait = self._last + BGM_REQUEST_INTERVAL - time.monotonic()
            if wait > 0:
                time.sleep(wait)
            self._last = time.monotonic()

    def _call(self, method: str, path: str, **kw) -> dict:
        self._throttle()
        try:
            resp = self._client.request(method, f"{BGM_API}{path}", **kw)
        except httpx.HTTPError as e:
            raise BangumiError(f"Bangumi 请求失败: {e!r}") from e
        if resp.status_code == 404:
            raise BangumiError("Bangumi 条目不存在")
        if resp.status_code == 401:
            raise BangumiError("Bangumi 令牌无效")
        if resp.status_code != 200:
            raise BangumiError(f"Bangumi 返回 {resp.status_code}")
        return resp.json()

    def search(self, keyword: str, limit: int = 10) -> list[dict]:
        body = {"keyword": keyword, "filter": {"type": [SUBJECT_TYPE_BOOK]}}
        if BGM_TOKEN:
            body["filter"]["nsfw"] = True
        return self._call("POST", f"/v0/search/subjects?limit={limit}", json=body).get("data") or []

    def subject(self, subject_id: int) -> dict:
        return self._call("GET", f"/v0/subjects/{int(subject_id)}")


def _infobox_values(item) -> list[str]:
    v = item.get("value")
    if isinstance(v, str):
        return [v] if v.strip() else []
    return [x.get("v", "") for x in v or [] if isinstance(x, dict) and x.get("v")]


def format_subject(s: dict) -> dict:
    info = {}
    for item in s.get("infobox") or []:
        info.setdefault(item.get("key", ""), []).extend(_infobox_values(item))

    def first(*keys):
        for k in keys:
            if info.get(k):
                return info[k][0]
        return None

    authors = []
    for role in ("原作", "作者", "作画", "脚本", "人物原案"):
        for name in info.get(role, []):
            authors.append({"name": name, "role": role})
    rating = s.get("rating") or {}
    sid = s.get("id")
    return {
        "source": "bangumi",
        "id": sid,
        "url": f"https://bgm.tv/subject/{sid}",
        "title": s.get("name") or "",
        "title_cn": s.get("name_cn") or "",
        "aliases": info.get("别名", []),
        "platform": s.get("platform"),
        "is_series": bool(s.get("series")),
        "nsfw": bool(s.get("nsfw")),
        "summary": (s.get("summary") or "").replace("\r\n", "\n").strip(),
        "date": s.get("date"),
        "volumes": s.get("volumes") or None,
        "authors": authors,
        "publisher": first("出版社"),
        "magazine": first("连载杂志", "連載雑誌"),
        "rating": rating.get("score") or 0,
        "rating_count": rating.get("total") or 0,
        "rank": rating.get("rank") or None,
        "tags": [{"name": t["name"], "count": t.get("count", 0)} for t in (s.get("tags") or [])[:20]],
        "cover": (s.get("images") or {}).get("large"),
    }


def score_subject(titles: list[str], s: dict) -> tuple[float, dict]:
    """系列名相似度（中文名/原名/别名取最高）+ 类型修正。"""
    names = [s.get("name") or "", s.get("name_cn") or ""]
    for item in s.get("infobox") or []:
        if item.get("key") == "别名":
            names += _infobox_values(item)
    names = [n for n in names if n]
    queries = [series_query(t) for t in titles if t]
    base = max((similarity(q, n) for q in queries for n in names), default=0.0)
    ev = {"title": round(base, 3)}
    score = base
    platform = s.get("platform") or ""
    if platform and platform != "漫画":
        # 画集 / 小说 / 公式书 等：同名但不是要找的
        score -= 0.2
        ev["platform"] = -0.2
    if s.get("series"):
        score += 0.05
        ev["series"] = 0.05
    ev["raw"] = round(score, 3)  # 排序用未截断分
    score = max(0.0, min(1.0, score))
    if ev.get("platform", 0) < 0 and score > 0.75:
        score = 0.75  # 非漫画条目（画集/小说等）：最多待确认，不自动绑定
        ev["conflict_cap"] = 0.75
    ev["score"] = round(score, 3)
    return score, ev
