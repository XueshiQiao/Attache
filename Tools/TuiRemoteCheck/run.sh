#!/bin/bash
# TuiRemoteCheck: the TUI's remote hosts, end to end — attache-tui --host and
# several hosts in one rail — against a host that is this Mac reached through
# a throwaway loopback sshd, and one that cannot be reached at all.
#
# Nothing real is touched. The sshd has its own host key and accepts one
# scratch client key; the [[host]] block names a scratch ssh config (ssh -F),
# so ~/.ssh is neither read nor written. The TUI runs with a scratch HOME, so
# its settings file, its master socket and its restart marker are scratch too.
# The "remote" tmux is `-L attache-tuiremote-<pid>`, "this machine" is
# `-L attache-tuiremote-local-<pid>` (the settings' tmux_socket), and the TUI
# itself runs in a pane of a third, `-L attache-tuiremote-driver-<pid>`;
# every command to any of them carries `-L` and `-f /dev/null`. On exit the TUI is quit and checked
# gone before either server is killed (AGENTS.md), and the sshd is stopped by
# the pid it recorded.
#
# The far side's commands run as this user, but sshd starts them with a
# scratch HOME of their own ($RUN/farhome, SetEnv below): attache-host there is
# that folder's .local/bin/attache-host, pointed at the throwaway server by
# ATTACHE_TMUX_SOCKET, installed from nothing and set up there. It once ran
# with the real home folder, and on 2026-12-09 its watch took the owner's
# tmux server for one from before a restart and marked all of that server's
# cards orphaned, so every window tag disappeared (issue #54). This machine's
# side has the TUI's scratch HOME, where it is installed from nothing too.
#
#   Tools/TuiRemoteCheck/run.sh        (after cargo build --release in tui/)
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN="$ROOT/tui/target/release/attache-tui"
[ -x "$BIN" ] || { echo "build the TUI first: (cd tui && cargo build --release)"; exit 1; }
TMUX_BIN=$(command -v tmux) || { echo "tmux is not installed"; exit 1; }
RUN=$(mktemp -d /tmp/attache-tuiremote.XXXXXX)
REMOTE="attache-tuiremote-$$"
DRIVER="attache-tuiremote-driver-$$"
LOCAL="attache-tuiremote-local-$$"
remote() { "$TMUX_BIN" -L "$REMOTE" -f /dev/null "$@"; }
local_() { "$TMUX_BIN" -L "$LOCAL" -f /dev/null "$@"; }
driver() { "$TMUX_BIN" -L "$DRIVER" -f /dev/null "$@"; }
FAILED=0
pass() { echo "ok   $1"; }
fail() { echo "FAIL $1"; FAILED=$((FAILED + 1)); }

# The TUI under test by the pid it wrote itself — never by its command
# line: the person's own attache-tui is the very same binary with the very
# same arguments, and on 2026-12-05 a pgrep here found theirs, sent it the
# restart signal and then killed it, leaving its terminal in mouse mode.
tui_pid() { cat "$RUN/tui.pid" 2>/dev/null; }
cleanup() {
    local pid
    pid=$(tui_pid)
    if [ -n "$pid" ]; then
        driver send-keys -t drv C-] 2>/dev/null; sleep 0.3; driver send-keys -t drv q 2>/dev/null; sleep 2
        kill -0 "$pid" 2>/dev/null && { kill "$pid"; sleep 1; }
    fi
    driver kill-server 2>/dev/null
    for s in "$RUN"/home/.local/state/attache/ssh/* /tmp/attache-tui-"$(id -u)"/*; do
        [ -S "$s" ] || continue
        /usr/bin/ssh -F "$RUN/ssh_config" -o ControlPath="$s" -O check t >/dev/null 2>&1 &&
            /usr/bin/ssh -F "$RUN/ssh_config" -o ControlPath="$s" -O exit t >/dev/null 2>&1
    done
    remote kill-server 2>/dev/null
    local_ kill-server 2>/dev/null
    [ -s "$RUN/sshd.pid" ] && kill "$(cat "$RUN/sshd.pid")" 2>/dev/null
    rm -rf "$RUN"
}
trap cleanup EXIT

PORT=$((30000 + $$ % 20000))
for k in hostkey clientkey; do /usr/bin/ssh-keygen -q -t ed25519 -N "" -f "$RUN/$k" -C "$k"; done
cp "$RUN/clientkey.pub" "$RUN/authorized_keys"
printf '[127.0.0.1]:%s %s\n' "$PORT" "$(cut -d' ' -f1-2 "$RUN/hostkey.pub")" > "$RUN/known_hosts"
cat > "$RUN/sshd_config" <<CFG
ListenAddress 127.0.0.1
Port $PORT
HostKey $RUN/hostkey
AuthorizedKeysFile $RUN/authorized_keys
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
PidFile $RUN/sshd.pid
SetEnv HOME=$RUN/farhome
# sshd starts a command in the account's real home whatever HOME says, and
# the TUI names attache-host from there: without the cd it ran the person's
# own ~/.local/bin/attache-host, not the one it had just installed.
ForceCommand cd "\$HOME" && exec "\$SHELL" -c "\$SSH_ORIGINAL_COMMAND"
CFG
mkdir -p "$RUN/farhome"
/usr/sbin/sshd -f "$RUN/sshd_config" -E "$RUN/sshd.log" || { echo "sshd did not start"; exit 1; }
for _ in $(seq 1 20); do [ -s "$RUN/sshd.pid" ] && break; sleep 0.2; done
# No SendEnv here, and -F means /etc/ssh/ssh_config is not read either: the
# far side gets no locale, which is the case `tmux -u` exists for.
cat > "$RUN/ssh_config" <<CFG
Host t
  HostName 127.0.0.1
  Port $PORT
  User $(id -un)
  IdentityFile $RUN/clientkey
  IdentitiesOnly yes
  IdentityAgent none
  UserKnownHostsFile $RUN/known_hosts
  StrictHostKeyChecking yes
# The same sshd under a key ssh has never seen: batch mode refuses it, and
# the sign-in in the content half asks.
Host fresh
  HostName 127.0.0.1
  Port $PORT
  User $(id -un)
  IdentityFile $RUN/clientkey
  IdentitiesOnly yes
  IdentityAgent none
  UserKnownHostsFile $RUN/known_hosts_fresh
  StrictHostKeyChecking ask
# Nothing listens on port 1: a host that cannot be reached.
Host dead
  HostName 127.0.0.1
  Port 1
  IdentityFile $RUN/clientkey
  IdentitiesOnly yes
  IdentityAgent none
  UserKnownHostsFile $RUN/known_hosts
CFG
: > "$RUN/known_hosts_fresh"
mkdir -p "$RUN/home/.config"
mkdir -p "$RUN/home/.config/attache"
cat > "$RUN/home/.config/attache/config.toml" <<CFG
# a comment of the person's own, which adding a host must keep
tmux_socket = "$LOCAL"

[[host]]
name = "testhost"
ssh = "t"
ssh_config = "$RUN/ssh_config"
tmux_socket = "$REMOTE"

# A tool that follows the host: its path on this machine only, so on
# testhost it has to be looked up. It says which side it runs on, and its
# pid, and then waits.
[[tool]]
name = "Echo"
program = "/bin/sh"
args = ["-c", "[ -n \"\$SSH_CONNECTION\" ] && w=remote || w=local; echo tool-\$\$-\$w; exec cat"]
scope = "host"

[[host]]
name = "deadhost"
ssh = "dead"
ssh_config = "$RUN/ssh_config"

[[host]]
name = "freshhost"
ssh = "fresh"
ssh_config = "$RUN/ssh_config"
tmux_socket = "$REMOTE"
CFG

# Never attached, the sessions tie, and the TUI opens the last that tmux
# lists — by name, so 北京. Its two windows are where Ctrl-] n is tried.
remote new-session -d -s alpha -x 120 -y 40
remote new-session -d -s 北京 -x 120 -y 40
remote new-window -t 北京 -n second
remote select-window -t 北京:0
local_ new-session -d -s here -x 120 -y 40
# The rail has no sessions (2026-12-08): a window is listed by its pane's
# title when a person renamed it, so three panes are renamed — one per
# session — and the rail is read by those. They are renamed the way
# attache-host did before 0.3.36 (`@attache_renamed`), so this also checks
# that each host's watch moves such a name onto its cards (issue #51).
named() {
    local server=$1 pane=$2 title=$3
    "$server" set-option -p -t "$pane" allow-set-title off \; \
        set-option -p -t "$pane" @attache_renamed 1 \; select-pane -t "$pane" -T "$title"
}
named remote alpha:0 "alpha-pane"
named remote 北京:0 "北京窗口"
named local_ here:0 "here-pane"
driver new-session -d -s drv -x 160 -y 45 \
    "/bin/sh -c 'echo \$\$ > $RUN/tui.pid; exec env HOME=$RUN/home TERM=xterm-256color $BIN --host testhost'"
screen() { driver capture-pane -p -t drv; }
# A click as the terminal would send it (SGR, 1-based): press, then release.
click() { driver send-keys -t drv -l $'\e[<'"$1;$2;$3"'M'; sleep 0.1; driver send-keys -t drv -l $'\e[<'"$1;$2;$3"'m'; sleep 1; }
row_of() { screen | grep -n "$1" | head -1 | cut -d: -f1; }
prefix() { driver send-keys -t drv C-]; sleep 0.3; driver send-keys -t drv "$1"; sleep 1.5; }
for _ in $(seq 1 30); do screen | grep -q "alpha-pane" && break; sleep 0.5; done

# The rail is read from a control client over ssh. Without `-u` the far
# side's tmux writes the \x01 separators as `_` and the rail stays empty;
# the Chinese session name is the other half of the same rule.
[ -x "$RUN/home/.local/bin/attache-host" ] && "$RUN/home/.local/bin/attache-host" version | grep -q '"protocol"' \
    && pass "attache-host is installed on a machine that had none" || fail "attache-host is installed on a machine that had none"
screen | grep -q "alpha-pane" && pass "the rail lists the remote windows" || fail "the rail lists the remote windows"
screen | grep -q "北京窗口" && pass "a non-ASCII title survives" || fail "a non-ASCII title survives"

clients() { remote list-clients -F '#{client_control_mode} #{session_name}:#{window_index}'; }
local_clients() { local_ list-clients -F '#{client_control_mode} #{session_name}:#{window_index}'; }
[ "$(clients | wc -l | tr -d ' ')" = 2 ] && pass "two clients: the terminal and the control client" || fail "two clients ($(clients | tr '\n' ' '))"

# The other hosts of the settings file are in the rail too: this machine
# (through its tmux_socket) and the one nothing answers for.
screen | grep -q "here-pane" && pass "this machine's windows are listed beside it" || fail "this machine's windows are listed beside it"
[ "$(local_clients)" = "1 here:0" ] && pass "this machine has a control client and no terminal" || fail "this machine's clients: $(local_clients | tr '\n' ' ')"
for _ in $(seq 1 20); do screen | grep -q "DEADHOST · " && break; sleep 0.5; done
screen | grep -q "DEADHOST · ssh" && pass "a host that cannot be reached says ssh's own words" || fail "a host that cannot be reached says ssh's own words"
driver send-keys -t drv -l $'\e[<35;8;'"$(row_of 'DEADHOST ·')"'M'; sleep 1
screen | grep -q "deadhost is not connected" && screen | grep -q "Connection refused" && pass "and hovering its heading shows all of them" || fail "and hovering its heading shows all of them"
driver send-keys -t drv -l $'\e[<35;80;20M'; sleep 0.5

# The TUI knows its own client by the pid the far side announced; with it
# wrong, Ctrl-] n would read no current window and go nowhere.
before=$(clients | awk '$1==0{print $2}')
prefix n
after=$(clients | awk '$1==0{print $2}')
[ "$before" = "北京:0" ] && [ "$after" = "北京:1" ] && pass "Ctrl-] n moves this TUI's own client ($before → $after)" || fail "Ctrl-] n moves this TUI's own client ($before → $after)"

# A restart (reload.sh's SIGUSR1) keeps the master: same pid, same master,
# both clients back.
pid=$(tui_pid)
master=$(pgrep -f "$RUN/ssh_config.*ControlPersist=10m.*-- t$" | head -1)
kill -USR1 "$pid"; sleep 6
kill -0 "$pid" 2>/dev/null && kill -0 "$master" 2>/dev/null && pass "a restart keeps the process and the ssh master" || fail "a restart keeps the process and the ssh master"
[ "$(clients | wc -l | tr -d ' ')" = 2 ] && pass "both clients come back after the restart" || fail "both clients after the restart ($(clients | tr '\n' ' '))"
# The old image's children are reaped before the exec (`offmain::settle`):
# a reaper thread does not survive it, and the new image has no handle on
# a child it never made (Frank's review, 2026-12-06: 6, 1 and 1 zombies).
zombies=$(ps -o stat=,ppid= -A | awk -v p="$pid" '$2==p && $1 ~ /^Z/' | wc -l | tr -d ' ')
[ "$zombies" = 0 ] && pass "the restart leaves no zombie child" || fail "the restart leaves $zombies zombie children"

# Past a host's last window Ctrl-] n goes on to the next host's first:
# the terminal moves to this machine, testhost keeps its control client.
# A window made on testhost meanwhile reaches the rail by its notification.
shells_before=$(screen | grep -c " zsh")
remote new-window -d -t alpha -n made-while-away
prefix n
[ "$(local_clients | awk '$1==0{print $2}')" = "here:0" ] && pass "Ctrl-] n crosses into the next host" || fail "Ctrl-] n crosses into the next host (local: $(local_clients | tr '\n' ' '))"
[ -z "$(clients | awk '$1==0')" ] && [ -n "$(clients | awk '$1==1')" ] && pass "the host left behind keeps only its control client" || fail "the host left behind: $(clients | tr '\n' ' ')"
[ "$(remote list-windows -a | wc -l | tr -d ' ')" = 4 ] && [ "$(screen | grep -c " zsh")" = $((shells_before + 1)) ] && pass "a window made on a host not in front is listed" || fail "a window made on a host not in front is listed"
prefix p
[ "$(clients | awk '$1==0{print $2}')" = "北京:1" ] && [ "$(local_clients)" = "1 here:0" ] && pass "and Ctrl-] p comes back" || fail "and Ctrl-] p comes back (remote: $(clients | tr '\n' ' '))"

# A tool that follows the host, with no path on testhost yet: the tool's
# place says so, a click looks it up there and writes it, and it runs on
# testhost. This machine gets a copy of its own; going back shows
# testhost's again, paused meanwhile, not a new one.
prefix T
click 0 "$(screen | grep -m1 'Open Echo' | python3 -c 'import sys;l=sys.stdin.read();print(l.index("Open Echo")+2)')" "$(row_of 'Open Echo')"
for _ in $(seq 1 10); do screen | grep -q "no full path on" && break; sleep 0.5; done
screen | grep -q "Echo has no full path on testhost" && pass "a host tool with no path there says so" || fail "a host tool with no path there says so"
click 0 120 "$(row_of 'no full path on')"
for _ in $(seq 1 20); do screen | grep -q "tool-[0-9]*-remote" && break; sleep 0.5; done
grep -q '^testhost = "/bin/sh"$' "$RUN/home/.config/attache/config.toml" && pass "a click looked it up there and wrote its full path" || fail "a click looked it up there and wrote its full path"
far=$(screen | grep -o "tool-[0-9]*-remote" | head -1)
[ -n "$far" ] && pass "and it runs on testhost" || fail "and it runs on testhost"
prefix n
for _ in $(seq 1 10); do screen | grep -q "tool-[0-9]*-local" && break; sleep 0.5; done
screen | grep -q "tool-[0-9]*-local" && pass "this machine's window gets this machine's copy" || fail "this machine's window gets this machine's copy"
prefix p
for _ in $(seq 1 10); do screen | grep -q "tool-[0-9]*-remote" && break; sleep 0.5; done
[ -n "$far" ] && [ "$(screen | grep -o "tool-[0-9]*-remote" | head -1)" = "$far" ] && pass "back on testhost, its copy is shown again" || fail "back on testhost, its copy is shown again"
prefix T
click 0 "$(screen | grep -m1 'Close Echo' | python3 -c 'import sys;l=sys.stdin.read();print(l.index("Close Echo")+2)')" "$(row_of 'Close Echo')"

# New Folder… makes the folder on the host its window is on, in that host's
# home, not in this machine's.
prefix m
click 0 "$(screen | grep -m1 'New Folder…' | python3 -c 'import sys;l=sys.stdin.read();print(l.index("New Folder…")+2)')" "$(row_of 'New Folder…')"
driver send-keys -t drv -l "far"; sleep 0.3; driver send-keys -t drv Enter
for _ in $(seq 1 20); do [ "$(remote list-windows -a -F '#{pane_current_path}' | grep -c '/farhome/far$')" = 1 ] && break; sleep 0.5; done
[ -d "$RUN/farhome/far" ] && [ ! -e "$RUN/home/far" ] && [ "$(remote display -p -t 北京: '#{pane_current_path}')" = "$(cd "$RUN" && pwd -P)/farhome/far" ] \
    && pass "New Folder… makes the folder and its window on testhost" || fail "New Folder… makes the folder and its window on testhost ($(remote list-windows -a -F '#{pane_current_path}' | tr '\n' ' '))"
remote kill-window -t 北京:; sleep 1.5

# Clicking a host's heading folds its windows away under it; a restart
# keeps it folded, and a second click brings them back.
open_rows=$(screen | grep -c " zsh")
click 0 5 "$(row_of 'TESTHOST')"
folded_rows=$(screen | grep -c " zsh")
[ "$folded_rows" -lt "$open_rows" ] && screen | grep -q "TESTHOST.*›" && pass "clicking a heading folds the host ($open_rows → $folded_rows)" || fail "clicking a heading folds the host ($open_rows → $folded_rows)"
kill -USR1 "$(tui_pid)"; sleep 6
[ "$(screen | grep -c " zsh")" = "$folded_rows" ] && pass "a restart keeps the host folded" || fail "a restart keeps the host folded ($(screen | grep -c " zsh"))"
click 0 5 "$(row_of 'TESTHOST')"
[ "$(screen | grep -c " zsh")" = "$open_rows" ] && pass "and a second click unfolds it" || fail "and a second click unfolds it ($(screen | grep -c " zsh"))"

# Rename on the heading's menu names the host on the rail only, as
# `label` in its block; the person's comment above stays.
click 2 5 "$(row_of 'TESTHOST')"
click 0 8 "$(row_of 'Rename…')"
driver send-keys -t drv C-u; driver send-keys -t drv -l "Studio 甲"; driver send-keys -t drv Enter; sleep 1
screen | grep -q "STUDIO 甲" && grep -q '^label = "Studio 甲"$' "$RUN/home/.config/attache/config.toml" \
    && head -1 "$RUN/home/.config/attache/config.toml" | grep -q "a comment of the person's own" \
    && pass "Rename names the host on the rail and in its block" || fail "Rename names the host on the rail and in its block"

# A host whose key ssh has not seen is refused in batch mode; clicking its
# heading puts ssh's question in the content half, and answering it
# connects the host and gives the content half back.
for _ in $(seq 1 20); do screen | grep -q "FRESHHOST · " && break; sleep 0.5; done
screen | grep -q "FRESHHOST · Host key verif" && pass "an unknown host key is refused in the background" || fail "an unknown host key is refused in the background ($(screen | grep -i freshhost | cut -c1-40))"
click 0 5 "$(row_of 'FRESHHOST ·')"
for _ in $(seq 1 20); do screen | grep -q "continue connecting" && break; sleep 0.5; done
screen | grep -q "continue connecting" && pass "clicking its heading asks ssh's question in the content half" || fail "clicking its heading asks ssh's question in the content half"
driver send-keys -t drv -l yes; driver send-keys -t drv Enter
for _ in $(seq 1 30); do [ "$(remote list-clients | wc -l | tr -d ' ')" -ge 3 ] && break; sleep 0.5; done
[ "$(remote list-clients -F '#{client_control_mode}' | grep -c 1)" = 2 ] && pass "answering it connects the host" || fail "answering it connects the host ($(clients | tr '\n' ' '))"
screen | grep -q "continue connecting" && fail "the content half is given back" || pass "the content half is given back"

# Add Host appends a block — the person's comment above stays — and tries
# it at once, against a loopback port nothing listens on. Not a made-up
# name: a resolver that answers every name (a proxy's fake-IP DNS does)
# would send ssh somewhere real.
click 2 3 1
click 0 10 "$(row_of 'Add Host…')"
driver send-keys -t drv -l "new box"; driver send-keys -t drv Tab; driver send-keys -t drv -l "ssh://nobody@127.0.0.1:1"; driver send-keys -t drv Enter
# Four hosts are taller than the screen: the wheel brings the last into view.
sleep 3
for _ in $(seq 1 40); do driver send-keys -t drv -l $'\e[<65;5;10M'; done
for _ in $(seq 1 30); do screen | grep -q "NEW BOX · " && break; sleep 0.5; done
head -1 "$RUN/home/.config/attache/config.toml" | grep -q "a comment of the person's own" && tail -3 "$RUN/home/.config/attache/config.toml" | grep -q 'ssh = "ssh://nobody@127.0.0.1:1"' \
    && pass "Add Host appends its block and keeps the file's comment" || fail "Add Host appends its block and keeps the file's comment"
screen | grep -q "NEW BOX · ssh: connect to h" && pass "and the new host says why ssh could not reach it" || fail "and the new host says why ssh could not reach it ($(screen | grep -i "new box" | cut -c1-40))"

# Quitting takes every client and the master with it.
prefix q
sleep 1
pid=$(tui_pid)
for _ in $(seq 1 10); do kill -0 "$pid" 2>/dev/null || break; sleep 0.5; done
kill -0 "$pid" 2>/dev/null && fail "Ctrl-] q quits" || pass "Ctrl-] q quits"
[ -z "$(clients)" ] && [ -z "$(local_clients)" ] && pass "no client is left on either server" || fail "clients left: $(clients | tr '\n' ' ') / $(local_clients | tr '\n' ' ')"
left=$(pgrep -f "$RUN/ssh_config" | wc -l | tr -d ' ')
[ "$left" = 0 ] && pass "no ssh process is left" || fail "$left ssh processes left"

[ "$FAILED" = 0 ] && echo "all pass" || echo "$FAILED failed"
exit "$FAILED"
