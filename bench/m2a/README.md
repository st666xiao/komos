# M2a 合成扫描规模验收

在有 Docker 的 Linux 测试机运行。生成器只使用 Python 3 标准库和程序生成的 8×8 PNG。默认 5,500 本，每本 20–60 页。加 `--include-large` 再生成 1 本 ZIP64，第一页用合法 PNG 辅助块将条目扩至 2 GiB 以上，按块写入，不使用稀疏文件。ZIP 归档使用 STORE，中央目录偏移和归档尺寸都超过 32 位有符号整数范围。生成器输出的 `manifest.json` 是扫描后对照的预期。

## 构建与运行

先从当前分支的已提交版本打包基准所需源码。将包传到远程 Linux 测试机后，在独立临时目录解包。

```sh
mkdir -p target/m2a
git archive --format=tar.gz -o target/m2a/bench-source.tar.gz HEAD -- \
  Cargo.toml Cargo.lock crates bench/m2a
```

下面在测试机的源码目录运行。Docker 构建使用锁文件。数据和数据库保存在独立临时目录，数据挂载为只读，容器关闭网络。

```sh
root=$(mktemp -d /tmp/komga-m2a.XXXXXXXX)
mkdir "$root/database"
python3 bench/m2a/generate.py "$root/dataset" --include-large
docker build --pull=false -f bench/m2a/Dockerfile -t komga-m2a-bench:local .
for phase in fresh rescan; do
  docker run --rm --pull=never --network none \
    --memory 512m --memory-swap 512m --cpus 2 \
    --mount "type=bind,src=$root/dataset,dst=/dataset,readonly" \
    --mount "type=bind,src=$root/database,dst=/database" \
    komga-m2a-bench:local "$phase"
done
```

Rust 示例通过正式扫描任务及其派生任务入库。验收核对系列数、书数、页面数、最大包体和页面字节数、文件哈希、前后各三页的 `rr-v1` 哈希以及任务是否清空。无变化重扫还核对是否触发了重新分析。默认采用 SQLx 写入一个 SQLite 文件及现有 worker 配额。

`scan_wall_ms` 从发起扫描到所有就绪任务结束，`process_wall_ms` 含建立连接、启动扫描、对照校验和关闭连接。每次启动新容器和进程，`peak_rss_kib` 读 Linux `/proc/self/status` 的 `VmHWM`，`container_peak_bytes` 另计 cgroup 内的文件页缓存等。连续生成与运行可能带来操作系统缓存，记录结果时注明当时条件。测试完成后只删除本次生成的临时目录、压缩包及测试镜像。

小样本自检用 `python3 bench/m2a/generate.py target/m2a/small --small-count 8`。这条命令省略了生成 2 GiB 以上归档的开关。
