//! Transport.
//!
//! Two modes, one protocol:
//!
//!  * **stdio** — the helper was spawned by the host and speaks over stdin/stdout.
//!    Development and CI use this; the process inherits the parent's TCC identity.
//!  * **unix socket** — the production path on macOS. The app is started by
//!    LaunchServices (`open -g`) so TCC attributes Accessibility and Screen
//!    Recording to *this bundle*. A helper spawned directly by node would instead
//!    make node the responsible process, and the user would end up granting
//!    permission to their terminal, with Glint never appearing in System Settings.
//!
//! Newline-delimited JSON, one request per line and one response per line.

/// A handler that turns one request line into one response line. An empty
/// response means "nothing to say"; the connection stays open.
pub type Handler<'a> = &'a (dyn Fn(&str) -> String + Send + Sync);

/// Remove the socket and info file this process created.
///
/// A stale socket is worse than no socket: `connect` succeeds and nothing answers, so
/// the host waits for its own timeout instead of installing a fresh helper. Every exit
/// path calls this, including `shutdown`.
///
/// On Windows there is no socket to remove; the function still exists so call sites do
/// not need a platform conditional of their own.
pub fn cleanup() {
    #[cfg(unix)]
    if let Ok(socket) = std::env::var("DSH_CU_SOCKET") {
        let path = std::path::PathBuf::from(&socket);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}.json", path.display()));
    }
}

/// Speak over stdin/stdout until stdin closes.
///
/// This is the only transport on Windows, and it is the correct one there: the unix
/// socket exists purely so macOS can attribute TCC to the app's own bundle identity,
/// and Windows has no equivalent responsibility problem. Spawning the helper directly
/// and talking over pipes is simpler and has nothing to attribute.
pub fn serve_stdio(handler: Handler<'_>) {
    use std::io::{BufRead, BufReader, Write};

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        let payload = handler(trimmed);
        if payload.is_empty() {
            continue;
        }
        if stdout.write_all(payload.as_bytes()).is_err() {
            break;
        }
        let _ = stdout.flush();
    }
}

#[cfg(unix)]
pub fn serve(path: &std::path::Path, handler: Handler<'_>) -> std::io::Result<()> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    let _ = std::fs::remove_file(path);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let listener = UnixListener::bind(path)?;
    // Only the owning user may talk to the helper.
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));

    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let Ok(reader_stream) = stream.try_clone() else { continue };
        let mut reader = BufReader::new(reader_stream);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let payload = handler(line.trim_end());
            if payload.is_empty() {
                continue;
            }
            if stream.write_all(payload.as_bytes()).is_err() {
                break;
            }
            let _ = stream.flush();
        }
    }
    Ok(())
}

/// Whether something is listening on this socket right now.
///
/// A leftover socket file from a killed helper would otherwise make every call
/// hang until its own timeout, because connect() succeeds and nothing ever
/// answers. Checking before removing is what turns that into a fast, honest
/// "not running".
#[cfg(unix)]
pub fn is_alive(path: &std::path::Path) -> bool {
    use std::os::unix::net::UnixStream;
    UnixStream::connect(path).is_ok()
}
