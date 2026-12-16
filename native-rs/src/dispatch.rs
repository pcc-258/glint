//! The tool surface: one function per protocol method, and the dispatch table.
//!
//! Every handler receives the decoded params and returns JSON-ready data, or an
//! [`Error`] carrying the stable code the host already understands. The order of
//! checks inside each handler is deliberate:
//!
//!   1. resolve the target window,
//!   2. enforce the active scope,
//!   3. ask the human for authorization if this app is not yet approved,
//!   4. mark the window as being operated,
//!   5. check the OS-level permission,
//!   6. act.
//!
//! Running the scope check before the approval dialog matters: a model fumbling
//! outside its scope never causes a dialog, so a user's attention is only requested
//! for actions that could actually proceed.

use crate::access::{authorize_app, authorize_identity};
use crate::cursor::CursorKind;
use crate::params::Params;
use crate::platform::{self, MouseButton, Window};
use crate::protocol::Error;
use crate::render;
use crate::scope::{Scope, ScopeKind};
use crate::snapshots::Snapshot;
use crate::state::state;

use serde_json::Value;

/// Dispatch one request line. Never panics: a handler's failure is a response.
pub fn dispatch(line: &str) -> String {
    let request: crate::protocol::Request = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(error) => {
            // A line that is not even a request still deserves a shaped answer,
            // otherwise a host sees silence and cannot tell what went wrong.
            let payload = serde_json::json!({
                "id": null,
                "ok": false,
                "error": {
                    "code": "INVALID_ARGUMENT",
                    "message": format!("malformed request: {error}"),
                },
            });
            return format!("{payload}\n");
        }
    };

    let id = request.id.clone();
    let params = Params::new(request.params);

    // One action at a time.
    //
    // Connections are served concurrently so a second client is not starved, but the
    // actions themselves must not interleave: "click then type" is a sequence the model
    // relies on, and two threads posting events into the same window at once can
    // deliver them in an order neither caller asked for. The Swift helper had exactly
    // this gate (`SerialGate`); it was lost in the port, and its absence only shows up
    // under concurrency - which is why it is a lock rather than a comment.
    //
    // A poisoned lock means a previous handler panicked. The work it was doing is
    // already suspect, but refusing every later call would brick the helper, so the
    // poison is recovered and the run continues.
    let gate = action_gate();
    let _guard = gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    match run(&request.method, &params) {
        Ok(value) => crate::protocol::response_line(&id, Ok(value)),
        Err(error) => crate::protocol::response_line(&id, Err(error)),
    }
}

/// How recently a physical input counts as "the user is also active".
///
/// Advisory only. The user and the agent may operate the machine at the same
/// time — shared control is the point — so this never gates an action. It is
/// reported on observations so the model knows the window may be changing
/// under the human's hands too, and should re-read before the next action.
const USER_ACTIVE_SECONDS: f64 = 2.0;

/// Whether physical input happened within `recent` seconds.
pub fn user_is_active(idle_seconds: f64, recent: f64) -> bool {
    idle_seconds < recent
}

/// The gate every request passes through.
fn action_gate() -> &'static std::sync::Mutex<()> {
    use std::sync::OnceLock;
    static GATE: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    GATE.get_or_init(|| std::sync::Mutex::new(()))
}

/// The user's recent activity as an advisory pair: `(active, idle_seconds)`.
///
/// Returned on observations and action reports so the model can tell that the
/// human is working alongside it. It must never be used to refuse an action:
/// cooperative use means the agent keeps working while the user types or moves
/// the mouse. `None` when the platform cannot report an idle clock.
fn user_activity() -> Option<(bool, f64)> {
    state().platform.seconds_since_user_input().map(|idle| (user_is_active(idle, USER_ACTIVE_SECONDS), idle))
}

/// Refuse to type into a password field.
fn guard_against_secure_input() -> Result<(), Error> {
    if state().platform.secure_input_active() {
        return Err(Error::new(
            "SECURE_INPUT_ACTIVE",
            "a password field has secure input focus; refusing to type or send keys \
             into a credential field the agent cannot see",
        ));
    }
    Ok(())
}

fn run(method: &str, params: &Params) -> Result<Value, Error> {
    match method {
        "permissions" => Ok(platform::permission_report(state().platform.as_ref())),
        "request_permissions" => request_permissions(params),
        "list_apps" => list_apps(params),
        "list_windows" => list_windows(params),
        "snapshot" => snapshot(params),
        "screenshot" => screenshot(params),
        "zoom" => zoom(params),
        "click" | "double_click" | "right_click" => click(method, params),
        "mouse_move" => mouse_move(params),
        "drag" => drag(params),
        "scroll" => scroll(params),
        "type_text" => type_text(params),
        "press_key" => press_key(params),
        "hold_key" => hold_key(params),
        "perform_action" => perform_action(params),
        "set_value" => set_value(params),
        "activate" => activate(params),
        "raise_window" => raise_window(params),
        "launch_app" => launch_app(params),
        "cursor_state" => Ok(cursor_state()),
        "cursor_set_enabled" => cursor_set_enabled(params),
        "cursor_theme" => cursor_theme(params),
        "scope" => scope_set(params),
        "scope_status" => scope_status(),
        "scope_windows" => scope_windows(params),
        "access_grant" => access_grant(params),
        "access_revoke" => access_revoke(params),
        "access_revoke_all" => access_revoke_all(),
        "shutdown" => {
            // The response must be written before the process goes away, so the
            // exit is delayed rather than immediate: the caller is waiting on this
            // line, and exiting first would look like a crash.
            //
            // This used to be a pure no-op, which left the old helper holding the
            // socket after a "shutdown": the next launch found a socket that accepted
            // and never answered, and every call after it hung to its own timeout.
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(200));
                crate::transport::cleanup();
                std::process::exit(0);
            });
            Ok(serde_json::json!({ "stopping": true }))
        }
        other => Err(Error::invalid(format!("unknown method \"{other}\""))),
    }
}

// ---- helpers ----------------------------------------------------------------

/// Find a window, or explain that it is gone.
fn require_window(window_id: i64) -> Result<Window, Error> {
    state()
        .platform
        .find_window(window_id)?
        .ok_or_else(|| Error::not_found(format!("window {window_id} is gone; list windows again")))
}

/// Pixels per point for a window, from its own display.
///
/// Coordinates in pixels always belong to the window that was screenshotted: a
/// capture of another window (or on another display) must not change how x,y map
/// for this window. The platform answers per window; the stored last-capture
/// scale is only a fallback for a platform that cannot.
fn scale_for(window: &Window) -> f64 {
    let scale = state().platform.window_scale(window);
    if scale > 0.0 { scale } else { *state().last_scale.lock().unwrap() }
}

fn authorize(pid: i32, action: &str) -> Result<platform::AppIdentity, Error> {
    authorize_app(state().platform.as_ref(), &state().access, pid, action)
}

fn authorize_as(identity: platform::AppIdentity, action: &str) -> Result<platform::AppIdentity, Error> {
    authorize_identity(state().platform.as_ref(), &state().access, identity, action)
}

/// Whether the active scope admits `pid` (and its bundle id, for an app scope).
///
/// An app scope recorded the pid it was set on. If the app was quit and
/// relaunched during a long session the pid changed, and matching only the old
/// pid would lock the agent out of the one app it was scoped to. When the scope
/// names a bundle id, the current process's bundle id decides instead.
fn scope_allows_pid(pid: i32, name: &str, action: &str) -> Result<(), Error> {
    let Some(scope) = state().scopes.active() else { return Ok(()) };
    if scope.kind == ScopeKind::App && !scope.bundle_id.is_empty() && pid != scope.pid {
        let identity = state().platform.identify(pid);
        if scope.allows_identity(pid, &identity.bundle_id) {
            return Ok(());
        }
    }
    state().scopes.assert_allows_pid(pid, name, action)
}

/// Scope check for an identity already resolved (possibly a not-yet-running app
/// with pid -1, or a been-relaunched app whose pid changed).
fn scope_allows_identity(identity: &platform::AppIdentity, action: &str) -> Result<(), Error> {
    let Some(scope) = state().scopes.active() else { return Ok(()) };
    if scope.kind == ScopeKind::App && !scope.bundle_id.is_empty()
        && scope.allows_identity(identity.pid, &identity.bundle_id)
    {
        return Ok(());
    }
    state().scopes.assert_allows_pid(identity.pid, &identity.name, action)
}

/// Re-read a token's element from the live window and require that the control
/// at its index still has the same role and label.
///
/// Returns the element with its *fresh* frame (the stored one may be stale
/// after a scroll, animation or rebuild). Every token-addressed action runs
/// this: a window that rebuilt its tree can put a different control at the same
/// index, and silently clicking or typing into that control is the one failure
/// mode that cannot be detected afterwards.
fn verify_token_live(token: &str, window: &Window)
    -> Result<(crate::platform::Element, usize), Error> {
    let (element, depth) = state()
        .snapshots
        .resolve_in(token, Some(window.pid), Some(window.window_id))
        .ok_or_else(|| Error::not_found(format!(
            "element token \"{token}\" is not part of a live snapshot for this window; \
             take a fresh snapshot"
        )))?;
    if let Ok(live) = state().platform.accessibility(window.window_id, element.index + 1, depth.max(1)) {
        match live.iter().find(|candidate| candidate.index == element.index) {
            Some(candidate) if candidate.role == element.role && candidate.label == element.label => {
                // Still the same control. Prefer the live frame: it is what is on
                // screen now (after scrolling or animation).
                let fresh = if candidate.width > 0.0 && candidate.height > 0.0 {
                    candidate.clone()
                } else {
                    element
                };
                return Ok((fresh, depth));
            }
            Some(candidate) => {
                return Err(Error::new(
                    "STALE_TOKEN",
                    format!(
                        "element {token} was {} \"{}\", but the window now reports {} \"{}\"; \
                         take a fresh snapshot before acting",
                        element.role, element.label, candidate.role, candidate.label
                    ),
                ));
            }
            None => {
                return Err(Error::new(
                    "STALE_TOKEN",
                    format!(
                        "element {token} is no longer in the window's accessibility tree; \
                         take a fresh snapshot before acting"
                    ),
                ));
            }
        }
    }
    // The live tree could not be read right now; fall back to the stored element
    // rather than pretending the token is stale.
    Ok((element, depth))
}

/// Resolve a click target into a top-left global point plus a label to report.
fn resolve_target(params: &Params, window: &Window, scale: f64)
    -> Result<(f64, f64, String), Error> {
    if let Some(token) = params.string("element_token") {
        if !token.is_empty() {
            let (element, _) = verify_token_live(&token, window)?;
            if element.width <= 0.0 || element.height <= 0.0 {
                return Err(Error::invalid(format!(
                    "element {} reports an empty bounds; address it with screenshot pixels instead",
                    render::describe_token(&token)
                )));
            }
            return Ok((
                element.mid_x(),
                element.mid_y(),
                format!("element {} {}", render::describe_token(&token), element.role),
            ));
        }
    }

    let (Some(x), Some(y)) = (params.double("x"), params.double("y")) else {
        return Err(Error::invalid("provide either element_token or screenshot pixel x,y"));
    };

    let global = if params.bool("relative").unwrap_or(false) {
        // Integer thousandths of the window rect.
        (
            window.x + window.width * x / 1000.0,
            window.y + window.height * y / 1000.0,
        )
    } else if params.bool("window_points").unwrap_or(false) {
        (window.x + x, window.y + y)
    } else {
        (window.x + x / scale, window.y + y / scale)
    };

    // Reject points outside the window so a bad conversion never clicks the desktop.
    if !window.contains(global.0, global.1, 2.0) {
        return Err(Error::invalid(format!(
            "point ({},{}) maps outside window {} bounds; take a fresh screenshot",
            x as i64, y as i64, window.window_id
        )));
    }
    Ok((global.0, global.1, format!("pixel ({},{})", x as i64, y as i64)))
}

/// Where a process-scoped action goes: an explicit window, or just the process.
struct ProcessTarget {
    pid: i32,
    window: Option<Window>,
}

/// Resolve either `window_id` or `pid` for actions that do not need geometry.
///
/// Key events are delivered to a process, not a window, so requiring a window would
/// make it impossible to send cmd+n to an app with no window open yet.
fn resolve_process_target(params: &Params) -> Result<ProcessTarget, Error> {
    if let Some(window_id) = params.int("window_id") {
        let window = require_window(window_id)?;
        return Ok(ProcessTarget { pid: window.pid, window: Some(window) });
    }
    if let Some(pid) = params.int("pid") {
        let pid = pid as i32;
        let identity = state().platform.identify(pid);
        if !identity.approvable && identity.bundle_id.is_empty() && identity.name == format!("pid {pid}") {
            return Err(Error::not_found(format!("no running application with pid {pid}")));
        }
        // Attach the app's main window when there is one, purely for reporting the
        // agent cursor position; a windowless app is still a valid target.
        let windows = state().platform.list_windows(Some(pid), true)?;
        let main = windows.into_iter().max_by(|a, b| {
            let left = a.width * a.height;
            let right = b.width * b.height;
            left.partial_cmp(&right).unwrap_or(std::cmp::Ordering::Equal)
        });
        return Ok(ProcessTarget { pid, window: main });
    }
    Err(Error::invalid("provide either window_id or pid"))
}

/// The shared tail of every action response: what was touched, where, and the two
/// promises the product exists to keep.
fn action_report(method: &str, window: &Window, target: (f64, f64),
                 extra: Value) -> Value {
    let position = state().platform.overlay().position();
    let mut result = serde_json::json!({
        "method": method,
        "window_id": window.window_id,
        "pid": window.pid,
        "target_global": { "x": target.0, "y": target.1 },
        "agent_cursor": { "x": position.0, "y": position.1 },
        "real_cursor_untouched": true,
        "focus_unchanged": true,
    });
    // Advisory: the user may be operating the machine at the same time. Shared
    // control is allowed, so this never blocks; it just tells the model a human
    // is also active and a re-read before the next action is wise.
    if let Some((active, idle)) = user_activity() {
        result["user_active"] = serde_json::json!(active);
        result["user_idle_seconds"] = serde_json::json!((idle * 1000.0).round() / 1000.0);
    }
    if let (Some(map), Some(extra)) = (result.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            map.insert(key.clone(), value.clone());
        }
    }
    result
}

fn screen_recording_required() -> Error {
    Error::permission(
        "Screen Recording permission is required to read window contents; call request_permissions",
    )
}

fn accessibility_required() -> Error {
    Error::permission(
        "Accessibility permission is required to deliver input; call request_permissions",
    )
}

/// Base64 for an image payload.
///
/// Hand-rolled rather than a crate: it is one small loop, and the payload is the
/// only place base64 is needed.
fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 4);
    for chunk in bytes.chunks(3) {
        let (b0, b1, b2) = (chunk[0], chunk.get(1).copied(), chunk.get(2).copied());
        let triple = (b0 as u32) << 16
            | (b1.unwrap_or(0) as u32) << 8
            | (b2.unwrap_or(0) as u32);
        out.push(TABLE[(triple >> 18) as usize & 63] as char);
        out.push(TABLE[(triple >> 12) as usize & 63] as char);
        out.push(if b1.is_some() { TABLE[(triple >> 6) as usize & 63] as char } else { '=' });
        out.push(if b2.is_some() { TABLE[triple as usize & 63] as char } else { '=' });
    }
    out
}

/// A cheap fingerprint of an element list, for detecting that the tree settled.
fn element_signature(elements: &[crate::platform::Element]) -> Vec<String> {
    // Includes enabled/focused/actions and the frame (rounded to whole points):
    // a button becoming enabled or a panel sliding in is a change the diff
    // reports, so settle must wait for it too, not only for text changes.
    elements
        .iter()
        .map(|e| format!(
            "{}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{},{},{},{}",
            e.index, e.role, e.label, e.value,
            e.enabled, e.focused, e.actions.join(","),
            e.x.round() as i64, e.y.round() as i64,
            e.width.round() as i64, e.height.round() as i64,
        ))
        .collect()
}

/// Enrich one window's JSON with its display's pixel scale, so the model can
/// convert screenshot pixels without taking a capture first.
fn window_json(window: &Window) -> serde_json::Value {
    let mut entry = platform::window_to_json(window);
    entry["scale"] = serde_json::json!(state().platform.window_scale(window));
    entry
}

fn windows_json(windows: &[Window]) -> Vec<serde_json::Value> {
    windows.iter().map(window_json).collect()
}

// ---- observation ------------------------------------------------------------

fn request_permissions(params: &Params) -> Result<Value, Error> {
    let which = params.string("which").unwrap_or_else(|| "all".into()).to_lowercase();
    let wants_accessibility = which == "all" || which == "accessibility";
    let wants_screen = which == "all" || which == "screen-recording" || which == "screen_recording";

    let mut result = serde_json::Map::new();
    if wants_accessibility {
        result.insert(
            "accessibility_requested".into(),
            serde_json::json!(state().platform.request_accessibility()),
        );
    }
    if wants_screen {
        result.insert(
            "screen_recording_requested".into(),
            serde_json::json!(state().platform.request_screen_recording()),
        );
    }

    // Deep link to the exact pane, so a user whose switch is already off does not
    // have to hunt through System Settings.
    if let Some(pane) = params.string("open_pane") {
        match pane.to_lowercase().as_str() {
            "accessibility" => state().platform.open_privacy_pane("Accessibility"),
            "screen-recording" | "screen_recording" | "screen" => {
                state().platform.open_privacy_pane("ScreenCapture")
            }
            _ => {}
        }
    }

    let report = platform::permission_report(state().platform.as_ref());
    if let Some(source) = report.as_object() {
        for (key, value) in source {
            result.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    Ok(Value::Object(result))
}

fn list_apps(params: &Params) -> Result<Value, Error> {
    let mut apps = state().platform.running_apps();
    if !params.bool("running_only").unwrap_or(false) {
        let running_ids: Vec<String> = apps.iter().map(|app| app.bundle_id.clone()).collect();
        let running_names: Vec<String> = apps.iter().map(|app| app.name.clone()).collect();
        for app in state().platform.installed_apps() {
            if !running_ids.contains(&app.bundle_id) && !running_names.contains(&app.name) {
                apps.push(app);
            }
        }
    }
    if let Some(query) = params.string("query") {
        let needle = query.to_lowercase();
        if !needle.is_empty() {
            apps.retain(|app| {
                app.name.to_lowercase().contains(&needle)
                    || app.bundle_id.to_lowercase().contains(&needle)
            });
        }
    }
    Ok(serde_json::json!({
        "apps": apps.iter().map(|app| app.json()).collect::<Vec<_>>(),
        "count": apps.len(),
    }))
}

fn list_windows(params: &Params) -> Result<Value, Error> {
    let pid = params.int("pid").map(|pid| pid as i32);
    let on_screen_only = params.bool("on_screen_only").unwrap_or(false);
    let mut windows = state().platform.list_windows(pid, on_screen_only)?;
    if let Some(query) = params.string("query") {
        let needle = query.to_lowercase();
        if !needle.is_empty() {
            windows.retain(|window| {
                window.title.to_lowercase().contains(&needle)
                    || window.owner.to_lowercase().contains(&needle)
            });
        }
    }
    Ok(serde_json::json!({
        "windows": windows_json(&windows),
        "count": windows.len(),
        "coordinate_space": "top-left global points; screens union origin",
        "screens_union": state().platform.screens_union(),
        "displays": state().platform.list_displays(),
    }))
}

fn snapshot(params: &Params) -> Result<Value, Error> {
    let window_id = params.require_int("window_id")?;
    let window = require_window(window_id)?;
    state().scopes.assert_allows_window(&window, "this action")?;
    authorize(window.pid, "读取窗口内容")?;
    state().platform.overlay().show_badge(&window, "Glint 正在读取");

    let max_elements = params.int("max_elements").unwrap_or(250).max(1) as usize;
    let max_depth = params.int("max_depth").unwrap_or(25).max(1) as usize;
    let query = params.string("query");

    let mut elements = state().platform.accessibility(window_id, max_elements, max_depth)?;
    // Optional settle: after an action the UI may still be animating or loading.
    // `settle_ms` asks the helper to keep re-reading until the tree stops changing
    // (or the budget runs out), so the model gets the settled state instead of
    // adding its own sleep. This is the "settle & observe" step from the write-ups.
    let settle_ms = params.int("settle_ms").unwrap_or(0).clamp(0, 5000) as u64;
    if settle_ms > 0 {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(settle_ms);
        let mut last_signature = element_signature(&elements);
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(120));
            let next = state().platform.accessibility(window_id, max_elements, max_depth)?;
            let signature = element_signature(&next);
            if signature == last_signature {
                elements = next;
                break;
            }
            last_signature = signature;
            elements = next;
        }
    }
    let truncated = elements.len() >= max_elements;
    let query_active = query.as_deref().map(|q| !q.is_empty()).unwrap_or(false);
    if query_active {
        let needle = query.as_deref().unwrap_or("").to_lowercase();
        elements.retain(|element| {
            let haystack = format!(
                "{} {} {} {} {}",
                element.label, element.value, element.role,
                element.role_description, element.subrole
            ).to_lowercase();
            haystack.contains(&needle)
        });
    }

    let id = state().snapshots.next_id();
    let snapshot = Snapshot {
        id: id.clone(),
        pid: window.pid,
        window_id,
        window_title: window.title.clone(),
        window_x: window.x,
        window_y: window.y,
        window_width: window.width,
        window_height: window.height,
        elements,
        truncated,
        max_depth,
        previous: None,
    };
    // Diff baseline: the previous *unfiltered* tree of this window. A filtered
    // read is kept for its tokens but never becomes the baseline, so a later
    // full read is not told every hidden row was "added".
    let replaced = state().snapshots.put(snapshot.clone(), !query_active);

    let mut result = serde_json::json!({
        "snapshot_id": id,
        "window_id": window_id,
        "pid": window.pid,
        "title": window.title,
        "truncated": snapshot.truncated,
        "element_count": snapshot.elements.len(),
        "invalidated_snapshot_ids": state().snapshots.last_invalidated(),
        "window_frame": {
            "x": window.x, "y": window.y,
            "width": window.width, "height": window.height,
        },
        "scale": state().platform.window_scale(&window),
    });
    // Advisory only: a human using the machine at the same time is fine and
    // expected; knowing it helps the model re-read a shared window more often.
    if let Some((active, idle)) = user_activity() {
        result["user_active"] = serde_json::json!(active);
        result["user_idle_seconds"] = serde_json::json!((idle * 1000.0).round() / 1000.0);
    }

    let format = params.string("tree_format").unwrap_or_else(|| "markdown".into()).to_lowercase();
    // `since_previous` is on by default for markdown: re-reading a window that only
    // changed one line should not cost the whole tree again. The caller can pass
    // since_previous=false to force the full tree, and a first read is always full.
    let since_previous = params.bool("since_previous").unwrap_or(true);
    let unfiltered = query.as_deref().map(|q| q.is_empty()).unwrap_or(true);
    // Compute the diff whenever the previous tree is comparable, even when the
    // caller asked for the full tree: `changed` / `added` / `changed_indices` /
    // `removed` are facts about the tree that glint_script tests `if changed` on,
    // and a full re-read of an unchanged window must not report "changed".
    let diff = if unfiltered {
        replaced.as_deref().and_then(|previous| render::diff_snapshots(previous, &snapshot))
    } else {
        None
    };
    let use_diff = format == "markdown" && since_previous && diff.is_some();
    if format == "markdown" || format == "both" {
        result["tree_markdown"] = match (&diff, use_diff) {
            (Some(diff), true) => serde_json::json!(diff.text),
            _ => serde_json::json!(render::render_markdown(&snapshot, query.as_deref())),
        };
    }
    if let Some(diff) = &diff {
        if use_diff {
            result["tree_is_diff"] = serde_json::json!(true);
        }
        // Whether anything actually changed since the previous read of this window,
        // and what: `glint_script` tests `if changed` on this instead of sniffing
        // the sentence in the tree text, and the model gets the index lists for
        // free when it wants to look at just the changed rows.
        result["changed"] = serde_json::json!(diff.changed_count > 0);
        result["changed_count"] = serde_json::json!(diff.changed_count);
        result["added"] = serde_json::json!(diff.added);
        result["changed_indices"] = serde_json::json!(diff.changed);
        result["removed"] = serde_json::json!(diff.removed);
    }
    if format == "elements" || format == "both" {
        result["elements"] = serde_json::json!(render::render_elements(&snapshot));
    }
    if snapshot.elements.is_empty() {
        // Stated rather than implied: an empty tree has a cause, and the model needs
        // to know to fall back to pixels instead of retrying blindly.
        result["degraded_reason"] = serde_json::json!("ax_window_unresolved");
    }
    Ok(result)
}

fn screenshot(params: &Params) -> Result<Value, Error> {
    if let Some(display_id) = params.int("display_id") {
        // A display screenshot shows every app on that screen, which would step
        // over a window or app scope: a scope is a real boundary, so it is
        // refused while one is active rather than leaking the rest of the screen.
        if let Some(scope) = state().scopes.active() {
            return Err(Error::new(
                "OUT_OF_SCOPE",
                format!(
                    "a whole-display screenshot includes windows outside the active scope ({} \"{}\"); \
                     screenshot the scoped window, or clear the scope with glint_scope first",
                    scope.kind.name(), scope.display_name
                ),
            ));
        }
        if !state().platform.screen_recording_granted() {
            return Err(screen_recording_required());
        }
        let capture = state().platform.capture_display(
            display_id as u32,
            params.int("max_dimension").map(|n| n as u32),
        )?;
        return Ok(serde_json::json!({
            "display_id": display_id,
            "pixel_width": capture.pixel_width,
            "pixel_height": capture.pixel_height,
            "scale": capture.scale,
            "coordinate_space": "display-screenshot-pixels",
            "mime_type": "image/png",
            "data": base64(&capture.png),
        }));
    }

    let window_id = params.require_int("window_id")?;
    let window = require_window(window_id)?;
    state().scopes.assert_allows_window(&window, "this action")?;
    let identity = authorize(window.pid, "截图")?;
    state().platform.overlay().show_badge(&window, "Glint 正在截屏");

    if !state().platform.screen_recording_granted() {
        return Err(screen_recording_required());
    }

    let capture = state().platform.capture_window(
        window_id,
        params.int("max_dimension").map(|n| n as u32),
    )?;
    *state().last_scale.lock().unwrap() = capture.scale;
    Ok(serde_json::json!({
        "window_id": window_id,
        "pid": window.pid,
        "title": window.title,
        "pixel_width": capture.pixel_width,
        "pixel_height": capture.pixel_height,
        "scale": capture.scale,
        "window_frame": {
            "x": window.x, "y": window.y,
            "width": window.width, "height": window.height,
        },
        "coordinate_space": "screenshot-pixels",
        "mime_type": "image/png",
        "app": identity.name,
        "data": base64(&capture.png),
    }))
}

fn zoom(params: &Params) -> Result<Value, Error> {
    let window_id = params.require_int("window_id")?;
    let window = require_window(window_id)?;
    state().scopes.assert_allows_window(&window, "this action")?;
    authorize(window.pid, "截图")?;
    state().platform.overlay().show_badge(&window, "Glint 正在放大");

    if !state().platform.screen_recording_granted() {
        return Err(screen_recording_required());
    }

    // Coordinates are screenshot pixels (the schema says so), so an omitted
    // right/bottom edge must be the window's size in pixels, not in points: on a
    // 2x display the point size would crop only the top-left quadrant.
    let scale = scale_for(&window);
    let x1 = params.double("x1").unwrap_or(0.0);
    let y1 = params.double("y1").unwrap_or(0.0);
    let x2 = params.double("x2").unwrap_or(window.width * scale);
    let y2 = params.double("y2").unwrap_or(window.height * scale);
    if x2 <= x1 || y2 <= y1 {
        return Err(Error::invalid("zoom region must have positive width and height"));
    }

    let cropped = state().platform.crop_region(window_id, x1, y1, x2, y2, 24.0)?;
    Ok(serde_json::json!({
        "window_id": window_id,
        "region": { "x1": x1, "y1": y1, "x2": x2, "y2": y2 },
        "pixel_width": cropped.pixel_width,
        "pixel_height": cropped.pixel_height,
        "scale": cropped.scale,
        "mime_type": "image/png",
        "data": base64(&cropped.png),
    }))
}

// ---- input ------------------------------------------------------------------

fn click(method: &str, params: &Params) -> Result<Value, Error> {
    let window_id = params.require_int("window_id")?;
    let window = require_window(window_id)?;
    state().scopes.assert_allows_window(&window, "this action")?;
    authorize(window.pid, "点击")?;
    state().platform.overlay().show_badge(&window, "Glint 正在点击");

    if !state().platform.accessibility_trusted() {
        return Err(accessibility_required());
    }

    let mut effective = params.clone();
    if method == "double_click" {
        effective = effective.with("count", serde_json::json!(2));
    }
    if method == "right_click" {
        effective = effective.with("button", serde_json::json!("right"));
    }

    let (mut x, mut y, label) = resolve_target(&effective, &window, scale_for(&window))?;
    // If the target is an element token, make sure it is actually in view: an
    // element in the tree can be scrolled out of its container, and clicking its
    // stored frame would then land on whatever is at those coordinates instead.
    // After scrolling, the element's frame on screen may have moved, so the live
    // frame is read back and used for the click rather than the pre-scroll one.
    if let Some(token) = effective.string("element_token") {
        if !token.is_empty() {
            if let Some((element, depth)) = state()
                .snapshots
                .resolve_in(&token, Some(window.pid), Some(window.window_id))
            {
                if state().platform.scroll_to_visible(window_id, element.index).unwrap_or(false) {
                    if let Ok(live) = state().platform.accessibility(window_id, element.index + 1, depth.max(1)) {
                        if let Some(scrolled) = live.iter().find(|candidate| candidate.index == element.index) {
                            if scrolled.width > 0.0 && scrolled.height > 0.0 {
                                x = scrolled.mid_x();
                                y = scrolled.mid_y();
                            }
                        }
                    }
                }
            }
        }
    }
    let button = MouseButton::from_name(effective.string("button").as_deref());
    let count = effective.int("count").unwrap_or(1).clamp(1, 3) as u8;
    let modifiers = effective.string_list("modifiers");
    let animate = effective.bool("animate").unwrap_or(true);
    let duration_ms = effective.int("move_duration_ms").unwrap_or(160).max(0) as u64;

    if animate {
        state().platform.overlay().animate_to(x, y, duration_ms, button);
    } else {
        state().platform.overlay().set_position(x, y);
    }
    state().platform.click(window.pid, x, y, button, count, &modifiers)?;
    if animate {
        state().platform.overlay().ripple(button);
    }

    Ok(action_report(method, &window, (x, y), serde_json::json!({
        "target": label,
        "button": button.name(),
        "count": count,
        "delivered_via": state().platform.input_delivery_name(),
    })))
}

fn mouse_move(params: &Params) -> Result<Value, Error> {
    let window_id = params.require_int("window_id")?;
    let window = require_window(window_id)?;
    state().scopes.assert_allows_window(&window, "this action")?;
    authorize(window.pid, "悬停")?;
    state().platform.overlay().show_badge(&window, "Glint 正在移动");

    // A move with no coordinates and no token re-centres the cursor on the window.
    let has_token = params.string("element_token").map(|t| !t.is_empty()).unwrap_or(false);
    if params.double("x").is_none() && !has_token {
        let center = (window.mid_x(), window.mid_y());
        state().platform.overlay().animate_to(
            center.0, center.1,
            params.int("move_duration_ms").unwrap_or(160).max(0) as u64,
            MouseButton::Left,
        );
        state().platform.move_pointer(window.pid, center.0, center.1)?;
        return Ok(action_report("mouse_move", &window, center, serde_json::json!({})));
    }

    let (x, y, label) = resolve_target(params, &window, scale_for(&window))?;
    state().platform.overlay().animate_to(
        x, y, params.int("move_duration_ms").unwrap_or(160).max(0) as u64, MouseButton::Left,
    );
    state().platform.move_pointer(window.pid, x, y)?;
    Ok(action_report("mouse_move", &window, (x, y), serde_json::json!({ "target": label })))
}

fn drag(params: &Params) -> Result<Value, Error> {
    let window_id = params.require_int("window_id")?;
    let window = require_window(window_id)?;
    state().scopes.assert_allows_window(&window, "this action")?;
    authorize(window.pid, "拖拽")?;
    state().platform.overlay().show_badge(&window, "Glint 正在拖拽");

    if !state().platform.accessibility_trusted() {
        return Err(accessibility_required());
    }

    let scale = scale_for(&window);
    let point = |prefix: &str| -> Result<(f64, f64), Error> {
        let mut view = serde_json::Map::new();
        if let Some(value) = params.raw().get(format!("{prefix}_x")) {
            view.insert("x".into(), value.clone());
        }
        if let Some(value) = params.raw().get(format!("{prefix}_y")) {
            view.insert("y".into(), value.clone());
        }
        if let Some(value) = params.raw().get(format!("{prefix}_element_token")) {
            view.insert("element_token".into(), value.clone());
        }
        for key in ["relative", "window_points"] {
            if let Some(value) = params.raw().get(key) {
                view.insert(key.into(), value.clone());
            }
        }
        let nested = Params::new(Value::Object(view));
        let (x, y, _) = resolve_target(&nested, &window, scale)?;
        Ok((x, y))
    };

    let from = point("from")?;
    let to = point("to")?;
    let duration_ms = params.int("duration_ms").unwrap_or(420).max(60) as u64;
    let modifiers = params.string_list("modifiers");

    state().platform.overlay().animate_to(from.0, from.1, 140, MouseButton::Left);
    state().platform.drag(window.pid, from, to, duration_ms, &modifiers)?;
    state().platform.overlay().animate_to(to.0, to.1, (duration_ms / 2).max(60), MouseButton::Left);
    state().platform.overlay().ripple(MouseButton::Left);

    Ok(action_report("drag", &window, to, serde_json::json!({
        "from": [from.0, from.1],
        "to": [to.0, to.1],
        "duration_ms": duration_ms,
        "delivered_via": state().platform.input_delivery_name(),
    })))
}

fn scroll(params: &Params) -> Result<Value, Error> {
    let window_id = params.require_int("window_id")?;
    let window = require_window(window_id)?;
    state().scopes.assert_allows_window(&window, "this action")?;
    authorize(window.pid, "滚动")?;
    state().platform.overlay().show_badge(&window, "Glint 正在滚动");

    if !state().platform.accessibility_trusted() {
        return Err(accessibility_required());
    }

    let at = if params.double("x").is_some() || params.string("element_token").is_some() {
        let (x, y, _) = resolve_target(params, &window, scale_for(&window))?;
        (x, y)
    } else {
        (window.mid_x(), window.mid_y())
    };

    // dx/dy in "lines"; positive dy scrolls content up (wheel down).
    let amount = params.int("amount").unwrap_or(3);
    let mut delta_y = params.int("dy").unwrap_or(0);
    let mut delta_x = params.int("dx").unwrap_or(0);
    match params.string("direction").unwrap_or_default().to_lowercase().as_str() {
        "up" => delta_y = -amount,
        "down" => delta_y = amount,
        "left" => delta_x = -amount,
        "right" => delta_x = amount,
        _ => {}
    }
    if delta_x == 0 && delta_y == 0 {
        return Err(Error::invalid("scroll needs dx/dy or direction plus amount"));
    }
    let pixels_per_line = params.int("pixels_per_line").unwrap_or(48).clamp(1, 400);

    state().platform.overlay().set_position(at.0, at.1);
    state().platform.scroll(
        window.pid, at.0, at.1,
        (delta_x * pixels_per_line) as i32,
        (delta_y * pixels_per_line) as i32,
        &params.string_list("modifiers"),
    )?;

    Ok(action_report("scroll", &window, at, serde_json::json!({
        "dx": delta_x,
        "dy": delta_y,
        "pixels_per_line": pixels_per_line,
    })))
}

fn type_text(params: &Params) -> Result<Value, Error> {
    let window_id = params.require_int("window_id")?;
    let window = require_window(window_id)?;
    state().scopes.assert_allows_window(&window, "this action")?;
    authorize(window.pid, "输入文字")?;
    guard_against_secure_input()?;
    state().platform.overlay().show_badge(&window, "Glint 正在输入");

    if !state().platform.accessibility_trusted() {
        return Err(accessibility_required());
    }
    let text = params.require_string("text")?;
    let interval_ms = params.int("interval_ms").unwrap_or(4).max(0) as u64;

    // Prefer AX insert into a known element: it is instant, unicode-safe and does
    // not race with the target's own key handling.
    if let Some(token) = params.string("element_token") {
        if !token.is_empty() {
            let (element, _) = verify_token_live(&token, &window)?;
            if state().platform.insert_text(window_id, element.index, &text)? {
                return Ok(action_report("type_text", &window,
                    (element.mid_x(), element.mid_y()), serde_json::json!({
                        "characters": text.chars().count(),
                        "delivered_via": "accessibility:set selected text",
                    })));
            }
            // Fall through to synthesized key events when the AX API refuses.
        }
    }

    let at = if params.double("x").is_some() {
        let (x, y, _) = resolve_target(params, &window, scale_for(&window))?;
        (x, y)
    } else {
        (window.mid_x(), window.mid_y())
    };
    state().platform.overlay().set_position(at.0, at.1);
    state().platform.overlay().flash("typing");
    let sent = state().platform.type_text(window.pid, &text, interval_ms)?;

    Ok(action_report("type_text", &window, at, serde_json::json!({
        "characters": text.chars().count(),
        "events": sent,
        "delivered_via": state().platform.input_delivery_name(),
    })))
}

/// Combine `key` with an optional separate `modifiers` list, which hosts often use.
fn chord_from(params: &Params) -> Result<String, Error> {
    let key = params.require_string("key")?;
    let extra = params.string_list("modifiers");
    if extra.is_empty() {
        return Ok(key);
    }
    Ok(format!("{}+{key}", extra.join("+")))
}

fn press_key(params: &Params) -> Result<Value, Error> {
    // Key events are process-scoped, so a window is optional: an app with no window
    // at all (freshly launched, or between documents) still receives cmd+n.
    let target = resolve_process_target(params)?;
    let name = target
        .window
        .as_ref()
        .map(|window| window.owner.clone())
        .unwrap_or_else(|| format!("pid {}", target.pid));
    scope_allows_pid(target.pid, &name, "this action")?;
    authorize(target.pid, "发送快捷键")?;
    guard_against_secure_input()?;
    if let Some(window) = &target.window {
        state().platform.overlay().show_badge(window, "Glint 正在按键");
    }
    if !state().platform.accessibility_trusted() {
        return Err(accessibility_required());
    }

    let chord = chord_from(params)?;
    if crate::keys::parse_chord(&chord).is_none() {
        return Err(Error::invalid(format!(
            "unknown key chord \"{chord}\"; use names like cmd+shift+t, return, escape, up"
        )));
    }
    let repeats = params.int("repeats").unwrap_or(1).clamp(1, 100) as u8;
    state().platform.press_key(target.pid, &chord, repeats)?;
    state().platform.overlay().flash(&chord);

    match &target.window {
        Some(window) => Ok(action_report("press_key", window,
            (window.mid_x(), window.mid_y()), serde_json::json!({
                "key": chord,
                "repeats": repeats,
                "pid": target.pid,
                "delivered_via": state().platform.input_delivery_name(),
            }))),
        None => Ok(serde_json::json!({
            "method": "press_key",
            "key": chord,
            "repeats": repeats,
            "pid": target.pid,
            "real_cursor_untouched": true,
            "focus_unchanged": true,
            "delivered_via": state().platform.input_delivery_name(),
        })),
    }
}

fn hold_key(params: &Params) -> Result<Value, Error> {
    let target = resolve_process_target(params)?;
    let name = target
        .window
        .as_ref()
        .map(|window| window.owner.clone())
        .unwrap_or_else(|| format!("pid {}", target.pid));
    scope_allows_pid(target.pid, &name, "this action")?;
    authorize(target.pid, "按住按键")?;
    let chord = chord_from(params)?;
    let down = params.bool("down").unwrap_or(true);
    // Letting go is never refused: a release is how a hold is undone, and
    // blocking it would leave a key stuck down on the target.
    if down {
        guard_against_secure_input()?;
    }
    if let Some(window) = &target.window {
        state().platform.overlay().show_badge(window, "Glint 正在按键");
    }
    state().platform.hold_key(target.pid, &chord, down)?;

    match &target.window {
        Some(window) => Ok(action_report("hold_key", window,
            (window.mid_x(), window.mid_y()), serde_json::json!({
                "key": chord, "down": down, "pid": target.pid,
            }))),
        None => Ok(serde_json::json!({
            "method": "hold_key",
            "key": chord,
            "down": down,
            "pid": target.pid,
            "real_cursor_untouched": true,
            "focus_unchanged": true,
        })),
    }
}

// ---- accessibility actions ---------------------------------------------------

/// Pick the one application a query means, or `None` if it is ambiguous.
///
/// Split out from `resolve_app` so the tiers can be tested without a screen: this is
/// pure logic over a list, and it is the part that decides which app an agent is
/// allowed to drive.
fn pick(apps: &[platform::AppInfo], needle: &str) -> Option<platform::AppInfo> {
    // Tier 1: the whole bundle id or the whole name.
    if let Some(exact) = apps.iter().find(|app| {
        app.bundle_id.to_lowercase() == needle || app.name.to_lowercase() == needle
    }) {
        return Some(exact.clone());
    }

    // Tier 2: one whole bundle-id component (`finder` in `com.apple.finder`), or one
    // whole word of the display name. A whole component is a much stronger signal
    // than a substring, because it cannot also match a different app's *suffix*.
    let is_component = |bundle_id: &str| {
        bundle_id.to_lowercase().split('.').any(|component| component == needle)
    };
    let is_word = |name: &str| {
        name.to_lowercase()
            .split(|character: char| character.is_whitespace() || character.is_ascii_punctuation())
            .any(|word| word == needle)
    };
    let strong: Vec<platform::AppInfo> = apps
        .iter()
        .filter(|app| is_component(&app.bundle_id) || is_word(&app.name))
        .cloned()
        .collect();
    if strong.len() == 1 {
        return Some(strong[0].clone());
    }
    if strong.len() > 1 {
        // Two apps really do claim this name; guessing would scope the agent to the
        // wrong application, so it is refused rather than approximated.
        return None;
    }

    // Tier 3: a substring of either, accepted only when it is unambiguous.
    let partial: Vec<platform::AppInfo> = apps
        .iter()
        .filter(|app| {
            app.bundle_id.to_lowercase().contains(needle)
                || app.name.to_lowercase().contains(needle)
        })
        .cloned()
        .collect();
    if partial.len() == 1 {
        return Some(partial[0].clone());
    }
    None
}

/// Which snapshot, pid and window a token refers to.
fn token_owner(token: &str) -> Option<(String, i32, i64)> {
    let (snapshot_id, _) = crate::snapshots::split_token(token)?;
    let (pid, window_id) = state().snapshots.owner(snapshot_id)?;
    Some((snapshot_id.to_string(), pid, window_id))
}

fn perform_action(params: &Params) -> Result<Value, Error> {
    let token = params.require_string("element_token")?;
    let action = params.require_string("action")?;

    if let Some((_snapshot_id, pid, window_id)) = token_owner(&token) {
        authorize(pid, "操作控件")?;
        if let Some(window) = state().platform.find_window(window_id)? {
            state().scopes.assert_allows_window(&window, "this action")?;
            state().platform.overlay().show_badge(&window, "Glint 正在操作");
        }
    }

    let (_, pid, window_id) = token_owner(&token)
        .ok_or_else(|| Error::not_found(format!("element token \"{token}\" has no owner")))?;
    let window = state()
        .platform
        .find_window(window_id)?
        .ok_or_else(|| Error::not_found(format!("window {window_id} is gone; list windows again")))?;
    let (element, _) = verify_token_live(&token, &window)?;

    state().platform.perform_action(window_id, element.index, &action).map_err(|error| {
        Error::operation(format!(
            "AX action \"{action}\" on {token} failed: {}; available: {}",
            error.message,
            element.actions.join(","),
        ))
    })?;

    let reported_window = params
        .int("window_id")
        .and_then(|window_id| state().platform.find_window(window_id).ok().flatten())
        .or_else(|| state().platform.find_window(window_id).ok().flatten());

    match reported_window {
        Some(window) => {
            state().platform.overlay().set_position(element.mid_x(), element.mid_y());
            Ok(action_report("perform_action", &window,
                (element.mid_x(), element.mid_y()), serde_json::json!({
                    "element_token": token,
                    "action": action,
                    "role": element.role,
                    "pid": pid,
                    "delivered_via": "accessibility:perform action",
                })))
        }
        None => Ok(serde_json::json!({
            "element_token": token,
            "action": action,
            "role": element.role,
            "pid": pid,
        })),
    }
}

fn set_value(params: &Params) -> Result<Value, Error> {
    let token = params.require_string("element_token")?;
    let value = params.string("value").unwrap_or_default();

    if let Some((_snapshot_id, pid, window_id)) = token_owner(&token) {
        authorize(pid, "写入控件值")?;
        if let Some(window) = state().platform.find_window(window_id)? {
            state().scopes.assert_allows_window(&window, "this action")?;
            state().platform.overlay().show_badge(&window, "Glint 正在写入");
        }
    }

    let (_, pid, window_id) = token_owner(&token)
        .ok_or_else(|| Error::not_found(format!("element token \"{token}\" has no owner")))?;
    let window = state()
        .platform
        .find_window(window_id)?
        .ok_or_else(|| Error::not_found(format!("window {window_id} is gone; list windows again")))?;
    let (element, _) = verify_token_live(&token, &window)?;

    state().platform.set_value(window_id, element.index, &value)?;
    let extra = serde_json::json!({
        "element_token": token,
        "value": value,
        "role": element.role,
        "pid": pid,
        "delivered_via": "accessibility:set value",
    });
    Ok(action_report("set_value", &window, (element.mid_x(), element.mid_y()), extra))
}

// ---- applications -----------------------------------------------------------

fn activate(params: &Params) -> Result<Value, Error> {
    let pid = params.require_int("pid")? as i32;
    let identity = state().platform.identify(pid);
    scope_allows_pid(pid, &identity.name, "this action")?;
    authorize(pid, "切到前台")?;
    let name = state().platform.activate(pid)?;
    Ok(serde_json::json!({ "pid": pid, "name": name, "activated": true }))
}

fn raise_window(params: &Params) -> Result<Value, Error> {
    let window_id = params.require_int("window_id")?;
    let window = require_window(window_id)?;
    state().scopes.assert_allows_window(&window, "this action")?;
    authorize(window.pid, "置顶窗口")?;
    state().platform.overlay().show_badge(&window, "Glint 正在置顶");
    let raised = state().platform.raise_window(window_id)?;
    Ok(serde_json::json!({ "window_id": window_id, "raised": raised }))
}

fn launch_app(params: &Params) -> Result<Value, Error> {
    let identifier = params.require_string("app")?;
    let activate = params.bool("activate").unwrap_or(false);
    // Check scope and authorization *before* launching when the app can be
    // named ahead of time (running, or installed by name/bundle id): an
    // out-of-scope or declined app must not be started as a side effect of
    // being refused. An absolute path that is not in the installed list falls
    // back to the post-launch check.
    if let Ok(identity) = resolve_app(&identifier, false) {
        scope_allows_identity(&identity, "this action")?;
        authorize_as(identity, "启动应用")?;
    }
    let identity = state().platform.launch(&identifier, activate)?;
    scope_allows_identity(&identity, "this action")?;
    authorize(identity.pid, "启动应用")?;
    let windows = state().platform.list_windows(Some(identity.pid), true)?;
    Ok(serde_json::json!({
        "bundle_id": identity.bundle_id,
        "name": identity.name,
        "pid": identity.pid,
        "activated": activate,
        "windows": windows_json(&windows),
    }))
}

// ---- cursor -----------------------------------------------------------------

fn cursor_state() -> Value {
    let overlay = state().platform.overlay();
    let position = overlay.position();
    serde_json::json!({
        "enabled": overlay.enabled(),
        "position": { "x": position.0, "y": position.1 },
        "theme": state().theme().json(),
    })
}

fn cursor_set_enabled(params: &Params) -> Result<Value, Error> {
    let enabled = params.bool("enabled").unwrap_or(true);
    state().platform.overlay().set_enabled(enabled);
    if !enabled {
        // Hiding the glyph must not leave the "being operated" markers floating.
        state().platform.overlay().hide_badges();
    }
    Ok(serde_json::json!({ "enabled": enabled }))
}

fn cursor_theme(params: &Params) -> Result<Value, Error> {
    let action = params.string("action").unwrap_or_default().to_lowercase();
    let requested = params.string("theme");

    // `action` defaults to status only when no theme was supplied; otherwise a bare
    // {theme: "dot"} would be swallowed as a status read.
    if action == "preview" || params.bool("open_picker").unwrap_or(false) {
        let Some(path) = state().platform.pick_image_file() else {
            return Ok(serde_json::json!({
                "cancelled": true,
                "active": state().theme().json(),
            }));
        };
        state().platform.validate_image(&path)?;
        let mut prefs = state().cursor.lock().unwrap();
        prefs.kind = CursorKind::Image.name().to_string();
        prefs.image_path = path;
        if let Some(scale) = params.double("scale") {
            prefs.scale = scale.clamp(0.5, 4.0);
        }
        prefs.save(&state().platform.support_dir());
        drop(prefs);
        state().apply_cursor();
        return Ok(serde_json::json!({
            "active": state().theme().json(),
            "note": "Custom cursor applied. Pass scale to tune its size.",
        }));
    }

    if action == "list" || action == "status" || requested.is_none() {
        let prefs = state().cursor.lock().unwrap().clone();
        return Ok(serde_json::json!({
            "active": prefs.resolved().json(),
            "available": CursorKind::all(),
            "image_path": prefs.image_path,
            "scale": prefs.scale,
            "config_file": prefs.config_path(&state().platform.support_dir()),
            "note": "Pass theme=<name> to switch, or open_picker=true to choose a PNG.",
        }));
    }

    let name = requested.unwrap().to_lowercase();
    let Some(kind) = CursorKind::from_name(&name) else {
        return Err(Error::invalid(format!(
            "unknown theme \"{name}\"; available: {}",
            CursorKind::all().join(", ")
        )));
    };

    let mut image_path = String::new();
    if kind == CursorKind::Image {
        let path = params.string("image_path").unwrap_or_default();
        if path.is_empty() {
            return Err(Error::invalid(
                "theme \"image\" requires image_path (an absolute path to a PNG)",
            ));
        }
        // Decode once up front so a corrupt file fails here instead of leaving the
        // agent with an invisible pointer.
        state().platform.validate_image(&path)?;
        image_path = path;
    }

    {
        let mut prefs = state().cursor.lock().unwrap();
        prefs.kind = kind.name().to_string();
        prefs.image_path = image_path;
        if let Some(scale) = params.double("scale") {
            prefs.scale = scale.clamp(0.5, 4.0);
        }
        prefs.save(&state().platform.support_dir());
    }
    state().apply_cursor();
    Ok(serde_json::json!({ "active": state().theme().json() }))
}

// ---- scope ------------------------------------------------------------------

fn scope_status() -> Result<Value, Error> {
    let mut result = serde_json::json!({
        "scoped": state().scopes.active().is_some(),
        "badges": state().platform.overlay().badge_window_ids(),
    });
    if let Some(scope) = state().scopes.active() {
        result["scope"] = scope.json();
    }
    // One call reports the whole tier state: machine on/off, per-app grants, where
    // the file lives. Callers do not have to stitch two shapes together.
    result["access"] = state().access.snapshot();
    Ok(result)
}

fn scope_set(params: &Params) -> Result<Value, Error> {
    let action = params.string("action").unwrap_or_else(|| "status".into()).to_lowercase();

    if action == "clear" || action == "release" {
        state().scopes.set(None);
        state().platform.overlay().hide_badges();
        return Ok(serde_json::json!({
            "scoped": false,
            "note": "Scope cleared: every authorized app is reachable again.",
        }));
    }

    if action == "app" {
        let query = params.require_string("app")?;
        let identity = resolve_app(&query, false)?;
        authorize(identity.pid, "把操作范围限定到")?;
        let scope = Scope {
            kind: ScopeKind::App,
            pid: identity.pid,
            bundle_id: identity.bundle_id.clone(),
            window_id: None,
            display_name: identity.name.clone(),
            set_at: crate::access::now_iso(),
        };
        state().scopes.set(Some(scope.clone()));
        // Badge every visible window of the app so the boundary is visible.
        let windows = state().platform.list_windows(Some(identity.pid), true)?;
        for window in &windows {
            state().platform.overlay().show_badge(window, "Glint 范围内");
        }
        return Ok(serde_json::json!({
            "scoped": true,
            "scope": scope.json(),
            "windows_in_scope": windows_json(&windows),
        }));
    }

    if action == "window" {
        let window_id = params.require_int("window_id")?;
        let window = require_window(window_id)?;
        let identity = authorize(window.pid, "把操作范围限定到")?;
        let scope = Scope {
            kind: ScopeKind::Window,
            pid: window.pid,
            bundle_id: identity.bundle_id.clone(),
            window_id: Some(window_id),
            display_name: if window.title.is_empty() {
                format!("{} window", identity.name)
            } else {
                window.title.clone()
            },
            set_at: crate::access::now_iso(),
        };
        state().scopes.set(Some(scope.clone()));
        state().platform.overlay().show_badge(&window, "Glint 范围内");
        return Ok(serde_json::json!({
            "scoped": true,
            "scope": scope.json(),
            "window": window_json(&window),
        }));
    }

    Err(Error::invalid("action must be one of: app, window, clear, status"))
}

fn scope_windows(params: &Params) -> Result<Value, Error> {
    // The scoped listing is the token-saving path: it returns only the windows the
    // agent may actually touch, instead of the whole desktop.
    let Some(scope) = state().scopes.active() else {
        return list_windows(params);
    };
    // An app scope can follow a relaunch to a new pid, so fetch all windows
    // when the scope names a bundle id rather than filtering by the stale pid.
    let mut windows = if scope.kind == ScopeKind::App && !scope.bundle_id.is_empty() {
        state().platform.list_windows(None, false)?
    } else {
        state().platform.list_windows(Some(scope.pid), false)?
    };
    windows.retain(|window| {
        if scope.allows_window(window) {
            return true;
        }
        scope.kind == ScopeKind::App
            && !scope.bundle_id.is_empty()
            && scope.allows_identity(window.pid, &state().platform.identify(window.pid).bundle_id)
    });
    if let Some(query) = params.string("query") {
        let needle = query.to_lowercase();
        if !needle.is_empty() {
            windows.retain(|window| {
                window.title.to_lowercase().contains(&needle)
                    || window.owner.to_lowercase().contains(&needle)
            });
        }
    }
    Ok(serde_json::json!({
        "scoped": true,
        "scope": scope.json(),
        "windows": windows_json(&windows),
        "count": windows.len(),
        "coordinate_space": "top-left global points",
    }))
}

/// Resolve an app by bundle id, name, or a shortening of either.
///
/// The tiers matter. `"finder"` matches `com.apple.finder` exactly as a bundle-id
/// component, but it also appears *inside* `com.tencent.inputmethod.wetype.FinderSync`,
/// so a plain substring test finds two apps and refuses as ambiguous — which is
/// correct in principle and useless in practice for the most obvious query a user
/// can type. A whole component of a bundle id, or a whole word of a name, is a much
/// stronger signal than a substring, so it is tried first and the ambiguity check is
/// only applied within the strongest tier that matched anything.
/// Resolve an app name/bundle id to a *running* application.
///
/// `launch` controls whether an installed-but-not-running app may be started as
/// a side effect. Granting access or setting a scope must not launch anything —
/// a user clicking "allow this app" is not asking for it to be opened — so those
/// callers pass `false` and operate on the installed app's identity directly.
fn resolve_app(query: &str, launch: bool) -> Result<platform::AppIdentity, Error> {
    let needle = query.to_lowercase();
    let running = state().platform.running_apps();
    if let Some(found) = pick(&running, &needle) {
        return Ok(state().platform.identify(found.pid.unwrap_or(-1)));
    }
    let installed = state().platform.installed_apps();
    if let Some(found) = pick(&installed, &needle) {
        if launch {
            // Not running yet: launch it in the background, then identify by pid.
            return state().platform.launch(&found.bundle_id, false);
        }
        return Ok(platform::AppIdentity {
            pid: -1,
            bundle_id: found.bundle_id,
            name: found.name,
            approvable: true,
        });
    }
    Err(Error::not_found(format!(
        "no application matches \"{query}\"; call glint_list_apps to see the installed apps"
    )))
}

// ---- access -----------------------------------------------------------------

fn access_grant(params: &Params) -> Result<Value, Error> {
    let level = params.string("level").unwrap_or_else(|| "app".into()).to_lowercase();
    if level == "machine" || level == "all" || level == "whole_machine" {
        // The machine grant is recorded on explicit confirmation only. It does not
        // appear from a config default or a previous session.
        state().access.allow_machine();
        return Ok(state().access.snapshot());
    }
    let query = params.require_string("app")?;
    let identity = resolve_app(&query, false)?;
    state().access.allow_app(&identity.bundle_id, &identity.name);
    Ok(state().access.snapshot())
}

fn access_revoke(params: &Params) -> Result<Value, Error> {
    if let Some(query) = params.string("app") {
        if !query.is_empty() {
            // Resolve the bundle id from the running or installed app without
            // launching anything: revoking a grant must never start the app.
            let identity = match resolve_app(&query, false) {
                Ok(identity) => identity,
                Err(_) => state().platform.identify(-1),
            };
            state().access.revoke_app(&identity.bundle_id);
            return Ok(state().access.snapshot());
        }
    }
    Err(Error::invalid("provide app to revoke a single grant, or use glint_access_revoke_all"))
}

fn access_revoke_all() -> Result<Value, Error> {
    state().access.revoke_all();
    Ok(state().access.snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::AppInfo;

    fn app(bundle_id: &str, name: &str) -> AppInfo {
        AppInfo {
            bundle_id: bundle_id.into(),
            name: name.into(),
            path: String::new(),
            running: true,
            pid: Some(1),
            frontmost: false,
        }
    }

    /// The resolution tiers, exercised without a screen.
    ///
    /// `finder` is the case that motivated this: `com.apple.finder` matches exactly,
    /// while `com.tencent.inputmethod.wetype.FinderSync` only matches as a substring,
    /// so a flat search found two apps and refused the most obvious query there is.
    #[test]
    fn a_bundle_id_component_beats_a_substring() {
        let apps = vec![
            app("com.apple.finder", "访达"),
            app("com.tencent.inputmethod.wetype.FinderSync", "微信输入法 FinderSync"),
        ];
        // Tier 1 exact, tier 2 whole component: both pick Finder only.
        let chosen = pick(&apps, "finder").expect("finder");
        assert_eq!(chosen.bundle_id, "com.apple.finder");
        assert_eq!(pick(&apps, "com.apple.finder").unwrap().bundle_id, "com.apple.finder");
        assert_eq!(pick(&apps, "访达").unwrap().bundle_id, "com.apple.finder");
    }

    #[test]
    fn a_genuine_ambiguous_substring_is_refused() {
        // Both bundle ids *contain* "photo" but neither has it as a component, so only
        // the ambiguous substring tier matches, and it must refuse rather than guess.
        let apps = vec![app("com.a.photolab", "Lab"), app("com.b.myphotos", "Archive")];
        assert!(pick(&apps, "photo").is_none(), "ambiguous substring must be refused");
    }

    #[test]
    fn a_whole_bundle_component_is_not_a_substring() {
        // "one" is a component of `a.one` but not of `b.one.two`, so the stronger
        // tier resolves it — and that is the difference between the two tests.
        let apps = vec![app("a.one", "One"), app("b.one.two", "Two")];
        assert_eq!(pick(&apps, "one").unwrap().bundle_id, "a.one");
    }

    #[test]
    fn a_lone_substring_still_works() {
        let apps = vec![app("com.apple.Safari", "Safari"), app("org.mozilla.Thunderbird", "Mail")];
        assert_eq!(pick(&apps, "thunder").unwrap().bundle_id, "org.mozilla.Thunderbird");
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn recent_user_input_is_reported_active_but_never_gates() {
        // Idle time below the threshold means the user is also working right now;
        // it is reported as an advisory so the model can re-read a shared window.
        assert!(user_is_active(0.2, 2.0));
        assert!(user_is_active(1.99, 2.0));
        assert!(!user_is_active(2.0, 2.0));
        assert!(!user_is_active(30.0, 2.0));
    }

    #[test]
    fn malformed_input_gets_a_shaped_error_rather_than_silence() {
        let response = dispatch("not json at all");
        assert!(response.contains("INVALID_ARGUMENT"));
        assert!(response.ends_with('\n'));
        let parsed: serde_json::Value = serde_json::from_str(response.trim()).unwrap();
        assert_eq!(parsed["ok"], false);
    }
}
