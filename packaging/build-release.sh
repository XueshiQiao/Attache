#!/bin/sh
# Builds everything a release hands out, into one archive:
#
#   attache-<version>/tui/darwin-<arch>/attache-tui
#   attache-<version>/dist/darwin-<arch>/attache-host, dist/version.txt
#
# CI runs this on every push and publishes the archive on a `v*` tag; the
# Homebrew formula (homebrew/attache.rb) only downloads it and puts the files
# in place. Nothing is built on a user's computer (the owner, 2026-12-31).
#
# usage: packaging/build-release.sh [folder for the archive, else packaging/out]
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "${1:-$root/packaging/out}"
out=$(cd "${1:-$root/packaging/out}" && pwd)
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/tui/Cargo.toml" | head -1)
name="attache-$version"

"$root/host/build-all.sh"
rm -rf "${out:?}/$name"
mkdir -p "$out/$name/tui"
cp -R "$root/host/dist" "$out/$name/dist"
for pair in aarch64-apple-darwin:darwin-arm64 x86_64-apple-darwin:darwin-x86_64; do
  target=${pair%%:*}
  build=${pair#*:}
  rustup target add "$target" >/dev/null
  (cd "$root/tui" && cargo build --release --locked --target "$target")
  mkdir -p "$out/$name/tui/$build"
  cp "$root/tui/target/$target/release/attache-tui" "$out/$name/tui/$build/attache-tui"
done

tar -C "$out" -czf "$out/$name-macos.tar.gz" "$name"
rm -rf "${out:?}/$name"
tar -tzf "$out/$name-macos.tar.gz"
# What the formula needs.
shasum -a 256 "$out/$name-macos.tar.gz"
