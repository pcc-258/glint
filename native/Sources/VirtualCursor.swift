#if os(macOS)
import Cocoa
import QuartzCore

/// A view whose coordinate system has its origin at the top-left, matching the
/// top-left global space that windows, accessibility frames and screenshots use.
final class FlippedView: NSView {
    override var isFlipped: Bool { return true }
}

/// The agent's pointer.
///
/// The appearance is a swappable theme (`CursorTheme`), not a hard-coded shape:
/// users can pick a built-in or point at their own PNG through the settings and
/// `glint_cursor_theme` tool, and the change applies live.
///
/// The pointer lives in a borderless, non-activating, click-through panel that
/// ignores mouse events, joins every Space, and never becomes key or main.
final class VirtualCursor {
    static let shared = VirtualCursor()

    private var panel: NSPanel?
    private var glyphHost: CALayer?
    private var rippleLayer: CAShapeLayer?
    private var chipLayer: CALayer?
    private var chipText: CATextLayer?

    private var currentTG = CGPoint(x: 100, y: 100)
    private var enabled = true
    private var theme: CursorTheme = CursorPreferences.shared.resolved()

    private let chipName = "Glint"
    private let chipHeight: CGFloat = 16
    private var chipWidth: CGFloat { return 42 }
    private let panelMargin: CGFloat = 64

    private var panelSize: CGSize {
        return CGSize(width: theme.size.width + panelMargin, height: theme.size.height + panelMargin)
    }

    private init() {}

    // MARK: Panel

    private func ensurePanel() {
        if panel != nil { return }

        let panel = NSPanel(
            contentRect: CGRect(origin: .zero, size: panelSize),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.floatingWindow)) + 40)
        panel.ignoresMouseEvents = true
        panel.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle, .fullScreenAuxiliary]
        panel.animationBehavior = .none
        panel.isReleasedWhenClosed = false
        panel.setAccessibilityElement(false)
        panel.setAccessibilityHidden(true)

        let host = FlippedView(frame: CGRect(origin: .zero, size: panelSize))
        host.wantsLayer = true
        host.layer?.backgroundColor = NSColor.clear.cgColor
        panel.contentView = host

        let root = CALayer()
        root.frame = host.bounds
        root.anchorPoint = CGPoint(x: 0, y: 0)
        root.position = .zero
        host.layer?.addSublayer(root)

        let glyphHost = CALayer()
        glyphHost.anchorPoint = CGPoint(x: 0, y: 0)
        glyphHost.position = .zero
        root.addSublayer(glyphHost)
        self.glyphHost = glyphHost

        root.addSublayer(buildRipple())
        root.addSublayer(buildChip())

        self.panel = panel
        rebuildGlyph()
        panel.setFrameOrigin(panelOrigin(forTG: currentTG))
        panel.orderFrontRegardless()
    }

    /// Replace the glyph with the current theme's rendering.
    private func rebuildGlyph() {
        guard let glyphHost = glyphHost else { return }
        glyphHost.sublayers?.forEach { $0.removeFromSuperlayer() }

        // Position the glyph so its hotspot lands on the layer origin, which is
        // the exact point the agent is acting on.
        let size = theme.size
        let offsetX = -size.width * theme.hotspot.x
        let offsetY = -size.height * theme.hotspot.y
        let glyph = makeCursorGlyph(theme: theme)
        glyph.position = CGPoint(x: offsetX, y: offsetY)
        glyphHost.addSublayer(glyph)

        // Keep the ripple centred on the hotspot.
        rippleLayer?.position = CGPoint(x: offsetX + size.width * theme.hotspot.x,
                                       y: offsetY + size.height * theme.hotspot.y)
        rippleLayer?.path = CGPath(ellipseIn: CGRect(x: -11, y: -11, width: 22, height: 22), transform: nil)

        // Chip sits just below-right of the tip.
        chipLayer?.isHidden = !theme.showsLabel
        if let chip = chipLayer {
            chip.frame = CGRect(x: size.width * (1 - theme.hotspot.x) - 2,
                                y: size.height * (1 - theme.hotspot.y) - 4,
                                width: chipWidth, height: chipHeight)
        }
        chipText?.frame = CGRect(x: 0, y: 2, width: chipWidth, height: 13)
    }

    private func buildRipple() -> CAShapeLayer {
        let ripple = CAShapeLayer()
        ripple.path = CGPath(ellipseIn: CGRect(x: -11, y: -11, width: 22, height: 22), transform: nil)
        ripple.fillColor = NSColor.clear.cgColor
        ripple.strokeColor = NSColor.white.cgColor
        ripple.lineWidth = 2.2
        ripple.opacity = 0
        ripple.contentsScale = 2
        ripple.shadowColor = NSColor.black.cgColor
        ripple.shadowOpacity = 0.5
        ripple.shadowRadius = 1.5
        rippleLayer = ripple
        return ripple
    }

    private func buildChip() -> CALayer {
        let chip = CALayer()
        chip.frame = CGRect(x: 0, y: 0, width: chipWidth, height: chipHeight)
        chip.cornerRadius = chipHeight / 2
        chip.backgroundColor = NSColor(calibratedWhite: 0.08, alpha: 0.92).cgColor
        chip.borderColor = NSColor.white.withAlphaComponent(0.28).cgColor
        chip.borderWidth = 1
        chip.contentsScale = 2
        chip.shadowColor = NSColor.black.cgColor
        chip.shadowOpacity = 0.3
        chip.shadowRadius = 2
        chip.shadowOffset = CGSize(width: 0, height: 1)

        let text = CATextLayer()
        text.string = chipName
        text.font = CTFontCreateWithName("SFProText-Semibold" as CFString, 9.5, nil)
        text.fontSize = 9.5
        text.foregroundColor = NSColor.white.cgColor
        text.alignmentMode = .center
        text.contentsScale = 2
        text.frame = CGRect(x: 0, y: 2, width: chipWidth, height: 13)
        chip.addSublayer(text)

        chipLayer = chip
        chipText = text
        return chip
    }

    // MARK: Geometry

    private func panelOrigin(forTG point: CGPoint) -> CGPoint {
        return CGPoint(x: point.x, y: tgToCocoaY(point.y) - panelSize.height)
    }

    // MARK: Theme

    /// Swap the cursor appearance live. Rebuilds the panel in place so its size
    /// can grow for a larger glyph without the old window lingering.
    ///
    /// Applied synchronously on the main thread: callers read back the active
    /// theme immediately, and a deferred update would make the setting lie.
    func applyTheme(_ newTheme: CursorTheme) {
        let apply = {
            let sizeChanged = newTheme.size != self.theme.size
            self.theme = newTheme
            if sizeChanged, let panel = self.panel {
                panel.setContentSize(self.panelSize)
                if let host = panel.contentView {
                    host.frame = CGRect(origin: .zero, size: self.panelSize)
                    host.layer?.sublayers?.forEach { $0.frame = host.bounds }
                }
            }
            self.rebuildGlyph()
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            self.panel?.setFrameOrigin(self.panelOrigin(forTG: self.currentTG))
            CATransaction.commit()
        }
        if Thread.isMainThread {
            apply()
        } else {
            DispatchQueue.main.sync(execute: apply)
        }
    }

    func currentTheme() -> CursorTheme {
        return theme
    }

    // MARK: Public

    var isEnabled: Bool { return enabled }
    var positionTG: CGPoint { return currentTG }

    func setEnabled(_ value: Bool) {
        enabled = value
        DispatchQueue.main.async {
            if value {
                self.ensurePanel()
                self.panel?.orderFrontRegardless()
            } else {
                self.panel?.orderOut(nil)
            }
        }
    }

    func triggerRipple(button: String) {
        guard enabled else { return }
        DispatchQueue.main.async { self.playClick(button: button) }
    }

    func jump(toTG point: CGPoint) {
        currentTG = point
        guard enabled else { return }
        DispatchQueue.main.async {
            self.ensurePanel()
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            self.panel?.setFrameOrigin(self.panelOrigin(forTG: point))
            CATransaction.commit()
        }
    }

    func move(toTG point: CGPoint, durationMs: Int, click: Bool, button: String) async {
        let from = currentTG
        currentTG = point
        guard enabled else { return }

        if durationMs <= 0 {
            jump(toTG: point)
            if click { triggerRipple(button: button) }
            return
        }

        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            DispatchQueue.main.async {
                self.ensurePanel()
                guard self.panel != nil else { continuation.resume(); return }
                let steps = max(8, min(44, durationMs / 8))
                let interval = Double(durationMs) / 1000.0 / Double(steps)
                let fromOrigin = self.panelOrigin(forTG: from)
                let toOrigin = self.panelOrigin(forTG: point)
                var step = 0

                func advance() {
                    step += 1
                    let t = Double(step) / Double(steps)
                    let eased = t < 0.5
                        ? 4 * t * t * t
                        : 1 - pow(-2 * t + 2, 3) / 2
                    let origin = CGPoint(
                        x: fromOrigin.x + (toOrigin.x - fromOrigin.x) * CGFloat(eased),
                        y: fromOrigin.y + (toOrigin.y - fromOrigin.y) * CGFloat(eased)
                    )
                    CATransaction.begin()
                    CATransaction.setDisableActions(true)
                    self.panel?.setFrameOrigin(origin)
                    CATransaction.commit()
                    if step >= steps {
                        if click { self.playClick(button: button) }
                        continuation.resume()
                    } else {
                        DispatchQueue.main.asyncAfter(deadline: .now() + interval) { advance() }
                    }
                }
                advance()
            }
        }
    }

    private func playClick(button: String) {
        guard let ripple = rippleLayer else { return }
        switch button {
        case "right": ripple.strokeColor = NSColor.systemOrange.cgColor
        case "middle": ripple.strokeColor = NSColor.systemPurple.cgColor
        default: ripple.strokeColor = NSColor.white.cgColor
        }

        let scale = CABasicAnimation(keyPath: "transform.scale")
        scale.fromValue = 0.3
        scale.toValue = 2.0
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = 1.0
        fade.toValue = 0.0
        let group = CAAnimationGroup()
        group.animations = [scale, fade]
        group.duration = 0.34
        group.timingFunction = CAMediaTimingFunction(name: .easeOut)
        ripple.add(group, forKey: "click")
    }

    /// Swap the chip text briefly to name the current action, then restore it.
    func flash(status: String) {
        guard enabled, theme.showsLabel else { return }
        DispatchQueue.main.async {
            guard let chip = self.chipLayer, let text = self.chipText else { return }
            let font = CTFontCreateWithName("SFProText-Semibold" as CFString, 9.5, nil)
            let attributes: [NSAttributedString.Key: Any] = [.font: font]
            let measured = (status as NSString).size(withAttributes: attributes).width
            let width = max(self.chipWidth, ceil(measured) + 16)
            let origin = chip.frame.origin

            CATransaction.begin()
            CATransaction.setDisableActions(true)
            text.string = status
            chip.frame = CGRect(x: origin.x, y: origin.y, width: width, height: self.chipHeight)
            text.frame = CGRect(x: 0, y: 2, width: width, height: 13)
            CATransaction.commit()

            DispatchQueue.main.asyncAfter(deadline: .now() + 1.1) {
                CATransaction.begin()
                CATransaction.setDisableActions(true)
                text.string = self.chipName
                chip.frame = CGRect(x: origin.x, y: origin.y, width: self.chipWidth, height: self.chipHeight)
                text.frame = CGRect(x: 0, y: 2, width: self.chipWidth, height: 13)
                CATransaction.commit()
            }
        }
    }
}

#endif  // os(macOS)
