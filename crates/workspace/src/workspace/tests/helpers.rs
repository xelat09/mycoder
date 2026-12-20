use crate::workspace::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Wrapper that detects Host trait calls during render using two kinds of host.
/// Presents local files as a different host; also used by tests in other modules.
pub(super) struct RenderAuditHost {
    inner: Arc<dyn Host>,
    remote: bool,
    armed: AtomicBool,
    calls: AtomicUsize,
}

impl RenderAuditHost {
    pub(super) fn new(remote: bool) -> Self {
        Self {
            inner: host::LocalHost::shared(),
            remote,
            armed: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
        }
    }

    pub(super) fn arm(&self) {
        self.calls.store(0, Ordering::SeqCst);
        self.armed.store(true, Ordering::SeqCst);
    }

    pub(super) fn disarm(&self) {
        self.armed.store(false, Ordering::SeqCst);
    }

    pub(super) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn record(&self) {
        if self.armed.load(Ordering::SeqCst) {
            self.calls.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Host for RenderAuditHost {
    fn id(&self) -> &str {
        self.record();
        if self.remote {
            "render-audit-remote"
        } else {
            "render-audit-local"
        }
    }

    fn display_name(&self) -> &str {
        self.record();
        if self.remote {
            "Render Audit Remote"
        } else {
            "Render Audit Local"
        }
    }

    fn host_for_project(&self, path: &Path) -> anyhow::Result<Arc<dyn Host>> {
        self.record();
        self.inner.host_for_project(path)
    }

    fn canonicalize(&self, path: &Path) -> anyhow::Result<PathBuf> {
        self.record();
        self.inner.canonicalize(path)
    }

    fn metadata(&self, path: &Path) -> anyhow::Result<host::HostMetadata> {
        self.record();
        self.inner.metadata(path)
    }

    fn read_dir(&self, path: &Path) -> anyhow::Result<Vec<host::HostEntry>> {
        self.record();
        self.inner.read_dir(path)
    }

    fn read_file(&self, path: &Path) -> anyhow::Result<host::FileContent> {
        self.record();
        self.inner.read_file(path)
    }

    fn write_file(
        &self,
        path: &Path,
        bytes: &[u8],
        condition: host::WriteCondition,
    ) -> anyhow::Result<host::FileRevision> {
        self.record();
        self.inner.write_file(path, bytes, condition)
    }

    fn list_files(&self, root: &Path, limit: usize) -> anyhow::Result<Vec<PathBuf>> {
        self.record();
        self.inner.list_files(root, limit)
    }

    fn search_project(
        &self,
        root: &Path,
        spec: &host::TextSearchSpec,
        file_limit: usize,
    ) -> anyhow::Result<Vec<host::TextSearchHit>> {
        self.record();
        self.inner.search_project(root, spec, file_limit)
    }

    fn run_command(&self, spec: &host::CommandSpec) -> anyhow::Result<host::CommandOutput> {
        self.record();
        self.inner.run_command(spec)
    }

    fn spawn_process(&self, spec: &host::CommandSpec) -> anyhow::Result<host::HostProcess> {
        self.record();
        self.inner.spawn_process(spec)
    }

    fn terminal_launch(&self, cwd: &Path) -> anyhow::Result<Option<host::TerminalLaunch>> {
        self.record();
        self.inner.terminal_launch(cwd)
    }
}

/// Audit host that counts only I/O methods (those involving a round trip).
///
/// It does not count **in-memory attributes** like `id()`. Mixing them in would measure
/// "did we touch the word host" rather than "did we touch host on the UI thread".
pub(super) struct BlockingIoAuditHost {
    inner: Arc<dyn Host>,
    io_calls: AtomicUsize,
}

impl BlockingIoAuditHost {
    pub(super) fn new() -> Self {
        Self {
            inner: host::LocalHost::shared(),
            io_calls: AtomicUsize::new(0),
        }
    }

    pub(super) fn io_calls(&self) -> usize {
        self.io_calls.load(Ordering::SeqCst)
    }

    fn record_io(&self) {
        self.io_calls.fetch_add(1, Ordering::SeqCst);
    }
}

impl Host for BlockingIoAuditHost {
    fn id(&self) -> &str {
        "blocking-io-audit"
    }

    fn display_name(&self) -> &str {
        "Blocking IO Audit"
    }

    fn host_for_project(&self, path: &Path) -> anyhow::Result<Arc<dyn Host>> {
        self.inner.host_for_project(path)
    }

    fn canonicalize(&self, path: &Path) -> anyhow::Result<PathBuf> {
        self.record_io();
        self.inner.canonicalize(path)
    }

    fn metadata(&self, path: &Path) -> anyhow::Result<host::HostMetadata> {
        self.record_io();
        self.inner.metadata(path)
    }

    fn read_dir(&self, path: &Path) -> anyhow::Result<Vec<host::HostEntry>> {
        self.record_io();
        self.inner.read_dir(path)
    }

    fn read_file(&self, path: &Path) -> anyhow::Result<host::FileContent> {
        self.record_io();
        self.inner.read_file(path)
    }

    fn write_file(
        &self,
        path: &Path,
        bytes: &[u8],
        condition: host::WriteCondition,
    ) -> anyhow::Result<host::FileRevision> {
        self.record_io();
        self.inner.write_file(path, bytes, condition)
    }

    fn list_files(&self, root: &Path, limit: usize) -> anyhow::Result<Vec<PathBuf>> {
        self.record_io();
        self.inner.list_files(root, limit)
    }

    fn search_project(
        &self,
        root: &Path,
        spec: &host::TextSearchSpec,
        file_limit: usize,
    ) -> anyhow::Result<Vec<host::TextSearchHit>> {
        self.record_io();
        self.inner.search_project(root, spec, file_limit)
    }

    fn run_command(&self, spec: &host::CommandSpec) -> anyhow::Result<host::CommandOutput> {
        self.record_io();
        self.inner.run_command(spec)
    }

    fn spawn_process(&self, spec: &host::CommandSpec) -> anyhow::Result<host::HostProcess> {
        self.record_io();
        self.inner.spawn_process(spec)
    }

    fn terminal_launch(&self, cwd: &Path) -> anyhow::Result<Option<host::TerminalLaunch>> {
        self.record_io();
        self.inner.terminal_launch(cwd)
    }
}

/// For verifying terminal key delivery: installs the default keymap (`platform` version) and focuses
/// one bottom-dock terminal. The terminal does not start a PTY (it records written bytes).
pub(super) fn terminal_key_fixture(
    cx: &mut gpui::TestAppContext,
    platform: keymap_core::KeymapPlatform,
) -> (
    Entity<Workspace>,
    Entity<terminal_view::TerminalView>,
    &mut gpui::VisualTestContext,
    PathBuf,
) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_terminal_keys_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(
        &settings_path,
        r#"{"onboarded":true,"agent_prewarm":false}"#,
    )
    .unwrap();
    cx.update(|cx| {
        settings::init(Some(settings_path), None, cx);
        let bindings = keymap_core::load_bindings(&keymap_core::default_keymap_json(platform), cx)
            .expect("Could load the default keymap");
        cx.bind_keys(bindings);
    });
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    let terminal = workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        workspace.chrome.show_bottom = true;
        let dock = workspace.project_sessions.projects[0]
            .session
            .terminal_dock
            .clone();
        let terminal = dock.update(cx, |dock, cx| dock.ensure_active_test(cx));
        window.focus(&terminal.read(cx).focus_handle(), cx);
        terminal
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    (workspace, terminal, cx, root)
}

/// Test window for Chat. Points the chat location at a temp directory (does not touch real user documents).
pub(super) fn chat_workspace<'a>(
    cx: &'a mut gpui::TestAppContext,
    label: &str,
) -> (
    PathBuf,
    gpui::Entity<Workspace>,
    &'a mut gpui::VisualTestContext,
) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_chat_mode_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("project")).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(
        &settings_path,
        serde_json::json!({
            "onboarded": true,
            "agent_prewarm": false,
            "chat": { "directory": root.join("chats") },
        })
        .to_string(),
    )
    .unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));
    let project = root.join("project");
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    (root, workspace, cx)
}

/// Temp dir and settings for Captain tests. The agent launch command points at a non-existent path
/// (so sending does not start a real agent and is folded as a launch failure). ✳ summaries and auto-naming are also stopped —
/// both are one-shot generations that do not go through the launch-command override (the default agent's CLI), and after a failed turn they
/// started a real `claude -p` (which runs on the user's subscription).
pub(super) fn captain_test_home(label: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_captain_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(
        &settings_path,
        r#"{"onboarded":true,"agent_prewarm":false,"captain_agent":"Claude Code",
            "tier2_summaries":false,"agent_auto_name":false,
            "agent_servers":{"claude":{"type":"custom","command":"/nonexistent/mycoder-test-agent"}}}"#,
    )
    .unwrap();
    (root, settings_path)
}
