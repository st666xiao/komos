"""书名 / 画廊标题解析。

按社区惯例 `(活动) [社团 (作者)] 正标题 (原作) [语言] [汉化组] [DL版]` 拆出结构，
匹配时只用「正标题」比相似度，作者/社团/语言/标记单独比对。
E-Hentai 标题里常用 ` | ` 分隔多语言标题，拆成多个正标题。
"""
from __future__ import annotations

import re
import unicodedata
from dataclasses import dataclass, field

_OPEN = {"(": ")", "[": "]", "{": "}"}

# 语言关键词（小写、NFKC 后比对）
_LANG_WORDS = {
    "chinese": ["chinese", "中国翻訳", "中国翻译", "中國翻譯", "中国語", "中文", "汉化", "漢化", "翻译", "翻譯", "个人汉化", "個人漢化"],
    "english": ["english", "英訳", "英译", "eng"],
    "korean": ["korean", "韓国翻訳", "韓国語", "韩文", "韓國翻譯"],
    "japanese": ["japanese", "日本語", "日文"],
    "spanish": ["spanish", "español"],
    "russian": ["russian", "русский"],
    "french": ["french", "français"],
    "vietnamese": ["vietnamese", "tiếng việt"],
    "thai": ["thai"],
}
# 版本/附加标记：不参与正标题比较
_FLAG_WORDS = {
    "digital": ["dl版", "digital", "dl", "電子版", "电子版"],
    "uncensored": ["無修正", "无修正", "uncensored", "decensored", "無碼", "无码"],
    "colorized": ["カラー化", "colorized", "彩色化", "全彩", "full color"],
    "ai": ["ai生成", "ai generated", "ai-generated", "aiイラスト"],
    "ongoing": ["ongoing", "連載中", "连载中", "updating", "进行中"],
}
_TRANSLATOR_HINT = re.compile(r"汉化|漢化|翻译|翻譯|翻訳|個人|个人|嵌字|scanlat|translat", re.I)
_EVENT_RE = re.compile(r"^(c\d{2,3}|comic\d|comitia\s*\d+|reitaisai\s*\d+|例大祭.*|comic\s*market\s*\d+|ac\d|サンクリ.*|コミ.*|紅楼夢.*|.*\d{4}[-.]\d{1,2}.*)$", re.I)
# 只认明确的 AI 标记；不能用裸 "ai"（会误伤 Maid / 星野アイ 的罗马字 "Ai"）
_AI_RE = re.compile(r"ai\s*生成|ai[\s\-_]*generated|[\[\(]\s*ai\s*[\]\)]|novel\s*ai|stable\s*diffusion", re.I)


def nfkc(text: str) -> str:
    """全角→半角、兼容字符归一，统一括号。"""
    text = unicodedata.normalize("NFKC", text or "")
    return text.replace("【", "[").replace("】", "]").replace("〔", "[").replace("〕", "]")


@dataclass
class ParsedTitle:
    raw: str
    titles: list[str] = field(default_factory=list)  # 正标题（可能多个，| 分隔）
    event: str | None = None
    groups: list[str] = field(default_factory=list)
    artists: list[str] = field(default_factory=list)
    parody: str | None = None
    language: str | None = None
    translators: list[str] = field(default_factory=list)
    flags: set[str] = field(default_factory=set)

    @property
    def names(self) -> list[str]:
        return self.groups + self.artists


def _match_close(s: str, start: int) -> int:
    """s[start] 是开括号，返回配对的闭括号下标；不配对返回 -1。支持嵌套。"""
    depth = 0
    opener = s[start]
    closer = _OPEN[opener]
    for i in range(start, len(s)):
        if s[i] == opener:
            depth += 1
        elif s[i] == closer:
            depth -= 1
            if depth == 0:
                return i
    return -1


def _match_open(s: str, end: int) -> int:
    """s[end] 是闭括号，向左找配对的开括号。"""
    closer = s[end]
    opener = {v: k for k, v in _OPEN.items()}[closer]
    depth = 0
    for i in range(end, -1, -1):
        if s[i] == closer:
            depth += 1
        elif s[i] == opener:
            depth -= 1
            if depth == 0:
                return i
    return -1


def _classify_words(text: str, table: dict) -> str | None:
    low = text.lower().strip()
    for key, words in table.items():
        for w in words:
            if low == w or (len(w) > 3 and w in low):
                return key
    return None


def _split_creator(inner: str):
    """`社团 (作者)` → ([社团], [作者])；`作者` → ([], [作者])；支持 `A, B` / `A & B`。"""
    inner = inner.strip()
    m = re.match(r"^(.*?)\s*\((.+)\)\s*$", inner)
    if m and m.group(1).strip():
        groups = [m.group(1).strip()]
        artists = [a.strip() for a in re.split(r"[,、&]", m.group(2)) if a.strip()]
        return groups, artists
    return [], [a.strip() for a in re.split(r"[,、&]", inner) if a.strip()]


def parse_title(raw: str) -> ParsedTitle:
    s = re.sub(r"\s+", " ", nfkc(raw)).strip()
    # 去掉文件扩展名
    s = re.sub(r"\.(zip|cbz|rar|cbr|7z|pdf|epub)$", "", s, flags=re.I).strip()
    p = ParsedTitle(raw=raw)

    # ---- 头部：(活动) [社团 (作者)] ----
    creator_taken = False
    while s and s[0] in _OPEN:
        end = _match_close(s, 0)
        if end < 0:
            break
        inner = s[1:end].strip()
        bracket = s[0]
        s = s[end + 1 :].strip()
        lang = _classify_words(inner, _LANG_WORDS)
        flag = _classify_words(inner, _FLAG_WORDS)
        if lang:
            p.language = p.language or lang
        elif flag:
            p.flags.add(flag)
        elif bracket == "(" and not creator_taken and p.event is None:
            p.event = inner
        elif bracket == "[" and not creator_taken:
            p.groups, p.artists = _split_creator(inner)
            creator_taken = True
        elif _EVENT_RE.match(inner) and p.event is None:
            p.event = inner
        else:
            # 例如 [Pixiv] / [Fanbox]：平台标记，当作杂项
            p.flags.add("platform:" + inner.lower())

    # ---- 尾部：(原作) [语言] [汉化组] [DL版] ----
    while s and s[-1] in _OPEN.values():
        start = _match_open(s, len(s) - 1)
        if start <= 0:  # 整个字符串就是一个括号，不再剥
            break
        inner = s[start + 1 : -1].strip()
        bracket = s[start]
        lang = _classify_words(inner, _LANG_WORDS)
        flag = _classify_words(inner, _FLAG_WORDS)
        if lang:
            p.language = p.language or lang
            if _TRANSLATOR_HINT.search(inner) and inner.lower() not in _LANG_WORDS[lang]:
                p.translators.append(inner)
        elif flag:
            p.flags.add(flag)
        elif _TRANSLATOR_HINT.search(inner):
            p.translators.append(inner)
            p.language = p.language or "chinese"
        elif bracket == "(" and p.parody is None and not re.fullmatch(r"[\d.\-~ ]+", inner):
            p.parody = inner
        else:
            p.flags.add("misc:" + inner.lower())
        s = s[:start].strip()

    core = s.strip(" -_~|") or re.sub(r"[\[\(].*?[\]\)]", " ", nfkc(raw)).strip()
    p.titles = [t.strip() for t in core.split(" | ") if t.strip()] or [core]
    if _AI_RE.search(raw or ""):
        p.flags.add("ai")
    return p


def has_ai_marker(text: str) -> bool:
    return bool(_AI_RE.search(nfkc(text or "")))
