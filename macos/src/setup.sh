#!/bin/bash
# Настройка сервера для Kitsune Killer (Ubuntu/Debian), под root. Повторный запуск безопасен.
# Ставит tinyproxy, слушающий только 127.0.0.1, и пользователя, которому разрешён один проброс — на этот порт.
set -eu
TUNNEL_USER=${TUNNEL_USER:-tunnel}
PROXY_PORT=${PROXY_PORT:-8888}

die() { echo "PT-ERROR: $*"; exit 3; }
[ "$MODE" = existing ] || [ "$MODE" = full ] || die "unknown mode"
[ "$(id -u)" = 0 ] || die "нужен root"
echo "$TUNNEL_USER" | grep -Eq '^[a-z_][a-z0-9_-]{0,31}$' || die "недопустимое имя пользователя: $TUNNEL_USER"
echo "$PROXY_PORT" | grep -Eq '^[0-9]{1,5}$' || die "недопустимый порт: $PROXY_PORT"
echo "$PUBKEY" | grep -Eq '^(ssh-ed25519|ssh-rsa|ecdsa-sha2-nistp[0-9]+) [A-Za-z0-9+/=]+( [^"]*)?$' || die "нет публичного ключа или он не похож на ключ"
command -v apt-get >/dev/null || die "нужен сервер на Ubuntu или Debian (нет apt-get)"

if id "$TUNNEL_USER" >/dev/null 2>&1; then
  [ "$(id -u "$TUNNEL_USER")" -ge 1000 ] && [ "$(getent passwd "$TUNNEL_USER"|cut -d: -f7)" = /usr/sbin/nologin ] || die "unsafe user"
elif [ "$MODE" = existing ]; then die "missing user"; fi
if [ "$MODE" = full ]; then
if test -f /etc/tinyproxy/tinyproxy.conf; then cp -p /etc/tinyproxy/tinyproxy.conf "/etc/tinyproxy/tinyproxy.conf.bak.$(date +%s)"; fi
export DEBIAN_FRONTEND=noninteractive
echo "Ставлю tinyproxy…"
apt-get update -qq </dev/null || die "apt-get update не прошёл — проверьте интернет на сервере"
apt-get install -y -qq tinyproxy </dev/null >/dev/null || die "tinyproxy не установился"

cat > /etc/tinyproxy/tinyproxy.conf <<CONF
User tinyproxy
Group tinyproxy
Port $PROXY_PORT
Listen 127.0.0.1
Timeout 600
LogLevel Warning
Syslog On
MaxClients 200
Allow 127.0.0.1
ConnectPort 443
ConnectPort 80
DisableViaHeader Yes
CONF
systemctl enable -q tinyproxy
systemctl restart tinyproxy
sleep 1
systemctl is-active -q tinyproxy || die "tinyproxy не запустился: journalctl -u tinyproxy"

fi
echo "Завожу пользователя $TUNNEL_USER…"
id "$TUNNEL_USER" >/dev/null 2>&1 || useradd -m -s /usr/sbin/nologin "$TUNNEL_USER"
H=$(getent passwd "$TUNNEL_USER" | cut -d: -f6)
[ "$H" = "/home/$TUNNEL_USER" ] && [ ! -L "$H" ] && [ ! -L "$H/.ssh" ] && [ ! -L "$H/.ssh/authorized_keys" ] || die "unsafe home"
group=$(id -gn "$TUNNEL_USER")
install -d -m 700 -o "$TUNNEL_USER" -g "$group" "$H/.ssh"
keys=$H/.ssh/authorized_keys
touch "$keys"
entry="restrict,port-forwarding,permitopen=\"127.0.0.1:$PROXY_PORT\" $PUBKEY"
if ! grep -Fxq "$entry" "$keys"; then
  printf '\n%s\n' "$entry" >> "$keys"
fi
chown "$TUNNEL_USER:$group" "$keys"
chmod 600 "$keys"

if [ "$MODE" = full ]; then
cfg=/etc/ssh/sshd_config.d/10-proxy-tunnel.conf
if test -f "$cfg"; then prev=$(mktemp); cp -p "$cfg" "$prev"; fi
restore() { if test -n "${prev:-}"; then cp -p "$prev" "$cfg"; else rm -f "$cfg"; fi; }
mkdir -p /etc/ssh/sshd_config.d
cat > /etc/ssh/sshd_config.d/10-proxy-tunnel.conf <<CONF
Match User $TUNNEL_USER
  AllowTcpForwarding local
  PermitTTY no
  X11Forwarding no
  AllowAgentForwarding no
  PermitTunnel no
  GatewayPorts no
  ForceCommand /usr/sbin/nologin
Match all
CONF
sshd -t || { restore; die "конфигурация sshd не прошла проверку (sshd -t)"; }
systemctl reload ssh 2>/dev/null || systemctl reload sshd 2>/dev/null || { restore; die "reload failed"; }
fi

echo "Kitsune Killer: сервер готов"
