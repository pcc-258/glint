import Foundation

/// The platform contract.
///
/// Every operation in `Operations.swift` is written against these protocols, never
/// against a platform API. Adding a platform therefore means implementing eight
/// small protocols, not rewriting the action layer.
///
/// The contract exists because the action layer is where all the difficult
/// behaviour lives — token expiry, scope checks, approval gating, coordinate
/// conversion, cursor animation — and it is identical on every platform. Only the
/// four primitives underneath differ.

/// One top-level window, in top-left global points.
struct WindowRef: Codable, Equatable {
    var windowId: Int
    var pid: Int
    var owner: String
    var title: String
    var layer: Int
    var onScreen: Bool
    var bounds: Rect

    /// Whether this window is large and titled enough to be worth operating.
    var isUsable: Bool {
        return bounds.width > 200 && bounds.height > 120
    }
}

struct Rect: Codable, Equatable {
    var x: Double
    var y: Double
    var width: Double
    var height: Double

    var minX: Double { return x }
    var minY: Double { return y }
    var maxX: Double { return x + width }
    var maxY: Double { return y + height }
    var midX: Double { return x + width / 2 }
    var midY: Double { return y + height / 2 }

    func contains(_ point: Point, slack: Double = 0) -> Bool {
        return point.x >= minX - slack && point.x <= maxX + slack
            && point.y >= minY - slack && point.y <= maxY + slack
    }
}

struct Point: Codable, Equatable {
    var x: Double
    var y: Double
}

struct Size: Codable, Equatable {
    var width: Double
    var height: Double
}

/// One process that owns windows.
struct AppRef: Codable {
    var bundleId: String
    var name: String
    var path: String
    var pid: Int
    var running: Bool
    var frontmost: Bool
}

/// One node in an accessibility tree.
struct ElementRef: Codable {
    var index: Int
    var token: String
    var role: String
    var subrole: String
    var label: String
    var value: String
    var roleDescription: String
    var actions: [String]
    var frame: Rect
    var depth: Int
    var parentIndex: Int
    var enabled: Bool
    var focused: Bool
}

/// A captured window image plus the metadata a host needs to map coordinates.
struct CaptureRef {
    var png: Data
    var pixelWidth: Int
    var pixelHeight: Int
    /// Screenshot pixels per global point. 2 on a Retina display.
    var scale: Double
}

/// Enumerates windows and applications.
protocol CUWindowEnumerator {
    func listWindows(pid: Int?, onScreenOnly: Bool, allLayers: Bool) throws -> [WindowRef]
    func findWindow(windowId: Int) throws -> WindowRef?
    func runningApps() throws -> [AppRef]
    func installedApps() throws -> [AppRef]
    /// Resolve an app by name, bundle id or path, launching it if necessary.
    func resolveApp(_ query: String) throws -> AppRef
    func launchApp(_ query: String, activate: Bool) throws -> AppRef
    func activate(pid: Int) throws -> Bool
    func raiseWindow(windowId: Int) throws -> Bool
    /// Identity of a process, including whether it can meaningfully be approved.
    func identity(ofPid pid: Int) throws -> PlatformAppIdentity
}

struct PlatformAppIdentity {
    var pid: Int
    var bundleId: String
    var name: String
    var isApprovable: Bool
}

/// Reads accessibility trees.
protocol CUAccessibilityReader {
    /// Read one window. `snapshotId` is assigned by the caller so tokens can be
    /// minted before the platform layer returns.
    func readTree(windowId: Int, snapshotId: String, maxElements: Int, maxDepth: Int,
                  query: String?) throws -> [ElementRef]
    /// True when the window could not be resolved at all (empty tree, not absent).
    func treeUnavailable(windowId: Int) -> Bool
    /// Perform an accessibility action on one element.
    func performAction(token: String, action: String) throws
    /// Set an accessibility value on one element.
    func setValue(token: String, value: String) throws
    /// Frame of one element, for parking the cursor on it.
    func frame(ofToken token: String) throws -> Rect?
}

/// Captures window pixels.
protocol CUScreenCapturer {
    func captureWindow(windowId: Int, maxDimension: Int?) throws -> CaptureRef
    func captureDisplay(displayId: Int, maxDimension: Int?) throws -> CaptureRef
}

/// Delivers input. The defining constraint: this must never move the system
/// pointer, and must never change which window is focused.
protocol CUInputDriver {
    func move(pid: Int, to: Point) throws
    func click(pid: Int, at: Point, button: MouseButton, count: Int,
               modifiers: ModifierSet) throws
    func drag(pid: Int, from: Point, to: Point, durationMs: Int, modifiers: ModifierSet) throws
    func scroll(pid: Int, at: Point, dx: Int, dy: Int, modifiers: ModifierSet) throws
    /// Key events are process-scoped, so `pid` alone is a valid target.
    func pressKey(pid: Int, chord: String) throws
    func holdKey(pid: Int, chord: String, down: Bool) throws
    func typeText(pid: Int, text: String, intervalMs: Int) throws -> Int
}

enum MouseButton: String {
    case left, right, middle
}

struct ModifierSet: OptionSet {
    let rawValue: Int
    static let command = ModifierSet(rawValue: 1 << 0)
    static let shift = ModifierSet(rawValue: 1 << 1)
    static let option = ModifierSet(rawValue: 1 << 2)
    static let control = ModifierSet(rawValue: 1 << 3)
}

/// Draws the agent pointer and the "being operated" badge.
protocol CUOverlayRenderer {
    var isEnabled: Bool { get }
    func setEnabled(_ value: Bool)
    var position: Point { get }
    func jump(to point: Point)
    func move(to point: Point, durationMs: Int, click: Bool, button: MouseButton) async
    func triggerRipple(button: MouseButton)
    func flash(status: String)
    func applyTheme(_ theme: CursorTheme)
    func currentTheme() -> CursorTheme
    func showBadge(window: WindowRef, status: String)
    func hideBadge(windowId: Int)
    func hideAllBadges()
    func activeBadgeWindowIds() -> [Int]
}

/// Asks a human whether an app may be operated.
protocol CUApprovalPrompter {
    /// Present a decision. Blocking by design: an agent must not act while the
    /// human is still deciding.
    func request(identity: PlatformAppIdentity, action: String) -> ApprovalOutcome
}

enum ApprovalOutcome {
    case allowed
    case denied
    case notApprovable(String)
}

/// Reports and requests the OS privacy permissions input needs.
protocol CUPermissionProbe {
    func status() -> [String: Any]
    func request(which: String) -> [String: Any]
    var inputAllowed: Bool { get }
}

/// Everything a platform must supply. Assembled once at startup.
struct CUAPlatform {
    let name: String
    let windows: CUWindowEnumerator
    let accessibility: CUAccessibilityReader
    let capturer: CUScreenCapturer
    let input: CUInputDriver
    let overlay: CUOverlayRenderer
    let approval: CUApprovalPrompter
    let permissions: CUPermissionProbe
    /// True when input can be delivered to a background window without moving
    /// the system pointer. macOS and Windows can; a platform that cannot must
    /// report false rather than pretend.
    let supportsBackgroundInput: Bool
    /// Explanation shown to the user when background input is unavailable.
    let backgroundInputCaveat: String?
}
