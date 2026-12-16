# Changes

## 0.7.2

Productization pass: make installs upgradeable and the demo safe to run on a
real machine.

### Fixed

- **`npm run demo` could type into an existing TextEdit document.** The demo
  launched TextEdit, pressed cmd+n, then picked "the first sizeable window" —
  which, when TextEdit already had a document open, was that user document. It
  typed the marker into it and pressed cmd+w, and the save prompt could write
  the change back. The demo now creates a private temp file with a unique name,
  opens only that file, verifies the text area holds the demo's own initial
  text before typing, and closes via the window's AX close button + the sheet's
  discard button. It never touches any other document, and it removes its temp
  folder only after the window is confirmed closed.
- **Upgrades kept the old helper.** `install-helper.mjs` decided "already
  installed" purely from the code-signature requirement, so after a plugin
  upgrade a correctly signed but older `/Applications/Glint.app` never got
  replaced. The bundle now carries its real version (`CFBundleShortVersionString`
  / `CFBundleVersion` stamped from `package.json` at build and release time —
  it was hard-coded `0.1.0`), and the installer compares that version with the
  plugin's, replacing the helper when it differs.
- **No way to tell which helper build is running.** `permissions` and the socket
  info file now report `helper_version` (the crate version), so a host or a
  user can check the installed helper against the plugin.
- **Stale protocol notes.** `native/README.md` still said only `permissions`
  and `cursor_state` bypass the request queue (connections are concurrent and
  all actions share one gate) and that `access_grant` "always shows the dialog"
  (it records a grant on an explicit call; the dialog belongs to
  `authorize_app`). `CONTRIBUTING.md` / `SECURITY.md` named the old Swift
  symbols. `native-rs/README.md` test count updated.

## 0.7.1

A correctness pass over what 0.7.0 exposed: token actions that skipped live
verification, a crop that failed on any rectangle touching the top edge, and
an advertised `frontmost` flag that did not exist.

### Added

- **Real `frontmost` flag.** `glint_list_apps` promised a frontmost flag in its
  description but never returned one. Running apps now carry `frontmost: true`
  for the app in front (macOS `NSWorkspace.frontmostApplication`, Windows
  `GetForegroundWindow`); installed-but-not-running apps carry `false`.
- **`verify_token_live` shared by every token-addressed action.** `click`,
  `mouse_move`, `drag`, `scroll`, `type_text`, `perform_action` and `set_value`
  now all re-read the live element and fail with `STALE_TOKEN` if its role or
  label changed; previously only `perform_action` did, and the others trusted
  the snapshot's stored frame. The live frame is returned, so a control that
  moved (animation, scroll) is addressed where it is now.

### Fixed

- **`glint_zoom` failed on any region touching the top edge.** `CGImageCreateWithImageInRect`
  was declared with `*const CGRect` instead of a by-value `CGRect`. On arm64 a
  four-double struct travels in vector registers, so the callee read garbage and
  returned NULL whenever `y1 = 0` — exactly what the default (omit `x1..y2`)
  produced. The FFI now passes the rect by value; every probe rectangle
  (full window, y=0, x=0, small) crops correctly.
- **`glint_zoom` defaults used points instead of screenshot pixels.** With the
  schema saying coordinates are pixels, an omitted right/bottom edge defaulted
  to the window's point size, cropping only the top-left quadrant on a 2x
  display. Defaults are now `window.width * scale`; the response carries
  `scale`.
- **`glint_mouse_move` ignored an `element_token`.** It checked only for `x`
  and re-centred the cursor when `x` was absent, so a token-addressed move
  parked at the window centre. A token now goes through `resolve_target`.
- **A `query`-filtered snapshot replaced the diff baseline.** The next full
  read was diffed against the filtered rows, so every hidden row was reported
  as `+` added. The store now keeps the last *unfiltered* tree per window as
  the baseline; a filtered read is kept for its tokens but never becomes the
  baseline.
- **`settle_ms` missed state-only changes.** The settle signature included
  only index/role/label/value, so a button becoming enabled or focus moving
  did not count as a change. It now includes enabled, focused, actions and
  the rounded frame.
- **Element `value` was missing from the markdown tree and diffs.** The
  markdown and diff rows only showed the label, so a text field could change
  with no visible new value on the `~` line. Non-empty values (not equal to
  the label) are now rendered as `value="…"`.
- **A whole-display screenshot bypassed the active scope.** `glint_screenshot
  display_id=…` shows every window on that monitor; it is now refused with
  `OUT_OF_SCOPE` while a scope is active, and checks Screen Recording before
  capturing like the window path.
- **`glint_activate` and `glint_launch_app` skipped scope and authorization.**
  Both now check the active scope and the approval tier; `launch_app` checks
  them *before* starting the app when the app can be resolved ahead of time,
  so an out-of-scope or declined app is refused without being launched.
- **`glint_access` / `glint_scope` could launch a quit app as a side effect.**
  Resolving an installed-but-not-running app by name used to call `launch`;
  granting access, setting a scope, or revoking a grant now resolves the
  installed app's identity without starting it (`resolve_app(query, false)`).
- **An app scope locked out the app after a relaunch.** An app scope recorded
  the pid it was set on; quitting and relaunching the app changed the pid and
  every action was `OUT_OF_SCOPE`. App-scope checks now also match by bundle
  id (`Scope::allows_identity`), and `glint_scope_windows` lists the relaunched
  app's windows.
- **`glint_set_value` used a different response shape** from every other
  action (no `method`, `window_id`, `target_global`, `real_cursor_untouched`,
  `user_active`); it now uses `action_report` like the rest.
- **`glint_script` and the atomic tools share the same live token check**:
  script steps are protocol calls, so a `click @3` inside a script now fails
  with `STALE_TOKEN` when the control at that index changed between the
  script's `snap` and the click, exactly as the atomic `glint_click` does.

## 0.7.0

Multi-display correctness, plus three bugs that only showed up once scripts ran
many actions in a row.

### Added

- **Per-window scale and a display list.** `glint_list_windows` reports each
  window's own pixel `scale` and a `displays` array (id, bounds in top-left
  global points, `main`, scale). Window screenshots and snapshots carry `scale`
  too, and every action response already has the numbers the model needs.
- **Display screenshots.** `glint_screenshot display_id=<id>` captures one
  whole monitor (desktop, dock and windows) instead of the whole virtual desktop,
  so multi-monitor work can look at a screen without stitching. The id comes
  from `glint_list_windows` → `displays`.
- **`shot` in `glint_script`.** Saves a window screenshot to disk and reports its
  path/size in the transcript, for checking a render mid-script without making
  the whole transcript an image.
- **`ScrollItem` on Windows** (`scroll_to_visible`) so token clicks can scroll an
  off-screen item into view, and `list_displays`/`window_scale` on Windows
  (1.0 everywhere: the process is per-monitor DPI aware, so capture pixels are
  physical pixels).

### Fixed

- **Window pixel coordinates no longer depend on the last screenshot.** `scale`
  was a single process-wide last-capture value, so screenshotting a 1x window
  changed how pixel x,y mapped for a 2x window (and vice versa) on a
  mixed-scale multi-monitor setup. Scale is now per window, read from its own
  display; the last-capture value is only a fallback.
- **Display capture on macOS actually works.** `initWithDisplay:includingWindows:`
  with an empty window list is rejected by ScreenCaptureKit on current macOS
  ("failed to start stream"); display capture now uses
  `initWithDisplay:excludingWindows:` with an empty list. Its scale comes from
  Core Graphics, the same source `window_scale` reads, so a display screenshot
  and a window screenshot agree on what a pixel means.
- **`perform_action` / `set_value` ignored the active scope.** They authorized
  the token's app but never called `assert_allows_window`, so a token from
  outside the scoped window could still be pressed or written. Both now enforce
  the same `OUT_OF_SCOPE` limit as clicks.
- **`hold_key` ignored the active scope.** A held key on an app outside the
  scope went through; it now checks the scope like `press_key`.
- **Live token verification could read the wrong rows.** `perform_action`
  re-read the tree with a hard-coded `max_depth` of 64 instead of the snapshot's
  own depth cap, so a snapshot taken with a smaller `max_depth` could land on a
  different reported index. The snapshot now records its `max_depth` and the
  verify walk uses it.
- **A token click after `AXScrollToVisible` used the pre-scroll frame.**
  Scrolling an element into view can move it; the helper now re-reads the live
  element's frame after a successful scroll and clicks the updated centre.
- **`perform_action` did not report the target window when `window_id` was
  omitted**, so the response lacked the badge/cursor position fields; it now
  falls back to the token's own window.

## 0.6.0

The Code-Act half of the 0.5.0 design pass, now actually built: a single
`glint_script` tool runs a short statement list — `snap`, `click @12`, `type`,
`key`, `repeat`, `if changed` — so a form fill or paged list is one tool call
instead of a dozen round trips, without giving up the per-step guarantees the
atomic tools have.

### Added

- **`glint_script` (26th tool).** A tiny line-oriented language parsed by hand
  (no `eval`, no `vm`, no `Function`), so the model can orchestrate and wait in
  one call without running arbitrary code inside the host:
  - commands `snap`, `click`, `move`, `type`, `key`, `hold`, `scroll`, `drag`,
    `press`, `set`, `wait`, `log`; blocks `repeat N { ... }`,
    `if changed { ... } else { ... }`, `break`;
  - `@N` is element N of the latest snapshot the script itself took (a full
    token also works); a `snap` after an action reports whether the tree
    changed, which is what `if changed` tests;
  - every statement is still an ordinary helper call, so scope, approval tiers,
    the activity badge, live token verification and the secure-input guard are
    enforced by the helper exactly as for atomic tools;
  - stops at the first failed step and reports `line`, `step`, `code` and a
    recovery hint; step cap (default 80, hard cap 200), wall-clock budget
    (default 60 s, hard cap 300 s), `wait` capped at 10 s;
  - any key left held via `hold` is released on the way out, including after a
    failed step; the transcript lists what ran, the failure, released keys and
    the last snapshot tree (diff by default).
- **Snapshot change facts.** `snapshot` now also returns `changed`,
  `changed_count`, `added`, `changed_indices`, `removed` whenever a previous
  tree is comparable — computed from the same one-to-one pairing as the diff,
  so the sentence in the tree text and the facts can never disagree.
- **Cooperative-use advisory, not a gate.** Results (`snapshot` and every
  action report) now carry `user_active` and `user_idle_seconds` when the
  platform can report an idle clock. It is purely advisory: the user and the
  agent may operate the machine **at the same time** — shared control is the
  baseline — so user activity never fails or blocks an action. When
  `user_active` is true the model knows a re-read before its next action is
  wise. (`USER_PREEMPTED` from 0.5.0 is removed.) Letting go of a held key
  (`hold_key down=false`) is never refused by the secure-input gate.
- **`scripts/check-script.mjs`** — parser/executor/transcript unit tests
  (fake helper, no screen), wired into `npm test` as `npm run check:script`;
  `scripts/check-tools.mjs` also drives `glint_script` live against a window.

### Changed

- `fail(error)` now keeps `error.code` on the re-thrown `Error`, so script
  failures carry the helper's stable code (`STALE_TOKEN`, `OUT_OF_SCOPE`, …).
- Prompt guidance: prefer `glint_script` for multi-step work; atomic tools
  remain for single observations/actions and share the same snapshot store.
- README tool counts (25 → 26) and the `glint_script` example added.

### Not changed, on purpose

- A general JavaScript REPL (`vm`/`eval`) was rejected in favour of the small
  hand-parsed language: the articles' Code-Act win is round-trip reduction, not
  arbitrary host code execution, and a parser has no escape hatch to audit.
- WebRTC streaming, private WindowServer APIs, multi-display composition and a
  Guardian classifier remain out of scope for a DSH plugin (as noted in 0.5.0).

## 0.5.0

> Superseded in 0.6.0: the `USER_PREEMPTED` gate introduced here refused actions
> when the user touched the keyboard or mouse. Shared control is a baseline
> requirement, so that gate is gone; user activity is advisory only now.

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
