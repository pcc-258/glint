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
///
/// `'static` because each connection is served on its own thread: a handler borrowed
/// from the caller's stack could not outlive `serve`, and the process's handler is a
/// plain function that is trivially `'static`.
pub type Handler = &'static (dyn Fn(&str) -> String + Send + Sync);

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
pub fn serve_stdio(handler: Handler) {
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
pub fn serve(path: &std::path::Path, handler: Handler) -> std::io::Result<()> {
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

    // One thread per connection.
    //
    // Accepting serially and serving the connection to completion means the second
    // client waits for the first to hang up. The host keeps its connection open for
    // the life of the plugin, so a second client - a test, a second window, a
    // reconnecting host - waits forever, connects at the kernel level and never gets
    // an answer. That was a real hang, not a theory: `lsof` showed the host's
    // connection held while a second connection sat unanswered.
    //
    // Actions themselves are still serialized, one level up in `dispatch`, because
    // "click then type" has to happen in that order. Accepting concurrently is about
    // not starving clients; it is not permission to act out of order.
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let Ok(reader_stream) = stream.try_clone() else { continue };
        std::thread::spawn(move || {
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
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Two clients, one connection held open.
    ///
    /// This is the regression that made the host hang: `serve` accepted serially, so a
    /// second client waited for the first to disconnect. The host keeps its connection
    /// for the plugin's lifetime, so "the first to disconnect" never happens. The test
    /// holds a connection open and asserts a second one still gets an answer.
    #[cfg(unix)]
    #[test]
    fn a_second_client_is_not_starved_by_the_first() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        static SERVED: AtomicUsize = AtomicUsize::new(0);
        fn handler(line: &str) -> String {
            SERVED.fetch_add(1, Ordering::SeqCst);
            format!("{{\"echo\":{line}}}\n")
        }

        let dir = std::env::temp_dir().join(format!("glint-transport-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("s.sock");
        let path_for_server = path.clone();
        std::thread::spawn(move || {
            let _ = serve(&path_for_server, &handler);
        });

        // Wait for the listener to bind.
        let mut first = None;
        for _ in 0..80 {
            if let Ok(stream) = UnixStream::connect(&path) {
                first = Some(stream);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let mut first = first.expect("server bound");

        // Client A asks once and then *holds the connection open*, as the host does.
        first.write_all(b"{\"id\":1}\n").expect("write A");
        let mut reader_a = BufReader::new(first.try_clone().expect("clone A"));
        let mut line = String::new();
        reader_a.read_line(&mut line).expect("read A");
        assert!(line.contains("\"echo\""), "A got no answer: {line:?}");

        // Client B, while A is still connected. Serial accept would hang here forever.
        let mut second = UnixStream::connect(&path).expect("connect B");
        second.write_all(b"{\"id\":2}\n").expect("write B");
        let mut reader_b = BufReader::new(second.try_clone().expect("clone B"));
        let mut line_b = String::new();
        reader_b.read_line(&mut line_b).expect("read B");
        assert!(line_b.contains("\"echo\""), "B was starved: {line_b:?}");

        assert_eq!(SERVED.load(Ordering::SeqCst), 2);
        drop(first);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
