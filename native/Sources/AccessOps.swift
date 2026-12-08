#if os(macOS)
import Cocoa

/// Explicit grant and revocation of computer-use authority.
///
/// These exist so a human (through the model) can hand over control and take it
/// back without editing a settings file. Every grant shows a dialog, even when the
/// app was previously granted, so the confirmation is never silent — and the
/// machine-level grant is always its own, unambiguous choice.

func opAccessGrant(_ params: Params) throws -> [String: Any] {
    // A machine-wide grant needs no app name; a per-app grant does.
    if (params.string("level") ?? "").lowercased() == "machine" {
        return try grantMachineAccess()
    }

    let query = try params.requireString("app")
    let resolved = try resolveApp(query: query)
    switch requestAppAccess(resolved, reason: "智能体想要操作\(resolved.name)。") {
    case .allowed(_, let tier):
        var result: [String: Any] = [
            "granted": true,
            "app": resolved.name,
            "bundle_id": resolved.bundleId,
            "pid": resolved.pid,
            "tier": tier.rawValue,
        ]
        if tier == .machine {
            result["scope"] = "all applications on this machine"
        }
        return result
    case .denied:
        return [
            "granted": false,
            "app": resolved.name,
            "bundle_id": resolved.bundleId,
            "note": "The user declined. Do not ask again for this app unless the user brings it up.",
        ]
    case .notApprovable(let message):
        throw RPCError.permission(message)
    }
}

/// Ask for the highest tier: every application, no further prompts.
///
/// Deliberately a separate dialog from the per-app one, phrased as a machine grant,
/// so nobody grants it by clicking through a list of app names.
private func grantMachineAccess() throws -> [String: Any] {
    var allowed = false

    func present() {
        let previousPolicy = NSApp.activationPolicy()
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)

        let alert = NSAlert()
        alert.messageText = "允许 Glint 操作这台 Mac 上的所有应用？"
        alert.informativeText = [
            "这是最高级别的授权：之后智能体操作任何应用都不会再询问你。",
            "",
            "你的真实鼠标与键盘始终不会被接管，焦点也不会被抢走。",
            "每个被操作的窗口左上角都会显示标记，出现时你能看见。",
            "",
            "如果只想授权单个应用，请取消并在需要时选择「仅此应用」。",
            "随时可用 glint_access action=revoke level=all 撤销。",
        ].joined(separator: "\n")
        alert.alertStyle = .warning
        alert.icon = NSImage(systemSymbolName: "exclamationmark.shield", accessibilityDescription: nil)
        alert.addButton(withTitle: "取消")
        alert.addButton(withTitle: "允许所有应用")
        if let cancel = alert.buttons.first { cancel.keyEquivalent = "\u{1b}" }

        if alert.runModal() == .alertSecondButtonReturn {
            AccessRegistry.shared.allowMachine()
            allowed = true
        }
        NSApp.setActivationPolicy(previousPolicy)
        NSApp.activate(ignoringOtherApps: true)
    }

    if Thread.isMainThread { present() } else { DispatchQueue.main.sync { present() } }

    if !allowed {
        return ["granted": false, "level": "machine",
                "note": "The user declined a machine-wide grant. Continue asking per app."]
    }
    return ["granted": true, "level": "machine", "tier": AccessTier.machine.rawValue,
            "access": AccessRegistry.shared.snapshot()]
}

/// Withdraw every grant at once, including a machine grant and any denials.
func opAccessRevokeAll(_ params: Params) throws -> [String: Any] {
    AccessRegistry.shared.revokeAll()
    // A scope that pointed at a now-unauthorized app must go too, or the agent
    // would keep naming an app it can no longer touch.
    ScopeRegistry.shared.set(nil)
    ActivityBadge.shared.hideAll()
    return ["revoked": "all", "access": AccessRegistry.shared.snapshot()]
}

func opAccessRevoke(_ params: Params) throws -> [String: Any] {
    let query = try params.requireString("app")
    let needle = query.lowercased()
    let grants = AccessRegistry.shared.all()
    let matches = grants.filter {
        $0.bundleId.lowercased() == needle
            || $0.displayName.lowercased() == needle
            || $0.bundleId.lowercased().contains(needle)
            || $0.displayName.lowercased().contains(needle)
    }
    guard !matches.isEmpty else {
        throw RPCError.notFound("no access grant matches \"\(query)\"")
    }
    if matches.count > 1, let exact = matches.first(where: {
        $0.bundleId.lowercased() == needle || $0.displayName.lowercased() == needle
    }) {
        AccessRegistry.shared.revokeApp(bundleId: exact.bundleId)
        return ["revoked": [exact.displayName], "bundle_ids": [exact.bundleId]]
    }
    if matches.count > 1 {
        throw RPCError.invalidArgument(
            "\"\(query)\" matches several grants: " + matches.map { $0.displayName }.joined(separator: ", "))
    }
    let target = matches[0]
    AccessRegistry.shared.revokeApp(bundleId: target.bundleId)

    // A revoked app must also drop out of any scope that pointed at it, otherwise
    // the scope would keep naming an app the agent may no longer touch.
    if let scope = ScopeRegistry.shared.active, scope.bundleId == target.bundleId {
        ScopeRegistry.shared.set(nil)
        ActivityBadge.shared.hideAll()
    }
    return ["revoked": [target.displayName], "bundle_ids": [target.bundleId]]
}

#endif  // os(macOS)
