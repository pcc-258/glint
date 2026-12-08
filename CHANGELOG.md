# Changes

## 0.4.0

The native helper was rewritten in Rust, and now covers both platforms.

### Changed

- **The helper is Rust, not Swift.** One crate, `native-rs/`, with the tool
  dispatch, approval tiers, scopes, snapshot tokens, cursor rasterizer and protocol
  shared verbatim between macOS and Windows. A platform implements one trait.
- **Window capture uses ScreenCaptureKit.** The per-window form of
  `CGWindowListCreateImage` is gone on current systems; `SCScreenshotManager` is
  what the Swift helper used too.
- **The window list is addressed by the authoritative AX window id**
  (`_AXUIElementGetWindow`) rather than by matching frame geometry, with geometry
  kept only as a fallback.
- **Electron and Catalyst trees are requested explicitly.** The two opt-in
  accessibility flags are set before every walk, so those apps stop reporting an
  empty tree.

### Added

- **Windows support in Rust.** UI Automation for the tree, `PostMessage` for input
  (never `SendInput`), `PrintWindow` with `PW_RENDERFULLCONTENT` for capture, and a
  layered click-through window for the pointer. Typechecked against the real Win32
  API and built in CI; not yet run on real hardware.

### Removed

- `native/Sources/` (Swift macOS helper) and `native/Windows/` (the Swift-plus-C++
  attempt that never compiled). Both are in the history if they are ever wanted.

### Migrating

TCC grants survive the rewrite: the bundle id, install path and signing requirement
are unchanged, so there is nothing to re-authorize. Replace the app and relaunch.

## 0.3.0

First public release.

### Added

- **Background computer use.** Operate any macOS window through
  `CGEventPostToPid`, so the user's physical pointer never moves and their
  foreground app keeps focus.
- **Per-app approval.** The first action against an application shows a dialog
  naming it; a refusal is remembered and returns `APP_NOT_AUTHORIZED` instead of
  asking again.
- **Activity badge.** A small "Glint 正在操作" capsule appears at the top-left of
  every window being operated, follows moves and resizes, and fades out after
  eight seconds of inactivity or when the window closes.
- **Scopes.** `glint_scope` restricts the agent to one window or one application.
  Enforced in the native layer: out-of-scope actions fail with `OUT_OF_SCOPE`.
  `glint_scope_windows` lists only in-scope windows, which keeps trees small.
- **A swappable agent pointer.** Five built-in themes (arrow, outline, dot, ring,
  crosshair) plus a custom PNG, changeable live through `glint_cursor_theme` and
  persisted to `cursor.json`. Each theme carries its own hotspot.
- **Window capture that ignores stacking.** ScreenCaptureKit's
  `desktopIndependentWindow` filter captures a window's own pixels even when it is
  occluded, on another Space, or minimized.
- **24 tools** covering observation (snapshot, screenshot, zoom, lists), actions
  (click, drag, scroll, type, keys, AX actions, value setting), lifecycle (launch,
  activate, raise), and configuration (scope, access, cursor).

### Design notes

- The helper is launched through LaunchServices rather than spawned by node. TCC
  attributes Accessibility and Screen Recording to the *responsible* process, so a
  directly spawned binary would make the user grant those permissions to the DSH
  app instead of to Glint.
- The helper is installed to a fixed path and signed ad-hoc with an explicit
  designated requirement naming only the bundle id. Without that requirement, an
  ad-hoc signature's identity is its cdhash, which changes on every build and
  silently invalidates the user's grants.
- No code signing certificate is required, so no password prompts. See
  `scripts/build-native.sh`.
