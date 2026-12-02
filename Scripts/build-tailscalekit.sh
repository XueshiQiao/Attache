#!/bin/bash
# Builds TailscaleKit.framework from the pinned Vendor/libtailscale submodule
# into Vendor/TailscaleKit/, the way the app needs it rather than the way
# upstream's `make macos` builds it:
#
#   - both architectures, because the release build is ARCHS="arm64 x86_64"
#     and upstream builds the c-archive for the local machine only;
#   - macOS 14.0, the app's deployment target, where upstream's project says
#     15.6 and the linker would warn on every build and the app would not
#     load the framework on 14.
#
# Needs Go (brew install go) and Xcode. Skips the work when the submodule
# commit and this script are unchanged since the last build.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SRC="$ROOT/Vendor/libtailscale"
OUT="$ROOT/Vendor/TailscaleKit"
MIN=14.0

[ -f "$SRC/tailscale.go" ] || { echo "Vendor/libtailscale is empty: git submodule update --init --recursive" >&2; exit 1; }
GO=$(command -v go || true)
[ -n "$GO" ] || { echo "Go is needed to build TailscaleKit (brew install go)" >&2; exit 1; }

stamp="$(git -C "$SRC" rev-parse HEAD) $(shasum -a 256 "$0" | cut -d' ' -f1)"
if [ -f "$OUT/.stamp" ] && [ "$(cat "$OUT/.stamp")" = "$stamp" ] && [ -d "$OUT/TailscaleKit.framework" ]; then
    echo "TailscaleKit is up to date"
    exit 0
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/tailscalekit.XXXXXX")
trap 'rm -rf "$work"' EXIT

for arch in arm64 amd64; do
    clang_arch=$arch; [ "$arch" = amd64 ] && clang_arch=x86_64
    echo "libtailscale.a for $arch"
    (cd "$SRC" && CGO_ENABLED=1 GOOS=darwin GOARCH=$arch \
        CC="clang -arch $clang_arch -mmacosx-version-min=$MIN" \
        CGO_CFLAGS="-mmacosx-version-min=$MIN" CGO_LDFLAGS="-mmacosx-version-min=$MIN" \
        "$GO" build -trimpath -buildmode=c-archive -o "$work/$arch/libtailscale.a")
done
# The framework project links $(SRCROOT)/../libtailscale.a, which upstream's
# .gitignore already covers, so the submodule stays clean.
lipo -create "$work/arm64/libtailscale.a" "$work/amd64/libtailscale.a" -output "$SRC/libtailscale.a"

echo "TailscaleKit.framework (arm64 + x86_64, macOS $MIN)"
xcodebuild build -project "$SRC/swift/TailscaleKit.xcodeproj" -scheme "TailscaleKit (macOS)" \
    -configuration Release -derivedDataPath "$work/dd" -destination 'generic/platform=macOS' \
    ARCHS="arm64 x86_64" ONLY_ACTIVE_ARCH=NO MACOSX_DEPLOYMENT_TARGET=$MIN \
    CODE_SIGNING_ALLOWED=NO -quiet

mkdir -p "$OUT"
rm -rf "$OUT/TailscaleKit.framework"
cp -R "$work/dd/Build/Products/Release/TailscaleKit.framework" "$OUT/"
echo "$stamp" > "$OUT/.stamp"
echo "built $OUT/TailscaleKit.framework"
