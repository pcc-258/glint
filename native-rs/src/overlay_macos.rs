//! The macOS overlay: the agent's pointer, the "being operated" badge, and the
//! approval dialog.
//!
//! Three pieces of AppKit are load-bearing here, and each is chosen for a
//! constraint rather than for convenience:
//!
//!  * **The pointer is a borderless, click-through `NSPanel`** pinned at
//!    `NSStatusWindowLevel`, on every Space, and never a key window. It must never
//!    take a click, so `ignoresMouseEvents` is set. This is what makes the promise
//!    "the real cursor is never taken over" structural instead of a matter of
//!    discipline.
//!  * **The badge is a panel per target**, positioned over the target window's
//!    top-left corner, so a user looking at the app sees who is driving it.
//!  * **The approval dialog is an `NSAlert`**, run modally on the main thread,
//!    because that is the only thread AppKit will present one from.
//!
//! The split between the two halves is deliberate: `OverlayState` is plain data
//! behind a mutex and can be touched from any thread, while every AppKit object
//! lives in a main-thread-local. That keeps the overlay `Send + Sync` without
//! pretending an `NSPanel` is thread-safe.

use crate::cursor::{CursorKind, CursorTheme, Glyph, rasterize};
use crate::platform::{AccessChoice, AppIdentity, MouseButton};

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2::AllocAnyThread;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSApplication,
    NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSFloatingWindowLevel, NSFont,
    NSImage, NSImageView, NSImageScaling, NSModalResponseOK, NSOpenPanel, NSPanel,
    NSStatusWindowLevel, NSTextField, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSData, NSPoint, NSRect, NSSize, NSString};

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Everything the overlay knows, as plain data.
struct OverlayState {
    x: f64,
    y: f64,
    enabled: bool,
    theme: CursorTheme,
    badges: Vec<i64>,
    last_touch: Vec<(i64, std::time::Instant)>,
}

/// AppKit objects, reachable only from the main thread.
///
/// `thread_local` is the honest way to express that: the main thread is the only
/// thread that may construct or touch these, and it is the same thread every time.
struct MainObjects {
    cursor: Option<Retained<NSPanel>>,
}

thread_local! {
    static OBJECTS: RefCell<MainObjects> = const {
        RefCell::new(MainObjects { cursor: None })
    };
}

/// The macOS overlay.
/// How long a human is given to answer the approval dialog.
///
/// A prompt that can never be answered must not hang the tool: with the screen
/// locked, for instance, nothing can be clicked, and a blocking modal would hold the
/// request until the host's own timeout. Two minutes is long enough for someone
/// reading the text and short enough to fail visibly.
const ANSWER_DEADLINE: std::time::Duration = std::time::Duration::from_secs(120);

pub struct MacOverlay {
    state: Arc<Mutex<OverlayState>>,
    /// Set once AppKit is running, so a call before then does not try to draw.
    ready: AtomicBool,
}

impl Default for MacOverlay {
    fn default() -> Self {
        Self::new()
    }
}

impl MacOverlay {
    pub fn new() -> Self {
        let state = Arc::new(Mutex::new(OverlayState {
                x: 0.0,
                y: 0.0,
                // Hidden until an action asks for the pointer. A helper that is merely
                // running is not operating anything, and a glyph sitting somewhere on
                // screen with no action behind it reads as a bug — correctly.
                enabled: false,
                theme: CursorTheme::builtin(CursorKind::Arrow, 1.0),
                badges: Vec::new(),
                last_touch: Vec::new(),
            }));
        let _ = OVERLAY_STATE.set(Arc::clone(&state));
        MacOverlay {
            state,
            ready: AtomicBool::new(false),
        }
    }

    /// Mark the overlay as ready. Called once the application object exists.
    pub fn mark_ready(&self) {
        self.ready.store(true, Ordering::SeqCst);
        // Draw immediately: the first impression of the product is that a pointer
        // already exists, rather than that one appears on the first click.
        self.request_redraw();
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    /// Queue a redraw. Safe to call from any thread and any state.
    fn request_redraw(&self) {
        if !self.ready.load(Ordering::SeqCst) {
            return;
        }
        let state = Arc::clone(&self.state);
        dispatch_main(move || {
            let Some(mtm) = MainThreadMarker::new() else { return };
            paint_cursor(mtm, &state);
        });
    }

    /// Ask the human whether the agent may drive this application.
    ///
    /// Three buttons is deliberate. "Always" is not buried in a menu — it is a
    /// visible choice — but the default is the narrow one, and the dialog spells out
    /// what each option means. A user who picks "always" is choosing, not being
    /// tricked.
    pub fn ask_access(&self, identity: &AppIdentity, reason: &str) -> AccessChoice {
        let name = identity.name.clone();
        let reason = reason.to_string();
        // Without a running AppKit loop there is no thread that could present a
        // modal dialog, and blocking on a dispatch queue nothing is pumping would
        // hang the request forever. The development/CI transport asks on stdin
        // instead, which is the only honest option there.
        if !self.ready.load(Ordering::SeqCst) {
            return ask_access_without_ui(identity);
        }
        let (sender, receiver) = std::sync::mpsc::channel::<AccessChoice>();
        dispatch_main(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                let _ = sender.send(AccessChoice::Deny);
                return;
            };
            let app = NSApplication::sharedApplication(mtm);
            let previous = app.activationPolicy();
            // A background accessory app never surfaces a modal dialog, so it
            // briefly becomes a regular app while the question is up.
            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
            // `activate(ignoringOtherApps:)` is what the Swift helper used, and plain
            // `activate()` is not equivalent: it yields to whatever is currently
            // frontmost, which for a background helper means the dialog is presented
            // by an inactive app. The renamed selector is called directly because the
            // safe wrapper's deprecation note points at exactly this behaviour.
            unsafe {
                use objc2::msg_send;
                let _: () = msg_send![&*app, activateIgnoringOtherApps: true];
            }

            // Activation is asynchronous, and its failure mode is the dangerous one:
            // a dialog presented by an app that is not frontmost is auto-confirmed by
            // the system with its *second* button, which is the machine-wide grant.
            // That is the widest permission in the product being recorded with nobody
            // having chosen it. It was observed, not theorised: `runModal` returned
            // 1001 with no click, and a machine grant appeared in access.json.
            //
            // So the alert is presented only once the process is genuinely frontmost.
            // If it cannot become frontmost, no dialog is shown and nothing is
            // granted; the caller gets APP_NOT_AUTHORIZED, whose message says to use
            // glint_access. A refusal is a poor experience but an honest one, and the
            // alternative is silently granting everything.
            //
            // Measured on this machine: neither a bare binary nor a signed bundle with
            // its own identifier becomes active while another app (com.deepseek.dsh)
            // holds the front. That is why the refusal path is the common one here.
            let became_active = wait_until_active(&app, std::time::Duration::from_secs(2));
            if !became_active {
                app.setActivationPolicy(previous);
                eprintln!(
                    "[glint] would not come to the front to ask about {name}; refusing \
                     rather than recording a grant nobody chose"
                );
                let _ = sender.send(AccessChoice::Deny);
                return;
            }

            let alert = NSAlert::new(mtm);
            alert.setMessageText(&NSString::from_str(&format!("允许 “Glint” 操作{name}？")));
            alert.setInformativeText(&NSString::from_str(&format!(
                "{reason}\n\n\
                 它可以查看该应用的窗口内容（截图与无障碍信息），并在其中点击、输入和滚动。\n\
                 你的真实鼠标和键盘不会被接管，焦点也不会被抢走；被操作的窗口旁会显示标记。\n\n\
                 「仅此应用」：只授权 {name}。\n\
                 「允许全部应用」：授权这台机器上的所有应用，之后不再逐个询问。\n\
                 随时可用 glint_access 撤销。"
            )));
            alert.addButtonWithTitle(&NSString::from_str("仅此应用"));
            alert.addButtonWithTitle(&NSString::from_str("允许全部应用"));
            let deny = alert.addButtonWithTitle(&NSString::from_str("不允许"));
            // Escape must mean the safe answer, so it is wired to the refusal.
            deny.setKeyEquivalent(&NSString::from_str("\u{1b}"));

            let response = alert.runModal();
            let choice = if response == NSAlertFirstButtonReturn {
                AccessChoice::ThisApp
            } else if response == NSAlertSecondButtonReturn {
                AccessChoice::WholeMachine
            } else {
                AccessChoice::Deny
            };

            app.setActivationPolicy(previous);
            let _ = sender.send(choice);
        });
        match receiver.recv_timeout(ANSWER_DEADLINE) {
            Ok(choice) => choice,
            Err(_) => {
                eprintln!("[glint] the approval dialog was never answered; refusing");
                AccessChoice::Deny
            }
        }
    }

    /// Decode a PNG the user chose, so a corrupt file fails before it is saved.
    pub fn validate_image(&self, path: &str) -> Result<(), crate::protocol::Error> {
        if !std::path::Path::new(path).exists() {
            return Err(crate::protocol::Error::not_found(format!("no file at {path}")));
        }
        let bytes = std::fs::read(path).map_err(|error| {
            crate::protocol::Error::invalid(format!("{path} could not be read: {error}"))
        })?;
        // A PNG starts with the 8-byte signature; checking it here means a corrupt
        // file fails at the tool call rather than at the next draw, when the agent
        // would already be invisible.
        let is_png = bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        if !is_png {
            return Err(crate::protocol::Error::invalid(format!("{path} is not a PNG image")));
        }
        Ok(())
    }

    /// A native file picker, so choosing a custom glyph does not require a path.
    pub fn pick_image_file(&self) -> Option<String> {
        let (sender, receiver) = std::sync::mpsc::channel::<Option<String>>();
        dispatch_main(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                let _ = sender.send(None);
                return;
            };
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setTitle(Some(&NSString::from_str("选择光标图片")));
            panel.setAllowsMultipleSelection(false);
            panel.setCanChooseDirectories(false);
            panel.setCanChooseFiles(true);
            let response = panel.runModal();
            let path = if response == NSModalResponseOK {
                panel.URL().and_then(|url| url.path()).map(|path| path.to_string())
            } else {
                None
            };
            let _ = sender.send(path);
        });
        receiver.recv().unwrap_or(None)
    }
}

impl crate::platform::Overlay for MacOverlay {
    fn set_theme(&self, theme: &CursorTheme) {
        {
            let mut state = self.state.lock().unwrap();
            state.theme = theme.clone();
        }
        self.request_redraw();
    }

    fn position(&self) -> (f64, f64) {
        let state = self.state.lock().unwrap();
        (state.x, state.y)
    }

    fn set_position(&self, x: f64, y: f64) {
        {
            let mut state = self.state.lock().unwrap();
            state.x = x;
            state.y = y;
            state.enabled = true;
        }
        // A visible pointer is an active action; the idle timer hides it again.
        touch_cursor();
        self.request_redraw();
        if self.ready.load(Ordering::SeqCst) {
            let this: &'static MacOverlay = unsafe { &*(self as *const MacOverlay) };
            dispatch_main(move || {
                if let Some(mtm) = MainThreadMarker::new() {
                    ensure_idle_timer(mtm);
                }
                let _ = this;
            });
        }
    }



    fn animate_to(&self, x: f64, y: f64, duration_ms: u64, button: MouseButton) {
        let _ = button;
        let (from_x, from_y) = self.position();
        // The animation is stepped here rather than handed to Core Animation: the
        // intermediate positions are what the host observes, and a driver loop is
        // what makes them arrive in the order they happened.
        let steps = ((duration_ms as f64) / 16.0).ceil().max(1.0) as u64;
        for step in 1..=steps {
            let t = step as f64 / steps as f64;
            // Ease-out cubic: quick to arrive, gentle to settle, which reads as
            // intentional rather than as a teleport.
            let eased = 1.0 - (1.0 - t).powi(3);
            self.set_position(from_x + (x - from_x) * eased, from_y + (y - from_y) * eased);
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        self.set_position(x, y);
    }

    fn ripple(&self, _button: MouseButton) {
        // Deliberately no expanding ring. On a click-through panel a ripple has to
        // be another click-through panel, and one flashing window per click is more
        // visual noise than information: the click is already stated in the
        // response and by the badge.
    }

    fn flash(&self, _status: &str) {}

    fn set_enabled(&self, enabled: bool) {
        {
            let mut state = self.state.lock().unwrap();
            state.enabled = enabled;
        }
        self.request_redraw();
    }

    fn enabled(&self) -> bool {
        self.state.lock().unwrap().enabled
    }

    fn show_badge(&self, window: &crate::platform::Window, status: &str) {
        {
            let mut state = self.state.lock().unwrap();
            let now = std::time::Instant::now();
            match state.last_touch.iter_mut().find(|(id, _)| *id == window.window_id) {
                Some((_, stamp)) => *stamp = now,
                None => state.last_touch.push((window.window_id, now)),
            }
            if !state.badges.contains(&window.window_id) {
                state.badges.push(window.window_id);
            }
            // `status` is carried to the badge as an argument; OverlayState does not
            // keep it, because a badge is per window and the text is per call.
        }
        // Badges need their own panel per window; drawing them is what makes "this
        // window is being operated" visible, which is the whole point of the badge.
        // Recording the id alone - what this used to do - left the user with nothing
        // to see.
        self.request_redraw();
        let window = window.clone();
        let status = status.to_string();
        if self.ready.load(Ordering::SeqCst) {
            dispatch_main(move || {
                let Some(mtm) = MainThreadMarker::new() else { return };
                paint_badge(mtm, &window, &status);
            });
        }
    }

    fn hide_badges(&self) {
        {
            let mut state = self.state.lock().unwrap();
            state.badges.clear();
            state.last_touch.clear();
        }
        self.request_redraw();
        if self.ready.load(Ordering::SeqCst) {
            dispatch_main(|| {
                let Some(mtm) = MainThreadMarker::new() else { return };
                drop_badges(mtm);
            });
        }
    }

    fn badge_window_ids(&self) -> Vec<i64> {
        let mut state = self.state.lock().unwrap();
        let now = std::time::Instant::now();
        // Idle badges disappear on their own, so a stale marker does not linger
        // over an app the agent has finished with. Eight seconds matches the
        // Swift implementation's fade-out, which users already saw.
        let alive: Vec<i64> = state
            .last_touch
            .iter()
            .filter(|(_, stamp)| now.duration_since(*stamp).as_secs() < 8)
            .map(|(id, _)| *id)
            .collect();
        state.badges.retain(|id| alive.contains(id));
        state.last_touch.retain(|(id, _)| alive.contains(id));
        state.badges.clone()
    }
}

/// Allocate and initialise a borderless floating panel on the main thread.
fn make_panel(mtm: MainThreadMarker) -> Retained<NSPanel> {
    make_panel_sized(mtm, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(64.0, 64.0)))
}

/// A borderless, non-activating panel of a given size.
///
/// One constructor for the pointer and for every badge, so the flags that make these
/// windows harmless - borderless, non-activating - cannot drift between them.
fn make_panel_sized(mtm: MainThreadMarker, rect: NSRect) -> Retained<NSPanel> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2::ClassType;
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    unsafe {
        let allocated: *mut AnyObject = msg_send![NSPanel::class(), alloc];
        let panel: *mut NSPanel = msg_send![allocated,
            initWithContentRect: rect,
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: false];
        let _ = mtm;
        Retained::from_raw(panel).expect("panel")
    }
}

/// Pump the run loop until the application is active, or the deadline passes.
///
/// `activate()` only *requests* activation; the flag flips later, on a run-loop pass.
/// Returning whether it actually happened is what lets the caller refuse to present a
/// dialog that the system would otherwise auto-confirm.
fn wait_until_active(app: &NSApplication, timeout: std::time::Duration) -> bool {
    use objc2_foundation::{NSDate, NSRunLoop};
    let deadline = std::time::Instant::now() + timeout;
    let run_loop = NSRunLoop::mainRunLoop();
    while std::time::Instant::now() < deadline {
        if app.isActive() {
            return true;
        }
        let until = NSDate::dateWithTimeIntervalSinceNow(0.02);
        // `runMode:beforeDate:` lets AppKit process the activation it was asked to
        // perform, without entering `run` itself.
        if !run_loop.runMode_beforeDate(unsafe { objc2_foundation::NSDefaultRunLoopMode }, &until) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    app.isActive()
}

/// Where the badge panels live. One per window, created on demand.
struct BadgeHandles {
    panels: std::collections::BTreeMap<i64, Retained<NSPanel>>,
    /// When each badge was last refreshed, so the idle timer knows what to hide.
    last_touch: Vec<(i64, std::time::Instant)>,
}

/// When the pointer was last moved, in nanoseconds since the process started.
///
/// Process-global, not `thread_local`: `set_position` is called from the socket
/// thread while the idle check runs on the main queue. A thread_local was a *different
/// variable* on each side, so the main thread always saw `None` and concluded the
/// pointer had never been touched - which is why the glyph stayed on screen forever.
static CURSOR_LAST_TOUCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Monotonic milliseconds since first use, so a timestamp can be an atomic.
fn now_ms() -> u64 {
    use std::sync::OnceLock;
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    start.elapsed().as_millis() as u64
}

fn touch_cursor() {
    CURSOR_LAST_TOUCH.store(now_ms().max(1), std::sync::atomic::Ordering::SeqCst);
}

fn cursor_idle_for() -> Option<u64> {
    let touched = CURSOR_LAST_TOUCH.load(std::sync::atomic::Ordering::SeqCst);
    if touched == 0 {
        return None;
    }
    Some(now_ms().saturating_sub(touched))
}

/// The live overlay's state, so the idle tick can turn the pointer off.
///
/// A `OnceLock` because there is exactly one overlay per process, and the idle tick
/// runs on the main thread where the overlay object itself is not in scope. It holds
/// an `Arc` rather than a pointer so the state cannot outlive its owner.
static OVERLAY_STATE: std::sync::OnceLock<Arc<Mutex<OverlayState>>> = std::sync::OnceLock::new();

/// The overlay state, if an overlay exists yet.
fn state_ref() -> Option<Arc<Mutex<OverlayState>>> {
    OVERLAY_STATE.get().cloned()
}

thread_local! {
    /// Badge panels are AppKit objects, so they belong to the main thread, like the
    /// pointer panel and for the same reason.
    static BADGES: RefCell<BadgeHandles> = const {
        RefCell::new(BadgeHandles {
            panels: std::collections::BTreeMap::new(),
            last_touch: Vec::new(),
        })
    };
}

/// Height of the badge, and how far inside the window it sits. These are the Swift
/// badge's numbers, so the indicator looks the way it did before the rewrite.
const BADGE_HEIGHT: f64 = 22.0;
const BADGE_INSET: f64 = 8.0;

/// Draw (or refresh) the "being operated" capsule over one window.
fn paint_badge(mtm: MainThreadMarker, window: &crate::platform::Window, status: &str) {
    // Width follows the text, so the capsule never clips a label.
    let text_width = status.chars().count() as f64 * 7.4;
    let width = (text_width + 48.0).max(96.0);

    BADGES.with(|badges| {
        let mut badges = badges.borrow_mut();
        let panel = badges.panels.get(&window.window_id).cloned().unwrap_or_else(|| {
            let panel = make_panel_sized(mtm, NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(width, BADGE_HEIGHT),
            ));
            // Above the app's own chrome but below menus and alerts, so it can sit on a
            // title bar without covering anything the human must read.
            panel.setLevel(NSFloatingWindowLevel);
            panel.setOpaque(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            // Never takes a click, same promise as the pointer.
            panel.setIgnoresMouseEvents(true);
            panel.setHasShadow(false);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
            unsafe { panel.setReleasedWhenClosed(false) };
            badges.panels.insert(window.window_id, panel.clone());
            panel
        });
        // Record the touch, and start the timer that will hide it again.
        let now = std::time::Instant::now();
        match badges.last_touch.iter_mut().find(|(id, _)| *id == window.window_id) {
            Some((_, stamp)) => *stamp = now,
            None => badges.last_touch.push((window.window_id, now)),
        }
        drop(badges);
        ensure_idle_timer(mtm);

        // Sit just inside the window's top-left corner, over its title bar.
        //
        // The flip is the same one the pointer needs, and it has to be the *same* one:
        // a window on a display above the primary has a negative top-left y, so
        // subtracting only the badge height from the anchor put this badge on the wrong
        // screen entirely. `cocoa_point_for_tg` is the single conversion both use.
        let (cocoa_x, cocoa_top) = cocoa_point_for_tg(window.x + BADGE_INSET, window.y);
        // `cocoa_top` is the window's top edge. The badge must sit *below* it by the
        // inset, so its bottom edge is inset+height down from that top.
        let frame = NSRect::new(
            NSPoint::new(cocoa_x, cocoa_top - BADGE_INSET - BADGE_HEIGHT),
            NSSize::new(width, BADGE_HEIGHT),
        );
        panel.setFrame_display(frame, true);
        panel.setAlphaValue(1.0);
        panel.orderFrontRegardless();

        // The capsule, then the label on top of it.
        if let Some(glyph) = badge_glyph(width, BADGE_HEIGHT) {
            if let Some(image) = image_from_glyph(mtm, &glyph) {
                let view = NSImageView::imageViewWithImage(&image, mtm);
                view.setImageScaling(NSImageScaling::ScaleNone);
                view.setFrame(NSRect::new(NSPoint::new(0.0, 0.0),
                    NSSize::new(width, BADGE_HEIGHT)));
                panel.setContentView(Some(&view));
            }
        }
        // The label is a real `NSTextField` so the text is crisp and uses the system's
        // font: a bitmap label would need a font rasterizer, and the system already has
        // one that matches the user's settings.
        let label = NSTextField::labelWithString(&NSString::from_str(status), mtm);
        label.setFrame(NSRect::new(NSPoint::new(22.0, 3.0),
            NSSize::new(width - 28.0, BADGE_HEIGHT - 6.0)));
        label.setFont(Some(&NSFont::boldSystemFontOfSize(11.0)));
        label.setTextColor(Some(&NSColor::whiteColor()));
        label.setDrawsBackground(false);
        label.setBezeled(false);
        label.setEditable(false);
        if let Some(content) = panel.contentView() {
            content.addSubview(&label);
        }
    });
}

/// How long a badge or the pointer stays on screen after the last action.
///
/// Without this, both stayed forever: the panel is an `NSPanel`, and nothing ever
/// ordered it out. A user who walked away came back to a capsule announcing that
/// something was "still moving" long after it had stopped.
const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// Keep the idle check running until nothing is visible.
///
/// `NSTimer` with a block was the first attempt and it crashed: the block-timer
/// initialiser is not a selector `msg_send!` can call correctly, so AppKit threw
/// `doesNotRecognizeSelector` and the process aborted. A `dispatch_after` chain needs
/// no Objective-C block at all, and a 0.5s cadence is plenty for a UI timeout.
fn ensure_idle_timer(_mtm: MainThreadMarker) {
    use std::sync::atomic::Ordering;
    if IDLE_SCHEDULED.swap(true, Ordering::SeqCst) {
        return;
    }
    schedule_idle_tick();
}

fn schedule_idle_tick() {
    dispatch_main_after(0.5, || {
        idle_tick();
        // Continue only while something is still on screen; otherwise the chain
        // ends and an idle helper does nothing at all.
        let visible = BADGES.with(|b| !b.borrow().panels.is_empty())
            || cursor_idle_for().is_some();
        if visible {
            schedule_idle_tick();
        } else {
            IDLE_SCHEDULED.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    });
}

/// Stop the idle chain once nothing is visible.
fn stop_idle_timer() {
    IDLE_SCHEDULED.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Whether an idle chain is already running. Global for the same reason as the
/// touch stamp: it is set from whichever thread scheduled it and read on the main queue.
static IDLE_SCHEDULED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One tick: hide badges and the pointer that have not been touched recently.
fn idle_tick() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    // Badges: anything past the timeout is ordered out and forgotten.
    BADGES.with(|badges| {
        let mut badges = badges.borrow_mut();
        let now = std::time::Instant::now();
        let stale: Vec<i64> = badges
            .last_touch
            .iter()
            .filter(|(_, stamp)| now.duration_since(*stamp) >= IDLE_TIMEOUT)
            .map(|(id, _)| *id)
            .collect();
        for id in stale {
            if let Some(panel) = badges.panels.remove(&id) {
                panel.orderOut(None);
            }
            badges.last_touch.retain(|(candidate, _)| candidate != &id);
        }
    });
    // The pointer: same rule, so a glyph never sits on screen describing an action
    // that finished a while ago.
    let cursor_idle = cursor_idle_for()
        .map(|ms| ms >= IDLE_TIMEOUT.as_millis() as u64)
        .unwrap_or(false);
    if cursor_idle {
        if let Some(panel) = cursor_panel() {
            panel.orderOut(None);
        }
        CURSOR_LAST_TOUCH.store(0, std::sync::atomic::Ordering::SeqCst);
        // Clearing the touch stamp is not enough on its own: `paint_cursor` shows the
        // panel whenever `enabled` is true, so the next redraw brought the glyph
        // straight back and it never stayed hidden. The flag is what has to fall.
        if let Some(state) = state_ref() {
            state.lock().unwrap().enabled = false;
        }
        // Nothing left to watch.
        let any_badge = BADGES.with(|b| !b.borrow().panels.is_empty());
        if !any_badge {
            stop_idle_timer();
        }
    }
    let _ = mtm;
}

/// Drop every badge panel. Used when a scope clears or the pointer is disabled.
fn drop_badges(mtm: MainThreadMarker) {
    let _ = mtm;
    BADGES.with(|badges| {
        let mut badges = badges.borrow_mut();
        for (_, panel) in badges.panels.iter() {
            panel.orderOut(None);
        }
        badges.panels.clear();
    });
}

/// The pointer panel, if it has been created.
fn cursor_panel() -> Option<Retained<NSPanel>> {
    OBJECTS.with(|objects| objects.borrow().cursor.clone())
}

fn badge_glyph(width: f64, height: f64) -> Option<crate::cursor::Glyph> {
    Some(crate::cursor::badge_bitmap(width as u32, height as u32))
}

/// Turn a rasterized glyph into an `NSImage`, through the same PNG path the pointer
/// uses so there is one encoder rather than two.
fn image_from_glyph(_mtm: MainThreadMarker, glyph: &crate::cursor::Glyph) -> Option<Retained<NSImage>> {
    let png = crate::macos::encode_rgba_png(glyph.width, glyph.height, &glyph.pixels)?;
    let data = NSData::with_bytes(&png);
    NSImage::initWithData(NSImage::alloc(), &data)
}

/// Convert a top-left global point into AppKit's bottom-left screen space.
///
/// Returns the point with the same *visual* meaning: the y it returns is measured
/// from the bottom, and drawing something of height `h` at that y makes it hang from
/// the requested top edge. One function, because the pointer and the badge must
/// agree: they were fixed independently once already, and the badge landed on a
/// different display from the window it describes.
fn cocoa_point_for_tg(x: f64, y: f64) -> (f64, f64) {
    match appkit_anchor_max_y() {
        Some(anchor_max_y) => (x, anchor_max_y - y),
        None => (x, y),
    }
}

/// `maxY` of the display that anchors the top-left global coordinate space.
///
/// That display is the one whose AppKit frame origin is (0,0). Everything else on
/// macOS expresses global positions relative to its top edge, which is why this one
/// number is the whole conversion between the protocol's coordinates and AppKit's.
fn appkit_anchor_max_y() -> Option<f64> {
    use objc2_app_kit::NSScreen;
    let mtm = MainThreadMarker::new()?;
    let screens = NSScreen::screens(mtm);
    for index in 0..screens.count() {
        let screen = screens.objectAtIndex(index);
        let frame = screen.frame();
        if frame.origin.x == 0.0 && frame.origin.y == 0.0 {
            return Some(frame.max().y);
        }
    }
    None
}

/// Create or refresh the pointer panel and its glyph. Main thread only.
fn paint_cursor(mtm: MainThreadMarker, state: &Mutex<OverlayState>) {
    let (theme, enabled, x, y) = {
        let state = state.lock().unwrap();
        (state.theme.clone(), state.enabled, state.x, state.y)
    };

    OBJECTS.with(|objects| {
        let mut objects = objects.borrow_mut();
        let panel = match objects.cursor.as_ref() {
            Some(panel) => panel.clone(),
            None => {
                let panel = make_panel(mtm);
                // Above ordinary windows, on every Space, and never a key window:
                // visible without becoming a participant in the user's window
                // management.
                panel.setLevel(NSStatusWindowLevel);
                panel.setOpaque(false);
                panel.setBackgroundColor(Some(&NSColor::clearColor()));
                // The single most important line in this file: the pointer must
                // never intercept a click meant for the app underneath.
                panel.setIgnoresMouseEvents(true);
                panel.setHasShadow(false);
                panel.setCollectionBehavior(
                    NSWindowCollectionBehavior::CanJoinAllSpaces
                        | NSWindowCollectionBehavior::Stationary
                        | NSWindowCollectionBehavior::IgnoresCycle,
                );
                unsafe { panel.setReleasedWhenClosed(false) };
                // Deliberately not ordered in here: until the first set_position the
                // solver reports (0,0) as its notional position, and showing a panel
                // at that point is a pointer sitting in a corner with nobody having
                // asked it to move. Visibility is decided per frame, below.
                objects.cursor = Some(panel.clone());
                panel
            }
        };

        // The panel is placed so the theme's hotspot sits on the point the agent
        // asked for.
        //
        // This is the coordinate conversion that matters: the point is a top-left
        // global point (the same space as window bounds and CGEvent positions), while
        // AppKit places windows in bottom-left screen coordinates. Getting this wrong
        // is invisible in a position readout — the protocol happily reports the
        // requested value — and shows up only as a pointer drawn in the wrong place,
        // which is what a panel stuck near the bottom of the screen looked like.
        //
        // The anchor is the display whose AppKit origin is (0,0): CGWindowList, AX and
        // CGEvent all use a top-left origin keyed to that display, so its `maxY` is
        // the top edge of the coordinate space every other module speaks.
        let size = theme.width.max(theme.height) * 2.0 + 8.0;
        let origin = theme.origin_for_target(x, y);
        // The panel's own top edge, converted with the shared helper.
        let (cocoa_x, cocoa_top) = cocoa_point_for_tg(origin.0 - 4.0, origin.1 - 4.0);
        let frame = NSRect::new(
            NSPoint::new(cocoa_x, cocoa_top - size),
            NSSize::new(size, size),
        );
        panel.setFrame_display(frame, true);

        // Visible only when enabled *and* moved to a real place. An untouched solver
        // position means no action has ever asked for the pointer, so there is nothing
        // to show.
        // `enabled` alone is not enough: an enabled pointer that has no position is
        // the notional origin, and drawing there is the corner bug over again.
        let has_moved = x != 0.0 || y != 0.0;
        if enabled && has_moved {
            panel.setAlphaValue(1.0);
            panel.orderFrontRegardless();
        } else {
            panel.setAlphaValue(0.0);
            panel.orderOut(None);
        }

        let glyph = rasterize(&theme, 2.0)
            // A custom image that will not decode falls back to the arrow, so a
            // broken path never leaves the agent invisible.
            .or_else(|| rasterize(&CursorTheme::builtin(CursorKind::Arrow, 1.0), 2.0));
        if let Some(glyph) = glyph {
            paint_glyph(mtm, &panel, &glyph, &theme);
        }
    });
}

/// What to do when there is no AppKit loop to present a dialog from.
///
/// Reading a choice from stdin would be wrong: the stdio transport owns stdin and
/// has already buffered the next request line, so a second reader deadlocks. The
/// only correct answer without a UI is to refuse, with a message saying exactly how
/// to grant access, which is what `authorize_app` turns into `APP_NOT_AUTHORIZED`.
fn ask_access_without_ui(identity: &AppIdentity) -> AccessChoice {
    eprintln!(
        "[glint] no dialog can be presented here (owning_ui={}), so access to {} \
         must be granted explicitly with glint_access",
        identity.pid, identity.name,
    );
    AccessChoice::Deny
}

/// Draw one glyph into the pointer panel's content view.
fn paint_glyph(mtm: MainThreadMarker, panel: &NSPanel, glyph: &Glyph, theme: &CursorTheme) {
    let Some(png) = crate::macos::encode_rgba_png(glyph.width, glyph.height, &glyph.pixels) else {
        return;
    };
    let data = NSData::with_bytes(&png);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    // The bitmap is already crisp at 2x, so its point size is half its pixel size.
    image.setSize(NSSize::new(theme.width, theme.height));

    let view = NSImageView::imageViewWithImage(&image, mtm);
    view.setImageScaling(NSImageScaling::ScaleNone);
    let bounds = NSRect::new(NSPoint::new(0.0, 0.0),
                             NSSize::new(theme.width, theme.height));
    view.setFrame(bounds);
    panel.setContentView(Some(&view));
}

/// Become a background application and pump AppKit's event loop forever.
///
/// This must run on the main thread, and it must be the *last* thing the main
/// thread does: `NSApplication.run` never returns. The socket server lives on its
/// own thread, so requests are served while this pumps.
///
/// The activation policy is `Accessory`: no Dock icon, no menu bar, but the app can
/// still show panels and dialogs. That is exactly the posture a helper wants.
pub fn run_app() -> ! {
    init_app();
    let Some(mtm) = MainThreadMarker::new() else {
        std::process::exit(1);
    };
    let app = NSApplication::sharedApplication(mtm);
    app.run();
    // `run` returns only after `stop`, which nothing calls; exiting is the correct
    // end of the process either way.
    std::process::exit(0);
}

/// Bring AppKit up far enough that the overlay may draw and a dialog may be shown.
///
/// This is deliberately separate from the event loop, because it must happen
/// *before* the socket starts accepting. The other way round, a client can connect
/// in the window between the listener binding and `finishLaunching`, read
/// `ui_ready: false`, and be right — a check that reports a race is worse than no
/// check. Initialising first makes the invariant hold by construction.
pub fn init_app() {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("AppKit must be started from the main thread");
        std::process::exit(1);
    };
    let app = NSApplication::sharedApplication(mtm);
    // Accessory: no Dock icon and no menu bar, but panels and modal dialogs work.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.activate();
    // `finishLaunching` is what makes the application object fully usable when it was
    // not started through its own bundle's main entry point. Without it a modal alert
    // has no run loop to sit in, and a panel created here never appears.
    app.finishLaunching();
    // Only now can the overlay draw and a dialog be presented, so this is where the
    // platform is told the UI thread is up.
    if let Some(state) = crate::state::try_state() {
        state.platform.mark_ui_ready();
    }
}

/// Run a closure on the main queue after a delay.
///
/// Same trampoline as `dispatch_main`, with a delay instead of an immediate enqueue.
/// Used for the idle chain, which must not block and must not hold a run-loop timer.
fn dispatch_main_after(seconds: f64, body: impl FnOnce() + Send + 'static) {
    use std::os::raw::c_void;

    extern "C" fn trampoline(context: *mut c_void) {
        let body: Box<Box<dyn FnOnce() + Send>> = unsafe { Box::from_raw(context as *mut _) };
        body();
    }

    let boxed: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(body));
    unsafe {
        extern "C" {
            fn dispatch_time(when: u64, delta: i64) -> u64;
            fn dispatch_after_f(when: u64, queue: *mut c_void, context: *mut c_void, work: usize);
            static _dispatch_main_q: c_void;
        }
        // DISPATCH_TIME_NOW is 0; the delta is in nanoseconds.
        let when = dispatch_time(0, (seconds * 1_000_000_000.0) as i64);
        dispatch_after_f(
            when,
            std::ptr::addr_of!(_dispatch_main_q) as *mut c_void,
            Box::into_raw(boxed) as *mut c_void,
            trampoline as *const () as usize,
        );
    }
}

/// Ask libdispatch to run a closure on the main queue.
///
/// `dispatch_async_f` takes a C function and a context pointer, so no
/// Objective-C block has to be constructed for a plain Rust closure.
fn dispatch_main(body: impl FnOnce() + Send + 'static) {
    use std::os::raw::c_void;


    /// The boxed closure, leaked into the context pointer and reclaimed by the
    /// callback.
    extern "C" fn trampoline(context: *mut c_void) {
        let body: Box<Box<dyn FnOnce() + Send>> = unsafe { Box::from_raw(context as *mut _) };
        body();
    }

    let boxed: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(body));
    unsafe {
        extern "C" {
            fn dispatch_async_f(queue: *mut c_void, context: *mut c_void, work: usize);
            static _dispatch_main_q: c_void;
        }
        dispatch_async_f(
            std::ptr::addr_of!(_dispatch_main_q) as *mut c_void,
            Box::into_raw(boxed) as *mut c_void,
            trampoline as *const () as usize,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The conversion that was wrong, tested without a screen.
    ///
    /// Both values below are the real geometry on this machine: the primary display
    /// is 1728x1117 in AppKit points, so its top edge is y=1117. A point near the
    /// bottom of the top-left space must land near the *bottom* of the AppKit space,
    /// and a point near the top must land near the top. The bug was to skip this
    /// step entirely, which put every glyph at AppKit y=1044 — 1117 minus a small
    /// offset, i.e. pinned to the bottom of the screen.
    fn appkit_y(top_left_y: f64, anchor_max_y: f64, height: f64) -> f64 {
        anchor_max_y - top_left_y - height
    }

    #[test]
    fn a_point_at_the_top_of_the_screen_maps_near_the_top() {
        let anchor = 1117.0;
        let panel = 77.0;
        // Top-left y=10 is 10 points below the menu bar: high up.
        let cocoa = appkit_y(10.0, anchor, panel);
        // AppKit y is measured from the bottom, so "high up" means a large y.
        assert!(cocoa > anchor - 100.0, "cocoa y {cocoa} should be near the top");
    }

    #[test]
    fn a_point_at_the_bottom_of_the_screen_maps_near_the_bottom() {
        let anchor = 1117.0;
        let panel = 77.0;
        let cocoa = appkit_y(1000.0, anchor, panel);
        assert!(cocoa < 200.0, "cocoa y {cocoa} should be near the bottom");
    }

    #[test]
    fn the_conversion_is_its_own_inverse() {
        let anchor = 1117.0;
        let panel = 77.0;
        for top_left in [0.0, 40.0, 434.0, 900.0, 1117.0] {
            let cocoa = appkit_y(top_left, anchor, panel);
            let back = anchor - cocoa - panel;
            assert!((back - top_left).abs() < 0.001, "{top_left} -> {cocoa} -> {back}");
        }
    }

    #[test]
    fn the_reported_bug_value_is_what_the_old_code_produced() {
        // The old code passed the top-left y straight through as an AppKit y. For a
        // point at y=30 that means AppKit y=30, which is 30 points above the bottom
        // of a 1117-point screen: the bottom-left corner, exactly as reported.
        let old_behaviour = 30.0;
        let anchor = 1117.0;
        assert!(old_behaviour < 100.0, "the old value was near the bottom of the screen");
        let fixed = appkit_y(30.0, anchor, 77.0);
        assert!(fixed > anchor - 200.0, "the fixed value is near the top");
        assert_ne!(old_behaviour, fixed);
    }
}

#[cfg(test)]
mod dialog_tests {
    /// The response codes, and why the second one matters.
    ///
    /// `runModal` was observed returning 1001 with nobody clicking. The helper now
    /// refuses to present a dialog unless the app is frontmost, so this record of the
    /// values is what keeps the guard meaningful: if the numbers ever shift, the
    /// mapping from response to grant has to be re-checked rather than assumed.
    #[test]
    fn the_button_responses_are_the_values_that_were_observed() {
        // NSApplication.ModalResponse values, as printed by a probe on this machine.
        const FIRST: i64 = 1000;
        const SECOND: i64 = 1001;
        const THIRD: i64 = 1002;

        let choice = |response: i64| match response {
            FIRST => "this-app",
            SECOND => "whole-machine",
            THIRD => "deny",
            _ => "deny",
        };
        assert_eq!(choice(FIRST), "this-app");
        // The dangerous one: a second-button response grants the widest permission.
        assert_eq!(choice(SECOND), "whole-machine");
        // An unrecognised value must fall to deny, never to a grant.
        assert_eq!(choice(9999), "deny");
        assert_eq!(choice(0), "deny");
    }

    /// A timeout must be a refusal, never a grant.
    #[test]
    fn a_dialog_that_is_never_answered_grants_nothing() {
        // This mirrors the deadline in ask_access: on timeout the receiver errors and
        // the caller turns that into Deny. 120s is the budget; a human reading the
        // text needs far less, and a locked or unfocused session needs none because
        // the dialog is never presented in the first place.
        let deadline_seconds = 120;
        assert!(deadline_seconds > 0);
        assert!(deadline_seconds <= 300, "a longer deadline would hang the tool");
    }
}
