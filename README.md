<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/logo-horizontal-dark.svg">
    <img src="assets/brand/logo-horizontal-light.svg" alt="Komos" width="300">
  </picture>
</p>

# Komos

[English](README.en.md)

**装在 NAS 里的漫画小说书房。** 书库、阅读器、进度同步一站搞定，更轻更快，空闲时只占约 20 MB 内存。

Komos 从 Komga 的 Rust 重写起步（原名 komga-rs），兼容 Komga 1.30.1 的接口，Mihon、Komelia、KOReader、Kobo 等现有客户端可以直接连接。Komos 独立维护，与上游 Komga 没有隶属关系；感谢 [Komga](https://github.com/gotson/komga) 及其贡献者。

## 截图

截图里的书库是演示数据：封面、内页、书名、作者和简介都是为演示生成的原创内容，与任何真实作品无关。

![今日刊首页：今日头条、接着读、今日一册](docs/screenshots/01-home.png)

| 书库 | 系列页（缺卷提示） |
|---|---|
| ![书库封面墙](docs/screenshots/02-library.png) | ![系列页](docs/screenshots/03-series.png) |
| **阅读器** | **手机首页** |
| ![漫画阅读器](docs/screenshots/04-reader.png) | <img src="docs/screenshots/05-phone-home.png" alt="手机首页" width="260"> |

## 为什么选 Komos

- **轻**：空闲内存约 20 MB，适合和别的服务一起挤在 NAS 上。可以通过 `[resources]` 设内存目标，服务据此安排并发和缓存。
- **快**：Rust 编写，扫描、出图和翻页都不用等 JVM 热身。
- **一站式**：漫画、EPUB 和网络小说（兼容 Legado 书源）都在这里读，阅读状态、页面分析都保存在服务端，换设备接着读。
- **全新网页书库和阅读器**：不装 App，浏览器打开就能用。

## 功能

- **书库与扫描** · 多书库、手动与定时扫描，支持 CBZ、CBR、PDF、EPUB。
- **阅读器** · 在网页中阅读漫画和 EPUB，保存阅读进度与阅读器偏好。手机上看漫画可以双指放大，最大 4 倍。
- **元数据** · 导入 ComicInfo.xml，编辑元数据，按标签、作者等字段搜索，整理合集与阅读列表。搜索时简体、繁体、日文写法互通。
- **同人志** · 从文件名认出作者、社团、原作和展会，按这些分类浏览。书库是不是同人志由 Komos 自动判断，也可以手动指定。
- **用户与权限** · 多用户、管理员与普通用户、书库访问权限及内容限制。支持会话登录、HTTP Basic、API Key 和 OAuth2/OIDC。
- **兼容接口** · REST v1/v2/v3、SSE、OPDS 1.2/2、Kobo 同步和 KOReader 阅读进度同步。
- **自动备份** · 数据库每天自动备份一份，默认保留最近 7 份。
- **插件** · 支持 WebAssembly 插件，默认关闭。
- **网络小说** · 兼容 Legado 书源。
- **外站资料** · 可接入外部资料服务。此功能需要单独运行采集服务，参考实现按原样提供。 [contrib/collector/](contrib/collector/)

### 找书、放大和同人志

图里的书都是演示数据。

<p align="center"><img src="docs/images/search.png" alt="用简体、繁体或日文写法都能搜到同一本书" width="640"></p>
<p align="center"><img src="docs/images/pinch.png" alt="手机上双指放大漫画页" width="640"></p>
<p align="center"><img src="docs/images/doujin.png" alt="从同人志文件名认出展会、社团、作者和原作" width="640"></p>

### 兼容客户端

Mihon/Tachiyomi 的 Komga 扩展可使用 Komga REST 接口。OPDS 阅读器可使用 `/opds/v1.2/catalog` 或 `/opds/v2/catalog`。服务端提供 Kobo 书库及进度同步接口，以及 KOReader 阅读进度同步接口。

TODO(确认) 使用 Komf、Komelia 做实机联调后，再列出支持的版本和操作范围。

## 接下来

下面这些功能已经做好，会一版一版发布。

- **v0.1.6** · 封面上写明读到哪，没读完的书一行一本，点一下接着读。
- **v0.2.1** · 书墙和首页重新整理，手机和平板默认大封面。
- **v0.2.2** · 装着图片的文件夹，直接当成一本书来读。
- **v0.2.3** · 同人志书库的「探索」，一次一张封面，滑着挑下一本。

## Docker 部署

镜像发布在 `ghcr.io/st666xiao/komos`，Docker Hub 上也有同样的镜像 `st666xiao/komos`（拉 GHCR 慢的话可以改用它），都支持 `linux/amd64` 和 `linux/arm64`。`latest` 指向最新正式版，也可以写具体版本号，如 `ghcr.io/st666xiao/komos:v0.1.5`。想自己构建的话，在仓库根目录执行下面两行，下面两个示例就会改用本地镜像。

```sh
docker build -t komos .
export KOMGA_RS_IMAGE=komos:latest
```

把示例中的 `/path/to/comics` 换成你的漫画目录，建议保留 `:ro` 只读挂载。在网页里添加书库时，填写容器内的路径 `/comics`。持久化 `/data` 以保存数据库和其他应用数据，`/cache` 用来保留图片等缓存。

`PUID` 和 `PGID` 是容器进程使用的数字 UID 和 GID。入口脚本以 root 启动时会尝试调整数据和缓存目录的属主，然后以指定身份运行。请使用能读取漫画且能写入数据和缓存目录的用户和组。以下命令取当前用户和组的 ID。

### docker run

```sh
docker run -d --name komos \
  -p 25620:25620 \
  -e PUID="$(id -u)" -e PGID="$(id -g)" \
  -v "$PWD/data:/data" \
  -v "$PWD/cache:/cache" \
  -v "/path/to/comics:/comics:ro" \
  "${KOMGA_RS_IMAGE:-ghcr.io/st666xiao/komos:latest}"
```

### Docker Compose

修改示例文件中的漫画目录后启动。 [docker-compose.example.yml](docker-compose.example.yml)

```sh
PUID="$(id -u)" PGID="$(id -g)" docker compose -f docker-compose.example.yml up -d
```

用本地构建的镜像时，加上 `--pull never`。

两种方式都在本机通过 `http://localhost:25620` 打开网页。首次启动时，在网页上创建管理员。

### 多架构构建

下面的命令使用支持多平台构建的 Buildx 构建器，把镜像导出为本地 OCI 归档。

```sh
docker buildx create --name komos-multiarch --driver docker-container
docker buildx build --builder komos-multiarch --platform linux/amd64,linux/arm64 \
  --output type=oci,dest=komos-multiarch.tar .
```

Dockerfile 会按平台下载并校验 PDFium。发布的 `linux/arm64` 镜像在 GitHub 的原生 arm 运行器上构建，还没在 arm64 机器上实测启动和 PDF 阅读。

## 配置

为兼容旧部署，Komos 沿用 `KOMGA_RS_*` 环境变量、`komga-rs.toml` 配置文件名和默认数据库名 `komga-rs.sqlite`。

服务按 `--config /path/to/komga-rs.toml`、`KOMGA_RS_CONFIG`、当前工作目录的 `komga-rs.toml` 的顺序选择配置文件。未指定路径且当前目录没有配置文件时，使用内置默认值。受支持的环境变量覆盖 TOML 中对应的键。

在 Docker 中，可把配置文件存为 `./data/komga-rs.toml`，然后为容器设置 `KOMGA_RS_CONFIG=/data/komga-rs.toml`。镜像已设置 `KOMGA_RS_BIND_ADDR`、`KOMGA_RS_DB_PATH`、`KOMGA_RS_DATA_DIR`、`KOMGA_RS_CACHE_DIR` 等环境变量。如需调整这些值，请修改容器环境变量。

### 内存与并发

```toml
[resources]
profile = "low"
memory_target_mb = 0

[worker]
heavy_permits = 1
image_queue_wait_ms = 3000
```

`profile` 默认为 `auto`，也支持 `low`、`balanced`、`high`。`memory_target_mb` 默认是 `0`，表示按档位选取目标。可以填至少 `256` MiB 的显式目标，用于调整并发和缓存。容器硬性内存限额由容器运行时设置。`worker.heavy_permits` 与 `worker.raw_image_permits` 默认均为 `0`，按资源配置自动推算。可用 `KOMGA_RS_RESOURCE_PROFILE` 和 `KOMGA_RS_MEMORY_TARGET_MB` 覆盖资源设置。

### 数据库自动备份

默认开启。服务每 24 小时把数据库备份一份到数据目录下的 `backups`（Docker 里是 `/data/backups`），保留最近 7 份，占用的空间大约是数据库的 7 倍。备份的是数据库，不包含漫画文件。

![数据库每 24 小时备份一份，保留最近 7 份](docs/images/backup.png)

用 `KOMGA_RS_BACKUP_DIR` 换备份目录，用 `KOMGA_RS_BACKUP_ENABLED=false` 关闭。间隔、份数和还原步骤见 [服务配置](docs/configuration.md)。备份默认和数据放在同一块盘上，防不了硬盘损坏，重要数据请再往别处存一份。

### 插件

```toml
[plugins]
enabled = true
max_concurrent_calls = 4
```

默认 `enabled = false`。如需插件保存登录凭据和 Cookie，运行 `openssl rand -base64 32` 生成密钥，将输出设置为 `KOMGA_RS_PLUGINS_SECRET_KEY`，或保存为受保护的 TOML 中的 `plugins.secret_key`。保留同一密钥以便重启后继续读取已加密的数据。插件是第三方代码，可能向获准访问的外站发起请求或处理登录凭据。只安装信任的插件，并检查它申请的权限。

### 网络小说

```toml
[novel]
enabled = true
allow_private_networks = false
```

两项均默认关闭。`KOMGA_RS_NOVEL_ENABLED` 可覆盖小说开关。启用后，服务会根据导入的书源请求外部站点。

### 外站代理和作者资料

```toml
[network]
http_proxy = "http://proxy.example.invalid:3128"

[creator_profiles]
ehtag_refresh_days = 7
pixiv_min_interval_ms = 3000
```

`http_proxy` 默认未设置，支持 HTTP 和 HTTPS，可通过 `KOMGA_RS_HTTP_PROXY` 覆盖。请把示例地址替换为实际代理。该配置用于 EhTag、Pixiv、小说书源和插件的相关外站请求。作者资料目录默认是数据目录下的 `creator-profiles`。

### 彩页分析与外部采集

```toml
[art]
enabled = true
duty_percent = 30
# window = "01:00-07:00"

[ext]
# base_url = "https://collector.example.invalid"
```

彩页和跨页后台抽样默认开启，默认占用 30% 的时间片，未设 `window` 时可随时运行。已有兼容采集服务时，填写 `ext.base_url` 或设置 `KOMGA_RS_EXT_BASE_URL`。默认不配置采集服务地址。

更多资源、并发和环境变量说明见 [服务配置](docs/configuration.md)。

## 从现有 Komga 迁移

先备份现有 Komga 数据，并为导入准备**离线 SQLite 数据库副本**，确保副本已经完成 WAL 检查点且没有 `-wal` 伴随文件。导入前停止目标服务。如目标已有需要保留的数据，先备份目标数据目录，并另用一个空的目标数据库。

```sh
komga-server import-komga \
  --source ./komga-backup.sqlite \
  --target ./data/komga-rs.sqlite \
  --data-dir ./data
```

导入器以只读方式打开源副本，保留书库、系列、书和用户的原 ID，并输出 JSON 对账报告。添加 `--path-rewrite /old/root=/new/root` 可改写书库路径前缀，两侧都要用绝对路径。需要指定旧个人列表归属时，传入 `--owner-user-id ID`。

根据导入报告核对后，用目标数据库启动服务。OAuth2 提供方和密钥需按新的配置方式迁移。 [OAuth2 迁移指南](docs/oauth2-migration.md)

## 从源码构建

使用 Rust stable（项目采用 Rust 2024 edition，可参考 Rust 1.100.0）及 Node.js 22。`Cargo.toml` 未声明最低 Rust 版本。TODO(确认) 在干净环境中验证最低可用 Rust 版本。

```sh
cd web
npm ci && npm run build
cd ..
cargo build --release -p komga-server
./target/release/komga-server
```

原生运行依赖包括 libvips（图像处理）、libarchive（RAR 读取）和 PDFium（PDF 分析与渲染）。在 Debian Bookworm 上，前两个运行库分别为 `libvips42` 和 `libarchive13`。可用 `KOMGA_RS_PDFIUM_LIBRARY` 指定 PDFium 动态库的路径。Docker 镜像会提供这些库。

## 许可证

MIT，见 [LICENSE](LICENSE)。上游 Komga 与 hadc188/reader 均使用 MIT 许可证。第三方声明见 [NOTICE](NOTICE) 和 [上游 Komga 许可证](https://github.com/gotson/komga/blob/master/LICENSE)；Docker 镜像里带的依赖库及其许可证见 [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt)（镜像内 `/app/THIRD_PARTY_LICENSES.txt`）。
