#!/usr/bin/env bash
set -euo pipefail
exec 2>&1

cd /job
bin=./target/release/komga-m0f-bench
time_format='peak_kib=%M wall_s=%e exit=%x'

echo "memory_max=$(cat /sys/fs/cgroup/memory.max) swap_max=$(cat /sys/fs/cgroup/memory.swap.max) cpu_max=$(cat /sys/fs/cgroup/cpu.max)"
case "${1:?search, zip, or image}" in
  search)
    python3 m0f/fixtures.py probes rows.jsonl probes.json
    test ! -e fts.sqlite && test ! -e tantivy
    /usr/bin/time -f "$time_format" "$bin" fts-build fts.sqlite rows.jsonl
    /usr/bin/time -f "$time_format" "$bin" index tantivy rows.jsonl
    python3 - <<'PY'
from pathlib import Path
print("fts_index_bytes=" + str(Path("fts.sqlite").stat().st_size))
print("tantivy_index_bytes=" + str(sum(p.stat().st_size for p in Path("tantivy").glob("*") if p.is_file())))
PY
    /usr/bin/time -f "$time_format" "$bin" fts-query fts.sqlite probes.json
    /usr/bin/time -f "$time_format" "$bin" query tantivy probes.json
    ;;
  zip)
    file="${2:?input CBZ}"
    test "$(stat -c %s "$file")" = 3025940288
    for kind in zip rc-zip; do
      echo "reader=$kind rounds=1"
      /usr/bin/time -f "$time_format" "$bin" "$kind" "$file" 1
      echo "reader=$kind rounds=20"
      /usr/bin/time -f "$time_format" "$bin" "$kind" "$file" 20
    done
    ;;
  image)
    python3 m0f/fixtures.py png rgba.png
    vips --version
    echo 'native_rust'
    /usr/bin/time -f "$time_format" "$bin" resize rgba.png rust.jpg
    if /usr/bin/time -f "$time_format" "$bin" resize-limited rgba.png limited.jpg; then
      echo "unexpected success with 128 MiB allocation limit"
      exit 1
    fi
    echo 'native_vips'
    VIPS_CONCURRENCY=1 /usr/bin/time -f "$time_format" vips thumbnail rgba.png 'vips.jpg[Q=85]' 800 --height 99999 --size down
    stat -c "%n bytes=%s" rust.jpg vips.jpg
    vipsheader rust.jpg vips.jpg
    if command -v qemu-x86_64 >/dev/null; then
      echo 'no_avx_smoke_rust_nehalem'
      /usr/bin/time -f "$time_format" qemu-x86_64 -cpu Nehalem "$bin" resize rgba.png no-avx-rust.jpg
      echo 'no_avx_smoke_vips_nehalem'
      VIPS_CONCURRENCY=1 /usr/bin/time -f "$time_format" qemu-x86_64 -cpu Nehalem /usr/bin/vips thumbnail rgba.png 'no-avx-vips.jpg[Q=85]' 800 --height 99999 --size down
      vipsheader no-avx-rust.jpg no-avx-vips.jpg
    fi
    ;;
  *) exit 2 ;;
esac

echo "container_peak_bytes=$(cat /sys/fs/cgroup/memory.peak)"
