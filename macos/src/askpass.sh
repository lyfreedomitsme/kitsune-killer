#!/bin/sh
[ "${SSH_ASKPASS_PROMPT:-}" != none ] || exit 1
# Only OpenSSH reads stdout. Never put passwords in arguments or logs.
if [ "${SSH_ASKPASS_PROMPT:-}" = confirm ] || [ "${1#*authenticity}" != "$1" ]; then
  /usr/bin/osascript -e 'on run argv
    display dialog ("Сверьте отпечаток ключа с панелью сервера. Если он неизвестен, отмените подключение." & return & return & item 1 of argv) with title "Kitsune Killer · SSH" buttons {"Отмена","Подтвердить"} default button 1 cancel button 1 with icon caution
  end run' "$1" >/dev/null || exit 1
  echo yes
else
  exec /usr/bin/osascript -e 'on run argv
    set r to display dialog (item 1 of argv) default answer "" with hidden answer with title "Kitsune Killer · Пароль SSH" buttons {"Отмена","Войти"} default button 2 cancel button 1
    return text returned of r
  end run' "$1"
fi
