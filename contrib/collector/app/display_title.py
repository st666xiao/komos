"""中文显示名选择规则。只读取资料，不改写任何本地或 Komga 标题。"""
from __future__ import annotations

import re

from .titleparse import parse_title

_HAN = re.compile(r"[\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff\U00020000-\U000323af]")
_KANA = re.compile(r"[\u3040-\u30ff\u31f0-\u31ff\uff66-\uff9f\U0001b000-\U0001b16f]")
_PIPE = re.compile(r"[|｜丨]")
_VERSION = re.compile(
    r"^[【\[]\s*(?:日文版|日本語版|简体中文版|簡體中文版|繁体中文版|繁體中文版|中文版)\s*[】\]]\s*"
)


def is_chinese(text: str) -> bool:
    """按任务约定：含汉字且没有假名，不推断语言，也不转换繁简。"""
    return bool(_HAN.search(text or "")) and not _KANA.search(text or "")


def zh_from_ehentai(meta: dict | None) -> str | None:
    """仅采用正标题中竖线之后的中文，括号处理交给现有解析器。"""
    title = (meta or {}).get("title") or ""
    # 统一分隔符和空白后，parse_title 可同时剥除活动、作者和尾部标记。
    parsed = parse_title(_PIPE.sub(" | ", title))
    for candidate in parsed.titles[1:]:
        if is_chinese(candidate):
            return candidate
    return None


def zh_from_dlsite(data: dict | None) -> str | None:
    """DLsite 的 title 已是作品标题；只去版本前缀，保留来源的标点。"""
    title = ((data or {}).get("title") or "").strip()
    while _VERSION.match(title):
        title = _VERSION.sub("", title, count=1).strip()
    return title if is_chinese(title) else None


# 「确定是中文」专用字集：这些字在日语中不用或极少用。
# 前端 composables/display-title.ts 的 ZH_ONLY_CHARS 必须与此处逐字一致。
ZH_ONLY_CHARS = "了是你她们們这這吗嗎呢吧啊没沒很就也还還让讓从從为為着个么麼什被把给給与"
_ZH_ONLY = re.compile("[" + ZH_ONLY_CHARS + "]")
_NORM_DROP = re.compile(r"[\W_]+", re.UNICODE)


def core_title(text: str) -> str:
    """正标题（去掉作者/社团/活动等括号内容），多语言标题用 ' | ' 连接。"""
    return " | ".join(t.strip() for t in parse_title(text or "").titles if t.strip())


def normalize(text: str) -> str:
    """去空白与标点、casefold；用于「译文和原文相同」的判断。"""
    return _NORM_DROP.sub("", text or "").casefold()


def definitely_chinese(text: str) -> bool:
    """正标题有汉字、没有假名，且含至少一个中文专用字。其余纯汉字标题视为歧义。"""
    value = text or ""
    return bool(_HAN.search(value)) and not _KANA.search(value) and bool(_ZH_ONLY.search(value))


def _local_norms(local_titles) -> set[str]:
    out: set[str] = set()
    for title in local_titles or ():
        if not title:
            continue
        parsed = parse_title(title)
        for part in [*parsed.titles, core_title(title)]:
            if n := normalize(part):
                out.add(n)
    return out


def pick(*, manual=None, dlsite=None, bangumi=None, ehentai=None, mt=None,
         kind: str = "book", local_titles=()) -> dict | None:
    """纯函数：manual > DLsite > Bangumi(系列) > E-Hentai > mt。

    本地书名是否为中文不会压制任何来源；只有候选中文名和本地正标题归一化后相同
    （没有可显示的新信息）时才跳过该候选。manual 永远生效。
    """
    def entry(value, source):
        zh = value.get("zh") if isinstance(value, dict) else value
        return {"zh": zh.strip(), "source": source} if isinstance(zh, str) and zh.strip() else None

    if chosen := entry(manual, "manual"):
        return chosen
    local = _local_norms(local_titles)
    candidates = [
        (zh_from_dlsite(dlsite), "dlsite"),
        (((bangumi or {}).get("title_cn") or "").strip() if kind == "series" else None, "bangumi"),
        (zh_from_ehentai(ehentai), "ehentai"),
    ]
    mt_entry = entry(mt, "mt")
    candidates.append((mt_entry["zh"] if mt_entry else None, "mt"))
    for zh, source in candidates:
        if zh and normalize(zh) not in local:
            return {"zh": zh, "source": source}
    return None
