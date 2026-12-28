"$@" </dev/null &
child=$!
echo "$child"
trap 'kill "$child" 2>/dev/null || :; wait "$child"; exit 0' TERM INT HUP
exec 3<&0
( read -r line <&3; kill "$child" 2>/dev/null || : ) &
watcher=$!
wait "$child" 2>/dev/null || :
kill "$watcher" 2>/dev/null || :
wait "$watcher" 2>/dev/null || :
