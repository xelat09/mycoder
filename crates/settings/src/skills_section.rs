//! The Skills section: install mycoder's skill and list the skills agents can read.

use super::*;
use gpui::{Div, FontWeight, MouseButton};
use std::path::Path;

/// What to show in the Skills section (read once in the background).
#[derive(Clone)]
pub(crate) struct SkillsSnapshot {
    /// Home directory, used to shorten paths to `~/...` for display.
    home: PathBuf,
    skills: Vec<agent_skills::SkillEntry>,
    /// Number of items dropped from the list because their front matter was broken.
    skipped: usize,
    /// State per mycoder skill location (the same destinations used when `--agent` is omitted).
    placements: Vec<agent_skills::StubPlacement>,
}

/// Actions shown on a mycoder skill row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MycoderSkillAction {
    /// An older version written by mycoder exists ("Update available" + Update). If any location is
    /// missing the skill, install it there too.
    Update,
    /// Some locations don't have it (Install).
    Install,
    /// Every location is up to date (Installed).
    Installed,
    /// No action to show (only human-written SKILL.md files, unreadable files, etc.; show only a
    /// note).
    Nothing,
}

/// Decide a row's action from the per-location states (unreadable locations aren't in `states`).
pub(crate) fn mycoder_skill_action(states: &[agent_skills::StubState]) -> MycoderSkillAction {
    use agent_skills::StubState;
    if states.contains(&StubState::Outdated) {
        MycoderSkillAction::Update
    } else if states.contains(&StubState::Missing) {
        MycoderSkillAction::Install
    } else if !states.is_empty() && states.iter().all(|state| *state == StubState::Current) {
        MycoderSkillAction::Installed
    } else {
        MycoderSkillAction::Nothing
    }
}

/// Read the Skills section contents (from a background thread). `None` if the home directory is
/// unknown.
fn load_skills(project: Option<&Path>) -> Option<SkillsSnapshot> {
    let home = agent_skills::default_home()?;
    let scan = agent_skills::scan(&agent_skills::skill_roots(&home, project));
    let placements = match cli_shim::current_binary() {
        Ok(binary) => agent_skills::user_stub_placements(
            &home,
            &agent_skills::default_agents(&home),
            &agent_skills::stub_skill_md(&binary),
        ),
        Err(error) => {
            eprintln!("could not check mycoder skill state: {error:#}");
            Vec::new()
        }
    };
    Some(SkillsSnapshot {
        home,
        skills: scan.skills,
        skipped: scan.skipped.len(),
        placements,
    })
}

impl SettingsView {
    // ── Skills (agent skill locations, agent_skills crate) ──────────────────────────

    /// Projects to include in the list (active local project roots; `None` for remote). Passed by
    /// the workspace just before settings open. Takes effect on the next reload.
    pub fn set_skills_project(&mut self, project: Option<PathBuf>) {
        self.skills_project = project;
    }

    /// Reload the Skills section contents in the background (only the latest generation is applied).
    pub(crate) fn refresh_skills(&mut self, cx: &mut Context<Self>) {
        self.skills_generation = self.skills_generation.wrapping_add(1);
        let generation = self.skills_generation;
        let project = self.skills_project.clone();
        cx.spawn(async move |view, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move { load_skills(project.as_deref()) })
                .await;
            let applied = view.update(cx, |view, cx| {
                if view.skills_generation == generation {
                    view.skills = snapshot;
                    cx.notify();
                }
            });
            if applied.is_err() {
                // Settings home was closed entirely, so there is nothing to apply to.
            }
        })
        .detach();
    }

    /// Install mycoder's skill into locations that lack it and update older versions written by
    /// mycoder. Never overwrite a `SKILL.md` written by a human or another tool (no marker); only
    /// the CLI's `--force` does that.
    fn install_mycoder_skill(&mut self, cx: &mut Context<Self>) {
        if self.skills_busy {
            return; // prevent double clicks
        }
        // Skill locations (~/.claude etc.) are also read by the regular mycoder's agents. Placing a
        // skill that points at Dev.app's bundle makes the regular agent invoke the Dev version;
        // deleting Dev.app would leave a broken skill behind.
        if paths::is_dev_bundle() {
            self.skills_error = Some(i18n::t!("settings.dev_bundle_shared_install").into());
            cx.notify();
            return;
        }
        let Some(snapshot) = &self.skills else {
            return;
        };
        let targets: Vec<(PathBuf, bool)> = snapshot
            .placements
            .iter()
            .filter_map(|placement| match placement.state {
                Ok(agent_skills::StubState::Missing) => Some((placement.path.clone(), false)),
                Ok(agent_skills::StubState::Outdated) => Some((placement.path.clone(), true)),
                _ => None,
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        self.skills_busy = true;
        self.skills_error = None;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let desired = agent_skills::stub_skill_md(&cli_shim::current_binary()?);
                    for (path, force) in targets {
                        agent_skills::install_stub(&path, &desired, force)?;
                    }
                    Ok::<_, anyhow::Error>(())
                })
                .await;
            let applied = view.update(cx, |view, cx| {
                view.skills_busy = false;
                if let Err(error) = result {
                    view.skills_error = Some(SharedString::from(format!("{error:#}")));
                }
                view.refresh_skills(cx);
                cx.notify();
            });
            if applied.is_err() {
                // Settings home was closed entirely, so there's nowhere to show the result (the
                // files have already been written).
            }
        })
        .detach();
    }

    /// "Which agents read this" shown in the list. Keep product names as-is; translate common
    /// locations and "Project".
    fn skill_scope_label(scope: agent_skills::SkillScope) -> String {
        match scope {
            agent_skills::SkillScope::ClaudeUser => {
                agent_skills::SkillAgent::ClaudeCode.label().to_string()
            }
            agent_skills::SkillScope::CodexUser => {
                agent_skills::SkillAgent::Codex.label().to_string()
            }
            agent_skills::SkillScope::SharedUser => i18n::t!("settings.skills_scope_shared"),
            agent_skills::SkillScope::ClaudeProject => {
                i18n::t!("settings.skills_scope_claude_project")
            }
            agent_skills::SkillScope::SharedProject => {
                i18n::t!("settings.skills_scope_shared_project")
            }
        }
    }

    /// "Skills" section (at the end of the AI Agents page). Top = install / update mycoder's
    /// skills; bottom = list of skills found in the locations (name, description, location, agents).
    pub(crate) fn skills_section(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let heading = self.section_heading(
            i18n::t!("settings.skills_heading"),
            Some(i18n::t!("settings.skills_sub")),
        );
        let muted = |text: String| {
            div()
                .text_size(px(11.))
                .text_color(theme.fg2)
                .child(SharedString::from(text))
        };
        let Some(snapshot) = &self.skills else {
            return div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(heading)
                .child(self.pref_row(
                    i18n::t!("settings.skills_mycoder_label"),
                    None,
                    muted(i18n::t!("settings.skills_checking")).into_any_element(),
                ));
        };
        let states: Vec<agent_skills::StubState> = snapshot
            .placements
            .iter()
            .filter_map(|placement| placement.state.clone().ok())
            .collect();
        let action = mycoder_skill_action(&states);
        let action_button = |id: &'static str, text: String| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(text))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.install_mycoder_skill(cx)),
                )
        };
        // No hue for state (UI-SPEC §1.3): "Update available" is fg1 text, with only the installed
        // mark using the same accent-dim chip as the `mycodercli` command row.
        let control =
            if self.skills_busy {
                muted(i18n::t!("settings.skills_busy")).into_any_element()
            } else if action == MycoderSkillAction::Update {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_size(px(11.)).text_color(theme.fg1).child(
                        SharedString::from(i18n::t!("settings.skills_update_available")),
                    ))
                    .child(action_button(
                        "skills-update",
                        i18n::t!("settings.skills_update_button"),
                    ))
                    .into_any_element()
            } else if action == MycoderSkillAction::Install {
                action_button("skills-install", i18n::t!("settings.skills_install_button"))
                    .into_any_element()
            } else if action == MycoderSkillAction::Installed {
                div()
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .bg(accent.alpha(0.16))
                    .text_size(px(11.))
                    .text_color(accent)
                    .child(SharedString::from(i18n::t!(
                        "settings.skills_installed_chip"
                    )))
                    .into_any_element()
            } else {
                div().into_any_element()
            };
        let placements_sub = snapshot
            .placements
            .iter()
            .map(|placement| {
                format!(
                    "{} {}",
                    placement.agent.label(),
                    agent_skills::display_path(&placement.path, &snapshot.home)
                )
            })
            .collect::<Vec<_>>()
            .join(" · ");
        let mut notes = div().flex().flex_col().gap(px(2.)).px(px(12.));
        for placement in &snapshot.placements {
            let path = agent_skills::display_path(&placement.path, &snapshot.home);
            let note = match &placement.state {
                Ok(agent_skills::StubState::Foreign) => {
                    Some(i18n::t!("settings.skills_foreign", "path" => path))
                }
                Err(error) => Some(i18n::t!(
                    "settings.skills_read_error",
                    "path" => path,
                    "error" => error
                )),
                Ok(_) => None,
            };
            if let Some(note) = note {
                notes = notes.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(note)),
                );
            }
        }
        let mut list = div().flex().flex_col().gap(px(6.));
        if snapshot.skills.is_empty() {
            list = list.child(
                div()
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("settings.skills_empty"))),
            );
        }
        for skill in &snapshot.skills {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(theme.fg0)
                                    .child(SharedString::from(skill.name.clone())),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(Self::skill_scope_label(
                                        skill.scope,
                                    ))),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.fg1)
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(SharedString::from(skill.description.clone())),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(agent_skills::display_path(
                                &skill.path,
                                &snapshot.home,
                            ))),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(heading)
            .child(self.pref_row(
                i18n::t!("settings.skills_mycoder_label"),
                (!placements_sub.is_empty()).then_some(placements_sub),
                control,
            ))
            .child(notes)
            .when_some(self.skills_error.clone(), |element, error| {
                element.child(
                    div()
                        .px(px(12.))
                        .text_size(px(10.5))
                        .text_color(theme.err)
                        .child(error),
                )
            })
            .child(
                div()
                    .px(px(2.))
                    .pt(px(8.))
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!(
                        "settings.skills_found",
                        "count" => snapshot.skills.len()
                    ))),
            )
            .child(list)
            .when(snapshot.skipped > 0, |element| {
                element.child(muted(i18n::t!(
                    "settings.skills_skipped",
                    "count" => snapshot.skipped
                )))
            })
    }
}
