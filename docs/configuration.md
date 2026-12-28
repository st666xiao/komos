# 服务配置

## NAS 书库挂载检查

在 NAS 上的书库根目录创建空文件 `.komos-library`，然后在管理页面编辑该书库，在「扫描」中勾选「检查 NAS 挂载标记」。也可在 `POST /api/rr/v1/libraries` 创建书库，或通过 `PATCH /api/rr/v1/libraries/{id}` 更新书库时设置 `scanRequireMarker: true`。Komos 需要能在挂载后看到该文件，只读挂载即可。

标记缺失或无法访问时，扫描会将书库标为不可用并保留现有目录记录和阅读进度。恢复挂载后，下次扫描会恢复可用状态。此设置默认为关闭。

如果还启用了“扫描后自动清空回收站”，其他书库完成扫描时不会清空受保护书库的回收站。只有受保护书库自己通过挂载检查并完成一次完整扫描，才会清理符合条件的记录。跨书库移动文件时，系统仍需等待其他相关书库完成扫描，因此清理可能推迟到下次扫描。手动清空回收站不受这项自动清理规则限制。

升级已有书库时，请先确认数据目录备份可以还原，并在实际挂载的书库根目录创建标记。不要在掉线后留下的空挂载点创建标记。修改挂载检查设置会触发扫描。

从 Komga 导入时会沿用原书库的自动清理设置。可在“管理 → 书库 → 扫描”查看或关闭“扫描后自动清空回收站”。扫描后清理的是数据库中的书目记录和关联的阅读进度、收藏。即使原始文件为只读挂载，这些记录也可能被清除。

## 页图排队

`worker.image_queue_wait_ms` 控制页图等待出图许可的最长时间，单位为毫秒，默认 `3000`，范围为 `1` 到 `60000`。环境变量 `KOMGA_RS_IMAGE_QUEUE_WAIT_MS` 可覆盖 TOML 配置。

```toml
[worker]
image_queue_wait_ms = 3000
```

等待超时返回 HTTP 503，附带 `Retry-After: 1`。取得许可后，渲染和传输按各自的处理时限执行。原图并发由 `worker.raw_image_permits` 控制（`0` = 按内存目标推算），派生图沿用串行渲染和封面预留队列，共用的重活许可仍由 `worker.heavy_permits` 控制。

## 内存目标和并发

`[resources]` 给一个内存目标，服务按它和 CPU 核数推算各项并发和缓存：

```toml
[resources]
profile = "auto"        # auto | low | balanced | high
memory_target_mb = 0    # 0 = 按档位；填了就用这个数，最小 256
```

环境变量：`KOMGA_RS_RESOURCE_PROFILE`、`KOMGA_RS_MEMORY_TARGET_MB`。优先级：`memory_target_mb` > `profile` > 自动。

- **这是调并发和缓存用的目标，不是硬上限**。服务不会因为超过目标拒绝请求或退出，实际占用可能更高或更低；要硬限制就给容器设内存限额。
- `auto`：有容器限额取 75%（限额比物理内存大时按物理内存算）；没有就取物理内存的 25%，最多 1024 MiB；都读不到取 1024 MiB；最低 256 MiB。
- 手填的目标超过容器限额的 75% 时，启动日志告警一行，不改你的值。
- Linux 上已用内存超过目标的 85% 时，不再新开后台任务，等降下来再继续。书库任务、搜书和换源候选、小说后台任务（测试书源、预缓存、查更新）三类各自至少留一个在跑；书库任务本来就一次一个，所以这一条主要限制小说。翻页、出图、读正文不受影响。macOS 读不到占用，不启用这一条。
- 单图解码、单个响应 16 MiB、单个书源 JS 内存这类安全上限不随目标变化。

4 核机器上三种目标推算出的值：

| 项目 | 512 MiB（`low`） | 1024 MiB（`balanced`） | 4096 MiB（`high`） |
|---|---|---|---|
| `worker.heavy_permits` 重活 | 1 | 2 | 3 |
| `worker.raw_image_permits` 原图 | 2 | 4 | 8 |
| `database.cache_size_mb` 每连接 | 8 | 16 | 32 |
| `novel.search_concurrency` | 48 | 64 | 64 |
| `novel.http_concurrency` | 72 | 96 | 96 |
| `novel.js_concurrency` | 4 | 4 | 4 |
| 换源目录缓存（条） | 8 | 16 | 64 |

每一项都能单独填，填了非 0 就用你的值（`0` = 自动）。环境变量依次是 `KOMGA_RS_HEAVY_PERMITS`、`KOMGA_RS_RAW_IMAGE_PERMITS`、`KOMGA_RS_DB_CACHE_SIZE_MB`、`KOMGA_RS_NOVEL_SEARCH_CONCURRENCY`、`KOMGA_RS_NOVEL_HTTP_CONCURRENCY`、`KOMGA_RS_NOVEL_JS_CONCURRENCY`。

例子：

```toml
# 小内存机器：省内存
[resources]
profile = "low"
```

```toml
# 1 GiB 左右
[resources]
profile = "balanced"
```

```toml
# 内存充裕，但想限制扫描时的重活
[resources]
memory_target_mb = 4096

[worker]
heavy_permits = 2
```

启动日志里 `resolved resource budget` 一行写明当前的档位、目标、来源和各项数值。

## 外站 HTTP 代理

`network.http_proxy` 为可选的外站访问代理（支持 `http://` 与 `https://`），用于 EhTag 词库同步和 Pixiv 作者资料抓取；默认留空（直连）。环境变量 `KOMGA_RS_HTTP_PROXY` 可覆盖 TOML 配置。

```toml
[network]
http_proxy = "http://127.0.0.1:7890"
```

## 作者 / 社团资料库

`[creator_profiles]` 控制本地资料库目录、EhTag 词库同步与 Pixiv 读取频率：

| 配置项 | 默认值 | 环境变量 | 说明 |
|---|---|---|---|
| `creator_profiles.dir` | `<storage.data_dir>/creator-profiles` | `KOMGA_RS_CREATOR_PROFILES_DIR` | 用户本地资料库目录 |
| `creator_profiles.ehtag_db_url` | `https://github.com/EhTagTranslation/Database/releases/latest/download/db.raw.json.gz` | `KOMGA_RS_EHTAG_DB_URL` | EhTag `db.raw.json.gz` 下载地址 |
| `creator_profiles.ehtag_refresh_days` | `7`（必须 `>= 1`） | `KOMGA_RS_EHTAG_REFRESH_DAYS` | 自动后台刷新周期（仅在已有首次同步记录后触发） |
| `creator_profiles.pixiv_base_url` | `https://www.pixiv.net` | `KOMGA_RS_PIXIV_BASE_URL` | Pixiv 接口基地址 |
| `creator_profiles.pixiv_min_interval_ms` | `3000` | `KOMGA_RS_PIXIV_MIN_INTERVAL_MS` | 全局 Pixiv 请求最小间隔（毫秒） |

```toml
[creator_profiles]
dir = "/data/creator-profiles"
ehtag_refresh_days = 7
pixiv_min_interval_ms = 3000
```

## 彩页分析

`[art]` 控制全库后台抽样分析彩页与跨页的开关、时间片比例与运行时段（仅抽样写库，不写书文件、不生成额外图片）：

| 配置项 | 默认值 | 环境变量 | 说明 |
|---|---|---|---|
| `art.enabled` | `true` | `KOMGA_RS_ART_ENABLED` | 是否启用后台彩页与跨页抽样分析 |
| `art.duty_percent` | `30`（范围 `1`–`100`） | `KOMGA_RS_ART_DUTY_PERCENT` | 时间片占比；每看一页耗时 `t` 后停顿 `t × (100 - d) / d` |
| `art.window` | 空（随时） | `KOMGA_RS_ART_WINDOW` | 本地时间运行窗口，如 `"01:00-07:00"` 或跨午夜 `"23:00-06:00"` |

```toml
[art]
enabled = true
duty_percent = 30
window = "01:00-07:00"
```

## 数据库自动备份

`[backup]` 让服务定期给 SQLite 数据库拍一份快照，默认开启：启动 10 分钟后检查一次，之后每小时检查一次，距离上一份超过 `interval_hours` 就新拍一份。快照用 SQLite 的 `VACUUM INTO` 在只读连接上生成，拍的过程中扫描、阅读进度照常写入。新快照写好并落盘后，才删除多出来的旧快照。

| 配置项 | 默认值 | 环境变量 | 说明 |
|---|---|---|---|
| `backup.enabled` | `true` | `KOMGA_RS_BACKUP_ENABLED` | 是否定期备份 |
| `backup.interval_hours` | `24`（范围 `1`–`720`） | `KOMGA_RS_BACKUP_INTERVAL_HOURS` | 两份快照之间至少隔多少小时 |
| `backup.keep` | `7`（范围 `1`–`365`） | `KOMGA_RS_BACKUP_KEEP` | 保留几份，更早的自动删除 |
| `backup.dir` | `<storage.data_dir>/backups` | `KOMGA_RS_BACKUP_DIR` | 快照存放目录 |

```toml
[backup]
enabled = true
interval_hours = 24
keep = 7
dir = "/backups"
```

快照文件名是 `komos-db-<UTC 时间>.sqlite`，例如 `komos-db-20261221T030000Z.sqlite`。目录里其他文件不会被删除，可以放手动备份。

默认目录和数据库在同一块盘上，只能防误操作、升级出错和数据库损坏，防不了坏盘。要防坏盘，把 `backup.dir` 挂到另一块盘或另一个卷上，或者让 NAS 自带的备份工具（如群晖 Hyper Backup）一并备份这个目录。

还原步骤：

1. 停止服务。
2. 把数据库旁边的 `-wal`、`-shm` 文件移走。
3. 用要还原的快照覆盖数据库文件（默认是 `<storage.data_dir>/komga-rs.sqlite`，以 `database.path` 为准）。
4. 启动服务。快照之后产生的阅读进度和书库改动会丢失。
