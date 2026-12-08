#if os(macOS)
import Cocoa
import Foundation
import Darwin

/// Wire protocol: newline-delimited JSON, one request per line and one response
/// per line.
///
///   request   {"id": <any>, "method": "<name>", "params": {...}}
///   response  {"id": <any>, "ok": true,  "result": {...}}
///             {"id": <any>, "ok": false, "error": {"code": "...", "message": "..."}}
///
/// Two transports carry it:
///  - **socket** (production): the app is started by LaunchServices so TCC
///    attributes Accessibility and Screen Recording to *this bundle*, then the
///    host connects to a per-user unix socket.
///  - **stdio** (development / CI): the app is spawned directly and speaks over
///    stdin/stdout, which inherits the parent's TCC responsibility.

// MARK: - Encoding

func encodeLine(_ dictionary: [String: Any]) -> Data {
    var line: Data
    do {
        line = try JSONSerialization.data(withJSONObject: dictionary, options: [])
    } catch {
        line = Data(#"{"ok":false,"error":{"code":"SERIALIZE_FAILED","message":"could not encode response"}}"#.utf8)
    }
    line.append(0x0A)
    return line
}

func responseLine(id: Any?, ok: Bool, payload: [String: Any]?) -> Data {
    var message: [String: Any] = [:]
    if let id = id { message["id"] = id }
    message["ok"] = ok
    if ok {
        message["result"] = payload ?? [:]
    } else {
        message["error"] = payload ?? ["code": "INTERNAL", "message": "unknown failure"]
    }
    return encodeLine(message)
}

func errorPayload(_ error: Error) -> [String: Any] {
    if let rpc = error as? RPCError {
        return ["code": rpc.code, "message": rpc.description]
    }
    if let capture = error as? CaptureError {
        return ["code": "CAPTURE_FAILED", "message": capture.description]
    }
    let nsError = error as NSError
    return ["code": "OPERATION_FAILED", "message": nsError.localizedDescription]
}

// MARK: - Method table

enum DispatchKind {
    case sync((Params) throws -> [String: Any])
    case async((Params) async throws -> [String: Any])
}

let methods: [String: DispatchKind] = [
    "permissions": .sync(opPermissions),
    "request_permissions": .sync(opRequestPermissions),
    "list_apps": .sync(opListApps),
    "list_windows": .sync(opListWindows),
    "snapshot": .sync(opSnapshot),
    "screenshot": .async { try await opScreenshot($0) },
    "zoom": .async { try await opZoom($0) },
    "click": .async { try await opClick($0) },
    "double_click": .async { try await opDoubleClick($0) },
    "right_click": .async { try await opRightClick($0) },
    "mouse_move": .async { try await opMouseMove($0) },
    "drag": .async { try await opDrag($0) },
    "scroll": .async { try await opScroll($0) },
    "type_text": .async { try await opTypeText($0) },
    "press_key": .async { try await opPressKey($0) },
    "hold_key": .async { try await opHoldKey($0) },
    "perform_action": .async { try await opPerformAction($0) },
    "set_value": .async { try await opSetValue($0) },
    "activate": .async { try await opActivate($0) },
    "raise_window": .async { try await opRaiseWindow($0) },
    "launch_app": .async { try await opLaunchApp($0) },
    "cursor_state": .sync(opCursorState),
    "cursor_set_enabled": .sync(opCursorSetEnabled),
    "cursor_theme": .sync(opCursorTheme),
    "scope": .sync(opScopeSet),
    "scope_status": .sync(opScopeStatus),
    "scope_windows": .sync(opScopeListWindows),
    "access_grant": .sync(opAccessGrant),
    "access_revoke": .sync(opAccessRevoke),
    "access_revoke_all": .sync(opAccessRevokeAll),
    "shutdown": .sync { _ in
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { NSApp.terminate(nil) }
        return ["stopping": true]
    },
]

/// Actions run one at a time. Interleaved AX writes and event posts would make
/// "click then type" race against itself, and the model relies on ordering.
actor SerialGate {
    private var busy = false
    private var waiting: [CheckedContinuation<Void, Never>] = []

    func acquire() async {
        if !busy {
            busy = true
            return
        }
        await withCheckedContinuation { waiting.append($0) }
    }

    func release() {
        if waiting.isEmpty {
            busy = false
        } else {
            let next = waiting.removeFirst()
            next.resume()
        }
    }}

let gate = SerialGate()

/// Decode one request line and produce its response line.
func handle(line: String) async -> Data {
    let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
    if trimmed.isEmpty { return Data() }

    var id: Any?
    do {
        guard let data = trimmed.data(using: .utf8),
              let object = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return responseLine(id: nil, ok: false,
                                payload: ["code": "BAD_REQUEST", "message": "request must be a JSON object"])
        }
        id = object["id"]
        guard let method = object["method"] as? String else {
            return responseLine(id: id, ok: false,
                                payload: ["code": "BAD_REQUEST", "message": "missing \"method\""])
        }
        guard let kind = methods[method] else {
            return responseLine(id: id, ok: false,
                                payload: ["code": "UNKNOWN_METHOD", "message": "unknown method \"\(method)\""])
        }
        let params = Params(raw: object["params"] as? [String: Any] ?? [:])

        // Read-only methods skip the gate so status polling never queues behind
        // a slow screenshot.
        let readOnly = ["permissions", "cursor_state"].contains(method)
        if !readOnly { await gate.acquire() }
        do {
            let payload: [String: Any]
            switch kind {
            case .sync(let fn):
                payload = try fn(params)
            case .async(let fn):
                payload = try await fn(params)
            }
            if !readOnly { await gate.release() }
            return responseLine(id: id, ok: true, payload: payload)
        } catch {
            if !readOnly { await gate.release() }
            throw error
        }
    } catch {
        return responseLine(id: id, ok: false, payload: errorPayload(error))
    }
}

// MARK: - Socket state discovery

/// Where the host and helper agree to meet. The host computes the same path.
func socketPath() -> String {
    if let override = ProcessInfo.processInfo.environment["DSH_CU_SOCKET"], !override.isEmpty {
        return override
    }
    let base = NSTemporaryDirectory()
    let uid = getuid()
    return "\(base)dsh-computer-use-\(uid).sock"
}

func infoPath() -> String {
    return socketPath() + ".json"
}

/// Publish connection metadata so the host can tell "not running" from
/// "running but unresponsive", and can verify the pid it is talking to.
func writeInfoFile(pid: Int32) {
    let info: [String: Any] = [
        "pid": Int(pid),
        "socket": socketPath(),
        "bundle_id": Bundle.main.bundleIdentifier ?? "",
        "helper_path": Bundle.main.bundlePath,
        "version": 1,
        "started_at": ISO8601DateFormatter().string(from: Date()),
    ]
    guard let data = try? JSONSerialization.data(withJSONObject: info, options: [.prettyPrinted]) else { return }
    try? data.write(to: URL(fileURLWithPath: infoPath()), options: .atomic)
}

func removeInfoFile() {
    try? FileManager.default.removeItem(atPath: infoPath())
}

// MARK: - App delegate

final class HelperDelegate: NSObject, NSApplicationDelegate {
    private var server: SocketServer?
    private var stdioActive = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.accessory)
        CursorPreferences.shared.load()
        cursor.setEnabled(true)
        cursor.applyTheme(CursorPreferences.shared.resolved())

        let args = ProcessInfo.processInfo.arguments
        let mode = args.contains("--stdio") ? "stdio"
            : args.contains("--socket") ? "socket"
            : "auto"

        if mode == "stdio" {
            startStdio()
            return
        }

        // Socket mode is the production path: the process was started by
        // LaunchServices, so it owns its own TCC identity.
        do {
            let server = SocketServer(path: socketPath()) { line in
                let semaphore = DispatchSemaphore(value: 0)
                var payload = Data()
                Task {
                    payload = await handle(line: line)
                    semaphore.signal()
                }
                semaphore.wait()
                return payload
            }
            try server.start()
            self.server = server
            writeInfoFile(pid: getpid())
            writeStderr("dsh-computer-use-helper listening on \(socketPath())\n")
            return
        } catch {
            writeStderr("socket mode failed (\(error)); falling back to stdio\n")
            if mode == "socket" { NSApp.terminate(nil) }
            startStdio()
        }
    }

    /// The response goes back on the same client connection the request came
    /// from. Because the server handles one connection at a time and requests
    /// are serialized by `gate`, a single-file-descriptor handoff is safe.
    private func startStdio() {
        guard !stdioActive else { return }
        stdioActive = true
        writeStderr("dsh-computer-use-helper ready (stdio)\n")
        let queue = DispatchQueue(label: "dsh.computer-use.stdin")
        queue.async {
            var buffer = Data()
            while true {
                let chunk = FileHandle.standardInput.availableData
                if chunk.isEmpty { break }
                buffer.append(chunk)
                while let newline = buffer.firstIndex(of: 0x0A) {
                    let lineData = buffer[buffer.startIndex..<newline]
                    buffer.removeSubrange(buffer.startIndex...newline)
                    guard let line = String(data: lineData, encoding: .utf8) else { continue }
                    let semaphore = DispatchSemaphore(value: 0)
                    var payload = Data()
                    Task {
                        payload = await handle(line: line)
                        semaphore.signal()
                    }
                    semaphore.wait()
                    if !payload.isEmpty { FileHandle.standardOutput.write(payload) }
                }
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { NSApp.terminate(nil) }
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        server?.stop()
        removeInfoFile()
    }
}

func writeStderr(_ text: String) {
    FileHandle.standardError.write(Data(text.utf8))
}

/// Set by the socket server just before it invokes the request handler, so the
/// response can be written back to the originating client.
nonisolated(unsafe) var currentClientFd: Int32 = -1

func serverSend(_ payload: Data) {
    guard currentClientFd >= 0, !payload.isEmpty else { return }
    payload.withUnsafeBytes { raw in
        var offset = 0
        while offset < raw.count {
            let written = write(currentClientFd, raw.baseAddress!.advanced(by: offset), raw.count - offset)
            if written <= 0 { break }
            offset += written
        }
    }
}

// MARK: - Entry point

let app = NSApplication.shared
let delegate = HelperDelegate()
app.delegate = delegate
app.run()

#endif  // os(macOS)
