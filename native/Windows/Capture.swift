// Window and screen capture.
//
// PrintWindow with PW_RENDERFULLCONTENT is the correct primitive for an occluded
// window: it asks the target to render itself into a device context, so a window
// behind another window — or on another virtual desktop — still produces its own
// pixels. Plain BitBlt would return a black rectangle for anything drawn through
// DirectComposition, which is most modern applications.
//
// Everything here works in physical pixels. The contract reports scale 1.0 because
// the helper declares per-monitor DPI awareness, so a logical point is one pixel.
#if os(Windows)

import Foundation
import WinSDK

internal enum WindowsCapture {
    /// Capture one window's own pixels.
    static func window(hwnd: HWND, bounds: Rect, maxDimension: Int?) throws -> CaptureRef {
        let width = Int(bounds.width.rounded())
        let height = Int(bounds.height.rounded())
        guard width > 0, height > 0 else {
            throw PlatformError.operation("window has no drawable area")
        }

        // A memory DC sized to the window, plus a 32-bit top-down DIB. Top-down
        // (negative height) matches how PNG rows are ordered, so no vertical flip
        // is needed afterwards.
        guard let screenDC = GetDC(nil) else {
            throw PlatformError.operation("GetDC failed")
        }
        defer { ReleaseDC(nil, screenDC) }

        guard let memoryDC = CreateCompatibleDC(screenDC) else {
            throw PlatformError.operation("CreateCompatibleDC failed")
        }
        defer { DeleteDC(memoryDC) }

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
              let buffer = pixels else {
            throw PlatformError.operation("CreateDIBSection failed")
        }
        defer {
            SelectObject(memoryDC, nil)
            DeleteObject(bitmap)
        }

        let previous = SelectObject(memoryDC, bitmap)

        // PW_RENDERFULLCONTENT (0x2) is not surfaced by every SDK header version,
        // so the flag is passed as its documented numeric value.
        let rendered = PrintWindow(hwnd, memoryDC, UINT(0x2))

        if previous != nil { SelectObject(memoryDC, previous) }

        // Some legacy windows ignore PW_RENDERFULLCONTENT and paint nothing. Falling
        // back to a screen-area blit is better than handing back a blank image, and
        // the result still shows the window's visible portion.
        if !rendered {
            try blitFromScreen(memoryDC: memoryDC, bounds: bounds, width: width, height: height)
        }

        let bytesPerRow = width * 4
        let raw = buffer.assumingMemoryBound(to: UInt8.self)
        let data = encodePNG(raw: raw, width: width, height: height,
                             bytesPerRow: bytesPerRow, maxDimension: maxDimension)
        return data
    }

    /// Capture the whole primary display.
    static func screen(maxDimension: Int?) throws -> CaptureRef {
        guard let screenDC = GetDC(nil) else {
            throw PlatformError.operation("GetDC failed")
        }
        defer { ReleaseDC(nil, screenDC) }

        let width = Int(GetSystemMetrics(SM_CXSCREEN))
        let height = Int(GetSystemMetrics(SM_CYSCREEN))
        guard width > 0, height > 0 else {
            throw PlatformError.operation("no screen metrics available")
        }

        guard let memoryDC = CreateCompatibleDC(screenDC) else {
            throw PlatformError.operation("CreateCompatibleDC failed")
        }
        defer { DeleteDC(memoryDC) }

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
              let buffer = pixels else {
            throw PlatformError.operation("CreateDIBSection failed")
        }
        defer { DeleteObject(bitmap) }

        let previous = SelectObject(memoryDC, bitmap)
        defer { if previous != nil { SelectObject(memoryDC, previous) } }

        try blitFromScreen(memoryDC: memoryDC,
                           bounds: Rect(x: 0, y: 0, width: Double(width), height: Double(height)),
                           width: width, height: height)

        let raw = buffer.assumingMemoryBound(to: UInt8.self)
        return encodePNG(raw: raw, width: width, height: height,
                         bytesPerRow: width * 4, maxDimension: maxDimension)
    }

    /// Copy the on-screen pixels of a region into a memory DC.
    private static func blitFromScreen(memoryDC: HDC, bounds: Rect, width: Int, height: Int) throws {
        guard let screenDC = GetDC(nil) else {
            throw PlatformError.operation("GetDC failed")
        }
        defer { ReleaseDC(nil, screenDC) }
        let copied = BitBlt(memoryDC, 0, 0, width, height, screenDC,
                           Int32(bounds.x), Int32(bounds.y), DWORD(SRCCOPY))
        guard copied else {
            throw PlatformError.operation("BitBlt failed")
        }
    }

    /// Encode the DIB buffer as PNG, optionally downscaling the long edge.
    ///
    /// The buffer is BGRA with padding-free 32-bit rows, which is exactly what
    /// CGImage wants after a byte-order re-interpretation, so no manual channel
    /// swizzle is performed.
    private static func encodePNG(raw: UnsafeMutablePointer<UInt8>, width: Int, height: Int,
                                  bytesPerRow: Int, maxDimension: Int?) -> CaptureRef {
        // A capture that cannot be encoded is a hard failure rather than a silent
        // empty image: the caller must know whether it has pixels to reason about.
        let data = PNGEncoding.encode(raw: raw, width: width, height: height,
                                      bytesPerRow: bytesPerRow, maxDimension: maxDimension)
        return CaptureRef(png: data, pixelWidth: width, pixelHeight: height, scale: 1.0)
    }
}

#endif
