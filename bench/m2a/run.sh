#!/bin/bash
set -euo pipefail
exec 2>&1

phase=${1:?fresh or rescan}
dataset=${2:-/dataset}
database=${3:-/database/m2a.sqlite}
memory_max=$(cat /sys/fs/cgroup/memory.max)
swap_max=$(cat /sys/fs/cgroup/memory.swap.max)
cpu_max=$(cat /sys/fs/cgroup/cpu.max)

printf 'phase=%s memory_max=%s swap_max=%s cpu_max=%s\n' "$phase" "$memory_max" "$swap_max" "$cpu_max"
read -r cpu_quota cpu_period <<< "$cpu_max"
if [[ $memory_max != 536870912 || $swap_max != 0 || ! $cpu_quota =~ ^[0-9]+$ ]] ||
   (( cpu_quota != 2 * cpu_period )); then
    echo 'Expected --memory 512m --memory-swap 512m --cpus 2'
    exit 2
fi

status=0
/usr/local/bin/m2a_bench "$phase" "$dataset" "$database" || status=$?
printf 'container_peak_bytes=%s exit=%s\n' "$(cat /sys/fs/cgroup/memory.peak)" "$status"
cat /sys/fs/cgroup/memory.events
exit "$status"
