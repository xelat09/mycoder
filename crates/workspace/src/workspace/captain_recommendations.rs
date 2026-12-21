//! Captain recommendations (end of FLEET §5.5) — Captain adds a one-line assessment to a
//! pending approval request.
//!
//! Captain uses `fleet_recommend` (a tool available only in Captain's MCP, §5.8) to return
//! "allow — reason". mycoder keeps it together with **which task and which approval request** it
//! refers to (request id = `PermissionCard::id`) and attaches it with a ✳ to the attention-needed
//! pending card. It **does not answer** (the allow/deny buttons behave unchanged).
//!
//! - Display is keyed by the current request's id, so a recommendation for an old request never
//!   attaches to a new one. On receipt, if the id differs from the current request, refuse it (the
//!   request changed after Captain read it).
//! - Clear it when the request is resolved, cancelled, or replaced (clean up after panel events
//!   and after the card's buttons).
//! - Keep it only in the UI (pending approvals themselves do not survive a restart, so neither do
//!   recommendations). Record it in the ledger as a `captain` decision under the task id and add
//!   a round-chip row to the news feed (audit, §5.6).

use crate::workspace::*;

/// Maximum length of a recommendation's reason (in characters). Keep the assessment to one line on
/// the card (the full text goes in the tooltip).
pub const MAX_RECOMMENDATION_REASON_CHARS: usize = 200;

/// Maximum length (in characters) of the request text included in the notice sent to Captain.
const WAKE_REQUEST_CHARS: usize = 160;

/// Captain's assessment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecommendationVerdict {
    /// Safe to allow.
    Allow,
    /// Recommend denying.
    Deny,
    /// A human should look at the contents and decide (irreversible, outside the task's scope, etc.).
    AskHuman,
}

impl RecommendationVerdict {
    pub const ALL: [Self; 3] = [Self::Allow, Self::Deny, Self::AskHuman];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::AskHuman => "ask_human",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|verdict| verdict.as_str() == value)
    }

    fn label(self) -> String {
        match self {
            Self::Allow => i18n::t!("captain.recommend_allow"),
            Self::Deny => i18n::t!("captain.recommend_deny"),
            Self::AskHuman => i18n::t!("captain.recommend_ask_human"),
        }
    }
}

/// Validated arguments for `fleet_recommend`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecommendationRequest {
    pub task_id: String,
    pub permission_id: String,
    pub verdict: RecommendationVerdict,
    pub reason: String,
}

/// Validate `fleet_recommend` arguments (in two places: on the MCP side before passing to the GUI,
/// and at the GUI's IPC entry). Error text is returned verbatim to Captain, so make it explain what
/// needs fixing.
pub fn validate_recommendation(
    arguments: &serde_json::Value,
) -> Result<RecommendationRequest, String> {
    let required = |key: &str| {
        arguments
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .ok_or_else(|| i18n::t!("captain.recommend_err_field", "field" => key))
    };
    let task_id = required("task_id")?;
    let permission_id = required("permission_id")?;
    let verdict_text = required("verdict")?;
    let verdict = RecommendationVerdict::parse(&verdict_text).ok_or_else(|| {
        i18n::t!(
            "captain.recommend_err_verdict",
            "verdict" => &verdict_text,
            "known" => RecommendationVerdict::ALL
                .map(RecommendationVerdict::as_str)
                .join(" / "),
        )
    })?;
    let reason = required("reason")?;
    if reason.contains(['\n', '\r']) {
        return Err(i18n::t!("captain.recommend_err_line"));
    }
    if reason.chars().count() > MAX_RECOMMENDATION_REASON_CHARS {
        return Err(i18n::t!(
            "captain.recommend_err_long",
            "max" => MAX_RECOMMENDATION_REASON_CHARS
        ));
    }
    Ok(RecommendationRequest {
        task_id,
        permission_id,
        verdict,
        reason,
    })
}

/// Fold an approval request's text into one line for the notice (first line only, truncated if long).
fn request_line(title: &str) -> String {
    let trimmed = title.trim();
    let first_line = trimmed.lines().next().unwrap_or_default().trim_end();
    let mut line: String = first_line.chars().take(WAKE_REQUEST_CHARS).collect();
    if line.len() < trimmed.len() {
        line.push_str(" …");
    }
    line
}

/// One recommendation shown in the UI.
pub(crate) struct CaptainRecommendation {
    /// Which task it belongs to.
    pub(crate) task: SpaceId,
    /// Which approval request it belongs to (`PermissionCard::id`).
    pub(crate) permission_id: SharedString,
    pub(crate) verdict: RecommendationVerdict,
    pub(crate) reason: SharedString,
}

impl CaptainRecommendation {
    /// `Captain: allow` (the bolded part on the card and the tooltip's lead).
    fn headline(&self) -> String {
        i18n::t!("captain.recommend_card", "verdict" => self.verdict.label())
    }
}

impl Workspace {
    /// IPC `recommend` (Captain's MCP `fleet_recommend`). Attaches only to the current pending
    /// request and does not answer it. Error text is returned verbatim to Captain.
    pub(crate) fn accept_captain_recommendation(
        &mut self,
        params: &serde_json::Value,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let request = validate_recommendation(params)?;
        if settings::get(cx).captain_agent.is_none() {
            return Err(i18n::t!("captain.recommend_err_no_captain"));
        }
        let Some(index) = self
            .project_sessions
            .projects
            .iter()
            .position(|slot| slot.task_space.id.as_str() == request.task_id)
        else {
            return Err(i18n::t!("captain.recommend_err_task", "id" => &request.task_id));
        };
        if self.project_sessions.projects[index]
            .task_space
            .is_integration()
        {
            return Err(i18n::t!("captain.recommend_err_integration"));
        }
        let pending = self.pending_permissions(index, cx);
        let Some((thread, card)) = pending
            .iter()
            .find(|(_, card)| card.id.as_ref() == request.permission_id)
        else {
            // The request was resolved, cancelled, or replaced after Captain read it. Don't attach
            // a recommendation to an old request.
            let current = match pending.first() {
                Some((_, card)) => i18n::t!(
                    "captain.recommend_err_stale_current",
                    "permission" => card.id.as_ref(),
                    "request" => request_line(&card.title),
                ),
                None => i18n::t!("captain.recommend_err_stale_none"),
            };
            return Err(i18n::t!(
                "captain.recommend_err_stale",
                "permission" => &request.permission_id,
                "current" => current,
            ));
        };
        let slot = &self.project_sessions.projects[index];
        let task = slot.task_space.id.clone();
        let news = i18n::t!(
            "captain.recommend_news",
            "task" => slot.task_space.title.as_ref(),
            "verdict" => request.verdict.label(),
            "reason" => &request.reason,
        );
        if let Some(storage) = self.persistence.storage.clone() {
            // Audit of decisions (§5.6): use the same `captain` kind as other Captain rows, stored
            // under the task id so it is clear which task's request it was (the notice sent to
            // Captain filters by kind).
            let payload = serde_json::json!({
                "text": news,
                "recommendation": {
                    "verdict": request.verdict.as_str(),
                    "reason": request.reason,
                    "permission_id": request.permission_id,
                    "permission": card.title.as_ref(),
                    "thread": thread.as_ref(),
                },
            })
            .to_string();
            let task_id = request.task_id.clone();
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = storage.append_task_event(&task_id, "captain", &payload) {
                        eprintln!("could not record Captain's recommendation: {error:#}");
                    }
                })
                .detach();
        }
        self.remember_captain_recommendation(
            CaptainRecommendation {
                task,
                permission_id: card.id.clone(),
                verdict: request.verdict,
                reason: SharedString::from(request.reason.clone()),
            },
            news,
            cx,
        );
        Ok(serde_json::json!({
            "task_id": request.task_id,
            "permission_id": request.permission_id,
            "verdict": request.verdict.as_str(),
            "status": "shown",
            "message": i18n::t!("captain.recommend_reply"),
        }))
    }

    /// Put the recommendation on screen (replacing any earlier one for the same request) and add a
    /// Captain row to the news. The news row links to that task (where the pending approval is).
    fn remember_captain_recommendation(
        &mut self,
        recommendation: CaptainRecommendation,
        news: String,
        cx: &mut Context<Self>,
    ) {
        let color = self.captain_color_for(&recommendation.task, cx);
        self.push_news(
            NewsKind::Captain,
            color,
            SharedString::from(i18n::t!("captain.title")),
            SharedString::from(news),
            Some(recommendation.task.clone()),
        );
        self.prune_captain_recommendations(cx);
        self.chrome.captain_recommendations.retain(|existing| {
            existing.task != recommendation.task
                || existing.permission_id != recommendation.permission_id
        });
        self.chrome.captain_recommendations.push(recommendation);
        cx.notify();
    }

    /// Color of the Captain news row = the color of the Captain thread in that task's repository
    /// (accent if there is no seat).
    fn captain_color_for(&self, task: &SpaceId, cx: &App) -> Hsla {
        self.project_sessions
            .projects
            .iter()
            .find(|slot| &slot.task_space.id == task)
            .and_then(|slot| self.captain_integration_index(slot.repository_key()))
            .and_then(|integration| self.project_sessions.session(integration))
            .and_then(|session| session.fleet_agents.first())
            .and_then(|panel| {
                let panel = panel.read(cx);
                let seat = panel.seat_thread(captain::CAPTAIN_SEAT)?;
                panel.beacons().get(seat).map(|(_, color, _)| *color)
            })
            .unwrap_or_else(|| self.accent())
    }

    /// Pending approval requests for a task (thread name and request, in thread order).
    fn pending_permissions(
        &self,
        index: usize,
        cx: &App,
    ) -> Vec<(SharedString, agent_panel::PermissionCard)> {
        let Some(session) = self.project_sessions.session(index) else {
            return Vec::new();
        };
        session
            .agent_statuses(cx)
            .into_iter()
            .filter_map(|(panel, thread, status)| {
                panel
                    .read(cx)
                    .permission_card(thread)
                    .map(|card| (status.name, card))
            })
            .collect()
    }

    /// Recommendation for a task's approval request. Display is keyed by the current request id
    /// (recommendations for old requests are not shown).
    pub(crate) fn captain_recommendation_for(
        &self,
        task: &SpaceId,
        permission_id: &str,
    ) -> Option<&CaptainRecommendation> {
        self.chrome
            .captain_recommendations
            .iter()
            .find(|recommendation| {
                &recommendation.task == task
                    && recommendation.permission_id.as_ref() == permission_id
            })
    }

    /// Discard recommendations for approvals that were resolved, cancelled, or replaced. Since
    /// display is keyed by the current request id, this just cleans up leftovers (call after panel
    /// events and after an attention card's button is pressed).
    pub(crate) fn prune_captain_recommendations(&mut self, cx: &App) {
        if self.chrome.captain_recommendations.is_empty() {
            return;
        }
        let mut live: Vec<(SpaceId, SharedString)> = Vec::new();
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            if !self
                .chrome
                .captain_recommendations
                .iter()
                .any(|recommendation| recommendation.task == slot.task_space.id)
            {
                continue;
            }
            for (_, card) in self.pending_permissions(index, cx) {
                live.push((slot.task_space.id.clone(), card.id));
            }
        }
        self.chrome
            .captain_recommendations
            .retain(|recommendation| {
                live.iter().any(|(task, permission_id)| {
                    *task == recommendation.task && *permission_id == recommendation.permission_id
                })
            });
    }

    /// "Current pending approvals" attached to the message waking Captain (§5.5). One line per
    /// request with no recommendation yet, containing the task id, request text, and
    /// permission_id. Empty if there are none.
    pub(crate) fn captain_permission_lines(&self, repository: &str, cx: &App) -> Vec<String> {
        let mut lines = Vec::new();
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            if slot.repository_key() != repository || slot.task_space.is_integration() {
                continue;
            }
            for (_, card) in self.pending_permissions(index, cx) {
                if self
                    .captain_recommendation_for(&slot.task_space.id, &card.id)
                    .is_some()
                {
                    continue;
                }
                lines.push(i18n::t!(
                    "captain.recommend_wake_line",
                    "task" => slot.task_space.id.as_str(),
                    "title" => slot.task_space.title.as_ref(),
                    "request" => request_line(&card.title),
                    "permission" => card.id.as_ref(),
                ));
            }
        }
        lines
    }

    /// One line attached to an attention-needed pending card: `✳ Captain: allow — reason`. Only the
    /// ✳ is terracotta (a mark of LLM generation, UI-SPEC §1.3 / §11); the assessment uses font
    /// weight rather than hue. Long reasons are elided, with the full text in the tooltip.
    pub(super) fn render_captain_recommendation(
        &self,
        position: usize,
        recommendation: &CaptainRecommendation,
    ) -> gpui::AnyElement {
        let theme = &self.theme;
        let headline = recommendation.headline();
        let tip = format!("{headline} — {}", recommendation.reason);
        // Show up to two lines of reason below the assessment (in a 256px sidebar, putting it on
        // the same line cut the reason off after about 10 characters). Full text is in the tooltip
        // and news.
        div()
            .id(("control-recommend", position))
            .flex()
            .gap(px(5.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.))
                    .text_color(theme_core::claude_bullet())
                    .child("✳"),
            )
            .child(
                div()
                    .flex_1() // min_w_0 must go with flex_1 (alone it collapses to width 0)
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg0)
                            .child(SharedString::from(headline)),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(theme.fg1)
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(recommendation.reason.clone()),
                    ),
            )
            .tooltip(Tooltip::text(tip, theme.clone()))
            .into_any_element()
    }

    /// Development helper (`MYCODER_FLEET_PROBE=recommend[:allow|deny|ask_human]`): seed a Captain
    /// recommendation on the first task with a pending approval (the "bug #412" `cargo publish`
    /// used with `MYCODER_CONTROL_PROBE=1`; defaults to deny). Nothing is written to the ledger.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_seed_captain_recommendation(
        &mut self,
        verdict: &str,
        cx: &mut Context<Self>,
    ) {
        let verdict = RecommendationVerdict::parse(verdict).unwrap_or(RecommendationVerdict::Deny);
        let target = self
            .project_sessions
            .projects
            .iter()
            .enumerate()
            .filter(|(_, slot)| !slot.task_space.is_integration())
            .find_map(|(index, slot)| {
                self.pending_permissions(index, cx)
                    .into_iter()
                    .next()
                    .map(|(_, card)| {
                        (
                            slot.task_space.id.clone(),
                            slot.task_space.title.clone(),
                            card.id,
                        )
                    })
            });
        let Some((task, title, permission_id)) = target else {
            eprintln!(
                "FLEET_PROBE: no task with a pending approval (use together with MYCODER_CONTROL_PROBE=1)"
            );
            return;
        };
        let reason = match verdict {
            RecommendationVerdict::Allow => "just runs inside the worktree (no writes)",
            RecommendationVerdict::Deny => {
                "publishing to crates.io is irreversible and outside the task's scope"
            }
            RecommendationVerdict::AskHuman => {
                "whether to publish is outside the task's scope; inspect and decide"
            }
        };
        let news = i18n::t!(
            "captain.recommend_news",
            "task" => title.as_ref(),
            "verdict" => verdict.label(),
            "reason" => reason,
        );
        self.remember_captain_recommendation(
            CaptainRecommendation {
                task,
                permission_id,
                verdict,
                reason: SharedString::from(reason),
            },
            news,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(value: serde_json::Value) -> Result<RecommendationRequest, String> {
        validate_recommendation(&value)
    }

    /// Validate arguments before touching the GUI or the screen. The verdict must be one of three,
    /// and the reason must be a single line within the length limit.
    #[test]
    fn a_recommendation_needs_a_known_verdict_and_a_one_line_reason() {
        let request = arguments(serde_json::json!({
            "task_id": " space-rope ",
            "permission_id": "1727-3",
            "verdict": "allow",
            "reason": " just run cargo test inside the worktree ",
        }))
        .expect("valid arguments pass");
        assert_eq!(request.task_id, "space-rope", "trim surrounding whitespace");
        assert_eq!(request.verdict, RecommendationVerdict::Allow);
        assert_eq!(request.reason, "just run cargo test inside the worktree");

        for field in ["task_id", "permission_id", "verdict", "reason"] {
            let mut value = serde_json::json!({
                "task_id": "space-rope", "permission_id": "1727-3", "verdict": "deny", "reason": "r",
            });
            value[field] = serde_json::json!("  ");
            let missing = arguments(value).expect_err("empty required field is refused");
            assert!(
                missing.starts_with(field),
                "say which field is missing: {missing}"
            );
        }
        let unknown = arguments(serde_json::json!({
            "task_id": "t", "permission_id": "p", "verdict": "approve", "reason": "r",
        }))
        .expect_err("unknown verdict is refused");
        assert!(
            unknown.contains("ask_human"),
            "list the valid values: {unknown}"
        );
        assert!(arguments(serde_json::json!({
            "task_id": "t", "permission_id": "p", "verdict": "allow", "reason": "line 1\nline 2",
        }))
        .is_err());
        let long = "a".repeat(MAX_RECOMMENDATION_REASON_CHARS + 1);
        assert!(arguments(serde_json::json!({
            "task_id": "t", "permission_id": "p", "verdict": "allow", "reason": long,
        }))
        .is_err());
        let longest = "a".repeat(MAX_RECOMMENDATION_REASON_CHARS);
        assert!(
            arguments(serde_json::json!({
                "task_id": "t", "permission_id": "p", "verdict": "ask_human", "reason": longest,
            }))
            .is_ok(),
            "exactly at the limit passes (we count characters)"
        );
        for verdict in RecommendationVerdict::ALL {
            assert_eq!(
                RecommendationVerdict::parse(verdict.as_str()),
                Some(verdict)
            );
        }
    }

    #[test]
    fn the_request_line_keeps_only_the_first_line() {
        assert_eq!(request_line("Bash: cargo test"), "Bash: cargo test");
        assert_eq!(
            request_line("cat > a.rs <<EOF\nfn main() {}\nEOF"),
            "cat > a.rs <<EOF …"
        );
        let long = "x".repeat(WAKE_REQUEST_CHARS + 10);
        assert_eq!(request_line(&long).chars().count(), WAKE_REQUEST_CHARS + 2);
    }

    /// Temp folder and settings for tests (Captain already appointed; the agent's launch command is
    /// a nonexistent path so no real agent starts; ✳ summaries and auto-naming are disabled). Never
    /// touches real settings or the ledger.
    fn scratch(label: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_recommend_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(root.join("repo")).expect("can create the temp folder");
        std::fs::create_dir_all(root.join("task")).expect("can create the temp folder");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"agent_prewarm":false,"captain_agent":"Claude Code",
                "tier2_summaries":false,"agent_auto_name":false,
                "agent_servers":{"claude":{"type":"custom","command":"/nonexistent/mycoder-test-agent"}}}"#,
        )
        .expect("can write settings");
        (root, settings_path)
    }

    fn clean_up(root: &Path) {
        if let Err(error) = std::fs::remove_dir_all(root) {
            eprintln!("could not remove temp folder ({}): {error}", root.display());
        }
    }

    /// Open the integration target (repo) and a task in the same repository (task). Returns
    /// (window, ledger, repository key).
    fn open_fleet<'a>(
        root: &Path,
        settings_path: &Path,
        cx: &'a mut gpui::TestAppContext,
    ) -> (
        Entity<Workspace>,
        storage::Storage,
        String,
        &'a mut gpui::VisualTestContext,
    ) {
        let settings_path = settings_path.to_path_buf();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let storage =
            storage::Storage::open(&root.join("mycoder.db")).expect("can open the ledger");
        let persistence = WindowPersistence {
            storage: Some(storage.clone()),
            window_id: Some("w1".to_string()),
            project_colors: None,
        };
        let projects = vec![root.join("repo"), root.join("task")];
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(projects, Theme::dark(), Some(persistence), cx)
        });
        cx.run_until_parked();
        let repository = workspace.update(cx, |workspace, _| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            let repository = workspace.project_sessions.projects[0]
                .repository_key()
                .to_string();
            let task = &mut workspace.project_sessions.projects[1].task_space;
            task.kind = SpaceKind::Task;
            task.repository_id = repository.clone();
            task.title = SharedString::from("rope design");
            repository
        });
        (workspace, storage, repository, cx)
    }
    /// Deliver one approval request to a task's assignee (via the real `PermissionRequest` path).
    /// Returns (request id, answer receiver).
    fn request_permission(
        workspace: &Entity<Workspace>,
        title: &str,
        cx: &mut gpui::VisualTestContext,
    ) -> (
        SharedString,
        futures::channel::mpsc::UnboundedReceiver<usize>,
    ) {
        let panel = workspace.update(cx, |workspace, _| {
            workspace.project_sessions.projects[1].session.fleet_agents[0].clone()
        });
        let answers = panel.update(cx, |panel, cx| panel.debug_request_permission(title, cx));
        cx.run_until_parked();
        let id = panel.read_with(cx, |panel, _| {
            panel
                .permission_card(panel.active_thread())
                .map(|card| card.id)
                .expect("becomes pending approval")
        });
        (id, answers)
    }

    /// A recommendation belongs to a specific task and approval request: accept it only for the
    /// current request, and it shows in the card material (the attention queue). It disappears when
    /// resolved and does not attach to the next request. Requests with an old id are refused. It is
    /// recorded in the ledger and news.
    #[gpui::test]
    fn a_recommendation_belongs_to_the_request_it_was_made_for(cx: &mut gpui::TestAppContext) {
        let (root, settings_path) = scratch("belongs");
        let (workspace, storage, repository, cx) = open_fleet(&root, &settings_path, cx);
        let task_id = workspace.read_with(cx, |workspace, _| {
            workspace.project_sessions.projects[1].task_space.id.clone()
        });
        let (first, mut answers) = request_permission(&workspace, "Bash: cargo test", cx);

        workspace.update(cx, |workspace, cx| {
            // The notice includes the current pending approval (before adding a recommendation).
            let lines = workspace.captain_permission_lines(&repository, cx);
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(lines[0].contains(task_id.as_str()) && lines[0].contains(first.as_ref()));
            assert!(lines[0].contains("Bash: cargo test"));

            // Don't recommend for the integration target; refuse unknown tasks.
            let integration = workspace.project_sessions.projects[0].task_space.id.clone();
            let refused = workspace.accept_captain_recommendation(
                &serde_json::json!({
                    "task_id": integration.as_str(), "permission_id": first.as_ref(),
                    "verdict": "allow", "reason": "r",
                }),
                cx,
            );
            assert!(refused.is_err());
            assert!(workspace
                .accept_captain_recommendation(
                    &serde_json::json!({
                        "task_id": "space-missing", "permission_id": first.as_ref(),
                        "verdict": "allow", "reason": "r",
                    }),
                    cx,
                )
                .is_err());

            let reply = workspace
                .accept_captain_recommendation(
                    &serde_json::json!({
                        "task_id": task_id.as_str(), "permission_id": first.as_ref(),
                        "verdict": "allow", "reason": "just runs inside the worktree",
                    }),
                    cx,
                )
                .expect("attaches to the current request");
            assert_eq!(reply["status"], "shown");

            // The attention queue's pending card can look up the recommendation by request id,
            // which is the condition for the ✳ line to appear.
            let queue = workspace.control_attention_queue(cx);
            let card = queue
                .iter()
                .find_map(|item| match &item.kind {
                    control_view::AttentionKind::Permission(card) => Some(card.id.clone()),
                    _ => None,
                })
                .expect("there is a pending approval card");
            let shown = workspace
                .captain_recommendation_for(&task_id, &card)
                .expect("a recommendation appears on the card");
            assert_eq!(shown.verdict, RecommendationVerdict::Allow);
            assert!(
                workspace
                    .captain_permission_lines(&repository, cx)
                    .is_empty(),
                "don't list a recommended request again in the notice"
            );
            // The news is a Captain round-chip row that links to the task.
            let news = &workspace.notifications.news[0];
            assert!(news.kind == NewsKind::Captain);
            assert_eq!(news.space.as_ref(), Some(&task_id));
            assert!(
                news.text.contains("just runs inside the worktree"),
                "{}",
                news.text
            );
        });
        cx.run_until_parked();
        let events = storage
            .load_task_events(task_id.as_str())
            .expect("can read the ledger");
        let recorded = events
            .iter()
            .find(|event| event.kind == "captain")
            .expect("the recommendation is recorded as a captain decision");
        let payload: serde_json::Value =
            serde_json::from_str(&recorded.payload).expect("payload is JSON");
        assert_eq!(payload["recommendation"]["verdict"], "allow");
        assert_eq!(payload["recommendation"]["permission_id"], first.as_ref());

        // A human approves (recommendations don't answer; the answer is only the index the human
        // clicked) → the recommendation disappears.
        let panel = workspace.update(cx, |workspace, _| {
            workspace.project_sessions.projects[1].session.fleet_agents[0].clone()
        });
        panel.update(cx, |panel, cx| {
            let thread = panel.active_thread();
            panel.respond_permission(thread, 0, cx)
        });
        assert_eq!(
            answers.try_recv().ok(),
            Some(0),
            "the answer is only the human's chosen approval"
        );
        workspace.update(cx, |workspace, cx| {
            workspace.prune_captain_recommendations(cx);
            assert!(
                workspace.chrome.captain_recommendations.is_empty(),
                "recommendations for resolved requests disappear"
            );
        });

        // The next request doesn't inherit the old recommendation. Refuse the old request id and
        // report the current one.
        let (second, _answers) = request_permission(&workspace, "Bash: cargo publish", cx);
        assert_ne!(first, second);
        workspace.update(cx, |workspace, cx| {
            assert!(workspace
                .captain_recommendation_for(&task_id, &second)
                .is_none());
            let stale = workspace
                .accept_captain_recommendation(
                    &serde_json::json!({
                        "task_id": task_id.as_str(), "permission_id": first.as_ref(),
                        "verdict": "allow", "reason": "r",
                    }),
                    cx,
                )
                .expect_err("refuse recommendations for old requests");
            assert!(
                stale.contains(second.as_ref()),
                "report the current request: {stale}"
            );
            assert!(workspace.chrome.captain_recommendations.is_empty());
        });
        clean_up(&root);
    }

    /// Recommendations for replaced requests are swept by panel events (next pending approval, end
    /// of turn). They are refused when there is no Captain (none appointed).
    #[gpui::test]
    fn recommendations_are_swept_when_the_request_changes_and_need_a_captain(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, settings_path) = scratch("sweep");
        let (workspace, _storage, _repository, cx) = open_fleet(&root, &settings_path, cx);
        let task_id = workspace.read_with(cx, |workspace, _| {
            workspace.project_sessions.projects[1].task_space.id.clone()
        });
        let (first, _answers) = request_permission(&workspace, "Bash: cargo test", cx);
        workspace.update(cx, |workspace, cx| {
            workspace
                .accept_captain_recommendation(
                    &serde_json::json!({
                        "task_id": task_id.as_str(), "permission_id": first.as_ref(),
                        "verdict": "deny", "reason": "out of scope",
                    }),
                    cx,
                )
                .expect("attaches to the current request");
        });
        // The next request arrives in the same thread (the previous one was effectively cancelled)
        // → swept by PermissionWaiting.
        let (second, _second_answers) = request_permission(&workspace, "Bash: rm -rf target", cx);
        workspace.read_with(cx, |workspace, _| {
            assert!(workspace
                .captain_recommendation_for(&task_id, &first)
                .is_none());
            assert!(workspace
                .captain_recommendation_for(&task_id, &second)
                .is_none());
            assert!(
                workspace.chrome.captain_recommendations.is_empty(),
                "don't keep recommendations for replaced requests"
            );
        });
        workspace.update(cx, |workspace, cx| {
            settings::set_user_value(cx, "captain_agent", serde_json::Value::Null)
                .expect("can write the dismissal");
            let refused = workspace.accept_captain_recommendation(
                &serde_json::json!({
                    "task_id": task_id.as_str(), "permission_id": second.as_ref(),
                    "verdict": "allow", "reason": "r",
                }),
                cx,
            );
            assert!(
                refused.is_err(),
                "refuse recommendations when there is no Captain"
            );
            assert!(workspace.chrome.captain_recommendations.is_empty());
        });
        clean_up(&root);
    }

    /// The Blocked wake-up message includes the current approval request and "you may reply with one
    /// line via fleet_recommend; do not answer".
    #[gpui::test]
    fn the_captain_is_told_how_to_recommend_when_a_task_waits_for_approval(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, settings_path) = scratch("wake");
        let (workspace, _storage, repository, cx) = open_fleet(&root, &settings_path, cx);
        let settle = |cx: &mut gpui::VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(3));
            cx.run_until_parked();
        };
        // First appointment: set the read position to the current end.
        workspace.update(cx, |workspace, cx| {
            workspace.request_captain_wake(&repository, cx)
        });
        settle(cx);
        let (permission, _answers) = request_permission(&workspace, "Bash: cargo test", cx);
        workspace.update(cx, |workspace, cx| {
            workspace.request_captain_wake(&repository, cx)
        });
        settle(cx);
        let panel = workspace.update(cx, |workspace, _| {
            workspace.project_sessions.projects[0].session.fleet_agents[0].clone()
        });
        panel.read_with(cx, |panel, _| {
            let seat = panel
                .seat_thread(captain::CAPTAIN_SEAT)
                .expect("Captain wakes up");
            // The wake-up message is stacked as a mycoder notice (a ◇ line, FLEET §3.6), not as
            // a human utterance.
            let delivered = panel
                .transcript_lines(seat, usize::MAX)
                .into_iter()
                .rev()
                .find(|(bullet, _)| bullet.as_ref() == "◇")
                .map(|(_, text)| text)
                .unwrap_or_default();
            assert!(
                delivered.contains("→ blocked"),
                "unread ledger: {delivered}"
            );
            assert!(
                delivered.contains("fleet_recommend"),
                "guidance for the recommendation tool: {delivered}"
            );
            assert!(
                delivered.contains(&format!("permission_id={permission}")),
                "pass the current request id: {delivered}"
            );
        });
        clean_up(&root);
    }
}
