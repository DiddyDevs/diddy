#!/bin/sh
# Builds the plugin into ./dist, a folder Diddy can install
# (Settings → Plugins → Install from folder…).
set -eu
cd "$(dirname "$0")"
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
mkdir -p dist
cp target/wasm32-wasip2/release/diddy_plugin_hello.wasm dist/hello.wasm
cp plugin.json dist/plugin.json
echo "Built $(pwd)/dist"
