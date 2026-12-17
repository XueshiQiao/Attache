#!/bin/bash
# TuiRestoreCheck: the TUI's rail without sessions, end to end — the tag
# chips, the title opening the dashboard, dragging an entry (which moves
# nothing in tmux), the order kept on
# attache-host's cards so it comes back after the TUI quits outright, and
# the menus that resume a conversation from before tmux restarted and open
# a window it did not bring back (issues #49, #50).
#
# Everything is scratch: HOME (so the attache-host the TUI installs from
# host/dist, its cards and its tags are throwaway), "this machine" is
# `-L attache-tuirestore-<pid>` (the settings' tmux_socket) and the TUI runs
# in a pane of `-L attache-tuirestore-driver-<pid>`; every tmux command has
# `-L` and `-f /dev/null`. No agent is started: the windows run `sleep`,
# and the one conversation offered for resuming is checked on the menu,
# never clicked, since a real `claude` on PATH would start.
#
# Build the TUI and run host/build-all.sh first.
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN="${BIN:-$ROOT/tui/target/release/attache-tui}"
TMUX_BIN=$(command -v tmux)
RUN=$(mktemp -d /tmp/attache-tuirestore.XXXXXX)
RUN=$(cd "$RUN" && pwd -P)
LOCAL="attache-tuirestore-$$"
DRIVER="attache-tuirestore-driver-$$"
mkdir -p "$RUN/home/.config/attache" "$RUN/w/orph"
local_() { "$TMUX_BIN" -u -L "$LOCAL" -f /dev/null "$@"; }
# The attache-host the TUI installs, run the way it is: on "this machine"'s
# server, in the scratch HOME, with none of this shell's agent variables.
CLI="$ROOT/host/dist/darwin-$(uname -m)/attache-host"
cli_() { env -i HOME="$RUN/home" PATH="$(dirname "$TMUX_BIN"):/usr/bin:/bin" ATTACHE_TMUX_SOCKET="$LOCAL" "$CLI" "$@"; }
driver() { "$TMUX_BIN" -u -L "$DRIVER" -f /dev/null "$@"; }
# The TUI under test by the pid it wrote itself — never by its command
# line: the person's own attache-tui is the same binary.
tui_pid() { cat "$RUN/tui.pid" 2>/dev/null; }
quit_tui() {
    local pid; pid=$(tui_pid); [ -n "$pid" ] || return 0
    driver send-keys -t drv C-] 2>/dev/null; sleep 0.3; driver send-keys -t drv q 2>/dev/null; sleep 2
    kill -0 "$pid" 2>/dev/null && { kill "$pid"; sleep 1; }
    : > "$RUN/tui.pid"
}
# The TUI goes before the servers, so it cannot start one with the
# person's ~/.tmux.conf (AGENTS.md).
cleanup() { quit_tui; driver kill-server 2>/dev/null; local_ kill-server 2>/dev/null; rm -rf "$RUN"; }
trap cleanup EXIT
FAILED=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; FAILED=$((FAILED + 1)); }

# The TUI's settings in the file it used until 2026-12-09, which it moves
# into config.toml when it starts (issue #51).
printf 'tmux_socket = "%s"\n' "$LOCAL" > "$RUN/home/.config/attache-tui.toml"
# Off until the last case: the waiting card below is a Claude's, and
# resuming it on its own would start a real claude from PATH.
cat > "$RUN/home/.config/attache/config.toml" <<'CFG'
resume_after_tmux_restart = false

[[tag]]
id = "aa11"
name = "Daily"
color = "teal"

[[tag]]
id = "bb22"
name = "Dev"
color = "purple"
CFG
mk() { # session title tags
    local s=$1 title=$2 tags=$3 w
    if local_ has-session -t "=$s" 2>/dev/null; then
        w=$(local_ new-window -d -P -F '#{window_id}' -t "=$s:" -c "$RUN/w" /bin/sh -c 'exec sleep 100000')
    else
        local_ new-session -d -s "$s" -x 120 -y 40 -c "$RUN/w" /bin/sh -c 'exec sleep 100000'
        w=$(local_ display -p -t "=$s:" '#{window_id}')
    fi
    # Named and tagged through attache-host, onto its cards, as the clients do
    # (issue #51): tmux holds neither.
    local pane; pane=$(local_ display -p -t "$w" '#{pane_id}')
    cli_ rename "$pane" --name "$(printf %s "$title" | base64)" > /dev/null
    [ -n "$tags" ] && cli_ tag window "$w" "$tags" > /dev/null
    return 0
}
mk Daily "GrokBot daily" aa11; mk Dev "FunnyDog" bb22; mk Dev "menupeek" bb22; mk Video "Truss" ""
start_tui() {
    driver kill-server 2>/dev/null
    driver new-session -d -s drv -x 150 -y 45 \
        "/bin/sh -c 'echo \$\$ > $RUN/tui.pid; exec env HOME=$RUN/home TERM=xterm-256color $BIN'"
    sleep 4
}
screen() { driver capture-pane -p -t drv; }
row_of() { screen | grep -n -m1 -- "$1" | cut -d: -f1; }
col_of() { screen | grep -m1 -- "$1" | python3 -c "import sys,unicodedata;l=sys.stdin.read();i=l.index(sys.argv[1]);print(sum(2 if unicodedata.east_asian_width(c) in 'WF' else 1 for c in l[:i])+1)" "$1"; }
click() { driver send-keys -t drv -l $'\e[<'"${3:-0}"';'"$1;$2"'M'; sleep 0.1; driver send-keys -t drv -l $'\e[<'"${3:-0}"';'"$1;$2"'m'; sleep 1; }
# The rail's entries, top to bottom: each is its title, a second line and
# a blank one, below the chips (the entries once began with the project's
# initials, which the rail no longer draws here).
titles() { screen | sed -n '/Untagged/,/Usage/p' | sed -E 's/│.*//' | awk 'NR > 1 && !/Usage/ { t = $0; gsub(/^[· ]+|[ ●]+$/, "", t); if (t == "") { fresh = 1; next } if (fresh) { print t; fresh = 0 } }' | tr '\n' ';'; }
CARDS="$RUN/home/.local/state/attache/restore/cards.json"

start_tui
for i in $(seq 30); do [ -s "$CARDS" ] && [ "$(grep -c "\"pane\"" "$CARDS")" -ge 4 ] && break; sleep 0.5; done
[ "$(grep -c '"pane"' "$CARDS" 2>/dev/null)" -ge 4 ] && ok "the TUI's watch wrote a card per pane" || bad "the TUI's watch wrote a card per pane"
[ ! -e "$RUN/home/.config/attache-tui.toml" ] && grep -q "^tmux_socket = \"$LOCAL\"" "$RUN/home/.config/attache/config.toml" && grep -q '^\[\[tag\]\]' "$RUN/home/.config/attache/config.toml" \
    && ok "the old settings file moved into config.toml, beside the tags" || bad "the old settings file moved into config.toml"


# The rail: no session headings, the chips filter, and a tag set lit.
screen | grep -qE '▼|▶' && bad "no session headings on the rail" || ok "no session headings on the rail"
chip() { local r c; r=$(row_of " $1 "); c=$(col_of " $1 "); click $((c + 2)) "$r"; }
chip "Dev"
[ "$(titles)" = "FunnyDog;menupeek;" ] && ok "Dev lists Dev's windows: $(titles)" || bad "Dev lists Dev's windows: $(titles)"
chip "Daily"
[ "$(titles)" = "GrokBot daily;FunnyDog;menupeek;" ] && ok "Dev and Daily list both: $(titles)" || bad "Dev and Daily list both: $(titles)"
chip "All"
[ "$(titles)" = "GrokBot daily;FunnyDog;menupeek;Truss;" ] && ok "All lists every window: $(titles)" || bad "All lists every window: $(titles)"

# The title switches between the windows and the dashboard: the dashboard
# draws the same title in the same cells, and clicking it there goes back.
click 5 1
screen | grep -q 'Shelf' && ok "clicking the title opens the dashboard" || bad "clicking the title opens the dashboard"
click 5 1
screen | grep -q 'Shelf' && bad "clicking the dashboard's title goes back" || ok "clicking the dashboard's title goes back"
click 5 1; driver send-keys -t drv Escape; sleep 1
screen | grep -q 'Shelf' && bad "Esc puts the dashboard away" || ok "Esc puts the dashboard away"

# Drag Truss onto the first entry: the rail's order changes, tmux's not.
before=$(local_ list-windows -a -F '#{session_name}:#{window_index}:#{pane_title}' | tr '\n' ';')
r1=$(row_of "Truss"); r2=$(row_of "GrokBot daily")
driver send-keys -t drv -l $'\e[<0;10;'"$r1"'M'; sleep 0.1
driver send-keys -t drv -l $'\e[<32;10;'"$(( (r1 + r2) / 2 ))"'M'; sleep 0.1
driver send-keys -t drv -l $'\e[<32;10;'"$r2"'M'; sleep 0.1
driver send-keys -t drv -l $'\e[<0;10;'"$r2"'m'; sleep 2
[[ "$(titles)" == Truss* ]] && ok "dragging put Truss first: $(titles)" || bad "dragging put Truss first: $(titles)"
[ "$(local_ list-windows -a -F '#{session_name}:#{window_index}:#{pane_title}' | tr '\n' ';')" = "$before" ] && ok "tmux's windows did not move" || bad "tmux's windows did not move"
truss_pane=$(local_ list-panes -a -F '#{pane_id} #{pane_title}' | awk '/Truss/{print $1}')
python3 - "$CARDS" "$truss_pane" <<'PY' && ok "the order is on the cards" || bad "the order is on the cards"
import json,sys
c=[c for c in json.load(open(sys.argv[1]))['cards'] if c.get('pane')==sys.argv[2]]
sys.exit(0 if c and c[0].get('rail_order')==0 else 1)
PY

# Quit outright and start again: the order comes back from the cards.
quit_tui
start_tui
[[ "$(titles)" == Truss* ]] && ok "after quitting, the order came back: $(titles)" || bad "after quitting, the order came back: $(titles)"

# A card waiting to be resumed on menupeek's pane, and one closed before
# the restart, written under the cards' lock as attache-host does.
menupeek_pane=$(local_ list-panes -a -F '#{pane_id} #{pane_title}' | awk '/menupeek/{print $1}')
python3 - "$CARDS" "$menupeek_pane" "$RUN/w/orph" <<'PY'
import json,sys,fcntl,os,time
path,pane,orph=sys.argv[1:4]
with open(os.path.join(os.path.dirname(path),'cards.lock'),'a') as lk:
    fcntl.flock(lk, fcntl.LOCK_EX)
    d=json.load(open(path))
    for c in d['cards']:
        if c.get('pane')==pane:
            c['resume_pending']=True
            c['agent']={'kind':'claude','pid':None,'conversation':'c-test'}
    d['cards'].append({'id':'orph1','server':'1-1','pane':'%99','path':orph,'command':'zsh','name':'Old chat','tags':['aa11'],'orphaned':int(time.time()),'orphan_reason':'closed'})
    tmp=path+'.t'; open(tmp,'w').write(json.dumps(d)); os.rename(tmp,path)
PY
# A right-click reads the cards; the second one's menu has them.
click 10 40 2; driver send-keys -t drv Escape; sleep 1
click 10 40 2
screen | grep -q "Resume Conversations From Before the Restart" && ok "the rail's menu offers to resume" || bad "the rail's menu offers to resume"
screen | grep -q "Reopen From Before the Restart" && ok "the rail's menu offers to reopen" || bad "the rail's menu offers to reopen"
r=$(row_of "Reopen From Before the Restart"); c=$(col_of "Reopen From Before the Restart")
click $((c + 3)) "$r"
r=$(row_of "Old chat"); c=$(col_of "Old chat")
[ -n "$r" ] && click $((c + 1)) "$r"
sleep 2
w=$(local_ list-windows -a -F '#{window_id} #{pane_title} #{pane_current_path}' | grep "Old chat")
wid=${w%% *}
tags=$(cli_ cards | python3 -c "import json,sys;v=json.load(sys.stdin);print(','.join(next((r['tags'] for r in v['panes'] if r['window']==sys.argv[1]),[])))" "$wid")
[[ "$w" == *" Old chat $RUN/w/orph" && "$tags" == "aa11" ]] && ok "reopening made the window with its tag, title and folder: $w [$tags]" || bad "reopening made the window: '$w' [$tags]"
[ -z "$(local_ list-windows -a -F '#{@attache_tags}#{@attache_tags_rev}' | tr -d '\n')" ] && ok "tmux holds no tags" || bad "tmux holds no tags"
driver send-keys -t drv Escape; sleep 0.5

# The window's own menu offers its conversation.
click 10 "$(row_of menupeek)" 2
screen | grep -q "Resume Previous Conversation" && ok "menupeek's menu offers its conversation" || bad "menupeek's menu offers its conversation"
driver send-keys -t drv Escape

# With resume_after_tmux_restart on, the TUI resumes a waiting card
# without a click. The card names an agent attache-host cannot resume, so
# its refusal is what shows that the TUI asked, and nothing is started.
quit_tui
python3 - "$CARDS" "$menupeek_pane" <<'PY'
import json,sys,fcntl,os
path,pane=sys.argv[1:3]
with open(os.path.join(os.path.dirname(path),'cards.lock'),'a') as lk:
    fcntl.flock(lk, fcntl.LOCK_EX)
    d=json.load(open(path))
    for c in d['cards']:
        if c.get('pane')==pane:
            c['resume_pending']=True
            c['agent']={'kind':'nothing-resumable','pid':None,'conversation':'c-test'}
    tmp=path+'.t'; open(tmp,'w').write(json.dumps(d)); os.rename(tmp,path)
PY
sed -i '' 's/^resume_after_tmux_restart = false$/resume_after_tmux_restart = true/' "$RUN/home/.config/attache/config.toml"
start_tui
for _ in 1 2 3 4 5 6 7 8 9 10; do screen | grep -q "Resumed 0 of 1" && break; sleep 0.5; done
screen | grep -q "Resumed 0 of 1 conversation" \
    && ok "with the setting on, a waiting card is resumed without a click" \
    || bad "with the setting on, a waiting card is resumed without a click: $(screen | grep -i resum | head -2)"

[ $FAILED = 0 ] && echo "all pass" || { echo "$FAILED failed"; exit 1; }
