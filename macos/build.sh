#!/bin/bash
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")"
engine="${1:-/Applications/Kitsune Killer.app/Contents/Resources/kitsune}"
if [[ -d "$engine" ]]; then engine="$engine/Contents/Resources/kitsune"; fi
pin="5736ff165d3566ccf7140229d8b6f0be53678da822465f37405fec3703df3088"
[[ -f "$engine" && "$(shasum -a 256 < "$engine" | cut -d ' ' -f1)" == "$pin" ]] || { echo "Укажите путь к Kitsune.app из локальной Privacy-сборки 1.3.2."; exit 1; }
codesign --verify --strict "$engine"
cargo build --release --locked
app="dist/Kitsune Killer.app"
stage=$(mktemp -d "$PWD/target/package.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
base="$stage/Kitsune Killer.app/Contents"
mkdir -p "$base/MacOS" "$base/Resources" dist
cp Info.plist "$base"
cp fox.icns "$base/Resources/"
install -m 755 target/release/kitsune-killer-macos "$base/MacOS/KitsuneKiller"
install -m 755 "$engine" "$base/Resources/kitsune"
cmp "$engine" "$base/Resources/kitsune"
codesign --force --sign - --timestamp=none --options runtime "$stage/Kitsune Killer.app"
codesign --verify --deep --strict --verbose=2 "$stage/Kitsune Killer.app"
if [[ -e "$app" ]]; then mv "$app" "$stage/previous.app"; fi
mv "$stage/Kitsune Killer.app" "$app"
