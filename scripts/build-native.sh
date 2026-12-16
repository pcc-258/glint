#!/bin/bash
# Build the Glint native helper from Rust source.
#
# Used by contributors and by CI. End users normally use `npm run setup`, which
# downloads a prebuilt, pre-signed bundle from GitHub Releases and only falls back
# to this script when no matching artifact exists.
#
# Three decisions in here keep users out of the loop:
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
# 3. **One binary, both architectures.** cargo cross-compiles the two slices and
#    `lipo` joins them, so a downloaded artifact runs on either kind of Mac.
#
#   ./scripts/build-native.sh               build + install to /Applications
#   ./scripts/build-native.sh --no-install  build only (into native/bin)
#   ./scripts/build-native.sh --no-sign     build only, skip signing (CI artifacts
#                                           are signed at packaging time instead)
#   ./scripts/build-native.sh --universal   build a fat binary (CI release job)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CRATE="$ROOT/native-rs"
NATIVE="$ROOT/native"
BUILD="$NATIVE/.build"
APP_NAME="Glint"
BUNDLE_ID="com.local.dsh.computer-use"
EXECUTABLE="Glint"
INSTALL_DIR="${DSH_CU_INSTALL_DIR:-/Applications}"
DO_INSTALL=1
DO_SIGN=1
UNIVERSAL=0
for arg in "$@"; do
  case "$arg" in
    --no-install) DO_INSTALL=0 ;;
    --no-sign) DO_SIGN=0 ;;
    --universal) UNIVERSAL=1 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

mkdir -p "$BUILD"
STAGE="${DSH_CU_STAGE:-$BUILD/$APP_NAME.app}"

if [ "${DSH_CU_SKIP_COMPILE:-0}" != "1" ]; then
  export PATH="$HOME/.cargo/bin:$PATH"
  # Cargo must not pick up a workspace, and the profile is release because this
  # binary is what a user installs: LTO and a single codegen unit are configured
  # in Cargo.toml's release profile.
  echo "==> compiling (cargo, release)"
  if [ "$UNIVERSAL" = "1" ]; then
    rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null 2>&1 || true
    ( cd "$CRATE" && cargo build --release --target aarch64-apple-darwin )
    ( cd "$CRATE" && cargo build --release --target x86_64-apple-darwin )
    echo "==> joining architecture slices (lipo)"
    lipo -create \
      "$CRATE/target/aarch64-apple-darwin/release/glint-native" \
      "$CRATE/target/x86_64-apple-darwin/release/glint-native" \
      -output "$BUILD/$EXECUTABLE"
  else
    ( cd "$CRATE" && cargo build --release )
    cp "$CRATE/target/release/glint-native" "$BUILD/$EXECUTABLE"
  fi

  echo "==> staging $APP_NAME.app"
  rm -rf "$STAGE"
  mkdir -p "$STAGE/Contents/MacOS" "$STAGE/Contents/Resources"
  cp "$BUILD/$EXECUTABLE" "$STAGE/Contents/MacOS/$EXECUTABLE"
  cp "$NATIVE/Info.plist" "$STAGE/Contents/Info.plist"
  # The bundle version must match the plugin version (package.json), so the
  # installer can tell an old installed helper from a current one and replace
  # it after an upgrade instead of silently keeping a stale helper.
  VERSION="$(node -p "require('$ROOT/package.json').version" 2>/dev/null || echo '0.0.0')"
  PLIST="$STAGE/Contents/Info.plist"
  /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$PLIST" 2>/dev/null \
    || /usr/libexec/PlistBuddy -c "Add :CFBundleShortVersionString string $VERSION" "$PLIST"
  /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $VERSION" "$PLIST" 2>/dev/null \
    || /usr/libexec/PlistBuddy -c "Add :CFBundleVersion string $VERSION" "$PLIST"
  chmod +x "$STAGE/Contents/MacOS/$EXECUTABLE"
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
  # The install directory may not exist yet (a fresh machine, or a test install
  # under /tmp pointed at by DSH_CU_INSTALL_DIR).
  mkdir -p "$INSTALL_DIR"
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
