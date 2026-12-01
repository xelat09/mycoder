//! The entry point for ＋ Task (FLEET §4.1). There is one multiline input; the first line
//! becomes the task name and `task/<slug>`.
//! Input uses EditorView so IME and ⌘⏎ behave like the existing composer. Whether a setup script
//! exists is checked only once when opened (the rule is no Host I/O during render).
use crate::workspace::*;

/// The open ＋ Task dialog. Display and creation are based on the integration target (main's worktree).
pub(crate) struct NewTaskDialog {
    editor: Entity<EditorView>,
    /// Whether "Details ▾" is open (O20).
    details_open: bool,
    /// Branch name (empty = `task/<slug>`; if the branch already exists, its worktree).
    branch_editor: Entity<EditorView>,
    /// Starting point for the new branch (empty = repository default → integration target's HEAD).
    base_editor: Entity<EditorView>,
    /// Repository default starting point (`task_base` in the integration target's
    /// `.mycoder/settings.json`, O20). Read once when opened.
    default_base: Option<String>,
    /// Integration target's worktree root. Without it a task cannot be created (the dialog only
    /// shows guidance).
    root: Option<PathBuf>,
    /// Whether `.mycoder/worktree-setup.sh` exists (as of opening; set to true by "Create").
    setup_script_present: bool,
    /// Skip the setup script this time (details checkbox, O20). `.worktreeinclude` is still copied.
    skip_setup: bool,
    /// Agents to compare side by side (display names; empty = one with the default agent, O23).
    fanout_agents: Vec<String>,
    /// Agents selectable for side-by-side comparison (signed-in ones plus ones added in settings;
    /// read once when opened). If none are known yet, the whole catalog (it is better to let the
    /// user choose and see a failure than to offer no choice).
    fanout_choices: Vec<SharedString>,
    /// Number of tasks per agent (1–3).
    fanout_count: usize,
    /// What had focus just before opening. Cancel (Esc / Cancel) returns focus there.
    previous_focus: Option<FocusHandle>,
}

impl Workspace {
    /// Integration slot of the active repository (`⌂ main`).
    fn integration_index_for_active_repository(&self) -> Option<usize> {
        let key = self.active_repository_key()?;
        self.integration_slot_for(&key)
    }

    pub(super) fn open_new_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chrome.new_task.is_some() {
            return;
        }
        let editor = cx.new(|cx| EditorView::plain(self.theme.clone(), self.accent(), false, cx));
        // The two detail fields are single-line (⏎ submits).
        let branch_editor =
            cx.new(|cx| EditorView::plain(self.theme.clone(), self.accent(), true, cx));
        let base_editor =
            cx.new(|cx| EditorView::plain(self.theme.clone(), self.accent(), true, cx));
        for input in [&editor, &branch_editor, &base_editor] {
            cx.subscribe(input, |this, _, event, cx| {
                if matches!(event, ComposerEvent::Submit) {
                    this.submit_new_task(cx);
                }
                cx.notify();
            })
            .detach();
        }
        let previous_focus = window.focused(cx);
        window.focus(&editor.read(cx).focus_handle(cx), cx);
        let integration = self
            .integration_index_for_active_repository()
            .map(|index| &self.project_sessions.projects[index].worktree);
        let root = integration.map(|worktree| worktree.root().to_path_buf());
        let setup_script_present = integration.is_some_and(|worktree| {
            worktree
                .host()
                .metadata(&project::worktree_setup_script(worktree.root()))
                .is_ok()
        });
        let default_base = integration.and_then(|worktree| {
            project::repository_task_base_on(worktree.host().as_ref(), worktree.root())
        });
        // Don't offer disabled agents (O16) as fanout candidates either (selectable already excludes them).
        let mut fanout_choices = settings::selectable_agent_labels(cx);
        if fanout_choices.is_empty() {
            fanout_choices = settings::agent_catalog(cx)
                .labels()
                .into_iter()
                .map(SharedString::from)
                .filter(|label| settings::agent_label_enabled(cx, label))
                .collect();
        }
        self.chrome.new_task = Some(NewTaskDialog {
            editor,
            details_open: false,
            branch_editor,
            base_editor,
            default_base,
            root,
            setup_script_present,
            skip_setup: false,
            fanout_agents: Vec::new(),
            fanout_choices,
            fanout_count: 1,
            previous_focus,
        });
        cx.notify();
    }

    /// "New Task from this Task..." (O21, A07): open the ＋ Task dialog with that task's branch
    /// filled in as the base (with details expanded). The created task becomes a child of that
    /// task. If it is in another project, switch there first.
    pub(crate) fn open_new_task_from(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(branch) = self
            .project_sessions
            .projects
            .get(index)
            .filter(|slot| !slot.task_space.is_integration())
            .and_then(|slot| slot.branch.clone().or_else(|| slot.worktree_branch.clone()))
        else {
            return;
        };
        if index != self.project_sessions.active || self.chat_mode() {
            self.switch_project(index, window, cx);
        }
        self.chrome.new_task = None;
        self.open_new_task(window, cx);
        let Some(dialog) = self.chrome.new_task.as_mut() else {
            return;
        };
        dialog.details_open = true;
        dialog
            .base_editor
            .update(cx, |editor, cx| editor.set_plain_text(&branch, cx));
        cx.notify();
    }

    /// Test helper: whether the ＋ Task input has focus (false if there is no dialog).
    #[cfg(test)]
    pub(crate) fn new_task_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.chrome
            .new_task
            .as_ref()
            .is_some_and(|dialog| dialog.editor.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Cancel (Esc / Cancel). Return focus to where it was before opening (otherwise focus-lost
    /// recovery drops focus onto an editor or similar and leaves the sidebar you were in).
    /// Test helper: contents of the ＋ Task input (None if there is no dialog).
    #[cfg(test)]
    pub(crate) fn new_task_input_text(&self, cx: &App) -> Option<String> {
        self.chrome
            .new_task
            .as_ref()
            .map(|dialog| dialog.editor.read(cx).plain_text())
    }

    /// Test helper: contents of the ＋ Task base field and whether details are open (None if no dialog).
    #[cfg(test)]
    pub(crate) fn new_task_base(&self, cx: &App) -> Option<(String, bool)> {
        self.chrome.new_task.as_ref().map(|dialog| {
            (
                dialog.base_editor.read(cx).plain_text(),
                dialog.details_open,
            )
        })
    }

    fn cancel_new_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.chrome.new_task.take() else {
            return;
        };
        if let Some(previous) = dialog.previous_focus {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    fn submit_new_task(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &self.chrome.new_task else {
            return;
        };
        if dialog.root.is_none() {
            return;
        }
        let prompt = dialog.editor.read(cx).plain_text();
        if prompt.trim().is_empty() {
            return;
        }
        let field = |input: &Entity<EditorView>| {
            let text = input.read(cx).plain_text().trim().to_string();
            (!text.is_empty()).then_some(text)
        };
        let start = project::TaskStart {
            branch: field(&dialog.branch_editor),
            base: field(&dialog.base_editor),
            skip_setup: dialog.skip_setup,
        };
        let plan = super::fleet_view::plan_fanout(
            &prompt,
            start.branch.as_deref(),
            &dialog.fanout_agents,
            dialog.fanout_count,
        );
        self.chrome.new_task = None;
        self.create_prompted_tasks(prompt, start, plan, cx);
        cx.notify();
    }

    /// "Create": write the §6.2 template to the integration target's `.mycoder/worktree-setup.sh`
    /// and open it in the solo editor. Does not overwrite an existing file (`NotExists`). After
    /// opening, ⌘N returns here.
    fn create_setup_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.integration_index_for_active_repository() else {
            return;
        };
        let worktree = self.project_sessions.projects[index].worktree.clone();
        let path = project::worktree_setup_script(worktree.root());
        match worktree.host().write_file(
            &path,
            project::WORKTREE_SETUP_TEMPLATE.as_bytes(),
            host::WriteCondition::NotExists,
        ) {
            Ok(_) => {}
            Err(error) if worktree.host().metadata(&path).is_ok() => {
                eprintln!("setup script already exists: {error:#}");
            }
            Err(error) => {
                let color = self.project_sessions.projects[index].color;
                self.push_toast(SharedString::from(format!("{error:#}")), color, cx);
                return;
            }
        }
        self.chrome.new_task = None;
        self.chrome.fleet_mode = false;
        self.switch_project(index, window, cx);
        self.open_file(path, window, cx);
        cx.notify();
    }

    pub(super) fn render_new_task_dialog(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let dialog = self.chrome.new_task.as_ref()?;
        let prompt = dialog.editor.read(cx).plain_text();
        let slug = project::task_slug(&prompt);
        let chosen_branch = dialog
            .branch_editor
            .read(cx)
            .plain_text()
            .trim()
            .to_string();
        let typed_base = dialog.base_editor.read(cx).plain_text().trim().to_string();
        // If the base field is empty, use the repository default (O20). Show where the branch will
        // start from before creating it.
        let chosen_base = if typed_base.is_empty() {
            dialog.default_base.clone().unwrap_or_default()
        } else {
            typed_base
        };
        let folder = if chosen_branch.is_empty() {
            slug.clone()
        } else {
            chosen_branch.replace('/', "-")
        };
        let worktree = dialog
            .root
            .as_deref()
            .and_then(project::task_worktree_dir)
            .map(|dir| dir.join(&folder));
        let branch_label = if chosen_branch.is_empty() {
            format!("task/{slug}")
        } else {
            chosen_branch.clone()
        };
        let branch_line = if chosen_base.is_empty() {
            format!("⎇ {branch_label}")
        } else {
            i18n::t!("fleet.new_task_from_base", "branch" => &branch_label, "base" => &chosen_base)
        };
        let mut body = div()
            .id("new-task-dialog")
            .debug_selector(|| "new-task-dialog".to_string())
            .w(px(600.))
            .max_w_full()
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .rounded(px(10.))
            .bg(self.theme.bg0)
            .border_1()
            .border_color(self.theme.border)
            .child(
                div()
                    .text_size(px(16.))
                    .text_color(self.theme.fg0)
                    .child(i18n::t!("fleet.new_task")),
            )
            .child(div().text_size(px(11.)).text_color(self.theme.fg2).child(
                i18n::t!("fleet.new_task_hint", "key" => keymap_core::keystroke_label("cmd-0")),
            ))
            .child(
                div()
                    .h(px(150.))
                    .border_1()
                    .border_color(self.theme.border)
                    .child(dialog.editor.clone()),
            );
        if dialog.root.is_none() {
            body = body.child(
                div()
                    .text_size(px(11.))
                    .text_color(self.theme.err)
                    .child(i18n::t!("fleet.new_task_no_repository")),
            );
        } else {
            let setup_key = if dialog.setup_script_present {
                "fleet.new_task_setup_ready"
            } else {
                "fleet.new_task_setup_missing"
            };
            body = body
                .child(div().text_size(px(11.)).text_color(self.theme.fg1).child(SharedString::from(branch_line)))
                .child(div().text_size(px(11.)).text_color(self.theme.fg2).overflow_hidden().whitespace_nowrap()
                    .child(SharedString::from(i18n::t!("fleet.new_task_worktree", "path" => worktree.as_deref().map(|path| path.display().to_string()).unwrap_or_default()))))
                .child(div().flex().items_center().gap(px(10.)).text_size(px(11.))
                    .child(div().text_color(if dialog.setup_script_present { self.theme.fg1 } else { self.theme.fg2 }).child(SharedString::from(i18n::t!(setup_key))))
                    .when(!dialog.setup_script_present, |row| row.child(
                        div().id("new-task-setup-create").cursor_pointer().text_color(self.accent()).child(i18n::t!("fleet.new_task_setup_create"))
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| { cx.stop_propagation(); this.create_setup_script(window, cx) })))));
            // Details ▾ (O20): branch name and base. If left empty, behaves as before
            // (task/<slug> from the integration target's HEAD).
            let open = dialog.details_open;
            body = body.child(
                div()
                    .id("new-task-details")
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(self.theme.fg2)
                    .hover(|style| style.text_color(self.theme.fg1))
                    .child(SharedString::from(format!(
                        "{} {}",
                        if open { "▾" } else { "▸" },
                        i18n::t!("fleet.new_task_details")
                    )))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(dialog) = this.chrome.new_task.as_mut() {
                                dialog.details_open = !dialog.details_open;
                            }
                            cx.notify();
                        }),
                    ),
            );
            if open {
                let field = |label: String, input: &Entity<EditorView>| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(self.theme.fg2)
                                .child(SharedString::from(label)),
                        )
                        // Keep focus in the clicked field (don't bubble up to the dialog's
                        // "return to main input" handler).
                        .child(
                            div()
                                .h(px(26.))
                                .border_1()
                                .border_color(self.theme.border)
                                .child(input.clone())
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                        )
                };
                body = body
                    .child(field(
                        i18n::t!("fleet.new_task_branch_label"),
                        &dialog.branch_editor,
                    ))
                    .child(field(
                        match &dialog.default_base {
                            Some(base) => {
                                i18n::t!("fleet.new_task_base_label_default", "base" => base)
                            }
                            None => i18n::t!("fleet.new_task_base_label"),
                        },
                        &dialog.base_editor,
                    ));
                // Side-by-side comparison (O23): create one task per selected agent. If none are
                // selected, create one with the default agent.
                let chip = |id: (&'static str, usize), label: String, selected: bool| {
                    div()
                        .id(id)
                        .px(px(8.))
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .rounded(px(5.))
                        .text_size(px(11.))
                        .cursor_pointer()
                        .when(selected, |chip| {
                            chip.bg(self.theme.bg3).text_color(self.theme.fg0)
                        })
                        .when(!selected, |chip| {
                            chip.border_1()
                                .border_color(self.theme.border)
                                .text_color(self.theme.fg1)
                                .hover(|style| style.text_color(self.theme.fg0))
                        })
                        .child(SharedString::from(label))
                };
                let mut agents = div().flex().flex_wrap().gap(px(4.));
                for (index, label) in dialog.fanout_choices.iter().cloned().enumerate() {
                    let selected = dialog
                        .fanout_agents
                        .iter()
                        .any(|agent| agent.as_str() == label.as_ref());
                    agents = agents.child(
                        chip(
                            ("new-task-fanout-agent", index),
                            label.to_string(),
                            selected,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(dialog) = this.chrome.new_task.as_mut() {
                                    if let Some(position) = dialog
                                        .fanout_agents
                                        .iter()
                                        .position(|agent| agent.as_str() == label.as_ref())
                                    {
                                        dialog.fanout_agents.remove(position);
                                    } else {
                                        dialog.fanout_agents.push(label.to_string());
                                    }
                                }
                                cx.notify();
                            }),
                        ),
                    );
                }
                let mut counts = div().flex().items_center().gap(px(4.)).child(
                    div()
                        .text_size(px(10.5))
                        .text_color(self.theme.fg2)
                        .child(SharedString::from(i18n::t!("fleet.new_task_fanout_each"))),
                );
                for count in 1..=3usize {
                    counts = counts.child(
                        chip(
                            ("new-task-fanout-count", count),
                            count.to_string(),
                            dialog.fanout_count == count,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(dialog) = this.chrome.new_task.as_mut() {
                                    dialog.fanout_count = count;
                                }
                                cx.notify();
                            }),
                        ),
                    );
                }
                let plan = super::fleet_view::plan_fanout(
                    &prompt,
                    None,
                    &dialog.fanout_agents,
                    dialog.fanout_count,
                );
                body = body.child(div().flex().flex_col().gap(px(5.))
                    .child(div().text_size(px(10.5)).text_color(self.theme.fg2).child(SharedString::from(i18n::t!("fleet.new_task_fanout"))))
                    .child(agents)
                    .child(counts)
                    .when(plan.len() > 1, |column| column.child(
                        div().text_size(px(11.)).text_color(self.theme.fg1).child(SharedString::from(i18n::t!(
                            "fleet.new_task_fanout_preview",
                            "count" => plan.len(),
                            "names" => plan.iter().filter_map(|task| task.title_suffix.clone()).collect::<Vec<_>>().join(" · ")
                        ))))));
                // Skip the setup script this time (O20; shown only when a script exists).
                if dialog.setup_script_present {
                    let skip = dialog.skip_setup;
                    body = body.child(
                        div()
                            .id("new-task-skip-setup")
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .cursor_pointer()
                            .text_size(px(11.))
                            .text_color(if skip { self.theme.fg0 } else { self.theme.fg1 })
                            .child(
                                div()
                                    .size(px(12.))
                                    .rounded(px(3.))
                                    .border_1()
                                    .border_color(self.theme.fg2)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(9.))
                                    .when(skip, |box_| box_.child("✓")),
                            )
                            .child(SharedString::from(i18n::t!("fleet.new_task_skip_setup")))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(dialog) = this.chrome.new_task.as_mut() {
                                        dialog.skip_setup = !dialog.skip_setup;
                                    }
                                    cx.notify();
                                }),
                            ),
                    );
                }
            }
        }
        body = body.child(div().flex().justify_end().gap(px(10.))
            .child(div().id("new-task-cancel").cursor_pointer().text_color(self.theme.fg2).child(i18n::t!("fleet.new_task_cancel"))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| { cx.stop_propagation(); this.cancel_new_task(window, cx); })))
            .child(div().id("new-task-submit").cursor_pointer().text_color(self.theme.fg0).child(i18n::t!("fleet.new_task_start", "key" => keymap_core::keystroke_label("cmd-enter")))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { cx.stop_propagation(); this.submit_new_task(cx) }))));
        // Clicking outside the input (padding, labels) also returns focus to the input (buttons
        // exclude themselves with stop_propagation). The backdrop uses `occlude` to block clicks,
        // so the sidebar or composer behind the dialog cannot take focus.
        let focus = dialog.editor.read(cx).focus_handle(cx);
        body = body
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&focus, cx)
            })
            // Esc = cancel (common to overlays, UI-SPEC §7). The input bubbles `editor::Cancel`
            // to the parent except when collapsing multiple selections, so handle it here.
            .on_action(cx.listener(|this, _: &editor_view::Cancel, window, cx| {
                this.cancel_new_task(window, cx)
            }));
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgba(0x00000088))
                .child(body)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ＋ Task reads the repository's default base (`task_base` in `.mycoder/settings.json`, O20)
    /// when opened.
    #[gpui::test]
    fn the_dialog_reads_the_repository_default_base(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_task_base_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = root.join("project");
        std::fs::create_dir_all(project.join(".mycoder")).expect("can create the working folder");
        std::fs::write(
            project.join(".mycoder/settings.json"),
            r#"{ "task_base": "origin/develop" }"#,
        )
        .expect("can write");
        let settings_path = root.join("settings.json");
        let every = serde_json::json!({
            "onboarded": true,
            "agent_prewarm": false,
            "enabled_agents": acp_client::AGENTS.iter().map(|agent| agent.id).collect::<Vec<_>>(),
        });
        std::fs::write(&settings_path, every.to_string()).expect("can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_new_task(window, cx);
            let dialog = workspace.chrome.new_task.as_ref().expect("opens");
            assert_eq!(dialog.default_base.as_deref(), Some("origin/develop"));
            // Fanout agents are the signed-in ones. If none are known, use the whole catalog
            // (never leave it empty).
            let signed_in = settings::selectable_agent_labels(cx);
            let expected: Vec<SharedString> = if signed_in.is_empty() {
                acp_client::AGENT_LABELS
                    .iter()
                    .map(|label| SharedString::from(*label))
                    .collect()
            } else {
                signed_in
            };
            assert_eq!(dialog.fanout_choices, expected);
        });
        std::fs::remove_dir_all(&root).ok();
    }
}
