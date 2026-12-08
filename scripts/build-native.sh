#!/bin/bash
# Build the Glint native helper from source.
#
# Used by contributors and by CI. End users normally use `npm run setup`, which
# downloads a prebuilt, pre-signed bundle from GitHub Releases and only falls
# back to this script when no matching artifact exists.
#
# Two decisions in here keep users out of the loop:
#
# 1. **Stable install path.** macOS keys Accessibility and Screen Recording grants
#    to an app's identity *and* location, so the bundle is installed once to
#    /Applications/Glint.app and updated in place from then on.
#
# 2. **Stable designated requirement, no certificate.** An ad-hoc signature's
#    default requirement is just its cdhash, which changes on every rebuild and
#    silently invalidates the user's grants. Signing ad-hoc with an explicit
#    `identifier` requirement pins them to the bundle id, so rebuilds preserve
#    them — with no certificate to create, trust, or unlock, and no password.
#
#   ./scripts/build-native.sh               build + install to /Applications
#   ./scripts/build-native.sh --no-install  build only (into native/bin)
#   ./scripts/build-native.sh --no-sign     build only, skip signing (CI artifacts
#                                           are signed at packaging time instead)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NATIVE="$ROOT/native"
BUILD="$NATIVE/.build"
APP_NAME="Glint"
BUNDLE_ID="com.local.dsh.computer-use"
EXECUTABLE="Glint"
INSTALL_DIR="${DSH_CU_INSTALL_DIR:-/Applications}"
DO_INSTALL=1
DO_SIGN=1
for arg in "$@"; do
  case "$arg" in
    --no-install) DO_INSTALL=0 ;;
    --no-sign) DO_SIGN=0 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

mkdir -p "$BUILD"

# Compiler output goes here; the caller may reuse it.
STAGE="${DSH_CU_STAGE:-$BUILD/$APP_NAME.app}"

if [ "${DSH_CU_SKIP_COMPILE:-0}" != "1" ]; then
  ARCH="$(uname -m)"
  if [ "$ARCH" = "x86_64" ]; then TARGET="x86_64-apple-macosx14.0"; else TARGET="arm64-apple-macosx14.0"; fi

  echo "==> compiling ($TARGET)"
  swiftc \
    -O -whole-module-optimization \
    -target "$TARGET" \
    -framework Cocoa -framework CoreGraphics -framework ApplicationServices \
    -framework ScreenCaptureKit -framework QuartzCore -framework ImageIO -framework UniformTypeIdentifiers \
    -o "$BUILD/$EXECUTABLE" \
    $(ls "$NATIVE"/Sources/*.swift "$NATIVE"/Contract/*.swift)

  echo "==> staging $APP_NAME.app"
  rm -rf "$STAGE"
  mkdir -p "$STAGE/Contents/MacOS" "$STAGE/Contents/Resources"
  cp "$BUILD/$EXECUTABLE" "$STAGE/Contents/MacOS/$EXECUTABLE"
  cp "$NATIVE/Info.plist" "$STAGE/Contents/Info.plist"
else
  echo "==> reusing staged bundle at $STAGE"
fi

if [ "$DO_SIGN" = "1" ]; then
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
fi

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
  echo "    requirement: =designated => identifier \"$BUNDLE_ID\""
else
  echo "==> built only (no install)"
fi
