"""Bangumi 系列匹配 / 绑定 / 取数。结构与 E-Hentai 的 ScraperService 对齐：三档阈值、失败回退旧缓存。"""
from __future__ import annotations

import time

from .bangumi import BangumiClient, BangumiError, format_subject, score_subject, series_query
from .config import AUTO_BIND_THRESHOLD, BGM_CACHE_TTL, REVIEW_CANDIDATES, REVIEW_THRESHOLD
from .service import unbound_view
from .store import Store

SOURCE = "bangumi"


def parse_subject_ref(ref) -> int:
    import re

    m = re.search(r"(?:subject/)?(\d+)\s*$", str(ref or "").strip())
    if not m:
        raise ValueError("无法解析 Bangumi 条目：请给 bgm.tv/subject/ID 链接或数字 ID")
    return int(m.group(1))


class BangumiService:
    def __init__(self, store: Store, client: BangumiClient):
        self.store = store
        self.client = client

    def _load(self, subject_id: int, *, force=False) -> tuple[dict, int, str | None]:
        now = int(time.time())
        cached = self.store.get_source_cache(SOURCE, subject_id)
        if cached and not force and now - cached[1] <= BGM_CACHE_TTL:
            return cached[0], cached[1], None
        try:
            data = format_subject(self.client.subject(subject_id))
        except BangumiError as e:
            if cached:
                return cached[0], cached[1], str(e)
            raise
        self.store.set_source_cache(SOURCE, subject_id, data, now)
        return data, now, None

    def _output(self, data, fetched_at, binding, error, series_id: str | None = None):
        out = {"matched": True, **data, "fetched_at": fetched_at, "stale": bool(error)}
        if error:
            out["error"] = error
        if binding:
            out.update(score=binding.get("score"), evidence=binding.get("evidence"), bind_method=binding.get("method"))
        out["display_title"] = self.store.display_title_value(str(series_id), "series") if series_id is not None else None
        return out

    def get(self, series_id: str, *, force=False) -> dict:
        b = self.store.get_ext_binding(series_id, SOURCE)
        if b is None:
            return unbound_view(self.store.get_ext_attempt(series_id, SOURCE))
        data, fetched_at, error = self._load(int(b["ext_id"]), force=force)
        return self._output(data, fetched_at, b, error, series_id)

    def match(self, series_id: str, titles: list[str]) -> dict:
        titles = [t for t in titles or [] if t and str(t).strip()]
        self.store.set_seen_titles(series_id, "series", titles)
        if not titles:
            return {"matched": False, "reason": "no_titles"}
        queries, seen = [], set()
        for t in titles:
            q = series_query(t)
            if q and q.lower() not in seen:
                seen.add(q.lower())
                queries.append(q)

        found: dict[int, dict] = {}
        errors = []
        ranked = []
        for q in queries[:3]:
            try:
                for s in self.client.search(q):
                    found[int(s["id"])] = s
            except BangumiError as e:
                errors.append(f"{q}: {e}")
            ranked = sorted(((s, *score_subject(titles, s)) for s in found.values()), key=lambda x: x[2].get("raw", x[1]), reverse=True)
            if ranked and ranked[0][1] >= AUTO_BIND_THRESHOLD:
                break

        best = ranked[0][1] if ranked else 0.0
        if ranked and best >= AUTO_BIND_THRESHOLD:
            s, score, ev = ranked[0]
            self.store.set_ext_binding(series_id, SOURCE, s["id"], score=round(score, 3), evidence=ev, method="auto")
            return self.get(series_id)
        result = {
            "matched": False,
            "reason": "needs_review" if best >= REVIEW_THRESHOLD else ("low_confidence" if ranked else "no_results"),
            "score": round(best, 3),
            "candidates": [
                {k: format_subject(s)[k] for k in ("id", "url", "title", "title_cn", "platform", "is_series", "date", "cover")}
                | {"score": round(sc, 3), "evidence": ev}
                for s, sc, ev in ranked[:REVIEW_CANDIDATES]
                if sc >= REVIEW_THRESHOLD
            ],
            "queries": queries[:3],
            "errors": errors,
        }
        # 全部请求都失败时不记录，免得把「网络问题」当成「没匹配上」
        if not (errors and not found):
            self.store.set_ext_attempt(series_id, SOURCE, {**result, "titles": titles})
        return result

    def bind(self, series_id: str, ref) -> dict:
        sid = parse_subject_ref(ref)
        data, fetched_at, _ = self._load(sid, force=True)  # 先验证条目存在
        self.store.set_ext_binding(series_id, SOURCE, sid, method="manual")
        return self._output(data, fetched_at, self.store.get_ext_binding(series_id, SOURCE), None, series_id)

    def unbind(self, series_id: str) -> dict:
        self.store.unbind_ext(series_id, SOURCE)
        return {"matched": False, "display_title": self.store.display_title_value(str(series_id), "series")}
