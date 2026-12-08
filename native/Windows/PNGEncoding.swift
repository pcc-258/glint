// PNG encoding for captured pixels.
//
// Windows capture produces a top-down 32-bit BGRA DIB, which is not a file format.
// Encoding uses WIC (Windows Imaging Component), which ships on every Windows
// install: it does PNG properly, including the optional downscale, and keeps the
// dependency list empty. A hand-rolled PNG writer would mean carrying and
// validating a deflate implementation, which is more surface than a whole platform
// implementation deserves.
#if os(Windows)

import Foundation
import WinSDK

internal enum PNGEncoding {
    /// Encode a top-down BGRA buffer as PNG, optionally capping the long edge.
    ///
    /// - Parameters:
    ///   - raw: first pixel of a top-down buffer
    ///   - width/height: source dimensions in pixels
    ///   - bytesPerRow: source row stride (4 bytes per pixel)
    ///   - maxDimension: cap on the long edge, or nil for native resolution
    static func encode(raw: UnsafeMutablePointer<UInt8>, width: Int, height: Int,
                       bytesPerRow: Int, maxDimension: Int?) -> Data {
        // The cap is applied before encoding, so a thumbnail request never allocates
        // a full-resolution intermediate.
        var targetWidth = width
        var targetHeight = height
        if let cap = maxDimension, cap > 0 {
            let longEdge = max(width, height)
            if longEdge > cap {
                let ratio = Double(cap) / Double(longEdge)
                targetWidth = max(1, Int((Double(width) * ratio).rounded()))
                targetHeight = max(1, Int((Double(height) * ratio).rounded()))
            }
        }

        guard let factory = makeImagingFactory(),
              let stream = makeMemoryStream(factory),
              let encoder = makeEncoder(factory),
              let source = makeBitmap(factory, raw: raw, width: width,
                                      height: height, bytesPerRow: bytesPerRow) else {
            return Data()
        }
        defer {
            encoder.Release()
            stream.Release()
            source.Release()
            factory.Release()
        }

        guard encoder.Initialize(stream) == S_OK else { return Data() }

        var frame: IWICBitmapFrameEncode? = nil
        guard encoder.CreateNewFrame(&frame, nil) == S_OK, let target = frame else {
            return Data()
        }
        defer { target.Release() }

        var pixelFormat = GUID_WICPixelFormat32bppBGRA
        guard target.Initialize(nil) == S_OK,
              target.SetSize(UInt32(targetWidth), UInt32(targetHeight)) == S_OK,
              target.SetPixelFormat(&pixelFormat) == S_OK else {
            return Data()
        }

        if targetWidth != width || targetHeight != height {
            // Let WIC resample: it handles colour space and alpha correctly, which a
            // manual box filter would not.
            guard let scaler = makeScaler(factory),
                  scaler.Initialize(source, UInt32(targetWidth), UInt32(targetHeight),
                                    WICBitmapInterpolationModeCubic) == S_OK else {
                return Data()
            }
            defer { scaler.Release() }
            guard target.WriteSource(scaler, nil) == S_OK else { return Data() }
        } else {
            guard target.WriteSource(source, nil) == S_OK else { return Data() }
        }

        guard target.Commit() == S_OK, encoder.Commit() == S_OK else { return Data() }

        var size: UInt64 = 0
        guard stream.GetSize(&size) == S_OK, size > 0 else { return Data() }
        return readBytes(stream, size: Int(size))
    }

    /// Copy an in-memory stream's bytes out.
    ///
    /// IWICStream has no "give me the buffer" call, so the bytes are rewound and read
    /// through the stream's own Read. The stream is never backed by a file, so a
    /// screenshot leaves nothing on disk.
    private static func readBytes(_ stream: IWICStream, size: Int) -> Data {
        var position: UInt64 = 0
        guard stream.Seek(0, WICStreamSeekSet, &position) == S_OK else { return Data() }
        var buffer = [UInt8](repeating: 0, count: size)
        let status: HRESULT = buffer.withUnsafeMutableBytes { raw in
            guard let base = raw.baseAddress else { return E_FAIL }
            var written: UInt32 = 0
            return stream.Read(base, UInt32(size), &written)
        }
        guard status == S_OK else { return Data() }
        return Data(buffer)
    }

    // MARK: WIC components
    //
    // One helper per component keeps a missing piece failing by name rather than as
    // a generic nil from a single long chain.

    private static func makeImagingFactory() -> IWICImagingFactory? {
        var factory: IWICImagingFactory? = nil
        let status = CoCreateInstance(GUID_CLSID_WICImagingFactory, nil,
                                      DWORD(CLSCTX_INPROC_SERVER),
                                      GUID_IID_IWICImagingFactory, &factory)
        return status == S_OK ? factory : nil
    }

    private static func makeMemoryStream(_ factory: IWICImagingFactory) -> IWICStream? {
        var stream: IWICStream? = nil
        guard factory.CreateStream(&stream) == S_OK, let created = stream else { return nil }
        guard created.InitializeFromMemory(nil, 0) == S_OK else {
            created.Release()
            return nil
        }
        return created
    }

    private static func makeEncoder(_ factory: IWICImagingFactory) -> IWICBitmapEncoder? {
        var encoder: IWICBitmapEncoder? = nil
        guard factory.CreateEncoder(GUID_CLSID_WICPngEncoder, nil, &encoder) == S_OK else {
            return nil
        }
        return encoder
    }

    private static func makeScaler(_ factory: IWICImagingFactory) -> IWICBitmapScaler? {
        var scaler: IWICBitmapScaler? = nil
        guard factory.CreateBitmapScaler(&scaler) == S_OK else { return nil }
        return scaler
    }

    /// Wrap the caller's pixels in a WIC bitmap.
    ///
    /// GUID_WICPixelFormat32bppBGRA matches the DIB layout exactly, so no channel
    /// swap is needed.
    private static func makeBitmap(_ factory: IWICImagingFactory,
                                   raw: UnsafeMutablePointer<UInt8>,
                                   width: Int, height: Int,
                                   bytesPerRow: Int) -> IWICBitmap? {
        var bitmap: IWICBitmap? = nil
        let status = raw.withMemoryRebound(to: BYTE.self, capacity: width * height * 4) { base in
            factory.CreateBitmapFromMemory(UInt32(width), UInt32(height),
                                           GUID_WICPixelFormat32bppBGRA,
                                           UInt32(bytesPerRow), base, &bitmap)
        }
        return status == S_OK ? bitmap : nil
    }
}

#endif
