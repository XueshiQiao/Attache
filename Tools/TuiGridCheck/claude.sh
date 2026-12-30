# A stand-in Claude for TuiGridCheck: its session file and its screen, by
# state — idle (its input box), busy (its working line over the box) or
# asking (a permission menu). What is typed into it goes to keys-<session>.
#   claude.sh <session id> <idle|busy|asking>
SESSION=$1 STATE=$2
R=$(printf '─%.0s' {1..70})
save() { mkdir -p "$HOME/.claude/sessions"; printf '{"pid":%s,"sessionId":"%s","cwd":"%s","status":"%s","statusUpdatedAt":%s000}' "$$" "$SESSION" "$(pwd -P)" "$1" "$(date +%s)" > "$HOME/.claude/sessions/$$.json"; }
box() { printf '\e[H\e[2J%b%s\n❯ %s\n%s\n  ? for shortcuts\n' "$1" "$R" "$typed" "$R"; }
draw() {
    case $STATE in
    idle) box '⏺ Ready.\n\n' ;;
    busy) box '✻ Honking… (42s · ↓ 1.3k tokens · thinking with xhigh effort)\n\n' ;;
    asking) printf '\e[H\e[2J%s\n Bash command\n\n   make %s\n   Build it\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and always allow access to /tmp from this project\n   3. No\n\n Esc to cancel · Tab to amend\n' "$R" "$SESSION" ;;
    esac
}
word() { case $STATE in idle) echo idle ;; busy) echo busy ;; asking) echo waiting ;; esac; }
trap 'rm -f "$HOME/.claude/sessions/$$.json"; exit 0' HUP TERM
stty -echo -icanon
typed=""
save "$(word)"; draw
while :; do
    IFS= read -rsn1 -d '' k || exit 0
    printf '%s' "$k" | od -An -tx1 >> "$KEYS/keys-$SESSION"
    case "$STATE $k" in
    "asking 1") STATE=busy; save busy ;;
    "idle "[$'\n\r']) typed="" ;;
    "idle "*) typed="$typed$k" ;;
    esac
    draw
done
