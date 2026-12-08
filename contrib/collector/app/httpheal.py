"""自愈的 httpx 客户端包装。

2026-10-18 起 NAS 上的长寿进程里 E 站客户端每次请求都报 ``PoolTimeout``：
连接池里的连接被占满且永不归还（经代理的 CONNECT 隧道在超时/断线后没被释放），
之后所有配对都“全失败”，闲时配对连续刹车，六周没有新绑定。

这里不去猜具体是哪种异常泄漏，而是兜底：一旦遇到 ``PoolTimeout``，就丢掉整个
旧连接池、新建客户端，并把这次请求重发一次。正常情况下这层包装没有任何开销。
"""
from __future__ import annotations

import contextlib
import logging
import threading
import time
from typing import Callable

import httpx

log = logging.getLogger(__name__)


class SelfHealingClient:
    """``httpx.Client`` 的薄包装：只暴露本项目用到的 request/get/post/stream/close。"""

    def __init__(self, factory: Callable[[], httpx.Client], name: str = "http"):
        self._factory = factory
        self._name = name
        self._lock = threading.Lock()
        self._client = factory()
        self.resets = 0
        self.last_reset_at: float | None = None

    @property
    def client(self) -> httpx.Client:
        return self._client

    def _reset(self, old: httpx.Client):
        with self._lock:
            if self._client is not old:
                return  # 别的线程已经换过了
            self._client = self._factory()
            self.resets += 1
            self.last_reset_at = time.time()
        log.warning("%s: connection pool exhausted (PoolTimeout); rebuilt client (resets=%s)", self._name, self.resets)
        try:
            old.close()
        except Exception:  # noqa: BLE001 - 旧池本来就坏了，关不掉也无所谓
            pass

    def request(self, method: str, url, **kw) -> httpx.Response:
        current = self._client
        try:
            return current.request(method, url, **kw)
        except httpx.PoolTimeout:
            self._reset(current)
            return self._client.request(method, url, **kw)

    def get(self, url, **kw) -> httpx.Response:
        return self.request("GET", url, **kw)

    def post(self, url, **kw) -> httpx.Response:
        return self.request("POST", url, **kw)

    @contextlib.contextmanager
    def stream(self, method: str, url, **kw):
        current = self._client
        with contextlib.ExitStack() as stack:
            try:
                resp = stack.enter_context(current.stream(method, url, **kw))
            except httpx.PoolTimeout:
                self._reset(current)
                resp = stack.enter_context(self._client.stream(method, url, **kw))
            yield resp

    def close(self):
        self._client.close()

    def stats(self) -> dict:
        return {"resets": self.resets, "last_reset_at": int(self.last_reset_at) if self.last_reset_at else None}
