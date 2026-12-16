# Contributing

Thanks for taking a look. This project drives real macOS windows, so the bar for
changes that touch input delivery or permissions is deliberately high.

## Development setup

```bash
git clone https://github.com/pcc-258/glint.git
cd glint

npm run build:native     # compiles Rust, signs, installs to /Applications/Glint.app
npm run install-profile  # optional: mount into a local DSH profile
npm run permissions      # open the two System Settings panes

npm run check            # plugin loads, all tools register
npm run check:tools      # exercises the real execute path
npm run smoke            # native layer: windows, capture, snapshot, cursor
```

Requirements:

- macOS 14 or newer (ScreenCaptureKit's `SCScreenshotManager`)
- A Rust toolchain (`rustup` or `brew install rust`)
- Node 20 or newer

```bash
cd native-rs
cargo test                                    # the shared half, no screen needed
cargo check --target x86_64-pc-windows-msvc   # the Windows half, typechecked
```

## What to check before opening a PR

```bash
npm run check && npm run check:tools && npm run smoke
```

All three must pass, and `npm run smoke` must pass **twice in a row** — a
repeat run catches state that was not reset.

## Ground rules

**Do not break background delivery.** Every action must keep using
`CGEventPostToPid`. Switching to `CGEventPost(kCGHIDEventTap, …)` would move the
user's real pointer and steal focus, which is the one thing this project exists to
avoid.

**Keep the scope check in the native layer.** A scope enforced only in the prompt
is a suggestion. `ScopeRegistry::assert_allows_window` / `assert_allows_pid` must
stay on the path of every window- and process-scoped action.

**Never silently grant access.** `authorize_app` / `authorize_identity` in
`access.rs` is the only place authority expands, and the dialog path must only
record a grant a human actually chose. Do not add a path that marks an app
allowed without confirmation.

**Add a tool, not a flag.** Prefer one focused tool over adding boolean modes to an
existing one; the model picks tools more reliably than it sets flags.

**Keep the tool surface small.** Each tool description is paid for on every
request. If a feature can be two arguments on an existing tool, do that.

## Code style

- Native Rust: edition 2021. Release builds use LTO and a single codegen unit.
  Platform code goes behind `#[cfg(target_os = ...)]` in its own module; the
  shared half must never grow a platform conditional.
- JS: ES modules, no build step, no runtime dependencies.
- Comments explain *why*. The *what* should be obvious from the code; if it is
  not, rename things instead of commenting.
- Public functions get a doc comment stating their contract and, where relevant,
  what they refuse to do.

## Adding a cursor theme

1. Add a case to `CursorKind` in `native-rs/src/cursor.rs`.
2. Add its size and hotspot to `CursorTheme::builtin` — the hotspot is the point
   that actually receives the click, so a wrong one shifts every click.
3. Draw it in `rasterize`. The glyph is rasterized in-process on purpose: the same
   five looks have to exist on both platforms, and drawing them with a platform
   vector API would make that impossible.
4. Add a case to the `every_builtin_theme_draws_something` test.
3. Draw it in `makeCursorGlyph`.
4. Add the name to the `enum` in `lib/cursor-schemas.js`.

The hotspot matters: an arrow's tip is at `(0, 0)`, a dot's is at its centre. Get
it wrong and every click lands slightly off.

## Reporting bugs

Include:

- macOS version and whether the Mac is Apple silicon
- the exact tool call and its JSON response
- the output of `npm run permissions -- --restart`, which reports the
  Accessibility and Screen Recording state for the helper

Do not paste screenshots of windows containing personal data. Window titles,
accessibility trees, and screenshots can all carry private information.

## Security issues

Please do not open a public issue for a security problem. See [SECURITY.md](SECURITY.md).
