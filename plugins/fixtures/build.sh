#!/bin/bash
# Rebuilds the .wasm fixtures. Needs rustup with wasm32-unknown-unknown, node 22 and
# `npm i` of jco@1.43.0, componentize-qjs@0.6.1, esbuild@0.28.2 somewhere on PATH.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=fixtures
core() { # <crate dir> <lib name> <out>
  (cd "$1" && cargo build --release --target wasm32-unknown-unknown)
  jco new "${CARGO_TARGET_DIR:-$1/target}/wasm32-unknown-unknown/release/$2.wasm" -o "$OUT/$3"
}
if [ "${1:-all}" != ts ]; then
  core sdk/rust rr_source_template fake-rust.wasm
  core fixtures/bad rr_bad_fixture bad.wasm
fi
if [ "${1:-all}" != rust ]; then
  esbuild sdk/ts/source.ts --bundle --format=esm --target=es2022 '--external:rr:source/*' --outfile=/tmp/source.mjs
  componentize-qjs --sync --stub-wasi --opt-size -w wit -n source-plugin -j /tmp/source.mjs -o $OUT/fake-ts.wasm
fi
(cd $OUT && sha256sum *.wasm > SHA256SUMS)
