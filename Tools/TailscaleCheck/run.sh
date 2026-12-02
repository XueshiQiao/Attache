#!/bin/bash
# TailscaleCheck: the embedded Tailscale node, end to end, on this Mac only.
#
#   control    libtailscale's test control server + DERP + STUN on 127.0.0.1
#   sshd       a throwaway sshd on a loopback port: its own host key, one
#              test client key, run as you (UsePAM no, StrictModes no)
#   fakehost   a tsnet node standing in for the owner's computer, forwarding
#              its tailnet port 22 to that sshd
#   check      the app's EmbeddedTailscale + TailscaleBridge as they ship,
#              with the app's attache-ts-proxy beside it, driving /usr/bin/ssh
#
# No auth key, nothing on the real tailnet, nothing in ~/.ssh. Every process
# is stopped by the PID recorded when it started, and the scratch directory
# this script made is removed on exit.
#
# Needs Vendor/TailscaleKit (Scripts/build-tailscalekit.sh) and Go, for the
# test control server. Run from anywhere:  Tools/TailscaleCheck/run.sh
#
#   --real  the same checks on the real tailnet instead: Tailscale's control
#           server, and this Mac's own tailnet address as the far end (the
#           Tailscale app on this Mac hands a connection to its address on
#           to the same local port, where the throwaway sshd is). The node
#           is named attache-check and keeps its login in
#           ~/.local/state/attache/tailscale-check, so the auth key in
#           ~/.local/state/attache/tailscale-test-authkey is spent once.
#           Needs the Tailscale app running here, in any mode.
set -u
REAL=0; [ "${1:-}" = "--real" ] && REAL=1
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
FW="$ROOT/Vendor/TailscaleKit"
[ -d "$FW/TailscaleKit.framework" ] || { echo "run Scripts/build-tailscalekit.sh first"; exit 2; }

# /tmp, not $TMPDIR: the bridge socket and the ssh ControlPath live in here,
# and macOS caps a socket path at 104 bytes.
RUN=$(mktemp -d /tmp/attache-tscheck.XXXXXX)
PIDS=()
cleanup() {
    for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done
    sleep 1
    for p in "${PIDS[@]}"; do kill -0 "$p" 2>/dev/null && kill -9 "$p" 2>/dev/null; done
    rm -rf "$RUN"
}
trap cleanup EXIT
wait_for() { for _ in $(seq 1 120); do grep -q "$1" "$2" 2>/dev/null && return 0; sleep 0.5; done; return 1; }

echo "building"
(cd "$ROOT/Vendor/libtailscale/tstestcontrol" && make -s all) || exit 1
mkdir -p "$RUN/bin"
clang -O -o "$RUN/bin/control" "$ROOT/Tools/TailscaleCheck/control.c" \
    "$ROOT/Vendor/libtailscale/tstestcontrol/libtstestcontrol.a" \
    -framework CoreFoundation -framework Security -framework SystemConfiguration -framework IOKit -lresolv || exit 1
SWIFT_FW=(-F "$FW" -framework TailscaleKit -Xlinker -rpath -Xlinker "$FW")
swiftc -O -suppress-warnings "${SWIFT_FW[@]}" -o "$RUN/bin/fakehost" "$ROOT/Tools/TailscaleCheck/fakehost.swift" || exit 1
swiftc -O -o "$RUN/bin/attache-ts-proxy" "$ROOT/TailscaleProxy/main.swift" || exit 1
swiftc -O -suppress-warnings -default-isolation MainActor "${SWIFT_FW[@]}" -o "$RUN/bin/tailscalecheck" \
    "$ROOT/Attache/Tailscale/EmbeddedTailscale.swift" "$ROOT/Attache/Tailscale/TailscaleBridge.swift" \
    "$ROOT/Attache/Tmux/TmuxTransport.swift" "$ROOT/Attache/Tmux/TmuxSocket.swift" \
    "$ROOT/Tools/TailscaleCheck/main.swift" || exit 1

if [ $REAL -eq 0 ]; then
    "$RUN/bin/control" > "$RUN/control.out" 2> "$RUN/control.err" & PIDS+=($!)
    wait_for http "$RUN/control.out" || { echo "control server did not start"; exit 1; }
    export ATTACHE_TAILSCALE_CONTROL_URL CONTROL_URL
    CONTROL_URL=$(head -1 "$RUN/control.out")
    ATTACHE_TAILSCALE_CONTROL_URL=$CONTROL_URL
fi

SSHD_PORT=$((20000 + $$ % 20000))
/usr/bin/ssh-keygen -q -t ed25519 -N "" -f "$RUN/hostkey" -C tscheck-host
/usr/bin/ssh-keygen -q -t ed25519 -N "" -f "$RUN/clientkey" -C tscheck-client
cp "$RUN/clientkey.pub" "$RUN/authorized_keys"
cat > "$RUN/sshd_config" <<CFG
ListenAddress 127.0.0.1
# A MagicDNS name resolves to the IPv6 address first, and the Tailscale app
# hands that on to ::1.
ListenAddress ::1
Port $SSHD_PORT
HostKey $RUN/hostkey
AuthorizedKeysFile $RUN/authorized_keys
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
PidFile $RUN/sshd.pid
CFG
/usr/sbin/sshd -D -e -f "$RUN/sshd_config" 2> "$RUN/sshd.err" & PIDS+=($!)

if [ $REAL -eq 0 ]; then
    FWD_PORT=$SSHD_PORT "$RUN/bin/fakehost" "$RUN/hoststate" "$RUN/host.ip" 2> "$RUN/fakehost.err" & PIDS+=($!)
    wait_for ready "$RUN/fakehost.err" || { echo "fakehost did not come up"; tail -3 "$RUN/fakehost.err"; exit 1; }
    FAR_PORT=22
    STATE="$RUN/appstate"
else
    TS=$(command -v tailscale || echo /opt/homebrew/bin/tailscale)
    "$TS" ip -4 2>/dev/null | head -1 > "$RUN/host.ip"
    [ -s "$RUN/host.ip" ] || { echo "no tailnet address for this Mac: is the Tailscale app running?"; exit 1; }
    FAR_PORT=$SSHD_PORT
    STATE="$HOME/.local/state/attache/tailscale-check"
    export ATTACHE_TAILSCALE_HOSTNAME=attache-check
    export CHECK_REAL=1 CHECK_AUTHKEY_FILE="$HOME/.local/state/attache/tailscale-test-authkey"
fi

cat > "$RUN/ssh_config" <<CFG
Host *
  User $(id -un)
  IdentityFile $RUN/clientkey
  IdentitiesOnly yes
  IdentityAgent none
  UserKnownHostsFile $RUN/known_hosts
  StrictHostKeyChecking accept-new
  Port $FAR_PORT
CFG
cat > "$RUN/bin/ssh" <<SH
#!/bin/sh
exec /usr/bin/ssh -F "$RUN/ssh_config" "\$@"
SH
chmod +x "$RUN/bin/ssh"

# Set the way a shell profile sets it; the check must start without it.
SSLKEYLOGFILE="$RUN/keylog" \
CHECK_HOST=$(cat "$RUN/host.ip") CHECK_SSH="$RUN/bin/ssh" CHECK_RUN="$RUN" \
ATTACHE_TAILSCALE_STATE="$STATE" \
    "$RUN/bin/tailscalecheck" 2> "$RUN/check.err"
status=$?
[ $status -eq 0 ] || { echo "--- check stderr (last lines):"; tail -5 "$RUN/check.err"; }
exit $status
