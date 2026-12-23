//! lsp — minimal LSP client (rust-analyzer, jdtls, and others). GPUI-independent.
//!
//! The design rationale is in `docs/research/git-terminal-lsp-design-notes.md`. The JSON-RPC
//! envelope is hand-written and only the needed types are defined (to avoid lsp-types version
//! drift). Transport is `std::process` + a **reader thread** (blocking) bridged to the GPUI
//! foreground through a `futures` channel (the same background → channel → pump pattern as
//! acp_client / terminal).
//!
//! - **Diagnostics** (`textDocument/publishDiagnostics`) arrive as notifications, so no
//!   capability is needed. The gutter only uses line numbers, so UTF-16 conversion is unnecessary.
//! - **Completion/hover/definition** are requests with UTF-16 code-unit positions ([`Position`]);
//!   callers convert byte ↔ UTF-16.

use anyhow::{Context as _, Result};
use futures::channel::{mpsc, oneshot};
#[cfg(test)]
use futures::StreamExt as _;
use host::{CommandSpec, Host, HostProcess, LocalHost};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

const JSONRPC: &str = "2.0";

/// Executable, arguments, environment and protocol language id for one language server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageServerSpec {
    pub language_id: &'static str,
    pub command: PathBuf,
    pub args: Vec<&'static str>,
    /// Extra environment variables for the server process (e.g. `JAVA_HOME`).
    pub env: Vec<(String, String)>,
    /// True when the binary is not installed yet and must be downloaded in the background.
    pub needs_install: bool,
}

/// Resolve a language server from a file extension. Also searches GUI-launch fallback
/// directories so servers installed outside the terminal PATH are found.
pub fn language_server_for(path: &Path) -> Option<LanguageServerSpec> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let server = |language_id, command, args: &[&'static str]| LanguageServerSpec {
        language_id,
        command,
        args: args.to_vec(),
        env: Vec::new(),
        needs_install: false,
    };
    match extension.as_str() {
        "rs" => rust_analyzer_path().map(|command| server("rust", command, &[])),
        "ts" | "tsx" | "mts" | "cts" => find_executable("typescript-language-server")
            .map(|command| server("typescript", command, &["--stdio"])),
        "js" | "jsx" | "mjs" | "cjs" => find_executable("typescript-language-server")
            .map(|command| server("javascript", command, &["--stdio"])),
        "py" | "pyi" => find_executable("pyright-langserver")
            .map(|command| server("python", command, &["--stdio"]))
            .or_else(|| find_executable("pylsp").map(|command| server("python", command, &[]))),
        "go" => find_executable("gopls").map(|command| server("go", command, &[])),
        "c" | "h" => find_executable("clangd").map(|command| server("c", command, &[])),
        "cpp" | "cc" | "cxx" | "hpp" | "hh" => {
            find_executable("clangd").map(|command| server("cpp", command, &[]))
        }
        "lua" => find_executable("lua-language-server").map(|command| server("lua", command, &[])),
        "zig" => find_executable("zls").map(|command| server("zig", command, &[])),
        // Eclipse JDT LS, launched through the wrapper bundled by the Zed Java extension.
        // Its arguments are empty: the wrapper picks the platform config and a per-folder data dir.
        "java" => {
            let (command, needs_install) = match jdtls_binary_path() {
                Some(path) => (path, false),
                None => (PathBuf::from("jdtls"), true),
            };
            Some(LanguageServerSpec {
                language_id: "java",
                command,
                args: Vec::new(),
                env: java_server_env(),
                needs_install,
            })
        }
        _ => None,
    }
}

fn find_executable(binary: &str) -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    // A safeguard for when PATH is trimmed on GUI launch. On Windows too, directories like
    // `.cargo/bin` are placed directly under `%USERPROFILE%` with the same name, so they become
    // candidates as-is.
    if let Some(home) = paths::home_dir() {
        for suffix in [
            ".local/bin",
            ".volta/bin",
            ".bun/bin",
            ".npm-global/bin",
            ".cargo/bin",
            ".deno/bin",
        ] {
            dirs.push(home.join(suffix));
        }
    }
    // Unix-specific standards. They don't exist on Windows, so don't include them as candidates.
    if cfg!(unix) {
        for base in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
            dirs.push(PathBuf::from(base));
        }
    }
    // Extension candidates are centralized in `host` (handles Windows PATHEXT).
    let names = host::executable_names(binary);
    dirs.into_iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
}

fn rust_analyzer_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("MYCODER_RUST_ANALYZER") {
        let path = PathBuf::from(explicit);
        if path.exists() {
            return Some(path);
        }
    }
    if let Some(home) = paths::home_dir() {
        let toolchains = home.join(".rustup/toolchains");
        if let Ok(entries) = std::fs::read_dir(toolchains) {
            for entry in entries.flatten() {
                let candidate = entry.path().join("bin/rust-analyzer");
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
        let proxy = home.join(".cargo/bin/rust-analyzer");
        if proxy.exists() {
            return Some(proxy);
        }
    }
    Some(PathBuf::from("rust-analyzer"))
}

// ── Java (Eclipse JDT LS) ──

/// Pinned bundle from the Zed Java extension. The wrapper requires Java >= 21.
const JDTLS_ARCHIVE_URL: &str =
    "https://github.com/ABckh/eclipse.jdt.ls/releases/download/v0.0.9/eclipse.jdt.ls.tar.gz";
const JDTLS_ARCHIVE_SHA256: &str =
    "1d2ea01cafc8b6dcccd658ea61c24d17aae4eef7dc5da5a5e9aefa3450b07c9c";

/// Path to a usable `jdtls`: an explicit override, PATH, or our cached download.
pub fn jdtls_binary_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("MYCODER_JDTLS") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(path) = find_executable("jdtls") {
        return Some(path);
    }
    let cached = paths::cache_dir()?
        .join("jdtls")
        .join("bin")
        .join(jdtls_binary_name());
    cached.is_file().then_some(cached)
}

fn jdtls_binary_name() -> &'static str {
    if cfg!(windows) {
        "jdtls.bat"
    } else {
        "jdtls"
    }
}

/// Pass `JAVA_HOME` through so the wrapper uses the JDK the user selected.
fn java_server_env() -> Vec<(String, String)> {
    std::env::var("JAVA_HOME")
        .map(|value| vec![("JAVA_HOME".to_string(), value)])
        .unwrap_or_default()
}

/// Download, verify and unpack the pinned jdtls bundle. This is blocking (network + disk),
/// so callers must run it on the background executor.
pub fn install_jdtls() -> Result<PathBuf> {
    use sha2::{Digest as _, Sha256};

    let cache_root = paths::cache_dir().context("cache directory is unavailable")?;
    let install_dir = cache_root.join("jdtls");
    let binary = install_dir.join("bin").join(jdtls_binary_name());
    if binary.is_file() {
        return Ok(binary);
    }
    std::fs::create_dir_all(&cache_root).context("cannot create the cache directory")?;
    // The pinned release ships a tar.gz for Unix and a zip for Windows; each has its own hash.
    let (archive_name, url, expected_sha) = if cfg!(windows) {
        (
            "eclipse.jdt.ls.zip",
            JDTLS_ARCHIVE_URL.replace(".tar.gz", ".zip"),
            "1aa78fdf4dcc0caf0e067df67c25cc7e89cf00a5fce93b05c900c8e5824bca46",
        )
    } else {
        (
            "eclipse.jdt.ls.tar.gz",
            JDTLS_ARCHIVE_URL.to_string(),
            JDTLS_ARCHIVE_SHA256,
        )
    };
    let archive = cache_root.join(archive_name);
    let output = child_process::command("curl")
        .args(["-fsSL", "--retry", "2", "--max-time", "300", "-o"])
        .arg(&archive)
        .arg(&url)
        .output()
        .context("cannot run curl to download jdtls")?;
    anyhow::ensure!(
        output.status.success(),
        "jdtls download failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );

    let bytes = std::fs::read(&archive).context("cannot read the downloaded archive")?;
    let hash = Sha256::digest(&bytes);
    let digest = hash.iter().map(|b| format!("{b:02x}")).collect::<String>();
    anyhow::ensure!(
        digest == expected_sha,
        "jdtls archive checksum mismatch: expected {expected_sha}, got {digest}"
    );

    let staging = cache_root.join(".jdtls-staging");
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    std::fs::create_dir_all(&staging)?;
    #[cfg(windows)]
    let unpack = {
        let script = format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            archive.display(),
            staging.display()
        );
        child_process::command("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
    };
    #[cfg(not(windows))]
    let unpack = child_process::command("tar")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&staging)
        .output();
    let unpack = unpack.context("cannot unpack jdtls")?;
    anyhow::ensure!(
        unpack.status.success(),
        "jdtls unpack failed: {}",
        String::from_utf8_lossy(&unpack.stderr).trim()
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(
            staging.join("bin").join(jdtls_binary_name()),
            std::fs::Permissions::from_mode(0o755),
        )?;
    }
    if install_dir.exists() {
        std::fs::remove_dir_all(&install_dir)?;
    }
    std::fs::rename(&staging, &install_dir).context("cannot move jdtls into place")?;
    // Best effort: the install succeeded, a leftover archive is harmless.
    let _ = std::fs::remove_file(&archive);
    Ok(binary)
}

/// Server notifications (method, params), e.g. `publishDiagnostics`.
pub type ServerNotification = (String, Value);

type ResponseResult = Result<Value, RpcError>;
type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<ResponseResult>>>>;
type ProcessStdin = Arc<Mutex<Box<dyn Write + Send>>>;

/// A JSON-RPC error.
#[derive(Debug, Clone, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// Lock a mutex (recover from poisoning with `into_inner` rather than panicking).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Write one `Content-Length` framed JSON-RPC body to the server's stdin.
fn write_frame(stdin: &Mutex<Box<dyn Write + Send>>, body: &str) -> std::io::Result<()> {
    let mut stdin = lock(stdin);
    write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    stdin.flush()
}

/// One language-server connection per project.
pub struct LspClient {
    stdin: ProcessStdin,
    next_id: AtomicI64,
    pending: Pending,
    client_process_id: Option<u32>,
    _process: HostProcess,
}

impl LspClient {
    /// Start a server (e.g. rust-analyzer / typescript-language-server --stdio) at `root`.
    /// `args` are server-specific startup arguments (usually empty; stdio servers use
    /// `["--stdio"]`). Also returns the channel on which notifications arrive.
    pub fn new(
        server: &Path,
        args: &[&str],
        root: &Path,
    ) -> Result<(LspClient, mpsc::UnboundedReceiver<ServerNotification>)> {
        Self::new_on(LocalHost::shared(), server, args, &[], root)
    }

    /// Start the server on the given host. Remote hosts launch it through their daemon and
    /// stdio is carried over the RPC stream.
    pub fn new_on(
        host: Arc<dyn Host>,
        server: &Path,
        args: &[&str],
        env: &[(String, String)],
        root: &Path,
    ) -> Result<(LspClient, mpsc::UnboundedReceiver<ServerNotification>)> {
        // The LSP processId is the client PID on the same OS as the server.
        let client_process_id = Some(std::process::id());
        let spec = CommandSpec::new(server.to_string_lossy(), root)
            .args(args.iter().copied())
            .envs(env.iter().cloned());
        let mut process = host
            .spawn_process(&spec)
            .with_context(|| format!("failed to start language server: {}", server.display()))?;
        let stdin = process.take_stdin()?;
        let stdout = process.take_stdout()?;
        let stdin = Arc::new(Mutex::new(stdin));
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (notification_tx, notification_rx) = mpsc::unbounded();

        let reader_pending = pending.clone();
        let reader_stdin = stdin.clone();
        std::thread::spawn(move || {
            reader_loop(stdout, reader_pending, notification_tx, reader_stdin)
        });

        let client = LspClient {
            stdin,
            next_id: AtomicI64::new(1),
            pending,
            client_process_id,
            _process: process,
        };
        Ok((client, notification_rx))
    }

    /// Send a request. The response arrives on the returned receiver (the reader thread correlates
    /// and resolves it).
    pub fn request(&self, method: &str, params: Value) -> oneshot::Receiver<ResponseResult> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        lock(&self.pending).insert(id, sender);
        let message = json!({ "jsonrpc": JSONRPC, "id": id, "method": method, "params": params });
        if let Err(error) = self.write_message(&message) {
            if let Some(sender) = lock(&self.pending).remove(&id) {
                let _ = sender.send(Err(RpcError {
                    code: -1,
                    message: format!("send failed: {error}"),
                }));
            }
        }
        receiver
    }

    /// Send a notification (no response).
    pub fn notify(&self, method: &str, params: Value) {
        let message = json!({ "jsonrpc": JSONRPC, "method": method, "params": params });
        if let Err(error) = self.write_message(&message) {
            eprintln!("failed to send LSP notification ({method}): {error}");
        }
    }

    fn write_message(&self, message: &Value) -> std::io::Result<()> {
        let body = serde_json::to_string(message)?;
        write_frame(&self.stdin, &body)
    }

    /// Send only the initialize request and return its receiver (for GPUI: don't hold `&self`
    /// across an await). When the response arrives, call [`Self::initialized`].
    pub fn initialize_request(&self, root: &Path) -> oneshot::Receiver<ResponseResult> {
        self.request(
            "initialize",
            initialize_params(root, self.client_process_id),
        )
    }

    /// The initialized notification (send once, after the initialize response).
    pub fn initialized(&self) {
        self.notify("initialized", json!({}));
    }

    /// initialize → receive capabilities → initialized notification (synchronous await version,
    /// for tests and standalone use).
    pub async fn initialize(&self, root: &Path) -> Result<Value> {
        let outcome = self
            .initialize_request(root)
            .await
            .context("no response to initialize")?;
        let result =
            outcome.map_err(|error| anyhow::anyhow!("initialize error: {}", error.message))?;
        self.initialized();
        Ok(result)
    }

    /// Notify that a file was opened (without this, rust-analyzer returns no diagnostics or
    /// completions).
    pub fn did_open(&self, path: &Path, language_id: &str, version: i32, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": {
                "uri": path_to_uri(path), "languageId": language_id, "version": version, "text": text
            } }),
        );
    }

    /// Notify that a file was closed (send when a tab closes, to stop tracking it).
    pub fn did_close(&self, path: &Path) {
        self.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": path_to_uri(path) } }),
        );
    }

    /// Change notification (v1 sends the full text).
    pub fn did_change(&self, path: &Path, version: i32, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": path_to_uri(path), "version": version },
                "contentChanges": [ { "text": text } ]
            }),
        );
    }

    /// Incremental didChange (M11-8). Only use when the server advertises Incremental sync.
    #[allow(clippy::too_many_arguments)]
    pub fn did_change_incremental(
        &self,
        path: &Path,
        version: i32,
        start_line: u32,
        start_character: u32,
        end_line: u32,
        end_character: u32,
        text: &str,
    ) {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": path_to_uri(path), "version": version },
                "contentChanges": [ {
                    "range": {
                        "start": { "line": start_line, "character": start_character },
                        "end": { "line": end_line, "character": end_character }
                    },
                    "text": text
                } ]
            }),
        );
    }

    /// Completion request (positions are UTF-16). The result Value is a `CompletionResponse`
    /// (Array or List).
    pub fn completion(
        &self,
        path: &Path,
        line: u32,
        character: u32,
    ) -> oneshot::Receiver<ResponseResult> {
        self.request(
            "textDocument/completion",
            json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": character }
            }),
        )
    }

    /// Hover request.
    pub fn hover(
        &self,
        path: &Path,
        line: u32,
        character: u32,
    ) -> oneshot::Receiver<ResponseResult> {
        self.request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": character }
            }),
        )
    }

    /// Document formatting request (⌥⇧F / format on save, M11). The result is TextEdit[].
    pub fn formatting(&self, path: &Path, tab_size: u32) -> oneshot::Receiver<ResponseResult> {
        self.request(
            "textDocument/formatting",
            json!({
                "textDocument": { "uri": path_to_uri(path) },
                "options": { "tabSize": tab_size, "insertSpaces": true }
            }),
        )
    }

    /// Rename request (F2, M11). The result is a WorkspaceEdit (changes / documentChanges).
    pub fn rename(
        &self,
        path: &Path,
        line: u32,
        character: u32,
        new_name: &str,
    ) -> oneshot::Receiver<ResponseResult> {
        self.request(
            "textDocument/rename",
            json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": character },
                "newName": new_name
            }),
        )
    }

    /// Find references request (⇧F12, M11). The result is Location[].
    pub fn references(
        &self,
        path: &Path,
        line: u32,
        character: u32,
    ) -> oneshot::Receiver<ResponseResult> {
        self.request(
            "textDocument/references",
            json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": character },
                "context": { "includeDeclaration": true }
            }),
        )
    }

    /// Code actions request (⌘., M11). Pass the diagnostics at that position in `diagnostics`
    /// (raw LSP JSON).
    pub fn code_actions(
        &self,
        path: &Path,
        line: u32,
        character: u32,
        diagnostics: serde_json::Value,
    ) -> oneshot::Receiver<ResponseResult> {
        self.request(
            "textDocument/codeAction",
            json!({
                "textDocument": { "uri": path_to_uri(path) },
                "range": {
                    "start": { "line": line, "character": character },
                    "end": { "line": line, "character": character }
                },
                "context": { "diagnostics": diagnostics }
            }),
        )
    }

    /// codeAction/resolve (for actions whose edit is resolved lazily, M11).
    pub fn resolve_code_action(
        &self,
        action: serde_json::Value,
    ) -> oneshot::Receiver<ResponseResult> {
        self.request("codeAction/resolve", action)
    }

    /// Workspace symbol request (⌘T, M11). The result is SymbolInformation[] / WorkspaceSymbol[].
    pub fn workspace_symbols(&self, query: &str) -> oneshot::Receiver<ResponseResult> {
        self.request("workspace/symbol", json!({ "query": query }))
    }

    /// Go-to-definition request. The result is Location / Location[] / LocationLink[].
    pub fn definition(
        &self,
        path: &Path,
        line: u32,
        character: u32,
    ) -> oneshot::Receiver<ResponseResult> {
        self.request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": character }
            }),
        )
    }
}

// ── Reader thread (Content-Length frames → correlation / notifications) ──

fn reader_loop(
    stdout: Box<dyn Read + Send>,
    pending: Pending,
    notification_tx: mpsc::UnboundedSender<ServerNotification>,
    stdin: ProcessStdin,
) {
    let mut reader = BufReader::new(stdout);
    loop {
        // Read headers up to `\r\n\r\n` to pick up Content-Length.
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => return, // EOF / error = server exited
                Ok(_) => {}
            }
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                break;
            }
            if let Some(value) = trimmed.strip_prefix("Content-Length:") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
        if content_length == 0 {
            continue;
        }
        let mut body = vec![0u8; content_length];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        let Ok(value) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
        dispatch(value, &pending, &notification_tx, &stdin);
    }
}

fn dispatch(
    value: Value,
    pending: &Pending,
    notification_tx: &mpsc::UnboundedSender<ServerNotification>,
    stdin: &ProcessStdin,
) {
    let id = value.get("id").and_then(Value::as_i64);
    let has_method = value.get("method").is_some();
    match (id, has_method) {
        // Response (id, no method) → resolve the pending request.
        (Some(id), false) => {
            if let Some(sender) = lock(pending).remove(&id) {
                let result = if let Some(error) = value.get("error") {
                    Err(serde_json::from_value(error.clone()).unwrap_or(RpcError {
                        code: 0,
                        message: "unknown error".to_string(),
                    }))
                } else {
                    Ok(value.get("result").cloned().unwrap_or(Value::Null))
                };
                let _ = sender.send(result); // receiver dropped: caller moved on, ignore
            }
        }
        // Server-to-client requests (id + method). Reply so servers such as jdtls do not stall.
        (Some(id), true) => {
            let method = value.get("method").and_then(Value::as_str).unwrap_or("");
            let reply = match method {
                // One settings object per requested item (jdtls reads these via didChangeConfiguration).
                "workspace/configuration" => {
                    let count = value
                        .pointer("/params/items")
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    json!({
                        "jsonrpc": JSONRPC, "id": id,
                        "result": vec![json!({}); count]
                    })
                }
                "client/registerCapability" | "window/workDoneProgress/create" => {
                    json!({ "jsonrpc": JSONRPC, "id": id, "result": null })
                }
                _ => json!({
                    "jsonrpc": JSONRPC, "id": id,
                    "error": { "code": -32601, "message": "method not found" }
                }),
            };
            if let Ok(body) = serde_json::to_string(&reply) {
                let _ = write_frame(stdin, &body);
            }
        }
        // Notification (no id, has method) → forward upward.
        (None, true) => {
            if let Some(method) = value.get("method").and_then(Value::as_str) {
                let params = value.get("params").cloned().unwrap_or(Value::Null);
                let _ = notification_tx.unbounded_send((method.to_string(), params));
            }
        }
        _ => {}
    }
}

// ── Minimal types (for parsing diagnostics; completion and other results stay as Value and are
// interpreted by callers) ──

/// Params of `textDocument/publishDiagnostics`.
#[derive(Debug, Clone, Deserialize)]
pub struct PublishDiagnosticsParams {
    pub uri: String,
    pub diagnostics: Vec<Diagnostic>,
}

/// One diagnostic. The gutter only uses the line number (`character` is unused).
#[derive(Debug, Clone, Deserialize)]
pub struct Diagnostic {
    pub range: Range,
    #[serde(default)]
    pub severity: Option<u8>,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

/// An LSP `TextEdit`. Positions are UTF-16 code units.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TextEdit {
    pub range: Range,
    #[serde(rename = "newText")]
    pub new_text: String,
}

/// A `WorkspaceEdit` for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTextEdits {
    pub path: PathBuf,
    pub edits: Vec<TextEdit>,
}

/// Destination of a go-to-definition jump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionLocation {
    pub path: PathBuf,
    pub position: Position,
}

/// Flatten LSP Hover contents (MarkupContent / MarkedString / MarkedString[]) into plain lines.
pub fn parse_hover_lines(value: &Value) -> Vec<String> {
    fn push_text(text: &str, lines: &mut Vec<String>) {
        for line in text.lines() {
            if !line.trim_start().starts_with("```") {
                lines.push(line.to_string());
            }
        }
    }

    fn push_marked(item: &Value, lines: &mut Vec<String>) {
        if let Some(text) = item.as_str() {
            push_text(text, lines);
        } else if let Some(text) = item.get("value").and_then(Value::as_str) {
            push_text(text, lines);
        }
    }

    let mut lines = Vec::new();
    let Some(contents) = value.get("contents") else {
        return lines;
    };
    if let Some(array) = contents.as_array() {
        for item in array {
            push_marked(item, &mut lines);
        }
    } else {
        push_marked(contents, &mut lines);
    }

    let mut compact: Vec<String> = Vec::new();
    for line in lines {
        if line.trim().is_empty() && compact.last().is_none_or(|last| last.trim().is_empty()) {
            continue;
        }
        compact.push(line);
    }
    while compact.last().is_some_and(|line| line.trim().is_empty()) {
        compact.pop();
    }
    compact
}

/// Convert an LSP `TextEdit[]` into a typed edit list. Skips invalid elements.
pub fn parse_text_edits(value: &Value) -> Vec<TextEdit> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|edit| serde_json::from_value(edit.clone()).ok())
        .collect()
}

/// Fold a `WorkspaceEdit` into per-file edits (handles both `changes` and `documentChanges`).
pub fn parse_workspace_edit(value: &Value) -> Vec<FileTextEdits> {
    let mut result = Vec::new();
    let mut push = |uri: &str, edits: &Value| {
        let Some(path) = uri_to_path(uri) else {
            return;
        };
        let edits = parse_text_edits(edits);
        if !edits.is_empty() {
            result.push(FileTextEdits { path, edits });
        }
    };

    if let Some(changes) = value.get("changes").and_then(Value::as_object) {
        for (uri, edits) in changes {
            push(uri, edits);
        }
    }
    if let Some(document_changes) = value.get("documentChanges").and_then(Value::as_array) {
        for change in document_changes {
            let Some(uri) = change.pointer("/textDocument/uri").and_then(Value::as_str) else {
                continue;
            };
            if let Some(edits) = change.get("edits") {
                push(uri, edits);
            }
        }
    }
    result
}

/// Apply a set of `TextEdit`s to the contents of a file that isn't open.
pub fn apply_text_edits_to_string(text: &str, edits: &[TextEdit]) -> String {
    let mut line_starts = vec![0usize];
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            line_starts.push(index + 1);
        }
    }
    let to_byte = |position: Position| -> usize {
        let line = (position.line as usize).min(line_starts.len() - 1);
        let start = line_starts[line];
        let end = line_starts.get(line + 1).copied().unwrap_or(text.len());
        let slice = &text[start..end];
        let mut utf16 = 0usize;
        for (offset, character) in slice.char_indices() {
            if utf16 >= position.character as usize {
                return start + offset;
            }
            utf16 += character.len_utf16();
        }
        end
    };
    let mut byte_edits: Vec<_> = edits
        .iter()
        .map(|edit| {
            let start = to_byte(edit.range.start);
            let end = to_byte(edit.range.end).max(start);
            (start, end, edit.new_text.as_str())
        })
        .collect();
    byte_edits.sort_by_key(|(start, _, _)| *start);

    let mut result = text.to_string();
    for (start, end, new_text) in byte_edits.into_iter().rev() {
        result.replace_range(start..end, new_text);
    }
    result
}

/// Return the first entry of a go-to-definition result (Location / Location[] / LocationLink[]).
pub fn parse_definition(value: &Value) -> Option<DefinitionLocation> {
    let location = match value {
        Value::Array(locations) => locations.first()?,
        Value::Object(_) => value,
        _ => return None,
    };
    let (uri, range) = if let Some(uri) = location.get("targetUri").and_then(Value::as_str) {
        let range = location
            .get("targetSelectionRange")
            .or_else(|| location.get("targetRange"))?;
        (uri, range)
    } else {
        (location.get("uri")?.as_str()?, location.get("range")?)
    };
    let position = serde_json::from_value(range.get("start")?.clone()).ok()?;
    Some(DefinitionLocation {
        path: uri_to_path(uri)?,
        position,
    })
}

/// Diagnostic severity (1=Error, 2=Warning, 3=Information, 4=Hint; defaults to Error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Information,
    Hint,
}

impl Severity {
    pub fn from_lsp(code: Option<u8>) -> Severity {
        match code {
            Some(2) => Severity::Warning,
            Some(3) => Severity::Information,
            Some(4) => Severity::Hint,
            _ => Severity::Error,
        }
    }
}

/// Minimal `InitializeParams` (explicit UTF-16, content formats for completion/hover).
fn initialize_params(root: &Path, client_process_id: Option<u32>) -> Value {
    let name = root
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    json!({
        "processId": client_process_id,
        "rootUri": path_to_uri(root),
        "capabilities": {
            // Declare UTF-16 explicitly (key to correctness). Diagnostics are receive-only and
            // need no capability.
            "general": { "positionEncodings": ["utf-16"] },
            "textDocument": {
                "completion": { "completionItem": { "snippetSupport": false } },
                "hover": { "contentFormat": ["markdown", "plaintext"] },
                // ⌘. code actions (M11): without literal support, rust-analyzer returns no actions.
                "codeAction": {
                    "codeActionLiteralSupport": {
                        "codeActionKind": { "valueSet": [
                            "", "quickfix", "refactor", "refactor.extract", "refactor.inline",
                            "refactor.rewrite", "source", "source.organizeImports"
                        ] }
                    },
                    "resolveSupport": { "properties": ["edit"] },
                    "dataSupport": true
                },
                "rename": {},
                "formatting": {},
                "references": {}
            },
            // Rename and code actions may come back in documentChanges form.
            "workspace": { "workspaceEdit": { "documentChanges": true } }
        },
        "workspaceFolders": [ { "uri": path_to_uri(root), "name": name } ],
    })
}

/// `file://...` URI → path. Correctly decodes LSP URI percent encoding.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let uri = url::Url::parse(uri).ok()?;
    if uri.scheme() == "file" {
        uri.to_file_path().ok()
    } else {
        None
    }
}

/// Path → `file://...` URI.
pub fn path_to_uri(path: &Path) -> String {
    url::Url::from_file_path(path)
        .map(|uri| uri.to_string())
        .unwrap_or_else(|_| format!("file://{}", path.display()))
}

#[cfg(test)]
mod tests {
    // Ignored tests here are environment-dependent (real LSP servers: rust-analyzer, /tmp/lsp-test,
    // and jdtls which also needs network + Java). Opt-in only:
    // cargo test -p lang --lib -- --ignored --nocapture
    use super::*;

    #[test]
    fn server_registry_maps_extensions() {
        // rust-analyzer always resolves (the bare command name is the fallback), so this
        // assertion does not depend on what is installed on the test machine.
        let rust = language_server_for(Path::new("src/main.rs")).unwrap();
        assert_eq!(rust.language_id, "rust");
        assert!(rust.command.to_string_lossy().ends_with("rust-analyzer"));

        assert!(language_server_for(Path::new("README.md")).is_none());
        assert!(language_server_for(Path::new("image.png")).is_none());

        // Java is registered even before jdtls is downloaded; the workspace installer
        // resolves the binary on a background thread and then starts the server.
        let java = language_server_for(Path::new("src/Main.java")).unwrap();
        assert_eq!(java.language_id, "java");
        assert!(java.args.is_empty());
    }

    #[test]
    fn dispatch_answers_jdtls_configuration_requests() {
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (tx, _rx) = mpsc::unbounded();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let stdin: ProcessStdin = Arc::new(Mutex::new(Box::new(CapturingWriter(captured.clone()))));
        dispatch(
            json!({
                "jsonrpc": "2.0", "id": 11, "method": "workspace/configuration",
                "params": { "items": [{ "section": "java" }, { "section": "java_home" }] }
            }),
            &pending,
            &tx,
            &stdin,
        );
        let written = String::from_utf8(lock(&captured).clone()).expect("utf8 reply");
        let body = written.split("\r\n\r\n").nth(1).expect("JSON-RPC body");
        let reply: Value = serde_json::from_str(body).expect("parse reply");
        assert_eq!(reply["result"], json!([{}, {}]));
    }

    struct CapturingWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for CapturingWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn hover_contents_are_normalized_to_plain_lines() {
        let hover = json!({
            "contents": [
                { "language": "rust", "value": "```rust\nfn main()\n```" },
                "\nextra\n\n"
            ]
        });
        assert_eq!(parse_hover_lines(&hover), vec!["fn main()", "", "extra"]);
        assert!(parse_hover_lines(&Value::Null).is_empty());
    }

    /// Test fixture: a pair of absolute path and its file URI.
    ///
    /// The `url` crate's `to_file_path` / `from_file_path` judge by the **rules of the running OS**.
    /// Using a fixed POSIX value (`file:///x/lib.rs`) as-is always yields `None` on Windows,
    /// because a Windows file URI needs a drive letter. **It was the fixture, not the
    /// implementation, that was biased** (2026-08-22, WINDOWS-PORT.md §4). URIs actually passed to
    /// LSP servers take this form too.
    fn file_fixture(relative: &str) -> (PathBuf, String) {
        (
            PathBuf::from(format!("/{relative}")),
            format!("file:///{relative}"),
        )
    }

    #[test]
    fn parse_definition_handles_location_shapes() {
        let (lib_path, lib_uri) = file_fixture("x/lib.rs");
        let location = json!({ "uri": lib_uri, "range": { "start": { "line": 10, "character": 4 }, "end": { "line": 10, "character": 9 } } });
        assert_eq!(
            parse_definition(&location),
            Some(DefinitionLocation {
                path: lib_path,
                position: Position {
                    line: 10,
                    character: 4
                },
            })
        );
        assert_eq!(
            parse_definition(&json!([location.clone()])),
            parse_definition(&location)
        );

        let (module_path, module_uri) = file_fixture("y/m.rs");
        let link = json!([{ "targetUri": module_uri, "targetSelectionRange": { "start": { "line": 3, "character": 0 }, "end": { "line": 3, "character": 2 } } }]);
        assert_eq!(
            parse_definition(&link),
            Some(DefinitionLocation {
                path: module_path,
                position: Position {
                    line: 3,
                    character: 0
                },
            })
        );
        assert_eq!(parse_definition(&Value::Null), None);
    }

    #[test]
    fn apply_text_edits_handles_utf16_multiline_and_unsorted_input() {
        let parse = |value| parse_text_edits(&value);
        let edits = parse(json!([
            { "range": { "start": {"line": 0, "character": 1}, "end": {"line": 0, "character": 2} }, "newText": "YY" }
        ]));
        assert_eq!(
            apply_text_edits_to_string("※x€\nsecond line\n", &edits),
            "※YY€\nsecond line\n"
        );

        let edits = parse(json!([
            { "range": { "start": {"line": 0, "character": 8}, "end": {"line": 0, "character": 13} }, "newText": "3" },
            { "range": { "start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3} }, "newText": "1" }
        ]));
        assert_eq!(
            apply_text_edits_to_string("one two three", &edits),
            "1 two 3"
        );

        let edits = parse(json!([
            { "range": { "start": {"line": 0, "character": 1}, "end": {"line": 2, "character": 1} }, "newText": "" }
        ]));
        assert_eq!(apply_text_edits_to_string("aaa\nbbb\nccc", &edits), "acc");
    }

    #[test]
    fn parse_workspace_edit_supports_changes_and_document_changes() {
        let (first_path, first_uri) = file_fixture("a.rs");
        let value = json!({
            "changes": {
                first_uri: [
                    { "range": { "start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3} }, "newText": "new" }
                ]
            }
        });
        let parsed = parse_workspace_edit(&value);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].path, first_path);
        assert_eq!(parsed[0].edits.len(), 1);

        let (second_path, second_uri) = file_fixture("b.rs");
        let value = json!({
            "documentChanges": [
                { "textDocument": { "uri": second_uri, "version": 3 },
                  "edits": [ { "range": { "start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 1} }, "newText": "x" } ] }
            ]
        });
        let parsed = parse_workspace_edit(&value);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].path, second_path);
    }

    #[test]
    fn uri_roundtrip() {
        let (path, expected_uri) = file_fixture("Users/x/main.rs");
        let uri = path_to_uri(&path);
        assert_eq!(uri, expected_uri);
        assert_eq!(uri_to_path(&uri), Some(path));

        let (path_with_space, _) = file_fixture("Users/x/project name/main.rs");
        let uri = path_to_uri(&path_with_space);
        assert!(
            uri.contains("project%20name"),
            "spaces are percent-encoded: {uri}"
        );
        assert_eq!(uri_to_path(&uri), Some(path_with_space));
    }

    #[test]
    fn remote_initialize_does_not_advertise_local_pid() {
        let params = initialize_params(Path::new("/workspace"), None);
        assert!(params["processId"].is_null());
    }

    #[test]
    fn dispatch_resolves_response() {
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (tx, _rx) = mpsc::unbounded();
        // We can't build a real stdin, so verify only the response path (the branch that doesn't
        // use stdin).
        let (sender, receiver) = oneshot::channel();
        lock(&pending).insert(7, sender);
        // A dummy that needs no stdin (the response branch doesn't touch it).
        let fake_stdin = make_fake_stdin();
        dispatch(
            json!({ "jsonrpc": "2.0", "id": 7, "result": { "ok": true } }),
            &pending,
            &tx,
            &fake_stdin,
        );
        let got = futures::executor::block_on(receiver).expect("response arrives");
        let value = got.expect("result is Ok");
        assert_eq!(value["ok"].as_bool(), Some(true));
    }

    #[test]
    fn dispatch_forwards_notification() {
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (tx, mut rx) = mpsc::unbounded();
        let fake_stdin = make_fake_stdin();
        dispatch(
            json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": { "uri": "file:///a.rs", "diagnostics": [] } }),
            &pending,
            &tx,
            &fake_stdin,
        );
        let (method, params) =
            futures::executor::block_on(rx.next()).expect("notification arrives");
        assert_eq!(method, "textDocument/publishDiagnostics");
        let parsed: PublishDiagnosticsParams = serde_json::from_value(params).expect("parses");
        assert_eq!(parsed.uri, "file:///a.rs");
    }

    /// Verify the initialize handshake with a real rust-analyzer (receiving capabilities).
    /// Skipped by default because it needs a real server and this repository. Run with
    /// `cargo test -p lang -- --ignored`.
    #[test]
    #[ignore]
    fn real_initialize_handshake() {
        let home = paths::home_dir().expect("home directory");
        let server = home.join(".cargo/bin/rust-analyzer");
        if !server.exists() {
            eprintln!("skipping: rust-analyzer not found");
            return;
        }
        // crates/lang → repository root.
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("repo root")
            .to_path_buf();
        let (client, _notifications) = LspClient::new(&server, &[], &root).expect("starts");
        let result = futures::executor::block_on(client.initialize(&root)).expect("initialize");
        assert!(
            result.get("capabilities").is_some(),
            "capabilities are returned"
        );
        // Completion / hover / definition providers are advertised.
        let capabilities = &result["capabilities"];
        assert!(
            capabilities.get("completionProvider").is_some(),
            "completion provider"
        );
        eprintln!("rust-analyzer capabilities OK");
    }

    /// Verify that real rust-analyzer emits diagnostics (requires a Cargo project with an error at
    /// `/tmp/lsp-test`).
    /// Run with `cargo test -p lang -- --ignored real_diagnostics_flow --nocapture`.
    #[test]
    #[ignore]
    fn real_diagnostics_flow() {
        let home = paths::home_dir().expect("home directory");
        let server = home.join(".cargo/bin/rust-analyzer");
        let root = Path::new("/tmp/lsp-test");
        if !server.exists() || !root.exists() {
            eprintln!("skipping: prerequisites missing (server or /tmp/lsp-test)");
            return;
        }
        let (client, mut rx) = LspClient::new(&server, &[], root).expect("starts");
        futures::executor::block_on(client.initialize(root)).expect("initialize");
        let main = root.join("src/main.rs");
        let text = std::fs::read_to_string(&main).expect("read main.rs");
        client.did_open(&main, "rust", 1, &text);
        // Watch up to 400 notifications; success is a non-empty publishDiagnostics.
        for _ in 0..400 {
            let Some((method, params)) = futures::executor::block_on(rx.next()) else {
                break;
            };
            eprintln!("notification: {method}");
            if method == "textDocument/publishDiagnostics" {
                let parsed: PublishDiagnosticsParams =
                    serde_json::from_value(params).expect("parses");
                if !parsed.diagnostics.is_empty() {
                    eprintln!(
                        "★ {} diagnostics, first: [line {}] {}",
                        parsed.diagnostics.len(),
                        parsed.diagnostics[0].range.start.line,
                        parsed.diagnostics[0].message
                    );
                    return;
                }
            }
        }
        panic!("no diagnostics arrived (rust-analyzer warmup or configuration issue)");
    }

    /// End-to-end check with the bundled jdtls. Requires network on first run.
    /// Run with `cargo test -p lang -- --ignored real_jdtls_install_and_handshake --nocapture`.
    #[test]
    #[ignore]
    fn real_jdtls_install_and_handshake() {
        let binary = install_jdtls().expect("jdtls install");
        let root = std::env::temp_dir().join(format!("mycoder_jdtls_probe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("temp project");
        let main = root.join("Main.java");
        std::fs::write(
            &main,
            "public class Main { public static void main(String[] args) {} }\n",
        )
        .expect("java source");
        let (client, _notifications) =
            LspClient::new_on(LocalHost::shared(), &binary, &[], &java_server_env(), &root)
                .expect("start jdtls");
        let capabilities =
            futures::executor::block_on(client.initialize(&root)).expect("initialize");
        assert!(
            capabilities.get("capabilities").is_some(),
            "capabilities returned"
        );
        client.did_open(&main, "java", 1, &std::fs::read_to_string(&main).unwrap());
        // jdtls returns [] for an empty query; "*" is the initial query mycoder sends.
        for query in ["*", "Main"] {
            let response = futures::executor::block_on(client.workspace_symbols(query))
                .expect("workspace/symbol response")
                .expect("workspace/symbol result");
            assert!(
                response
                    .as_array()
                    .is_some_and(|symbols| !symbols.is_empty()),
                "workspace/symbol({query:?}) returned {response}"
            );
            eprintln!("workspace/symbol({query:?}): {response}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Dummy stdin for tests (the response/notification branches never write to it).
    fn make_fake_stdin() -> ProcessStdin {
        Arc::new(Mutex::new(Box::new(std::io::sink())))
    }
}
