//! Glint helper entry point.
//!
//! Two transports carry the same protocol:
//!
//!  * **socket** (production on macOS): the app is started by LaunchServices so TCC
//!    attributes Accessibility and Screen Recording to *this bundle*, then the host
//!    connects to a per-user unix socket.
//!  * **stdio** (development and CI): the helper is spawned directly and speaks over
//!    stdin/stdout, inheriting the parent's TCC responsibility.

use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = if args.iter().any(|arg| arg == "--stdio") {
        "stdio"
    } else if args.iter().any(|arg| arg == "--socket") {
        "socket"
    } else {
        "auto"
    };

    let platform = glint_native::platform();
    let support = platform.support_dir();
    let state = glint_native::state::State::new(platform);
    // Apply the persisted cursor preference before anything can ask for it, so a
    // restart never shows the default glyph over a user's choice.
    state.apply_cursor();
    glint_native::state::install(state);

    // On Windows there is no socket: the unix socket exists so macOS can attribute
    // TCC to the app's own bundle identity, and Windows has no such problem. The
    // host spawns the helper and speaks over pipes, which is both simpler and the
    // only transport that needs nothing attributed.
    #[cfg(target_os = "windows")]
    {
        let _ = &mode;
        eprintln!("glint ready (stdio)");
        glint_native::transport::serve_stdio(&glint_native::dispatch::dispatch);
        return;
    }

    #[cfg(unix)]
    if mode == "stdio" {
        eprintln!("glint ready (stdio)");
        glint_native::transport::serve_stdio(&glint_native::dispatch::dispatch);
        return;
    }

    // AppKit first, socket second. A client that connects before `finishLaunching`
    // would be told `ui_ready: false` and be correct, so the UI is brought up before
    // anything can ask about it.
    #[cfg(target_os = "macos")]
    {
        glint_native::overlay_macos::init_app();

        // One helper per user, or every copy draws its own pointer and they stack up
        // in the corner. `open -g -n` deliberately starts a new instance, so two
        // copies of the app easily end up running: nothing else would notice.
        let socket = std::env::var("DSH_CU_SOCKET")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| support.join("socket"));
        if glint_native::transport::is_alive(&socket) {
            eprintln!(
                "a helper is already listening on {}; this launch exits so there is only one pointer",
                socket.display()
            );
            std::process::exit(0);
        }

        // The socket server owns its own thread so the main thread stays free for
        // AppKit: a modal dialog must not stop the helper from accepting connections.
        let handler: &'static (dyn Fn(&str) -> String + Send + Sync) =
            &glint_native::dispatch::dispatch;
        let socket_for_thread = socket.clone();
        std::thread::spawn(move || {
            match glint_native::transport::serve(&socket_for_thread, handler) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&socket_for_thread);
                }
                Err(error) => {
                    eprintln!("socket transport stopped: {error}");
                    std::process::exit(1);
                }
            }
        });

        // Give the listener a moment to bind before the host is told it is ready.
        std::thread::sleep(std::time::Duration::from_millis(120));
        if glint_native::transport::is_alive(&socket) {
            write_info_file(&socket);
            eprintln!("glint listening on {}", socket.display());
            run_app();
        }
        eprintln!("socket did not come up; falling back to stdio");
    }
    glint_native::transport::serve_stdio(&glint_native::dispatch::dispatch);
}

#[cfg(target_os = "macos")]
fn run_app() -> ! {
    glint_native::overlay_macos::run_app()
}

#[cfg(target_os = "windows")]
fn run_app() -> ! {
    // Windows has no application object to pump; the socket thread is the program.
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

/// Write the connection metadata the host reads to tell "not running" from
/// "running but unresponsive", and to verify the pid it is talking to.
///
/// It lives at `<socket>.json`, not in a directory of its own: the host derives the
/// path from the socket it was given, and a second location could only disagree
/// with it.
pub fn write_info_file(socket: &Path) {
    let info = serde_json::json!({
        "pid": std::process::id(),
        "socket": socket.display().to_string(),
        "bundle_id": glint_native::state::state().platform.bundle_id(),
        "helper_path": glint_native::state::state().platform.helper_path(),
        "version": 1,
        "helper_version": env!("CARGO_PKG_VERSION"),
        "started_at": glint_native::access::now_iso(),
    });
    let path = format!("{}.json", socket.display());
    if let Some(parent) = socket.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(&info) {
        let _ = std::fs::write(path, text);
    }
}
