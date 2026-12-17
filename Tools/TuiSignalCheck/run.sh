#!/bin/bash
# TuiSignalCheck: a TUI ended by SIGTERM or SIGHUP leaves none of its
# children behind (issue #56).
#
# On 2026-12-09 a SIGTERMed TUI left its tmux control client running with
# parent 1; a tmux server exits only once its last client has gone, so the
# kill-server that followed left the server holding its socket and the next
# one could not start. Reproduced here with the plain tmux, the TUI in a
# shell that stays when it has gone (a terminal tab): without ending.rs the
# control client is left behind after SIGTERM in about one run in three,
# and the TUI exits 143 every time (measured 2026-12-09, tmux 3.8); with it,
# 0 and nothing left, every time. The TUI must not be exec'd by the pane: a pane that closes hangs up
# the TUI's process group, and that SIGHUP ends the children whatever the
# TUI did, which hid the bug in the first version of this check.
#
# Everything is scratch: HOME, the server the TUI shows
# (`-L attache-tuisignal-<pid>`, the settings' tmux_socket) and the one
# whose pane it runs in; every tmux command has `-L` and `-f /dev/null`.
#
# Build the TUI and run host/build-all.sh first.
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN="${BIN:-$ROOT/tui/target/release/attache-tui}"
TMUX_BIN=$(command -v tmux)
RUN=$(mktemp -d /tmp/attache-tuisignal.XXXXXX)
RUN=$(cd "$RUN" && pwd -P)
LOCAL="attache-tuisignal-$$"
DRIVER="attache-tuisignal-driver-$$"
local_() { "$TMUX_BIN" -u -L "$LOCAL" -f /dev/null "$@"; }
driver() { "$TMUX_BIN" -u -L "$DRIVER" -f /dev/null "$@"; }
mkdir -p "$RUN/home/.config/attache"
printf 'tmux_socket = "%s"\n' "$LOCAL" > "$RUN/home/.config/attache/config.toml"


tui_pid() { cat "$RUN/tui.pid" 2>/dev/null; }
KIDS=""
cleanup() {
    local pid; pid=$(tui_pid); [ -n "$pid" ] && kill -9 "$pid" 2>/dev/null
    for k in $KIDS; do kill -9 "$k" 2>/dev/null; done
    sleep 0.5
    driver kill-server 2>/dev/null; local_ kill-server 2>/dev/null; rm -rf "$RUN"
}
trap cleanup EXIT
FAILED=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; FAILED=$((FAILED + 1)); }

PATHS="$(dirname "$TMUX_BIN"):/usr/bin:/bin"
local_ new-session -d -s Dev -x 120 -y 40 /bin/sh -c 'exec sleep 100000'
local_ new-window -d -t Dev: /bin/sh -c 'exec sleep 100000'

one() { # signal
    local sig=$1 tui control
    driver kill-server 2>/dev/null
    : > "$RUN/tui.pid"; : > "$RUN/exit"
    # Not exec'd: the shell stays when the TUI has gone, as a terminal tab
    # does. A pane that closed would hang up the TUI's process group, and
    # that SIGHUP would end the children whatever the TUI did.
    driver new-session -d -s drv -x 150 -y 45 \
        "/bin/sh -c 'echo \$\$ > $RUN/shell.pid; env HOME=$RUN/home PATH=$PATHS TERM=xterm-256color $BIN; echo \$? > $RUN/exit; exec sleep 100000'"
    for _ in $(seq 40); do
        tui=$(ps -axo pid=,ppid= | awk -v p="$(cat "$RUN/shell.pid" 2>/dev/null)" '$2==p {print $1}' | head -1)
        echo "$tui" > "$RUN/tui.pid"
        [ -n "$tui" ] && control=$(ps -axo pid=,ppid=,command= | awk -v p="$tui" '$2==p && / -C attach/ {print $1}') && [ -n "$control" ] && break
        sleep 0.25
    done
    if [ -z "${control:-}" ]; then bad "$sig: the TUI started its control client"; return; fi
    KIDS="$KIDS $(ps -axo pid=,ppid= | awk -v p="$tui" '$2==p {print $1}')"
    sleep 2
    kill -"$sig" "$tui"
    for _ in $(seq 40); do kill -0 "$tui" 2>/dev/null || break; sleep 0.25; done
    kill -0 "$tui" 2>/dev/null && bad "$sig: the TUI ended" || ok "$sig: the TUI ended"
    sleep 0.3
    # 0 is the way out Ctrl-] q takes; 128 + the signal is the default
    # action, which kills no child.
    [ "$(cat "$RUN/exit")" = 0 ] && ok "$sig: it quit the way Ctrl-] q does (exit 0)" \
        || bad "$sig: it quit the way Ctrl-] q does (exit $(cat "$RUN/exit"))"
    sleep 1
    if kill -0 "$control" 2>/dev/null; then
        bad "$sig: its control client ended too (pid $control is still there, parent $(ps -o ppid= -p "$control" | tr -d ' '))"
    else
        ok "$sig: its control client ended too"
    fi
    local left="" alive
    for _ in $(seq 16); do
        alive=""; for k in $KIDS; do kill -0 "$k" 2>/dev/null && alive=1; done
        [ -z "$alive" ] && break; sleep 0.25
    done
    for k in $KIDS; do kill -0 "$k" 2>/dev/null && left="$left $k($(ps -o command= -p "$k" | cut -c1-60))"; done
    [ -z "$left" ] && ok "$sig: no child of the TUI is left" || bad "$sig: no child of the TUI is left:$left"
    [ "$(local_ list-clients 2>/dev/null | wc -l | tr -d ' ')" = 0 ] && ok "$sig: the server has no client left" \
        || bad "$sig: the server has no client left: $(local_ list-clients -F '#{client_pid} control=#{client_control_mode}' | tr '\n' ' ')"
    for k in $KIDS; do kill -9 "$k" 2>/dev/null; done
    KIDS=""
}
one TERM
one HUP

echo
[ "$FAILED" = 0 ] && echo "all passed" || echo "$FAILED failed"
exit "$FAILED"
