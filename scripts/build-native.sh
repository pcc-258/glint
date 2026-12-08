#!/bin/bash
# Build and install the Glint native helper.
#
# Two decisions here exist to keep the user out of the loop:
#
# 1. **Stable install path.** macOS keys Accessibility and Screen Recording grants
#    to an app's identity *and* location, so the bundle is installed once to
#    /Applications/Glint.app and updated in place from then on.
#
# 2. **Stable designated requirement, no certificate.** An ad-hoc signature's
#    default designated requirement is just its cdhash, which changes on every
#    rebuild and silently invalidates the user's grants. Signing ad-hoc with an
#    explicit `identifier` requirement pins grants to the bundle id instead, so
#    rebuilds preserve them — with no certificate to create, trust, or unlock, and
#    therefore no password prompts.
#
#   ./scripts/build-native.sh               build + install to /Applications
#   ./scripts/build-native.sh --no-install  build only (into native/bin)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NATIVE="$ROOT/native"
BUILD="$NATIVE/.build"
APP_NAME="Glint"
BUNDLE_ID="com.local.dsh.computer-use"
EXECUTABLE="Glint"
INSTALL_DIR="${DSH_CU_INSTALL_DIR:-/Applications}"
DO_INSTALL=1
for arg in "$@"; do
  [ "$arg" = "--no-install" ] && DO_INSTALL=0
done

mkdir -p "$BUILD"

ARCH="$(uname -m)"
if [ "$ARCH" = "x86_64" ]; then TARGET="x86_64-apple-macosx14.0"; else TARGET="arm64-apple-macosx14.0"; fi

echo "==> compiling ($TARGET)"
swiftc \
  -O -whole-module-optimization \
  -target "$TARGET" \
  -framework Cocoa -framework CoreGraphics -framework ApplicationServices \
  -framework ScreenCaptureKit -framework QuartzCore -framework ImageIO -framework UniformTypeIdentifiers \
  -o "$BUILD/$EXECUTABLE" \
  "$NATIVE"/Sources/*.swift

STAGE="$BUILD/$APP_NAME.app"
echo "==> staging $APP_NAME.app"
rm -rf "$STAGE"
mkdir -p "$STAGE/Contents/MacOS" "$STAGE/Contents/Resources"
cp "$BUILD/$EXECUTABLE" "$STAGE/Contents/MacOS/$EXECUTABLE"
cp "$NATIVE/Info.plist" "$STAGE/Contents/Info.plist"

# The requirement names only the bundle id, so it survives any rebuild, any
# compiler version, and any change to the binary's bytes.
REQUIREMENT="=designated => identifier \"$BUNDLE_ID\""

echo "==> signing (ad-hoc, stable designated requirement)"
/usr/bin/codesign --force --sign - \
  --identifier "$BUNDLE_ID" \
  --requirements "$REQUIREMENT" \
  --entitlements "$NATIVE/entitlements.plist" \
  --options runtime \
  --timestamp=none \
  "$STAGE"

mkdir -p "$NATIVE/bin"
rm -rf "$NATIVE/bin/$APP_NAME.app"
cp -R "$STAGE" "$NATIVE/bin/$APP_NAME.app"
chmod +x "$NATIVE/bin/$APP_NAME.app/Contents/MacOS/$EXECUTABLE"

if [ "$DO_INSTALL" = "1" ]; then
  TARGET_APP="$INSTALL_DIR/$APP_NAME.app"
  echo "==> installing to $TARGET_APP"
  # Quit the running instance before replacing the bundle it runs from.
  pkill -x "$EXECUTABLE" 2>/dev/null || true
  sleep 0.3
  rm -rf "$TARGET_APP"
  cp -R "$STAGE" "$TARGET_APP"
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister \
    -f "$TARGET_APP" >/dev/null 2>&1 || true
  echo "==> installed"
  echo "    app:     $TARGET_APP"
  echo "    requirement: $REQUIREMENT"
else
  echo "==> built only (no install)"
fi
