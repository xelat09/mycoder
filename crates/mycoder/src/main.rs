//! mycoder — a custom GPUI-based editor. Entry point.
//!
//! `mycoder [<path>...]` opens each path as a project (a rail item). Passing a file opens its parent as the
//! project and the file in the editor. With no arguments, all previous windows (the `window_sessions` in mycoder.db)
//! are restored. The only supported OS is Linux (Wayland / X11) (DECISIONS 2026-11-18).
// Clippy baseline: type_complexity: GPUI callbacks and protocol payloads intentionally carry wide tuple types.
#![allow(clippy::type_complexity)]

use gpui::{actions, App};
use gpui_platform::application;
use std::borrow::Cow;
use std::time::Instant;

/// The `mycodercli` command for the terminal (`mycoder cli` / `install-cli` / `uninstall-cli`).
mod cli;
mod fleet;
/// The MCP server (`mycoder mcp`), the interface AI agents use to work with projects.
mod mcp;
/// The app's menu bar (uses gpui's Menu API, routed through the same dispatch system as keymaps).
mod menus;
/// Skills for agents (`mycoder skills get|install|list`).
mod skills;
mod startup;
/// List, read, write to, and wait on terminals of the running GUI (`mycoder terminal …`).
mod terminal;

actions!(mycoder, [Quit]);

/// Embed icon SVGs for the rail etc. (Lucide, ISC license) in the binary and serve them to gpui's `svg()`.
/// `svg().path("icons/…")` looks them up here. They are drawn as monochrome masks and tinted with `text_color`.
struct Assets;

impl gpui::AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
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
            "icons/history.svg" => icon!("history.svg"),
            "icons/search.svg" => icon!("search.svg"),
            "icons/git-branch.svg" => icon!("git-branch.svg"),
            "icons/sparkles.svg" => icon!("sparkles.svg"),
            "icons/wrench.svg" => icon!("wrench.svg"),
            "icons/square-terminal.svg" => icon!("square-terminal.svg"),
            "icons/folder-plus.svg" => icon!("folder-plus.svg"),
            "icons/folder-tree.svg" => icon!("folder-tree.svg"),
            "icons/settings.svg" => icon!("settings.svg"),
            "icons/square-check.svg" => icon!("square-check.svg"),
            "icons/server.svg" => icon!("server.svg"),
            "icons/list.svg" => icon!("list.svg"),
            "icons/columns-2.svg" => icon!("columns-2.svg"),
            "icons/columns-3.svg" => icon!("columns-3.svg"),
            "icons/rows-2.svg" => icon!("rows-2.svg"),
            "icons/panel-bottom.svg" => icon!("panel-bottom.svg"),
            "icons/layout-grid.svg" => icon!("layout-grid.svg"),
            "icons/message-square.svg" => icon!("message-square.svg"),
            "icons/inbox.svg" => icon!("inbox.svg"),
            "icons/maximize.svg" => icon!("maximize.svg"),
            "icons/minus.svg" => icon!("minus.svg"),
            "icons/square.svg" => icon!("square.svg"),
            "icons/fold-vertical.svg" => icon!("fold-vertical.svg"),
            "icons/trash-2.svg" => icon!("trash-2.svg"),
            "icons/arrow-down-to-line.svg" => icon!("arrow-down-to-line.svg"),
            // Source Control panel (git ops, PR, commit & push, discard).
            "icons/arrow-up-to-line.svg" => icon!("arrow-up-to-line.svg"),
            "icons/plus.svg" => icon!("plus.svg"),
            "icons/check.svg" => icon!("check.svg"),
            "icons/git-compare.svg" => icon!("git-compare.svg"),
            "icons/git-pull-request.svg" => icon!("git-pull-request.svg"),
            "icons/external-link.svg" => icon!("external-link.svg"),
            "icons/undo-2.svg" => icon!("undo-2.svg"),
            "icons/bell.svg" => icon!("bell.svg"),
            "icons/bell-off.svg" => icon!("bell-off.svg"),
            "icons/eye.svg" => icon!("eye.svg"),
            // Pinned tabs (in place of ×, O26).
            "icons/pin.svg" => icon!("pin.svg"),
            // Explorer manual refresh (right end of the header).
            "icons/refresh-cw.svg" => icon!("refresh-cw.svg"),
            // Settings › Appearance individual color changes (open/close, close the picker).
            "icons/chevron-right.svg" => icon!("chevron-right.svg"),
            "icons/chevron-down.svg" => icon!("chevron-down.svg"),
            "icons/x.svg" => icon!("x.svg"),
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
        Ok(Some(Cow::Borrowed(bytes)))
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<gpui::SharedString>> {
        Ok(Vec::new())
    }
}

fn main() {
    startup::bootstrap_env();
    // Handle CLI subcommands before opening the GUI (`mycoder config …` / `mycoder mcp …`).
    if startup::run_cli_commands() {
        return;
    }
    let startup = Instant::now();
    // Open the DB and decide the startup windows before GPUI runs: storage blocks on its worker
    // thread, and the app callback registers the UI thread where that is forbidden.
    let prepared = startup::prepare(&startup);
    // file:// URLs arriving via Finder/Dock "Open With" (on mac, application:openURLs:).
    // The callback only exists on Application and has no cx, so register it before run and
    // deliver it to a window via a channel (M13).
    let (open_urls_tx, open_urls_rx) = futures::channel::mpsc::unbounded::<Vec<String>>();
    let app = application().with_assets(Assets);
    app.on_open_urls(move |urls| {
        let _ = open_urls_tx.unbounded_send(urls);
    });
    // The Dock icon (when no window is visible): reopen a window / restore a hidden one.
    app.on_reopen(startup::reopen_windows);
    app.run(move |cx: &mut App| startup::run_gpui(cx, startup, prepared, open_urls_rx));
}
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
        assert!(!crate::startup::windows::opens_as_project(
            top,
            Some(&home),
            Some(&install)
        ));
        assert!(!crate::startup::windows::opens_as_project(
            &home,
            Some(&home),
            Some(&install)
        ));
        assert!(!crate::startup::windows::opens_as_project(
            &install,
            Some(&home),
            Some(&install)
        ));
        assert!(crate::startup::windows::opens_as_project(
            &project,
            Some(&home),
            Some(&install)
        ));
        assert!(crate::startup::windows::opens_as_project(
            &project, None, None
        ));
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
        assert_eq!(
            crate::startup::windows::external_url_paths(&urls),
            vec![folder]
        );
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
