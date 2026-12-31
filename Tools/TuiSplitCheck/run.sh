#!/bin/bash
# TuiSplitCheck: splitting, zooming and closing panes from the TUI
# (docs/split-panes.md), end to end against tmux — Ctrl-] % and Ctrl-] "
# make a shell beside and below the pane in front, in its folder; the
# window's menu offers Split ▸, Zoom Pane and Close Pane…; Ctrl-] z zooms
# and gives the panes back; Ctrl-] X asks first, Return alone keeps the
# pane (Cancel has the focus), and only Close ends it; asked for with the
# mouse, the question is beside the click.
#
# Everything is scratch: HOME, "this machine" is `-L attache-tuisplit-<pid>`
# (the settings' tmux_socket), and the TUI runs in a pane of
# `-L attache-tuisplit-driver-<pid>`; every tmux command has `-L` and
# `-f /dev/null`. No agent is started: the window runs `sleep`, and the
# server's default shell is /bin/sh, so a new pane reads nobody's dotfiles.
#
# Build the TUI first.
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN="${BIN:-$ROOT/tui/target/release/attache-tui}"
TMUX_BIN=$(command -v tmux)
RUN=$(mktemp -d /tmp/attache-tuisplit.XXXXXX)
RUN=$(cd "$RUN" && pwd -P)
LOCAL="attache-tuisplit-$$"
DRIVER="attache-tuisplit-driver-$$"
mkdir -p "$RUN/home/.config/attache" "$RUN/w" "$RUN/bin"
# A bash named `claude` that writes a session file as Claude does: enough
# for attache-host to call it Claude and for the TUI to draw its chat page.
cp /bin/bash "$RUN/bin/claude"
[ "$(uname)" = Darwin ] && codesign -s - -f "$RUN/bin/claude" 2> /dev/null
cat > "$RUN/agent.sh" <<'AGENT'
mkdir -p "$HOME/.claude/sessions"
printf '{"pid":%s,"sessionId":"%s","cwd":"%s","status":"idle","statusUpdatedAt":1}' "$$" "$1" "$(pwd -P)" > "$HOME/.claude/sessions/$$.json"
trap 'rm -f "$HOME/.claude/sessions/$$.json"; exit 0' HUP TERM
while :; do sleep 1; done
AGENT
# HOME is the scratch one for the server too: its panes inherit it, and
# the stand-in agents below write Claude's session files under it.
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
# The session starts in $RUN and only the first pane is in $RUN/w, so a
# split that took the session's folder instead of the pane's would show.
local_ new-session -d -s Dev -x 120 -y 40 -c "$RUN" /bin/sh -c 'cd w && exec sleep 100000'
local_ set-option -g default-shell /bin/sh
W=$(local_ display -p -t '=Dev:' '#{window_id}')
FIRST=$(local_ display -p -t "$W" '#{pane_id}')

driver new-session -d -s drv -x 150 -y 45 \
    "/bin/sh -c 'echo \$\$ > $RUN/tui.pid; exec env HOME=$RUN/home TERM=xterm-256color $BIN'"
sleep 4
screen() { driver capture-pane -p -t drv; }
prefix() { driver send-keys -t drv C-]; sleep 0.3; driver send-keys -t drv "$@"; sleep 1; }
panes() { local_ list-panes -t "$W" -F '#{pane_id}' | wc -l | tr -d ' '; }
place() { local_ display -p -t "$1" "$2"; }

prefix %
check "Ctrl-] % made a second pane" '[ "$(panes)" = 2 ]'
SECOND=$(local_ display -p -t "$W" '#{pane_id}')
check "the new pane is beside the first" '[ "$(place "$SECOND" "#{pane_left}")" -gt "$(place "$FIRST" "#{pane_left}")" ] && [ "$(place "$SECOND" "#{pane_top}")" = "$(place "$FIRST" "#{pane_top}")" ]'
check "the new pane is in the first one's folder" '[ "$(place "$SECOND" "#{pane_current_path}")" = "$RUN/w" ]'
# macOS's /bin/sh is bash, and tmux names the pane after the process.
check "the new pane is a shell" 'case "$(place "$SECOND" "#{pane_current_command}")" in sh | bash | dash) true ;; *) false ;; esac'

prefix '"'
check 'Ctrl-] " made a third pane' '[ "$(panes)" = 3 ]'
THIRD=$(local_ display -p -t "$W" '#{pane_id}')
check "the third pane is below the second" '[ "$(place "$THIRD" "#{pane_left}")" = "$(place "$SECOND" "#{pane_left}")" ] && [ "$(place "$THIRD" "#{pane_top}")" -gt "$(place "$SECOND" "#{pane_top}")" ]'

prefix m
check "the window's menu offers Split, Zoom Pane and Close Pane…" 'screen | grep -q "Split" && screen | grep -q "Zoom Pane" && screen | grep -q "Close Pane…"'
driver send-keys -t drv Escape; sleep 0.5

prefix z
check "Ctrl-] z zoomed the pane" '[ "$(place "$W" "#{window_zoomed_flag}")" = 1 ]'
check "the rail says the window is zoomed" 'screen | grep -q "⤢ zoomed"'
prefix m
check "zoomed, the menu says Restore Panes" 'screen | grep -q "Restore Panes"'
driver send-keys -t drv Escape; sleep 0.5
prefix z
check "Ctrl-] z again gave the panes back" '[ "$(place "$W" "#{window_zoomed_flag}")" = 0 ]'
check "the rail no longer says zoomed" '! screen | grep -q "⤢ zoomed"'

prefix X
check "Ctrl-] X asks first" 'screen | grep -q "Close this pane?"'
driver send-keys -t drv Enter; sleep 1
check "Return alone kept the pane (Cancel has the focus)" '[ "$(panes)" = 3 ]'
prefix X
driver send-keys -t drv Tab; sleep 0.3; driver send-keys -t drv Enter; sleep 1
check "Close ended the pane" '[ "$(panes)" = 2 ] && ! local_ list-panes -t "$W" -F "#{pane_id}" | grep -qx "$THIRD"'

# Asked for with the mouse, the question is where the mouse is: Cancel is
# under the click, so a second click on the same spot loses nothing, and
# the other button is columns away from it.
cell_of() { screen | python3 -I -c '
import sys, unicodedata
for y, l in enumerate(sys.stdin.read().split("\n"), 1):
    i = l.find(sys.argv[1])
    if i >= 0:
        print(sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in l[:i]) + 1, y); break' "$1"; }
click() { driver send-keys -t drv -l $'\e[<'"${3:-0};$1;$2M"; sleep 0.1; driver send-keys -t drv -l $'\e[<'"${3:-0};$1;$2m"; sleep 0.7; }
# Whether the click at X,Y is on Cancel; prints which side of it the button
# named $1 is on, and how many columns the click is from that button.
on_cancel() {
    local cx cy kx ky
    read -r kx ky < <(cell_of "[ $1 ]"); read -r cx cy < <(cell_of "[ Cancel ]")
    [ -n "${kx:-}" ] && [ -n "${cx:-}" ] && [ "$cy" = "$Y" ] && [ "$ky" = "$Y" ] && [ "$X" -ge "$cx" ] && [ "$X" -lt $((cx + 10)) ] || return 1
    if [ "$kx" -lt "$cx" ]; then echo "left $((X - kx - ${#1} - 3))"; else echo "right $((kx - X))"; fi
}
prefix '"'
LAST=$(local_ display -p -t "$W" '#{pane_id}')
# A program that asked for the mouse, and shows what it is sent.
local_ send-keys -t "$LAST" "clear; printf '\\033[?1000h\\033[?1006h'; exec cat -v" Enter; sleep 0.7
click 110 40; heard() { local_ capture-pane -p -t "$LAST" | grep -o '\[<0;[0-9]*;[0-9]*[Mm]' | wc -l | tr -d ' '; }
check "the program under the question hears a click of its own" '[ "$(heard)" = 2 ]'
click 110 32 2
read -r X Y < <(cell_of "Close Pane…"); X=$((X + 4))
click "$X" "$Y"
check "Close Pane… from the menu asks with Cancel under the click" 'screen | grep -q "Close this pane?" && [ "$(on_cancel Close)" = "left 8" ]'
click "$X" "$Y"
check "a second click on the spot cancels" '[ "$(panes)" = 3 ] && ! screen | grep -q "Close this pane?"'
check "and nothing of it reaches the program under it" '[ "$(heard)" = 2 ]'
click 110 32 2; click "$X" "$Y"
read -r BX BY < <(cell_of "[ Close ]"); click $((BX + 3)) "$BY"
check "a click on Close closes the pane" '[ "$(panes)" = 2 ] && ! local_ list-panes -t "$W" -F "#{pane_id}" | grep -qx "$LAST"'
# At the screen's left edge there is no room left of Cancel: Kill is right.
click 8 "$(screen | grep -n -m1 "sleep\|Dev\|sh " | cut -d: -f1)" 2
read -r X Y < <(cell_of "Kill This tmux Window…"); X=$((X + 4))
click "$X" "$Y"
check "Kill from the rail's menu asks with Cancel under the click" 'screen | grep -q "Kill window" && [ "$(on_cancel Kill)" = "right 7" ]'
click "$X" "$Y"
check "a second click there keeps the window" '! screen | grep -q "Kill window" && [ "$(panes)" = 2 ]'

prefix X
driver send-keys -t drv Tab; sleep 0.3; driver send-keys -t drv Enter; sleep 1
check "with one pane left, Ctrl-] X says so and closes nothing" '[ "$(panes)" = 1 ] && { prefix X; sleep 0.5; [ "$(panes)" = 1 ]; } && screen | grep -q "one pane"'

# A window with an agent in each of two panes, made the current one: a
# chat page over each, side by side; zoomed, one page and the banner;
# restored, both pages again. The TUI must also have sized tmux to its
# content half, or the pages fall back to one with tabs (after a restart
# they did, 2026-12-12).
local_ new-window -t '=Dev:' -c "$RUN/w" "$RUN/bin/claude $RUN/agent.sh c-one"
local_ split-window -h -c "$RUN/w" "$RUN/bin/claude $RUN/agent.sh c-two"
A=$(local_ display -p '#{window_id}')
sleep 4
pages() { screen | grep -o "Terminal" | wc -l | tr -d ' '; }
check "two agent panes show two chat pages side by side" '[ "$(pages)" = 2 ]'
# A Kitty graphics reply arriving late, as a terminal's answer to a
# query, is not typed into the composer (the owner's "Gi=31;OK", 2026-12-12).
driver send-keys -t drv -l $'\e_Gi=31;OK\e\\'; sleep 0.3; driver send-keys -t drv -l "hi"; sleep 1
check "a late image reply is not typed into the composer" 'screen | grep -q "│ hi" && ! screen | grep -q "Gi=31"'
driver send-keys -t drv BSpace BSpace; sleep 0.5
prefix z
check "zoomed, one page says it is zoomed" '[ "$(place "$A" "#{window_zoomed_flag}")" = 1 ] && [ "$(pages)" = 1 ] && screen | grep -q "Zoomed · 1 of 2 panes"'
prefix z
check "restored, both pages are back" '[ "$(place "$A" "#{window_zoomed_flag}")" = 0 ] && [ "$(pages)" = 2 ]'

# A bigger terminal attached to the same session and used last makes the
# window its size (window-size latest), bigger than the content half; the
# pages fall back to one. When the TUI's terminal gains the focus again it
# claims the window (switch-client on its own client) and tmux sizes the
# window to it: two pages again (the owner's 288x77 window, 2026-12-12).
driver new-session -d -s big -x 220 -y 60 "env HOME=$RUN/home $TMUX_BIN -u -L $LOCAL -f /dev/null attach -t Dev"
sleep 1; driver send-keys -t big x; sleep 1.5
check "a bigger terminal used last made the window bigger" '[ "$(place "$A" "#{window_width}")" -gt 150 ]'
driver send-keys -t drv -l $'\e[I'; sleep 2
check "the TUI gaining the focus took the window back: two pages" '[ "$(place "$A" "#{window_width}")" -lt 150 ] && [ "$(pages)" = 2 ]'
driver send-keys -t big x; sleep 1.5
prefix n; prefix p
check "choosing the window from the TUI also takes it back" '[ "$(place "$A" "#{window_width}")" -lt 150 ] && [ "$(pages)" = 2 ]'
driver kill-session -t big 2> /dev/null

PID=$(tui_pid)
quit_tui
check "the TUI quit" '[ -n "$PID" ] && ! kill -0 "$PID" 2>/dev/null'
[ "$FAILED" = 0 ] && echo "all passed" || echo "$FAILED failed"
exit "$FAILED"
