#!/bin/bash
# TuiComposerCheck: the chat page's draft behaves like an editor's text
# field, end to end against the real TUI — a click puts the cursor where it
# lands, a double click takes the word, Cmd+A selects the whole draft and
# Backspace then empties it, Shift+Left selects, a message that was refused
# is back in the draft, and Cmd+A in a terminal view types nothing into the
# agent.
#
# Cmd+A is sent as the kitty keyboard protocol's `ESC [ 97 ; 9 u`, which is
# what Ghostty sends once its own `super+a=select_all` is unbound (read from
# Ghostty 1.4.0's src/input/key_encode.zig). Clicks are SGR mouse reports.
#
# Everything is scratch: HOME, "this machine" is `-L attache-tuicomposer-<pid>`
# (the settings' tmux_socket), and the TUI runs in a pane of
# `-L attache-tuicomposer-driver-<pid>`; every tmux command has `-L` and
# `-f /dev/null`. The agent is a bash named `claude` that only sleeps.
#
# Build the TUI first.
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN="${BIN:-$ROOT/tui/target/release/attache-tui}"
TMUX_BIN=$(command -v tmux)
RUN=$(mktemp -d /tmp/attache-tuicomposer.XXXXXX)
RUN=$(cd "$RUN" && pwd -P)
LOCAL="attache-tuicomposer-$$"
DRIVER="attache-tuicomposer-driver-$$"
mkdir -p "$RUN/home/.config/attache" "$RUN/w" "$RUN/bin"
cp /bin/bash "$RUN/bin/claude"
[ "$(uname)" = Darwin ] && codesign -s - -f "$RUN/bin/claude" 2> /dev/null
cat > "$RUN/agent.sh" <<'AGENT'
mkdir -p "$HOME/.claude/sessions"
printf '{"pid":%s,"sessionId":"%s","cwd":"%s","status":"idle","statusUpdatedAt":1}' "$$" "$1" "$(pwd -P)" > "$HOME/.claude/sessions/$$.json"
trap 'rm -f "$HOME/.claude/sessions/$$.json"; exit 0' HUP TERM
while :; do sleep 1; done
AGENT
local_() { env HOME="$RUN/home" "$TMUX_BIN" -u -L "$LOCAL" -f /dev/null "$@"; }
driver() { "$TMUX_BIN" -u -L "$DRIVER" -f /dev/null "$@"; }
# The TUI under test by the pid it wrote itself — never by its command
# line: the person's own attache-tui is the same binary.
tui_pid() { cat "$RUN/tui.pid" 2>/dev/null; }
quit_tui() {
    local pid; pid=$(tui_pid); [ -n "$pid" ] || return 0
    driver send-keys -t drv C-] 2>/dev/null; sleep 0.3; driver send-keys -t drv q 2>/dev/null; sleep 2
    kill -0 "$pid" 2>/dev/null && { kill "$pid"; sleep 1; }
    : > "$RUN/tui.pid"
}
# The TUI goes before the servers, so it cannot start one with the
# person's ~/.tmux.conf (AGENTS.md).
cleanup() { quit_tui; driver kill-server 2>/dev/null; local_ kill-server 2>/dev/null; rm -rf "$RUN"; }
trap cleanup EXIT
FAILED=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; FAILED=$((FAILED + 1)); }
check() { if eval "$2"; then ok "$1"; else bad "$1"; fi; }

cat > "$RUN/home/.config/attache/config.toml" <<CFG
tmux_socket = "$LOCAL"
CFG
local_ new-session -d -s Dev -x 120 -y 40 -c "$RUN/w" "$RUN/bin/claude $RUN/agent.sh c-one"
local_ set-option -g default-shell /bin/sh
AGENT_PANE=$(local_ display -p -t '=Dev:' '#{pane_id}')

driver new-session -d -s drv -x 150 -y 45 \
    "/bin/sh -c 'echo \$\$ > $RUN/tui.pid; exec env HOME=$RUN/home TERM=xterm-256color $BIN'"
sleep 5
screen() { driver capture-pane -p -t drv; }
prefix() { driver send-keys -t drv C-]; sleep 0.3; driver send-keys -t drv "$@"; sleep 1; }
typed() { driver send-keys -t drv -l "$1"; sleep 0.6; }
# The screen cell (1-based column and row) of the `n`th character (0-based)
# of the first occurrence of `text` on the screen, in cells: the rail beside
# it has wide characters, so a byte or character offset would be wrong.
cell_of() {
    screen | python3 -I -c '
import sys, unicodedata
text, n = sys.argv[1], int(sys.argv[2])
w = lambda s: sum(2 if unicodedata.east_asian_width(c) in "WF" else 0 if unicodedata.combining(c) else 1 for c in s)
for row, line in enumerate(sys.stdin.read().split("\n")):
    i = line.find(text)
    if i >= 0:
        print(w(line[:i]) + w(text[:n]) + 1, row + 1)
        break
' "$1" "$2"
}
click() { driver send-keys -t drv -l $'\e[<0;'"$1;$2M"$'\e[<0;'"$1;$2m"; }
CMD_A=$'\e[97;9u'

check "the chat page's draft is there" 'screen | grep -q "Message Claude"'
typed "hello world"
check "typing fills the draft" 'screen | grep -q "│ hello world"'

read -r X Y < <(cell_of "hello world" 5)
click "$X" "$Y"; sleep 0.5
typed "X"
check "a click in the middle of the draft puts the cursor there" 'screen | grep -q "│ helloX world"'

read -r X Y < <(cell_of "helloX world" 9)
click "$X" "$Y"; click "$X" "$Y"; sleep 0.5
typed "there"
check "a double click takes the word, and typing replaces it" 'screen | grep -q "│ helloX there" && ! screen | grep -q "world"'

driver send-keys -t drv -l "$CMD_A"; sleep 0.5
driver send-keys -t drv BSpace; sleep 0.6
check "Cmd+A then Backspace empties the draft" 'screen | grep -q "Message Claude" && ! screen | grep -q "helloX"'

typed "abc"
driver send-keys -t drv -l $'\e[1;2D\e[1;2D'; sleep 0.3
typed "Z"
check "Shift+Left twice selects two characters, and typing replaces them" 'screen | grep -q "│ aZ" && ! screen | grep -q "│ abc"'
driver send-keys -t drv -l "$CMD_A"; sleep 0.3; driver send-keys -t drv BSpace; sleep 0.5

# The stand-in draws no input box, so attache-host refuses the message: the
# words must be back where they were typed.
typed "keep these words"
driver send-keys -t drv Enter; sleep 3
check "a message that was not sent is back in the draft" 'screen | grep -q "│ keep these words" && screen | grep -q "nothing was sent"'
driver send-keys -t drv -l "$CMD_A"; sleep 0.3; driver send-keys -t drv BSpace; sleep 0.5

# The terminal of the same window: Cmd+A must not reach the agent as an `a`.
prefix t
check "Ctrl-] t shows the terminal" '! screen | grep -q "Message Claude"'
driver send-keys -t drv -l "$CMD_A"; sleep 0.3
driver send-keys -t drv -l "q"; sleep 1
check "in the terminal, Cmd+A types nothing into the agent" 'local_ capture-pane -p -t "$AGENT_PANE" | grep -q "q" && ! local_ capture-pane -p -t "$AGENT_PANE" | grep -q "aq"'

PID=$(tui_pid)
quit_tui
check "the TUI quit" '[ -n "$PID" ] && ! kill -0 "$PID" 2>/dev/null'
[ "$FAILED" = 0 ] && echo "all passed" || echo "$FAILED failed"
exit "$FAILED"
