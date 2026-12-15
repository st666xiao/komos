# syntax=docker/dockerfile:1

FROM node:22-bookworm-slim AS web-builder
WORKDIR /build/web
COPY web/package.json web/package-lock.json* web/tsconfig.json web/vite.config.ts web/index.html ./
COPY web/src ./src
COPY web/public ./public
RUN npm ci --no-audit --no-fund 2>/dev/null || npm install --no-audit --no-fund
# The SPA fallback can return index.html with HTTP 200 for a missing file.
RUN npm run build && \
    (cd public && find . -type f -exec sha256sum {} +) > public.sha256 && \
    (cd dist && sha256sum --check ../public.sha256)

FROM rust:1-bookworm AS rust-builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# komga-plugin's wasmtime bindgen reads the WIT files at compile time.
COPY plugins/wit ./plugins/wit
# .git is not in the build context; pass these so the build info is not empty.
ARG KOMGA_RS_GIT_COMMIT KOMGA_RS_GIT_COMMIT_TIME KOMGA_RS_GIT_BRANCH
# Keep the x86-64 baseline for older CPUs without AVX.
RUN ARCH="$(uname -m)" && \
    if [ "$ARCH" = "x86_64" ]; then export RUSTFLAGS="-C target-cpu=x86-64"; fi && \
    cargo build --locked --release -p komga-server

FROM --platform=$BUILDPLATFORM debian:bookworm-slim AS pdfium
ARG TARGETARCH
RUN mkdir -p /opt/pdfium && \
    case "$TARGETARCH" in \
      amd64) arch=x64; sha256=384ab5c51882408a143a21f9c14dcd2caf1f75280ae41c554d0489b46c3dba9f ;; \
      arm64) arch=arm64; sha256=c6ed1a91234aede0cfafdc09c401b83bd44ac69deafc4599fda75d511c36403e ;; \
      *) exit 0 ;; \
    esac && \
    apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && \
    curl -fsSL --retry 3 -o /tmp/pdfium.tgz \
      "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/8152/pdfium-linux-${arch}.tgz" && \
    echo "$sha256  /tmp/pdfium.tgz" | sha256sum -c - && \
    tar -xzf /tmp/pdfium.tgz -C /opt/pdfium lib/libpdfium.so LICENSE licenses

FROM debian:bookworm-slim AS runtime
RUN apt-get update && \
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates tzdata util-linux libvips42 libarchive13 && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=rust-builder /build/target/release/komga-server /app/komga-server
COPY --from=web-builder /build/web/dist /app/web/dist
COPY --from=pdfium /opt/pdfium /opt/pdfium
COPY entrypoint.sh /app/entrypoint.sh
COPY LICENSE NOTICE THIRD_PARTY_LICENSES.txt /app/
RUN chmod +x /app/komga-server /app/entrypoint.sh && mkdir -p /data /cache

ENV PUID=1024 \
    PGID=100 \
    KOMGA_RS_BIND_ADDR=0.0.0.0:25620 \
    KOMGA_RS_WEB_DIST_DIR=/app/web/dist \
    KOMGA_RS_DATA_DIR=/data \
    KOMGA_RS_CACHE_DIR=/cache \
    KOMGA_RS_DB_PATH=/data/komga-rs.sqlite \
    KOMGA_RS_PDFIUM_LIBRARY=/opt/pdfium/lib/libpdfium.so

EXPOSE 25620
VOLUME ["/data", "/cache"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/app/komga-server", "--healthcheck", "127.0.0.1:25620"]

ENTRYPOINT ["/app/entrypoint.sh"]
