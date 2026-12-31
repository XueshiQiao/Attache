#!/bin/bash
# TuiGridCheck: a tag's windows at once in the content half (docs/tui-grid.md),
# end to end against the real TUI — ▦ on a tag's chip opens it, nine tiles
# are drawn and the other three windows are names at the bottom, the one that
# needs the person first; a click on a tile gives it the keyboard and what is
# typed goes to that agent and no other; a permission is answered on its
# tile; a double click opens a window beside the cards (cards.sh has those),
# or large where there is no room for them, and Esc comes back, stopping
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
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/setup.sh"

until_ 'screen | grep -q "Dev .*12 ▦"'
check "a tag's chip offers its windows at once" 'screen | grep -q "Dev .*12 ▦"'
# Without it nothing below can be reached.
[ "$FAILED" = 0 ] || { screen | head -20; exit 1; }
click_on "▦" 0 0; sleep 0.3
# Daily is the first chip with one; Dev's is the other on its line.
until_ 'screen | grep -q "▦ Daily  1 window "'
check "Daily's has the one window it tags" 'screen | grep -q "▦ Daily  1 window "'
read -r X Y < <(cell_of "12 ▦" 0); press $((X + 3)) "$Y"
# A terminal this wide opens one window beside cards (cards.sh); the tiles
# are asked for.
until_ 'screen | grep -q "Cards *Grid *Close"'; click_on "Grid" 200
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
until_ 'screen | grep -q "Message Claude"'
check "a double click on a wide terminal opens it beside the cards" 'screen | grep -q "Enter: Send" && [ "$(screen | grep -o "win-s7" | wc -l | tr -d " ")" = 3 ] && [ "$(current)" = "$(window_of s7)" ]'
click_on "Grid" 200; until_ '[ "$(tiles)" = 9 ]'
check "and Grid goes back to the tiles" '[ "$(tiles)" = 9 ] && ! screen | grep -q "Enter: Send"'

check "a window with no agent shows its terminal" 'screen | grep -q "first line" && screen | grep -q "view only"'
local_ send-keys -t "$(pane_of s6)" Enter
until_ 'screen | grep -q "中文 second line"'
check "and follows what it prints" 'screen | grep -q "中文 second line"'

children() { /usr/bin/pgrep -P "$(tui_pid)" | sort | tr '\n' ' '; }
WAS=$(children); CPU=$(ps -o time= -p "$(tui_pid)"); sleep 4
check "left alone, it starts no process" '[ -n "$WAS" ] && [ "$(children)" = "$WAS" ]'
echo "     (cpu time $CPU -> $(ps -o time= -p "$(tui_pid)") in 4 s, $(echo $WAS | wc -w | tr -d ' ') children)"

# Too narrow for a card beside the window that is open: ▦ opens the tiles.
driver resize-window -t drv -x 190 -y 48; until_ '[ "$(tiles)" = 4 ]'; prefix w; until_ '[ "$(tiles)" = 0 ]'
read -r X Y < <(cell_of "12 ▦" 0); press $((X + 3)) "$Y"; until_ '[ "$(tiles)" = 4 ]'
check "a smaller terminal has four tiles and eight names, and no cards to choose" '[ "$(tiles)" = 4 ] && screen | tail -1 | grep -q "+8 " && ! screen | grep -q "Cards"'
show "a small terminal"
sleep 0.5; read -r X Y < <(cell_of "answer s1"); press $((X + 12)) "$Y"; sleep 0.1; press $((X + 12)) "$Y"
until_ 'screen | grep -q "← ▦ Dev"'
check "a double click shows the window large" 'screen | grep -q "← ▦ Dev" && [ "$(tiles)" = 0 ] && screen | grep -q "answer s1" && [ "$(current)" = "$(window_of s1)" ]'
show "one large"
driver send-keys -t drv Escape; until_ '[ "$(tiles)" = 4 ]'
check "Esc goes back to the grid" '[ "$(tiles)" = 4 ]'
driver send-keys -t drv Escape; sleep 0.8
check "and no Esc stopped the agent that is working" '[ ! -e "$RUN/keys/keys-s1" ]'

click_on "win-s11"; until_ 'screen | grep -q "← ▦ Dev" && screen | grep -q "make s11"'
check "a click on a name at the bottom shows that window large" 'screen | grep -q "make s11" && [ "$(current)" = "$(window_of s11)" ]'
driver send-keys -t drv Escape; until_ '[ "$(tiles)" = 4 ]'
check "and Esc comes back to the tile that had the keyboard" 'until_ "[ \"\$(current)\" = \"$(window_of s1)\" ]"'

driver resize-window -t drv -x 260 -y 62; until_ '[ "$(tiles)" = 9 ]'
kill -USR1 "$(tui_pid)"; sleep 1; until_ '[ "$(tiles)" = 9 ]'
check "a restart in place comes back to the grid" '[ "$(tiles)" = 9 ]'
prefix w; until_ '[ "$(tiles)" = 0 ]'
check "Ctrl-] w puts it away" '[ "$(tiles)" = 0 ] && ! screen | grep -q "▦ Dev"'
check "tmux's windows are where they were" '[ "$(places)" = "$BEFORE" ]'

PID=$(tui_pid)
quit_tui
check "the TUI quit" '[ -n "$PID" ] && ! kill -0 "$PID" 2>/dev/null'
[ "$FAILED" = 0 ] && echo "all passed" || echo "$FAILED failed (screens in $FAILS*.txt)"
exit "$FAILED"
