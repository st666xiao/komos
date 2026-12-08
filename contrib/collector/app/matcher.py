"""书 ↔ 画廊候选打分。

候选是 gdata 的完整元数据（title / title_jpn / filecount / tags / expunged），
书的信息来自 titleparse 解析 + 可选的页数/语言。

综合分 = 正标题相似度（0~1）+ 各项加减分，截断到 [0, 1]。
每一项加减分都写进 evidence，绑定时存库，方便事后复查误配原因。
"""
from __future__ import annotations

import html
import re
from dataclasses import dataclass, field
from difflib import SequenceMatcher

from .titleparse import ParsedTitle, has_ai_marker, nfkc, parse_title

_CJK = re.compile(r"[぀-ヿ㐀-鿿가-힯]")
_NUM = re.compile(r"\d+")
FALLBACK_SCORE = 0.6
CONFLICT_CAP = 0.75  # 语言/AI 冲突时的上限：最多进待确认，不会自动绑定
_KANA = re.compile(r"[぀-ヿ]")
_HAN = re.compile(r"[㐀-鿿]")


@dataclass
class BookInfo:
    titles: list[str]
    pages: int | None = None
    language: str | None = None
    parsed: list[ParsedTitle] = field(default_factory=list)

    def __post_init__(self):
        self.titles = [t for t in (self.titles or []) if t and str(t).strip()]
        self.parsed = [parse_title(t) for t in self.titles]
        if not self.language:
            self.language = next((p.language for p in self.parsed if p.language), None)

    @property
    def cores(self) -> list[str]:
        return _dedupe([c for p in self.parsed for c in p.titles])

    @property
    def looks_chinese_translated(self) -> bool:
        """核心标题含汉字但无平/片假名：像是汉化后的中文译名（对不上日文原标题）。"""
        cores = self.cores
        return any(_HAN.search(c) for c in cores) and not any(_KANA.search(c) for c in cores)

    @property
    def names(self) -> list[str]:
        return _dedupe([n for p in self.parsed for n in p.names])

    @property
    def is_ai(self) -> bool:
        return any("ai" in p.flags for p in self.parsed)


def _dedupe(items):
    seen, out = set(), []
    for x in items:
        k = x.lower()
        if k not in seen:
            seen.add(k)
            out.append(x)
    return out


def normalize(text: str) -> str:
    """正标题归一化：NFKC、小写、标点变空格。"""
    text = nfkc(html.unescape(text or "")).lower()
    text = re.sub(r"[^0-9a-z぀-ヿ㐀-鿿가-힯]+", " ", text)
    return re.sub(r"\s+", " ", text).strip()


def _name_key(name: str) -> str:
    return re.sub(r"[^0-9a-z぀-ヿ㐀-鿿가-힯]", "", nfkc(name).lower())


def similarity(a: str, b: str) -> float:
    a, b = normalize(a), normalize(b)
    if not a or not b:
        return 0.0
    ca, cb = a.replace(" ", ""), b.replace(" ", "")
    if ca == cb:
        return 1.0
    short, long_ = (ca, cb) if len(ca) <= len(cb) else (cb, ca)
    # 包含关系：只有短串够长才算数，且按长度比例给分（防止 "maid" 命中一切）
    min_len = 4 if _CJK.search(short) else 8
    if len(short) >= min_len and short in long_:
        return 0.5 + 0.4 * len(short) / len(long_)
    ratio = SequenceMatcher(None, ca, cb).ratio()
    ta, tb = set(a.split()), set(b.split())
    if len(ta) > 1 and len(tb) > 1:
        ratio = max(ratio, len(ta & tb) / len(ta | tb))
    return ratio


def _numbers(text: str) -> set[str]:
    return {n.lstrip("0") or "0" for n in _NUM.findall(normalize(text))}


def candidate_language(tags: list[str]) -> str | None:
    for t in tags:
        if t.startswith("language:"):
            v = t.split(":", 1)[1]
            if v not in ("translated", "rewrite", "speechless", "text cleaned"):
                return v
    return None


def _candidate_names(cand: dict, parsed: list[ParsedTitle]) -> list[str]:
    names = [t.split(":", 1)[1] for t in cand.get("tags") or [] if t.startswith(("artist:", "group:"))]
    for p in parsed:
        names += p.names
    return _dedupe(names)


def score_candidate(book: BookInfo, cand: dict) -> tuple[float, dict]:
    ctitles = [html.unescape(cand.get(k) or "") for k in ("title", "title_jpn")]
    ctitles = [t for t in ctitles if t]
    cparsed = [parse_title(t) for t in ctitles]
    ccores = _dedupe([c for p in cparsed for c in p.titles])
    ev: dict = {}

    # 1) 原始全名完全一致（文件名就是从 E 站下载的常见情况）
    book_full = {normalize(t) for t in book.titles}
    if any(normalize(t) in book_full for t in ctitles):
        base = 1.0
        ev["title"] = "exact_full"
    else:
        base, best_pair = 0.0, None
        for bc in book.cores:
            for cc in ccores:
                s = similarity(bc, cc)
                if s > base:
                    base, best_pair = s, (bc, cc)
        ev["title"] = round(base, 3)
        # 卷号/话数不同：Vol.2 vs Vol.3 是不同的书
        if best_pair:
            nb, nc = _numbers(best_pair[0]), _numbers(best_pair[1])
            if nb and nc and nb != nc:
                base -= 0.25
                ev["numbers"] = -0.25
            elif bool(nb) != bool(nc):
                # 一边有编号一边没有：多半是续作/分卷，宁可进待确认
                base -= 0.2
                ev["numbers"] = -0.2
    score = base

    # 2) 作者 / 社团
    bnames = {_name_key(n) for n in book.names if _name_key(n)}
    cnames_raw = _candidate_names(cand, cparsed)
    cnames = {_name_key(n) for n in cnames_raw if _name_key(n)}
    if bnames and cnames:
        hit = any(b == c or (min(len(b), len(c)) >= 3 and (b in c or c in b)) for b in bnames for c in cnames)
        if hit:
            score += 0.1
            ev["names"] = 0.1
        else:
            # 只有「可比」时才惩罚：书是日文名、候选只有罗马字 tag 时不算冲突
            b_cjk = any(_CJK.search(b) for b in bnames)
            comparable = any(bool(_CJK.search(c)) == b_cjk for c in cnames)
            if comparable:
                score -= 0.3
                ev["names"] = -0.3

    # 3) 页数：只作近似特征。汉化组常夹带宣传/招募页，汉化版与原版差几页很正常
    cpages = int(cand.get("filecount") or 0)
    if book.pages and cpages:
        diff = abs(book.pages - cpages)
        big = max(book.pages, cpages)
        if diff <= max(2, round(big * 0.03)):
            score += 0.1
            ev["pages"] = 0.1
        elif diff <= max(8, round(big * 0.2)):
            score += 0.05
            ev["pages"] = 0.05
        elif diff / big > 0.5:
            # 差一半以上：多半是合集 vs 单本
            score -= 0.15
            ev["pages"] = -0.15

    # 4) 语言
    clang = candidate_language(cand.get("tags") or [])
    if book.language and clang:
        if clang == book.language:
            score += 0.05
            ev["language"] = 0.05
        else:
            score -= 0.2
            ev["language"] = -0.2

    # 5) AI：候选是 AI 生成但书没有 AI 标记
    cand_ai = "other:ai generated" in (cand.get("tags") or []) or any(has_ai_marker(t) for t in ctitles)
    if cand_ai and not book.is_ai:
        score -= 0.2
        ev["ai"] = -0.2

    # 6) 已被删除/合并的画廊，优先选活着的版本
    if cand.get("expunged"):
        score -= 0.1
        ev["expunged"] = -0.1

    # 7) 兜底：书名是汉化后的中文译名时标题对不上，但「作者一致 + 页数一致」足以列为待确认
    #    （只抬到待确认档，不会自动绑定）
    #    仅限中文译名的书 + 页数落在紧档（±max(2,3%)）；日文标题的书不走兜底，否则同作者的别的作品会混进来
    if (book.looks_chinese_translated and ev.get("names", 0) > 0 and ev.get("pages", 0) == 0.1
            and "ai" not in ev and score < FALLBACK_SCORE):
        score = FALLBACK_SCORE
        ev["fallback"] = "names+pages"

    # 排序用未截断的原始分（否则 1.0+加分-惩罚 被截断后，惩罚消失且并列）；只有对外分数截断到 [0, 1]
    ev["raw"] = round(score, 3)
    score = max(0.0, min(1.0, score))
    # 语言 / AI 冲突：封顶到待确认档，绝不自动绑定
    if (ev.get("language", 0) < 0 or ev.get("ai", 0) < 0) and score > CONFLICT_CAP:
        score = CONFLICT_CAP
        ev["language_cap" if ev.get("language", 0) < 0 else "ai_cap"] = CONFLICT_CAP
        if ev.get("language", 0) < 0 and ev.get("ai", 0) < 0:
            ev["ai_cap"] = CONFLICT_CAP
    ev["score"] = round(score, 3)
    return score, ev


def rank(book: BookInfo, candidates: list[dict]) -> list[tuple[dict, float, dict]]:
    """返回 (候选, 分数, 依据)，按未截断原始分降序；
    并列时依次偏好语言一致、页数接近、较新的画廊。"""
    scored = [(c, *score_candidate(book, c)) for c in candidates]

    def key(x):
        c, _, ev = x
        cpages = int(c.get("filecount") or 0)
        close = -abs(book.pages - cpages) if book.pages and cpages else float("-inf")
        return (ev["raw"], 1 if ev.get("language", 0) > 0 else 0, close, int(c.get("posted") or 0))

    scored.sort(key=key, reverse=True)
    return scored
