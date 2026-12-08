import Cocoa

/// Explicit grant and revocation of per-app access.
///
/// These exist so the human (through the model) can hand over control and take it
/// back without digging into a settings file. `access_grant` always shows the
/// approval dialog, even if the app was previously granted, so the confirmation is
/// never silent.

func opAccessGrant(_ params: Params) throws -> [String: Any] {
    let query = try params.requireString("app")
    let resolved = try resolveApp(query: query)
    switch requestAppAccess(resolved, reason: "智能体想要操作\(resolved.name)。") {
    case .allowed:
        return [
            "granted": true,
            "app": resolved.name,
            "bundle_id": resolved.bundleId,
            "pid": resolved.pid,
        ]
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
        AccessRegistry.shared.revoke(bundleId: exact.bundleId)
        return ["revoked": [exact.displayName], "bundle_ids": [exact.bundleId]]
    }
    if matches.count > 1 {
        throw RPCError.invalidArgument(
            "\"\(query)\" matches several grants: " + matches.map { $0.displayName }.joined(separator: ", "))
    }
    let target = matches[0]
    AccessRegistry.shared.revoke(bundleId: target.bundleId)

    // A revoked app must also drop out of any scope that pointed at it, otherwise
    // the scope would keep naming an app the agent may no longer touch.
    if let scope = ScopeRegistry.shared.active, scope.bundleId == target.bundleId {
        ScopeRegistry.shared.set(nil)
        ActivityBadge.shared.hideAll()
    }
    return ["revoked": [target.displayName], "bundle_ids": [target.bundleId]]
}
