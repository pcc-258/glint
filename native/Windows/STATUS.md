# Windows status: implemented, not verified

This directory is a complete Swift implementation of the platform contract. It
**compiles nowhere yet** and **has never been run**, and that distinction matters
more than the line count.

## What is real

The design is grounded in documented platform behaviour, not guesswork:

- **Background input.** `PostMessage(hwnd, WM_LBUTTONDOWN, ...)` queues a message
  in the target window's own procedure. Windows dispatches it without consulting
  global input state, so the physical pointer does not move and the foreground
  window does not change. `SendInput` is never called; a comment at each call site
  says why. This is a genuine structural advantage over Linux, where only XTEST
  exists and it necessarily moves the real pointer.
- **Accessibility.** UI Automation (UIA) exposes a tree with roles, names, values,
  settable patterns, and bounding rectangles, which maps onto the contract's
  `ElementRef` almost one-to-one.
- **Capture.** `PrintWindow` with `PW_RENDERFULLCONTENT` renders DirectComposition
  surfaces, so an occluded window still yields its own pixels. Plain `BitBlt`
  returns black for most modern apps, which is why it is only the fallback.
- **Overlay.** `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE |
  WS_EX_TOOLWINDOW` gives per-pixel alpha, click-through, no focus, and no
  Alt-Tab entry.

## What is not real

- **It has not been compiled.** Swift on Windows ships `WinSDK`, which covers the
  C surface (`HWND`, `PostMessage`, GDI, DWM). UI Automation is COM and has no
  Swift binding there, so the COM work lives in `uia_bridge.cpp` behind four C
  functions. Every symbol in the Swift files is expected to exist, but "expected"
  is not "verified": several signatures need confirmation against the actual
         module.
- **It has not run.** No click has been delivered, no window captured, no tree
  read. Behaviour claims above are reasoning from documentation.
- **The CI job that would prove compilation does not pass.** `.github/workflows/windows.yml`
  installs the Swift toolchain from swift.org and typechecks these files. It has
  never reached the typecheck step: the installer's `/quiet` mode leaves
  `C:\Library\Developer` empty on the runner image.

## What a next step looks like

1. Get the toolchain installed on `windows-latest`. A known-good approach is the
   `compnerd/gha-setup-swift` action *with no version inputs*, falling back to a
   manual install if it still 404s. Until the typecheck step executes, nothing in
   this directory is validated.
2. Fix the signature mismatches the typecheck reports. Expect a handful: `HWND`
   nullability, `HRESULT` comparisons, and the `withCString(encodedAs:)` overloads.
3. Run it on a real Windows machine and verify, in this order:
   - a click lands on the intended control without the pointer moving;
   - the foreground window does not change during input;
   - an occluded window still captures its own pixels;
   - the overlay is click-through and absent from Alt-Tab.

Only step 3 justifies describing Windows as supported.

## Why ship it in this state

Because the design value is real and reproducible, and pretending the verification
exists would be worse than labelling its absence. The macOS implementation is
complete and verified; this one is a blueprint with the hard decisions already
made.
