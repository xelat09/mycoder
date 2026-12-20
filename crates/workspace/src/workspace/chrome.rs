#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)
)]

use crate::workspace::git_controller::PendingGitAction;
use crate::workspace::*;

impl Workspace {
    pub(crate) fn on_settings_view_event(
        &mut self,
        _view: Entity<settings::SettingsView>,
        event: &settings::SettingsViewEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            settings::SettingsViewEvent::RunCommand { command, title } => {
                self.queue_shell_effect(ShellEffect::OpenSettingsCommand {
                    command: command.clone(),
                    title: title.clone(),
                });
                cx.notify();
            }
            settings::SettingsViewEvent::OpenUrl(url) => self.open_url(url, cx),
            settings::SettingsViewEvent::PickShell => {
                self.queue_shell_effect(ShellEffect::OpenShellPicker);
                cx.notify();
            }
            settings::SettingsViewEvent::PickFont { key } => {
                self.queue_shell_effect(ShellEffect::OpenFontPicker(key));
                cx.notify();
            }
            settings::SettingsViewEvent::OnboardingCompleted => {
                self.chrome.show_settings = false;
                self.queue_shell_effect(ShellEffect::OpenFirstThread);
                self.celebrate_confetti(cx);
                cx.notify();
            }
            settings::SettingsViewEvent::PickProjectFolder => {
                self.add_project_via_dialog(cx);
            }
            settings::SettingsViewEvent::SelectTheme(source) => match Theme::load(source) {
                Ok(theme) => {
                    let name = theme.name.to_string();
                    self.apply_base_theme(theme, cx);
                    // set_user_value = persist + immediately reload the global (so the chip's
                    // selected state updates in the same frame).
                    let result =
                        settings::set_user_value(cx, "theme", serde_json::Value::String(name));
                    self.report_settings_save(result, cx);
                }
                Err(error) => eprintln!("could not read theme: {error:#}"),
            },
            settings::SettingsViewEvent::PreviewSound { key, value } => {
                // Play the sound on click. `"off"` goes through the same path (sound::play is silent).
                let cue = match *key {
                    "sound_waiting" => agent_panel::sound::Cue::Waiting,
                    _ => agent_panel::sound::Cue::Done,
                };
                agent_panel::sound::play(cue, value, settings::get(cx).sound_volume);
            }
            settings::SettingsViewEvent::OpenSettingsJson => {
                // A subscription has no Window, so send it at the end of the effect cycle (queued
                // shell effects).
                self.queue_shell_effect(ShellEffect::OpenSettingsJson);
                cx.notify();
            }
            settings::SettingsViewEvent::SaveFailed(message) => {
                self.push_failure_toast(message.clone(), None, cx);
            }
            settings::SettingsViewEvent::Notice(message) => {
                let color = self.accent();
                self.push_toast(message.clone(), color, cx);
            }
        }
    }

    /// Handle the result of a settings save. Failures (e.g. settings.json couldn't be read and so
    /// wasn't written) are reported in a toast.
    pub(crate) fn report_settings_save(
        &mut self,
        result: anyhow::Result<()>,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = result {
            self.push_failure_toast(settings::save_failure_message(&error), None, cx);
        }
    }

    /// Content identity color (tab underline, caret, selection's left bar). For a project it is
    /// that project's color; **in Chat it is the color of the chat thread currently being viewed**
    /// (an artifact's tab uses the color of the conversation that wrote it).
    pub(crate) fn accent(&self) -> Hsla {
        if self.chat_mode() {
            return self.chrome.chat_accent.unwrap_or(self.theme.fg2);
        }
        self.active_slot()
            .map(|slot| slot.color)
            .unwrap_or_else(|| project_color(0))
    }

    /// Window frame color (border, faint fill of titlebar and statusbar). It is a project color,
    /// but **Chat is colorless because it doesn't belong to a project** — "colored window = inside
    /// a project, colorless window = Chat" gives an immediate sense of place (`docs/CHAT.md` §4.3).
    pub(crate) fn frame_accent(&self) -> Hsla {
        if self.chat_mode() {
            return gpui::Hsla {
                s: 0.0,
                ..self.theme.fg2
            };
        }
        self.accent()
    }

    /// Whisper of the project color for the titlebar / statusbar fill (shared so the two bars
    /// stay a pair). `frame_accent` at ~8% **without** the old saturation boost — the previous
    /// 26% wash made both bars read as a heavy colored band that competed with content
    /// (2026-11-30 redesign). Per-window identity still comes primarily from the 2px frame.
    pub(crate) fn frame_tint(&self) -> Hsla {
        gpui::Hsla {
            a: 0.08,
            ..self.frame_accent()
        }
    }

    // ── titlebar（UI-SPEC §3） ──

    pub(crate) fn render_titlebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let tint = self.frame_tint();
        div()
            .id("titlebar")
            .bg(tint)
            // Drag region reported to the OS. Covers the whole titlebar (mac's custom drag is a
            // thing of the past).
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .items_center()
            .gap_2()
            .h(px(TITLEBAR_HEIGHT))
            .flex_none()
            .pl(px(10.0))
            .border_b_1()
            .border_color(theme.border)
            // Window drag: starts on down→move (to distinguish from a click). Double-click performs
            // the usual zoom.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, _cx| this.chrome.should_move_window = true),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _window, _cx| this.chrome.should_move_window = false),
            )
            .on_mouse_down_out(
                cx.listener(|this, _, _window, _cx| this.chrome.should_move_window = false),
            )
            .on_mouse_move(cx.listener(|this, _, window, _cx| {
                if this.chrome.should_move_window {
                    this.chrome.should_move_window = false;
                    window.start_window_move();
                }
            }))
            .on_click(|event, window, _cx| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            })
            .child(if self.chat_mode() {
                self.render_chat_pill().into_any_element()
            } else {
                self.render_project_pill(cx).into_any_element()
            })
            // In the Git surface the titlebar is the Git header: sync state,
            // remote actions and layout toggles live here instead of a second bar.
            .when(self.chrome.show_git, |bar| {
                bar.child(self.render_git_titlebar_controls(cx))
            })
            // Mode switch (FLEET §3.0): put "which surface am I on" next to "which project".
            .child(self.render_mode_switch(cx))
            // Empty space = drag region. On mac / Linux the whole titlebar handles it; on Windows
            // mark this as `HTCAPTION` and let the OS move the window (the OS also provides
            // double-click maximize and snap).
            .child(div().flex_1().h_full())
            // Beacon of the running thread (always visible at the top of the window, the core of
            // orientation, UI-SPEC §3)
            .child(self.render_beacons(cx))
            // One actions cluster: bell + dock toggles, equal 28×24 icon buttons, 2px apart
            // (2026-11-30 redesign: the old mixed 30/26px squares hovered unevenly).
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .pr(px(6.))
                    .child(self.render_inbox_bell(cx))
                    .child(self.dock_button(Dock::Left, self.chrome.show_left, cx))
                    .child(self.dock_button(Dock::Bottom, self.chrome.show_bottom, cx)),
            )
            // Windows / Linux caption buttons. **Flush against the right edge**, so place them
            // outside the `.pr_2()` above (as the last child). Empty on mac.
            .child(self.render_window_controls(cx))
    }

    /// Git controls embedded in the titlebar while the Git surface is open:
    /// sync counters, remote actions, PR and layout toggles. This is what lets
    /// the surface drop its own second toolbar.
    pub(crate) fn render_git_titlebar_controls(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent();
        let busy = self.git_is_busy(cx);
        let (ahead, behind, slug, detail_below, split_diff) = {
            let panel = self.active_session().git_panel.read(cx);
            let snapshot = panel.snapshot(cx);
            (
                snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.branch.ahead)
                    .unwrap_or(0),
                snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.branch.behind)
                    .unwrap_or(0),
                snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.github_slug.clone()),
                panel.detail_below,
                panel.split_diff,
            )
        };

        let text_button = |id: &'static str, label: &'static str, theme: &Theme| {
            div()
                .id(id)
                .h(px(22.))
                .px(px(7.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .text_size(px(10.5))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };

        let mut bar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(4.))
            .child(div().w(px(1.)).h(px(18.)).bg(theme.border));

        for (id, icon, count, is_push) in [
            ("git-title-ahead", "icons/arrow-up-to-line.svg", ahead, true),
            (
                "git-title-behind",
                "icons/arrow-down-to-line.svg",
                behind,
                false,
            ),
        ] {
            let actionable = count > 0 && !busy;
            bar = bar.child(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap(px(1.))
                    .text_size(px(10.))
                    .text_color(if actionable { accent } else { theme.fg2 })
                    .when(actionable, |chip| {
                        chip.cursor_pointer().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                if is_push {
                                    this.git_push(window, cx)
                                } else {
                                    this.git_pull(window, cx)
                                }
                            }),
                        )
                    })
                    .child(
                        svg()
                            .path(icon)
                            .size(px(10.))
                            .flex_none()
                            .text_color(if actionable { accent } else { theme.fg2 }),
                    )
                    .when(count > 0, |chip| {
                        chip.child(SharedString::from(count.to_string()))
                    }),
            );
        }

        let dock_icon = if detail_below {
            "icons/panel-left.svg"
        } else {
            "icons/panel-bottom.svg"
        };
        let split_icon = if split_diff {
            "icons/columns-2.svg"
        } else {
            "icons/rows-2.svg"
        };
        let panel_for_dock = self.active_session().git_panel.clone();
        let panel_for_split = self.active_session().git_panel.clone();

        bar = bar
            .child(
                text_button("git-title-fetch", "Fetch", &theme).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.run_pending_git_action(PendingGitAction::Fetch, window, cx)
                    }),
                ),
            )
            .child(text_button("git-title-pull", "Pull", &theme).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.git_pull(window, cx)),
            ))
            .child(text_button("git-title-push", "Push", &theme).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.git_push(window, cx)),
            ))
            .when(slug.is_some(), |bar| {
                bar.child(
                    div()
                        .id("git-title-pr")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(22.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(theme.fg2)
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(
                            svg()
                                .path("icons/git-pull-request.svg")
                                .size(px(12.))
                                .flex_none()
                                .text_color(theme.fg2),
                        )
                        .tooltip(Tooltip::text(i18n::t!("git.pr_open_tip"), theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.github_action(false, window, cx)
                            }),
                        ),
                )
            })
            .child(
                div()
                    .id("git-title-refresh")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(theme.fg2)
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(
                        svg()
                            .path("icons/refresh-cw.svg")
                            .size(px(12.))
                            .flex_none()
                            .text_color(theme.fg2),
                    )
                    .tooltip(Tooltip::text(
                        i18n::t!("explorer.refresh_tip"),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| this.refresh_git_status(cx)),
                    ),
            )
            .child(
                div()
                    .id("git-title-dock")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(if detail_below { accent } else { theme.fg2 })
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(
                        svg()
                            .path(dock_icon)
                            .size(px(12.))
                            .flex_none()
                            .text_color(if detail_below { accent } else { theme.fg2 }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_this, _, _window, cx| {
                            panel_for_dock.update(cx, |panel, cx| {
                                panel.detail_below = !panel.detail_below;
                                panel.save_layout();
                                cx.notify();
                            });
                        }),
                    ),
            )
            .child(
                div()
                    .id("git-title-split")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(if split_diff { accent } else { theme.fg2 })
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(
                        svg()
                            .path(split_icon)
                            .size(px(12.))
                            .flex_none()
                            .text_color(if split_diff { accent } else { theme.fg2 }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_this, _, _window, cx| {
                            panel_for_split.update(cx, |panel, cx| {
                                panel.split_diff = !panel.split_diff;
                                panel.diff_selection = None;
                                panel.save_layout();
                                cx.notify();
                            });
                        }),
                    ),
            );
        bar.into_any_element()
    }

    /// Windows / Linux caption buttons (minimize, maximize, close).
    ///
    /// **Draw nothing on macOS** — GPUI shows native traffic lights in the top left (§D8: mac
    /// behavior unchanged). Since Windows uses a custom titlebar, **without drawing these yourself
    /// there is no way to close the window** (discovered on 2026-08-24 from a user's report after
    /// testing on real hardware).
    ///
    /// **Handle clicks yourself.** `window_control_area` (gpui's mechanism for returning
    /// `HTCLOSE` / `HTMAXBUTTON` / `HTMINBUTTON` from `WM_NCHITTEST`) **did not fire in this
    /// configuration** — the buttons were drawn but pressing them did nothing (confirmed on real
    /// hardware, 2026-08-24). Calling gpui's public APIs (`minimize_window` / `zoom_window` /
    /// `remove_window`) directly is more reliable.
    ///
    /// The tradeoff: **Windows 11 snap layouts** (the arrangement menu shown when hovering the
    /// maximize button) do not appear, because the OS only shows them if we return `HTMAXBUTTON`.
    /// Worth restoring if a working hit-test path is found later.
    ///
    /// Colors are neutral (`fg2`, and on hover `fg0` + `bg2`). Titlebar caption buttons aren't on
    /// UI-SPEC §1.3's allowlist, so **this is not a place for an identity color**. Windows' default
    /// "red hover on Close only" clashes with the color rules and was not adopted (needs a user
    /// decision).
    pub(crate) fn render_window_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        // 46px wide, full height: the standard caption-button footprint, flush against the corner.
        // Lucide icons replace the old text glyphs `─ □ ✕`, which rendered thin and font-dependent.
        let button = move |id: &'static str, icon: &'static str| {
            let theme = theme.clone();
            div()
                .id(id)
                .group(id)
                .w(px(46.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |style| style.bg(theme.bg2))
                .child(
                    svg()
                        .path(icon)
                        .size(px(13.))
                        .flex_none()
                        .text_color(theme.fg2)
                        .group_hover(id, |style| style.text_color(theme.fg0)),
                )
        };
        let controls = div()
            .flex()
            .items_center()
            .h_full()
            .child(button("window-minimize", "icons/minus.svg").on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _, window, _cx| window.minimize_window()),
            ))
            .child(button("window-maximize", "icons/square.svg").on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _, window, _cx| {
                    window.zoom_window();
                }),
            ))
            .child(button("window-close", "icons/x.svg").on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    // remove_window bypasses the OS should-close hook, so confirm for running
                    // windows (O4, R04) and mark it closed here ourselves.
                    if this.guard_window_close(window, cx) {
                        return;
                    }
                    this.mark_window_closed();
                    window.remove_window()
                }),
            ));
        controls
    }

    /// **Mode switch** (left of the titlebar, right next to the project pill, FLEET §3.0).
    /// "Which surface am I on" belongs next to "which project", so replace the settings-looking
    /// toggle in the top right with an `Editor | Fleet` segment here.
    /// The pending-confirmation count is shown in the rail and statusbar regardless of mode
    /// (UI-SPEC §8).
    /// Titlebar mode switch `Editor | Fleet | Chat`. The three are mutually exclusive and **go to
    /// the surface you press** (pressing the current surface does nothing).
    pub(crate) fn render_mode_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let chat = self.chat_mode();
        let fleet = self.chrome.fleet_mode && !chat;
        // Borderless segment (2026-11-30 redesign: the 1px frame was a second box on a bar that
        // already had the project pill next to it). Active = the standard neutral selection
        // surface bg3 — no identity color, UI-SPEC §1.3's allowlist has no slot for a mode tint.
        let segment = |id: &'static str, label: SharedString, active: bool| {
            div()
                .id(id)
                .flex()
                .items_center()
                .h(px(24.))
                .px(px(9.))
                .rounded(px(5.))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .when(active, |element| {
                    element.bg(theme.bg3).text_color(theme.fg0)
                })
                .when(!active, |element| {
                    element
                        .text_color(theme.fg2)
                        .hover(|style| style.bg(theme.bg2).text_color(theme.fg1))
                })
                .child(label)
        };
        div()
            .id("titlebar-mode")
            .flex()
            .items_center()
            .gap(px(2.))
            .child(
                segment(
                    "titlebar-mode-editor",
                    SharedString::from(i18n::t!("titlebar.editor")),
                    !fleet && !chat,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        if this.chat_mode() {
                            this.set_chat_mode(false, window, cx);
                        } else if this.chrome.fleet_mode {
                            this.toggle_fleet_mode(&ToggleFleet, window, cx);
                        }
                    }),
                ),
            )
            .child(
                segment(
                    "titlebar-mode-fleet",
                    SharedString::from(i18n::t!("titlebar.fleet")),
                    fleet,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        if this.chat_mode() || !this.chrome.fleet_mode {
                            this.toggle_fleet_mode(&ToggleFleet, window, cx);
                        }
                    }),
                ),
            )
            .child(
                segment(
                    "titlebar-mode-chat",
                    SharedString::from(i18n::t!("titlebar.chat")),
                    chat,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.set_chat_mode(true, window, cx);
                    }),
                ),
            )
            .tooltip(Tooltip::text(i18n::t!("titlebar.mode_tip"), theme.clone()))
    }

    /// Beacon column in the titlebar (threads of the active project: vivid while running, faint
    /// when stopped).
    pub(crate) fn render_beacons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let beacons = self.active_session().agent_panel.read(cx).beacons();
        div()
            .flex()
            .items_center()
            .gap_3()
            .mr_2()
            .children(
                beacons
                    .into_iter()
                    .enumerate()
                    .map(|(index, (name, color, activity))| {
                        let label = format!("{name} — {}", activity_label(activity));
                        div()
                            .id(("beacon-item", index))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(px(11.5))
                            .text_color(if activity.is_signal() {
                                theme.fg1
                            } else {
                                theme.fg2
                            })
                            .child(agent_panel::activity_dot(
                                ("beacon", index),
                                8.0,
                                color,
                                activity,
                            ))
                            .child(name)
                            .tooltip(Tooltip::text(label, theme.clone()))
                    }),
            )
    }

    /// Project chip: "name ⌄" + "⎇ branch". **Borderless** (2026-11-30 redesign — the 1px frame
    /// read as a box on a bar that already had the mode switch next to it; hover surfaces carry
    /// the click affordance instead). Clicking the name is ⌘O; clicking `⎇ branch` opens the
    /// branch/worktree menu. Project colors are confined to allowed places such as the rail and
    /// caret (the left-edge chip was removed, 2026-07-17).
    pub(crate) fn render_project_pill(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let name = self
            .active_slot()
            .map(|slot| slot.name.clone())
            .unwrap_or_else(|| SharedString::from("—"));
        let branch = self.active_slot().and_then(|slot| slot.branch.clone());

        let mut inner = div().flex().items_center().h_full().px(px(6.)).child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(12.))
                .text_color(theme.fg0)
                .child(name)
                .child(
                    svg()
                        .path("icons/chevron-down.svg")
                        .size(px(12.))
                        .flex_none()
                        .text_color(theme.fg2),
                ),
        );
        if let Some(branch) = branch {
            inner = inner.child(
                div()
                    .id("branch-pill")
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_color(theme.fg1)
                    .text_size(px(11.5))
                    .rounded(px(4.))
                    .px(px(6.))
                    .py(px(2.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(
                        svg()
                            .path("icons/git-branch.svg")
                            .size(px(12.))
                            .flex_none()
                            .text_color(theme.fg2),
                    )
                    .child(SharedString::from(branch.clone()))
                    .tooltip(Tooltip::text(
                        i18n::t!("git.branch_menu_tip"),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation(); // don't trigger the whole pill (⌘O)
                                                   // The branch menu lives inside the Git surface, so make
                                                   // sure that surface is visible before opening it.
                            if !this.git_panel_open(cx) {
                                this.toggle_git_panel(&ToggleGitPanel, window, cx);
                            }
                            this.toggle_branch_menu(cx)
                        }),
                    ),
            );
        }

        div()
            .id("project-pill")
            .flex()
            .items_stretch()
            .h(px(24.))
            .rounded(px(6.))
            .cursor_pointer()
            // One step darker than the branch chip's own bg3, so the inner chip still reads as
            // separately hovered while the group is hovered.
            .hover(|style| style.bg(theme.bg2))
            .text_size(px(12.))
            .child(inner)
            .tooltip(Tooltip::text(
                i18n::t!("git.switcher_tip", "key" => keymap_core::keystroke_label("cmd-o")),
                theme.clone(),
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation(); // don't start a titlebar drag
                    this.open_project_switcher(&ProjectSwitcher, window, cx)
                }),
            )
    }

    /// One size for every titlebar icon button (bell, dock toggles): 28×24, radius 6, 15px Lucide
    /// icon (2026-11-30 redesign — the old mix of a 30×30 bell and 26×24 dock toggles hovered
    /// unevenly). `selected` (surface currently open) = neutral bg3 + fg0, matching the mode
    /// switch; `color` is the icon's resting color (e.g. fg0 while the bell has unread items).
    pub(crate) fn chrome_icon_button(
        &self,
        id: &'static str,
        icon: &'static str,
        tooltip: impl Into<SharedString>,
        color: Hsla,
        selected: bool,
    ) -> Stateful<Div> {
        let theme = self.theme.clone();
        // A selected button stays on bg3 while hovered (hover doesn't dim it back to bg2).
        let hover_bg = if selected { theme.bg3 } else { theme.bg2 };
        div()
            .id(id)
            .group(id)
            .w(px(28.))
            .h(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .when(selected, |button| button.bg(theme.bg3))
            .hover(move |style| style.bg(hover_bg))
            .child(
                svg()
                    .path(icon)
                    .size(px(15.))
                    .flex_none()
                    .text_color(color)
                    .group_hover(id, |style| style.text_color(theme.fg0)),
            )
            .tooltip(Tooltip::text(tooltip, theme.clone()))
    }

    /// Small dock-toggle icon in the titlebar actions cluster (panel-left / square-terminal).
    pub(crate) fn dock_button(
        &self,
        dock: Dock,
        active: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        let (id, label, icon): (&'static str, String, &'static str) = match dock {
            Dock::Left => ("dock-left", i18n::t!("dock.left"), "icons/panel-left.svg"),
            Dock::Bottom => (
                "dock-bottom",
                i18n::t!("dock.bottom"),
                "icons/square-terminal.svg",
            ),
        };
        let button = self
            .chrome_icon_button(id, icon, label, theme.fg1, active)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation(); // don't start a titlebar drag
                                           // The bottom dock creates a terminal and takes focus, so use
                                           // a dedicated handler.
                    if dock == Dock::Bottom {
                        this.toggle_terminal(&ToggleTerminal, window, cx);
                    } else {
                        this.toggle_dock(dock, cx);
                    }
                }),
            );
        button
    }

    // ── Tab row and breadcrumbs (UI-SPEC §5) ──

    /// Permanent Agents tab (first in the tab row). It lives outside `self.tabs`, so it has no ×,
    /// pin, drag, or right-click menu. Pressing it moves to the Agents surface (composer).
    fn render_agent_tabstrip_item(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = self.accent();
        let vertical = settings::get(cx).work_tabs_position == "left";
        let is_active = self.active_session().agent_active;
        div()
            .id("editor-tab-agent")
            .flex()
            .flex_col()
            .when(!vertical, |tab| tab.h_full())
            .when(vertical, |tab| {
                tab.h(px(TABSTRIP_HEIGHT)).w_full().flex_none()
            })
            .border_r_1()
            .border_color(theme.border)
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg1))
            .when(is_active, |element| element.bg(theme.bg1))
            .child(
                div()
                    .h(px(2.))
                    .w_full()
                    .bg(if is_active { accent } else { theme.bg0 }),
            )
            // The permanent Agents tab is icon-only; its name goes in a tooltip to keep the tab row
            // narrow. GPUI SVGs don't inherit the parent's text_color, so pass the color directly
            // (the convention in chrome.rs).
            .child(
                div()
                    .id("editor-tab-agent-icon")
                    .group("editor-tab-agent-icon")
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(10.))
                    .child(
                        svg()
                            .path("icons/sparkles.svg")
                            .size(px(14.))
                            .text_color(if is_active { accent } else { theme.fg2 })
                            .group_hover("editor-tab-agent-icon", |style| {
                                style.text_color(theme.fg0)
                            }),
                    )
                    .tooltip(Tooltip::text(i18n::t!("tabs.agents"), theme.clone())),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    // Prevent propagation to the parent (e.g. Chat's artifact area) so it doesn't
                    // clear agent_active.
                    cx.stop_propagation();
                    this.activate_agent_tab(window, cx);
                }),
            )
    }

    /// Main pane's tab row (permanent Agents tab + all file tabs; click to switch, × to close,
    /// Chrome-style drag reordering, dirty dot, git color passthrough). M10 multiple tabs.
    /// Same approach as `agent_panel::render_thread_tabs`.
    pub(crate) fn render_main_tabstrip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let vertical = settings::get(cx).work_tabs_position == "left";
        let accent = self.accent();
        let active_tab = self.active_session().editor_area.active_tab;
        // Only file tabs scroll. The permanent Agents tab stays fixed at the head of the row so it
        // cannot be scrolled out of view when many files are open (2026-12-13).
        let file_tabs = div()
            .id("editor-tabstrip-files")
            .flex()
            .items_stretch()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(!vertical, |tabs| tabs.overflow_x_scroll())
            .when(vertical, |tabs| {
                tabs.flex_col().w_full().overflow_y_scroll()
            })
            .children(self.active_session().editor_area.tabs.iter().enumerate().map(|(index, tab)| {
                let is_active = index == active_tab;
                let name = if tab.is_review() {
                    i18n::t!("review.tab_title")
                } else if tab.is_terminal() {
                    self.terminal_tab_label(index, cx)
                } else {
                    tab.path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| i18n::t!("tabs.untitled"))
                };
                let dirty = tab.is_dirty(cx);
                let pinned = tab.pinned;
                let preview = tab.preview;
                // Color the tab name by git status too (same color passthrough as the tree).
                let status = self.active_session().repository.status.get(&tab.path).copied();
                let name_color = status
                    .map(|status| Self::git_tint(&theme, status))
                    .unwrap_or(theme.fg0);
                let drop_highlight = theme.bg2;
                let drag_name = SharedString::from(name.clone());
                let drag_theme = theme.clone();
                div()
                    .id(("editor-tab", index))
                    .flex()
                    .flex_col()
                    .when(!vertical, |tab| tab.h_full())
                    .when(vertical, |tab| {
                        tab.h(px(TABSTRIP_HEIGHT)).w_full().flex_none()
                    })
                    .border_r_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    // Zed-style instant hover. Active is always bg1. The id guarantees hover
                    // redraws.
                    .hover(|style| style.bg(theme.bg1))
                    .when(is_active, |element| element.bg(theme.bg1))
                    // Active tab's top line = project color (UI-SPEC §5)
                    .child(
                        div()
                            .h(px(2.))
                            .w_full()
                            .bg(if is_active { accent } else { theme.bg0 }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .px(px(14.))
                            .text_size(px(12.))
                            .text_color(if is_active { theme.fg0 } else { theme.fg1 })
                            .when(dirty, |element| {
                                element.child(div().size(px(7.)).rounded(px(3.5)).bg(theme.warn))
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_color(name_color)
                                    // Preview tabs are italic (replaced on the next single click, O26).
                                    .when(preview, |name| name.italic())
                                    .child(SharedString::from(name)),
                            )
                            .when(!pinned, |row| {
                                row.child(
                                    div()
                                        .id(("close-tab", index))
                                        .flex_none()
                                        .px(px(3.))
                                        .rounded(px(4.))
                                        .text_color(theme.fg2)
                                        .cursor_pointer()
                                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg2))
                                        .child("×")
                                        .tooltip(Tooltip::text(
                                            i18n::t!("tabs.close_tip", "key" => keymap_core::keystroke_label("cmd-w")),
                                            theme.clone(),
                                        ))
                                        // Don't let an × click propagate to tab switching.
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.close_tab_at(index, window, cx);
                                            }),
                                        ),
                                )
                            })
                            // Pinning (O26): a pin replaces the ×; pressing it unpins.
                            .when(pinned, |row| {
                                row.child(
                                    div()
                                        .id(("unpin-tab", index))
                                        .flex_none()
                                        .p(px(3.))
                                        .rounded(px(4.))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(theme.bg2))
                                        .child(
                                            svg()
                                                .path("icons/pin.svg")
                                                .size(px(11.))
                                                .text_color(theme.fg2),
                                        )
                                        .tooltip(Tooltip::text(
                                            i18n::t!("tabs.unpin_tip", "key" => keymap_core::keystroke_label("cmd-k shift-enter")),
                                            theme.clone(),
                                        ))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _window, cx| {
                                                cx.stop_propagation();
                                                this.toggle_tab_pin(index, cx);
                                            }),
                                        ),
                                )
                            }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.select_surface(SurfaceSelection::Editor); // editor touched → target ⌘W at tabs
                            this.chrome.show_settings = false; // pressing a tab closes settings home
                            if event.click_count == 2 {
                                // Double-click = turn a preview into a normal tab (O26). Terminal
                                // tabs are renamed just like in the bottom dock (O24).
                                match this.active_session_mut().editor_area.tabs.get(index).and_then(EditorTab::terminal) {
                                    Some((terminal, _)) => {
                                        let terminal = terminal.clone();
                                        this.start_terminal_rename(terminal, cx);
                                    }
                                    None => this.keep_preview_tab(index, cx),
                                }
                            }
                            this.select_tab(index, window, cx);
                        }),
                    )
                    // Right-click = tab menu (Reveal in Finder / Copy Path / close actions).
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            this.open_tab_menu(index, event.position, cx);
                        }),
                    )
                    // Chrome-style drag reorder: grab a tab and drop it on another to swap order.
                    .on_drag(
                        DraggedEditorTab {
                            index,
                            name: drag_name,
                            theme: drag_theme,
                        },
                        |dragged, _offset, _window, cx| cx.new(|_| dragged.clone()),
                    )
                    .drag_over::<DraggedEditorTab>(move |style, _dragged, _window, _cx| {
                        style.bg(drop_highlight)
                    })
                    .on_drop(
                        cx.listener(move |this, dragged: &DraggedEditorTab, _window, cx| {
                            this.move_tab(dragged.index, index, cx);
                        }),
                    )
            }))
            // Fill the rest of the row (vertical: the remaining height) so the strip still
            // reaches the far edge.
            .child(div().flex_1());

        div()
            .id("editor-tabstrip")
            .flex()
            .items_stretch()
            .when(!vertical, |tabs| tabs.h(px(TABSTRIP_HEIGHT)).min_w_0())
            .when(vertical, |tabs| tabs.flex_col().w(px(190.)).h_full())
            .flex_none()
            .bg(theme.bg0)
            .border_b_1()
            .border_color(theme.border)
            // Permanent Agents tab: fixed first, outside the scrolling file-tab area.
            .child(self.render_agent_tabstrip_item(cx))
            .child(file_tabs)
    }

    /// Open the tab menu (right-click). **Does not change the active tab** (as in VSCode, so you can
    /// close another tab while keeping the file you're viewing). The menu target stays the tab that
    /// was right-clicked.
    pub(crate) fn open_tab_menu(
        &mut self,
        index: usize,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        // A diff-review tab is not a file (Reveal in Finder / Copy Path are meaningless).
        if self
            .active_session_mut()
            .editor_area
            .tabs
            .get(index)
            .is_none_or(EditorTab::is_review)
        {
            return;
        }
        self.overlays.tab_menu = Some(TabMenuState { index, position });
        cx.notify();
    }

    pub(crate) fn close_tab_menu(&mut self, cx: &mut Context<Self>) {
        if self.overlays.tab_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Copy a tab's path to the clipboard (`relative=true` means relative to the project root).
    pub(crate) fn copy_tab_path(&mut self, path: &Path, relative: bool, cx: &mut Context<Self>) {
        let text = if relative {
            self.active_slot()
                .and_then(|slot| path.strip_prefix(slot.worktree.root()).ok())
                .unwrap_or(path)
                .display()
                .to_string()
        } else {
            path.display().to_string()
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.close_tab_menu(cx);
    }

    /// Editor tab's right-click menu (UI-SPEC §5). Same approach and wording as the Explorer menu.
    /// OS integration (Reveal in Finder / default app) is only for local projects.
    pub(crate) fn render_tab_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.overlays.tab_menu.as_ref()?;
        let index = menu.index;
        let position = menu.position;
        let path = self
            .active_session()
            .editor_area
            .tabs
            .get(index)?
            .path
            .clone();
        let tab_count = self.active_session().editor_area.tabs.len();
        let (bg2, bg3, border, fg0, fg1) = (
            self.theme.bg2,
            self.theme.bg3,
            self.theme.border,
            self.theme.fg0,
            self.theme.fg1,
        );
        let item = move |id: &'static str, label: String| {
            div()
                .id(id)
                .flex()
                .items_center()
                .px(px(9.))
                .py(px(5.))
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(fg1)
                .cursor_pointer()
                .hover(move |style| style.bg(bg3).text_color(fg0))
                .child(label)
        };
        let separator = move || div().h(px(1.)).bg(border).my(px(3.));

        let mut menu_box = div()
            .absolute()
            .left(position.x)
            .top(position.y)
            .w(px(210.))
            .bg(bg2)
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .p(px(4.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))]);

        // Terminal tabs (O24): replace file actions with "Rename / Move to Bottom Dock".
        let terminal = self
            .active_session()
            .editor_area
            .tabs
            .get(index)?
            .terminal()
            .map(|(terminal, _)| terminal.clone());
        if let Some(terminal) = &terminal {
            let renamed = terminal.clone();
            menu_box = menu_box
                .child(
                    item(
                        "tab-ctx-terminal-rename",
                        i18n::t!("tabs.ctx_terminal_rename"),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.close_tab_menu(cx);
                            this.start_terminal_rename(renamed.clone(), cx);
                        }),
                    ),
                )
                .child(
                    item(
                        "tab-ctx-terminal-dock",
                        i18n::t!("tabs.ctx_terminal_to_dock"),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.close_tab_menu(cx);
                            this.move_terminal_tab_to_dock(index, window, cx);
                        }),
                    ),
                )
                .child(separator());
        }
        // File tabs only (a terminal tab's key is not a file path).
        let file_backed = terminal.is_none();
        let is_local = file_backed && (self.active_slot().is_some() || self.chat_mode());
        if is_local {
            let reveal_path = path.clone();
            menu_box = menu_box.child(
                item("tab-ctx-reveal", i18n::t!("explorer.ctx_reveal")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        if let Err(error) = project::reveal_in_finder_local(&reveal_path) {
                            eprintln!("could not reveal in Finder: {error:#}");
                        }
                        this.close_tab_menu(cx);
                    }),
                ),
            );
            let open_path = path.clone();
            menu_box = menu_box.child(
                item(
                    "tab-ctx-open-default",
                    i18n::t!("explorer.ctx_open_default"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        if let Err(error) = project::open_with_default_app_local(&open_path) {
                            eprintln!("could not open with default app: {error:#}");
                        }
                        this.close_tab_menu(cx);
                    }),
                ),
            );
            menu_box = menu_box.child(separator());
        }
        // Take a Chat artifact into the project we came back to (`docs/CHAT.md` §3.3).
        if let Some((project_name, project_root)) = self.chat_copy_target().filter(|_| file_backed)
        {
            let source = path.clone();
            menu_box = menu_box
                .child(
                    item(
                        "tab-ctx-copy-to-project",
                        i18n::t!("chat.copy_to_project", "project" => project_name.as_ref()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.close_tab_menu(cx);
                            this.copy_to_project(&source, &project_root, cx);
                        }),
                    ),
                )
                .child(separator());
        }
        if file_backed {
            let copy_path = path.clone();
            menu_box = menu_box.child(
                item("tab-ctx-copy-path", i18n::t!("explorer.ctx_copy_path")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.copy_tab_path(&copy_path, false, cx)
                    }),
                ),
            );
            let relative_path = path.clone();
            menu_box = menu_box.child(
                item("tab-ctx-copy-relative", i18n::t!("tabs.ctx_copy_relative")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.copy_tab_path(&relative_path, true, cx)
                    }),
                ),
            );
            menu_box = menu_box.child(separator());
        }
        // Pin / unpin (O26). Don't show it for transient tabs (diff, change review), which aren't
        // saved in the window session.
        if let Some(tab) = self
            .active_session()
            .editor_area
            .tabs
            .get(index)
            .filter(|tab| !tab.transient)
        {
            let label = if tab.pinned {
                i18n::t!("tabs.ctx_unpin")
            } else {
                i18n::t!("tabs.ctx_pin")
            };
            menu_box = menu_box.child(item("tab-ctx-pin", label).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    this.close_tab_menu(cx);
                    this.toggle_tab_pin(index, cx);
                }),
            ));
        }
        menu_box = menu_box.child(
            item("tab-ctx-close", i18n::t!("tabs.ctx_close")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.close_tab_menu(cx);
                    this.close_tab_at(index, window, cx);
                }),
            ),
        );
        if tab_count > 1 {
            menu_box = menu_box.child(
                item("tab-ctx-close-others", i18n::t!("tabs.ctx_close_others")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.close_tab_menu(cx);
                        this.close_other_tabs(index, window, cx);
                    }),
                ),
            );
        }
        if index + 1 < tab_count {
            menu_box = menu_box.child(
                item("tab-ctx-close-right", i18n::t!("tabs.ctx_close_right")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.close_tab_menu(cx);
                        this.close_tabs_to_right(index, window, cx);
                    }),
                ),
            );
        }
        // Close all (keep unsaved tabs, same as ⌘K ⌘W, O26).
        menu_box = menu_box.child(
            item("tab-ctx-close-all", i18n::t!("tabs.ctx_close_all")).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_tab_menu(cx);
                    this.close_saved_tabs(window, cx);
                }),
            ),
        );

        // Transparent backdrop (clicking outside closes it).
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.close_tab_menu(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _window, cx| this.close_tab_menu(cx)),
                )
                .child(menu_box)
                .into_any_element(),
        )
    }

    /// Right split pane's tab row (a single comparison view; × = close the split).
    pub(crate) fn render_split_tabstrip(
        &self,
        editor: &Entity<EditorView>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = self.accent();
        let name = editor
            .read(cx)
            .buffer()
            .path()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| i18n::t!("tabs.untitled"));
        let dirty = editor.read(cx).buffer().is_dirty();
        div()
            .flex()
            .items_stretch()
            .h(px(TABSTRIP_HEIGHT))
            .flex_none()
            .bg(theme.bg0)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("split-tab")
                    .flex()
                    .flex_col()
                    .h_full()
                    .border_r_1()
                    .border_color(theme.border)
                    .bg(theme.bg1)
                    .child(div().h(px(2.)).w_full().bg(accent))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .px(px(14.))
                            .text_size(px(12.))
                            .text_color(theme.fg0)
                            .when(dirty, |element| {
                                element.child(div().size(px(7.)).rounded(px(3.5)).bg(theme.warn))
                            })
                            .child(SharedString::from(name))
                            .child(
                                div()
                                    .id("close-split")
                                    .flex_none()
                                    .px(px(3.))
                                    .rounded(px(4.))
                                    .text_color(theme.fg2)
                                    .cursor_pointer()
                                    .hover(|style| style.text_color(theme.fg0).bg(theme.bg2))
                                    .child("×")
                                    .tooltip(Tooltip::text(
                                        i18n::t!("tabs.close_split_tip", "key" => keymap_core::keystroke_label("cmd-\\")),
                                        theme.clone(),
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.close_split(window, cx)
                                        }),
                                    ),
                            ),
                    ),
            )
            .child(div().flex_1())
    }

    pub(crate) fn render_breadcrumb(
        &self,
        editor: &Entity<EditorView>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        let path = editor.read(cx).buffer().path().map(Path::to_path_buf);
        let root = self
            .active_slot()
            .map(|slot| slot.worktree.root().to_path_buf());
        let crumbs = breadcrumb_text(root.as_deref(), path.as_deref());
        // For Markdown and CSV / TSV (tables, O29), add a preview toggle on the right (so ⌘⇧V is
        // discoverable).
        let previewable = editor.read(cx).has_text_preview();
        let markdown_toggle = path.as_deref().filter(|_| previewable).map(|_| {
            let on = editor.read(cx).rendered_markdown();
            let label = if on {
                i18n::t!("breadcrumb.md_source")
            } else {
                i18n::t!("breadcrumb.md_preview")
            };
            let editor = editor.clone();
            div()
                .id("md-preview-toggle")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .h(px(19.))
                .px(px(7.))
                .rounded(px(5.))
                .cursor_pointer()
                .when(on, |element| element.bg(theme.bg2).text_color(theme.fg0))
                .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                // GPUI SVGs don't inherit the parent's text_color, so always pass the color directly.
                .child(
                    svg()
                        .path("icons/eye.svg")
                        .size(px(12.))
                        .flex_none()
                        .text_color(if on { theme.fg0 } else { theme.fg2 }),
                )
                .child(div().text_size(px(10.5)).child(label))
                .tooltip(Tooltip::text(
                    i18n::t!("breadcrumb.md_preview_tip", "key" => keymap_core::keystroke_label("cmd-shift-v")),
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_this, _, _window, cx| {
                        cx.stop_propagation();
                        editor.update(cx, |editor, cx| {
                            let next = !editor.rendered_markdown();
                            editor.set_rendered_markdown(next, cx);
                        });
                    }),
                )
        });
        // ⌘K V: put a formatted preview next to the text (Markdown only, O29).
        let side_toggle = path
            .as_deref()
            .filter(|path| lang::language_for_path(path) == Some(lang::LanguageId::Markdown))
            .map(|_| {
                let on = editor.read(cx).side_preview();
                let editor = editor.clone();
                div()
                    .id("md-side-preview-toggle")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(19.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(on, |element| element.bg(theme.bg2))
                    .hover(|style| style.bg(theme.bg2))
                    .child(
                        svg()
                            .path("icons/columns-2.svg")
                            .size(px(12.))
                            .flex_none()
                            .text_color(if on { theme.fg0 } else { theme.fg2 }),
                    )
                    .tooltip(Tooltip::text(
                        i18n::t!(
                            "breadcrumb.md_side_preview_tip",
                            "key" => keymap_core::keystroke_label_in("Editor", "cmd-k v")
                        ),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_this, _, _window, cx| {
                            cx.stop_propagation();
                            editor.update(cx, |editor, cx| {
                                let next = !editor.side_preview();
                                editor.set_side_preview(next, cx);
                            });
                        }),
                    )
            });
        div()
            .flex()
            .items_center()
            .h(px(BREADCRUMB_HEIGHT))
            .px(px(14.))
            .flex_none()
            .bg(theme.bg1)
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.fg2)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(SharedString::from(crumbs)),
            )
            .children(markdown_toggle)
            .children(side_toggle)
    }

    /// ⌘F inline search/replace bar (floats at the editor's top right, M10).
    /// Row 1 = [▸/▾] [query] [n/m] [Aa] [.*] [‹] [›] [×]; row 2 (when replace is shown) = [replace
    /// input] [Replace] [Replace All].
    pub(crate) fn render_buffer_search_bar(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let state = self.active_session().editor_area.buffer_search.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent();
        let show_replace = state.show_replace;
        let editing_replace = state.editing_replace && show_replace;

        // n/m counter (regex errors are shown here in red).
        let (counter, counter_color) = if let Some(error) = &state.error {
            (error.clone(), theme.err)
        } else if state.matches.is_empty() {
            let text = if state.query.is_empty() {
                SharedString::from("")
            } else {
                SharedString::from(i18n::t!("search.no_results"))
            };
            (text, theme.fg2)
        } else {
            let text = format!(
                "{}/{}{}",
                state.current + 1,
                state.matches.len(),
                if state.truncated { "+" } else { "" }
            );
            (SharedString::from(text), theme.fg2)
        };

        // Input fields (query / replace). The active one gets an accent border and a caret bar at
        // the end.
        let field = |id: &'static str, text: &str, placeholder: String, active: bool| {
            let display: SharedString = if text.is_empty() {
                SharedString::from(placeholder)
            } else {
                SharedString::from(text.to_string())
            };
            let text_color = if text.is_empty() {
                theme.fg2
            } else {
                theme.fg0
            };
            div()
                .id(id)
                .flex_1()
                .flex()
                .items_center()
                .h(px(24.))
                .px(px(8.))
                .rounded(px(6.))
                .bg(theme.bg1)
                .border_1()
                .border_color(if active { accent } else { theme.border })
                .overflow_hidden()
                .cursor(CursorStyle::IBeam)
                .text_size(px(12.))
                .text_color(text_color)
                .child(div().overflow_hidden().whitespace_nowrap().child(display))
                .when(active, |element| {
                    element.child(div().flex_none().w(px(1.5)).h(px(14.)).bg(accent))
                })
        };

        // Small square buttons (toggle chips / move between matches / close).
        let chip = |id: &'static str, label: &'static str, active: bool, tip: SharedString| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(22.))
                .rounded(px(5.))
                .text_size(px(11.))
                .text_color(if active { theme.fg0 } else { theme.fg2 })
                .cursor_pointer()
                .when(active, |element| element.bg(accent.alpha(0.16)))
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(label)
                .tooltip(Tooltip::text(tip, theme.clone()))
        };

        // Replace action buttons (Replace / Replace All).
        let action_button = |id: &'static str, label: String, tip: SharedString| {
            div()
                .id(id)
                .flex_none()
                .flex()
                .items_center()
                .h(px(22.))
                .px(px(8.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
                .tooltip(Tooltip::text(tip, theme.clone()))
        };

        let query_row = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                // ▸/▾ = expand/collapse the replace row.
                div()
                    .id("bsearch-toggle-replace")
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(16.))
                    .h(px(24.))
                    .rounded(px(4.))
                    .text_size(px(10.))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(if show_replace { "▾" } else { "▸" })
                    .tooltip(Tooltip::text(
                        i18n::t!("search.toggle_replace", "key" => keymap_core::keystroke_label("cmd-alt-f")),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            if let Some(state) = this.active_session_mut().editor_area.buffer_search.as_mut() {
                                state.show_replace = !state.show_replace;
                                if !state.show_replace {
                                    state.editing_replace = false;
                                }
                            }
                            cx.notify();
                        }),
                    ),
            )
            .child(
                field(
                    "bsearch-query",
                    &state.query,
                    i18n::t!("search.find_placeholder"),
                    !editing_replace,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        if let Some(state) = this.active_session_mut().editor_area.buffer_search.as_mut() {
                            state.editing_replace = false;
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(px(150.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(counter_color)
                    .child(counter),
            )
            .child(
                chip(
                    "bsearch-case",
                    "Aa",
                    state.case_sensitive,
                    SharedString::from(i18n::t!("search.case_sensitive")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.toggle_buffer_search_case(cx)),
                ),
            )
            .child(
                chip(
                    "bsearch-regex",
                    ".*",
                    state.is_regex,
                    SharedString::from(i18n::t!("search.use_regex")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.toggle_buffer_search_regex(cx)),
                ),
            )
            .child(
                chip(
                    "bsearch-prev",
                    "‹",
                    false,
                    SharedString::from(i18n::t!("search.previous", "key" => keymap_core::keystroke_label("shift-enter"))),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.step_buffer_match(-1, cx)),
                ),
            )
            .child(
                chip(
                    "bsearch-next",
                    "›",
                    false,
                    SharedString::from(i18n::t!("search.next")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.step_buffer_match(1, cx)),
                ),
            )
            .child(
                chip(
                    "bsearch-close",
                    "×",
                    false,
                    SharedString::from(i18n::t!("search.close")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_buffer_search(false, window, cx)),
                ),
            );

        let replace_row = show_replace.then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(div().flex_none().w(px(16.)))
                .child(
                    field(
                        "bsearch-replace",
                        &state.replace,
                        i18n::t!("search.replace_placeholder"),
                        editing_replace,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            if let Some(state) = this.active_session_mut().editor_area.buffer_search.as_mut() {
                                state.editing_replace = true;
                            }
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    action_button(
                        "bsearch-replace-one",
                        i18n::t!("search.replace_one"),
                        SharedString::from(i18n::t!("search.replace_one_tip")),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| this.replace_current_buffer_match(cx)),
                    ),
                )
                .child(
                    action_button(
                        "bsearch-replace-all",
                        i18n::t!("search.replace_all"),
                        SharedString::from(i18n::t!("search.replace_all_tip", "key" => keymap_core::keystroke_label("cmd-enter"))),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| this.replace_all_buffer_matches(cx)),
                    ),
                )
        });

        let focus = state.focus.clone();
        Some(
            div()
                .id("buffer-search-bar")
                .absolute()
                .top(px(8.))
                .right(px(14.))
                .w(px(460.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(6.))
                .bg(theme.bg2)
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border)
                .shadow(vec![gpui::BoxShadow::new(
                    px(0.),
                    px(6.),
                    gpui::hsla(0., 0., 0., 0.35),
                )
                .blur_radius(px(18.))])
                .track_focus(&focus)
                .on_key_down(cx.listener(Self::on_buffer_search_key_down))
                // Don't pass bar clicks to the editor, and restore focus (so ⌘W also targets the
                // editor).
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.select_surface(SurfaceSelection::Editor);
                        if let Some(state) =
                            this.active_session_mut().editor_area.buffer_search.as_ref()
                        {
                            let focus = state.focus.clone();
                            window.focus(&focus, cx);
                        }
                    }),
                )
                .child(query_row)
                .children(replace_row)
                .into_any_element(),
        )
    }

    /// Main pane (permanent Agents tab + tab row + active tab's breadcrumbs + body).
    /// The ⌘F bar floats at the body's top right. The body is replaced by the selected tab's
    /// contents. If the Agents tab is selected, draw the Agent panel here instead of in the right
    /// dock (in Chat mode the conversation itself is central, so don't draw it twice).
    /// Breadcrumbs (cursor position) are for the editor only.
    pub(crate) fn render_main_pane(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let agent_tab_active = self.active_session().agent_active && !self.chat_mode();
        let active = self
            .active_session()
            .editor_area
            .tabs
            .get(self.active_session().editor_area.active_tab)
            .map(|tab| (tab.editor().cloned(), tab.content_element()));
        if !agent_tab_active && active.is_none() {
            return div().flex_1().into_any_element();
        }
        let (editor, content) = active.unwrap_or((None, div().into_any_element()));
        let (editor, content) = if agent_tab_active {
            // While the Agents tab is selected, also hide file breadcrumbs (the editor is hidden).
            (None, self.render_agent_tab(cx).into_any_element())
        } else {
            (editor, content)
        };
        div()
            .flex_1()
            .flex()
            .when(settings::get(cx).work_tabs_position != "left", |pane| {
                pane.flex_col()
            })
            .min_h_0()
            .min_w_0()
            // Drop from Finder (O29): an image onto Markdown inserts a link; anything else opens in
            // a tab.
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let position = Some(window.mouse_position());
                this.drop_paths_on_editor(paths.paths().to_vec(), None, position, window, cx)
            }))
            // ⌘W / ⌘T / ⌘\ inside a terminal tab in the editor area (O24). Terminals in the bottom
            // dock are handled by the dock. If we don't handle them here, they fall through to the
            // next binding (global ⌘W etc.) and affect something else, such as closing an AI thread.
            .on_action(
                cx.listener(|this, _: &terminal_view::actions::CloseTab, window, cx| {
                    this.close_active_editor(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &terminal_view::actions::NewTab, window, cx| {
                    this.new_terminal_tab(&NewTerminalTab, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &terminal_view::actions::Split, _window, cx| {
                    this.explain_terminal_tab_split(cx)
                }),
            )
            .child(self.render_main_tabstrip(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .children(
                        editor
                            .as_ref()
                            .map(|editor| self.render_breadcrumb(editor, cx)),
                    )
                    .children(self.render_external_change_bar(cx))
                    .children(self.render_conflict_bar(cx))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .relative()
                            .child(content)
                            .children(self.render_buffer_search_bar(cx))
                            // Drag a tab right → line it up on the right (O24, C03). Show the target
                            // only while dragging (the kind is checked on drop; the background
                            // changes only for editor tabs).
                            .when(cx.has_active_drag(), |area| {
                                area.child(self.render_split_drop_zone(cx))
                            }),
                    ),
            )
            .into_any_element()
    }

    /// Drop target for the right 35% of the main pane (only while dragging a tab). Dropping an
    /// editor tab there lines it up on the right.
    fn render_split_drop_zone(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let highlight = self.theme.bg2.alpha(0.85);
        let border = self.theme.border;
        div()
            .id("split-drop-zone")
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .w(gpui::relative(0.35))
            .drag_over::<DraggedEditorTab>(move |style, _dragged, _window, _cx| {
                style.bg(highlight).border_l_1().border_color(border)
            })
            .on_drop(cx.listener(|this, dragged: &DraggedEditorTab, window, cx| {
                this.split_dragged_tab(dragged.index, window, cx)
            }))
            .into_any_element()
    }

    /// Right split pane (single tab + breadcrumbs + body).
    pub(crate) fn render_split_pane(
        &self,
        editor: &Entity<EditorView>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let drop_target = editor.clone();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                let position = Some(window.mouse_position());
                let target = Some(drop_target.clone());
                this.drop_paths_on_editor(paths.paths().to_vec(), target, position, window, cx)
            }))
            .child(self.render_split_tabstrip(editor, cx))
            .child(self.render_breadcrumb(editor, cx))
            .child(
                div().flex_1().overflow_hidden().child(
                    editor
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
            )
            .into_any_element()
    }

    /// Drop celebratory confetti (automatically stops after ~2.2s).
    pub(crate) fn celebrate_confetti(&mut self, cx: &mut Context<Self>) {
        self.chrome.confetti = true;
        cx.notify();
        cx.spawn(async move |workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(2200))
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.chrome.confetti = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Celebratory confetti overlay (colored paper falls across the screen only while `confetti`
    /// is true). Each particle falls with a same-scale `with_animation` (delta² gravity) plus a
    /// trailing fade. Positions are relative, so they don't depend on the window.
    pub(crate) fn render_confetti(&self, _cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.chrome.confetti {
            return None;
        }
        let palette = [
            self.accent(),
            self.theme.ok,
            self.theme.warn,
            self.theme.err,
            project_color(1),
            project_color(3),
            project_color(5),
        ];
        let mut overlay = div().absolute().top_0().left_0().size_full();
        for i in 0..48usize {
            let Some(color) = palette.get(i % palette.len()).copied() else {
                continue;
            };
            let x = (i as f32 * 0.618_034) % 1.0; // scatter horizontally by the golden ratio
            let phase = i as f32;
            let wide = i % 2 == 0;
            let particle = div()
                .absolute()
                .w(px(if wide { 7. } else { 5. }))
                .h(px(if i % 3 == 0 { 10. } else { 6. }))
                .rounded(px(2.))
                .bg(color)
                .with_animation(
                    ("confetti", i),
                    Animation::new(std::time::Duration::from_millis(1900)),
                    move |element, delta| {
                        // Vary fall speed and starting height per particle (deterministic pseudo-
                        // random) so they scatter instead of forming a band.
                        let speed = 0.65 + ((i * 37) % 100) as f32 / 100.0 * 0.7; // 0.65..1.35
                        let start_y = -0.2 - ((i * 53) % 100) as f32 / 100.0 * 0.25;
                        let t = (delta * speed).min(1.0);
                        let fall = start_y + (1.25 - start_y) * t * t; // top to bottom (accelerating)
                        let sway = (t * 9.0 + phase).sin() * 0.03; // side-to-side sway
                        let opacity = (1.0 - ((t - 0.8) / 0.2).max(0.0)).clamp(0.0, 1.0);
                        element
                            .left(gpui::relative((x + sway).clamp(0.0, 1.0)))
                            .top(gpui::relative(fall))
                            .opacity(opacity)
                    },
                );
            overlay = overlay.child(particle);
        }
        Some(overlay.into_any_element())
    }

    /// Run a given command in a new terminal tab, then drop to the login shell when it finishes
    /// (for login / installation). Authentication for each CLI is assumed to be local, so run in a
    /// **local shell**. The tab name is `title` (e.g. "Install Codex"); inside it also show
    /// "▶ Running" followed by a one-line success/failure message (previously the tab name was the
    /// exe path, so you couldn't tell what ran or whether it finished, #69).
    pub(crate) fn open_command_terminal(
        &mut self,
        command: &str,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = self
            .active_slot()
            .map(|slot| slot.worktree.root().to_path_buf());
        let notes = host::CommandNotes {
            start: i18n::t!("terminal.command_start", "command" => command),
            success: i18n::t!("terminal.command_success"),
            failure: i18n::t!("terminal.command_failure"),
        };
        // Windows has no `/bin/sh` (#69: all install/login buttons failed).
        let shell = Some(host::command_then_shell(command, Some(&notes)));
        let title = (!title.is_empty()).then(|| title.to_string());
        self.chrome.show_bottom = true;
        self.active_session_mut()
            .terminal_dock
            .update(cx, |dock, cx| {
                dock.open_command(TerminalLaunch { cwd, shell }, title, window, cx)
            });
        cx.notify();
    }

    pub(crate) fn render_center(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let content = if self.chrome.show_settings {
            // Settings home (opened/closed with the rail's ⚙). First section = Agents.
            let view = self.chrome.settings_view.clone();
            let accent = self.accent();
            // Current folder to show in step ③ of onboarding.
            let folder = self
                .active_slot()
                .map(|slot| slot.worktree.root().to_path_buf());
            view.update(cx, |view, _| {
                view.set_visuals(self.theme.clone(), self.theme_base.clone(), accent);
                view.set_onboarding_folder(folder);
            });
            let body = div().flex_1().min_h_0().child(view);
            // If the permanent Agents tab is selected, show the tab row even with zero files.
            if self.active_session().editor_area.tabs.is_empty()
                && !self.active_session().agent_active
            {
                body.into_any_element()
            } else {
                // Even when settings open, **keep the open file tabs** (pressing a tab dismisses
                // settings and returns to that file). Previously the center was wholly replaced by
                // settings, giving the impression that files vanished on open (UX fix).
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .min_w_0()
                    .child(self.render_main_tabstrip(cx))
                    .child(body)
                    .into_any_element()
            }
        } else if self.active_session().editor_area.tabs.is_empty()
            && !self.active_session().agent_active
        {
            // First-launch onboarding (M13): the first four steps with key badges, so a user can
            // get started in ten minutes. While the permanent Agents tab is selected, show the tab
            // row + Agent panel instead of onboarding.
            let hint = |key: String, text: String| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        // **Don't fix the width**. It was w(52px) to fit mac's `⌘⇧A` (3 chars), but
                        // Windows' `Ctrl+Shift+A` (12 chars) overflowed the frame (found on real
                        // hardware, 2026-08-22). We want a *minimum* width, not a fixed width.
                        div()
                            .min_w(px(52.))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(10.5))
                            .text_color(theme.fg1)
                            .child(SharedString::from(key)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(text)),
                    )
            };
            div()
                .flex_1()
                .flex()
                .flex_col()
                // Open files dropped from Finder even when there are no tabs (O29).
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.drop_paths_on_editor(paths.paths().to_vec(), None, None, window, cx)
                }))
                // The permanent Agents tab is in the tab row from the very first item (A1). Show it
                // even when there are no files.
                .child(self.render_main_tabstrip(cx))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(15.))
                                .text_color(theme.fg1)
                                .pb(px(6.))
                                .child(SharedString::from(i18n::t!("welcome.title"))),
                        )
                        // Key labels are **platform-specific** (`⌘O` ↔ `Ctrl+O`). Hardcoding the
                        // symbol shows mac symbols on Windows / Linux (found on real hardware,
                        // 2026-08-22). The notation branch is centralized in keymap_core, so just
                        // pass through here (§D4).
                        .child(hint(
                            keymap_core::keystroke_label("cmd-o"),
                            i18n::t!("welcome.open_project"),
                        ))
                        .child(hint(
                            keymap_core::keystroke_label("cmd-p"),
                            i18n::t!("welcome.open_file"),
                        ))
                        .child(hint(
                            keymap_core::keystroke_label("cmd-shift-a"),
                            i18n::t!("welcome.new_thread"),
                        ))
                        .child(hint(
                            keymap_core::keystroke_label("cmd-shift-p"),
                            i18n::t!("welcome.palette"),
                        )),
                )
                .into_any_element()
        } else {
            let mut panes = div()
                .flex_1()
                .flex()
                .min_h_0()
                .child(self.render_main_pane(cx));
            // Right split pane (if present: divider + second item).
            if let Some(split) = self.active_session().editor_area.split_editor.clone() {
                panes = panes
                    .child(div().w(px(1.)).flex_none().bg(theme.border))
                    .child(self.render_split_pane(&split, cx));
            }
            panes.into_any_element()
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_w_0()
            .bg(theme.bg1)
            // Editor side touched → target ⌘W at editor tabs (lower the Agent priority).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, _cx| this.select_surface(SurfaceSelection::Editor)),
            )
            .children(self.render_hot_exit_bar(cx))
            .child(content)
            // Stack the bottom dock (terminal) below the editor column (it doesn't overlap the side
            // dock).
            .when(self.chrome.show_bottom, |element| {
                element.child(self.render_bottom_dock(cx))
            })
    }

    /// Center column in AI full-screen mode (revised 2026-08-08). Simply **put the Agent panel in
    /// the center instead of the editor**; the bottom dock (terminal) is stacked below the column
    /// just like in `render_center` (it stays if running, per user request). The caller
    /// (`Workspace::render`) decides how to handle the left and right docks based on their own
    /// on/off state.
    pub(crate) fn render_agent_full_center(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_w_0()
            .bg(theme.bg1)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    // Agent surface touched → restore ⌘W etc. targeting to the Agent (same rule as
                    // the docked `render_agent_dock`: a click can restore agent_active that was
                    // dropped by touching the left dock during full screen).
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, _cx| {
                            this.select_surface(SurfaceSelection::Agent)
                        }),
                    )
                    .child(
                        self.active_session()
                            .agent_panel
                            .clone()
                            .cached(StyleRefinement::default().flex().flex_col().size_full()),
                    ),
            )
            .when(self.chrome.show_bottom, |element| {
                element.child(self.render_bottom_dock(cx))
            })
    }

    /// Solo bottom dock (terminal). Shares `bottom_height` with the fleet's lower row via a drag on
    /// its top edge (2026-07-27; previously a fixed 240px in TerminalDock and could not be resized).
    pub(crate) fn render_bottom_dock(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .h(px(self.chrome.bottom_height))
            .flex()
            .flex_col()
            .child(self.render_bottom_resize_handle(cx))
            .child(
                self.active_session()
                    .terminal_dock
                    .clone()
                    .cached(StyleRefinement::default().flex().flex_col().size_full()),
            )
    }

    pub(crate) fn render_statusbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        // Whisper of the project color (shared with the titlebar, see `frame_tint`). Chat stays
        // colorless.
        let tint = self.frame_tint();
        let branch = self.active_slot().and_then(|slot| slot.branch.clone());
        let change_count = self.active_session().repository.status.len();
        let (cursor, language) = match self.active_editor() {
            Some(editor) => {
                let view = editor.read(cx);
                let (row, column) = view.cursor_display();
                (Some(format!("{row}:{column}")), view.language_label())
            }
            None => (None, None),
        };

        let (errors, warnings) = self.active_diagnostic_counts(cx);
        let error_color = if errors > 0 { theme.err } else { theme.fg2 };
        let warning_color = if warnings > 0 { theme.warn } else { theme.fg2 };
        // Whether the terminal is visible (same check as the rail's terminal icon).
        let terminal_open = if self.chrome.fleet_mode {
            self.chrome.fleet_bottom_view == FleetBottomView::Terminal
        } else {
            self.chrome.show_bottom
        };
        // The awaiting-approval signal toggles only on the 1Hz clock; don't share it with the
        // mascot's 5/10fps clock.
        let attention_bright = self.visual_tick.is_multiple_of(2);
        // Items that can be shown/hidden by right-click (O27, `statusbar_hidden` in settings.json).
        // Notifications are always shown.
        let hidden = settings::get(cx).statusbar_hidden.clone();
        let shows = |id: &str| statusbar_items::statusbar_shows(&hidden, id);
        let (show_color, show_branch, show_diagnostics, show_terminal) = (
            shows("color"),
            shows("branch"),
            shows("diagnostics"),
            shows("terminal"),
        );
        let (show_activity, show_usage, show_cursor, show_encoding, show_language) = (
            shows("activity"),
            shows("usage"),
            shows("cursor"),
            shows("encoding"),
            shows("language"),
        );
        let show_tools = shows("tools");
        let branch = branch.filter(|_| show_branch);
        let cursor = cursor.filter(|_| show_cursor);
        let language = language.filter(|_| show_language);
        // Fleet's Σ (FLEET §5.6): total tokens of the sidebar's task rows and the Captain bar.
        // Shown/hidden together with the agent status (the central rollup). Hidden when zero.
        let fleet_tokens = (self.chrome.fleet_mode && show_activity)
            .then(|| self.fleet_tokens_total(cx))
            .filter(|total| *total > 0);
        let left = div()
            .flex()
            .items_center()
            .gap_3()
            // Project color swatch (change color from the footer, M13). Always shows the current
            // window color; clicking opens the color picker (same path as ⌘K⌘C).
            .when(show_color, |element| {
                element.child(
                    div()
                        .id("statusbar-project-color")
                        .size(px(11.))
                        .rounded_full()
                        .bg(self.accent())
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|style| style.border_color(theme.fg2))
                        .tooltip(Tooltip::text(i18n::t!("cmd.project_color"), theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                // Open the picker right above the click position (opened from the
                                // footer, so don't jump to the top left).
                                let anchor =
                                    gpui::point(event.position.x, event.position.y - px(176.));
                                this.open_color_picker(
                                    this.project_sessions.active,
                                    anchor,
                                    window,
                                    cx,
                                )
                            }),
                        ),
                )
            })
            // ⎇ branch + changed-file count badge. Click to toggle the git panel (source control).
            .when_some(branch, |element, branch| {
                let label = if change_count > 0 {
                    format!("⎇ {branch}  ●{change_count}")
                } else {
                    format!("⎇ {branch}")
                };
                element.child(
                    div()
                        .id("statusbar-branch")
                        .cursor_pointer()
                        .rounded(px(4.))
                        .px(px(4.))
                        .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                        .child(SharedString::from(label))
                        .tooltip(Tooltip::text(i18n::t!("terminal.git_tip", "key" => keymap_core::keystroke_label("ctrl-shift-g")), theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_git_panel(&ToggleGitPanel, window, cx)
                            }),
                        ),
                )
            })
            // Dot for a thread awaiting permission (M12-5, noticeable even in a background window).
            // Click to open the Agent panel.
            .when_some(self.active_session().waiting_thread.clone(), |element, (name, color)| {
                element.child(
                    div()
                        .id("statusbar-waiting-thread")
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .px(px(6.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg2))
                        .child(beacon_dot("waiting-pulse", color, attention_bright))
                        .child(div().text_color(theme.fg1).child(name))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                this.select_surface(SurfaceSelection::Agent);
                                cx.notify();
                            }),
                        ),
                )
            })
            .when(show_diagnostics, |element| {
                element.child(
                    div()
                        .id("statusbar-diagnostics")
                        .flex()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg2))
                        .rounded(px(4.))
                        .px(px(4.))
                        // Diagnostic count. Use Lucide's circle-x / triangle-alert rather than a text
                        // glyph (so font differences don't break the layout).
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.))
                                .text_color(error_color)
                                .child(
                                    svg()
                                        .path("icons/circle-x.svg")
                                        .size(px(12.))
                                        .flex_none()
                                        .text_color(error_color),
                                )
                                .child(format!("{errors}")),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.))
                                .text_color(warning_color)
                                .child(
                                    svg()
                                        .path("icons/triangle-alert.svg")
                                        .size(px(12.))
                                        .flex_none()
                                        .text_color(warning_color),
                                )
                                .child(format!("{warnings}")),
                        )
                        // Click to open the diagnostics list (grouped by file, M11).
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.open_diagnostics_panel(&DiagnosticsPanel, window, cx)
                            }),
                        ),
                )
            })
            // Terminal toggle (so you can go straight to the terminal after viewing diagnostics,
            // per user request). Same `toggle_terminal` as the rail / titlebar dock button / ⌘J.
            // Lights up the surface while open.
            .when(show_terminal, |element| {
                element.child(
                    div()
                        .id("statusbar-terminal")
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(20.))
                        .px(px(5.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(if terminal_open { theme.fg0 } else { theme.fg2 })
                        .when(terminal_open, |element| element.bg(theme.bg3))
                        .hover(|style| style.bg(theme.bg3))
                        .child(
                            svg()
                                .path("icons/square-terminal.svg")
                                .size(px(13.))
                                .flex_none()
                                .text_color(if terminal_open { theme.fg0 } else { theme.fg2 }),
                        )
                        .tooltip(Tooltip::text(i18n::t!("rail.terminal", "key" => keymap_core::keystroke_label("cmd-j")), theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_terminal(&ToggleTerminal, window, cx)
                            }),
                        ),
                )
            });

        let right = div()
            .flex()
            .items_center()
            .gap_3()
            .when_some(fleet_tokens, |element, total| {
                element.child(
                    div()
                        .id("statusbar-fleet-tokens")
                        .child(SharedString::from(i18n::t!(
                            "fleet.tokens_total",
                            "tokens" => agent_panel::human_tokens(total)
                        )))
                        .tooltip(Tooltip::text(
                            i18n::t!("fleet.tokens_total_tip"),
                            theme.clone(),
                        )),
                )
            })
            // Usage (O11): the current thread's agent's "5h 42% · week 18%". Hidden if there is no
            // value.
            .children(show_usage.then(|| self.render_usage_chip(cx)).flatten())
            // Previous-crash notification chip (M13): click to open a bug-report Issue with a log
            // excerpt. Color is theme.warn (same warning color as the ▲ diagnostic, not an identity
            // color).
            .when_some(self.notifications.crash_notice.clone(), |element, _log| {
                element.child(
                    div()
                        .id("crash-chip")
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .text_color(theme.warn)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg2))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.report_crash(cx)),
                        )
                        .child(SharedString::from(i18n::t!("crash.notice"))),
                )
            })
            // Auto-update chip (M13): a new version exists → click to update (progress bar) → click
            // to restart.
            .when_some(self.updater.status.clone(), |element, (info, state)| {
                // (text, click action, progress bar fill)
                let (label, click, progress) = match state {
                    UpdateState::Available => (
                        match &info.action {
                            updater::UpdateAction::InstallDmg { .. } => {
                                i18n::t!("update.available", "version" => info.version.clone())
                            }
                            // On Windows (for now), clicking only opens the Release page, so say
                            // "Get" rather than claiming "Update" (WINDOWS-PORT §W6).
                            updater::UpdateAction::OpenReleasePage { .. } => {
                                i18n::t!("update.get", "version" => info.version.clone())
                            }
                        },
                        Some(UpdateChipClick::Install),
                        None,
                    ),
                    UpdateState::Installing(progress) => (
                        update_progress_label(progress),
                        None,
                        Some(update_progress_fraction(progress)),
                    ),
                    UpdateState::Ready => (
                        i18n::t!("update.restart", "version" => info.version.clone()),
                        Some(UpdateChipClick::Restart),
                        None,
                    ),
                };
                element.child(
                    div()
                        .id("update-chip")
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(2.))
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .text_color(self.accent())
                        .when_some(click, |chip, click| {
                            chip.cursor_pointer()
                                .hover(|style| style.bg(theme.bg2))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| match click {
                                        UpdateChipClick::Install => this.install_update(cx),
                                        UpdateChipClick::Restart => {
                                            this.restart_after_update(window, cx)
                                        }
                                    }),
                                )
                        })
                        .child(SharedString::from(label))
                        // Progress bar: fg1 grows in a 3px groove (bg3). No hue is used (not on the
                        // §1.3 allowlist).
                        .when_some(progress, |chip, fraction| {
                            let track = 96.0_f32;
                            chip.child(
                                div()
                                    .w(px(track))
                                    .h(px(3.))
                                    .rounded(px(2.))
                                    .bg(theme.bg3)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(px(track * fraction.clamp(0.0, 1.0)))
                                            .rounded(px(2.))
                                            .bg(theme.fg1),
                                    ),
                            )
                        }),
                )
            })
            .when_some(cursor, |element, cursor| {
                element.child(SharedString::from(cursor))
            })
            .when(show_encoding, |element| {
                element.child(SharedString::from("UTF-8"))
            })
            .when_some(language, |element, language| element.child(language))
            // Quick tools (centered launcher: Base64, JWT, JSON, regex, cron & co). Visible
            // door into a feature that used to hide behind ⌘. / ⌘'. Same path as the ⌘' key.
            .when(show_tools, |element| {
                element.child(
                    div()
                        .id("statusbar-tools")
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(20.))
                        .px(px(5.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(theme.fg2)
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(
                            svg()
                                .path("icons/wrench.svg")
                                .size(px(13.))
                                .flex_none()
                                .text_color(theme.fg2),
                        )
                        .tooltip(Tooltip::text(
                            i18n::t!(
                                "tools.tip_launcher",
                                "key" => keymap_core::keystroke_label("cmd-'")
                            ),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.open_tools_launcher(window, cx)),
                        ),
                )
            });

        div()
            .flex()
            .items_center()
            .h(px(STATUSBAR_HEIGHT))
            .px_3()
            .flex_none()
            .bg(tint)
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.fg1)
            // Right-click = show/hide items (O27).
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.show_statusbar_menu(event.position, cx)
                }),
            )
            .child(if self.chat_mode() {
                self.render_chat_status(cx).into_any_element()
            } else {
                left.into_any_element()
            })
            // Center = permanent rollup of status (herdr's original shape). Even when hidden, keep
            // the space that separates left and right to opposite ends.
            .child(if show_activity {
                self.render_attention_summary(cx)
            } else {
                div().flex_1().into_any_element()
            })
            .child(right)
    }

    /// Refresh the public ACP registry in the background (if stale; failures are silently ignored).
    ///
    /// Agent versions advance here, so **new adapters arrive without waiting for a mycoder release**.
    /// At startup, read only the cache and start immediately (`registry::load_cached`); the network
    /// catch-up happens here.
    /// **Never touch running threads** — refreshed results apply only to sessions started afterwards.
    /// Obeys the same suppression switches as update checks (screenshots / probes /
    /// `MYCODER_NO_UPDATE_CHECK`).
    ///
    /// Then delete **unused** old adapter versions left in the cache (`sweep_stale_adapters`).
    /// Versions in use by sessions that were running when the upgrade happened are kept during
    /// install cleanup, so they are cleaned up here instead.
    /// Sweeping uses no network, so it runs even when update checks are disabled.
    pub(crate) fn schedule_agent_registry_refresh(&self, cx: &mut Context<Self>) {
        if cfg!(test)
            || std::env::var_os("MYCODER_NO_UPDATE_CHECK").is_some()
            || std::env::var_os("MYCODER_SCREENSHOT").is_some()
        {
            return;
        }
        cx.spawn(async move |_workspace, cx| {
            // Avoid a rush right after startup (same reason as update checks).
            cx.background_executor()
                .timer(std::time::Duration::from_secs(12))
                .await;
            let update_check = cx.update(|cx| settings::get(cx).update_check);
            cx.background_executor()
                .spawn(async move {
                    if update_check {
                        // If fetched within the last hour, do nothing (`refresh_if_stale` decides).
                        acp_client::registry::refresh_if_stale();
                    }
                    acp_client::sweep_stale_adapters();
                })
                .await;
        })
        .detach();
    }

    // ── Menu bar integration (M13: Open Settings / About) ──

    /// ⌘, / the "Settings..." menu. Unlike the rail's ⚙ toggle, this always "opens" (menu semantics).
    pub(crate) fn open_settings_action(
        &mut self,
        _: &OpenSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chrome.show_settings = true;
        self.chrome.show_git = false;
        self.exit_agent_full_screen(cx); // in full screen the center is the Agent, so settings wouldn't show
        self.refresh_settings_view(cx);
        self.focus_settings_view(window, cx);
        cx.notify();
    }

    /// Focus the settings home (when opened). Becomes the target for PageUp / PageDown, ⌃↑ / ⌃↓,
    /// and Home / End (the keymap's `Settings` context).
    pub(crate) fn focus_settings_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.chrome.settings_view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Refresh when opening settings. Include the current project's `.claude/skills` /
    /// `.agents/skills` in the Skills section's list (no project while in Chat mode).
    pub(crate) fn refresh_settings_view(&mut self, cx: &mut Context<Self>) {
        let project = self
            .active_slot()
            .map(|slot| slot.worktree.root().to_path_buf());
        self.chrome.settings_view.update(cx, |view, cx| {
            view.set_skills_project(project);
            view.refresh_availability(cx);
        });
    }

    /// Command palette "Settings: Open settings.json".
    pub(crate) fn open_settings_json_action(
        &mut self,
        _: &OpenSettingsJson,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_user_settings_json(window, cx);
    }

    /// Open the user's settings.json in an editor tab (the shortest path to the "file of truth").
    /// If it doesn't exist, create an empty JSON first. Save propagation is handled by settings'
    /// polling watcher (~1.2s), so simply editing by hand and pressing ⌘S updates every view.
    pub(crate) fn open_user_settings_json(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = settings_core::user_settings_path() else {
            eprintln!("could not resolve the settings.json location");
            return;
        };
        if !path.exists() {
            let created = path
                .parent()
                .map(std::fs::create_dir_all)
                .unwrap_or(Ok(()))
                .and_then(|_| std::fs::write(&path, "{}\n"));
            if let Err(error) = created {
                eprintln!("could not create settings.json: {error:#}");
                return;
            }
        }
        self.open_file(path, window, cx);
    }

    // ── Crash notification + bug reporting (M13: panic hook → log → GitHub Issue) ──

    /// At startup, consume the previous crash's pending marker once and show the chip (background).
    /// During offscreen capture, never consume the user's real marker (only read when
    /// `MYCODER_CRASH_DIR` is set).
    pub(crate) fn check_crash_notice(&mut self, cx: &mut Context<Self>) {
        // Probe for offscreen verification of chip drawing (debug builds only; no real log needed).
        #[cfg(debug_assertions)]
        if std::env::var_os("MYCODER_CRASH_PROBE").is_some() {
            self.notifications.crash_notice = Some(PathBuf::from("/tmp/mycoder-crash-probe.log"));
            cx.notify();
            return;
        }
        if cfg!(test)
            || (std::env::var_os("MYCODER_SCREENSHOT").is_some()
                && std::env::var_os("MYCODER_CRASH_DIR").is_none())
        {
            return;
        }
        cx.spawn(async move |workspace, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { crate::crash::take_pending_crash() })
                .await;
            if let Some(log_path) = found {
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.notifications.crash_notice = Some(log_path);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// On the first launch after an update, show "Updated to v... · What's new ›" (O45, H17). The
    /// version is recorded in `last_version` in the state folder (read/written in the background).
    /// Only once per process (the first window opened).
    pub(crate) fn check_update_notice(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || std::env::var_os("MYCODER_SCREENSHOT").is_some() {
            return;
        }
        let current = env!("CARGO_PKG_VERSION");
        cx.spawn(async move |workspace, cx| {
            let updated = cx
                .background_executor()
                .spawn(async move { crate::updater::take_update_notice(current) })
                .await;
            if updated.is_some() {
                workspace
                    .update(cx, |workspace, cx| {
                        workspace.push_toast(
                            i18n::t!("update.just_updated", "version" => current).into(),
                            workspace.accent(),
                            cx,
                        );
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// Click the crash chip: open a bug-report Issue with a log excerpt and remove the chip.
    pub(crate) fn report_crash(&mut self, cx: &mut Context<Self>) {
        let Some(log_path) = self.notifications.crash_notice.take() else {
            return;
        };
        cx.notify();
        self.open_bug_report(Some(log_path), cx);
    }

    /// ⌘⇧P "Help: Report a Bug": open an Issue pre-filled with environment information.
    pub(crate) fn report_bug_action(
        &mut self,
        _: &ReportBug,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_bug_report(None, cx);
    }

    /// Menu "Help › Open Logs Folder" (O27, H29): open mycoder's logs (`logs/` in the state folder)
    /// in the OS file manager. Depending on how the app was launched the folder may not exist yet,
    /// so create it first if needed.
    pub(crate) fn open_logs_action(
        &mut self,
        _: &OpenLogs,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = paths::logs_dir() else {
            return;
        };
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    std::fs::create_dir_all(&dir)?;
                    crate::crash::open_url(&dir.display().to_string())
                })
                .await;
            if let Err(error) = result {
                // Err = the window closed while waiting.
                workspace
                    .update(cx, |workspace, cx| {
                        let accent = workspace.accent();
                        workspace.push_toast(SharedString::from(format!("{error:#}")), accent, cx);
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// Write a local bug-report file and open it with the OS default application.
    fn open_bug_report(&mut self, crash_log: Option<PathBuf>, cx: &mut Context<Self>) {
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let path = crate::crash::write_bug_report(crash_log.as_deref())?;
                    crate::crash::open_url(&path.display().to_string())
                })
                .await;
            if let Err(error) = result {
                let _ = workspace.update(cx, |workspace, cx| {
                    let accent = workspace.accent();
                    workspace.push_toast(SharedString::from(format!("{error:#}")), accent, cx);
                });
            }
        })
        .detach();
    }

    /// Clicking the statusbar chip branches by the update path ([`updater::UpdateAction`]):
    /// mac = download → signature verification → replacement (background) / Windows = just open the
    /// Release page.
    pub(crate) fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some((info, state)) = self.updater.status.clone() else {
            return;
        };
        if state != UpdateState::Available {
            return;
        }
        let dmg_url = match info.action.clone() {
            updater::UpdateAction::InstallDmg { dmg_url } => dmg_url,
            updater::UpdateAction::OpenReleasePage { html_url } => {
                // Merely opening the page doesn't update anything, so keep the chip in Available
                // (clicking again during download only opens the Release page again, harmless).
                if let Err(error) = crate::crash::open_url(&html_url) {
                    self.push_toast(SharedString::from(format!("{error:#}")), self.accent(), cx);
                }
                return;
            }
        };
        self.updater.status = Some((
            info.clone(),
            UpdateState::Installing(updater::UpdateProgress::Downloading { fraction: None }),
        ));
        cx.notify();
        cx.spawn(async move |workspace, cx| {
            // Progress flows background thread → channel → status here (the UI thread never waits).
            // The sender drops when the background task ends, so the receive loop exits naturally.
            let (sender, mut receiver) =
                futures::channel::mpsc::unbounded::<updater::UpdateProgress>();
            let task = cx.background_executor().spawn(async move {
                let report = move |progress: updater::UpdateProgress| {
                    let _ = sender.unbounded_send(progress);
                };
                updater::download_and_install(&dmg_url, &report).map(|_| info)
            });
            while let Some(progress) = receiver.next().await {
                let _ = workspace.update(cx, |workspace, cx| {
                    if let Some((_, state @ UpdateState::Installing(_))) =
                        workspace.updater.status.as_mut()
                    {
                        *state = UpdateState::Installing(progress);
                        cx.notify();
                    }
                });
            }
            let result = task.await;
            let _ = workspace.update(cx, |workspace, cx| match result {
                Ok(info) => {
                    workspace.updater.status = Some((info, UpdateState::Ready));
                    cx.notify();
                }
                Err(error) => {
                    workspace.updater.status = None;
                    workspace.push_toast(
                        SharedString::from(format!("{error:#}")),
                        workspace.accent(),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// "Restart" on a replaced chip: detach a child that waits for this process to exit and then
    /// reopens the .app, then exit using the same cleanup as a normal Quit (discard hot exit, tidy
    /// up window sessions).
    ///
    /// This does not go through the ⌘Q confirmation (O4): the reopening child is already waiting, so
    /// if the user chose "Hide and keep running" an unwanted restart would fire later. Restart is
    /// treated as an explicitly chosen exit by the person who pressed it.
    pub(crate) fn restart_after_update(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.updater.status, Some((_, UpdateState::Ready))) {
            return;
        }
        if let Err(error) = updater::spawn_relauncher() {
            self.push_toast(SharedString::from(format!("{error:#}")), self.accent(), cx);
            return;
        }
        // This cleans up all windows, so do it after leaving this window's update.
        cx.defer(quit_now);
    }
}

/// What clicking the update chip does (changes by stage).
#[derive(Clone, Copy)]
enum UpdateChipClick {
    Install,
    Restart,
}
