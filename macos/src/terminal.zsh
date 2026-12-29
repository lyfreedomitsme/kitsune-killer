# >>> Kitsune Killer SSH proxy >>>
_kk_proxy_run() {
    emulate -L zsh
    local tool=$1 pid port enabled addr state="$HOME/Library/Application Support/Kitsune Killer/terminal-session"
    shift
    if [[ -r "$state" ]] && IFS=' ' read -r pid port enabled < "$state" &&
       [[ $pid == <1-99999999> && $port == <1024-65535> && ",$enabled," == *",$tool,"* ]] &&
       [[ "$(/bin/ps -p "$pid" -o comm= 2>/dev/null)" == */KitsuneKiller ]]; then
        addr="http://127.0.0.1:$port"
        local bypass="localhost,127.0.0.1,::1"
        command env HTTPS_PROXY="$addr" https_proxy="$addr" HTTP_PROXY="$addr" http_proxy="$addr" NO_PROXY="$bypass" no_proxy="$bypass" "$tool" "$@"
    else
        command "$tool" "$@"
    fi
}
if (( ! $+functions[claude] && ! $+aliases[claude] )); then function claude { _kk_proxy_run claude "$@" }; fi
if (( ! $+functions[codex] && ! $+aliases[codex] )); then function codex { _kk_proxy_run codex "$@" }; fi
if (( ! $+functions[gemini] && ! $+aliases[gemini] )); then function gemini { _kk_proxy_run gemini "$@" }; fi
# <<< Kitsune Killer SSH proxy <<<
