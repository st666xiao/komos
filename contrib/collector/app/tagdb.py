"""EhTagTranslation 中文标签库：下载 db.text.json.gz，整表写入 tag_zh。

库约 4.4 万条，按 (命名空间, 值) 区分；启动时若为空或超过 TAGDB_REFRESH_DAYS 天就后台同步。
"""
from __future__ import annotations

import gzip
import json
import logging
import re
import threading
import time

import httpx

from .config import REQUEST_TIMEOUT, TAGDB_REFRESH_DAYS, TAGDB_URL
from .store import Store

log = logging.getLogger("tagdb")
_sync_lock = threading.Lock()

# 命名空间中文名：沿用 v1 面板用过的叫法；v1 的「男性向/女性向」是误译，改为「男性/女性」
NAMESPACE_LABELS = {
    "language": "语言", "artist": "画师", "group": "社团", "parody": "原作", "character": "角色",
    "male": "男性", "female": "女性", "mixed": "混合", "other": "其它", "cosplayer": "COS",
    "reclass": "分类", "location": "地点", "misc": "杂项", "temp": "临时",
}

# EhTagTranslation 的 name 里偶尔带 markdown 图片/链接，展示时去掉
_MD_IMG = re.compile(r"!\[[^\]]*\]\([^)]*\)")
_MD_LINK = re.compile(r"\[([^\]]*)\]\([^)]*\)")


def clean_name(name: str) -> str:
    name = _MD_IMG.sub("", name or "")
    name = _MD_LINK.sub(r"\1", name)
    return name.strip()


def parse_db(payload: dict) -> tuple[list[tuple[str, str, str]], dict[str, str], str]:
    """返回 (标签行, 命名空间中文名, 版本号)。"""
    rows, ns_names = [], {}
    for ns in payload.get("data") or []:
        namespace = ns.get("namespace")
        if namespace == "rows":
            for key, info in (ns.get("data") or {}).items():
                ns_names[key] = clean_name(info.get("name", ""))
            continue
        for value, info in (ns.get("data") or {}).items():
            name = clean_name(info.get("name", ""))
            if name:
                rows.append((namespace, value.lower(), name))
    for key, name in ns_names.items():
        rows.append(("__ns__", key, name))
    version = (payload.get("head") or {}).get("sha", "")[:12] or str(payload.get("version", ""))
    return rows, ns_names, version


def sync(store: Store, client: httpx.Client | None = None) -> dict:
    with _sync_lock:
        own = client is None
        client = client or httpx.Client(timeout=max(REQUEST_TIMEOUT, 60), follow_redirects=True)
        try:
            resp = client.get(TAGDB_URL)
            resp.raise_for_status()
            payload = json.loads(gzip.decompress(resp.content))
        finally:
            if own:
                client.close()
        rows, _, version = parse_db(payload)
        store.replace_tag_db(rows, version)
        log.info("tagdb synced: %d rows, version %s", len(rows), version)
        return {"rows": len(rows), "version": version}


def needs_sync(store: Store) -> bool:
    if store.tag_db_count() == 0:
        return True
    synced = int(store.get_meta("tagdb_synced_at") or 0)
    return time.time() - synced > TAGDB_REFRESH_DAYS * 86400


def sync_in_background(store: Store):
    def run():
        try:
            if needs_sync(store):
                sync(store)
        except Exception as e:  # noqa: BLE001 — 同步失败不影响服务，下次启动再试
            log.warning("tagdb sync failed: %r", e)

    threading.Thread(target=run, name="tagdb-sync", daemon=True).start()


def namespace_label(store: Store, namespace: str) -> str:
    return NAMESPACE_LABELS.get(namespace) or store.translate("__ns__", namespace) or namespace
