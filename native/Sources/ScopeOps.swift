#if os(macOS)
import Cocoa

/// Scope management and scope-aware listing.
///
/// `computer_use_scope` is deliberately its own tool rather than an argument on
/// every action: setting a scope is a decision about the whole session, and the
/// model should state it once, in one place, where it can be logged and shown to
/// the user.

func opScopeStatus(_ params: Params) throws -> [String: Any] {
    var result: [String: Any] = ["scoped": ScopeRegistry.shared.active != nil]
    if let scope = ScopeRegistry.shared.active {
        result["scope"] = scope.json
    }
    result["badges"] = ActivityBadge.shared.activeWindowIds()
    // One call reports the whole tier state: machine on/off, per-app grants, where
    // the file lives. Callers do not have to stitch two shapes together.
    result["access"] = AccessRegistry.shared.snapshot()
    return result
}

func opScopeSet(_ params: Params) throws -> [String: Any] {
    let action = (params.string("action") ?? "status").lowercased()

    if action == "clear" || action == "release" {
        ScopeRegistry.shared.set(nil)
        ActivityBadge.shared.hideAll()
        return ["scoped": false, "note": "Scope cleared: every authorized app is reachable again."]
    }

    if action == "app" {
        let query = try params.requireString("app")
        let resolved = try resolveApp(query: query)
        _ = try authorizeApp(pid: resolved.pid, action: "把操作范围限定到")
        let scope = Scope(kind: .app, pid: resolved.pid, bundleId: resolved.bundleId,
                          windowId: nil, displayName: resolved.name, setAt: Date())
        ScopeRegistry.shared.set(scope)
        // Badge every visible window of the app so the boundary is visible.
        for window in windowList(pid: resolved.pid, includeOffscreen: false) {
            ActivityBadge.shared.show(window: window)
        }
        return [
            "scoped": true,
            "scope": scope.json,
            "windows_in_scope": windowList(pid: resolved.pid, includeOffscreen: false).map { $0.json },
        ]
    }

    if action == "window" {
        let windowId = try params.requireInt("window_id")
        guard let window = findWindow(windowId: windowId) else {
            throw RPCError.notFound("window \(windowId) is gone; list windows again")
        }
        let identity = try authorizeApp(pid: window.pid, action: "把操作范围限定到")
        let scope = Scope(kind: .window, pid: window.pid, bundleId: identity.bundleId,
                          windowId: windowId,
                          displayName: window.title.isEmpty ? "\(identity.name) window" : window.title,
                          setAt: Date())
        ScopeRegistry.shared.set(scope)
        ActivityBadge.shared.show(window: window)
        return [
            "scoped": true,
            "scope": scope.json,
            "window": window.json,
        ]
    }

    throw RPCError.invalidArgument("action must be one of: app, window, clear, status")
}

func opScopeListWindows(_ params: Params) throws -> [String: Any] {
    // The scoped listing is the token-saving path: it returns only the windows the
    // agent may actually touch, instead of the whole desktop.
    guard let scope = ScopeRegistry.shared.active else {
        return try opListWindows(params)
    }
    var windows = windowList(pid: scope.pid, includeOffscreen: true)
        .filter { scope.allowsWindow($0) }
    if let query = params.string("query")?.lowercased(), !query.isEmpty {
        windows = windows.filter {
            $0.title.lowercased().contains(query) || $0.owner.lowercased().contains(query)
        }
    }
    return [
        "scoped": true,
        "scope": scope.json,
        "windows": windows.map { $0.json },
        "count": windows.count,
        "coordinate_space": "top-left global points",
    ]
}

/// Resolve an app by bundle id, exact name, or a unique prefix of either.
func resolveApp(query: String) throws -> AppIdentity {
    let needle = query.lowercased()
    let running = runningApplications()
    func match(_ apps: [AppInfo]) -> AppInfo? {
        if let exact = apps.first(where: {
            $0.bundleId.lowercased() == needle || $0.name.lowercased() == needle
        }) { return exact }
        let partial = apps.filter {
            $0.bundleId.lowercased().contains(needle) || $0.name.lowercased().contains(needle)
        }
        return partial.count == 1 ? partial[0] : nil
    }
    if let found = match(running) {
        return identity(of: found.pid)
    }
    if let found = match(installedApplications()) {
        // Not running yet: launch it in the background, then re-identify by pid.
        let result = try awaitLaunch(path: found.path)
        return result
    }
    throw RPCError.notFound("no application matches \"\(query)\"; call computer_use_list_apps to see the installed apps")
}

/// Synchronous launch used from scope setup; the model sees the resulting pid.
private func awaitLaunch(path: String) throws -> AppIdentity {
    let configuration = NSWorkspace.OpenConfiguration()
    configuration.activates = false
    configuration.addsToRecentItems = false
    let semaphore = DispatchSemaphore(value: 0)
    var launched: NSRunningApplication?
    var failure: Error?
    NSWorkspace.shared.openApplication(at: URL(fileURLWithPath: path), configuration: configuration) { app, error in
        launched = app
        failure = error
        semaphore.signal()
    }
    _ = semaphore.wait(timeout: .now() + 10)
    if let failure = failure {
        throw RPCError.operation("could not launch \(path): \(failure.localizedDescription)")
    }
    guard let app = launched else {
        throw RPCError.operation("launching \(path) returned no application")
    }
    usleep(700_000)
    return identity(of: Int(app.processIdentifier))
}

#endif  // os(macOS)
