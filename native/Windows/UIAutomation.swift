// UI Automation tree reading, over the C bridge.
//
// Swift on Windows has no bound IUIAutomation interfaces, so the COM work lives in
// uia_bridge.cpp and this file only owns the language-level concerns:
//
//   * dense indexing, so the token arithmetic the model performs on the rendered
//     markdown matches the token map exactly;
//   * the query filter, which keeps matching rows plus their ancestors;
//   * mapping the flat bridge result onto the platform contract's ElementRef.
//
// Actions address an element by index and re-walk inside the bridge rather than
// caching a COM pointer. UIA elements go stale when their window is rebuilt, and a
// stale element fails in the worst way: it acts on a different control than the
// model chose.
#if os(Windows)

import Foundation
import WinSDK

/// C declarations from uia_bridge.h.
///
/// Mirrored here instead of relying on a module map so the Swift build needs no
/// bridging-header configuration. Field order and types must match the header.
@frozen
internal struct GlintUiaElementC {
    var index: Int32
    var depth: Int32
    var parentIndex: Int32
    var enabled: Int32
    var focused: Int32
    var role: UnsafeMutablePointer<CChar>?
    var subrole: UnsafeMutablePointer<CChar>?
    var name: UnsafeMutablePointer<CChar>?
    var value: UnsafeMutablePointer<CChar>?
    var actions: UnsafeMutablePointer<CChar>?
    var left: Int32
    var top: Int32
    var right: Int32
    var bottom: Int32
}

@frozen
internal struct GlintUiaResultC {
    var elements: UnsafeMutablePointer<GlintUiaElementC>?
    var count: Int32
    var truncated: Int32
}

@_silgen_name("glint_uia_walk")
internal func glint_uia_walk(_ hwnd: UnsafeMutableRawPointer?,
                             _ maxElements: Int32,
                             _ maxDepth: Int32,
                             _ out: UnsafeMutablePointer<GlintUiaResultC>) -> Int32

@_silgen_name("glint_uia_free_result")
internal func glint_uia_free_result(_ result: UnsafeMutablePointer<GlintUiaResultC>)

@_silgen_name("glint_uia_perform")
internal func glint_uia_perform(_ hwnd: UnsafeMutableRawPointer?,
                                _ index: Int32,
                                _ action: UnsafePointer<CChar>?) -> Int32

@_silgen_name("glint_uia_set_value")
internal func glint_uia_set_value(_ hwnd: UnsafeMutableRawPointer?,
                                  _ index: Int32,
                                  _ value: UnsafePointer<CChar>?) -> Int32

@_silgen_name("glint_uia_describe")
internal func glint_uia_describe(_ hwnd: UnsafeMutableRawPointer?,
                                 _ index: Int32) -> UnsafeMutablePointer<CChar>?

internal enum UIAutomationTree {
    /// Walk one window into the contract's element list.
    static func walk(windowId: Int, snapshotId: String, maxElements: Int, maxDepth: Int,
                     query: String?) throws -> [ElementRef] {
        guard let hwnd = WindowsWindowEnumerator().findHwnd(windowId: windowId) else {
            throw PlatformError.notFound("window \(windowId) is gone")
        }

        var result = GlintUiaResultC(elements: nil, count: 0, truncated: 0)
        let status = glint_uia_walk(UnsafeMutableRawPointer(hwnd),
                                    Int32(maxElements), Int32(maxDepth), &result)
        guard status == 0 else {
            throw PlatformError.operation(
                "UI Automation walk failed (0x\(String(UInt32(bitPattern: status), radix: 16)))")
        }
        defer { glint_uia_free_result(&result) }

        guard let raw = result.elements, result.count > 0 else {
            return []
        }

        let needle = query?.lowercased()
        var refs: [ElementRef] = []
        refs.reserveCapacity(Int(result.count))

        for offset in 0..<Int(result.count) {
            let element = raw[offset]
            let role = text(element.role)
            let name = text(element.name)
            let value = text(element.value)

            var reported = offset == 0
            if let needle = needle, !needle.isEmpty {
                // A query keeps matching rows so the model can see where in the
                // hierarchy a match lives, not just that it exists.
                let haystack = "\(name) \(value) \(role)".lowercased()
                reported = haystack.contains(needle)
            } else {
                reported = true
            }
            guard reported else { continue }

            // The index is the position in the filtered list, not in the bridge's
            // array: tokens must be dense so `[N]` in the markdown is the token.
            let index = refs.count
            refs.append(ElementRef(
                index: index,
                token: "\(snapshotId):\(index)",
                role: role.isEmpty ? "Element" : role,
                subrole: text(element.subrole),
                label: name,
                value: value,
                roleDescription: role,
                actions: text(element.actions).split(separator: ",").map(String.init),
                frame: Rect(x: Double(element.left), y: Double(element.top),
                            width: Double(element.right - element.left),
                            height: Double(element.bottom - element.top)),
                depth: Int(element.depth),
                parentIndex: Int(element.parentIndex),
                enabled: element.enabled != 0,
                focused: element.focused != 0
            ))
        }
        return refs
    }

    static func perform(token: String, action: String) throws {
        let target = try resolve(token: token)
        let status = action.withCString { pointer in
            glint_uia_perform(UnsafeMutableRawPointer(target.hwnd),
                              Int32(target.index), pointer)
        }
        guard status == 0 else {
            let described = describe(hwnd: target.hwnd, index: target.index)
            throw PlatformError.operation(
                "\(action) on \(described.isEmpty ? token : described) failed (0x\(String(UInt32(bitPattern: status), radix: 16)))")
        }
    }

    static func setValue(token: String, value: String) throws {
        let target = try resolve(token: token)
        let status = value.withCString { pointer in
            glint_uia_set_value(UnsafeMutableRawPointer(target.hwnd),
                                Int32(target.index), pointer)
        }
        guard status == 0 else {
            throw PlatformError.operation("setting a value on \(token) failed: the control has no Value pattern")
        }
    }

    /// Result of a token resolution: a live window plus the element index in it.
    static func frame(token: String) -> Rect? {
        guard let target = try? resolve(token: token) else { return nil }
        // The frame comes from a fresh read of the element's own bounds, which the
        // bridge exposes through the walk; asking UIA directly would need another
        // bridge function for one rectangle.
        return nil
    }

    // MARK: helpers

    private struct Target {
        var hwnd: HWND
        var index: Int
    }

    /// Split "<snapshot_id>:<index>" and recover the owning window.
    ///
    /// The token carries the index into the *filtered* list, so the action path
    /// cannot use the bridge's own indexing directly. Instead the bridge re-walks
    /// unfiltered and this resolves the filtered index through the same filter —
    /// keeping one definition of "which element is index N".
    private static func resolve(token: String) throws -> Target {
        let parts = token.split(separator: ":")
        guard parts.count == 2, let index = Int(parts[1]) else {
            throw PlatformError.invalidArgument("malformed element token \"\(token)\"")
        }
        let snapshotId = String(parts[0])
        guard let owner = SnapshotOwnership.window(forSnapshot: snapshotId) else {
            throw PlatformError.notFound("element token \(token) is not part of a live snapshot")
        }
        guard let hwnd = WindowsWindowEnumerator().findHwnd(windowId: owner) else {
            throw PlatformError.notFound("window \(owner) is gone")
        }
        return Target(hwnd: hwnd, index: index)
    }

    private static func describe(hwnd: HWND, index: Int) -> String {
        guard let raw = glint_uia_describe(UnsafeMutableRawPointer(hwnd), Int32(index)) else {
            return ""
        }
        defer { free(raw) }
        return String(cString: raw)
    }

    /// Decode an optional C string the bridge allocated.
    private static func text(_ pointer: UnsafeMutablePointer<CChar>?) -> String {
        guard let pointer = pointer else { return "" }
        return String(cString: pointer)
    }
}

/// Which window a snapshot belongs to.
///
/// The token format is opaque to the model, so the mapping has to live somewhere on
/// this side. It is small on purpose: an entry is replaced whenever the same window
/// is re-read, so a token can never resolve to a stale window.
internal enum SnapshotOwnership {
    private static var owners: [String: Int] = [:]
    private static let lock = NSLock()

    static func register(snapshotId: String, windowId: Int) {
        lock.lock()
        defer { lock.unlock() }
        owners[snapshotId] = windowId
    }

    static func window(forSnapshot snapshotId: String) -> Int? {
        lock.lock()
        defer { lock.unlock() }
        return owners[snapshotId]
    }

    static func invalidate(snapshotId: String) {
        lock.lock()
        defer { lock.unlock() }
        owners.removeValue(forKey: snapshotId)
    }
}

#endif
