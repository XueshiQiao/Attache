#!/bin/bash
# ModelSwitchCheck: `attache-host model` against the real Claude Code and the
# real agy, each in a pane of a throwaway `-L` server. It holds that Claude is
# switched for its session only (the settings file is the same to the byte),
# that "Switch model?" is backed out of unless --reread is given, that a
# draft in the box refuses the switch and survives it, and that agy lands on
# the model and level asked for.
#
# It needs both agents logged in, and sends Claude one short message on
# Haiku, since the question is asked only of a conversation in the cache.
# agy saves every choice as its default, so both settings files are copied
# first and put back on the way out, whatever happened: a probe without that
# changed the owner's default model on 2026-12-27.
#
#   Tools/ModelSwitchCheck/run.sh [claude|agy]     (both when not said)
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN="${BIN:-$ROOT/host/target/debug/attache-host}"
TMUX_BIN=$(command -v tmux)
WHICH="${1:-both}"
SOCKET="attache-modelcheck-$$"
RUN=$(mktemp -d /tmp/attache-modelcheck.XXXXXX)
CLAUDE_SET="$HOME/.claude/settings.json"
AGY_SET="$HOME/.gemini/antigravity-cli/settings.json"
/bin/cp -p "$CLAUDE_SET" "$RUN/claude.json" 2>/dev/null
/bin/cp -p "$AGY_SET" "$RUN/agy.json" 2>/dev/null
t() { env -u TMUX -u TMUX_PANE "$TMUX_BIN" -u -L "$SOCKET" -f /dev/null "$@"; }
FAILED=0
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; FAILED=$((FAILED + 1)); fi; }
put_back() { # copy, original: only when nothing but the model differs
    [ -f "$1" ] || return 0
    cmp -s "$1" "$2" && return 0
    if /usr/bin/python3 -I "$(dirname "$0")/same_but_model.py" "$1" "$2"; then
        /bin/cat "$1" > "$2"; echo "put back: $2"
    else
        cp "$1" "$2.before-modelcheck"; echo "NOT put back, more than the model changed: $2 (copy beside it)"
    fi
}
cleanup() { t kill-server 2>/dev/null; sleep 0.5; put_back "$RUN/claude.json" "$CLAUDE_SET"; put_back "$RUN/agy.json" "$AGY_SET"; rm -rf "$RUN"; }
trap cleanup EXIT
shot() { t capture-pane -p -J -t "$1"; }
until_() { local i; for i in $(seq 1 120); do shot "$1" | grep -qE "$2" && return 0; sleep 0.25; done; echo "timeout: $2"; shot "$1" | tail -15; return 1; }
model() { # pane, id, more...
    local pane=$1 id; id=$(printf %s "$2" | base64); shift 2
    env -u TMUX -u TMUX_PANE ATTACHE_TMUX_SOCKET="$SOCKET" "$BIN" model "$pane" --set "$id" "$@"
}
t new-session -d -s c -x 110 -y 40 -c "$ROOT" "sleep 600"

claude_checks() {
    local p out
    p=$(t new-window -d -P -F '#{pane_id}' -t c: -c "$ROOT" "$HOME/.local/bin/claude --no-chrome --model haiku")
    until_ "$p" '⏵⏵|for shortcuts' || { check "Claude starts" false; return; }
    sleep 1.5
    out=$(model "$p" sonnet --effort xhigh); echo "     $out"
    check "Claude: another model and effort" '[[ $out == *"Set model to Sonnet 5"*"this session only"*"xhigh"* ]]'
    out=$(model "$p" sonnet --effort low); echo "     $out"
    check "Claude: the effort alone" '[[ $out == *"\"set\":true"*"low"* ]]'
    local older; older=$("$BIN" models claude | python3 -I -c 'import json,sys; print([m["id"] for m in json.load(sys.stdin)["models"] if m["older"]][-1])')
    out=$(model "$p" "$older"); echo "     $out"
    check "Claude: one under More models" '[[ $out == *"\"set\":true"* ]]'
    out=$(model "$p" haiku); echo "     $out"
    check "Claude: back up the list" '[[ $out == *"Set model to Haiku"* ]]'
    t send-keys -t "$p" -l "half a thought"; sleep 0.6
    out=$(model "$p" sonnet); echo "     $out"
    check "Claude: a draft refuses the switch and stays" '[[ $out == *"\"why\":\"draft\""* ]] && shot "$p" | grep -q "❯.half a thought"'
    t send-keys -t "$p" C-u; sleep 0.6
    t send-keys -t "$p" -l "Reply with the single word ok. No tools."; sleep 0.8; t send-keys -t "$p" Enter
    until_ "$p" '^⏺ ' || return; sleep 0.3
    until_ "$p" ' done | for [0-9]+s' ; sleep 1.5
    out=$(model "$p" sonnet); echo "     $out"
    check "Claude: a cached conversation asks first" '[[ $out == *"\"why\":\"reread\""*"full history gets re-read"* ]]'
    check "Claude: and is left at its own prompt" '! shot "$p" | grep -qE "Switch model\?|Select model" && shot "$p" | grep -q "Haiku 5"'
    out=$(model "$p" sonnet --effort high --reread); echo "     $out"
    check "Claude: agreed to, it switches" '[[ $out == *"Set model to Sonnet"*"this session only"*"high"* ]]'
    check "Claude: the settings file is untouched" 'cmp -s "$RUN/claude.json" "$CLAUDE_SET"'
}

agy_checks() {
    local p out
    # In the main checkout, which it trusts: in a worktree it asks about the
    # folder first, and every switch is refused for that question.
    MAIN_CHECKOUT=$(git -C "$ROOT" worktree list --porcelain | head -1 | cut -d' ' -f2-)
    p=$(t new-window -d -P -F '#{pane_id}' -t c: -c "$MAIN_CHECKOUT" "$HOME/.local/bin/agy")
    until_ "$p" '^>' || { check "agy starts" false; return; }
    sleep 1.5
    out=$(model "$p" gemini-4-neon --effort low); echo "     $out"
    check "agy: a model at a level" '[[ $out == *"set to Gemini Neon (Low)"* ]]'
    out=$(model "$p" gemini-4-neon --effort medium); echo "     $out"
    check "agy: the level alone" '[[ $out == *"set to Gemini Neon (Medium)"* ]]'
    out=$(model "$p" gemini-4-neon --effort medium); echo "     $out"
    check "agy: the same again" '[[ $out == *"already set to Gemini Neon (Medium)"* ]]'
    out=$(model "$p" gemini-4-neon --effort max); echo "     $out"
    check "agy: a level it does not have" '[[ $out == *"no_such_effort"* ]]'
    t send-keys -t "$p" -l "half a thought"; sleep 0.6
    out=$(model "$p" gemini-4-neon --effort low); echo "     $out"
    check "agy: a draft refuses the switch and stays" '[[ $out == *"\"why\":\"draft\""* ]] && shot "$p" | grep -q "> half a thought"'
}
[ "$WHICH" = agy ] || claude_checks
[ "$WHICH" = claude ] || agy_checks
[ "$FAILED" = 0 ] && echo "all passed" || { echo "$FAILED failed"; exit 1; }
