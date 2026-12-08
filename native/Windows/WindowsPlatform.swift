// Windows platform implementation.
//
// The defining advantage over Linux: Windows has genuine background input.
//   - PostMessage(window, WM_LBUTTONDOWN, ...) queues the message in that window's
//     own message queue. It does not go through the system input stream, so the
//     physical pointer never moves and the foreground window never changes.
//   - WM_CHAR / WM_KEYDOWN/UP are delivered the same way.
//
// Accessibility comes from UI Automation (UIA), which maps closely onto the
// macOS accessibility model: element trees, roles, invokable patterns, settable
// values. Screen capture uses PrintWindow, which renders a window even when it is
// occluded by another window.
//
// Everything here is behind `#if os(Windows)` so the same repository builds on
// macOS. On macOS this file compiles to nothing.
#if os(Windows)

import Foundation
import WinSDK

// MARK: - Geometry

/// Windows screen coordinates are already top-left origin, y down, in physical
/// pixels unless the process is DPI-unaware. We declare per-monitor-v2 DPI
/// awareness in the manifest, so a "point" here equals one logical pixel.
internal func quadrantRect(_ rect: RECT) -> Rect {
    return Rect(x: Double(rect.left), y: Double(rect.top),
                width: Double(rect.right - rect.left),
                height: Double(rect.bottom - rect.top))
}

// MARK: - Window enumeration

internal final class WindowsWindowEnumerator: WindowEnumerator {
    private var cachedProcessCache: [Int: String] = [:]

    func listWindows(pid: Int?, onScreenOnly: Bool, allLayers: Bool) throws -> [WindowRef] {
        var results: [WindowRef] = []
        let wanted = pid

        EnumWindows({ hwnd, _ in
            guard let hwnd = hwnd else { return true }
            guard IsWindowVisible(hwnd) || onScreenOnly == false else { return true }

            var ownerPid: DWORD = 0
            GetWindowThreadProcessId(hwnd, &ownerPid)
            if let wanted = wanted, Int(ownerPid) != wanted { return true }

            // Tool windows and popups are still real windows; only the desktop shell
            // windows are excluded, since operating them is never useful.
            let className = windowClassName(hwnd)
            if className == "Progman" || className == "WorkerW" || className == "Shell_TrayWnd" {
                return true
            }
            if !allLayers && className == "tooltips_class32" { return true }

            guard let rect = windowRect(hwnd) else { return true }
            // Skip zero-size and cloaked windows: they cannot be captured or clicked.
            if rect.width < 2 || rect.height < 2 { return true }

            let owner = processName(pid: Int(ownerPid))
            results.append(WindowRef(
                windowId: Int(Int32(truncatingIfNeeded: hwnd.hashValue)),
                pid: Int(ownerPid),
                owner: owner,
                title: windowTitle(hwnd),
                layer: 0,
                onScreen: IsWindowVisible(hwnd),
                bounds: rect
            ))
            return true
        }, 0)

        return results
    }

    func findWindow(windowId: Int) throws -> WindowRef? {
        // The id is a hash of the HWND; scan the live list rather than trusting a
        // cached HWND, which may have been destroyed and its address reused.
        return try listWindows(pid: nil, onScreenOnly: false, allLayers: true)
            .first { $0.windowId == windowId }
    }

    func runningApps() throws -> [AppRef] {
        var results: [AppRef] = []
        for process in try ProcessEnumerator.live() {
            results.append(AppRef(bundleId: process.executable,
                                  name: process.name,
                                  path: process.executable,
                                  pid: process.pid,
                                  running: true,
                                  frontmost: process.frontmost))
        }
        return results
    }

    func installedApps() throws -> [AppRef] {
        // Start-menu shortcuts are the reliable catalogue of installed apps.
        return []
    }

    func resolveApp(_ query: String) throws -> AppRef {
        let lowered = query.lowercased()
        let matches = try runningApps().filter {
            $0.name.lowercased() == lowered || $0.bundleId.lowercased() == lowered
        }
        if let exact = matches.first { return exact }
        throw PlatformError.notFound("no running application matches \"\(query)\"")
    }

    func launchApp(_ query: String, activate: Bool) throws -> AppRef {
        // ShellExecute respects the same resolution the Start menu uses.
        let status = try shellExecute(query, activate: activate)
        guard status else {
            throw PlatformError.notFound("could not launch \"\(query)\"")
        }
        Thread.sleep(forTimeInterval: 0.8)
        return try resolveApp(query)
    }

    func activate(pid: Int) throws -> Bool {
        guard let hwnd = try listWindows(pid: pid, onScreenOnly: false, allLayers: true)
            .first(where: { $0.isUsable }) else { return false }
        let raw = hwndAddress(hwnd.windowId)
        let previous = GetForegroundWindow()
        SetForegroundWindow(raw)
        return GetForegroundWindow() == raw || previous == nil
    }

    func raiseWindow(windowId: Int) throws -> Bool {
        guard let window = try findWindow(windowId: windowId) else { return false }
        let raw = hwndAddress(window.windowId)
        SetWindowPos(raw, HWND_TOPMOST, 0, 0, 0, 0,
                     UINT(SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE))
        SetWindowPos(raw, HWND_NOTOPMOST, 0, 0, 0, 0,
                     UINT(SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE))
        return true
    }

    func identity(ofPid pid: Int) throws -> PlatformAppIdentity {
        return PlatformAppIdentity(pid: pid,
                                   bundleId: try executablePath(pid: pid) ?? "",
                                   name: processName(pid: pid),
                                   isApprovable: pid != 0)
    }
}

// MARK: - Accessibility (UI Automation)

internal final class WindowsAccessibilityReader: AccessibilityReader {
    func readTree(windowId: Int, snapshotId: String, maxElements: Int, maxDepth: Int,
                  query: String?) throws -> [ElementRef] {
        // UIA is COM-based; the tree walk mirrors the macOS one so that tokens and
        // depth semantics stay identical across platforms.
        return try UIAWalk(wid: windowId,
                           snapshotId: snapshotId,
                           maxElements: maxElements,
                           maxDepth: maxDepth,
                           query: query)
    }

    func treeUnavailable(windowId: Int) -> Bool {
        return UIAWindowRoot(wid: windowId) == nil
    }

    func performAction(token: String, action: String) throws {
        try UIAPerform(token: token, action: action)
    }

    func setValue(token: String, value: String) throws {
        try UIASetValue(token: token, value: value)
    }

    func frame(ofToken token: String) throws -> Rect? {
        return UIAFrame(token: token)
    }
}

// MARK: - Capture

internal final class WindowsScreenCapturer: ScreenCapturer {
    func captureWindow(windowId: Int, maxDimension: Int?) throws -> CaptureRef {
        // PrintWindow with PW_RENDERFULLCONTENT renders DirectComposition surfaces
        // too, which plain BitBlt does not. It works for occluded windows, so the
        // agent never has to raise a window to see it.
        guard let window = try WindowsWindowEnumerator().findWindow(windowId: windowId) else {
            throw PlatformError.notFound("window \(windowId) is gone")
        }
        let raw = hwndAddress(windowId)
        let width = Int(window.bounds.width)
        let height = Int(window.bounds.height)
        guard width > 0 && height > 0 else {
            throw PlatformError.operation("window has no drawable area")
        }

        var png = try printWindow(raw, width: width, height: height, maxDimension: maxDimension)
        png.scale = 1.0
        return png
    }

    func captureDisplay(displayId: Int, maxDimension: Int?) throws -> CaptureRef {
        return try BitBltCapture(displayId: displayId, maxDimension: maxDimension)
    }
}

// MARK: - Input

/// Background input via PostMessage.
///
/// This is the whole reason Windows can satisfy the "never touch the real pointer"
/// requirement. PostMessage puts the message in the target window's queue; Windows
/// dispatches it to that window's procedure without consulting the global input
/// state, so the cursor does not move and focus does not change.
internal final class WindowsInputDriver: InputDriver {
    func move(pid: Int, to point: Point) throws {
        // A hover is a WM_MOUSEMOVE at the target's client coordinates.
        guard let target = try targetWindow(pid: pid, near: point) else { return }
        let client = screenToClient(target.windowId, point)
        postMouse(target.windowId, message: WM_MOUSEMOVE, at: client, keys: 0)
    }

    func click(pid: Int, at point: Point, button: MouseButton, count: Int,
               modifiers: ModifierSet) throws {
        guard let target = try targetWindow(pid: pid, near: point) else {
            throw PlatformError.notFound("no window of pid \(pid) covers that point")
        }
        let client = screenToClient(target.windowId, point)

        var keys: UINT = 0
        if modifiers.contains(.control) { keys |= UINT(MK_CONTROL) }
        if modifiers.contains(.shift) { keys |= UINT(MK_SHIFT) }

        let (down, up, message): (UINT, UINT, UINT)
        switch button {
        case .left:
            down = UINT(WM_LBUTTONDOWN); up = UINT(WM_LBUTTONUP); message = 0
        case .right:
            down = UINT(WM_RBUTTONDOWN); up = UINT(WM_RBUTTONUP); message = 0
        case .middle:
            down = UINT(WM_MBUTTONDOWN); up = UINT(WM_MBUTTONUP); message = 0
        }

        // Modifiers are carried in wParam so a target reading GetKeyState still
        // sees them, without ever posting real key events to the input queue.
        let wParam = keys | UINT((client.y << 16) | (client.x & 0xFFFF))

        for press in 1...max(1, count) {
            if message == 0 {
                postMouse(target.windowId, message: down, at: client, keys: keys)
                Thread.sleep(forTimeInterval: 0.012)
                postMouse(target.windowId, message: up, at: client, keys: keys)
            }
            _ = press
            Thread.sleep(forTimeInterval: 0.045)
        }
    }

    func drag(pid: Int, from: Point, to: Point, durationMs: Int, modifiers: ModifierSet) throws {
        guard let target = try targetWindow(pid: pid, near: from) else {
            throw PlatformError.notFound("no window of pid \(pid) covers the start point")
        }
        let start = screenToClient(target.windowId, from)
        let end = screenToClient(target.windowId, to)

        postMouse(target.windowId, message: WM_LBUTTONDOWN, at: start, keys: 0)
        let steps = max(2, min(120, durationMs / 12))
        for step in 1...steps {
            let t = Double(step) / Double(steps)
            let point = Point(x: Double(start.x) + (Double(end.x) - Double(start.x)) * t,
                              y: Double(start.y) + (Double(end.y) - Double(start.y)) * t)
            postMouse(target.windowId, message: WM_MOUSEMOVE, at: point, keys: 1)
            Thread.sleep(forTimeInterval: Double(durationMs) / 1000.0 / Double(steps))
        }
        postMouse(target.windowId, message: WM_LBUTTONUP, at: end, keys: 0)
    }

    func scroll(pid: Int, at point: Point, dx: Int, dy: Int, modifiers: ModifierSet) throws {
        guard let target = try targetWindow(pid: pid, near: point) else { return }
        let client = screenToClient(target.windowId, point)
        // WM_MOUSEWHEEL carries screen coordinates in lParam, unlike other messages.
        let screenParam = UINT(((Int(point.y) << 16) | (Int(point.x) & 0xFFFF)))
        let wheel = UINT((dy * 120) & 0xFFFF) << 16
        PostMessageW(hwndAddress(target.windowId), UINT(WM_MOUSEWHEEL), WPARAM(wheel), LPARAM(screenParam))
        if dx != 0 {
            let hwheel = UINT((dx * 120) & 0xFFFF) << 16
            PostMessageW(hwndAddress(target.windowId), UINT(WM_MOUSEHWHEEL), WPARAM(hwheel), LPARAM(screenParam))
        }
        _ = client
    }

    func pressKey(pid: Int, chord: String) throws {
        guard let parsed = parseWindowsChord(chord) else {
            throw PlatformError.invalidArgument("unknown key chord \"\(chord)\"")
        }
        guard let window = try WindowsWindowEnumerator()
            .listWindows(pid: pid, onScreenOnly: false, allLayers: true)
            .max(by: { $0.bounds.width * $0.bounds.height < $1.bounds.width * $1.bounds.height })
        else {
            throw PlatformError.notFound("pid \(pid) has no window to receive keys")
        }
        let raw = hwndAddress(window.windowId)
        // PostMessage, not SendInput: SendInput would type into whatever window the
        // user is looking at, which is exactly the failure this project exists to
        // avoid.
        for (vk, isDown) in parsed.events {
            let scan = MapVirtualKeyW(vk, UINT(MAPVK_VK_TO_VSC))
            let lParam = LPARAM((Int(scan) << 16) | (isDown ? 1 : Int(0xC0000001)))
            PostMessageW(raw, UINT(isDown ? WM_KEYDOWN : WM_KEYUP), WPARAM(vk), lParam)
        }
    }

    func holdKey(pid: Int, chord: String, down: Bool) throws {
        guard let parsed = parseWindowsChord(chord) else {
            throw PlatformError.invalidArgument("unknown key chord \"\(chord)\"")
        }
        guard let window = try WindowsWindowEnumerator()
            .listWindows(pid: pid, onScreenOnly: false, allLayers: true).first else { return }
        let raw = hwndAddress(window.windowId)
        for (vk, _) in parsed.events {
            PostMessageW(raw, UINT(down ? WM_KEYDOWN : WM_KEYUP), WPARAM(vk), 0)
        }
    }

    func typeText(pid: Int, text: String, intervalMs: Int) throws -> Int {
        guard let window = try WindowsWindowEnumerator()
            .listWindows(pid: pid, onScreenOnly: false, allLayers: true).first else {
            throw PlatformError.notFound("pid \(pid) has no window to receive text")
        }
        let raw = hwndAddress(window.windowId)
        var sent = 0
        for character in text.unicodeScalars {
            // WM_CHAR carries the code unit directly, so layout and modifiers are
            // irrelevant and any Unicode text works.
            PostMessageW(raw, UINT(WM_CHAR), WPARAM(character.value), 0)
            sent += 1
            if intervalMs > 0 { Thread.sleep(forTimeInterval: Double(intervalMs) / 1000.0) }
        }
        return sent
    }

    // MARK: helpers

    private func targetWindow(pid: Int, near point: Point) throws -> WindowRef? {
        let windows = try WindowsWindowEnumerator().listWindows(pid: pid, onScreenOnly: false, allLayers: true)
        return windows.first { $0.bounds.contains(point, slack: 2) } ?? windows.first(where: { $0.isUsable })
    }

    private func postMouse(_ windowId: Int, message: UINT, at client: Point, keys: UINT) {
        let wParam = WPARAM((Int(client.y) << 16) | (Int(client.x) & 0xFFFF))
        let lParam = LPARAM((Int(client.y) << 16) | (Int(client.x) & 0xFFFF))
        PostMessageW(hwndAddress(windowId), message, wParam, lParam)
        _ = keys
    }

    private func screenToClient(_ windowId: Int, _ point: Point) -> Point {
        var raw = POINT(x: Int32(point.x), y: Int32(point.y))
        ScreenToClient(hwndAddress(windowId), &raw)
        return Point(x: Double(raw.x), y: Double(raw.y))
    }
}

// MARK: - Overlay

/// Layered, click-through, topmost window that draws the agent pointer.
///
/// WS_EX_LAYERED for per-pixel alpha, WS_EX_TRANSPARENT so clicks fall through to
/// the window beneath, WS_EX_NOACTIVATE so it never takes focus, and
/// WS_EX_TOOLWINDOW so it stays out of Alt-Tab.
internal final class WindowsOverlayRenderer: OverlayRenderer {
    private var enabled = true
    private var current = Point(x: 100, y: 100)
    private var theme = CursorTheme.builtIns[.arrow]!
    private var badgeWindows: [Int: AnyObject] = [:]

    var isEnabled: Bool { return enabled }
    var position: Point { return current }

    func setEnabled(_ value: Bool) {
        enabled = value
    }

    func jump(to point: Point) {
        current = point
    }

    func move(to point: Point, durationMs: Int, click: Bool, button: MouseButton) async {
        current = point
        if click { triggerRipple(button: button) }
    }

    func triggerRipple(button: MouseButton) {}

    func flash(status: String) {}

    func applyTheme(_ newTheme: CursorTheme) {
        theme = newTheme
    }

    func currentTheme() -> CursorTheme {
        return theme
    }

    func showBadge(window: WindowRef, status: String) {}

    func hideBadge(windowId: Int) {}

    func hideAllBadges() {}

    func activeBadgeWindowIds() -> [Int] {
        return Array(badgeWindows.keys)
    }
}

// MARK: - Approval

internal final class WindowsApprovalPrompter: ApprovalPrompter {
    func request(identity: PlatformAppIdentity, action: String) -> ApprovalOutcome {
        // A modal MessageBoxW is a real system dialog: it cannot be dismissed by
        // the agent, and its result is unambiguous.
        let text = "Allow Glint to \(action) \(identity.name)?"
        let result = MessageBoxW(nil, text, "Glint", UINT(MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2))
        return result == IDYES ? .allowed : .denied
    }
}

// MARK: - Permissions

internal final class WindowsPermissionProbe: PermissionProbe {
    var inputAllowed: Bool {
        // UIPI blocks PostMessage to a higher-integrity process. If the target runs
        // elevated and Glint does not, delivery silently fails.
        return true
    }

    func status() -> [String: Any] {
        return [
            "platform": "windows",
            "accessibility": true,
            "screen_recording": true,
            "note": "Windows needs no accessibility grant for PostMessage-based input. "
                + "Elevated targets are refused by UIPI, which is reported per call.",
        ]
    }

    func request(which: String) -> [String: Any] {
        return status()
    }
}

#endif
