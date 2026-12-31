#!/bin/bash
# TuiGridCheck's other half: the grid on a wide terminal (docs/tui-grid.md),
# one window open in the middle and every window of the tag a card at its
# right. ▦ opens that at once; a click on a card, or on the rail, opens its
# window in the middle and moves no card; what is typed goes to that agent and
# no other; a permission is answered on its card with the middle left alone,
# or, where the card is too low for it, by opening it; the wheel on a card
# reads on in that card; a terminal is usable in the middle and followed on
# its card; narrower, the cards give way and the middle stays; a restart in
# place keeps it; and tmux's windows are the ones there were.
#
# Everything is scratch, as in run.sh, and the two can run at once.
# It has the TUI keep every frame it draws (frames.py), for what is on the
# screen for one frame only. SNAP=<dir> keeps those.
HERE=$(cd "$(dirname "$0")" && pwd)
# The owner's content half, 243 by 68, beside a rail of 34.
WIDE=278 TALL=68 FRAMES=1
. "$HERE/setup.sh"

until_ 'screen | grep -q "Dev .*12 ▦"'
read -r X Y < <(cell_of "12 ▦" 0); press $((X + 3)) "$Y"
# The middle is 129 columns of a terminal this wide; the cards start after it.
SIDE=$((WIDE - 1 - 110))
side_cards() { screen | python3 -I -c '
import re, sys, unicodedata
side = int(sys.argv[1]); w = lambda s: sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in s)
for y, l in enumerate(sys.stdin):
    for m in re.finditer(r"win-s\d+|(question|answer|point|step) s?\d+|terminal$", l):
        if w(l[:m.start()]) >= side: print(y, w(l[:m.start()]), m.group())' "${1:-$SIDE}"; }
count_cards() { side_cards "$@" | grep -c win-s; }
# What the middle says, without the cards.
middle_text() { screen | python3 -I -c '
import sys, unicodedata
side = int(sys.argv[1])
for l in sys.stdin:
    out, n = "", 0
    for c in l.rstrip("\n"):
        n += 2 if unicodedata.east_asian_width(c) in "WF" else 1
        if 35 < n < side: out += c
    print(out)' "$SIDE"; }
until_ '[ "$(count_cards)" = 12 ] && side_cards | grep -q "answer s12"'
check "▦ on a wide terminal opens one window and has all twelve as cards" '[ "$(count_cards)" = 12 ] && screen | grep -q "▦ Dev  12 windows " && middle_text | grep -q "Enter: Send"'
check "each card has its own conversation" 'ok=1; for n in 1 3 4 5 7 8 9 10 12; do side_cards | grep -q "question s$n$" || ok=0; done; [ $ok = 1 ]'
check "the window that is open is headed as its card is" '[ "$(middle_text | grep -c win-)" = 1 ] && middle_text | grep -q "$(awk -v w="$(current)" '"'"'$2 == w { print "win-" $1 }'"'"' "$RUN/windows")"'
check "its edge runs down both sides and under it, all round what is drawn in it" 'screen | python3 -I -c "
import sys, unicodedata
rows = [\"\".join(c * (2 if unicodedata.east_asian_width(c) in \"WF\" else 1) for c in l.rstrip(\"\n\")) for l in sys.stdin]
sides = [(y, l.index(\"▎\"), l.index(\"▊\")) for y, l in enumerate(rows) if \"▎\" in l and \"▊\" in l]
last, left, right = sides[-1]; round = \"▔\" not in rows[last + 1]; under = rows[last + 1 + round]
sys.exit(not (left == 36 and right == left + 128 and {s[1:] for s in sides} == {(left, right)} and [y for y, *_ in sides] == list(range(3, last + 1))
    and under.count(\"▔\") == 129 - 2 * round))"'
show "twelve cards"
[ -n "${SNAP:-}" ] && cp "$SNAP/frame.json" "$SNAP/cards.json"

WAS=$(side_cards); frames() { ls "$SNAP" | grep -c '^frame-'; }
FROM=$(frames)
click_on "win-s4" "$SIDE"; until_ 'middle_text | grep -q "answer s4"'; sleep 0.4
check "no frame of that is of neither the one nor the other" 'python3 -I "$HERE/frames.py" "$SNAP" "$FROM" "$(frames)" win-s4'

check "a click on a card opens its window in the middle" '[ "$(current)" = "$(window_of s4)" ] && middle_text | grep -q "win-s4" && middle_text | grep -q "answer s4" && ! middle_text | grep -q "answer s1$"'
check "and every card is where it was, the open one's too" '[ "$(side_cards)" = "$WAS" ]'
driver send-keys -t drv -l "hello four"; sleep 0.4
check "what is typed is in the middle, and on no card" '[ "$(screen | grep -c "hello four")" = 1 ] && middle_text | grep -q "hello four"'
driver send-keys -t drv Enter; until_ '[ -s "$RUN/keys/keys-s4" ]'; sleep 0.4
check "and goes to that agent and no other" '[ -s "$RUN/keys/keys-s4" ] && [ "$(ls "$RUN/keys" | wc -l | tr -d " ")" = 1 ]'
click_on "win-s9" 0; until_ 'middle_text | grep -q "answer s9"'; sleep 0.3
check "a click on the rail opens it there too, and moves no card" '[ "$(current)" = "$(window_of s9)" ] && middle_text | grep -q "answer s9" && [ "$(side_cards | grep win-)" = "$(echo "$WAS" | grep win-)" ]'

read -r X Y < <(cell_of "1  Yes" "$SIDE"); press $((X + 3)) "$Y"; until_ '[ -s "$RUN/keys/keys-s2" ]'
check "a permission is answered on its card" 'grep -q 31 "$RUN/keys/keys-s2"'
until_ '! screen | grep -q "make s2"'
check "and the middle stays on what was being read" '! screen | grep -q "make s2" && [ "$(current)" = "$(window_of s9)" ] && middle_text | grep -q "answer s9"'

AT=$(side_cards | grep -v "point\|s8"); MIDDLE=$(middle_text)
read -r X Y < <(cell_of "answer s8" "$SIDE")
for _ in 1 2; do driver send-keys -t drv -l $'\e[<65;'"$X;$Y"M; done; until_ '! side_cards | grep -q "answer s8"'
check "the wheel on a card reads on in it, and nowhere else" '! side_cards | grep -q "answer s8" && side_cards | grep -q "point" && [ "$(side_cards | grep -v "point\|s8")" = "$AT" ] && [ "$(middle_text)" = "$MIDDLE" ]'

click_on "win-s6" "$SIDE"; until_ 'middle_text | grep -q "first line"'
check "a terminal is open in the middle, and on its card" 'middle_text | grep -q "first line" && [ "$(screen | grep -o "first line" | wc -l | tr -d " ")" = 2 ]'
driver send-keys -t drv Enter; until_ '[ "$(screen | grep -o "中文 second line" | wc -l | tr -d " ")" = 2 ]'
check "keys reach it there, and its card follows" '[ "$(screen | grep -o "中文 second line" | wc -l | tr -d " ")" = 2 ]'
check "tmux has it at the middle's size" '[ "$(local_ display -p -t "$(window_of s6)" "#{window_width}")" = 127 ]'

children() { /usr/bin/pgrep -P "$(tui_pid)" | sort | tr '\n' ' '; }
KIDS=$(children); sleep 4
check "left alone, it starts no process" '[ -n "$KIDS" ] && [ "$(children)" = "$KIDS" ]'

FROM=$(frames); click_on "win-s5" "$SIDE"; until_ 'middle_text | grep -q "answer s5"'; sleep 0.4
# tmux draws the window asked for before it says that it is the current one.
check "leaving a terminal, its name is never over the next one's screen" 'python3 -I "$HERE/frames.py" "$SNAP" "$FROM" "$(frames)" win-s5'

# The cards give way first, and come back.
driver resize-window -t drv -x 230 -y 68; until_ '[ "$(count_cards 150)" = 12 ] && [ "$(side_cards 150 | grep win- | cut -d" " -f2 | sort -u | wc -l | tr -d " ")" = 1 ]'
check "narrower, there is one column of cards" '[ "$(count_cards 150)" = 12 ] && [ "$(side_cards 150 | grep win- | cut -d" " -f2 | sort -u | wc -l | tr -d " ")" = 1 ] && [ "$(current)" = "$(window_of s5)" ]'
driver resize-window -t drv -x 190 -y 68; until_ '[ "$(tiles)" = 1 ]'
check "narrower still, the middle alone, not the tiles" '[ "$(tiles)" = 1 ] && screen | grep -q "answer s5" && screen | grep -q "▦ Dev  12 windows .*1 need" && [ "$(current)" = "$(window_of s5)" ]'
driver resize-window -t drv -x "$WIDE" -y "$TALL"; until_ '[ "$(count_cards)" = 12 ]'
check "and wide again they are back" '[ "$(count_cards)" = 12 ] && middle_text | grep -q "answer s5"'
click_on "Grid" "$SIDE"; until_ '[ "$(tiles)" = 9 ]'
check "Grid has the nine tiles instead" '[ "$(tiles)" = 9 ]'
click_on "Cards" "$SIDE"; until_ '[ "$(count_cards)" = 12 ]'
check "and Cards comes back, on the same window" '[ "$(count_cards)" = 12 ] && middle_text | grep -q "answer s5"'
kill -USR1 "$(tui_pid)"; sleep 1; until_ '[ "$(count_cards)" = 12 ] && middle_text | grep -q "answer s5"'
check "a restart in place comes back to it" '[ "$(count_cards)" = 12 ] && middle_text | grep -q "answer s5"'
prefix w; until_ '[ "$(tiles)" = 0 ]'
check "Ctrl-] w puts it away, and the page has the whole half" '[ "$(tiles)" = 0 ] && ! screen | grep -q "▦ Dev" && [ "$(local_ display -p -t "$(window_of s5)" "#{window_width}")" = $((WIDE - 35)) ]'

# With every window of the machine there are thirteen, and the cards are low.
prefix w; until_ '[ "$(count_cards)" = 13 ]'
check "many cards are lower, and none is left out" '[ "$(count_cards)" = 13 ] && screen | grep -q "▦ All  13 windows " && side_cards | grep -q "question s13"'
click_on "win-s5" "$SIDE"; sleep 0.4; mv "$RUN/keys" "$RUN/keys.before"; mkdir "$RUN/keys"
check "a question that does not fit says to click" 'screen | grep -q "Click to answer" && ! screen | grep -q "1  Yes"'
click_on "Click to answer" "$SIDE"; until_ 'middle_text | grep -q "1  Yes"'; sleep 0.4
check "and a click opens it, answering nothing" 'middle_text | grep -q "make s11" && middle_text | grep -q "1  Yes" && [ "$(current)" = "$(window_of s11)" ] && [ -z "$(ls "$RUN/keys")" ]'
show "thirteen, low"
prefix w; until_ '[ "$(tiles)" = 0 ]'
check "tmux's windows are where they were" '[ "$(places)" = "$BEFORE" ]'

PID=$(tui_pid)
quit_tui
check "the TUI quit" '[ -n "$PID" ] && ! kill -0 "$PID" 2>/dev/null'
[ "$FAILED" = 0 ] && echo "all passed" || echo "$FAILED failed (screens in $FAILS*.txt)"
exit "$FAILED"
