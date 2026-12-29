#!/bin/bash
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")"
engine="${1:-/Applications/Kitsune Killer.app/Contents/Resources/kitsune}"
if [[ -d "$engine" ]]; then engine="$engine/Contents/Resources/kitsune"; fi
pin="5736ff165d3566ccf7140229d8b6f0be53678da822465f37405fec3703df3088"
[[ -f "$engine" && "$(shasum -a 256 < "$engine" | cut -d ' ' -f1)" == "$pin" ]] || { echo "Укажите путь к Kitsune.app из локальной Privacy-сборки 1.3.2."; exit 1; }
codesign --verify --strict "$engine"
[[ "$(uname -m)" == arm64 ]] || { echo "Для сборки нужен Mac с Apple Silicon."; exit 1; }
export MACOSX_DEPLOYMENT_TARGET=13.0
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/build"
cargo build --release --locked
rustc --edition 2024 -O -C strip=symbols --remap-path-prefix="$HOME=/build" router/main.rs -o target/release/kitsune-rscode-router
app="dist/Kitsune Killer.app"
stage=$(mktemp -d "$PWD/target/package.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
base="$stage/Kitsune Killer.app/Contents"
mkdir -p "$base/MacOS" "$base/Helpers" "$base/Resources" dist
cp Info.plist "$base"
cp fox.icns "$base/Resources/"
install -m 755 target/release/kitsune-rscode-router "$base/Helpers/kitsune-rscode-router"
install -m 644 router/manage.sh "$base/Resources/rscode.sh"
codesign --force --sign - --timestamp=none --options runtime "$base/Helpers/kitsune-rscode-router"
install -m 755 target/release/kitsune-killer-macos "$base/MacOS/KitsuneKiller"
install -m 755 "$engine" "$base/Resources/kitsune"
cmp "$engine" "$base/Resources/kitsune"
codesign --force --sign - --timestamp=none --options runtime "$stage/Kitsune Killer.app"
codesign --verify --deep --strict --verbose=2 "$stage/Kitsune Killer.app"
if [[ -e "$app" ]]; then mv "$app" "$stage/previous.app"; fi
mv "$stage/Kitsune Killer.app" "$app"
