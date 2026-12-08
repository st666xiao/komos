# M0-f 实测复现

在有 Docker 的 Linux x86-64 测试机运行。作业目录应是私有且可丢弃的目录，下面用绝对路径 job 表示。将本目录复制为 job/m0f。在数据库副本所在主机以只读方式打开副本，把导出的 JSONL 写入作业目录。基准不需要访问生产数据库，也不需要账号、密码、原库 ID 或文件路径。真实 CBZ 由获得授权的操作者单独放在作业目录，并在测完后删除。

```bash
python3 bench/m0f/fixtures.py export ../komga-db-copy/database.sqlite > rows.jsonl
```

上面的重定向适用于数据库副本已在测试机上的情况。也可以把标准输出直接转发给远程 Linux 主机上的 `dd`。将 rows.jsonl 放在 job 根目录。然后运行以下命令，其中 job 指向该目录。

```bash
docker run --rm -v "$job:/job" -w /job/m0f \
  -e CARGO_HOME=/job/cargo -e CARGO_TARGET_DIR=/job/target \
  -e RUSTFLAGS=-Ctarget-cpu=x86-64 \
  rust:1-bookworm cargo build --locked --release -j 4

docker build -t komga-m0f-runtime:local "$job/m0f"

for suite in search zip image; do
  docker run --rm --network none --memory 512m --memory-swap 512m --cpus 2 \
    --user "$(id -u):$(id -g)" -v "$job:/job" komga-m0f-runtime:local \
    bash /job/m0f/run.sh "$suite" real.cbz
done
```

- search 依赖 5,538 条书元数据。每次应使用空的索引位置，重复前清理本作业的 fts.sqlite 和 tantivy/。两个实现存储四列文本，探针比对标题类子串，分别记录索引字节与空载进程 RSS。少于三字符的 SQLite 探针回退到 instr。
- zip 检查输入大小为 3,025,940,288 B，读中央目录，流式解压最大条目到标准库 sink。测 1 次和 20 次循环，耗时字段排除最后等待 RSS 的 1 秒。
- image 生成 6071×8598 的 RGBA8 PNG。两个实现输出约 800×1133 JPEG，质量数字同为 85。QEMU Nehalem 用于无 AVX 运行探测，模拟时间仅用于记录该轮运行。
- `peak_kib` 是 GNU time 的单进程峰值，`VmRSS` 来自 /proc/self/status，最后一行是各阶段 cgroup 峰值，可能含文件页缓存。原样输出见主报告。
