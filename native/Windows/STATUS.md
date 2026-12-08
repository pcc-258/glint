# Windows status: implemented, not verified

This directory is a complete Swift implementation of the platform contract. It has
**never compiled** and **never run**, and that distinction matters more than the
line count.

## What is grounded

Design decisions are based on documented platform behaviour, not guesswork:

- **Background input.** `PostMessage(hwnd, WM_LBUTTONDOWN, ...)` queues a message in
  the target window's own procedure. Windows dispatches it without consulting global
  input state, so the physical pointer does not move and the foreground window does
  not change. `SendInput` is never called; a comment at each call site says why.
  This is a real structural advantage over Linux, where only XTEST exists and it
  necessarily moves the real pointer.
- **Accessibility.** UI Automation exposes a tree of roles, names, values, settable
  patterns and bounding rectangles, which maps onto the contract's `ElementRef`
  almost one-to-one.
- **Capture.** `PrintWindow` with `PW_RENDERFULLCONTENT` renders DirectComposition
  surfaces, so an occluded window still yields its own pixels. Plain `BitBlt`
  returns black for most modern apps, which is why it is only the fallback.
- **Overlay.** `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE |
  WS_EX_TOOLWINDOW` gives per-pixel alpha, click-through, no focus, and no Alt-Tab
  entry.

## What is now verified

- **The C++ UI Automation bridge compiles.** CI runs `cl.exe` against
  `uia_bridge.cpp` and it passes. Six real compiler errors were found and fixed
  that way: nonexistent `UIA_PATTERN_ID` / `UIA_AUTOMATION_ELEMENT_ID` types,
  `long*` vs `CONTROLTYPEID*`, `VARIANT_BOOL*` vs `BOOL*`, a missing parenthesis, and
  a `std::min` with mismatched argument types. That is the COM half of the Windows
  work, and it is real.

## What is unproven

- **The Swift half has not been compiled.** Swift on Windows ships `WinSDK` for the C surface
  (`HWND`, `PostMessage`, GDI, DWM). UI Automation is COM and has no Swift binding
  there, so the COM work lives in `uia_bridge.cpp` behind four C functions. Every
  symbol in the Swift files is expected to exist; "expected" is not "verified".
  Signature mismatches are likely in `HWND` nullability, `HRESULT` comparisons, and
  the `withCString(encodedAs:)` overloads.
- **It has not run.** No click delivered, no window captured, no tree read.

## Why the CI job does not prove compilation

`.github/workflows/windows.yml` is `continue-on-error` and does not currently reach
its typecheck step. Ten attempts to install a Swift toolchain on `windows-latest`
failed:

| Attempt | Result |
| --- | --- |
| `compnerd/gha-setup-swift` with a pinned tag | release asset 404 |
| the same action with `swift-version` + `swift-build` | 404 |
| the same action with no inputs | the action requires `swift-version` |
| official `.exe` with `/quiet` | installed nothing to `C:\Library\Developer` |
| `7z x` on the `.exe` | not a 7z archive |
| `.exe` with `/layout`, then install the MSIs | bootstrapper would not run on the runner |
| official `.zip` | the URL 404s; only an `.exe` is published |

Two of those failures were diagnosable only after adding output capture, because
`pwsh` hides native-command stderr and the installer fails silently. The remaining
obstacle is toolchain acquisition, not this repository's code.

The one Windows component CI *can* check independently is the C++ bridge: it needs
only the Windows SDK, which the runner image ships. That step runs before the Swift
step and is the reason the job reports anything at all.

## What a real next step looks like

Use a Windows machine, not a runner:

```powershell
# In a "x64 Native Tools Command Prompt for VS 2022", with Swift for Windows installed:
swiftc -typecheck `
  native/Contract/PlatformContract.swift `
  native/Contract/PlatformError.swift `
  native/Windows/WindowsPlatform.swift `
  native/Windows/UIAutomation.swift `
  native/Windows/Capture.swift `
  native/Windows/Overlay.swift `
  native/Windows/PNGEncoding.swift
```

Then fix what the compiler reports, then verify behaviour in this order:

1. a click lands on the intended control without the pointer moving;
2. the foreground window does not change during input;
3. an occluded window still captures its own pixels;
4. the overlay is click-through and absent from Alt-Tab.

Only step 4 justifies describing Windows as supported.

## Why ship it in this state

Because the design value is real and reproducible, and claiming verification that
does not exist would be worse than stating its absence. macOS is complete and
verified; this is a blueprint with the hard decisions already made and the
remaining work clearly marked.
