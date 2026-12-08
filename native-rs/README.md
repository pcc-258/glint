# Glint native helper (Rust)

One crate, two platforms, one wire protocol. The host talks newline-delimited JSON
over a unix socket; this crate answers.

```bash
cargo build --release            # macOS
cargo test                       # the shared half: 28 tests, no screen needed
cargo check --target x86_64-pc-windows-msvc   # Windows, typechecked from macOS
```

## Why Rust

Both platforms expose C APIs for the four primitives that matter — input injection,
window enumeration, accessibility, capture. Rust reaches all of them directly, so
one language covers both without a per-platform bridge. The previous Swift macOS
helper and the Swift-plus-C++ Windows attempt were replaced, not supplemented.

## The constraint

Input must never take over the user's pointer or focus. Everything below is a
consequence of that one requirement.

| | macOS | Windows |
| --- | --- | --- |
| Background input | `CGEventPostToPid` — into the target's own event stream | `PostMessage(hwnd, WM_LBUTTONDOWN, …)` — into the target's own procedure |
| Never used | `CGEventPost` | `SendInput` |
| Why it works | the target sees a normal event; the system pointer is untouched | the message is queued for that window; the foreground window is untouched |
| Accessibility | `AXUIElement*` | `IUIAutomation` |
| Capture | ScreenCaptureKit `SCScreenshotManager` | `PrintWindow` with `PW_RENDERFULLCONTENT` |
| Overlay | `NSPanel`, `ignoresMouseEvents`, `NSStatusWindowLevel` | layered window, `WS_EX_TRANSPARENT \| WS_EX_NOACTIVATE \| WS_EX_TOOLWINDOW` |

Linux is out of scope by decision, not by oversight: X11 offers only XTEST for
input, which necessarily moves the real pointer, and `XSendEvent` is ignored by GTK,
Qt and Chromium. Wayland forbids it by design. There is no Linux implementation that
keeps this promise.

## What is verified, and where

**macOS: verified end to end.** Installed to `/Applications/Glint.app`, ad-hoc
signed with a stable designated requirement (`identifier "com.local.dsh.computer-use"`)
so TCC grants survive every rebuild. Confirmed on a live machine:

- Accessibility and Screen Recording both granted, and both surviving a full rewrite
- `background_input: true`, `delivered_via: CGEventPostToPid`
- a background click landed while the real pointer stayed at (313, 474) — measured
  before and after
- AX tree: 140 elements from a real window, correctly indented
- capture: 1920×1044 at scale 1, valid PNG; zoom crop 448×248
- `npm test` green: schemas, static checks, plugin load, real tool execute, smoke

**Windows: typechecked, not run.** `cargo check --target x86_64-pc-windows-msvc`
passes against the real `windows` 0.58 API, and CI compiles the actual target on
`windows-latest`. Nothing here has sent a message to a real window on a real Windows
machine. Treat behaviour as unverified; the API usage is checked.

## The shared half

Everything that is not a platform call lives here and is the same on both:

| File | What it owns |
| --- | --- |
| `dispatch.rs` | the 24 handlers and the order of checks inside each |
| `access.rs` | `none` / `app` / `machine` tiers, persisted to `access.json` at 0600 |
| `scope.rs` | one app or one window, enforced natively so a scope is a real boundary |
| `snapshots.rs` | element tokens like `s000007:12`, expired when a window is re-read |
| `render.rs` | the compact markdown tree the model reads |
| `cursor.rs` | five glyphs, rasterized in-process; per-theme hotspots |
| `keys.rs` | one chord vocabulary, two platform key-code tables |
| `png.rs` | a minimal codec, so a crop needs no platform image API |
| `transport.rs` | socket and stdio, one protocol |
| `params.rs` | tolerant argument reading — `12` and `"12"` both work |

## Order of checks in every handler

Deliberate, and worth keeping:

1. resolve the target window
2. enforce the active scope
3. ask the human for authorization, if this app is not yet approved
4. mark the window as being operated
5. check the OS-level permission
6. act

Scope before the dialog matters most: a model fumbling outside its scope never
causes a dialog, so a user's attention is only requested for actions that could
actually proceed.

## Permission tiers

```text
none      nothing authorized; every action asks
app:<id>  one application, granted by a dialog naming it
machine   the whole machine, granted once by a dialog that says so
```

A stronger grant subsumes a weaker one. `machine` is never a default or a fallback:
it exists only because a human chose it in a dialog that states the consequence.
An explicit denial still beats the machine grant, so "no" means no.

## Signing and TCC

macOS attributes Accessibility and Screen Recording to the *responsible* process. A
helper spawned by node inherits node as responsible, so the user ends up granting
permission to their terminal and Glint never appears in System Settings. The app is
therefore launched through LaunchServices (`open -g`), and it is installed once to a
fixed path.

An ad-hoc signature's default designated requirement is its cdhash, which changes on
every rebuild and silently revokes those grants. Signing with
`--requirements '=designated => identifier "com.local.dsh.computer-use"'` pins them
to the bundle id instead. No certificate, no keychain, no password prompt.

## Coordinate spaces

Three, and conflating them is the classic bug:

- **top-left global points** — window bounds, AX frames, `CGEventPostToPid` positions
- **screenshot pixels** — what `click x,y` means by default
- **AppKit bottom-left points** — internal to the overlay only; never on the wire

`screenshot` returns `scale` so the model can convert, and `zoom` takes pixels.
