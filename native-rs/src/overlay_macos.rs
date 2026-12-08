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
    NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSImage, NSImageView,
    NSImageScaling, NSModalResponseOK, NSOpenPanel, NSPanel, NSStatusWindowLevel,
    NSWindowCollectionBehavior, NSWindowStyleMask,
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
        MacOverlay {
            state: Arc::new(Mutex::new(OverlayState {
                x: 0.0,
                y: 0.0,
                enabled: true,
                theme: CursorTheme::builtin(CursorKind::Arrow, 1.0),
                badges: Vec::new(),
                last_touch: Vec::new(),
            })),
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
            app.activate();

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
        }
        self.request_redraw();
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

    fn show_badge(&self, window: &crate::platform::Window, _status: &str) {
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
        }
        self.request_redraw();
    }

    fn hide_badges(&self) {
        {
            let mut state = self.state.lock().unwrap();
            state.badges.clear();
            state.last_touch.clear();
        }
        self.request_redraw();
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
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2::ClassType;
    // A panel whose style is borderless and non-activating: it can never become
    // the key window, which is what keeps focus on the user's app.
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    unsafe {
        let allocated: *mut AnyObject = msg_send![NSPanel::class(), alloc];
        let panel: *mut NSPanel = msg_send![allocated,
            initWithContentRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(64.0, 64.0)),
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: false];
        let _ = mtm;
        Retained::from_raw(panel).expect("panel")
    }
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
                panel.orderFrontRegardless();
                objects.cursor = Some(panel.clone());
                panel
            }
        };

        // The panel is placed so the theme's hotspot sits on the requested point.
        // AppKit draws from a bottom-left origin while these coordinates are
        // top-left global points; the panel is square and centred on the glyph, so
        // the flip is implicit in the hotspot arithmetic.
        let origin = theme.origin_for_target(x, y);
        let size = theme.width.max(theme.height) * 2.0 + 8.0;
        let frame = NSRect::new(
            NSPoint::new(origin.0 - 4.0, origin.1 - 4.0),
            NSSize::new(size, size),
        );
        panel.setFrame_display(frame, true);
        panel.setAlphaValue(if enabled { 1.0 } else { 0.0 });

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
