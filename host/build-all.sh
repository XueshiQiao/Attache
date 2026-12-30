#!/bin/sh
# Builds attache-host for every host the TUI installs it on, into
# dist/<os>-<arch>/attache-host, named the way `uname -s` and `uname -m`
# say them (lowercased), so a client picks the build from one `uname -sm`.
set -eu
cd "$(dirname "$0")"
builds="
  aarch64-apple-darwin:darwin-arm64
  x86_64-apple-darwin:darwin-x86_64
"
# Linux is paused (the owner, 2026-12-31): it has never been tested there, so
# it is not handed out. To bring it back, uncomment these. The builds are
# static (musl) and need nothing but Rust; see .cargo/config.toml.
# builds="$builds
#   aarch64-unknown-linux-musl:linux-aarch64
#   x86_64-unknown-linux-musl:linux-x86_64
# "
# One left from before would be installed as the version written below.
rm -rf dist/linux-aarch64 dist/linux-x86_64
for pair in $builds; do
  target=${pair%%:*}
  name=${pair#*:}
  rustup target add "$target" >/dev/null
  cargo build --release --target "$target"
  mkdir -p "dist/$name"
  cp "target/$target/release/attache-host" "dist/$name/attache-host"
done
# The version the builds are, beside them: the TUI installs only over an
# older one.
sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1 > dist/version.txt
ls -l dist/*/attache-host dist/version.txt
