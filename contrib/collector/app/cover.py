"""封面哈希与候选裁决（唯一实现：``CoverMatcher.compare``）。

候选图片字节由调用方注入的 ImageProxy 取得，本模块不自己开 E 站通道。

``dHash`` 使用 9x8 灰度图的相邻横向像素比较，``aHash`` 使用 8x8 灰度图与平均值比较；
两者都是 64 位整数。最终距离取两个汉明距离中较大的一个。

安全上限：解码前先看像素数（> ``COVER_MAX_PIXELS`` 直接拒绝）；JPEG 用 ``draft`` 在解码
阶段就缩小；Komga 缩略图响应流式读取，超过 5 MB 立即中止。
"""
from __future__ import annotations

from dataclasses import dataclass
from io import BytesIO
import os
import re
from typing import Any, Iterable, Mapping
from urllib.parse import quote

import httpx
from PIL import Image

from .config import (
    COVER_CACHE_TTL,
    COVER_MARGIN,
    COVER_MATCH_MAX,
    COVER_MAX_LOCAL_BYTES,
    COVER_MAX_PIXELS,
    COVER_RETRY_TTL,
    KOMGA_BASE_URL,
    REQUEST_TIMEOUT,
)
from .titleparse import has_ai_marker

_BOOK_ID_RE = re.compile(r"^[0-9A-Za-z]{6,32}$")
_NON_LANGUAGES = ("translated", "rewrite", "speechless", "text cleaned")


@dataclass(frozen=True)
class CoverHash:
    """64 位 dHash/aHash，值域均为无符号整数。"""

    dhash: int
    ahash: int

    def distance(self, other: "CoverHash") -> int:
        """两个封面的保守距离（两种哈希距离的较大值）。"""
        return max((self.dhash ^ other.dhash).bit_count(), (self.ahash ^ other.ahash).bit_count())


class CoverImageError(Exception):
    """图片过大 / 无法解码。"""


def _gray(value) -> Image.Image:
    """解码为较小的灰度图：先查像素上限，再 draft/缩小，不做整图复制。"""
    if isinstance(value, Image.Image):
        if value.size[0] * value.size[1] > COVER_MAX_PIXELS:
            raise CoverImageError("image too large")
        img = value.convert("L")
    else:
        img = Image.open(BytesIO(value))  # bytes/bytearray/memoryview 均可，无额外拷贝
        if img.size[0] * img.size[1] > COVER_MAX_PIXELS:
            img.close()
            raise CoverImageError("image too large")
        img.draft("L", (512, 512))  # 仅对 JPEG 生效：解码时直接按比例缩小
        img = img.convert("L")
    if max(img.size) > 512:
        img.thumbnail((512, 512), Image.Resampling.BILINEAR)
    return img


def image_hash(value) -> CoverHash:
    """计算一张图片的 64 位 dHash 和 aHash；过大或解码失败会抛异常，由上层记为不可用。"""
    gray = _gray(value)
    d = gray.resize((9, 8), Image.Resampling.LANCZOS)
    dh = 0
    for y in range(8):
        for x in range(8):
            dh = (dh << 1) | int(d.getpixel((x, y)) > d.getpixel((x + 1, y)))

    a = gray.resize((8, 8), Image.Resampling.LANCZOS)
    pixels = list(a.tobytes())
    avg = sum(pixels) / len(pixels)
    ah = 0
    for pixel in pixels:
        ah = (ah << 1) | int(pixel >= avg)
    return CoverHash(dhash=dh, ahash=ah)


def distance(left, right) -> int:
    """返回两个图片/哈希的封面距离。"""
    lh = left if isinstance(left, CoverHash) else image_hash(left)
    rh = right if isinstance(right, CoverHash) else image_hash(right)
    return lh.distance(rh)


def valid_book_id(book_id) -> bool:
    return bool(_BOOK_ID_RE.fullmatch(str(book_id or "")))


def _candidate_key(c: Mapping[str, Any]) -> str:
    return str(c.get("gid") or c.get("workno") or c.get("thumb") or c.get("cover") or "")


def _is_ai_candidate(c: Mapping[str, Any]) -> bool:
    tags = c.get("tags") or []
    title = " ".join(str(c.get(key) or "") for key in ("title", "title_jpn"))
    normalized = {str(t).strip().lower().replace("_", " ").replace("-", " ") for t in tags}
    ev_ai = (c.get("evidence") or {}).get("ai", 0)  # 存档候选没有 tags，匹配时的 AI 扣分写在 evidence 里
    ev_conflict = isinstance(ev_ai, (int, float)) and ev_ai < 0
    return "other:ai generated" in normalized or any(has_ai_marker(str(t)) for t in tags) or has_ai_marker(title) or ev_conflict


def _candidate_language(c: Mapping[str, Any]) -> str | None:
    for t in c.get("tags") or []:
        t = str(t)
        if t.startswith("language:") and t.split(":", 1)[1] not in _NON_LANGUAGES:
            return t.split(":", 1)[1]
    lang = c.get("language")
    return str(lang) if lang else None


class CoverMatcher:
    """本地 Komga 封面与外部候选封面的只读比对器（唯一的裁决实现）。

    只使用 ``GET /api/v1/books/{id}/thumbnail``，绝不写 Komga。候选图片由注入的
    ImageProxy 获取（ehgt.org 图片 CDN 不占 E 站请求槽，只受图片并发上限约束）。
    """

    def __init__(self, store, image_proxy=None, *, http_client=None):
        self.store = store
        self.image_proxy = image_proxy
        self.http_client = http_client

    @staticmethod
    def enabled() -> bool:
        # 环境变量在运行时读取，方便容器注入；密钥不复制到任何其它地方。
        return bool(os.environ.get("KOMGA_API_KEY", "").strip())

    # ---- 本地封面 ----
    def _local_bytes(self, book_id: str):
        key = os.environ.get("KOMGA_API_KEY", "").strip()
        if not key or not valid_book_id(book_id):
            return None
        base = os.environ.get("KOMGA_BASE_URL", KOMGA_BASE_URL).rstrip("/")
        url = f"{base}/api/v1/books/{quote(str(book_id), safe='')}/thumbnail"
        headers = {"X-API-Key": key}
        try:
            if self.http_client is None:
                with httpx.Client(timeout=REQUEST_TIMEOUT) as owned:
                    return self._read_capped(owned, url, headers)
            return self._read_capped(self.http_client, url, headers)
        except Exception:  # Komga 离线 / 超时 / 401 / 超限都按封面不可用处理；不记录异常文本（可能含 URL）
            return None

    @staticmethod
    def _read_capped(client, url, headers):
        cap = COVER_MAX_LOCAL_BYTES
        if hasattr(client, "stream"):
            with client.stream("GET", url, headers=headers, timeout=REQUEST_TIMEOUT) as response:
                if response.status_code != 200:
                    return None
                declared = response.headers.get("content-length")
                if declared and declared.isdigit() and int(declared) > cap:
                    return None
                body = bytearray()
                for chunk in response.iter_bytes():
                    body += chunk
                    if len(body) > cap:
                        return None  # 立即中止
                return body
        response = client.get(url, headers=headers, timeout=REQUEST_TIMEOUT)
        if response.status_code != 200 or len(response.content) > cap:
            return None
        return response.content

    def _local_hash(self, book_id: str) -> CoverHash | None:
        cached = self.store.get_cover_hash(book_id)
        if cached is not None:
            return CoverHash(dhash=cached[0], ahash=cached[1])
        raw = self._local_bytes(book_id)
        if raw is None:
            return None
        try:
            h = image_hash(raw)
        except Exception:
            return None
        self.store.set_cover_hash(book_id, h.dhash, h.ahash)
        return h

    # ---- 裁决 ----
    @staticmethod
    def fingerprint(candidates, language: str | None, is_ai: bool) -> str:
        return f"lang={language or ''};ai={int(bool(is_ai))}|" + "|".join(sorted(_candidate_key(c) for c in candidates))

    def has_verdict(self, book_id: str, candidates, language: str | None = None, is_ai: bool = False) -> bool:
        """这组候选是否已有未过期的裁决（瞬时失败用短 TTL，已比对用长 TTL）。"""
        fp = self.fingerprint(list(candidates), language, is_ai)
        return self.store.get_cover_attempt(str(book_id), fp, COVER_CACHE_TTL, COVER_RETRY_TTL) is not None

    def _remember(self, book_id, fp, candidate_id, evidence, method, *, transient=False):
        self.store.set_cover_attempt(
            str(book_id), fp, {"candidate_id": candidate_id, "evidence": evidence, "method": method, "transient": transient}
        )
        return evidence

    def compare(self, book_id: str, candidates: Iterable[Mapping[str, Any]], *, language: str | None = None, is_ai: bool = False):
        """返回 ``(candidate, evidence, method)``；无法裁决时 candidate 为 None。

        任何一张候选封面取不到 / 解码失败（errors > 0）都视为「无法裁决」：不绑定，
        且结果只按短 TTL 缓存，稍后重试。只有完整比对过且不匹配才用长 TTL。
        """
        candidates = list(candidates)
        book_id = str(book_id)
        fp = self.fingerprint(candidates, language, is_ai)
        cached = self.store.get_cover_attempt(book_id, fp, COVER_CACHE_TTL, COVER_RETRY_TTL)
        if cached is not None:
            cand_id = cached.get("candidate_id")
            selected = next((c for c in candidates if _candidate_key(c) == str(cand_id)), None) if cand_id else None
            return selected, cached.get("evidence") or {"reason": "cached"}, cached.get("method") if selected else None

        local = self._local_hash(book_id)
        if local is None:
            return None, self._remember(book_id, fp, None, {"reason": "local_unavailable"}, None, transient=True), None

        # AI 冲突永远不能靠封面放行。
        filtered = [c for c in candidates if is_ai or not _is_ai_candidate(c)]
        if not filtered:
            return None, self._remember(book_id, fp, None, {"reason": "ai_conflict", "compared": 0}, None), None

        scored: list[tuple[int, Mapping[str, Any]]] = []
        errors = 0
        for candidate in filtered:
            url = candidate.get("thumb") or candidate.get("cover")
            if not url or self.image_proxy is None:
                errors += 1  # 缺图也算错误
                continue
            try:
                scored.append((local.distance(image_hash(self.image_proxy.get(url)[0])), candidate))
            except Exception:
                errors += 1
        if errors:
            evidence = {"reason": "unavailable", "compared": len(scored), "errors": errors}
            return None, self._remember(book_id, fp, None, evidence, None, transient=True), None

        scored.sort(key=lambda pair: pair[0])
        best_distance, best = scored[0]
        evidence = {"distance": best_distance, "compared": len(scored), "errors": 0}
        if best_distance > int(os.environ.get("COVER_MATCH_MAX", str(COVER_MATCH_MAX))):
            evidence["reason"] = "over_threshold"
            return None, self._remember(book_id, fp, None, evidence, None), None
        margin = int(os.environ.get("COVER_MARGIN", str(COVER_MARGIN)))
        if len(scored) > 1 and scored[1][0] - best_distance < margin:
            evidence.update(second_distance=scored[1][0], reason="insufficient_margin")
            return None, self._remember(book_id, fp, None, evidence, None), None
        cand_lang = _candidate_language(best)
        method = "cover_other_language" if language and cand_lang and language.lower() != cand_lang.lower() else "cover"
        self._remember(book_id, fp, _candidate_key(best), evidence, method)
        return best, evidence, method
