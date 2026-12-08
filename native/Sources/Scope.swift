#if os(macOS)
import Foundation

/// A deliberate limitation of where the agent may act.
///
/// Unscoped computer use means every window on the machine is fair game, which
/// shows up twice in practice: the model burns tokens re-reading a cluttered
/// desktop, and it can be distracted into the wrong app. A scope narrows the
/// surface to **one application** or **one window** until it is released, and
/// every action outside it is refused by name.
///
/// This is enforced in the native helper, not only in the prompt, so a scope is a
/// real boundary rather than a hint the model may ignore.
struct Scope {
    enum Kind: String {
        case app
        case window
    }

    let kind: Kind
    /// Owning process of the scoped surface.
    let pid: Int
    /// Bundle id of the owning app, used to keep the scope stable across a relaunch.
    let bundleId: String
    /// The pinned window, for a window scope.
    let windowId: Int?
    /// Human-facing name, echoed back in every refusal.
    let displayName: String
    let setAt: Date

    var json: [String: Any] {
        var entry: [String: Any] = [
            "kind": kind.rawValue,
            "pid": pid,
            "bundle_id": bundleId,
            "name": displayName,
            "set_at": ISO8601DateFormatter().string(from: setAt),
        ]
        if let windowId = windowId { entry["window_id"] = windowId }
        return entry
    }

    func allowsWindow(_ window: WinInfo) -> Bool {
        switch kind {
        case .window: return window.windowId == windowId
        case .app: return window.pid == pid
        }
    }

    func allowsPid(_ candidate: Int) -> Bool {
        switch kind {
        case .window, .app: return candidate == pid
        }
    }
}

final class ScopeRegistry {
    static let shared = ScopeRegistry()
    private let lock = NSLock()
    private var current: Scope?

    var active: Scope? {
        lock.lock(); defer { lock.unlock() }
        return current
    }

    func set(_ scope: Scope?) {
        lock.lock(); defer { lock.unlock() }
        current = scope
    }

    /// Refuse an action that reaches outside the active scope.
    ///
    /// The message names the scoped app and the attempted target, so the model can
    /// either act inside the scope or explicitly widen it instead of retrying.
    func assertAllows(window: WinInfo, action: String) throws {
        guard let scope = active else { return }
        if scope.allowsWindow(window) { return }
        throw RPCError.outOfScope(
            "\(action) targets window \(window.windowId) of \"\(window.owner)\", but computer use is scoped to "
            + "\(scope.kind.rawValue) \"\(scope.displayName)\". Act inside the scope, or call computer_use_scope with action=clear."
        )
    }

    func assertAllows(pid: Int, name: String, action: String) throws {
        guard let scope = active else { return }
        if scope.allowsPid(pid) { return }
        throw RPCError.outOfScope(
            "\(action) targets \"\(name)\" (pid \(pid)), but computer use is scoped to "
            + "\(scope.kind.rawValue) \"\(scope.displayName)\". Act inside the scope, or clear it first."
        )
    }
}

extension RPCError {
    static func outOfScope(_ message: String) -> RPCError {
        return RPCError.outOfScopeInternal(message)
    }
}

#endif  // os(macOS)
