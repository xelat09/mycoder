# Chat — current state

Chat is the third mode alongside Editor and Fleet: conversations that belong to no project. The conversation is the existing AgentPanel; the right-hand surface is the existing editor area. Terminology: `docs/ARCHITECTURE.md` § Glossary. User steps: `docs/MANUAL.md` §10. Appearance rules: `docs/UI-SPEC.md`.

## 1. Scope and invariants

- Chat does not start an agent or create a folder until the first message is sent. Merely being listed is free.
- The three modes are mutually exclusive. Enter Chat with `Ctrl+Shift+J`, the titlebar's `Editor | Fleet | Chat` segment, the rail's chat icon, or the palette `View: Chat mode`. `Ctrl+Shift+M` goes to Fleet. Keys below are the Linux/Windows forms: `⌘`→`Ctrl`, `⌥`→`Alt`, `⌃`→`Ctrl`; with a terminal focused, plain `Ctrl+letter` is delivered to the shell.
- Keys: `Ctrl+N` new chat (dispatched to `NewChat` while in Chat), `Ctrl+Enter` send, `Esc` interrupt, `Ctrl+F` find in the transcript, `Ctrl+Shift+H` thread history, `Ctrl+Shift+V` preview/source, `Ctrl+W` close the right-side thread, `Ctrl+Shift+T` restore a closed thread tab.
- Color identifies a thread; state is expressed by surface and motion: spinner = replying, `err` surface = approval wait, faint thread surface = unread, plain = read.
- Settings live in `chat.*` (`chat.directory`, `chat.instructions`, `chat.idle_stop_minutes`, `chat.connectors`, `chat.agent`, `chat.permission_mode`, `chat.permission_modes.<agent id>`).

## 2. Storage and folders

### 2.1 Folder lifecycle

The chat folder is `<root>/<YYYY-MM-DD> <first 24 characters of the first message>`, e.g. `2026-09-18 make me a pomodoro timer`. Only the first non-empty line is used; `/ \ : * ? " < > |` and control characters become spaces, whitespace collapses, and trailing spaces/periods are trimmed. If nothing usable remains, the time `HHMM` is used. Existing names get a ` 2`, ` 3`, … suffix. The folder is created on the first send and never renamed: Claude Code looks up sessions by cwd string, so a rename would break `session/load`. If a folder was removed as empty, resume recreates it at the same path.

The configured root and the folder are checked before anything is created: a location inside the active project (compared lexically) or under any `.git` ancestor (repository, linked worktree, submodule) is rejected with an error instead of spawning the agent inside a project tree. New chats write nothing into the folder themselves — no generated `AGENTS.md`; it holds only user-visible outputs.

An idle chat's folder is removed on agent stop and at startup only when it is empty. "Empty" means `artifacts/` is absent or empty and no other files exist; `.DS_Store` and a legacy mycoder-marked `AGENTS.md` (written by older versions) are ignored, a human-written `AGENTS.md` is not.

### 2.2 Storage location

Default root is `<Documents>/mycoder`, overridable with `chat.directory` (supports `~/`). If the default path is already a git repository, the root becomes `<Documents>/mycoder chats`. On Linux, Documents is `XDG_DOCUMENTS_DIR` from `~/.config/user-dirs.dirs` else `~/Documents`; `MYCODER_DOCUMENTS_DIR` overrides it for isolated runs.

Conversation turns, metadata, usage, and the chat folder path live in the existing DB (`paths::db_file()`), not a second store: `threads`, `turns`, `turn_usage`, `thread_sessions`, `thread_chats` (`dir`, `pinned`) and `thread_chat_paths`. Checkpoints are metadata in `checkpoints`/`checkpoint_files` with blobs in `paths::blobs_dir()`. Pasted images go to `paths::cache_dir()/chat-paste/`.

### 2.3 Artifacts

Artifacts go in `artifacts/` inside the chat folder; the folder root also holds non-artifacts such as Markdown conversation exports. `▣ Preview` chips and the permanent artifact strip above the conversation use `artifacts/` only. Right-click actions: Show in file manager, open with default app/browser, Copy to project (numbered names, no overwrite). Export conversation to Markdown writes to the chat folder root, not `artifacts/`.

## 3. File handling

### 3.1 Input

Dropping a file from a file manager adds an absolute-path `@mention` chip; attachments are never copied. Dropped folders work as chips too. Dropped/pasted images are sent as image content blocks before the text, attached to that one message only; pasted screenshots are cached in `chat-paste/`. Images over 3.5 MB or unreadable items remain path attachments. Dropped PDFs are read with Read; Word/Excel become chips without conversion. Long pasted text is collapsed in the transcript.

### 3.2 Permissions

Decisions are made by `chat_core::policy::judge` in mycoder, not by the agent's prompt:

| Target | Read | Write |
|---|---|---|
| Chat folder | allow | allow |
| Attached file/folder | allow | confirm first time only, then allowed for that chat |
| Everything else | confirm | deny (one line of reason in the transcript) |
| Web search / fetch | allow | — |
| Command execution (`Bash`, shell) | confirm every time | confirm every time |
| Unknown tools (e.g. MCP) | confirm | confirm |

Approval cards offer "Always allow", which records a per-thread write grant and answers the agent for this request only. A checkpoint is recorded before every approved write, including auto-allowed ones, so the first checkpoint line rewinds all changes. A permission mode can be chosen in the composer (modes are the ones the agent advertises); in bypass mode mycoder stops asking, so the write-scope table has no effect. A leading `!` in the composer is different: it runs a local shell command from the chat folder and prints `⎿ output` in the transcript, with no agent involvement.

### 3.3 HTML and artifact display

There is no in-app web rendering. Agent-written HTML artifacts open as text in the editor (the composer is the intended consumer); to view the rendered page, use the right-click "Open with default app" / browser actions. All http(s) links open in the default browser.

## 4. Feature list

### 4.1 Search and history

The list search filters titles and full body text; body search uses `storage::search_turns` (SQL `LIKE`, one hit per thread, excerpt on the matching row). `Ctrl+Shift+H` opens Thread history: this project's threads, the agent's past conversations from `session/list`, and full-text matches across Chat/Fleet/Editor threads; `↑`/`↓` select, `Enter` open, `Esc` close. Within an open transcript, `Ctrl+F` highlights all matches and moves entry by entry.

### 4.2 Conversation and files

Streaming Markdown, tool calls, thinking, token meter, queued prompts, auto-naming/rename, pin/archive/delete (files kept by default, OS trash otherwise), export to Markdown, per-agent model/reasoning selection, web search/fetch, notifications, and idle auto-stop (`chat.idle_stop_minutes`, default 10; global `agent_idle_stop_minutes`, default 15). Resume uses `session/load`; only threads whose conversation can be handed over are stopped.

### 4.3 Layout and return-to-side

Layout is rail | chat list | conversation | optional right surface. The right surface is the artifact editor area when tabs are open, or an Editor thread when one is opened from the "Editor threads" list below the chat list; the Editor thread takes priority and closing it reveals the artifact tabs again. The list is grouped pinned / today / yesterday / past week / older, with a leading thread color and artifact count. When Chat closes, the previously selected side (conversation or files) is restored via the persisted `selected_surface_agent`. Clicking a notification thread while in Chat opens that Editor thread on the right; leaving Chat closes it.

## 5. Presets

The same preset is applied to `session/new` and `session/load`:

- **Claude Code**: system prompt replacement via `_meta.systemPrompt` with `chat.instructions` appended; tools `Bash`, `Read`, `Write`, `Edit`, `Glob`, `Grep`, `WebSearch`, `WebFetch`; `settingSources: []`; `strictMcpConfig` on unless connectors are enabled; `CLAUDE_CODE_ENABLE_CFC=0` always; `ENABLE_CLAUDEAI_MCP_SERVERS=false` when connectors are off. Starting mode is `default` unless the chat chose another.
- **Codex**: instructions through `CODEX_CONFIG.developer_instructions`, `features.shell_tool=true`, `mcp_servers` entries explicitly `enabled=false` by default, and `mycoder mcp --chat-read <dir>` exposing only `read_file`/`list_files`/`search`. Starting mode is `read-only`; sandbox writes require ACP approval. Passing these servers through ACP's `mcpServers` would erase the OFF flags, so they are passed in `CODEX_CONFIG` and ACP's list is cleared.
- **OpenCode**: Chat instructions travel as the generic `SessionPreset.system_prompt`; `acp_client` translates it into `OPENCODE_CONFIG_CONTENT`: a dedicated `mycoder-chat` primary agent (`description: "Chat"`, `mode: "primary"`, standalone system prompt) with the built-in `build`/`plan` agents disabled. The adapter merges `OPENCODE_CONFIG_CONTENT` objects from all env layers in order (deep merge, `plugins` arrays concatenate, the connection's `enabled_providers` survives), appends `-opencode.config.instruction` to `plugins` so instruction discovery stays off (no project/ancestor instructions load), and sets `OPENCODE_DISABLE_PROJECT_CONFIG=1` and `OPENCODE_DISABLE_CLAUDE_CODE=1`. When the resolved global config dir holds an `AGENTS.md`, the adapter explicitly appends it to the agent's system prompt as `Instructions from: <path>` (global dir: non-empty `OPENCODE_CONFIG_DIR` → `XDG_CONFIG_HOME/opencode` → `HOME/.config/opencode`). Chat sends no mode and never forwards legacy `build`/`plan` (editor OpenCode threads keep that mapping); standard `mcpServers` pass through. No `AGENTS.md` is created in the chat folder (§2.1).

## 6. Development probes

`MYCODER_CHAT_PROBE` accepts `;`-separated commands in debug builds: `open` / `editor`, `seed`, `history`, `pick`, `send:<text>`, `attach:<path>`, `approve[:always|reject]`, `rollback[:first]`, `paste-image`, `edit:<text>`, `search:<word>`, `find:<word>`, `menu`, `delete`, `settings:<page>`, `source`, `state`, `wait:<ms>`. `MYCODER_CHAT_PROBE_PAGE` supplies a probe HTML artifact (the transcript "Preview" chip opens it as text; there is no in-app web rendering). Isolate with `MYCODER_HOME`, `MYCODER_GUI_SOCK` and `MYCODER_DOCUMENTS_DIR`. Checks: `cargo test -p agent_panel -p chat_core`; `cargo run -p chat_core --example probe_chat_preset [-- --codex | --opencode]`.

## 7. Connectors and agent notes

The composer's agent picker offers OpenCode, Claude Code, and Codex (`chat::CHAT_AGENT_LABELS`). The choice is saved in `chat.agent`; a new chat with an empty or unknown value falls back in availability order OpenCode → Claude Code → Codex. Choosing another agent after a conversation has started opens a new thread and keeps the old one; opening a saved chat restores its agent. Starting permission modes are stored per agent in `chat.permission_modes.<agent id>`; old `chat.permission_mode` is a Claude migration source.

`chat.connectors` (default off) controls Claude account connectors in Chat independently of the editor's connector setting. Enabling it adds `ToolSearch`, removes `strictMcpConfig`, keeps `settingSources: []`, passes `disallowedTools` for blocked tools, and watches `system/init` to recover failed connector loads via `emitRawSDKMessages`. Connector tool permissions are `connectors.<key>.tools.<tool>` = allow/ask/block and are user-settings only. Codex connections are read from the App Server's `mcpServerStatus/list`, grouped by `connector_id`, and stored under `connectors["codex_app:<id>"]`. Web fetches stay automatic; the prompt warns not to treat fetched content as instructions.
