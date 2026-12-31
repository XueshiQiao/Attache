#!/bin/bash
# TuiGridCheck: a tag's windows at once in the content half (docs/tui-grid.md),
# end to end against the real TUI — ▦ on a tag's chip opens it, nine tiles
# are drawn and the other three windows are names at the bottom, the one that
# needs the person first; a click on a tile gives it the keyboard and what is
# typed goes to that agent and no other; a permission is answered on its
# tile; a double click shows a window large and Esc comes back, stopping
# nothing; a terminal's tile follows its output; a smaller terminal has four
# tiles; a restart in place keeps the grid; and tmux's windows are the same
# windows, in the same places and of the same size, afterwards.
#
# Everything is scratch, as in the other checks: HOME, "this machine" is
# `-L attache-tuigrid-<pid>`, the TUI runs in a pane of
# `-L attache-tuigrid-driver-<pid>`; every tmux command has `-L` and
# `-f /dev/null`. The agents are bash copies named `claude` (claude.sh).
#
# Build the TUI and run host/build-all.sh first. SHOW=1 prints the screens;
# SNAP=<dir> keeps the nine tiles as a frame with its colours (snapshot.rs).
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
BIN="${BIN:-$ROOT/tui/target/release/attache-tui}"
TMUX_BIN=$(command -v tmux)
RUN=$(cd "$(mktemp -d /tmp/attache-tuigrid.XXXXXX)" && pwd -P)
LOCAL="attache-tuigrid-$$"
DRIVER="attache-tuigrid-driver-$$"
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
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; FAILED=$((FAILED + 1)); screen > "/tmp/tuigrid-fail-$FAILED.txt"; fi; }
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

driver new-session -d -s drv -x 260 -y 62 \
    "/bin/sh -c 'echo \$\$ > $RUN/tui.pid; exec env HOME=$RUN/home TERM=xterm-256color ${SNAP:+ATTACHE_TUI_SNAPSHOT=$SNAP COLORTERM=truecolor} $BIN'"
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

until_ 'screen | grep -q "Dev .*12 ▦"'
check "a tag's chip offers its windows at once" 'screen | grep -q "Dev .*12 ▦"'
# Without it nothing below can be reached.
[ "$FAILED" = 0 ] || { screen | head -20; exit 1; }
click_on "▦" 0 0; sleep 0.3
# Daily is the first chip with one; Dev's is the other on its line.
until_ '[ "$(tiles)" = 1 ]'
check "Daily's has the one window it tags" '[ "$(tiles)" = 1 ] && screen | grep -q "▦ Daily  1 window "'
read -r X Y < <(cell_of "12 ▦" 0); press $((X + 3)) "$Y"
until_ '[ "$(tiles)" = 9 ] && screen | grep -q "answer s9"'
check "Dev's shows nine of its twelve windows" '[ "$(tiles)" = 9 ] && screen | grep -q "▦ Dev  12 windows, 9 shown"'
check "each tile has its own conversation" 'ok=1; for n in 1 2 3 4 5 7 8 9; do screen | grep -q "answer s$n\b" || ok=0; done; [ $ok = 1 ]'
check "the rest are names at the bottom, the one that asks first" 'screen | tail -1 | grep -qE "\+3 +. win-s11 needs you +. win-s10 [a-z]+ +. win-s12 [a-z]+"'
check "a working agent says so on one line of its tile" '[ "$(screen | grep -o "Honking… 42s" | wc -l | tr -d " ")" = 2 ]'
# A name in the colour of what is round it is one nobody can read, which is
# how the first build of the grid had it (2026-12-30).
check "a tile's name stands out from its ground" 'driver capture-pane -e -p -t drv | python3 -I -c "
import re, sys
line = [l for l in sys.stdin if \"win-s3\" in l][0]
sgr = re.findall(r\"\x1b\[([0-9;]*)m\", line[:line.rindex(\"win-s3\")])
last = lambda kind: ([m for m in re.findall(kind + r\"8;[25];[0-9;]*?(?=;[34]8;|$)\", \";\".join(sgr))] or [\"\"])[-1][3:]
sys.exit(last(\"3\") == last(\"4\"))"'
# In a terminal that shows pictures (tmux next-3.9 does), each heading has the
# rail's own, laid on the heading's colour.
if [ -n "${SNAP:-}" ]; then
    check "each heading has its picture" 'python3 -I -c "
import json, sys
d = json.load(open(sys.argv[1])); heads = [p for p in d[\"pictures\"] if p[\"x\"] > 34 and p[\"cols\"] == 4 and p[\"rows\"] == 2]
sys.exit(len(heads) != 9)" "$SNAP/frame.json"'
    # Four each, the two at the foot of the one with the keyboard reaching
    # into the row its edge is in; a picture shows only in a cell with no text
    # and no ground.
    check "and each card its four corners, in cells left for them" 'python3 -I -c "
import json, sys
d = json.load(open(sys.argv[1])); corners = [p for p in d[\"pictures\"] if p[\"x\"] > 34 and p[\"cols\"] == 1]
cells = [d[\"cells\"][y][p[\"x\"]] for p in corners for y in range(p[\"y\"], p[\"y\"] + p[\"rows\"])]
sys.exit(not (len(corners) == 36 and sorted(p[\"rows\"] for p in corners) == [1] * 34 + [2] * 2 and all(not c[0].strip() and c[2] is None for c in cells)))" "$SNAP/frame.json"'
fi
show "nine tiles"
[ -n "${SNAP:-}" ] && cp "$SNAP/frame.json" "$SNAP/nine.json"

check "a long answer is read from its beginning, and says there is more" 'words | grep -q "answer s8" && words | grep -q "point 1$" && screen | grep -qE "↓ [0-9]+ more lines"'
check "and one at work from its end" 'words | grep -q "answer s7" && words | grep -q "step 40$" && ! words | grep -q "step 1$"'
WORDS=$(words)
read -r X Y < <(cell_of "point 2")
for _ in 1 2; do driver send-keys -t drv -l $'\e[<65;'"$X;$Y"M; done; sleep 0.5
check "the wheel reads on in it" '! words | grep -q "answer s8" && words | grep -q "question s8" && [ "$(words | grep -v point)" = "$(echo "$WORDS" | grep -v "point\|answer s8")" ]'
for _ in 1 2; do driver send-keys -t drv -l $'\e[<64;'"$X;$Y"M; done; until_ '[ "$(words)" = "$WORDS" ]'
check "and back" '[ "$(words)" = "$WORDS" ]'
click_on "win-s4"; until_ '[ "$(current)" = "$(window_of s4)" ]'
check "a click on a tile makes its window tmux's current one" '[ "$(current)" = "$(window_of s4)" ]'
sleep 0.6
check "and moves nothing on it, nor on the one that had it" '[ "$(echo "$WORDS" | wc -l)" -ge 20 ] && [ "$(words)" = "$WORDS" ]'
# Its sides are block characters in the card's first and last columns, and its
# bottom runs from the one to the other — less a cell at each end where the
# terminal shows pictures, which is where the round corners are.
check "its edge is as wide as its heading, all the way down" 'screen | python3 -I -c "
import sys, unicodedata
rows = [\"\".join(c * (2 if unicodedata.east_asian_width(c) in \"WF\" else 1) for c in l.rstrip(\"\n\")) for l in sys.stdin]
name = [y for y, l in enumerate(rows) if \"win-s4\" in l[35:]][0]
sides = [(y, l.index(\"▎\"), l.index(\"▊\")) for y, l in enumerate(rows) if \"▎\" in l and \"▊\" in l]
last, left, right = sides[-1]
round = \"▔\" not in rows[last + 1]
under = rows[last + 1 + round]
sys.exit(not (rows[name].index(\"win-s4\", 35) == left + 6 and [y for y, *_ in sides] == list(range(name + 2, last + 1)) and {s[1:] for s in sides} == {(left, right)}
    and under[left + round:right + 1 - round] == \"▔\" * (right + 1 - left - 2 * round) and under.count(\"▔\") == right + 1 - left - 2 * round))"'
driver send-keys -t drv -l "hello four"; sleep 0.5
check "what is typed is in that tile's draft alone" '[ "$(screen | grep -o "› hello four" | wc -l | tr -d " ")" = 1 ]'
driver send-keys -t drv Enter; until_ '[ -s "$RUN/keys/keys-s4" ]'; sleep 0.5
check "and goes to that agent and no other" '[ -s "$RUN/keys/keys-s4" ] && [ "$(ls "$RUN/keys" | wc -l | tr -d " ")" = 1 ]'

# A tile full to its last row, and a draft longer than its row.
FULL=$(words | grep "point\|s8")
click_on "win-s8"; until_ '[ "$(current)" = "$(window_of s8)" ]'; sleep 0.5
check "a full tile given the keyboard moves nothing either" '[ "$(words | grep "point\|s8")" = "$FULL" ]'
driver send-keys -t drv -l "$(printf 'long draft %.0s' $(seq 1 15))"; sleep 0.5
check "a long draft lies over the text and pushes none of it" '[ "$(screen | grep -c "long draft")" -ge 2 ] && [ -z "$(comm -13 <(echo "$FULL" | sort) <(words | grep "point\|s8" | sort))" ]'
show "a long draft"
driver send-keys -t drv -l $'\e[97;9u'; sleep 0.2; driver send-keys -t drv BSpace; until_ '[ "$(words | grep "point\|s8")" = "$FULL" ]'
check "and gives it back" '! screen | grep -q "long draft" && [ "$(words | grep "point\|s8")" = "$FULL" ]'

click_on "1  Yes" 35 3; until_ '[ -s "$RUN/keys/keys-s2" ]'
check "a permission is answered on its tile" 'grep -q 31 "$RUN/keys/keys-s2"'
until_ '! screen | grep -q "make s2"'
check "and the tile goes on to working" '! screen | grep -q "make s2"'

sleep 0.5; read -r X Y < <(cell_of "answer s7"); press $((X + 12)) "$Y"; sleep 0.1; press $((X + 12)) "$Y"
until_ 'screen | grep -q "← ▦ Dev"'
check "a double click shows the window large" 'screen | grep -q "← ▦ Dev" && [ "$(tiles)" = 0 ] && screen | grep -q "answer s7" && [ "$(current)" = "$(window_of s7)" ]'
show "one large"
driver send-keys -t drv Escape; until_ '[ "$(tiles)" = 9 ]'
check "Esc goes back to the grid" '[ "$(tiles)" = 9 ]'
driver send-keys -t drv Escape; sleep 0.8
check "and no Esc stopped the agent that is working" '[ ! -e "$RUN/keys/keys-s7" ]'

click_on "win-s11"; until_ 'screen | grep -q "← ▦ Dev" && screen | grep -q "make s11"'
check "a click on a name at the bottom shows that window large" 'screen | grep -q "make s11" && [ "$(current)" = "$(window_of s11)" ]'
driver send-keys -t drv Escape; until_ '[ "$(tiles)" = 9 ]'
check "and Esc comes back to the tile that had the keyboard" 'until_ "[ \"\$(current)\" = \"$(window_of s7)\" ]"'

check "a window with no agent shows its terminal" 'screen | grep -q "first line" && screen | grep -q "view only"'
local_ send-keys -t "$(pane_of s6)" Enter
until_ 'screen | grep -q "中文 second line"'
check "and follows what it prints" 'screen | grep -q "中文 second line"'

children() { /usr/bin/pgrep -P "$(tui_pid)" | sort | tr '\n' ' '; }
WAS=$(children); CPU=$(ps -o time= -p "$(tui_pid)"); sleep 4
check "left alone, it starts no process" '[ -n "$WAS" ] && [ "$(children)" = "$WAS" ]'
echo "     (cpu time $CPU -> $(ps -o time= -p "$(tui_pid)") in 4 s, $(echo $WAS | wc -w | tr -d ' ') children)"

driver resize-window -t drv -x 200 -y 48; until_ '[ "$(tiles)" = 4 ]'
check "a smaller terminal has four tiles and eight names" '[ "$(tiles)" = 4 ] && screen | tail -1 | grep -q "+8 "'
show "a small terminal"
driver resize-window -t drv -x 260 -y 62; until_ '[ "$(tiles)" = 9 ]'
kill -USR1 "$(tui_pid)"; sleep 1; until_ '[ "$(tiles)" = 9 ]'
check "a restart in place comes back to the grid" '[ "$(tiles)" = 9 ]'
prefix w; until_ '[ "$(tiles)" = 0 ]'
check "Ctrl-] w puts it away" '[ "$(tiles)" = 0 ] && ! screen | grep -q "▦ Dev"'
check "tmux's windows are where they were" '[ "$(places)" = "$BEFORE" ]'

PID=$(tui_pid)
quit_tui
check "the TUI quit" '[ -n "$PID" ] && ! kill -0 "$PID" 2>/dev/null'
[ "$FAILED" = 0 ] && echo "all passed" || echo "$FAILED failed (screens in /tmp/tuigrid-fail-*.txt)"
exit "$FAILED"
