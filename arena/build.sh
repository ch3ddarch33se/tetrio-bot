#!/bin/sh
# Builds the engine's WebAssembly module and installs it as arena/tb.wasm.
# Works from any directory and from paths with spaces; honours CARGO_TARGET_DIR.
set -eu
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
target=${CARGO_TARGET_DIR:-"$root/target"}
cd -- "$root"
cargo build --release -p tb-wasm --target wasm32-unknown-unknown
# a temporary name of this process's own: concurrent builds (the node tests, the arena server) each rename a whole file
tmp="$root/arena/tb.wasm.$$.tmp"
cp -- "$target/wasm32-unknown-unknown/release/tb_wasm.wasm" "$tmp"
mv -f -- "$tmp" "$root/arena/tb.wasm"
