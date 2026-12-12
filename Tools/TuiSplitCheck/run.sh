#!/bin/bash
# TuiSplitCheck: splitting, zooming and closing panes from the TUI
# (docs/split-panes.md), end to end against tmux — Ctrl-] % and Ctrl-] "
# make a shell beside and below the pane in front, in its folder; the
# window's menu offers Split ▸, Zoom Pane and Close Pane…; Ctrl-] z zooms
# and gives the panes back; Ctrl-] X asks first, Return alone keeps the
# pane (Cancel has the focus), and only Close ends it.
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
mkdir -p "$RUN/home/.config/attache" "$RUN/w"
local_() { "$TMUX_BIN" -u -L "$LOCAL" -f /dev/null "$@"; }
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

prefix X
driver send-keys -t drv Tab; sleep 0.3; driver send-keys -t drv Enter; sleep 1
check "with one pane left, Ctrl-] X says so and closes nothing" '[ "$(panes)" = 1 ] && { prefix X; sleep 0.5; [ "$(panes)" = 1 ]; } && screen | grep -q "one pane"'

PID=$(tui_pid)
quit_tui
check "the TUI quit" '[ -n "$PID" ] && ! kill -0 "$PID" 2>/dev/null'
[ "$FAILED" = 0 ] && echo "all passed" || echo "$FAILED failed"
exit "$FAILED"
