#if os(macOS)
import Foundation
import Darwin

/// Unix-domain socket transport.
///
/// TCC attributes Accessibility and Screen Recording to the *responsible*
/// process. A helper binary spawned directly by node inherits node as its
/// responsible process, so the user would end up granting those permissions to
/// the terminal or to the DSH app instead of to "Glint". Launching
/// this bundle through LaunchServices (`open -g`) makes the app its own
/// responsible process, and this socket carries the protocol.
///
/// Requests are handled one at a time by `SerialGate` in the request layer, so
/// several connections can be served without interleaving actions.
final class SocketServer {
    private let path: String
    private let handle: (String) -> Data
    private var listenFd: Int32 = -1
    private let acceptQueue = DispatchQueue(label: "dsh.computer-use.socket.accept")

    init(path: String, handle: @escaping (String) -> Data) {
        self.path = path
        self.handle = handle
    }

    func start() throws {
        unlink(path)
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw SocketError.failed("socket() errno \(errno)") }

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let pathBytes = Array(path.utf8)
        guard pathBytes.count < MemoryLayout.size(ofValue: addr.sun_path) else {
            throw SocketError.failed("socket path too long (\(pathBytes.count) bytes): \(path)")
        }
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            raw.copyBytes(from: pathBytes)
            raw[pathBytes.count] = 0
        }

        let size = socklen_t(MemoryLayout<sockaddr_un>.size)
        let bound = withUnsafePointer(to: &addr) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(fd, $0, size) }
        }
        guard bound == 0 else {
            close(fd)
            throw SocketError.failed("bind(\(path)) errno \(errno)")
        }
        // Only the owning user may talk to the helper.
        chmod(path, 0o600)
        guard listen(fd, 8) == 0 else {
            close(fd)
            unlink(path)
            throw SocketError.failed("listen() errno \(errno)")
        }
        listenFd = fd

        acceptQueue.async { [weak self] in
            guard let self = self else { return }
            while self.listenFd >= 0 {
                let client = accept(fd, nil, nil)
                if client < 0 {
                    if errno == EINTR { continue }
                    break
                }
                self.serve(client)
            }
        }
    }

    private func serve(_ client: Int32) {
        let handle = self.handle
        DispatchQueue.global(qos: .userInitiated).async {
            var buffer = Data()
            var chunk = [UInt8](repeating: 0, count: 1 << 16)
            defer { close(client) }
            while true {
                let count = read(client, &chunk, chunk.count)
                if count <= 0 { return }
                buffer.append(contentsOf: chunk[0..<count])
                while let newline = buffer.firstIndex(of: 0x0A) {
                    let lineData = buffer[buffer.startIndex..<newline]
                    buffer.removeSubrange(buffer.startIndex...newline)
                    guard let line = String(data: lineData, encoding: .utf8) else { continue }
                    let payload = handle(line)
                    guard !payload.isEmpty else { continue }
                    payload.withUnsafeBytes { raw in
                        var offset = 0
                        while offset < raw.count {
                            let written = write(client, raw.baseAddress!.advanced(by: offset), raw.count - offset)
                            if written <= 0 { return }
                            offset += written
                        }
                    }
                }
            }
        }
    }

    func stop() {
        if listenFd >= 0 {
            close(listenFd)
            listenFd = -1
        }
        unlink(path)
    }
}

enum SocketError: Error, CustomStringConvertible {
    case failed(String)
    var description: String {
        switch self {
        case .failed(let message): return "socket transport failed: \(message)"
        }
    }
}

#endif  // os(macOS)
