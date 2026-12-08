#if os(macOS)
import Cocoa
import Foundation

/// Authorization tiers for computer use.
///
/// Three levels, coarsest last. The point of the hierarchy is that a user answers
/// once at the level they are comfortable with, instead of being interrupted per
/// application forever:
///
///   none          nothing is authorized; every action asks
///   app:<id>      one application, granted by a dialog naming it
///   machine       the whole machine, granted once by a dialog that says so
///
/// A stronger grant subsumes weaker ones. `machine` is not a wildcard that silently
/// appears: it only exists because a human chose it in a dialog that names the
/// consequence, and it can be revoked to `none` at any time.
enum AccessTier: String, Codable {
    case none
    case app
    case machine
}

/// One stored decision.
struct AccessGrant: Codable {
    var bundleId: String
    var displayName: String
    var grantedAt: Date
    var lastUsedAt: Date?
    /// A denial is remembered so the agent stops asking the human to reconsider
    /// every turn. Denials always win over an `app`-level grant.
    var denied: Bool
}

/// The persistent authorization state.
///
/// Lives in Application Support rather than UserDefaults so the whole record is
/// easy to audit, back up, and delete:
///   ~/Library/Application Support/DSH Computer Use/access.json
struct AccessState: Codable {
    var machine: Bool = false
    var machineGrantedAt: Date?
    /// Per-application grants, keyed by bundle id.
    var apps: [String: AccessGrant] = [:]
    /// Bumped when the schema changes, so an old file can be migrated rather than
    /// silently misread.
    var version: Int = 2
}

final class AccessRegistry {
    static let shared = AccessRegistry()

    private let lock = NSLock()
    private var state = AccessState()
    private var loaded = false

    private var directory: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support")
        return base.appendingPathComponent("DSH Computer Use", isDirectory: true)
    }

    private var fileURL: URL { return directory.appendingPathComponent("access.json") }

    var configPath: String { return fileURL.path }

    // MARK: Persistence

    private func loadIfNeeded() {
        guard !loaded else { return }
        loaded = true
        guard let data = try? Data(contentsOf: fileURL) else { return }
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        // The v1 file was a bare dictionary of bundle id to grant. Accepting it
        // means a user's existing per-app approvals survive the upgrade.
        if let decoded = try? decoder.decode(AccessState.self, from: data) {
            state = decoded
        } else if let legacy = try? decoder.decode([String: AccessGrant].self, from: data) {
            state = AccessState(machine: false, machineGrantedAt: nil, apps: legacy, version: 2)
        }
    }

    private func persist() {
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            let data = try encoder.encode(state)
            try data.write(to: fileURL, options: .atomic)
            // 0600: this file decides which applications an agent may drive.
            try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: fileURL.path)
        } catch {
            writeStderr("access.json write failed: \(error.localizedDescription)\n")
        }
    }

    // MARK: Queries

    /// The effective tier for one application, and whether it is usable now.
    ///
    /// Order of precedence: an explicit denial beats everything for that app; the
    /// machine grant beats a per-app grant; otherwise the per-app grant decides.
    func tier(for bundleId: String) -> (tier: AccessTier, allowed: Bool) {
        lock.lock(); defer { lock.unlock() }
        loadIfNeeded()
        if let grant = state.apps[bundleId], grant.denied {
            return (.none, false)
        }
        if state.machine { return (.machine, true) }
        if let grant = state.apps[bundleId], !grant.denied { return (.app, true) }
        return (.none, false)
    }

    func isMachineGranted() -> Bool {
        lock.lock(); defer { lock.unlock() }
        loadIfNeeded()
        return state.machine
    }

    func isAllowed(_ bundleId: String) -> Bool {
        return tier(for: bundleId).allowed
    }

    func isDenied(_ bundleId: String) -> Bool {
        lock.lock(); defer { lock.unlock() }
        loadIfNeeded()
        return state.apps[bundleId]?.denied == true
    }

    func grant(for bundleId: String) -> AccessGrant? {
        lock.lock(); defer { lock.unlock() }
        loadIfNeeded()
        return state.apps[bundleId]
    }

    // MARK: Mutations

    func allowApp(bundleId: String, displayName: String) {
        lock.lock()
        loadIfNeeded()
        var grant = state.apps[bundleId]
            ?? AccessGrant(bundleId: bundleId, displayName: displayName,
                           grantedAt: Date(), lastUsedAt: nil, denied: false)
        grant.denied = false
        grant.grantedAt = Date()
        grant.displayName = displayName
        state.apps[bundleId] = grant
        lock.unlock()
        persist()
    }

    func denyApp(bundleId: String, displayName: String) {
        lock.lock()
        loadIfNeeded()
        state.apps[bundleId] = AccessGrant(bundleId: bundleId, displayName: displayName,
                                           grantedAt: Date(), lastUsedAt: nil, denied: true)
        lock.unlock()
        persist()
    }

    /// Grant the whole machine. Called only after a dialog that names the level.
    func allowMachine() {
        lock.lock()
        loadIfNeeded()
        state.machine = true
        state.machineGrantedAt = Date()
        lock.unlock()
        persist()
    }

    /// Withdraw every grant: machine, per-app approvals, and denials alike.
    func revokeAll() {
        lock.lock()
        loadIfNeeded()
        state = AccessState()
        lock.unlock()
        persist()
    }

    func revokeApp(bundleId: String) {
        lock.lock()
        loadIfNeeded()
        state.apps.removeValue(forKey: bundleId)
        lock.unlock()
        persist()
    }

    func touch(bundleId: String) {
        lock.lock()
        loadIfNeeded()
        state.apps[bundleId]?.lastUsedAt = Date()
        lock.unlock()
        persist()
    }

    func all() -> [AccessGrant] {
        lock.lock(); defer { lock.unlock() }
        loadIfNeeded()
        return state.apps.values.sorted {
            $0.displayName.localizedCaseInsensitiveCompare($1.displayName) == .orderedAscending
        }
    }

    // MARK: Reporting

    /// A JSON-safe summary of the whole authorization state.
    func snapshot() -> [String: Any] {
        lock.lock(); defer { lock.unlock() }
        loadIfNeeded()
        let formatter = ISO8601DateFormatter()
        var result: [String: Any] = [
            "machine": state.machine,
            "effective_tier": state.machine ? AccessTier.machine.rawValue : AccessTier.app.rawValue,
            "config_file": fileURL.path,
            "version": state.version,
        ]
        if let granted = state.machineGrantedAt {
            result["machine_granted_at"] = formatter.string(from: granted)
        }
        result["apps"] = state.apps.values.map { grant -> [String: Any] in
            var entry: [String: Any] = [
                "bundle_id": grant.bundleId,
                "name": grant.displayName,
                "allowed": !grant.denied,
                "granted_at": formatter.string(from: grant.grantedAt),
            ]
            if let used = grant.lastUsedAt { entry["last_used_at"] = formatter.string(from: used) }
            return entry
        }.sorted { ($0["name"] as? String ?? "") < ($1["name"] as? String ?? "") }
        return result
    }
}

// MARK: - Identity of a target process

struct AppIdentity {
    let pid: Int
    let bundleId: String
    let name: String
    /// Whether the app counts as something a human would recognize and approve.
    /// Our own helper is excluded: approving it would let the agent drive itself.
    let isApprovable: Bool
}

func identity(of pid: Int) -> AppIdentity {
    guard let app = NSRunningApplication(processIdentifier: pid_t(pid)) else {
        return AppIdentity(pid: pid, bundleId: "", name: "pid \(pid)", isApprovable: false)
    }
    let bundleId = app.bundleIdentifier ?? ""
    let name = app.localizedName ?? bundleId
    let mine = app.bundleIdentifier == Bundle.main.bundleIdentifier
    return AppIdentity(pid: pid, bundleId: bundleId, name: name, isApprovable: !mine && !bundleId.isEmpty)
}

// MARK: - The approval dialogs

enum AccessDecision {
    case allowed(grantedNow: Bool, tier: AccessTier)
    case denied
    case notApprovable(String)
}

/// Ask the human whether the agent may operate this app, offering the machine tier.
///
/// Three buttons is deliberate. "Always" is not buried in a menu — it is a visible
/// choice — but the default is the narrow one, and the dialog spells out what each
/// option means. A user who picks "always" is choosing, not being tricked.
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
            "它可以查看该应用的窗口内容（截图与无障碍信息），并在其中点击、输入和滚动。",
            "你的真实鼠标和键盘不会被接管，焦点也不会被抢走；被操作的窗口左上角会显示标记。",
            "",
            "「仅此应用」：只授权 \(identity.name)。",
            "「允许全部应用」：授权这台机器上的所有应用，之后不再逐个询问。",
            "随时可在设置中用 glint_access 撤销。",
        ].joined(separator: "\n")
        alert.alertStyle = .informational
        alert.icon = NSImage(systemSymbolName: "cursorarrow.rays", accessibilityDescription: nil)
        // Narrowest option first and last-but-one, so the safe choice is also the
        // easiest: Return picks "this app only".
        alert.addButton(withTitle: "仅此应用")
        alert.addButton(withTitle: "允许全部应用")
        alert.addButton(withTitle: "不允许")
        if let cancel = alert.buttons.last { cancel.keyEquivalent = "\u{1b}" }

        let response = alert.runModal()
        switch response {
        case .alertFirstButtonReturn:
            AccessRegistry.shared.allowApp(bundleId: identity.bundleId, displayName: identity.name)
            decision = .allowed(grantedNow: true, tier: .app)
        case .alertSecondButtonReturn:
            // The machine grant is recorded on explicit confirmation only. It does
            // not appear from a config default or a previous session.
            AccessRegistry.shared.allowMachine()
            AccessRegistry.shared.allowApp(bundleId: identity.bundleId, displayName: identity.name)
            decision = .allowed(grantedNow: true, tier: .machine)
        default:
            AccessRegistry.shared.denyApp(bundleId: identity.bundleId, displayName: identity.name)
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

/// Gate every action through the tier table, prompting only when it must.
///
/// - Throws: `RPCError.notAuthorized` when the human declined, with a message telling
///   the model to stop rather than retry.
func authorizeApp(pid: Int, action: String) throws -> AppIdentity {
    let identity = identity(of: pid)
    if !identity.isApprovable {
        throw RPCError.permission("\(action) targets \(identity.name), which is not an app that can be authorized")
    }

    let current = AccessRegistry.shared.tier(for: identity.bundleId)
    if current.allowed {
        AccessRegistry.shared.touch(bundleId: identity.bundleId)
        return identity
    }
    if AccessRegistry.shared.isDenied(identity.bundleId) {
        throw RPCError.notAuthorized(
            "the user declined access to \(identity.name) (bundle \(identity.bundleId)); do not retry, "
            + "ask the user to grant it with glint_access")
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

#endif  // os(macOS)
