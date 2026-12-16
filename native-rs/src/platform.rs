//! The platform contract.
//!
//! This is the whole reason the project is in Rust: the action layer above holds
//! every difficult behaviour — token expiry, scope checks, approval tiers,
//! coordinate conversion, cursor animation — and it is identical on every OS. A
//! platform only fills in these primitives.
//!
//! Naming mirrors the macOS helper's wire protocol so the host and the model see
//! the same vocabulary regardless of which platform produced the response.

use crate::protocol::Error;

/// A top-level window, in top-left global points.
#[derive(Debug, Clone)]
pub struct Window {
    pub window_id: i64,
    pub pid: i32,
    pub owner: String,
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub on_screen: bool,
}

impl Window {
    /// Whether this window is large enough to be worth operating.
    pub fn is_usable(&self) -> bool {
        self.width > 200.0 && self.height > 120.0
    }

    pub fn contains(&self, x: f64, y: f64, slack: f64) -> bool {
        x >= self.x - slack
            && x <= self.x + self.width + slack
            && y >= self.y - slack
            && y <= self.y + self.height + slack
            && self.width > 0.0
            && self.height > 0.0
    }

    pub fn mid_x(&self) -> f64 {
        self.x + self.width / 2.0
    }

    pub fn mid_y(&self) -> f64 {
        self.y + self.height / 2.0
    }
}

/// One node in an accessibility tree.
#[derive(Debug, Clone)]
pub struct Element {
    pub index: usize,
    pub role: String,
    pub subrole: String,
    pub role_description: String,
    pub label: String,
    pub value: String,
    pub actions: Vec<String>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub enabled: bool,
    pub focused: bool,
    /// Raw AX depth, kept for the machine-readable element list.
    pub depth: usize,
    /// Index of the nearest *reported* ancestor, or -1 for the root.
    pub parent_index: i64,
}

impl Element {
    pub fn mid_x(&self) -> f64 {
        self.x + self.width / 2.0
    }

    pub fn mid_y(&self) -> f64 {
        self.y + self.height / 2.0
    }
}

/// A captured window image plus what a host needs to map coordinates.
pub struct Capture {
    pub png: Vec<u8>,
    pub pixel_width: u32,
    pub pixel_height: u32,
    /// Screenshot pixels per global point; 2 on a Retina display.
    pub scale: f64,
}

/// Mouse button, matching the protocol's names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub fn from_name(name: Option<&str>) -> Self {
        match name.unwrap_or("left").to_ascii_lowercase().as_str() {
            "right" => MouseButton::Right,
            "middle" | "center" => MouseButton::Middle,
            _ => MouseButton::Left,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
            MouseButton::Middle => "middle",
        }
    }
}

/// What a user would recognize an application by.
#[derive(Debug, Clone)]
pub struct AppIdentity {
    pub pid: i32,
    pub bundle_id: String,
    pub name: String,
    /// Whether the app counts as something a human would approve. The helper
    /// itself is excluded: approving it would let the agent drive itself.
    pub approvable: bool,
}

/// One running or installed application, for `list_apps`.
#[derive(Debug, Clone)]
pub struct AppInfo {
    pub bundle_id: String,
    pub name: String,
    pub path: String,
    pub running: bool,
    pub pid: Option<i32>,
    /// Whether this is the application the user currently has in front.
    /// `glint_list_apps` promised a frontmost flag in its description but never
    /// had one; this is the real signal.
    pub frontmost: bool,
}

impl AppInfo {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "bundle_id": self.bundle_id,
            "name": self.name,
            "path": self.path,
            "running": self.running,
            "pid": self.pid,
            "frontmost": self.frontmost,
        })
    }
}

/// A rectangle in top-left global points.
#[derive(Debug, Clone, Copy, Default)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The answer a human gave in an approval dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessChoice {
    /// Only this application, now and in future.
    ThisApp,
    /// The whole machine, now and in future.
    WholeMachine,
    Deny,
}

/// Where the agent's own pointer is drawn, and what it is doing.
///
/// Every method has a default implementation so a platform without an overlay
/// still compiles and still answers the protocol honestly.
pub trait Overlay {
    /// Swap the glyph. Called at startup and whenever the setting changes.
    fn set_theme(&self, theme: &crate::cursor::CursorTheme);
    fn position(&self) -> (f64, f64);
    fn set_position(&self, x: f64, y: f64);
    fn animate_to(&self, x: f64, y: f64, duration_ms: u64, button: MouseButton) {
        let _ = (duration_ms, button);
        self.set_position(x, y);
    }
    fn ripple(&self, _button: MouseButton) {}
    fn flash(&self, _status: &str) {}
    fn set_enabled(&self, _enabled: bool) {}
    fn enabled(&self) -> bool {
        true
    }
    /// Show the "being operated" marker over a window, with a status line.
    fn show_badge(&self, _window: &Window, _status: &str) {}
    fn hide_badges(&self) {}
    fn badge_window_ids(&self) -> Vec<i64> {
        Vec::new()
    }
}

/// Everything a platform must supply.
pub trait Platform {
    fn overlay(&self) -> &(dyn Overlay + Sync);

    /// `"macos"` or `"windows"`, reported to the host.
    fn name(&self) -> &'static str;

    /// Tell the platform its UI thread is up, so the overlay may draw and dialogs
    /// may be presented.
    ///
    /// Until this is called, both are refused rather than attempted: an
    /// `NSApplication` that has not finished launching cannot show a modal alert, and
    /// a panel created before it exists never appears. Reporting the flag rather than
    /// assuming it is what makes that checkable from a tool call.
    fn mark_ui_ready(&self) {}

    /// Whether the UI thread is up. Reported to the host so a "no dialog appeared"
    /// report can be explained instead of guessed at.
    fn ui_ready(&self) -> bool {
        true
    }

    /// Seconds since any *physical* input, or `None` when the platform cannot say.
    ///
    /// Advisory: reported as `user_active` so the model knows a human is also
    /// using the machine (shared control is allowed, never blocked). It must not
    /// be driven by events the helper itself posts: the point is to tell a human
    /// apart from the agent. On macOS that means reading the combined-session
    /// idle clock, which `CGEventPostToPid` does not disturb.
    fn seconds_since_user_input(&self) -> Option<f64> {
        None
    }

    /// True while the system says a password field has secure input.
    ///
    /// Injecting text or keys into a secure input context is both useless and a
    /// reason never to try: whatever the agent typed would go to a credential field
    /// it never saw. The helper refuses instead.
    fn secure_input_active(&self) -> bool {
        false
    }

    /// True when input can reach a background window without moving the pointer.
    ///
    /// This is the project's defining constraint. A platform that cannot do it must
    /// report `false` rather than pretend.
    fn supports_background_input(&self) -> bool;

    // ---- observation ----

    fn list_windows(&self, pid: Option<i32>, on_screen_only: bool) -> Result<Vec<Window>, Error>;
    fn find_window(&self, window_id: i64) -> Result<Option<Window>, Error>;
    fn capture_window(&self, window_id: i64, max_dimension: Option<u32>) -> Result<Capture, Error>;
    fn capture_display(&self, display_id: u32, max_dimension: Option<u32>) -> Result<Capture, Error>;
    /// A cropped, padded region of a window, in screenshot pixels. Pixels rather
    /// than points because the model addresses a zoom region by looking at an
    /// earlier screenshot.
    fn crop_region(&self, window_id: i64, x1: f64, y1: f64, x2: f64, y2: f64, padding: f64)
        -> Result<Capture, Error>;
    /// The union of every display, in top-left global points.
    fn screens_union(&self) -> serde_json::Value;
    /// Screenshot pixels per global point for one window, in the coordinate
    /// space the list and accessibility APIs use.
    ///
    /// This is a property of the window's display, not of the last screenshot:
    /// pixel coordinates belong to the window they were measured in, so a
    /// capture of another window on another display must not change how they
    /// map. The default is 1.0; macOS overrides it per display.
    fn window_scale(&self, _window: &Window) -> f64 {
        1.0
    }
    /// One entry per display, in the same coordinate space as windows.
    fn list_displays(&self) -> Vec<serde_json::Value> {
        Vec::new()
    }
    fn accessibility(&self, window_id: i64, max_elements: usize, max_depth: usize)
        -> Result<Vec<Element>, Error>;
    fn perform_action(&self, window_id: i64, element_index: usize, action: &str) -> Result<(), Error>;
    fn set_value(&self, window_id: i64, element_index: usize, value: &str) -> Result<(), Error>;
    /// Write text into an element through the accessibility API, which is instant
    /// and unicode-safe compared with synthesized key events.
    fn insert_text(&self, window_id: i64, element_index: usize, text: &str) -> Result<bool, Error>;
    /// Scroll an element into view before acting on it, if the platform can.
    ///
    /// An element that is in the accessibility tree can still be outside its
    /// scroll container; clicking its geometry then hits the wrong thing or
    /// nothing. Returns whether a scroll was performed.
    fn scroll_to_visible(&self, _window_id: i64, _element_index: usize) -> Result<bool, Error> {
        Ok(false)
    }

    // ---- input ----

    fn move_pointer(&self, pid: i32, x: f64, y: f64) -> Result<(), Error>;
    fn click(&self, pid: i32, x: f64, y: f64, button: MouseButton, count: u8, modifiers: &[String])
        -> Result<(), Error>;
    fn drag(&self, pid: i32, from: (f64, f64), to: (f64, f64), duration_ms: u64, modifiers: &[String])
        -> Result<(), Error>;
    fn scroll(&self, pid: i32, x: f64, y: f64, dx: i32, dy: i32, modifiers: &[String])
        -> Result<(), Error>;
    fn press_key(&self, pid: i32, chord: &str, repeats: u8) -> Result<(), Error>;
    fn hold_key(&self, pid: i32, chord: &str, down: bool) -> Result<(), Error>;
    fn type_text(&self, pid: i32, text: &str, interval_ms: u64) -> Result<usize, Error>;

    // ---- applications ----

    fn identify(&self, pid: i32) -> AppIdentity;
    fn running_apps(&self) -> Vec<AppInfo>;
    fn installed_apps(&self) -> Vec<AppInfo>;
    fn launch(&self, identifier: &str, activate: bool) -> Result<AppIdentity, Error>;
    fn activate(&self, pid: i32) -> Result<String, Error>;
    fn raise_window(&self, window_id: i64) -> Result<bool, Error>;

    /// How input reaches this platform, named in every action response so the model
    /// and the user can see which mechanism was used.
    fn input_delivery_name(&self) -> &'static str;

    /// Decode a PNG the user chose, erroring if it is unreadable. Called before the
    /// setting is saved so a corrupt file never leaves the agent invisible.
    fn validate_image(&self, path: &str) -> Result<(), Error>;
    /// A native file picker for a custom glyph, or `None` if the user cancelled.
    fn pick_image_file(&self) -> Option<String>;

    // ---- permissions ----

    fn accessibility_trusted(&self) -> bool;
    fn screen_recording_granted(&self) -> bool;
    fn request_accessibility(&self) -> bool;
    fn request_screen_recording(&self) -> bool;
    fn open_privacy_pane(&self, pane: &str);
    fn session_locked(&self) -> bool;
    fn helper_path(&self) -> String;
    fn bundle_id(&self) -> String;

    /// Ask a human whether the agent may drive this application.
    ///
    /// Must be safe to call from a worker thread: the platform marshals it to
    /// whatever thread owns its windows.
    fn ask_access(&self, identity: &AppIdentity, reason: &str) -> AccessChoice;

    // ---- persistence ----

    /// Directory for access.json, cursor.json and the socket.
    fn support_dir(&self) -> std::path::PathBuf;
}

/// The permissions block every platform reports on the first read.
pub fn permission_report(platform: &dyn Platform) -> serde_json::Value {
    serde_json::json!({
        "accessibility": platform.accessibility_trusted(),
        "screen_recording": platform.screen_recording_granted(),
        "session_locked": platform.session_locked(),
        "helper_pid": std::process::id(),
        "helper_path": platform.helper_path(),
        "bundle_id": platform.bundle_id(),
        "platform": platform.name(),
        "background_input": platform.supports_background_input(),
        "ui_ready": platform.ui_ready(),
        // The helper's own build version, so a host can tell an outdated
        // installed helper from a current one instead of guessing.
        "helper_version": env!("CARGO_PKG_VERSION"),
    })
}

pub fn window_to_json(window: &Window) -> serde_json::Value {
    serde_json::json!({
        "window_id": window.window_id,
        "pid": window.pid,
        "owner": window.owner,
        "title": window.title,
        "on_screen": window.on_screen,
        "bounds": {
            "x": window.x,
            "y": window.y,
            "width": window.width,
            "height": window.height,
        },
    })
}

pub fn element_to_json(element: &Element, snapshot_id: &str) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "element_index": element.index,
        "element_token": format!("{snapshot_id}:{}", element.index),
        "role": element.role,
        "label": element.label,
        "value": element.value,
        "actions": element.actions,
        "depth": element.depth,
        "parent_index": element.parent_index,
        "enabled": element.enabled,
        "focused": element.focused,
        "frame": {
            "x": element.x,
            "y": element.y,
            "width": element.width,
            "height": element.height,
        },
    });
    if !element.subrole.is_empty() {
        entry["subrole"] = serde_json::json!(element.subrole);
    }
    if !element.role_description.is_empty() {
        entry["role_description"] = serde_json::json!(element.role_description);
    }
    entry
}
