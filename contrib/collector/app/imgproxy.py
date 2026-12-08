"""图片转发 + 磁盘缓存：前端所有外部图片（E 站缩略图 / DLsite 封面 / Bangumi 封面）都走它。

- 主机白名单防 SSRF（后缀匹配必须落在域名边界上），只放行 http/https 默认端口；
- 不自动跟随重定向：每一跳都重新校验白名单；
- 只接受 image/*（不含 svg，避免同源脚本执行）；
- 只有 e-hentai.org / exhentai.org（真正的 E 站站点）占用 `EH_REQUEST_INTERVAL` 全局请求槽，
  且只在发起请求前排队，不在下载响应体期间持有；封禁期间直接拒绝（502，不发请求）。
  ehgt.org 及其子域是图片 CDN，不占请求槽，只受并发上限（4）约束；
- 缓存在 DATA_DIR/img/<sha1(url)>，内容类型存在旁边的 .ct 文件，30 天过期。
"""
from __future__ import annotations

import hashlib
import os
import threading
import time
from urllib.parse import urljoin, urlsplit

import httpx

from .httpheal import SelfHealingClient

from .config import DATA_DIR, REQUEST_TIMEOUT, USER_AGENT
from .ehentai import EhBannedError, request_slot

IMG_CACHE_TTL = 30 * 86400
IMG_MAX_BYTES = 20 * 1024 * 1024
IMG_CONCURRENCY = 4
MAX_REDIRECTS = 3

# 完整主机名放行
ALLOWED_HOSTS = {"e-hentai.org", "exhentai.org", "img.dlsite.jp", "lain.bgm.tv"}
# 该域名及其所有子域放行
ALLOWED_SUFFIXES = ("ehgt.org",)
# 需要占全局请求槽（并受封禁保护）的站点主机；图片 CDN（ehgt.org）不在其中
EH_SITE_HOSTS = {"e-hentai.org", "exhentai.org"}


class ImgError(Exception):
    def __init__(self, status: int, message: str):
        super().__init__(message)
        self.status = status


def host_allowed(host: str | None) -> bool:
    host = (host or "").lower()
    if host in ALLOWED_HOSTS:
        return True
    return any(host == s or host.endswith("." + s) for s in ALLOWED_SUFFIXES)


def validate_url(url: str) -> str:
    """校验通过返回规范化 URL，否则抛 ImgError(400)。"""
    try:
        parts = urlsplit((url or "").strip())
        port = parts.port
    except ValueError as e:
        raise ImgError(400, "url 无效") from e
    if parts.scheme not in ("http", "https"):
        raise ImgError(400, "只支持 http/https")
    if parts.username or parts.password:
        raise ImgError(400, "url 不允许带认证信息")
    if not host_allowed(parts.hostname):
        raise ImgError(400, "主机不在白名单内")
    if port not in (None, 80, 443):
        raise ImgError(400, "不支持的端口")
    return parts.geturl()


class ImageProxy:
    def __init__(self, cache_dir: str | None = None, client: httpx.Client | None = None):
        self.cache_dir = cache_dir or os.path.join(DATA_DIR, "img")
        # 不跟随重定向；代理沿用环境变量（httpx 默认读 HTTPS_PROXY 等）
        self._client = client or SelfHealingClient(
            lambda: httpx.Client(timeout=REQUEST_TIMEOUT, headers={"User-Agent": USER_AGENT}), name="imgproxy"
        )
        self._sem = threading.BoundedSemaphore(IMG_CONCURRENCY)
        # 由 main 注入：封禁期间抛 EhBannedError（用于拒绝站点主机的请求）
        self.ban_guard = None

    def _paths(self, url: str) -> tuple[str, str]:
        base = os.path.join(self.cache_dir, hashlib.sha1(url.encode()).hexdigest())
        return base, base + ".ct"

    def _read_cache(self, url: str) -> tuple[bytes, str] | None:
        path, ct_path = self._paths(url)
        try:
            if time.time() - os.path.getmtime(path) > IMG_CACHE_TTL:
                return None
            with open(path, "rb") as f, open(ct_path, encoding="utf-8") as g:
                return f.read(), g.read().strip()
        except OSError:
            return None

    def _write_cache(self, url: str, body: bytes, ct: str):
        os.makedirs(self.cache_dir, exist_ok=True)
        path, ct_path = self._paths(url)
        tmp = f"{path}.{threading.get_ident()}.tmp"
        try:
            with open(tmp, "wb") as f:
                f.write(body)
            with open(ct_path, "w", encoding="utf-8") as f:
                f.write(ct)
            os.replace(tmp, path)
        except OSError:
            try:
                os.remove(tmp)
            except OSError:
                pass  # 缓存写失败不影响本次响应

    def _fetch(self, url: str) -> tuple[bytes, str]:
        for _ in range(MAX_REDIRECTS + 1):
            try:
                host = (urlsplit(url).hostname or "").lower()
                if host in EH_SITE_HOSTS:
                    if self.ban_guard is not None:
                        try:
                            self.ban_guard()
                        except EhBannedError as e:
                            raise ImgError(502, "E 站暂时封禁了当前出口 IP，图片请求已暂停") from e
                    # 只排队等待发起时间，随即释放：下载响应体期间绝不占着全局槽。
                    with request_slot():
                        pass
                with self._client.stream("GET", url, follow_redirects=False) as resp:
                    if resp.status_code in (301, 302, 303, 307, 308):
                        loc = resp.headers.get("location")
                        if not loc:
                            raise ImgError(502, "上游重定向缺少 Location")
                        try:
                            url = validate_url(urljoin(url, loc))
                        except ImgError as e:
                            raise ImgError(502, f"上游重定向到不允许的地址: {e}") from e
                        continue
                    if resp.status_code != 200:
                        raise ImgError(502, f"上游返回 {resp.status_code}")
                    ct = (resp.headers.get("content-type") or "").split(";")[0].strip().lower()
                    if not ct.startswith("image/") or ct == "image/svg+xml":
                        raise ImgError(502, "上游返回的不是图片")
                    body = bytearray()
                    for chunk in resp.iter_bytes():
                        body += chunk
                        if len(body) > IMG_MAX_BYTES:
                            raise ImgError(502, "图片过大")
                    return bytes(body), ct
            except httpx.HTTPError as e:
                raise ImgError(502, f"上游请求失败: {e!r}") from e
        raise ImgError(502, "重定向次数过多")

    def get(self, url: str) -> tuple[bytes, str]:
        """返回 (图片字节, content-type)。失败抛 ImgError（400 参数不合法 / 502 上游问题）。"""
        url = validate_url(url)
        hit = self._read_cache(url)
        if hit:
            return hit
        with self._sem:  # 并发 ≤ 4
            hit = self._read_cache(url)  # 排队期间可能已被别的请求写入
            if hit:
                return hit
            body, ct = self._fetch(url)
        self._write_cache(url, body, ct)
        return body, ct
