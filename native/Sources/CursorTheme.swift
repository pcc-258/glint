#if os(macOS)
import Cocoa
import QuartzCore

/// A cursor appearance.
///
/// Two sources, one interface: a built-in vector theme drawn with Core Animation
/// (crisp at any scale, no assets to ship), or an image on disk so a user can drop
/// in a PNG they like. The choice is persisted and can be changed at runtime
/// through `glint_cursor_theme` without restarting the helper or reloading the
/// plugin.
struct CursorTheme {
    enum Kind: String, CaseIterable {
        case arrow      // solid dark arrow with a bright keyline
        case outline    // white arrow, dark thin edge (reads on busy photos)
        case dot        // round dot with a soft halo
        case ring       // hollow ring, smallest visual footprint
        case crosshair  // precise targeting
        case image      // a custom image file
    }

    let kind: Kind
    /// Absolute path for `.image`; nil otherwise.
    let imagePath: String?
    /// Rendered pixel size of the glyph in points.
    let size: CGSize
    /// Which point of the glyph is the actual click point, in unit coordinates.
    let hotspot: CGPoint
    /// Whether the product chip should be drawn next to the glyph.
    let showsLabel: Bool

    static let builtIns: [Kind: CursorTheme] = [
        .arrow: CursorTheme(kind: .arrow, imagePath: nil,
                            size: CGSize(width: 15, height: 23),
                            hotspot: CGPoint(x: 0, y: 0), showsLabel: true),
        .outline: CursorTheme(kind: .outline, imagePath: nil,
                              size: CGSize(width: 15, height: 23),
                              hotspot: CGPoint(x: 0, y: 0), showsLabel: true),
        .dot: CursorTheme(kind: .dot, imagePath: nil,
                          size: CGSize(width: 16, height: 16),
                          hotspot: CGPoint(x: 0.5, y: 0.5), showsLabel: true),
        .ring: CursorTheme(kind: .ring, imagePath: nil,
                           size: CGSize(width: 18, height: 18),
                           hotspot: CGPoint(x: 0.5, y: 0.5), showsLabel: false),
        .crosshair: CursorTheme(kind: .crosshair, imagePath: nil,
                                size: CGSize(width: 21, height: 21),
                                hotspot: CGPoint(x: 0.5, y: 0.5), showsLabel: false),
        .image: CursorTheme(kind: .image, imagePath: nil,
                            size: CGSize(width: 32, height: 32),
                            hotspot: CGPoint(x: 0, y: 0), showsLabel: false),
    ]

    var json: [String: Any] {
        var entry: [String: Any] = [
            "kind": kind.rawValue,
            "width": Double(size.width),
            "height": Double(size.height),
            "hotspot": ["x": Double(hotspot.x), "y": Double(hotspot.y)],
            "shows_label": showsLabel,
        ]
        if let imagePath = imagePath { entry["image_path"] = imagePath }
        return entry
    }
}

/// Persisted cursor preferences, shared by the tool surface and the overlay.
///
/// Stored next to the access grants so a user can inspect or delete everything
/// Glint remembers in one place.
final class CursorPreferences {
    static let shared = CursorPreferences()

    private var directory: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support")
        return base.appendingPathComponent("DSH Computer Use", isDirectory: true)
    }

    private var fileURL: URL { return directory.appendingPathComponent("cursor.json") }

    /// Location of the persisted cursor preference, exposed for the settings tool.
    var configPath: String { return fileURL.path }

    private(set) var kind: CursorTheme.Kind = .arrow
    private(set) var imagePath: String?
    private(set) var scale: CGFloat = 1.0

    private struct Stored: Codable {
        var kind: String
        var imagePath: String?
        var scale: Double?
    }

    func load() {
        guard let data = try? Data(contentsOf: fileURL),
              let stored = try? JSONDecoder().decode(Stored.self, from: data) else { return }
        kind = CursorTheme.Kind(rawValue: stored.kind) ?? .arrow
        imagePath = stored.imagePath
        scale = CGFloat(stored.scale ?? 1.0)
    }

    func save() {
        let stored = Stored(kind: kind.rawValue, imagePath: imagePath, scale: Double(scale))
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let data = try JSONEncoder().encode(stored)
            try data.write(to: fileURL, options: .atomic)
        } catch {
            writeStderr("cursor.json write failed: \(error.localizedDescription)\n")
        }
    }

    /// Resolve the active theme, applying the user's scale.
    func resolved() -> CursorTheme {
        var theme = CursorTheme.builtIns[kind] ?? CursorTheme.builtIns[.arrow]!
        if kind == .image {
            theme = CursorTheme(kind: .image, imagePath: imagePath,
                                size: CGSize(width: 32 * scale, height: 32 * scale),
                                hotspot: CGPoint(x: 0, y: 0), showsLabel: false)
        } else if scale != 1.0 {
            theme = CursorTheme(kind: theme.kind, imagePath: nil,
                                size: CGSize(width: theme.size.width * scale,
                                             height: theme.size.height * scale),
                                hotspot: theme.hotspot, showsLabel: theme.showsLabel)
        }
        return theme
    }

    func set(kind: CursorTheme.Kind, imagePath: String?, scale: CGFloat?) {
        self.kind = kind
        self.imagePath = imagePath
        if let scale = scale { self.scale = max(0.5, min(4.0, scale)) }
        save()
    }
}

/// Draw one glyph into a layer for the resolved theme.
func makeCursorGlyph(theme: CursorTheme) -> CALayer {
    let container = CALayer()
    let w = theme.size.width
    let h = theme.size.height
    container.frame = CGRect(x: 0, y: 0, width: w, height: h)
    container.anchorPoint = CGPoint(x: 0, y: 0)
    container.position = .zero
    container.contentsScale = 2
    container.shadowColor = NSColor.black.cgColor
    container.shadowOpacity = 0.35
    container.shadowRadius = 1.6
    container.shadowOffset = CGSize(width: 0, height: 1)

    func shape(_ path: CGPath) -> CAShapeLayer {
        let layer = CAShapeLayer()
        layer.path = path
        layer.frame = CGRect(x: 0, y: 0, width: w, height: h)
        return layer
    }

    switch theme.kind {
    case .arrow, .outline:
        // Classic pointer silhouette, shared by both arrow themes.
        let path = CGMutablePath()
        path.move(to: CGPoint(x: 0.5, y: 0.5))
        path.addLine(to: CGPoint(x: 0.5, y: h * 0.80))
        path.addLine(to: CGPoint(x: w * 0.28, y: h * 0.62))
        path.addLine(to: CGPoint(x: w * 0.44, y: h * 0.98))
        path.addLine(to: CGPoint(x: w * 0.60, y: h * 0.90))
        path.addLine(to: CGPoint(x: w * 0.44, y: h * 0.56))
        path.addLine(to: CGPoint(x: w * 0.82, y: h * 0.56))
        path.closeSubpath()

        let fillColor = theme.kind == .arrow
            ? NSColor(calibratedWhite: 0.08, alpha: 0.97)
            : NSColor.white
        let edgeColor = theme.kind == .arrow
            ? NSColor.white
            : NSColor(calibratedWhite: 0.10, alpha: 0.75)

        let keyline = shape(path)
        keyline.fillColor = edgeColor.cgColor
        keyline.strokeColor = edgeColor.cgColor
        keyline.lineWidth = theme.kind == .arrow ? 2.6 : 1.8
        keyline.lineJoin = .round
        container.addSublayer(keyline)

        let fill = shape(path)
        fill.fillColor = fillColor.cgColor
        fill.strokeColor = fillColor.cgColor
        fill.lineWidth = 0.8
        fill.lineJoin = .round
        container.addSublayer(fill)

    case .dot:
        let halo = shape(CGPath(ellipseIn: CGRect(x: 0, y: 0, width: w, height: h), transform: nil))
        halo.fillColor = NSColor.white.withAlphaComponent(0.95).cgColor
        container.addSublayer(halo)
        let inset = w * 0.16
        let core = shape(CGPath(ellipseIn: CGRect(x: inset, y: inset, width: w - inset * 2, height: h - inset * 2), transform: nil))
        core.fillColor = NSColor(calibratedWhite: 0.08, alpha: 0.98).cgColor
        container.addSublayer(core)

    case .ring:
        let ring = shape(CGPath(ellipseIn: CGRect(x: 1, y: 1, width: w - 2, height: h - 2), transform: nil))
        ring.fillColor = NSColor.clear.cgColor
        ring.strokeColor = NSColor.white.cgColor
        ring.lineWidth = 3.2
        container.addSublayer(ring)
        let inner = shape(CGPath(ellipseIn: CGRect(x: 1, y: 1, width: w - 2, height: h - 2), transform: nil))
        inner.fillColor = NSColor.clear.cgColor
        inner.strokeColor = NSColor(calibratedWhite: 0.08, alpha: 0.95).cgColor
        inner.lineWidth = 1.6
        container.addSublayer(inner)

    case .crosshair:
        let path = CGMutablePath()
        let c = CGPoint(x: w / 2, y: h / 2)
        let arm = w / 2 - 1
        path.move(to: CGPoint(x: c.x, y: c.y - arm))
        path.addLine(to: CGPoint(x: c.x, y: c.y + arm))
        path.move(to: CGPoint(x: c.x - arm, y: c.y))
        path.addLine(to: CGPoint(x: c.x + arm, y: c.y))
        let under = shape(path)
        under.strokeColor = NSColor.white.cgColor
        under.lineWidth = 3.4
        under.lineCap = .round
        container.addSublayer(under)
        let over = shape(path)
        over.strokeColor = NSColor(calibratedWhite: 0.08, alpha: 0.95).cgColor
        over.lineWidth = 1.4
        over.lineCap = .round
        container.addSublayer(over)

    case .image:
        // A user-supplied PNG. Fall back to the arrow if it cannot be read, so a
        // broken path never leaves the agent invisible.
        if let path = theme.imagePath,
           let image = NSImage(contentsOfFile: path),
           let cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil) {
            let layer = CALayer()
            layer.frame = CGRect(x: 0, y: 0, width: w, height: h)
            layer.anchorPoint = CGPoint(x: 0, y: 0)
            layer.position = .zero
            layer.contents = cg
            layer.contentsGravity = .resizeAspect
            layer.contentsScale = 2
            container.addSublayer(layer)
        } else {
            let fallback = CursorTheme.builtIns[.arrow]!
            return makeCursorGlyph(theme: fallback)
        }
    }

    return container
}

#endif  // os(macOS)
