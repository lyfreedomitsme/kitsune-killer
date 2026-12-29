#!/bin/bash
# Optional user-level routing for RSCode. The editor setting remains user-controlled.
set -euo pipefail
umask 077
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
label=io.github.lyfreedomitsme.kitsune-killer.rscode
domain="gui/$(id -u)"
folder="$HOME/Library/Application Support/Kitsune Killer"
target="$folder/kitsune-rscode-router"
plist="$HOME/Library/LaunchAgents/$label.plist"
helper="$(dirname "$0")/../Helpers/kitsune-rscode-router"
[[ $(id -u) != 0 && ! -L "$folder" && ! -L "$plist" && ! -L "$target" ]] || exit 1
unload() {
  if launchctl print "$domain/$label" >/dev/null 2>&1; then
    launchctl bootout "$domain/$label"
  fi
}
case "${1:-}" in
  install)
    codesign --verify --strict "$helper"
    mkdir -p "$folder" "$HOME/Library/LaunchAgents"
    tmp=$(mktemp -d "$folder/install.XXXXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    p="$tmp/agent.plist"
    plutil -create xml1 "$p"
    plutil -insert Label -string "$label" "$p"
    plutil -insert ProgramArguments -array "$p"
    plutil -insert ProgramArguments.0 -string "$target" "$p"
    plutil -insert ProcessType -string Background "$p"
    plutil -insert Sockets -dictionary "$p"
    plutil -insert Sockets.Editor -dictionary "$p"
    plutil -insert Sockets.Editor.SockFamily -string IPv4 "$p"
    plutil -insert Sockets.Editor.SockNodeName -string 127.0.0.1 "$p"
    plutil -insert Sockets.Editor.SockServiceName -string 18888 "$p"
    plutil -insert Sockets.Editor.SockType -string stream "$p"
    plutil -insert Sockets.Editor.SockPassive -bool YES "$p"
    plutil -lint "$p"
    unload
    install -m 700 "$helper" "$target"
    install -m 600 "$p" "$plist"
    launchctl bootstrap "$domain" "$plist"
    echo 'Укажите http://127.0.0.1:18888 в http.proxy редактора и перезапустите его.'
    ;;
  remove)
    unload
    rm -f "$plist" "$target"
    echo 'Переключатель удалён. Проверьте прежнее значение http.proxy в редакторе.'
    ;;
  *) echo 'Используйте install или remove.' >&2; exit 2 ;;
esac
