#if os(macOS)
import Cocoa
import UniformTypeIdentifiers

/// Cursor appearance, as a first-class setting rather than a build-time constant.
///
/// A pointer is the most personal part of the UI: what reads clearly on one
/// person's wallpaper is invisible on another's. So the glyph is swappable at
/// runtime, three ways:
///   - `glint_cursor_theme` with `theme: "arrow" | "outline" | "dot" | "ring" | "crosshair"`
///   - `theme: "image", image_path: "/absolute/path.png"` for anything custom
///   - `open_picker: true` to choose a file through a native panel
///
/// The choice persists in `~/Library/Application Support/DSH Computer Use/cursor.json`
/// and applies immediately, with no restart and no plugin reload.

func opCursorTheme(_ params: Params) throws -> [String: Any] {
    // `action` defaults to status only when no theme was supplied; otherwise a
    // bare {theme: "dot"} would be swallowed as a status read.
    let explorer = (params.string("action") ?? "").lowercased()
    let requestedTheme = params.string("theme")

    if explorer == "preview" || params.bool("open_picker") == true {
        let path = pickImageFile()
        guard let path = path else {
            return ["cancelled": true, "active": cursor.currentTheme().json]
        }
        CursorPreferences.shared.set(kind: .image, imagePath: path, scale: params.double("scale").map { CGFloat($0) })
        cursor.applyTheme(CursorPreferences.shared.resolved())
        return [
            "active": cursor.currentTheme().json,
            "note": "Custom cursor applied. Pass scale to tune its size.",
        ]
    }

    if explorer == "list" || explorer == "status" || requestedTheme == nil {
        return [
            "active": cursor.currentTheme().json,
            "available": CursorTheme.Kind.allCases.map { $0.rawValue },
            "image_path": CursorPreferences.shared.imagePath ?? "",
            "scale": Double(CursorPreferences.shared.scale),
            "config_file": CursorPreferences.shared.configPath,
            "note": "Pass theme=<name> to switch, or open_picker=true to choose a PNG.",
        ]
    }

    let requested = requestedTheme!.lowercased()
    guard let kind = CursorTheme.Kind(rawValue: requested) else {
        throw RPCError.invalidArgument(
            "unknown theme \"\(requested)\"; available: " + CursorTheme.Kind.allCases.map { $0.rawValue }.joined(separator: ", "))
    }

    var imagePath: String? = nil
    if kind == .image {
        guard let path = params.string("image_path"), !path.isEmpty else {
            throw RPCError.invalidArgument("theme \"image\" requires image_path (an absolute path to a PNG)")
        }
        guard FileManager.default.fileExists(atPath: path) else {
            throw RPCError.notFound("no file at \(path)")
        }
        // Decode once up front so a corrupt file fails here instead of leaving
        // the agent with an invisible pointer.
        guard NSImage(contentsOfFile: path) != nil else {
            throw RPCError.invalidArgument("\(path) is not a readable image")
        }
        imagePath = path
    }

    CursorPreferences.shared.set(kind: kind, imagePath: imagePath,
                                 scale: params.double("scale").map { CGFloat($0) })
    cursor.applyTheme(CursorPreferences.shared.resolved())
    return ["active": cursor.currentTheme().json]
}

/// Native file picker, so choosing a custom glyph does not require knowing a path.
private func pickImageFile() -> String? {
    var result: String?
    let run = {
        let panel = NSOpenPanel()
        panel.title = "选择光标图片"
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        panel.canChooseFiles = true
        if let png = UTType.png.identifier as String? {
            panel.allowedContentTypes = [UTType.png, UTType.image].compactMap { $0 }
            _ = png
        }
        if panel.runModal() == .OK {
            result = panel.url?.path
        }
    }
    if Thread.isMainThread {
        run()
    } else {
        DispatchQueue.main.sync(execute: run)
    }
    return result
}

#endif  // os(macOS)
