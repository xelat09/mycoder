use super::*;

/// How threads are displayed (a "registered view" like the explorer's Tree/Columns/Icons; Bar and List are mutually exclusive).
/// Bar = colored horizontal tabs (default). List = vertical list (like a "chat space history", easy to scan with many threads).
/// Kinds of selector pills at the bottom of the composer (following Zed's agent bottom controls).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Selector {
    Agent,
    Mode,
    Model,
    Effort,
}

impl Selector {
    /// Which key of `agent_config_defaults[agent_id]` remembers this selection.
    ///
    /// A pairing of **key = mycoder's category (Model/Effort/Mode), value = the agent's value_id**.
    /// The reason for not using the agent's `config_id` as the key is that the key must be available even before connecting,
    /// (the permission mode must be passed at `session/new`). The value always keeps the advertised spelling verbatim.
    pub(crate) fn config_id(self) -> Option<&'static str> {
        match self {
            Selector::Agent => None,
            Selector::Mode => Some("mode"),
            Selector::Model => Some("model"),
            Selector::Effort => Some("effort"),
        }
    }
}

/// One row of a selector dropdown.
///
/// `value` is the **value_id advertised by ACP** (`opus[1m]` or `xhigh`). Saving, comparison, and sending to the agent
/// all use only this. `label` is for rendering only (`Opus (1M context)`) and must never be saved or compared.
/// Collapsing the two into a single string was the cause of the "model resets every time" bug (DECISIONS 2026-09-09).
#[derive(Clone, PartialEq)]
pub(crate) struct SelectorChoice {
    pub(crate) value: SharedString,
    pub(crate) label: SharedString,
}

/// List of choice names for advertised config options in a category (`None` = fall back to static defaults).
/// Map value_id to the advertised display name (render-only). Before advertisements, show value_id as-is;
/// with neither value, show [`SELECTOR_UNSET`]. The point is **not to hide a failed lookup by fabricating a display name**.
pub(crate) fn label_for(choices: &[SelectorChoice], value: &SharedString) -> SharedString {
    if let Some(choice) = choices.iter().find(|choice| &choice.value == value) {
        return choice.label.clone();
    }
    if value.is_empty() {
        SharedString::from(SELECTOR_UNSET)
    } else {
        value.clone()
    }
}

/// Agent choices: authenticated built-ins plus settings-added agents (H1). Disabled ones are excluded.
/// An explicit default / restored value outranks the background auth check at startup. Do not remove the current value (`current`, skip if empty) from the choices.
pub(crate) fn agent_choices(current: SharedString, cx: &App) -> Vec<SelectorChoice> {
    let mut options: Vec<SelectorChoice> = settings::selectable_agent_labels(cx)
        .into_iter()
        .map(|label| SelectorChoice {
            value: label.clone(),
            label,
        })
        .collect();
    if !current.is_empty() && !options.iter().any(|choice| choice.value == current) {
        options.insert(
            0,
            SelectorChoice {
                value: current.clone(),
                label: current,
            },
        );
    }
    options
}

pub(crate) fn config_choices(
    configs: &[ConfigOption],
    category: ConfigCategory,
) -> Vec<SelectorChoice> {
    configs
        .iter()
        .find(|config| config.category == category)
        .map(|config| {
            config
                .choices()
                .iter()
                .map(|choice| SelectorChoice {
                    value: SharedString::from(choice.value_id.clone()),
                    label: SharedString::from(choice.name.clone()),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Send the chosen **value_id** via `session/set_config_option` (only when there is an advertised setting and a session).
/// No-op without an advertisement (i.e. the agent has no such category).
pub(crate) fn send_set_config(thread: &Thread, category: ConfigCategory, value_id: &SharedString) {
    let Some(config) = thread
        .configs
        .iter()
        .find(|config| config.category == category)
    else {
        return;
    };
    // `value_id` is the advertised spelling verbatim. No reverse lookup, so "no send because lookup failed" cannot happen.
    if let Some(command_tx) = &thread.command_tx {
        command_tx
            .unbounded_send(SessionCommand::SetConfig {
                config_id: config.config_id.clone(),
                value: ConfigValue::Id(value_id.to_string()),
            })
            .ok();
    }
}

pub(crate) fn is_bypass_mode(mode_id: &str) -> bool {
    let lowered = mode_id.to_lowercase();
    lowered.contains("bypass")
        || lowered == "yolo"
        || matches!(lowered.as_str(), "full-access" | "agent-full-access")
}

/// Among advertised modes, the "proceed without asking" one (the first in advertised order). `None` if absent.
pub(crate) fn bypass_mode_among(modes: &[(SharedString, SharedString)]) -> Option<SharedString> {
    modes
        .iter()
        .map(|(id, _)| id)
        .find(|id| is_bypass_mode(id))
        .cloned()
}

/// Get the last value_id chosen for that agent (`agent_config_defaults[agent_id][config_id]`).
/// Empty if unset. **Do not fall back to another vendor's spelling** — a guessed spelling will not match the advertisement,
/// and a non-matching value falls back to the agent default anyway, so a fake candidate is only useless and confusing.
pub(crate) fn agent_sticky_value(agent_label: &str, config_id: &str, cx: &App) -> SharedString {
    let Some(agent) = settings::agent_by_label(cx, agent_label) else {
        return SharedString::default();
    };
    settings::get(cx)
        .agent_config_defaults
        .get(agent.id())
        .and_then(|defaults| defaults.get(config_id))
        .filter(|value| !value.is_empty())
        .map(|value| SharedString::from(value.clone()))
        .unwrap_or_default()
}

/// Load an agent's sticky settings (model/thinking/mode) onto a thread. Shared by Agent-pill switching and new-thread creation.
/// The caller must have already set `thread.agent` (this function does not change the agent).
///
/// The key point is to **set empty** when unset. Leaving a previous agent's value_id (another vendor's vocabulary) would
/// fail to match and be rejected as "unavailable choice", so reset to blank instead of carrying it over.
pub(crate) fn apply_agent_sticky(thread: &mut Thread, cx: &App) {
    let agent = thread.agent.clone();
    thread.model = agent_sticky_value(agent.as_ref(), "model", cx);
    thread.effort = agent_sticky_value(agent.as_ref(), "effort", cx);
    thread.permission_mode = agent_sticky_value(agent.as_ref(), "mode", cx);
    thread.current_mode_id = thread.permission_mode.clone();
    thread.options = agent_sticky_options(agent.as_ref(), cx);
    thread.options_in_flight.clear();
}

/// Settings remembered for that agent outside model/thinking/permission mode (Fast mode, etc.).
/// In `agent_config_defaults[agent_id]`, keys other than mycoder's category keys (`model` / `effort` / `mode`):
/// keys are the agent's config_id (`fast`) and values are stored forms ([`ConfigValue::to_stored`]).
pub(crate) fn agent_sticky_options(agent_label: &str, cx: &App) -> BTreeMap<String, String> {
    let Some(agent) = settings::agent_by_label(cx, agent_label) else {
        return BTreeMap::new();
    };
    settings::get(cx)
        .agent_config_defaults
        .get(agent.id())
        .map(|defaults| {
            defaults
                .iter()
                .filter(|(key, value)| !is_category_sticky_key(key) && !value.is_empty())
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// Whether a key in `agent_config_defaults` is a mycoder category ([`Selector::config_id`]).
/// Other settings are keyed by the agent's config_id, so a setting with the same spelling belongs to the category side.
pub(crate) fn is_category_sticky_key(key: &str) -> bool {
    [Selector::Mode, Selector::Model, Selector::Effort]
        .iter()
        .any(|selector| selector.config_id() == Some(key))
}

/// Copy the current value of advertised "other settings" (Fast mode, etc.) to the thread. Unlike model/thinking effort, a mismatch
/// is not sent back — pushing back on a value the agent reverted itself (e.g. a plan without Fast mode) would cause a
/// notification ping-pong. Do not copy settings the human changed and is awaiting a reply on during a turn (mid-turn changes are
/// sent after the turn ends, so advertisements until then show the pre-change value).
pub(crate) fn adopt_advertised_options(thread: &mut Thread) {
    for config in thread
        .configs
        .iter()
        .filter(|config| config.category == ConfigCategory::Other)
    {
        let advertised = config.current().to_stored();
        if thread.options_in_flight.contains(&config.config_id) {
            let confirmed = thread.options.get(&config.config_id) == Some(&advertised);
            if !confirmed && thread.running {
                continue;
            }
            thread.options_in_flight.remove(&config.config_id);
        }
        thread.options.insert(config.config_id.clone(), advertised);
    }
}

/// Load "last selected state" into a new thread (2026-07-27 user request: "keep the state I set before").
/// Agent = global default (changed only in the Settings screen, §8). Model/thinking/mode = **the last value_id chosen via the pill
/// for that agent** (`select_option` writes it back to `agent_config_defaults`).
pub(crate) fn apply_thread_defaults(thread: &mut Thread, cx: &App) {
    thread.agent = default_agent_name(cx);
    apply_agent_sticky(thread, cx);
}

impl AgentPanel {
    pub(crate) fn toggle_menu(
        &mut self,
        selector: Selector,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The Agent pill is clickable even after a conversation starts. To avoid mixing another AI into the same transcript,
        // `select_option` opens a **new thread** for that agent (the pill's tooltip says so too).
        // Returning early here because of `agent_selector_locked()` would cut off that path entirely.
        self.open_menu = if self.open_menu == Some(selector) {
            None
        } else {
            Some(selector)
        };
        // When opening the list, recheck whether the login changed (so after re-logging in via terminal we do not show
        // the previous login's list, issue #38 H3). Only the file's modification time is checked.
        if self.open_menu.is_some() && selector != Selector::Agent {
            self.refresh_login_fingerprint(cx);
        }
        self.sync_selector_keys(window, cx);
        cx.notify();
    }

    /// Whether a modal input inside the panel (thread rename dialog, ＋context picker) owns the
    /// focus. Keyboard shortcuts that change the agent/model must not fire while typing in those.
    fn modal_input_open(&self) -> bool {
        self.renaming.is_some() || self.context_picker.is_some()
    }

    /// While a selector menu is open, own the keystrokes (`cx.intercept_keystrokes` fires
    /// **before** bindings and the composer's input handler): letters filter, arrows move, Enter
    /// accepts, Backspace edits, Esc closes — none of it may leak into the composer or its
    /// bindings. Registered on open, dropped on close ([`Self::close_selector_menu_state`]).
    fn sync_selector_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_menu.is_some() {
            if self._selector_keys.is_some() {
                return; // already owned (menu switched without closing)
            }
            let handle = window.window_handle();
            let panel = cx.weak_entity();
            self._selector_keys = Some(cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() != handle {
                    return;
                }
                let keystroke = event.keystroke.clone();
                panel
                    .update(cx, |panel, cx| panel.on_selector_menu_key(&keystroke, cx))
                    .ok();
            }));
            self.selector_filter = Some((String::new(), 0));
        } else {
            self.close_selector_menu_state(cx);
        }
    }

    /// Drop the menu's key ownership and the typed filter (menu closed for any reason).
    pub(crate) fn close_selector_menu_state(&mut self, cx: &mut Context<Self>) {
        if self._selector_keys.take().is_some() || self.selector_filter.take().is_some() {
            cx.notify();
        }
    }

    /// One keystroke while a selector menu is open. Runs in the interceptor, **before** bindings
    /// and the composer's input handler; handled keys stop propagation, everything else falls
    /// through untouched (e.g. ⌘W while filtering still closes the thread).
    fn on_selector_menu_key(&mut self, keystroke: &gpui::Keystroke, cx: &mut Context<Self>) {
        let Some(menu) = self.open_menu else {
            return; // menu already closed (a click won the race): keys flow normally
        };
        let modifiers = &keystroke.modifiers;
        let printable = keystroke
            .key_char
            .as_deref()
            .filter(|_| !modifiers.control && !modifiers.alt && !modifiers.platform)
            .map(str::to_lowercase)
            .unwrap_or_default();
        match keystroke.key.as_str() {
            "escape" => {
                self.open_menu = None;
                self.close_selector_menu_state(cx);
                cx.stop_propagation();
            }
            "enter" => {
                let options = self.selector_menu_options(menu, cx);
                let choice = self
                    .selector_filter
                    .as_ref()
                    .and_then(|(_, highlighted)| options.get(*highlighted).cloned());
                match choice {
                    Some(choice) => self.select_option(menu, choice.value, cx),
                    None => {
                        self.open_menu = None;
                        self.close_selector_menu_state(cx);
                    }
                }
                cx.stop_propagation();
            }
            "up" | "down" => {
                let options = self.selector_menu_options(menu, cx);
                if options.is_empty() {
                    return;
                }
                let delta: i64 = if keystroke.key == "up" { -1 } else { 1 };
                let filter = self.selector_filter.get_or_insert((String::new(), 0));
                let count = options.len() as i64;
                filter.1 = (filter.1 as i64 + delta).rem_euclid(count) as usize;
                cx.notify();
                cx.stop_propagation();
            }
            "backspace" => {
                let filter = self.selector_filter.get_or_insert((String::new(), 0));
                filter.0.pop();
                filter.1 = 0;
                cx.notify();
                cx.stop_propagation();
            }
            _ if !printable.is_empty()
                && printable
                    .chars()
                    .all(|character| character.is_alphanumeric() || character == '-') =>
            {
                let filter = self.selector_filter.get_or_insert((String::new(), 0));
                filter.0.push_str(&printable);
                filter.1 = 0;
                cx.notify();
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// The selector's choices narrowed by the typed filter (lowercased substring on label or
    /// value_id). Empty filter = all choices in pill order.
    fn selector_menu_options(&self, selector: Selector, cx: &App) -> Vec<SelectorChoice> {
        let all = self.selector_choices(selector, cx);
        let Some((filter, _)) = self.selector_filter.as_ref() else {
            return all;
        };
        if filter.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|choice| {
                choice.label.to_lowercase().contains(filter)
                    || choice.value.to_lowercase().contains(filter)
            })
            .collect()
    }

    /// Shift+Tab (`agent::CycleAgent`, opencode CLI's `switch_agent`): switch to the **next enabled
    /// agent**, wrapping around. On a thread whose conversation has started,
    /// [`Self::select_option`] opens a **new thread** for the chosen agent (the pill's semantics).
    /// No-op when nothing is selectable (no choices advertised = locked pill) or while a modal
    /// input in the panel owns the focus.
    pub(crate) fn cycle_agent(&mut self, cx: &mut Context<Self>) {
        self.cycle_selector(Selector::Agent, false, cx);
    }

    /// ⌃⌥⇧Tab (`agent::CycleAgentBackward`): like [`Self::cycle_agent`], the **previous** agent.
    pub(crate) fn cycle_agent_backward(&mut self, cx: &mut Context<Self>) {
        self.cycle_selector(Selector::Agent, true, cx);
    }

    /// ⌃⇧T (`agent::CycleVariant`, non-mac): switch the active thread to the **next advertised
    /// variant** (thinking effort), wrapping around. Goes through [`Self::select_option`], so the
    /// choice is remembered as that agent's sticky and sent to a running session like a
    /// variant-pill click. No-op when the agent advertises no variants or while a modal input in
    /// the panel owns the focus.
    pub(crate) fn cycle_variant(&mut self, cx: &mut Context<Self>) {
        self.cycle_selector(Selector::Effort, false, cx);
    }

    /// ⌃⌥⇧T (`agent::CycleVariantBackward`): like [`Self::cycle_variant`], the **previous** variant.
    pub(crate) fn cycle_variant_backward(&mut self, cx: &mut Context<Self>) {
        self.cycle_selector(Selector::Effort, true, cx);
    }

    /// ⌃X P (`agent::CycleMode`): cycle the active thread's permission mode (build / plan /
    /// bypass …). Seat threads decide the mode themselves, so [`Self::select_option`] ignores it
    /// there. No-op when the agent advertises no modes or a modal input owns the focus.
    pub(crate) fn cycle_mode(&mut self, cx: &mut Context<Self>) {
        self.cycle_selector(Selector::Mode, false, cx);
    }

    /// Shared mechanics for the cycling shortcuts: the neighboring choice in the pill's order
    /// (wrapping; `backward` walks the other way), applied via [`Self::select_option`]. Nothing
    /// selectable (locked pill) or a modal input = no-op. Emits [`PanelEvent::SelectorChanged`]
    /// when the value actually changed, so a blind cycle surfaces a one-line HUD.
    fn cycle_selector(&mut self, selector: Selector, backward: bool, cx: &mut Context<Self>) {
        if self.modal_input_open() {
            return;
        }
        let choices = self.selector_choices(selector, cx);
        if choices.is_empty() {
            return;
        }
        let current = self.selector_value(selector);
        let count = choices.len();
        let next = match choices.iter().position(|choice| choice.value == current) {
            Some(index) => {
                let offset: isize = if backward { -1 } else { 1 };
                choices[((index as isize + offset).rem_euclid(count as isize)) as usize]
                    .value
                    .clone()
            }
            // A disabled or unknown current value: start from the first (backward: last) choice.
            None => choices[if backward { count - 1 } else { 0 }].value.clone(),
        };
        if next == current {
            return;
        }
        self.select_option(selector, next.clone(), cx);
        // Blind cycling must be visible: surface the new value as a one-line HUD.
        cx.emit(PanelEvent::SelectorChanged {
            selector: match selector {
                Selector::Agent => SharedString::from("agent"),
                Selector::Mode => SharedString::from("mode"),
                Selector::Model => SharedString::from("model"),
                Selector::Effort => SharedString::from("variant"),
            },
            label: label_for(&choices, &next),
        });
    }

    /// ⌃X M / ⌃X A / ⌃X T (`agent::ModelSelector` / `AgentSelector` / `VariantSelector`): open the
    /// model / agent / variant (thinking effort) dropdown from the keyboard, opencode CLI style.
    /// Pressing the same key again closes it. No-op while the pill is locked (no advertisements
    /// yet — nothing to offer) or while a modal input in the panel owns the focus.
    pub(crate) fn toggle_selector_menu_from_key(
        &mut self,
        selector: Selector,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal_input_open() {
            return;
        }
        if self.open_menu == Some(selector) {
            self.open_menu = None;
            self.close_selector_menu_state(cx);
            return;
        }
        if self.selector_choices(selector, cx).is_empty() {
            return;
        }
        self.toggle_menu(selector, window, cx);
    }

    /// Recheck the login fingerprint of the active thread's agent (local only, tabs without a session;
    /// for a running session, that session's advertisements are authoritative).
    pub(crate) fn refresh_login_fingerprint(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.get(self.active) else {
            return;
        };
        if thread.command_tx.is_some() {
            return;
        }
        let Some(agent) = settings::agent_by_label(cx, &thread.agent) else {
            return;
        };
        let usage =
            usage::UsageKey::for_agent(thread.agent.clone(), self.dest_host_label.clone(), cx);
        let env = agent_server_override(agent.id(), cx)
            .map(|agent_override| agent_override.env)
            .unwrap_or_default();
        let login = acp_client::connections::login_fingerprint(agent.id(), &env);
        self.login_fingerprints.insert(usage.clone(), login);
        // Other panels need the same fingerprint to look up the shared stock under the same key.
        cx.default_global::<AgentStock>()
            .logins
            .insert(usage, login);
    }

    /// When settings change: among prewarmed sessions never used, retire those that would launch under a different
    /// key than the current settings (connection/auth environment), and relaunch (so the first send does not use the old connection, issue #38 H3).
    /// Do not retire used sessions (running threads keep the connection they launched with; changes apply to the next launch).
    pub(crate) fn retire_stale_prewarms(&mut self, cx: &mut Context<Self>) {
        let stale: Vec<String> = self
            .threads
            .iter()
            .filter(|thread| {
                thread.command_tx.is_some()
                    && !thread.session_used
                    && !thread.running
                    && thread.pending_permission.is_none()
                    && thread.pending_elicitation.is_none()
                    && thread.stock_key.as_ref().is_some_and(|key| {
                        key.usage != self.prospective_stock_key(thread, cx).usage
                    })
            })
            .map(|thread| thread.id.clone())
            .collect();
        if stale.is_empty() {
            return;
        }
        for id in &stale {
            if let Some(thread) = self.threads.iter_mut().find(|thread| &thread.id == id) {
                // Discarding the send channel also kills the process. Zero the serial so no disconnect banner appears
                // (same folding as [`Self::retire_idle_prewarms`]). Advertisements belong to the old key, so discard them.
                thread.command_tx = None;
                thread.session_serial = 0;
                thread.available_modes.clear();
                thread.configs.clear();
            }
            self.prewarmed.remove(id);
        }
        self.prewarm_order.retain(|id| !stale.contains(id));
        self.schedule_prewarm(cx);
        cx.notify();
    }

    /// An Agent is the destination of a conversation itself. Swapping it after even one exchange would mix another AI's
    /// context into the same transcript and make "who is this thread talking to" ambiguous on restore, so it is locked.
    ///
    /// The check is **whether conversation has started** (entries / running), not whether a session exists —
    /// prewarming ([`Self::schedule_prewarm`]) gives even unsent tabs a session, so looking there would mean
    /// "agent cannot be selected just because it launched". On switch, [`Self::select_option`]
    /// folds the prewarmed session and relaunches with the new agent.
    pub(crate) fn agent_selector_locked(&self) -> bool {
        self.threads
            .get(self.active)
            .is_some_and(|thread| !thread.entries.is_empty() || thread.running)
    }

    /// Choices for a selector dropdown. Returns **only what the agent advertised**.
    ///
    /// Empty before advertisements arrive (no menu, inactive pill). mycoder must not fabricate choices:
    /// a fabricated spelling never matches and causes "selected but resets next time". Zed does the same, not showing the model UI
    /// until `configOptions` arrives (mycoder keeps the pill in place but makes it unclickable).
    ///
    /// Agents are the authenticated ones that are **enabled** (those absent from `enabled_agents` are hidden, O16).
    pub(crate) fn selector_choices(&self, selector: Selector, cx: &App) -> Vec<SelectorChoice> {
        match self.threads.get(self.active) {
            Some(thread) => self.selector_choices_for(thread, selector, cx),
            None if selector == Selector::Agent => agent_choices(SharedString::default(), cx),
            None => Vec::new(),
        }
    }

    /// Get [`Self::selector_choices`] for an arbitrary thread.
    pub(crate) fn selector_choices_for(
        &self,
        thread: &Thread,
        selector: Selector,
        cx: &App,
    ) -> Vec<SelectorChoice> {
        if selector == Selector::Agent {
            let mut choices = agent_choices(thread.agent.clone(), cx);
            if thread.chat.is_some() {
                // Only those usable in Chat (`chat::CHAT_AGENT_LABELS`). The current value is kept by `agent_choices`
                // (it cannot be changed after the conversation starts).
                choices.retain(|choice| chat::CHAT_AGENT_LABELS.contains(&choice.value.as_ref()));
            }
            return choices;
        }
        // If this thread's session is open, **that session's advertisements** are authoritative; otherwise use stock
        // from the same agent (received in another tab or via prewarm). With neither, it is empty and the pill is unclickable.
        match selector {
            Selector::Mode => {
                let modes = if thread.available_modes.is_empty()
                    || !self.own_advertisement_current(thread, cx)
                {
                    self.stock(thread, cx)
                        .map(|stock| stock.modes.as_slice())
                        .unwrap_or_default()
                } else {
                    thread.available_modes.as_slice()
                };
                if !modes.is_empty() {
                    // For agents with ACP modes (e.g. Claude Code), this is the source of truth. The config-side Mode is
                    // a duplicate advertisement of the same thing, so it is hidden (A35).
                    return modes
                        .iter()
                        .map(|(id, name)| SelectorChoice {
                            value: id.clone(),
                            label: name.clone(),
                        })
                        .collect();
                }
                // OpenCode and others do not advertise modes; the `mode` config option at `session/new`
                // (build / plan) is the real choice. Show it in the Mode pill.
                self.stocked_config_choices(thread, ConfigCategory::Mode, cx)
            }
            Selector::Model => self.stocked_config_choices(thread, ConfigCategory::Model, cx),
            Selector::Effort => {
                self.stocked_config_choices(thread, ConfigCategory::ThoughtLevel, cx)
            }
            Selector::Agent => Vec::new(),
        }
    }

    /// Get choices in the order "thread's own advertisements → stock under the same key". A thread's own advertisement from
    /// a session before a connection/login change is not used ([`Self::own_advertisement_current`]).
    pub(crate) fn stocked_config_choices(
        &self,
        thread: &Thread,
        category: ConfigCategory,
        cx: &App,
    ) -> Vec<SelectorChoice> {
        if self.own_advertisement_current(thread, cx) {
            let advertised = config_choices(&thread.configs, category);
            if !advertised.is_empty() {
                return advertised;
            }
        }
        self.stock(thread, cx)
            .map(|stock| config_choices(&stock.configs, category))
            .unwrap_or_default()
    }

    /// Stock key this thread's session would get with the current settings (connection/auth environment) and destination
    /// (built like [`Self::start_session`], issue #38 H3). The login fingerprint is taken from the last checked value
    /// without touching files ([`Self::login_fingerprints`]) (called from rendering).
    pub(crate) fn prospective_stock_key(&self, thread: &Thread, cx: &App) -> StockKey {
        self.prospective_stock_key_for_agent(thread.agent.clone(), cx)
    }

    /// Build [`Self::prospective_stock_key`] from an agent name (to get stock for a thread that does not exist yet, e.g. the sheet for a new
    /// thread on a phone).
    pub(crate) fn prospective_stock_key_for_agent(
        &self,
        agent: SharedString,
        cx: &App,
    ) -> StockKey {
        let usage = usage::UsageKey::for_agent(agent, self.dest_host_label.clone(), cx);
        // A fresh panel has never launched a session, so its own map is empty. Use the fingerprint
        // another panel already checked, otherwise the stock key would not match the shared stock.
        let login = self
            .login_fingerprints
            .get(&usage)
            .copied()
            .or_else(|| {
                cx.try_global::<AgentStock>()
                    .and_then(|stock| stock.logins.get(&usage).copied())
            })
            .unwrap_or_default();
        StockKey { usage, login }
    }

    /// Get [`Self::prospective_stock_key`] by index (uses the agent default if there is no thread).
    pub(crate) fn prospective_stock_key_at(&self, thread_index: usize, cx: &App) -> StockKey {
        match self.threads.get(thread_index) {
            Some(thread) => self.prospective_stock_key(thread, cx),
            None => StockKey {
                usage: usage::UsageKey::for_agent(
                    default_agent_name(cx),
                    self.dest_host_label.clone(),
                    cx,
                ),
                login: 0,
            },
        }
    }

    /// Stock key for this thread: the launch-time key if a session is running, otherwise the key for a launch with current settings.
    pub(crate) fn stock_key(&self, thread: &Thread, cx: &App) -> StockKey {
        match (&thread.command_tx, &thread.stock_key) {
            (Some(_), Some(key)) => key.clone(),
            _ => self.prospective_stock_key(thread, cx),
        }
    }

    /// Name of the connection used by the active thread (appended to the settings chip and the card's agent row). If a session
    /// is running, use its launch connection; otherwise the connection a local launch would use now (not shown for remote,
    /// since it is not passed there).
    pub(crate) fn active_connection_name(&self, cx: &App) -> Option<SharedString> {
        let thread = self.threads.get(self.active)?;
        self.stock_key(thread, cx)
            .usage
            .connection
            .map(|connection| connection.name)
    }

    /// Stock shown for this thread (advertisements received by another tab or prewarm under the same key).
    ///
    /// Borrows, never clones: this runs on **every frame** for each selector pill (read-only path
    /// from render). The panel-local catalog is preferred (its borrow needs no global access); the
    /// shared [`AgentStock`] covers a fresh panel that has not received advertisements itself.
    pub(crate) fn stock<'a>(
        &'a self,
        thread: &Thread,
        cx: &'a App,
    ) -> Option<&'a AgentAdvertisement> {
        let key = self.stock_key(thread, cx);
        self.catalog.get(&key).or_else(|| {
            cx.try_global::<AgentStock>()
                .and_then(|stock| stock.catalog.get(&key))
        })
    }

    /// Whether a thread's own advertisements (`configs` / `available_modes`) may be shown: a session is running, or
    /// the previous session was launched with the current key (after a connection/login change, do not show the old connection's models).
    pub(crate) fn own_advertisement_current(&self, thread: &Thread, cx: &App) -> bool {
        thread.command_tx.is_some()
            || thread
                .stock_key
                .as_ref()
                .is_some_and(|key| *key == self.prospective_stock_key(thread, cx))
    }

    /// Return the current selection as a **value_id** (empty if unset). Comparison, saving, and sending use only this value.
    pub(crate) fn selector_value(&self, selector: Selector) -> SharedString {
        self.threads
            .get(self.active)
            .map(|thread| match selector {
                Selector::Agent => thread.agent.clone(),
                Selector::Mode => thread.permission_mode.clone(),
                Selector::Model => thread.model.clone(),
                Selector::Effort => thread.effort.clone(),
            })
            .unwrap_or_default()
    }
}

impl AgentPanel {
    /// Text shown in the pill. Maps value_id to the advertised display name (render-only, never saved).
    ///
    /// Before advertisements arrive, show value_id as-is: honest, and restored selections remain visible.
    /// With neither value nor advertisement, show [`SELECTOR_UNSET`].
    /// Entry point for tests. The render path has `render_selector_pill` build choices once and call `label_for` directly
    /// (so it does not build two Vecs per frame). The rule itself lives only in `label_for`.
    #[cfg(test)]
    pub(crate) fn selector_label(&self, selector: Selector, cx: &App) -> SharedString {
        label_for(
            &self.selector_choices(selector, cx),
            &self.selector_value(selector),
        )
    }

    /// Apply a selector pill's value **to this thread** (Model/Effort send `session/set_config_option`,
    /// Mode sends `session/set_mode`).
    ///
    /// Only Agent **does not touch the global default (`default_agent`)** — which agent to use is an
    /// environment-level choice, and letting one thread change it globally would be a bug (no drift, DECISIONS §8).
    /// On the other hand, **Model / Effort / Mode are sticky per agent** (2026-08-17): they are the kind of setting you reselect
    /// for each task, so write the chosen **value_id** back to `agent_config_defaults[current agent id]` and
    /// the next thread for that agent opens with it. Vocabularies do not mix across agents.
    /// This is where we draw the line between "do not change the default" (§8 = default_agent) and "remember" (per-agent sticky).
    pub(crate) fn select_option(
        &mut self,
        selector: Selector,
        value: SharedString,
        cx: &mut Context<Self>,
    ) {
        // For seat threads, mycoder decides the permission mode and agent (FLEET §5.8-2). Selecting would
        // break the rules, so ignore it. Do not write to the user's default (sticky) either.
        if matches!(selector, Selector::Mode | Selector::Agent)
            && self
                .threads
                .get(self.active)
                .is_some_and(|thread| thread.seat.is_some())
        {
            self.open_menu = None;
            self.close_selector_menu_state(cx);
            return;
        }
        if selector == Selector::Agent {
            if self.chat_mode && !chat::CHAT_AGENT_LABELS.contains(&value.as_ref()) {
                self.open_menu = None;
                self.close_selector_menu_state(cx);
                return;
            }
            if self.agent_selector_locked() {
                // Do not swap the agent of a thread whose conversation has started (transcripts would mix).
                // Instead, open a **new thread for that agent** so the pill is always usable.
                self.open_menu = None;
                self.close_selector_menu_state(cx);
                self.new_thread_with_agent(&value, cx);
                return;
            }
        }
        // Only when the agent was swapped, relaunch the folded session with the new agent (after the borrow ends).
        let mut agent_changed: Option<String> = None;
        // Sticky targets "the agent of the currently active thread". Bind the chosen value only to that agent.
        // Save the **advertised value_id verbatim** (`value` is the `SelectorChoice::value` of the menu row).
        let active_agent_id = self
            .threads
            .get(self.active)
            .and_then(|thread| settings::agent_by_label(cx, thread.agent.as_ref()))
            .map(|agent| agent.id().to_string());
        // Chat's permission mode goes to Chat's memory (do not mix it with the editor's "proceed without asking").
        let chat_mode_choice = selector == Selector::Mode
            && self
                .threads
                .get(self.active)
                .is_some_and(|thread| thread.chat.is_some());
        if chat_mode_choice {
            let mut modes = settings::get(cx).chat.permission_modes;
            if let Some(agent_id) = &active_agent_id {
                modes.insert(agent_id.clone(), value.to_string());
            }
            let result = settings::set_nested_user_value(
                cx,
                "chat",
                "permission_modes",
                serde_json::json!(modes),
            );
            self.report_settings_save(result, cx);
            // Keep the old setting for Claude (migration for existing users).
            let result = if active_agent_id.as_deref() == Some("claude") {
                settings::set_nested_user_value(
                    cx,
                    "chat",
                    "permission_mode",
                    serde_json::json!(value.to_string()),
                )
            } else {
                Ok(())
            };
            self.report_settings_save(result, cx);
        } else if let (Some(agent_id), Some(config_id)) = (active_agent_id, selector.config_id()) {
            let result = settings::set_agent_config_default(cx, &agent_id, config_id, &value);
            self.report_settings_save(result, cx);
        }
        if let Some(thread) = self.threads.get_mut(self.active) {
            match selector {
                Selector::Agent => {
                    // Only swap the agent of an unsent thread. After conversation starts, the guard above locks it.
                    // Do not save default_agent along with it (prevents global default drift).
                    thread.agent = value.clone();
                    // Reopen with the target agent's sticky (model/thinking/mode); otherwise fall back to the vendor
                    // — carrying Claude's sticky into Codex would make the menu all Claude.
                    apply_agent_sticky(thread, cx);
                    if thread.chat.is_some() {
                        thread.permission_mode = chat::chat_start_mode(&value, cx);
                    }
                    // A prewarmed session belongs to the **previous agent's process**. Discarding the send channel
                    // makes `run_session` exit and the process die. Advertisements and session id are also the previous agent's,
                    // so discard them too and relaunch with the new agent below.
                    thread.command_tx = None;
                    // Clear the serial too: drop notices (advertisements, session started) the old process sends before dying,
                    // and do not show a disconnect banner when it ends (we changed it intentionally).
                    thread.session_serial = 0;
                    thread.acp_session_id = None;
                    thread.available_modes.clear();
                    thread.configs.clear();
                    // Slash commands and goal also belong to the previous agent (refilled from the new agent's stock or advertisements).
                    thread.commands.clear();
                    thread.goal = None;
                    thread.session_lost = false;
                    thread.session_note = None;
                    agent_changed = Some(thread.id.clone());
                }
                Selector::Mode => {
                    // `value` is the mode_id. No reverse lookup is needed, so "no send because lookup failed" cannot happen.
                    // For agents without ACP modes (OpenCode's build/plan), the config option is authoritative, so
                    // send `set_config_option` instead of `set_mode` (sending set_mode does nothing).
                    let config_mode = thread.available_modes.is_empty();
                    thread.permission_mode = value.clone();
                    thread.current_mode_id = value.clone();
                    if let Some(command_tx) = &thread.command_tx {
                        if !config_mode {
                            command_tx
                                .unbounded_send(SessionCommand::SetMode(value.to_string()))
                                .ok();
                        }
                    }
                    if config_mode {
                        send_set_config(thread, ConfigCategory::Mode, &value);
                    }
                    // If switching to bypass while awaiting approval, return Allow immediately.
                    // `set_mode` is deferred during a turn (acp_client) and does not affect the current turn, so
                    // without folding here we would be "bypassed but still blocked". The checkpoint was
                    // recorded on receipt, so this follows the same path as a manual Allow.
                    if is_bypass_mode(&value) {
                        if let Some(pending) = thread.pending_permission.take() {
                            let choice = pending
                                .options
                                .iter()
                                .position(|option| {
                                    matches!(
                                        option.kind,
                                        PermissionKind::Allow | PermissionKind::AllowAlways
                                    )
                                })
                                .unwrap_or(0);
                            pending.respond.unbounded_send(choice).ok();
                        }
                    }
                }
                Selector::Model => {
                    thread.model = value.clone();
                    send_set_config(thread, ConfigCategory::Model, &value);
                }
                Selector::Effort => {
                    thread.effort = value.clone();
                    send_set_config(thread, ConfigCategory::ThoughtLevel, &value);
                }
            }
        }
        if let Some(thread_id) = agent_changed {
            if self.chat_mode {
                let result = settings::set_nested_user_value(
                    cx,
                    "chat",
                    "agent",
                    serde_json::json!(value.to_string()),
                );
                self.report_settings_save(result, cx);
                self.persist_thread(self.active);
            }
            // The previous agent's attempt history is invalid. Connect with the new agent first and replace the pill list.
            self.prewarmed.remove(&thread_id);
            self.schedule_prewarm(cx);
        }
        self.sync_running_registry(cx); // update Blocked display if the bypass switch folded a pending approval
        self.open_menu = None;
        self.close_selector_menu_state(cx);
        cx.notify();
    }

    /// Dev only: open the ＋context picker directly (offscreen render check, `MYCODER_CONTEXT_PICKER`).
    #[cfg(debug_assertions)]
    pub fn debug_open_context_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.context_picker.is_none() {
            self.toggle_context_menu(window, cx);
        }
    }
}

impl AgentPanel {
    /// Selector pills at the bottom of the composer (Zed-style; click to open a dropdown).
    /// Bottom composer selector control. Zed-style "text + chevron" = **no border or fill**,
    /// with a faint surface appearing only on hover. Color the label with the thread color (accent) only while open (not a chip).
    pub(crate) fn render_selector_pill(
        &self,
        selector: Selector,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        // Build choices once and derive both the label and the inactive state from them (do not build twice per render).
        let choices = self.selector_choices(selector, cx);
        let current = self.selector_value(selector);
        let value = label_for(&choices, &current);
        let is_open = self.open_menu == Some(selector);
        // No choices means no advertisements yet. To avoid a **clickable surface that shows nothing**,
        // remove the chevron and do not accept clicks (lesson from JOURNAL 2026-07-27, "a screen that looks clickable but is dead").
        // The Agent pill stays clickable even after conversation starts: choosing another agent opens a new thread
        // (we do not mix into the same transcript). So it is inactive only when there are no advertisements.
        let locked = choices.is_empty();
        let accent = self.active_color();
        let (id, mut tip): (&'static str, String) = match selector {
            Selector::Agent => ("pill-agent", i18n::t!("agent.pill_agent")),
            Selector::Mode => ("pill-mode", i18n::t!("agent.pill_mode")),
            Selector::Model => ("pill-model", i18n::t!("agent.pill_model")),
            Selector::Effort => ("pill-effort", i18n::t!("agent.pill_effort")),
        };
        if locked {
            tip = i18n::t!("agent.pill_awaiting_agent");
        } else if selector == Selector::Agent && self.agent_selector_locked() {
            // Make it clear that we keep the current thread and open a new one for the chosen agent.
            tip = i18n::t!("agent.pill_agent_switch_new");
        }
        // Connection (issue #38 H3 / §5-2): do not hide the fact that a third-party connection is plugged into Claude Code. Add the
        // connection name to the agent pill (launch connection for a running session, otherwise the one current settings would use).
        let connection = (selector == Selector::Agent)
            .then(|| self.active_connection_name(cx))
            .flatten();
        if let Some(connection) = &connection {
            tip = format!(
                "{tip}\n{}",
                i18n::t!("agent.pill_connection", "connection" => connection.as_ref())
            );
        }
        let label_color = if is_open { accent } else { theme.fg1 };
        let mut pill = div()
            .id(id)
            .relative() // position the dropdown absolutely relative to this pill (prevents misalignment)
            .flex()
            .items_center()
            .gap(px(3.))
            .px(px(5.))
            .py(px(2.))
            .rounded(px(4.))
            .text_size(px(11.))
            .text_color(label_color)
            .when(is_open, |element| element.bg(theme.bg2))
            // Only the agent pill gets a brand badge (same stock as tab/List rows), so the destination is obvious even when closed.
            .when(selector == Selector::Agent, |element| {
                element.child(agent_badge(&value, 12.))
            })
            .child(value.clone())
            .when_some(connection, |element, connection| {
                element.child(
                    div()
                        .text_color(theme.fg2)
                        .child(SharedString::from(format!("· {connection}"))),
                )
            })
            .tooltip(Tooltip::text(tip, theme.clone()));
        if !locked {
            pill = pill
                .cursor_pointer()
                // Faint fill only on hover and open; text brightens slightly on hover.
                .hover(|style| {
                    style
                        .bg(theme.bg2)
                        .text_color(if is_open { accent } else { theme.fg0 })
                })
                .child(div().text_size(px(8.)).text_color(theme.fg2).child("▾"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        // Even if the menu's mouse-down-out closes first, prevent the previously open pill from reopening.
                        if is_open {
                            this.open_menu = None;
                            this.close_selector_menu_state(cx);
                        } else {
                            this.toggle_menu(selector, window, cx);
                        }
                    }),
                );
        }
        // When open, draw the dropdown directly above this pill (pill-relative, so no misalignment). Draw on top:
        // GPUI draws borders after children, so crossing the border in a short composer (Fleet embed) would show through.
        pill.when(is_open, |element| {
            element.child(gpui::deferred(self.render_selector_menu(selector, cx)).with_priority(1))
        })
    }

    /// Dropdown for an open selector pill (sets a value on the active thread). Positioned absolutely as a child of the pill,
    /// opening **directly above the pill**. Right-aligned pills (Model/Effort) align to the right edge so they do not overflow the panel.
    /// Fade in and rise slightly once on appearance (with_animation, one-shot, so idle stays at 0%).
    /// The keystrokes are owned by [`Self::on_selector_menu_key`]: typing filters the rows live
    /// (↑/↓ move the highlight, Enter accepts, Esc closes — including by mouse), so long model
    /// lists stay usable from the keyboard.
    pub(crate) fn render_selector_menu(
        &self,
        selector: Selector,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let current = self.selector_value(selector);
        // Only real choices advertised by the agent. mycoder does not fabricate candidates.
        let options = self.selector_menu_options(selector, cx);
        let highlighted = self
            .selector_filter
            .as_ref()
            .map(|(_, highlighted)| *highlighted);
        let filter = self
            .selector_filter
            .as_ref()
            .map(|(filter, _)| filter.clone())
            .unwrap_or_default();
        let align_right = matches!(selector, Selector::Model | Selector::Effort);
        div()
            .absolute()
            .bottom(px(24.)) // open slightly above the pill (~20px tall)
            .when(align_right, |element| element.right(px(0.)))
            .when(!align_right, |element| element.left(px(0.)))
            .w(px(180.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .rounded(px(8.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))])
            .p(px(4.))
            // Close when anything else is pressed: tabs, transcript, another pill, or outside the panel.
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.open_menu = None;
                this.close_selector_menu_state(cx);
            }))
            // Typed filter (empty = everything): a thin header so the state is visible while typing.
            .when(!filter.is_empty(), |element| {
                element.child(
                    div()
                        .flex()
                        .justify_between()
                        .px(px(9.))
                        .py(px(3.))
                        .text_size(px(10.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(format!("⌕ {filter}▏")))
                        .child(SharedString::from(format!(
                            "{}/{}",
                            options.len(),
                            self.selector_choices(selector, cx).len()
                        ))),
                )
            })
            .children(
                options
                    .into_iter()
                    .enumerate()
                    .map(|(option_index, option)| {
                        // Match by **value_id**. Comparing display names would make the selection disappear over spelling differences.
                        let selected = option.value == current;
                        let is_highlighted = highlighted == Some(option_index);
                        div()
                            .id(("selector-option", option_index))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(9.))
                            .py(px(5.))
                            .rounded(px(5.))
                            .text_size(px(12.))
                            .text_color(if selected || is_highlighted {
                                theme.fg0
                            } else {
                                theme.fg1
                            })
                            .cursor_pointer()
                            .when(selected || is_highlighted, |element| element.bg(theme.bg3))
                            .hover(|style| style.bg(theme.bg3))
                            // Only agent selection gets a brand badge (Mode/Model/Effort are text-only)
                            .when(selector == Selector::Agent, |element| {
                                element.child(agent_badge(&option.label, 14.))
                            })
                            .child(option.label.clone())
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    cx.stop_propagation(); // prevent the pill's toggle from firing again and reopening
                                    this.select_option(selector, option.value.clone(), cx)
                                }),
                            )
                    }),
            )
            .with_animation(
                "selector-menu",
                Animation::new(std::time::Duration::from_millis(120))
                    .with_easing(gpui::ease_out_quint()),
                |element, delta| {
                    element
                        .opacity(delta)
                        .bottom(px(24.0 - 6.0 * (1.0 - delta)))
                },
            )
            .into_any_element()
    }
}
