"""DLsite 数据源：同人志 / 商业漫画的简介、发售日、社团、作者、题材（中文）、销量与评分。

- 文件名里带作品编号（RJ/BJ/VJ + 6~8 位数字）时直接精确取数，不搜索。
- 否则用正标题搜索（/fsr/ajax 返回 HTML 片段），按标题相似度 + 社团/作者 + 作品类型打分。
- 详情：/api/=/product.json?locale=zh_CN（题材是中文）+ /product/info/ajax（销量、评分人数）。
- DLsite 是日文站：书名是汉化后的中文译名时搜不到，service 层会借用已绑定的 E-Hentai 日文标题。
"""
from __future__ import annotations

import html as htmllib
import re
import threading
import time
from urllib.parse import quote

import httpx

from .httpheal import SelfHealingClient

from .config import DLSITE_REQUEST_INTERVAL, REQUEST_TIMEOUT, USER_AGENT
from .matcher import _CJK, _name_key, similarity
from .titleparse import nfkc, parse_title

BASE = "https://www.dlsite.com"
WORKNO_RE = re.compile(r"\b((?:RJ|BJ|VJ)\d{6,8})\b", re.I)
# 漫画类作品类型：MNG 漫画 / ICG CG·插画 / SCM 剧画 / WBT 条漫；其它（音声、游戏、视频）扣分
COMIC_TYPES = {"MNG", "ICG", "SCM", "WBT"}
_ITEM_SPLIT = re.compile(r'<dd class="work_name">')
_BRACKETS = re.compile(r"【[^】]*】|\[[^\]]*\]")


class DlsiteError(Exception):
    pass


def find_workno(titles: list[str]) -> str | None:
    for t in titles:
        m = WORKNO_RE.search(nfkc(t or ""))
        if m:
            return m.group(1).upper()
    return None


def work_core(name: str) -> str:
    """DLsite 作品名去掉【宣传语】[标记]，只留正标题。"""
    return re.sub(r"\s+", " ", _BRACKETS.sub(" ", nfkc(htmllib.unescape(name or "")))).strip() or (name or "")


def floor_of(workno: str) -> str:
    return "books" if workno.upper().startswith("BJ") else ("pro" if workno.upper().startswith("VJ") else "maniax")


def _search_cover(html: str, workno: str) -> str | None:
    """搜索页里的封面图（优先原图 *_img_main.jpg，其次缩略图）；找不到返回 None。"""
    urls = re.findall(r"(?:https?:)?//img\.dlsite\.jp/[^'\"\s\\]*?/" + workno + r"_img_main[^'\"\s\\]*?\.(?:jpg|webp)", html)
    if not urls:
        return None
    best = next((u for u in urls if u.endswith("_img_main.jpg")), urls[0])
    return _img(best)


def parse_search(html: str) -> list[dict]:
    out, seen = [], set()
    for chunk in _ITEM_SPLIT.split(html)[1:]:
        m = re.search(r'product_id/((?:RJ|BJ|VJ)\d+)\.html"[^>]*title="([^"]*)"', chunk)
        if not m or m.group(1) in seen:
            continue
        workno = m.group(1)
        seen.add(workno)
        maker = re.search(r'<dd class="maker_name">\s*<a[^>]*>([^<]*)</a>', chunk)
        authors = re.findall(r'<span class="author">(.*?)</span>', chunk, re.S)
        author_names = re.findall(r"<a[^>]*>([^<]*)</a>", authors[0]) if authors else []
        attrs = re.search(r'__product_attributes"[^>]*value="([^"]*)"', chunk)
        wtype = next((a for a in (attrs.group(1).split(",") if attrs else []) if a in COMIC_TYPES or re.fullmatch(r"[A-Z]{3}", a)), None)
        out.append(
            {
                "workno": workno,
                "title": htmllib.unescape(m.group(2)),
                "maker": htmllib.unescape(maker.group(1)).strip() if maker else None,
                "authors": [htmllib.unescape(a).strip() for a in author_names],
                "work_type": wtype,
                "cover": _search_cover(html, workno),
            }
        )
    return out


def keyword_path(keyword: str) -> str:
    """关键词放在 URL 路径里：空格编码成 %20 会被 DLsite 拒绝（403），必须用 + 连接。"""
    return "+".join(quote(w, safe="") for w in keyword.split())


class DlsiteClient:
    def __init__(self):
        self._client = SelfHealingClient(
            lambda: httpx.Client(timeout=REQUEST_TIMEOUT, headers={"User-Agent": USER_AGENT}, follow_redirects=True),
            name="dlsite",
        )
        self._lock = threading.Lock()
        self._last = 0.0

    def _get(self, url: str) -> httpx.Response:
        with self._lock:
            wait = self._last + DLSITE_REQUEST_INTERVAL - time.monotonic()
            if wait > 0:
                time.sleep(wait)
            self._last = time.monotonic()
        try:
            resp = self._client.get(url)
        except httpx.HTTPError as e:
            raise DlsiteError(f"DLsite 请求失败: {e!r}") from e
        if resp.status_code != 200:
            raise DlsiteError(f"DLsite 返回 {resp.status_code}")
        return resp

    def search(self, keyword: str, floor: str = "maniax") -> list[dict]:
        url = f"{BASE}/{floor}/fsr/ajax/=/language/jp/keyword/{keyword_path(keyword)}/per_page/30/"
        try:
            data = self._get(url).json()
        except ValueError as e:
            raise DlsiteError("DLsite 搜索返回非 JSON") from e
        return parse_search(data.get("search_result") or "")

    def product(self, workno: str) -> dict:
        floor = floor_of(workno)
        data = self._get(f"{BASE}/{floor}/api/=/product.json?workno={workno}&locale=zh_CN").json()
        if isinstance(data, list):
            data = data[0] if data else None
        if not data:
            raise DlsiteError(f"DLsite 作品不存在: {workno}")
        try:
            stats = self._get(f"{BASE}/{floor}/product/info/ajax?product_id={workno}").json().get(workno) or {}
        except (DlsiteError, ValueError):
            stats = {}  # 统计拿不到不影响主体数据
        return {"product": data, "stats": stats}


def _img(url):
    return f"https:{url}" if url and url.startswith("//") else url


def format_product(raw: dict) -> dict:
    p, st = raw["product"], raw.get("stats") or {}
    workno = p.get("workno")
    creaters = p.get("creaters") or {}
    role_zh = {"created_by": "作者", "illust_by": "插画", "scenario_by": "剧本", "voice_by": "声优", "music_by": "音乐", "others_by": "其他"}
    authors = [
        {"name": x.get("name"), "role": role_zh.get(role, role)}
        for role, xs in creaters.items()
        for x in xs or []
        if x.get("name")
    ]
    date = (p.get("regist_date") or "")[:10] or None
    return {
        "source": "dlsite",
        "workno": workno,
        "url": f"{BASE}/{floor_of(workno)}/work/=/product_id/{workno}.html",
        "title": htmllib.unescape(p.get("work_name") or ""),
        "circle": p.get("maker_name"),
        "authors": authors,
        "series": p.get("series_name") or None,
        "work_type": p.get("work_type"),
        "work_type_name": p.get("work_type_string"),
        "age": {1: "全年龄", 2: "R15", 3: "R18"}.get(p.get("age_category")),
        "date": date,
        "pages": p.get("page_number") or None,
        "summary": re.sub(r"\s+\n", "\n", htmllib.unescape(p.get("intro_s") or "")).strip(),
        "genres": [g.get("name") for g in p.get("genres") or [] if g.get("name")],
        "price": p.get("price"),
        "cover": _img((p.get("image_main") or {}).get("url") or st.get("work_image")),
        "rating": st.get("rate_average_2dp"),
        "rating_count": st.get("rate_count"),
        "dl_count": st.get("dl_count"),
        "wishlist_count": st.get("wishlist_count"),
    }


def score_work(book_titles: list[str], book_names: list[str], cand: dict) -> tuple[float, dict]:
    cores = [c for t in book_titles for c in parse_title(t).titles]
    ccore = work_core(cand.get("title") or "")
    base = max((similarity(c, ccore) for c in cores), default=0.0)
    ev = {"title": round(base, 3)}
    score = base

    # 卷号不同（Ver.3.0 vs Ver.5.0）
    nums = lambda s: set(re.findall(r"\d+", nfkc(s)))
    best = max(cores, key=lambda c: similarity(c, ccore), default="")
    nb, nc = nums(best), nums(ccore)
    if nb and nc and nb != nc:
        score -= 0.25
        ev["numbers"] = -0.25

    bnames = {_name_key(n) for n in book_names if _name_key(n)}
    cnames = {_name_key(n) for n in [cand.get("maker") or "", *(cand.get("authors") or [])] if _name_key(n)}
    if bnames and cnames:
        # DLsite 作者名常带括号别名「ないん（KA-9）」：互相包含也算
        if any(b == c or (min(len(b), len(c)) >= 2 and (b in c or c in b)) for b in bnames for c in cnames):
            score += 0.1
            ev["names"] = 0.1
        elif any(bool(_CJK.search(b)) == bool(_CJK.search(c)) for b in bnames for c in cnames):
            # 只有同为日文/同为罗马字时才算冲突
            score -= 0.3
            ev["names"] = -0.3

    wt = cand.get("work_type")
    if wt and wt not in COMIC_TYPES:
        score -= 0.3
        ev["work_type"] = -0.3

    ev["raw"] = round(score, 3)  # 排序用未截断分
    score = max(0.0, min(1.0, score))
    if (ev.get("names", 0) < 0 or ev.get("work_type", 0) < 0) and score > 0.75:
        score = 0.75  # 作者冲突 / 非漫画类型：最多待确认，不自动绑定
        ev["conflict_cap"] = 0.75
    ev["score"] = round(score, 3)
    return score, ev
