#if os(macOS)
import Cocoa
import ApplicationServices

let driver = InputDriver()
let cursor = VirtualCursor.shared

// MARK: - Operation handlers
//
// Every handler receives the decoded params and returns a JSON-ready dictionary.

func opPermissions(_ params: Params) throws -> [String: Any] {
    return permissionReport()
}

func opRequestPermissions(_ params: Params) throws -> [String: Any] {
    let which = (params.string("which") ?? "all").lowercased()
    var result: [String: Any] = [:]
    let wantsAccessibility = which == "all" || which == "accessibility"
    let wantsScreen = which == "all" || which == "screen-recording" || which == "screen_recording"

    // Asking from a background accessory app never surfaces the dialog, so the
    // helper briefly becomes a regular app while the system prompt is raised.
    let granted = withActivation { () -> (Bool, Bool) in
        let ax = wantsAccessibility ? requestAccessibility() : axTrusted()
        let screen = wantsScreen ? requestScreenRecording() : screenRecordingGranted()
        return (ax, screen)
    }
    if wantsAccessibility { result["accessibility_requested"] = granted.0 }
    if wantsScreen { result["screen_recording_requested"] = granted.1 }

    // Deep link to the exact pane, so a user whose switch is already off does not
    // have to hunt through System Settings.
    if let pane = params.string("open_pane") {
        switch pane.lowercased() {
        case "accessibility": openPrivacyPane("Accessibility")
        case "screen-recording", "screen_recording", "screen": openPrivacyPane("ScreenCapture")
        default: break
        }
    }

    result.merge(permissionReport()) { current, _ in current }
    return result
}

func opListApps(_ params: Params) throws -> [String: Any] {
    let query = params.string("query")?.lowercased()
    let runningOnly = params.bool("running_only") ?? false
    var apps = runningApplications()
    if !runningOnly {
        let installed = installedApplications()
        let runningIds = Set(apps.map { $0.bundleId })
        let runningNames = Set(apps.map { $0.name })
        for app in installed where !runningIds.contains(app.bundleId) && !runningNames.contains(app.name) {
            apps.append(app)
        }
    }
    if let query = query, !query.isEmpty {
        apps = apps.filter {
            $0.name.lowercased().contains(query) || $0.bundleId.lowercased().contains(query)
        }
    }
    return [
        "apps": apps.map { $0.json },
        "count": apps.count,
    ]
}

func opListWindows(_ params: Params) throws -> [String: Any] {
    let pid = params.int("pid")
    let onScreenOnly = params.bool("on_screen_only") ?? false
    var windows = windowList(pid: pid, includeOffscreen: !onScreenOnly, allLayers: false)
    if let query = params.string("query")?.lowercased(), !query.isEmpty {
        windows = windows.filter {
            $0.title.lowercased().contains(query) || $0.owner.lowercased().contains(query)
        }
    }
    return [
        "windows": windows.map { $0.json },
        "count": windows.count,
        "coordinate_space": "top-left global points; screens union origin",
        "screens_union": [
            "x": Double(screensUnion().minX), "y": Double(screensUnion().minY),
            "width": Double(screensUnion().width), "height": Double(screensUnion().height),
            "backing_scale": Double(NSScreen.main?.backingScaleFactor ?? 2),
        ],
    ]
}

func opSnapshot(_ params: Params) throws -> [String: Any] {
    let windowId = try params.requireInt("window_id")
    guard let window = findWindow(windowId: windowId) else {
        throw RPCError.notFound("window \(windowId) is gone; list windows again")
    }
    try ScopeRegistry.shared.assertAllows(window: window, action: "this action")
    _ = try authorizeApp(pid: window.pid, action: "读取窗口内容")
    ActivityBadge.shared.show(window: window)
    let limits = AXWalkLimits(
        maxElements: params.int("max_elements") ?? 250,
        maxDepth: params.int("max_depth") ?? 25
    )
    let query = params.string("query")
    guard let snapshot = walkWindow(pid: window.pid, windowId: windowId, limits: limits, query: query) else {
        throw RPCError.operation("accessibility tree of window \(windowId) could not be read")
    }
    SnapshotStore.shared.put(snapshot)

    var result: [String: Any] = [
        "snapshot_id": snapshot.id,
        "window_id": windowId,
        "pid": window.pid,
        "title": snapshot.windowTitle,
        "truncated": snapshot.truncated,
        "element_count": snapshot.nodes.count,
        "invalidated_snapshot_ids": SnapshotStore.shared.lastInvalidated,
        "window_frame": [
            "x": Double(snapshot.windowFrame.minX), "y": Double(snapshot.windowFrame.minY),
            "width": Double(snapshot.windowFrame.width), "height": Double(snapshot.windowFrame.height),
        ],
    ]
    let format = (params.string("tree_format") ?? "markdown").lowercased()
    if format == "markdown" || format == "both" {
        result["tree_markdown"] = renderSnapshotMarkdown(snapshot)
    }
    if format == "elements" || format == "both" {
        result["elements"] = renderSnapshotElements(snapshot)
    }
    if snapshot.nodes.isEmpty {
        result["degraded_reason"] = "ax_window_unresolved"
    }
    return result
}

func opScreenshot(_ params: Params) async throws -> [String: Any] {
    if let displayId = params.int("display_id") {
        let capture = try await WindowCapturer.shared.captureDisplay(displayId: CGDirectDisplayID(displayId),
                                                                     maxDimension: params.int("max_dimension"))
        return [
            "display_id": displayId,
            "pixel_width": capture.pixelWidth,
            "pixel_height": capture.pixelHeight,
            "mime_type": "image/png",
            "data": capture.pngData.base64EncodedString(),
        ]
    }
    let windowId = try params.requireInt("window_id")
    guard let window = findWindow(windowId: windowId) else {
        throw RPCError.notFound("window \(windowId) is gone; list windows again")
    }
    try ScopeRegistry.shared.assertAllows(window: window, action: "this action")
    let identity = try authorizeApp(pid: window.pid, action: "截图")
    ActivityBadge.shared.show(window: window)
    do {
        let capture = try await WindowCapturer.shared.capture(windowId: windowId,
                                                              maxDimension: params.int("max_dimension"))
        CursorBridge.shared.attach(window: window, scale: capture.scale)
        return [
            "window_id": windowId,
            "pid": window.pid,
            "title": window.title,
            "pixel_width": capture.pixelWidth,
            "pixel_height": capture.pixelHeight,
            "scale": Double(capture.scale),
            "window_frame": [
                "x": Double(window.bounds.minX), "y": Double(window.bounds.minY),
                "width": Double(window.bounds.width), "height": Double(window.bounds.height),
            ],
            "coordinate_space": "screenshot-pixels",
            "mime_type": "image/png",
            "app": identity.name,
            "data": capture.pngData.base64EncodedString(),
        ]
    } catch let error as CaptureError {
        if case .permissionDenied = error { throw RPCError.permission(error.description) }
        throw RPCError.operation(error.description)
    }
}

func opZoom(_ params: Params) async throws -> [String: Any] {
    let windowId = try params.requireInt("window_id")
    guard let window = findWindow(windowId: windowId) else {
        throw RPCError.notFound("window \(windowId) is gone")
    }
    _ = try authorizeApp(pid: window.pid, action: "截图")
    ActivityBadge.shared.show(window: window)
    let x1 = params.double("x1") ?? 0
    let y1 = params.double("y1") ?? 0
    let x2 = params.double("x2") ?? Double(window.bounds.width)
    let y2 = params.double("y2") ?? Double(window.bounds.height)
    let region = CGRect(x: x1, y: y1, width: x2 - x1, height: y2 - y1)
    let full = try await WindowCapturer.shared.capture(windowId: windowId)
    let cropped = try await cropScreenshot(full, window: window, region: region, padding: 24)
    return [
        "window_id": windowId,
        "region": ["x1": x1, "y1": y1, "x2": x2, "y2": y2],
        "pixel_width": cropped.pixelWidth,
        "pixel_height": cropped.pixelHeight,
        "mime_type": "image/png",
        "data": cropped.pngData.base64EncodedString(),
    ]
}

func opClick(_ params: Params) async throws -> [String: Any] {
    let windowId = try params.requireInt("window_id")
    guard let window = findWindow(windowId: windowId) else {
        throw RPCError.notFound("window \(windowId) is gone")
    }
    _ = try authorizeApp(pid: window.pid, action: "点击")
    ActivityBadge.shared.show(window: window)
    guard axTrusted() else {
        throw RPCError.permission("Accessibility permission is required to deliver input; call request_permissions")
    }
    let scale = windowScale(window)
    let target = try resolveTarget(params: params, window: window, scale: scale)
    let button = mouseButton(from: params)
    let count = min(3, max(1, params.int("count") ?? 1))
    let flags = modifiers(from: params)
    let animate = params.bool("animate") ?? true

    if animate {
        await cursor.move(toTG: target.global, durationMs: params.int("move_duration_ms") ?? 160,
                          click: false, button: params.string("button") ?? "left")
    } else {
        cursor.jump(toTG: target.global)
    }
    driver.click(pid: pid_t(window.pid), at: target.global, window: window,
                 button: button, count: count, modifiers: flags)
    if animate { cursor.triggerRipple(button: params.string("button") ?? "left") }
    return actionReport(method: "click", window: window, target: target.global,
                        extra: ["target": target.label, "button": params.string("button") ?? "left",
                                "count": count, "delivered_via": "CGEventPostToPid"])
}

func opDoubleClick(_ params: Params) async throws -> [String: Any] {
    var raw = params.raw
    raw["count"] = 2
    return try await opClick(Params(raw: raw))
}

func opRightClick(_ params: Params) async throws -> [String: Any] {
    var raw = params.raw
    raw["button"] = "right"
    return try await opClick(Params(raw: raw))
}

func opMouseMove(_ params: Params) async throws -> [String: Any] {
    let windowId = try params.requireInt("window_id")
    guard let window = findWindow(windowId: windowId) else { throw RPCError.notFound("window \(windowId) is gone") }
    try ScopeRegistry.shared.assertAllows(window: window, action: "this action")
    _ = try authorizeApp(pid: window.pid, action: "悬停")
    ActivityBadge.shared.show(window: window)
    let scale = windowScale(window)

    // A move with no coordinates re-centres the cursor on the window.
    if params.double("x") == nil {
        let center = CGPoint(x: window.bounds.midX, y: window.bounds.midY)
        await cursor.move(toTG: center, durationMs: params.int("move_duration_ms") ?? 160, click: false, button: "left")
        driver.mouseMove(pid: pid_t(window.pid), at: center, window: window)
        return actionReport(method: "mouse_move", window: window, target: center, extra: [:])
    }
    let target = try resolveTarget(params: params, window: window, scale: scale)
    await cursor.move(toTG: target.global, durationMs: params.int("move_duration_ms") ?? 160, click: false, button: "left")
    driver.mouseMove(pid: pid_t(window.pid), at: target.global, window: window)
    return actionReport(method: "mouse_move", window: window, target: target.global, extra: ["target": target.label])
}

func opDrag(_ params: Params) async throws -> [String: Any] {
    let windowId = try params.requireInt("window_id")
    guard let window = findWindow(windowId: windowId) else { throw RPCError.notFound("window \(windowId) is gone") }
    try ScopeRegistry.shared.assertAllows(window: window, action: "this action")
    _ = try authorizeApp(pid: window.pid, action: "拖拽")
    ActivityBadge.shared.show(window: window)
    guard axTrusted() else { throw RPCError.permission("Accessibility permission is required") }
    let scale = windowScale(window)

    func point(_ prefix: String) throws -> CGPoint {
        var raw: [String: Any] = [:]
        if let x = params.raw["\(prefix)_x"] { raw["x"] = x }
        if let y = params.raw["\(prefix)_y"] { raw["y"] = y }
        if let token = params.raw["\(prefix)_element_token"] { raw["element_token"] = token }
        if let rel = params.raw["relative"] { raw["relative"] = rel }
        if let wp = params.raw["window_points"] { raw["window_points"] = wp }
        return try resolveTarget(params: Params(raw: raw), window: window, scale: scale).global
    }

    let from = try point("from")
    let to = try point("to")
    let durationMs = params.int("duration_ms") ?? 420
    await cursor.move(toTG: from, durationMs: 140, click: false, button: "left")
    driver.drag(pid: pid_t(window.pid), from: from, to: to, window: window,
                durationMs: durationMs, modifiers: modifiers(from: params))
    await cursor.move(toTG: to, durationMs: max(60, durationMs / 2), click: false, button: "left")
    cursor.triggerRipple(button: "left")
    return actionReport(method: "drag", window: window, target: to,
                        extra: ["from": [Double(from.x), Double(from.y)], "to": [Double(to.x), Double(to.y)],
                                "duration_ms": durationMs, "delivered_via": "CGEventPostToPid"])
}

func opScroll(_ params: Params) async throws -> [String: Any] {
    let windowId = try params.requireInt("window_id")
    guard let window = findWindow(windowId: windowId) else { throw RPCError.notFound("window \(windowId) is gone") }
    try ScopeRegistry.shared.assertAllows(window: window, action: "this action")
    _ = try authorizeApp(pid: window.pid, action: "滚动")
    ActivityBadge.shared.show(window: window)
    guard axTrusted() else { throw RPCError.permission("Accessibility permission is required") }
    let scale = windowScale(window)

    let at: CGPoint
    if params.double("x") != nil {
        at = try resolveTarget(params: params, window: window, scale: scale).global
    } else if params.string("element_token") != nil {
        at = try resolveTarget(params: params, window: window, scale: scale).global
    } else {
        at = CGPoint(x: window.bounds.midX, y: window.bounds.midY)
    }
    // dx/dy in "lines"; positive dy scrolls content up (wheel down).
    let direction = params.string("direction")
    var deltaY = params.int("dy") ?? 0
    var deltaX = params.int("dx") ?? 0
    let amount = params.int("amount") ?? 3
    switch (direction ?? "").lowercased() {
    case "up": deltaY = -amount
    case "down": deltaY = amount
    case "left": deltaX = -amount
    case "right": deltaX = amount
    default: break
    }
    let pixelsPerLine = params.int("pixels_per_line") ?? 48
    guard deltaX != 0 || deltaY != 0 else {
        throw RPCError.invalidArgument("scroll needs dx/dy or direction plus amount")
    }
    cursor.jump(toTG: at)
    driver.scroll(pid: pid_t(window.pid), at: at, window: window,
                  deltaX: Int32(deltaX * pixelsPerLine), deltaY: Int32(deltaY * pixelsPerLine),
                  modifiers: modifiers(from: params))
    return actionReport(method: "scroll", window: window, target: at,
                        extra: ["dx": deltaX, "dy": deltaY, "pixels_per_line": pixelsPerLine])
}

func opTypeText(_ params: Params) async throws -> [String: Any] {
    let windowId = try params.requireInt("window_id")
    guard let window = findWindow(windowId: windowId) else { throw RPCError.notFound("window \(windowId) is gone") }
    try ScopeRegistry.shared.assertAllows(window: window, action: "this action")
    _ = try authorizeApp(pid: window.pid, action: "输入文字")
    ActivityBadge.shared.show(window: window, status: "Glint 正在输入")
    guard axTrusted() else { throw RPCError.permission("Accessibility permission is required") }
    let text = try params.requireString("text")
    let interval = params.int("interval_ms") ?? 4

    // Prefer AX insert into a known element: it is instant, unicode-safe and
    // does not race with the target's key handling.
    if let token = params.string("element_token"), !token.isEmpty {
        guard let node = SnapshotStore.shared.resolveToken(token, pid: window.pid, windowId: window.windowId) else {
            throw RPCError.notFound("element token \"\(token)\" is not part of a live snapshot")
        }
        let element = node.element
        AXUIElementSetMessagingTimeout(element, 2.0)
        var didSet = false
        if node.focused || (axBool(element, kAXFocusedAttribute) ?? false) {
            let err = AXUIElementSetAttributeValue(element, kAXSelectedTextAttribute as CFString, text as CFTypeRef)
            didSet = err == .success
        }
        if !didSet {
            AXUIElementSetAttributeValue(element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
            usleep(40_000)
            let err = AXUIElementSetAttributeValue(element, kAXSelectedTextAttribute as CFString, text as CFTypeRef)
            didSet = err == .success
        }
        if didSet {
            return actionReport(method: "type_text", window: window,
                                target: CGPoint(x: node.frame.midX, y: node.frame.midY),
                                extra: ["characters": text.count, "delivered_via": "AXSetAttribute(kAXSelectedText)"])
        }
        // Fall through to synthesized key events when AX refuses.
    }

    let at = params.double("x") != nil
        ? try resolveTarget(params: params, window: window, scale: windowScale(window)).global
        : CGPoint(x: window.bounds.midX, y: window.bounds.midY)
    cursor.jump(toTG: at)
    cursor.flash(status: "typing")
    let sent = driver.typeText(pid: pid_t(window.pid), text: text, intervalMs: interval)
    return actionReport(method: "type_text", window: window, target: at,
                        extra: ["characters": text.count, "events": sent, "delivered_via": "CGEventPostToPid(unicode)"])
}

func opPressKey(_ params: Params) async throws -> [String: Any] {
    // Key events are process-scoped, so a window is optional: an app with no
    // window at all (freshly launched, or between documents) still receives
    // shortcuts such as cmd+n.
    let target = try resolveProcessTarget(params)
    try ScopeRegistry.shared.assertAllows(pid: target.pid, name: target.window?.owner ?? "pid \(target.pid)", action: "this action")
    _ = try authorizeApp(pid: target.pid, action: "发送快捷键")
    if let window = target.window { ActivityBadge.shared.show(window: window, status: "Glint 正在按键") }
    guard axTrusted() else { throw RPCError.permission("Accessibility permission is required") }
    var chord = try params.requireString("key")
    if let extra = params.raw["modifiers"] as? [String], !extra.isEmpty {
        chord = (extra + [chord]).joined(separator: "+")
    }
    guard parseChord(chord) != nil else {
        throw RPCError.invalidArgument("unknown key chord \"\(chord)\"; use names like cmd+shift+t, return, escape, up")
    }
    let ok = driver.pressKey(pid: pid_t(target.pid), chord: chord)
    if !ok { throw RPCError.operation("key chord \"\(chord)\" could not be posted") }
    cursor.flash(status: chord)
    var extra: [String: Any] = ["key": chord, "repeats": params.int("repeats") ?? 1, "pid": target.pid]
    if let window = target.window {
        extra["window_id"] = window.windowId
        return actionReport(method: "press_key", window: window,
                            target: CGPoint(x: window.bounds.midX, y: window.bounds.midY), extra: extra)
    }
    return extra.merging(["method": "press_key", "real_cursor_untouched": true, "focus_unchanged": true]) { a, _ in a }
}

func opHoldKey(_ params: Params) async throws -> [String: Any] {
    let target = try resolveProcessTarget(params)
    _ = try authorizeApp(pid: target.pid, action: "按住按键")
    if let window = target.window { ActivityBadge.shared.show(window: window) }
    let chord = try params.requireString("key")
    let down = params.bool("down") ?? true
    guard driver.holdKey(pid: pid_t(target.pid), chord: chord, down: down) else {
        throw RPCError.invalidArgument("unknown key \"\(chord)\"")
    }
    var extra: [String: Any] = ["key": chord, "down": down, "pid": target.pid]
    if let window = target.window {
        extra["window_id"] = window.windowId
        return actionReport(method: "hold_key", window: window,
                            target: CGPoint(x: window.bounds.midX, y: window.bounds.midY), extra: extra)
    }
    extra["method"] = "hold_key"
    return extra
}

func opPerformAction(_ params: Params) async throws -> [String: Any] {
    let token = try params.requireString("element_token")
    let action = try params.requireString("action")
    if let snapshotId = token.split(separator: ":").first.map(String.init),
       let owner = SnapshotStore.shared.snapshotOwner(snapshotId) {
        _ = try authorizeApp(pid: owner.pid, action: "操作控件")
        if let window = findWindow(windowId: owner.windowId) {
            ActivityBadge.shared.show(window: window, status: "Glint 正在操作")
        }
    }
    guard let node = SnapshotStore.shared.resolveToken(token) else {
        throw RPCError.notFound("element token \"\(token)\" is not part of a live snapshot")
    }
    let err = AXUIElementPerformAction(node.element, action as CFString)
    guard err == .success else {
        throw RPCError.operation("AX action \"\(action)\" on \(token) failed with AXError \(err.rawValue); available: \(node.actions.joined(separator: ","))")
    }
    let windowId = params.int("window_id") ?? -1
    var extra: [String: Any] = ["element_token": token, "action": action, "role": node.role]
    if windowId > 0, let window = findWindow(windowId: windowId) {
        cursor.jump(toTG: CGPoint(x: node.frame.midX, y: node.frame.midY))
        extra["delivered_via"] = "AXUIElementPerformAction"
        return actionReport(method: "perform_action", window: window,
                            target: CGPoint(x: node.frame.midX, y: node.frame.midY), extra: extra)
    }
    return extra
}

func opSetValue(_ params: Params) async throws -> [String: Any] {
    let token = try params.requireString("element_token")
    let value = params.string("value") ?? ""
    if let snapshotId = token.split(separator: ":").first.map(String.init),
       let owner = SnapshotStore.shared.snapshotOwner(snapshotId) {
        _ = try authorizeApp(pid: owner.pid, action: "写入控件值")
        if let window = findWindow(windowId: owner.windowId) {
            ActivityBadge.shared.show(window: window, status: "Glint 正在写入")
        }
    }
    guard let node = SnapshotStore.shared.resolveToken(token) else {
        throw RPCError.notFound("element token \"\(token)\" is not part of a live snapshot")
    }
    AXUIElementSetMessagingTimeout(node.element, 2.0)
    let err = AXUIElementSetAttributeValue(node.element, kAXValueAttribute as CFString, value as CFTypeRef)
    guard err == .success else {
        throw RPCError.operation("setting AXValue on \(token) failed with AXError \(err.rawValue)")
    }
    return ["element_token": token, "value": value, "role": node.role]
}

func opActivate(_ params: Params) async throws -> [String: Any] {
    let pid = try params.requireInt("pid")
    guard let app = NSRunningApplication(processIdentifier: pid_t(pid)) else {
        throw RPCError.notFound("no running application with pid \(pid)")
    }
    let activated = app.activate(options: [.activateAllWindows])
    return ["pid": pid, "name": app.localizedName ?? "", "activated": activated]
}

func opRaiseWindow(_ params: Params) async throws -> [String: Any] {
    let windowId = try params.requireInt("window_id")
    guard let window = findWindow(windowId: windowId) else { throw RPCError.notFound("window \(windowId) is gone") }
    try ScopeRegistry.shared.assertAllows(window: window, action: "this action")
    _ = try authorizeApp(pid: window.pid, action: "置顶窗口")
    ActivityBadge.shared.show(window: window)
    guard let element = axWindowElement(pid: window.pid, windowId: windowId) else {
        throw RPCError.notFound("accessibility window for \(windowId) is not resolvable")
    }
    let err = AXUIElementPerformAction(element, kAXRaiseAction as CFString)
    if err != .success {
        _ = NSRunningApplication(processIdentifier: pid_t(window.pid))?.activate(options: [])
    }
    return ["window_id": windowId, "raised": err == .success]
}

func opLaunchApp(_ params: Params) async throws -> [String: Any] {
    let identifier = try params.requireString("app")
    let configuration = NSWorkspace.OpenConfiguration()
    configuration.activates = params.bool("activate") ?? false
    configuration.addsToRecentItems = false

    let url: URL?
    if identifier.hasPrefix("/") {
        url = URL(fileURLWithPath: identifier)
    } else if identifier.contains(".") && !identifier.hasSuffix(".app") {
        url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: identifier)
    } else {
        url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: identifier)
            ?? installedApplicationURL(named: identifier)
    }
    guard let target = url else { throw RPCError.notFound("application \"\(identifier)\" was not found") }

    let app = try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<NSRunningApplication, Error>) in
        NSWorkspace.shared.openApplication(at: target, configuration: configuration) { app, error in
            if let error = error { continuation.resume(throwing: RPCError.operation(error.localizedDescription)) }
            else if let app = app { continuation.resume(returning: app) }
            else { continuation.resume(throwing: RPCError.operation("launch returned no application")) }
        }
    }
    // Give the app a moment to publish its first window.
    usleep(600_000)
    return [
        "bundle_id": app.bundleIdentifier ?? "",
        "name": app.localizedName ?? "",
        "pid": Int(app.processIdentifier),
        "path": target.path,
        "activated": app.isActive,
        "windows": windowList(pid: Int(app.processIdentifier), includeOffscreen: false)
            .map { $0.json },
    ]
}

func installedApplicationURL(named name: String) -> URL? {
    let lower = name.lowercased()
    for app in installedApplications() {
        if app.name.lowercased() == lower || app.bundleId.lowercased() == lower
            || (app.path as NSString).lastPathComponent.lowercased() == "\(lower).app" {
            return URL(fileURLWithPath: app.path)
        }
    }
    return nil
}

func opCursorState(_ params: Params) throws -> [String: Any] {
    return [
        "enabled": cursor.isEnabled,
        "position": CursorBridge.shared.currentGlobal(),
    ]
}

func opCursorSetEnabled(_ params: Params) throws -> [String: Any] {
    let enabled = params.bool("enabled") ?? true
    cursor.setEnabled(enabled)
    CursorBridge.shared.enabled = enabled
    return ["enabled": enabled]
}

func actionReport(method: String, window: WinInfo, target: CGPoint, extra: [String: Any]) -> [String: Any] {
    var result: [String: Any] = [
        "method": method,
        "window_id": window.windowId,
        "pid": window.pid,
        "target_global": ["x": Double(target.x), "y": Double(target.y)],
        "agent_cursor": CursorBridge.shared.currentGlobal(),
        "real_cursor_untouched": true,
        "focus_unchanged": true,
    ]
    for (key, value) in extra { result[key] = value }
    return result
}

// MARK: - Cursor bookkeeping shared with the overlay

final class CursorBridge {
    static let shared = CursorBridge()
    var enabled = true
    private(set) var lastWindow: WinInfo?
    private(set) var scale: CGFloat = 2

    func attach(window: WinInfo, scale: CGFloat) {
        lastWindow = window
        self.scale = scale
    }

    func currentGlobal() -> [String: Any] {
        let position = cursor.positionTG
        return ["x": Double(position.x), "y": Double(position.y)]
    }
}

#endif  // os(macOS)
