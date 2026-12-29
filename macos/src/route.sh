# Temporary overlay in the dynamic store only. All arguments except the
# lifetime marker are generated IDs, validated hashes, ports and PIDs.
set -eu
parent=$1
marker=$2
service=$3
port=$4
token=$5
original=$6
key="State:/Network/Service/$service/Proxies"
backup="State:/Network/Service/$service/Kitsune-$token"
url="http://127.0.0.1:$port/proxy.pac?v=$token"
live() { test -f "$marker" && kill -0 "$parent" 2>/dev/null; }
show() { printf 'show %s\n' "$1" | scutil; }
owns() { show "$key" | grep -Fq "ProxyAutoConfigURLString : $url"; }
digest() { shasum -a 256 | cut -d ' ' -f1; }
restore() {
    trap - EXIT INT TERM HUP
    if owns; then
        if [ "$original" = absent ]; then
            printf 'remove %s\n' "$key" | scutil
        elif [ "$(show "$backup" | digest)" = "$original" ]; then
            printf 'get %s\nset %s\n' "$backup" "$key" | scutil
        fi
    fi
    if [ "$original" != absent ]; then
        printf 'remove %s\n' "$backup" | scutil
    fi
}
live || exit 1
if [ "$original" = absent ]; then
    show "$key" | grep -q 'No such key' || exit 2
    source="Setup:/Network/Service/$service/Proxies"
    op=add
else
    [ "$(show "$key" | digest)" = "$original" ] || exit 2
    printf 'get %s\nadd %s\n' "$key" "$backup" | scutil
    [ "$(show "$backup" | digest)" = "$original" ] || exit 3
    source=$key
    op=set
fi
trap restore EXIT
trap 'exit 0' INT TERM HUP
live || exit 1
scutil <<SC
d.init
get $source
d.add HTTPEnable # 0
d.add HTTPSEnable # 0
d.add ProxyAutoConfigEnable # 1
d.add ProxyAutoConfigURLString $url
$op $key
SC
owns || exit 4
# Do not leave an ineffective override sitting behind a higher-priority VPN.
for i in 1 2 3 4 5 6 7 8 9 10; do
    live || exit 0
    if scutil --proxy | grep -Fq "ProxyAutoConfigURLString : $url"; then
        while live; do sleep 0.5; done
        exit 0
    fi
    sleep 0.3
done
exit 5
