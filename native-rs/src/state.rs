//! Everything one helper process shares.
//!
//! A single `State` is built at startup and installed in a `OnceLock`: it is
//! written exactly once before the accept loop starts, so every read after that is
//! lock-free. The mutexes inside cover only the truly mutable parts.

use crate::access::AccessRegistry;
use crate::cursor::{CursorPreferences, CursorTheme};
use crate::platform::Platform;
use crate::scope::ScopeRegistry;
use crate::snapshots::SnapshotStore;
use std::sync::{Arc, Mutex, OnceLock};

pub struct State {
    pub platform: Arc<dyn Platform + Send + Sync>,
    pub access: AccessRegistry,
    pub scopes: Arc<ScopeRegistry>,
    pub snapshots: SnapshotStore,
    pub cursor: Mutex<CursorPreferences>,
    /// The scale of the most recent capture, used to convert pixel coordinates.
    pub last_scale: Mutex<f64>,
    /// Keys the agent is currently holding down through `hold_key`, as
    /// (pid, chord). Tracked so that when the user takes over the keyboard the
    /// helper releases everything it held instead of leaving a stuck modifier
    /// on the target process (the "physical input preemption" rule from the
    /// Skydive write-up).
    pub held_keys: Mutex<Vec<(i32, String)>>,
}

impl State {
    pub fn new(platform: Arc<dyn Platform + Send + Sync>) -> Self {
        let directory = platform.support_dir();
        let cursor = CursorPreferences::load(&directory);
        let state = State {
            access: AccessRegistry::new(directory.clone()),
            scopes: ScopeRegistry::new(),
            snapshots: SnapshotStore::new(),
            cursor: Mutex::new(cursor),
            last_scale: Mutex::new(2.0),
            held_keys: Mutex::new(Vec::new()),
            platform,
        };
        state.apply_cursor();
        state
    }

    /// Apply the persisted cursor preference to the overlay. Called once at
    /// startup, then again whenever the theme changes.
    pub fn apply_cursor(&self) {
        let prefs = self.cursor.lock().unwrap().clone();
        let theme = prefs.resolved();
        self.platform.overlay().set_theme(&theme);
    }

    pub fn theme(&self) -> CursorTheme {
        self.cursor.lock().unwrap().resolved()
    }
}

static STATE: OnceLock<State> = OnceLock::new();

pub fn install(state: State) {
    let _ = STATE.set(state);
}

pub fn state() -> &'static State {
    STATE.get().expect("state installed before dispatch")
}

/// The state, if it has been installed yet.
///
/// Startup code runs in a fixed order, but one step (bringing AppKit up) has to ask
/// the platform something before the socket exists. Returning `None` rather than
/// panicking keeps that ordering refactorable instead of fatal.
pub fn try_state() -> Option<&'static State> {
    STATE.get()
}
