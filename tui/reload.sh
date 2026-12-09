#!/bin/sh
# Build attache-tui, then restart every running copy of this build in place:
# each one gets SIGUSR1, tidies its terminal as a quit does and execs the new
# binary in the same tab (src/restart.rs). tmux and everything in it keep
# running throughout.
#
# Only a process that is this very binary and has its marker file is
# signalled. A build from before restarting existed has no handler, and
# SIGUSR1's default action would kill it and leave its tab at a prompt; that
# one has to be quit (Ctrl-] q) and started by hand, once.
set -e
cd "$(dirname "$0")"
cargo build --release
BIN="$PWD/target/release/attache-tui"
MARKS="$HOME/.local/state/attache/restartable"
# Where a build from before 2026-12-09 left its marker (issue #51).
OLD_MARKS="$HOME/.cache/attache/restartable"
built_inode=$(stat -f %i "$BIN")

# The inode of the executable a process is running: a fresh build is a new
# file, so this is what tells the new image from the old under one pid.
running_inode() {
    /usr/sbin/lsof -a -p "$1" -d txt -Fin 2>/dev/null | awk -v bin="$BIN" '/^i/{i=substr($0,2)} /^n/{if (substr($0,2)==bin) {print i; exit}}'
}

# A tab closed under attache-tui kills it with SIGHUP, which leaves its marker
# behind; only markers of processes that no longer exist are removed.
for f in "$MARKS"/* "$OLD_MARKS"/*; do
    [ -e "$f" ] || continue
    kill -0 "$(basename "$f")" 2>/dev/null || rm -f "$f"
done

found=0
for pid in $(/usr/bin/pgrep -x attache-tui); do
    cmd=$(/bin/ps -o command= -p "$pid")
    case "$cmd" in "$BIN" | "$BIN "*) ;; *) continue ;; esac
    found=1
    if [ ! -e "$MARKS/$pid" ] && [ ! -e "$OLD_MARKS/$pid" ]; then
        echo "pid $pid: started before restarting existed — quit it (Ctrl-] q) and start $BIN by hand, once"
        continue
    fi
    if [ "$(running_inode "$pid")" = "$built_inode" ]; then
        echo "pid $pid: already running this build"
        continue
    fi
    kill -USR1 "$pid"
    i=0
    while [ $i -lt 50 ]; do
        sleep 0.1
        i=$((i + 1))
        [ -e "$MARKS/$pid" ] && [ "$(running_inode "$pid")" = "$built_inode" ] && break
    done
    if ! kill -0 "$pid" 2>/dev/null; then
        echo "pid $pid: gone after the restart signal — start $BIN by hand"
    elif [ "$(running_inode "$pid")" = "$built_inode" ]; then
        echo "pid $pid: restarted on the new build at $(date '+%H:%M:%S') (built $(stat -f '%Sm' -t '%H:%M:%S' "$BIN"))"
    else
        echo "pid $pid: still on the old build after 5 s"
    fi
done
[ $found = 1 ] || echo "no attache-tui from $BIN is running"
