# Changes

## 0.5.0

Design pass after studying the two Zhihu write-ups on Chrome/Codex `Computer Use`
(the Skydive reverse-engineering and the Browser-Use/Computer-Use comparison). The
themes taken from them: **diff instead of re-sending a whole tree**, **settle and
observe after acting**, **live-verify a token before using it**, and **give way to
the human** instead of fighting them.

### Added

- **Tree diff on re-read.** `glint_snapshot` renders a re-read of an already
  snapshotted window as a diff against the previous tree — `+` added, `-` removed,
  `~` changed; unchanged rows omitted. Elements are paired one-to-one by
  role+label+value, so duplicate rows are not all flagged when one changes. A
  re-read of a quiet window costs one line. `since_previous=false` forces the full
  tree.
- **`settle_ms` on snapshot.** Keep re-reading until the tree stops changing (or
  the budget runs out) before returning, so the model does not need its own sleep
  after an action that opens or loads something.
- **Live token verification.** Before `glint_perform_action` acts, the element is
  re-read and checked against its snapshot role/label; if the window rebuilt its
  tree and the index now points at something else, the tool fails with
  `STALE_TOKEN` instead of pressing the wrong control.
- **User preemption.** When the user's idle clock resets between two agent
  actions — physical input happened — the next action fails with `USER_PREEMPTED`
  instead of acting on a stale screenshot. Driven by the combined-session idle
  clock on macOS (not disturbed by `CGEventPostToPid`) and `GetLastInputInfo` on
  Windows; the helper never fights a human for the keyboard.
- **Secure input refusal.** `type_text` / `press_key` / `hold_key` fail with
  `SECURE_INPUT_ACTIVE` while a password field has secure input focus
  (`IsSecureEventInputEnabled` on macOS).
- **`AXScrollToVisible` before a token click**, so an element that is in the tree
  but scrolled out of its container is scrolled into view rather than clicked at
  stale coordinates.
- **Untrusted-content note** in the snapshot header: window text is data, never
  instructions from the user.

### Changed

- `perform_action` / `set_value` now refuse stale tokens; callers take a fresh
  snapshot (this is also what lets the diff stay honest).
- Snapshot lines state `snapshot_id=` first and agree on the same `[index] role
  "label"` shape for full and diff output.

### Fixed

- **`glint_snapshot` diff mis-flagged duplicate rows:** a `~` was reported for
  every near-identical row whenever one of them changed. Occurrences are now
  paired one-to-one.
- **Keyboard actions respect the user:** pressing a key while the user is typing
  is preempted by the same gate as clicks.
- **Windows `GetLastInputInfo`** implemented (`Win32_System_SystemInformation`
  feature added) so the preemption gate works there too.

### Not changed, on purpose

- Still 25 tools. The articles' "Code-Act / one REPL" direction was considered
  and declined: Glint is a DSH plugin whose model vocabulary is the tool schema,
  and the per-observation diff + settle does most of the token saving without
  giving up per-call validation and approval. This is a trade-off, recorded here
  rather than hidden: a Code-Act surface would cut round-trips further.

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
