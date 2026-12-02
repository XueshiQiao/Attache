#!/bin/bash
# HostSetupCheck: HostSetup's first-connection steps against a throwaway sshd
# on a loopback port — its own host key, password login on so the password
# route has something to answer it, run as you (UsePAM no, StrictModes no).
# The ssh wrapper's config points known_hosts and the identity at scratch
# files, so nothing in ~/.ssh is read or written. The sshd is stopped by the
# PID it recorded and the scratch directory is removed on exit.
#
#   Tools/HostSetupCheck/run.sh
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
RUN=$(mktemp -d /tmp/attache-setupcheck.XXXXXX)
cleanup() {
    [ -s "$RUN/sshd.pid" ] && kill "$(cat "$RUN/sshd.pid")" 2>/dev/null
    rm -rf "$RUN"
}
trap cleanup EXIT

swiftc -O -suppress-warnings -default-isolation MainActor -o "$RUN/hostsetupcheck" \
    "$ROOT/Attache/Remote/HostSetup.swift" "$ROOT/Attache/Tmux/TmuxTransport.swift" \
    "$ROOT/Attache/Tmux/TmuxSocket.swift" "$ROOT/Tools/HostSetupCheck/main.swift" || exit 1

PORT=$((30000 + $$ % 20000)); echo $PORT > "$RUN/port"
for k in hostkey clientkey otherkey; do /usr/bin/ssh-keygen -q -t ed25519 -N "" -f "$RUN/$k" -C "$k"; done
: > "$RUN/authorized_keys"
cat > "$RUN/sshd_config" <<CFG
ListenAddress 127.0.0.1
Port $PORT
HostKey $RUN/hostkey
AuthorizedKeysFile $RUN/authorized_keys
PasswordAuthentication yes
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
PidFile $RUN/sshd.pid
CFG
/usr/sbin/sshd -f "$RUN/sshd_config" -E "$RUN/sshd.log" || { echo "sshd did not start"; exit 1; }
for _ in $(seq 1 20); do [ -s "$RUN/sshd.pid" ] && break; sleep 0.2; done

cat > "$RUN/ssh_config" <<CFG
Host t
  HostName 127.0.0.1
  Port $PORT
  User $(id -un)
  IdentityFile $RUN/clientkey
  IdentitiesOnly yes
  IdentityAgent none
  UserKnownHostsFile $RUN/known_hosts
CFG
cat > "$RUN/ssh" <<SH
#!/bin/sh
exec /usr/bin/ssh -F "$RUN/ssh_config" "\$@"
SH
chmod +x "$RUN/ssh"

CHECK_SSH="$RUN/ssh" CHECK_RUN="$RUN" "$RUN/hostsetupcheck"
