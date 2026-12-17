#!/bin/sh
# A demonstration of attache's chat page that touches nothing real: its own
# tmux server (`-L attache-demo`, `-f /dev/null` on every command), its own
# HOME (so attache-host's guard vault, tags and projects are fresh ones), and a
# fake Claude — a signed copy of bash named `claude` — whose conversation is
# a transcript written here.
#
#   demo.sh            set it up and run attache on it, in this terminal;
#                      quitting attache (Ctrl-] q) takes the demo server down
#   demo.sh state S    from another terminal: put the fake Claude in state S —
#                      idle, working, menu (a permission question), ask (a
#                      question with answers), panel (a panel over its box)
#   demo.sh stop       take the demo server down

set -e
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
D="/tmp/attache-demo-$(id -u)"
TMUX_BIN="$(command -v tmux)"
CLI="$HOME/.local/bin/attache-host"
ATTACHE="$ROOT/tui/target/release/attache"

# Every tmux command goes through here, so none can miss -L or -f.
t() { "$TMUX_BIN" -L attache-demo -f /dev/null "$@"; }

session_file() {
    pid="$(cat "$D/agent.pid" 2>/dev/null || true)"
    [ -n "$pid" ] || return 0
    case "$1" in
        working) status=busy ;;
        menu | ask) status=waiting ;;
        *) status=idle ;;
    esac
    printf '{"pid":%s,"sessionId":"demo","cwd":"%s","status":"%s","statusUpdatedAt":%s000}' \
        "$pid" "$D/project" "$status" "$(date +%s)" > "$D/home/.claude/sessions/$pid.json"
}

set_state() {
    echo "$1" > "$D/state"
    session_file "$1"
    pid="$(cat "$D/agent.pid" 2>/dev/null || true)"
    [ -n "$pid" ] && kill -USR1 "$pid" 2>/dev/null || true
}

case "${1:-run}" in
    state)
        case "$2" in idle | working | menu | ask | panel) set_state "$2" ;; *) echo "states: idle working menu ask panel"; exit 2 ;; esac
        exit 0
        ;;
    stop)
        t kill-server 2>/dev/null || true
        exit 0
        ;;
    run) ;;
    *) sed -n '2,15p' "$0"; exit 2 ;;
esac

[ -x "$ATTACHE" ] || { echo "build attache first: (cd $ROOT/tui && cargo build --release)"; exit 1; }
[ -x "$CLI" ] || { echo "attache-host is not installed at $CLI"; exit 1; }
[ -n "$TMUX_BIN" ] || { echo "tmux not found"; exit 1; }

t kill-server 2>/dev/null || true
rm -rf "$D"
mkdir -p "$D/home/.local/bin" "$D/home/.claude/sessions" "$D/project" "$D/screens"
ln -s "$CLI" "$D/home/.local/bin/attache-host"
cp /bin/bash "$D/claude"
# macOS kills a copied system binary on launch until it carries a signature.
codesign -s - -f "$D/claude" 2>/dev/null
cp "$HERE/agent.sh" "$D/agent.sh"

# A placeholder the demo's own guard knows: a documentation address.
TOKEN="$(echo '192.0.2.10' | env -i HOME="$D/home" PATH=/usr/bin:/bin "$CLI" guard mask | tr -d '\n')"
/usr/bin/python3 "$HERE/make-demo.py" "$D" "$TOKEN"
echo idle > "$D/state"

t start-server \; set -g exit-empty off \; set -g status-right '%H:%M' \
    \; set -g default-command "env -i LANG=en_US.UTF-8 HOME=$D/project TERM=\$TERM PATH=/usr/bin:/bin PS1='$ ' /bin/sh"
# attache opens the most recently attached session, and of sessions never
# attached the one listed last — tmux lists them by name, so `demo` after
# `another`.
t new-session -d -s another -n 中文窗口 -c "$D/project"
t new-window -d -t another: -n notes -c "$D/project"
t new-session -d -s demo -n claude -c "$D/project" "'$D/claude' '$D/agent.sh' '$D'"
t new-window -d -t demo: -n repo -c "$ROOT"
t new-window -d -t demo: -n shell -c "$D/project"
i=0
while [ ! -s "$D/agent.pid" ] && [ $i -lt 50 ]; do sleep 0.1; i=$((i + 1)); done
session_file idle
t select-window -t demo:claude

env -i LANG="${LANG:-en_US.UTF-8}" TERM="$TERM" COLORTERM="${COLORTERM:-}" TERM_PROGRAM="${TERM_PROGRAM:-}" \
    LC_TERMINAL="${LC_TERMINAL:-}" HOME="$D/home" PATH="$(dirname "$TMUX_BIN"):/usr/bin:/bin" \
    "$ATTACHE" -L attache-demo || true
t kill-server 2>/dev/null || true
