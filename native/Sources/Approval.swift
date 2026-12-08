import Cocoa
import Foundation

/// Per-application access grants.
///
/// Computer use is never blanket-approved. Each application is authorized once,
/// by name, through a dialog the human must confirm — the same contract a user
/// expects from a screen-sharing or remote-control permission, and the reason a
/// stray instruction can't quietly start driving the wrong app.
///
/// Grants live in Application Support rather than UserDefaults so they are easy to
/// audit, back up, and delete:
///   ~/Library/Application Support/DSH Computer Use/access.json
struct AccessGrant: Codable {
    var bundleId: String
    var displayName: String
    var grantedAt: Date
    var lastUsedAt: Date?
    /// Denials are remembered too, so the agent stops asking the human to
    /// reconsider every single turn.
    var denied: Bool
}

final class AccessRegistry {
    static let shared = AccessRegistry()

    private let lock = NSLock()
    private var grants: [String: AccessGrant] = [:]
    private var loaded = false

    private var directory: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support")
        return base.appendingPathComponent("DSH Computer Use", isDirectory: true)
    }

    private var fileURL: URL { return directory.appendingPathComponent("access.json") }

    private func loadIfNeeded() {
        guard !loaded else { return }
        loaded = true
        guard let data = try? Data(contentsOf: fileURL) else { return }
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        if let decoded = try? decoder.decode([String: AccessGrant].self, from: data) {
            grants = decoded
        }
    }

    private func persist() {
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            let data = try encoder.encode(grants)
            // 0600: this file is a list of apps an agent may drive.
            try data.write(to: fileURL, options: .atomic)
            try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: fileURL.path)
        } catch {
            // A failed write must not silently look like success; the caller still
            // gets a live in-memory grant, and the next launch re-asks.
            writeStderr("access.json write failed: \(error.localizedDescription)\n")
        }
    }

    // MARK: Queries

    func grant(for bundleId: String) -> AccessGrant? {
        lock.lock(); defer { lock.unlock() }
        loadIfNeeded()
        return grants[bundleId]
    }

    func isAllowed(_ bundleId: String) -> Bool {
        guard let grant = grant(for: bundleId) else { return false }
        return !grant.denied
    }

    func isDenied(_ bundleId: String) -> Bool {
        return grant(for: bundleId)?.denied == true
    }

    func allow(bundleId: String, displayName: String) {
        lock.lock()
        loadIfNeeded()
        var existing = grants[bundleId] ?? AccessGrant(bundleId: bundleId, displayName: displayName,
                                                       grantedAt: Date(), lastUsedAt: nil, denied: false)
        existing.denied = false
        existing.grantedAt = Date()
        existing.displayName = displayName
        grants[bundleId] = existing
        let snapshot = grants
        lock.unlock()
        persistSnapshot(snapshot)
    }

    func deny(bundleId: String, displayName: String) {
        lock.lock()
        loadIfNeeded()
        grants[bundleId] = AccessGrant(bundleId: bundleId, displayName: displayName,
                                       grantedAt: Date(), lastUsedAt: nil, denied: true)
        let snapshot = grants
        lock.unlock()
        persistSnapshot(snapshot)
    }

    func revoke(bundleId: String) {
        lock.lock()
        loadIfNeeded()
        grants.removeValue(forKey: bundleId)
        let snapshot = grants
        lock.unlock()
        persistSnapshot(snapshot)
    }

    func touch(bundleId: String) {
        lock.lock()
        loadIfNeeded()
        grants[bundleId]?.lastUsedAt = Date()
        let snapshot = grants
        lock.unlock()
        persistSnapshot(snapshot)
    }

    private func persistSnapshot(_ snapshot: [String: AccessGrant]) {
        lock.lock()
        grants = snapshot
        lock.unlock()
        persist()
    }

    func all() -> [AccessGrant] {
        lock.lock(); defer { lock.unlock() }
        loadIfNeeded()
        return grants.values.sorted { $0.displayName.localizedCaseInsensitiveCompare($1.displayName) == .orderedAscending }
    }

    func json(for grants: [AccessGrant]) -> [[String: Any]] {
        let formatter = ISO8601DateFormatter()
        return grants.map { grant in
            var entry: [String: Any] = [
                "bundle_id": grant.bundleId,
                "name": grant.displayName,
                "allowed": !grant.denied,
                "granted_at": formatter.string(from: grant.grantedAt),
            ]
            if let used = grant.lastUsedAt { entry["last_used_at"] = formatter.string(from: used) }
            return entry
        }
    }
}

// MARK: - Identity of a target process

struct AppIdentity {
    let pid: Int
    let bundleId: String
    let name: String
    /// Whether the app counts as something a human would recognize and approve;
    /// helpers and agents cannot be approved, which prevents loops.
    let isApprovable: Bool
}

func identity(of pid: Int) -> AppIdentity {
    guard let app = NSRunningApplication(processIdentifier: pid_t(pid)) else {
        return AppIdentity(pid: pid, bundleId: "", name: "pid \(pid)", isApprovable: false)
    }
    let bundleId = app.bundleIdentifier ?? ""
    let name = app.localizedName ?? bundleId
    // System daemons and our own helper are not meaningful approval targets.
    let mine = app.bundleIdentifier == Bundle.main.bundleIdentifier
    return AppIdentity(pid: pid, bundleId: bundleId, name: name, isApprovable: !mine && !bundleId.isEmpty)
}

// MARK: - The approval dialog

/// Outcome of an access decision, mirroring what the model is told.
enum AccessDecision {
    case allowed(grantedNow: Bool)
    case denied
    case notApprovable(String)
}

/// Ask the human, in a real modal dialog, whether the agent may operate this app.
///
/// The dialog names the application, states exactly what it enables, and offers a
/// persistent "Don't Allow" so a refusal is respected instead of re-asked. It is
/// the only place where the agent's authority expands.
func requestAppAccess(_ identity: AppIdentity, reason: String?) -> AccessDecision {
    guard identity.isApprovable else {
        return .notApprovable("\(identity.name) cannot be authorized for computer use")
    }

    var decision: AccessDecision = .denied

    func present() {
        let previousPolicy = NSApp.activationPolicy()
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)

        let alert = NSAlert()
        alert.messageText = "允许“Glint”操作\(identity.name)？"
        alert.informativeText = [
            reason ?? "智能体请求查看并操作这个应用的窗口。",
            "",
            "它可以看到该应用的窗口内容（截图与无障碍信息），并在其中点击、输入和滚动。",
            "你的真实鼠标和键盘不会被接管，焦点也不会被抢走；被操作的应用左上角会显示一个标记。",
            "",
            "控制范围仅限这个应用，直到你在设置里撤销。",
        ].joined(separator: "\n")
        alert.alertStyle = .informational
        alert.icon = NSImage(systemSymbolName: "cursorarrow.rays", accessibilityDescription: nil)
        alert.addButton(withTitle: "允许")
        alert.addButton(withTitle: "不允许")

        // Accessory apps cannot show a modal sheet, so run the alert as a
        // standalone modal window while the helper temporarily becomes regular.
        let response = alert.runModal()
        if response == .alertFirstButtonReturn {
            AccessRegistry.shared.allow(bundleId: identity.bundleId, displayName: identity.name)
            decision = .allowed(grantedNow: true)
        } else {
            AccessRegistry.shared.deny(bundleId: identity.bundleId, displayName: identity.name)
            decision = .denied
        }
        NSApp.setActivationPolicy(previousPolicy)
        NSApp.activate(ignoringOtherApps: true)
    }

    if Thread.isMainThread {
        present()
    } else {
        DispatchQueue.main.sync { present() }
    }
    return decision
}

/// Gate every action through the grant table, prompting on first use.
///
/// - Parameter promptIfNeeded: false for read-only observation on an app that is
///   already allowed, true otherwise.
/// - Throws: `RPCError.permission` with code `APP_NOT_AUTHORIZED` when the human
///   declined, so the model can report it instead of retrying forever.
func authorizeApp(pid: Int, action: String) throws -> AppIdentity {
    let identity = identity(of: pid)
    if !identity.isApprovable {
        // Windowless system surfaces still deserve a clear answer.
        throw RPCError.permission("\(action) targets \(identity.name), which is not an app that can be authorized")
    }
    if AccessRegistry.shared.isAllowed(identity.bundleId) {
        AccessRegistry.shared.touch(bundleId: identity.bundleId)
        return identity
    }
    if AccessRegistry.shared.isDenied(identity.bundleId) {
        throw RPCError.notAuthorized(
            "the user declined access to \(identity.name) (bundle \(identity.bundleId)); do not retry, ask the user to grant it in the Glint settings")
    }

    let reason = "智能体想要\(action)\(identity.name)。"
    switch requestAppAccess(identity, reason: reason) {
    case .allowed:
        return identity
    case .denied:
        throw RPCError.notAuthorized(
            "the user declined access to \(identity.name); stop and ask the user before touching this app again")
    case .notApprovable(let message):
        throw RPCError.permission(message)
    }
}
