#!/bin/bash
# TuiModelCheck: the model and effort card, end to end against the real TUI
# and attache-host, with a stand-in Claude (claude.sh) that draws the picker
# as the real one does. It holds that the status line's words and Ctrl-] e
# open the card, that a pick lands in the agent for the session only, that
# the page waits for the agent's word, that a cached conversation is asked
# about in the card and Esc leaves the agent as it was, that one folded under
# "More models" is reached, that the mouse picks too, and that a bare /model
# in the draft opens the card.
#
# Everything is scratch, as in TuiComposerCheck. Build the TUI and
# attache-host first (`cargo build --release` in each). `ModelSwitchCheck`
# is the same switch against the real agents.
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN="${BIN:-$ROOT/tui/target/release/attache-tui}"
TMUX_BIN=$(command -v tmux)
RUN=$(mktemp -d /tmp/attache-tuimodel.XXXXXX); RUN=$(cd "$RUN" && pwd -P)
LOCAL="attache-tuimodel-$$"; DRIVER="attache-tuimodel-driver-$$"
mkdir -p "$RUN/home/.config/attache" "$RUN/home/.local/bin" "$RUN/w" "$RUN/bin"
/bin/cp /bin/bash "$RUN/bin/claude"
[ "$(uname)" = Darwin ] && codesign -s - -f "$RUN/bin/claude" 2>/dev/null
/bin/cp "$ROOT/host/target/release/attache-host" "$RUN/home/.local/bin/attache-host"
# What `claude -p … list_models` answers, for the list.
cat > "$RUN/list.sh" <<'LIST'
#!/bin/sh
E='"supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]'
m() { printf '{"value":"%s","displayName":"%s","description":"%s","resolvedModel":"%s",%s}' "$1" "$2" "$3" "$4" "$E"; }
printf '{"type":"control_response","response":{"subtype":"success","response":{"models":[%s,%s,%s,%s,%s,%s]}}}\n' \
    "$(m opus 'Opus 5.6' 'For complex work and everyday tasks' claude-opus-5-6)" "$(m fable 'Fable 5.2' 'For your toughest challenges' claude-fable-5-2)" \
    "$(m sonnet 'Sonnet 5.6' 'Most efficient for simpler tasks' claude-sonnet-5-6)" "$(m haiku 'Haiku 5.5' 'Fastest for quick answers' claude-haiku-5-5)" \
    "$(m claude-opus-5-5 'Opus 5.5' 'For complex work' claude-opus-5-5)" "$(m claude-opus-4-6 'Opus 4.6' 'For complex work' claude-opus-4-6)"
LIST
chmod +x "$RUN/list.sh"
KEYS="$RUN/keys.log"; SLOW="$RUN/slow"; CACHED="$RUN/cached"; : > "$KEYS"; echo 0.1 > "$SLOW"
local_() { env HOME="$RUN/home" KEYS="$KEYS" SLOW="$SLOW" CACHED="$CACHED" "$TMUX_BIN" -u -L "$LOCAL" -f /dev/null "$@"; }
driver() { "$TMUX_BIN" -u -L "$DRIVER" -f /dev/null "$@"; }
tui_pid() { /bin/cat "$RUN/tui.pid" 2>/dev/null; }
quit_tui() {
    local pid; pid=$(tui_pid); [ -n "$pid" ] || return 0
    driver send-keys -t drv C-] 2>/dev/null; sleep 0.3; driver send-keys -t drv q 2>/dev/null; sleep 1.5
    kill -0 "$pid" 2>/dev/null && { kill "$pid"; sleep 1; }
    : > "$RUN/tui.pid"
}
cleanup() { quit_tui; driver kill-server 2>/dev/null; local_ kill-server 2>/dev/null; rm -rf "$RUN"; }
trap cleanup EXIT

# Stops at the first failure: each check goes on from the one before.
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; screen | tail -22; exit 1; fi; }
screen() { driver capture-pane -p -t drv; }
agent() { local_ capture-pane -p -t "$PANE"; }
sees() { local i; for i in $(seq 1 60); do screen | grep -qE -- "$1" && return 0; sleep 0.1; done; return 1; }
gone() { local i; for i in $(seq 1 60); do screen | grep -qE -- "$1" || return 0; sleep 0.1; done; return 1; }
keys() { local k; for k in "$@"; do driver send-keys -t drv "$k"; sleep 0.15; done; }
card() { keys C-] e; sees "this session only"; }
find_text() { # X and Y of the first place this text is
    read -r X Y < <(screen | python3 -I -c '
import sys, unicodedata
w = lambda s: sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in s)
for y, line in enumerate(sys.stdin.read().split("\n")):
    i = line.find(sys.argv[1])
    if i >= 0: print(w(line[:i]) + 2, y + 1); break' "$1")
}
hover() { find_text "$1"; driver send-keys -t drv -l $'\e[<35;'"$X;$Y"'M'; sleep 0.3; }
click() {
    find_text "$1"
    driver send-keys -t drv -l $'\e[<0;'"$X;$Y"$'M\e[<0;'"$X;$Y"'m'; sleep 0.3
}
printf 'tmux_socket = "%s"\n' "$LOCAL" > "$RUN/home/.config/attache/config.toml"
P="$RUN/home/.claude/projects/$(printf %s "$RUN/w" | sed 's/[^A-Za-z0-9]/-/g')"; mkdir -p "$P"
printf '%s\n' '{"type":"user","uuid":"u1","timestamp":"2026-12-27T05:23:05.000Z","message":{"role":"user","content":"Tidy the build script"}}' \
    '{"type":"assistant","uuid":"a1","effort":"high","version":"2.1.358","timestamp":"2026-12-27T05:23:10.000Z","message":{"role":"assistant","model":"claude-opus-5-6","content":[{"type":"text","text":"Done: the two loops are one now, and the build passes."}]}}' > "$P/c-one.jsonl"
local_ new-session -d -s Dev -x 120 -y 45 -c "$RUN/w" "$RUN/bin/claude $ROOT/Tools/TuiModelCheck/claude.sh c-one"
PANE=$(local_ display -p -t '=Dev:' '#{pane_id}')
# The terminal's colours, which tmux answers the TUI's question with:
# `SCHEME=light` for the other one, `SHOTS=<folder>` keeps the pictures.
driver new-session -d -s hold -x 130 -y 42 "sleep 600"
if [ "${SCHEME:-dark}" = light ]; then driver set-option -g window-style 'fg=#26262c,bg=#fbfbf9'; else driver set-option -g window-style 'fg=#dcdce0,bg=#15161c'; fi
driver new-session -d -s drv -x 130 -y 42 "/bin/sh -c 'echo \$\$ > $RUN/tui.pid; exec env HOME=$RUN/home ATTACHE_CLAUDE=$RUN/list.sh TERM=xterm-256color COLORTERM=truecolor $BIN'"
[ -n "${SHOTS:-}" ] && mkdir -p "$SHOTS"
shot() { [ -n "${SHOTS:-}" ] && driver capture-pane -p -e -t drv > "$SHOTS/$1.ansi"; return 0; }

check "the status line says the model and effort" 'sees "Opus 5.6 .{5} high"'
card; check "Ctrl-] e opens the card on the current model" 'sees "❯ Opus 5.6 +● now"'
sleep 0.4; shot open
keys Down Down Right; sleep 0.4; shot picked
if [ -n "${SHOTS:-}" ]; then hover " medium "; shot hover-effort; hover "Fable 5.2"; shot hover-model; fi
echo 1.5 > "$SLOW"; keys Enter
check "it waits for the agent" 'sees "waiting for the agent to say so"'; sleep 0.4; shot switching
check "and shows what the agent then said" 'sees "Sonnet 5.6 .{5} xhigh" && gone "this session only"'; shot landed
check "the agent was told, for this session" 'agent | grep -q "Set model to Sonnet 5.6 for this session only with xhigh effort"'
echo 0.1 > "$SLOW"

touch "$CACHED"; card; keys Up Up Enter
check "a cached conversation is asked about in the card" 'sees "full history gets re-read" && sees "Enter: Switch"'; shot asking
check "and the agent is back at its prompt" 'agent | grep -q "Kept model as Sonnet 5.6" && ! agent | grep -qE "Select model|Switch model"'
keys Escape; sleep 0.3; keys Escape
check "Esc keeps the model" 'gone "this session only" && sees "Sonnet 5.6 .{5} xhigh"'
card; keys Up Enter; sees "gets re-read"; keys Enter
check "agreed to, it switches" 'sees "Fable 5.2 .{5} xhigh"'

card; keys Down Down Down Down Enter
check "one folded under More models is reached" 'sees "Opus 4.6 .{5} xhigh" && gone "this session only"'
click "Opus 4.6"; check "a click on the status line opens the card" 'sees "this session only"'
click "Haiku 5.5"; click " low "; sleep 0.3; click "Enter: Switch"
check "the mouse picks a model and an effort" 'sees "Haiku 5.5 .{5} low" && gone "this session only"'
driver send-keys -t drv -l "/model"; sleep 0.4; keys Enter
check "a bare /model in the draft opens the card" 'sees "this session only"'; keys Escape
driver send-keys -t "drv" -l "x"; sleep 0.3
check "with the card shut, keys are the draft's" 'sees "│ x"'
check "no default was saved, and no Esc reached the idle prompt" '! grep -qE "SAVED|box Esc" "$KEYS"'
echo "all passed"
