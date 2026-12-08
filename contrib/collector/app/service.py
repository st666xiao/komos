"""业务编排：匹配 / 绑定 / 取数 / 刷新 / 评论。"""
from __future__ import annotations

import html
import re
import time
from datetime import datetime, timezone

from .config import (
    AUTO_BIND_THRESHOLD,
    CACHE_TTL,
    CORE_NAMESPACES,
    MAX_QUERIES,
    PAGE_CACHE_TTL,
    REVIEW_CANDIDATES,
    REVIEW_THRESHOLD,
    SEARCH_PAGES,
)
from .ehentai import EhBannedError, EhRateLimitError, EhentaiClient, EhentaiError, gallery_url
from .cover import CoverMatcher
from .matcher import BookInfo, candidate_language, rank
from .store import Store
from .tagdb import namespace_label


def parse_gallery_ref(ref: str) -> tuple[int, str]:
    ref = (ref or "").strip()
    m = re.search(r"/g/(\d+)/([0-9a-f]{10})", ref)
    if m:
        return int(m.group(1)), m.group(2)
    parts = [p for p in re.split(r"[/\s]+", ref) if p]
    if len(parts) >= 2 and parts[0].isdigit() and re.fullmatch(r"[0-9a-f]{10}", parts[1]):
        return int(parts[0]), parts[1]
    raise ValueError("无法解析画廊标识：请给 gallery URL 或 gid/token")


def _search_term(text: str) -> str:
    """E 站搜索语法里 `:` `"` `$` `-` 有特殊含义，统一换成空格。"""
    text = re.sub(r'[:"$~*%]', " ", text)
    text = re.sub(r"(^|\s)-+", " ", text)
    return re.sub(r"\s+", " ", text).strip()


def build_queries(book: BookInfo) -> list[str]:
    out = []
    name = _search_term(book.names[0]) if book.names else ""
    for core in book.cores[:2]:
        c = _search_term(core)
        if not c:
            continue
        if name:
            out.append(f"{name} {c}")
        if len(c) >= 3:
            out.append(c)
    # 兜底：只搜作者/社团名（书名是中文译名时靠它 + 页数找候选）
    if name:
        out.append(name)
    if not out:
        out = [_search_term(t) for t in book.titles[:1]]
    seen, dedup = set(), []
    for q in out:
        if q and q.lower() not in seen:
            seen.add(q.lower())
            dedup.append(q)
    return dedup[:MAX_QUERIES]


def format_gallery(meta: dict) -> dict:
    """gdata 原始元数据 → 存库/返回用的精简结构。"""
    tags = meta.get("tags") or []
    try:
        rating = float(meta.get("rating") or 0)
    except (TypeError, ValueError):
        rating = 0.0
    try:
        posted = datetime.fromtimestamp(int(meta.get("posted") or 0), tz=timezone.utc).strftime("%Y-%m-%d")
    except (TypeError, ValueError, OSError):
        posted = None
    gid, token = meta.get("gid"), meta.get("token")
    out = {
        "gid": gid,
        "token": token,
        "url": gallery_url(gid, token),
        "title": html.unescape(meta.get("title") or ""),
        "title_jpn": html.unescape(meta.get("title_jpn") or ""),
        "category": meta.get("category"),
        "language": candidate_language(tags),
        "pages": int(meta.get("filecount") or 0),
        "filesize": int(meta.get("filesize") or 0),
        "uploader": meta.get("uploader"),
        "posted": posted,
        "rating": rating,
        "thumb": meta.get("thumb"),
        "expunged": bool(meta.get("expunged")),
        "torrentcount": int(meta.get("torrentcount") or 0),
        "tags": tags,
    }
    # 画廊有更新版本时，gdata 会给 current_gid/current_key
    cur_gid, cur_key = meta.get("current_gid"), meta.get("current_key")
    if cur_gid and cur_key and int(cur_gid) != int(gid or 0):
        out["newer_version"] = {"gid": int(cur_gid), "token": cur_key, "url": gallery_url(cur_gid, cur_key)}
    return out


def _candidate_summary(meta: dict, score: float, evidence: dict) -> dict:
    g = format_gallery(meta)
    return {
        k: g[k] for k in ("gid", "token", "url", "title", "title_jpn", "category", "language", "pages", "posted", "rating", "thumb")
    } | {"score": round(score, 3), "evidence": evidence}


def unbound_view(last: dict | None) -> dict:
    """未绑定时的 GET 输出：带上最近一次匹配尝试（候选等），没试过就 attempted=false。"""
    if not last:
        return {"matched": False, "attempted": False}
    out = {"matched": False, "attempted": True, "attempted_at": last["at"]}
    out.update({k: last[k] for k in ("reason", "score", "candidates") if k in last})
    return out


class ScraperService:
    def __init__(self, store: Store, client: EhentaiClient, cover_matcher: CoverMatcher | None = None):
        self.store = store
        self.client = client
        self.cover_matcher = cover_matcher
        # 由 idle_match 管理器注入；没有管理器时（单测/独立使用）不做额外限制。
        self._idle_manager = None

    def set_idle_manager(self, manager):
        self._idle_manager = manager

    def set_cover_matcher(self, matcher):
        self.cover_matcher = matcher

    def _ensure_eh_available(self):
        """封禁期间所有 E 站动作直接抛 EhBannedError，不发请求；该异常不是新错误，不再通知。"""
        if self._idle_manager is not None:
            self._idle_manager.ensure_manual_allowed()

    def _notify_eh_error(self, exc):
        """E 站错误通知闲时管理器的唯一入口（后台线程不再另行通知）。"""
        if self._idle_manager is not None:
            self._idle_manager.note_eh_error(exc)

    # ---- 取数 ----
    def _load(self, gid: int, token: str, *, force: bool = False) -> tuple[dict, int, str | None]:
        """返回 (数据, 抓取时间, 错误)。拉取失败时回退旧缓存。"""
        now = int(time.time())
        cached = self.store.get_cached(gid)
        if cached and not force and now - cached[1] <= CACHE_TTL:
            return cached[0], cached[1], None
        try:
            self._ensure_eh_available()
            data = format_gallery(self.client.gdata_one(gid, token))
        except (EhBannedError, EhRateLimitError) as e:
            self._notify_eh_error(e)
            raise
        except EhentaiError as e:
            if cached:
                return cached[0], cached[1], str(e)
            raise
        self.store.set_cached(gid, data, now)
        return data, now, None

    def get_book(self, book_id: str, *, force: bool = False) -> dict:
        binding = self.store.get_binding(book_id)
        if binding is None:
            last = self.store.get_attempt(book_id)
            out = {"matched": False, "attempted": last is not None}
            if last:
                out["attempted_at"] = self.store.get_attempt_at(book_id)
                out.update({k: last[k] for k in ("reason", "score", "candidates") if k in last})
            return out
        data, fetched_at, error = self._load(binding["gid"], binding["token"], force=force)
        return self._decorate(data, fetched_at, binding, error, book_id)

    def refresh(self, book_id: str) -> dict:
        return self.get_book(book_id, force=True)

    # ---- 匹配 ----
    def auto_match(self, book_id: str, titles: list, pages: int | None = None, language: str | None = None) -> dict:
        # 仅保存 Komga 传来的原始标题，供显示名规则判断本地中文书名；不改写匹配输入。
        self.store.set_seen_titles(book_id, "book", titles or [])
        book = BookInfo(titles=titles or [], pages=pages, language=language)
        if not book.titles:
            return {"matched": False, "reason": "no_titles"}

        metas: dict[int, dict] = {}
        errors, queries_run = [], []
        ranked = []
        for query in build_queries(book):
            queries_run.append(query)
            for page in range(SEARCH_PAGES + 1):
                try:
                    self._ensure_eh_available()
                    refs = self.client.search(query, page=page)
                    new = [r for r in refs if r[0] not in metas]
                    for m in self.client.gdata(new) if new else []:
                        if not m.get("error"):
                            metas[int(m["gid"])] = m
                except (EhBannedError, EhRateLimitError) as e:
                    self._notify_eh_error(e)
                    raise
                except EhentaiError as e:
                    errors.append(f"{query}: {e}")
            ranked = rank(book, list(metas.values()))
            if ranked and ranked[0][1] >= AUTO_BIND_THRESHOLD:
                break

        best_score = ranked[0][1] if ranked else 0.0
        if ranked and best_score >= AUTO_BIND_THRESHOLD:
            meta, score, evidence = ranked[0]
            gid, token = int(meta["gid"]), meta["token"]
            self.store.set_binding(book_id, gid, token, score=round(score, 3), evidence=evidence, method="auto")
            now = int(time.time())
            data = format_gallery(meta)
            self.store.set_cached(gid, data, now)
            return self._decorate(data, now, self.store.get_binding(book_id), None, book_id)

        result = {
            "matched": False,
            "reason": "needs_review" if best_score >= REVIEW_THRESHOLD else ("low_confidence" if ranked else "no_results"),
            "score": round(best_score, 3),
            "candidates": [
                _candidate_summary(m, s, ev) for m, s, ev in ranked[:REVIEW_CANDIDATES] if s >= REVIEW_THRESHOLD
            ],
            "queries": queries_run,
            "searched": len(metas),
            "errors": errors,
        }
        # 待确认候选才进入封面裁决；只比分数最高的 REVIEW_CANDIDATES 个，高置信度自动绑定不受影响。
        top = [x for x in ranked[:REVIEW_CANDIDATES] if x[1] >= REVIEW_THRESHOLD]
        if top and self._cover_ready():
            bound = self._cover_decide(book_id, top, result, language=book.language, is_ai=book.is_ai)
            if bound is not None:
                return bound
        # 全部请求都失败时不记录，免得把「网络问题」当成「没匹配上」
        if not (errors and not metas):
            self.store.set_attempt(book_id, {**result, "titles": book.titles})
        return result

    # ---- 封面裁决 ----
    def _cover_ready(self) -> bool:
        m = self.cover_matcher
        return m is not None and (not hasattr(m, "enabled") or m.enabled())

    def _cover_decide(self, book_id, top, result, *, language, is_ai):
        """对 top 候选做封面比对；写入证据，裁决通过则绑定并返回装饰后的绑定结果，否则返回 None。"""
        try:
            cover_candidate, cover_evidence, cover_method = self.cover_matcher.compare(
                book_id, [m for m, _, _ in top], language=language, is_ai=is_ai
            )
        except Exception as exc:  # 封面比对故障不能影响原有匹配结果
            cover_candidate, cover_evidence, cover_method = None, {"reason": "error", "error": type(exc).__name__}, None
        if cover_evidence:
            cover_value = cover_evidence.get("distance", cover_evidence.get("reason", "unavailable"))
            result["evidence"] = {"cover": cover_value}
            for candidate in result.get("candidates") or []:
                candidate["evidence"] = {**(candidate.get("evidence") or {}), "cover": cover_value}
        if cover_candidate is None or not cover_method:
            return None
        chosen = next((item for item in top if item[0] is cover_candidate), None)
        if chosen is None:
            chosen = next((item for item in top if int(item[0].get("gid", -1)) == int(cover_candidate.get("gid", -2))), None)
        if chosen is None:
            return None
        meta, score, evidence = chosen
        gid, token = int(meta["gid"]), meta["token"]
        bind_evidence = {**(evidence or {}), "cover": int(cover_evidence.get("distance", 0))}
        self.store.set_binding(book_id, gid, token, score=round(score, 3), evidence=bind_evidence, method=cover_method)
        now = int(time.time())
        if "filecount" in meta or "tags" in meta:  # 刚从 gdata 来的完整元数据
            data = format_gallery(meta)
            self.store.set_cached(gid, data, now)
        else:
            # 存档候选摘要（没有 tags）：已有完整缓存就沿用；否则放一份「已过期」的占位缓存
            # （fetched_at=1），让显示名可立即重算，且下次打开详情页会重新取完整数据。
            cached = self.store.get_cached(gid)
            if cached:
                data, now = cached
            else:
                data = {"filesize": 0, "uploader": None, "expunged": False, "torrentcount": 0, "tags": [], **meta}
                data.pop("score", None)
                data.pop("evidence", None)
                now = 1
                self.store.set_cached(gid, data, now)
        return self._decorate(data, now, self.store.get_binding(book_id), None, book_id)

    def cover_retry_pending(self, limit: int = 1) -> list[str]:
        """needs_review 且封面裁决缺失/已过期的书（只读本地数据，不访问 E 站）。"""
        if not self._cover_ready():
            return []
        out = []
        for row in self.store.needs_review_attempts("ehentai"):
            result = row["result"]
            cands = result.get("candidates") or []
            info = BookInfo(titles=result.get("titles") or [])
            is_ai = info.is_ai
            if not self.cover_matcher.has_verdict(row["target_id"], cands, info.language, is_ai):
                out.append(row["target_id"])
                if len(out) >= limit:
                    break
        return out

    def cover_retry(self, book_id: str) -> dict | None:
        """只用存档候选重做封面比对：不搜索 E 站，只取候选缩略图和 Komga 缩略图。"""
        if not self._cover_ready() or self.store.get_binding(book_id) is not None:
            return None
        attempt = self.store.get_attempt(book_id)
        if not attempt or attempt.get("reason") != "needs_review" or not attempt.get("candidates"):
            return None
        top = [(c, float(c.get("score") or 0), c.get("evidence") or {}) for c in attempt["candidates"][:REVIEW_CANDIDATES]]
        titles = attempt.get("titles") or []
        # 本地书的语言从存档书名解析：语言不同要走 cover_other_language（去掉 language: 标签）
        info = BookInfo(titles=titles)
        bound = self._cover_decide(book_id, top, attempt, language=info.language, is_ai=info.is_ai)
        if bound is not None:
            return bound
        self.store.set_attempt(book_id, attempt)  # 记下新的封面证据
        return {"matched": False, "reason": "needs_review", "cover": attempt.get("evidence")}

    def bind(self, book_id: str, gallery_ref: str) -> dict:
        gid, token = parse_gallery_ref(gallery_ref)
        try:
            self._ensure_eh_available()
            meta = self.client.gdata_one(gid, token)  # 先验证再落库
        except (EhBannedError, EhRateLimitError) as e:
            self._notify_eh_error(e)
            raise
        self.store.set_binding(book_id, gid, token, method="manual")
        now = int(time.time())
        data = format_gallery(meta)
        self.store.set_cached(gid, data, now)
        return self._decorate(data, now, self.store.get_binding(book_id), None, book_id)

    def unbind(self, book_id: str) -> dict:
        self.store.unbind(book_id)
        # 解绑后重算出的回落值（或 null），前端据此就地更新映射
        return {"matched": False, "display_title": self.store.display_title_value(str(book_id), "book")}

    # ---- 评论 / 收藏数 / 评分人数（同一个画廊页） ----
    def get_comments(self, book_id: str, *, force: bool = False) -> dict:
        binding = self.store.get_binding(book_id)
        if binding is None:
            return {"matched": False}
        gid, token = binding["gid"], binding["token"]
        now = int(time.time())
        cached = self.store.get_page(gid)
        error = None
        if cached and not force and now - cached[1] <= PAGE_CACHE_TTL:
            page, fetched_at = cached
        else:
            try:
                self._ensure_eh_available()
                page, fetched_at = self.client.gallery_page(gid, token), now
                self.store.set_page(gid, page, now)
            except (EhBannedError, EhRateLimitError) as e:
                self._notify_eh_error(e)
                raise
            except EhentaiError as e:
                if not cached:
                    raise
                (page, fetched_at), error = cached, str(e)
        out = {"matched": True, "comments": page["comments"], "stats": page["stats"], "fetched_at": fetched_at}
        if error:
            out["error"] = error
        return out

    # ---- 输出 ----
    def _format_tags(self, tags: list[str]) -> list[dict]:
        out = []
        for raw in tags:
            ns, _, val = raw.partition(":") if ":" in raw else ("", "", raw)
            zh = self.store.translate(ns, val)
            label = namespace_label(self.store, ns) if ns else ""
            out.append(
                {
                    "raw": raw,
                    "namespace": ns,
                    "value": val,
                    "value_zh": zh,
                    "display": f"{label}：{zh or val}" if label else (zh or val),
                    "common": ns in CORE_NAMESPACES,
                }
            )
        out.sort(key=lambda x: (not x["common"], x["namespace"], x["value"]))
        return out

    def _decorate(self, data: dict, fetched_at: int, binding: dict | None, error: str | None, book_id: str | None = None) -> dict:
        now = int(time.time())
        out = {"matched": True, **data}
        raw_tags = data.get("tags") or []
        if binding and binding.get("method") == "cover_other_language":
            raw_tags = [tag for tag in raw_tags if not str(tag).startswith("language:")]
        out["tags"] = self._format_tags(raw_tags)
        out["fetched_at"] = fetched_at
        out["stale"] = bool(error) or (now - fetched_at) > CACHE_TTL
        if error:
            out["error"] = error
        if binding:
            out["score"] = binding.get("score")
            out["evidence"] = binding.get("evidence")
            out["bind_method"] = binding.get("method")
        out["display_title"] = self.store.display_title_value(str(book_id), "book") if book_id is not None else None
        page = self.store.get_page(int(data["gid"]))
        if page:
            out["stats"] = page[0]["stats"]
        return out
