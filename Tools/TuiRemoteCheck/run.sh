#!/bin/bash
# TuiRemoteCheck: attache-tui --host, end to end, against a host that is this
# Mac reached through a throwaway loopback sshd.
#
# Nothing real is touched. The sshd has its own host key and accepts one
# scratch client key; the [[host]] block names a scratch ssh config (ssh -F),
# so ~/.ssh is neither read nor written. The TUI runs with a scratch HOME, so
# its settings file, its master socket and its restart marker are scratch too.
# The "remote" tmux is `-L attache-tuiremote-<pid>`, and the TUI itself runs
# in a pane of a second one, `-L attache-tuidriver-<pid>`; every command to
# either carries `-L` and `-f /dev/null`. On exit the TUI is quit and checked
# gone before either server is killed (AGENTS.md), and the sshd is stopped by
# the pid it recorded.
#
# The far side's commands run as this user with the real home folder, as
# sshd starts them: attache-cli there is ~/.local/bin/attache-cli, pointed at
# the throwaway server by ATTACHE_TMUX_SOCKET.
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
remote() { "$TMUX_BIN" -L "$REMOTE" -f /dev/null "$@"; }
driver() { "$TMUX_BIN" -L "$DRIVER" -f /dev/null "$@"; }
FAILED=0
pass() { echo "ok   $1"; }
fail() { echo "FAIL $1"; FAILED=$((FAILED + 1)); }

tui_pid() { pgrep -f "^$BIN --host testhost" | head -1; }
cleanup() {
    local pid
    pid=$(tui_pid)
    if [ -n "$pid" ]; then
        driver send-keys -t drv C-] 2>/dev/null; sleep 0.3; driver send-keys -t drv q 2>/dev/null; sleep 2
        kill -0 "$pid" 2>/dev/null && { kill "$pid"; sleep 1; }
    fi
    driver kill-server 2>/dev/null
    for s in "$RUN"/home/.cache/attache-tui/ssh/* /tmp/attache-tui-"$(id -u)"/*; do
        [ -S "$s" ] || continue
        /usr/bin/ssh -F "$RUN/ssh_config" -o ControlPath="$s" -O check t >/dev/null 2>&1 &&
            /usr/bin/ssh -F "$RUN/ssh_config" -o ControlPath="$s" -O exit t >/dev/null 2>&1
    done
    remote kill-server 2>/dev/null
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
CFG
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
CFG
mkdir -p "$RUN/home/.config"
cat > "$RUN/home/.config/attache-tui.toml" <<CFG
[[host]]
name = "testhost"
ssh = "t"
ssh_config = "$RUN/ssh_config"
tmux_socket = "$REMOTE"
CFG

remote new-session -d -s alpha -x 120 -y 40
remote new-window -t alpha -n second
remote new-session -d -s 北京
driver new-session -d -s drv -x 160 -y 45 \
    "env HOME=$RUN/home TERM=xterm-256color $BIN --host testhost; echo EXITED \$?; sleep 600"
screen() { driver capture-pane -p -t drv; }
prefix() { driver send-keys -t drv C-]; sleep 0.3; driver send-keys -t drv "$1"; sleep 1.5; }
for _ in $(seq 1 30); do screen | grep -q "alpha" && break; sleep 0.5; done

# The rail is read from a control client over ssh. Without `-u` the far
# side's tmux writes the \x01 separators as `_` and the rail stays empty;
# the Chinese session name is the other half of the same rule.
screen | grep -q "▾ alpha" && pass "the rail lists the remote sessions" || fail "the rail lists the remote sessions"
screen | grep -q "▾ 北京" && pass "a non-ASCII session name survives" || fail "a non-ASCII session name survives"

clients() { remote list-clients -F '#{client_control_mode} #{session_name}:#{window_index}'; }
[ "$(clients | wc -l | tr -d ' ')" = 2 ] && pass "two clients: the terminal and the control client" || fail "two clients ($(clients | tr '\n' ' '))"

# The TUI knows its own client by the pid the far side announced; with it
# wrong, Ctrl-] n would read no current window and go nowhere.
before=$(clients | awk '$1==0{print $2}')
prefix n
after=$(clients | awk '$1==0{print $2}')
[ -n "$after" ] && [ "$after" != "$before" ] && pass "Ctrl-] n moves this TUI's own client ($before → $after)" || fail "Ctrl-] n moves this TUI's own client ($before → $after)"
prefix n
again=$(clients | awk '$1==0{print $2}')
[ "$again" != "$after" ] && pass "and again ($after → $again)" || fail "and again ($after → $again)"

# A restart (reload.sh's SIGUSR1) keeps the master: same pid, same master,
# both clients back.
pid=$(tui_pid)
master=$(pgrep -f "ControlPersist=10m.*-- t$" | head -1)
kill -USR1 "$pid"; sleep 6
[ "$(tui_pid)" = "$pid" ] && kill -0 "$master" 2>/dev/null && pass "a restart keeps the process and the ssh master" || fail "a restart keeps the process and the ssh master"
[ "$(clients | wc -l | tr -d ' ')" = 2 ] && pass "both clients come back after the restart" || fail "both clients after the restart ($(clients | tr '\n' ' '))"

# Quitting takes every client and the master with it.
prefix q
sleep 1
screen | grep -q "EXITED 0" && pass "Ctrl-] q quits" || fail "Ctrl-] q quits"
[ -z "$(clients)" ] && pass "no client is left on the remote server" || fail "clients left: $(clients | tr '\n' ' ')"
left=$(pgrep -f "$RUN/ssh_config" | wc -l | tr -d ' ')
[ "$left" = 0 ] && pass "no ssh process is left" || fail "$left ssh processes left"

[ "$FAILED" = 0 ] && echo "all pass" || echo "$FAILED failed"
exit "$FAILED"
