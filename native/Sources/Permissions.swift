#if os(macOS)
import Cocoa
import ApplicationServices

func axTrusted() -> Bool { return AXIsProcessTrusted() }

func screenRecordingGranted() -> Bool {
    // CGPreflightScreenCaptureAccess is the supported way to read the TCC state
    // without triggering a prompt.
    if #available(macOS 10.15, *) {
        return CGPreflightScreenCaptureAccess()
    }
    return true
}

func requestAccessibility() -> Bool {
    let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
    return AXIsProcessTrustedWithOptions(options)
}

func requestScreenRecording() -> Bool {
    if #available(macOS 10.15, *) {
        return CGRequestScreenCaptureAccess()
    }
    return true
}

/// Open a System Settings privacy pane. Used as a fallback because macOS only
/// shows a TCC prompt once per bundle identity per boot: after a denial the user
/// must flip the switch themselves, and this lands them on the right pane.
func openPrivacyPane(_ pane: String) {
    let url = "x-apple.systempreferences:com.apple.preference.security?Privacy_\(pane)"
    if let target = URL(string: url) {
        NSWorkspace.shared.open(target)
    }
}

/// Bring the helper forward just long enough for a TCC prompt to be presented.
/// The prompt is attached to an active application; a background accessory app
/// would never show it.
func withActivation<T>(_ body: () -> T) -> T {
    let previous = NSApp.activationPolicy()
    NSApp.setActivationPolicy(.regular)
    NSApp.activate(ignoringOtherApps: true)
    let result = body()
    DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) {
        NSApp.setActivationPolicy(previous)
    }
    return result
}

func permissionReport() -> [String: Any] {
    return [
        "accessibility": axTrusted(),
        "screen_recording": screenRecordingGranted(),
        "session_locked": sessionLocked(),
        "helper_pid": Int(ProcessInfo.processInfo.processIdentifier),
        "helper_path": Bundle.main.bundlePath,
        "bundle_id": Bundle.main.bundleIdentifier ?? "",
    ]
}

func sessionLocked() -> Bool {
    guard let dict = CGSessionCopyCurrentDictionary() as? [String: Any] else { return false }
    let locked = dict["CGSSessionScreenIsLocked"] as? Bool ?? false
    return locked
}

enum RPCError: Error, CustomStringConvertible {
    case invalidArgument(String)
    case notFound(String)
    case permission(String)
    case notAuthorized(String)
    case outOfScopeInternal(String)
    case operation(String)

    var code: String {
        switch self {
        case .invalidArgument: return "INVALID_ARGUMENT"
        case .notFound: return "NOT_FOUND"
        case .permission: return "PERMISSION_REQUIRED"
        case .notAuthorized: return "APP_NOT_AUTHORIZED"
        case .outOfScopeInternal: return "OUT_OF_SCOPE"
        case .operation: return "OPERATION_FAILED"
        }
    }

    var description: String {
        switch self {
        case .invalidArgument(let m), .notFound(let m), .permission(let m),
             .notAuthorized(let m), .outOfScopeInternal(let m), .operation(let m):
            return m
        }
    }
}

// MARK: - Parameter helpers

struct Params {
    let raw: [String: Any]

    func int(_ key: String) -> Int? {
        if let n = raw[key] as? NSNumber { return n.intValue }
        if let s = raw[key] as? String { return Int(s) }
        return nil
    }

    func double(_ key: String) -> Double? {
        if let n = raw[key] as? NSNumber { return n.doubleValue }
        if let s = raw[key] as? String { return Double(s) }
        return nil
    }

    func string(_ key: String) -> String? { return raw[key] as? String }
    func bool(_ key: String) -> Bool? {
        if let b = raw[key] as? Bool { return b }
        if let n = raw[key] as? NSNumber { return n.boolValue }
        return nil
    }

    func requireInt(_ key: String) throws -> Int {
        guard let value = int(key) else { throw RPCError.invalidArgument("missing required integer \"\(key)\"") }
        return value
    }

    func requireString(_ key: String) throws -> String {
        guard let value = string(key), !value.isEmpty else {
            throw RPCError.invalidArgument("missing required string \"\(key)\"")
        }
        return value
    }
}

func modifiers(from params: Params) -> CGEventFlags {
    var flags: CGEventFlags = []
    guard let list = params.raw["modifiers"] as? [String] else { return flags }
    for name in list {
        if let flag = modifierFlags[name.lowercased()] { flags.insert(flag) }
    }
    return flags
}

func mouseButton(from params: Params) -> CGMouseButton {
    switch (params.string("button") ?? "left").lowercased() {
    case "right": return .right
    case "middle", "center": return .center
    default: return .left
    }
}

/// Resolve a click target into a top-left global point plus the source form.
func resolveTarget(params: Params, window: WinInfo, scale: CGFloat) throws -> (global: CGPoint, label: String) {
    if let token = params.string("element_token"), !token.isEmpty {
        guard let node = SnapshotStore.shared.resolveToken(token, pid: window.pid, windowId: window.windowId) else {
            throw RPCError.notFound("element token \"\(token)\" is not part of a live snapshot for this window; take a fresh snapshot")
        }
        let frame = node.frame
        guard frame.width > 0, frame.height > 0 else {
            throw RPCError.invalidArgument("element \(token) reports an empty bounds; address it with screenshot pixels instead")
        }
        let center = CGPoint(x: frame.midX, y: frame.midY)
        return (center, "element \(token) \(node.role)")
    }

    guard let x = params.double("x"), let y = params.double("y") else {
        throw RPCError.invalidArgument("provide either element_token or screenshot pixel x,y")
    }
    let relative = params.bool("relative") ?? false
    let global: CGPoint
    if relative {
        // integer thousandths of the window rect
        global = CGPoint(
            x: window.bounds.minX + window.bounds.width * CGFloat(x) / 1000.0,
            y: window.bounds.minY + window.bounds.height * CGFloat(y) / 1000.0
        )
    } else if params.bool("window_points") ?? false {
        global = CGPoint(x: window.bounds.minX + CGFloat(x), y: window.bounds.minY + CGFloat(y))
    } else {
        global = CGPoint(x: window.bounds.minX + CGFloat(x) / scale, y: window.bounds.minY + CGFloat(y) / scale)
    }
    // Reject points outside the window so a bad conversion never clicks the desktop.
    let slack: CGFloat = 2
    guard global.x >= window.bounds.minX - slack, global.x <= window.bounds.maxX + slack,
          global.y >= window.bounds.minY - slack, global.y <= window.bounds.maxY + slack else {
        throw RPCError.invalidArgument("point (\(x),\(y)) maps outside window \(window.windowId) bounds; take a fresh screenshot")
    }
    return (global, "pixel (\(Int(x)),\(Int(y)))")
}

func windowScale(_ window: WinInfo) -> CGFloat {
    return backingScale(forTG: window.bounds)
}

/// Where a process-scoped action goes: an explicit window, or just the process.
struct ProcessTarget {
    let pid: Int
    let window: WinInfo?
}

/// Resolve either `window_id` or `pid` for actions that do not need geometry.
///
/// Key events are delivered to a process, not a window, so requiring a window
/// would make it impossible to send cmd+n to an app that has no window open yet.
func resolveProcessTarget(_ params: Params) throws -> ProcessTarget {
    if let windowId = params.int("window_id") {
        guard let window = findWindow(windowId: windowId) else {
            throw RPCError.notFound("window \(windowId) is gone; list windows again")
        }
        return ProcessTarget(pid: window.pid, window: window)
    }
    if let pid = params.int("pid") {
        guard NSRunningApplication(processIdentifier: pid_t(pid)) != nil else {
            throw RPCError.notFound("no running application with pid \(pid)")
        }
        // Attach the app's main window when there is one, purely for reporting
        // the agent cursor position; a windowless app is still a valid target.
        let windows = windowList(pid: pid, includeOffscreen: false)
        let main = windows.max { ($0.bounds.width * $0.bounds.height) < ($1.bounds.width * $1.bounds.height) }
        return ProcessTarget(pid: pid, window: main)
    }
    throw RPCError.invalidArgument("provide either window_id or pid")
}

#endif  // os(macOS)
