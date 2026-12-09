use super::*;

/// A pending permission request (state held in the UI while `session/request_permission` is outstanding).
/// Sending the chosen option's index to `respond` makes acp_client reply (the current turn of this thread is
/// blocked until then). A card is shown above the composer until the user answers.
/// A question with choices posed by the agent (Elicitation). A card is shown above the composer until answered
/// (assumed not to coexist with a permission card; if both arrive, the permission card takes priority).
pub(crate) struct PendingElicitation {
    /// The question text (`CreateElicitationRequest.message`).
    pub(crate) message: SharedString,
    /// Selectable fields (after acp_client has rejected unsupported form types).
    pub(crate) fields: Vec<ElicitationField>,
    /// Current selections per field (field.name → chosen values). Single-select has one element; multi-select
    /// toggles on each click. It becomes enabled once **every field has been answered** (selected or typed in free text),
    /// and "Answer" is enabled.
    pub(crate) selections: std::collections::BTreeMap<String, Vec<String>>,
    /// Free-text fields (O17): field.name → input. Only present for questions with an Other option.
    pub(crate) custom_inputs: std::collections::BTreeMap<String, Entity<EditorView>>,
    /// Copies of free-text input (field.name → current text). Rendering and the "answered" check read these.
    pub(crate) custom_texts: std::collections::BTreeMap<String, String>,
    /// Answer channel: `Some(selections)` = Accept / `None` = Decline. Dropping it also declines.
    pub(crate) respond: mpsc::UnboundedSender<Option<Vec<(String, Vec<String>)>>>,
    /// Time the question arrived (Action Required sorts by longest wait, O12).
    pub(crate) since: std::time::Instant,
    /// Subscriptions for free-text fields (copies and Enter confirmation). Removed along with the question.
    pub(crate) _subscriptions: Vec<gpui::Subscription>,
}

impl PendingElicitation {
    /// Build the question-card state. For questions with an Other option, prepare a free-text field (O17), subscribe to
    /// its copies and Enter confirmation. `thread_id` is the key to re-derive the question's thread from the subscription (indices shift).
    pub(crate) fn new(
        thread_id: &str,
        message: String,
        fields: Vec<ElicitationField>,
        respond: mpsc::UnboundedSender<Option<Vec<(String, Vec<String>)>>>,
        theme: &Theme,
        color: Hsla,
        cx: &mut Context<AgentPanel>,
    ) -> Self {
        let mut custom_inputs = std::collections::BTreeMap::new();
        let mut subscriptions = Vec::new();
        for field in fields.iter().filter(|field| field.custom_answer.is_some()) {
            // Confirm on Enter (do not emit Submit for the Enter that confirms IME composition).
            let input = cx.new(|cx| EditorView::plain(theme.clone(), color, true, cx));
            let (thread, name) = (thread_id.to_string(), field.name.clone());
            subscriptions.push(cx.observe(&input, move |panel, input, cx| {
                let text = input.read(cx).plain_text();
                panel.note_custom_answer(&thread, &name, text, cx);
            }));
            let thread = thread_id.to_string();
            subscriptions.push(cx.subscribe(
                &input,
                move |panel, _input, event: &ComposerEvent, cx| {
                    if matches!(event, ComposerEvent::Submit) {
                        panel.submit_elicitation_from_input(&thread, cx);
                    }
                },
            ));
            custom_inputs.insert(field.name.clone(), input);
        }
        Self {
            message: SharedString::from(message),
            fields,
            selections: std::collections::BTreeMap::new(),
            custom_inputs,
            custom_texts: std::collections::BTreeMap::new(),
            respond,
            since: std::time::Instant::now(),
            _subscriptions: subscriptions,
        }
    }

    /// Current free-text value (trimmed; empty if nothing typed).
    pub(crate) fn custom_text(&self, field_name: &str) -> &str {
        self.custom_texts
            .get(field_name)
            .map(|text| text.trim())
            .unwrap_or("")
    }

    /// Whether the question is answered: selected an option or typed free text (O17).
    pub(crate) fn answered(&self, field: &ElicitationField) -> bool {
        let picked = self
            .selections
            .get(&field.name)
            .is_some_and(|values| !values.is_empty());
        picked || (field.custom_answer.is_some() && !self.custom_text(&field.name).is_empty())
    }

    /// The answer to return. `Some` only when every field is answered. Selections include only chosen questions; free text includes typed
    /// questions under the Other field's name (both if both exist; the agent decides how to interpret them).
    pub(crate) fn answers(&self) -> Option<Vec<(String, Vec<String>)>> {
        if !self.fields.iter().all(|field| self.answered(field)) {
            return None;
        }
        let mut answers = Vec::new();
        for field in &self.fields {
            if let Some(values) = self
                .selections
                .get(&field.name)
                .filter(|values| !values.is_empty())
            {
                answers.push((field.name.clone(), values.clone()));
            }
            let text = self.custom_text(&field.name);
            if let Some(custom_name) = field.custom_answer.as_ref().filter(|_| !text.is_empty()) {
                answers.push((custom_name.clone(), vec![text.to_string()]));
            }
        }
        Some(answers)
    }
}

pub(crate) struct PendingPermission {
    /// Correlation key for one permission request (a new value per request). Prevents a remote response and the Captain's recommendation (workspace)
    /// from being attached to a different approval that reused the same index.
    pub(crate) remote_id: String,
    pub(crate) title: SharedString,
    pub(crate) diffs: Vec<PermissionDiff>,
    /// Actual arguments of tools without a diff (Bash/Fetch/MCP), as formatted JSON. Shown verbatim on the approval card
    /// to always reveal "what will be executed" (tool poisoning defense, ACP #1979 / GHSA-f2g4).
    pub(crate) raw_input: Option<SharedString>,
    pub(crate) options: Vec<PermissionChoice>,
    pub(crate) respond: mpsc::UnboundedSender<usize>,
    /// Time the request entered the pending state. Drives the mascot's staged animation (pray first, then panic with a hand on the cheek if it drags on).
    pub(crate) since: std::time::Instant,
    /// Chat: attachments remembered as write-permitted when "Allow in this chat from now on" is chosen.
    /// If non-empty, this is the Chat confirmation card (`chat.rs`).
    pub(crate) chat_grantable: Vec<PathBuf>,
}

/// One choice button for a permission request. Style varies by kind (Allow = thread color / Deny = neutral).
/// Clicking passes the index to [`AgentPanel::answer_permission`].
/// Round long labels with middle ellipsis (e.g. `Always Allow access to /very/long/path`).
/// Both ends of a path are meaningful, so drop the middle. Show the full text in a tooltip.
pub(crate) fn ellipsize_middle(text: &str, max_chars: usize) -> SharedString {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return SharedString::from(text.to_string());
    }
    let head = max_chars / 2;
    let tail = max_chars - head - 1;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(chars[chars.len() - tail..].iter());
    SharedString::from(out)
}

/// One approval button. Labels are chosen by the ACP agent (no length limit), so
/// use middle ellipsis to keep it inside the card at any dock width.
pub(crate) const PERMISSION_LABEL_MAX_CHARS: usize = 42;

pub(crate) fn permission_button(
    index: usize,
    option: &PermissionChoice,
    color: Hsla,
    theme: &Theme,
    cx: &mut Context<AgentPanel>,
) -> gpui::AnyElement {
    let label = ellipsize_middle(&option.label, PERMISSION_LABEL_MAX_CHARS);
    let truncated = label.as_ref() != option.label;
    let base = div()
        .id(("permission-option", index))
        .flex()
        .flex_none()
        .items_center()
        .px(px(11.))
        .py(px(3.))
        .rounded(px(6.))
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .child(label)
        .when(truncated, |element| {
            element.tooltip(Tooltip::text(option.label.clone(), theme.clone()))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _window, cx| this.answer_permission(index, cx)),
        );
    // Allow-type options come forward in the thread color. Deny/unknown are neutral (outlined) with a meaningful color on hover.
    match option.kind {
        PermissionKind::Allow => base
            .bg(color)
            .text_color(theme.bg0)
            .hover(|style| style.opacity(0.85))
            .into_any_element(),
        PermissionKind::AllowAlways => base
            .border_1()
            .border_color(color.alpha(0.7))
            .text_color(color)
            .hover(|style| style.bg(theme.bg3))
            .into_any_element(),
        PermissionKind::Reject | PermissionKind::RejectAlways => base
            .border_1()
            .border_color(theme.border)
            .text_color(theme.fg1)
            .hover(|style| style.text_color(theme.err).border_color(theme.err))
            .into_any_element(),
        PermissionKind::Other => base
            .border_1()
            .border_color(theme.border)
            .text_color(theme.fg1)
            .hover(|style| style.text_color(theme.fg0))
            .into_any_element(),
    }
}

/// Diff tones (added = ok / removed = err / context = fg2; text color only, no surface fill, per UI-SPEC color rules).
#[derive(Clone, Copy)]
pub(crate) enum DiffTone {
    Context,
    Removed,
    Added,
}

/// Show one edit diff (file path + compact line diff), in monospace.
pub(crate) fn render_diff(
    diff: &PermissionDiff,
    theme: &Theme,
    code_font: SharedString,
) -> impl IntoElement {
    let lines = compact_line_diff(diff.old_text.as_deref(), &diff.new_text);
    let body = div()
        .flex()
        .flex_col()
        .rounded(px(6.))
        .bg(theme.bg1)
        .border_1()
        .border_color(theme.border)
        .overflow_hidden()
        .child(
            div()
                .px(px(9.))
                .py(px(4.))
                .border_b_1()
                .border_color(theme.border)
                .font_family(code_font.clone())
                .text_size(px(10.5))
                .text_color(theme.fg1)
                .child(SharedString::from(diff.path.clone())),
        );
    let mut rows = div()
        .flex()
        .flex_col()
        .px(px(9.))
        .py(px(5.))
        .font_family(code_font.clone())
        .text_size(px(11.));
    for (tone, text) in lines {
        let (prefix, tone_color) = match tone {
            DiffTone::Context => (" ", theme.fg2),
            DiffTone::Removed => ("−", theme.err),
            DiffTone::Added => ("+", theme.ok),
        };
        rows = rows.child(
            div()
                .text_color(tone_color)
                .child(format!("{prefix} {text}")),
        );
    }
    body.child(rows)
}

/// Trim the common prefix/suffix from the full before/after texts to build compact diff lines (for preview).
/// Sufficient for a single-region edit (typical for Claude); multiple regions are approximated by merging the middle into one block.
pub(crate) fn compact_line_diff(old: Option<&str>, new: &str) -> Vec<(DiffTone, String)> {
    const CONTEXT: usize = 2;
    const MAX_SIDE: usize = 14; // max lines for removed/added each
    let new_lines: Vec<&str> = new.lines().collect();
    let Some(old) = old else {
        // New file: everything is Added (capped).
        return cap_lines(&new_lines, DiffTone::Added, MAX_SIDE);
    };
    let old_lines: Vec<&str> = old.lines().collect();

    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let removed = &old_lines[prefix..old_lines.len() - suffix];
    let added = &new_lines[prefix..new_lines.len() - suffix];

    let mut out = Vec::new();
    // Leading context (CONTEXT lines at the end of the prefix).
    for line in &old_lines[prefix.saturating_sub(CONTEXT)..prefix] {
        out.push((DiffTone::Context, line.to_string()));
    }
    out.extend(cap_lines(removed, DiffTone::Removed, MAX_SIDE));
    out.extend(cap_lines(added, DiffTone::Added, MAX_SIDE));
    // Trailing context (CONTEXT lines at the start of the suffix).
    for line in old_lines[old_lines.len() - suffix..].iter().take(CONTEXT) {
        out.push((DiffTone::Context, line.to_string()));
    }
    out
}

/// Render up to `max` lines of a group with the given tone; summarize the rest as "… (N more lines)".
pub(crate) fn cap_lines(lines: &[&str], tone: DiffTone, max: usize) -> Vec<(DiffTone, String)> {
    let mut out: Vec<(DiffTone, String)> = lines
        .iter()
        .take(max)
        .map(|line| (tone, line.to_string()))
        .collect();
    if lines.len() > max {
        out.push((tone, i18n::t!("agent.more_lines", "n" => lines.len() - max)));
    }
    out
}

/// Text explaining why an agent cannot be launched. For added agents, verbalize the reason ([`acp_client::LaunchError`]);
/// for everything else (e.g. SSH down so lookup failed), use "Could not find: cause".
pub(crate) fn launch_error_text(error: &anyhow::Error) -> String {
    use acp_client::deploy::DeployError;
    use acp_client::LaunchError;
    match error.downcast_ref::<LaunchError>() {
        Some(LaunchError::NotInRegistry { id }) => {
            i18n::t!("agent.err_launch_not_in_registry", "id" => id)
        }
        Some(LaunchError::NoDistribution { platform }) => i18n::t!(
            "agent.err_launch_no_distribution",
            "platform" => platform.as_deref().unwrap_or("?")
        ),
        Some(LaunchError::NeedsNode) => i18n::t!("agent.err_launch_needs_node"),
        Some(LaunchError::NeedsUv) => i18n::t!("agent.err_launch_needs_uv"),
        Some(LaunchError::NotDeployed) => i18n::t!("agent.err_launch_not_deployed"),
        Some(LaunchError::Deploy(DeployError::Download { url, reason })) => i18n::t!(
            "agent.err_deploy_download",
            "url" => url,
            "reason" => reason
        ),
        Some(LaunchError::Deploy(DeployError::ChecksumMismatch { expected, actual })) => i18n::t!(
            "agent.err_deploy_checksum",
            "expected" => expected,
            "actual" => actual
        ),
        Some(LaunchError::Deploy(DeployError::UnsafeArchive(entry))) => {
            i18n::t!("agent.err_deploy_unsafe", "entry" => entry)
        }
        Some(LaunchError::Deploy(other)) => {
            i18n::t!("agent.err_deploy_other", "reason" => other.to_string())
        }
        None => i18n::t!("agent.err_agent_lookup", "message" => &format!("{error:#}")),
    }
}

/// One line left in the transcript when a session fails. For an immediate exit ([`acp_client::AgentExited`]),
/// write only how it ended and **omit stderr** (the transcript is persisted and stderr may contain secrets,
/// so it is shown only on a screen-only card). Otherwise use `{:#}` to include the whole anyhow cause chain (e.g. "ACP session
/// exited abnormally: ACP initialize did not respond for 30 seconds (silent hang)"). `to_string()` would show only the top context,
/// burying the silent-handshake hang.
pub(crate) fn session_error_text(error: &anyhow::Error) -> String {
    if let Some(rejected) = error.downcast_ref::<acp_client::connections::ProviderRejected>() {
        return i18n::t!(
            "agent.connection_provider_rejected",
            "connection" => &rejected.connection,
            "reason" => &rejected.reason
        );
    }
    match error.downcast_ref::<acp_client::AgentExited>() {
        Some(exited) => i18n::t!("agent.err_agent_exited", "status" => exit_status_text(exited)),
        None => format!("{error:#}"),
    }
}

/// Words for how something ended (exit code N / signal N / unknown).
pub(crate) fn exit_status_text(exited: &acp_client::AgentExited) -> String {
    match (exited.code, exited.signal) {
        (Some(code), _) => i18n::t!("agent.exit_code", "code" => code),
        (None, Some(signal)) => i18n::t!("agent.exit_signal", "signal" => signal),
        (None, None) => i18n::t!("agent.exit_unknown"),
    }
}

/// Notice emitted to the transcript after deploying a binary (verified / no checksum value / launched a stale local version).
pub(crate) fn deploy_notes(outcome: &acp_client::DeployOutcome) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(newer) = &outcome.fallback_from {
        notes.push(i18n::t!(
            "agent.deploy_fallback",
            "new" => newer,
            "version" => &outcome.version
        ));
    } else if outcome.verified {
        notes.push(i18n::t!("agent.deploy_verified"));
    }
    if !outcome.verified {
        notes.push(i18n::t!("agent.deploy_unverified"));
    }
    notes
}

/// Translate `agent_servers.<id>` in `settings.json` into acp_client's terms.
///
/// Only this layer knows the settings schema (`type: custom` / `type: registry`). acp_client only receives
/// "replace the command / just add env vars", keeping dependency direction clean.
pub(crate) fn agent_server_override(agent_id: &str, cx: &App) -> Option<acp_client::AgentOverride> {
    let setting = settings::get(cx).agent_servers.get(agent_id)?.clone();
    Some(match setting {
        settings_core::AgentServerSetting::Custom {
            command, args, env, ..
        } => acp_client::AgentOverride {
            command: Some(command),
            args,
            env,
        },
        settings_core::AgentServerSetting::Registry { env, .. } => acp_client::AgentOverride {
            command: None,
            args: Vec::new(),
            env,
        },
    })
}

/// Whether a permission-mode id is "proceed without asking" (O16): Claude Code's `bypassPermissions` (and any id with "bypass"
/// in its name), Qwen Code's `yolo`, and Codex's `full-access`. For threads with such an id, if the agent still asks for
/// permission, auto-allow in the UI too (so a mode-switch race window does not block the user).
/// Title for a confirmation card. Show connector tools as `Gmail · list_labels` (do not expose internal names).
pub(crate) fn connector_card_title(title: &SharedString) -> SharedString {
    match settings_core::parse_connector_tool(title) {
        Some((key, tool)) => {
            let service = key
                .strip_prefix("claude_ai_")
                .unwrap_or(key)
                .replace('_', " ");
            SharedString::from(format!("{service} · {tool}"))
        }
        None => title.clone(),
    }
}

impl AgentPanel {
    /// For Control's Action Required queue (P3): material for a pending-approval card.
    /// options are `(index to return to respond, kind, display label)` — indices keep ACP's advertised order.
    pub fn permission_card(&self, thread_index: usize) -> Option<PermissionCard> {
        let thread = self.threads.get(thread_index)?;
        let pending = thread.pending_permission.as_ref()?;
        Some(PermissionCard {
            id: SharedString::from(pending.remote_id.clone()),
            title: pending.title.clone(),
            options: pending
                .options
                .iter()
                .enumerate()
                .map(|(index, option)| {
                    (index, option.kind, SharedString::from(option.label.clone()))
                })
                .collect(),
            waited_secs: pending.since.elapsed().as_secs(),
            diff_files: pending.diffs.len(),
        })
    }

    /// For Action Required (O12): material for a waiting-question card (question text and wait time). Choose the answer on the thread's card
    /// (choices may span multiple fields, so they are not listed on the Action Required card).
    pub fn question_card(&self, thread_index: usize) -> Option<QuestionCard> {
        let thread = self.threads.get(thread_index)?;
        let pending = thread.pending_elicitation.as_ref()?;
        Some(QuestionCard {
            message: pending.message.clone(),
            waited_secs: pending.since.elapsed().as_secs(),
        })
    }

    /// Derive the current index from a thread's persistent id (destination when an OS notification is clicked, O12).
    /// Indices shift when tabs close, so notifications carry the id and re-derive it here.
    pub fn thread_position(&self, thread_id: &str) -> Option<usize> {
        self.thread_index_by_id(thread_id)
    }

    /// Color of the thread with the given persistent id (used for row marks in notification history, O13). None if closed.
    pub fn thread_color_by_id(&self, thread_id: &str) -> Option<Hsla> {
        self.thread_index_by_id(thread_id)
            .and_then(|index| self.threads.get(index))
            .map(|thread| thread.color)
    }

    /// Persistent id of the thread at the current index (inverse of [`Self::thread_position`]). The side that remembers a destination
    /// (the change-review destination menu, R07) holds this rather than an index and re-derives right before sending.
    pub fn thread_id(&self, thread_index: usize) -> Option<SharedString> {
        self.threads
            .get(thread_index)
            .map(|thread| SharedString::from(thread.id.clone()))
    }

    /// Respond to a pending approval on an **arbitrary thread** (Control's inline allow/deny, P3).
    /// Same path as the active thread's approval card (the checkpoint was recorded on receipt).
    pub fn respond_permission(
        &mut self,
        thread_index: usize,
        option_index: usize,
        cx: &mut Context<Self>,
    ) {
        let mut grants_changed = false;
        let mut always_allowed_connector_tool = None;
        if let Some(thread) = self.threads.get_mut(thread_index) {
            if let Some(pending) = thread.pending_permission.take() {
                let mut answer = option_index;
                // Chat's "Allow in this chat from now on": mycoder remembers it, but returns a
                // **one-time** allowance to the agent (always returning Allow would make the agent change its own mode).
                let chose_always = pending
                    .options
                    .get(option_index)
                    .is_some_and(|option| option.kind == PermissionKind::AllowAlways);
                // "Always allow" for a connector tool is remembered in settings; return a one-time allowance to the agent
                // (mycoder keeps the decision so it can be reverted in settings).
                let connector_tool = settings_core::parse_connector_tool(&pending.title)
                    .map(|(key, tool)| (key.to_string(), tool.to_string()));
                if chose_always && connector_tool.is_some() {
                    always_allowed_connector_tool = connector_tool;
                    answer = pending
                        .options
                        .iter()
                        .position(|option| option.kind == PermissionKind::Allow)
                        .unwrap_or(option_index);
                } else if chose_always && thread.chat.is_some() {
                    if let Some(chat) = thread.chat.as_mut() {
                        for path in &pending.chat_grantable {
                            if !chat.write_grants.contains(path) {
                                chat.write_grants.push(path.clone());
                                grants_changed = true;
                            }
                        }
                    }
                    answer = pending
                        .options
                        .iter()
                        .position(|option| option.kind == PermissionKind::Allow)
                        .unwrap_or(option_index);
                }
                pending.respond.unbounded_send(answer).ok();
            }
        }
        if let Some((key, tool)) = always_allowed_connector_tool {
            let saved = settings::set_connector_tool_level(
                cx,
                &key,
                tool,
                settings_core::ConnectorToolLevel::Allow,
            );
            if let Err(error) = saved {
                eprintln!("Could not save connector permissions: {error:#}");
            }
        }
        if grants_changed {
            self.persist_chat_state(thread_index);
        }
        self.sync_running_registry(cx);
        cx.notify();
    }

    /// Press one Elicitation choice (active thread). Replace for single-select;
    /// **toggle** for multi-select (press again to deselect). A question with exactly one single-select field (four choices)
    /// submits immediately on selection; otherwise collect choices and confirm with "Answer".
    pub(crate) fn choose_elicitation_option(
        &mut self,
        field_name: String,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let submit_now = if let Some(thread) = self.threads.get_mut(self.active) {
            let Some(pending) = thread.pending_elicitation.as_mut() else {
                return;
            };
            let multi = pending
                .fields
                .iter()
                .find(|field| field.name == field_name)
                .is_some_and(|field| field.multi);
            let selected = pending.selections.entry(field_name).or_default();
            if multi {
                match selected.iter().position(|chosen| chosen == &value) {
                    Some(index) => {
                        selected.remove(index);
                    }
                    None => selected.push(value),
                }
            } else {
                *selected = vec![value];
            }
            // With multi-select we cannot tell when selection is finished, so always wait for "Answer".
            !multi && pending.fields.len() == 1
        } else {
            return;
        };
        if submit_now {
            self.submit_elicitation(cx);
        } else {
            cx.notify();
        }
    }

    /// Submit an Elicitation answer (active thread; returns Accept only when every field is answered).
    pub(crate) fn submit_elicitation(&mut self, cx: &mut Context<Self>) {
        self.submit_elicitation_at(self.active, cx);
    }

    /// Submit the answer to the question at `thread_index`. If any question is unanswered, do nothing and return false.
    pub(crate) fn submit_elicitation_at(
        &mut self,
        thread_index: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return false;
        };
        let Some(answers) = thread
            .pending_elicitation
            .as_ref()
            .and_then(PendingElicitation::answers)
        else {
            return false; // an unanswered question remains, so do not submit yet
        };
        if let Some(pending) = thread.pending_elicitation.take() {
            pending.respond.unbounded_send(Some(answers)).ok();
        }
        self.sync_running_registry(cx);
        cx.notify();
        true
    }

    /// Free-text input changed (O17). Update the copy and redraw (the enabled state of "Answer" may change).
    pub(crate) fn note_custom_answer(
        &mut self,
        thread_id: &str,
        field_name: &str,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self
            .thread_index_by_id(thread_id)
            .and_then(|index| self.threads[index].pending_elicitation.as_mut())
        else {
            return;
        };
        if pending.custom_texts.get(field_name) != Some(&text) {
            pending.custom_texts.insert(field_name.to_string(), text);
            cx.notify();
        }
    }

    /// Enter in a free-text field (O17): confirm that question. Once confirmed, the input disappears with the card, so
    /// return focus to the composer (otherwise keys go nowhere).
    pub(crate) fn submit_elicitation_from_input(
        &mut self,
        thread_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.thread_index_by_id(thread_id) else {
            return;
        };
        if !self.submit_elicitation_at(index, cx) {
            return;
        }
        let composer = self.composer.read(cx).focus_handle(cx);
        if let Some(window) = cx.active_window() {
            // Err = the window closed; there is nowhere to return focus.
            window
                .update(cx, |_, window, cx| window.focus(&composer, cx))
                .ok();
        }
    }

    /// Whether a free-text field on the active thread's question card has focus.
    pub(crate) fn elicitation_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.threads
            .get(self.active)
            .and_then(|thread| thread.pending_elicitation.as_ref())
            .is_some_and(|pending| {
                pending
                    .custom_inputs
                    .values()
                    .any(|input| input.read(cx).focus_handle(cx).contains_focused(window, cx))
            })
    }

    /// When a card click resolves a question, return focus from its free-text field to the composer.
    pub(crate) fn refocus_after_elicitation(
        &self,
        input_had_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resolved = self
            .threads
            .get(self.active)
            .is_none_or(|thread| thread.pending_elicitation.is_none());
        if input_had_focus && resolved {
            self.focus_composer(window, cx);
        }
    }

    /// Decline to answer an Elicitation. Collapse the card and return "no answer" to the agent.
    pub(crate) fn decline_elicitation(&mut self, cx: &mut Context<Self>) {
        if let Some(thread) = self.threads.get_mut(self.active) {
            if let Some(pending) = thread.pending_elicitation.take() {
                pending.respond.unbounded_send(None).ok();
            }
        }
        self.sync_running_registry(cx);
        cx.notify();
    }
}

impl AgentPanel {
    /// Respond to a pending permission request with the **index** of the chosen option (allow/deny button click).
    /// Sending to `respond` makes acp_client unblock and return `Selected(option_id)` to the agent.
    /// The checkpoint and colored link were recorded on receipt of PermissionRequest (the M12-2 single path).
    pub(crate) fn answer_permission(&mut self, option_index: usize, cx: &mut Context<Self>) {
        self.respond_permission(self.active, option_index, cx); // same path as Control's inline action (P3)
    }
}

impl AgentPanel {
    /// Card for a pending permission request (just above the composer): tool name, edit diff, allow/deny buttons.
    /// It blocks the turn, so keep it always visible even while the transcript scrolls.
    /// Show an Elicitation (question with choices) as a card above the composer: question text + each field's
    /// choice buttons + free-text field (only for questions with Other, O17) + footer ("Answer", always "Don't answer").
    /// A question with exactly one single-select field submits on selection, so no "Answer" button is shown
    /// (it appears only when free text was typed; the typed text is sent along with the chosen option).
    /// Questions with multi-select (toggle) always show the confirm button because we cannot tell when selection is finished.
    /// Returns None if empty.
    pub(crate) fn render_elicitation_card(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let thread = self.threads.get(self.active)?;
        let pending = thread.pending_elicitation.as_ref()?;
        let theme = self.theme.clone();
        let color = thread.color;
        let message = pending.message.clone();
        let fields = pending.fields.clone();
        let selections = pending.selections.clone();
        // Labels are needed when there are multiple fields or a field uses toggles.
        let labelled = fields.len() > 1 || fields.iter().any(|field| field.multi);
        // The confirm button also appears when free text was typed (an answer written without selecting is sent by pressing it, O17).
        let wrote_custom = fields
            .iter()
            .any(|field| !pending.custom_text(&field.name).is_empty());
        let needs_submit = labelled || wrote_custom;
        let all_selected = pending.answers().is_some();

        let mut card = div()
            .id("elicitation-card")
            .mx(px(12.))
            .mb(px(8.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(9.))
            .overflow_hidden()
            .bg(theme.bg2)
            .border_1()
            .border_color(color.alpha(0.6))
            .px(px(11.))
            .py(px(9.))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.fg0)
                    .child(message),
            );

        let mut option_id = 0usize;
        for field in &fields {
            let mut group = div().flex().flex_col().gap(px(4.));
            if labelled {
                group = group.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(field.label.clone())),
                );
            }
            let mut options_row = div().flex().flex_wrap().gap(px(6.));
            for option in &field.options {
                let selected = selections
                    .get(&field.name)
                    .is_some_and(|values| values.contains(&option.value));
                let field_name = field.name.clone();
                let value = option.value.clone();
                option_id += 1;
                options_row = options_row.child(
                    div()
                        .id(("elicit-option", option_id))
                        .px(px(9.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if selected { color } else { theme.border })
                        .bg(if selected { theme.bg3 } else { theme.bg1 })
                        .text_size(px(11.5))
                        .text_color(if selected { theme.fg0 } else { theme.fg1 })
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(SharedString::from(option.title.clone()))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |panel, _, window, cx| {
                                cx.stop_propagation();
                                let input_had_focus = panel.elicitation_input_focused(window, cx);
                                panel.choose_elicitation_option(
                                    field_name.clone(),
                                    value.clone(),
                                    cx,
                                );
                                panel.refocus_after_elicitation(input_had_focus, window, cx);
                            }),
                        ),
                );
            }
            group = group.child(options_row);
            // Free-text field (O17): write instead of selecting, or add to a selected option (append for multi-select).
            if let Some(input) = pending.custom_inputs.get(&field.name) {
                let blank = pending
                    .custom_texts
                    .get(&field.name)
                    .is_none_or(|text| text.is_empty());
                let written = !pending.custom_text(&field.name).is_empty();
                let placeholder = if field.multi {
                    i18n::t!("agent.elicitation_custom_multi")
                } else {
                    i18n::t!("agent.elicitation_custom_single")
                };
                group = group.child(
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if written { color } else { theme.border })
                        .bg(theme.bg1)
                        .text_size(px(11.5))
                        .child(
                            div()
                                .relative()
                                // Without an explicit height it collapses to one line and the text is invisible (same as the search field).
                                .h(px(18.))
                                .child(input.clone())
                                .when(blank, |slot| {
                                    slot.child(
                                        div()
                                            .absolute()
                                            .top(px(0.))
                                            .left(px(1.))
                                            .text_color(theme.fg2)
                                            .child(SharedString::from(placeholder)),
                                    )
                                }),
                        ),
                );
            }
            card = card.child(group);
        }

        let mut footer = div().flex().items_center().gap(px(8.));
        if needs_submit {
            footer = footer.child(
                div()
                    .id("elicitation-submit")
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(if all_selected { color } else { theme.border })
                    .text_size(px(11.))
                    .text_color(if all_selected { theme.fg0 } else { theme.fg2 })
                    .when(all_selected, |element| {
                        element.cursor_pointer().hover(|style| style.bg(theme.bg3))
                    })
                    .child(SharedString::from(i18n::t!("agent.elicitation_submit")))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|panel, _, window, cx| {
                            cx.stop_propagation();
                            let input_had_focus = panel.elicitation_input_focused(window, cx);
                            panel.submit_elicitation(cx);
                            panel.refocus_after_elicitation(input_had_focus, window, cx);
                        }),
                    ),
            );
        }
        footer = footer.child(
            div()
                .id("elicitation-decline")
                .text_size(px(11.))
                .text_color(theme.fg2)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.fg0))
                .child(SharedString::from(i18n::t!("agent.elicitation_decline")))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|panel, _, window, cx| {
                        cx.stop_propagation();
                        let input_had_focus = panel.elicitation_input_focused(window, cx);
                        panel.decline_elicitation(cx);
                        panel.refocus_after_elicitation(input_had_focus, window, cx);
                    }),
                ),
        );
        card = card.child(footer);
        Some(card.into_any_element())
    }

    /// Session-disconnected mark (just above the composer): one sentence about what happened plus a "Resume" chip. Styled like a queued-prompt
    /// chip (text chip, 1px border, 10.5px). A one-line note during/just after resume (continued or not)
    /// is also shown faintly in the same place and cleared on the next turn start (2026-09-08).
    pub(crate) fn render_session_banner(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let thread = self.threads.get(self.active)?;
        let theme = self.theme.clone();
        if thread.session_lost {
            // When the agent exited immediately after launch, the reason card ([`Self::render_exit_card`]) serves the same role.
            if thread.startup_exit.is_some() {
                return None;
            }
            let index = self.active;
            let banner = self.session_lost_banner_text();
            return Some(
                div()
                    .id("session-lost")
                    .mx(px(12.))
                    .mb(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(7.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .px(px(9.))
                    .py(px(5.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(theme.fg1)
                            .child(SharedString::from(banner)),
                    )
                    .child(
                        div()
                            .id("session-resume")
                            .flex_none()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(10.5))
                            .text_color(theme.fg1)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                            .child(SharedString::from(i18n::t!("agent.session_resume")))
                            .tooltip(Tooltip::text(
                                i18n::t!("agent.session_resume_tip"),
                                theme.clone(),
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |panel, _, _window, cx| {
                                    cx.stop_propagation();
                                    panel.resume_session(index, cx);
                                }),
                            ),
                    )
                    .into_any_element(),
            );
        }
        let note = thread.session_note.clone()?;
        Some(
            div()
                .mx(px(12.))
                .mb(px(6.))
                .text_size(px(10.5))
                .text_color(theme.fg2)
                .child(note)
                .into_any_element(),
        )
    }
}

impl AgentPanel {
    /// "Re-login required" card (just above the composer, styled like an approval card). Expired auth differs from a normal error
    /// in that **the user can fix it with one terminal command**, so put the command to run and the reconnect path here.
    /// Reconnect re-sends the latest instruction to the same session (discarding neither conversation history nor adapter context).
    /// Card for an agent that exited immediately after launch (above the composer): heading "Exited immediately after launch" +
    /// agent name, how it ended, a "screen only, not saved" sentence, and the tail of stderr (monospace, scrolling within a height
    /// cap), plus "Resume" and "Close". stderr is neither persisted nor recorded ([`Thread::startup_exit`]).
    pub(crate) fn render_exit_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let thread = self.threads.get(self.active)?;
        let exited = thread.startup_exit.as_ref()?;
        let theme = self.theme.clone();
        let index = self.active;
        let stderr = if exited.stderr.is_empty() {
            i18n::t!("agent.exit_no_stderr")
        } else {
            exited.stderr.join("\n")
        };
        let button = |id: &'static str, label: String| {
            div()
                .id(id)
                .flex_none()
                .px(px(7.))
                .py(px(2.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(10.5))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        Some(
            div()
                .id("exit-card")
                .mx(px(12.))
                .mb(px(8.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .rounded(px(9.))
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border)
                .px(px(11.))
                .py(px(9.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .child(SharedString::from(i18n::t!("agent.exit_title"))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .text_color(theme.fg1)
                                .child(thread.agent.clone()),
                        )
                        .child(
                            button("exit-card-resume", i18n::t!("agent.session_resume"))
                                .tooltip(Tooltip::text(
                                    i18n::t!("agent.session_resume_tip"),
                                    theme.clone(),
                                ))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |panel, _, _window, cx| {
                                        cx.stop_propagation();
                                        panel.resume_session(index, cx);
                                    }),
                                ),
                        )
                        .child(
                            button("exit-card-dismiss", i18n::t!("agent.exit_dismiss"))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |panel, _, _window, cx| {
                                        cx.stop_propagation();
                                        panel.dismiss_exit_card(index, cx);
                                    }),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.fg1)
                        .child(SharedString::from(i18n::t!(
                            "agent.exit_body",
                            "status" => exit_status_text(exited)
                        ))),
                )
                .child(
                    div()
                        .id("exit-card-stderr")
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .rounded(px(6.))
                        .bg(theme.bg1)
                        .border_1()
                        .border_color(theme.border)
                        .px(px(8.))
                        .py(px(6.))
                        .font_family(ui::code_font(cx))
                        .text_size(px(11.))
                        .text_color(theme.fg0)
                        .child(SharedString::from(stderr)),
                )
                .into_any_element(),
        )
    }

    /// Close the "exited immediately" card (after reading the reason). The disconnected mark remains, so
    /// the usual "Disconnected" banner appears instead.
    pub(crate) fn dismiss_exit_card(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        if let Some(thread) = self.threads.get_mut(thread_index) {
            thread.startup_exit = None;
        }
        cx.notify();
    }

    pub(crate) fn render_auth_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let thread = self.threads.get(self.active)?;
        if !thread.auth_required {
            return None;
        }
        let theme = self.theme.clone();
        let color = thread.color;
        // If methods were advertised, show method buttons (ACP authenticate); otherwise show the command guidance.
        let choices = thread.auth_choices.clone();
        let login = thread.auth_login.clone();
        let detail = thread.auth_detail.clone();
        let login_command = acp_client::AgentKind::by_label(&thread.agent)
            .and_then(|kind| kind.login_command())
            .filter(|_| choices.is_empty());
        let body = match (&login, choices.is_empty(), login_command) {
            (Some(login), _, _) => {
                i18n::t!("agent.auth_login_running", "method" => &login.method)
            }
            (None, false, _) => i18n::t!("agent.auth_login_choose", "agent" => thread.agent),
            (None, true, Some(_)) => i18n::t!("agent.auth_required_body"),
            (None, true, None) => {
                i18n::t!("agent.auth_required_body_generic", "agent" => thread.agent)
            }
        };
        let title = if choices.is_empty() {
            i18n::t!("agent.auth_required_title")
        } else {
            i18n::t!("agent.auth_login_title")
        };
        let has_last_prompt = thread
            .entries
            .iter()
            .any(|entry| matches!(entry, Entry::User(_)));
        let reconnect_label = if has_last_prompt {
            i18n::t!("agent.auth_reconnect_resend")
        } else {
            i18n::t!("agent.auth_reconnect")
        };
        let button = |id: gpui::ElementId, label: String| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .px(px(11.))
                .py(px(3.))
                .rounded(px(6.))
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .child(SharedString::from(label))
        };
        let quiet_button = |id: gpui::ElementId, label: String| {
            button(id, label)
                .border_1()
                .border_color(theme.border)
                .text_color(theme.fg1)
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
        };
        let dismiss_label = if login.is_some() {
            i18n::t!("agent.auth_login_cancel")
        } else {
            i18n::t!("agent.auth_dismiss")
        };
        let login_url = login.as_ref().and_then(|login| login.url.clone());
        let show_reconnect = login.is_none();
        let reconnect = if choices.is_empty() {
            button("auth-reconnect".into(), reconnect_label)
                .bg(color)
                .text_color(theme.bg0)
                .hover(|style| style.opacity(0.85))
        } else {
            quiet_button("auth-reconnect".into(), reconnect_label)
        };
        let card = div()
            .id("auth-card")
            .mx(px(12.))
            .mb(px(8.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(9.))
            .overflow_hidden()
            .bg(theme.bg2)
            .border_1()
            .border_color(color.alpha(0.6))
            .px(px(11.))
            .py(px(9.))
            // Header: "Re-login required" + agent name
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(SharedString::from(title)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(theme.fg0)
                            .child(thread.agent.clone()),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.fg1)
                    .child(SharedString::from(body)),
            )
            // Reason the previous login failed (in the agent's own words).
            .when_some(detail, |card, detail| {
                card.child(
                    div()
                        .id("auth-detail")
                        .text_size(px(11.5))
                        .text_color(theme.fg0)
                        .child(SharedString::from(detail)),
                )
            })
            // Command to run (monospace, same box as an approval card's rawInput)
            .when_some(login_command, |card, command| {
                card.child(
                    div()
                        .id("auth-login-command")
                        .rounded(px(6.))
                        .bg(theme.bg1)
                        .border_1()
                        .border_color(theme.border)
                        .px(px(8.))
                        .py(px(6.))
                        .font_family(ui::code_font(cx))
                        .text_size(px(11.))
                        .text_color(theme.fg0)
                        .child(SharedString::from(command)),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    // Give every method equal weight (keep the agent's order; mycoder does not recommend one).
                    .when(login.is_none(), |row| {
                        row.children(choices.iter().enumerate().map(|(index, choice)| {
                            let choice = choice.clone();
                            quiet_button(("auth-method", index).into(), choice.name.clone())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        this.start_auth_login(choice.clone(), cx)
                                    }),
                                )
                        }))
                    })
                    .when_some(login_url, |row, url| {
                        row.child(
                            quiet_button(
                                "auth-open-browser".into(),
                                i18n::t!("agent.auth_login_open_browser"),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |_this, _, _window, cx| cx.open_url(&url)),
                            ),
                        )
                    })
                    .when(show_reconnect, |row| {
                        row.child(reconnect.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.reconnect_after_auth(cx)),
                        ))
                    })
                    .child(
                        quiet_button("auth-dismiss".into(), dismiss_label).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.dismiss_auth_card(cx)),
                        ),
                    ),
            );
        Some(card.into_any_element())
    }

    pub(crate) fn render_permission_card(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let thread = self.threads.get(self.active)?;
        let pending = thread.pending_permission.as_ref()?;
        let theme = self.theme.clone();
        let color = thread.color;

        // "Open in editor" (M12-6): open each diff as unified in a transient tab (compact display downgrades to a summary).
        let diff_payloads: Vec<(String, String, String)> = pending
            .diffs
            .iter()
            .map(|diff| {
                let name = std::path::Path::new(&diff.path)
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| diff.path.clone());
                (
                    name,
                    diff.old_text.clone().unwrap_or_default(),
                    diff.new_text.clone(),
                )
            })
            .collect();
        let mut card = div()
            .id("permission-card")
            .mx(px(12.))
            .mb(px(8.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(9.))
            .overflow_hidden()
            .bg(theme.bg2)
            .border_1()
            .border_color(color.alpha(0.6))
            .px(px(11.))
            .py(px(9.))
            .when(!diff_payloads.is_empty(), |card| {
                card.child(
                    div()
                        .id("permission-open-diff")
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .px(px(7.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme.border)
                        .text_size(px(10.5))
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(SharedString::from(i18n::t!("agent.open_diff_tab")))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |_panel, _, _window, cx| {
                                for (name, old_text, new_text) in diff_payloads.clone() {
                                    cx.emit(PanelEvent::OpenDiffRequest {
                                        title: name,
                                        old_text,
                                        new_text,
                                    });
                                }
                            }),
                        ),
                )
            })
            // Header: "Approval required" + tool title
            // The wrapping side (title) uses the `flex_1` + `min_w_0` pair (see "Rules for stretchable text" at the top).
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(SharedString::from(i18n::t!("agent.permission_needed"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(theme.fg0)
                            .child(connector_card_title(&pending.title)),
                    ),
            );

        // Tools without a diff (Bash/Fetch/MCP) show their actual arguments (rawInput) verbatim. Without this,
        // approving on the agent-supplied title alone cannot detect tool poisoning (ACP #1979 / GHSA-f2g4).
        // Make each line a child so newlines are reliably reflected (long lines wrap at the card width).
        if let Some(raw_input) = &pending.raw_input {
            let mut block = div()
                .id("permission-raw-input")
                .flex()
                .flex_col()
                .max_h(px(168.))
                .overflow_hidden()
                .rounded(px(6.))
                .bg(theme.bg1)
                .border_1()
                .border_color(theme.border)
                .px(px(8.))
                .py(px(6.))
                .font_family(ui::code_font(cx))
                .text_size(px(11.))
                .text_color(theme.fg1);
            for line in raw_input.lines() {
                block = block.child(SharedString::from(line.to_string()));
            }
            card = card.child(block);
        }

        // Show the edit diff (if any) as a diff review.
        for diff in &pending.diffs {
            card = card.child(render_diff(diff, &theme, ui::code_font(cx)));
        }

        // Allow/Deny button row (choices advertised by ACP; respond by index).
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .children(
                pending
                    .options
                    .iter()
                    .enumerate()
                    .filter(|(_, option)| {
                        // A connector's "Always allow" is remembered in settings, so show it in Chat too.
                        !(self.chat_mode
                            && option.kind == PermissionKind::AllowAlways
                            && pending.chat_grantable.is_empty()
                            && settings_core::parse_connector_tool(&pending.title).is_none())
                    })
                    .map(|(index, option)| permission_button(index, option, color, &theme, cx)),
            );
        card = card.child(buttons);

        Some(card.into_any_element())
    }
}
