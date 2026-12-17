#!/bin/bash
# TuiToolsCheck: the TUI's own tools on the right (docs/tui-tools.md), end
# to end — a tool that stays on this machine is not restarted when the
# window changes, a tool out of sight is paused (SIGSTOP) and continued
# when shown again, a folder tool keeps a copy per folder and shows the
# old one again, a program that quits leaves its screen and Enter starts
# it again, Add Tool… writes the program's full path, and quitting the TUI
# leaves no tool process behind, paused ones included.
#
# Everything is scratch: HOME, "this machine" is `-L attache-tuitools-<pid>`
# (the settings' tmux_socket) and the TUI runs in a pane of
# `-L attache-tuitools-driver-<pid>`; every tmux command has `-L` and
# `-f /dev/null`. The tools are a stand-in script that prints its pid and
# its folder and then counts; q ends it.
#
# Build the TUI and run host/build-all.sh first.
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN="${BIN:-$ROOT/tui/target/release/attache-tui}"
TMUX_BIN=$(command -v tmux)
RUN=$(mktemp -d /tmp/attache-tuitools.XXXXXX)
RUN=$(cd "$RUN" && pwd -P)
LOCAL="attache-tuitools-$$"
DRIVER="attache-tuitools-driver-$$"
mkdir -p "$RUN/home/.config" "$RUN/w/alpha" "$RUN/w/beta" "$RUN/w/gamma" "$RUN/bin"
local_() { "$TMUX_BIN" -u -L "$LOCAL" -f /dev/null "$@"; }
driver() { "$TMUX_BIN" -u -L "$DRIVER" -f /dev/null "$@"; }
tui_pid() { cat "$RUN/tui.pid" 2>/dev/null; }
quit_tui() {
    local pid; pid=$(tui_pid); [ -n "$pid" ] || return 0
    driver send-keys -t drv C-] 2>/dev/null; sleep 0.3; driver send-keys -t drv q 2>/dev/null; sleep 2
    kill -0 "$pid" 2>/dev/null && { kill "$pid"; sleep 1; }
    : > "$RUN/tui.pid"
}
SEEN=""
cleanup() {
    quit_tui; driver kill-server 2>/dev/null; local_ kill-server 2>/dev/null
    for p in $SEEN; do kill -CONT "$p" 2>/dev/null; kill "$p" 2>/dev/null; done
    rm -rf "$RUN"
}
trap cleanup EXIT
FAILED=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; FAILED=$((FAILED + 1)); }

cat > "$RUN/bin/ticker" <<'PY'
#!/usr/bin/env python3
# A hang-up is answered by writing down who heard it: a copy that was
# paused must be continued before it is hung up, or it hears nothing and
# is killed after the grace instead (its own children left stopped).
import os, select, signal, sys, termios, tty
def hup(*_):
    with open(os.environ["HUPS"], "a") as f:
        f.write(f"{os.getpid()}\n")
    os._exit(0)
signal.signal(signal.SIGHUP, hup)
# PWD too: yazi believes it over getcwd, and an inherited one opened it
# in the folder the TUI was started in.
same = os.environ.get("PWD") == os.getcwd()
print(f"pid={os.getpid()} in {os.getcwd()}", flush=True)
print("pwd=" + ("same" if same else "other"), flush=True)
try:
    tty.setcbreak(0)
except termios.error:
    pass
n = 0
while True:
    n += 1
    sys.stdout.write(f"\rcount {n} "); sys.stdout.flush()
    try:
        ready, _, _ = select.select([0], [], [], 0.2)
        if ready and os.read(0, 1) == b"q":
            sys.exit(0)
    except OSError:
        pass
PY
chmod +x "$RUN/bin/ticker"
mkdir -p "$RUN/home/.config/attache"
cat > "$RUN/home/.config/attache/config.toml" <<CFG
tmux_socket = "$LOCAL"
git_tool_command = "$RUN/bin/ticker"

[[tool]]
name = "Tick"
program = "$RUN/bin/ticker"
scope = "local"

[[tool]]
name = "Where"
program = "$RUN/bin/ticker"
scope = "folder"
CFG

local_ new-session -d -s Dev -x 120 -y 40 -c "$RUN/w/alpha" /bin/sh -c 'exec sleep 100000'
local_ new-window -d -t "=Dev:" -c "$RUN/w/beta" /bin/sh -c 'exec sleep 100000'
local_ new-window -d -t "=Dev:" -c "$RUN/w/gamma" /bin/sh -c 'exec sleep 100000'
# tmux's own status line names this machine; nothing here needs it.
local_ set -g status off

driver new-session -d -s drv -x 160 -y 45 \
    "/bin/sh -c 'echo \$\$ > $RUN/tui.pid; exec env HOME=$RUN/home HUPS=$RUN/hups PATH=$RUN/bin:\$PATH TERM=xterm-256color $BIN'"
sleep 4
screen() { driver capture-pane -p -t drv; }
row_of() { screen | grep -n -m1 -- "$1" | cut -d: -f1; }
col_of() { screen | grep -m1 -- "$1" | python3 -c "import sys,unicodedata;l=sys.stdin.read();i=l.index(sys.argv[1]);print(sum(2 if unicodedata.east_asian_width(c) in 'WF' else 1 for c in l[:i])+1)" "$1"; }
click() { driver send-keys -t drv -l $'\e[<0;'"$1;$2"'M'; sleep 0.1; driver send-keys -t drv -l $'\e[<0;'"$1;$2"'m'; sleep 1; }
click_text() { local r c; r=$(row_of "$1"); c=$(col_of "$1"); [ -n "$r" ] && click $((c + 1)) "$r"; }
prefix() { driver send-keys -t drv C-]; sleep 0.3; driver send-keys -t drv "$1"; sleep 1.2; }
# The pid the tool on screen printed, and the folder it is in.
shown_pid() { screen | grep -o 'pid=[0-9]*' | head -1 | cut -d= -f2; }
shown_dir() { screen | grep -o 'pid=[0-9]* in [^ │]*' | head -1 | sed 's/.* in //'; }
shown_pwd() { screen | grep -o 'pwd=[^ │]*' | head -1 | sed 's/pwd=//'; }
state() { ps -o stat= -p "$1" 2>/dev/null | tr -d ' '; }
paused() { [[ "$(state "$1")" == T* ]]; }
remember() { SEEN="$SEEN $1"; }

# The tools menu lists every tool, grouped, with Add Tool….
prefix T
screen | grep -q 'Add Tool' && screen | grep -q 'Open Tick' && screen | grep -q 'On this machine' \
    && ok "Ctrl-] T lists the tools and Add Tool…" || bad "Ctrl-] T lists the tools and Add Tool…"
click_text "Open Tick"; sleep 1
tick=$(shown_pid); remember "$tick"
[ -n "$tick" ] && ! paused "$tick" && ok "Tick runs (pid shown, not paused)" || bad "Tick runs (pid shown, not paused): '$tick' $(state "$tick")"
screen | head -1 | grep -q '⋯' && ok "the rail's title row ends in ⋯ when the tools do not fit" || bad "the rail's title row ends in ⋯: $(screen | head -1)"

# Another window: a tool on this machine is the same process.
prefix n
[ "$(shown_pid)" = "$tick" ] && ok "switching windows did not restart Tick" || bad "switching windows did not restart Tick: $(shown_pid) vs $tick"

# Where follows the folder: a copy in beta; Tick is paused meanwhile.
click_text " Where "; sleep 1
beta=$(shown_pid); remember "$beta"
# Past starting (STARTING in sidebar.rs): only then is a copy paused.
sleep 3
[[ "$(shown_dir)" == */w/beta ]] && ok "Where runs in the window's folder" || bad "Where runs in the window's folder: $(shown_dir)"
[ "$(shown_pwd)" = same ] && ok "Where's PWD names that folder too" || bad "Where's PWD names that folder too: $(shown_pwd)"
paused "$tick" && ok "Tick is paused while out of sight" || bad "Tick is paused while out of sight: $(state "$tick")"

prefix p
alpha=$(shown_pid); remember "$alpha"
sleep 3
[[ "$(shown_dir)" == */w/alpha ]] && [ "$alpha" != "$beta" ] && ok "another folder, another copy of Where" || bad "another folder, another copy of Where: $(shown_dir) $alpha/$beta"
paused "$beta" && ok "beta's copy is paused, not ended" || bad "beta's copy is paused, not ended: $(state "$beta")"

prefix n
[ "$(shown_pid)" = "$beta" ] && ! paused "$beta" && ok "back in beta, its copy is continued" || bad "back in beta, its copy is continued: $(shown_pid) $(state "$beta")"
paused "$alpha" && ok "alpha's copy is paused now" || bad "alpha's copy is paused now: $(state "$alpha")"

# A window passed through: its copy, still starting, is ended, not paused.
# Paused there, yazi gave up waiting for the terminal's answers and read
# them as typed keys when it was shown again.
hups_before=$(cat "$RUN/hups" 2>/dev/null | wc -l | tr -d " ")
local_ select-window -t "=Dev:2"; sleep 0.3; local_ select-window -t "=Dev:1"; sleep 3
[ "$(shown_pid)" = "$beta" ] && ok "passing through gamma comes back to beta's copy" || bad "passing through gamma: $(shown_pid) vs $beta"
gamma=$(tail -n +$((hups_before + 1)) "$RUN/hups" 2>/dev/null | head -1)
stopped=$(ps -axo pid=,stat=,command= | awk -v r="$RUN/bin/ticker" '$2 ~ /^T/ && index($0, r)' | awk '{print $1}' | grep -vx -e "$alpha" -e "$tick" | tr '\n' ' ')
[ -n "$gamma" ] && [ -z "$stopped" ] && ok "gamma's copy, still starting, was ended, not paused" \
    || bad "gamma's copy was ended, not paused: hung up '$gamma', stopped '$stopped'"
paused "$alpha" && ok "and alpha's paused copy was kept" || bad "alpha's paused copy was kept: $(state "$alpha")"

click_text " Tick "; sleep 1
[ "$(shown_pid)" = "$tick" ] && ! paused "$tick" && ok "Tick shown again is the same process, running" || bad "Tick shown again: $(shown_pid) $(state "$tick")"

# Closing the side pauses what was on it; opening it again continues it.
prefix T; click_text "Close Tick"; sleep 0.5
paused "$tick" && ok "closing the side pauses Tick" || bad "closing the side pauses Tick: $(state "$tick")"
prefix T; click_text "Open Tick"; sleep 1
[ "$(shown_pid)" = "$tick" ] && ! paused "$tick" && ok "opening the side again continues Tick" || bad "opening the side again continues Tick: $(shown_pid) $(state "$tick")"

# q ends it: the last screen stays, Enter starts a new one.
driver send-keys -t drv q; sleep 1.5
screen | grep -q 'Tick has quit' && ok "a program that quits leaves its screen and says so" || bad "a program that quits says so"
driver send-keys -t drv Enter; sleep 1.5
again=$(shown_pid); remember "$again"
[ -n "$again" ] && [ "$again" != "$tick" ] && ok "Enter runs it again" || bad "Enter runs it again: '$again'"

# Add Tool…: a name typed, the full path written.
prefix T; click_text "Add Tool"; sleep 0.5
driver send-keys -t drv -l "Tock"; driver send-keys -t drv Tab; driver send-keys -t drv -l "ticker -x"
driver send-keys -t drv Tab; driver send-keys -t drv Right; driver send-keys -t drv Enter; sleep 3
grep -q "program = \"$RUN/bin/ticker\"" "$RUN/home/.config/attache/config.toml" && grep -q 'args = \["-x"\]' "$RUN/home/.config/attache/config.toml" \
    && grep -q 'scope = "host"' "$RUN/home/.config/attache/config.toml" \
    && ok "Add Tool… wrote the full path, the arguments and the scope" || bad "Add Tool… wrote the block: $(tail -6 "$RUN/home/.config/attache/config.toml")"
grep -q '^tmux_socket' "$RUN/home/.config/attache/config.toml" && grep -q 'name = "Where"' "$RUN/home/.config/attache/config.toml" \
    && ok "the rest of the file is as it was" || bad "the rest of the file is as it was"
tock=$(shown_pid); remember "$tock"
[ -n "$tock" ] && [ "$tock" != "$again" ] && ok "the added tool is put up" || bad "the added tool is put up: '$tock'"

# Quitting leaves nothing behind, paused copies included.
alive_before=0; alive=""; was_paused=0
for p in $SEEN; do kill -0 "$p" 2>/dev/null && { alive_before=$((alive_before + 1)); alive="$alive $p"; paused "$p" && was_paused=$((was_paused + 1)); }; done
quit_tui
sleep 1
left=""; for p in $SEEN; do kill -0 "$p" 2>/dev/null && left="$left $p($(state "$p"))"; done
[ -z "$left" ] && ok "quitting ended all $alive_before tool processes" || bad "tool processes left after quitting:$left"
[ -n "${DEBUG:-}" ] && { echo "alive:$alive tick=$tick beta=$beta alpha=$alpha again=$again tock=$tock"; echo "hups: $(tr '\n' ' ' < "$RUN/hups")"; }
unheard=""; for p in $alive; do grep -qx "$p" "$RUN/hups" 2>/dev/null || unheard="$unheard $p"; done
[ -z "$unheard" ] && [ "$was_paused" -gt 0 ] && ok "each of them, the $was_paused paused ones too, was hung up and heard it" \
    || bad "hung up and heard it ($was_paused were paused); did not:$unheard"

echo
[ "$FAILED" -eq 0 ] && echo "all pass" || echo "$FAILED failed"
exit "$FAILED"
