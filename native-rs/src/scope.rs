//! A deliberate limitation of where the agent may act.
//!
//! Unscoped computer use means every window on the machine is fair game, which
//! shows up twice in practice: the model burns tokens re-reading a cluttered
//! desktop, and it can be distracted into the wrong app. A scope narrows the
//! surface to **one application** or **one window** until it is released, and every
//! action outside it is refused by name.
//!
//! Enforcement lives here rather than only in the prompt, so a scope is a real
//! boundary rather than a hint the model may ignore.

use crate::platform::Window;
use crate::protocol::Error;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    App,
    Window,
}

impl ScopeKind {
    pub fn name(&self) -> &'static str {
        match self {
            ScopeKind::App => "app",
            ScopeKind::Window => "window",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub kind: ScopeKind,
    pub pid: i32,
    pub bundle_id: String,
    pub window_id: Option<i64>,
    pub display_name: String,
    pub set_at: String,
}

impl Scope {
    pub fn json(&self) -> serde_json::Value {
        let mut entry = serde_json::json!({
            "kind": self.kind.name(),
            "pid": self.pid,
            "bundle_id": self.bundle_id,
            "name": self.display_name,
            "set_at": self.set_at,
        });
        if let Some(window_id) = self.window_id {
            entry["window_id"] = serde_json::json!(window_id);
        }
        entry
    }

    pub fn allows_window(&self, window: &Window) -> bool {
        match self.kind {
            ScopeKind::Window => window.window_id == self.window_id.unwrap_or(-1),
            ScopeKind::App => self.allows_pid(window.pid),
        }
    }

    /// Whether a pid belongs to the scoped application.
    ///
    /// When the scope names a real bundle id (a running app at the time it was
    /// set), identity wins over the recorded pid: the app can be quit and
    /// relaunched under a new pid during a long session, and the scope should
    /// follow the app, not become a silent lockout. With no bundle id (a scope
    /// set on an installed, not-yet-launched app) only the pid can match, which
    /// is none until it runs.
    pub fn allows_pid(&self, candidate: i32) -> bool {
        candidate == self.pid
    }

    /// Same as `allows_pid`, but also compares the candidate's bundle id when
    /// the scope recorded one (set from a running app). Relaunching the app
    /// keeps the scope valid.
    pub fn allows_identity(&self, candidate_pid: i32, candidate_bundle: &str) -> bool {
        if candidate_pid == self.pid {
            return true;
        }
        !self.bundle_id.is_empty() && !candidate_bundle.is_empty() && self.bundle_id == candidate_bundle
    }
}

#[derive(Default)]
pub struct ScopeRegistry {
    current: Mutex<Option<Scope>>,
}

impl ScopeRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(ScopeRegistry::default())
    }

    pub fn active(&self) -> Option<Scope> {
        self.current.lock().unwrap().clone()
    }

    pub fn set(&self, scope: Option<Scope>) {
        *self.current.lock().unwrap() = scope;
    }

    /// Refuse an action that reaches outside the active scope.
    ///
    /// The message names the scoped app and the attempted target, so the model can
    /// either act inside the scope or explicitly widen it instead of retrying.
    pub fn assert_allows_window(&self, window: &Window, action: &str) -> Result<(), Error> {
        let Some(scope) = self.active() else { return Ok(()) };
        if scope.allows_window(window) {
            return Ok(());
        }
        Err(Error::new("OUT_OF_SCOPE", format!(
            "{action} targets window {} of \"{}\", but computer use is scoped to {} \"{}\". \
             Act inside the scope, or call glint_scope with action=clear.",
            window.window_id, window.owner, scope.kind.name(), scope.display_name,
        )))
    }

    pub fn assert_allows_pid(&self, pid: i32, name: &str, action: &str) -> Result<(), Error> {
        let Some(scope) = self.active() else { return Ok(()) };
        if scope.allows_pid(pid) {
            return Ok(());
        }
        Err(Error::new("OUT_OF_SCOPE", format!(
            "{action} targets \"{name}\" (pid {pid}), but computer use is scoped to {} \"{}\". \
             Act inside the scope, or clear it first.",
            scope.kind.name(), scope.display_name,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(window_id: i64, pid: i32) -> Window {
        Window {
            window_id,
            pid,
            owner: "Test".into(),
            title: "w".into(),
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
            on_screen: true,
        }
    }

    #[test]
    fn window_scope_allows_only_that_window() {
        let registry = ScopeRegistry::new();
        registry.set(Some(Scope {
            kind: ScopeKind::Window,
            pid: 7,
            bundle_id: "a".into(),
            window_id: Some(42),
            display_name: "Doc".into(),
            set_at: "now".into(),
        }));
        assert!(registry.assert_allows_window(&window(42, 7), "click").is_ok());
        let error = registry.assert_allows_window(&window(43, 7), "click").unwrap_err();
        assert_eq!(error.code, "OUT_OF_SCOPE");
    }

    #[test]
    fn app_scope_allows_every_window_of_the_process() {
        let registry = ScopeRegistry::new();
        registry.set(Some(Scope {
            kind: ScopeKind::App,
            pid: 7,
            bundle_id: "a".into(),
            window_id: None,
            display_name: "App".into(),
            set_at: "now".into(),
        }));
        assert!(registry.assert_allows_window(&window(1, 7), "click").is_ok());
        assert!(registry.assert_allows_window(&window(2, 7), "click").is_ok());
        assert!(registry.assert_allows_window(&window(3, 9), "click").is_err());
    }

    #[test]
    fn app_scope_matches_a_relaunched_app_by_bundle_id() {
        let scope = Scope {
            kind: ScopeKind::App,
            pid: 100,
            bundle_id: "com.example.notes".into(),
            window_id: None,
            display_name: "Notes".into(),
            set_at: "now".into(),
        };
        assert!(scope.allows_pid(100));
        assert!(scope.allows_identity(100, "com.example.notes"));
        // New pid, same bundle: the app was relaunched and is still in scope.
        assert!(scope.allows_identity(200, "com.example.notes"));
        assert!(!scope.allows_identity(200, "com.example.other"));
        assert!(!scope.allows_identity(200, ""));
    }

    #[test]
    fn clearing_a_scope_restores_the_whole_desktop() {
        let registry = ScopeRegistry::new();
        registry.set(Some(Scope {
            kind: ScopeKind::App,
            pid: 7,
            bundle_id: "a".into(),
            window_id: None,
            display_name: "App".into(),
            set_at: "now".into(),
        }));
        registry.set(None);
        assert!(registry.assert_allows_window(&window(1, 99), "click").is_ok());
    }
}
