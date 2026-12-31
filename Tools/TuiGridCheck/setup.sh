# What both checks of the grid start from, sourced by them: a scratch HOME, a
# scratch tmux server with thirteen windows, and the real TUI in a pane of
# another (run.sh has the whole of it). WIDE and TALL are the terminal's size.
set -u
ROOT=$(cd "$HERE/../.." && pwd)
BIN="${BIN:-$ROOT/tui/target/release/attache-tui}"
TMUX_BIN=$(command -v tmux)
RUN=$(cd "$(mktemp -d /tmp/attache-tuigrid.XXXXXX)" && pwd -P)
LOCAL="attache-tuigrid-$$"
DRIVER="attache-tuigrid-driver-$$"
# Every frame the TUI draws, for the check that asks for them.
[ -n "${FRAMES:-}" ] && { SNAP=${SNAP:-$RUN/frames}; mkdir -p "$SNAP"; }
mkdir -p "$RUN/home/.config/attache" "$RUN/w" "$RUN/bin" "$RUN/keys"
cp /bin/bash "$RUN/bin/claude"
[ "$(uname)" = Darwin ] && codesign -s - -f "$RUN/bin/claude" 2> /dev/null
CLI="$ROOT/host/dist/darwin-$(uname -m | sed s/aarch64/arm64/)/attache-host"
local_() { env HOME="$RUN/home" KEYS="$RUN/keys" "$TMUX_BIN" -u -L "$LOCAL" -f /dev/null "$@"; }
cli_() { env -i HOME="$RUN/home" PATH="$(dirname "$TMUX_BIN"):/usr/bin:/bin" ATTACHE_TMUX_SOCKET="$LOCAL" "$CLI" "$@"; }
driver() { "$TMUX_BIN" -u -L "$DRIVER" -f /dev/null "$@"; }
# The TUI under test by the pid it wrote itself — never by its command
# line: the person's own attache-tui is the same binary.
tui_pid() { cat "$RUN/tui.pid" 2>/dev/null; }
gone() { local i; for i in $(seq 1 25); do kill -0 "$1" 2>/dev/null || return 0; sleep 0.2; done; return 1; }
quit_tui() {
    local pid; pid=$(tui_pid); [ -n "$pid" ] || return 0
    driver send-keys -t drv C-] 2>/dev/null; sleep 0.3; driver send-keys -t drv q 2>/dev/null
    gone "$pid" || { kill "$pid"; gone "$pid"; }
    : > "$RUN/tui.pid"
}
# The TUI goes before the servers, so it cannot start one with the
# person's ~/.tmux.conf (AGENTS.md).
cleanup() { quit_tui; driver kill-server 2>/dev/null; local_ kill-server 2>/dev/null; rm -rf "$RUN"; }
trap cleanup EXIT
FAILED=0
FAILS="/tmp/tuigrid-$(basename "$0" .sh)-fail-"
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; FAILED=$((FAILED + 1)); screen > "$FAILS$FAILED.txt"; fi; }
screen() { driver capture-pane -p -t drv; }
# Up to ten seconds for a condition, and no longer than it takes.
until_() { local i; for i in $(seq 1 50); do eval "$1" && return 0; sleep 0.2; done; return 1; }
show() { [ -n "${SHOW:-}" ] && { echo "--- $1"; screen; }; return 0; }

cat > "$RUN/home/.config/attache/config.toml" <<CFG
tmux_socket = "$LOCAL"
resume_after_tmux_restart = false

[[tag]]
id = "aa11"
name = "Daily"
color = "teal"

[[tag]]
id = "bb22"
name = "Dev"
color = "purple"

[[icon]]
folder = "$RUN/w/pictured"
image = "$ROOT/tui/assets/attache-bag.png"
CFG
mkdir -p "$RUN/w/pictured"
P="$RUN/home/.claude/projects/$(printf %s "$RUN/w" | sed 's/[^A-Za-z0-9]/-/g')"; mkdir -p "$P"
# A conversation: one message and an answer that names its session, with
# what is given said before and after that.
write_conversation() {
    printf '%s\n' "{\"type\":\"user\",\"uuid\":\"u-$1\",\"sessionId\":\"$1\",\"timestamp\":\"2026-12-30T05:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"question $1\"}}" \
        "{\"type\":\"assistant\",\"uuid\":\"a-$1\",\"parentUuid\":\"u-$1\",\"timestamp\":\"2026-12-30T05:00:20.000Z\",\"message\":{\"id\":\"m-$1\",\"role\":\"assistant\",\"model\":\"claude-opus-5-6\",\"content\":[{\"type\":\"text\",\"text\":\"${2:-}answer $1${3:-}\"}]}}" > "$P/$1.jsonl"
}
repeat_lines() { local i; for i in $(seq 1 40); do printf '%s' "\\n\\n$1 ${i}，说完了。\\n\\n"; done; }
# The third is in a folder with a picture chosen for it.
# Twelve windows tagged Dev — s6 is a plain terminal, s2 and s11 ask, s1 and
# s7 work — and one tagged Daily.
make_window() { # name command
    local w="$RUN/w"; [ "$1" = s3 ] && w="$RUN/w/pictured"
    if local_ has-session -t '=Main' 2>/dev/null; then
        local_ new-window -d -P -F '#{window_id} #{pane_id}' -t '=Main:' -c "$w" "$2"
    else
        local_ new-session -d -s Main -x 200 -y 50 -c "$w" "$2"
        local_ display -p -t '=Main:' '#{window_id} #{pane_id}'
    fi
}
: > "$RUN/windows"
for n in 1 2 3 4 5 6 7 8 9 10 11 12 13; do
    case $n in 2 | 11) state=asking ;; 1 | 7) state=busy ;; *) state=idle ;; esac
    if [ $n = 6 ]; then cmd="/bin/sh -c 'echo first line; read x; echo 中文 second line; exec sleep 100000'"
    else
        # One that finished with a long answer, one at work after a long way.
        case $n in 7) write_conversation s7 "$(repeat_lines step)" ;; 8) write_conversation s8 "" "$(repeat_lines point)" ;; *) write_conversation "s$n" ;; esac
        [ $n = 3 ] && { mkdir -p "$P-pictured"; mv "$P/s3.jsonl" "$P-pictured/"; }
        cmd="$RUN/bin/claude $HERE/claude.sh s$n $state"
    fi
    read -r w p < <(make_window "s$n" "$cmd")
    echo "s$n $w $p" >> "$RUN/windows"
done
window_of() { awk -v n="$1" '$1 == n { print $2 }' "$RUN/windows"; }
pane_of() { awk -v n="$1" '$1 == n { print $3 }' "$RUN/windows"; }
while read -r n w p; do
    cli_ rename "$p" --name "$(printf 'win-%s' "$n" | base64)" > /dev/null
    [ "$n" = s13 ] && cli_ tag window "$w" aa11 > /dev/null || cli_ tag window "$w" bb22 > /dev/null
done < "$RUN/windows"
places() { local_ list-windows -a -F '#{window_id} #{window_index} #{window_panes} #{pane_id}'; }
BEFORE=$(places)

driver new-session -d -s drv -x "${WIDE:-260}" -y "${TALL:-62}" \
    "/bin/sh -c 'echo \$\$ > $RUN/tui.pid; exec env HOME=$RUN/home TERM=xterm-256color ${SNAP:+ATTACHE_TUI_SNAPSHOT=$SNAP COLORTERM=truecolor} ${FRAMES:+ATTACHE_TUI_SNAPSHOT_ALL=1} $BIN'"
# Column and row (1-based, in cells) of the first occurrence of `text`, on
# the grid's side of the rail unless told otherwise.
cell_of() {
    screen | python3 -I -c '
import sys, unicodedata
text, start = sys.argv[1], int(sys.argv[2])
w = lambda s: sum(2 if unicodedata.east_asian_width(c) in "WF" else 0 if unicodedata.combining(c) else 1 for c in s)
for row, line in enumerate(sys.stdin.read().split("\n")):
    i = line.find(text)
    while i >= 0 and w(line[:i]) < start:
        i = line.find(text, i + 1)
    if i >= 0:
        print(w(line[:i]) + 1, row + 1)
        break
' "$1" "${2:-35}"
}
press() { driver send-keys -t drv -l $'\e[<0;'"$1;$2M"$'\e[<0;'"$1;$2m"; }
click_on() { local x y; read -r x y < <(cell_of "$1" "${2:-35}"); [ -n "${x:-}" ] && press $((x + ${3:-1})) "$y"; }
current() { local_ display -p -t '=Main:' '#{window_id}'; }
prefix() { driver send-keys -t drv C-]; sleep 0.2; driver send-keys -t drv "$1"; }
# Names right of the rail and above the last row, which is the names of the
# windows with no tile.
tiles() { screen | sed '$d' | python3 -I -c 'import re,sys; print(sum(len(re.findall(r"win-s\d+", l[35:])) for l in sys.stdin))'; }
# Where every question and answer on the grid is, to see whether one moved.
# In cells, since Chinese in one tile is two wide and moves nothing beside it.
words() { screen | python3 -I -c 'import re,sys,unicodedata
w = lambda s: sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in s)
for y, l in enumerate(sys.stdin):
    for m in re.finditer(r"(question|answer|point|step) s?\d+", l): print(y, w(l[:m.start()]), m.group())'; }

