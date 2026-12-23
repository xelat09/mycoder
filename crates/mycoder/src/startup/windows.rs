//! Window planning and opening (startup and Dock reopen).

use super::resolve_theme;
use gpui::{
    point, prelude::*, px, size, App, Bounds, Focusable, TitlebarOptions, WindowBounds,
    WindowOptions,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use workspace::{ProjectSource, RestoredTabs, WindowPersistence, Workspace};

/// A plan for one window to open at startup (project list, tabs to restore, active state, and the DB window id).
pub(crate) struct WindowPlan {
    layout_payload: Option<String>,
    pub(crate) sources: Vec<ProjectSource>,
    open_files: Vec<RestoredTabs>,
    pub(crate) active: usize,
    /// `None` = do not write a window session (offscreen capture).
    pub(crate) window_id: Option<String>,
}

/// Decide which windows to open at startup from command-line arguments (or DB window sessions).
/// With arguments = that single window (new window id; previous windows remain in the DB until the next argument-free launch).
/// Without arguments = all previously alive windows (or the last closed one if none). The last entry is the most recently touched window.
pub(crate) fn resolve_windows(storage: Option<&storage::Storage>) -> Vec<WindowPlan> {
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
                restore_window_plan(saved_projects, saved_active, window_id.clone())
            },
        );
        match plan {
            Some(mut plan) => {
                plan.layout_payload = Some(payload);
                plans.push(plan);
            }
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
pub(crate) fn opens_as_project(
    cwd: &Path,
    home: Option<&Path>,
    executable_dir: Option<&Path>,
) -> bool {
    if cwd.parent().is_none() {
        return false;
    }
    let cwd = paths::canonicalize_or_keep(cwd);
    let same =
        |other: Option<&Path>| other.is_some_and(|other| paths::canonicalize_or_keep(other) == cwd);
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

/// Project colors keyed by `(scope, path)`, as `Workspace` expects them.
pub(crate) type ProjectColors = HashMap<(String, String), u32>;

/// Read `project_colors` from the DB. A failed read is reported and treated as no colors.
pub(crate) fn load_project_colors(storage: &storage::Storage) -> Option<ProjectColors> {
    storage
        .load_project_colors()
        .map(|rows| {
            rows.into_iter()
                .map(|(scope, path, color)| ((scope, path), color))
                .collect()
        })
        .map_err(|error| eprintln!("could not read project colors: {error:#}"))
        .ok()
}

/// Open windows according to the plan (shared by startup and reopening from the Dock). Windows after the first are slightly offset, and
/// the last one (main window = most recently touched) is opened last and brought forward. `on_primary` is called with that window once it
/// has actually opened (gpui-fast: `open_window` returns a Task — dropping it would cancel the open — so the restore runs in the task's
/// continuation instead of inline).
pub(crate) fn open_planned_windows(
    plans: Vec<WindowPlan>,
    storage: Option<storage::Storage>,
    project_colors: Option<ProjectColors>,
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
            project_colors: project_colors.clone(),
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
pub(crate) fn external_url_paths(urls: &[String]) -> Vec<PathBuf> {
    urls.iter()
        .filter_map(|raw| url::Url::parse(raw).ok())
        .filter(|parsed| parsed.scheme() == "file")
        .filter_map(|parsed| parsed.to_file_path().ok())
        .collect()
}

/// The Dock icon was clicked (macOS reopen; GPUI calls this **only when there is no visible window**).
/// If there are no windows, reopen the previous ones (same restore as an argument-free launch); if one is merely hidden or minimized,
/// bring it forward. This is also the way back from "hide and keep running" (O4).
pub(crate) fn reopen_windows(cx: &mut App) {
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
    let Some(storage) = storage else {
        let theme = resolve_theme(cx);
        open_planned_windows(vec![current_directory_plan()], None, None, theme, None, cx);
        cx.activate(true);
        return;
    };
    // Reading the window sessions blocks on the storage worker: do it off the UI thread.
    cx.spawn(async move |cx| {
        let storage_for_load = storage.clone();
        let (plans, colors) = cx
            .background_executor()
            .spawn(async move {
                let mut plans = restored_window_plans(&storage_for_load);
                if plans.is_empty() {
                    plans.push(current_directory_plan());
                }
                let colors = load_project_colors(&storage_for_load);
                (plans, colors)
            })
            .await;
        cx.update(|cx| {
            let theme = resolve_theme(cx);
            open_planned_windows(plans, Some(storage), colors, theme, None, cx);
            cx.activate(true);
        });
    })
    .detach();
}
