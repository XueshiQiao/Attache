#!/bin/bash
# FilesCheck: the Files tool's non-UI half — the helper's LIST verb and its
# reader, the local listing, the download mirror's layout and state rule,
# uploads and downloads, and the window pin — against a temp directory, a
# throwaway loopback sshd reached with real /usr/bin/ssh, and a throwaway tmux
# server.
#
# The sshd has its own host key and accepts one scratch client key; the ssh
# wrapper's config points known_hosts and the identity at scratch files, so
# nothing in ~/.ssh is read or written. The tmux server is `-L
# attache-filescheck-<pid>` and every command given to it carries `-L` and
# `-f /dev/null`. Both are stopped on exit — the sshd by the PID it recorded —
# and the scratch directory is removed.
#
#   Tools/FilesCheck/run.sh
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
RUN=$(mktemp -d /tmp/attache-filescheck.XXXXXX)
TMUX_BIN=$(command -v tmux || true)
SOCKET="attache-filescheck-$$"
cleanup() {
    [ -s "$RUN/sshd.pid" ] && kill "$(cat "$RUN/sshd.pid")" 2>/dev/null
    [ -n "$TMUX_BIN" ] && "$TMUX_BIN" -L "$SOCKET" -f /dev/null kill-server 2>/dev/null
    rm -rf "$RUN"
}
trap cleanup EXIT

swiftc -O -suppress-warnings -default-isolation MainActor -o "$RUN/filescheck" \
    "$ROOT/Attache/Files/FileListing.swift" "$ROOT/Attache/Files/FileMirror.swift" \
    "$ROOT/Attache/Files/FilesPin.swift" "$ROOT/Attache/Files/FileTransfer.swift" \
    "$ROOT/Attache/Tmux/TmuxCommand.swift" "$ROOT/Attache/Tmux/TmuxTransport.swift" \
    "$ROOT/Attache/Tmux/TmuxSocket.swift" "$ROOT/Attache/Tmux/TmuxLog.swift" \
    "$ROOT/Attache/Tmux/PipeRead.swift" "$ROOT/Attache/Remote/RemoteHelper.swift" \
    "$ROOT/Attache/Remote/RemoteHelperScript.swift" "$ROOT/Tools/FilesCheck/main.swift" || exit 1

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
cat > "$RUN/ssh" <<SH
#!/bin/sh
exec /usr/bin/ssh -F "$RUN/ssh_config" "\$@"
SH
chmod +x "$RUN/ssh"

# An ssh stand-in whose "login shell" prints a banner on standard output
# before the command, the way a .bashrc that echoes does: it drops the
# options and the destination, prints, and runs the joined words through a
# shell the way sshd does.
cat > "$RUN/noisy-ssh" <<'SH'
#!/bin/sh
while [ "$#" -gt 0 ]; do
  case "$1" in --) shift; shift; break ;; -o) shift 2 ;; *) shift ;; esac
done
printf 'Welcome to a chatty host\nATTACHE-FILE-not-the-marker\n'
exec /bin/sh -c "$*"
SH
chmod +x "$RUN/noisy-ssh"

CHECK_SSH="$RUN/ssh" CHECK_NOISY_SSH="$RUN/noisy-ssh" CHECK_RUN="$RUN" \
CHECK_TMUX="$TMUX_BIN" CHECK_TMUX_SOCKET="$SOCKET" "$RUN/filescheck"
