//! Renaming terminal tabs (O24/C19). Double-clicking a tab shows the same small dialog used for thread renaming
//! (a plain IME-aware EditorView) and puts the confirmed name on the tab before the shell's title (OSC 0 / 2).
//! Confirming an empty name returns to the shell title. The name lives only while the terminal is open (it is not saved).
//!
//! The dock lives in terminal_view and does not know the editor (dependency direction), so the input field is created here.
//! Dock events have no window, so focus for the input field is deferred with `focus_next_frame` and passed by the
//! window-owning post-processing step (`process_pending_shell_effects`).

use crate::workspace::*;

/// The terminal being renamed and its input field.
pub(crate) struct TerminalRenaming {
    pub(crate) terminal: Entity<TerminalView>,
    pub(crate) editor: Entity<EditorView>,
}

impl Workspace {
    pub(crate) fn start_terminal_rename(
        &mut self,
        terminal: Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) {
        let current = terminal
            .read(cx)
            .display_title()
            .unwrap_or_default()
            .to_string();
        let accent = self.accent();
        let editor = cx.new(|cx| {
            let mut view = EditorView::plain(self.theme.clone(), accent, true, cx);
            view.set_plain_text(&current, cx);
            view
        });
        cx.subscribe(&editor, |workspace, _editor, event, cx| match event {
            ComposerEvent::Submit => workspace.confirm_terminal_rename(cx),
            // The rename field has a fixed height (one line), so no height tracking is needed.
            ComposerEvent::ContentHeightChanged => {}
        })
        .detach();
        self.queue_shell_effect(ShellEffect::FocusNextFrame(
            editor.read(cx).focus_handle(cx),
        ));
        self.chrome.terminal_renaming = Some(TerminalRenaming { terminal, editor });
        cx.notify();
    }

    /// Confirm (Enter or "Change"). An empty or whitespace-only name returns to the shell title.
    pub(crate) fn confirm_terminal_rename(&mut self, cx: &mut Context<Self>) {
        let Some(renaming) = self.chrome.terminal_renaming.take() else {
            return;
        };
        // Turn `:rocket:` into an emoji (O20/A08).
        let name = ui::emoji::expand_shortcodes(renaming.editor.read(cx).plain_text().trim());
        renaming.terminal.update(cx, |terminal, cx| {
            terminal.set_custom_title((!name.is_empty()).then_some(name), cx)
        });
        self.focus_terminal_after_rename(&renaming.terminal, cx);
        cx.notify();
    }

    /// Cancel (Esc or "Cancel"). The name is unchanged.
    pub(crate) fn cancel_terminal_rename(&mut self, cx: &mut Context<Self>) {
        if let Some(renaming) = self.chrome.terminal_renaming.take() {
            self.focus_terminal_after_rename(&renaming.terminal, cx);
            cx.notify();
        }
    }

    /// After closing, return keystrokes to the renamed terminal.
    fn focus_terminal_after_rename(
        &mut self,
        terminal: &Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) {
        self.queue_shell_effect(ShellEffect::FocusNextFrame(
            terminal.read(cx).focus_handle(),
        ));
    }

    /// Rename dialog (same shape as thread renaming, centered).
    pub(crate) fn render_terminal_rename(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let renaming = self.chrome.terminal_renaming.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent();
        let button = |id: &'static str, label: String, primary: bool| {
            div()
                .id(id)
                .px(px(13.))
                .py(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(if primary { accent } else { theme.border })
                .bg(if primary {
                    accent.alpha(0.16)
                } else {
                    theme.bg1
                })
                .text_size(px(12.))
                .text_color(if primary { accent } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3))
                .child(SharedString::from(label))
        };
        let card = div()
            .w(px(300.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(28.))])
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                if event.keystroke.key.as_str() == "escape" {
                    this.cancel_terminal_rename(cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _window, cx| cx.stop_propagation()),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("terminal.rename_title"))),
            )
            .child(
                div()
                    .w_full()
                    .h(px(34.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(accent)
                    .bg(theme.bg0)
                    .overflow_hidden()
                    .child(renaming.editor.clone()),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("terminal.rename_hint"))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button(
                            "terminal-rename-cancel",
                            i18n::t!("terminal.rename_cancel"),
                            false,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.cancel_terminal_rename(cx)),
                        ),
                    )
                    .child(
                        button(
                            "terminal-rename-confirm",
                            i18n::t!("terminal.rename_confirm"),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.confirm_terminal_rename(cx)),
                        ),
                    ),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.25))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.cancel_terminal_rename(cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_terminal_tab_takes_a_name_and_gives_it_back(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_terminal_rename_{}", std::process::id()));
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
        // Rename a terminal that does not start a PTY (test-only) through the same entry point as a dock double-click.
        let terminal = workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            let terminal = cx.new(|cx| TerminalView::new_test(Theme::dark(), cx));
            workspace.start_terminal_rename(terminal.clone(), cx);
            terminal
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        workspace.update_in(cx, |workspace, window, cx| {
            let renaming = workspace.chrome.terminal_renaming.as_ref().expect("dialog");
            assert!(
                renaming.editor.read(cx).focus_handle(cx).is_focused(window),
                "focus the input field on the next frame"
            );
            let editor = renaming.editor.clone();
            editor.update(cx, |editor, cx| editor.set_plain_text("  dev server  ", cx));
            workspace.confirm_terminal_rename(cx);
        });
        terminal.read_with(cx, |terminal, _| {
            assert_eq!(terminal.display_title(), Some("dev server"));
        });

        // Confirming empty removes the name. Cancel leaves it unchanged.
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.start_terminal_rename(terminal.clone(), cx);
            let editor = workspace
                .chrome
                .terminal_renaming
                .as_ref()
                .unwrap()
                .editor
                .clone();
            editor.update(cx, |editor, cx| editor.set_plain_text("other", cx));
            workspace.cancel_terminal_rename(cx);
        });
        terminal.read_with(cx, |terminal, _| {
            assert_eq!(
                terminal.custom_title(),
                Some("dev server"),
                "cancel leaves the name unchanged"
            );
        });
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.start_terminal_rename(terminal.clone(), cx);
            let editor = workspace
                .chrome
                .terminal_renaming
                .as_ref()
                .unwrap()
                .editor
                .clone();
            editor.update(cx, |editor, cx| editor.set_plain_text("   ", cx));
            workspace.confirm_terminal_rename(cx);
        });
        terminal.read_with(cx, |terminal, _| {
            assert_eq!(
                terminal.custom_title(),
                None,
                "empty returns to the shell title"
            );
        });

        // Shortcodes such as `:tada:` are turned into emoji (O20/A08).
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.start_terminal_rename(terminal.clone(), cx);
            let editor = workspace
                .chrome
                .terminal_renaming
                .as_ref()
                .unwrap()
                .editor
                .clone();
            editor.update(cx, |editor, cx| editor.set_plain_text(":tada: build", cx));
            workspace.confirm_terminal_rename(cx);
        });
        terminal.read_with(cx, |terminal, _| {
            assert_eq!(terminal.custom_title(), Some("🎉 build"));
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// O24 (C18): with a terminal focused, ⌘T / ⌘W open / close the dock tab (the editor tab behind is not
    /// closed).
    #[gpui::test]
    fn tab_keys_from_a_focused_terminal_open_and_close_tabs(cx: &mut gpui::TestAppContext) {
        let (dock, cx) = cx.add_window_view(|_, _cx| {
            let mut dock = TerminalDock::new(
                TerminalLaunch {
                    cwd: None,
                    shell: None,
                },
                Theme::dark(),
            );
            dock.use_test_terminals();
            dock
        });
        dock.update_in(cx, |dock, window, cx| dock.add(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.dispatch_action(terminal_view::actions::NewTab);
        dock.update_in(cx, |dock, _window, _cx| {
            let (terminals, active) = dock.debug_tabs();
            assert_eq!((terminals, active), (2, 1), "⌘T opens and brings to front");
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.dispatch_action(terminal_view::actions::CloseTab);
        cx.run_until_parked();
        dock.update_in(cx, |dock, _window, _cx| {
            assert_eq!(dock.debug_tabs().0, 1, "⌘W closes the current terminal");
        });
    }

    /// O24 (C02): ⌘\ splits the front tab horizontally, and ⌘W closes only the front terminal. Splitting is
    /// limited to [`terminal_view::MAX_PANES`] (beyond that, a new tab). The CLI list counts panes too.
    #[gpui::test]
    fn a_terminal_tab_splits_side_by_side(cx: &mut gpui::TestAppContext) {
        let (dock, cx) = cx.add_window_view(|_, _cx| {
            let mut dock = TerminalDock::new(
                TerminalLaunch {
                    cwd: None,
                    shell: None,
                },
                Theme::dark(),
            );
            dock.use_test_terminals();
            dock
        });
        dock.update_in(cx, |dock, window, cx| dock.add(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.dispatch_action(terminal_view::actions::Split);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        dock.update_in(cx, |dock, _window, _cx| {
            assert_eq!(dock.debug_tabs(), (1, 0), "no tab added");
            assert_eq!(
                dock.debug_panes(),
                (2, 1),
                "opens to the right and brings to front"
            );
            let (terminals, active) = dock.tab_terminals();
            assert_eq!((terminals.len(), active), (2, 1));
        });
        cx.dispatch_action(terminal_view::actions::CloseTab);
        cx.run_until_parked();
        dock.update_in(cx, |dock, window, cx| {
            assert_eq!(
                dock.debug_panes(),
                (1, 0),
                "⌘W closes only the front terminal"
            );
            for _ in 0..terminal_view::MAX_PANES {
                dock.split(window, cx);
            }
            assert_eq!(
                dock.debug_panes().0,
                1,
                "beyond the pane limit a new tab is used"
            );
            assert_eq!(dock.debug_tabs(), (2, 1));
            assert_eq!(dock.tab_terminals().0.len(), terminal_view::MAX_PANES + 1);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}
