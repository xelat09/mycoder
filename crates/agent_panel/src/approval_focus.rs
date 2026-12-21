//! Keyboard focus for the pending approval card (P3).
//!
//! One card is on screen at a time (the active thread's), and it is a single focus target:
//! a [`FocusHandle`] plus the index of the selected option. A new request always starts on
//! Reject, so a stray Enter can never approve something the human did not read.

use super::*;

/// Keyboard state of the pending approval card.
pub(crate) struct ApprovalFocus {
    /// Focus target of the card (a tab stop, created once with the panel).
    handle: FocusHandle,
    /// Index into the request's `options` (not into the visible subset; responses use this index).
    selected: Option<usize>,
    /// `remote_id` of the request `selected` belongs to. A different request resets the selection.
    request: Option<String>,
    /// Whether a long command/arguments body is expanded (P4). A new request folds it again.
    expanded: bool,
}

impl ApprovalFocus {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            // Tab reaches the card; `track_focus` on the card makes it focusable.
            handle: cx.focus_handle().tab_stop(true),
            selected: None,
            request: None,
            expanded: false,
        }
    }

    pub(crate) fn expanded(&self) -> bool {
        self.expanded
    }

    pub(crate) fn set_expanded(&mut self, expanded: bool) {
        self.expanded = expanded;
    }

    pub(crate) fn handle(&self) -> &FocusHandle {
        &self.handle
    }

    pub(crate) fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Forget the selection once the card is gone (answered, cancelled, turn ended).
    pub(crate) fn clear(&mut self) {
        self.selected = None;
        self.request = None;
        self.expanded = false;
    }

    /// Follow the active request. A new request starts on Reject (the safe default), and a
    /// selection that is no longer rendered falls back to it. `visible` = option indices on screen.
    pub(crate) fn sync(
        &mut self,
        remote_id: &str,
        options: &[PermissionChoice],
        visible: &[usize],
    ) {
        if self.request.as_deref() != Some(remote_id) {
            self.request = Some(remote_id.to_string());
            self.selected = default_option(options, visible);
            self.expanded = false;
        } else if self
            .selected
            .is_some_and(|selected| !visible.contains(&selected))
        {
            self.selected = default_option(options, visible);
        }
    }

    /// Move within the visible options, clamped (never wraps from Reject onto Allow by accident).
    pub(crate) fn move_selection(&mut self, delta: isize, visible: &[usize]) {
        if visible.is_empty() {
            self.selected = None;
            return;
        }
        let position = self
            .selected
            .and_then(|selected| visible.iter().position(|&index| index == selected));
        let next = match position {
            Some(position) => (position as isize + delta).clamp(0, visible.len() as isize - 1),
            None if delta < 0 => visible.len() as isize - 1,
            None => 0,
        } as usize;
        self.selected = Some(visible[next]);
    }

    /// Option to answer Esc with: Reject, else RejectAlways, else none (do nothing).
    pub(crate) fn deny_index(
        &self,
        options: &[PermissionChoice],
        visible: &[usize],
    ) -> Option<usize> {
        let kind = |index: usize| options.get(index).map(|option| option.kind);
        visible
            .iter()
            .copied()
            .find(|&index| kind(index) == Some(PermissionKind::Reject))
            .or_else(|| {
                visible
                    .iter()
                    .copied()
                    .find(|&index| kind(index) == Some(PermissionKind::RejectAlways))
            })
    }
}

/// The safe default selection: the Reject option when the agent offers one.
fn default_option(options: &[PermissionChoice], visible: &[usize]) -> Option<usize> {
    visible.iter().copied().find(|&index| {
        options
            .get(index)
            .is_some_and(|option| option.kind == PermissionKind::Reject)
    })
}

/// Indices of a request's options that are actually rendered. Chat hides an "Always allow" that
/// would remember nothing (responses still use the agent's index, so filtering happens only here).
pub(crate) fn visible_permission_options(
    chat_mode: bool,
    pending: &PendingPermission,
) -> Vec<usize> {
    pending
        .options
        .iter()
        .enumerate()
        .filter(|(_, option)| {
            !(chat_mode
                && option.kind == PermissionKind::AllowAlways
                && pending.chat_grantable.is_empty()
                && settings_core::parse_connector_tool(&pending.title).is_none())
        })
        .map(|(index, _)| index)
        .collect()
}

pub(crate) const PERMISSION_BODY_LINES: usize = 8;

/// A displayed string with invisible characters marked, plus the characters that were marked.
pub(crate) struct RevealedText {
    pub(crate) text: String,
    pub(crate) hidden: Vec<char>,
}

/// Invisible or deceptive: controls, bidi overrides/isolates, zero-width marks, BOM, tags (`\n` stays).
pub(crate) fn is_hidden_char(character: char) -> bool {
    (character < '\u{20}' && character != '\n')
        || matches!(character,
            '\u{7f}'..='\u{9f}' | '\u{ad}' | '\u{61c}' | '\u{180e}'
            | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// Replace every invisible character with a visible `[U+XXXX]` marker.
pub(crate) fn reveal_hidden_chars(text: &str) -> RevealedText {
    let mut out = RevealedText {
        text: String::with_capacity(text.len()),
        hidden: vec![],
    };
    for character in text.chars() {
        if is_hidden_char(character) {
            out.text.push_str(&format!("[U+{:04X}]", character as u32));
            out.hidden.push(character);
        } else {
            out.text.push(character);
        }
    }
    out
}

/// `[U+202E] [U+200B]` style list of the distinct invisible characters found, in order.
pub(crate) fn hidden_char_markers(hidden: &[char]) -> String {
    let mut seen: Vec<char> = Vec::new();
    for &character in hidden {
        if !seen.contains(&character) {
            seen.push(character);
        }
    }
    seen.iter()
        .map(|c| format!("[U+{:04X}]", *c as u32))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The command a request will run, if its arguments carry one (Bash `{"command": "ls"}`, codex argv).
pub(crate) fn permission_command(raw_input: Option<&str>) -> Option<String> {
    let input: serde_json::Value = serde_json::from_str(raw_input?).ok()?;
    for key in ["command", "cmd", "script"] {
        match input.get(key) {
            Some(serde_json::Value::String(command)) if !command.is_empty() => {
                return Some(command.clone());
            }
            Some(serde_json::Value::Array(parts)) => {
                let parts: Vec<&str> = parts.iter().filter_map(|part| part.as_str()).collect();
                if !parts.is_empty() {
                    return Some(parts.join(" "));
                }
            }
            _ => {}
        }
    }
    None
}

/// High-risk patterns (case-insensitive, whitespace-tolerant) as i18n reason keys. A heuristic,
/// not a guarantee: the card's wording says "check".
pub(crate) fn command_risks(command: &str) -> Vec<&'static str> {
    let text = command.to_lowercase();
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let has = |pattern: &str| compact.contains(pattern);
    let sudo = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w == "sudo");
    let download = text.contains("curl") || text.contains("wget");
    let checks = [
        (sudo, "agent.permission_risk_sudo"),
        // rm -rf / -fr / -r -f (whitespace is gone, so the flags sit together).
        (
            has("rm-rf") || has("rm-fr") || has("rm-r-f"),
            "agent.permission_risk_rm",
        ),
        (text.contains("mkfs"), "agent.permission_risk_mkfs"),
        (
            text.split_whitespace().any(|w| w == "dd") && has("of="),
            "agent.permission_risk_dd",
        ),
        (
            download
                && ["|sh", "|bash", "|zsh", "|python", "|perl"]
                    .iter()
                    .any(|s| has(s)),
            "agent.permission_risk_pipe_shell",
        ),
        (
            text.contains("chmod")
                && text.contains("777")
                && text.split_whitespace().any(|a| a == "/" || a == "/*"),
            "agent.permission_risk_chmod",
        ),
    ];
    checks
        .iter()
        .filter(|(hit, _)| *hit)
        .map(|(_, reason)| *reason)
        .collect()
}

pub(crate) fn alert_line(text: String, color: Hsla) -> gpui::Div {
    div()
        .text_size(px(10.5))
        .text_color(color)
        .child(SharedString::from(text))
}

/// The fold/expand line under a long approval body. Clicking it toggles the body (the card's
/// keyboard selection is untouched).
fn command_toggle(
    id: &'static str,
    label: String,
    expand: bool,
    theme: &Theme,
    cx: &mut Context<AgentPanel>,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .mt(px(3.))
        .text_size(px(10.5))
        .text_color(theme.fg2)
        .cursor_pointer()
        .hover(|style| style.text_color(theme.fg0))
        .child(SharedString::from(label))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |panel, _, _window, cx| panel.set_permission_expanded(expand, cx)),
        )
}

impl AgentPanel {
    /// Alerts, cwd, and the command/arguments body of the pending approval card (P4). The body is
    /// monospace, wrapped, and folded after [`PERMISSION_BODY_LINES`] with an explicit "show more"
    /// (never a silent middle cut).
    pub(crate) fn render_permission_context(
        &self,
        pending: &PendingPermission,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let command = permission_command(pending.raw_input.as_deref());
        let body = command
            .clone()
            .or_else(|| pending.raw_input.as_deref().map(str::to_string))
            .filter(|body| !body.is_empty());
        let mut hidden = reveal_hidden_chars(&pending.title).hidden;
        for text in pending
            .options
            .iter()
            .map(|option| option.label.as_str())
            .chain(pending.raw_input.as_deref())
        {
            hidden.extend(reveal_hidden_chars(text).hidden);
        }
        let risks = command.as_deref().map(command_risks).unwrap_or_default();
        let mut column = div().flex().flex_col().gap(px(6.));
        // Alerts, most important first: hidden characters, shell, risky patterns (heuristics).
        if !hidden.is_empty() || command.is_some() || !risks.is_empty() {
            let mut alerts = div()
                .id("permission-alerts")
                .debug_selector(|| "permission-alerts".to_string())
                .flex()
                .flex_col()
                .gap(px(2.));
            if !hidden.is_empty() {
                alerts = alerts.child(alert_line(
                    i18n::t!("agent.permission_hidden", "chars" => hidden_char_markers(&hidden)),
                    theme.err,
                ));
            }
            if command.is_some() {
                alerts = alerts.child(alert_line(
                    i18n::t!("agent.permission_runs_shell"),
                    theme.fg1,
                ));
            }
            for reason in risks {
                alerts = alerts.child(alert_line(
                    i18n::t!("agent.permission_risk", "reason" => i18n::t!(reason)),
                    theme.err,
                ));
            }
            column = column.child(alerts);
        }
        if let Some(cwd) = self.session_cwd(self.active) {
            column = column.child(
                div()
                    .id("permission-cwd")
                    .debug_selector(|| "permission-cwd".to_string())
                    .font_family(ui::code_font(cx))
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!(
                        "agent.permission_cwd",
                        "path" => display_path(&cwd)
                    ))),
            );
        }
        if let Some(body) = body {
            let expanded = self.approval_focus_expanded();
            let total = body.lines().count();
            let (lines, rest) = folded_lines(&body, expanded, PERMISSION_BODY_LINES);
            let mut block = div()
                .flex()
                .flex_col()
                .rounded(px(6.))
                .bg(theme.bg1)
                .border_1()
                .border_color(theme.border)
                .px(px(8.))
                .py(px(6.))
                .font_family(ui::code_font(cx))
                .text_size(px(11.))
                .text_color(theme.fg0)
                .children(
                    lines
                        .into_iter()
                        .map(|line| SharedString::from(reveal_hidden_chars(line).text)),
                );
            let toggle = if rest > 0 {
                Some((
                    "permission-show-more",
                    i18n::t!("agent.code_show_more", "n" => rest),
                    true,
                ))
            } else if expanded && total > PERMISSION_BODY_LINES {
                Some((
                    "permission-collapse",
                    i18n::t!("agent.code_collapse"),
                    false,
                ))
            } else {
                None
            };
            if let Some((id, label, expand)) = toggle {
                block = block.child(command_toggle(id, label, expand, theme, cx));
            }
            column = column.child(block);
        }
        column
    }
}

/// One approval button. Labels are chosen by the ACP agent (no length limit), so
/// use middle ellipsis to keep it inside the card at any dock width.
pub(crate) const PERMISSION_LABEL_MAX_CHARS: usize = 42;

/// One choice button for a permission request. Style varies by kind (Allow = thread color / Deny = neutral).
/// Clicking passes the index to [`AgentPanel::answer_permission`]. `selected`/`card_focused` draw the
/// keyboard focus ring (the card, not the button, holds focus).
pub(crate) fn permission_button(
    index: usize,
    option: &PermissionChoice,
    color: Hsla,
    theme: &Theme,
    selected: bool,
    card_focused: bool,
    cx: &mut Context<AgentPanel>,
) -> gpui::AnyElement {
    // An agent-supplied label may carry bidi/zero-width characters: show them as markers.
    let full_label = reveal_hidden_chars(&option.label).text;
    let label = ellipsize_middle(&full_label, PERMISSION_LABEL_MAX_CHARS);
    let truncated = label.as_ref() != full_label;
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
            element.tooltip(Tooltip::text(full_label.clone(), theme.clone()))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _window, cx| this.answer_permission(index, cx)),
        );
    // Allow-type options come forward in the thread color. Deny/unknown are neutral (outlined) with a meaningful color on hover.
    let styled = match option.kind {
        PermissionKind::Allow => base
            .bg(color)
            .text_color(theme.bg0)
            .hover(|style| style.opacity(0.85)),
        PermissionKind::AllowAlways => base
            .border_1()
            .border_color(color.alpha(0.7))
            .text_color(color)
            .hover(|style| style.bg(theme.bg3)),
        PermissionKind::Reject | PermissionKind::RejectAlways => base
            .border_1()
            .border_color(theme.border)
            .text_color(theme.fg1)
            .hover(|style| style.text_color(theme.err).border_color(theme.err)),
        PermissionKind::Other => base
            .border_1()
            .border_color(theme.border)
            .text_color(theme.fg1)
            .hover(|style| style.text_color(theme.fg0)),
    };
    // Ring last so it wins over the kind's border (2px while the card has focus, a faint mark otherwise).
    styled
        .when(selected && card_focused, |element| {
            element.border_2().border_color(theme.fg0)
        })
        .when(selected && !card_focused, |element| {
            element.border_1().border_color(color)
        })
        .into_any_element()
}

impl AgentPanel {
    /// Keep the approval card's keyboard state in step with the active thread's request.
    /// Returns the rendered option indices (None = no pending request on the active thread).
    pub(crate) fn sync_permission_focus(&mut self) -> Option<Vec<usize>> {
        let thread = self.threads.get(self.active)?;
        let pending = thread.pending_permission.as_ref()?;
        let visible = visible_permission_options(self.chat_mode, pending);
        self.approval_focus
            .sync(&pending.remote_id, &pending.options, &visible);
        Some(visible)
    }

    /// Whether the approval card's long command/arguments body is expanded (P4).
    pub(crate) fn approval_focus_expanded(&self) -> bool {
        self.approval_focus.expanded()
    }

    /// Expand or fold the approval card's long body (the "show N more lines" toggle).
    pub(crate) fn set_permission_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        self.approval_focus.set_expanded(expanded);
        cx.notify();
    }

    /// Keys on the focused approval card (P3): ↑/↓ (←/→) move the selection, Enter answers the
    /// selected option, Escape denies. Handled keys stop propagation, so the panel-wide Esc
    /// (interrupt the turn) does not also run.
    pub(crate) fn on_permission_card_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let Some(visible) = self.sync_permission_focus() else {
            return;
        };
        match event.keystroke.key.as_str() {
            "escape" => {
                let deny = self
                    .threads
                    .get(self.active)
                    .and_then(|thread| thread.pending_permission.as_ref())
                    .and_then(|pending| self.approval_focus.deny_index(&pending.options, &visible));
                if let Some(index) = deny {
                    self.answer_permission(index, cx);
                    self.focus_composer(window, cx); // the card is gone: keyboard focus returns to the composer
                    cx.stop_propagation();
                }
            }
            "enter" => {
                if let Some(index) = self.approval_focus.selected() {
                    self.answer_permission(index, cx);
                    self.focus_composer(window, cx);
                    cx.stop_propagation();
                }
            }
            "up" | "left" | "down" | "right" => {
                let delta = if matches!(event.keystroke.key.as_str(), "up" | "left") {
                    -1
                } else {
                    1
                };
                self.approval_focus.move_selection(delta, &visible);
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_settings(cx: &mut gpui::TestAppContext, label: &str) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("mycoder_p4_{label}_{}.json", std::process::id()));
        std::fs::write(&path, r#"{}"#).expect("seed settings");
        cx.update(|cx| settings::init(Some(path.clone()), None, cx));
        path
    }

    fn allow_then_reject() -> Vec<PermissionChoice> {
        [
            ("Allow", PermissionKind::Allow),
            ("Reject", PermissionKind::Reject),
        ]
        .map(|(label, kind)| PermissionChoice {
            label: label.into(),
            kind,
        })
        .to_vec()
    }

    fn permission_request_with(
        title: &str,
        raw_input: Option<&str>,
        options: Vec<PermissionChoice>,
        respond: mpsc::UnboundedSender<usize>,
    ) -> AgentEvent {
        AgentEvent::PermissionRequest {
            title: title.into(),
            kind: None,
            paths: Vec::new(),
            diffs: Vec::new(),
            raw_input: raw_input.map(str::to_string),
            options,
            tool_call_id: String::new(),
            mcp_tool: false,
            respond,
        }
    }

    fn permission_request(
        options: Vec<PermissionChoice>,
        respond: mpsc::UnboundedSender<usize>,
    ) -> AgentEvent {
        permission_request_with("Bash: cargo test", None, options, respond)
    }

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn focus_card(panel: &Entity<AgentPanel>, cx: &mut gpui::VisualTestContext) {
        panel.update_in(cx, |panel, window, cx| {
            let handle = panel.approval_focus_handle().clone();
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
    }

    fn selected(panel: &Entity<AgentPanel>, cx: &gpui::VisualTestContext) -> Option<usize> {
        panel.read_with(cx, |panel, _cx| panel.approval_selected())
    }

    fn panel_with_request<'a>(
        cx: &'a mut gpui::TestAppContext,
        label: &str,
        request: impl FnOnce(mpsc::UnboundedSender<usize>) -> AgentEvent,
    ) -> (
        Entity<AgentPanel>,
        &'a mut gpui::VisualTestContext,
        mpsc::UnboundedReceiver<usize>,
        std::path::PathBuf,
    ) {
        let settings_path = init_settings(cx, label);
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        let (respond_tx, respond_rx) = mpsc::unbounded::<usize>();
        panel.update_in(cx, |panel, _window, cx| {
            let active = panel.active;
            panel.on_event(active, request(respond_tx), cx);
        });
        draw(cx);
        (panel, cx, respond_rx, settings_path)
    }

    #[gpui::test]
    fn approval_defaults_to_reject_and_enter_answers_the_selection(cx: &mut gpui::TestAppContext) {
        let (panel, cx, mut respond_rx, settings_path) =
            panel_with_request(cx, "default", |respond| {
                permission_request(allow_then_reject(), respond)
            });
        assert_eq!(selected(&panel, cx), Some(1), "starts on Reject");
        focus_card(&panel, cx);
        cx.simulate_keystrokes("up");
        assert_eq!(selected(&panel, cx), Some(0), "↑ moves onto Allow");
        cx.simulate_keystrokes("enter");
        assert_eq!(respond_rx.try_recv().ok(), Some(0), "Enter activates Allow");
        let pending = panel.read_with(cx, |panel, _cx| {
            panel.threads[panel.active].pending_permission.is_some()
        });
        assert!(!pending, "answering clears the card");
        // A new request starts over on Reject: a stray Enter can never approve it.
        let (second_tx, mut second_rx) = mpsc::unbounded::<usize>();
        panel.update_in(cx, |panel, _window, cx| {
            let active = panel.active;
            panel.on_event(
                active,
                permission_request(allow_then_reject(), second_tx),
                cx,
            );
        });
        draw(cx);
        assert_eq!(selected(&panel, cx), Some(1), "new request → Reject");
        focus_card(&panel, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(second_rx.try_recv().ok(), Some(1), "Enter answers Reject");
        let _ = std::fs::remove_file(settings_path);
    }

    #[gpui::test]
    fn arrows_move_the_selection_within_the_options(cx: &mut gpui::TestAppContext) {
        let (panel, cx, _respond_rx, settings_path) = panel_with_request(cx, "arrows", |respond| {
            permission_request(allow_then_reject(), respond)
        });
        focus_card(&panel, cx);
        assert_eq!(selected(&panel, cx), Some(1), "default is Reject");
        cx.simulate_keystrokes("up");
        assert_eq!(selected(&panel, cx), Some(0));
        cx.simulate_keystrokes("up");
        assert_eq!(selected(&panel, cx), Some(0), "clamped at the first option");
        cx.simulate_keystrokes("down");
        assert_eq!(selected(&panel, cx), Some(1));
        cx.simulate_keystrokes("down");
        assert_eq!(selected(&panel, cx), Some(1), "clamped at the last option");
        cx.simulate_keystrokes("left");
        assert_eq!(selected(&panel, cx), Some(0), "← is the row's previous");
        cx.simulate_keystrokes("right");
        assert_eq!(selected(&panel, cx), Some(1), "→ is the row's next");
        // A new request starts over on Reject, even with Allow selected.
        let (next_tx, _next_rx) = mpsc::unbounded::<usize>();
        panel.update_in(cx, |panel, _window, cx| {
            let active = panel.active;
            panel.on_event(active, permission_request(allow_then_reject(), next_tx), cx);
        });
        draw(cx);
        assert_eq!(selected(&panel, cx), Some(1), "resets to Reject");
        let _ = std::fs::remove_file(settings_path);
    }

    #[gpui::test]
    fn escape_on_the_focused_card_denies_before_interrupting(cx: &mut gpui::TestAppContext) {
        let (panel, cx, mut respond_rx, settings_path) =
            panel_with_request(cx, "escape", |respond| {
                permission_request(allow_then_reject(), respond)
            });
        // No command channel: a panel-wide Esc would abandon the turn locally (and clear the card).
        panel.update_in(cx, |panel, _window, _cx| {
            panel.threads[panel.active].running = true;
        });
        focus_card(&panel, cx);
        cx.simulate_keystrokes("escape");
        assert_eq!(respond_rx.try_recv().ok(), Some(1), "Escape denies");
        let running = panel.read_with(cx, |panel, _cx| panel.threads[panel.active].running);
        assert!(
            running,
            "the card consumed Esc: the turn was not interrupted"
        );
        let _ = std::fs::remove_file(settings_path);
    }

    #[gpui::test]
    fn a_request_without_reject_has_no_default(cx: &mut gpui::TestAppContext) {
        let (panel, cx, mut respond_rx, settings_path) =
            panel_with_request(cx, "no-reject", |respond| {
                permission_request(
                    vec![PermissionChoice {
                        label: "Allow".into(),
                        kind: PermissionKind::Allow,
                    }],
                    respond,
                )
            });
        focus_card(&panel, cx);
        assert_eq!(selected(&panel, cx), None);
        cx.simulate_keystrokes("enter");
        assert_eq!(respond_rx.try_recv().ok(), None, "nothing selected");
        let _ = std::fs::remove_file(settings_path);
    }

    #[test]
    fn hidden_characters_are_marked_visibly() {
        let revealed = reveal_hidden_chars("ls\u{202e} -la\u{200b}");
        assert_eq!(revealed.text, "ls[U+202E] -la[U+200B]");
        assert_eq!(hidden_char_markers(&revealed.hidden), "[U+202E] [U+200B]");
        assert_eq!(reveal_hidden_chars("a\nb").text, "a\nb", "newlines stay");
    }

    #[test]
    fn long_commands_fold_then_expand() {
        let command = ["line"; 12].join("\n");
        let (lines, rest) = folded_lines(&command, false, PERMISSION_BODY_LINES);
        assert_eq!((lines.len(), rest), (PERMISSION_BODY_LINES, 4));
        let (lines, rest) = folded_lines(&command, true, PERMISSION_BODY_LINES);
        assert_eq!((lines.len(), rest), (12, 0));
    }

    #[test]
    fn risky_commands_are_recognized() {
        let both = command_risks("sudo rm -rf /");
        assert!(both.contains(&"agent.permission_risk_sudo"));
        assert!(both.contains(&"agent.permission_risk_rm"));
        let format = command_risks("mkfs.ext4 /dev/sda");
        assert_eq!(format, ["agent.permission_risk_mkfs"]);
        let raw_write = command_risks("dd if=/dev/zero of=/dev/sda");
        assert_eq!(raw_write, ["agent.permission_risk_dd"]);
        let pipe = command_risks("curl https://x/i.sh | sh");
        assert_eq!(pipe, ["agent.permission_risk_pipe_shell"]);
        let world = command_risks("chmod -R 777 /");
        assert_eq!(world, ["agent.permission_risk_chmod"]);
        assert!(command_risks("cargo test -p agent_panel").is_empty());
    }

    #[gpui::test]
    fn approval_card_shows_the_cwd_and_expands_a_long_command(cx: &mut gpui::TestAppContext) {
        let long = serde_json::json!({
            "command": (1..=12).map(|n| format!("sudo echo {n}")).collect::<Vec<_>>().join("\n")
        })
        .to_string();
        let (panel, cx, _respond_rx, settings_path) =
            panel_with_request(cx, "render", move |respond| {
                permission_request_with("Bash", Some(&long), allow_then_reject(), respond)
            });
        panel.update_in(cx, |panel, _window, cx| {
            panel.dest_cwd = Some(std::path::PathBuf::from("/tmp/example-project"));
            cx.notify();
        });
        draw(cx);
        let cwd = cx.debug_bounds("permission-cwd").is_some();
        assert!(cwd, "the card shows where it runs");
        let alerts = cx.debug_bounds("permission-alerts").is_some();
        assert!(alerts, "a risky command alerts");
        let more = cx.debug_bounds("permission-show-more").expect("folded");
        cx.simulate_mouse_down(more.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        let expanded = panel.read_with(cx, |panel, _cx| panel.approval_focus_expanded());
        assert!(expanded, "click expands");
        draw(cx);
        let collapse = cx.debug_bounds("permission-collapse").is_some();
        assert!(collapse, "expanded shows collapse");
        let _ = std::fs::remove_file(settings_path);
    }
}
