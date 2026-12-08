#if os(macOS)
import Cocoa
import CoreGraphics
import ScreenCaptureKit
import ImageIO
import UniformTypeIdentifiers

struct CaptureResult {
    var pngData: Data
    var pixelWidth: Int
    var pixelHeight: Int
    var scale: CGFloat
}

enum CaptureError: Error, CustomStringConvertible {
    case noWindow(Int)
    case permissionDenied(String)
    case failed(String)

    var description: String {
        switch self {
        case .noWindow(let id): return "window \(id) is not capturable"
        case .permissionDenied(let detail): return "screen recording permission denied: \(detail)"
        case .failed(let detail): return detail
        }
    }
}

/// Window-scoped capture through ScreenCaptureKit. Captures the window's own
/// pixels regardless of occlusion or focus, and never includes the agent cursor
/// overlay (which lives in another process/window).
final class WindowCapturer {
    static let shared = WindowCapturer()

    private var cachedContent: SCShareableContent?
    private var cachedAt: Date = .distantPast

    func shareable(forceRefresh: Bool = false) async throws -> SCShareableContent {
        if !forceRefresh, let cached = cachedContent, Date().timeIntervalSince(cachedAt) < 1.5 {
            return cached
        }
        do {
            let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
            cachedContent = content
            cachedAt = Date()
            return content
        } catch {
            let nsError = error as NSError
            if nsError.code == -3801 {
                throw CaptureError.permissionDenied(nsError.localizedDescription)
            }
            throw CaptureError.failed(nsError.localizedDescription)
        }
    }

    /// Capture one window by CGWindowID.
    /// - Parameters:
    ///   - windowId: CGWindowID from CGWindowList.
    ///   - maxDimension: optional cap on the long edge in pixels.
    func capture(windowId: Int, maxDimension: Int? = nil) async throws -> CaptureResult {
        var content = try await shareable()
        var target = content.windows.first { $0.windowID == CGWindowID(windowId) }
        if target == nil {
            content = try await shareable(forceRefresh: true)
            target = content.windows.first { $0.windowID == CGWindowID(windowId) }
        }
        guard let window = target else { throw CaptureError.noWindow(windowId) }

        let info = findWindow(windowId: windowId)
        let scale = info.map { backingScale(forTG: $0.bounds) } ?? 2.0

        let filter = SCContentFilter(desktopIndependentWindow: window)
        let config = SCStreamConfiguration()
        var width = Int((window.frame.width * scale).rounded())
        var height = Int((window.frame.height * scale).rounded())
        if let cap = maxDimension, cap > 0 {
            let longEdge = max(width, height)
            if longEdge > cap {
                let ratio = CGFloat(cap) / CGFloat(longEdge)
                width = max(1, Int((CGFloat(width) * ratio).rounded()))
                height = max(1, Int((CGFloat(height) * ratio).rounded()))
            }
        }
        config.width = width
        config.height = height
        config.showsCursor = false
        config.captureResolution = .best
        config.scalesToFit = false
        config.ignoreShadowsSingleWindow = true

        let image: CGImage
        do {
            image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
        } catch {
            let nsError = error as NSError
            if nsError.code == -3801 {
                throw CaptureError.permissionDenied(nsError.localizedDescription)
            }
            throw CaptureError.failed(nsError.localizedDescription)
        }

        guard let png = Self.encodePNG(image) else {
            throw CaptureError.failed("could not encode screenshot as PNG")
        }
        return CaptureResult(
            pngData: png,
            pixelWidth: image.width,
            pixelHeight: image.height,
            scale: CGFloat(image.width) / max(1, window.frame.width)
        )
    }

    /// Capture one display (used when no window is targeted).
    func captureDisplay(displayId: CGDirectDisplayID, maxDimension: Int? = nil) async throws -> CaptureResult {
        let content = try await shareable(forceRefresh: true)
        guard let display = content.displays.first(where: { $0.displayID == displayId }) ?? content.displays.first else {
            throw CaptureError.failed("no capturable display")
        }
        let filter = SCContentFilter(display: display, excludingWindows: [])
        let config = SCStreamConfiguration()
        let scale = content.displays.isEmpty ? 2.0 : 2.0
        var width = Int(CGFloat(display.width) * scale)
        var height = Int(CGFloat(display.height) * scale)
        if let cap = maxDimension, cap > 0 {
            let longEdge = max(width, height)
            if longEdge > cap {
                let ratio = CGFloat(cap) / CGFloat(longEdge)
                width = max(1, Int(CGFloat(width) * ratio))
                height = max(1, Int(CGFloat(height) * ratio))
            }
        }
        config.width = width
        config.height = height
        config.showsCursor = false

        let image: CGImage
        do {
            image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
        } catch {
            let nsError = error as NSError
            if nsError.code == -3801 {
                throw CaptureError.permissionDenied(nsError.localizedDescription)
            }
            throw CaptureError.failed(nsError.localizedDescription)
        }
        guard let png = Self.encodePNG(image) else {
            throw CaptureError.failed("could not encode screenshot as PNG")
        }
        return CaptureResult(pngData: png, pixelWidth: image.width, pixelHeight: image.height, scale: scale)
    }

    private static func encodePNG(_ image: CGImage) -> Data? {
        let data = NSMutableData()
        guard let dest = CGImageDestinationCreateWithData(data, UTType.png.identifier as CFString, 1, nil) else {
            return nil
        }
        CGImageDestinationAddImage(dest, image, nil)
        guard CGImageDestinationFinalize(dest) else { return nil }
        return data as Data
    }
}

/// Crop a region out of a freshly captured window screenshot. Coordinates are
/// screenshot pixels, origin at the window's top-left.
func cropScreenshot(_ capture: CaptureResult, window: WinInfo, region: CGRect,
                    padding: CGFloat) async throws -> CaptureResult {
    guard let source = CGImageSourceCreateWithData(capture.pngData as CFData, nil),
          let image = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
        throw CaptureError.failed("could not decode screenshot")
    }
    let pad = padding
    let x = max(0, Int(region.minX - pad))
    let y = max(0, Int(region.minY - pad))
    let w = min(image.width - x, Int(region.width + pad * 2))
    let h = min(image.height - y, Int(region.height + pad * 2))
    guard w > 0, h > 0 else { throw CaptureError.failed("crop region is empty") }
    guard let cropped = image.cropping(to: CGRect(x: x, y: y, width: w, height: h)) else {
        throw CaptureError.failed("crop failed")
    }
    guard let png = WindowCapturer.encodePNGPublic(cropped) else {
        throw CaptureError.failed("could not encode cropped screenshot")
    }
    return CaptureResult(pngData: png, pixelWidth: cropped.width, pixelHeight: cropped.height, scale: capture.scale)
}

extension WindowCapturer {
    static func encodePNGPublic(_ image: CGImage) -> Data? { return encodePNG(image) }
}

#endif  // os(macOS)
