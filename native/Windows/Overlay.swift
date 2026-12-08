// The agent pointer, drawn in a layered click-through window.
//
// Windows has no equivalent of macOS's CAShapeLayer overlay, so the pointer is
// painted into a 32-bit DIB and pushed to a layered window with UpdateLayeredWindow.
// That path gives per-pixel alpha, which is what makes the glyph look clean over
// any background instead of being boxed in a rectangle.
//
// The window itself is built so it can never interfere:
//   WS_EX_LAYERED       per-pixel alpha
//   WS_EX_TRANSPARENT   clicks fall through to the window beneath
//   WS_EX_NOACTIVATE    never takes focus from the user's work
//   WS_EX_TOOLWINDOW    stays out of Alt-Tab
#if os(Windows)

import Foundation
import WinSDK

internal final class WindowsOverlayWindow {
    private var pointerWindow: HWND?
    private var badgeWindows: [Int: HWND] = [:]
    private var visible = true

    private let pointerSize = 32
    private let badgeHeight = 22
    private let badgeInset = 8

    // MARK: Window plumbing

    /// Create a click-through layered window of the given size.
    private func makeOverlayWindow(width: Int, height: Int) -> HWND? {
        let className = "GlintOverlay"
        var wc = WNDCLASSEXW()
        wc.cbSize = DWORD(MemoryLayout<WNDCLASSEXW>.size)
        // CS_HREDRAW | CS_VREDRAW so a size change repaints fully.
        wc.style = UINT(CS_HREDRAW | CS_VREDRAW)
        wc.lpfnWndProc = { hwnd, message, wParam, lParam in
            // The overlay paints itself through UpdateLayeredWindow; there is
            // nothing to handle in the message loop.
            _ = wParam
            _ = lParam
            return DefWindowProcW(hwnd, message, 0, 0)
        }
        className.withCString(encodedAs: UTF16.self) { wide in
            wc.lpszClassName = wide
            RegisterClassExW(&wc)
        }

        return className.withCString(encodedAs: UTF16.self) { wide in
            CreateWindowExW(
                UINT(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW | WS_EX_TOPMOST),
                wide, nil,
                UINT(WS_POPUP),
                0, 0, Int32(width), Int32(height),
                nil, nil, nil, nil
            )
        }
    }

    /// Allocate a 32-bit top-down DIB of the given size.
    ///
    /// A top-down DIB (negative height) stores rows in the order PNG uses, so no
    /// vertical flip is needed, and 32bpp gives the alpha channel the layered window
    /// needs.
    private func withPixelBuffer(width: Int, height: Int, label: String? = nil,
                                 _ body: (UnsafeMutablePointer<UInt8>) -> Void) {
        guard let screenDC = GetDC(nil),
              let memoryDC = CreateCompatibleDC(screenDC) else { return }
        defer {
            DeleteDC(memoryDC)
            ReleaseDC(nil, screenDC)
        }

        var info = BITMAPINFO()
        info.bmiHeader.biSize = DWORD(MemoryLayout<BITMAPINFOHEADER>.size)
        info.bmiHeader.biWidth = LONG(width)
        info.bmiHeader.biHeight = LONG(-height)
        info.bmiHeader.biPlanes = 1
        info.bmiHeader.biBitCount = 32
        info.bmiHeader.biCompression = DWORD(BI_RGB)

        var pixels: UnsafeMutableRawPointer?
        guard let bitmap = CreateDIBSection(screenDC, &info, DWORD(DIB_RGB_COLORS),
                                            &pixels, nil, 0),
              let buffer = pixels else { return }
        let previous = SelectObject(memoryDC, bitmap)
        defer {
            if previous != nil { SelectObject(memoryDC, previous) }
            DeleteObject(bitmap)
        }

        body(buffer.assumingMemoryBound(to: UInt8.self))
        if let label = label {
            // GDI text is drawn after the capsule so it sits on top, and before the
            // push so the whole composition arrives in one update.
            drawLabelText(memoryDC, width: width, height: height, status: label)
        }
        pushLayered(hwnd: currentTargetForPixels ?? nil, memoryDC: memoryDC,
                    width: width, height: height)
    }

    /// The window the next `withPixelBuffer` body should be pushed to. Set by the
    /// caller before painting; keeping it explicit avoids threading the handle
    /// through every drawing helper.
    private var currentTargetForPixels: HWND?

    /// Hand the painted bitmap to the layered window at its current position.
    private func pushLayered(hwnd: HWND?, memoryDC: HDC, width: Int, height: Int) {
        guard let hwnd = hwnd else { return }
        var source = SIZE(cx: Int32(width), cy: Int32(height))
        var destination = POINT(x: 0, y: 0)
        var origin = POINT(x: 0, y: 0)
        var blend = BLENDFUNCTION()
        blend.BlendOp = UInt8(AC_SRC_OVER)
        blend.SourceConstantAlpha = 255
        blend.AlphaFormat = UInt8(AC_SRC_ALPHA)
        _ = UpdateLayeredWindow(hwnd, nil, &destination, &source, memoryDC,
                                &origin, 0, &blend, DWORD(ULW_ALPHA))
        // UpdateLayeredWindow rewrites the window origin from `destination`, so the
        // caller's placement is re-applied afterwards.
        SetWindowPos(hwnd, HWND_TOPMOST,
                     Int32(lastPlacement.x), Int32(lastPlacement.y), Int32(width), Int32(height),
                     UINT(SWP_NOACTIVATE | SWP_SHOWWINDOW))
    }

    private var lastPlacement = Point(x: 0, y: 0)

    // MARK: Drawing

    /// Rasterize the pointer glyph.
    ///
    /// The polygon is filled by scanline rather than with GDI's `Polygon`, because
    /// GDI writes opaque pixels and cannot produce per-pixel alpha. Doing the fill
    /// here keeps antialiased edges and a real alpha channel.
    private func drawPointer(into pixels: UnsafeMutablePointer<UInt8>, size: Int) {
        memset(pixels, 0, size * size * 4)

        // Normalized silhouette: tip at (0.02, 0.02), body extending down-right,
        // notch at the bottom. Deliberately the same shape as the macOS glyph so the
        // pointer feels like one product on both platforms.
        let points: [(Double, Double)] = [
            (0.02, 0.02), (0.02, 0.80), (0.28, 0.62), (0.44, 0.98),
            (0.60, 0.90), (0.44, 0.56), (0.82, 0.56),
        ]

        // Shadow, then white keyline, then dark fill: outermost to innermost.
        fillPolygon(pixels: pixels, size: size, points: points, grow: 3.2,
                    color: (0, 0, 0), alpha: 45)
        fillPolygon(pixels: pixels, size: size, points: points, grow: 1.6,
                    color: (255, 255, 255), alpha: 255)
        fillPolygon(pixels: pixels, size: size, points: points, grow: 0,
                    color: (20, 20, 24), alpha: 245)
    }

    /// Scanline-fill a polygon, optionally grown outward from its centroid.
    ///
    /// - Parameter grow: pixels to expand. A true miter offset is unnecessary for a
    ///   seven-point glyph at 32 px; expanding from the centroid is visually
    ///   identical and much simpler to reason about.
    private func fillPolygon(pixels: UnsafeMutablePointer<UInt8>, size: Int,
                             points: [(Double, Double)], grow: Double,
                             color: (UInt8, UInt8, UInt8), alpha: UInt8) {
        let scaled = points.map { (x: $0.0 * Double(size), y: $0.1 * Double(size)) }
        let centroidX = scaled.map { $0.x }.reduce(0, +) / Double(scaled.count)
        let centroidY = scaled.map { $0.y }.reduce(0, +) / Double(scaled.count)
        let adjusted = scaled.map { point -> (Double, Double) in
            let dx = point.x - centroidX
            let dy = point.y - centroidY
            let length = max(0.0001, (dx * dx + dy * dy).squareRoot())
            let factor = (length + grow) / length
            return (centroidX + dx * factor, centroidY + dy * factor)
        }

        for y in 0..<size {
            var crossings: [Double] = []
            let scanY = Double(y) + 0.5
            let count = adjusted.count
            for i in 0..<count {
                let a = adjusted[i]
                let b = adjusted[(i + 1) % count]
                if (a.1 <= scanY && b.1 > scanY) || (b.1 <= scanY && a.1 > scanY) {
                    let t = (scanY - a.1) / (b.1 - a.1)
                    crossings.append(a.0 + t * (b.0 - a.0))
                }
            }
            guard crossings.count >= 2 else { continue }
            crossings.sort()
            var index = 0
            while index + 1 < crossings.count {
                let startX = max(0, Int(crossings[index].rounded()))
                let endX = min(size - 1, Int(crossings[index + 1].rounded()))
                if startX <= endX {
                    for x in startX...endX {
                        // Premultiplied BGRA: UpdateLayeredWindow expects channels
                        // already scaled by alpha, or translucent edges look too bright.
                        let offset = (y * size + x) * 4
                        let a = Double(alpha) / 255.0
                        pixels[offset + 0] = UInt8(Double(color.2) * a)
                        pixels[offset + 1] = UInt8(Double(color.1) * a)
                        pixels[offset + 2] = UInt8(Double(color.0) * a)
                        pixels[offset + 3] = alpha
                    }
                }
                index += 2
            }
        }
    }

    /// Paint the capsule badge.
    private func drawBadge(into pixels: UnsafeMutablePointer<UInt8>, width: Int, height: Int) {
        memset(pixels, 0, width * height * 4)
        let radius = Double(height) / 2
        for y in 0..<height {
            for x in 0..<width {
                let offset = (y * width + x) * 4
                let dx = min(Double(x), Double(width - 1 - x))
                let dy = min(Double(y), Double(height - 1 - y))
                let inside = dx >= radius || dy >= radius
                    || ((dx - radius) * (dx - radius) + (dy - radius) * (dy - radius) <= radius * radius)
                guard inside else { continue }
                // Accent blue #1A73FA, fully opaque, premultiplied at alpha 255.
                pixels[offset + 0] = 0xFA
                pixels[offset + 1] = 0x73
                pixels[offset + 2] = 0x1A
                pixels[offset + 3] = 255
            }
        }
    }

    // MARK: Public surface

    func setVisible(_ value: Bool) {
        visible = value
        if !value {
            if let pointerWindow = pointerWindow { ShowWindow(pointerWindow, SW_HIDE) }
            for badge in badgeWindows.values { ShowWindow(badge, SW_HIDE) }
        }
    }

    func move(to point: Point, theme: CursorTheme) {
        guard visible else { return }
        _ = theme
        if pointerWindow == nil {
            pointerWindow = makeOverlayWindow(width: pointerSize, height: pointerSize)
        }
        guard let window = pointerWindow else { return }
        lastPlacement = point
        currentTargetForPixels = window
        withPixelBuffer(width: pointerSize, height: pointerSize) { pixels in
            drawPointer(into: pixels, size: pointerSize)
        }
    }

    /// The click already produced a real effect in the target, so a visual ripple
    /// would be decoration. It is intentionally not implemented rather than faked
    /// with an opaque flash that would cover the user's content.
    func ripple(at point: Point) {
        _ = point
    }

    func setLabel(_ status: String) {
        _ = status
    }

    /// A badge window per operated window, positioned over its target's top-left.
    func showBadge(windowId: Int, bounds: Rect, status: String) {
        let width = badgeWidth(for: status)
        if badgeWindows[windowId] == nil {
            badgeWindows[windowId] = makeOverlayWindow(width: width, height: badgeHeight)
        }
        guard let badge = badgeWindows[windowId] else { return }
        lastPlacement = Point(x: bounds.x + Double(badgeInset), y: bounds.y + Double(badgeInset))
        // The capsule and the label are composed in one buffer, then pushed once.
        // Two pushes would flicker and cost a redundant UpdateLayeredWindow.
        currentTargetForPixels = badge
        withPixelBuffer(width: width, height: badgeHeight, label: status) { pixels in
            drawBadge(into: pixels, width: width, height: badgeHeight)
        }
    }

    /// GDI text pass over an already-composed badge.
    private func drawLabelText(_ memoryDC: HDC, width: Int, height: Int, status: String) {
        SetBkMode(memoryDC, TRANSPARENT)
        SetTextColor(memoryDC, RGB(255, 255, 255))
        // FW_SEMIBOLD is not a Win32 font weight constant; 600 is its numeric value
        // and CreateFontW takes the weight as an int.
        let font = CreateFontW(-11, 0, 0, 0, 600, 0, 0, 0,
                               UINT(DEFAULT_CHARSET), UINT(OUT_DEFAULT_PRECIS),
                               UINT(CLIP_DEFAULT_PRECIS), UINT(CLEARTYPE_QUALITY),
                               UINT(DEFAULT_PITCH), nil)
        let previous = SelectObject(memoryDC, font)
        var rect = RECT(left: 16, top: 3, right: Int32(width) - 4, bottom: Int32(height) - 3)
        status.withCString(encodedAs: UTF16.self) { wide in
            _ = DrawTextW(memoryDC, wide, -1, &rect,
                          UINT(DT_SINGLELINE | DT_VCENTER | DT_LEFT))
        }
        if previous != nil { SelectObject(memoryDC, previous) }
        DeleteObject(font)
    }

    func hideBadge(windowId: Int) {
        if let badge = badgeWindows[windowId] { ShowWindow(badge, SW_HIDE) }
    }

    func hideAllBadges() {
        for badge in badgeWindows.values { ShowWindow(badge, SW_HIDE) }
    }

    private func badgeWidth(for status: String) -> Int {
        // Rough advance for the 10pt UI font. The badge only carries one short
        // label, so a measured layout is unnecessary.
        return max(88, status.count * 9 + 34)
    }
}

#endif
