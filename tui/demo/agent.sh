# The demo's fake Claude: draws the screen its state names, and answers
# what reaches it the way Claude would, by writing to its transcript.
D="$1"
T="$D/home/.claude/projects/$(printf '%s' "$D/project" | sed 's/[^A-Za-z0-9]/-/g')/demo.jsonl"
echo $$ > "$D/agent.pid"
stty -echo
cursor=1

show() {
    printf '\033[H\033[2J'
    state="$(cat "$D/state")"
    if [ "$state" = ask ]; then
        sed -e "s/^@$cursor /❯ /" -e 's/^@[0-9] /  /' "$D/screens/ask.txt"
    else
        cat "$D/screens/$state.txt"
    fi
}

esc() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }
n=0
say() {
    n=$((n + 1))
    printf '{"type":"assistant","uuid":"d%s-%s","message":{"role":"assistant","content":[{"type":"text","text":"%s"}]}}\n' "$$" "$n" "$(esc "$1")" >> "$T"
}
heard() {
    n=$((n + 1))
    printf '{"type":"user","uuid":"h%s-%s","message":{"role":"user","content":"%s"}}\n' "$$" "$n" "$(esc "$1")" >> "$T"
}
# What Claude Code itself writes about its state, which attache-host reads.
to() {
    echo "$1" > "$D/state"
    case "$1" in working) status=busy ;; menu | ask) status=waiting ;; *) status=idle ;; esac
    printf '{"pid":%s,"sessionId":"demo","cwd":"%s","status":"%s","statusUpdatedAt":%s000}' \
        "$$" "$D/project" "$status" "$(date +%s)" > "$D/home/.claude/sessions/$$.json"
    show
}

show
trap show USR1
buf=
while true; do
    IFS= read -rsn1 k || continue
    state="$(cat "$D/state")"
    case "$state" in
        menu)
            case "$k" in [1-3]) say "收到，你在权限确认里选了 **$k**。"; to idle ;; esac
            continue ;;
        ask)
            buf="$buf$k"
            case "$buf" in *'[B') cursor=$((cursor + 1)); buf=; show; continue ;; *'[A') cursor=$((cursor - 1)); buf=; show; continue ;; esac
            if [ -z "$k" ]; then say "收到，你的回答是第 **$cursor** 项。"; buf=; cursor=1; to idle; fi
            continue ;;
        panel)
            [ "$k" = "$(printf '\033')" ] && to idle
            continue ;;
        working)
            if [ "$k" = "$(printf '\033')" ]; then
                n=$((n + 1))
                printf '{"type":"user","uuid":"i%s-%s","message":{"role":"user","content":"[Request interrupted by user]"}}\n' "$$" "$n" >> "$T"
                to idle
                continue
            fi ;;
    esac
    if [ -z "$k" ]; then
        if [ -n "$buf" ]; then
            heard "$buf"
            to working
            sleep 2
            say "我收到了你的消息：「$buf」。这是演示用的回复，不是真的 Claude。"
            to idle
        fi
        buf=
    else
        buf="$buf$k"
    fi
done
