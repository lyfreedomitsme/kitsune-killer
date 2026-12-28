set -eu
umask 077
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
parent=$1
relay=$2
active=$3
source=$4
profile=$5
hash=$6
alive() {
    test -f "$active" && kill -0 "$parent" 2>/dev/null && kill -0 "$relay" 2>/dev/null
}
alive || exit 20
cd /
dir=$(mktemp -d /private/tmp/kk-session.XXXXXXXX)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
cat < "$source" > kitsune
cat < "$profile" > profile.json
test "$(shasum -a 256 kitsune | cut -d ' ' -f1)" = ENGINE_SHA || exit 21
test "$(shasum -a 256 profile.json | cut -d ' ' -f1)" = "$hash" || exit 22
chmod 700 kitsune
if pgrep -x kitsune >/dev/null; then exit 23; fi
alive || exit 20
mkfifo control
exec 3<>control
./kitsune client -config "$dir/profile.json" -watch-stdin <control 3>&- >/dev/null 2>&1 &
vpn=$!
finish() {
    trap - HUP INT TERM
    exec 3>&-
    wait "$vpn" || :
}
trap 'finish; exit 0' HUP INT TERM
while alive; do
    kill -0 "$vpn" 2>/dev/null || exit 24
    sleep 1 3>&-
done
finish
