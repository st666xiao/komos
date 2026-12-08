# Komos 外站资料采集器

这是给 Komos 提供外站资料的独立 FastAPI 服务。参考实现按原样提供，不保证维护。使用时请遵守各站点的服务条款和访问频率限制，按需要调长请求间隔。

## 运行

以下命令均在 `contrib/collector/` 目录执行。

### pip

使用 Python 3.11 或更新版本。

```sh
python3 -m venv .venv
. .venv/bin/activate
python -m pip install -r requirements.txt
DATA_DIR="$PWD/data" python -m uvicorn app.main:app --host 127.0.0.1 --port 25611
```

### Docker

```sh
docker build -t komos-collector .
docker run -d --name komos-collector \
  -p 127.0.0.1:25611:25611 \
  -v komos-collector-data:/data \
  komos-collector
```

Docker 将 SQLite 数据和缓存保存在 `/data`，由命名卷持久化。两种方式均可从宿主机访问 `http://127.0.0.1:25611/health`。

## 环境变量

只通过运行时环境变量传入 API Key、令牌和 Cookie。使用 Docker 时，可先在当前环境设置变量，再将 `-e 变量名` 放在镜像名前传入容器。默认值来自 [app/config.py](app/config.py)。

| 环境变量 | 默认值与用途 |
| --- | --- |
| `DATA_DIR` | 采集器目录下的 `data`。Docker 镜像设为 `/data`。数据库文件名为 `ehentai.sqlite`。 |
| `EH_SITE`、`EH_API` | `https://e-hentai.org`、`https://api.e-hentai.org/api.php`。站点和 API 地址。 |
| `EH_COOKIES`、`BGM_TOKEN`、`KOMGA_API_KEY` | 均为空。可选 Cookie、令牌和 Komos API Key。 |
| `EH_USER_AGENT` | `KomgaReadingRoom/2.0 (personal use; metadata only)`。对外请求的 User-Agent。 |
| `EH_REQUEST_INTERVAL`、`BGM_REQUEST_INTERVAL`、`DLSITE_REQUEST_INTERVAL` | 各来源最小请求间隔分别为 2、1、1.5 秒。 |
| `EH_REQUEST_TIMEOUT` | 20 秒。请求超时。 |
| `EH_CACHE_TTL`、`EH_PAGE_CACHE_TTL` | 元数据和页面缓存有效期分别为 43,200、86,400 秒。 |
| `BGM_API` | `https://api.bgm.tv`。Bangumi API 地址。 |
| `BGM_CACHE_TTL`、`DLSITE_CACHE_TTL` | 均为 604,800 秒。 |
| `IDLE_MATCH`、`IDLE_MATCH_WINDOW`、`IDLE_MATCH_UTC_OFFSET` | 分别为 `on`、`01-09`、`8`。控制后台配对及其 UTC+8 运行时段。 |
| `IDLE_MATCH_INTERVAL`、`IDLE_MATCH_DAILY_MAX` | 分别为 60 秒、每日 500 项。 |
| `KOMGA_BASE_URL` | 默认指向本机的旧 Komga 服务。使用封面自动配对时，和 `KOMGA_API_KEY` 一起设置为采集器可访问的 Komos 地址和 API Key。 |
| `COVER_MATCH_MAX`、`COVER_MARGIN` | 分别为 10、6。封面配对的距离阈值和分差阈值。 |
| `COVER_CACHE_TTL`、`COVER_RETRY_TTL` | 分别为 2,592,000、3,600 秒。未匹配和临时失败结果的缓存有效期。 |
| `EH_AUTO_BIND_THRESHOLD`、`EH_REVIEW_THRESHOLD` | 分别为 `0.80`、`0.55`。自动绑定和待确认的匹配分数阈值。 |
| `EH_MAX_QUERIES`、`EH_SEARCH_PAGES`、`EH_REVIEW_CANDIDATES` | 分别为 4 条搜索词、每条搜索词额外 0 页、5 个待确认候选。 |
| `EH_TAGDB_URL` | `https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json.gz`。标签库下载地址。 |
| `EH_TAGDB_REFRESH_DAYS`、`EH_CORE_NAMESPACES` | 标签库刷新间隔为 7 天。直接显示的命名空间为 `language,artist,group,parody,character,other`。 |
| `EH_CORS_ORIGINS` | `*`。可改为逗号分隔的允许来源。 |
| `TITLE_MT` | `google`。设置为 `off` 可关闭标题机翻。 |
| `TITLE_MT_URL` | `https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl=zh-CN&dt=t&q=`。标题机翻地址。 |
| `RATING_REFRESH`、`RATING_REFRESH_AGE` | 分别为 `on`、72,000 秒。控制后台评分刷新和过期阈值。 |
| `RATING_REFRESH_BATCH_PAUSE`、`RATING_REFRESH_IDLE_SLEEP` | 分别为 3、1,800 秒。控制批次间隔和空闲等待时间。 |

## 接入 Komos

在 Komos 的 `komga-rs.toml` 中填写采集器地址，或给 Komos 设置 `KOMGA_RS_EXT_BASE_URL`。

```toml
[ext]
base_url = "http://127.0.0.1:25611"
```

上面的地址适用于 Komos 与采集器共享宿主机网络的情况。如果 Komos 也在容器内运行，请填写它能访问的地址，例如同一 Docker 网络上的 `http://komos-collector:25611`。

## English

This standalone FastAPI service supplies external metadata for Komos. It is provided as is, with no maintenance guarantee. Use the pip or Docker instructions above to run it on port `25611`. Docker persists data at `/data`. Set `[ext].base_url` or `KOMGA_RS_EXT_BASE_URL` in Komos to the URL of the collector. Supply credentials through environment variables and follow each site's terms of service and rate limits.
