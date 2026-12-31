set -eu
umask 077
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
parent=$1
paused=$2
active=$3
source=$4
profile=$5
hash=$6
alive() {
    test -f "$active" && kill -0 "$parent" 2>/dev/null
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
mkfifo control
finish() {
    trap - HUP INT TERM
    exec 3>&-
    wait "$vpn" || :
}
# The unprivileged parent pauses the verified client while SSH reconnects.
# Never reload the executable or the profile from the caller during retries.
while alive; do
    if test -f "$paused"; then sleep 0.3; continue; fi
    if pgrep -x kitsune >/dev/null; then exit 23; fi
    exec 3<>control
    ./kitsune client -config "$dir/profile.json" -watch-stdin <control 3>&- >/dev/null 2>&1 &
    vpn=$!
    trap 'finish; exit 0' HUP INT TERM
    while alive && ! test -f "$paused"; do
        if ! kill -0 "$vpn" 2>/dev/null; then
            sleep 1 3>&-
            test -f "$paused" || exit 24
            break
        fi
        sleep 0.5 3>&-
    done
    finish
done
