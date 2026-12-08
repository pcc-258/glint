#if os(macOS)
import Cocoa
import ApplicationServices

/// One node captured in an accessibility snapshot.
final class AXNode {
    let element: AXUIElement
    let index: Int
    var role: String = ""
    var subrole: String = ""
    var title: String = ""
    var label: String = ""
    var value: String = ""
    var roleDescription: String = ""
    var actions: [String] = []
    var frame: CGRect = .zero
    var enabled: Bool = true
    var focused: Bool = false
    var depth: Int = 0
    var parentIndex: Int = -1

    init(element: AXUIElement, index: Int) {
        self.element = element
        self.index = index
    }

    /// Best single-line human description.
    var displayName: String {
        if !title.isEmpty { return title }
        if !label.isEmpty { return label }
        if !value.isEmpty { return value }
        return ""
    }

    var isInteresting: Bool {
        if !actions.isEmpty { return true }
        switch role {
        case "AXButton", "AXTextField", "AXTextArea", "AXCheckBox", "AXRadioButton",
             "AXPopUpButton", "AXMenuItem", "AXMenuButton", "AXLink", "AXTab", "AXRow",
             "AXCell", "AXSlider", "AXComboBox", "AXSearchField", "AXSegmentedControl",
             "AXToggle", "AXDisclosureTriangle", "AXIncrementor":
            return true
        default:
            return !displayName.isEmpty
        }
    }
}

/// A snapshot is the set of elements from one read of one window.
final class Snapshot {
    let id: String
    let pid: Int
    let windowId: Int
    let windowTitle: String
    let windowFrame: CGRect
    var nodes: [AXNode] = []
    var truncated: Bool = false
    var tokenMap: [String: AXNode] = [:]

    init(id: String, pid: Int, windowId: Int, windowTitle: String, windowFrame: CGRect) {
        self.id = id
        self.pid = pid
        self.windowId = windowId
        self.windowTitle = windowTitle
        self.windowFrame = windowFrame
    }

    func token(for index: Int) -> String { return "\(id):\(index)" }

    func node(forToken token: String) -> AXNode? { return tokenMap[token] }
}

func axCopy(_ element: AXUIElement, _ attribute: String) -> CFTypeRef? {
    var value: CFTypeRef?
    let err = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
    if err != .success { return nil }
    return value
}

func axString(_ element: AXUIElement, _ attribute: String) -> String {
    if let raw = axCopy(element, attribute) {
        if let s = raw as? String { return s }
        if let n = raw as? NSNumber { return n.stringValue }
    }
    return ""
}

func axBool(_ element: AXUIElement, _ attribute: String) -> Bool? {
    if let raw = axCopy(element, attribute) {
        if let n = raw as? NSNumber { return n.boolValue }
    }
    return nil
}

func axPoint(_ element: AXUIElement, _ attribute: String) -> CGPoint? {
    guard let raw = axCopy(element, attribute) else { return nil }
    guard CFGetTypeID(raw) == AXValueGetTypeID() else { return nil }
    var point = CGPoint.zero
    if AXValueGetValue(raw as! AXValue, .cgPoint, &point) { return point }
    return nil
}

func axSize(_ element: AXUIElement, _ attribute: String) -> CGSize? {
    guard let raw = axCopy(element, attribute) else { return nil }
    guard CFGetTypeID(raw) == AXValueGetTypeID() else { return nil }
    var size = CGSize.zero
    if AXValueGetValue(raw as! AXValue, .cgSize, &size) { return size }
    return nil
}

func axChildren(_ element: AXUIElement) -> [AXUIElement] {
    guard let raw = axCopy(element, kAXChildrenAttribute) as? [AXUIElement] else { return [] }
    return raw
}

func axActions(_ element: AXUIElement) -> [String] {
    var names: CFArray?
    let err = AXUIElementCopyActionNames(element, &names)
    if err != .success { return [] }
    return (names as? [String]) ?? []
}

/// Per-pid application element cache. AXUIElementCreateApplication is cheap-ish
/// but reusing one instance keeps the AX connection warm.
final class AXAppCache {
    static let shared = AXAppCache()
    private var apps: [Int: AXUIElement] = [:]
    private var snapshotSeq = 0

    func app(pid: Int) -> AXUIElement {
        if let existing = apps[pid] { return existing }
        let created = AXUIElementCreateApplication(pid_t(pid))
        AXUIElementSetMessagingTimeout(created, 2.0)
        apps[pid] = created
        return created
    }

    func nextSnapshotId() -> String {
        snapshotSeq += 1
        return String(format: "s%06d", snapshotSeq)
    }
}

struct AXWalkLimits {
    var maxElements: Int = 250
    var maxDepth: Int = 25
}

struct AXWalkResult {
    var snapshot: Snapshot
}

/// Find an AX window element matching a CGWindowID.
func axWindowElement(pid: Int, windowId: Int) -> AXUIElement? {
    let appEl = AXAppCache.shared.app(pid: pid)
    guard let windows = axCopy(appEl, kAXWindowsAttribute) as? [AXUIElement] else { return nil }
    for win in windows {
        // Prefer _AXUIElementGetWindow for the authoritative CGWindowID.
        var cgId: CGWindowID = 0
        if _AXUIElementGetWindow(win, &cgId) == .success, Int(cgId) == windowId {
            return win
        }
    }
    // Fallback: match by frame origin/size against the CG window bounds.
    if let info = findWindow(windowId: windowId) {
        for win in windows {
            guard let pos = axPoint(win, kAXPositionAttribute), let size = axSize(win, kAXSizeAttribute) else { continue }
            if abs(pos.x - info.bounds.minX) < 2 && abs(pos.y - info.bounds.minY) < 2
                && abs(size.width - info.bounds.width) < 2 && abs(size.height - info.bounds.height) < 2 {
                return win
            }
        }
    }
    return nil
}

/// Nudge apps that hide their tree behind an opt-in flag. Electron, Catalyst and
/// some Java apps expose nothing until this is set on the application element.
func enableEnhancedAccessibility(pid: Int) {
    let appEl = AXAppCache.shared.app(pid: pid)
    AXUIElementSetAttributeValue(appEl, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
    AXUIElementSetAttributeValue(appEl, "AXManualAccessibility" as CFString, kCFBooleanTrue)
}

/// Walk the accessibility tree of one window into a snapshot.
///
/// Indices are dense: only reported rows occupy an index, so `token` arithmetic
/// in the model-facing markdown matches the token map exactly. A skipped row's
/// children are still visited, re-parented to the nearest reported ancestor.
func walkWindow(pid: Int, windowId: Int, limits: AXWalkLimits, query: String? = nil) -> Snapshot? {
    guard let info = findWindow(windowId: windowId) else { return nil }
    let snapshotId = AXAppCache.shared.nextSnapshotId()
    let snapshot = Snapshot(
        id: snapshotId,
        pid: pid,
        windowId: windowId,
        windowTitle: info.title,
        windowFrame: info.bounds
    )

    guard let root = axWindowElement(pid: pid, windowId: windowId) else {
        return snapshot
    }
    enableEnhancedAccessibility(pid: pid)

    var queue: [(element: AXUIElement, depth: Int, parent: Int)] = [(root, 0, -1)]
    var cursor = 0
    var visited = Set<CFHashCode>()
    let needle = query?.lowercased()

    while cursor < queue.count {
        if snapshot.nodes.count >= limits.maxElements {
            snapshot.truncated = true
            break
        }
        let entry = queue[cursor]
        cursor += 1
        if entry.depth > limits.maxDepth {
            snapshot.truncated = true
            continue
        }
        let hash = CFHash(entry.element)
        if visited.contains(hash) { continue }
        visited.insert(hash)

        let node = AXNode(element: entry.element, index: snapshot.nodes.count)
        node.depth = entry.depth
        node.parentIndex = entry.parent
        node.role = axString(entry.element, kAXRoleAttribute)
        node.subrole = axString(entry.element, kAXSubroleAttribute)
        node.title = axString(entry.element, kAXTitleAttribute)
        node.label = axString(entry.element, kAXDescriptionAttribute)
        node.value = axString(entry.element, kAXValueAttribute)
        node.roleDescription = axString(entry.element, kAXRoleDescriptionAttribute)
        node.actions = axActions(entry.element)
        node.enabled = axBool(entry.element, kAXEnabledAttribute) ?? true
        node.focused = axBool(entry.element, kAXFocusedAttribute) ?? false
        if let pos = axPoint(entry.element, kAXPositionAttribute),
           let size = axSize(entry.element, kAXSizeAttribute) {
            node.frame = CGRect(origin: pos, size: size)
        }

        var reported = node.isInteresting || entry.depth == 0
        if let needle = needle, !needle.isEmpty {
            let haystack = "\(node.title) \(node.label) \(node.value) \(node.role) \(node.roleDescription)".lowercased()
            // A query keeps matching rows plus their ancestors, so the model can
            // still see where in the hierarchy a match lives.
            reported = haystack.contains(needle)
        }

        var childParent = entry.parent
        if reported {
            let index = node.index
            snapshot.nodes.append(node)
            snapshot.tokenMap[snapshot.token(for: index)] = node
            childParent = index
        }

        for child in axChildren(entry.element) {
            queue.append((child, entry.depth + 1, childParent))
        }
    }

    return snapshot
}

/// Render one snapshot as compact markdown, one row per element.
func renderSnapshotMarkdown(_ snapshot: Snapshot) -> String {
    // Indentation follows the reported parent chain, not raw AX depth: skipped
    // rows would otherwise leave a visual gap that misleads the model.
    var displayDepth = [Int: Int]()
    func depth(of node: AXNode) -> Int {
        if let known = displayDepth[node.index] { return known }
        let value: Int
        if node.parentIndex >= 0, let parent = displayDepth[node.parentIndex] {
            value = parent + 1
        } else if node.parentIndex >= 0 {
            value = 1
        } else {
            value = 0
        }
        displayDepth[node.index] = value
        return value
    }

    var lines: [String] = []
    lines.append("# window \(snapshot.windowId) \"\(snapshot.windowTitle)\" pid=\(snapshot.pid)")
    let frame = snapshot.windowFrame
    lines.append("window_frame x=\(Int(frame.minX)) y=\(Int(frame.minY)) w=\(Int(frame.width)) h=\(Int(frame.height))  (top-left global points)")
    lines.append("snapshot_id=\(snapshot.id)")
    lines.append("")
    for node in snapshot.nodes {
        let level = min(depth(of: node), 12)
        let indent = String(repeating: "  ", count: level)
        var parts: [String] = ["[\(node.index)]"]
        let role = node.role.isEmpty ? "AXUnknown" : node.role
        parts.append(role)
        if !node.roleDescription.isEmpty && node.roleDescription != role {
            parts.append("(\(node.roleDescription))")
        }
        let name = node.displayName
        if !name.isEmpty {
            let flattened = name.replacingOccurrences(of: "\n", with: " ")
            let trimmed = flattened.count > 120 ? String(flattened.prefix(120)) + "…" : flattened
            parts.append("\"\(trimmed)\"")
        }
        if !node.actions.isEmpty {
            parts.append("actions=\(node.actions.prefix(8).joined(separator: ","))")
        }
        if !node.enabled { parts.append("disabled") }
        if node.focused { parts.append("FOCUSED") }
        let f = node.frame
        if f.width > 0 && f.height > 0 {
            parts.append("frame=[\(Int(f.minX)),\(Int(f.minY)),\(Int(f.width)),\(Int(f.height))]")
        }
        lines.append(indent + parts.joined(separator: " "))
    }
    if snapshot.truncated {
        lines.append("")
        lines.append("Tree truncated at max_elements=\(snapshot.nodes.count). Raise max_elements or pass query.")
    }
    return lines.joined(separator: "\n")
}

/// Render the machine-readable element array.
func renderSnapshotElements(_ snapshot: Snapshot) -> [[String: Any]] {
    return snapshot.nodes.map { node in
        var entry: [String: Any] = [
            "element_index": node.index,
            "element_token": snapshot.token(for: node.index),
            "role": node.role,
            "label": node.title.isEmpty ? node.label : node.title,
            "value": node.value,
            "actions": node.actions,
            "depth": node.depth,
            "enabled": node.enabled,
            "focused": node.focused,
            "parent_index": node.parentIndex,
            "frame": [
                "x": Double(node.frame.minX),
                "y": Double(node.frame.minY),
                "width": Double(node.frame.width),
                "height": Double(node.frame.height),
            ],
        ]
        if !node.subrole.isEmpty { entry["subrole"] = node.subrole }
        if !node.roleDescription.isEmpty { entry["role_description"] = node.roleDescription }
        return entry
    }
}

/// Shared registry of live snapshots, keyed by "<pid>:<windowId>".
final class SnapshotStore {
    static let shared = SnapshotStore()
    private var byWindow: [String: Snapshot] = [:]
    private var byId: [String: Snapshot] = [:]
    private let lock = NSLock()

    private func key(pid: Int, windowId: Int) -> String { return "\(pid):\(windowId)" }

    func put(_ snapshot: Snapshot) {
        lock.lock()
        defer { lock.unlock() }
        var invalidated: [String] = []
        if let previous = byWindow[key(pid: snapshot.pid, windowId: snapshot.windowId)] {
            invalidated.append(previous.id)
            byId.removeValue(forKey: previous.id)
        }
        byWindow[key(pid: snapshot.pid, windowId: snapshot.windowId)] = snapshot
        byId[snapshot.id] = snapshot
        lastInvalidated = invalidated
    }

    private(set) var lastInvalidated: [String] = []

    func latest(pid: Int, windowId: Int) -> Snapshot? {
        lock.lock()
        defer { lock.unlock() }
        return byWindow[key(pid: pid, windowId: windowId)]
    }

    func bySnapshotId(_ id: String) -> Snapshot? {
        lock.lock()
        defer { lock.unlock() }
        return byId[id]
    }

    /// Which process and window a snapshot token belongs to.
    ///
    /// Element tokens are handed out by snapshots, so they are the one place
    /// where the target process is known without re-reading the window list.
    func snapshotOwner(_ snapshotId: String) -> (pid: Int, windowId: Int)? {
        lock.lock()
        defer { lock.unlock() }
        guard let snapshot = byId[snapshotId] else { return nil }
        return (snapshot.pid, snapshot.windowId)
    }

    /// Resolve "s000001:12" into its node, verifying the snapshot belongs to pid/window.
    func resolveToken(_ token: String, pid: Int? = nil, windowId: Int? = nil) -> AXNode? {
        let parts = token.split(separator: ":")
        guard parts.count == 2, let index = Int(parts[1]) else { return nil }
        let snapshotId = String(parts[0])
        guard let snapshot = bySnapshotId(snapshotId) else { return nil }
        if let pid = pid, snapshot.pid != pid { return nil }
        if let windowId = windowId, snapshot.windowId != windowId { return nil }
        return snapshot.tokenMap[String(format: "%@:%d", snapshotId, index)]
    }

    func invalidate(pid: Int, windowId: Int) {
        lock.lock()
        defer { lock.unlock() }
        if let previous = byWindow[key(pid: pid, windowId: windowId)] {
            byId.removeValue(forKey: previous.id)
            byWindow.removeValue(forKey: key(pid: pid, windowId: windowId))
        }
    }
}

#endif  // os(macOS)
