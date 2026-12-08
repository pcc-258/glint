#if os(macOS)
import Cocoa
import QuartzCore

/// The "this app is being operated" badge.
///
/// One small capsule is drawn at the top-left of every window the agent is
/// currently working on, the same way a screen-recording or remote-control
/// indicator works: unmistakable, always visible, and impossible to mistake for
/// part of the app itself.
///
/// It lives in its own click-through, non-activating panel that tracks the target
/// window's frame, so it follows moves and resizes without cooperation from the
/// app, and it never intercepts a click.
final class ActivityBadge {
    static let shared = ActivityBadge()

    private var panels: [Int: NSPanel] = [:]
    private var labels: [Int: CATextLayer] = [:]
    private var capsules: [Int: CALayer] = [:]
    private var lastActivity: [Int: Date] = [:]
    private var trackTimer: Timer?
    private let badgeHeight: CGFloat = 22
    private let inset: CGFloat = 8
    /// How long a badge lingers after the last action on that window. Long enough
    /// to stay visible across a multi-step task, short enough that a window is
    /// never left looking "occupied" once the agent has moved on.
    private let idleTimeout: TimeInterval = 8

    private var accent: NSColor { return NSColor(calibratedRed: 0.10, green: 0.45, blue: 0.98, alpha: 1) }

    /// Width needed for one status string, so the capsule never clips the label.
    private func badgeWidth(for status: String) -> CGFloat {
        let font = CTFontCreateWithName("PingFangSC-Semibold" as CFString, 10.5, nil)
        let attributes: [NSAttributedString.Key: Any] = [.font: font]
        let measured = (status as NSString).size(withAttributes: attributes).width
        return max(88, ceil(measured) + 21 + 14)
    }

    /// Attach (or refresh) the badge on one window.
    func show(window: WinInfo, status: String = "Glint 正在操作") {
        DispatchQueue.main.async {
            let panel = self.panel(for: window.windowId)
            self.lastActivity[window.windowId] = Date()
            self.resize(windowId: window.windowId, to: status)
            panel.alphaValue = 1
            self.position(panel: panel, window: window)
            panel.orderFrontRegardless()
            self.ensureTracking()
        }
    }

    /// Fit the capsule to the current status text.
    private func resize(windowId: Int, to status: String) {
        guard let label = labels[windowId], let capsule = capsules[windowId],
              let panel = panels[windowId] else { return }
        let width = badgeWidth(for: status)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        label.string = status
        label.frame = CGRect(x: 21, y: 4, width: width - 27, height: 15)
        capsule.frame = CGRect(origin: .zero, size: CGSize(width: width, height: badgeHeight))
        panel.setContentSize(CGSize(width: width, height: badgeHeight))
        CATransaction.commit()
    }

    /// Remove the badge from one window.
    func hide(windowId: Int) {
        DispatchQueue.main.async {
            self.panels[windowId]?.orderOut(nil)
            if self.panels.values.allSatisfy({ !$0.isVisible }) { self.stopTracking() }
        }
    }

    func hideAll() {
        DispatchQueue.main.async {
            for panel in self.panels.values { panel.orderOut(nil) }
            self.lastActivity.removeAll()
            self.stopTracking()
        }
    }

    /// Which windows currently carry a visible badge, for the status tool.
    func activeWindowIds() -> [Int] {
        return panels.filter { $0.value.isVisible }.keys.sorted()
    }

    // MARK: Panel construction

    private func panel(for windowId: Int) -> NSPanel {
        if let existing = panels[windowId] { return existing }

        let initialWidth = badgeWidth(for: "Glint 正在操作")
        let panel = NSPanel(
            contentRect: CGRect(origin: .zero, size: CGSize(width: initialWidth, height: badgeHeight)),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        // Above the app's own chrome but below menus and alerts, so it can sit on
        // a title bar without covering anything the human must read.
        panel.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.floatingWindow)) + 30)
        panel.ignoresMouseEvents = true
        panel.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle, .fullScreenAuxiliary]
        panel.animationBehavior = .none
        panel.isReleasedWhenClosed = false
        panel.setAccessibilityHidden(true)

        let host = FlippedView(frame: CGRect(origin: .zero, size: CGSize(width: initialWidth, height: badgeHeight)))
        host.wantsLayer = true
        host.layer?.backgroundColor = NSColor.clear.cgColor
        panel.contentView = host

        // Capsule background.
        let capsule = CALayer()
        capsule.frame = CGRect(origin: .zero, size: CGSize(width: initialWidth, height: badgeHeight))
        capsule.cornerRadius = badgeHeight / 2
        capsule.backgroundColor = accent.withAlphaComponent(0.96).cgColor
        capsule.shadowColor = NSColor.black.cgColor
        capsule.shadowOpacity = 0.28
        capsule.shadowRadius = 3
        capsule.shadowOffset = CGSize(width: 0, height: -1)
        capsule.contentsScale = 2
        host.layer?.addSublayer(capsule)

        // Pulsing dot, so a still screenshot still reads as "live".
        let dot = CALayer()
        dot.frame = CGRect(x: 8, y: (badgeHeight - 7) / 2, width: 7, height: 7)
        dot.cornerRadius = 3.5
        dot.backgroundColor = NSColor.white.cgColor
        capsule.addSublayer(dot)
        let pulse = CABasicAnimation(keyPath: "opacity")
        pulse.fromValue = 1.0
        pulse.toValue = 0.25
        pulse.duration = 0.9
        pulse.autoreverses = true
        pulse.repeatCount = .infinity
        dot.add(pulse, forKey: "pulse")

        // Label.
        let label = CATextLayer()
        label.string = "Glint 正在操作"
        label.font = CTFontCreateWithName("PingFangSC-Semibold" as CFString, 10.5, nil)
        label.fontSize = 10.5
        label.foregroundColor = NSColor.white.cgColor
        label.alignmentMode = .left
        label.contentsScale = 2
        label.frame = CGRect(x: 21, y: 4, width: initialWidth - 27, height: 15)
        capsule.addSublayer(label)

        panels[windowId] = panel
        labels[windowId] = label
        capsules[windowId] = capsule
        return panel
    }

    private func position(panel: NSPanel, window: WinInfo) {
        let frame = window.bounds
        // Sit just inside the window's top-left corner, over its title bar.
        let targetTG = CGPoint(x: frame.minX + inset, y: frame.minY + inset)
        panel.setFrameOrigin(
            CGPoint(x: targetTG.x, y: tgToCocoaY(targetTG.y) - badgeHeight)
        )
    }

    // MARK: Tracking

    /// Keep badges glued to their windows as the user moves or resizes them.
    private func ensureTracking() {
        guard trackTimer == nil else { return }
        trackTimer = Timer.scheduledTimer(withTimeInterval: 0.35, repeats: true) { [weak self] _ in
            guard let self = self else { return }
            for (windowId, panel) in self.panels where panel.isVisible {
                guard let window = findWindow(windowId: windowId) else {
                    // The window closed: the badge must never linger on the desktop.
                    panel.orderOut(nil)
                    self.lastActivity.removeValue(forKey: windowId)
                    continue
                }

                // Fade out after the agent stops acting on this window, so a badge
                // always means "right now" rather than "at some point earlier".
                if let last = self.lastActivity[windowId],
                   Date().timeIntervalSince(last) > self.idleTimeout {
                    self.fadeOut(panel: panel, windowId: windowId)
                    continue
                }

                let target = CGPoint(x: window.bounds.minX + self.inset, y: window.bounds.minY + self.inset)
                let origin = CGPoint(x: target.x, y: tgToCocoaY(target.y) - self.badgeHeight)
                if hypot(panel.frame.origin.x - origin.x, panel.frame.origin.y - origin.y) > 0.5 {
                    panel.setFrameOrigin(origin)
                }
            }
        }
    }

    private func stopTracking() {
        trackTimer?.invalidate()
        trackTimer = nil
    }

    /// Animate a badge away, then stop showing it.
    private func fadeOut(panel: NSPanel, windowId: Int) {
        guard panel.alphaValue > 0 else {
            panel.orderOut(nil)
            lastActivity.removeValue(forKey: windowId)
            return
        }
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = 0.45
            panel.animator().alphaValue = 0
        }, completionHandler: {
            panel.orderOut(nil)
            panel.alphaValue = 1
            self.lastActivity.removeValue(forKey: windowId)
        })
    }
}

#endif  // os(macOS)
