# Glint

**Computer use for AI agents on macOS — without hijacking your Mac.**

Glint lets an agent operate any application window in the background. It has its
own pointer, it targets a specific window, and it never moves your cursor or steals
your focus.

```
your real mouse  ──►  untouched, always
Glint's pointer  ──►  click-through overlay, own theme
input delivery   ──►  CGEventPostToPid, straight to the target process
operated window  ──►  "Glint 正在操作" badge in the top-left corner
```

Ships as a DSH plugin, but the native helper is a standalone process with a
[JSON-over-socket protocol](native/README.md) that any host can drive.

## Why not just drive the screen

Most computer-use agents move the system cursor and take keyboard focus. That
makes the machine unusable while the agent works, and it means a single bad
coordinate clicks the wrong thing.

Glint takes the other path:

| | Conventional | Glint |
| --- | --- | --- |
| Pointer | moves the real cursor | draws its own, never touches yours |
| Focus | steals it | leaves your foreground app alone |
| Target | "wherever the cursor is" | an explicit `window_id` |
| Occluded windows | not visible | captured normally |
| Approval | blanket | per application, by dialog |
| Limits | prompt-level | enforced in native code |

**You and the agent can work at the same time.** Shared control is the baseline:
Glint never fails an action because you touched the mouse or keyboard. Results
carry an advisory `user_active` flag so the model knows to re-read a window you
are also using.

## Three boundaries

**1. Approval at three tiers, granted once.** Authorization is a standing decision,
not a per-click question:

| Tier | How it is granted | Effect |
| --- | --- | --- |
| nothing | default | every action asks |
| one app | the per-app dialog | that app stops asking |
| whole machine | `glint_access level=machine` | nothing asks again |

The first dialog names the app and offers all three outcomes, with "this app only"
as the default. Decline once and it is remembered: further attempts fail with
`APP_NOT_AUTHORIZED` instead of nagging. `glint_access action=list` reports the
tier; `action=revoke level=all` withdraws everything.

**2. A visible badge.** Every window being operated shows a pulsing "Glint 正在操作"
capsule at its top-left. It follows the window, and fades out eight seconds after
the agent stops, or immediately when the window closes. Nothing happens silently.

**3. Scopes are hard limits.** `glint_scope` pins the agent to one window or one
application. Anything outside fails with `OUT_OF_SCOPE` — in native code, not in
the prompt. Scoping also shrinks what the model has to read, so it costs fewer
tokens and is harder to distract.

## Install

One line. It clones the plugin, downloads a pre-signed helper, registers it in
your DSH profile, and opens the permission panes:

```bash
curl -fsSL https://raw.githubusercontent.com/pcc-258/glint/main/install.sh | bash
```

Requirements: macOS 14+, Node 20+, and DeepSeek Harness already installed. **No
Xcode and no compiler needed** — the installer fetches a ready helper from the
release.

### If you are an agent installing this

Do it in three steps. Do not ask the user to run anything except the permission
step, which macOS requires a human to do.

```bash
# 1. Install everything except permissions (idempotent; safe to re-run)
curl -fsSL https://raw.githubusercontent.com/pcc-258/glint/main/install.sh | bash

# 2. Check what is still missing
cd ~/.dsh/local-plugins/glint && node scripts/perm-status.mjs

# 3. Only if step 2 reports a miss, ask the user to flip the two switches,
#    then re-read the grants:
cd ~/.dsh/local-plugins/glint && node scripts/request-permissions.mjs --restart
```

Expected output of step 2 when everything works:

```
accessibility=true screen_recording=true pid=12345
```

If it prints `false`, that permission is the only thing blocking you. Call
`glint_permissions` with `request: true` to open the right System Settings pane.

**Common failure and its fix:**

| Symptom | Cause | Fix |
| --- | --- | --- |
| `helper is missing` from a tool | helper never installed | `node ~/.dsh/local-plugins/glint/scripts/install-helper.mjs` |
| `PERMISSION_REQUIRED` | TCC not granted | ask the user, then `--restart` |
| tools missing entirely | plugin not mounted | restart DeepSeek Harness |
| `x86_64` Mac | no artifact for this CPU | the installer compiles instead; needs `xcode-select --install` |

`install.sh` is idempotent: re-running it updates an existing checkout rather than
failing, so it is always safe to retry.

<details>
<summary>Other ways to install</summary>

From a checkout:

```bash
git clone https://github.com/pcc-258/glint.git
cd glint
npm run setup        # helper + profile + permissions, in one step
```

Registering with DSH's own command (the plugin manager path):

```bash
dsh plugin --profile desktop add git+https://github.com/pcc-258/glint.git
```

That installs the package, but the native helper still has to exist, so follow it
with:

```bash
node ~/.dsh/local-plugins/glint/scripts/install-helper.mjs
```

Uninstall:

```bash
curl -fsSL https://raw.githubusercontent.com/pcc-258/glint/main/install.sh | bash -s -- --uninstall
```
</details>

In **System Settings › Privacy & Security**, enable **Glint** under:

- **Accessibility** — read the accessibility tree, deliver input
- **Screen & System Audio Recording** — capture windows

Then:

```bash
npm run permissions -- --restart   # make the helper re-read the grants
npm run smoke                      # verify everything works
```

Restart DeepSeek Harness to mount the plugin.

> Screen Recording is yours to grant. Glint never flips a TCC switch on your
> behalf, and cannot.

### Permissions survive rebuilds

macOS keys grants to an app's identity *and* its location. Glint therefore installs
to a fixed path and signs ad-hoc with an explicit designated requirement naming
only the bundle id:

```
designated => identifier "com.local.dsh.computer-use"
```

Without that requirement an ad-hoc signature's identity is its cdhash, which
changes on every build and silently revokes your grants. No certificate, no
keychain, no password prompt.

## Use

```
glint_scope      action=window window_id=123      # pin to one window
glint_snapshot   window_id=123                    # read the tree
glint_click      window_id=123 element_token=s000003:42
glint_type_text  window_id=123 text="hello" element_token=s000003:44
glint_screenshot window_id=123
```

For multi-step work, use `glint_script` — one tool call, many steps:

```
glint_script code="snap 123 settle=400; click @12; type @4 \"hello\"; key cmd+s"
```

Prefer **element tokens** over pixels: resolution-independent, works on background
windows, and survives occlusion. Use screenshot pixels when the tree is empty or
misleading (Electron, canvas, games) — those are the pixels of the window you
captured, origin top-left.

### Tools

**Scope and access** — `glint_scope`, `glint_access`, `glint_permissions`

**Observation** — `glint_list_apps`, `glint_list_windows`, `glint_snapshot`,
`glint_screenshot`, `glint_zoom`

`glint_list_windows` reports each window's own pixel `scale` and a `displays`
list (id, bounds, main flag, scale); `glint_screenshot display_id=<id>` captures a
whole monitor. Window pixel coordinates always use that window's own scale, so a
mixed-scale multi-monitor setup no longer depends on which window was
screenshotted last.

**Actions** — `glint_click`, `glint_double_click`, `glint_right_click`,
`glint_mouse_move`, `glint_drag`, `glint_scroll`, `glint_type_text`,
`glint_press_key`, `glint_hold_key`, `glint_perform_action`, `glint_set_value`

**Lifecycle** — `glint_launch_app`, `glint_activate`, `glint_raise_window`

**Orchestration** — `glint_script` (Code-Act: one script, many helper calls; stops at the first failure, releases held keys, returns the last snapshot)

**Appearance** — `glint_cursor`, `glint_cursor_theme`

## Theme the pointer

The pointer is a setting, not a constant. Five built-ins plus your own PNG, applied
live, no restart:

```bash
glint_cursor_theme theme=arrow        # solid dark arrow, white keyline (default)
glint_cursor_theme theme=outline      # white arrow, thin dark edge
glint_cursor_theme theme=dot          # dot with a halo
glint_cursor_theme theme=ring         # hollow ring
glint_cursor_theme theme=crosshair    # precise targeting

glint_cursor_theme theme=image image_path=/Users/you/cursor.png scale=1.5
glint_cursor_theme open_picker=true   # native file dialog
```

Stored at `~/Library/Application Support/DSH Computer Use/cursor.json`. Each theme
carries its own hotspot — an arrow's tip, a dot's centre — so swapping the glyph
never shifts where clicks land.

## How it works

```
┌──────────────────────────────┐
│ DSH (node)                   │
│  index.js       26 tools     │
│  lib/helper-client.js        │
└───────────┬──────────────────┘
            │ unix socket, JSON lines, 0600
┌───────────▼──────────────────┐
│ /Applications/Glint.app      │
│  main.swift       dispatch   │
│  VirtualCursor    overlay    │
│  ActivityBadge    badge      │
│  Approval         consent    │
│  Scope            hard limit │
│  AX  ·  Capture  ·  Input    │
└──────────────────────────────┘
```

**Why a socket and not a pipe.** TCC attributes permissions to the *responsible*
process. A binary spawned by node inherits node as its responsible process, so you
would end up granting Accessibility to your terminal or to DSH — Glint would never
appear in System Settings. Launching the bundle through LaunchServices makes it its
own responsible process. The side effect is useful: the helper outlives a plugin
reload, so the pointer does not blink out between turns.

## Requirements

- macOS 14+ (uses ScreenCaptureKit's `SCScreenshotManager`)
- A Rust toolchain: `curl https://sh.rustup.rs -sSf | sh` (or `brew install rust`)
- Node 20+

A Rust toolchain rather than Xcode on purpose: the same crate drives macOS and
Windows, so a contributor on either platform builds the same code with the same
command. There is no Swift in the build path any more.

## Platform status

| Platform | State |
| --- | --- |
| macOS | Complete and verified end to end: install, capture, accessibility, background input, overlay, tiers, scopes |
| Windows | Written and typechecked against the real Win32 API for the whole crate, but **not run**. The platform limits are listed in [native-rs/README.md](native-rs/README.md) |
| Linux | **Out of scope, by decision.** X11 has no per-window input injection: only XTEST exists, and it necessarily moves the real pointer, which contradicts this project's core constraint. There is no version of Linux support that satisfies it |

The native layer is one Rust crate, `native-rs/`. Its platform-neutral half — the
wire protocol, the protocol handlers, approval tiers, scopes, snapshot tokens, the
coordinate model, and the cursor rasterizer — is shared verbatim. A platform only
implements one trait, `Platform`, and gets everything above it for free.

```text
native-rs/src/
  dispatch.rs      the protocol handlers, and the order of checks inside each
  access.rs        none / app / machine tiers, persisted
  scope.rs         one app, or one window, enforced natively
  snapshots.rs     element tokens and their expiry
  cursor.rs        five built-in glyphs, rasterized, plus a custom PNG
  protocol.rs      newline-delimited JSON
  platform.rs      the one trait every platform fills in
  macos.rs         CoreGraphics + Accessibility
  capture_macos.rs ScreenCaptureKit
  overlay_macos.rs the pointer panel, the badge, the approval dialog
  windows.rs       Win32: UI Automation, PostMessage, PrintWindow
  overlay_windows.rs  the layered click-through window
```

Why Rust: both platforms expose C APIs for exactly the four primitives that matter
(input injection, window enumeration, accessibility, capture), so one language
covers both without a per-platform bridge. The previous Swift macOS helper and the
Swift-plus-C++ Windows attempt were replaced, not supplemented.

## Known limits

- Some apps ignore posted events even when delivery succeeds. Try
  `glint_perform_action` on the element, then `glint_activate` as a last resort.
- Electron and Catalyst trees can be wrong or empty; cross-check with a screenshot.
- Intel Macs: pass `--universal` to `scripts/build-native.sh` to build both slices,
  or `cargo build --release --target x86_64-apple-darwin` for one.
- Pre-1.0. The socket protocol is stable enough to build against but may change.

## Development

```bash
npm run build:native                  # build + install
npm run build:native -- --no-install  # build only
npm run build:native -- --universal   # both architectures
npm test                              # everything, including the native layer
npm run check                         # plugin loads, 26 tools register
npm run check:tools                   # real execute path
npm run check:script                  # glint_script parser/executor self-test
npm run smoke                         # native layer
npm run demo                          # end-to-end: background type, verify, close
```

See [CONTRIBUTING.md](CONTRIBUTING.md) before sending a change, and
[SECURITY.md](SECURITY.md) for the threat model.

## License

MIT
