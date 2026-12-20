//! history_view — thread history (⌘⇧H, 🕘, O15). A dedicated overlay that replaces the Picker.
//!
//! Three sections are shown in one list:
//!
//! 1. **Threads in this project** — threads from mycoder's DB (including closed ones, newest first). Filter by name with the
//!    input. The filter key is the same as for panel restore: "TaskSpace stable id + legacy display name".
//! 2. **Agent's past conversations** — conversations asked of the current thread's agent via `session/list` (including ones
//!    created with the CLI). Ask **only once when opened** (no polling; don't start an extra agent just for the list or
//!    fold it away, and don't send a prompt). Hide conversations mycoder already has (DB threads and open tab conversation ids).
//!    For SSH projects, the remote agent is queried, so the heading includes the host (the conversations belong to that
//!    machine's account).
//! 3. **Content matches (all threads)** — with input, full-text search the bodies of all Editor / Fleet / Chat threads
//!    (limits on count and excerpt length in storage). Selecting one opens that thread, jumps to the matching message, and highlights it.
//!
//! Input uses a proper IME-aware `EditorView::plain` (the Picker's hand-written key handling can't search in Japanese).
//! ↑↓ to select, ⏎ to open, esc or a background click to close (common UI-SPEC §7 behavior). Colors match the Picker
//! (leading ● = thread color, selection surface = dim project color); no hue is used for state.

use crate::workspace::*;
use agent_panel::{AgentSessionSummary, SessionListing};
use std::collections::HashSet;
use std::time::Duration;

/// Number of full-text results (one per thread). Storage also has its own limit.
const HISTORY_MATCH_LIMIT: usize = 50;
/// Delay after typing stops before searching, so we don't hit the DB on every keystroke.
const HISTORY_SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);

/// State of the open history view (`WorkspaceOverlays::thread_history`).
pub(crate) struct ThreadHistoryState {
    /// Input field (a proper IME-aware `EditorView::plain`).
    input: Entity<EditorView>,
    /// Current input (a copy of the input field's text).
    query: String,
    /// Focus location before opening (restored if we close without opening anything).
    previous_focus: Option<FocusHandle>,
    /// Threads in this project (from DB, newest first, including closed ones).
    threads: Vec<HistoryThread>,
    /// Agent asked for the list (label).
    agent: SharedString,
    /// Panel that asked for the list (for the project active when opened). Conversations open in this panel.
    panel: Entity<AgentPanel>,
    /// This project's root (used to tell whether a listed conversation belongs to another worktree).
    root: PathBuf,
    agent_sessions: AgentSessions,
    matches: HistoryMatches,
    /// Full-text search generation (so an older search can't overwrite results for newer input).
    search_generation: u64,
    /// Which of the selectable rows is selected.
    selected: usize,
    scroll: gpui::ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

/// One row for a thread in this project.
#[derive(Clone, Debug)]
struct HistoryThread {
    id: String,
    name: String,
    color_index: i64,
    branch: Option<String>,
    tokens_used: i64,
    archived: bool,
    created_at: i64,
    last_input_at: Option<i64>,
}

/// State of the "Agent's past conversations" section.
enum AgentSessions {
    /// Can't ask for the list (window without a destination, unknown agent). Hide the section entirely.
    Unavailable,
    Loading,
    Loaded(Vec<AgentSessionSummary>),
    /// The agent doesn't advertise `session/list`.
    Unsupported,
    Failed(SharedString),
}

/// State of the full-text search.
enum HistoryMatches {
    /// Input is empty (hide the section).
    Idle,
    Searching,
    Loaded(Vec<HistoryMatch>),
    Failed(SharedString),
}

/// One full-text search match.
struct HistoryMatch {
    hit: storage::TurnSearchHit,
    /// Where the conversation is (project name, with host for SSH / Chat).
    place: SharedString,
    /// The match with its surroundings collapsed into one line.
    snippet: SharedString,
}

/// One row in the list.
#[derive(Clone, Debug, PartialEq)]
enum HistoryRow {
    Header(SharedString),
    /// One-line status for loading, empty, or failure (not selectable).
    Message(SharedString),
    Thread(usize),
    AgentSession(usize),
    Match(usize),
}

impl HistoryRow {
    fn selectable(&self) -> bool {
        matches!(
            self,
            HistoryRow::Thread(_) | HistoryRow::AgentSession(_) | HistoryRow::Match(_)
        )
    }
}

impl ThreadHistoryState {
    /// Build list rows from the current input and loading state.
    fn rows(&self) -> Vec<HistoryRow> {
        let query = self.query.trim();
        let mut rows = Vec::new();

        let threads: Vec<usize> = (0..self.threads.len())
            .filter(|index| {
                query.is_empty() || ui::fuzzy_score(query, &self.threads[*index].name).is_some()
            })
            .collect();
        if query.is_empty() || !threads.is_empty() {
            rows.push(HistoryRow::Header(SharedString::from(i18n::t!(
                "agent.history_section_threads"
            ))));
            if threads.is_empty() {
                rows.push(HistoryRow::Message(SharedString::from(i18n::t!(
                    "agent.history_threads_empty"
                ))));
            }
            rows.extend(threads.into_iter().map(HistoryRow::Thread));
        }

        let agent_rows: Vec<HistoryRow> = match &self.agent_sessions {
            AgentSessions::Unavailable => Vec::new(),
            AgentSessions::Loading => vec![HistoryRow::Message(SharedString::from(i18n::t!(
                "agent.history_agent_loading"
            )))],
            AgentSessions::Unsupported => {
                vec![HistoryRow::Message(SharedString::from(i18n::t!(
                    "agent.history_agent_unsupported",
                    "agent" => &self.agent
                )))]
            }
            AgentSessions::Failed(error) => {
                vec![HistoryRow::Message(SharedString::from(i18n::t!(
                    "agent.history_agent_failed",
                    "error" => error
                )))]
            }
            AgentSessions::Loaded(sessions) if sessions.is_empty() => {
                vec![HistoryRow::Message(SharedString::from(i18n::t!(
                    "agent.history_agent_empty"
                )))]
            }
            AgentSessions::Loaded(sessions) => (0..sessions.len())
                .filter(|index| {
                    query.is_empty()
                        || ui::fuzzy_score(query, &agent_session_title(&sessions[*index])).is_some()
                })
                .map(HistoryRow::AgentSession)
                .collect(),
        };
        if !agent_rows.is_empty() {
            let header = i18n::t!("agent.history_section_agent", "agent" => &self.agent);
            rows.push(HistoryRow::Header(SharedString::from(header)));
            rows.extend(agent_rows);
        }

        let match_rows: Vec<HistoryRow> = match &self.matches {
            HistoryMatches::Idle => Vec::new(),
            HistoryMatches::Searching => vec![HistoryRow::Message(SharedString::from(i18n::t!(
                "agent.history_matches_searching"
            )))],
            HistoryMatches::Failed(error) => {
                vec![HistoryRow::Message(SharedString::from(i18n::t!(
                    "agent.history_matches_failed",
                    "error" => error
                )))]
            }
            HistoryMatches::Loaded(matches) if matches.is_empty() => {
                vec![HistoryRow::Message(SharedString::from(i18n::t!(
                    "agent.history_matches_empty"
                )))]
            }
            HistoryMatches::Loaded(matches) => (0..matches.len()).map(HistoryRow::Match).collect(),
        };
        if !query.is_empty() && !match_rows.is_empty() {
            rows.push(HistoryRow::Header(SharedString::from(i18n::t!(
                "agent.history_section_matches"
            ))));
            rows.extend(match_rows);
        }
        rows
    }
}

/// Heading for a listed conversation ("Untitled conversation" if it has no title).
fn agent_session_title(session: &AgentSessionSummary) -> String {
    session
        .title
        .as_deref()
        .map(|title| title.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| i18n::t!("agent.history_untitled_session"))
}

/// Position of a selectable row (index into `rows`).
fn selectable_positions(rows: &[HistoryRow]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row.selectable())
        .map(|(position, _)| position)
        .collect()
}

impl Workspace {
    /// Open thread history (⌘⇧H / 🕘 / palette "AI: Thread History", #5 / O15). Shows threads of the **active project**,
    /// asks the agent for past conversations once, and searches all thread bodies as the user types.
    pub(crate) fn open_thread_history(
        &mut self,
        _: &ThreadHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(storage) = self.persistence.storage.clone() else {
            return;
        };
        let Some((scope, legacy, root)) = self.active_slot().map(|slot| {
            (
                slot.task_space.id.as_str().to_string(),
                slot.name.to_string(),
                slot.worktree.root().to_path_buf(),
            )
        }) else {
            return;
        };
        if self.overlays.picker.is_some() {
            self.close_picker(window, cx);
        }
        let previous_focus = match self.overlays.thread_history.take() {
            Some(previous) => previous.previous_focus,
            None => window.focused(cx),
        };
        let threads: Vec<HistoryThread> = storage
            .load_all_threads()
            .unwrap_or_default()
            .into_iter()
            .filter(|row| row.3 == scope || row.3 == legacy)
            .map(
                |(
                    id,
                    name,
                    color_index,
                    _project,
                    branch,
                    tokens_used,
                    archived,
                    created_at,
                    last_input_at,
                )| HistoryThread {
                    id,
                    name,
                    color_index,
                    branch,
                    tokens_used,
                    archived,
                    created_at,
                    last_input_at,
                },
            )
            .collect();

        let panel = self.active_session_mut().agent_panel.clone();
        let agent = panel.read(cx).history_agent(cx);
        let listing = panel.update(cx, |panel, cx| panel.list_agent_sessions(&agent, cx));
        let agent_sessions = if listing.is_some() {
            AgentSessions::Loading
        } else {
            AgentSessions::Unavailable
        };

        let accent = self
            .active_slot()
            .map(|slot| slot.color)
            .unwrap_or_else(|| project_color(0));
        let input = cx.new(|cx| EditorView::plain(self.theme.clone(), accent, true, cx));
        let subscriptions = vec![
            cx.observe(&input, |workspace, _, cx| {
                workspace.on_history_query_changed(cx)
            }),
            cx.subscribe_in(&input, window, |workspace, _, event, window, cx| {
                if matches!(event, ComposerEvent::Submit) {
                    workspace.confirm_history_selection(window, cx);
                }
            }),
        ];
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self.overlays.thread_history = Some(ThreadHistoryState {
            input,
            query: String::new(),
            previous_focus,
            threads,
            agent,
            panel: panel.clone(),
            root,
            agent_sessions,
            matches: HistoryMatches::Idle,
            search_generation: 0,
            selected: 0,
            scroll: gpui::ScrollHandle::new(),
            _subscriptions: subscriptions,
        });
        cx.notify();

        let Some(listing) = listing else {
            return;
        };
        // When the list arrives, filter out conversations mycoder already has (DB threads and open tabs) before displaying.
        let open_sessions: HashSet<String> =
            panel.read(cx).open_session_ids().into_iter().collect();
        cx.spawn(async move |workspace, cx| {
            let listed = listing.await;
            let known = cx
                .background_executor()
                .spawn(async move { storage.load_known_sessions() })
                .await;
            let updated = workspace.update(cx, |workspace, cx| {
                let Some(state) = workspace.overlays.thread_history.as_mut() else {
                    return; // closed
                };
                if state.panel != panel {
                    return; // reopened for another project
                }
                state.agent_sessions = match listed {
                    Ok(SessionListing::Listed(sessions)) => {
                        let mut known: HashSet<String> = match known {
                            Ok(known) => known.into_iter().collect(),
                            Err(error) => {
                                eprintln!("History: can't read mycoder conversation ids (can't remove duplicates): {error:#}");
                                HashSet::new()
                            }
                        };
                        known.extend(open_sessions);
                        AgentSessions::Loaded(agent_panel::fresh_agent_sessions(
                            sessions,
                            &known,
                            cx,
                        ))
                    }
                    Ok(SessionListing::Unsupported) => AgentSessions::Unsupported,
                    Err(error) => {
                        eprintln!("History: can't list the agent's conversations: {error:#}");
                        AgentSessions::Failed(SharedString::from(format!("{error:#}")))
                    }
                };
                workspace.clamp_history_selection();
                cx.notify();
            });
            if let Err(error) = updated {
                eprintln!("History: can't show the list (window closed): {error:#}");
            }
        })
        .detach();
    }

    /// Palette "AI: Continue in a New Session": take the currently viewed thread (or the current chat in Chat),
    /// prepend a summary, and continue in a new session (O15). If unavailable, show a one-line reason.
    pub(crate) fn continue_in_new_session(
        &mut self,
        _: &ContinueInNewSession,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = if self.chat_mode() {
            self.chat_panel()
        } else {
            Some(self.active_session_mut().agent_panel.clone())
        };
        let continued = panel.is_some_and(|panel| {
            panel.update(cx, |panel, cx| {
                let index = panel.active_thread();
                panel.continue_in_new_session(index, cx)
            })
        });
        if !continued {
            self.push_toast(
                SharedString::from(i18n::t!("agent.handoff_unavailable")),
                self.theme.fg2,
                cx,
            );
        }
    }

    /// Close without opening anything (esc, background click). Restore focus to where it was.
    pub(crate) fn close_thread_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.overlays.thread_history.take() else {
            return;
        };
        if let Some(previous) = state.previous_focus {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    /// Input changed: reset selection to the first row and, if non-empty, search all thread bodies (after a short delay).
    fn on_history_query_changed(&mut self, cx: &mut Context<Self>) {
        let Some(storage) = self.persistence.storage.clone() else {
            return;
        };
        let Some(state) = self.overlays.thread_history.as_mut() else {
            return;
        };
        let query = state.input.read(cx).plain_text();
        if query == state.query {
            return;
        }
        state.query = query.clone();
        state.selected = 0;
        state.scroll.scroll_to_item(0);
        state.search_generation = state.search_generation.wrapping_add(1);
        let generation = state.search_generation;
        let query = query.trim().to_string();
        if query.is_empty() {
            state.matches = HistoryMatches::Idle;
            cx.notify();
            return;
        }
        state.matches = HistoryMatches::Searching;
        cx.notify();
        cx.spawn(async move |workspace, cx| {
            cx.background_executor()
                .timer(HISTORY_SEARCH_DEBOUNCE)
                .await;
            let still_current = workspace
                .update(cx, |workspace, _| {
                    workspace
                        .overlays
                        .thread_history
                        .as_ref()
                        .is_some_and(|state| state.search_generation == generation)
                })
                .unwrap_or(false);
            if !still_current {
                return;
            }
            let search_query = query.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let hits = storage.search_thread_turns(
                        None,
                        true,
                        &search_query,
                        HISTORY_MATCH_LIMIT,
                    )?;
                    // Name of a project that isn't open (TaskSpace title). If unreadable, show the id as-is.
                    let titles: HashMap<String, String> = match storage.load_task_spaces() {
                        Ok(records) => records
                            .into_iter()
                            .map(|record| (record.id, record.title))
                            .collect(),
                        Err(error) => {
                            eprintln!("History: can't read the TaskSpace name: {error:#}");
                            HashMap::new()
                        }
                    };
                    anyhow::Ok((hits, titles))
                })
                .await;
            let updated = workspace.update(cx, |workspace, cx| {
                let matches = match result {
                    Ok((hits, titles)) => {
                        let lowercase = query.to_lowercase();
                        HistoryMatches::Loaded(
                            hits.into_iter()
                                .map(|hit| HistoryMatch {
                                    place: workspace.history_place(&hit.project, &titles),
                                    snippet: agent_panel::snippet_around(&hit.excerpt, &lowercase),
                                    hit,
                                })
                                .collect(),
                        )
                    }
                    Err(error) => {
                        eprintln!("History: full-text search failed: {error:#}");
                        HistoryMatches::Failed(SharedString::from(format!("{error:#}")))
                    }
                };
                let Some(state) = workspace.overlays.thread_history.as_mut() else {
                    return;
                };
                if state.search_generation != generation {
                    return; // a search for newer input is already running
                }
                state.matches = matches;
                workspace.clamp_history_selection();
                cx.notify();
            });
            if let Err(error) = updated {
                eprintln!("History: can't show search results (window closed): {error:#}");
            }
        })
        .detach();
    }

    /// Where a matching conversation lives (Chat / this window's project name /
    /// title of a project that isn't open).
    fn history_place(&self, project: &str, titles: &HashMap<String, String>) -> SharedString {
        if project == chat_core::STORAGE_SCOPE {
            return SharedString::from(i18n::t!("agent.history_scope_chat"));
        }
        if let Some(slot) =
            self.project_sessions.projects.iter().find(|slot| {
                slot.task_space.id.as_str() == project || slot.name.as_ref() == project
            })
        {
            return slot.name.clone();
        }
        titles
            .get(project)
            .map(|title| SharedString::from(title.clone()))
            .unwrap_or_else(|| SharedString::from(project.to_string()))
    }

    /// Clamp the selection when rows are added or removed.
    fn clamp_history_selection(&mut self) {
        let Some(state) = self.overlays.thread_history.as_mut() else {
            return;
        };
        let count = selectable_positions(&state.rows()).len();
        state.selected = state.selected.min(count.saturating_sub(1));
    }

    /// ↑↓ (`delta` = -1 / +1). Wrap at the ends and scroll the selected row into view. During IME conversion, pass through to the input.
    fn move_history_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(state) = self.overlays.thread_history.as_mut() else {
            return;
        };
        if state.input.read(cx).has_marked_text() {
            return;
        }
        cx.stop_propagation();
        let positions = selectable_positions(&state.rows());
        if positions.is_empty() {
            return;
        }
        let count = positions.len() as isize;
        state.selected = (state.selected as isize + delta).rem_euclid(count) as usize;
        state.scroll.scroll_to_item(positions[state.selected]);
        cx.notify();
    }

    /// ⏎: open the selected row.
    fn confirm_history_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.overlays.thread_history.as_ref() else {
            return;
        };
        let rows = state.rows();
        let Some(position) = selectable_positions(&rows).get(state.selected).copied() else {
            return;
        };
        self.confirm_history_row(rows[position].clone(), window, cx);
    }

    /// Open a row (⏎ / click). Close the view first, then navigate according to the row's kind.
    fn confirm_history_row(
        &mut self,
        row: HistoryRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !row.selectable() {
            return;
        }
        let Some(state) = self.overlays.thread_history.take() else {
            return;
        };
        cx.notify();
        match row {
            HistoryRow::Thread(index) => {
                let Some(thread) = state.threads.get(index).cloned() else {
                    return;
                };
                let panel = state.panel.clone();
                let thread_index = panel.update(cx, |panel, cx| {
                    panel.open_thread_from_history(
                        &thread.id,
                        &thread.name,
                        thread.color_index.max(0) as usize,
                        thread.created_at,
                        thread.last_input_at,
                        cx,
                    )
                });
                self.reveal_history_thread(panel, thread_index, None, window, cx);
            }
            HistoryRow::AgentSession(index) => {
                let AgentSessions::Loaded(sessions) = &state.agent_sessions else {
                    return;
                };
                let Some(session) = sessions.get(index).cloned() else {
                    return;
                };
                let panel = state.panel.clone();
                let agent = state.agent.clone();
                let thread_index = panel.update(cx, |panel, cx| {
                    panel.open_agent_session(&agent, &session, cx)
                });
                self.reveal_history_thread(panel, thread_index, None, window, cx);
            }
            HistoryRow::Match(index) => {
                let HistoryMatches::Loaded(matches) = &state.matches else {
                    return;
                };
                let Some(found) = matches.get(index) else {
                    return;
                };
                let query = state.query.trim().to_string();
                self.open_history_match(found.hit.clone(), query, window, cx);
            }
            HistoryRow::Header(_) | HistoryRow::Message(_) => {}
        }
    }

    /// Show the opened thread: bring its cell to the front in Fleet (M14); otherwise open the Agent dock.
    /// If `query` is present, jump to and highlight the matching message (with text in the search bar); otherwise focus the composer.
    fn reveal_history_thread(
        &mut self,
        panel: Entity<AgentPanel>,
        thread_index: Option<usize>,
        query: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chrome.fleet_mode {
            if let Some(thread_index) = thread_index {
                let space = self
                    .project_sessions
                    .sessions()
                    .position(|session| session.agent_panel == panel);
                if let Some(space) = space {
                    self.reveal_agent_in_fleet(space, thread_index, window, cx);
                }
            }
        } else if !self.chat_mode() {
            // Since the right dock was hidden, always select the Agents tab when showing a thread.
            // Now that the tabs are permanent, the selection determines what's shown, so always select Agents.
            self.select_surface(SurfaceSelection::Agent);
        }
        // Move focus into the panel after the switch/dock toggling has determined focus.
        window.defer(cx, move |window, cx| {
            panel.update(cx, |panel, cx| match &query {
                Some(query) => panel.reveal_transcript_match(query, window, cx),
                None => panel.focus_composer(window, cx),
            });
        });
        cx.notify();
    }

    /// Open a full-text match: Chat conversations in Chat; conversations in this window's project in that project;
    /// switch projects as needed. For an unopened local project, open it on the rail first. For unopenable targets (e.g., SSH),
    /// just notify the user (don't silently connect to another machine).
    fn open_history_match(
        &mut self,
        hit: storage::TurnSearchHit,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if hit.project == chat_core::STORAGE_SCOPE {
            self.set_chat_mode(true, window, cx);
            if let Some(panel) = self.chat_panel() {
                panel.update(cx, |panel, cx| panel.open_chat(&hit.thread_id, cx));
                window.defer(cx, move |window, cx| {
                    panel.update(cx, |panel, cx| {
                        panel.reveal_transcript_match(&query, window, cx)
                    });
                });
            }
            return;
        }
        let Some(index) = self
            .history_slot_for(&hit.project)
            .or_else(|| self.open_history_project(&hit.project, cx))
        else {
            let titles = match self
                .persistence
                .storage
                .as_ref()
                .map(|storage| storage.load_task_spaces())
            {
                Some(Ok(records)) => records
                    .into_iter()
                    .map(|record| (record.id, record.title))
                    .collect(),
                _ => HashMap::new(),
            };
            let place = self.history_place(&hit.project, &titles);
            self.push_toast(
                SharedString::from(i18n::t!("agent.history_project_closed", "project" => &place)),
                self.theme.fg2,
                cx,
            );
            return;
        };
        if self.chat_mode() || index != self.project_sessions.active {
            self.switch_project(index, window, cx);
        }
        let Some(panel) = self
            .project_sessions
            .session(index)
            .map(|session| session.agent_panel.clone())
        else {
            return;
        };
        let thread_index = panel.update(cx, |panel, cx| {
            panel.open_thread_at_turn(
                &hit.thread_id,
                &hit.thread_name,
                hit.color_index.max(0) as usize,
                hit.thread_created_at,
                hit.thread_last_input_at,
                hit.turn_id,
                cx,
            )
        });
        self.reveal_history_thread(panel, thread_index, Some(query), window, cx);
    }

    /// Position of this window's project that owns the thread (`threads.project`).
    fn history_slot_for(&self, project: &str) -> Option<usize> {
        self.project_sessions
            .projects
            .iter()
            .position(|slot| slot.task_space.id.as_str() == project)
            .or_else(|| {
                // Older versions saved the project's display name.
                self.project_sessions
                    .projects
                    .iter()
                    .position(|slot| slot.name.as_ref() == project)
            })
    }

    /// Conversations in unopened projects: if the TaskSpace record belongs to this machine (local), open its folder on the rail
    /// and return the position. Don't open SSH ones or folders that no longer exist (`None`).
    fn open_history_project(&mut self, project: &str, cx: &mut Context<Self>) -> Option<usize> {
        let storage = self.persistence.storage.clone()?;
        let record = match storage.load_task_spaces() {
            Ok(records) => records.into_iter().find(|record| record.id == project)?,
            Err(error) => {
                eprintln!("History: can't read the TaskSpace: {error:#}");
                return None;
            }
        };
        let local: Arc<dyn Host> = host::LocalHost::shared();
        // The stable id is derived from host + root = if it matches when recomputed locally, it belongs to this machine.
        if project::stable_worktree_id_on(local.as_ref(), &record.root) != project
            || !record.root.is_dir()
        {
            return None;
        }
        self.open_folder_in_rail(local, record.root.clone(), None, cx);
        self.history_slot_for(project)
    }

    /// For development (offscreen verification): put a word into the history view's input. Also used by tests.
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn debug_history_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if let Some(state) = self.overlays.thread_history.as_ref() {
            state
                .input
                .update(cx, |input, cx| input.set_plain_text(query, cx));
        }
    }

    /// For development (offscreen verification): move the selection to the `n`-th selectable row. Also used by tests.
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn debug_history_select(&mut self, target: usize, cx: &mut Context<Self>) {
        if let Some(state) = self.overlays.thread_history.as_mut() {
            let positions = selectable_positions(&state.rows());
            if let Some(position) = positions.get(target) {
                state.selected = target;
                state.scroll.scroll_to_item(*position);
            }
            cx.notify();
        }
    }

    /// For development (offscreen verification): return per-section counts in one line. **No titles** — verify only whether
    /// the list was retrieved, without capturing the real agent's list (the user's own conversations) (`MYCODER_HISTORY_PROBE=count`).
    #[cfg(debug_assertions)]
    pub(crate) fn debug_history_counts(&self) -> String {
        let Some(state) = self.overlays.thread_history.as_ref() else {
            return "closed".to_string();
        };
        let agent = match &state.agent_sessions {
            AgentSessions::Unavailable => "unavailable".to_string(),
            AgentSessions::Loading => "loading".to_string(),
            AgentSessions::Unsupported => "unsupported".to_string(),
            AgentSessions::Failed(error) => format!("failed ({error})"),
            AgentSessions::Loaded(sessions) => format!(
                "{} sessions ({} with a title, {} from another worktree)",
                sessions.len(),
                sessions
                    .iter()
                    .filter(|session| session.title.is_some())
                    .count(),
                sessions
                    .iter()
                    .filter(|session| session.cwd != state.root)
                    .count()
            ),
        };
        let matches = match &state.matches {
            HistoryMatches::Idle => "idle".to_string(),
            HistoryMatches::Searching => "searching".to_string(),
            HistoryMatches::Failed(error) => format!("failed ({error})"),
            HistoryMatches::Loaded(matches) => format!("{} hits", matches.len()),
        };
        format!(
            "threads={} agent={agent} matches={matches}",
            state.threads.len()
        )
    }

    /// For development (offscreen verification): open the selected row (same as ⏎).
    #[cfg(debug_assertions)]
    pub(crate) fn debug_history_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_history_selection(window, cx);
    }

    /// Thread history overlay (same position and surface as the Picker).
    pub(crate) fn render_thread_history(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.overlays.thread_history.as_ref()?;
        let theme = self.theme.clone();
        let accent = self
            .active_slot()
            .map(|slot| slot.color)
            .unwrap_or_else(|| project_color(0));
        let rows = state.rows();
        let selected_position = selectable_positions(&rows).get(state.selected).copied();
        let empty = state.query.is_empty();

        let input_row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(12.5))
            .child(div().flex_none().text_color(theme.fg2).child("⌕"))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h(px(20.))
                    // Handle ↑↓ before the input field's line movement to move the list selection (pass through during IME conversion).
                    .capture_action(cx.listener(|this, _: &editor_view::MoveUp, _, cx| {
                        this.move_history_selection(-1, cx)
                    }))
                    .capture_action(cx.listener(|this, _: &editor_view::MoveDown, _, cx| {
                        this.move_history_selection(1, cx)
                    }))
                    // Esc = close (the input forwards `editor::Cancel` to the parent except when collapsing a multi-selection).
                    .on_action(cx.listener(|this, _: &editor_view::Cancel, window, cx| {
                        this.close_thread_history(window, cx)
                    }))
                    .child(state.input.clone())
                    .when(empty, |field| {
                        field.child(
                            div()
                                .absolute()
                                .top(px(2.))
                                .left(px(2.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("agent.history_placeholder"))),
                        )
                    }),
            );

        let list = div()
            .id("thread-history-list")
            .flex()
            .flex_col()
            .p_1()
            .max_h(px(460.))
            .overflow_y_scroll()
            .track_scroll(&state.scroll)
            .children(rows.iter().enumerate().map(|(position, row)| {
                self.render_history_row(
                    state,
                    row,
                    position,
                    Some(position) == selected_position,
                    accent,
                    cx,
                )
            }));

        let footer = div()
            .px_3()
            .py(px(6.))
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(10.5))
            .text_color(theme.fg2)
            .child(SharedString::from(
                i18n::t!("agent.history_footer", "key" => keymap_core::keystroke_label("enter")),
            ));

        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(96.))
                // Close on background click (same as the Picker).
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_thread_history(window, cx)),
                )
                .child(
                    div()
                        .w(px(640.))
                        .flex()
                        .flex_col()
                        .bg(theme.bg2)
                        .rounded(px(12.))
                        .border_1()
                        .border_color(theme.border)
                        .overflow_hidden()
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(10.),
                            gpui::hsla(0., 0., 0., 0.45),
                        )
                        .blur_radius(px(28.))])
                        // Don't let clicks inside the box propagate to the background "close". Restore focus to the input.
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                if let Some(state) = this.overlays.thread_history.as_ref() {
                                    let handle = state.input.read(cx).focus_handle(cx);
                                    window.focus(&handle, cx);
                                }
                            }),
                        )
                        .child(input_row)
                        .child(list)
                        .child(footer),
                )
                .into_any_element(),
        )
    }

    fn render_history_row(
        &self,
        state: &ThreadHistoryState,
        row: &HistoryRow,
        position: usize,
        selected: bool,
        accent: Hsla,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = &self.theme;
        let base = |id: (&'static str, usize)| {
            let row_theme = theme.clone();
            div()
                .id(id)
                .flex()
                .flex_col()
                .gap(px(2.))
                .px_2()
                .py(px(5.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(move |style| style.bg(row_theme.bg1))
                .when(selected, |element| element.bg(accent.alpha(0.16)))
        };
        let line = |label: SharedString, detail: Option<SharedString>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .text_size(px(12.5))
                .text_color(if selected { theme.fg0 } else { theme.fg1 })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label),
                )
                .when_some(detail, |element, detail| {
                    element.child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child(detail),
                    )
                })
        };
        let dot = |color: Hsla| div().size(px(7.)).rounded(px(3.5)).flex_none().bg(color);
        let confirm = cx.listener(move |this, _: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            let row = this
                .overlays
                .thread_history
                .as_ref()
                .and_then(|state| state.rows().get(position).cloned());
            if let Some(row) = row {
                this.confirm_history_row(row, window, cx);
            }
        });
        match row {
            HistoryRow::Header(label) => div()
                .px_2()
                .pt(px(if position == 0 { 4. } else { 10. }))
                .pb(px(3.))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg2)
                .child(label.clone())
                .into_any_element(),
            HistoryRow::Message(text) => div()
                .px_2()
                .py(px(5.))
                .text_size(px(11.5))
                .text_color(theme.fg2)
                .child(text.clone())
                .into_any_element(),
            HistoryRow::Thread(index) => {
                let Some(thread) = state.threads.get(*index) else {
                    return div().into_any_element();
                };
                let mut detail = Vec::new();
                if let Some(branch) = &thread.branch {
                    detail.push(format!("⎇ {branch}"));
                }
                if thread.tokens_used > 0 {
                    detail.push(format!("Σ {:.1}k", thread.tokens_used as f32 / 1000.0));
                }
                let mut when = i18n::t!(
                    "time.started",
                    "when" => agent_panel::relative_time_label(thread.created_at)
                );
                if let Some(last_input_at) = thread.last_input_at {
                    when.push_str(" · ");
                    when.push_str(&i18n::t!(
                        "time.last_input",
                        "when" => agent_panel::relative_time_label(last_input_at)
                    ));
                }
                detail.push(when);
                if thread.archived {
                    detail.push(i18n::t!("agent.history_archived_mark"));
                }
                base(("history-thread", position))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(dot(theme_core::thread_color(
                                thread.color_index.max(0) as usize
                            )))
                            .child(line(
                                SharedString::from(thread.name.clone()),
                                Some(SharedString::from(detail.join("  "))),
                            )),
                    )
                    .on_mouse_down(MouseButton::Left, confirm)
                    .into_any_element()
            }
            HistoryRow::AgentSession(index) => {
                let AgentSessions::Loaded(sessions) = &state.agent_sessions else {
                    return div().into_any_element();
                };
                let Some(session) = sessions.get(*index) else {
                    return div().into_any_element();
                };
                let mut detail = Vec::new();
                // Conversations started in another worktree of the same repository (Claude's list includes worktrees).
                if session.cwd != state.root {
                    if let Some(name) = session.cwd.file_name() {
                        detail.push(format!("⎇ {}", name.to_string_lossy()));
                    }
                }
                if let Some(updated_at) = session.updated_at_ms {
                    detail.push(agent_panel::relative_time_label(updated_at).to_string());
                }
                base(("history-agent-session", position))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(agent_panel::agent_badge(&state.agent, 14.))
                            .child(line(
                                SharedString::from(agent_session_title(session)),
                                (!detail.is_empty()).then(|| SharedString::from(detail.join("  "))),
                            )),
                    )
                    .on_mouse_down(MouseButton::Left, confirm)
                    .into_any_element()
            }
            HistoryRow::Match(index) => {
                let HistoryMatches::Loaded(matches) = &state.matches else {
                    return div().into_any_element();
                };
                let Some(found) = matches.get(*index) else {
                    return div().into_any_element();
                };
                let detail = format!(
                    "{}  {}",
                    found.place,
                    agent_panel::relative_time_label(found.hit.created_at)
                );
                let speaker = if found.hit.role == "user" {
                    "▸"
                } else {
                    "⏺"
                };
                base(("history-match", position))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(dot(theme_core::thread_color(
                                found.hit.color_index.max(0) as usize
                            )))
                            .child(line(
                                SharedString::from(found.hit.thread_name.clone()),
                                Some(SharedString::from(detail)),
                            )),
                    )
                    .child(
                        div()
                            .pl(px(15.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(format!("{speaker} {}", found.snippet))),
                    )
                    .on_mouse_down(MouseButton::Left, confirm)
                    .into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(id: &str, title: Option<&str>) -> AgentSessionSummary {
        AgentSessionSummary {
            session_id: id.into(),
            cwd: PathBuf::from("/repo"),
            title: title.map(str::to_string),
            updated_at_ms: Some(1),
        }
    }

    /// Row assembly: with empty input, show threads and agent conversations (one-line status while loading). With input, filter by name
    /// and add the content-match section. Hide sections with no matches (don't leave a heading alone).
    #[gpui::test]
    fn rows_follow_the_query_and_the_loading_state(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_workspace_history_rows_{}_{}",
            std::process::id(),
            agent_panel::now_unix_ms()
        ));
        std::fs::create_dir_all(&root).expect("can create the working directory");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let panel = cx.new(|cx| AgentPanel::new(Theme::dark(), cx));
        let input = cx.new(|cx| EditorView::plain(Theme::dark(), project_color(0), true, cx));
        let thread = |id: &str, name: &str| HistoryThread {
            id: id.into(),
            name: name.into(),
            color_index: 0,
            branch: None,
            tokens_used: 0,
            archived: false,
            created_at: 1,
            last_input_at: None,
        };
        let mut state = ThreadHistoryState {
            input,
            query: String::new(),
            previous_focus: None,
            threads: vec![thread("a", "rope fix"), thread("b", "README")],
            agent: "Claude Code".into(),
            panel,
            root: PathBuf::from("/repo"),
            agent_sessions: AgentSessions::Loading,
            matches: HistoryMatches::Idle,
            search_generation: 0,
            selected: 0,
            scroll: gpui::ScrollHandle::new(),
            _subscriptions: Vec::new(),
        };
        let rows = state.rows();
        assert!(matches!(rows[0], HistoryRow::Header(_)));
        assert_eq!(rows[1], HistoryRow::Thread(0));
        assert_eq!(rows[2], HistoryRow::Thread(1));
        match &rows[3] {
            HistoryRow::Header(label) => assert!(label.contains("Claude Code"), "{label}"),
            other => panic!("agent section heading: {other:?}"),
        }
        assert!(matches!(rows[4], HistoryRow::Message(_)), "loading");
        assert_eq!(selectable_positions(&rows), vec![1, 2]);

        state.agent_sessions = AgentSessions::Loaded(vec![
            summary("s1", Some("add a rope index")),
            summary("s2", None),
        ]);
        state.query = "rope".into();
        state.matches = HistoryMatches::Searching;
        let rows = state.rows();
        let kinds: Vec<&HistoryRow> = rows.iter().filter(|row| row.selectable()).collect();
        assert_eq!(
            kinds,
            vec![&HistoryRow::Thread(0), &HistoryRow::AgentSession(0)],
            "filter by name and title (excludes README and untitled conversations)"
        );
        assert!(
            matches!(rows.last(), Some(HistoryRow::Message(_))),
            "content matches show a searching status"
        );

        state.query = "zzz".into();
        state.matches = HistoryMatches::Loaded(Vec::new());
        let rows = state.rows();
        assert_eq!(
            rows.iter()
                .filter(|row| matches!(row, HistoryRow::Header(_)))
                .count(),
            1,
            "hide sections with no matches entirely (only the content-match section, with a zero-results line)"
        );
        std::fs::remove_dir_all(&root).expect("can clean up");
    }

    /// Open a full-text match: search the DB after input settles; selecting one opens that project's thread and
    /// shows the Agent dock. Give the listed agent an unlaunchable command so no real agent starts.
    #[gpui::test]
    fn a_full_text_match_opens_its_thread(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_workspace_history_match_{}_{}",
            std::process::id(),
            agent_panel::now_unix_ms()
        ));
        let project_dir = root.join("project");
        std::fs::create_dir_all(&project_dir).expect("can create the working directory");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            // The unlaunchable agent is Claude (see the seeded `agent_servers.claude`); make it the
            // default — a fresh thread presets OpenCode now, which is launchable here.
            r#"{"onboarded":true,"agent_prewarm":false,"default_agent":"Claude Code","enabled_agents":["claude"],
                "agent_servers":{"claude":{"type":"custom","command":"/nonexistent/mycoder-test-agent"}}}"#,
        )
        .expect("can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let storage = storage::Storage::open(&root.join("mycoder.db")).expect("can open the DB");
        let sources = vec![ProjectSource::new(
            host::LocalHost::shared(),
            project_dir.clone(),
        )];
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new_sources(sources, Theme::dark(), None, cx)
        });
        cx.run_until_parked();

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.persistence.storage = Some(storage.clone());
            let (scope, legacy) = workspace
                .active_slot()
                .map(|slot| {
                    (
                        slot.task_space.id.as_str().to_string(),
                        slot.name.to_string(),
                    )
                })
                .expect("the project exists");
            storage
                .upsert_thread("found", "boundary bug", 3, &scope, None, None, None, 0, 0)
                .expect("can write");
            storage
                .insert_turn("found", "user", "crashes on a boundary value")
                .expect("can write");
            storage
                .archive_thread("found")
                .expect("can write the closed flag");
            let panel = workspace.active_session_mut().agent_panel.clone();
            panel.update(cx, |panel, cx| {
                panel.set_storage_for_scope(storage.clone(), scope, &legacy, cx)
            });
            workspace.open_thread_history(&ThreadHistory, window, cx);
            workspace.debug_history_query("boundary", cx);
        });
        cx.executor()
            .advance_clock(HISTORY_SEARCH_DEBOUNCE + Duration::from_millis(50));
        cx.run_until_parked();

        workspace.update_in(cx, |workspace, window, cx| {
            let state = workspace.overlays.thread_history.as_ref().expect("open");
            assert!(
                matches!(state.agent_sessions, AgentSessions::Failed(_)),
                "unlaunchable agent shows a failure line (no real agent started)"
            );
            let rows = state.rows();
            let selectable = selectable_positions(&rows).len();
            let target = selectable_positions(&rows)
                .iter()
                .position(|position| rows[*position] == HistoryRow::Match(0))
                .expect("there is a content-match row");
            // ↑↓ wraps at the ends.
            workspace.move_history_selection(-1, cx);
            assert_eq!(
                workspace
                    .overlays
                    .thread_history
                    .as_ref()
                    .map(|state| state.selected),
                Some(selectable - 1)
            );
            workspace.move_history_selection(1, cx);
            assert_eq!(
                workspace
                    .overlays
                    .thread_history
                    .as_ref()
                    .map(|state| state.selected),
                Some(0)
            );
            workspace.debug_history_select(target, cx);
            workspace.confirm_history_selection(window, cx);
            assert!(
                workspace.overlays.thread_history.is_none(),
                "closes after opening"
            );
            assert!(
                workspace.selected_surface().is_agent(),
                "show the Agent dock"
            );
            assert!(
                workspace.active_session_mut().agent_active,
                "opening a thread selects the Agents tab (the right dock uses permanent tabs)"
            );
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            assert_eq!(
                workspace
                    .active_session_mut()
                    .agent_panel
                    .read(cx)
                    .active_thread_name()
                    .as_deref(),
                Some("boundary bug"),
                "opened the matching thread"
            );
            // Open again and close with esc (the input's `editor::Cancel`).
            workspace.open_thread_history(&ThreadHistory, window, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(editor_view::Cancel);
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert!(workspace.overlays.thread_history.is_none(), "closes on esc");
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        std::fs::remove_dir_all(&root).expect("can clean up");
    }
}
