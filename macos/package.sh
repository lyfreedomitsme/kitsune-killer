#!/bin/bash
# Package the release as a single signed .app, without resource forks or local metadata.
set -euo pipefail
cd "$(dirname "$0")"
./build.sh "$@"
app='Kitsune Killer.app'
archive=KitsuneKiller-macOS-Apple-Silicon.zip
check=$(mktemp -d "$PWD/target/check.XXXXXXXX")
trap 'rm -rf "$check"' EXIT
cd dist
codesign --verify --strict --deep "$app"
for exe in MacOS/KitsuneKiller Helpers/kitsune-rscode-router Resources/kitsune; do
  lipo -verify_arch arm64 "$app/Contents/$exe"
done
if LC_ALL=C grep -raFq "$HOME/" "$app"; then
  echo "В сборке остался локальный путь пользователя." >&2
  exit 1
fi
COPYFILE_DISABLE=1 /usr/bin/zip -q -X -r "$check/$archive" "$app"
unzip -tq "$check/$archive"
ditto -x -k "$check/$archive" "$check/verify"
codesign --verify --strict --deep "$check/verify/$app"
mv "$check/$archive" "$archive"
shasum -a 256 "$archive"
