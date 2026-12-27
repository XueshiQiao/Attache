# A stand-in Claude for TuiModelCheck: its session file, its input box, and
# its /model picker with the question about the cache, drawn as captured from
# Claude Code 2.1.358 (host/tests/fixtures/model-*.txt). Every key it gets
# goes to keys.log, so a check can say which were pressed.
mkdir -p "$HOME/.claude/sessions"
printf '{"pid":%s,"sessionId":"%s","cwd":"%s","status":"idle","statusUpdatedAt":1}' "$$" "$1" "$(pwd -P)" > "$HOME/.claude/sessions/$$.json"
stty -echo -icanon
trap 'rm -f "$HOME/.claude/sessions/$$.json"; exit 0' HUP TERM
MODELS=("Opus 5.6" "Fable 5.2" "Sonnet 5.6" "Haiku 5.5" "More models" "Opus 5.5" "Opus 4.6")
LEVELS=(low medium high xhigh max)
WORDS=("○ Low" "◐ Medium" "● High" "◉ xHigh" "◈ Max")
model=0 level=2 row=0 want=2 open=0 view=box typed="" said=""
RULE=$(printf '─%.0s' {1..70}); TOP=$(printf '▔%.0s' {1..70})
last() { [ $open = 1 ] && echo 6 || echo 4; }
draw() {
    printf '\e[H\e[2J ▐▛███▛█   Claude Code v2.1.358\n\n%b' "$said"
    case $view in
    box) printf '%s\n❯ %s\n%s\n  ? for shortcuts\n' "$RULE" "$typed" "$RULE" ;;
    picker)
        printf '%s\n  Select model\n  Your pick is the default for new sessions.\n\n' "$TOP"
        local i mark tick
        for i in $(seq 0 "$(last)"); do
            [ "$i" = $row ] && mark="❯" || mark=" "
            [ "$i" = $model ] && tick=" ✔" || tick=""
            if [ "$i" = 4 ]; then printf '  %s %s   More models\n' "$mark" "$([ $open = 1 ] && echo ▾ || echo ▸)"
            else printf '  %s %s.  %s%s   What it is for\n' "$mark" "$((i + 1))" "${MODELS[$i]}" "$tick"; fi
        done
        [ $row = 4 ] || printf '\n  %s effort ←/→ to adjust\n' "${WORDS[$want]}"
        printf '\n  ↑/↓ to navigate · s to use this session only · enter to save · esc to cancel\n' ;;
    ask) printf '%s\n  Switch model?\n  Your next response will be slower and use more tokens\n\n  This conversation is cached for the current model. Switching to %s means the full history gets\n  re-read.\n\n  ❯ 1. Yes, switch to %s\n    2. No, go back\n\n  enter to confirm · esc to cancel\n' "$TOP" "${MODELS[$row]}" "${MODELS[$row]}" ;;
    esac
}
answer() { said="${said}❯ /model\n  ⎿  $1\n\n"; view=box; }
land() { model=$row level=$want; answer "Set model to ${MODELS[$row]} for this session only with ${LEVELS[$want]} effort"; }
draw
while :; do
    IFS= read -rsn1 -d '' k || exit 0
    if [ "$k" = $'\e' ]; then
        k=Esc; IFS= read -rsn2 -t 1 -d '' more && case $more in '[A' | OA) k=Up ;; '[B' | OB) k=Down ;; '[C' | OC) k=Right ;; '[D' | OD) k=Left ;; esac
    fi
    case $k in $'\n' | $'\r') k=Enter ;; esac
    echo "$view $k" >> "$KEYS"
    case "$view $k" in
    "box Enter") [ "$typed" = /model ] && { view=picker row=$model want=$level; }; typed="" ;;
    "box "?) typed="$typed$k" ;;
    # The cursor wraps, as Claude's does.
    "picker Down") row=$(((row + 1) % ($(last) + 1))) ;;
    "picker Up") row=$(((row + $(last)) % ($(last) + 1))) ;;
    "picker Right") [ $want -lt 4 ] && want=$((want + 1)) ;;
    "picker Left") [ $want -gt 0 ] && want=$((want - 1)) ;;
    "picker Enter") if [ $row = 4 ]; then open=$((1 - open)); else echo "SAVED AS DEFAULT" >> "$KEYS"; land; fi ;;
    # A moment to switch, so the page is seen waiting.
    "picker s") sleep "$(/bin/cat "$SLOW")"; [ $row != $model ] && [ -e "$CACHED" ] && view=ask || land ;;
    "picker Esc") answer "Kept model as ${MODELS[$model]}" ;;
    "ask Enter") rm -f "$CACHED"; land ;;
    "ask Esc") view=picker ;;
    esac
    draw
done
