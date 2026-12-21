//! chat — the AgentPanel's **Chat mode** (`docs/CHAT.md`).
//!
//! Chat has no new chat engine. It reuses the transcript, composer, approval cards and checkpoints; only four things differ,
//! collected here (the decisions themselves live in the UI-independent `chat_core`):
//!
//! 1. **Session creation** — a Chat prompt, restricted tools, and a preset that brings no settings along
//! 2. **cwd** — not the project, but a per-chat folder (created on the first send)
//! 3. **Permissions** — the rule that "handing a file over means telling the agent it may touch it"
//! 4. **Listing** — unopened chats are only rows in the DB (no thread or agent is started)

use super::*;
use chat_core::policy::{DenyReason, Scope, Verdict};

/// State attached to the thread of one chat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ChatThreadState {
    /// The chat folder (= the agent's cwd). Decided on the first send and never changed afterwards.
    pub(crate) dir: Option<PathBuf>,
    /// Attachments for which writing was set to "allow from now on in this chat".
    pub(crate) write_grants: Vec<PathBuf>,
    pub(crate) pinned: bool,
}

/// One row of the list (painted by workspace in the left column).
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRow {
    pub id: String,
    pub name: SharedString,
    pub color: Hsla,
    /// Only an open chat (with a real thread) has state. If closed, `None`
    /// means the agent is not running.
    pub activity: Option<ThreadActivity>,
    pub active: bool,
    pub pinned: bool,
    /// Time of last input (or creation time if none). Used for date groups and ordering.
    pub sort_at_ms: i64,
    pub artifacts: usize,
    /// Excerpt of body text matching a full-text search (only while searching).
    pub snippet: Option<SharedString>,
}

/// How to handle a permission request as Chat.
pub(crate) enum ChatPermission {
    /// Allow without asking.
    Allow,
    /// Show a card and ask. `grantable` is the attachment remembered when "allow from now on" is chosen.
    Ask { grantable: Vec<PathBuf> },
    /// Reject without asking. `notice` is a line to put in the transcript.
    Deny { notice: String },
}

impl AgentPanel {
    /// The panel in Chat mode. It does not show a thread tab row (the list is in workspace's left column).
    /// **No prewarming** — the folder name comes from the first message, so there is no cwd until send.
    pub fn new_chat(theme: Theme, cx: &mut Context<Self>) -> Self {
        let mut panel = Self::new(theme, cx);
        panel.chat_mode = true;
        panel.prewarm_allowed = false;
        panel.embedded = true;
        panel.dest_project = SharedString::from(i18n::t!("chat.destination"));
        panel.threads = vec![new_chat_thread(0, cx)];
        panel.active = 0;
        panel
    }

    pub fn is_chat(&self) -> bool {
        self.chat_mode
    }

    /// Receives the persistence DB. **Past chats are not restored as threads** — however many there are, startup only
    /// reads list rows; bodies (the latest 200 turns) are read when opened.
    pub fn set_storage_for_chat(&mut self, storage: storage::Storage, cx: &mut Context<Self>) {
        self.storage = Some(storage);
        self.storage_scope = Some(chat_core::STORAGE_SCOPE.to_string());
        self.sweep_empty_chat_dirs();
        self.refresh_chat_rows(cx);
    }

    /// Listing (pinned → newest first). Rebuilt at change points instead of reading the DB on every paint.
    pub fn chat_rows(&self) -> &[ChatRow] {
        &self.chat_rows
    }

    pub fn chat_search_query(&self) -> &str {
        &self.chat_search
    }

    /// Filter the list. In addition to title substring matches, show matches from full-text search of the body (`turns`).
    pub fn set_chat_search(&mut self, query: String, cx: &mut Context<Self>) {
        if self.chat_search != query {
            self.chat_search = query;
            self.refresh_chat_rows(cx);
        }
    }

    pub(crate) fn refresh_chat_rows(&mut self, cx: &mut Context<Self>) {
        if !self.chat_mode {
            return;
        }
        let records = self
            .storage
            .as_ref()
            .and_then(|storage| storage.load_thread_chats().ok())
            .unwrap_or_default();
        let stored = self
            .storage
            .as_ref()
            .and_then(|storage| storage.load_threads().ok())
            .unwrap_or_default();
        let mut rows: Vec<ChatRow> = Vec::new();
        for (index, thread) in self.threads.iter().enumerate() {
            let chat = thread.chat.clone().unwrap_or_default();
            rows.push(ChatRow {
                id: thread.id.clone(),
                name: thread.name.clone(),
                color: thread.color,
                // Only **chats with a running agent** have state. An open chat that has not sent anything or was stopped has
                // just an outline ● (the list's "n running" counts these too).
                activity: (thread.command_tx.is_some() || thread.running)
                    .then(|| thread.activity()),
                active: index == self.active,
                pinned: chat.pinned,
                sort_at_ms: thread.last_input_at_ms.unwrap_or(thread.created_at_ms),
                artifacts: chat
                    .dir
                    .as_deref()
                    .map(|dir| chat_core::folder::list_artifacts(dir).len())
                    .unwrap_or(0),
                snippet: None,
            });
        }
        for (id, name, color_index, project, _, _, _, _, _, created_at, last_input_at) in stored {
            if project != chat_core::STORAGE_SCOPE || rows.iter().any(|row| row.id == id) {
                continue;
            }
            let record = records.iter().find(|record| record.thread_id == id);
            rows.push(ChatRow {
                id,
                name: SharedString::from(name),
                color: thread_color(color_index.max(0) as usize),
                activity: None,
                active: false,
                pinned: record.is_some_and(|record| record.pinned),
                sort_at_ms: last_input_at.unwrap_or(created_at),
                artifacts: record
                    .and_then(|record| record.dir.as_deref())
                    .map(|dir| chat_core::folder::list_artifacts(Path::new(dir)).len())
                    .unwrap_or(0),
                snippet: None,
            });
        }

        let query = self.chat_search.trim().to_lowercase();
        if !query.is_empty() {
            let hits = self
                .storage
                .as_ref()
                .and_then(|storage| {
                    storage
                        .search_turns(chat_core::STORAGE_SCOPE, self.chat_search.trim(), 200)
                        .ok()
                })
                .unwrap_or_default();
            rows.retain_mut(|row| {
                let hit = hits.iter().find(|(thread_id, _)| *thread_id == row.id);
                row.snippet = hit.map(|(_, content)| snippet_around(content, &query));
                row.name.to_lowercase().contains(&query) || hit.is_some()
            });
        }
        rows.sort_by(|left, right| {
            right
                .pinned
                .cmp(&left.pinned)
                .then(right.sort_at_ms.cmp(&left.sort_at_ms))
        });
        self.chat_rows = rows;
        self.chat_artifacts = self.active_chat_artifacts();
        cx.emit(PanelEvent::ChatRowsChanged);
        cx.notify();
    }

    /// Open a new chat. **If an empty chat with nothing sent already exists, move to it** —
    /// pressing ⌘N repeatedly does not pile up "new chats".
    pub fn open_new_chat(&mut self, cx: &mut Context<Self>) {
        if !self.chat_mode {
            return;
        }
        if let Some(index) = self
            .threads
            .iter()
            .position(|thread| thread.entries.is_empty() && !thread.running)
        {
            self.switch_thread(index, cx);
        } else {
            self.save_active_draft(cx);
            self.threads
                .push(new_chat_thread(self.next_chat_color(), cx));
            let index = self.threads.len() - 1;
            self.switch_thread(index, cx);
        }
        self.refresh_chat_rows(cx);
    }

    /// Colors cycle so the new chat does not collide with the most recent ones visible in the list.
    fn next_chat_color(&self) -> usize {
        self.chat_rows.len() + self.threads.len()
    }

    /// Open a chat from the list. If closed, read its body from the DB into a thread (do not start an
    /// agent; `session/load` picks up the previous conversation on the next send).
    pub fn open_chat(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.chat_mode {
            return;
        }
        let Some(row) = self.chat_rows.iter().find(|row| row.id == id).cloned() else {
            return;
        };
        if self.threads.iter().all(|thread| thread.id != id) {
            let Some(storage) = self.storage.clone() else {
                return;
            };
            let color_index = (0..12)
                .find(|index| thread_color(*index) == row.color)
                .unwrap_or(0);
            let mut thread =
                thread_from_storage(&storage, id, &row.name, color_index, RESTORED_TURNS, cx);
            thread.agent = storage
                .load_threads()
                .unwrap_or_default()
                .into_iter()
                .find(|row| row.0 == id)
                .and_then(|row| row.5)
                .unwrap_or_else(|| "Claude Code".into())
                .into();
            apply_agent_sticky(&mut thread, cx);
            thread.permission_mode = chat_start_mode(&thread.agent, cx);
            thread.last_input_at_ms = Some(row.sort_at_ms);
            thread.name_is_custom = true; // already named, so do not overwrite with an auto-name
            let record = storage
                .load_thread_chats()
                .unwrap_or_default()
                .into_iter()
                .find(|record| record.thread_id == id);
            if let Some(record) = &record {
                thread.context = record
                    .attachments
                    .iter()
                    .map(|path| SharedString::from(path.clone()))
                    .collect();
            }
            thread.chat = Some(ChatThreadState {
                dir: record
                    .as_ref()
                    .and_then(|record| record.dir.clone())
                    .map(PathBuf::from),
                write_grants: record
                    .as_ref()
                    .map(|record| record.write_grants.iter().map(PathBuf::from).collect())
                    .unwrap_or_default(),
                pinned: record.is_some_and(|record| record.pinned),
            });
            self.save_active_draft(cx);
            self.threads.push(thread);
        }
        if let Some(index) = self.threads.iter().position(|thread| thread.id == id) {
            self.switch_thread(index, cx);
            self.reset_transcript_list(true);
        }
        self.refresh_chat_rows(cx);
    }

    pub fn toggle_chat_pinned(&mut self, id: &str, cx: &mut Context<Self>) {
        let pinned = !self
            .chat_rows
            .iter()
            .find(|row| row.id == id)
            .is_some_and(|row| row.pinned);
        if let Some(chat) = self
            .threads
            .iter_mut()
            .find(|thread| thread.id == id)
            .and_then(|thread| thread.chat.as_mut())
        {
            chat.pinned = pinned;
        }
        if let Some(storage) = &self.storage {
            if let Err(error) = storage.set_thread_chat_pinned(id, pinned) {
                eprintln!("Failed to save pin: {error:#}");
            }
        }
        self.refresh_chat_rows(cx);
    }

    /// This chat's folder (`None` = nothing sent yet).
    pub fn chat_dir(&self, id: &str) -> Option<PathBuf> {
        if let Some(thread) = self.threads.iter().find(|thread| thread.id == id) {
            return thread.chat.as_ref().and_then(|chat| chat.dir.clone());
        }
        self.storage
            .as_ref()?
            .load_thread_chats()
            .ok()?
            .into_iter()
            .find(|record| record.thread_id == id)?
            .dir
            .map(PathBuf::from)
    }

    /// Artifacts of the chat currently being viewed (newest first, tentative). Safe to call from paint.
    pub fn chat_artifacts(&self) -> &[PathBuf] {
        &self.chat_artifacts
    }

    /// Artifacts of the currently open chat (newest first).
    pub fn active_chat_artifacts(&self) -> Vec<PathBuf> {
        self.threads
            .get(self.active)
            .and_then(|thread| thread.chat.as_ref())
            .and_then(|chat| chat.dir.as_deref())
            .map(chat_core::folder::list_artifacts)
            .unwrap_or_default()
    }

    pub fn active_chat_dir(&self) -> Option<PathBuf> {
        self.threads
            .get(self.active)
            .and_then(|thread| thread.chat.as_ref())
            .and_then(|chat| chat.dir.clone())
    }

    /// Delete a chat. The history row always goes. The folder is only **moved to trash** when `trash_files` is set
    /// (never permanently deleted). A folder with no files is cleaned up without asking.
    pub fn delete_chat(&mut self, id: &str, trash_files: bool, cx: &mut Context<Self>) {
        if !self.chat_mode {
            return;
        }
        let dir = self.chat_dir(id);
        if let Some(index) = self.threads.iter().position(|thread| thread.id == id) {
            let mut removed = self.threads.remove(index);
            removed.command_tx = None; // stop the agent
            self.stop_shell_runs_of(&mut removed, cx); // also stop commands launched with `!`
            if self.threads.is_empty() {
                self.threads
                    .push(new_chat_thread(self.next_chat_color(), cx));
            }
            self.active = self.active.min(self.threads.len() - 1);
            if index <= self.active && self.active > 0 && index != self.active {
                self.active -= 1;
            }
            let active = self.active;
            self.switch_thread(active, cx);
            self.reset_transcript_list(true);
        }
        if let Some(storage) = &self.storage {
            if let Err(error) = storage.delete_thread(id) {
                eprintln!("Failed to delete chat: {error:#}");
            }
        }
        if let Some(dir) = dir {
            if !chat_core::folder::remove_if_empty(&dir) && trash_files {
                if let Err(error) = project::trash_local(&dir) {
                    eprintln!("Could not move the folder to trash: {error:#}");
                }
            }
        }
        self.sync_running_registry(cx);
        self.refresh_chat_rows(cx);
    }

    /// Whether to ask before deleting (= whether files remain in the folder).
    pub fn chat_has_files(&self, id: &str) -> bool {
        self.chat_dir(id).is_some_and(|dir| {
            !chat_core::folder::list_artifacts(&dir).is_empty()
                || std::fs::read_dir(&dir).is_ok_and(|entries| {
                    entries.flatten().any(|entry| {
                        let name = entry.file_name();
                        name != ".DS_Store"
                            && name != chat_core::folder::ARTIFACTS_DIR
                            && !chat_core::folder::is_litter(&dir, &name)
                    })
                })
        })
    }

    /// Called right before sending. If the folder does not exist yet, name it from the first message and create it;
    /// if it does (even if cleaned up as empty), prepare it **at the same path**. Returns this session's cwd.
    pub(crate) fn ensure_chat_dir(
        &mut self,
        thread_index: usize,
        first_message: &str,
        cx: &App,
    ) -> Result<PathBuf, String> {
        let existing = self
            .threads
            .get(thread_index)
            .and_then(|thread| thread.chat.as_ref())
            .and_then(|chat| chat.dir.clone());
        let dir = match existing {
            Some(dir) => {
                self.check_chat_location(&dir)?;
                chat_core::folder::ensure(&dir).map_err(
                    |error| i18n::t!("chat.err_folder", "message" => &error.to_string()),
                )?;
                dir
            }
            None => {
                let configured = settings::get(cx).chat.directory;
                let root = chat_core::folder::chats_root(Some(&configured))
                    .ok_or_else(|| i18n::t!("chat.err_no_documents"))?;
                // A chat root must live outside any project/worktree; reject **before** creating
                // anything (`docs/CHAT.md` §2.1).
                self.check_chat_location(&root)?;
                let (today, hour, minute) = chat_core::date::local_now();
                let name = chat_core::folder::folder_name(today, hour, minute, first_message);
                chat_core::folder::reserve(&root, &name)
                    .map_err(|error| i18n::t!("chat.err_folder", "message" => &error.to_string()))?
            }
        };
        if let Some(thread) = self.threads.get_mut(thread_index) {
            thread.chat.get_or_insert_with(ChatThreadState::default).dir = Some(dir.clone());
        }
        self.persist_chat_state(thread_index);
        Ok(dir)
    }

    /// Reject Chat paths inside the active project or beneath any `.git` boundary (repository,
    /// linked worktree, submodule). The agent's cwd must live outside a project tree — otherwise
    /// ambient project instructions (OpenCode's lazy `AGENTS.md` read) would leak into Chat.
    pub(crate) fn check_chat_location(&self, path: &Path) -> Result<(), String> {
        let inside_project = self
            .dest_cwd
            .as_deref()
            .is_some_and(|project| chat_core::folder::is_within(path, project));
        if inside_project || chat_core::folder::in_git_worktree(path) {
            return Err(i18n::t!("chat.err_in_project"));
        }
        Ok(())
    }

    /// Persist folder, attachments and write permissions to the DB (so the same judgement survives restart).
    pub(crate) fn persist_chat_state(&self, thread_index: usize) {
        let (Some(storage), Some(thread)) = (&self.storage, self.threads.get(thread_index)) else {
            return;
        };
        let Some(chat) = &thread.chat else {
            return;
        };
        let attachments: Vec<String> = thread.context.iter().map(|path| path.to_string()).collect();
        let grants: Vec<String> = chat
            .write_grants
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect();
        let dir = chat
            .dir
            .as_ref()
            .map(|dir| dir.to_string_lossy().to_string());
        if let Err(error) =
            storage.set_thread_chat(&thread.id, dir.as_deref(), &attachments, &grants)
        {
            eprintln!("Failed to save chat state: {error:#}");
        }
        if chat.pinned {
            if let Err(error) = storage.set_thread_chat_pinned(&thread.id, true) {
                eprintln!("Failed to save pin: {error:#}");
            }
        }
    }

    /// For a Chat thread, rebuild the session preferences for Chat.
    ///
    /// - Permission mode is the one chosen for this chat (the editor's default is not inherited). Under bypass the agent
    ///   does not ask, so the writable-scope judgement has no effect (same as the editor; only when the user chose it — `docs/CHAT.md` §3.2)
    /// - MCP is passed only when the settings "Connectors" switch is on
    /// - The preset applies to both `session/new` and `session/load` (acp_client's responsibility)
    /// - OpenCode gets the generic `SessionPreset.system_prompt` (translated by `acp_client` into
    ///   the `mycoder-chat` agent) and no legacy build/plan `mode` is forwarded
    pub(crate) fn chat_session_preferences(
        &self,
        thread_index: usize,
        mut preferences: acp_client::SessionPreferences,
        cx: &App,
    ) -> acp_client::SessionPreferences {
        let Some(dir) = self
            .threads
            .get(thread_index)
            .and_then(|thread| thread.chat.as_ref())
            .and_then(|chat| chat.dir.as_deref())
        else {
            return preferences;
        };
        let chosen = self
            .threads
            .get(thread_index)
            .map(|thread| thread.permission_mode.to_string())
            .filter(|mode| !mode.is_empty());
        preferences.mode = Some(
            chosen
                .clone()
                .unwrap_or_else(|| chat_core::preset::PERMISSION_MODE.to_string()),
        );
        let settings = settings::get(cx);
        // If the settings "Connectors" switch is on, also pass MCP servers enabled in the page's listing.
        if !settings.chat.connectors {
            preferences.mcp_servers = Vec::new();
        }
        let preset = acp_client::chat_profile(&self.threads[thread_index].agent).preset;
        if preset == acp_client::ChatPreset::OpenCode {
            // Chat carries no ACP mode: `set_mode` is not sent and a remembered build/plan choice
            // is discarded (session.rs maps it to the config option only for editor threads).
            preferences.mode = None;
            // The generic Chat prompt: `acp_client` translates `system_prompt` into the dedicated
            // `mycoder-chat` agent in `OPENCODE_CONFIG_CONTENT` (build/plan disabled, instruction
            // discovery off, the resolved global AGENTS.md appended). The folder stays clean.
            preferences.preset = acp_client::preset::SessionPreset {
                system_prompt: Some(chat_core::preset::opencode_system_prompt(
                    dir,
                    chat_core::date::Date::today(),
                    &settings.chat.instructions,
                )),
                ..acp_client::preset::SessionPreset::default()
            };
            return preferences;
        }
        if preset == acp_client::ChatPreset::Codex {
            let override_env = agent_server_override("codex", cx)
                .map(|entry| entry.env)
                .unwrap_or_default();
            let codex_home = override_env.get("CODEX_HOME").map(Path::new);
            let servers = acp_client::mcp::codex_configured_server_names_for(codex_home);
            // Add read-only tools only. Do not offer write tools, Fleet or terminal on this server.
            if let Ok(executable) = std::env::current_exe() {
                preferences
                    .mcp_servers
                    .push(acp_client::mcp::McpServerConfig {
                        name: "mycoder_chat".into(),
                        source: acp_client::mcp::McpSource::Mycoder,
                        enabled: true,
                        transport: acp_client::mcp::McpTransport::Stdio {
                            command: executable.to_string_lossy().into_owned(),
                            args: vec![
                                "mcp".into(),
                                "--chat-read".into(),
                                dir.to_string_lossy().into_owned(),
                            ],
                            env: Default::default(),
                        },
                    });
            }
            preferences.preset = chat_core::preset::codex_session_preset(
                dir,
                chat_core::date::Date::today(),
                &settings.chat.instructions,
                settings.chat.connectors,
                &servers,
                settings_core::codex_chat_apps(&settings.connectors),
                &preferences.mcp_servers,
            );
            // Passing this to ACP makes codex-acp replace `mcp_servers` wholesale and erases the OFF settings above.
            preferences.mcp_servers.clear();
            return preferences;
        }
        preferences.preset = chat_core::preset::session_preset(
            dir,
            chat_core::date::Date::today(),
            &settings.chat.instructions,
            &chat_core::preset::ChatConnectors {
                enabled: settings.chat.connectors,
                disallowed_tools: settings_core::connector_disallowed_tools(&settings.connectors),
            },
        );
        preferences
    }

    /// Startup cleanup: remove empty folders of chats that ended after just a conversation (keep the recorded path so
    /// it can be recreated at the same path on resume). Do not touch a folder with even one file.
    fn sweep_empty_chat_dirs(&self) {
        let Some(storage) = &self.storage else {
            return;
        };
        for record in storage.load_thread_chats().unwrap_or_default() {
            if let Some(dir) = record.dir {
                chat_core::folder::remove_if_empty(Path::new(&dir));
            }
        }
    }

    /// Cleanup when the agent stops (remove this chat's folder if empty).
    pub(crate) fn tidy_chat_dir(&self, thread_index: usize) {
        if let Some(dir) = self
            .threads
            .get(thread_index)
            .and_then(|thread| thread.chat.as_ref())
            .and_then(|chat| chat.dir.as_deref())
        {
            chat_core::folder::remove_if_empty(dir);
        }
    }

    /// Judgement for claude.ai connector tools (settings "Connectors"). Shared by Chat and editor threads.
    /// `None` for non-connector tools. "Ask" is `None` in editor threads (= follow the usual flow
    /// and leave it to permission mode), but shows a card in Chat (`judge` does not know tools, so answer here).
    pub(crate) fn connector_permission(
        thread: &Thread,
        title: &str,
        cx: &App,
    ) -> Option<ChatPermission> {
        let level = settings_core::connector_tool_level(&settings::get(cx).connectors, title)?;
        match level {
            settings_core::ConnectorToolLevel::Allow => Some(ChatPermission::Allow),
            settings_core::ConnectorToolLevel::Block => {
                let tool =
                    settings_core::parse_connector_tool(title).map_or(title, |(_, tool)| tool);
                Some(ChatPermission::Deny {
                    notice: i18n::t!("chat.denied_connector", "tool" => tool),
                })
            }
            settings_core::ConnectorToolLevel::Ask => (thread.chat.is_some()
                && !is_bypass_mode(&thread.permission_mode))
            .then_some(ChatPermission::Ask {
                grantable: Vec::new(),
            }),
        }
    }

    /// Judgement for a permission request. `None` if not a Chat thread (= unchanged behavior).
    pub(crate) fn chat_permission(
        thread: &Thread,
        kind: Option<acp_client::ToolCallKind>,
        paths: &[String],
    ) -> Option<ChatPermission> {
        let chat = thread.chat.as_ref()?;
        // A chat that chose "proceed without asking" is treated like the editor (do not stop even if a request races in).
        if is_bypass_mode(&thread.permission_mode) {
            return None;
        }
        let chat_dir = chat.dir.as_deref()?;
        let attachments: Vec<PathBuf> = thread
            .context
            .iter()
            .map(|path| PathBuf::from(path.as_ref()))
            .collect();
        let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        let scope = Scope {
            chat_dir,
            attachments: &attachments,
            write_grants: &chat.write_grants,
        };
        Some(match chat_core::policy::judge(kind, &paths, scope) {
            Verdict::Allow => ChatPermission::Allow,
            // Always ask for commands. Only writes to attachments are remembered as "allow from now on", so do not show it.
            Verdict::Ask if kind == Some(acp_client::ToolCallKind::Execute) => {
                ChatPermission::Ask {
                    grantable: Vec::new(),
                }
            }
            Verdict::Ask => ChatPermission::Ask {
                grantable: chat_core::policy::grants_for(&paths, scope),
            },
            Verdict::Deny(DenyReason::WriteOutsideScope(path)) => ChatPermission::Deny {
                notice: i18n::t!("chat.denied_write", "path" => &path.display().to_string()),
            },
        })
    }
}

impl AgentPanel {
    /// Id of the chat currently being viewed (`None` outside Chat mode).
    pub fn active_chat_id(&self) -> Option<String> {
        self.chat_mode
            .then(|| {
                self.threads
                    .get(self.active)
                    .map(|thread| thread.id.clone())
            })
            .flatten()
    }

    /// Thread color of the chat being viewed (right tab underline, caret identification color).
    pub fn active_chat_color(&self) -> Option<Hsla> {
        self.chat_mode
            .then(|| self.threads.get(self.active).map(|thread| thread.color))
            .flatten()
    }

    /// Export the conversation to Markdown. Location is **directly in** the chat folder (`outside artifacts/` so it is
    /// not counted as an artifact). A chat with no messages yet has no folder and cannot be exported.
    pub fn export_chat_markdown(&mut self, id: &str, cx: &App) -> Result<PathBuf, String> {
        let dir = self
            .chat_dir(id)
            .ok_or_else(|| i18n::t!("chat.err_export_empty"))?;
        let (name, markdown) = match self.threads.iter().find(|thread| thread.id == id) {
            Some(thread) => (
                thread.name.to_string(),
                (!thread.entries.is_empty()).then(|| chat_markdown(&thread.name, &thread.entries)),
            ),
            None => {
                let storage = self
                    .storage
                    .clone()
                    .ok_or_else(|| i18n::t!("chat.err_export_empty"))?;
                let name = self
                    .chat_rows
                    .iter()
                    .find(|row| row.id == id)
                    .map(|row| row.name.to_string())
                    .unwrap_or_default();
                let entries =
                    thread_from_storage(&storage, id, &name, 0, RESTORED_TURNS, cx).entries;
                let markdown = (!entries.is_empty()).then(|| chat_markdown(&name, &entries));
                (name, markdown)
            }
        };
        let _ = name;
        let markdown = markdown.ok_or_else(|| i18n::t!("chat.err_export_empty"))?;
        chat_core::folder::ensure(&dir)
            .map_err(|error| i18n::t!("chat.err_folder", "message" => &error.to_string()))?;
        let path = dir.join(i18n::t!("chat.export_file_name"));
        std::fs::write(&path, markdown)
            .map_err(|error| i18n::t!("chat.err_folder", "message" => &error.to_string()))?;
        Ok(path)
    }
}

/// Turn a transcript into readable Markdown. Tool executions fold into a one-line quote (no output or diff).
fn chat_markdown(name: &str, entries: &[Entry]) -> String {
    let mut markdown = format!("# {name}\n");
    for entry in entries {
        match entry {
            Entry::User(text) => {
                markdown.push_str(&format!("\n## {}\n\n{text}\n", i18n::t!("chat.export_you")));
            }
            // Do not call mycoder's notices "you" (they are not text written by a human).
            Entry::AutoPrompt(auto) => {
                markdown.push_str(&format!("\n## {}\n\n{}\n", auto.label(), auto.text));
            }
            Entry::Agent(text) => {
                markdown.push_str(&format!(
                    "\n## {}\n\n{text}\n",
                    i18n::t!("chat.export_assistant")
                ));
            }
            Entry::Step { tool, .. } => markdown.push_str(&format!("\n> ⏺ {tool}\n")),
            Entry::Shell(run) => markdown.push_str(&format!("\n> ! {}\n", run.command)),
            Entry::Thinking(_) | Entry::Checkpoint { .. } | Entry::Notice(_) => {}
        }
    }
    markdown
}

#[cfg(debug_assertions)]
impl AgentPanel {
    /// Development (`MYCODER_CHAT_PROBE=seed`): without starting an agent, create a conversation of question → artifact → fix and
    /// real artifact files. Folder creation, listing, `▣ Preview` and the right-pane route all go through real code.
    pub fn debug_seed_chat(&mut self, cx: &mut Context<Self>) {
        let active = self.active;
        let Ok(dir) = self.ensure_chat_dir(
            active,
            "Build a pomodoro timer. Work 25 minutes, break 5 minutes",
            cx,
        ) else {
            return;
        };
        let artifact = chat_core::folder::artifacts_dir(&dir).join("pomodoro.html");
        if let Some(parent) = artifact.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                eprintln!("CHAT_PROBE: could not create artifacts: {error}");
                return;
            }
        }
        let page = "<!doctype html><meta charset=utf-8><title>Pomodoro</title>\
<body style='font:16px system-ui;display:grid;place-items:center;height:100vh;margin:0;background:#f7f8fb'>\
<main style='text-align:center'><p style='letter-spacing:.2em;color:#6b7487'>Work</p>\
<div style='font-size:64px;font-weight:600'>25:00</div>\
<button style='margin-top:20px;padding:9px 22px;border-radius:9px;border:0;background:#2f6fed;color:#fff'>Start</button>\
</main>";
        // If `MYCODER_CHAT_PROBE_PAGE=<html file>` is set, place it as the artifact (a page for testing the sandbox).
        let custom_page = std::env::var_os("MYCODER_CHAT_PROBE_PAGE")
            .and_then(|path| std::fs::read_to_string(path).ok());
        let page = custom_page.as_deref().unwrap_or(page);
        if let Err(error) = std::fs::write(&artifact, page) {
            eprintln!("CHAT_PROBE: could not write artifact: {error}");
            return;
        }
        let path = artifact.display().to_string();
        let step = |tool: &str, old_text: Option<&str>, new_text: &str| Entry::Step {
            id: None,
            tool: SharedString::from(tool.to_string()),
            args: SharedString::from(path.clone()),
            result: None,
            result_lines: 0,
            diffs: vec![PermissionDiff {
                path: path.clone(),
                old_text: old_text.map(str::to_string),
                new_text: new_text.to_string(),
            }],
            parent: None,
        };
        let Some(thread) = self.threads.get_mut(active) else {
            return;
        };
        thread.name = "Pomodoro timer".into();
        thread.name_is_custom = true;
        thread.last_input_at_ms = Some(now_unix_ms());
        thread.tokens_used = 12_400;
        thread.entries = vec![
            Entry::User("Is 15 minutes reasonable for WebView eviction? What breaks if it is shorter?".into()),
            Entry::Agent(
                "That is a reasonable range. What breaks if you shorten it is that every time you switch back and forth between tabs a white \
                frame of regeneration appears, and\n\n\
                state inside the page (a form being filled in or a timer) is lost.\n\n\
                If you prioritize memory, 5 minutes is fine; if you switch back and forth a lot while working, keep 15 minutes."
                .into(),
            ),
            Entry::User("Build a pomodoro timer. Work 25 minutes, break 5 minutes".into()),
            step("Write artifacts/pomodoro.html", None, "<!doctype html>…"),
            Entry::Agent(
                "Done. It can start, pause and reset, and switches automatically between work and breaks.".into(),
            ),
            Entry::User("Make the accent color blue".into()),
            step(
                "Edit artifacts/pomodoro.html",
                Some("background:#d9534f"),
                "background:#2f6fed",
            ),
            Entry::Agent("Made it blue.".into()),
        ];
        self.persist_thread(active);
        self.preview_exists.borrow_mut().clear();
        self.reset_transcript_list(true);
        self.refresh_chat_rows(cx);
        if let Some(thread) = self.threads.get(active) {
            cx.emit(PanelEvent::FilesTouched {
                files: vec![artifact],
                color: thread.color,
            });
            cx.emit(PanelEvent::TurnEnded {
                thread: thread.name.clone(),
                thread_id: SharedString::from(thread.id.clone()),
                color: thread.color,
                summary: SharedString::default(),
                digest: None,
                outcome: TurnOutcome::Completed,
                muted: true,
            });
        }
        cx.notify();
    }

    /// Development (`attach:<path>`): attach a file (same entry point as drag-and-drop from Finder).
    pub fn debug_attach(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.add_context_path(path, cx);
    }

    /// Development (`approve`): answer a pending approval card (`kind` = allow / always / reject).
    pub fn debug_answer_permission(&mut self, kind: &str, cx: &mut Context<Self>) {
        let wanted = match kind {
            "always" => PermissionKind::AllowAlways,
            "reject" => PermissionKind::Reject,
            _ => PermissionKind::Allow,
        };
        let active = self.active;
        let Some(index) = self.threads.get(active).and_then(|thread| {
            let pending = thread.pending_permission.as_ref()?;
            pending
                .options
                .iter()
                .position(|option| option.kind == wanted)
        }) else {
            eprintln!("CHAT_PROBE: no approval card is shown (or there are no choices)");
            return;
        };
        self.respond_permission(active, index, cx);
    }

    /// Development (`rollback[:first]`): roll back to a checkpoint (same route as the transcript rewind row).
    /// Default is the latest; `first` is the earliest (before anything was written in that turn).
    pub fn debug_restore_checkpoint(&mut self, which: &str, cx: &mut Context<Self>) {
        let first = which == "first";
        let Some(id) = self.threads.get(self.active).and_then(|thread| {
            let mut ids = thread.entries.iter().filter_map(|entry| match entry {
                Entry::Checkpoint { id, .. } => Some(*id),
                _ => None,
            });
            if first {
                ids.next()
            } else {
                ids.next_back()
            }
        }) else {
            eprintln!("CHAT_PROBE: no checkpoint");
            return;
        };
        self.restore_checkpoint(id, cx);
    }

    /// Development (`paste-image`): put a PNG on the clipboard and paste it into the composer
    /// (the **same route** as ⌘V of a screenshot: `EditorView::paste` → `PastedImage` → attachment).
    pub fn debug_paste_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A 1x1 red PNG (the smallest real data that can be made without external tools).
        const RED_DOT_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        cx.write_to_clipboard(gpui::ClipboardItem::new_image(&gpui::Image {
            format: gpui::ImageFormat::Png,
            bytes: RED_DOT_PNG.to_vec(),
            id: 1,
        }));
        self.focus_composer(window, cx);
        let composer = self.composer.clone();
        window.defer(cx, move |window, cx| {
            composer.update(cx, |composer, cx| composer.debug_paste(window, cx));
        });
    }

    /// Development (`MYCODER_CHAT_PROBE=edit:<text>`): rewrite the current artifact and emit the **same signal as production**
    /// (`FilesTouched` → `TurnEnded`), to check offscreen whether the preview reloads after an agent edit (the page writes
    /// its own contents into `document.title`).
    pub fn debug_edit_artifact(&mut self, marker: &str, cx: &mut Context<Self>) {
        let Some(path) = self.active_chat_artifacts().into_iter().next() else {
            eprintln!("CHAT_PROBE: no artifact");
            return;
        };
        let page = format!(
            "<!doctype html><meta charset=utf-8><title>{marker}</title>\
<body style='font:28px system-ui;display:grid;place-items:center;height:100vh;margin:0'>{marker}"
        );
        if let Err(error) = std::fs::write(&path, page) {
            eprintln!("CHAT_PROBE: could not rewrite: {error}");
            return;
        }
        let Some(thread) = self.threads.get(self.active) else {
            return;
        };
        let (name, thread_id, color) = (
            thread.name.clone(),
            SharedString::from(thread.id.clone()),
            thread.color,
        );
        cx.emit(PanelEvent::FilesTouched {
            files: vec![path],
            color,
        });
        cx.emit(PanelEvent::TurnEnded {
            thread: name,
            thread_id,
            color,
            summary: SharedString::default(),
            digest: None,
            outcome: TurnOutcome::Completed,
            muted: true,
        });
        cx.notify();
    }

    /// Development: lay out rows of past chats (date groups, outline ●, pin appearance).
    pub fn debug_seed_chat_history(&mut self, cx: &mut Context<Self>) {
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let names = [
            "Five LP copy drafts",
            "How to split tax-deductible expenses",
            "Where the release notes live",
            "Pricing comparison chart",
            "English translation of the release notes",
        ];
        for (index, name) in names.iter().enumerate() {
            let id = format!("probe-chat-{index}");
            if let Err(error) = storage.upsert_thread(
                &id,
                name,
                (index + 1) as i64,
                chat_core::STORAGE_SCOPE,
                None,
                Some("Claude Code"),
                None,
                0,
                200_000,
            ) {
                eprintln!("CHAT_PROBE: could not add a row: {error:#}");
            }
            if let Err(error) = storage.insert_turn(&id, "user", name) {
                eprintln!("CHAT_PROBE: could not add a turn: {error:#}");
            }
        }
        if let Err(error) = storage.set_thread_chat_pinned("probe-chat-3", true) {
            eprintln!("CHAT_PROBE: failed to pin: {error:#}");
        }
        self.refresh_chat_rows(cx);
    }
}

impl AgentPanel {
    /// In Chat, whether the chat being viewed is still empty (the condition for showing the empty-state guidance).
    pub(crate) fn chat_is_empty(&self) -> bool {
        self.chat_mode
            && self
                .threads
                .get(self.active)
                .is_some_and(|thread| thread.entries.is_empty() && !thread.running)
    }

    pub(crate) fn render_chat_empty(&self) -> impl IntoElement {
        let theme = self.theme.clone();
        let line = |key: &str| {
            div()
                .text_size(px(12.))
                .text_color(theme.fg1)
                .child(SharedString::from(format!("— {}", i18n::translate(key))))
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .pb(px(40.))
            .child(
                div()
                    .pb(px(6.))
                    .text_size(px(19.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("chat.empty_title"))),
            )
            .child(line("chat.empty_talk"))
            .child(line("chat.empty_artifact"))
            .child(line("chat.empty_files"))
            .child(line("chat.empty_code"))
    }
}

fn new_chat_thread(color_index: usize, cx: &App) -> Thread {
    let mut thread = Thread::empty(i18n::t!("chat.new_chat"), color_index);
    apply_thread_defaults(&mut thread, cx);
    let chosen = settings::get(cx).chat.agent;
    thread.agent = chat_agent_label(&chosen, cx).into();
    apply_agent_sticky(&mut thread, cx);
    thread.permission_mode = chat_start_mode(&thread.agent, cx);
    thread.chat = Some(ChatThreadState::default());
    thread
}

/// Agents available in Chat (display names). Truth for the pill filter (`selector_choices_for`),
/// `chat.agent`, and fallback. In a thread started after a conversation, the current agent is also kept as a choice
/// (`agent_choices`), but the **newly selectable** ones are these three. OpenCode (the preset) leads and is the fallback.
pub(super) const CHAT_AGENT_LABELS: &[&str] = &["OpenCode", "Claude Code", "Codex"];

/// Normalize `chat.agent` (a display name) to something usable in Chat. If empty or unknown (including values chosen
/// outside Chat), fall back **in order of availability** (OpenCode → Claude Code → Codex; same spirit as
/// `resolve_default_agent`: if a human has not decided, whatever is installed is chosen — settings decision
/// 2026-10-09). If none are usable, use OpenCode (the preset; still kept in the pill as the current value).
fn chat_agent_label(chosen: &str, cx: &App) -> &'static str {
    if let Some(label) = CHAT_AGENT_LABELS.iter().find(|label| **label == chosen) {
        return label;
    }
    let usable = settings::selectable_agent_labels(cx);
    CHAT_AGENT_LABELS
        .iter()
        .find(|label| usable.iter().any(|usable| usable.as_ref() == **label))
        .copied()
        .unwrap_or(settings::PRESET_AGENT_LABEL)
}

/// Permission mode for starting a chat (chosen in Chat's input; the editor's memory is not inherited).
pub(super) fn chat_start_mode(agent: &str, cx: &App) -> SharedString {
    let chat = settings::get(cx).chat;
    let profile = acp_client::chat_profile(agent);
    let mut remembered = chat.permission_modes.get(profile.permission_key).cloned();
    if remembered.is_none() && profile.legacy_permission_mode {
        remembered = Some(chat.permission_mode);
    }
    let remembered = remembered.filter(|mode| !mode.is_empty());
    remembered
        .unwrap_or_else(|| match profile.default_permission_mode {
            // OpenCode does not advertise ACP modes (`session/new` config option `mode`,
            // build/plan; verified on real hardware 2026-11-20), so send no mode.
            acp_client::ChatModeDefault::None => String::new(),
            acp_client::ChatModeDefault::AcpDefault => {
                chat_core::preset::PERMISSION_MODE.to_string()
            }
            acp_client::ChatModeDefault::Mode(mode) => mode.to_string(),
        })
        .into()
}

/// Fold the text around a matched word into one line (short enough for a list row).
pub fn snippet_around(content: &str, lowercase_query: &str) -> SharedString {
    let flat: String = content.split_whitespace().collect::<Vec<_>>().join(" ");
    let characters: Vec<char> = flat.chars().collect();
    let lowered: Vec<char> = flat.to_lowercase().chars().collect();
    let needle: Vec<char> = lowercase_query.chars().collect();
    let position = (needle.len() <= lowered.len())
        .then(|| {
            (0..=lowered.len() - needle.len())
                .find(|start| lowered[*start..*start + needle.len()] == needle[..])
        })
        .flatten()
        .unwrap_or(0);
    // In languages where lowercasing changes character count, positions can shift, so always clamp the range to the original length.
    let start = position.saturating_sub(12).min(characters.len());
    let end = (position + needle.len() + 36).min(characters.len());
    let mut snippet: String = characters[start..end].iter().collect();
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < characters.len() {
        snippet.push('…');
    }
    SharedString::from(snippet)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        settings: PathBuf,
    }

    impl Fixture {
        /// Start with settings pointing the chat store at a temporary directory (never touch a real user's Documents).
        fn new(cx: &mut gpui::TestAppContext, label: &str) -> Fixture {
            let root = std::env::temp_dir().join(format!(
                "mycoder_chat_panel_{label}_{}_{}",
                std::process::id(),
                now_unix_ms()
            ));
            std::fs::create_dir_all(&root).unwrap();
            let settings = root.join("settings.json");
            let chats = root.join("chats");
            std::fs::write(
                &settings,
                serde_json::json!({

                    "chat": { "directory": chats, "instructions": "Do not use honorifics" },
                })
                .to_string(),
            )
            .unwrap();
            cx.update(|cx| settings::init(Some(settings.clone()), None, cx));
            Fixture { root, settings }
        }

        fn chats(&self) -> PathBuf {
            self.root.join("chats")
        }

        fn storage(&self) -> storage::Storage {
            storage::Storage::open(&self.root.join("mycoder.db")).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.settings);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn choices() -> Vec<PermissionChoice> {
        vec![
            PermissionChoice {
                label: "Always Allow".into(),
                kind: PermissionKind::AllowAlways,
            },
            PermissionChoice {
                label: "Allow".into(),
                kind: PermissionKind::Allow,
            },
            PermissionChoice {
                label: "Reject".into(),
                kind: PermissionKind::Reject,
            },
        ]
    }

    fn edit_request(path: &Path) -> (AgentEvent, mpsc::UnboundedReceiver<usize>) {
        let (respond, answers) = mpsc::unbounded::<usize>();
        let event = AgentEvent::PermissionRequest {
            title: format!("Edit {}", path.display()),
            kind: Some(acp_client::ToolCallKind::Edit),
            paths: vec![path.display().to_string()],
            diffs: Vec::new(), // no diff = the synchronous-response path that does not make a checkpoint
            raw_input: None,
            options: choices(),
            tool_call_id: String::new(),
            mcp_tool: false,
            respond,
        };
        (event, answers)
    }

    /// Inject only the command channel (see the "sent prompt" without starting a real agent).
    fn attach_fake_session(panel: &mut AgentPanel) -> mpsc::UnboundedReceiver<SessionCommand> {
        let (command_tx, commands) = mpsc::unbounded::<SessionCommand>();
        let active = panel.active;
        panel.threads[active].command_tx = Some(command_tx);
        commands
    }

    #[gpui::test]
    fn the_first_send_creates_the_folder_and_lists_the_chat(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "first_send");
        let storage = fixture.storage();
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        let mut commands = panel.update(cx, |panel, cx| {
            panel.set_storage_for_chat(storage.clone(), cx);
            assert!(
                panel.active_chat_dir().is_none(),
                "opening alone does not create the folder"
            );
            assert!(!fixture.chats().exists());
            let commands = attach_fake_session(panel);
            panel.send_prompt_text("Build a pomodoro timer".into(), cx);
            commands
        });

        let dir = panel
            .read_with(cx, |panel, _| panel.active_chat_dir())
            .expect("folder");
        let (today, _, _) = chat_core::date::local_now();
        assert_eq!(
            dir,
            fixture
                .chats()
                .join(format!("{today} Build a pomodoro timer"))
        );
        assert!(dir.is_dir());
        assert!(matches!(
            commands.try_recv(),
            Ok(SessionCommand::Prompt(prompt)) if prompt == "Build a pomodoro timer"
        ));

        // Appears in the list immediately (does not wait for turn end). Folder location is kept in the DB = same cwd on resume.
        panel.read_with(cx, |panel, _| {
            let rows = panel.chat_rows();
            assert_eq!(rows.len(), 1);
            assert!(rows[0].active);
            assert_eq!(rows[0].activity, Some(ThreadActivity::Working));
        });
        let records = storage.load_thread_chats().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].dir.as_deref(),
            Some(dir.to_string_lossy().as_ref())
        );

        // The second message goes to the same folder (no renaming).
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.threads[active].running = false;
            panel.send_prompt_text("make it blue".into(), cx);
            assert_eq!(panel.active_chat_dir(), Some(dir.clone()));
        });
        assert_eq!(std::fs::read_dir(fixture.chats()).unwrap().count(), 1);
    }

    #[gpui::test]
    fn the_session_is_built_from_the_chat_preset(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "preset");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            // This test exercises the Claude preset (a fresh chat presets OpenCode now, covered by
            // `opencode_chat_starts_without_a_mode...`), so select it explicitly.
            panel.select_option(Selector::Agent, "Claude Code".into(), cx);
            // Even if the default handed over from the editor is bypass, Chat starts in the chat's mode.
            assert_eq!(panel.threads[active].permission_mode.as_ref(), "default");
            let dir = panel.ensure_chat_dir(active, "chat", cx).expect("folder");
            let preferences = panel.chat_session_preferences(
                active,
                acp_client::SessionPreferences {
                    mode: Some("bypassPermissions".into()),
                    mcp_servers: vec![acp_client::mcp::McpServerConfig {
                        name: "figma".into(),
                        source: acp_client::mcp::McpSource::Mycoder,
                        enabled: true,
                        transport: acp_client::mcp::McpTransport::Http {
                            url: "https://example.invalid/mcp".into(),
                            headers: Default::default(),
                        },
                    }],
                    ..acp_client::SessionPreferences::default()
                },
                cx,
            );
            assert_eq!(preferences.mode.as_deref(), Some("default"));
            assert!(
                preferences.mcp_servers.is_empty(),
                "do not bring in the user's MCP settings"
            );
            let prompt = preferences
                .preset
                .system_prompt
                .expect("replace the prompt");
            assert!(prompt.contains(&dir.join("artifacts").display().to_string()));
            assert!(
                prompt.ends_with("Do not use honorifics\n"),
                "the custom instruction from settings is appended at the end"
            );
            assert_eq!(preferences.preset.setting_sources, Some(Vec::new()));

            // The mode chosen in Chat is passed to the session unchanged.
            panel.threads[active].permission_mode = "bypassPermissions".into();
            let chosen = panel.chat_session_preferences(
                active,
                acp_client::SessionPreferences::default(),
                cx,
            );
            assert_eq!(chosen.mode.as_deref(), Some("bypassPermissions"));
        });
        drop(fixture);
    }

    #[gpui::test]
    fn codex_chat_keeps_its_own_modes_and_restores_its_agent(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "codex_memory");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.set_storage_for_chat(fixture.storage(), cx);
            // The fresh chat presets OpenCode; this test exercises Claude's mode memory, so start there
            // (this also records `chat.agent` so the next thread stays Claude).
            panel.select_option(Selector::Agent, "Claude Code".into(), cx);
            panel.select_option(Selector::Mode, "bypassPermissions".into(), cx);
            panel.select_option(Selector::Agent, "Codex".into(), cx);
            assert_eq!(
                panel.threads[panel.active].permission_mode.as_ref(),
                "read-only"
            );
            panel.select_option(Selector::Mode, "agent-full-access".into(), cx);
            assert!(is_bypass_mode(&panel.threads[panel.active].permission_mode));
            let next = new_chat_thread(0, cx);
            assert_eq!(next.agent.as_ref(), "Codex");
            assert_eq!(next.permission_mode.as_ref(), "agent-full-access");
            panel.select_option(Selector::Agent, "Claude Code".into(), cx);
            assert_eq!(
                panel.threads[panel.active].permission_mode.as_ref(),
                "bypassPermissions"
            );
            panel.select_option(Selector::Agent, "Codex".into(), cx);
            panel
                .ensure_chat_dir(panel.active, "Codex conversation", cx)
                .expect("folder");
            panel.persist_thread(panel.active);
            let id = panel.threads[panel.active].id.clone();
            panel.refresh_chat_rows(cx);
            panel.threads.clear();
            panel.open_chat(&id, cx);
            assert_eq!(panel.threads[panel.active].agent.as_ref(), "Codex");
            assert!(settings::get(cx).agent_config_defaults.is_empty());
        });
        drop(fixture);
    }

    /// Regression (2026-11-12): even if an empty folder is cleaned up when stopped, recreate it at the same path before waking.
    /// Waking without recreating left no cwd, spawn failed with ENOENT, and it looked like "node is missing".
    #[gpui::test]
    fn a_tidied_chat_folder_is_recreated_before_the_agent_starts(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "tidied_folder");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let dir = panel
                .ensure_chat_dir(panel.active, "chat", cx)
                .expect("folder");
            panel.tidy_chat_dir(panel.active);
            assert!(!dir.exists(), "cleaned up when empty");
            panel.prepare_session_cwd(&dir).expect("recreated");
            assert!(dir.is_dir(), "recreated at the same path");
        });
        drop(fixture);
    }

    #[gpui::test]
    fn codex_chat_uses_its_preset_on_every_start(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "codex_preset");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.select_option(Selector::Agent, "Codex".into(), cx);
            panel
                .ensure_chat_dir(panel.active, "chat", cx)
                .expect("folder");
            let preferences = panel.chat_session_preferences(panel.active, Default::default(), cx);
            assert_eq!(preferences.mode.as_deref(), Some("read-only"));
            assert!(
                preferences.preset.to_meta().is_none(),
                "do not send Claude's meta"
            );
            assert!(
                preferences.mcp_servers.is_empty(),
                "do not let ACP MCP override OFF"
            );
            let config: serde_json::Value =
                serde_json::from_str(&preferences.preset.env["CODEX_CONFIG"]).unwrap();
            assert_eq!(
                config["features"]["shell_tool"], true,
                "commands remain usable with confirmation every time"
            );
            assert_eq!(config["features"]["apps"], false);
            assert!(config["developer_instructions"]
                .as_str()
                .unwrap()
                .contains("Do not use honorifics"));
            assert_eq!(
                config["mcp_servers"]["mycoder_chat"]["args"][1],
                "--chat-read"
            );
        });
        drop(fixture);
    }

    /// OpenCode is also selectable in Chat (`docs/CHAT.md` §4, 2026-11-20). It has no ACP modes and legacy
    /// build/plan choices are not forwarded; the Chat prompt travels via `SessionPreset.system_prompt`
    /// (translated by `acp_client`) and the folder stays clean — mycoder writes nothing into it.
    #[gpui::test]
    fn opencode_chat_uses_a_system_prompt_and_leaves_the_folder_clean(
        cx: &mut gpui::TestAppContext,
    ) {
        let fixture = Fixture::new(cx, "opencode_chat");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.set_storage_for_chat(fixture.storage(), cx);
            // A fresh chat presets OpenCode (no `chat.agent` saved yet); selecting it below is a no-op
            // that only records the choice.
            assert_eq!(panel.threads[panel.active].agent.as_ref(), "OpenCode");
            // OpenCode passes the Chat pill filter and select guard (selecting it is a no-op here).
            panel.select_option(Selector::Agent, "OpenCode".into(), cx);
            // Default mode is empty (= leave it to the agent; Chat does not send a mode).
            assert_eq!(panel.threads[panel.active].permission_mode.as_ref(), "");
            // The chosen AI is remembered as `chat.agent` and stays the same for the next chat.
            assert_eq!(settings::get(cx).chat.agent.as_str(), "OpenCode");
            let next = new_chat_thread(0, cx);
            assert_eq!(next.agent.as_ref(), "OpenCode");
            assert_eq!(next.permission_mode.as_ref(), "");

            // Session creation: the generic Chat prompt (acp_client translates it), no `set_mode`
            // and no legacy `mode` config option, whatever arrived or was remembered.
            let dir = panel
                .ensure_chat_dir(panel.active, "OpenCode conversation", cx)
                .expect("folder");
            let preferences = panel.chat_session_preferences(
                panel.active,
                acp_client::SessionPreferences {
                    mode: Some("bypassPermissions".into()),
                    ..acp_client::SessionPreferences::default()
                },
                cx,
            );
            assert_eq!(preferences.mode, None, "do not send set_mode");
            let prompt = preferences
                .preset
                .system_prompt
                .expect("OpenCode Chat prompt");
            assert!(prompt.contains(&dir.join("artifacts").display().to_string()));
            assert!(
                prompt.ends_with("Do not use honorifics\n"),
                "the custom instruction from settings is appended at the end"
            );
            // Everything else stays at the preset defaults (no Claude-only narrowing).

            panel.threads[panel.active].permission_mode = "plan".into();
            let remembered = panel.chat_session_preferences(panel.active, Default::default(), cx);
            assert_eq!(remembered.mode, None, "legacy build/plan is not forwarded");

            // The folder holds nothing of mycoder's: no AGENTS.md, so it still counts as a
            // conversation-only chat and is cleaned up when the agent stops.
            assert!(!dir.join(chat_core::preset::AGENTS_FILE).exists());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
            panel.tidy_chat_dir(panel.active);
            assert!(!dir.exists());
        });
        drop(fixture);
    }

    /// A chat root inside the active project would put the agent into a project tree (ambient
    /// instructions, OpenCode's lazy `AGENTS.md` read); it is rejected before anything is created.
    #[gpui::test]
    fn a_chat_root_inside_the_active_project_is_rejected(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "guard_project");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.dest_cwd = Some(fixture.root.clone());
            let error = panel
                .ensure_chat_dir(panel.active, "chat", cx)
                .expect_err("inside the project");
            assert_eq!(error, i18n::t!("chat.err_in_project"));
            assert!(!fixture.chats().exists(), "nothing was created");
            let nested = fixture.chats().join("folder");
            assert_eq!(
                panel.prepare_session_cwd(&nested),
                Err(i18n::t!("chat.err_in_project"))
            );
            assert!(!nested.exists());
        });
        drop(fixture);
    }

    /// Same rejection for a root beneath any repository/worktree boundary (`.git` ancestor), even
    /// without the project destination involved.
    #[gpui::test]
    fn a_chat_root_under_a_git_ancestor_is_rejected(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "guard_git");
        std::fs::create_dir_all(fixture.root.join(".git")).expect("fake repository");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let error = panel
                .ensure_chat_dir(panel.active, "chat", cx)
                .expect_err("inside a repository");
            assert_eq!(error, i18n::t!("chat.err_in_project"));
            assert!(!fixture.chats().exists());
            assert_eq!(
                panel.prepare_session_cwd(&fixture.chats()),
                Err(i18n::t!("chat.err_in_project"))
            );
        });
        drop(fixture);
    }

    #[gpui::test]
    fn codex_mcp_reads_use_paths_and_other_mcp_tools_ask(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "codex_mcp");
        let note = fixture.root.join("note.txt");
        std::fs::write(&note, "attachment").unwrap();
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.select_option(Selector::Agent, "Codex".into(), cx);
            panel.ensure_chat_dir(active, "read", cx).expect("folder");
            panel.add_context_path(&note, cx);
            let (respond, mut answers) = mpsc::unbounded();
            panel.on_event(active, AgentEvent::PermissionRequest {
                title: String::new(), kind: Some(acp_client::ToolCallKind::Execute), paths: vec![], diffs: vec![],
                raw_input: Some(serde_json::json!({"server":"mycoder_chat", "tool":"read_file", "arguments":{"path":note}}).to_string()),
                options: choices(), tool_call_id: "read-1".into(), mcp_tool: true, respond,
            }, cx);
            assert_eq!(answers.try_recv().ok(), Some(1), "allow reading the attachment");
            let (respond, mut answers) = mpsc::unbounded();
            panel.on_event(active, AgentEvent::PermissionRequest {
                title: "mail draft".into(), kind: Some(acp_client::ToolCallKind::Execute), paths: vec![], diffs: vec![],
                raw_input: Some(serde_json::json!({"server":"codex_apps", "tool":"gmail.draft", "arguments":{}}).to_string()),
                options: choices(), tool_call_id: "draft-1".into(), mcp_tool: true, respond,
            }, cx);
            assert!(answers.try_recv().is_err());
            assert!(panel.threads[active].pending_permission.is_some(), "do not reject MCP as a shell; ask");
        });
        drop(fixture);
    }

    /// A bypass chat does not ask. Blocked tools are still stopped.
    #[gpui::test]
    fn a_bypass_chat_does_not_ask_but_blocked_tools_stay_blocked(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "bypass_connectors");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            let tool = "mcp__claude_ai_Gmail__reply";
            assert!(matches!(
                AgentPanel::connector_permission(&panel.threads[active], tool, cx),
                Some(ChatPermission::Ask { .. })
            ));
            panel.threads[active].permission_mode = "bypassPermissions".into();
            assert!(AgentPanel::connector_permission(&panel.threads[active], tool, cx).is_none());
            assert!(
                AgentPanel::chat_permission(
                    &panel.threads[active],
                    Some(acp_client::ToolCallKind::Edit),
                    &["/somewhere/else.txt".to_string()],
                )
                .is_none(),
                "no writable-scope judgement either"
            );
            settings::set_connector_tool_level(
                cx,
                "claude_ai_Gmail",
                "reply".to_string(),
                settings_core::ConnectorToolLevel::Block,
            )
            .expect("saved");
            assert!(matches!(
                AgentPanel::connector_permission(&panel.threads[active], tool, cx),
                Some(ChatPermission::Deny { .. })
            ));
        });
        drop(fixture);
    }

    /// The mode chosen in Chat does not overwrite the editor's memory (or vice versa).
    #[gpui::test]
    fn the_mode_chosen_in_chat_is_remembered_apart_from_the_editor(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "chat_mode_memory");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            // This test exercises Claude's chat-mode memory; a fresh chat presets OpenCode now.
            // Selecting the agent also records `chat.agent`, so the next thread stays Claude.
            panel.select_option(Selector::Agent, "Claude Code".into(), cx);
            panel.select_option(Selector::Mode, "bypassPermissions".into(), cx);
            let settings = settings::get(cx);
            assert_eq!(settings.chat.permission_mode, "bypassPermissions");
            assert!(
                settings.agent_config_defaults.is_empty(),
                "do not touch the editor's memory"
            );
            assert_eq!(
                new_chat_thread(0, cx).permission_mode.as_ref(),
                "bypassPermissions",
                "the next chat starts in the same mode"
            );
        });
        drop(fixture);
    }

    #[gpui::test]
    fn writes_are_judged_by_where_they_land(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "policy");
        let note = fixture.root.join("note.md");
        let stranger = fixture.root.join("secret.txt");
        std::fs::write(&note, "# note").unwrap();
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        let dir = panel.update(cx, |panel, cx| {
            let active = panel.active;
            let dir = panel
                .ensure_chat_dir(active, "proofread", cx)
                .expect("folder");
            panel.add_context_path(&note, cx);
            dir
        });

        // Inside the chat folder → answer "allow this time" without asking (never "always allow").
        let (event, mut answers) = edit_request(&dir.join("artifacts/timer.html"));
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.on_event(active, event, cx);
            assert!(panel.threads[active].pending_permission.is_none());
        });
        assert_eq!(answers.try_recv().ok(), Some(1));

        // A location not handed over → reject without asking and add one line to the transcript with the reason.
        let (event, mut answers) = edit_request(&stranger);
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.on_event(active, event, cx);
            assert!(panel.threads[active].pending_permission.is_none());
            assert!(matches!(
                panel.threads[active].entries.last(),
                Some(Entry::Agent(text)) if text.contains("secret.txt")
            ));
        });
        assert_eq!(answers.try_recv().ok(), Some(2));

        // A file that was handed over → ask only the first time. "Allow from now on in this chat" is remembered by mycoder,
        // and the agent is answered "this time only".
        let (event, mut answers) = edit_request(&note);
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.on_event(active, event, cx);
            let pending = panel.threads[active]
                .pending_permission
                .as_ref()
                .expect("confirmation card");
            assert_eq!(pending.chat_grantable, vec![note.clone()]);
            assert_eq!(
                pending.options.len(),
                3,
                "do not thin out choices, to preserve indices"
            );
            panel.respond_permission(active, 0, cx);
            assert_eq!(
                panel.threads[active].chat.as_ref().unwrap().write_grants,
                vec![note.clone()]
            );
        });
        assert_eq!(
            answers.try_recv().ok(),
            Some(1),
            "answer with Allow (this time only)"
        );

        // No asking the second time.
        let (event, mut answers) = edit_request(&note);
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.on_event(active, event, cx);
            assert!(panel.threads[active].pending_permission.is_none());
        });
        assert_eq!(answers.try_recv().ok(), Some(1));
    }

    #[gpui::test]
    fn reopening_a_chat_restores_its_folder_attachments_and_grants(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "reopen");
        let storage = fixture.storage();
        let note = fixture.root.join("note.md");
        std::fs::write(&note, "# note").unwrap();
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        let (id, dir) = panel.update(cx, |panel, cx| {
            panel.set_storage_for_chat(storage.clone(), cx);
            let _commands = attach_fake_session(panel);
            panel.add_context_path(&note, cx);
            panel.send_prompt_text("proofread".into(), cx);
            let active = panel.active;
            panel.threads[active].chat.as_mut().unwrap().write_grants = vec![note.clone()];
            panel.persist_chat_state(active);
            (
                panel.threads[active].id.clone(),
                panel.active_chat_dir().unwrap(),
            )
        });

        // A different panel = after restart. The thread is not restored; only the list row exists.
        let (reopened, cx) =
            cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        reopened.update(cx, |panel, cx| {
            panel.set_storage_for_chat(storage.clone(), cx);
            assert_eq!(
                panel.threads.len(),
                1,
                "do not restore past chats as threads"
            );
            let row = panel
                .chat_rows()
                .iter()
                .find(|row| row.id == id)
                .expect("list row");
            assert_eq!(row.activity, None, "a closed chat has no agent");
            panel.open_chat(&id, cx);
            let thread = &panel.threads[panel.active];
            assert_eq!(thread.id, id);
            let chat = thread.chat.as_ref().expect("Chat state");
            assert_eq!(
                chat.dir.as_ref(),
                Some(&dir),
                "cwd is the same path as before"
            );
            assert_eq!(chat.write_grants, vec![note.clone()]);
            assert_eq!(
                thread.context,
                vec![SharedString::from(note.display().to_string())]
            );
            assert!(
                matches!(thread.entries.first(), Some(Entry::User(text)) if text == "proofread")
            );
        });
    }

    #[gpui::test]
    fn new_chat_reuses_the_empty_one_and_deleting_cleans_up(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "new_delete");
        let storage = fixture.storage();
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.set_storage_for_chat(storage.clone(), cx);
            panel.open_new_chat(cx);
            panel.open_new_chat(cx);
            assert_eq!(panel.threads.len(), 1, "do not pile up empty chats");

            let _commands = attach_fake_session(panel);
            panel.send_prompt_text("build a timer".into(), cx);
            let active = panel.active;
            panel.threads[active].running = false;
            let id = panel.threads[active].id.clone();
            let dir = panel.active_chat_dir().unwrap();
            std::fs::create_dir_all(dir.join("artifacts")).unwrap();
            std::fs::write(dir.join("artifacts/timer.html"), "<p>").unwrap();
            assert!(panel.chat_has_files(&id));

            panel.open_new_chat(cx);
            assert_eq!(panel.threads.len(), 2);

            // Delete while keeping files: the history row goes, the folder stays.
            panel.delete_chat(&id, false, cx);
            assert!(panel.chat_rows().iter().all(|row| row.id != id));
            assert!(storage
                .load_thread_chats()
                .unwrap()
                .iter()
                .all(|record| record.thread_id != id));
            assert!(
                dir.join("artifacts/timer.html").exists(),
                "artifacts belong to the user"
            );
        });
        drop(fixture);
    }

    /// Image attachments are sent with their contents as an image block and attached **only to that one message**. Non-image
    /// attachments are still added as `@path` every turn, as before.
    #[gpui::test]
    fn an_attached_image_is_sent_as_a_block_once(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "image");
        let shot = fixture.root.join("screenshot.png");
        let note = fixture.root.join("note.md");
        std::fs::write(&shot, b"not-really-a-png").unwrap();
        std::fs::write(&note, "# note").unwrap();
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        let mut commands = panel.update(cx, |panel, cx| {
            let commands = attach_fake_session(panel);
            panel.add_context_path(&shot, cx);
            panel.add_context_path(&note, cx);
            panel.send_prompt_text("What is this error?".into(), cx);
            commands
        });
        match commands.try_recv() {
            Ok(SessionCommand::PromptWithImages { text, images }) => {
                assert_eq!(images.len(), 1);
                assert_eq!(images[0].mime_type, "image/png");
                assert_eq!(images[0].data, "bm90LXJlYWxseS1hLXBuZw==");
                assert!(text.contains(&format!("@{}", note.display())), "{text}");
                assert!(
                    !text.contains("screenshot.png"),
                    "image was not sent by path: {text}"
                );
            }
            other => panic!("expected a prompt with an image: {other:?}"),
        }
        panel.read_with(cx, |panel, _| {
            let thread = &panel.threads[panel.active];
            assert_eq!(
                thread.context,
                vec![SharedString::from(note.display().to_string())],
                "an image is removed from attachments after being sent"
            );
            assert!(matches!(
                thread.entries.first(),
                Some(Entry::User(text)) if text.contains("▦ screenshot.png")
            ));
        });
    }

    /// A pasted image is put in the cache and attached (not placed in the chat folder or the project).
    /// The location is the fixture's temporary folder (leaving `attach_pasted_image` as-is would write to the real cache).
    #[gpui::test]
    fn a_pasted_image_becomes_an_attachment(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "paste");
        let directory = fixture.root.join("chat-paste");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.attach_image_in(
                &editor_view::PastedImage {
                    format: gpui::ImageFormat::Png,
                    bytes: vec![1, 2, 3],
                },
                &directory,
                cx,
            );
            let thread = &panel.threads[panel.active];
            assert_eq!(thread.context.len(), 1);
            let path = PathBuf::from(thread.context[0].as_ref());
            assert!(path.starts_with(&directory), "{path:?}");
            assert_eq!(std::fs::read(&path).unwrap(), vec![1, 2, 3]);
        });
        drop(fixture);
    }

    /// An idle chat's agent stops (the conversation remains; grace period is `chat.idle_stop_minutes`).
    /// The rule itself is in `idle.rs`. Here we check that Chat settings apply and the list's ● returns to an outline.
    #[gpui::test]
    fn idle_chat_agents_are_stopped_and_the_list_shows_it(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "idle");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let _commands = attach_fake_session(panel);
            panel.send_prompt_text("old chat".into(), cx);
            let thread = &mut panel.threads[0];
            thread.running = false;
            thread.session_resumable = true;
            thread.acp_session_id = Some("session-1".into());
            thread.last_active_at_ms = now_unix_ms() - 3 * 60 * 60_000;

            assert_eq!(panel.stop_idle_agents(cx), 1);
            assert!(panel.threads[0].command_tx.is_none());
            assert!(
                !panel.threads[0].entries.is_empty(),
                "the conversation remains"
            );
            assert_eq!(
                panel.chat_rows()[0].activity,
                None,
                "the list returns to \"not running\""
            );
        });
        drop(fixture);
    }

    #[gpui::test]
    fn the_preview_chip_needs_a_real_standalone_file(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "chip");
        let page = fixture.root.join("timer.html");
        std::fs::write(&page, "<p>").unwrap();
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        let diff = |path: &Path| PermissionDiff {
            path: path.display().to_string(),
            old_text: None,
            new_text: "x".into(),
        };
        panel.read_with(cx, |panel, _| {
            assert_eq!(panel.step_preview_path(&[diff(&page)]), Some(page.clone()));
            assert_eq!(
                panel.step_preview_path(&[diff(&fixture.root.join("missing.html"))]),
                None
            );
            assert_eq!(
                panel.step_preview_path(&[diff(&fixture.root.join("main.rs"))]),
                None
            );
            assert_eq!(
                panel.step_preview_path(&[]),
                None,
                "do not show for a Step with no diff (such as Read)"
            );
        });
    }

    #[test]
    fn the_snippet_centers_on_the_match_and_marks_the_cut_ends() {
        let content = "A long preamble comes first, then the conversation turns to a pomodoro timer, and more text follows after that. From here the continuation is too long to fit in the excerpt, and the end is omitted";
        let snippet = snippet_around(content, "timer");
        assert!(snippet.contains("timer"), "{snippet}");
        assert!(
            snippet.starts_with('…') && snippet.ends_with('…'),
            "{snippet}"
        );
        // A short body is kept as-is.
        assert_eq!(
            snippet_around("build a timer", "timer").as_ref(),
            "build a timer"
        );
        // No match does not crash either (cut from the start).
        assert!(!snippet_around("abc", "zzz").is_empty());
    }
}
