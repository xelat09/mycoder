//! Pass terminal settings (O25) from settings.json to terminal_view.
//!
//! terminal_view does not know the crate of the settings (direction of dependence). Set here
//! [`terminal_view::TerminalAppearance`] (appearance) and [`terminal_view::TerminalShell`] (open at hand)
//! shell) and place it in global, and replace it if the settings change. The open terminal has a global appearance.
//! Keep an eye on it and redraw it on the spot. The shell will work from a newly opened terminal.

use crate::workspace::*;

/// Create terminal appearance from settings (terminal_view rounds values outside the range). If the font is empty
/// Align to the code font (`code_font_family`, if it is empty, the included default).
pub(crate) fn terminal_appearance_from(
    settings: &settings::Settings,
) -> terminal_view::TerminalAppearance {
    let family = if settings.terminal_font_family.trim().is_empty() {
        &settings.code_font_family
    } else {
        &settings.terminal_font_family
    };
    terminal_view::TerminalAppearance::new(
        settings.terminal_font_size,
        family,
        usize::try_from(settings.terminal_scrollback).unwrap_or(usize::MAX),
        &settings.terminal_cursor,
    )
    .with_colors(super::terminal_colors::load_color_scheme(
        &settings.terminal_color_scheme,
    ))
}

/// Create a shell that opens locally from the settings (empty = OS default).
pub(crate) fn terminal_shell_from(settings: &settings::Settings) -> terminal_view::TerminalShell {
    terminal_view::TerminalShell {
        program: settings.terminal_shell.trim().to_string(),
        args: settings.terminal_shell_args.clone(),
    }
}

/// Create frequently used commands from the settings (skip those with empty names or commands).
pub(crate) fn quick_commands_from(settings: &settings::Settings) -> terminal_view::QuickCommands {
    terminal_view::QuickCommands(
        settings
            .quick_commands
            .iter()
            .filter(|quick| !quick.name.trim().is_empty() && !quick.command.trim().is_empty())
            .map(|quick| terminal_view::QuickCommand {
                name: quick.name.trim().to_string(),
                command: quick.command.trim().to_string(),
            })
            .collect(),
    )
}

/// Connect only once at startup (call from main): Place the current settings and replace them each time the settings change.
pub fn install_terminal_settings(cx: &mut App) {
    refresh_terminal_settings(cx);
    cx.observe_global::<settings::SettingsGlobal>(refresh_terminal_settings)
        .detach();
}

/// Recreate the settings. If it is the same as before, do not place it (do not wake up the terminal by changing other settings).
fn refresh_terminal_settings(cx: &mut App) {
    let Some((appearance, shell, quick)) =
        cx.try_global::<settings::SettingsGlobal>().map(|global| {
            (
                terminal_appearance_from(global.settings()),
                terminal_shell_from(global.settings()),
                quick_commands_from(global.settings()),
            )
        })
    else {
        return;
    };
    if cx.try_global::<terminal_view::TerminalAppearance>() != Some(&appearance) {
        cx.set_global(appearance);
    }
    if cx.try_global::<terminal_view::TerminalShell>() != Some(&shell) {
        cx.set_global(shell);
    }
    if cx.try_global::<terminal_view::QuickCommands>() != Some(&quick) {
        cx.set_global(quick);
        // ▶ in the dock is read every time it is drawn, so it forces the open window to be redrawn.
        cx.refresh_windows();
    }
}

/// List the existing shells from the way `/etc/shells` is written (`#` is a comment/one path per line) (remove duplicates).
/// If `extra` (`$SHELL`) is not in the list, add it to the beginning.
pub(crate) fn shells_from_list(
    text: &str,
    extra: Option<&str>,
    exists: impl Fn(&Path) -> bool,
) -> Vec<String> {
    let mut shells: Vec<String> = Vec::new();
    let candidates = extra
        .into_iter()
        .chain(text.lines().map(str::trim))
        .filter(|line| line.starts_with('/'));
    for shell in candidates {
        if !shells.iter().any(|known| known == shell) && exists(Path::new(shell)) {
            shells.push(shell.to_string());
        }
    }
    shells
}

/// One line of the shell's picker (O25).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShellChoice {
    pub(crate) kind: ShellKind,
    /// What to write on `terminal_shell`.
    pub(crate) program: String,
    /// If `Some` is selected, also write `terminal_shell_args` (one line for shell and argument pair). If `None`
    /// Do not touch the arguments (all `/etc/shells` lines are this).
    pub(crate) args: Option<Vec<String>>,
}

/// Shell type (determines display name). Once the Windows shell (PowerShell / cmd / Git Bash / WSL)
/// It also had a type, but due to Linux exclusive use, there is only one line: `/etc/shells`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ShellKind {
    /// One line of `/etc/shells` (name is file name).
    Path,
}

impl ShellChoice {
    fn label(&self) -> String {
        match &self.kind {
            ShellKind::Path => Path::new(&self.program)
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| self.program.clone()),
        }
    }

    /// The command to be sent to the right of the picker and actually triggered.
    fn detail(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().flatten().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The current settings are this line (lines with arguments are only allowed if the arguments are the same).
    fn is_current(&self, program: &str, args: &[String]) -> bool {
        self.program == program && self.args.as_ref().is_none_or(|own| own.as_slice() == args)
    }
}

/// "Usual shell" line (configuration shell; if configuration is empty, OS default = `$SHELL`).
pub(crate) fn usual_shell(shells: &[ShellChoice], current: &str, args: &[String]) -> Option<usize> {
    if !current.is_empty() {
        return shells
            .iter()
            .position(|shell| shell.is_current(current, args));
    }
    let login = std::env::var("SHELL").ok()?;
    shells.iter().position(|shell| shell.program == login)
}

/// List of shells that can be opened at hand (O25/shell selection screen). Collected from `/etc/shells` and `$SHELL`.
pub(crate) fn available_shells() -> Vec<ShellChoice> {
    let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    let current = std::env::var("SHELL").ok();
    shells_from_list(&listed, current.as_deref(), |path| path.is_file())
        .into_iter()
        .map(|program| ShellChoice {
            kind: ShellKind::Path,
            program,
            args: None,
        })
        .collect()
}

impl Workspace {
    /// Open shell picker (O25). First = successive shells to restore to default.
    /// The list (reading `/etc/shells`) is collected in the background.
    pub(crate) fn open_shell_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shells = cx.background_executor().spawn(async { available_shells() });
        cx.spawn_in(window, async move |workspace, cx| {
            let shells = shells.await;
            let shown = workspace.update_in(cx, |workspace, window, cx| {
                workspace.show_shell_picker(shells, window, cx)
            });
            if let Err(error) = shown {
                eprintln!("Unable to open shell picker (window no longer exists): {error:#}");
            }
        })
        .detach();
    }

    fn show_shell_picker(
        &mut self,
        shells: Vec<ShellChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = settings::get(cx);
        let current = settings.terminal_shell.trim().to_string();
        let current_args = settings.terminal_shell_args.clone();
        let mut items = vec![PickerItem::new(
            0,
            i18n::t!("settings.shell_picker_default"),
        )];
        items.extend(shells.iter().enumerate().map(|(index, shell)| {
            let item = PickerItem::new(index + 1, shell.label()).with_detail(shell.detail());
            if shell.is_current(&current, &current_args) {
                item.with_accent(self.accent())
            } else {
                item
            }
        }));
        self.overlays.picker_shells = shells;
        self.open_picker(
            PickerMode::Shells,
            i18n::t!("settings.shell_picker_placeholder"),
            items,
            window,
            cx,
        );
    }

    /// Terminal "▾": Select shell and open a new terminal (do not change settings). Usual shell (settings/
    /// If empty, add "(usual shell)" to the OS default) line. Collect the list in the background (to ask WSL).
    pub(crate) fn open_new_terminal_shell_picker(
        &mut self,
        dock: Entity<terminal_view::TerminalDock>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shells = cx.background_executor().spawn(async { available_shells() });
        let dock = dock.downgrade();
        cx.spawn_in(window, async move |workspace, cx| {
            let shells = shells.await;
            let shown = workspace.update_in(cx, |workspace, window, cx| {
                let settings = settings::get(cx);
                let current = settings.terminal_shell.trim().to_string();
                let current_args = settings.terminal_shell_args.clone();
                let usual = usual_shell(&shells, &current, &current_args);
                let items = shells
                    .iter()
                    .enumerate()
                    .map(|(index, shell)| {
                        let label = if Some(index) == usual {
                            format!(
                                "{} {}",
                                shell.label(),
                                i18n::t!("terminal.shell_menu_default")
                            )
                        } else {
                            shell.label()
                        };
                        PickerItem::new(index, label).with_detail(shell.detail())
                    })
                    .collect();
                workspace.overlays.picker_shells = shells;
                workspace.overlays.picker_shell_dock = Some(dock);
                workspace.open_picker(
                    PickerMode::ShellsForNewTerminal,
                    i18n::t!("terminal.shell_menu_placeholder"),
                    items,
                    window,
                    cx,
                );
            });
            if let Err(error) = shown {
                eprintln!("Unable to open shell menu (window no longer exists): {error:#}");
            }
        })
        .detach();
    }

    /// Open a new terminal in the requested dock using the shell selected with "▾" (the tab name is the name of the shell).
    pub(crate) fn commit_new_terminal_shell(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shell) = self.overlays.picker_shells.get(id).cloned() else {
            return;
        };
        let Some(dock) = self
            .overlays
            .picker_shell_dock
            .take()
            .and_then(|dock| dock.upgrade())
        else {
            return;
        };
        let title = Some(shell.label());
        dock.update(cx, |dock, cx| {
            dock.add_with_shell(
                shell.program.clone(),
                shell.args.clone().unwrap_or_default(),
                title,
                window,
                cx,
            )
        });
        if self.active_session_mut().terminal_dock == dock {
            self.chrome.show_bottom = true;
        }
        cx.notify();
    }

    /// Write the selected shell to `terminal_shell` (id 0 = empty = default). The argument (`terminal_shell_args`) is
    /// Write only when the line has an argument (Git Bash/WSL for Windows; do not touch mac/Linux).
    pub(crate) fn commit_shell(&mut self, id: usize, cx: &mut Context<Self>) {
        let (value, args) = match id {
            0 => (String::new(), None),
            index => match self.overlays.picker_shells.get(index - 1) {
                Some(shell) => (shell.program.clone(), shell.args.clone()),
                None => return,
            },
        };
        if let Some(args) = args {
            let args = serde_json::Value::Array(args.into_iter().map(Into::into).collect());
            let result = settings::set_user_value(cx, "terminal_shell_args", args);
            self.report_settings_save(result, cx);
        }
        let result =
            settings::set_user_value(cx, "terminal_shell", serde_json::Value::String(value));
        self.report_settings_save(result, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O25: List frequently used commands from settings (skip those with empty names or commands), and select one to start a new terminal.
    /// Open and type there (until Enter).
    #[gpui::test]
    fn a_quick_command_runs_in_a_new_terminal(cx: &mut gpui::TestAppContext) {
        let settings = settings::Settings {
            quick_commands: vec![
                settings::QuickCommandSetting {
                    name: "\u{958b}\u{767a}\u{30b5}\u{30fc}\u{30d0}".to_string(),
                    command: " npm run dev ".to_string(),
                },
                settings::QuickCommandSetting {
                    name: " ".to_string(),
                    command: "ignored".to_string(),
                },
            ],
            ..settings::Settings::default()
        };
        let quick = quick_commands_from(&settings);
        assert_eq!(
            quick.0,
            vec![terminal_view::QuickCommand {
                name: "\u{958b}\u{767a}\u{30b5}\u{30fc}\u{30d0}".to_string(),
                command: "npm run dev".to_string(),
            }]
        );
        cx.update(|cx| cx.set_global(quick));
        let (dock, cx) = cx.add_window_view(|_, _cx| {
            let mut dock = terminal_view::TerminalDock::new(
                terminal_view::TerminalLaunch::default(),
                Theme::dark(),
            );
            dock.use_test_terminals();
            dock
        });
        dock.update_in(cx, |dock, window, cx| {
            let before = dock.ensure_active(cx);
            dock.run_quick_command(0, window, cx);
            let terminal = dock.ensure_active(cx);
            assert_ne!(terminal, before, "Run on new terminal");
            assert_eq!(terminal.read(cx).debug_written_input(), b"npm run dev\r");
            assert!(
                before.read(cx).debug_written_input().is_empty(),
                "\u{4eca}\u{306e}\u{7aef}\u{672b}\u{306b}\u{306f}\u{6253}\u{305f}\u{306a}\u{3044}"
            );
        });
    }

    #[test]
    fn settings_become_the_terminal_appearance() {
        let settings = settings::Settings {
            terminal_font_size: 15.0,
            terminal_font_family: "Menlo".to_string(),
            terminal_scrollback: 2_000,
            terminal_cursor: "underline".to_string(),
            terminal_shell: " fish ".to_string(),
            terminal_shell_args: vec!["-l".to_string()],
            ..settings::Settings::default()
        };
        let appearance = terminal_appearance_from(&settings);
        assert_eq!(appearance.font_size, 15.0);
        assert_eq!(appearance.font_family.as_ref(), "Menlo");
        assert_eq!(appearance.scrollback, 2_000);
        assert_eq!(appearance.cursor, terminal_view::TerminalCursor::Underline);
        assert_eq!(
            terminal_shell_from(&settings),
            terminal_view::TerminalShell {
                program: "fish".to_string(),
                args: vec!["-l".to_string()],
            }
        );
        assert_eq!(
            terminal_appearance_from(&settings::Settings::default()),
            terminal_view::TerminalAppearance::default(),
            "\u{65e2}\u{5b9a}\u{306e}\u{8a2d}\u{5b9a}\u{306f}\u{8a2d}\u{5b9a}\u{3092}\u{6301}\u{3064}\u{524d}\u{306e}\u{898b}\u{305f}\u{76ee}"
        );
    }

    #[test]
    fn shells_come_from_the_list_and_the_login_shell() {
        let list =
            "# /etc/shells\n/bin/bash\n/bin/zsh\n/usr/local/bin/fish\n/bin/zsh\nnot-a-path\n";
        let exists = |path: &Path| path != Path::new("/usr/local/bin/fish");
        assert_eq!(
            shells_from_list(list, Some("/opt/homebrew/bin/nu"), exists),
            vec![
                "/opt/homebrew/bin/nu".to_string(),
                "/bin/bash".to_string(),
                "/bin/zsh".to_string(),
            ],
            "\u{30ed}\u{30b0}\u{30a4}\u{30f3}\u{30b7}\u{30a7}\u{30eb}\u{304c}\u{5148}\u{982d}\u{30fb}\u{7121}\u{3044}\u{3082}\u{306e}\u{3068}\u{91cd}\u{8907}\u{306f}\u{5916}\u{3059}"
        );
        assert_eq!(
            shells_from_list(list, Some("/bin/zsh"), |_| true).len(),
            3,
            "\u{4e00}\u{89a7}\u{306b}\u{3042}\u{308b}\u{30ed}\u{30b0}\u{30a4}\u{30f3}\u{30b7}\u{30a7}\u{30eb}\u{306f}\u{91cd}\u{306d}\u{306a}\u{3044}"
        );
    }

    #[gpui::test]
    fn the_shell_picker_writes_the_chosen_shell(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_shell_picker_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.queue_shell_effect(ShellEffect::OpenShellPicker);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // Collect the list in the background and then open it.
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            assert!(workspace.overlays.picker_mode == PickerMode::Shells);
            workspace.overlays.picker_shells = vec![
                ShellChoice {
                    kind: ShellKind::Path,
                    program: "/bin/zsh".to_string(),
                    args: None,
                },
                ShellChoice {
                    kind: ShellKind::Path,
                    program: "/usr/bin/fish".to_string(),
                    args: Some(vec!["-l".to_string()]),
                },
            ];
            settings::set_user_value(cx, "terminal_shell_args", serde_json::json!(["-l"])).unwrap();
            workspace.commit_shell(1, cx);
            assert_eq!(settings::get(cx).terminal_shell, "/bin/zsh");
            assert_eq!(
                terminal_shell_from(&settings::get(cx)),
                terminal_view::TerminalShell {
                    program: "/bin/zsh".to_string(),
                    args: vec!["-l".to_string()],
                },
                "\u{65b0}\u{3057}\u{304f}\u{958b}\u{304f}\u{7aef}\u{672b}\u{306e}\u{30b7}\u{30a7}\u{30eb}\u{306b}\u{306a}\u{308b}\u{30fb}\u{5f15}\u{6570}\u{3092}\u{6301}\u{305f}\u{306a}\u{3044}\u{884c}\u{306f}\u{5f15}\u{6570}\u{306b}\u{89e6}\u{3089}\u{306a}\u{3044}\u{ff08}mac \u{306e}\u{5f93}\u{6765}\u{3069}\u{304a}\u{308a}\u{ff09}"
            );
            workspace.commit_shell(2, cx);
            assert_eq!(
                terminal_shell_from(&settings::get(cx)),
                terminal_view::TerminalShell {
                    program: "/usr/bin/fish".to_string(),
                    args: vec!["-l".to_string()],
                },
                "args \u{3092}\u{6301}\u{3064}\u{884c}\u{306f}\u{30b7}\u{30a7}\u{30eb}\u{3068}\u{5f15}\u{6570}\u{306e}\u{7d44}\u{3067}\u{66f8}\u{304f}"
            );
            workspace.commit_shell(0, cx);
            assert_eq!(settings::get(cx).terminal_shell, "");
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// If you select it with "▾" on the terminal, a new tab will open in the requested dock, and the tab name will not change the shell name or settings.
    #[gpui::test]
    fn choosing_a_shell_from_the_terminal_menu_opens_a_new_tab(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_shell_menu_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            let dock = workspace.active_session_mut().terminal_dock.clone();
            dock.update(cx, |dock, _cx| dock.use_test_terminals());
            let fish = ShellChoice {
                kind: ShellKind::Path,
                program: "/usr/bin/fish".to_string(),
                args: None,
            };
            let title = fish.label();
            workspace.overlays.picker_shells = vec![fish];
            workspace.overlays.picker_shell_dock = Some(dock.downgrade());
            let before = dock.read(cx).tab_terminals().0.len();
            workspace.commit_new_terminal_shell(0, window, cx);
            let (terminals, active) = dock.read(cx).tab_terminals();
            assert_eq!(terminals.len(), before + 1, "Opens in a new tab");
            assert_eq!(
                terminals[active].read(cx).custom_title(),
                Some(title.as_str()),
                "\u{30bf}\u{30d6}\u{540d}\u{306f}\u{30b7}\u{30a7}\u{30eb}\u{306e}\u{540d}\u{524d}"
            );
            assert!(workspace.chrome.show_bottom, "Send out the lower dock");
            assert_eq!(
                settings::get(cx).terminal_shell,
                "",
                "Do not change settings"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
