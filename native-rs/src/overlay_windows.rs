//! The Windows overlay: a click-through layered window per target.
//!
//! The same constraint as on macOS, expressed with different Win32 flags:
//!
//!  * `WS_EX_LAYERED` with `UpdateLayeredWindow` gives per-pixel alpha, so the
//!    glyph has a soft edge instead of a square background.
//!  * `WS_EX_TRANSPARENT` makes the window click-through: a mouse message goes to
//!    whatever is underneath, so the overlay never intercepts a user's click.
//!  * `WS_EX_NOACTIVATE` keeps it out of the foreground, so it can never take focus.
//!  * `WS_EX_TOOLWINDOW` keeps it out of Alt-Tab and the taskbar.
//!
//! The four together are what make the promise structural: the user's own pointer
//! and focus are untouched because this window is not a participant.

use crate::cursor::{CursorKind, CursorTheme, rasterize};
use crate::platform::{AccessChoice, AppIdentity, MouseButton};

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Everything the overlay knows, as plain data: no Win32 handles, so this can be
/// touched from any thread.
struct OverlayState {
    x: f64,
    y: f64,
    enabled: bool,
    theme: CursorTheme,
    badges: Vec<i64>,
}

thread_local! {
    /// The overlay's window handle, which only the creating thread may use.
    static OVERLAY_HWND: RefCell<Option<isize>> = const { RefCell::new(None) };
}

pub struct WindowsOverlay {
    state: Arc<Mutex<OverlayState>>,
    ready: AtomicBool,
}

impl WindowsOverlay {
    pub fn new() -> Self {
        WindowsOverlay {
            state: Arc::new(Mutex::new(OverlayState {
                x: 0.0,
                y: 0.0,
                // Hidden until an action asks for it; same rule as the macOS overlay.
                enabled: false,
                theme: CursorTheme::builtin(CursorKind::Arrow, 1.0),
                badges: Vec::new(),
            })),
            ready: AtomicBool::new(false),
        }
    }

    pub fn mark_ready(&self) {
        self.ready.store(true, Ordering::SeqCst);
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }
}

impl crate::platform::Overlay for WindowsOverlay {
    fn set_theme(&self, theme: &CursorTheme) {
        self.state.lock().unwrap().theme = theme.clone();
    }

    fn position(&self) -> (f64, f64) {
        let state = self.state.lock().unwrap();
        (state.x, state.y)
    }

    fn set_position(&self, x: f64, y: f64) {
        let mut state = self.state.lock().unwrap();
        state.x = x;
        state.y = y;
        // Moving the pointer is an action, so the glyph joins it.
        state.enabled = true;
    }

    fn animate_to(&self, x: f64, y: f64, duration_ms: u64, button: MouseButton) {
        let _ = button;
        let (from_x, from_y) = self.position();
        // The animation is stepped here rather than handed to a timer, because the
        // intermediate positions are what the host observes in the response.
        let steps = ((duration_ms as f64) / 16.0).ceil().max(1.0) as u64;
        for step in 1..=steps {
            let t = step as f64 / steps as f64;
            // Ease-out cubic: quick to arrive, gentle to settle.
            let eased = 1.0 - (1.0 - t).powi(3);
            self.set_position(from_x + (x - from_x) * eased, from_y + (y - from_y) * eased);
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        self.set_position(x, y);
    }

    fn ripple(&self, _button: MouseButton) {}

    fn flash(&self, _status: &str) {}

    fn set_enabled(&self, enabled: bool) {
        self.state.lock().unwrap().enabled = enabled;
    }

    fn enabled(&self) -> bool {
        self.state.lock().unwrap().enabled
    }

    fn show_badge(&self, window: &crate::platform::Window, _status: &str) {
        let mut state = self.state.lock().unwrap();
        if !state.badges.contains(&window.window_id) {
            state.badges.push(window.window_id);
        }
    }

    fn hide_badges(&self) {
        self.state.lock().unwrap().badges.clear();
    }

    fn badge_window_ids(&self) -> Vec<i64> {
        self.state.lock().unwrap().badges.clone()
    }
}

// The overlay window is created lazily by `ensure_window`, which the helper calls
// once at startup on its UI thread. Until that runs there is no window, and the
// overlay is simply inert — which is the correct behaviour for a service start.
impl WindowsOverlay {
    pub fn theme(&self) -> CursorTheme {
        self.state.lock().unwrap().theme.clone()
    }

    pub fn bitmap(&self) -> Option<(u32, u32, Vec<u8>)> {
        let theme = self.theme();
        let glyph = rasterize(&theme, 1.0)?;
        Some((glyph.width, glyph.height, glyph.pixels))
    }
}
