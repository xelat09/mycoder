//! The GUI startup sequence: environment bootstrap, CLI dispatch, window planning and the GPUI
//! application callback. `main` only orchestrates the phases.

use gpui::App;
use std::path::{Path, PathBuf};
use std::time::Instant;
use workspace::{ProjectSource, Workspace};

use crate::{cli, fleet, mcp, menus, skills, terminal, Quit};
use windows::external_url_paths;

mod capture;
#[cfg(debug_assertions)]
mod probes;
#[cfg(debug_assertions)]
mod probes_more;
pub(crate) mod windows;

pub(crate) use windows::reopen_windows;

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
    match keymap_core::load_bindings(&keymap_core::default_keymap_json(), cx) {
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

/// Resolve a theme name (built-in → user theme in the settings folder's themes/ → dark).
/// Development: override settings with MYCODER_THEME=<name> (for capture checks, non-destructive).
fn resolve_theme(cx: &App) -> theme_core::Theme {
    let themes_dir = settings::user_themes_dir(cx);
    let theme_name = std::env::var("MYCODER_THEME").unwrap_or_else(|_| settings::get(cx).theme);
    // Color overrides (theme_overrides) are applied by Workspace (it also holds the pre-override theme).
    theme_core::resolve(&theme_name, themes_dir.as_deref())
}

pub(crate) fn bootstrap_env() {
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
}

/// Dispatch the CLI subcommands; true when one ran (the GUI must not open).
pub(crate) fn run_cli_commands() -> bool {
    // Handle CLI subcommands before opening the GUI (`mycoder config …` / `mycoder mcp …`).
    if run_config_cli() {
        return true;
    }
    if fleet::run_cli() {
        return true;
    }
    if skills::run_cli() {
        return true;
    }
    if terminal::run_cli() {
        return true;
    }
    // open via the `mycodercli` shim, and installing / removing the shim (cli.rs).
    if cli::run() {
        return true;
    }
    // MCP server (the interface agents use to work with projects). It takes over stdio, so no GUI is opened.
    if mcp::run() {
        return true;
    }
    // Single-instance breakwater: if a live GUI exists, pass argv over IPC and exit immediately (so the Dock gets no
    // extra icon, and as insurance against the database's exclusive lock). This folds the remaining duplicate-launch paths, such as direct
    // `open -n` and the old `mycodercli` shim (dev builds excluded, see cli.rs).
    if cli::forward_launch_to_running_gui() {
        return true;
    }
    false
}

/// Startup breakdown (`MYCODER_STARTUP_LOG=1`). A single `startup_ms` number does not show
/// **which stage is slow**, so cumulative elapsed time per stage is recorded.
fn stage(startup: &Instant, name: &str) {
    if std::env::var_os("MYCODER_STARTUP_LOG").is_some() {
        println!(
            "startup_stage {name}={:.1}",
            startup.elapsed().as_secs_f64() * 1000.0
        );
    }
}

/// Decide which windows to open at startup (and drop persistence for offscreen capture).
fn plan_windows(
    storage: Option<&storage::Storage>,
    screenshot_mode: bool,
) -> Vec<windows::WindowPlan> {
    let mut plans = windows::resolve_windows(storage);
    if screenshot_mode {
        for plan in &mut plans {
            plan.window_id = None;
        }
    }
    plans
}

/// What `main` resolves before GPUI starts: the shared DB, the windows to open, and whether this
/// is an offscreen capture.
pub(crate) struct PreparedStartup {
    pub(crate) storage: Option<storage::Storage>,
    pub(crate) plans: Vec<windows::WindowPlan>,
    pub(crate) screenshot_mode: bool,
    /// `project_colors` rows, read once here so window construction never blocks on the DB.
    pub(crate) project_colors: Option<std::collections::HashMap<(String, String), u32>>,
}

/// Open the local DB and plan the startup windows. Blocking storage work belongs here, before
/// [`run_gpui`] registers the UI thread: the storage API waits on its worker thread and must never
/// run on the UI thread (`crates/storage/src/worker.rs`).
pub(crate) fn prepare(startup: &Instant) -> PreparedStartup {
    // Offscreen QA does not touch the user's normal session: it neither reads nor writes window sessions.
    let screenshot_mode =
        cfg!(feature = "screenshot") && std::env::var_os("MYCODER_SCREENSHOT").is_some();
    // The local DB (window sessions, hot exit, threads). One DB shared by all windows.
    // Capture does not open the DB itself, so it does not compete with the dogfood app for the database's process-exclusive lock.
    // However, capture isolated by `MYCODER_HOME` sees a different DB, so it may open it (allowing offscreen verification of
    // persistence features such as Chat listing and resume).
    let storage = if screenshot_mode && std::env::var_os("MYCODER_HOME").is_none() {
        None
    } else {
        workspace::open_default_storage()
    };
    stage(startup, "storage_opened");
    let plans = plan_windows(storage.as_ref(), screenshot_mode);
    stage(startup, "projects_resolved");
    // One bulk read, before the UI thread exists: project colors are needed while the first
    // window is constructed, and writing them back there would block the UI thread.
    let project_colors = storage.as_ref().and_then(|storage| {
        storage
            .load_project_colors()
            .map(|rows| {
                rows.into_iter()
                    .map(|(scope, path, color)| ((scope, path), color))
                    .collect()
            })
            .map_err(|error| eprintln!("could not read project colors: {error:#}"))
            .ok()
    });
    PreparedStartup {
        storage,
        plans,
        screenshot_mode,
        project_colors,
    }
}

/// Put settings (default → user → project) into the reactive global and start file watching.
fn install_settings(cx: &mut App, sources: &[ProjectSource], screenshot_mode: bool) {
    // Put settings (default → user → project) into a **reactive global** and start file watching.
    // From then on, UI toggles, CLI, MCP, and hand edits all update this one store and propagate live.
    // The main window is the **last** plan entry; its project settings are the startup layer.
    // (Rail switches move the project layer via `settings::set_project_dir`.)
    let local_settings_root = sources.last().map(|source| source.root().to_path_buf());
    settings::init(settings_core::user_settings_path(), local_settings_root, cx);
    // Agent readiness is only a light PATH/auth-file check inside `init`. Re-probe once in the
    // background so an auth file written after launch (or a CLI that becomes available) is
    // picked up without visiting the Settings screen first (else e.g. OpenCode stays "signed
    // out" for the whole run and no new panel can start a session). Offscreen captures must not
    // launch agent processes, so skip them.
    if !screenshot_mode {
        settings::refresh_agent_availability(cx);
    }
}

/// App identity and the services that hang off it (notifications, terminal/font settings).
fn install_app_services(cx: &mut App) {
    // Identity for OS notifications (O12). Windows notifications need an AppUserModelID (mac uses the bundle ID,
    // so no action there; Linux uses only the display name). Match the CFBundleIdentifier in bundle-mac.sh.
    cx.set_app_identity("dev.mycoder.editor", "mycoder");
    // Where a clicked notification goes (O12).
    workspace::install_agent_notifications(cx);
    // Terminal font size, font, scrollback, cursor, and shell (O25, settings `terminal_*`).
    workspace::install_terminal_settings(cx);
    // UI and code typefaces (O27, settings `ui_font_family` / `code_font_family`).
    workspace::install_font_settings(cx);
}

/// The native menu bar + Dock menu (after keymaps, so key labels resolve from the keymap snapshot).
fn install_menus(cx: &mut App) {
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
}

/// The task that runs once the primary (= last) window has actually opened.
#[cfg(debug_assertions)]
fn primary_window_on_open(
    sources: &[ProjectSource],
    active_project: usize,
) -> Option<Box<dyn FnOnce(gpui::WindowHandle<Workspace>, &mut App)>> {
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
    Some(Box::new(move |window, cx| {
        probes::install(window, extra_tabs, cx)
    }))
}

/// The task that runs once the primary (= last) window has actually opened.
#[cfg(not(debug_assertions))]
fn primary_window_on_open(
    _sources: &[ProjectSource],
    _active_project: usize,
) -> Option<Box<dyn FnOnce(gpui::WindowHandle<Workspace>, &mut App)>> {
    Some(Box::new(capture::maybe_capture_screenshot))
}

/// Deliver file URLs opened by the OS (Finder/Dock "Open With") to the frontmost window.
fn forward_open_urls(
    open_urls_rx: futures::channel::mpsc::UnboundedReceiver<Vec<String>>,
    cx: &mut App,
) {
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
}

/// The `App::run` callback: open the windows and install the app-wide handlers.
pub(crate) fn run_gpui(
    cx: &mut App,
    startup: Instant,
    prepared: PreparedStartup,
    open_urls_rx: futures::channel::mpsc::UnboundedReceiver<Vec<String>>,
) {
    // Register the UI thread so debug builds catch blocking storage calls made from it.
    // Startup storage work already ran in `prepare`, before this registration.
    storage::set_ui_thread(std::thread::current().id());
    stage(&startup, "app_run_entered");
    load_fonts(cx);
    stage(&startup, "fonts_loaded");

    let PreparedStartup {
        storage,
        plans,
        screenshot_mode,
        project_colors,
    } = prepared;
    // The main window = the last entry (most recently touched). Open it last and bring it forward; it is the target for project settings and dev probes.
    let sources = plans
        .last()
        .map(|primary| primary.sources.clone())
        .unwrap_or_default();
    #[cfg(debug_assertions)]
    let active_project = plans.last().map(|primary| primary.active).unwrap_or(0);
    #[cfg(not(debug_assertions))]
    let active_project = 0;
    stage(&startup, "projects_resolved");
    install_settings(cx, &sources, screenshot_mode);
    stage(&startup, "settings_ready");
    install_app_services(cx);
    let theme = resolve_theme(cx);

    bind_default_keymap(cx);
    // The user keymap (keymap.json). Bound **after** the defaults, so user keys win.
    // File watching provides live reload.
    let user_keymap_path = settings_core::user_settings_path()
        .as_deref()
        .and_then(Path::parent)
        .map(|dir| dir.join("keymap.json"));
    if let Some(keymap_path) = user_keymap_path {
        load_user_keymap(&keymap_path, cx);
        watch_user_keymap(keymap_path, cx);
    }
    install_menus(cx);
    // A way to reach the DB without a window (⌘Q when no windows exist, or reopening from the Dock).
    cx.set_global(workspace::AppStorage(storage.clone()));

    stage(&startup, "before_open_window");
    let on_primary = primary_window_on_open(&sources, active_project);
    windows::open_planned_windows(
        plans,
        storage.clone(),
        project_colors,
        theme,
        on_primary,
        cx,
    );
    // ⌘Q / the menu's "Quit". Confirm if agents or terminals are running; otherwise quit immediately
    // (`workspace::request_quit`). Cleanup on exit (discarding hot exit, tidying window sessions) is handled by
    // `workspace::quit_now`.
    // Quit arrives during action dispatch (while updating the frontmost window), so step out once before deciding,
    // to make that window readable again (counting without stepping out cannot see the frontmost window).
    cx.on_action(|_: &Quit, cx: &mut App| cx.defer(workspace::request_quit));
    forward_open_urls(open_urls_rx, cx);
    if std::env::var_os("MYCODER_STARTUP_LOG").is_some() {
        println!("startup_ms={:.1}", startup.elapsed().as_secs_f64() * 1000.0);
    }
    cx.activate(true);
}
