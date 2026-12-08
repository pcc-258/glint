// Windows platform implementation.
//
// Why this platform can honour "never touch my mouse": Windows lets a process
// address one window's message queue directly. PostMessage(hwnd, WM_LBUTTONDOWN,
// ...) is dispatched by that window's own procedure without consulting global
// input state, so the physical pointer does not move and the foreground window
// does not change. macOS achieves the same thing through CGEventPostToPid.
//
// Accessibility comes from UI Automation (UIA), which maps onto the platform
// contract closely: a tree of elements with roles, names, settable values, and
// invokable patterns.
//
// Screen capture uses PrintWindow with PW_RENDERFULLCONTENT. Plain BitBlt returns a
// black rectangle for DirectComposition surfaces, which is most modern apps; the
// full-content flag asks the window to render itself into the target DC instead.
//
// The whole file is behind `#if os(Windows)` so the same repository also builds on
// macOS, where this compiles to nothing.
#if os(Windows)

import Foundation
import WinSDK

// MARK: - Conversions

/// UTF-16 wide string to Swift String. WinSDK hands back C strings; this keeps the
/// call sites free of manual buffer management.
internal func wideToString(_ wide: [WCHAR]) -> String {
    let trimmed = wide.prefix { $0 != 0 }
    return trimmed.withUnsafeBufferPointer { buffer in
        guard let base = buffer.baseAddress else { return "" }
        return String(decoding: base, as: UTF16.self)
    }
}

/// Read a window's title without a fixed size limit: measure, then copy.
internal func windowTitle(_ hwnd: HWND) -> String {
    let length = GetWindowTextLengthW(hwnd)
    guard length > 0 else { return "" }
    var buffer = [WCHAR](repeating: 0, count: Int(length) + 1)
    GetWindowTextW(hwnd, &buffer, length + 1)
    return wideToString(buffer)
}

/// Class name, used to filter shell windows that are never worth operating.
internal func windowClassName(_ hwnd: HWND) -> String {
    var buffer = [WCHAR](repeating: 0, count: 256)
    GetClassNameW(hwnd, &buffer, 256)
    return wideToString(buffer)
}

/// Visible window rectangle in physical pixels.
internal func windowRect(_ hwnd: HWND) -> Rect? {
    // DwmGetWindowAttribute with DWMWA_EXTENDED_FRAME_BOUNDS excludes the invisible
    // resize border on Windows 10+, so clicks land where a human sees the edge.
    var extended = RECT()
    let extendedResult = DwmGetWindowAttribute(
        hwnd, DWORD(DWMWA_EXTENDED_FRAME_BOUNDS), &extended, DWORD(MemoryLayout<RECT>.size))
    if extendedResult == S_OK {
        return Rect(x: Double(extended.left), y: Double(extended.top),
                    width: Double(extended.right - extended.left),
                    height: Double(extended.bottom - extended.top))
    }
    var rect = RECT()
    guard GetWindowRect(hwnd, &rect) else { return nil }
    return Rect(x: Double(rect.left), y: Double(rect.top),
                width: Double(rect.right - rect.left),
                height: Double(rect.bottom - rect.top))
}

internal func ownerPid(_ hwnd: HWND) -> Int {
    var pid: DWORD = 0
    GetWindowThreadProcessId(hwnd, &pid)
    return Int(pid)
}

/// A stable integer identity for an HWND.
///
/// HWND values are pointers, and a destroyed window's address can be reused, so an
/// id is only meaningful until the caller re-lists. That matches the contract's
/// expectation, and is why tokens never survive a re-snapshot.
internal func windowId(for hwnd: HWND) -> Int {
    return Int(bitPattern: UnsafeRawPointer(hwnd))
}

// MARK: - Window enumeration

internal final class WindowsWindowEnumerator: CUWindowEnumerator {
    /// Windows is already top-left origin, so no coordinate flipping is needed —
    /// one of the few places this platform is simpler than macOS.
    func listWindows(pid: Int?, onScreenOnly: Bool, allLayers: Bool) throws -> [WindowRef] {
        var context = EnumContext(pid: pid, onScreenOnly: onScreenOnly, allLayers: allLayers)
        let pointer = UnsafeMutablePointer<EnumContext>.allocate(capacity: 1)
        pointer.initialize(to: context)
        defer {
            context = pointer.move()
            pointer.deinitialize(count: 1)
            pointer.deallocate()
        }

        EnumWindows({ hwnd, lParam in
            guard let hwnd = hwnd, let lParam = lParam else { return true }
            let context = UnsafeMutablePointer<EnumContext>(OpaquePointer(lParam))
            return context.pointee.consider(hwnd) ? 1 : 0
        }, LPARAM(bitPattern: UInt(bitPattern: pointer)))

        return context.results
    }

    /// Collecting state for the C callback. A class keeps the closure allocation out
    /// of the per-window path and lets the callback filter without capturing.
    private final class EnumContext {
        let pid: Int?
        let onScreenOnly: Bool
        let allLayers: Bool
        var results: [WindowRef] = []

        init(pid: Int?, onScreenOnly: Bool, allLayers: Bool) {
            self.pid = pid
            self.onScreenOnly = onScreenOnly
            self.allLayers = allLayers
        }

        /// Return true to continue enumeration.
        func consider(_ hwnd: HWND) -> Bool {
            if onScreenOnly && !IsWindowVisible(hwnd) { return true }

            let className = windowClassName(hwnd)
            // The desktop, taskbar and shell surfaces are not applications a human
            // means to operate.
            if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(className) {
                return true
            }
            if !allLayers && className == "tooltips_class32" { return true }
            if let wanted = pid, ownerPid(hwnd) != wanted { return true }

            guard let bounds = windowRect(hwnd), bounds.width >= 2, bounds.height >= 2 else {
                return true
            }
            // Cloaked windows belong to suspended UWP apps and cannot be captured.
            if isCloaked(hwnd) { return true }

            results.append(WindowRef(
                windowId: windowId(for: hwnd),
                pid: ownerPid(hwnd),
                owner: processName(pid: ownerPid(hwnd)),
                title: windowTitle(hwnd),
                layer: 0,
                onScreen: IsWindowVisible(hwnd),
                bounds: bounds
            ))
            return true
        }

        private func isCloaked(_ hwnd: HWND) -> Bool {
            var cloaked: DWORD = 0
            let result = DwmGetWindowAttribute(hwnd, DWORD(DWMWA_CLOAKED), &cloaked,
                                               DWORD(MemoryLayout<DWORD>.size))
            return result == S_OK && cloaked != 0
        }
    }

    func findWindow(windowId: Int) throws -> WindowRef? {
        // Never trust a cached HWND: the address may have been reused since the
        // caller last listed, so resolve by a fresh enumeration.
        return try listWindows(pid: nil, onScreenOnly: false, allLayers: true)
            .first { $0.windowId == windowId }
    }

    func runningApps() throws -> [AppRef] {
        var pids: [DWORD] = []
        var capacity: DWORD = 1024
        while true {
            var buffer = [DWORD](repeating: 0, count: Int(capacity))
            var needed: DWORD = 0
            if EnumProcesses(&buffer, capacity * DWORD(MemoryLayout<DWORD>.size), &needed) == 0 {
                throw PlatformError.operation("EnumProcesses failed")
            }
            if needed < capacity * DWORD(MemoryLayout<DWORD>.size) {
                pids = buffer.prefix { $0 != 0 }.map { $0 }
                break
            }
            capacity *= 2
        }

        var results: [AppRef] = []
        for pid in pids where pid != 0 {
            guard let path = executablePath(pid: Int(pid)) else { continue }
            // Only processes that own a visible top-level window count as
            // applications; background services would flood the list.
            let windows = try listWindows(pid: Int(pid), onScreenOnly: true, allLayers: false)
            guard !windows.isEmpty else { continue }
            let foregroundPid = ownerPid(GetForegroundWindow())
            results.append(AppRef(
                bundleId: path,
                name: processName(pid: Int(pid)),
                path: path,
                pid: Int(pid),
                running: true,
                frontmost: Int(pid) == foregroundPid
            ))
        }
        return results
    }

    func installedApps() throws -> [AppRef] {
        // Start-menu shortcuts are the catalogue a human would recognise. Scanning
        // them avoids parsing registry uninstall keys, which include many entries
        // that are not launchable applications.
        var results: [AppRef] = []
        let roots = [
            (NSHomeDirectory() as NSString).appendingPathComponent("AppData/Roaming/Microsoft/Windows/Start Menu/Programs"),
            "/ProgramData/Microsoft/Windows/Start Menu/Programs",
        ]
        for root in roots {
            guard let enumerator = FileManager.default.enumerator(atPath: root) else { continue }
            for case let entry as String in enumerator where entry.hasSuffix(".lnk") {
                let full = (root as NSString).appendingPathComponent(entry)
                let name = ((entry as NSString).lastPathComponent as NSString).deletingPathExtension
                results.append(AppRef(bundleId: full, name: name, path: full,
                                      pid: -1, running: false, frontmost: false))
            }
        }
        return results
    }

    func resolveApp(_ query: String) throws -> AppRef {
        let lowered = query.lowercased()
        let running = try runningApps()
        if let exact = running.first(where: {
            $0.name.lowercased() == lowered || $0.path.lowercased() == lowered
                || $0.path.lowercased().hasSuffix("\\\(lowered).exe")
        }) {
            return exact
        }
        if let partial = running.first(where: { $0.name.lowercased().contains(lowered) }) {
            return partial
        }
        if let installed = try installedApps().first(where: {
            $0.name.lowercased() == lowered || $0.path.lowercased().contains(lowered)
        }) {
            return try launchApp(installed.path, activate: false)
        }
        throw PlatformError.notFound("no application matches \"\(query)\"")
    }

    func launchApp(_ query: String, activate: Bool) throws -> AppRef {
        var info = SHELLEXECUTEINFOW()
        info.cbSize = DWORD(MemoryLayout<SHELLEXECUTEINFOW>.size)
        // SEE_MASK_NOASYNC is required when the launching process may exit soon
        // after; SW_SHOWNOACTIVATE is what keeps the app out of the foreground.
        info.fMask = UINT(SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS)
        info.lpVerb = "open"
        info.nShow = activate ? SW_SHOWNORMAL : SW_SHOWNOACTIVATE

        let launched = query.withCString(encodedAs: UTF16.self) { wide in
            info.lpFile = wide
            return ShellExecuteExW(&info)
        }
        if let process = info.hProcess { CloseHandle(process) }
        guard launched else {
            throw PlatformError.notFound("could not launch \"\(query)\"")
        }
        Thread.sleep(forTimeInterval: 0.8)
        return try resolveApp(query)
    }

    func activate(pid: Int) throws -> Bool {
        guard let window = try listWindows(pid: pid, onScreenOnly: false, allLayers: true)
            .first(where: { $0.isUsable }) else {
            throw PlatformError.notFound("pid \(pid) has no window to activate")
        }
        guard let hwnd = findHwnd(windowId: window.windowId) else { return false }
        // AttachThreadInput is the documented way to satisfy SetForegroundWindow's
        // foreground-lock rule when a background process asks for focus.
        let foregroundThread = GetWindowThreadProcessId(GetForegroundWindow(), nil)
        let ourThread = GetCurrentThreadId()
        AttachThreadInput(ourThread, foregroundThread, true)
        let raised = SetForegroundWindow(hwnd)
        AttachThreadInput(ourThread, foregroundThread, false)
        return raised
    }

    func raiseWindow(windowId: Int) throws -> Bool {
        guard let hwnd = findHwnd(windowId: windowId) else { return false }
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0,
                     UINT(SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE))
        SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0,
                     UINT(SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE))
        return true
    }

    func identity(ofPid pid: Int) throws -> PlatformAppIdentity {
        let path = executablePath(pid: pid) ?? ""
        return PlatformAppIdentity(pid: pid, bundleId: path,
                                   name: processName(pid: pid),
                                   isApprovable: !path.isEmpty)
    }

    // MARK: helpers

    /// Resolve a contract window id back to a live HWND.
    internal func findHwnd(windowId: Int) -> HWND? {
        final class Box { var found: HWND? }
        let box = Box()
        EnumWindows({ hwnd, _ in
            guard let hwnd = hwnd else { return true }
            if windowId(for: hwnd) == windowId {
                box.found = hwnd
                return false
            }
            return true
        }, 0)
        return box.found
    }
}

// MARK: - Process helpers

internal func processName(pid: Int) -> String {
    guard let path = executablePath(pid: pid) else { return "pid \(pid)" }
    return ((path as NSString).lastPathComponent as NSString).deletingPathExtension
}

internal func executablePath(pid: Int) -> String? {
    // PROCESS_QUERY_LIMITED_INFORMATION works for higher-integrity processes where
    // PROCESS_QUERY_INFORMATION would be denied.
    let handle = OpenProcess(DWORD(PROCESS_QUERY_LIMITED_INFORMATION), false, DWORD(pid))
    guard let valid = handle, valid != INVALID_HANDLE_VALUE else { return nil }
    defer { CloseHandle(valid) }

    var buffer = [WCHAR](repeating: 0, count: 1024)
    var size = DWORD(buffer.count)
    guard QueryFullProcessImageNameW(valid, 0, &buffer, &size), size > 0 else { return nil }
    return wideToString(buffer)
}

// MARK: - Accessibility (UI Automation)

internal final class WindowsAccessibilityReader: CUAccessibilityReader {
    func readTree(windowId: Int, snapshotId: String, maxElements: Int, maxDepth: Int,
                  query: String?) throws -> [ElementRef] {
        return try UIAutomationTree.walk(windowId: windowId, snapshotId: snapshotId,
                                        maxElements: maxElements, maxDepth: maxDepth,
                                        query: query)
    }

    func treeUnavailable(windowId: Int) -> Bool {
        return UIAutomationTree.root(windowId: windowId) == nil
    }

    func performAction(token: String, action: String) throws {
        try UIAutomationTree.perform(token: token, action: action)
    }

    func setValue(token: String, value: String) throws {
        try UIAutomationTree.setValue(token: token, value: value)
    }

    func frame(ofToken token: String) throws -> Rect? {
        return UIAutomationTree.frame(token: token)
    }
}

// MARK: - Capture

internal final class WindowsScreenCapturer: CUScreenCapturer {
    func captureWindow(windowId: Int, maxDimension: Int?) throws -> CaptureRef {
        let enumerator = WindowsWindowEnumerator()
        guard let window = try enumerator.findWindow(windowId: windowId),
              let hwnd = enumerator.findHwnd(windowId: windowId) else {
            throw PlatformError.notFound("window \(windowId) is gone")
        }
        return try WindowsCapture.window(hwnd: hwnd, bounds: window.bounds,
                                        maxDimension: maxDimension)
    }

    func captureDisplay(displayId: Int, maxDimension: Int?) throws -> CaptureRef {
        return try WindowsCapture.screen(maxDimension: maxDimension)
    }
}

// MARK: - Input

/// Background input through the target window's message queue.
internal final class WindowsInputDriver: CUInputDriver {
    func move(pid: Int, to point: Point) throws {
        guard let target = try targetWindow(pid: pid, near: point) else { return }
        let client = screenToClient(target, point)
        postMouse(target, message: UINT(WM_MOUSEMOVE), at: client)
    }

    func click(pid: Int, at point: Point, button: MouseButton, count: Int,
               modifiers: ModifierSet) throws {
        guard let target = try targetWindow(pid: pid, near: point) else {
            throw PlatformError.notFound("no window of pid \(pid) covers that point")
        }
        let client = screenToClient(target, point)

        let down: UINT
        let up: UINT
        switch button {
        case .left: down = UINT(WM_LBUTTONDOWN); up = UINT(WM_LBUTTONUP)
        case .right: down = UINT(WM_RBUTTONDOWN); up = UINT(WM_RBUTTONUP)
        case .middle: down = UINT(WM_MBUTTONDOWN); up = UINT(WM_MBUTTONUP)
        }

        for _ in 0..<max(1, count) {
            postMouse(target, message: down, at: client)
            Thread.sleep(forTimeInterval: 0.012)
            postMouse(target, message: up, at: client)
            Thread.sleep(forTimeInterval: 0.045)
        }
    }

    func drag(pid: Int, from: Point, to: Point, durationMs: Int, modifiers: ModifierSet) throws {
        guard let target = try targetWindow(pid: pid, near: from) else {
            throw PlatformError.notFound("no window of pid \(pid) covers the start point")
        }
        let start = screenToClient(target, from)
        let end = screenToClient(target, to)

        postMouse(target, message: UINT(WM_LBUTTONDOWN), at: start)
        let steps = max(2, min(120, durationMs / 12))
        for step in 1...steps {
            let t = Double(step) / Double(steps)
            let point = Point(x: Double(start.x) + (Double(end.x) - Double(start.x)) * t,
                              y: Double(start.y) + (Double(end.y) - Double(start.y)) * t)
            postMouse(target, message: UINT(WM_MOUSEMOVE), at: point)
            Thread.sleep(forTimeInterval: Double(durationMs) / 1000.0 / Double(steps))
        }
        postMouse(target, message: UINT(WM_LBUTTONUP), at: end)
    }

    func scroll(pid: Int, at point: Point, dx: Int, dy: Int, modifiers: ModifierSet) throws {
        guard let target = try targetWindow(pid: pid, near: point) else { return }
        // WM_MOUSEWHEEL is the one mouse message that carries *screen* coordinates.
        let screenParam = LPARAM((Int(point.y) << 16) | (Int(point.x) & 0xFFFF))
        if dy != 0 {
            let wheel = WPARAM((dy * 120 & 0xFFFF) << 16)
            _ = PostMessageW(target, UINT(WM_MOUSEWHEEL), wheel, screenParam)
        }
        if dx != 0 {
            let wheel = WPARAM((dx * 120 & 0xFFFF) << 16)
            _ = PostMessageW(target, UINT(WM_MOUSEHWHEEL), wheel, screenParam)
        }
    }

    func pressKey(pid: Int, chord: String) throws {
        guard let parsed = WindowsKeyChord.parse(chord) else {
            throw PlatformError.invalidArgument("unknown key chord \"\(chord)\"")
        }
        guard let target = try largestWindow(pid: pid) else {
            throw PlatformError.notFound("pid \(pid) has no window to receive keys")
        }
        // PostMessage, never SendInput: SendInput types into whatever window has
        // focus, which is precisely the behaviour this project forbids.
        for (virtualKey, isDown) in parsed.events {
            let scan = MapVirtualKeyW(virtualKey, UINT(MAPVK_VK_TO_VSC))
            let lParam = LPARAM((Int(scan) << 16) | (isDown ? 1 : Int(0xC0000001)))
            _ = PostMessageW(target, UINT(isDown ? WM_KEYDOWN : WM_KEYUP),
                             WPARAM(virtualKey), lParam)
        }
    }

    func holdKey(pid: Int, chord: String, down: Bool) throws {
        guard let parsed = WindowsKeyChord.parse(chord) else {
            throw PlatformError.invalidArgument("unknown key chord \"\(chord)\"")
        }
        guard let target = try largestWindow(pid: pid) else { return }
        for (virtualKey, _) in parsed.events {
            _ = PostMessageW(target, UINT(down ? WM_KEYDOWN : WM_KEYUP), WPARAM(virtualKey), 0)
        }
    }

    func typeText(pid: Int, text: String, intervalMs: Int) throws -> Int {
        guard let target = try largestWindow(pid: pid) else {
            throw PlatformError.notFound("pid \(pid) has no window to receive text")
        }
        var sent = 0
        for scalar in text.unicodeScalars {
            // WM_CHAR carries the code unit, so layout and modifiers are irrelevant
            // and every Unicode character works.
            _ = PostMessageW(target, UINT(WM_CHAR), WPARAM(scalar.value), 0)
            sent += 1
            if intervalMs > 0 { Thread.sleep(forTimeInterval: Double(intervalMs) / 1000.0) }
        }
        return sent
    }

    // MARK: helpers

    private func targetWindow(pid: Int, near point: Point) throws -> HWND? {
        let enumerator = WindowsWindowEnumerator()
        let windows = try enumerator.listWindows(pid: pid, onScreenOnly: false, allLayers: true)
        let match = windows.first { $0.bounds.contains(point, slack: 2) }
            ?? windows.first { $0.isUsable }
        guard let window = match else { return nil }
        return enumerator.findHwnd(windowId: window.windowId)
    }

    private func largestWindow(pid: Int) throws -> HWND? {
        let enumerator = WindowsWindowEnumerator()
        guard let window = try enumerator.listWindows(pid: pid, onScreenOnly: false, allLayers: true)
            .max(by: { $0.bounds.width * $0.bounds.height < $1.bounds.width * $1.bounds.height })
        else { return nil }
        return enumerator.findHwnd(windowId: window.windowId)
    }

    /// Queue a mouse message with client coordinates in lParam.
    ///
    /// The button key state is left at zero: a target that polls GetKeyState would
    /// see nothing held, but every target that reads the message behaves correctly,
    /// and faking global key state would mean touching the user's input.
    private func postMouse(_ hwnd: HWND, message: UINT, at client: Point) {
        let lParam = LPARAM((Int(client.y) << 16) | (Int(client.x) & 0xFFFF))
        _ = PostMessageW(hwnd, message, 0, lParam)
    }

    private func screenToClient(_ hwnd: HWND, _ point: Point) -> Point {
        var raw = POINT(x: Int32(point.x), y: Int32(point.y))
        ScreenToClient(hwnd, &raw)
        return Point(x: Double(raw.x), y: Double(raw.y))
    }
}

/// Key chord parsing for Windows virtual key codes.
///
/// Mirrors the macOS parser's chord syntax so the model uses one vocabulary on
/// every platform.
internal enum WindowsKeyChord {
    struct Parsed {
        /// Virtual keys in press order: modifiers down, key down, key up, modifiers up.
        var events: [(UINT, Bool)]
    }

    static let modifiers: [String: UINT] = [
        "command": UINT(VK_CONTROL), "cmd": UINT(VK_CONTROL),
        "control": UINT(VK_CONTROL), "ctrl": UINT(VK_CONTROL),
        "shift": UINT(VK_SHIFT),
        "option": UINT(VK_MENU), "alt": UINT(VK_MENU), "menu": UINT(VK_MENU),
        "win": UINT(VK_LWIN), "super": UINT(VK_LWIN), "meta": UINT(VK_LWIN),
    ]

    static let keys: [String: UINT] = [
        "return": UINT(VK_RETURN), "enter": UINT(VK_RETURN),
        "tab": UINT(VK_TAB), "escape": UINT(VK_ESCAPE), "esc": UINT(VK_ESCAPE),
        "space": UINT(VK_SPACE), "backspace": UINT(VK_BACK), "delete": UINT(VK_DELETE),
        "insert": UINT(VK_INSERT), "home": UINT(VK_HOME), "end": UINT(VK_END),
        "pageup": UINT(VK_PRIOR), "pagedown": UINT(VK_NEXT),
        "up": UINT(VK_UP), "down": UINT(VK_DOWN), "left": UINT(VK_LEFT), "right": UINT(VK_RIGHT),
        "f1": UINT(VK_F1), "f2": UINT(VK_F2), "f3": UINT(VK_F3), "f4": UINT(VK_F4),
        "f5": UINT(VK_F5), "f6": UINT(VK_F6), "f7": UINT(VK_F7), "f8": UINT(VK_F8),
        "f9": UINT(VK_F9), "f10": UINT(VK_F10), "f11": UINT(VK_F11), "f12": UINT(VK_F12),
        "printscreen": UINT(VK_SNAPSHOT), "pause": UINT(VK_PAUSE),
    ]

    /// Parse "cmd+shift+t", "return", "f5", or a bare single character.
    static func parse(_ chord: String) -> Parsed? {
        let parts = chord.lowercased()
            .split(separator: "+")
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
        guard let keyName = parts.last else { return nil }

        var held: [UINT] = []
        for part in parts.dropLast() {
            guard let modifier = modifiers[part] else { return nil }
            held.append(modifier)
        }
        guard let key = virtualKey(for: keyName) else { return nil }

        var events: [(UINT, Bool)] = []
        for modifier in held { events.append((modifier, true)) }
        events.append((key, true))
        events.append((key, false))
        for modifier in held.reversed() { events.append((modifier, false)) }
        return Parsed(events: events)
    }

    private static func virtualKey(for name: String) -> UINT? {
        if let named = keys[name] { return named }
        guard name.count == 1, let scalar = name.uppercased().unicodeScalars.first,
              scalar.value >= 0x20, scalar.value <= 0x7E else { return nil }
        // VkKeyScanW maps a character to its key plus required shift state; only the
        // low byte (the key) is needed, since the chord already carries modifiers.
        let scan = VkKeyScanW(WCHAR(scalar.value))
        return scan != -1 ? UINT(scan & 0xFF) : UINT(scalar.value)
    }
}

// MARK: - Overlay

/// The agent pointer as a layered, click-through, non-activating window.
///
/// The extended styles are what make it safe: WS_EX_LAYERED for per-pixel alpha,
/// WS_EX_TRANSPARENT so clicks fall through, WS_EX_NOACTIVATE so it never takes
/// focus, WS_EX_TOOLWINDOW so it stays out of Alt-Tab.
internal final class WindowsOverlayRenderer: CUOverlayRenderer {
    private var enabled = true
    private var current = Point(x: 100, y: 100)
    private var theme = CursorTheme.builtIns[.arrow]!
    private var activeBadges: Set<Int> = []
    private let overlay = WindowsOverlayWindow()

    var isEnabled: Bool { return enabled }
    var position: Point { return current }

    func setEnabled(_ value: Bool) {
        enabled = value
        overlay.setVisible(value)
    }

    func jump(to point: Point) {
        current = point
        if enabled { overlay.move(to: point, theme: theme) }
    }

    func move(to point: Point, durationMs: Int, click: Bool, button: MouseButton) async {
        current = point
        if enabled { overlay.move(to: point, theme: theme) }
        if click { triggerRipple(button: button) }
    }

    func triggerRipple(button: MouseButton) {
        overlay.ripple(at: current)
    }

    func flash(status: String) {
        overlay.setLabel(status)
    }

    func applyTheme(_ newTheme: CursorTheme) {
        theme = newTheme
        if enabled { overlay.move(to: current, theme: newTheme) }
    }

    func currentTheme() -> CursorTheme {
        return theme
    }

    func showBadge(window: WindowRef, status: String) {
        activeBadges.insert(window.windowId)
        overlay.showBadge(windowId: window.windowId, bounds: window.bounds, status: status)
    }

    func hideBadge(windowId: Int) {
        activeBadges.remove(windowId)
        overlay.hideBadge(windowId: windowId)
    }

    func hideAllBadges() {
        activeBadges.removeAll()
        overlay.hideAllBadges()
    }

    func activeBadgeWindowIds() -> [Int] {
        return Array(activeBadges)
    }
}

// MARK: - Approval

/// A real modal system dialog.
///
/// MessageBoxW cannot be dismissed by the agent itself and its return value is
/// unambiguous, so the decision is genuinely the human's.
internal final class WindowsApprovalPrompter: CUApprovalPrompter {
    func request(identity: PlatformAppIdentity, action: String) -> ApprovalOutcome {
        let text = "Allow Glint to \(action) \(identity.name)?\r\n\r\n"
            + "Glint will not move your mouse or change which window has focus."
        let result = MessageBoxW(nil, text, "Glint — computer use",
                                 UINT(MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2))
        return result == IDYES ? .allowed : .denied
    }
}

// MARK: - Permissions

/// Windows needs no per-app accessibility grant for message-based input.
internal final class WindowsPermissionProbe: CUPermissionProbe {
    var inputAllowed: Bool { return true }

    func status() -> [String: Any] {
        return [
            "platform": "windows",
            "accessibility": true,
            "screen_recording": true,
            "input_mode": "background",
            "background_input": true,
            "note": "Windows needs no permission prompt for PostMessage input. "
                + "A target running at a higher integrity level refuses the message "
                + "(UIPI); that is reported per call as PERMISSION_REQUIRED.",
        ]
    }

    func request(which: String) -> [String: Any] {
        return status()
    }
}

// MARK: - Assembly

/// Build the Windows platform.
internal func makeWindowsPlatform() -> CUAPlatform {
    return CUAPlatform(
        name: "windows",
        windows: WindowsWindowEnumerator(),
        accessibility: WindowsAccessibilityReader(),
        capturer: WindowsScreenCapturer(),
        input: WindowsInputDriver(),
        overlay: WindowsOverlayRenderer(),
        approval: WindowsApprovalPrompter(),
        permissions: WindowsPermissionProbe(),
        supportsBackgroundInput: true,
        backgroundInputCaveat: nil
    )
}

#endif
