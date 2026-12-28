<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/logo-horizontal-dark.svg">
    <img src="assets/brand/logo-horizontal-light.svg" alt="Komos" width="300">
  </picture>
</p>

# Komos

[简体中文](README.md)

**A light, fast home for your comics and novels, right on your NAS.** Library, reader and progress sync in one place, using about 20 MB of memory when idle.

Komos started as a Rust rewrite of Komga (formerly komga-rs). It stays compatible with Komga 1.30.1 interfaces, so existing clients such as Mihon, Komelia, KOReader and Kobo can connect directly. Komos is independently maintained and not affiliated with upstream Komga; thanks to [Komga](https://github.com/gotson/komga) and its contributors.

## Screenshots

The library in these screenshots is demo data. Covers, pages, titles, authors, and summaries were generated for the demo and are not taken from any real work.

![Home page with the featured spread, continue reading, and today's pick](docs/screenshots/01-home.png)

| Library | Series page with missing volumes |
|---|---|
| ![Library cover wall](docs/screenshots/02-library.png) | ![Series page](docs/screenshots/03-series.png) |
| **Reader** | **Home on a phone** |
| ![Comic reader](docs/screenshots/04-reader.png) | <img src="docs/screenshots/05-phone-home.png" alt="Home on a phone" width="260"> |

## Why Komos

- **Light**: about 20 MB of memory when idle, so it fits next to your other NAS services. The `[resources]` section sets a memory target that guides concurrency and caching.
- **Fast**: written in Rust; scanning, thumbnails and page turns don't wait for a JVM to warm up.
- **All in one**: comics, EPUB books and web novels (Legado book sources) in one place. Reading state and page analysis live on the server, so you can pick up on another device.
- **A new web library and reader**: nothing to install, just open a browser.

## Features

- **Libraries and scanning** · Multiple libraries, manual and scheduled scans, and support for CBZ, CBR, PDF, and EPUB.
- **Web reader** · Read comics and EPUB files with saved progress and reader preferences. Pinch to zoom comic pages on phones, up to 4x.
- **Metadata** · Import ComicInfo.xml, edit and search metadata, and organize collections and read lists. Search matches Simplified Chinese, Traditional Chinese and Japanese forms of the same characters.
- **Doujinshi** · Reads artists, circles, parodies and events from file names and lets you browse by them. Komos detects doujinshi libraries automatically, or you can set the library type yourself.
- **Users and permissions** · Multiple users, administrator and regular roles, library access controls, and content restrictions. Supports session login, HTTP Basic, API keys, and OAuth2/OIDC.
- **Compatible interfaces** · REST v1/v2/v3, SSE, OPDS 1.2/2, Kobo sync, and KOReader reading-progress sync.
- **Automatic backups** · The database is backed up every day, and the last 7 copies are kept by default.
- **Plugins** · WebAssembly plugins, disabled by default.
- **Web novels** · Compatible with Legado book sources.
- **External metadata** · Integrates with a separately run collector service. The reference implementation is provided as is. [contrib/collector/](contrib/collector/)

### Search, zoom and doujinshi

The books in these pictures are demo data.

<p align="center"><img src="docs/images/search.en.png" alt="Simplified, Traditional and Japanese forms find the same book" width="640"></p>
<p align="center"><img src="docs/images/pinch.en.png" alt="Pinch to zoom a comic page on a phone" width="640"></p>
<p align="center"><img src="docs/images/doujin.en.png" alt="Event, circle, artist and parody read from a doujinshi file name" width="640"></p>

### Compatible clients

The Komga extension for Mihon/Tachiyomi can use the Komga REST API. OPDS readers can use `/opds/v1.2/catalog` or `/opds/v2/catalog`. The server implements Kobo library and progress sync and KOReader reading-progress sync.

TODO(确认) Verify Komf and Komelia end to end before listing supported versions and operations.

## What's next

These features are already built and will come out one version at a time.

- **v0.1.6** · Your place shown on covers, and one line per unfinished book with a button to continue.
- **v0.2.1** · Tidier book walls and home page, with large covers by default on phones and tablets.
- **v0.2.2** · Read a folder of pictures as a book.
- **v0.2.3** · Explore for doujinshi libraries: swipe through one cover at a time to pick your next book.

## Docker deployment

Images are published at `ghcr.io/st666xiao/komos`, with the same images on Docker Hub as `st666xiao/komos`, for `linux/amd64` and `linux/arm64`. `latest` follows the newest stable release; pin a version such as `ghcr.io/st666xiao/komos:v0.1.5` if you prefer. To build your own instead, run these two lines from the repository root and the examples below will use the local image.

```sh
docker build -t komos .
export KOMGA_RS_IMAGE=komos:latest
```

Replace `/path/to/comics` with your comics directory and keep the recommended read-only `:ro` mount. Use the container path `/comics` when adding the library in the web interface. Persist `/data` for the database and application data and `/cache` for cached files.

`PUID` and `PGID` set the numeric user and group IDs for the server. When the entrypoint starts as root, it attempts to change the ownership of the data and cache directories before running under those IDs. Choose IDs that can read your comics and write to the data and cache directories. The following commands use your current user and group IDs.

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

Set your comics path in the example file and start it. [docker-compose.example.yml](docker-compose.example.yml)

```sh
PUID="$(id -u)" PGID="$(id -g)" docker compose -f docker-compose.example.yml up -d
```

Add `--pull never` when using a locally built image.

Both methods serve the web interface at `http://localhost:25620`. Create an administrator account there on first launch.

### Multi-platform builds

Use a Buildx builder with multi-platform support to export a local OCI archive.

```sh
docker buildx create --name komos-multiarch --driver docker-container
docker buildx build --builder komos-multiarch --platform linux/amd64,linux/arm64 \
  --output type=oci,dest=komos-multiarch.tar .
```

The Dockerfile downloads and verifies PDFium for each target. Published `linux/arm64` images are built on native GitHub arm runners; startup and PDF reading have not yet been tested on arm64 hardware.

## Configuration

For compatibility with existing deployments, Komos keeps the `KOMGA_RS_*` environment variables, the `komga-rs.toml` configuration filename, and the default database filename `komga-rs.sqlite`.

The server checks `--config /path/to/komga-rs.toml` first, then `KOMGA_RS_CONFIG`, then `komga-rs.toml` in the working directory. It uses built-in defaults if you provide no path and the file in the working directory is absent. Supported environment variables override the corresponding TOML values.

With Docker, save the file as `./data/komga-rs.toml` and set `KOMGA_RS_CONFIG=/data/komga-rs.toml` in the container. The image sets `KOMGA_RS_BIND_ADDR`, `KOMGA_RS_DB_PATH`, `KOMGA_RS_DATA_DIR`, and `KOMGA_RS_CACHE_DIR` in the environment. Change these through container environment variables.

### Memory and concurrency

```toml
[resources]
profile = "low"
memory_target_mb = 0

[worker]
heavy_permits = 1
image_queue_wait_ms = 3000
```

The default profile is `auto`. Other options are `low`, `balanced`, and `high`. The default `memory_target_mb = 0` selects a target based on the profile. An explicit target must be at least 256 MiB. The memory target tunes concurrency and caches. Set any hard memory limit in the container runtime. Both `worker.heavy_permits` and `worker.raw_image_permits` default to `0` for automatic sizing. Set `KOMGA_RS_RESOURCE_PROFILE` or `KOMGA_RS_MEMORY_TARGET_MB` to override the resource settings.

### Automatic database backups

On by default. Every 24 hours the server backs up the database to `backups` under the data directory (`/data/backups` in Docker) and keeps the last 7 copies, which take roughly seven times the size of the database. Backups contain the database, not your comic files.

![One database backup every 24 hours, the last 7 kept](docs/images/backup.en.png)

Set `KOMGA_RS_BACKUP_DIR` to use another directory, or `KOMGA_RS_BACKUP_ENABLED=false` to turn backups off. The [configuration reference](docs/configuration.md) (in Chinese) covers the interval, the number of copies and how to restore one. By default backups sit on the same disk as the data and won't survive a disk failure, so keep another copy of anything important elsewhere.

### Plugins

```toml
[plugins]
enabled = true
max_concurrent_calls = 4
```

The default is `enabled = false`. To let plugins store credentials and cookies, generate a key with `openssl rand -base64 32`. Set the output as `KOMGA_RS_PLUGINS_SECRET_KEY` or store it as `plugins.secret_key` in a protected TOML file. Keep the same key so the server can decrypt existing data after a restart. Plugins are third-party code that can contact permitted hosts or handle credentials. Install trusted plugins and review the permissions they request.

### Web novels

```toml
[novel]
enabled = true
allow_private_networks = false
```

Both settings default to `false`. Use `KOMGA_RS_NOVEL_ENABLED` to override the feature switch. When enabled, the server contacts sites specified by the book sources you import.

### External proxy and creator profiles

```toml
[network]
http_proxy = "http://proxy.example.invalid:3128"

[creator_profiles]
ehtag_refresh_days = 7
pixiv_min_interval_ms = 3000
```

`http_proxy` is unset by default, accepts HTTP or HTTPS, and can be overridden with `KOMGA_RS_HTTP_PROXY`. Replace the example address with your proxy. This setting covers applicable requests for EhTag, Pixiv, novel sources, and plugins. Creator profiles default to `creator-profiles` under the data directory.

### Color-page analysis and the external scraper

```toml
[art]
enabled = true
duty_percent = 30
# window = "01:00-07:00"

[ext]
# base_url = "https://collector.example.invalid"
```

Background sampling for color pages and spreads is enabled by default with a 30% duty cycle and no time window. If you already run a compatible scraper, set `ext.base_url` or `KOMGA_RS_EXT_BASE_URL`. The scraper URL is unset by default.

See the [configuration reference](docs/configuration.md) for resource, concurrency, and environment settings.

## Migrate from Komga

Back up your existing Komga data. Prepare an **offline SQLite database copy** that has been checkpointed and has no `-wal` sidecar. Stop the destination server before importing. If you have destination data to keep, back up its data directory and use a separate, empty target database.

```sh
komga-server import-komga \
  --source ./komga-backup.sqlite \
  --target ./data/komga-rs.sqlite \
  --data-dir ./data
```

The importer opens the source copy read-only, preserves original library, series, book, and user IDs, and prints a JSON reconciliation report. Use `--path-rewrite /old/root=/new/root` to replace a library path prefix. Both paths must be absolute. Use `--owner-user-id ID` if you need to specify who owns legacy personal lists.

Review the report before starting the server against the destination database. Migrate OAuth2 provider settings and secrets separately. [OAuth2 migration guide](docs/oauth2-migration.md)

## Build from source

Use Rust stable with edition 2024 (Rust 1.100.0 is a reference version) and Node.js 22. The workspace manifest does not declare a minimum Rust version. TODO(确认) Verify the minimum supported Rust version in a clean environment.

```sh
cd web
npm ci && npm run build
cd ..
cargo build --release -p komga-server
./target/release/komga-server
```

Native runtime dependencies include libvips (image processing), libarchive (RAR), and PDFium (PDF analysis and rendering). On Debian Bookworm the first two runtime packages are `libvips42` and `libarchive13`. Set `KOMGA_RS_PDFIUM_LIBRARY` to the path of your PDFium shared library. The Docker image includes these libraries.

## License

MIT. See [LICENSE](LICENSE). Upstream Komga and hadc188/reader use the MIT license. See [NOTICE](NOTICE) and the [upstream Komga license](https://github.com/gotson/komga/blob/master/LICENSE) for third-party notices. The libraries shipped in the Docker image and their licenses are listed in [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) (`/app/THIRD_PARTY_LICENSES.txt` in the image).
