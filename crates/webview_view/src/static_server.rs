//! static_server — **built-in serving**: a small std-only static server for opening HTML files in a Web tab.
//!
//! Web tabs (and Design Mode) only open `http(s)://localhost` pages. So that a plain HTML file can be viewed and
//! selected in the same way even without a dev server (`npm run dev`), mycoder starts one read-only HTTP server internally.
//!
//! - Binds only to a random port on `127.0.0.1`. URLs are `http://127.0.0.1:<port>/<token>/<relative path>`,
//!   with an unguessable 128-bit token ([`random_token`]) created per served folder. Missing/unknown tokens get 404.
//! - **403 unless the Host header exactly matches `127.0.0.1:<port>`** (DNS rebinding: even if an attacker's domain
//!   points at 127.0.0.1, the browser still sends that domain as Host).
//! - GET / HEAD only (others get 405). Serves only inside registered folders: paths escaping via `..`, `%2e%2e` or
//!   symlinks get 403 (canonicalize the real path and check it is under the root, same approach as [`crate::sandbox::resolve`]).
//!   Names starting with `.` (`.env`, `.git`) are not served. No directory listings (only `index.html`).
//! - `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`. No CORS headers
//!   (pages from other origins cannot read the contents).
//! - Runs only when needed: starts with the first [`StaticMount`], stops when the last one is dropped. When stopping,
//!   it joins both the accept thread and the connection threads (leaves no threads behind, no residency).
//! - Root-relative references on a page (`/assets/app.js`) are forwarded under the same token only when the request
//!   came from a token-bearing page (Referer), so built `dist/index.html` works as-is. Others without the token still get 404.
//!
//! Reloading on file changes is handled by the Workspace side (existing file watching → Web tab reload).
//! No live-reload script is injected (the served contents are exactly what is on disk).

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

/// Time limit for waiting on reads/writes in one connection (so a stuck peer does not hold a connection thread forever).
const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Limit on simultaneous connections (a WebView opens about six per host). Excess connections get 503 and are closed.
const MAX_CONNECTIONS: usize = 32;
/// Limit on a request's head (request line and headers).
const MAX_HEAD_BYTES: usize = 16 * 1024;

/// One app-wide server that runs only while there are Web tabs using it (held as a GPUI Global).
/// It does not keep the server alive by itself — a live [`StaticMount`] holds the [`StaticServer`], and when the last one is
/// dropped, it stops. The next [`Self::mount`] starts it again (with a new port and token).
#[derive(Default)]
pub struct StaticHosting {
    server: Weak<StaticServer>,
}

impl gpui::Global for StaticHosting {}

impl StaticHosting {
    /// Creates a mount that serves `root` (a folder). Starts the server if it is stopped.
    pub fn mount(&mut self, root: &Path) -> io::Result<StaticMount> {
        let server = match self.server.upgrade() {
            Some(server) => server,
            None => {
                let server = StaticServer::start()?;
                self.server = Arc::downgrade(&server);
                server
            }
        };
        server.mount(root)
    }

    /// Whether the server is running (at least one Web tab using it).
    pub fn is_running(&self) -> bool {
        self.server.strong_count() > 0
    }
}

/// The server itself (one port, multiple folders). Lives only while a [`StaticMount`] holds it.
pub struct StaticServer {
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

/// State shared by the accept thread and the connection threads.
struct Shared {
    port: u16,
    /// token → served folder (canonicalized).
    mounts: Mutex<HashMap<String, PathBuf>>,
    stopping: AtomicBool,
    /// Open connections. On shutdown, shut them down so the connection threads exit promptly before joining.
    connections: Mutex<Vec<Connection>>,
    next_connection: AtomicU64,
}

struct Connection {
    id: u64,
    stream: TcpStream,
    thread: Option<JoinHandle<()>>,
}

/// The contents are usable even if the Mutex is poisoned (only the owning thread panicked; the map is intact).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl StaticServer {
    /// Starts serving on a random port on `127.0.0.1`.
    pub fn start() -> io::Result<Arc<StaticServer>> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared {
            port,
            mounts: Mutex::new(HashMap::new()),
            stopping: AtomicBool::new(false),
            connections: Mutex::new(Vec::new()),
            next_connection: AtomicU64::new(0),
        });
        let accept_shared = shared.clone();
        let accept = std::thread::Builder::new()
            .name("mycoder-static-server".to_string())
            .spawn(move || accept_loop(listener, accept_shared))?;
        Ok(Arc::new(StaticServer {
            shared,
            accept: Some(accept),
        }))
    }

    pub fn port(&self) -> u16 {
        self.shared.port
    }

    /// Serves `root` (a folder) under a new token. A token is created per mount (different even for the same folder).
    pub fn mount(self: &Arc<Self>, root: &Path) -> io::Result<StaticMount> {
        let root = std::fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("not a folder: {}", root.display()),
            ));
        }
        let token = random_token()?;
        lock(&self.shared.mounts).insert(token.clone(), root.clone());
        Ok(StaticMount {
            server: self.clone(),
            token,
            root,
        })
    }
}

impl Drop for StaticServer {
    /// Stops: wakes accept so it exits (the listener closes = the port closes), shuts down open connections,
    /// then joins all threads.
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        if let Some(accept) = self.accept.take() {
            // accept is blocking, so connect once to ourselves to wake it. If that fails, joining would never return,
            // so in that case only, let it go without waiting (it will exit when the next connection arrives).
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.shared.port));
            match TcpStream::connect_timeout(&address, Duration::from_secs(1)) {
                Ok(_wake) => {
                    if accept.join().is_err() {
                        eprintln!("static_server: the accept thread had panicked");
                    }
                }
                Err(error) => {
                    eprintln!("static_server: could not wake accept (letting it go without waiting): {error}");
                }
            }
        }
        let connections: Vec<Connection> = lock(&self.shared.connections).drain(..).collect();
        for connection in &connections {
            // This fails if the peer already closed, but the purpose (stopping) has already been achieved.
            connection.stream.shutdown(Shutdown::Both).ok();
        }
        for mut connection in connections {
            if let Some(thread) = connection.thread.take() {
                if thread.join().is_err() {
                    eprintln!(
                        "static_server: the thread for connection {} had panicked",
                        connection.id
                    );
                }
            }
        }
    }
}

/// A mount that serves one folder. Dropping it removes the token (and stops the server if it was the last one).
pub struct StaticMount {
    server: Arc<StaticServer>,
    token: String,
    root: PathBuf,
}

impl StaticMount {
    /// Served folder (canonicalized).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Root URL of the server (`http://127.0.0.1:<port>/<token>/`).
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/{}/", self.server.port(), self.token)
    }

    /// URL pointing at `file` (inside this folder). `None` if outside or missing.
    pub fn url_for(&self, file: &Path) -> Option<String> {
        let file = std::fs::canonicalize(file).ok()?;
        let relative = file.strip_prefix(&self.root).ok()?;
        let mut url = url::Url::parse(&self.base_url()).ok()?;
        {
            let mut segments = url.path_segments_mut().ok()?;
            segments.pop_if_empty();
            for component in relative.components() {
                match component {
                    std::path::Component::Normal(name) => {
                        segments.push(&name.to_string_lossy());
                    }
                    _ => return None,
                }
            }
        }
        Some(url.into())
    }

    /// If the URL belongs to this mount, the target file's path relative to the folder (`about.html` / `docs/a.html`).
    /// Used for display (do not show the token-bearing URL in the toolbar).
    pub fn relative_path_of(&self, url: &str) -> Option<String> {
        let rest = url.strip_prefix(&self.base_url())?;
        let path = rest.split(['?', '#']).next().unwrap_or_default();
        Some(percent_decode(path).unwrap_or_else(|| path.to_string()))
    }
}

impl Drop for StaticMount {
    fn drop(&mut self) {
        lock(&self.server.shared.mounts).remove(&self.token);
    }
}

/// A file's `file://` URL (used as the key for Web tabs opened through built-in serving: the port and token change
/// on every launch, so the file is used as the key). Relative paths yield `None`.
pub fn file_url(file: &Path) -> Option<String> {
    url::Url::from_file_path(file).ok().map(String::from)
}

/// The file a `file://` URL points to (the inverse of [`file_url`]).
pub fn file_of_url(text: &str) -> Option<PathBuf> {
    if !text.starts_with("file://") {
        return None;
    }
    url::Url::parse(text).ok()?.to_file_path().ok()
}

/// An unguessable 128-bit token (32 hex digits).
///
/// On unix, `/dev/urandom`; elsewhere, std's `RandomState`
/// — its key is a SipHash key seeded from OS randomness, so its output cannot be predicted externally.
fn random_token() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    #[cfg(unix)]
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    #[cfg(not(unix))]
    {
        use std::hash::{BuildHasher, Hasher};
        for (index, chunk) in bytes.chunks_mut(8).enumerate() {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_usize(index);
            chunk.copy_from_slice(&hasher.finish().to_le_bytes());
        }
    }
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    for stream in listener.incoming() {
        if shared.stopping.load(Ordering::SeqCst) {
            break;
        }
        let stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                // Local resource exhaustion (e.g. too many open files). Wait a bit to avoid spinning.
                eprintln!("static_server: could not accept a connection: {error}");
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        spawn_connection(stream, &shared);
    }
}

/// One thread per connection (`Connection: close`; closes after one request).
fn spawn_connection(stream: TcpStream, shared: &Arc<Shared>) {
    let mut connections = lock(&shared.connections);
    connections.retain(|connection| {
        connection
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
    });
    if connections.len() >= MAX_CONNECTIONS {
        drop(connections);
        let mut stream = stream;
        write_status(&mut stream, 503, "Service Unavailable", false).ok();
        return;
    }
    let id = shared.next_connection.fetch_add(1, Ordering::Relaxed);
    let kept = match stream.try_clone() {
        Ok(kept) => kept,
        Err(error) => {
            eprintln!("static_server: could not reserve a connection (closing without accepting): {error}");
            return;
        }
    };
    let thread_shared = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("mycoder-static-connection".to_string())
        .spawn(move || {
            let mut stream = stream;
            if let Err(error) = handle_connection(&mut stream, &thread_shared) {
                // The peer closed early, etc. Keep serving.
                if cfg!(debug_assertions) {
                    eprintln!("static_server: connection {id}: {error}");
                }
            }
            stream.shutdown(Shutdown::Both).ok();
        });
    match spawned {
        Ok(thread) => connections.push(Connection {
            id,
            stream: kept,
            thread: Some(thread),
        }),
        Err(error) => eprintln!("static_server: could not spawn the connection thread: {error}"),
    }
}

/// What was read from a request head (only the fields we use).
#[derive(Debug, Default, PartialEq, Eq)]
struct Request {
    method: String,
    target: String,
    host: Option<String>,
    /// There was more than one Host header (so a mismatch cannot slip past the check).
    duplicate_host: bool,
    referer: Option<String>,
}

fn read_request(stream: &mut TcpStream) -> io::Result<Option<Request>> {
    let mut reader = BufReader::new(Read::by_ref(stream).take(MAX_HEAD_BYTES as u64));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(None);
    }
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Ok(None);
    };
    if !version.starts_with("HTTP/1.") {
        return Ok(None);
    }
    let mut request = Request {
        method: method.to_string(),
        target: target.to_string(),
        ..Request::default()
    };
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            // The head exceeded the limit or ended prematurely.
            return Ok(None);
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().to_string();
        match name.trim().to_ascii_lowercase().as_str() {
            "host" => {
                if request.host.is_some() {
                    request.duplicate_host = true;
                }
                request.host = Some(value);
            }
            "referer" => request.referer = Some(value),
            _ => {}
        }
    }
    Ok(Some(request))
}

/// What to return.
#[derive(Debug, PartialEq, Eq)]
enum Reply {
    File(PathBuf),
    Redirect(String),
    Status(u16, &'static str),
}

fn handle_connection(stream: &mut TcpStream, shared: &Shared) -> io::Result<()> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let Some(request) = read_request(stream)? else {
        return write_status(stream, 400, "Bad Request", false);
    };
    let head_only = request.method == "HEAD";
    let mounts = lock(&shared.mounts).clone();
    match route(shared.port, &mounts, &request) {
        Reply::File(path) => write_file(stream, &path, head_only),
        Reply::Redirect(location) => write_redirect(stream, &location),
        Reply::Status(code, reason) => write_status(stream, code, reason, head_only),
    }
}

/// How to respond to a request (pure decision-making without sockets; the main subject of tests).
fn route(port: u16, mounts: &HashMap<String, PathBuf>, request: &Request) -> Reply {
    if request.method != "GET" && request.method != "HEAD" {
        return Reply::Status(405, "Method Not Allowed");
    }
    // DNS rebinding: even if a name points to 127.0.0.1, Host still arrives as that name. Only exact matches pass.
    let expected_host = format!("127.0.0.1:{port}");
    if request.duplicate_host || request.host.as_deref() != Some(expected_host.as_str()) {
        return Reply::Status(403, "Forbidden");
    }
    // origin-form (`/…`) only. Do not accept absolute-form (`http://…`) or `*`.
    if !request.target.starts_with('/') {
        return Reply::Status(400, "Bad Request");
    }
    let (path, query) = match request.target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (request.target.as_str(), None),
    };
    let without_slash = &path[1..];
    let (token, rest) = match without_slash.split_once('/') {
        Some((token, rest)) => (token, Some(rest)),
        None => (without_slash, None),
    };
    let Some(root) = mounts.get(token) else {
        // Root-relative references (`/assets/app.js`): forward under the token only when coming from a token-bearing page.
        return match referer_token(port, mounts, request.referer.as_deref()) {
            Some(token) => Reply::Redirect(with_query(&format!("/{token}{path}"), query)),
            None => Reply::Status(404, "Not Found"),
        };
    };
    // `/<token>` → `/<token>/` (so relative references point inside the folder).
    let Some(rest) = rest else {
        return Reply::Redirect(with_query(&format!("/{token}/"), query));
    };
    match resolve(root, rest) {
        Resolved::File(file) => Reply::File(file),
        Resolved::Directory => {
            if rest.is_empty() || rest.ends_with('/') {
                match resolve(root, &format!("{rest}index.html")) {
                    Resolved::File(file) => Reply::File(file),
                    Resolved::Forbidden => Reply::Status(403, "Forbidden"),
                    Resolved::Directory | Resolved::NotFound => Reply::Status(404, "Not Found"),
                    Resolved::BadRequest => Reply::Status(400, "Bad Request"),
                }
            } else {
                Reply::Redirect(with_query(&format!("{path}/"), query))
            }
        }
        Resolved::Forbidden => Reply::Status(403, "Forbidden"),
        Resolved::NotFound => Reply::Status(404, "Not Found"),
        Resolved::BadRequest => Reply::Status(400, "Bad Request"),
    }
}

fn with_query(path: &str, query: Option<&str>) -> String {
    match query {
        Some(query) => format!("{path}?{query}"),
        None => path.to_string(),
    }
}

/// If the Referer is one of our served pages (`http://127.0.0.1:<port>/<token>/…`), its token.
fn referer_token<'a>(
    port: u16,
    mounts: &'a HashMap<String, PathBuf>,
    referer: Option<&str>,
) -> Option<&'a str> {
    let rest = referer?.strip_prefix(&format!("http://127.0.0.1:{port}/"))?;
    let token = rest.split(['/', '?', '#']).next()?;
    mounts.get_key_value(token).map(|(token, _)| token.as_str())
}

#[derive(Debug, PartialEq, Eq)]
enum Resolved {
    File(PathBuf),
    Directory,
    /// Escaping the root, hidden files (names starting with `.`), or unreadable name forms.
    Forbidden,
    NotFound,
    /// Broken percent encoding.
    BadRequest,
}

/// Maps a URL path (after the token, percent-encoded) to a real path inside `root`.
fn resolve(root: &Path, encoded: &str) -> Resolved {
    let Some(decoded) = percent_decode(encoded) else {
        return Resolved::BadRequest;
    };
    let mut path = root.to_path_buf();
    for segment in decoded.split('/').filter(|segment| !segment.is_empty()) {
        // Forms that reveal `..` or separators after decoding (`%2e%2e`, `%2f`, `%5c`) are rejected here too.
        // Names starting with `.` (`.env`, `.git`) are not served. `:` is for Windows drives / ADS.
        if segment.starts_with('.') || segment.contains(['\\', '\0', ':']) {
            return Resolved::Forbidden;
        }
        path.push(segment);
    }
    // Even if the literal path stays inside, a symlink along the way can escape. Compare the real path.
    let real = match std::fs::canonicalize(&path) {
        Ok(real) => real,
        Err(_) => return Resolved::NotFound,
    };
    if !real.starts_with(root) {
        return Resolved::Forbidden;
    }
    if real.is_dir() {
        Resolved::Directory
    } else {
        Resolved::File(real)
    }
}

/// Decodes `%XX`. Invalid escapes or results that are not valid UTF-8 yield `None`.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Content-Type from the extension. Unknown types get `application/octet-stream`
/// (do not let the browser guess the contents; used together with `X-Content-Type-Options: nosniff`).
pub fn content_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "txt" | "md" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// Headers attached to every response.
fn common_headers(stream: &mut TcpStream) -> io::Result<()> {
    write!(
        stream,
        "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n"
    )
}

fn write_status(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    head_only: bool,
) -> io::Result<()> {
    let body = format!("{code} {reason}\n");
    write!(stream, "HTTP/1.1 {code} {reason}\r\n")?;
    if code == 405 {
        write!(stream, "Allow: GET, HEAD\r\n")?;
    }
    write!(
        stream,
        "Content-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n",
        body.len()
    )?;
    common_headers(stream)?;
    write!(stream, "\r\n")?;
    if !head_only {
        stream.write_all(body.as_bytes())?;
    }
    stream.flush()
}

/// Forwarding (no body, so the same for GET / HEAD).
fn write_redirect(stream: &mut TcpStream, location: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\n"
    )?;
    common_headers(stream)?;
    write!(stream, "\r\n")?;
    stream.flush()
}

fn write_file(stream: &mut TcpStream, path: &Path, head_only: bool) -> io::Result<()> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return write_status(stream, 404, "Not Found", head_only),
    };
    let length = file.metadata()?.len();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {length}\r\n",
        content_type(path)
    )?;
    common_headers(stream)?;
    write!(stream, "\r\n")?;
    if !head_only {
        // Even if the file grows while reading, send only the advertised length.
        io::copy(&mut Read::by_ref(&mut file).take(length), stream)?;
    }
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        base: PathBuf,
        site: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Fixture {
            let base = std::env::temp_dir().join(format!(
                "mycoder_static_server_{tag}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_nanos())
                    .unwrap_or(0)
            ));
            let site = base.join("site");
            std::fs::create_dir_all(site.join("docs")).expect("Could not create folder");
            std::fs::create_dir_all(site.join(".git")).expect("Could not create folder");
            std::fs::create_dir_all(site.join("assets")).expect("Could not create folder");
            std::fs::write(site.join("index.html"), "<h1>index</h1>").expect("Writable");
            std::fs::write(site.join("docs/index.html"), "<h1>docs</h1>").expect("Writable");
            std::fs::write(site.join("figure 1.html"), "<h1>figure</h1>").expect("Writable");
            std::fs::write(site.join("assets/app.js"), "console.log(1)").expect("Writable");
            std::fs::write(site.join(".env"), "TOKEN=secret").expect("Writable");
            std::fs::write(site.join(".git/config"), "[core]").expect("Writable");
            std::fs::write(base.join("secret.txt"), "secret").expect("Writable");
            Fixture { base, site }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.base) {
                eprintln!("Could not delete the temporary folder: {error}");
            }
        }
    }

    /// Asks once with raw HTTP/1.1 and returns (status code, headers, body).
    fn fetch(
        port: u16,
        method: &str,
        target: &str,
        host: Option<&str>,
        extra: &str,
    ) -> (u16, String, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("Connects");
        let host_line = host
            .map(|host| format!("Host: {host}\r\n"))
            .unwrap_or_default();
        write!(
            stream,
            "{method} {target} HTTP/1.1\r\n{host_line}{extra}\r\n"
        )
        .expect("Sends");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("Readable");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("There is a separator between head and body");
        let head = String::from_utf8_lossy(&response[..split]).to_string();
        let body = response[split + 4..].to_vec();
        let code = head
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .expect("Status code");
        (code, head, body)
    }

    fn get(port: u16, target: &str) -> (u16, String, Vec<u8>) {
        fetch(port, "GET", target, Some(&format!("127.0.0.1:{port}")), "")
    }

    fn token_of(mount: &StaticMount) -> String {
        mount
            .base_url()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .expect("token")
            .to_string()
    }

    #[test]
    fn files_in_the_folder_are_served_with_their_type_and_no_cache() {
        let fixture = Fixture::new("serve");
        let server = StaticServer::start().expect("Starts");
        let mount = server.mount(&fixture.site).expect("Mounts");
        let port = server.port();
        let token = token_of(&mount);

        let url = mount
            .url_for(&fixture.site.join("index.html"))
            .expect("File inside");
        assert_eq!(url, format!("http://127.0.0.1:{port}/{token}/index.html"));
        let (code, head, body) = get(port, &format!("/{token}/index.html"));
        assert_eq!(code, 200);
        assert_eq!(body, b"<h1>index</h1>");
        assert!(
            head.contains("Content-Type: text/html; charset=utf-8"),
            "{head}"
        );
        assert!(head.contains("Cache-Control: no-store"), "{head}");
        assert!(head.contains("X-Content-Type-Options: nosniff"), "{head}");
        assert!(
            !head.contains("Access-Control"),
            "Does not let other origins read it: {head}"
        );

        // Escaped names also round-trip.
        let escaped = mount.url_for(&fixture.site.join("figure 1.html")).expect("url");
        let path = escaped
            .strip_prefix(&format!("http://127.0.0.1:{port}"))
            .expect("Same server");
        assert_eq!(get(port, path).0, 200);
        assert_eq!(
            mount.relative_path_of(&escaped).as_deref(),
            Some("figure 1.html")
        );
        // A folder uses index.html. Add a trailing `/` if missing.
        assert_eq!(get(port, &format!("/{token}/")).2, b"<h1>index</h1>");
        assert_eq!(get(port, &format!("/{token}/docs/")).2, b"<h1>docs</h1>");
        let (code, head, _) = get(port, &format!("/{token}/docs"));
        assert_eq!(code, 302);
        assert!(
            head.contains(&format!("Location: /{token}/docs/")),
            "{head}"
        );
        let (code, head, _) = get(port, &format!("/{token}"));
        assert_eq!(code, 302);
        assert!(head.contains(&format!("Location: /{token}/")), "{head}");
        // HEAD sends no body. Reject anything other than GET / HEAD.
        let (code, head, body) = fetch(
            port,
            "HEAD",
            &format!("/{token}/index.html"),
            Some(&format!("127.0.0.1:{port}")),
            "",
        );
        assert_eq!((code, body.len()), (200, 0));
        assert!(head.contains("Content-Length: 14"), "{head}");
        let (code, head, _) = fetch(
            port,
            "POST",
            &format!("/{token}/index.html"),
            Some(&format!("127.0.0.1:{port}")),
            "Content-Length: 0\r\n",
        );
        assert_eq!(code, 405);
        assert!(head.contains("Allow: GET, HEAD"), "{head}");
    }

    #[test]
    fn content_types_follow_the_extension() {
        for (name, expected) in [
            ("a.html", "text/html; charset=utf-8"),
            ("a.HTM", "text/html; charset=utf-8"),
            ("a.css", "text/css; charset=utf-8"),
            ("a.js", "text/javascript; charset=utf-8"),
            ("a.mjs", "text/javascript; charset=utf-8"),
            ("a.json", "application/json; charset=utf-8"),
            ("a.svg", "image/svg+xml"),
            ("a.png", "image/png"),
            ("a.jpg", "image/jpeg"),
            ("a.jpeg", "image/jpeg"),
            ("a.gif", "image/gif"),
            ("a.webp", "image/webp"),
            ("a.woff2", "font/woff2"),
            ("a.wasm", "application/wasm"),
            ("a.ico", "image/x-icon"),
            ("a.mp4", "video/mp4"),
            ("a", "application/octet-stream"),
            ("a.unknown", "application/octet-stream"),
        ] {
            assert_eq!(content_type(Path::new(name)), expected, "{name}");
        }
    }

    /// Paths that escape (`..`, encoded `..`, injected separators) and hidden files get 403.
    #[test]
    fn nothing_outside_the_folder_or_hidden_is_reachable() {
        let fixture = Fixture::new("escape");
        let server = StaticServer::start().expect("Starts");
        let mount = server.mount(&fixture.site).expect("Mounts");
        let port = server.port();
        let token = token_of(&mount);
        for path in [
            "../secret.txt",
            "%2e%2e/secret.txt",
            "%2E%2E/secret.txt",
            "..%2fsecret.txt",
            "docs/%2e%2e/%2e%2e/secret.txt",
            "docs%2f..%2f..%2fsecret.txt",
            "..%5csecret.txt",
            ".env",
            "%2eenv",
            ".git/config",
            "docs/../.env",
        ] {
            let (code, _, body) = get(port, &format!("/{token}/{path}"));
            assert_eq!(code, 403, "{path}");
            assert!(
                !body.starts_with(b"secret") && !body.starts_with(b"TOKEN"),
                "{path}"
            );
        }
        // Broken escapes get 400; missing files get 404.
        assert_eq!(get(port, &format!("/{token}/bad%zz")).0, 400);
        assert_eq!(get(port, &format!("/{token}/missing.html")).0, 404);
        // absolute-form is not accepted.
        assert_eq!(
            get(port, &format!("http://127.0.0.1:{port}/{token}/index.html")).0,
            400
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_does_not_lead_out_of_the_folder() {
        let fixture = Fixture::new("symlink");
        std::os::unix::fs::symlink(
            fixture.base.join("secret.txt"),
            fixture.site.join("leak.txt"),
        )
        .expect("symlink");
        std::os::unix::fs::symlink(&fixture.base, fixture.site.join("up")).expect("symlink");
        std::os::unix::fs::symlink(
            fixture.site.join("index.html"),
            fixture.site.join("home.html"),
        )
        .expect("symlink");
        let server = StaticServer::start().expect("Starts");
        let mount = server.mount(&fixture.site).expect("Mounts");
        let port = server.port();
        let token = token_of(&mount);
        assert_eq!(get(port, &format!("/{token}/leak.txt")).0, 403);
        assert_eq!(get(port, &format!("/{token}/up/secret.txt")).0, 403);
        // Links pointing inside are served.
        assert_eq!(
            get(port, &format!("/{token}/home.html")).2,
            b"<h1>index</h1>"
        );
    }

    /// Rejects Host unless it exactly matches `127.0.0.1:<port>` (DNS rebinding).
    #[test]
    fn requests_for_another_host_are_refused() {
        let fixture = Fixture::new("host");
        let server = StaticServer::start().expect("Starts");
        let mount = server.mount(&fixture.site).expect("Mounts");
        let port = server.port();
        let target = format!("/{}/index.html", token_of(&mount));
        for host in [
            Some("evil.example".to_string()),
            Some(format!("evil.example:{port}")),
            Some(format!("localhost:{port}")),
            Some("127.0.0.1".to_string()),
            Some(format!("127.0.0.1:{}", port.wrapping_add(1))),
            Some(format!("127.0.0.1:{port}.evil.example")),
            None,
        ] {
            let (code, _, _) = fetch(port, "GET", &target, host.as_deref(), "");
            assert_eq!(code, 403, "{host:?}");
        }
        // Also reject attempts sending two Host headers to create a check mismatch.
        let (code, _, _) = fetch(
            port,
            "GET",
            &target,
            Some(&format!("127.0.0.1:{port}")),
            "Host: evil.example\r\n",
        );
        assert_eq!(code, 403);
    }

    /// Missing/unknown tokens get 404. Only root-relative references from a token-bearing page are forwarded.
    #[test]
    fn requests_without_a_known_token_find_nothing() {
        let fixture = Fixture::new("token");
        let server = StaticServer::start().expect("Starts");
        let mount = server.mount(&fixture.site).expect("Mounts");
        let port = server.port();
        let token = token_of(&mount);
        for target in [
            "/",
            "/index.html",
            "/0123456789abcdef0123456789abcdef/index.html",
        ] {
            assert_eq!(get(port, target).0, 404, "{target}");
        }
        let from_page = format!("Referer: http://127.0.0.1:{port}/{token}/index.html\r\n");
        let (code, head, _) = fetch(
            port,
            "GET",
            "/assets/app.js?v=2",
            Some(&format!("127.0.0.1:{port}")),
            &from_page,
        );
        assert_eq!(code, 302);
        assert!(
            head.contains(&format!("Location: /{token}/assets/app.js?v=2")),
            "{head}"
        );
        // Do not forward for Referers from other pages or with unknown tokens.
        for referer in [
            "Referer: https://evil.example/index.html\r\n".to_string(),
            format!("Referer: http://127.0.0.1:{port}/0123456789abcdef/index.html\r\n"),
            format!("Referer: http://localhost:{port}/{token}/index.html\r\n"),
        ] {
            let (code, _, _) = fetch(
                port,
                "GET",
                "/assets/app.js",
                Some(&format!("127.0.0.1:{port}")),
                &referer,
            );
            assert_eq!(code, 404, "{referer}");
        }
    }

    /// A removed mount's token stops working; removing the last mount stops the server and closes the port.
    #[test]
    fn dropping_the_last_mount_stops_the_server_and_closes_the_port() {
        let fixture = Fixture::new("stop");
        let mut hosting = StaticHosting::default();
        assert!(!hosting.is_running(), "Does not start until used");
        let first = hosting.mount(&fixture.site).expect("Mounts");
        let second = hosting.mount(&fixture.site.join("docs")).expect("Mounts");
        assert!(hosting.is_running());
        let port = first.server.port();
        assert_eq!(second.server.port(), port, "Shares one server");
        let first_token = token_of(&first);
        let second_token = token_of(&second);
        assert_ne!(first_token, second_token, "Tokens differ per mount");
        assert_eq!(first_token.len(), 32);

        drop(first);
        assert_eq!(get(port, &format!("/{first_token}/index.html")).0, 404);
        assert_eq!(get(port, &format!("/{second_token}/index.html")).0, 200);

        // It stops even with open connections (does not leave them waiting).
        let idle = TcpStream::connect(("127.0.0.1", port)).expect("Connects");
        drop(second);
        assert!(!hosting.is_running());
        assert!(
            TcpStream::connect(("127.0.0.1", port)).is_err(),
            "The port closes when stopped"
        );
        drop(idle);

        // Using it again starts it on a different port.
        let again = hosting.mount(&fixture.site).expect("Mounts again");
        assert!(hosting.is_running());
        assert_eq!(
            get(again.server.port(), &format!("/{}/", token_of(&again))).0,
            200
        );
    }

    #[test]
    fn only_folders_can_be_mounted_and_urls_stay_inside() {
        let fixture = Fixture::new("mount");
        let server = StaticServer::start().expect("Starts");
        assert!(server.mount(&fixture.site.join("index.html")).is_err());
        assert!(server.mount(&fixture.base.join("missing")).is_err());
        let mount = server.mount(&fixture.site).expect("Mounts");
        assert_eq!(mount.url_for(&fixture.base.join("secret.txt")), None);
        assert_eq!(mount.url_for(&fixture.site.join("missing.html")), None);
        assert_eq!(
            mount.relative_path_of("http://example.com/index.html"),
            None
        );
    }
}
