"""DLsite 按书匹配 / 绑定 / 取数。

匹配顺序：
1. 书名里有作品编号（RJ01234567）→ 直接绑定；
2. 否则用书名 + 已绑定 E-Hentai 画廊的日文/英文标题（中文译名在 DLsite 搜不到时靠它）搜索打分。
"""
from __future__ import annotations

import time

from .config import AUTO_BIND_THRESHOLD, DLSITE_CACHE_TTL, REVIEW_CANDIDATES, REVIEW_THRESHOLD
from .dlsite import DlsiteClient, DlsiteError, find_workno, format_product, score_work
from .service import _search_term, unbound_view
from .store import Store
from .titleparse import parse_title

SOURCE = "dlsite"


def parse_work_ref(ref) -> str:
    w = find_workno([str(ref or "")])
    if not w:
        raise ValueError("无法解析 DLsite 作品：请给作品页链接或 RJ/BJ/VJ 编号")
    return w


class DlsiteService:
    def __init__(self, store: Store, client: DlsiteClient, cover_matcher=None):
        self.store = store
        self.client = client
        self.cover_matcher = cover_matcher

    def set_cover_matcher(self, matcher):
        self.cover_matcher = matcher

    def _load(self, workno: str, *, force=False):
        now = int(time.time())
        cached = self.store.get_source_cache(SOURCE, workno)
        if cached and not force and now - cached[1] <= DLSITE_CACHE_TTL:
            return cached[0], cached[1], None
        try:
            data = format_product(self.client.product(workno))
        except DlsiteError as e:
            if cached:
                return cached[0], cached[1], str(e)
            raise
        self.store.set_source_cache(SOURCE, workno, data, now)
        return data, now, None

    def _output(self, data, fetched_at, binding, error, book_id: str | None = None):
        out = {"matched": True, **data, "fetched_at": fetched_at, "stale": bool(error)}
        if error:
            out["error"] = error
        if binding:
            out.update(score=binding.get("score"), evidence=binding.get("evidence"), bind_method=binding.get("method"))
        out["display_title"] = self.store.display_title_value(str(book_id), "book") if book_id is not None else None
        return out

    def get(self, book_id: str, *, force=False) -> dict:
        b = self.store.get_ext_binding(book_id, SOURCE)
        if b is None:
            return unbound_view(self.store.get_ext_attempt(book_id, SOURCE))
        data, fetched_at, error = self._load(b["ext_id"], force=force)
        return self._output(data, fetched_at, b, error, book_id)

    def _eh_titles(self, book_id: str) -> list[str]:
        """已绑定 E-Hentai 时，借画廊的日文/英文标题（DLsite 是日文站）。"""
        b = self.store.get_binding(book_id)
        cached = self.store.get_cached(b["gid"]) if b else None
        if not cached:
            return []
        return [t for t in (cached[0].get("title_jpn"), cached[0].get("title")) if t]

    def match(self, book_id: str, titles: list[str]) -> dict:
        titles = [t for t in titles or [] if t and str(t).strip()]
        self.store.set_seen_titles(book_id, "book", titles)
        workno = find_workno(titles)
        if workno:
            data, fetched_at, _ = self._load(workno, force=True)
            ev = {"workno": "from_title", "score": 1.0}
            self.store.set_ext_binding(book_id, SOURCE, workno, score=1.0, evidence=ev, method="auto")
            return self.get(book_id)

        all_titles = titles + [t for t in self._eh_titles(book_id) if t not in titles]
        if not all_titles:
            return {"matched": False, "reason": "no_titles"}
        parsed = [parse_title(t) for t in all_titles]
        names = list(dict.fromkeys(n for p in parsed for n in p.names))

        queries = []
        for p in parsed:
            for core in p.titles[:1]:
                q = _search_term(core)
                if len(q) >= 2 and q.lower() not in {x.lower() for x in queries}:
                    queries.append(q)

        found, errors, ranked = {}, [], []
        for q in queries[:3]:
            for floor in ("maniax", "home"):
                try:
                    for w in self.client.search(q, floor):
                        found.setdefault(w["workno"], w)
                except DlsiteError as e:
                    errors.append(f"{q}: {e}")
                if found:
                    break  # 成人区搜到了就不再搜全年龄区
            ranked = sorted(((w, *score_work(all_titles, names, w)) for w in found.values()), key=lambda x: x[2].get("raw", x[1]), reverse=True)
            if ranked and ranked[0][1] >= AUTO_BIND_THRESHOLD:
                break

        best = ranked[0][1] if ranked else 0.0
        if ranked and best >= AUTO_BIND_THRESHOLD:
            w, score, ev = ranked[0]
            self._load(w["workno"], force=True)
            self.store.set_ext_binding(book_id, SOURCE, w["workno"], score=round(score, 3), evidence=ev, method="auto")
            return self.get(book_id)
        result = {
            "matched": False,
            "reason": "needs_review" if best >= REVIEW_THRESHOLD else ("low_confidence" if ranked else "no_results"),
            "score": round(best, 3),
            "candidates": [w | {"score": round(s, 3), "evidence": ev} for w, s, ev in ranked[:REVIEW_CANDIDATES] if s >= REVIEW_THRESHOLD],
            "queries": queries[:3],
            "errors": errors,
        }
        # 只比分数最高的 REVIEW_CANDIDATES 个待确认候选。
        top = sorted((x for x in ranked if x[1] >= REVIEW_THRESHOLD), key=lambda x: x[1], reverse=True)[:REVIEW_CANDIDATES]
        if top and self._cover_ready():
            bound = self._cover_decide(book_id, top, result, is_ai=any("ai" in p.flags for p in parsed))
            if bound is not None:
                return bound
        # 全部请求都失败时不记录，免得把「网络问题」当成「没匹配上」
        if not (errors and not found):
            self.store.set_ext_attempt(book_id, SOURCE, {**result, "titles": all_titles})
        return result

    # ---- 封面裁决 ----
    def _cover_ready(self) -> bool:
        m = self.cover_matcher
        return m is not None and (not hasattr(m, "enabled") or m.enabled())

    def _cover_decide(self, book_id, top, result, *, is_ai):
        """对 top 候选做封面比对；通过则绑定并返回绑定结果，否则返回 None（证据写进 result）。"""
        try:
            cover_candidate, cover_evidence, cover_method = self.cover_matcher.compare(
                book_id, [w for w, _, _ in top], language=None, is_ai=is_ai
            )
        except Exception as exc:  # 封面不可用时保持原待确认结果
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
            chosen = next((item for item in top if item[0].get("workno") == cover_candidate.get("workno")), None)
        if chosen is None:
            return None
        work, score, evidence = chosen
        self._load(work["workno"], force=True)
        bind_evidence = {**(evidence or {}), "cover": int(cover_evidence.get("distance", 0))}
        self.store.set_ext_binding(book_id, SOURCE, work["workno"], score=round(score, 3), evidence=bind_evidence, method=cover_method)
        return self.get(book_id)

    def cover_retry_pending(self, limit: int = 1) -> list[str]:
        """needs_review 且封面裁决缺失/已过期的书（只读本地数据，不访问 E 站）。"""
        if not self._cover_ready():
            return []
        out = []
        for row in self.store.needs_review_attempts(SOURCE):
            result = row["result"]
            is_ai = any("ai" in parse_title(t).flags for t in result.get("titles") or [])
            if not self.cover_matcher.has_verdict(row["target_id"], result.get("candidates") or [], None, is_ai):
                out.append(row["target_id"])
                if len(out) >= limit:
                    break
        return out

    def cover_retry(self, book_id: str) -> dict | None:
        """只用存档候选重做封面比对（只取候选封面和 Komga 缩略图，不重新搜索 DLsite）。"""
        if not self._cover_ready() or self.store.get_ext_binding(book_id, SOURCE) is not None:
            return None
        attempt = self.store.get_ext_attempt(book_id, SOURCE)
        if not attempt or attempt.get("reason") != "needs_review" or not attempt.get("candidates"):
            return None
        attempt.pop("at", None)
        top = [(c, float(c.get("score") or 0), c.get("evidence") or {}) for c in attempt["candidates"][:REVIEW_CANDIDATES]]
        is_ai = any("ai" in parse_title(t).flags for t in attempt.get("titles") or [])
        bound = self._cover_decide(book_id, top, attempt, is_ai=is_ai)
        if bound is not None:
            return bound
        self.store.set_ext_attempt(book_id, SOURCE, attempt)
        return {"matched": False, "reason": "needs_review", "cover": attempt.get("evidence")}

    def bind(self, book_id: str, ref) -> dict:
        workno = parse_work_ref(ref)
        data, fetched_at, _ = self._load(workno, force=True)  # 先验证作品存在
        self.store.set_ext_binding(book_id, SOURCE, workno, method="manual")
        return self._output(data, fetched_at, self.store.get_ext_binding(book_id, SOURCE), None, book_id)

    def unbind(self, book_id: str) -> dict:
        self.store.unbind_ext(book_id, SOURCE)
        return {"matched": False, "display_title": self.store.display_title_value(str(book_id), "book")}
