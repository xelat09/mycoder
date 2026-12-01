//! auto_prompt — **Notification of mycoder** (Utterance written and sent to the thread by mycoder, not by a person, FLEET §3.6).
//!
//! The agent receives the same user turns as human utterances, but transcript is marked as a gray card separately from human utterances.
//! Rendered as `event · 14:05 (ledger)`. AgentPanel does not know Fleet, so the news card shows the source name.
//! caller passes it (if Captain's ledger is unread, workspace passes "ledger" - same style as `SeatPolicy`).
//!
//! Distinction remains beyond reboot and replay (`session/load`):
//! - Enclose the text sent to the agent with `<mycoder-event source="…" time="…">` … `</mycoder-event>`.
//!   There is no harm in the model just reading "News from mycoder". Leave the same format in DB (role `auto_prompt`)
//! - If the played user turn has this mark, it will be returned to the notification card instead of the person's utterance.
//! - The preface of the thread ([`AgentPanel::set_prompt_context`]·Captain's role and current situation) is not suitable for people's utterances or announcements.
//!   It's attached every time, so I don't make it into a card (just double transcript). In the text to send, `<mycoder-context>`...
//!   Enclose it with `</mycoder-context>` and remove it during playback (do not mix the preface of mycoder with the person's utterance)

use super::*;

/// `turns.role` of DB. Separate from human utterances (`user`) = not subject to full text search and "final input".
pub(crate) const AUTO_PROMPT_ROLE: &str = "auto_prompt";
const EVENT_OPEN: &str = "<mycoder-event";
const EVENT_CLOSE: &str = "</mycoder-event>";
const CONTEXT_OPEN: &str = "<mycoder-context>";
const CONTEXT_CLOSE: &str = "</mycoder-context>";

/// 1 notification of mycoder ([`Entry::AutoPrompt`] of transcript).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct AutoPrompt {
    /// Name of the source (in brackets on the card, determined by caller). If empty, do not include parentheses.
    pub(crate) source: SharedString,
    /// Time sent (local `YYYY-MM-DD HH:MM`). Put only the time on the card. Empty = I don't know.
    pub(crate) sent_at: SharedString,
    /// Main text (exact text given by caller, excluding preface, attachment, and marks).
    pub(crate) text: SharedString,
}

impl AutoPrompt {
    /// News to send now.
    pub(crate) fn now(source: SharedString, text: String) -> AutoPrompt {
        let (date, hour, minute) = chat_core::date::local_now();
        AutoPrompt {
            source,
            sent_at: SharedString::from(format!("{date} {hour:02}:{minute:02}")),
            text: SharedString::from(text),
        }
    }

    /// The text to be sent to the agent (marked). Leave this in DB as well (restore and play back as [`Self::parse`]).
    pub(crate) fn wire(&self) -> String {
        format!(
            "{EVENT_OPEN} source=\"{}\" time=\"{}\">\n{}\n{EVENT_CLOSE}",
            attribute_value(&self.source),
            attribute_value(&self.sent_at),
            self.text.trim_end()
        )
    }

    /// Return from marked text (restoration of DB and regenerated user turn). Preface/attachment before the mark and the closing mark.
    /// The rear part (things added by the agent during playback) is discarded. The main text without the opening mark at the beginning of the line or the closing mark is
    /// It's not news (`None`).
    pub(crate) fn parse(text: &str) -> Option<AutoPrompt> {
        let text = strip_prompt_context(text).unwrap_or_else(|| text.to_string());
        let start = line_start(&text, EVENT_OPEN)?;
        let rest = &text[start + EVENT_OPEN.len()..];
        let header_end = rest.find('>')?;
        let body = &rest[header_end + 1..];
        let body = &body[..body.rfind(EVENT_CLOSE)?];
        Some(AutoPrompt {
            source: SharedString::from(attribute(&rest[..header_end], "source")),
            sent_at: SharedString::from(attribute(&rest[..header_end], "time")),
            text: SharedString::from(
                body.strip_prefix('\n')
                    .unwrap_or(body)
                    .trim_end()
                    .to_string(),
            ),
        })
    }

    /// Card heading (`event · 14:05 (ledger)`). If the time or source is unknown, omit that part.
    pub(crate) fn label(&self) -> String {
        let mut label = i18n::t!("agent.auto_prompt");
        let clock = self.sent_at.rsplit(' ').next().unwrap_or_default();
        if !clock.is_empty() {
            label.push_str(" · ");
            label.push_str(clock);
        }
        if self.source.is_empty() {
            label
        } else {
            i18n::t!(
                "agent.auto_prompt_source",
                "label" => label,
                "source" => self.source.as_ref()
            )
        }
    }
}

/// Drops characters that cannot be included in the mark attributes (quotes, angle brackets, new lines). The source is the word caller, so it should not be included.
fn attribute_value(value: &str) -> String {
    value
        .chars()
        .filter(|character| !matches!(character, '"' | '<' | '>' | '\n' | '\r'))
        .collect()
}

/// The value of `name="…"` in the opening mark (empty if there is none).
fn attribute(header: &str, name: &str) -> String {
    let key = format!("{name}=\"");
    header
        .find(&key)
        .and_then(|start| {
            let value = &header[start + key.len()..];
            value.find('"').map(|end| value[..end].to_string())
        })
        .unwrap_or_default()
}

/// The first position where `needle` appears at the beginning of a line.
fn line_start(text: &str, needle: &str) -> Option<usize> {
    text.match_indices(needle)
        .map(|(position, _)| position)
        .find(|position| *position == 0 || text[..*position].ends_with('\n'))
}

/// Make the preface of the thread in a format that can be distinguished from the main text (so that it can be removed during playback).
pub(crate) fn wrap_prompt_context(context: &str) -> String {
    format!("{CONTEXT_OPEN}\n{}\n{CONTEXT_CLOSE}\n", context.trim_end())
}

/// Remove the preface (`<mycoder-context>` chunk) from the played user turn. If there is no introduction, `None`.
fn strip_prompt_context(text: &str) -> Option<String> {
    let start = line_start(text, CONTEXT_OPEN)?;
    let end = start + text[start..].find(CONTEXT_CLOSE)? + CONTEXT_CLOSE.len();
    Some(format!("{}{}", &text[..start], &text[end..]))
}

/// The played user turn to the entry of transcript (playback of O15/FLEET §3.6). If there is a sign of news
/// If it's not on the card, use the person's utterance (remove the introduction). Do not play turns that only have a preface (empty content).
pub(crate) fn replayed_user_entry(text: String) -> Option<Entry> {
    if let Some(auto) = AutoPrompt::parse(&text) {
        return Some(Entry::AutoPrompt(auto));
    }
    match strip_prompt_context(&text) {
        Some(rest) => {
            let rest = rest.trim();
            (!rest.is_empty()).then(|| Entry::User(SharedString::from(rest.to_string())))
        }
        None => Some(Entry::User(SharedString::from(text))),
    }
}

/// Return from line 1 of DB (role `auto_prompt`). If you can't read the markings, use a card with only text (not human speech).
pub(crate) fn stored_auto_prompt(content: String) -> Entry {
    Entry::AutoPrompt(AutoPrompt::parse(&content).unwrap_or_else(|| AutoPrompt {
        source: SharedString::default(),
        sent_at: SharedString::default(),
        text: SharedString::from(content),
    }))
}

impl AgentPanel {
    /// Send notification of mycoder without switching the displayed tab (such as unread ledger that causes Captain).
    /// `source` is the name of the source to be placed in brackets on the card (caller decides, AgentPanel does not know what the news is).
    /// It arrives at the agent as a user turn. ``What you requested'' and ``final input'' are determined only by the person's utterances, so they do not move.
    pub fn send_auto_prompt_to(
        &mut self,
        thread_index: usize,
        source: &str,
        text: String,
        cx: &mut Context<Self>,
    ) {
        self.send_prompt_entry(
            thread_index,
            text,
            Some(SharedString::from(source.to_string())),
            cx,
        );
    }

    /// Announcement cards (mock `fleet-v2.html`, `.tr .u` gray lines). The ground is bg1, the left edge is fg2 (identification color is
    /// Not used = UI-SPEC §1.3)·Heading 10px fg2·The main text is more modest than human speech (fg1·standard thickness).
    /// Long texts are folded using the same threshold as human speech.
    pub(crate) fn render_auto_prompt_entry(
        &self,
        index: usize,
        auto: &AutoPrompt,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let foldable = user_entry_foldable(&auto.text);
        let expanded = !foldable || self.is_input_expanded(index);
        let shown = if expanded {
            auto.text.clone()
        } else {
            user_entry_preview(&auto.text)
        };
        let mut column = div()
            .flex_1()
            .min_w_0()
            .px(px(11.))
            .py(px(7.))
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(auto.label())),
            )
            .child(
                div()
                    .mt(px(2.))
                    .text_size(px(12.5))
                    .text_color(theme.fg1)
                    .child(self.selectable_text(shown, cx)),
            );
        if foldable && !expanded {
            column =
                column.child(self.render_input_fold_chip(index, auto.text.lines().count(), cx));
        }
        div()
            .flex()
            .items_stretch()
            .rounded(px(7.))
            .overflow_hidden()
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.border)
            .child(div().w(px(2.)).flex_none().bg(theme.fg2))
            .child(column)
            .into_any_element()
    }

    /// For development: Place conversation samples (people's utterances, news cards, and text) and tokens in the thread.
    /// (`MYCODER_FLEET_PROBE=…;captain-transcript`'s offscreen for filming/not sent to agents).
    #[cfg(debug_assertions)]
    pub fn debug_seed_auto_prompts(
        &mut self,
        thread_index: usize,
        source: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        let sent = |clock: &str, text: &str| {
            Entry::AutoPrompt(AutoPrompt {
                source: SharedString::from(source.to_string()),
                sent_at: SharedString::from(format!("2026-09-28 {clock}")),
                text: SharedString::from(text.to_string()),
            })
        };
        thread.entries.extend([
            Entry::User(
                "M2: I want to move the editing core to rope and make undo work in Transaction units.\
                 Route it through the gpui startup path. Running both in parallel is fine."
                    .into(),
            ),
            Entry::Agent(
                "I proposed splitting this into Tasks (rope and undo both touch buffer.rs, so I bundled them into one Task).\
                 Waiting for approval."
                    .into(),
            ),
            sent(
                "14:05",
                "Ledger events (continued from last time). #<seq> <Task-id> <title>: <what happened>:\n\
                 #41 space-gpui gpuiboot: → review_ready — via the window/app/main startup path · 5 files",
            ),
            Entry::Step {
                id: None,
                tool: "fleet_review_task".into(),
                args: "gpui start".into(),
                result: Some("radar ✓ No collision → merge_ready".into()),
                result_lines: 1,
                diffs: Vec::new(),
                parent: None,
            },
            Entry::Agent(
                "gpui start can be integrated just by checking. Integrate is your decision (I posted action-needed).".into(),
            ),
            sent(
                "14:12",
                "Ledger events (continued from last time). #<seq> <Task-id> <title>: <what happened>:\n\
                 #44 space-rope ropedesign: \"Add a test\" directly instructed by a human",
            ),
        ]);
        thread.tokens_used = 4_200;
        thread.tokens_shown = 4_200.0;
        thread.tokens_max = 200_000;
        if thread_index == self.active {
            self.reset_transcript_list(true);
        }
        cx.notify();
    }

    /// For development: Place the thread token (context usage) directly (for testing workspace and shooting offscreen).
    #[cfg(debug_assertions)]
    pub fn debug_set_thread_tokens(
        &mut self,
        thread_index: usize,
        used: u32,
        max: u32,
        cx: &mut Context<Self>,
    ) {
        if let Some(thread) = self.threads.get_mut(thread_index) {
            thread.tokens_used = used;
            thread.tokens_shown = used as f32;
            thread.tokens_max = max;
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AutoPrompt {
        AutoPrompt {
            source: "ledger".into(),
            sent_at: "2026-09-28 14:05".into(),
            text: "ledger new event:\n#12 space-a rope: → review_ready".into(),
        }
    }

    /// You can return to the same message (source, time, text) from the mark on the text you send. Preface: Return even if attachment is in front.
    #[test]
    fn a_marked_body_round_trips_even_behind_the_preamble() {
        let auto = sample();
        let wire = auto.wire();
        assert!(wire.starts_with("<mycoder-event source=\"ledger\" time=\"2026-09-28 14:05\">\n"));
        assert!(wire.ends_with("\n</mycoder-event>"));
        assert_eq!(AutoPrompt::parse(&wire), Some(auto.clone()));

        let full = format!(
            "@src/lib.rs\n{}\n{wire}",
            wrap_prompt_context("You are Captain. \n Current status:\nspace-a | rope | working |")
        );
        assert_eq!(AutoPrompt::parse(&full), Some(auto.clone()));
        // Anything added by the agent after the closing mark during playback is discarded (as a notification).
        assert_eq!(
            AutoPrompt::parse(&format!(
                "{wire}\n<system-reminder>Added</system-reminder>"
            )),
            Some(auto)
        );
    }

    /// Text without marks, texts that are cut off in the middle, and texts that only contain words marked with marks will not be reported as announcements (they will remain as human utterances).
    #[test]
    fn text_without_the_whole_mark_is_not_an_auto_prompt() {
        assert_eq!(AutoPrompt::parse("Fix README"), None);
        assert_eq!(
            AutoPrompt::parse("<mycoder-event source=\"ledger\" time=\"\">\n until halfway"),
            None,
            "There is no closing mark (it was cut off in the middle)"
        );
        assert_eq!(
            AutoPrompt::parse("Description: <mycoder-event> and </mycoder-event>"),
            None,
            "There is no opening mark at the beginning of the line."
        );
    }

    /// Even if the source contains characters that would destroy the seal, it will not be destroyed when read back (dropped and sent).
    #[test]
    fn attribute_values_cannot_break_the_mark() {
        let auto = AutoPrompt {
            source: "Ledger\"Book>\n".into(),
            ..sample()
        };
        let parsed = AutoPrompt::parse(&auto.wire()).expect("Can be read back");
        assert_eq!(parsed.source.as_ref(), "LedgerBook");
        assert_eq!(parsed.text, auto.text);
    }

    /// The heading is `event · time (source)`. If the time or source is unknown, omit that part.
    #[test]
    fn the_card_label_names_the_time_and_the_source() {
        let label = sample().label();
        assert!(label.contains("14:05"), "{label}");
        assert!(label.contains("ledger"), "{label}");
        assert!(!label.contains("2026"), "No date: {label}");
        let bare = AutoPrompt {
            source: SharedString::default(),
            sent_at: SharedString::default(),
            ..sample()
        };
        assert_eq!(bare.label(), i18n::t!("agent.auto_prompt"));
    }

    /// Replayed user turn: If there is a notification mark, it is a card, if the person's utterance has an introduction, it is the person's utterance without the introduction,
    /// Turns with only a preface will not be issued, and utterances without a preface will remain the same as before.
    #[test]
    fn replayed_user_turns_keep_the_kind_and_drop_the_preamble() {
        let context = wrap_prompt_context("You are Captain.");
        let replayed_event = format!("{context}\n{}", sample().wire());
        assert!(matches!(
            replayed_user_entry(replayed_event),
            Some(Entry::AutoPrompt(auto)) if auto == sample()
        ));
        assert!(matches!(
            replayed_user_entry(format!("{context}\n Goal: Replace with rope")),
            Some(Entry::User(text)) if text.as_ref() == "Goal: Replace with rope"
        ));
        assert!(replayed_user_entry(context).is_none());
        assert!(matches!(
            replayed_user_entry("As is".to_string()),
            Some(Entry::User(text)) if text.as_ref() == "As is"
        ));
    }

    /// A cycle of sending, saving, restoring, and reproducing (FLEET §3.6): News is accumulated in a different type from human utterances,
    /// It arrives with a mark after the introduction without moving the "What I asked for" and "Final input". Returning from DB returns the same text.
    /// Even if the agent reproduces the information, news remains news and human utterances remain human utterances (the introduction is removed).
    #[gpui::test]
    fn an_auto_prompt_stays_apart_from_human_turns_across_restore_and_replay(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_agent_auto_prompt_{}_{}",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::create_dir_all(&root).expect("Create a working directory");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let storage = storage::Storage::open(&root.join("mycoder.db")).expect("Open DB");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.set_storage(storage.clone(), cx);
            let active = panel.active;
            let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
            panel.threads[active].command_tx = Some(command_tx);
            panel.dest_cwd = Some(root.clone());
            panel.set_prompt_context(active, "ROLE\n".to_string());
            let mut sent = |panel: &mut AgentPanel| {
                panel.threads[active].running = false;
                match command_rx.try_recv() {
                    Ok(SessionCommand::Prompt(text)) => text,
                    other => panic!("prompt not sent: {other:?}"),
                }
            };

            panel.send_auto_prompt_to(
                active,
                "ledger",
                "#12 space-a rope: → review_ready".into(),
                cx,
            );
            let wire = sent(panel);
            let auto = match panel.threads[active].entries.last() {
                Some(Entry::AutoPrompt(auto)) => auto.clone(),
                _ => panic!("Stack news in a different type from human utterances"),
            };
            assert_eq!(auto.source.as_ref(), "ledger");
            assert_eq!(auto.text.as_ref(), "#12 space-a rope: → review_ready");
            assert_eq!(
                wire,
                format!(
                    "<mycoder-context>\nROLE\n</mycoder-context>\n\n{}",
                    auto.wire()
                ),
                "It will arrive with a mark behind the introduction."
            );
            let thread = &panel.threads[active];
            assert!(
                thread.last_prompt.is_none(),
                "The news is not something I asked for."
            );
            assert!(
                thread.last_input_at_ms.is_none(),
                "News is not human input"
            );

            panel.send_prompt_text("Add a test too".into(), cx);
            let human_wire = sent(panel);
            assert_eq!(
                panel.threads[active].last_prompt.as_deref(),
                Some("Add a test too")
            );

            // Save → Restore (same as restart `thread_from_storage`).
            panel.persist_thread(active);
            let id = panel.threads[active].id.clone();
            let roles: Vec<String> = storage
                .load_recent_turns(&id, 10)
                .expect("Can read turns")
                .into_iter()
                .map(|(role, _)| role)
                .collect();
            assert_eq!(
                roles,
                vec![AUTO_PROMPT_ROLE.to_string(), "user".to_string()]
            );
            let restored = thread_from_storage(&storage, &id, "Captain", 0, RESTORED_TURNS, cx);
            assert!(matches!(
                restored.entries.as_slice(),
                [Entry::AutoPrompt(back), Entry::User(human)]
                    if *back == auto && human.as_ref() == "Add a test too"
            ));

            // An agent played the same text (conversation opened at `session/load`).
            let index = panel.threads.len();
            let mut replayed = Thread::empty("reproduction".to_string(), index);
            replayed.replay_pending = true;
            panel.threads.push(replayed);
            panel.on_event(
                index,
                AgentEvent::HistoryReplayed {
                    items: vec![
                        acp_client::history::ReplayItem::User(wire),
                        acp_client::history::ReplayItem::Agent("gpui launch can be integrated".into()),
                        acp_client::history::ReplayItem::User(human_wire),
                    ],
                    omitted: 0,
                },
                cx,
            );
            assert!(matches!(
                panel.threads[index].entries.as_slice(),
                [Entry::AutoPrompt(back), Entry::Agent(_), Entry::User(human)]
                    if *back == auto && human.as_ref() == "Add a test too"
            ));
            assert_eq!(
                panel.threads[index].last_prompt.as_deref(),
                Some("Add a test too"),
                "Even in playback, “what you asked for” comes from the person’s utterances."
            );
        });
        if let Err(error) = std::fs::remove_dir_all(&root) {
            eprintln!("Can't delete temporary directory: {error}");
        }
    }

    /// The line DB is the marked text. Lines that cannot be read are not made into human utterances, but are made into text-only cards.
    #[test]
    fn stored_rows_come_back_as_cards() {
        assert!(matches!(
            stored_auto_prompt(sample().wire()),
            Entry::AutoPrompt(auto) if auto == sample()
        ));
        assert!(matches!(
            stored_auto_prompt("Unmarked text".to_string()),
            Entry::AutoPrompt(auto) if auto.text.as_ref() == "Unmarked text" && auto.source.is_empty()
        ));
    }
}
