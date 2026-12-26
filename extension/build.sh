#!/bin/sh
# Packs the arena as a Firefox extension: extension/tetrio-bot.xpi.
# Works from any directory and from paths with spaces; honours CARGO_TARGET_DIR.
set -eu
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
sh "$root/arena/build.sh"
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
cd -- "$root"
cp -R arena/style.css arena/js arena/tb.wasm profile.json weights.json controls.json \
  extension/manifest.json extension/background.js extension/icon.svg LICENSE THIRD_PARTY.md "$dir/"
# the tab shows the extension's icon; the page's own `data:,` only spares its local server a request
sed 's|href="data:,"|href="icon.svg"|' arena/index.html > "$dir/index.html"
(cd -- "$dir" && find . -type f ! -name '.*' | LC_ALL=C sort | zip -q -X -@ tetrio-bot.xpi)
mv -f -- "$dir/tetrio-bot.xpi" extension/tetrio-bot.xpi
echo "made $root/extension/tetrio-bot.xpi"
