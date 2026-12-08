#!/usr/bin/env bash
set -euo pipefail

# Leave read-only media mounts untouched.
mkdir -p "${KOMGA_RS_DATA_DIR:-/data}" "${KOMGA_RS_CACHE_DIR:-/cache}" 2>/dev/null || true

# When starting as root with PUID or PGID set, adjust ownership of the
# writable data and cache directories, then run under the numeric UID and GID.
if [[ "$(id -u)" == "0" ]] && [[ -n "${PUID:-}" || -n "${PGID:-}" ]]; then
  TARGET_UID="${PUID:-0}"
  TARGET_GID="${PGID:-0}"
  chown -R "${TARGET_UID}:${TARGET_GID}" "${KOMGA_RS_DATA_DIR:-/data}" "${KOMGA_RS_CACHE_DIR:-/cache}" 2>/dev/null || true
  exec setpriv --reuid="${TARGET_UID}" --regid="${TARGET_GID}" --clear-groups /app/komga-server "$@"
fi

exec /app/komga-server "$@"
