#!/bin/bash
# TuiFolderCheck: New Folder… from the TUI, end to end — the menus offer
# it, its dialog starts from where the projects are and from the person's
# own commands, Create makes the folder and a window in it running the
# command, in front and with the lit tag; a name that is taken, a place
# that does not exist and an empty name are said in the dialog, which keeps
# what was filled in, and make nothing.
#
# Everything is scratch: HOME, "this machine" is `-L attache-tuifolder-<pid>`
# (the settings' tmux_socket), and the TUI runs in a pane of
# `-L attache-tuifolder-driver-<pid>`; every tmux command has `-L` and
# `-f /dev/null`. No agent is started: the commands are a stand-in that says
# what it was given and where, and the server's shell is /bin/sh.
#
# Build the TUI and run host/build-all.sh first.
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN="${BIN:-$ROOT/tui/target/release/attache-tui}"
TMUX_BIN=$(command -v tmux)
RUN=$(mktemp -d /tmp/attache-tuifolder.XXXXXX)
RUN=$(cd "$RUN" && pwd -P)
LOCAL="attache-tuifolder-$$"
DRIVER="attache-tuifolder-driver-$$"
H="$RUN/home"
mkdir -p "$H/.config/attache" "$H/Code/one" "$H/Code/two" "$H/notes" "$RUN/bin"
printf '#!/bin/sh\necho "STARTED $1 in $(pwd -P)"\nexec sleep 100000\n' > "$RUN/bin/standin"
chmod +x "$RUN/bin/standin"
# The command runs in a login shell, whose PATH is its own.
echo "PATH=$RUN/bin:\$PATH" > "$H/.profile"
local_() { env HOME="$H" "$TMUX_BIN" -u -L "$LOCAL" -f /dev/null "$@"; }
driver() { "$TMUX_BIN" -u -L "$DRIVER" -f /dev/null "$@"; }
# The TUI under test by the pid it wrote itself — never by its command
# line: the person's own attache-tui is the same binary.
tui_pid() { cat "$RUN/tui.pid" 2>/dev/null; }
quit_tui() {
    local pid; pid=$(tui_pid); [ -n "$pid" ] || return 0
    driver send-keys -t drv Escape 2>/dev/null; sleep 0.3
    driver send-keys -t drv C-] 2>/dev/null; sleep 0.3; driver send-keys -t drv q 2>/dev/null; sleep 2
    kill -0 "$pid" 2>/dev/null && { kill "$pid"; sleep 1; }
    : > "$RUN/tui.pid"
}
# The TUI goes before the servers, so it cannot start one with the
# person's ~/.tmux.conf (AGENTS.md).
cleanup() { quit_tui; driver kill-server 2>/dev/null; local_ kill-server 2>/dev/null; rm -rf "$RUN"; }
trap cleanup EXIT
FAILED=0
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; FAILED=$((FAILED + 1)); screen | grep -v '^ *│ *$' | cut -c1-120 | sed 's/^/     | /' | head -40; fi; }

cat > "$H/.config/attache/config.toml" <<CFG
tmux_socket = "$LOCAL"
commands = ["standin first", "standin second"]

[[tag]]
id = "dev1"
name = "Dev"
color = "blue"

[[project]]
id = "aaaa0001"
name = "Notes"
path = "~/notes"
command = ""

[[project]]
id = "aaaa0002"
name = "One"
path = "~/Code/one"
command = ""

[[project]]
id = "aaaa0003"
name = "Two"
path = "~/Code/two"
command = ""
CFG
cp "$H/.config/attache/config.toml" "$RUN/config.before"

local_ new-session -d -s Main -x 120 -y 40 -c "$H/notes" /bin/sh -c 'exec sleep 100000'
local_ set-option -g default-shell /bin/sh
local_ set-option -g status off

driver new-session -d -s drv -x 150 -y 50 \
    "/bin/sh -c 'echo \$\$ > $RUN/tui.pid; exec env HOME=$H TERM=xterm-256color $BIN'"
sleep 5
screen() { driver capture-pane -p -t drv; }
keys() { driver send-keys -t drv "$@"; sleep 0.3; }
type_() { driver send-keys -t drv -l "$1"; sleep 0.4; }
prefix() { keys C-]; driver send-keys -t drv "$1"; sleep 1; }
cell_of() { screen | python3 -I -c '
import sys, unicodedata
for y, l in enumerate(sys.stdin.read().split("\n"), 1):
    i = l.find(sys.argv[1])
    if i >= 0:
        print(sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in l[:i]) + 1, y); break' "$1"; }
click() { driver send-keys -t drv -l $'\e[<'"${3:-0};$1;$2M"; sleep 0.1; driver send-keys -t drv -l $'\e[<'"${3:-0};$1;$2m"; sleep 0.8; }
click_text() { local x y; read -r x y < <(cell_of "$1"); [ -n "${x:-}" ] && click $((x + 1)) "$y"; }
windows() { local_ list-windows -a -F '#{window_id}' | wc -l | tr -d ' '; }
here() { local_ display -p -t '=Main:' "$1"; }
shows() { screen | grep -qF -- "$1"; }
ran() { local_ capture-pane -p -t '=Main:' | tr -d '\n' | grep -qF "STARTED $1 in $2"; }

# From the rail's own menu, with a tag lit.
click_text "Dev"
click 8 40 2
check "the rail's menu has New Folder…" 'shows "New Folder…"'
click_text "New Folder…"
check "it asks, starting where most projects are and with the first command" \
    'shows "Inside" && shows "~/Code" && shows "‹ standin first ›" && shows "Creates ~/Code/…"'
keys Enter
check "with no name it says so and makes nothing" 'shows "needs a name" && [ "$(windows)" = 1 ]'
type_ "idea"
check "the line under the fields says what will be made" 'shows "Creates ~/Code/idea"'
keys Enter; sleep 1.5
check "Create made the folder" '[ -d "$H/Code/idea" ]'
check "and a window in it, in front" '[ "$(windows)" = 2 ] && [ "$(here "#{pane_current_path}")" = "$H/Code/idea" ]'
check "running the command" 'ran first "$H/Code/idea"'
W=$(here '#{window_id}')
check "with the lit tag" 'env -i HOME="$H" PATH="$PATH" ATTACHE_TMUX_SOCKET="$LOCAL" "$H/.local/bin/attache-host" cards | python3 -I -c "
import json, sys
def tags(v):
    if isinstance(v, dict):
        if v.get(\"window\") == sys.argv[1] and v.get(\"tags\"): return v[\"tags\"]
        v = list(v.values())
    if isinstance(v, list):
        for x in v:
            t = tags(x)
            if t: return t
sys.exit(tags([json.loads(l) for l in sys.stdin]) != [\"dev1\"])" "$W"'

# From the window's menu: the same name again.
prefix m
check "the window's menu has New Folder…" 'shows "New Folder…"'
click_text "New Folder…"
type_ "idea"; keys Tab; keys Tab; keys Right
check "the command can be changed" 'shows "‹ standin second ›"'
# Looked at as fast as tmux answers: the dialog waits for the host's word
# where it is, rather than going and coming back with the refusal.
driver send-keys -t drv Enter
SEEN=$(for _ in $(seq 1 60); do screen > "$RUN/frame"; grep -c "─ New folder ─" "$RUN/frame"; [ -n "${FRAMES:-}" ] && cat "$RUN/frame" >> "$FRAMES" && echo "=====" >> "$FRAMES"; done | grep -v '^=' | sort -u)
sleep 0.5
check "the dialog stays up while the host answers" '[ "$SEEN" = 1 ]'
check "a name that is taken is said, with everything still filled in" \
    'shows "already there" && shows "Creates ~/Code/idea" && shows "‹ standin second ›" && [ "$(windows)" = 2 ]'
# Its own folder is the next place offered. The keyboard is still on the
# command, one field below.
keys BTab; keys Down
check "Down offers the window's own folder" 'shows "Creates ~/Code/idea/idea"'
keys Down
check "and then where the other projects are" 'shows "Creates ~/idea"'
read -r X Y < <(cell_of "▴"); click "$X" "$Y"
check "a click on ▴ goes back" 'shows "Creates ~/Code/idea/idea"'
keys Enter; sleep 1.5
check "it is made there, running the other command" '[ "$(windows)" = 3 ] && ran second "$H/Code/idea/idea"'

# A slip in the place makes nothing, and what was typed is kept.
prefix m; click_text "New Folder…"
type_ "lost"; keys Tab; keys C-u; type_ "~/Cdoe"; keys Enter; sleep 1
check "a place that is not there is said" 'shows "no such folder" && shows "Creates ~/Cdoe/lost"'
check "and not made" '[ ! -e "$H/Cdoe" ] && [ "$(windows)" = 3 ]'
keys Down; keys Up
check "looking through the places keeps what was typed" 'shows "Creates ~/Cdoe/lost"'
keys Down; keys Tab; keys Left; keys Enter; sleep 1.5
check "with a shell and nothing else" \
    '[ -d "$H/Code/lost" ] && [ "$(here "#{pane_current_path}")" = "$H/Code/lost" ] && case "$(here "#{pane_current_command}")" in sh | bash | dash) true ;; *) false ;; esac'

check "nothing was saved as a project" 'cmp -s "$RUN/config.before" "$H/.config/attache/config.toml"'
[ $FAILED = 0 ] && echo "all passed" || echo "$FAILED failed"
exit $((FAILED > 0))
