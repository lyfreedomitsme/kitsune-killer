#!/bin/sh
# Kitsune Killer: @TOOL@ goes through the tunnel while it is on (Git Bash). Written by Kitsune Killer, removed by its checkbox.
self_dir=$(cd "$(dirname "$0")" && pwd)
real=""
old_ifs=$IFS; IFS=:
for d in $PATH; do
  [ "$d" = "$self_dir" ] && continue
  if [ -f "$d/@TOOL@" ]; then real="$d/@TOOL@"; break; fi
done
IFS=$old_ifs
[ -z "$real" ] && { echo "Kitsune Killer: @TOOL@ not found in PATH" >&2; exit 127; }
state="$self_dir/../cli-proxy"
if [ -s "$state" ]; then
  p=$(cat "$state")
  export HTTPS_PROXY="$p" https_proxy="$p" NO_PROXY="localhost,127.0.0.1,::1" no_proxy="localhost,127.0.0.1,::1"
fi
exec "$real" "$@"
