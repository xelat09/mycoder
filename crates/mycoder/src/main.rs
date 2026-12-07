//! mycoder — a custom GPUI-based editor. Entry point.
//!
//! `mycoder [<path>...]` opens each path as a project (a rail item). Passing a file opens its parent as the
//! project and the file in the editor. With no arguments, all previous windows (the `window_sessions` in mycoder.db)
//! are restored. The only supported OS is Linux (Wayland / X11) (DECISIONS 2026-11-18).

use gpui::{
    actions, point, prelude::*, px, size, App, Bounds, Focusable, TitlebarOptions, WindowBounds,
    WindowOptions,
};
use gpui_platform::application;
use std::path::{Path, PathBuf};

/// The `mycodercli` command for the terminal (`mycoder cli` / `install-cli` / `uninstall-cli`).
mod cli;
mod fleet;
/// The MCP server (`mycoder mcp`), the interface AI agents use to work with projects.
mod mcp;
/// The app's menu bar (uses gpui's Menu API, routed through the same dispatch system as keymaps).
mod menus;
/// Skills for agents (`mycoder skills get|install|list`).
mod skills;
/// List, read, write to, and wait on terminals of the running GUI (`mycoder terminal …`).
mod terminal;
use std::time::Instant;
use workspace::{ProjectSource, RestoredTabs, WindowPersistence, Workspace};

actions!(mycoder, [Quit]);

/// A plan for one window to open at startup (project list, tabs to restore, active state, and the DB window id).
struct WindowPlan {
    layout_payload: Option<String>,
    sources: Vec<ProjectSource>,
    open_files: Vec<RestoredTabs>,
    active: usize,
    /// `None` = do not write a window session (offscreen capture).
    window_id: Option<String>,
}

/// Decide which windows to open at startup from command-line arguments (or DB window sessions).
/// With arguments = that single window (new window id; previous windows remain in the DB until the next argument-free launch).
/// Without arguments = all previously alive windows (or the last closed one if none). The last entry is the most recently touched window.
fn resolve_windows(storage: Option<&storage::Storage>) -> Vec<WindowPlan> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has_explicit_args = !args.is_empty();
    let mut sources = Vec::new();
    let mut open_files: Vec<RestoredTabs> = Vec::new();

    for arg in args {
        let path = PathBuf::from(&arg);
        if path.is_file() {
            let file = paths::canonicalize(&path).unwrap_or(path);
            let parent = file
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            sources.push(ProjectSource::local(parent));
            open_files.push(RestoredTabs::single(file));
        } else if path.is_dir() {
            sources.push(ProjectSource::local(
                paths::canonicalize(&path).unwrap_or(path),
            ));
            open_files.push(RestoredTabs::default());
        } else {
            eprintln!("not found (skipping): {arg}");
        }
    }

    // No arguments → restore all previous windows (one per line; main window = last touched = the last entry)
    if !has_explicit_args {
        let plans = storage.map(restored_window_plans).unwrap_or_default();
        if !plans.is_empty() {
            return plans;
        }
        // Last resort: the current directory. Offscreen QA lands here directly and does not read user state.
        return vec![current_directory_plan()];
    }
    vec![WindowPlan {
        layout_payload: None,
        sources,
        open_files,
        active: 0,
        window_id: Some(workspace::new_window_session_id()),
    }]
}

/// Turn DB window sessions (all previously alive windows, or the last closed one) into an open plan.
/// Shared by argument-free startup and reopening from the Dock (when no windows exist).
fn restored_window_plans(storage: &storage::Storage) -> Vec<WindowPlan> {
    let mut plans = Vec::new();
    let rows = match storage.claim_window_sessions() {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("cannot read previous window sessions: {error:#}");
            Vec::new()
        }
    };
    for (window_id, payload) in rows {
        let plan = workspace::decode_window_session(&payload).and_then(
            |(saved_projects, saved_active)| {
                restore_window_plan(saved_projects, saved_active, window_id.clone()).map(
                    |mut plan| {
                        plan.layout_payload = Some(payload.clone());
                        plan
                    },
                )
            },
        );
        match plan {
            Some(plan) => plans.push(plan),
            None => {
                // Corrupted content / no project can be opened → treat as closed and do not show it next time.
                eprintln!("cannot restore a previous window (treating as closed): {window_id}");
                if let Err(error) = storage.mark_window_session_closed(&window_id) {
                    eprintln!("cannot mark the window session as closed: {error:#}");
                }
            }
        }
    }
    plans
}

/// Open one window with the current directory (last resort when no window can be restored).
///
/// But **places that cannot be projects are not opened** ([`opens_as_project`]). When launched from Finder / Dock the
/// current directory is `/`, and from the Windows Start menu it is the install location; on first run that was being
/// opened as a project. In that case, start with a window with no folder and let the user choose in step 3 of the first-run guide.
fn current_directory_plan() -> WindowPlan {
    let mut sources = Vec::new();
    let mut open_files = Vec::new();
    let home = paths::home_dir();
    let executable_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    if let Ok(cwd) = std::env::current_dir() {
        if opens_as_project(&cwd, home.as_deref(), executable_dir.as_deref()) {
            sources.push(ProjectSource::local(cwd));
            open_files.push(RestoredTabs::default());
        }
    }
    WindowPlan {
        layout_payload: None,
        sources,
        open_files,
        active: 0,
        window_id: Some(workspace::new_window_session_id()),
    }
}

/// Whether the current directory may be opened as a project on an argument-free launch. The filesystem root
/// (`/` and `C:\`), the home directory, and mycoder's executable location (inside the .app or the install directory) are not opened.
fn opens_as_project(cwd: &Path, home: Option<&Path>, executable_dir: Option<&Path>) -> bool {
    if cwd.parent().is_none() {
        return false;
    }
    let same = |other: Option<&Path>| {
        other.is_some_and(|other| {
            paths::canonicalize_or_keep(other) == paths::canonicalize_or_keep(cwd)
        })
    };
    !same(home) && !same(executable_dir)
}

/// Turn one DB row (window session) into an openable form. `None` if none can be opened.
fn restore_window_plan(
    saved_projects: Vec<workspace::SavedProject>,
    saved_active: usize,
    window_id: String,
) -> Option<WindowPlan> {
    let mut sources = Vec::new();
    let mut open_files = Vec::new();
    let mut active = 0;
    for (saved_index, saved) in saved_projects.into_iter().enumerate() {
        if saved_index == saved_active {
            active = sources.len();
        }
        sources.push(ProjectSource::local(saved.root));
        open_files.push(RestoredTabs {
            files: saved.open_files,
            active: saved.active_file,
            pinned: saved.pinned_files,
        });
    }
    if sources.is_empty() {
        return None;
    }
    Some(WindowPlan {
        layout_payload: None,
        sources,
        open_files,
        active,
        window_id: Some(window_id),
    })
}

/// Load and bind the user's keymap.json (does nothing if absent).
/// Called after the default keymap, so later bindings win. keymap_core skips broken entries with a warning.
fn load_user_keymap(path: &Path, cx: &mut App) {
    let Ok(json) = std::fs::read_to_string(path) else {
        return;
    };
    match keymap_core::load_bindings(&json, cx) {
        Ok(bindings) => {
            if !bindings.is_empty() {
                println!(
                    "applied user keymap: {} ({} bindings)",
                    path.display(),
                    bindings.len()
                );
                cx.bind_keys(bindings);
            }
        }
        Err(error) => eprintln!("failed to load user keymap (continuing with defaults): {error:#}"),
    }
}

/// Bind the default keymap (at startup and when re-reading keymap.json).
fn bind_default_keymap(cx: &mut App) {
    match keymap_core::load_bindings(
        &keymap_core::default_keymap_json(keymap_core::KeymapPlatform::current()),
        cx,
    ) {
        Ok(bindings) => cx.bind_keys(bindings),
        Err(error) => eprintln!("failed to load keymap: {error:#}"),
    }
}

/// Live reload of the user's keymap.json (keys change immediately on save, M10-13).
/// **On reload, discard all bindings and rebind in default → user order** (O27). Simply rebinding on top would leave
/// bindings removed from keymap.json (and those reset in the key bindings screen) in place until the next restart.
fn watch_user_keymap(path: PathBuf, cx: &mut App) {
    let Some(parent) = path.parent().map(Path::to_path_buf) else {
        return;
    };
    // On first launch the settings directory does not exist yet. Watching a nonexistent path
    // crashes with "Input watch path is neither a file nor a directory" (confirmed on Windows, 2026-08-22).
    // On mac it was hidden because existing users have the directory;
    // in a fresh environment it happens on all three platforms.
    if let Err(error) = std::fs::create_dir_all(&parent) {
        eprintln!(
            "cannot create the settings directory (giving up on keymap watching): {} — {error}",
            parent.display()
        );
        return;
    }
    let (sender, mut receiver) = futures::channel::mpsc::unbounded::<()>();
    let target = path.clone();
    // keymap.json is in the local settings directory; watch it on the local host.
    let local_host = host::LocalHost::shared();
    let watch = project::watch_root(&local_host, &parent, move |paths| {
        if paths.iter().any(|changed| changed == &target) {
            let _ = sender.unbounded_send(());
        }
    });
    let watch = match watch {
        Ok(watch) => watch,
        Err(error) => {
            eprintln!("cannot start watching keymap: {error:#}");
            return;
        }
    };
    cx.spawn(async move |cx| {
        use futures::StreamExt as _;
        let _keep_alive = watch; // dropping stops watching (kept alive until the app exits)
        while receiver.next().await.is_some() {
            // Coalesce consecutive saves over 200ms.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(200))
                .await;
            while receiver.try_recv().is_ok() {}
            let path = path.clone();
            cx.update(|cx| {
                cx.clear_key_bindings();
                bind_default_keymap(cx);
                load_user_keymap(&path, cx);
                // Menu key labels are a snapshot at set_menus time, so re-set menus to update them.
                cx.set_menus(menus::app_menus());
            });
        }
    })
    .detach();
}

/// Load the bundled fonts. UI = IBM Plex Sans JP, code = Guguru Sans Code (Google Sans Code +
/// a monospace version of IBM Plex Sans JP). Both are SIL OFL (see `assets/fonts/`). Embedded in the binary (`include_bytes!`).
fn load_fonts(cx: &App) {
    use std::borrow::Cow;
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/IBMPlexSansJP-Regular.ttf"
        ))),
        Cow::Borrowed(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/IBMPlexSansJP-SemiBold.ttf"
        ))),
        Cow::Borrowed(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/GuguruSansCode-Regular.ttf"
        ))),
        Cow::Borrowed(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/GuguruSansCode-Bold.ttf"
        ))),
    ];
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        eprintln!("failed to load fonts (continuing with defaults): {error}");
    }
}

/// Embed icon SVGs for the rail etc. (Lucide, ISC license) in the binary and serve them to gpui's `svg()`.
/// `svg().path("icons/…")` looks them up here. They are drawn as monochrome masks and tinted with `text_color`.
struct Assets;

impl gpui::AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        macro_rules! icon {
            ($name:literal) => {
                include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/", $name))
                    .as_slice()
            };
        }
        let bytes: &'static [u8] = match path {
            // The app icon (for the About modal, source image for .icns, with a rounded mask applied).
            "icon/mycoder.png" => include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/assets/icon/mycoder.png"
            ))
            .as_slice(),
            "icons/panel-left.svg" => icon!("panel-left.svg"),
            "icons/search.svg" => icon!("search.svg"),
            "icons/git-branch.svg" => icon!("git-branch.svg"),
            "icons/sparkles.svg" => icon!("sparkles.svg"),
            "icons/square-terminal.svg" => icon!("square-terminal.svg"),
            "icons/folder-plus.svg" => icon!("folder-plus.svg"),
            "icons/folder-tree.svg" => icon!("folder-tree.svg"),
            "icons/settings.svg" => icon!("settings.svg"),
            "icons/square-check.svg" => icon!("square-check.svg"),
            "icons/server.svg" => icon!("server.svg"),
            "icons/list.svg" => icon!("list.svg"),
            "icons/columns-2.svg" => icon!("columns-2.svg"),
            "icons/columns-3.svg" => icon!("columns-3.svg"),
            "icons/layout-grid.svg" => icon!("layout-grid.svg"),
            "icons/message-square.svg" => icon!("message-square.svg"),
            "icons/inbox.svg" => icon!("inbox.svg"),
            "icons/maximize.svg" => icon!("maximize.svg"),
            "icons/minus.svg" => icon!("minus.svg"),
            "icons/square.svg" => icon!("square.svg"),
            "icons/fold-vertical.svg" => icon!("fold-vertical.svg"),
            "icons/trash-2.svg" => icon!("trash-2.svg"),
            "icons/arrow-down-to-line.svg" => icon!("arrow-down-to-line.svg"),
            "icons/bell.svg" => icon!("bell.svg"),
            "icons/bell-off.svg" => icon!("bell-off.svg"),
            "icons/eye.svg" => icon!("eye.svg"),
            // Pinned tabs (in place of ×, O26).
            "icons/pin.svg" => icon!("pin.svg"),
            // Explorer manual refresh (right end of the header) and Web tab reload.
            "icons/refresh-cw.svg" => icon!("refresh-cw.svg"),
            // Settings › Appearance individual color changes (open/close, close the picker).
            "icons/chevron-right.svg" => icon!("chevron-right.svg"),
            "icons/chevron-down.svg" => icon!("chevron-down.svg"),
            "icons/x.svg" => icon!("x.svg"),
            // Web tab toolbar (back / forward / DevTools / open in default browser).
            "icons/arrow-left.svg" => icon!("arrow-left.svg"),
            "icons/arrow-right.svg" => icon!("arrow-right.svg"),
            "icons/code-xml.svg" => icon!("code-xml.svg"),
            "icons/external-link.svg" => icon!("external-link.svg"),
            // Web tab Design (pick an element and pass it to AI).
            "icons/mouse-pointer-click.svg" => icon!("mouse-pointer-click.svg"),
            // Diagnostic counts in the status bar (errors / warnings).
            "icons/circle-x.svg" => icon!("circle-x.svg"),
            "icons/triangle-alert.svg" => icon!("triangle-alert.svg"),
            // AI agent brand logos (Simple Icons, CC0, for identification in Settings).
            "icons/brand-claude.svg" => icon!("brand-claude.svg"),
            "icons/brand-copilot.svg" => icon!("brand-copilot.svg"),
            "icons/brand-qwen.svg" => icon!("brand-qwen.svg"),
            "icons/brand-opencode.svg" => icon!("brand-opencode.svg"),
            "icons/brand-kimi.svg" => icon!("brand-kimi.svg"),
            // Connector services (Simple Icons, CC0, Settings "Connections").
            "icons/brand-gmail.svg" => icon!("brand-gmail.svg"),
            "icons/brand-googlecalendar.svg" => icon!("brand-googlecalendar.svg"),
            "icons/brand-googledrive.svg" => icon!("brand-googledrive.svg"),
            "icons/brand-supabase.svg" => icon!("brand-supabase.svg"),
            "icons/brand-figma.svg" => icon!("brand-figma.svg"),
            "icons/brand-stripe.svg" => icon!("brand-stripe.svg"),
            "icons/brand-drawio.svg" => icon!("brand-drawio.svg"),
            // File-type icons. Language logos = Simple Icons (CC0); folders / generic = Lucide (ISC).
            // All are drawn as monochrome masks with a light tint from `file_type_color` (shape distinguishes them; color is reserved for identity).
            "icons/file-rust.svg" => icon!("file-rust.svg"),
            "icons/file-javascript.svg" => icon!("file-javascript.svg"),
            "icons/file-typescript.svg" => icon!("file-typescript.svg"),
            "icons/file-tsx.svg" => icon!("file-tsx.svg"),
            "icons/file-python.svg" => icon!("file-python.svg"),
            "icons/file-go.svg" => icon!("file-go.svg"),
            "icons/file-json.svg" => icon!("file-json.svg"),
            "icons/file-yaml.svg" => icon!("file-yaml.svg"),
            "icons/file-toml.svg" => icon!("file-toml.svg"),
            "icons/file-html.svg" => icon!("file-html.svg"),
            "icons/file-css.svg" => icon!("file-css.svg"),
            "icons/file-markdown.svg" => icon!("file-markdown.svg"),
            "icons/file-shell.svg" => icon!("file-shell.svg"),
            "icons/file-c.svg" => icon!("file-c.svg"),
            "icons/file-cpp.svg" => icon!("file-cpp.svg"),
            "icons/file-git.svg" => icon!("file-git.svg"),
            "icons/file-docker.svg" => icon!("file-docker.svg"),
            "icons/file-text.svg" => icon!("file-text.svg"),
            "icons/file-image.svg" => icon!("file-image.svg"),
            "icons/file-generic.svg" => icon!("file-generic.svg"),
            "icons/folder.svg" => icon!("folder.svg"),
            "icons/folder-open.svg" => icon!("folder-open.svg"),
            _ => return Ok(None),
        };
        Ok(Some(std::borrow::Cow::Borrowed(bytes)))
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<gpui::SharedString>> {
        Ok(Vec::new())
    }
}

/// The `mycoder config <get|set|list> …` subcommand. Read and write settings from the CLI (settings.json is the truth).
/// Writes go straight to settings.json: **the running app applies them live via the watcher**, and they persist across restarts.
/// Returns true if a CLI command was handled (exit without opening the GUI). One of settings' "writers" (same path as UI toggles / MCP).
fn run_config_cli() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("config") {
        return false;
    }
    let user_path = settings_core::user_settings_path();
    match args.get(1).map(String::as_str) {
        Some("list") => {
            let store = settings_core::SettingsStore::load(user_path.as_deref(), None);
            match serde_json::to_string_pretty(store.merged()) {
                Ok(text) => println!("{text}"),
                Err(error) => eprintln!("failed to show settings: {error}"),
            }
        }
        Some("get") => match args.get(2) {
            Some(key) => {
                let store = settings_core::SettingsStore::load(user_path.as_deref(), None);
                match store.merged().get(key) {
                    Some(value) => println!("{value}"),
                    None => eprintln!("no such key: {key}"),
                }
            }
            None => eprintln!("usage: mycoder config get <key>"),
        },
        Some("set") => match (args.get(2), args.get(3), user_path) {
            (Some(key), Some(raw), Some(path)) => {
                // Interpret the value as JSON (true/false, number, "string", array); fall back to a plain string.
                let value = serde_json::from_str(raw)
                    .unwrap_or_else(|_| serde_json::Value::String(raw.clone()));
                match settings_core::persist_user_value(&path, key, value) {
                    Ok(()) => println!("set {key} = {raw}"),
                    Err(error) => eprintln!("failed to save: {error:#}"),
                }
            }
            _ => eprintln!("usage: mycoder config set <key> <value>"),
        },
        _ => eprintln!("usage: mycoder config <list | get <key> | set <key> <value>>"),
    }
    true
}

/// Start the control IPC (`~/.mycoder/gui.sock`, or a named pipe on Windows) **once per window**.
///
/// The only way the `mycodercli` CLI and MCP find the "running GUI". The first window to bind
/// becomes the owner; the rest wait with periodic retries in control_ipc.
///
/// **Do not put this inside the development probe group (`#[cfg(debug_assertions)]` block).** While it was there,
/// release builds never opened the socket and `mycodercli` fell back to LaunchServices (discovered in v0.1.14, 2026-09-11).
fn start_control_ipc_for_window(window: &mut gpui::Window, cx: &mut gpui::Context<Workspace>) {
    let Some(handle) = window.window_handle().downcast::<Workspace>() else {
        return;
    };
    // An update may not arrive immediately after a window is built. Giving up after one attempt would leave IPC down
    // for the lifetime of this window, so wait and retry a few times.
    cx.spawn(async move |_workspace, cx| {
        for attempt in 1..=10 {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            match handle.update(cx, |workspace, _window, cx| workspace.start_control_ipc(cx)) {
                Ok(()) => return,
                Err(error) if attempt == 10 => eprintln!("cannot start control IPC: {error}"),
                Err(_) => {}
            }
        }
    })
    .detach();
}

/// Resolve a theme name (built-in → user theme in the settings folder's themes/ → dark).
/// Development: override settings with MYCODER_THEME=<name> (for capture checks, non-destructive).
fn resolve_theme(cx: &App) -> theme_core::Theme {
    let themes_dir = settings::user_themes_dir(cx);
    let theme_name = std::env::var("MYCODER_THEME").unwrap_or_else(|_| settings::get(cx).theme);
    // Color overrides (theme_overrides) are applied by Workspace (it also holds the pre-override theme).
    theme_core::resolve(&theme_name, themes_dir.as_deref())
}

/// The default window size is 1280×800. To capture a full tall panel in screenshot verification,
/// set `MYCODER_WINDOW_SIZE=1280x1500` (development aid; unchanged if the env var is unset).
fn default_window_size() -> gpui::Size<gpui::Pixels> {
    std::env::var("MYCODER_WINDOW_SIZE")
        .ok()
        .and_then(|spec| {
            let (width, height) = spec.split_once('x')?;
            Some(size(
                px(width.trim().parse().ok()?),
                px(height.trim().parse().ok()?),
            ))
        })
        .unwrap_or_else(|| size(px(1280.0), px(800.0)))
}

/// Open windows according to the plan (shared by startup and reopening from the Dock). Windows after the first are slightly offset, and
/// the last one (main window = most recently touched) is opened last and brought forward. `on_primary` is called with that window once it
/// has actually opened (gpui-fast: `open_window` returns a Task — dropping it would cancel the open — so the restore runs in the task's
/// continuation instead of inline).
fn open_planned_windows(
    plans: Vec<WindowPlan>,
    storage: Option<storage::Storage>,
    theme: theme_core::Theme,
    on_primary: Option<Box<dyn FnOnce(gpui::WindowHandle<Workspace>, &mut App)>>,
    cx: &mut App,
) {
    let bounds = Bounds::centered(None, default_window_size(), cx);
    let mut on_primary = on_primary;
    let window_count = plans.len();
    for (index, plan) in plans.into_iter().enumerate() {
        let offset = px(28.0 * index as f32);
        let plan_bounds = Bounds::new(bounds.origin + point(offset, offset), bounds.size);
        let on_primary = if index + 1 == window_count {
            on_primary.take()
        } else {
            None
        };
        // The outer Some means "the decision to open the DB is already made in main". With storage=None, Workspace
        // does not open it a second time, avoiding a repeat of the same exclusive-lock error.
        let persistence = Some(WindowPersistence {
            window_id: storage.as_ref().and(plan.window_id.clone()),
            storage: storage.clone(),
        });
        let build_theme = theme.clone();
        let build_sources = plan.sources;
        let build_active = plan.active;
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(plan_bounds)),
                // Hide the default system title bar to draw our own (UI-SPEC §3).
                // Keep the traffic lights and move them into the 32px title bar.
                titlebar: Some(TitlebarOptions {
                    title: Some("mycoder".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(13.0), px(10.0))),
                }),
                // false on mac for custom dragging, true on Windows for OS dragging (see the constant's docs).
                is_movable: workspace::WINDOW_IS_MOVABLE,
                ..Default::default()
            },
            move |window, cx| {
                // The gate on window close (confirm when it is the last window, O4) and marking our DB row closed.
                if let Some(persistence) = &persistence {
                    workspace::install_window_close_hook(window, cx, persistence);
                }
                cx.new(|cx| {
                    Workspace::new_sources_with_active(
                        build_sources,
                        build_active,
                        build_theme,
                        persistence,
                        cx,
                    )
                })
            },
        );
        // gpui-fast: `open_window` returns a Task (dropping it would cancel the open), so the restore
        // runs in the task's continuation and the primary handle reaches `on_primary` there.
        let open_files = plan.open_files;
        let layout_payload = plan.layout_payload;
        cx.spawn(async move |cx| {
            let handle = match opened.await {
                Ok(handle) => handle,
                Err(error) => {
                    eprintln!("cannot open a window: {error}");
                    return;
                }
            };
            if let Err(error) = handle.update(cx, |workspace, window, cx| {
                workspace.restore_open_file(&open_files, window, cx);
                if let Some(payload) = &layout_payload {
                    workspace.restore_window_state(payload, cx);
                }
                workspace.check_hot_exit_restore(cx);
                let focus = workspace.focus_handle(cx);
                window.focus(&focus, cx);
                start_control_ipc_for_window(window, cx);
            }) {
                eprintln!("initialization failed: {error}");
            }
            if let Some(on_primary) = on_primary {
                cx.update(|cx| on_primary(handle, cx));
            }
        })
        .detach();
    }
}

/// Convert a file URL from LaunchServices back to an OS path (also decodes spaces, non-ASCII characters, and #).
fn external_url_paths(urls: &[String]) -> Vec<PathBuf> {
    urls.iter()
        .filter_map(|raw| url::Url::parse(raw).ok())
        .filter(|parsed| parsed.scheme() == "file")
        .filter_map(|parsed| parsed.to_file_path().ok())
        .collect()
}

/// The Dock icon was clicked (macOS reopen; GPUI calls this **only when there is no visible window**).
/// If there are no windows, reopen the previous ones (same restore as an argument-free launch); if one is merely hidden or minimized,
/// bring it forward. This is also the way back from "hide and keep running" (O4).
fn reopen_windows(cx: &mut App) {
    let front = cx
        .window_stack()
        .unwrap_or_else(|| cx.windows())
        .into_iter()
        .find_map(|window| window.downcast::<Workspace>());
    if let Some(window) = front {
        cx.activate(true);
        if let Err(error) = window.update(cx, |_, window, _| window.activate_window()) {
            eprintln!("cannot bring the window forward: {error:#}");
        }
        return;
    }
    let storage = cx
        .try_global::<workspace::AppStorage>()
        .and_then(|global| global.0.clone());
    let mut plans = storage
        .as_ref()
        .map(restored_window_plans)
        .unwrap_or_default();
    if plans.is_empty() {
        plans.push(current_directory_plan());
    }
    let theme = resolve_theme(cx);
    open_planned_windows(plans, storage, theme, None, cx);
    cx.activate(true);
}

fn main() {
    // When launched from Finder/Dock, stderr goes to /dev/null — redirect it to a log file first
    // (before the panic hook, so crash backtraces land in the same log). Terminal / pipe /
    // MCP stdio is passed through (see workspace::logging).
    workspace::redirect_output_for_gui_launch();
    // Finder/Dock launches also get only launchd's default four PATH entries, so nvm's node and CLIs in ~/.local/bin are
    // invisible (ACP agents use `#!/usr/bin/env node`, so without node they die immediately).
    // Import the login shell's PATH here, before any window opens, while still single-threaded.
    workspace::inherit_login_shell_path();
    // Append the locations of Node.js / agent CLIs that mycoder installed via Settings' "Install" to PATH
    // (system-installed tools take precedence). Add them even if absent now so later installs are found.
    host::append_toolchain_to_path();
    // Panic hook (M13 release readiness): writes a crash log no matter which thread panics; on the next launch,
    // a status bar chip links to a bug-report issue. Installed first, before GPUI starts.
    workspace::install_panic_hook();
    // Development: MYCODER_PANIC_PROBE=1 panics a background thread 1.5s after startup
    // (E2E verification of hook → crashes/ log + pending marker → chip on next launch).
    #[cfg(debug_assertions)]
    if std::env::var_os("MYCODER_PANIC_PROBE").is_some() {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            panic!("MYCODER_PANIC_PROBE: intentional panic for crash hook verification");
        });
    }
    // Handle CLI subcommands before opening the GUI (`mycoder config …` / `mycoder mcp …`).
    if run_config_cli() {
        return;
    }
    if fleet::run_cli() {
        return;
    }
    if skills::run_cli() {
        return;
    }
    if terminal::run_cli() {
        return;
    }
    // open via the `mycodercli` shim, and installing / removing the shim (cli.rs).
    if cli::run() {
        return;
    }
    // MCP server (the interface agents use to work with projects). It takes over stdio, so no GUI is opened.
    if mcp::run() {
        return;
    }
    // Single-instance breakwater: if a live GUI exists, pass argv over IPC and exit immediately (so the Dock gets no
    // extra icon, and as insurance against the Turso exclusive lock). This folds the remaining duplicate-launch paths, such as direct
    // `open -n` and the old `mycodercli` shim (dev builds excluded, see cli.rs).
    if cli::forward_launch_to_running_gui() {
        return;
    }
    let startup = Instant::now();
    // Startup breakdown (`MYCODER_STARTUP_LOG=1`). A single `startup_ms` number does not show
    // **which stage is slow**. On 2026-08-23 Windows startup was ~2.4× that of mac
    // (523ms vs ~215ms), so cumulative elapsed time per stage is now recorded.
    fn stage(startup: &Instant, name: &str) {
        if std::env::var_os("MYCODER_STARTUP_LOG").is_some() {
            println!(
                "startup_stage {name}={:.1}",
                startup.elapsed().as_secs_f64() * 1000.0
            );
        }
    }
    // file:// URLs arriving via Finder/Dock "Open With" etc. (on mac, application:openURLs:).
    // The callback only exists on Application and has no cx, so register it **before** run and deliver it to a window
    // via a channel → foreground spawn (inside run) (paired with CFBundleDocumentTypes, M13).
    let (open_urls_tx, open_urls_rx) = futures::channel::mpsc::unbounded::<Vec<String>>();
    let app = application().with_assets(Assets);
    app.on_open_urls(move |urls| {
        let _ = open_urls_tx.unbounded_send(urls);
    });
    // The Dock icon (when no window is visible): reopen a window / restore a hidden one.
    app.on_reopen(reopen_windows);
    app.run(move |cx: &mut App| {
        // By this point GPUI platform initialization is done (on Windows: DirectX device + DirectWrite).
        stage(&startup, "app_run_entered");
        load_fonts(cx);
        stage(&startup, "fonts_loaded");

        // Offscreen QA does not touch the user's normal session: it neither reads nor writes window sessions.
        let screenshot_mode =
            cfg!(feature = "screenshot") && std::env::var_os("MYCODER_SCREENSHOT").is_some();
        // The local DB (window sessions, hot exit, threads). One DB shared by all windows.
        // Capture does not open the DB itself, so it does not compete with the dogfood app for Turso's process-exclusive lock.
        // However, capture isolated by `MYCODER_HOME` sees a different DB, so it may open it (allowing offscreen verification of
        // persistence features such as Chat listing and resume).
        let storage = if screenshot_mode && std::env::var_os("MYCODER_HOME").is_none() {
            None
        } else {
            workspace::open_default_storage()
        };
        stage(&startup, "storage_opened");
        let mut plans = resolve_windows(storage.as_ref());
        if screenshot_mode {
            for plan in &mut plans {
                plan.window_id = None;
            }
        }
        // The main window = the last entry (most recently touched). Open it last and bring it forward; it is the target for project settings and dev probes.
        let sources = plans
            .last()
            .map(|primary| primary.sources.clone())
            .unwrap_or_default();
        // The starting point for the development probe MYCODER_OPEN_TABS; unused in release builds.
        #[cfg(debug_assertions)]
        let active_project = plans.last().map(|primary| primary.active).unwrap_or(0);
        stage(&startup, "projects_resolved");
        // Put settings (default → user → project) into a **reactive global** and start file watching.
        // From then on, UI toggles, CLI, MCP, and hand edits all update this one store and propagate live.
        let local_settings_root = sources.first().map(|source| source.root().to_path_buf());
        settings::init(settings_core::user_settings_path(), local_settings_root, cx);
        // Connection API keys live in the OS keychain (issue #38 H3). Tests keep them in memory.
        settings::install_os_keychain(cx);
        stage(&startup, "settings_ready");
        // Identity for OS notifications (O12). Windows notifications need an AppUserModelID (mac uses the bundle ID,
        // so no action there; Linux uses only the display name). Match the CFBundleIdentifier in bundle-mac.sh.
        cx.set_app_identity("dev.mycoder.editor", "mycoder");
        // Where a clicked notification goes, and recounting the Dock's needs-attention badge (O12).
        workspace::install_agent_notifications(cx);
        // Keep the machine awake while agents are working (O13, setting `keep_awake`).
        workspace::install_keep_awake(cx);
        // Terminal font size, font, scrollback, cursor, and shell (O25, settings `terminal_*`).
        workspace::install_terminal_settings(cx);
        // UI and code typefaces (O27, settings `ui_font_family` / `code_font_family`).
        workspace::install_font_settings(cx);
        let theme = resolve_theme(cx);

        bind_default_keymap(cx);
        // The user keymap (~/Library/Application Support/mycoder/keymap.json, M10-13).
        // Bound **after** the defaults, so user keys win. File watching provides live reload.
        let user_keymap_path = settings_core::user_settings_path()
            .as_deref()
            .and_then(Path::parent)
            .map(|dir| dir.join("keymap.json"));
        if let Some(keymap_path) = user_keymap_path {
            load_user_keymap(&keymap_path, cx);
            watch_user_keymap(keymap_path, cx);
        }
        // The native macOS menu bar + Dock menu (M13). Key labels resolve from a keymap snapshot,
        // so set this up **after** binding keymaps (defaults + user).
        cx.set_menus(menus::app_menus());
        cx.set_dock_menu(menus::dock_menu());
        // Development: MYCODER_MENU_PROBE=1 reads back and prints the menu bar registered with the OS
        // (the mac implementation keeps an owned copy alongside setMainMenu_, mechanical proof of registration).
        #[cfg(debug_assertions)]
        if std::env::var_os("MYCODER_MENU_PROBE").is_some() {
            match cx.get_menus() {
                Some(menus) => {
                    for menu in &menus {
                        println!("menu: {} ({} items)", menu.name, menu.items.len());
                    }
                }
                None => println!("menu: (not registered)"),
            }
        }
        // A way to reach the DB without a window (⌘Q when no windows exist, or reopening from the Dock).
        cx.set_global(workspace::AppStorage(storage.clone()));

        stage(&startup, "before_open_window");
        // gpui-fast: `open_window` completes asynchronously, so the development probes (and the
        // screenshot capture) run once the primary (= last) window has actually opened.
        #[cfg(debug_assertions)]
        let on_primary: Option<Box<dyn FnOnce(gpui::WindowHandle<Workspace>, &mut App)>> = {
            // Development: MYCODER_OPEN_TABS=a.rs,b.rs,… opens multiple tabs in the active project (multi-tab verification).
            let extra_tabs = std::env::var("MYCODER_OPEN_TABS").ok().map(|value| {
                let root = sources
                    .get(active_project)
                    .map(|source| source.root().to_path_buf())
                    .unwrap_or_else(|| PathBuf::from("."));
                value
                    .split(',')
                    .filter(|entry| !entry.is_empty())
                    .map(|entry| root.join(entry))
                    .collect::<Vec<_>>()
            });
            Some(Box::new(
                move |window: gpui::WindowHandle<Workspace>, cx: &mut App| {
                    if let Err(error) = window.update(cx, |workspace, window, cx| {
                        // Development: MYCODER_NAMING_CONFIRM=1 confirms the naming input with Enter after 1s (file creation verification).
                        if std::env::var_os("MYCODER_NAMING_CONFIRM").is_some() {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(1000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_confirm_naming(window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_RENAME_PROBE="row:col:newname" runs rename (after 8s by default).
                        if let Ok(probe) = std::env::var("MYCODER_RENAME_PROBE") {
                            let parts: Vec<&str> = probe.splitn(3, ':').collect();
                            if let [row, column, name] = parts[..] {
                                if let (Ok(row), Ok(column)) =
                                    (row.parse::<usize>(), column.parse::<usize>())
                                {
                                    let name = name.to_string();
                                    if let Some(handle) =
                                        window.window_handle().downcast::<Workspace>()
                                    {
                                        let delay_ms = std::env::var("MYCODER_TYPE_PROBE_DELAY_MS")
                                            .ok()
                                            .and_then(|value| value.parse::<u64>().ok())
                                            .unwrap_or(8000);
                                        cx.spawn(async move |_workspace, cx| {
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(delay_ms))
                                                .await;
                                            let _ = handle.update(cx, |workspace, window, cx| {
                                                workspace.debug_rename_probe(
                                                    row, column, name, window, cx,
                                                );
                                            });
                                        })
                                        .detach();
                                    }
                                }
                            }
                        }
                        // Development: MYCODER_INLINE_PROBE="<instruction>" selects all → ⌘I → run (after 2s, M12-8).
                        // With MYCODER_INLINE_ACCEPT=1, wait for the suggestion and apply + save (accept round trip).
                        if let Ok(instruction) = std::env::var("MYCODER_INLINE_PROBE") {
                            if !instruction.trim().is_empty() {
                                let accept = std::env::var("MYCODER_INLINE_ACCEPT")
                                    .is_ok_and(|value| value == "1");
                                if let Some(handle) = window.window_handle().downcast::<Workspace>()
                                {
                                    cx.spawn(async move |_workspace, cx| {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(2000))
                                            .await;
                                        let _ = handle.update(cx, |workspace, window, cx| {
                                            workspace.debug_inline_probe(
                                                instruction,
                                                accept,
                                                window,
                                                cx,
                                            );
                                        });
                                    })
                                    .detach();
                                }
                            }
                        }
                        // Development: MYCODER_SWITCHER_PROBE=<ms>[;<filter>] opens the ⌘O switcher (M12-12 render
                        // verification; combined with ACP_PROBE it also captures running dots). After `;` is text typed once open
                        // (to capture the selected row's destination lighting up on the rail, 2026-10-01).
                        if let Ok(probe) = std::env::var("MYCODER_SWITCHER_PROBE") {
                            let (delay, query) = match probe.split_once(';') {
                                Some((delay, query)) => {
                                    (delay.to_string(), Some(query.to_string()))
                                }
                                None => (probe, None),
                            };
                            if let Ok(delay_ms) = delay.parse::<u64>() {
                                if let Some(handle) = window.window_handle().downcast::<Workspace>()
                                {
                                    cx.spawn(async move |_workspace, cx| {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(delay_ms))
                                            .await;
                                        let _ = handle.update(cx, |workspace, window, cx| {
                                            workspace.debug_open_switcher(
                                                query.as_deref(),
                                                window,
                                                cx,
                                            );
                                        });
                                    })
                                    .detach();
                                }
                            }
                        }
                        // Development: MYCODER_LAUNCHER_PROBE=<ms>[;<filter>] opens the rail's "+" launcher
                        // (render verification of filtering in the input field and recent items). After `;` is text to type into the field.
                        if let Ok(probe) = std::env::var("MYCODER_LAUNCHER_PROBE") {
                            let (delay, query) = match probe.split_once(';') {
                                Some((delay, query)) => {
                                    (delay.to_string(), Some(query.to_string()))
                                }
                                None => (probe, None),
                            };
                            if let Ok(delay_ms) = delay.parse::<u64>() {
                                if let Some(handle) = window.window_handle().downcast::<Workspace>()
                                {
                                    cx.spawn(async move |_workspace, cx| {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(delay_ms))
                                            .await;
                                        let _ = handle.update(cx, |workspace, window, cx| {
                                            workspace.debug_open_launcher(
                                                query.as_deref(),
                                                window,
                                                cx,
                                            );
                                        });
                                    })
                                    .detach();
                                }
                            }
                        }
                        // Development: MYCODER_FLASH_PROBE=<ms> repeatedly shows the project-switch flash
                        // (loops at <ms> intervals so offscreen capture can catch it at any time; render verification only).
                        if let Ok(interval) = std::env::var("MYCODER_FLASH_PROBE") {
                            if let Ok(interval_ms) = interval.parse::<u64>() {
                                if let Some(handle) = window.window_handle().downcast::<Workspace>()
                                {
                                    cx.spawn(async move |_workspace, cx| loop {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(interval_ms))
                                            .await;
                                        if handle
                                            .update(cx, |workspace, _window, cx| {
                                                workspace.debug_project_flash(cx);
                                            })
                                            .is_err()
                                        {
                                            break;
                                        }
                                    })
                                    .detach();
                                }
                            }
                        }
                        // Development: MYCODER_TAB_RENAME_PROBE=1 opens the Agent tab rename modal (after 2s, #4 render verification).
                        if std::env::var("MYCODER_TAB_RENAME_PROBE").is_ok_and(|value| value == "1")
                        {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, _window, cx| {
                                        workspace.debug_tab_rename(cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_TEAROFF_PROBE=1 directly drives a simulated tear-off (after 2s, mechanical verification of new-window creation).
                        if std::env::var("MYCODER_TEAROFF_PROBE").is_ok_and(|value| value == "1") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_tear_off(window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_ACTIVITY_PROBE=1 seeds states on threads (after 2s, render verification of status display, #).
                        if std::env::var("MYCODER_ACTIVITY_PROBE").is_ok_and(|value| value == "1") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, _window, cx| {
                                        workspace.debug_set_activities(cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_QUESTION_PROBE=<ms> opens Fleet after <ms> and delivers a question to a thread
                        // (O12: captures whether awaiting a question shows as needs-attention, toast, and status bar).
                        if let Some(delay_ms) = std::env::var("MYCODER_QUESTION_PROBE")
                            .ok()
                            .and_then(|value| value.parse::<u64>().ok())
                        {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(delay_ms))
                                        .await;
                                    if let Err(error) =
                                        handle.update(cx, |workspace, window, cx| {
                                            workspace.debug_question_probe(window, cx);
                                        })
                                    {
                                        eprintln!("question probe: {error:#}");
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_QUIT_PROBE=<ms> hits the same entry point as ⌘Q after <ms> (captures the O4 confirmation).
                        // If nothing is running it really quits, so combine with MYCODER_ACTIVITY_PROBE=1.
                        if let Some(delay_ms) = std::env::var("MYCODER_QUIT_PROBE")
                            .ok()
                            .and_then(|value| value.parse::<u64>().ok())
                        {
                            cx.spawn(async move |_workspace, cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(delay_ms))
                                    .await;
                                cx.update(workspace::request_quit);
                            })
                            .detach();
                        }
                        // Development: MYCODER_CONTROL_PROBE=1 synthesizes the Control tab acceptance scenario (5 simulated TaskSpaces, P3).
                        if std::env::var("MYCODER_CONTROL_PROBE").is_ok_and(|value| value == "1") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, _window, cx| {
                                        workspace.debug_seed_control(cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_FLEET_PROBE=<menu|menu-armed|terminal|tall|close-all> drives Fleet's
                        // cleanup UI / bottom dock (acceptance verification of 2026-07-27). Run after CONTROL_PROBE.
                        if let Ok(probe) = std::env::var("MYCODER_FLEET_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2600))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_fleet_probe(&probe, window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_WORKTREE_DELETE_PROBE=worktree|branch opens the deletion confirmation dialog.
                        if let Ok(mode) = std::env::var("MYCODER_WORKTREE_DELETE_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2600))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_worktree_delete(&mode, window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_REVIEW_PROBE="open;wait:1500;expand" drives the change review
                        // (commands separated by `;` run in order; `wait:<ms>` waits in place). Run after FLEET_PROBE.
                        #[cfg(debug_assertions)]
                        if let Ok(script) = std::env::var("MYCODER_REVIEW_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(3200))
                                        .await;
                                    for command in script.split(';').map(str::trim) {
                                        if let Some(milliseconds) = command.strip_prefix("wait:") {
                                            let milliseconds =
                                                milliseconds.parse::<u64>().unwrap_or(500);
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(
                                                    milliseconds,
                                                ))
                                                .await;
                                            continue;
                                        }
                                        let command = command.to_string();
                                        if let Err(error) =
                                            handle.update(cx, |workspace, window, cx| {
                                                workspace.debug_review_probe(&command, window, cx);
                                            })
                                        {
                                            eprintln!("review probe: {error:#}");
                                        }
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(250))
                                            .await;
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_CHAT_PROBE="open;seed;wait:800;state" drives Chat mode
                        // (commands separated by `;` run in order; `wait:<ms>` waits in place).
                        #[cfg(debug_assertions)]
                        if let Ok(script) = std::env::var("MYCODER_CHAT_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(1800))
                                        .await;
                                    for command in script.split(';').map(str::trim) {
                                        if let Some(milliseconds) = command.strip_prefix("wait:") {
                                            let milliseconds =
                                                milliseconds.parse::<u64>().unwrap_or(500);
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(
                                                    milliseconds,
                                                ))
                                                .await;
                                            continue;
                                        }
                                        let command = command.to_string();
                                        let _ = handle.update(cx, |workspace, window, cx| {
                                            workspace.debug_chat_probe(&command, window, cx);
                                        });
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(250))
                                            .await;
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_GIT_PROBE="open;row:0;type:fix;commit;wait:800;details" drives the Source Control
                        // panel (commands separated by `;` run in order; `wait:<ms>` waits in place).
                        #[cfg(debug_assertions)]
                        if let Ok(script) = std::env::var("MYCODER_GIT_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(1800))
                                        .await;
                                    for command in script.split(';').map(str::trim) {
                                        if let Some(milliseconds) = command.strip_prefix("wait:") {
                                            let milliseconds =
                                                milliseconds.parse::<u64>().unwrap_or(500);
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(
                                                    milliseconds,
                                                ))
                                                .await;
                                            continue;
                                        }
                                        let command = command.to_string();
                                        let _ = handle.update(cx, |workspace, window, cx| {
                                            workspace.debug_git_probe(&command, window, cx);
                                        });
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(250))
                                            .await;
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_TERMINAL_PROBE="open;wait:1500;select:1,0-1,30;find:hit" drives the terminal in the bottom
                        // dock (commands separated by `;` run in order; `wait:<ms>` waits in place). To send text to the terminal,
                        // combine it with MYCODER_TERM_SCRIPT (statements run by sh at startup).
                        #[cfg(debug_assertions)]
                        if let Ok(script) = std::env::var("MYCODER_TERMINAL_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(600))
                                        .await;
                                    for command in script.split(';').map(str::trim) {
                                        if let Some(milliseconds) = command.strip_prefix("wait:") {
                                            let milliseconds =
                                                milliseconds.parse::<u64>().unwrap_or(500);
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(
                                                    milliseconds,
                                                ))
                                                .await;
                                            continue;
                                        }
                                        let command = command.to_string();
                                        if let Err(error) =
                                            handle.update(cx, |workspace, window, cx| {
                                                workspace
                                                    .debug_terminal_probe(&command, window, cx);
                                            })
                                        {
                                            eprintln!("TERMINAL_PROBE: no window: {error:#}");
                                        }
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(250))
                                            .await;
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_WEB_PREVIEW_PROBE="open:http://127.0.0.1:8000/;wait:1500;state" drives
                        // a Web tab (commands separated by `;`; when a command contains newlines, use newline separation, so `eval:` can contain `;`.
                        // `wait:<ms>` waits in place). WKWebView content does not appear in offscreen images, so verify it from
                        // the page side via the result of `eval:` (stderr).
                        #[cfg(debug_assertions)]
                        if let Ok(script) = std::env::var("MYCODER_WEB_PREVIEW_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(1800))
                                        .await;
                                    let separator = if script.contains('\n') { '\n' } else { ';' };
                                    for command in script.split(separator).map(str::trim) {
                                        if command.is_empty() {
                                            continue;
                                        }
                                        if let Some(milliseconds) = command.strip_prefix("wait:") {
                                            let milliseconds =
                                                milliseconds.parse::<u64>().unwrap_or(500);
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(
                                                    milliseconds,
                                                ))
                                                .await;
                                            continue;
                                        }
                                        // `click:<x>,<y>` = send a click at window coordinates (logical px) (when you want to exercise real hit
                                        // testing, e.g. a Markdown preview link). Sending while borrowing Workspace would make the listener
                                        // borrow it again, causing a double borrow, so borrow only the window.
                                        if let Some(coordinates) = command.strip_prefix("click:") {
                                            let values: Vec<f32> = coordinates
                                                .split(',')
                                                .filter_map(|value| value.trim().parse().ok())
                                                .collect();
                                            if let [x, y] = values[..] {
                                                let position = point(px(x), px(y));
                                                let pressed = cx.update_window(
                                                    handle.into(),
                                                    |_, window, cx| {
                                                        window.dispatch_event(
                                                            gpui::PlatformInput::MouseDown(
                                                                gpui::MouseDownEvent {
                                                                    button: gpui::MouseButton::Left,
                                                                    position,
                                                                    modifiers:
                                                                        gpui::Modifiers::none(),
                                                                    click_count: 1,
                                                                    first_mouse: false,
                                                                },
                                                            ),
                                                            cx,
                                                        );
                                                    },
                                                );
                                                // Insert one frame between press and release (the element that remembered the press position
                                                // installs the release handler in the next render, the same order as a real user action).
                                                cx.background_executor()
                                                    .timer(std::time::Duration::from_millis(150))
                                                    .await;
                                                let released = cx.update_window(
                                                    handle.into(),
                                                    |_, window, cx| {
                                                        window.dispatch_event(
                                                            gpui::PlatformInput::MouseUp(
                                                                gpui::MouseUpEvent {
                                                                    button: gpui::MouseButton::Left,
                                                                    position,
                                                                    modifiers:
                                                                        gpui::Modifiers::none(),
                                                                    click_count: 1,
                                                                },
                                                            ),
                                                            cx,
                                                        );
                                                    },
                                                );
                                                if pressed.is_err() || released.is_err() {
                                                    break; // the window closed
                                                }
                                            }
                                            continue;
                                        }
                                        let command = command.to_string();
                                        let delivered =
                                            handle.update(cx, |workspace, window, cx| {
                                                workspace
                                                    .debug_web_preview_probe(&command, window, cx);
                                            });
                                        if delivered.is_err() {
                                            break; // the window closed
                                        }
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(250))
                                            .await;
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_EXPLORER_PROBE="expand:src;menu:src/a.rs" drives the Explorer and the search palette
                        // (commands separated by `;` run in order; `wait:<ms>` waits in place).
                        #[cfg(debug_assertions)]
                        if let Ok(script) = std::env::var("MYCODER_EXPLORER_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(1800))
                                        .await;
                                    for command in script.split(';').map(str::trim) {
                                        if let Some(milliseconds) = command.strip_prefix("wait:") {
                                            let milliseconds =
                                                milliseconds.parse::<u64>().unwrap_or(500);
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(
                                                    milliseconds,
                                                ))
                                                .await;
                                            continue;
                                        }
                                        let command = command.to_string();
                                        if let Err(error) =
                                            handle.update(cx, |workspace, window, cx| {
                                                workspace
                                                    .debug_explorer_probe(&command, window, cx);
                                            })
                                        {
                                            eprintln!("EXPLORER_PROBE: no window: {error:#}");
                                            return;
                                        }
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(250))
                                            .await;
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_AGENT_FULLSCREEN_PROBE=1 drives the AI full-screen mode (⌘⇧⏎).
                        if std::env::var("MYCODER_AGENT_FULLSCREEN_PROBE")
                            .is_ok_and(|value| value == "1")
                        {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2600))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_agent_full_screen(window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_HISTORY_PROBE="seed;open;query:rope" drives thread history (⌘⇧H, O15)
                        // (after 2s; commands separated by `;` run in order; `wait:<ms>` waits in place). `1` = just open.
                        #[cfg(debug_assertions)]
                        if let Ok(script) = std::env::var("MYCODER_HISTORY_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    for command in script.split(';').map(str::trim) {
                                        if command.is_empty() {
                                            continue;
                                        }
                                        if let Some(milliseconds) = command.strip_prefix("wait:") {
                                            let milliseconds =
                                                milliseconds.parse::<u64>().unwrap_or(500);
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(
                                                    milliseconds,
                                                ))
                                                .await;
                                            continue;
                                        }
                                        let command = command.to_string();
                                        if let Err(error) =
                                            handle.update(cx, |workspace, window, cx| {
                                                workspace.debug_history_probe(&command, window, cx);
                                            })
                                        {
                                            eprintln!(
                                                "MYCODER_HISTORY_PROBE: no window: {error:#}"
                                            );
                                        }
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(250))
                                            .await;
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_TERM_LINK_PROBE="path:line" opens the terminal and fires a link-click-equivalent
                        // event directly (verifies the emit → jump wiring, M13; coordinate-to-link hit testing is manual).
                        if let Ok(probe) = std::env::var("MYCODER_TERM_LINK_PROBE") {
                            if let Some((path, line)) = probe.rsplit_once(':') {
                                if let (path, Ok(line)) = (path.to_string(), line.parse::<u32>()) {
                                    if let Some(handle) =
                                        window.window_handle().downcast::<Workspace>()
                                    {
                                        cx.spawn(async move |_workspace, cx| {
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(2500))
                                                .await;
                                            let _ = handle.update(cx, |workspace, window, cx| {
                                                workspace
                                                    .debug_terminal_link(path, line, window, cx);
                                            });
                                        })
                                        .detach();
                                    }
                                }
                            }
                        }
                        // Development: MYCODER_PALETTE_PROBE="<query>" opens ⌘⇧P (after 2s, M13 render verification).
                        // With MYCODER_PALETTE_CONFIRM=1, confirm the first candidate (all the way through dispatch).
                        if let Ok(query) = std::env::var("MYCODER_PALETTE_PROBE") {
                            let confirm =
                                std::env::var("MYCODER_PALETTE_CONFIRM").is_ok_and(|v| v == "1");
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_palette_probe(query, confirm, window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_CONTEXT_PICKER=1 opens the Agents + context picker (render verification).
                        #[cfg(debug_assertions)]
                        if std::env::var("MYCODER_CONTEXT_PICKER").is_ok_and(|v| v == "1") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_open_context_picker(window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_SLASH_PROBE="/co" types into the Agent panel's composer to open `/` completion
                        // (after 2s, O2 render verification). MYCODER_SLASH_PROBE_FAKE=1 uses a fake command list
                        // (otherwise the real list comes from a pre-attached session; nothing is sent).
                        #[cfg(debug_assertions)]
                        if let Ok(text) = std::env::var("MYCODER_SLASH_PROBE") {
                            let fake =
                                std::env::var("MYCODER_SLASH_PROBE_FAKE").is_ok_and(|v| v == "1");
                            let delay_ms = std::env::var("MYCODER_SLASH_PROBE_DELAY_MS")
                                .ok()
                                .and_then(|value| value.parse::<u64>().ok())
                                .unwrap_or(2000);
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(delay_ms))
                                        .await;
                                    if let Err(error) =
                                        handle.update(cx, |workspace, window, cx| {
                                            workspace.debug_slash_probe(&text, fake, window, cx);
                                        })
                                    {
                                        eprintln!("MYCODER_SLASH_PROBE: no window: {error:#}");
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_SHELL_PROBE=1|expanded runs the composer's `!` (shell mode, #37)
                        // through the real path and captures the `!` line, hints, and intended chip (after 2s).
                        #[cfg(debug_assertions)]
                        if let Ok(mode) = std::env::var("MYCODER_SHELL_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    if let Err(error) =
                                        handle.update(cx, |workspace, window, cx| {
                                            workspace.debug_shell_probe(&mode, window, cx);
                                        })
                                    {
                                        eprintln!("MYCODER_SHELL_PROBE: no window: {error:#}");
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_USAGE_PROBE="limits;codex;seed;popover" assembles the usage display (O11)
                        // (after 2s). Rate limits go through the thread's on_event; Codex values are set without starting app-server.
                        // `seed` writes to the DB only when isolated via MYCODER_HOME.
                        #[cfg(debug_assertions)]
                        if let Ok(commands) = std::env::var("MYCODER_USAGE_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    if let Err(error) =
                                        handle.update(cx, |workspace, window, cx| {
                                            workspace.debug_usage_probe(&commands, window, cx);
                                        })
                                    {
                                        eprintln!("MYCODER_USAGE_PROBE: no window: {error:#}");
                                    }
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_FINDER_PROBE=1 opens the ⌘P file finder (after 2s;
                        // verifies the create action in an empty project). MYCODER_FINDER_CONFIRM=1 confirms the first candidate.
                        if std::env::var("MYCODER_FINDER_PROBE").is_ok_and(|v| v == "1") {
                            let confirm =
                                std::env::var("MYCODER_FINDER_CONFIRM").is_ok_and(|v| v == "1");
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_file_finder_probe(confirm, window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_DROP_PROBE="move:<src>:<dir>"|"copy:<abs-src>:<dir>" directly exercises
                        // the Explorer's drag-and-drop handling (after 2s, wiring verification).
                        if let Ok(spec) = std::env::var("MYCODER_DROP_PROBE") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_drop_probe(&spec, window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_TODOS_PROBE=1 opens the Todo board (after 2s, M12-10 render verification).
                        if std::env::var_os("MYCODER_TODOS_PROBE").is_some() {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_open_todo_board(window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_DIFF_PROBE=1 opens a diff tab for the active file (after 2s).
                        if std::env::var_os("MYCODER_DIFF_PROBE").is_some() {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_open_diff(window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_OUTLINE_PROBE=1 opens the ⌘⇧O outline (after 2s, no LSP needed).
                        if std::env::var_os("MYCODER_OUTLINE_PROBE").is_some() {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(2000))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_outline_probe(window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_REFERENCES_PROBE="row:col" runs a ⇧F12 find-references (after 8s by default).
                        if let Ok(probe) = std::env::var("MYCODER_REFERENCES_PROBE") {
                            if let Some((row, column)) = probe.split_once(':').and_then(|(r, c)| {
                                Some((r.parse::<usize>().ok()?, c.parse::<usize>().ok()?))
                            }) {
                                if let Some(handle) = window.window_handle().downcast::<Workspace>()
                                {
                                    let delay_ms = std::env::var("MYCODER_TYPE_PROBE_DELAY_MS")
                                        .ok()
                                        .and_then(|value| value.parse::<u64>().ok())
                                        .unwrap_or(8000);
                                    cx.spawn(async move |_workspace, cx| {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(delay_ms))
                                            .await;
                                        let _ = handle.update(cx, |workspace, window, cx| {
                                            workspace
                                                .debug_references_probe(row, column, window, cx);
                                        });
                                    })
                                    .detach();
                                }
                            }
                        }
                        // Development: MYCODER_CODEACTION_PROBE="row:col" opens ⌘. (after 8s by default).
                        if let Ok(probe) = std::env::var("MYCODER_CODEACTION_PROBE") {
                            if let Some((row, column)) = probe.split_once(':').and_then(|(r, c)| {
                                Some((r.parse::<usize>().ok()?, c.parse::<usize>().ok()?))
                            }) {
                                if let Some(handle) = window.window_handle().downcast::<Workspace>()
                                {
                                    let delay_ms = std::env::var("MYCODER_TYPE_PROBE_DELAY_MS")
                                        .ok()
                                        .and_then(|value| value.parse::<u64>().ok())
                                        .unwrap_or(8000);
                                    let confirm =
                                        std::env::var_os("MYCODER_CODEACTION_CONFIRM").is_some();
                                    cx.spawn(async move |_workspace, cx| {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(delay_ms))
                                            .await;
                                        let _ = handle.update(cx, |workspace, window, cx| {
                                            workspace
                                                .debug_code_actions_probe(row, column, window, cx);
                                        });
                                        if confirm {
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(2500))
                                                .await;
                                            let _ = handle.update(cx, |workspace, window, cx| {
                                                workspace.debug_confirm_code_action(window, cx);
                                            });
                                            // the tail of resolve → apply → save.
                                            cx.background_executor()
                                                .timer(std::time::Duration::from_millis(1500))
                                                .await;
                                            let _ = handle.update(cx, |workspace, window, cx| {
                                                workspace.debug_confirm_code_action(window, cx);
                                            });
                                        }
                                    })
                                    .detach();
                                }
                            }
                        }
                        // Development: MYCODER_MD_PREVIEW_PROBE=1 turns the active .md into a rendered preview.
                        if std::env::var("MYCODER_MD_PREVIEW_PROBE").is_ok_and(|value| value == "1")
                        {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(500))
                                        .await;
                                    let _ = handle.update(cx, |workspace, _window, cx| {
                                        workspace.debug_markdown_preview(cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_HTML_PREVIEW_PROBE=1 shows the active .html in the OS's default WebView.
                        if std::env::var("MYCODER_HTML_PREVIEW_PROBE")
                            .is_ok_and(|value| value == "1")
                        {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(500))
                                        .await;
                                    let _ = handle.update(cx, |workspace, _window, cx| {
                                        workspace.debug_html_preview(cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_HTML_PREVIEW_TOGGLE_MS=3000,9000 toggles source ⇄ preview at the given times (ms)
                        // (offscreen verification of WebView auto-eviction → lazy recreation).
                        if let Ok(schedule) = std::env::var("MYCODER_HTML_PREVIEW_TOGGLE_MS") {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                for delay_ms in schedule
                                    .split(',')
                                    .filter_map(|value| value.trim().parse::<u64>().ok())
                                {
                                    cx.spawn(async move |_workspace, cx| {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(delay_ms))
                                            .await;
                                        let _ = handle.update(cx, |workspace, _window, cx| {
                                            workspace.debug_html_preview_toggle(cx);
                                        });
                                    })
                                    .detach();
                                }
                            }
                        }
                        // Development: MYCODER_FORMAT_PROBE=1 runs format → save after LSP initialization (after 8s by default).
                        if std::env::var_os("MYCODER_FORMAT_PROBE").is_some() {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                let delay_ms = std::env::var("MYCODER_TYPE_PROBE_DELAY_MS")
                                    .ok()
                                    .and_then(|value| value.parse::<u64>().ok())
                                    .unwrap_or(8000);
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(delay_ms))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_format_probe(window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        // Development: MYCODER_HOTEXIT_AUTORESTORE=1 auto-clicks "Restore" on the restore bar (after 1.5s).
                        if std::env::var_os("MYCODER_HOTEXIT_AUTORESTORE").is_some() {
                            if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                                cx.spawn(async move |_workspace, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(1500))
                                        .await;
                                    let _ = handle.update(cx, |workspace, window, cx| {
                                        workspace.debug_restore_hot_exit(window, cx);
                                    });
                                })
                                .detach();
                            }
                        }
                        if let Some(paths) = extra_tabs {
                            workspace.open_paths(paths, window, cx);
                        }
                        // Development: MYCODER_BUFFER_SEARCH=<query> captures with the ⌘F bar open
                        // (with MYCODER_BUFFER_REPLACE=<text>, also opens the replace row).
                        if let Ok(query) = std::env::var("MYCODER_BUFFER_SEARCH") {
                            let replace = std::env::var("MYCODER_BUFFER_REPLACE").ok();
                            workspace.debug_open_buffer_search(query, replace, window, cx);
                        } else {
                            let handle = workspace.focus_handle(cx);
                            window.focus(&handle, cx);
                        }
                    }) {
                        eprintln!("initialization failed: {error}");
                    }
                    // Development: MYCODER_TYPE_PROBE="row:col:text" (0-based) injects typing after startup
                    // (verifies completion auto-trigger; waits for LSP init via MYCODER_TYPE_PROBE_DELAY_MS, default 5000).
                    if let Ok(probe) = std::env::var("MYCODER_TYPE_PROBE") {
                        let parts: Vec<&str> = probe.splitn(3, ':').collect();
                        if let [row, column, text] = parts[..] {
                            if let (Ok(row), Ok(column)) =
                                (row.parse::<usize>(), column.parse::<usize>())
                            {
                                let text = text.to_string();
                                let delay_ms = std::env::var("MYCODER_TYPE_PROBE_DELAY_MS")
                                    .ok()
                                    .and_then(|value| value.parse::<u64>().ok())
                                    .unwrap_or(5000);
                                let probe_window = window;
                                cx.spawn(async move |cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(delay_ms))
                                        .await;
                                    let result =
                                        probe_window.update(cx, |workspace, window, cx| {
                                            workspace
                                                .debug_type_probe(row, column, text, window, cx);
                                        });
                                    if let Err(error) = result {
                                        eprintln!("type probe failed: {error:?}");
                                    }
                                })
                                .detach();
                            }
                        }
                    }
                    // Development: MYCODER_HOVER_PROBE="row:col" (0-based) places the caret and shows a ⌘K ⌘I-equivalent hover.
                    if let Ok(probe) = std::env::var("MYCODER_HOVER_PROBE") {
                        if let Some((row, column)) =
                            probe.split_once(':').and_then(|(row, column)| {
                                Some((row.parse::<usize>().ok()?, column.parse::<usize>().ok()?))
                            })
                        {
                            let delay_ms = std::env::var("MYCODER_TYPE_PROBE_DELAY_MS")
                                .ok()
                                .and_then(|value| value.parse::<u64>().ok())
                                .unwrap_or(5000);
                            let probe_window = window;
                            cx.spawn(async move |cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(delay_ms))
                                    .await;
                                let result = probe_window.update(cx, |workspace, window, cx| {
                                    workspace.debug_hover_probe(row, column, window, cx);
                                });
                                if let Err(error) = result {
                                    eprintln!("hover probe failed: {error:?}");
                                }
                            })
                            .detach();
                        }
                    }
                    // Development: MYCODER_RAIL_PROBE=open-branch:<name>|remove-active drives rail flows for real (M10-2 verification).
                    if let Ok(probe) = std::env::var("MYCODER_RAIL_PROBE") {
                        let delay_ms = std::env::var("MYCODER_RAIL_PROBE_DELAY_MS")
                            .ok()
                            .and_then(|value| value.parse::<u64>().ok())
                            .unwrap_or(400);
                        let probe_window = window;
                        cx.spawn(async move |cx| {
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(delay_ms))
                                .await;
                            let result = probe_window.update(cx, |workspace, window, cx| {
                                workspace.debug_rail_probe(&probe, window, cx);
                            });
                            if let Err(error) = result {
                                eprintln!("rail probe failed: {error:?}");
                            }
                        })
                        .detach();
                    }
                    maybe_capture_screenshot(window, cx);
                },
            ))
        };
        #[cfg(not(debug_assertions))]
        let on_primary: Option<Box<dyn FnOnce(gpui::WindowHandle<Workspace>, &mut App)>> =
            Some(Box::new(maybe_capture_screenshot));
        open_planned_windows(plans, storage.clone(), theme, on_primary, cx);
        // ⌘Q / the menu's "Quit". Confirm if agents or terminals are running; otherwise quit immediately
        // (`workspace::request_quit`). Cleanup on exit (discarding hot exit, tidying window sessions) is handled by
        // `workspace::quit_now`.
        // Quit arrives during action dispatch (while updating the frontmost window), so step out once before deciding,
        // to make that window readable again (counting without stepping out cannot see the frontmost window).
        cx.on_action(|_: &Quit, cx: &mut App| cx.defer(workspace::request_quit));
        // Document open is a different event from Dock reopen. Even after closing the last window, restore a window and
        // deliver to the currently frontmost Workspace, not the one captured at startup.
        let mut open_urls_rx = open_urls_rx;
        cx.spawn(async move |cx| {
            use futures::StreamExt as _;
            while let Some(urls) = open_urls_rx.next().await {
                let paths = external_url_paths(&urls);
                if paths.is_empty() {
                    continue;
                }
                cx.update(|cx| {
                    reopen_windows(cx);
                    let target = cx
                        .window_stack()
                        .unwrap_or_else(|| cx.windows())
                        .into_iter()
                        .find_map(|window| window.downcast::<Workspace>());
                    if let Some(target) = target {
                        if let Err(error) = target.update(cx, |workspace, window, cx| {
                            workspace.open_external_paths(paths, window, cx);
                            window.activate_window();
                        }) {
                            eprintln!("cannot open a folder from outside: {error:#}");
                        }
                    }
                });
            }
        })
        .detach();
        if std::env::var_os("MYCODER_STARTUP_LOG").is_some() {
            println!("startup_ms={:.1}", startup.elapsed().as_secs_f64() * 1000.0);
        }
        cx.activate(true);
    });
}

/// Development headless screenshot: with `MYCODER_SCREENSHOT=<path>`, after a few frames, render_to_image →
/// save PNG → exit. Only with `--features screenshot` (render_to_image requires test-support).
/// This offscreen path also captures glyphs (text) via font-kit.
/// Burst mode: with `MYCODER_SCREENSHOT_FRAMES=<n>` + `MYCODER_SCREENSHOT_INTERVAL_MS=<ms>` (default 500),
/// save n frames at even intervals from one launch (`shot.png` → `shot-000.png`, `shot-001.png`, …).
/// Used to capture material for GIFs of ACP streaming or mascot animation.
#[cfg(feature = "screenshot")]
fn maybe_capture_screenshot(window: gpui::WindowHandle<Workspace>, cx: &mut App) {
    use std::time::Duration;
    let Ok(screenshot_path) = std::env::var("MYCODER_SCREENSHOT") else {
        return;
    };
    cx.spawn(async move |cx| {
        // Default 600ms. For ACP probe verification, extend it with MYCODER_SCREENSHOT_DELAY_MS until responses arrive.
        let delay_ms = std::env::var("MYCODER_SCREENSHOT_DELAY_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(600);
        let frames = std::env::var("MYCODER_SCREENSHOT_FRAMES")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|count| *count >= 1)
            .unwrap_or(1);
        let interval_ms = std::env::var("MYCODER_SCREENSHOT_INTERVAL_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(500);
        cx.background_executor()
            .timer(Duration::from_millis(delay_ms))
            .await;
        let capture_started = std::time::Instant::now();
        for frame in 0..frames {
            if frame > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(interval_ms))
                    .await;
            }
            // In burst mode, insert a number as in `shot.png` → `shot-007.png`.
            let frame_path = if frames == 1 {
                screenshot_path.clone()
            } else {
                let path = std::path::Path::new(&screenshot_path);
                let stem = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("shot");
                let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
                parent
                    .join(format!("{stem}-{frame:03}.png"))
                    .to_string_lossy()
                    .into_owned()
            };
            let captured =
                cx.update(|cx| window.update(cx, |_root, window, _cx| window.render_to_image()));
            match captured {
                Ok(Ok(image)) => match image.save(&frame_path) {
                    // Elapsed ms is used when reassembling a burst into a video (real-time timestamps).
                    Ok(()) => eprintln!(
                        "screenshot saved: {frame_path} @{}ms",
                        capture_started.elapsed().as_millis()
                    ),
                    Err(error) => eprintln!("failed to save PNG: {error}"),
                },
                Ok(Err(error)) => eprintln!("render_to_image failed: {error:?}"),
                Err(error) => eprintln!("window update failed: {error:?}"),
            }
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

#[cfg(not(feature = "screenshot"))]
fn maybe_capture_screenshot(_window: gpui::WindowHandle<Workspace>, _cx: &mut App) {}

#[cfg(test)]
mod tests {
    use super::Assets;
    use gpui::AssetSource;

    /// Argument-free launch: Finder (`/`), the home directory, and the executable's location are not opened as projects.
    #[test]
    fn launch_folders_that_are_not_projects_are_skipped() {
        let root = std::env::temp_dir().join(format!("mycoder-launch-{}", std::process::id()));
        let home = root.join("home");
        let install = root.join("install");
        let project = home.join("project");
        std::fs::create_dir_all(&project).expect("can create");
        std::fs::create_dir_all(&install).expect("can create");
        let top = std::path::Path::new(std::path::MAIN_SEPARATOR_STR);
        assert!(!super::opens_as_project(top, Some(&home), Some(&install)));
        assert!(!super::opens_as_project(&home, Some(&home), Some(&install)));
        assert!(!super::opens_as_project(
            &install,
            Some(&home),
            Some(&install)
        ));
        assert!(super::opens_as_project(
            &project,
            Some(&home),
            Some(&install)
        ));
        assert!(super::opens_as_project(&project, None, None));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn external_file_urls_preserve_folder_names() {
        let folder = std::env::temp_dir().join("folder with spaces \u{65e5}\u{672c}\u{8a9e} #1");
        let urls = vec![
            url::Url::from_directory_path(&folder)
                .expect("absolute path")
                .into(),
            "https://example.com/ignored".into(),
            "invalid url".into(),
        ];
        assert_eq!(super::external_url_paths(&urls), vec![folder]);
    }

    /// Every SVG placed in `assets/icons/` must be registered in `Assets`' embedded table.
    /// A missing registration makes `svg().path(...)` silently draw nothing (the 2026-09-03 missing diagnostic icon), so fail here.
    #[test]
    fn every_icon_file_is_registered() {
        let icons_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        let mut unregistered = Vec::new();
        for entry in std::fs::read_dir(&icons_dir).expect("can read assets/icons") {
            let entry = entry.expect("can read a directory entry");
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if !file_name.ends_with(".svg") {
                continue;
            }
            let asset_path = format!("icons/{file_name}");
            match Assets.load(&asset_path) {
                Ok(Some(bytes)) if !bytes.is_empty() => {}
                _ => unregistered.push(asset_path),
            }
        }
        assert!(
            unregistered.is_empty(),
            "icons not registered in main.rs' Assets table: {unregistered:?}"
        );
    }
}
