#!/usr/bin/env python3
"""Manage the dynamic-cover allow list without third-party dependencies."""

from __future__ import annotations

import argparse
import io
import json
import math
import random
import re
import sys
import urllib.error
import urllib.parse
import urllib.request


DEFAULT_SERVER = "http://127.0.0.1:25611"
ID_RE = re.compile(r"^[0-9A-Z]{8,32}$")


class ApiError(Exception):
    def __init__(self, status: int, detail: str):
        super().__init__(detail)
        self.status = status
        self.detail = detail


def _path_target(value: str) -> tuple[str, str]:
    """Return (kind, id) for a raw ID or Komga /series/ or /book/ URL."""
    if ID_RE.fullmatch(value):
        return "id", value
    parsed = urllib.parse.urlsplit(value)
    if (parsed.scheme and (parsed.scheme not in ("http", "https") or not parsed.netloc)
            or parsed.username is not None or parsed.password is not None):
        raise ValueError("请输入系列/书籍 ID，或 Komga 的系列/书页链接")
    match = re.search(r"(?:^|/)(series|book)/([0-9A-Z]{8,32})(?:/read)?/?$", parsed.path)
    if not match:
        raise ValueError("请输入系列/书籍 ID，或 Komga 的系列/书页链接")
    return match.group(1), match.group(2)


class Client:
    def __init__(self, server: str):
        parsed = urllib.parse.urlsplit(server)
        if parsed.scheme not in ("http", "https") or not parsed.netloc or parsed.query or parsed.fragment:
            raise ValueError("--server 必须是无查询参数的 HTTP(S) 地址")
        self.server = server.rstrip("/")

    def request(self, method: str, path: str):
        req = urllib.request.Request(self.server + path, method=method)
        try:
            with urllib.request.urlopen(req, timeout=30) as response:
                body = response.read()
                status = response.status
        except urllib.error.HTTPError as exc:
            try:
                body = exc.read()
                payload = json.loads(body)
                detail = payload.get("detail", f"HTTP {exc.code}") if isinstance(payload, dict) else f"HTTP {exc.code}"
            except (OSError, ValueError, TypeError):
                detail = f"HTTP {exc.code}"
            raise ApiError(exc.code, str(detail)) from None
        except (OSError, urllib.error.URLError):
            raise ApiError(0, "服务连接失败") from None
        try:
            return json.loads(body)
        except (ValueError, UnicodeError):
            raise ApiError(status, "服务返回的 JSON 不合法") from None

    def series_id(self, kind: str, value: str) -> str:
        if kind == "series":
            return value
        if kind == "id":
            try:
                result = self.request("GET", "/api/motion/series/" + value)
            except ApiError as exc:
                if exc.status != 404:
                    raise
            else:
                return self._resolved_id(result)
        result = self.request("GET", "/api/motion/series-of-book/" + urllib.parse.quote(value, safe=""))
        return self._resolved_id(result)

    @staticmethod
    def _resolved_id(result) -> str:
        value = result.get("series_id") if isinstance(result, dict) else result
        if not isinstance(value, str) or not ID_RE.fullmatch(value):
            raise ApiError(502, "服务没有返回合法的系列 ID")
        return value


def _print_result(prefix: str, value: str, detail: str | None = None) -> None:
    print(f"{prefix} {value}" + (f"：{detail}" if detail else ""))


def _mutate(client: Client, command: str, values: list[str]) -> int:
    code = 0
    for raw in values:
        try:
            kind, target = _path_target(raw)
            series_id = client.series_id(kind, target)
            path = "/api/motion/allow/" + urllib.parse.quote(series_id, safe="")
            client.request("PUT" if command == "add" else "DELETE", path)
            _print_result("已加入" if command == "add" else "已移除", series_id)
        except ValueError as exc:
            _print_result("被拒", raw, str(exc))
            code = 1
        except ApiError as exc:
            if command == "add" and exc.status == 403:
                _print_result("被拒", raw, exc.detail)
            else:
                _print_result("失败", raw, exc.detail)
            code = 1
    return code


def colorfulness(image_bytes: bytes) -> float:
    """Hasler–Süsstrunk 色彩度：黑白/灰度图接近 0，普通彩色封面通常 30 以上。需要 Pillow。"""
    from PIL import Image  # 只有 auto 子命令用到，其余功能仍然零依赖

    with Image.open(io.BytesIO(image_bytes)) as img:
        img = img.convert("RGB")
        img.thumbnail((160, 160))
        pixels = list(img.get_flattened_data()) if hasattr(img, "get_flattened_data") else list(img.getdata())
    rg = [r - g for r, g, _ in pixels]
    yb = [0.5 * (r + g) - b for r, g, b in pixels]

    def mean_std(values):
        m = sum(values) / len(values)
        return m, math.sqrt(sum((v - m) ** 2 for v in values) / len(values))

    m_rg, s_rg = mean_std(rg)
    m_yb, s_yb = mean_std(yb)
    return math.hypot(s_rg, s_yb) + 0.3 * math.hypot(m_rg, m_yb)


def _candidates(client: Client, min_rating: float, shuffle: bool) -> list[tuple[str, float]]:
    """已匹配的书（book_id, 评分）：E 站评分优先，没有就用 DLsite 评分。"""
    ratings = client.request("GET", "/api/ratings")
    if not isinstance(ratings, dict):
        raise ApiError(502, "评分响应不合法")
    out = []
    for book_id, info in ratings.items():
        if not isinstance(info, dict) or not ID_RE.fullmatch(str(book_id)):
            continue
        score = info.get("eh") if isinstance(info.get("eh"), (int, float)) else info.get("dl")
        if isinstance(score, (int, float)) and score >= min_rating:
            out.append((book_id, float(score)))
    if shuffle:
        random.shuffle(out)
    else:
        out.sort(key=lambda item: item[1], reverse=True)
    return out


def _thumb_url(client: Client, book_id: str) -> str:
    book = client.request("GET", "/api/books/" + book_id)
    thumb = book.get("thumb") if isinstance(book, dict) else None
    if not isinstance(thumb, str) or not thumb:
        raise ApiError(404, "没有封面缩略图")
    return thumb


def _cover_bytes(client: Client, thumb: str) -> bytes:
    req = urllib.request.Request(client.server + "/api/img?url=" + urllib.parse.quote(thumb, safe=""))
    try:
        with urllib.request.urlopen(req, timeout=30) as response:
            return response.read(5 * 1024 * 1024)
    except (OSError, urllib.error.URLError):
        raise ApiError(0, "封面下载失败") from None


def _auto(client: Client, count: int, min_rating: float, min_color: float, shuffle: bool, dry_run: bool) -> int:
    existing = set(client.request("GET", "/api/motion") or {})
    allowed = client.request("GET", "/api/motion/allow")
    for item in allowed if isinstance(allowed, list) else []:
        existing.add(item.get("id") if isinstance(item, dict) else item)
    added = 0
    seen_covers = set()  # 同一本书在两个同人库里各有一份时，只挑一次
    for book_id, score in _candidates(client, min_rating, shuffle):
        if added >= count:
            break
        try:
            series_id = client.series_id("book", book_id)
            if series_id in existing:
                continue
            thumb = _thumb_url(client, book_id)
            if thumb in seen_covers:
                continue
            seen_covers.add(thumb)
            color = colorfulness(_cover_bytes(client, thumb))
            if color < min_color:
                _print_result("跳过（黑白封面）", series_id, f"评分 {score:.2f}，色彩度 {color:.0f}")
                continue
            if dry_run:
                _print_result("候选", series_id, f"评分 {score:.2f}，色彩度 {color:.0f}")
            else:
                client.request("PUT", "/api/motion/allow/" + series_id)
                _print_result("已加入", series_id, f"评分 {score:.2f}，色彩度 {color:.0f}")
            existing.add(series_id)
            added += 1
        except ApiError as exc:
            _print_result("被拒" if exc.status == 403 else "跳过", book_id, exc.detail)
        except Exception as exc:  # 单本封面解码失败等，不影响其余
            _print_result("跳过", book_id, type(exc).__name__)
    print(f"共{'找到' if dry_run else '加入'} {added} 本。")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="管理动态封面同人库手动名单")
    parser.add_argument("--server", default=DEFAULT_SERVER)
    sub = parser.add_subparsers(dest="command", required=True)
    add = sub.add_parser("add", help="加入名单")
    add.add_argument("--server", dest="server", default=argparse.SUPPRESS)
    add.add_argument("targets", nargs="+")
    remove = sub.add_parser("remove", help="移出名单")
    remove.add_argument("--server", dest="server", default=argparse.SUPPRESS)
    remove.add_argument("targets", nargs="+")
    list_parser = sub.add_parser("list", help="查看名单")
    list_parser.add_argument("--server", dest="server", default=argparse.SUPPRESS)
    auto = sub.add_parser("auto", help="自动挑选：评分高、彩色封面优先，幼态作品由服务端拦截")
    auto.add_argument("--server", dest="server", default=argparse.SUPPRESS)
    auto.add_argument("--count", type=int, default=20, help="加入多少本（默认 20）")
    auto.add_argument("--min-rating", type=float, default=4.0, help="最低评分（默认 4.0）")
    auto.add_argument("--min-color", type=float, default=20.0, help="最低色彩度，低于它当作黑白封面（默认 20）")
    auto.add_argument("--random", action="store_true", help="在达标的书里随机挑，而不是按评分从高到低")
    auto.add_argument("--dry-run", action="store_true", help="只列出会加入哪些，不真的加入")
    args = parser.parse_args(argv)
    try:
        client = Client(args.server)
        if args.command == "list":
            result = client.request("GET", "/api/motion/allow")
            if isinstance(result, list):
                for item in result:
                    if isinstance(item, str):
                        print(item)
                    else:
                        print(json.dumps(item, ensure_ascii=False, sort_keys=True))
                return 0
            raise ApiError(502, "名单响应不合法")
        if args.command == "auto":
            if args.count < 1:
                raise ValueError("--count 至少为 1")
            return _auto(client, args.count, args.min_rating, args.min_color, args.random, args.dry_run)
        return _mutate(client, args.command, args.targets)
    except (ValueError, ApiError) as exc:
        print(f"失败：{exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
