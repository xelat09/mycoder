# Architecture (current state)

Kept true by `scripts/check-docs.sh` and reviewed with every structural change.

## Scope

The build is Linux-only: Wayland/X11 through `gpui-fast` 0.1.23 (`gpui`, `gpui-fast-platform` in `Cargo.toml:15,18`). `paths::Platform::current()` is always `Linux` (`crates/paths/src/paths.rs:54-56`); the macOS/Windows branches left in `paths`' pure path helpers are never selected.

Not available on this build:

- **Native WebView / PDF child views.** Removed outright: the `webview_view` crate never had a native backend (`is_supported()` was `const false` on every platform), so it and its consumers — Web tabs, the PDF tab, the editor HTML preview, Design Mode and the Web Inspector — are deleted. Opening an `.html` or `.pdf` file hands it to the system handler (`project::open_with_default_app_local`, i.e. `xdg-open`); every http(s) link opens in the default browser (`crash::open_url`). The GPUI Markdown rendered preview is unaffected.
- **Keychain.** `SecretStore` returns `KeychainUnavailable`; settings report that keys cannot be saved (`crates/acp_client/src/connections/secrets.rs:37-69`).
- **Dock badge, keep-awake, notification sounds.** They count state but have no OS target (`crates/workspace/src/workspace/dock_badge.rs:9-11`, `crates/workspace/src/workspace/keep_awake.rs:23-25`, `crates/agent_panel/src/sound.rs:5-23`).
- **SSH / remote hosts.** `LocalHost` is the only production implementation of `Host` (`crates/host/src/host.rs:627-635`); tests use counting/audit hosts. There is no daemon, wire protocol, reconnection, or askpass code.

## Crate map

All 31 members of `crates/*` (`Cargo.toml:1-3`), grouped by role:

| Crate | Role | Responsibility |
|---|---|---|
| `mycoder` | shell/bin | Startup, window creation, menus, CLI subcommands; starts the control-IPC server (`crates/mycoder/src/`) |
| `cli_shim` | shell/bin | Generate and maintain the `mycodercli` shim |
| `agent_skills` | shell/bin | Scan/install agent `SKILL.md` locations, `mycoder skills` |
| `workspace` | view | Compositing shell: rail, docks, tabs, Fleet/Chat, persistence, updater, Git orchestration |
| `editor_view` | view | GPUI buffer rendering: virtualized lines, gutter, caret, IME, one-line input |
| `explorer` | view | File tree, file operations, context menus |
| `git_ui` | view | Git panel, branch/worktree menu, repository snapshot |
| `search_ui` | view | Project search panel |
| `agent_panel` | view | ACP threads, transcript, composer, usage, Captain seat |
| `review_view` | view | Change-review surface: virtual diff list, tree, annotations |
| `terminal_view` | view | Integrated terminal, dock, editor-area tabs, find, links |
| `settings` | view | Settings screen, agent catalog/Add-agent, connections, onboarding |
| `editor_core` | logic | GPUI-free buffer, byte-offset selections, undo transactions, snapshots |
| `project` | logic | Worktree, file watcher, structured review diff, task spaces; Git through `git_core` |
| `diff_view` | logic | Unified-diff model: patch parsing, side-by-side rows, moved blocks, context gaps (pure Rust) |
| `git_core` | logic | Git domain through `Host`: one command builder, typed readers (status, history, branches, worktrees, stash, diff, blame, remotes, conflict, ops, shelf), ref stamps |
| `git_service` | logic | Background Git reads: per-repository slots with generation/cancellation fencing, ref stamps and cached snapshots that views read |
| `acp_client` | logic | ACP sessions, agent catalog/registry, install/deploy, readiness, MCP, connections |
| `chat_core` | logic | Chat presets, chat folders, policy, prompt dates |
| `lang` | logic | tree-sitter highlighting and LSP client |
| `search` | logic | Project text-search model |
| `markdown` | logic | CommonMark+GFM events to a GPUI-independent block model (views render it) |
| `settings_core` | foundation | Settings schema, deep three-layer merge, user-only keys |
| `keymap_core` | foundation | `keymap.json` context predicates to GPUI key bindings |
| `ui` | foundation | Shared GPUI widgets, picker, tooltip, fonts, text links |
| `theme_core` | foundation | Theme tokens, built-in themes, project identity/color |
| `i18n` | foundation | Bundled `en.toml`, `t!` macro |
| `host` | OS seam | Blocking `Host` trait and `LocalHost`: FS, commands, processes, PTY |
| `paths` | OS seam | Zero-dependency platform path authority (config/data/state/cache/runtime) |
| `child_process` | OS seam | Single entry point for constructing child-process commands |
| `storage` | storage | redb embedded store, single worker thread, all persistence |

## Boundaries and invariants

- `editor_core` knows nothing about GPUI; its only dependencies are `ropey`, `host`, `anyhow` (`crates/editor_core/Cargo.toml`).
- No view crate depends on `workspace`; only the `mycoder` binary does. Views expose typed events; the shell mounts them.
- `ui` depends on `gpui` and `theme_core` only (`crates/ui/Cargo.toml`).
- `Host` is a blocking API: call it from the background executor, never from `Render` or action handlers (`crates/host/src/host.rs:534-535`). FS/Git/DB work is cached in the session state.
- `Render` only composites; window-owning effects (opening files, switching projects, starting Git work) are applied in a separate `process_pending_shell_effects` step.
- `CommandRegistry` (action id ↔ i18n key) and `PanelRegistry` (typed child→shell event subscriptions) are `pub(crate)` inside `workspace` (`crates/workspace/src/workspace/commands.rs:1-13`, `panels.rs:5-50`).
- `redb` is a dependency of `storage` only; view crates go through `storage`'s API and never see redb types (`crates/storage/Cargo.toml:11`).

## Window and session model

`Workspace` is the compositing hub: `project_sessions`, `theme`/`theme_base`, focus, `chrome`, `overlays`, `notifications`, `persistence`, `updater`, window/visibility flags and clocks (`crates/workspace/src/workspace.rs` `Workspace`). Session-scoped code goes through explicit `active_session()` / `active_session_mut()` accessors (`ProjectSessions::active_session`, `Workspace::active_session`), which keep the dependence on the active-at-access-time session visible.

`ProjectSessions` owns `projects: Vec<ProjectSlot>` (each slot owns its `ProjectSession`, so there are no parallel vectors), `active`, `standalone`, plus `chat: Option<ProjectSession>` and `chat_active` (`crates/workspace/src/workspace/project_session.rs` `ProjectSessions`). While `chat_active`, `active_session()` returns the Chat session; rail-slot writes are skipped.

`ProjectSlot` holds the worktree, stable `TaskSpace` id, branch, color, icons, `open_files`, `active_file` and `pinned_files` (`crates/workspace/src/workspace/project_session.rs` `ProjectSlot`). Project color comes from `.mycoder/settings.json`, then manual choice, then an unused palette color via `next_free_color` (`crates/workspace/src/workspace/explorer_controller.rs`).

`ProjectSession` owns the long-lived entities: `editor_area`, the permanent `agent_tab`, `agent_panel`, `fleet_agents`, `explorer`, `search_panel`, `repository`, `git_panel`, `review`, `terminal_dock`, `tests_dock`, `todo_panel`, watchers (`crates/workspace/src/workspace/project_session.rs` `ProjectSession`). Entities and processes survive rail switches; tabs of unseen sessions are restored on first view. Multi-agent reads go through `agent_statuses()` (`ProjectSession::agent_statuses`), because a thread index is unique only inside its panel. `RunningRegistry` is the all-window thread ledger (`crates/agent_panel/src/events.rs:174`).

The rail switches the active slot in place; a new window is an explicit action (`NewWindow`, `open_folder_in_rail`). Right-click rail menus (`render_rail_menu`, `crates/workspace/src/workspace/rail.rs:342`) carry color, open-in-new-window, remove, and confirmed worktree/branch deletion. Fleet mode composes Task cards around a protected integration target; see `FLEET.md`.

## Tabs

`TabContent` has five variants: `Editor`, `Image`, `Review`, `Terminal`, `Agent` (`crates/workspace/src/workspace/tabs.rs:7-36`). `EditorTab` is `{ path, content, transient, pinned, preview }` (`:39-50`); `path` is the identity/persistence key, and terminal tabs use encoded keys in the same field. Image, Review and Terminal tabs are display-only: they have no buffer, LSP, saving or hot exit. There are no Web or PDF tabs: `.html` and `.pdf` files are handed to the system handler when opened.

The Agents tab is permanent: it lives outside `self.tabs`, is drawn alone at the head of the tab row, and cannot be closed. Editor-area terminal tabs hold only a view plus a session id; the PTY belongs to the session's `TerminalDock` and is shared by id (`crates/workspace/src/workspace/terminal_tabs.rs`, `crates/terminal_view/src/dock.rs:542`).

## Key types

- `Buffer` holds `rope`, selections, undo `History`, `version`, `host: Arc<dyn Host>`, `file_revision`, `last_change`, `read_only`, `file` and `dirty` (`crates/editor_core/src/editor_core.rs:114-129`). `Selection` uses UTF-8 byte offsets; edits clip to char boundaries; rendering reads only the immutable `BufferSnapshot` (`:1449`).
- `Theme` is the token set with `Appearance::{Dark,Light}`; `ThemeSource::{BuiltIn,User}` selects bundled JSON or a user override (`crates/theme_core/src/theme_core.rs:21,41,174`). `ProjectIdentity { color, icon }` and `IconSource::{Monogram,Emoji,Image}` drive rail identity (`:726-737`).
- `GraphView::{Fan,Tree,Card,Hub}` selects the lineage diagram (`crates/workspace/src/workspace/fleet_types.rs:48-53`); `FleetPane` enumerates the surfaces a Task can show (`:11-43`).
- `review_view::ReviewView` is the review surface; comparison bases live in `project::review::ReviewBase` (`crates/review_view/src/review_view.rs:229`, `crates/project/src/review.rs:80`).

## Persistence

`storage` is redb, a pure-Rust embedded key-value store, and it is the only crate that depends on it (`crates/storage/Cargo.toml:11`). The app's DB path is `storage::default_db_path()` = `paths::db_file()` = `data_dir()/mycoder.db`, i.e. `$XDG_DATA_HOME/mycoder/mycoder.db` by default (`crates/paths/src/paths.rs:158-159`), and `Storage::open` starts one worker thread (`mycoder-storage`) that owns the `Database` and serializes jobs over a channel; callers get a blocking API and must call it from a background executor, never the UI thread (`crates/storage/src/worker.rs:129-157`). A file that is a legacy SQLite database is not migrated: on open it is renamed once to `*.unused-sqlite` and a fresh store is created (`:96-126`). Files remain the human-readable truth: `settings.json`, `keymap.json`, theme JSON, `.mycoder/todos.md`. There is no search index: thread search scans the turn rows in Rust (`crates/storage/src/search.rs` `Storage::search_thread_turns`).

Tables by purpose (`crates/storage/src/schema.rs:478-521`) — keys are `\0`-joined strings or `u64`, values are JSON:

- **Window sessions** — `window_sessions`, one row per window; `WindowSessionWriter` coalesces background writes and `flush_for_quit` saves synchronously (`crates/workspace/src/persistence.rs:168-244`).
- **Hot exit** — `hot_exit`.
- **Threads/turns** — `threads`, `turns`, `turns_by_thread` (secondary index), `thread_sessions`, `thread_past_sessions`, `thread_custom_names`, `thread_mutes`, `thread_unseen`, `thread_chats`.
- **Usage** — `turn_usage` (tokens and estimated cost per turn); `RateLimits` are kept only in memory.
- **Fleet ledger** — `task_spaces`, `task_events`, `task_deps`, `task_parents`, `captain_proposals`, `captain_proposal_rows`, `captain_cursors`.
- **Review notes** — `review_notes`, one row per note with a JSON target.
- **Checkpoints** — `checkpoints`, `checkpoint_files`; checkpoint bodies are content-addressed blobs under `paths::blobs_dir()` (`data_dir()/blobs`), one file per SHA-256 hash, deduplicated (`crates/storage/src/checkpoints.rs` `write_blob`, `Storage::save_checkpoint`).
- Also `project_colors`, `local_projects`, `meta` (autoincrement counters and schema marker).

## Agent / ACP pipeline

**Catalog and resolution.** Built-ins are the `AGENTS` catalog (`crates/acp_client/src/agents/catalog.rs:120`); `AgentKind::resolve_command_on` resolves settings → public registry → built-in defaults (`crates/acp_client/src/agents/launch.rs:209`, `crates/acp_client/src/custom.rs:520-531`). Only custom entries carry a command; registry entries add env. Keys in `agent_servers` that are not built-in ids become added agents; `settings::SettingsGlobal` rebuilds `acp_client::AgentCatalog` on store swaps (`crates/settings/src/settings_global.rs` `SettingsGlobal::replace_store`). The registry cache is read at startup and refreshed in the background; the Settings screens read the cache only.

**Install and deploy.** Built-in npm adapters are installed under `external_agents/npm/` with pinned specs; added agents' binaries are downloaded from the registry URL into `external_agents/binary/<id>/<version>/<os>-<arch>/`, verified with sha256 when present, and published by rename (`crates/acp_client/src/install.rs`, `deploy.rs`). Download and deployment happen on first send, in the background, with per-version retention and explicit failure messages.

**Readiness.** `readiness::local_facts` gathers PATH, caches and launch markers; the pure `assess` function turns facts into `Readiness` and `Missing` values shown on Settings rows (`crates/acp_client/src/readiness.rs:27,213,327`). Nothing is launched just to display status.

**Prewarm and session caps.** `AgentPanel::schedule_prewarm` establishes a session shortly after a thread becomes visible; only on-screen panels are prewarmed (`crates/agent_panel/src/session.rs:252,263`). `MAX_IDLE_PREWARMED_SESSIONS = 2` folds unseen sessions (`crates/agent_panel/src/events.rs:262`), and `settings.agent_prewarm` can disable the behavior (`crates/agent_panel/src/session.rs:295`). Fleet cells other than the active one launch on send.

**MCP handoff.** `mcp_servers.<name>` in settings is the truth; discovery from other tools' config files is off by default. `transport_from_parts` resolves stdio/http/sse in one place, and unsupported transports or unset `${VAR}` produce a transcript notice instead of silently dropping a server (`crates/acp_client/src/mcp.rs:112`). Changes take effect on the next session.

**Steering.** `steering_supported` reads `_meta.steering` from the initialize response; `SessionCommand::Steer` sends `_session/steering` as a branch of the turn's select and maps outcomes to injected / turn-over / started-turn / refused (`crates/acp_client/src/steering.rs:11`, `crates/agent_panel/src/agent_panel.rs`). UI cleanup (returning text to the queue) lives in the queue.

**Connections and keychain.** Connection endpoints live in `connections.<id>` in the user layer; API keys are addressed as `mycoder.connection.<id>` but cannot be stored on Linux. Handoff is via `providers/set` where advertised, otherwise launch env; a connection that cannot be handed over stops the launch with a reason in the transcript (`crates/acp_client/src/connections.rs`). `StockKey` and `UsageKey` keep model lists and usage figures separated by connection and login (`crates/agent_panel/src/events.rs:235`, `crates/agent_panel/src/usage.rs:229`).

**Chat preset / Codex.** `chat_core::preset::codex_session_preset` supplies `CODEX_CONFIG` with instructions, tool restrictions and MCP; `acp_client::apply_codex_launch_model` merges the selected model into that JSON without dropping the restrictions (`crates/chat_core/src/preset.rs:97-144`, `crates/acp_client/src/session/env.rs:98-124`).

## Settings and i18n

Settings merge deeply defaults → user `settings.json` → the repository's `.mycoder/settings.json` (`settings_core::SettingsStore::load`). `USER_ONLY_KEYS` (connections, agent servers, MCP, permission defaults, shell settings, Captain, connectors, `chat`, `oneshot_templates`, `commit_message_prompt`, …) are stripped from the project layer before merging and reported in `ignored_project_keys` (`crates/settings_core/src/settings_core.rs` `USER_ONLY_KEYS`, `strip_user_only_keys`). Writers only touch user files.

i18n is a thin crate embedding `locales/en.toml` with `include_str!`, flattening nested tables to `area.key`; `i18n::t!` interpolates `%{name}` and falls back to the key (`crates/i18n/src/i18n.rs:18-25,86-100`). English is the only bundled locale; another locale is added as `locales/xx.toml` plus registration.

## Pointers

- `MANUAL.md` — user-facing behavior and controls.
- `UI-SPEC.md` — UI contract and tokens.
- `CHAT.md` — Chat mode, presets, connectors.
- `FLEET.md` — Fleet concepts, Task lifecycle, Captain.
- `RELEASE.md` — release procedure.

## Glossary (canonical terms)

One concept, one name; the code/UI column fixes the identifier. `agent` means only which AI (`AgentKind`); Fleet's unit of work is a `TaskSpace`, its unit of conversation is a `Thread`; `Workspace` is the window/shell, not a folder; a rail slot is a `project`; a dock's child is a panel, a Fleet tile is a cell (internal term).

| Concept | Code / UI identifier |
|---|---|
| App window / shell | `Workspace` |
| Fleet mode / default editor mode | `ToggleFleet` / `fleet`; `ToggleAgentFullScreen`, `agent_active` |
| Chat mode / one chat | `chat_active`, `chat_core`; `Thread` with `ChatThreadState`, `ChatRow` |
| Chat preset / folder / artifact | `SessionPreset`, `chat_core::preset::session_preset`; `chat_dir`, `paths::documents_dir()`; `artifact` |
| Attachment / @mention / quote | `Thread.context`; `MentionCompletion`, `mention_query_at`; `QuoteSelectionInThread`, `quote_lines` |
| Preview chip / preview tab / pin tab | `preview_chip`; `EditorTab::preview`, `open_file_preview`; `EditorTab::pinned`, `TogglePinTab`, `pinned_files` |
| Fleet sidebar / Σ / Threads list / To check | `fleet_sidebar`, `fleet_tokens_total`, `fleet.tokens_total`; `render_herd_sidebar`, `show_herd`, `rail.threads`; `AttentionCounts`, `ControlNext` |
| Waiting for you / Unread / Working / Read | `ThreadActivity::Blocked`, `thread_unseen`, `ThreadActivity::Working`, `ThreadActivity::Idle` |
| Lineage graph / lineage strip / GraphView | `lineage`, `lineage_strip`; `GraphView::{Fan,Tree,Card,Hub}` |
| Stage / Task card / thread tab / side pane | `StageOne`/`StageTwo`/`StageThree` actions; `TaskCard`, `FleetPane::{Agent,Shell,Editor,Diff}` |
| Bridge / Formation / Captain log | integration target slot; `FleetPane::{Formation,CaptainLog}`, `render_formation` |
| Review / comparison base / Viewed / changed since viewed | `ReviewView`, `OpenReview`; `ReviewBase`; `ReviewedMark`; `reviewed_stale` |
| Review note / moved note / tray / send | `ReviewNote`, `NoteTarget`, `review_notes`; `NotePosition::Lost`; `render_tray`; `ReviewEvent::SendNotes` |
| Pin / Next / + Task / side-by-side fan-out | `pinned`; `next_action`; `new_task_dialog`; `plan_fanout`, `FanoutTask` |
| Setup script / `.worktreeinclude` | `worktree_setup`, `task.env`; `copy_worktree_includes_on`, `prepare_task_worktree_on` |
| Rail / project / session bundle | `rail`; `ProjectSlot`, `slot`; `ProjectSession` |
| TaskSpace / parent-child / IntegrationSpace | `TaskSpace`, `SpaceId`; `TaskSpace::parent`, `task_parents`; `SpaceKind::Integration`, `integration_slot_for` |
| External worktree / Adopt / Gone | `external_worktrees`, `fleet_worktrees`; `adopt_worktree`, `make_task_space`; `vanished_worktree`, `forget_vanished_task` |
| Resources / Ports / Bottom dock | `ShowResources`; `ShowPorts`; `FleetBottomView`, `bottom_height` |
| External agents / captain / news / attention / transition snapshot | `external_agents`; `captain`, `captain_agent`; `NewsItem`, `NewsKind`; `AttentionItem`, `attention_queue`; `digest`, `digest_tail`, `Thread.digest` |
| Captain seat / split proposal / recommendation | `SeatPolicy` (id `captain`), `mycoder mcp --captain`; `CaptainProposal`, `fleet_propose_tasks`; `CaptainRecommendation`, `RecommendationVerdict`, `fleet_recommend` |
| Interrupted row / read position / rotation / intervention | `CreationStage::Interrupted`, `captain_proposal_rows`; `captain_cursors`; `rotate_thread_session`; `human_send`, `NewsKind::HumanSend` |
| Ledger event / Captain tokens / mood / clean-up | `send_captain_wake`, `captain.ledger_source`; `captain_tokens`; `fleet_mood_mascot`; `FleetCellMenuState`, `FleetCellAction`, `CleanupState`; `close_fleet_cell`, `archive_fleet_cell_task`, `delete_fleet_cell_worktree`, `WorktreeDeleteConfirm` |
| Agent / added agent / sign-in card / Add agent | `AgentKind`; `CustomAgent`, `AgentCatalog`, `Agent`, `settings::agent_catalog`; `render_auth_card`, `AuthChoice`, `AgentEvent::AuthRequired`; `settings::add_agent`, `Registry::search` |
| Enable/disable / first-run guide / distribution / deployment | `Settings::enabled_agents`, `agent_enabled`; `OnboardingStep`, `onboarding_body`; `DistributionKind`, `RegistryAgent::launch_for`; `acp_client::deploy`, `Agent::deploy_command` |
| Agent status / version / account | `readiness::{HostFacts,assess,Readiness,Missing}`; `VersionInfo`; `account_env_var`, `accounts_root`, `agent_servers.<id>.env` |
| Advertised settings / slash command / recipe | `ConfigOption`, `ConfigKind`, `ConfigValue`, `Thread.options`; `SlashCommand`, `AgentEvent::Commands`; `Recipe`, `RECIPE_PREFIX` |
| Shell mode / shell output / title / goal | `agent_panel::shell`, `Entry::Shell`, `Host::run_user_command`; `ShellRun::pending`; `AgentEvent::TitleChanged`, `thread_custom_names`; `AgentGoal`, `Thread.goal` |
| Thread history / past conversations / matches / replay | `ThreadHistoryState`, `ThreadHistory`; `AgentSessionSummary`, `open_agent_session`; `Storage::search_thread_turns`, `TurnSearchHit`; `AgentEvent::HistoryReplayed`, `ReplayLog` |
| Handoff / separator / mycoder event / preamble | `continue_in_new_session`, `handoff_preamble`; `Entry::Notice`; `Entry::AutoPrompt`, `send_auto_prompt_to`; `set_prompt_context` |
| Previous conversation / usage / rate limits / stats | `thread_past_sessions`; `turn_usage`, `TurnTokenCounts`, `CostMeter`; `usage::RateLimits`, `UsageLimits`; `usage::UsageKey`, `Thread.usage_key`; `LimitWindow::{FiveHour,Weekly,Named,Minutes}`; `render_usage_stats`, `Storage::daily_usage` |
| Connection / template / format / key / handoff | `settings_core::ConnectionSetting`, `connections::Connection`, `connections::PRESETS`, `connections::Protocol`, `secrets::SecretStore`, `mycoder.connection.<id>`, `connections::Harness`, `ConnectionLaunch`, `ProviderRoute`, `StockKey`, `login_fingerprint`, `USER_ONLY_KEYS`, `ignored_project_keys` |
| Waiting for an answer / confirm quitting / AI full screen | `PanelEvent::QuestionWaiting`, `AttentionKind::Question`; `quit_guard`, `QuitConfirmState`, `confirm_quit`; `agent_full_screen`, `ToggleAgentFullScreen` |
| Jump to latest / system notifications / notification history | `render_jump_to_latest`; `system_notifications`, `post_agent_notification`; `inbox`, `InboxItem`, `ShowInbox` |
| System open / external links / preview / mycodercli | `open_with_default_app_local` (`.html`/`.pdf` → system handler); `crash::open_url` (http(s) → default browser); `rendered_markdown`, `ToggleRenderedMarkdown`; `cli_shim`, `mycoder cli` |
| Terminal / find / links / floating / editor tab / skills / CLI | `TerminalView`, `TerminalDock`, `terminal::Find`, `terminal_view::search`, `TerminalLink`, `OpenUrl`, `FloatingTerminal`, `TabContent::Terminal`, `NewTerminalTab`; `agent_skills`, `mycoder skills`, `fleet::TaskSelector`, `select_task`, `terminal_handle`, `allow_terminal_send` |
| Connectors / tool permission / MCP / discovery | `acp_client::connector`, `ConnectorSetting`, `chat.connectors`; `ConnectorToolLevel`; `acp_client::mcp`, `mcp_servers`; `mcp::discover`, `McpSource` |
| Search / file ops / conflicts / auto save | `ignored_files_local`, `FINDER_ACTION_SEARCH_IGNORED`, `SearchPanel::scope`, `open_folder_search`, `FileOperationHistory`, `UndoFileOperation`, `conflicts`, `render_conflict_bar`, `ResolveConflictOurs`, `AbortMergeOrRebase`, `auto_save`, `AutoSave` |

### Deprecated / forbidden terms

| Avoid | Use |
|---|---|
| `herd`, herd sidebar | Fleet sidebar / Threads list (`show_herd` is code-only) |
| supervisor, `coordinator` | Captain (`captain`) |
| cell, surface | Task card / side pane (cell is code-only) |
| `workbench`, `WorkColumn`, `WorkPane`, `WorkSurface`, arrangement | no such surface |
| control (center tab), `FleetCenterView` | Attention + Bridge |
| `＋ACP`, `＋Terminal`, `＋Worktree` | `＋ Task` |
| `"Claude"` as an agent label | `"Claude Code"` |
| model/effort/mode by display name | by value_id |
| `token_ledger`, quota (UI word) | `turn_usage`, Rate limits |
| Web tab, Design Mode, Web Inspector, HTML preview | removed — no in-app web rendering (system handler / default browser) |
| provider (UI word), reasoning depth | Agent / Connection, Effort |
