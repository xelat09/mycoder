//! control_transport — the plumbing for control IPC.
//!
//! Pulls the plumbing out of the business logic in `control_ipc.rs` (GUI-side listener) and `fleet.rs`
//! (CLI-side client) without changing ARCHITECTURE's dependency direction. The implementation is a **Unix domain
//! socket** (`~/.mycoder/gui.sock`, 0600 — same user only).
//!
//! **No TCP loopback.** It would be reachable by other users and processes, breaking the "single path for
//! protected operations (spawn / send / transitions)" that `control_ipc.rs` guards at its head.
//!
//! Path selection belongs to the `paths` crate. This layer only waits on / connects to the given path.

use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

/// Control IPC listener. One request per connection.
pub struct ControlListener(imp::Listener);

/// One control IPC connection (bidirectional byte stream).
pub struct ControlStream(imp::Stream);

impl ControlListener {
    /// Start listening.
    ///
    /// Returns [`io::ErrorKind::AddrInUse`] if another process is already listening at the same path.
    pub fn bind(path: &Path) -> io::Result<ControlListener> {
        imp::Listener::bind(path).map(ControlListener)
    }

    /// Wait for the next connection. For the accept loop (the caller runs this on a dedicated thread).
    pub fn accept(&mut self) -> io::Result<ControlStream> {
        self.0.accept().map(ControlStream)
    }
}

impl ControlStream {
    /// Connect to a waiting GUI. Errors if no GUI is listening.
    pub fn connect(path: &Path) -> io::Result<ControlStream> {
        imp::Stream::connect(path).map(ControlStream)
    }

    /// Read timeout. Prevents holding a thread forever when the peer goes silent.
    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(timeout)
    }

    /// Write timeout.
    pub fn set_write_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_write_timeout(timeout)
    }
}

impl Read for ControlStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for ControlStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

// ---------------------------------------------------------------------------
// Implementation — Unix domain socket
// ---------------------------------------------------------------------------

mod imp {
    use std::io::{self, Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::time::Duration;

    pub struct Listener(UnixListener);

    pub struct Stream(UnixStream);

    impl Listener {
        pub fn bind(path: &Path) -> io::Result<Listener> {
            // Do not double-bind if a live peer exists. If the socket file is stale, remove it and take over.
            // (A unix socket file survives process death, so this check is required.)
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "control IPC is already being served by another process",
                ));
            }
            if path.exists() {
                std::fs::remove_file(path)?;
            }
            let listener = UnixListener::bind(path)?;
            // 0600: same user only (the socket is protected by uid, but make it explicit).
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Listener(listener))
        }

        pub fn accept(&mut self) -> io::Result<Stream> {
            self.0.accept().map(|(stream, _address)| Stream(stream))
        }
    }

    impl Stream {
        pub fn connect(path: &Path) -> io::Result<Stream> {
            UnixStream::connect(path).map(Stream)
        }

        pub fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
            self.0.set_read_timeout(timeout)
        }

        pub fn set_write_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
            self.0.set_write_timeout(timeout)
        }
    }

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader};

    /// Test listener endpoint: a socket in a temp directory on unix, a dedicated pipe name on windows.
    ///
    /// **Keep the name short.** A long socket path fails to bind
    /// (the real `control_socket_path` is also short: `~/.mycoder/gui.sock`, for the same reason).
    fn test_endpoint(label: &str) -> std::path::PathBuf {
        let unique = format!("nec-t{}-{label}", std::process::id());
        std::env::temp_dir().join(format!("{unique}.sock"))
    }

    /// One round trip of one request per connection — exactly the shape `control_ipc` uses.
    #[test]
    fn round_trip_carries_a_request_and_a_response() {
        let endpoint = test_endpoint("rt");
        let mut listener = ControlListener::bind(&endpoint).expect("can bind");

        let server = std::thread::spawn(move || {
            let stream = listener.accept().expect("can accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).expect("can read request");
            let stream = reader.get_mut();
            writeln!(stream, "{{\"ok\":true,\"echo\":{}}}", line.trim())
                .expect("can write response");
            let _ = stream.flush();
        });

        let mut client = ControlStream::connect(&endpoint).expect("can connect");
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("can set timeout");
        writeln!(client, "42").expect("can write request");
        client.flush().expect("can flush");

        let mut reader = BufReader::new(client);
        let mut response = String::new();
        reader.read_line(&mut response).expect("can read response");
        assert_eq!(response.trim(), r#"{"ok":true,"echo":42}"#);

        server.join().expect("server thread died");
        let _ = std::fs::remove_file(&endpoint);
    }

    /// Double bind at the same path is rejected (so the GUI cannot listen twice).
    #[test]
    fn binding_twice_is_rejected() {
        let endpoint = test_endpoint("db");
        let _first = ControlListener::bind(&endpoint).expect("first listener can bind");
        let second = ControlListener::bind(&endpoint);
        assert!(
            second.is_err(),
            "a second listener managed to bind at an already-served path"
        );
        assert_eq!(
            second.err().map(|error| error.kind()),
            Some(io::ErrorKind::AddrInUse)
        );
        let _ = std::fs::remove_file(&endpoint);
    }

    /// Cannot connect when nobody is listening (the basis for the CLI's "GUI is not running" message).
    #[test]
    fn connecting_without_a_listener_fails() {
        let endpoint = test_endpoint("nl");
        assert!(ControlStream::connect(&endpoint).is_err());
    }

    /// Reads time out even when the peer is silent (no thread held forever).
    #[test]
    fn read_times_out_when_the_peer_stays_silent() {
        let endpoint = test_endpoint("to");
        let mut listener = ControlListener::bind(&endpoint).expect("can bind");

        let server = std::thread::spawn(move || {
            let mut stream = listener.accept().expect("can accept");
            stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .expect("can set timeout");
            let mut buffer = [0_u8; 16];
            let outcome = stream.read(&mut buffer);
            // Nothing arrives, so the read times out (not EOF — the peer is still alive).
            //
            // **Error kinds differ by OS** (hit on CI's test-macos on 2026-08-24):
            // unix `SO_RCVTIMEO` returns `EAGAIN`, which Rust maps to `WouldBlock`.
            // Windows returns `WSAETIMEDOUT` = `TimedOut`. **Both mean "timed out"** and are
            // accepted. Expecting only one makes a test that passes on just that OS.
            matches!(
                outcome.as_ref().map_err(|error| error.kind()),
                Err(io::ErrorKind::TimedOut) | Err(io::ErrorKind::WouldBlock)
            )
        });

        let client = ControlStream::connect(&endpoint).expect("can connect");
        let timed_out = server.join().expect("server thread died");
        drop(client);
        assert!(timed_out, "the read kept waiting on a silent peer");
        let _ = std::fs::remove_file(&endpoint);
    }
}
