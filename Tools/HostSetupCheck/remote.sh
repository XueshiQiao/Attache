#!/bin/bash
# HostSetupCheck, first-connection half: from another Mac, reach this one
# for the first time through the Attaché running there and its embedded
# Tailscale, and walk HostSetup's steps over that real path.
#
#   Tools/HostSetupCheck/remote.sh <ssh name of the other Mac>
#
# Needs, on the other Mac: Attaché running with Settings → Tailscale on, and
# a key this Mac's sshd already accepts (~/.ssh/id_ed25519), which is used
# read-only for the last step. Needs, here: the Tailscale app, for this Mac's
# tailnet name, and Remote Login on. The other Mac's ~/.ssh is not written:
# known_hosts and the new key are scratch files, removed afterwards. The
# tailnet name travels in a variable and is never printed.
set -u
OTHER=${1:?usage: remote.sh <ssh name of the other Mac>}
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BUILD=$(mktemp -d /tmp/attache-firstconnect.XXXXXX)
trap 'rm -rf "$BUILD"' EXIT

swiftc -O -suppress-warnings -default-isolation MainActor -target arm64-apple-macos14 -o "$BUILD/firstconnect" \
    "$ROOT/Attache/Remote/HostSetup.swift" "$ROOT/Attache/Tmux/TmuxTransport.swift" \
    "$ROOT/Attache/Tmux/TmuxSocket.swift" "$ROOT/Tools/HostSetupCheck/FirstConnect/main.swift" || exit 1

TS=$(command -v tailscale || echo /opt/homebrew/bin/tailscale)
NAME=$("$TS" status --json 2>/dev/null | /usr/bin/python3 -c 'import json,sys; print(json.load(sys.stdin)["Self"]["DNSName"].rstrip("."))')
[ -n "$NAME" ] || { echo "no tailnet name for this Mac: is the Tailscale app running?"; exit 1; }
DEST="$(id -un)@$NAME"
FPS=$(for f in /etc/ssh/ssh_host_*_key.pub; do /usr/bin/ssh-keygen -lf "$f" | awk '{print $2}'; done)

REMOTE_DIR=$(ssh -o BatchMode=yes "$OTHER" 'mktemp -d /tmp/attache-firstconnect.XXXXXX') || exit 1
scp -q -o BatchMode=yes "$BUILD/firstconnect" "$OTHER:$REMOTE_DIR/firstconnect" || exit 1

# Everything below runs on the other Mac. The two values arrive as the first
# two lines of stdin, not in argv, so they are in no process list there.
{
printf '%s\n' "$DEST"
printf '%s\n' "$FPS" | paste -sd, -
cat <<'REMOTE'
set -u
trap 'rm -rf "$S"' EXIT
FPS=$(printf '%s' "$FPS" | tr , '\n')
APP=$(for p in $(pgrep -x Attache); do ps -o comm= -p "$p"; done | head -1)
[ -n "$APP" ] || { echo "Attaché is not running on this Mac"; exit 1; }
HELPER="$(dirname "$APP")/attache-ts-proxy"
SOCK="$HOME/.local/state/attache/tailscale/proxy.sock"
[ -x "$HELPER" ] && [ -S "$SOCK" ] || { echo "Attaché here has no Tailscale bridge: turn it on in Settings → Tailscale"; exit 1; }
for which in new existing; do
    key="$S/id_ed25519"; [ $which = existing ] && key="$HOME/.ssh/id_ed25519"
    cat > "$S/config-$which" <<CFG
Host *
  IdentityFile $key
  IdentitiesOnly yes
  IdentityAgent none
  UserKnownHostsFile $S/known_hosts
CFG
    printf '#!/bin/sh\nexec /usr/bin/ssh -F "%s" "$@"\n' "$S/config-$which" > "$S/ssh-$which"
    chmod +x "$S/ssh-$which"
done
CHECK_DEST="$DEST" CHECK_PROXY="'$HELPER' '$SOCK' %h %p" CHECK_SCRATCH="$S" CHECK_FPS="$FPS" "$S/firstconnect"
REMOTE
} | ssh -o BatchMode=yes "$OTHER" "export S='$REMOTE_DIR'; IFS= read -r DEST; IFS= read -r FPS; export DEST FPS; exec /bin/bash -s"
