#!/bin/sh
# Builds the engine's WebAssembly module and installs it as arena/tb.wasm.
# Works from any directory and from paths with spaces; honours CARGO_TARGET_DIR.
set -eu
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
target=${CARGO_TARGET_DIR:-"$root/target"}
cd -- "$root"
# its error messages name source files: without the folder of the person who built it
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo" \
  cargo build --release -p tb-wasm --target wasm32-unknown-unknown
# a temporary name of this process's own: concurrent builds (the node tests, the arena server) each rename a whole file
tmp="$root/arena/tb.wasm.$$.tmp"
# cargo puts its output in place anew at every build, also when nothing changed: beside another build the file can be
# missing for a moment
for pause in 0 1 1 1; do
  sleep "$pause"
  if cp -- "$target/wasm32-unknown-unknown/release/tb_wasm.wasm" "$tmp"; then break; fi
done
mv -f -- "$tmp" "$root/arena/tb.wasm"
