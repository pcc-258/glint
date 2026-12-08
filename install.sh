#!/bin/bash
# One-line installer for Glint.
#
#   curl -fsSL https://raw.githubusercontent.com/pcc-258/glint/main/install.sh | bash
#
# What it does, in order:
#   1. Verify this is macOS 14+ with Node 20+ and a DSH install.
#   2. Fetch the plugin into ~/.dsh/local-plugins/glint.
#   3. Install the native helper (prebuilt binary, not a compile).
#   4. Register the plugin in the user's DSH profile.
#   5. Open the two permission panes.
#
# Reversible: `install.sh --uninstall` removes the profile entry, the helper app,
# and the local checkout.
set -euo pipefail

REPO="pcc-258/glint"
REF="${GLINT_REF:-main}"
DSH_HOME="${DSH_HOME:-$HOME/.dsh}"
PLUGIN_DIR="$DSH_HOME/local-plugins/glint"
PROFILE="${GLINT_PROFILE:-desktop}"
APP="/Applications/Glint.app"

bold() { printf '\033[1m%s\033[0m\n' "$*"; }
info() { printf '  %s\n' "$*"; }
die() { printf '\033[31mError:\033[0m %s\n' "$*" >&2; exit 1; }

# ---- prerequisites ---------------------------------------------------------

[ "$(uname -s)" = "Darwin" ] || die "Glint is macOS only."

OS_MAJOR="$(sw_vers -productVersion | cut -d. -f1)"
[ "$OS_MAJOR" -ge 14 ] || die "Glint needs macOS 14 or newer (found $(sw_vers -productVersion)).
It uses ScreenCaptureKit's SCScreenshotManager, which does not exist on older releases."

command -v git >/dev/null || die "git is required."
command -v node >/dev/null || die "Node 20+ is required. Install it from https://nodejs.org"

NODE_MAJOR="$(node -p 'process.versions.node.split(".")[0]')"
[ "$NODE_MAJOR" -ge 20 ] || die "Node 20+ is required (found $(node -v))."

[ -d "$DSH_HOME" ] || die "No DeepSeek Harness home at $DSH_HOME.
Install DeepSeek Harness first, or set DSH_HOME."

# ---- uninstall -------------------------------------------------------------

if [ "${1:-}" = "--uninstall" ]; then
  bold "Uninstalling Glint"
  if [ -f "$PLUGIN_DIR/scripts/install-profile.mjs" ]; then
    ( cd "$PLUGIN_DIR" && node scripts/install-profile.mjs --uninstall --profile "$PROFILE" ) || true
  fi
  rm -rf "$PLUGIN_DIR"
  info "removed $PLUGIN_DIR"
  pkill -x Glint 2>/dev/null || true
  rm -rf "$APP"
  info "removed $APP"
  bold "Done."
  info "Restart DeepSeek Harness. macOS may keep a stale permission entry for"
  info "\"Glint\" in System Settings; remove it with the minus button if it bothers you."
  exit 0
fi

bold "Installing Glint (computer use for macOS agents)"
info "repo:    https://github.com/$REPO @ $REF"
info "profile: $PROFILE"

# ---- 1. fetch the plugin ---------------------------------------------------

bold "1/5  Fetching the plugin"
mkdir -p "$(dirname "$PLUGIN_DIR")"
if [ -d "$PLUGIN_DIR/.git" ]; then
  git -C "$PLUGIN_DIR" fetch --quiet --depth 1 origin "$REF"
  git -C "$PLUGIN_DIR" checkout --quiet FETCH_HEAD
  info "updated existing checkout"
else
  rm -rf "$PLUGIN_DIR"
  git clone --quiet --depth 1 --branch "$REF" "https://github.com/$REPO.git" "$PLUGIN_DIR" \
    || die "could not clone https://github.com/$REPO"
  info "cloned into $PLUGIN_DIR"
fi

# ---- 2. native helper ------------------------------------------------------

bold "2/5  Installing the native helper"
# Prefers a signed prebuilt bundle from the release; compiles only if none fits.
node "$PLUGIN_DIR/scripts/install-helper.mjs" || die "helper installation failed"

# ---- 3. register in the profile -------------------------------------------

bold "3/5  Registering the plugin with DSH"
node "$PLUGIN_DIR/scripts/install-profile.mjs" --profile "$PROFILE" || die "profile registration failed"

# Link the package into the profile so Node can resolve it.
DHS_NODE="$DSH_HOME/dsh-runtimes/dsh-primary-runtime/dependencies/node/bin/node"
DHS_PNPM="$DSH_HOME/dsh-runtimes/dsh-primary-runtime/dependencies/pnpm/bin/pnpm.cjs"
if [ -x "$DHS_NODE" ] && [ -f "$DHS_PNPM" ]; then
  ( cd "$DSH_HOME/profiles/$PROFILE" && "$DHS_NODE" "$DHS_PNPM" install --offline >/dev/null 2>&1 ) \
    && info "linked into the profile" \
    || info "note: could not link automatically; DSH will resolve it on next boot"
fi

# ---- 4. permissions --------------------------------------------------------

bold "4/5  Requesting macOS permissions"
( cd "$PLUGIN_DIR" && node scripts/request-permissions.mjs ) || true

# ---- 5. done ---------------------------------------------------------------

bold "5/5  Almost there"
cat <<EOF

  One manual step remains, because macOS requires a human to grant these:

    System Settings › Privacy & Security › Accessibility                    → enable "Glint"
    System Settings › Privacy & Security › Screen & System Audio Recording  → enable "Glint"

  Then confirm both are live and verify the install:

    cd $PLUGIN_DIR && npm run permissions -- --restart
    cd $PLUGIN_DIR && npm run smoke

  Restart DeepSeek Harness to mount the plugin.

  Docs:      https://github.com/$REPO
  Uninstall: curl -fsSL https://raw.githubusercontent.com/$REPO/main/install.sh | bash -s -- --uninstall
EOF
