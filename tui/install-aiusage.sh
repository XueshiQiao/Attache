#!/bin/sh
# Build AIUsageKit's `aiusage` command at the revision the Mac app pins in
# project.yml and install it as ~/.local/bin/aiusage, where the TUI looks for
# it (src/aiusage.rs). One revision for both, so the TUI and the Mac app
# read and write the shared usage cache with the same code.
#
# macOS only: AIUsageKit is Swift on top of CodexBarCore. The first build
# fetches CodexBar and takes a few minutes.
set -e
here=$(cd "$(dirname "$0")" && pwd)
rev=$(awk '/^  AIUsageKit:/{f=1; next} f && /revision:/{print $2; exit}' "$here/../project.yml")
[ -n "$rev" ] || { echo "no AIUsageKit revision in project.yml" >&2; exit 1; }

src="$HOME/.cache/attache/aiusagekit"
if [ -d "$src/.git" ]; then
    /usr/bin/git -C "$src" fetch --quiet origin
else
    mkdir -p "$(dirname "$src")"
    /usr/bin/git clone --quiet https://github.com/XueshiQiao/AIUsageKit.git "$src"
fi
# --force: the clone is this script's own, so nothing in it is worth keeping.
/usr/bin/git -C "$src" -c advice.detachedHead=false checkout --quiet --force "$rev"
(cd "$src" && /usr/bin/swift build -c release --product aiusage)

mkdir -p "$HOME/.local/bin"
# Into place by rename, so a TUI starting it at this moment gets either the
# old file or the new one, never half of one.
cp "$src/.build/release/aiusage" "$HOME/.local/bin/.aiusage.new"
chmod 755 "$HOME/.local/bin/.aiusage.new"
mv -f "$HOME/.local/bin/.aiusage.new" "$HOME/.local/bin/aiusage"
echo "installed ~/.local/bin/aiusage from AIUsageKit $rev"
