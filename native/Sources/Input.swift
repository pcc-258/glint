#if os(macOS)
import Cocoa
import CoreGraphics
import ApplicationServices

// Private-but-long-stable API that maps an AX window element to its CGWindowID.
@_silgen_name("_AXUIElementGetWindow")
func _AXUIElementGetWindow(_ element: AXUIElement, _ windowId: UnsafeMutablePointer<CGWindowID>) -> AXError

/// Keys the agent is allowed to name, mapped to virtual key codes.
let keyCodeTable: [String: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9,
    "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17, "1": 18, "2": 19,
    "3": 20, "4": 21, "6": 22, "5": 23, "equal": 24, "9": 25, "7": 26, "minus": 27,
    "8": 28, "0": 29, "rightbracket": 30, "o": 31, "u": 32, "leftbracket": 33, "i": 34,
    "p": 35, "return": 36, "l": 37, "j": 38, "quote": 39, "k": 40, "semicolon": 41,
    "backslash": 42, "comma": 43, "slash": 44, "n": 45, "m": 46, "period": 47, "tab": 48,
    "space": 49, "grave": 50, "delete": 51, "escape": 53, "command": 55, "shift": 56,
    "capslock": 57, "option": 58, "control": 59, "rightshift": 60, "rightoption": 61,
    "rightcontrol": 62, "function": 63, "f17": 64, "keypaddecimal": 65, "keypadmultiply": 67,
    "keypadplus": 69, "keypadclear": 71, "volumeup": 72, "volumedown": 73, "mute": 74,
    "keypaddivide": 75, "keypadenter": 76, "keypadminus": 78, "f18": 79, "f19": 80,
    "keypadequal": 81, "keypad0": 82, "keypad1": 83, "keypad2": 84, "keypad3": 85,
    "keypad4": 86, "keypad5": 87, "keypad6": 88, "keypad7": 89, "f20": 90, "keypad8": 91,
    "keypad9": 92, "f5": 96, "f6": 97, "f7": 98, "f3": 99, "f8": 100, "f9": 101,
    "f11": 103, "f13": 105, "f16": 106, "f14": 107, "f10": 109, "f12": 111, "f15": 113,
    "help": 114, "home": 115, "pageup": 116, "forwarddelete": 117, "end": 119,
    "pagedown": 121, "left": 123, "right": 124, "down": 125, "up": 126,
]

let modifierFlags: [String: CGEventFlags] = [
    "command": .maskCommand, "cmd": .maskCommand, "meta": .maskCommand,
    "shift": .maskShift,
    "option": .maskAlternate, "alt": .maskAlternate,
    "control": .maskControl, "ctrl": .maskControl,
    "function": .maskSecondaryFn, "fn": .maskSecondaryFn,
]

/// Resolve a chord like "cmd+shift+t" into flags + key code.
func parseChord(_ chord: String) -> (flags: CGEventFlags, key: CGKeyCode, name: String)? {
    let parts = chord.lowercased()
        .split(separator: "+")
        .map { $0.trimmingCharacters(in: .whitespaces) }
        .filter { !$0.isEmpty }
    guard let keyName = parts.last else { return nil }
    var flags: CGEventFlags = []
    for part in parts.dropLast() {
        if let flag = modifierFlags[part] { flags.insert(flag) }
    }
    if let code = keyCodeTable[keyName] { return (flags, code, keyName) }
    // Allow raw numeric key codes for exotic keys.
    if let numeric = UInt16(keyName) { return (flags, CGKeyCode(numeric), keyName) }
    return nil
}

/// All pointer and keyboard input in this file is delivered with
/// CGEventPostToPid, which never moves the physical cursor and never takes
/// focus away from the user's foreground app.
final class InputDriver {
    /// Window geometry used to build the "window under pointer" hints that make
    /// AppKit treat a background click as landing on that window.
    private var heldKeys: [CGKeyCode: Int] = [:]

    func post(_ event: CGEvent, pid: pid_t) {
        event.postToPid(pid)
    }

    private func hintWindow(_ event: CGEvent, windowInfo: WinInfo) {
        let windowNumber = Int64(windowInfo.windowId)
        event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: windowNumber)
        event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: windowNumber)
    }

    /// Convert a window-local screenshot pixel point to a top-left global point.
    func globalPoint(fromWindowPixels point: CGPoint, window: WinInfo, scale: CGFloat) -> CGPoint {
        return CGPoint(
            x: window.bounds.minX + point.x / scale,
            y: window.bounds.minY + point.y / scale
        )
    }

    func mouseMove(pid: pid_t, at global: CGPoint, window: WinInfo) {
        guard let event = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                                  mouseCursorPosition: global, mouseButton: .left) else { return }
        hintWindow(event, windowInfo: window)
        post(event, pid: pid)
    }

    func click(pid: pid_t, at global: CGPoint, window: WinInfo,
               button: CGMouseButton, count: Int, modifiers: CGEventFlags) {
        let downType: CGEventType
        let upType: CGEventType
        switch button {
        case .right: downType = .rightMouseDown; upType = .rightMouseUp
        case .center: downType = .otherMouseDown; upType = .otherMouseUp
        default: downType = .leftMouseDown; upType = .leftMouseUp
        }
        for press in 1...max(1, count) {
            if let down = CGEvent(mouseEventSource: nil, mouseType: downType,
                                  mouseCursorPosition: global, mouseButton: button) {
                down.flags = modifiers
                down.setIntegerValueField(.mouseEventClickState, value: Int64(press))
                hintWindow(down, windowInfo: window)
                post(down, pid: pid)
            }
            usleep(12_000)
            if let up = CGEvent(mouseEventSource: nil, mouseType: upType,
                                mouseCursorPosition: global, mouseButton: button) {
                up.flags = modifiers
                up.setIntegerValueField(.mouseEventClickState, value: Int64(press))
                hintWindow(up, windowInfo: window)
                post(up, pid: pid)
            }
            usleep(45_000)
        }
    }

    func drag(pid: pid_t, from: CGPoint, to: CGPoint, window: WinInfo,
              durationMs: Int, modifiers: CGEventFlags) {
        let steps = max(2, min(120, durationMs / 12))
        guard let down = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown,
                                 mouseCursorPosition: from, mouseButton: .left) else { return }
        down.flags = modifiers
        down.setIntegerValueField(.mouseEventClickState, value: 1)
        hintWindow(down, windowInfo: window)
        post(down, pid: pid)

        for step in 1...steps {
            let t = CGFloat(step) / CGFloat(steps)
            let point = CGPoint(
                x: from.x + (to.x - from.x) * t,
                y: from.y + (to.y - from.y) * t
            )
            if let move = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDragged,
                                  mouseCursorPosition: point, mouseButton: .left) {
                move.flags = modifiers
                hintWindow(move, windowInfo: window)
                post(move, pid: pid)
            }
            usleep(useconds_t(max(1, durationMs / steps) * 1000))
        }

        if let up = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp,
                            mouseCursorPosition: to, mouseButton: .left) {
            up.flags = modifiers
            hintWindow(up, windowInfo: window)
            post(up, pid: pid)
        }
    }

    func scroll(pid: pid_t, at global: CGPoint, window: WinInfo,
                deltaX: Int32, deltaY: Int32, modifiers: CGEventFlags) {
        if let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                              mouseCursorPosition: global, mouseButton: .left) {
            hintWindow(move, windowInfo: window)
            post(move, pid: pid)
        }
        guard let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel,
                                  wheelCount: 2, wheel1: deltaY, wheel2: deltaX, wheel3: 0) else { return }
        event.flags = modifiers
        event.location = global
        hintWindow(event, windowInfo: window)
        post(event, pid: pid)
    }

    /// Send a chord to one process. Modifier key-downs and key-ups bracket the key.
    func pressKey(pid: pid_t, chord: String) -> Bool {
        guard let parsed = parseChord(chord) else { return false }
        let flags = parsed.flags
        let key = parsed.key

        let modifierKeys: [(CGEventFlags, CGKeyCode)] = [
            (.maskControl, 59), (.maskAlternate, 58), (.maskShift, 56), (.maskCommand, 55),
        ]

        var downEvents: [CGEvent] = []
        for (flag, code) in modifierKeys where flags.contains(flag) {
            if let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true) {
                e.flags = flags
                downEvents.append(e)
            }
        }

        // Unguarded key event: flags already carry the modifiers, so the target
        // sees cmd+t exactly once.
        if let keyDown = CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: true) {
            keyDown.flags = flags
            if let chars = chordCharacters(key: key, flags: flags), !chars.isEmpty {
                var utf16 = Array(chars.utf16)
                keyDown.keyboardSetUnicodeString(stringLength: utf16.count, unicodeString: &utf16)
            }
            downEvents.append(keyDown)
        }
        if let keyUp = CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: false) {
            keyUp.flags = flags
            downEvents.append(keyUp)
        }
        for (flag, code) in modifierKeys.reversed() where flags.contains(flag) {
            if let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) {
                e.flags = flags
                downEvents.append(e)
            }
        }

        for event in downEvents {
            post(event, pid: pid)
            usleep(6_000)
        }
        return true
    }

    /// Best-effort textual character for a key press so apps that read characters
    /// rather than key codes behave correctly.
    private func chordCharacters(key: CGKeyCode, flags: CGEventFlags) -> String? {
        guard let name = keyCodeTable.first(where: { $0.value == key })?.key else { return nil }
        let shift = flags.contains(.maskShift)
        switch name {
        case "space": return " "
        case "return": return "\r"
        case "tab": return "\t"
        case "delete": return "\u{7f}"
        case "escape": return "\u{1b}"
        case "left": return "\u{f702}"
        case "right": return "\u{f703}"
        case "up": return "\u{f700}"
        case "down": return "\u{f701}"
        case "home": return "\u{f729}"
        case "end": return "\u{f72b}"
        case "pageup": return "\u{f72c}"
        case "pagedown": return "\u{f72d}"
        case "forwarddelete": return "\u{f728}"
        default: break
        }
        guard name.count == 1 else { return nil }
        if name >= "a" && name <= "z" { return shift ? name.uppercased() : name }
        if name >= "0" && name <= "9" {
            let shifted: [Character: Character] = ["1": "!", "2": "@", "3": "#", "4": "$", "5": "%",
                                                   "6": "^", "7": "&", "8": "*", "9": "(", "0": ")"]
            if shift, let c = shifted[Character(name)] { return String(c) }
            return name
        }
        let symbols: [String: (plain: String, shifted: String)] = [
            "minus": ("-", "_"), "equal": ("=", "+"), "leftbracket": ("[", "{"),
            "rightbracket": ("]", "}"), "backslash": ("\\", "|"), "semicolon": (";", ":"),
            "quote": ("'", "\""), "comma": (",", "<"), "period": (".", ">"),
            "slash": ("/", "?"), "grave": ("`", "~"),
        ]
        if let pair = symbols[name] { return shift ? pair.shifted : pair.plain }
        return nil
    }

    /// Insert text through Unicode key events. Uses one event pair per grapheme
    /// cluster so apps that key off characters still see them in order.
    func typeText(pid: pid_t, text: String, intervalMs: Int) -> Int {
        var sent = 0
        for scalarCluster in text {
            guard let down = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true),
                  let up = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false) else { continue }
            var utf16 = Array(String(scalarCluster).utf16)
            down.keyboardSetUnicodeString(stringLength: utf16.count, unicodeString: &utf16)
            up.keyboardSetUnicodeString(stringLength: utf16.count, unicodeString: &utf16)
            post(down, pid: pid)
            usleep(useconds_t(max(0, intervalMs) * 1000))
            post(up, pid: pid)
            if intervalMs > 0 { usleep(useconds_t(intervalMs * 1000)) }
            sent += 1
        }
        return sent
    }

    func holdKey(pid: pid_t, chord: String, down: Bool) -> Bool {
        guard let parsed = parseChord(chord) else { return false }
        guard let event = CGEvent(keyboardEventSource: nil, virtualKey: parsed.key, keyDown: down) else { return false }
        event.flags = parsed.flags
        post(event, pid: pid)
        return true
    }
}

#endif  // os(macOS)
