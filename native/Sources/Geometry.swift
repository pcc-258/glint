#if os(macOS)
import Cocoa
import CoreGraphics

// MARK: - Coordinate spaces
//
// Three spaces are in play:
//   TG  - "top-left global points": origin at the top-left of the union of all
//         displays. CGWindowList bounds, AX positions and CGEvent locations all
//         live here (CGEvent and AX both use a top-left origin on macOS).
//   COCOA - AppKit screen coordinates, origin bottom-left of the main display.
//   WPX - window-local pixels inside the latest screenshot of a window.

/// The display whose AppKit origin is (0,0). CGWindowList / CGEvent / AX all use
/// a top-left origin anchored on this display, so other displays express
/// positions relative to it (a display above it yields negative y).
func primaryScreen() -> NSScreen? {
    return NSScreen.screens.first { $0.frame.origin == .zero }
        ?? NSScreen.main
        ?? NSScreen.screens.first
}

/// Union of every display expressed in top-left global points.
func screensUnion() -> CGRect {
    let screens = NSScreen.screens
    guard let anchor = primaryScreen() else { return CGRect(x: 0, y: 0, width: 1440, height: 900) }
    let top = anchor.frame.maxY
    var union = CGRect.null
    for screen in screens {
        let rect = CGRect(x: screen.frame.minX, y: top - screen.frame.maxY,
                          width: screen.frame.width, height: screen.frame.height)
        union = union.union(rect)
    }
    return union.isNull ? CGRect(x: 0, y: 0, width: 1440, height: 900) : union
}

/// Convert a top-left global point's Y into AppKit's bottom-left Y.
func tgToCocoaY(_ tgY: CGFloat) -> CGFloat {
    guard let anchor = primaryScreen() else { return tgY }
    return anchor.frame.maxY - tgY
}

func cocoaToTgY(_ cocoaY: CGFloat) -> CGFloat {
    guard let anchor = primaryScreen() else { return cocoaY }
    return anchor.frame.maxY - cocoaY
}

func tgRectToCocoa(_ rect: CGRect) -> CGRect {
    return CGRect(x: rect.minX, y: tgToCocoaY(rect.maxY), width: rect.width, height: rect.height)
}

func backingScale(forTG rect: CGRect) -> CGFloat {
    guard let anchor = primaryScreen() else { return 2.0 }
    // How many CG points of `rect` fall inside each display, measured in TG space,
    // weighted by that display's scale. Mixed-scale multi-monitor setups resolve
    // to the display that owns most of the window.
    var best: (area: CGFloat, scale: CGFloat) = (0, anchor.backingScaleFactor)
    for screen in NSScreen.screens {
        let displayTG = CGRect(x: screen.frame.minX, y: anchor.frame.maxY - screen.frame.maxY,
                               width: screen.frame.width, height: screen.frame.height)
        let overlap = displayTG.intersection(rect)
        guard !overlap.isNull else { continue }
        let area = overlap.width * overlap.height
        if area > best.area { best = (area, screen.backingScaleFactor) }
    }
    return best.scale
}

/// Backing scale of the display that contains a point given in top-left global points.
func backingScale(atTG point: CGPoint) -> CGFloat {
    guard let anchor = primaryScreen() else { return 2.0 }
    for screen in NSScreen.screens {
        let displayTG = CGRect(x: screen.frame.minX, y: anchor.frame.maxY - screen.frame.maxY,
                               width: screen.frame.width, height: screen.frame.height)
        if displayTG.contains(point) { return screen.backingScaleFactor }
    }
    return anchor.backingScaleFactor
}

// MARK: - Window enumeration

struct WinInfo {
    var windowId: Int
    var pid: Int
    var owner: String
    var title: String
    var layer: Int
    var onScreen: Bool
    var alpha: Double
    var bounds: CGRect  // TG points

    var json: [String: Any] {
        return [
            "window_id": windowId,
            "pid": pid,
            "owner": owner,
            "title": title,
            "layer": layer,
            "on_screen": onScreen,
            "alpha": alpha,
            "bounds": [
                "x": Double(bounds.origin.x),
                "y": Double(bounds.origin.y),
                "width": Double(bounds.size.width),
                "height": Double(bounds.size.height),
            ],
        ]
    }
}

func windowList(pid: Int? = nil, includeOffscreen: Bool = true, allLayers: Bool = false) -> [WinInfo] {
    let options: CGWindowListOption = includeOffscreen
        ? [.optionAll, .excludeDesktopElements]
        : [.optionOnScreenOnly, .excludeDesktopElements]
    guard let raw = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else { return [] }
    var result: [WinInfo] = []
    for entry in raw {
        let ownerPid = entry[kCGWindowOwnerPID as String] as? Int ?? -1
        if let wanted = pid, ownerPid != wanted { continue }
        let layer = entry[kCGWindowLayer as String] as? Int ?? 0
        if !allLayers && layer != 0 { continue }
        let boundsDict = entry[kCGWindowBounds as String] as? [String: Any] ?? [:]
        let rect = CGRect(
            x: boundsDict["X"] as? CGFloat ?? 0,
            y: boundsDict["Y"] as? CGFloat ?? 0,
            width: boundsDict["Width"] as? CGFloat ?? 0,
            height: boundsDict["Height"] as? CGFloat ?? 0
        )
        let alpha = entry[kCGWindowAlpha as String] as? Double ?? 1
        if alpha <= 0.01 { continue }
        if rect.width < 2 || rect.height < 2 { continue }
        result.append(WinInfo(
            windowId: entry[kCGWindowNumber as String] as? Int ?? -1,
            pid: ownerPid,
            owner: entry[kCGWindowOwnerName as String] as? String ?? "",
            title: entry[kCGWindowName as String] as? String ?? "",
            layer: layer,
            onScreen: entry[kCGWindowIsOnscreen as String] as? Bool ?? false,
            alpha: alpha,
            bounds: rect
        ))
    }
    return result
}

func findWindow(windowId: Int) -> WinInfo? {
    return windowList(includeOffscreen: true, allLayers: true).first { $0.windowId == windowId }
}

// MARK: - Application enumeration

struct AppInfo {
    var bundleId: String
    var name: String
    var path: String
    var pid: Int
    var running: Bool
    var frontmost: Bool

    var json: [String: Any] {
        return [
            "bundle_id": bundleId,
            "name": name,
            "path": path,
            "pid": pid,
            "running": running,
            "frontmost": frontmost,
        ]
    }
}

func runningApplications() -> [AppInfo] {
    var result: [AppInfo] = []
    let frontPid = NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1
    for app in NSWorkspace.shared.runningApplications {
        guard app.activationPolicy == .regular else { continue }
        result.append(AppInfo(
            bundleId: app.bundleIdentifier ?? "",
            name: app.localizedName ?? "",
            path: app.bundleURL?.path ?? "",
            pid: Int(app.processIdentifier),
            running: true,
            frontmost: Int(app.processIdentifier) == Int(frontPid)
        ))
    }
    return result
}

/// Installed-but-not-running applications from the standard application roots.
func installedApplications() -> [AppInfo] {
    let roots = [
        "/Applications",
        "/Applications/Utilities",
        "/System/Applications",
        "/System/Applications/Utilities",
        (NSHomeDirectory() as NSString).appendingPathComponent("Applications"),
    ]
    var seen = Set<String>()
    var result: [AppInfo] = []
    let fm = FileManager.default
    for root in roots {
        guard let entries = try? fm.contentsOfDirectory(atPath: root) else { continue }
        for entry in entries where entry.hasSuffix(".app") {
            let path = (root as NSString).appendingPathComponent(entry)
            let bundle = Bundle(path: path)
            let bundleId = bundle?.bundleIdentifier ?? ""
            let name = (bundle?.infoDictionary?["CFBundleDisplayName"] as? String)
                ?? (bundle?.infoDictionary?["CFBundleName"] as? String)
                ?? (entry as NSString).deletingPathExtension
            let key = bundleId.isEmpty ? path : bundleId
            if seen.contains(key) { continue }
            seen.insert(key)
            result.append(AppInfo(bundleId: bundleId, name: name, path: path, pid: -1, running: false, frontmost: false))
        }
    }
    return result
}

#endif  // os(macOS)
