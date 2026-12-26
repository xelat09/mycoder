# mycoder User Manual

mycoder is a Linux (Wayland/X11) GPUI editor built for working with AI agents. It is built from source; the current version is the `version` field in `Cargo.toml`. Keys below are the effective defaults on this build, straight from `crates/keymap_core/src/keymap_core.rs` in Linux notation (`Ctrl`, `Alt`, `Shift`, and `Super` for the platform key). The in-app Shortcut Sheet (`Ctrl+K Ctrl+S`) and `crates/keymap_core` are authoritative if anything here disagrees. The Help menu contains Shortcut Sheet, Open Logs Folder and Report a Bug; there is no Help → Manual menu item.

## Contents

1. [Install & first launch](#1-install--first-launch)
2. [Screen tour](#2-screen-tour)
3. [Projects & files](#3-projects--files)
4. [Editing](#4-editing)
5. [Search](#5-search)
6. [Language features](#6-language-features)
7. [Git & terminal](#7-git--terminal)
8. [Agents](#8-agents)
9. [Fleet](#9-fleet)
10. [Chat](#10-chat)
11. [Settings & themes](#11-settings--themes)
12. [Troubleshooting](#12-troubleshooting)
13. [Key list](#13-key-list)
14. [CLI](#14-cli)

## 1. Install & first launch

### Build

```sh
git clone https://github.com/xelat09/mycoder.git && cd mycoder
cargo run -p mycoder          # toolchain pinned by rust-toolchain.toml
```

The first build compiles GPUI and takes a while. Wayland and X11 backends are both enabled; a pure console starts headless. Optional grammar packs (C++, Ruby, PHP, SQL, Elixir, Zig) are off by default; build with `--features lang-extra` for all of them.

### Linux limits

This build is Linux-only. There is no packaged build and no update path: install
by building from source, and rebuild to upgrade (the app never offers or
installs an update).

### Command-line command

- Install `mycodercli` from **Settings → AI Agents → Command line**, or run `mycoder install-cli`. It writes `~/.local/bin/mycodercli` (and prints a PATH hint when that directory is not on PATH). `mycoder uninstall-cli` removes a shim mycoder created.
- The shim passes `config`, `fleet`, `mcp`, `skills` and `terminal` straight through; everything else becomes `mycoder cli <args>`.
- `mycodercli .` opens a folder in the running mycoder (or launches it); `mycodercli file:42` jumps to a line; `mycodercli --diff a b` opens a read-only two-file diff tab.

### First launch

mycoder opens as a normal editor on first launch: no setup wizard, and AI agents are off by default. Turn on the agents you want in **Settings → AI Agents** (rail ⚙); the same page installs `mycodercli`, and **Settings → AI Agents** shows which agents are ready. With no file open, the center shows the welcome hints (open a project or file, start a new thread, open the command palette). New threads use the default agent — OpenCode (the preset) if it is ready, otherwise the first ready one. The small helpers (AI commit messages, inline edit, daily plan, thread titles) use the default agent with the model you picked for it in Chat — show/edit/clear it under **Settings → Behavior & editor › AI helper commands** (empty = the CLI's own default model) — and currently work with Claude Code, Codex and OpenCode.

### Where files live

| Purpose | Location |
|---|---|
| Settings, keymap, user themes | `~/.config/mycoder/settings.json`, `keymap.json`, `themes/` |
| Database, blobs, downloaded agents | `~/.local/share/mycoder/` |
| Logs, crash reports | `~/.local/state/mycoder/logs/`, `crashes/` |
| Chat conversations and artifacts | `~/Documents/mycoder/` |

`XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME` and `XDG_DOCUMENTS_DIR` override these locations.

## 2. Screen tour

- The rail is the narrow left column: open projects plus activity icons for threads / Explorer / Search / Git / Todo / Fleet / Chat / Terminal (each can be hidden in `rail` settings). Only the displayed view uses the project color. A red circle counts things needing action; a white dot means unread. Clicking the rail focuses it; Up/Down cycles projects and Escape returns to the work surface.
- The titlebar holds the project chip (name and branch), the `Editor | Fleet | Chat` switch, running-thread beacons, a bell, dock toggles and window controls. Click the name for the project switcher and the branch for the branch/worktree menu. The bell opens notification history (the latest 100 events for this window) with a count of unseen threads.
- The statusbar shows branch, diagnostics, a terminal button, and on the right usage and cursor/encoding/language. Its center rollup reads `[n] Waiting for you · Unread n · Working n`, omitting zero values; click it or press `Ctrl+Shift+U` for the next item. Right-click the statusbar to show or hide items.
- **Color means identity.** Project color runs through the window frame, rail, active tab, caret and selection bars; thread color through thread tabs, beacon, token meter, composer border and send button. Color never encodes state: Waiting for you has an error-colored surface and line, Unread a faint thread-color surface, Working a spinner, Read plain text.
- The Threads tab is a permanent icon-only tab at the far left of the tab row. It stays fixed while file tabs scroll, and has no close button and cannot be unpinned or dragged. Selecting it makes the Agent panel fill the main pane; selecting a file tab returns to the editor.

## 3. Projects & files

| What you want | How |
|---|---|
| Open a folder or file | Rail plus button (Unified open, including recents) |
| Switch project / worktree | `Ctrl+O`; the selected destination lights up on the rail |
| Nth project / previous / next | `Ctrl+1`…`Ctrl+9` / `Ctrl+Alt+Shift+Up` / `Ctrl+Alt+Shift+Down` |
| Cycle with the rail focused | Up / Down, repeated; Escape exits |
| New window | `Ctrl+Shift+N`, or `Ctrl+Enter` in the switcher |

Fleet Task worktrees are not on the rail, so project navigation skips them. Rail right-click: change color, new window, copy path or branch, New Task from this Task, Details, remove, and worktree deletion with confirmation.

- `Ctrl+P` finds files by fuzzy name; recently opened files rank first. If nothing matches, choose "Also search ignored files"; an empty project offers new file/folder creation rows. `Ctrl+Shift+P` runs commands by name, including opening an external editor or showing ports and processes.
- Explorer switches between tree / columns / icons at its bottom. Single-click opens a preview tab (italic name) replaced by the next single click; editing, double-click, pinning or a picker makes it normal. Double-clicking a file opens it with the OS default app. Opening a file from the picker, search, an agent link or a tab switch expands its folders, selects it and scrolls to it; focus stays in the editor.
- Right-click: Open, Open here as project, Open split, Find in folder, Stage, Discard changes, Reveal in file manager, Copy path, Rename, Move to trash; right-click blank space to create a file or folder. Dragging inside Explorer moves items; dragging in from a file manager copies them. Same-name destinations are refused.
- `Ctrl+Z` with Explorer focus undoes file operations one at a time; Escape returns to the editor. The ↻ button reloads the tree after an external tool or agent created files.

## 4. Editing

### Keys and movement

| Key | Action |
|---|---|
| `Ctrl+S` / `Ctrl+Z` / `Ctrl+Shift+Z` or `Ctrl+Y` | Save / undo / redo |
| `Ctrl+A`, `Ctrl+C/X/V` | Select all, copy, cut, paste |
| `Home` / `End`, `Ctrl+Home` / `Ctrl+End` | Line start/end, document start/end |
| `Ctrl+Left/Right` | Word movement; add Shift to select |
| `Ctrl+Backspace` / `Ctrl+Shift+Delete` | Delete word / delete to line end |
| `Ctrl+D`, `Ctrl+Alt+Up/Down` | Select next occurrence, add cursors |
| `Ctrl+Shift+Up/Down`, `Ctrl+Alt+Shift+Left/Right` | Rectangular (column) selection: widen the box per row; Escape or normal movement ends it. Copy/cut join the rows, paste spreads the clipboard lines across them |
| `Ctrl+Shift+\` | Jump to the matching bracket (both brackets get a subtle highlight) |
| `Alt+Up/Down`, `Shift+Alt+Up/Down` | Move / duplicate line |
| `Ctrl+Shift+K`, `Ctrl+/`, `Alt+Z` | Delete line, toggle comment, soft wrap |
| `Ctrl+G`, `Ctrl+Alt+C` | Go to line, copy `path:line` (Explorer focus: item path) |
| `Alt+Ctrl+K` | Quote selected lines into the Agent input box (nothing sent) |
| `Ctrl+\`, `Ctrl+W` / `Ctrl+Shift+T` | Split right, close / restore tab |
| `Ctrl+K Ctrl+W`, `Ctrl+K Shift+Enter` | Close all tabs, pin/unpin tab |

Enter is grammar-aware in code files: after a suite opener (`if x:`, `fn f() {`, `if x do`) it indents the body per the language's tree-sitter queries, Enter between an empty pair splits it over two lines (`foo(|)`), and Enter before a closing token or branch keyword (`}`, `else`, `end`) aligns that token with its opener instead of the body indentation. Languages without a grammar keep the plain-text heuristic (inherit the previous line, one level deeper after `{([:`). Dockerfile indents after a trailing `\`; Makefile lines keep their indentation (recipe tabs included).

Emacs-style `Ctrl+A/E/N/P/F/B` are not bound on this platform; use Home/End and the arrows.

### Scrolling

`PageUp` / `PageDown` scroll one page, `Ctrl+Up` / `Ctrl+Down` one line, `Ctrl+Alt+Home` / `Ctrl+Alt+End` to the viewport's top/bottom. The caret does not move; scrollbars auto-hide, and with soft wrap on there is no horizontal scrollbar. `Ctrl+Home` / `Ctrl+End` instead move the caret to the document's start/end.

### Preview tabs

`Ctrl+Shift+V` toggles rendered Markdown / CSV / TSV views; `Ctrl+K V` shows a Markdown preview beside the source. Typing `/` at a Markdown line start inserts headings, lists, code blocks and more; front matter becomes a property table and `[toc]` a table of contents. HTML and PDF files are not rendered in-app: opening one hands it to the system default app, and http(s) links anywhere in mycoder open in your default browser.

### Inline edit, auto-save, hot exit

Select code, press `Ctrl+I`, type an instruction and Enter; Enter applies the diff and Escape discards it. `Ctrl+I` in a terminal generates a command. Auto-save is off by default; focus-change saves when you leave a tab or window, after-delay also saves after one second of inactivity. Externally changed tabs and mycoder's own settings files are not auto-saved, and auto-save never formats. Unsaved buffers survive a restart and can be restored.

### Quick tools (`Ctrl+.` / `Ctrl+'`)

`Ctrl+.` or `Ctrl+'` opens the quick-tools gallery from any focus (editor, terminal or agent thread), with or without a language server or an editor tab. It holds the LSP code actions, the in-place case and line transforms, the copy-only tool modals and the Ask Agent rows. The full description is in §6 (Language features).

## 5. Search

| Key | Scope |
|---|---|
| `Ctrl+F` / `Ctrl+H` | This file / with replace (`Ctrl+Enter` replaces all) |
| `Ctrl+Shift+F` | Whole project; right-click a folder → Find in folder |
| `F3` / `Shift+F3` | Next / previous project-search result (in the file while `Ctrl+F` is open) |
| `Ctrl+F` in the Agent panel | Within the conversation |

Project search is a tab in the editor area, one per project: `Ctrl+Shift+F` or the rail's Search icon opens or focuses it, `Ctrl+W` closes it (query, results and selection are kept for the next open) and Escape returns to the tab you came from. A one-line selection in the editor seeds an empty query (at most 200 bytes), and reopening the tab lands on the match you opened last.

`Aa` toggles case sensitivity, `.*` regex, and the eye icon hidden files and folders (excluded by default, like ripgrep). Results stream in while you type, grouped per file under collapsible headers: `↑` `↓` move, `Enter` opens a match as a preview tab, `Ctrl+Enter` (or a row's right-click menu) opens it in the split pane on the right, `←` `→` collapse or expand a file, `PageUp` / `PageDown` / `Home` / `End` jump, and a file with more than 50 matching lines shows a "+N more" row. With an empty query the tab lists recent searches, remembered per project across restarts: `Enter` re-runs one and its × forgets it.

`⇄` in the toolbar opens the replace row. In literal mode the replacement is inserted verbatim; with `.*` on it is a regex template where `$1` / `${name}` expand capture groups and `$$` is a literal `$`. Preview (or `Enter` in the replacement field) builds a staged list on a background thread without changing any file: each file header, its affected lines as old → new (up to 50 lines per file, then a "+N more lines" row; every match is still replaced), and skipped files with their reason. Preview stays unavailable while results are capped or the file list was truncated, so a replacement cannot silently cover only part of the project — narrow the query first.

`Enter` or Replace All on the staged list applies it once; `Escape` or Cancel drops the preview. Unopened files are saved on disk. Open editor tabs are updated in memory and left dirty, as one undo step, never silently saved. A file is skipped and reported with its reason when it changed since the search or preview, is read-only in an open tab, is too large, cannot be read, has an unsupported encoding (binary, non-UTF-8, UTF-16 or a byte-order mark), or cannot be written. After applying, the summary reports saved files, updated open buffers and replacements; the skipped-file block lists up to eight files with reasons and the search refreshes.

In the `Ctrl+F` bar, `Aa` toggles case sensitivity and `.*` regex, Escape returns to the opening position and × closes at the current one. Project search's scope chip is removed with × or Backspace on an empty query.

`Shift+F12` (references) and the diagnostics list open in the same tab in a static mode: the title sits in a read-only field, and a button hands the field back to live search.

## 6. Language features

Language servers start automatically when installed (TypeScript uses `typescript-language-server`). Java uses Eclipse JDT LS: the first Java file downloads a pinned bundle unless `jdtls` is on `PATH` or `MYCODER_JDTLS` is set; Java 21+ and `JAVA_HOME` are honored. Workspace symbols open while indexing continues in the background.

`F12` / `Shift+F12` / `F2` = definition / references / rename; `Ctrl+.` / `Ctrl+'` / the wrench statusbar button open the centered quick-tools gallery — the one code-actions surface: a searchable, grouped tile grid (three columns) holding everything (LSP quickfixes requested for the caret and merged in when the server answers, the in-place uppercase/lowercase and line utilities applying to the selection or the whole file, the ten copy-only tools Base64/URL/JWT/JSON/Regex/Timestamp/UUID/JSON↔YAML↔TOML/Converters/Cron, and the Ask Agent rows); inapplicable groups drop out (read-only or no editor → no in-place groups, no selection → no Transform); the selected tile's description shows in the footer; Enter applies the fix, edits in place, opens the tool modal prefilled with the selection, or quotes into a thread; the same binding toggles the gallery closed; `Ctrl+Space` completion; `Ctrl+K Ctrl+I` hover; `Ctrl+Shift+O` / `Ctrl+T` file / workspace symbols; `F8` / `Shift+F8` diagnostics; `Alt+Shift+F` format (also `format_on_save`). Clicking diagnostic icons in the statusbar opens the diagnostics list.

The gallery's groups:

| Group | Tiles |
|---|---|
| Transform | `To UPPERCASE` / `To lowercase` — replaces every selection in place, one undo step; hidden when nothing is selected or the tab is read-only |
| Lines | `Sort Lines (Whole File) A→Z` / `Z→A` — strict byte order, line endings and the final newline preserved, one undo step. Plus `Dedupe Lines` (keeps the first of every run of equal lines), `Reverse Lines`, `Trim Trailing Whitespace`, `Remove Blank Lines` and `Number Lines` — these map the whole lines a selection touches, or the whole file with just a caret |
| Tools | Base64, URL, JWT, JSON, Regex, Timestamp, UUID, JSON↔YAML↔TOML, Converters and Cron modals |
| Ask Agent | `Explain selection` / `Write tests for selection` / `Refactor selection` — quotes the selected lines into the current thread's composer under a ready-made instruction; the composer gets focus, nothing is sent until you send it |

Every tool modal prefills the input with your selection (empty otherwise), recomputes as you type, and only hands text back through **Copy** — it never edits the file. `⇄` moves the result into the input for chained operations, and the direction is picked for you when the prefill already looks encoded (Base64, a JWT, `%XX` escapes). The JWT tool works like the jwt.io debugger in a single live view: edit the token on the left and the header/payload/dates decode; edit the header or payload on the right and the token re-encodes (and re-signs when a key is given); edit the key and the signature follows. There is no Decode/Encode switch. A `Bearer ` prefix is tolerated, each segment reports its own error, and no key is needed to decode. All twelve JOSE algorithms are supported: HS256/384/512 with an in-memory secret (optionally Base64, jwt.io's `b64` checkbox), RS/PS/ES/EdDSA with a pasted PEM key (public key verifies, private key signs). The signature and expiry verdicts sit in the footer. The Regex tool takes Rust `regex` syntax (`i`/`m`/`s`/`x` chips) and highlights matches in the test text. The Timestamp tool accepts 10/13/16/19-digit epochs, `YYYYMMDD` or a date and shows UTC, local, Unix s/ms, RFC 2822 and relative time; an empty input means now. The UUID generator makes v4 (random) or v7 (time-ordered) batches of 1/5/10 with a Generate button — no input pane. The JSON↔YAML↔TOML tool parses the input in any of the three formats (it tells you which it detected) and emits the chip-selected target; converting a format to itself normalizes it. The Converters modal packs three: number base (parse `0x`/`0b`/`0o`, show DEC/HEX/OCT/BIN), data size (byte counts ↔ `KiB`/`MB` and friends, IEC and SI) and color (`#rgb`/`#rrggbb[aa]` and `rgb()/rgba()` → HEX/RGB/RGBA/HSL). The Cron explainer parses 5-field expressions (names like `mon`, steps `*/5`, ranges, and `@daily` & co), says what the schedule means in plain English and lists the next five runs in local time.

Highlighting covers Rust, TypeScript/TSX, JavaScript, Python, Go, JSON, YAML, TOML, HTML, CSS, Markdown, Shell, C, Java, Dockerfile, Lua, Makefile, CMake, Protocol Buffers and GraphQL. C++, Ruby, PHP, SQL, Elixir and Zig are highlighted only in a build with `--features lang-extra` (their files still open without it).

## 7. Git & terminal

### Git

- `Ctrl+Shift+G` opens source control. Its views (Changes, History, Branches, Worktrees, Stashes, Remotes) switch in the titlebar (`Ctrl+1`–`Ctrl+6`); the titlebar also holds sync counters, Fetch / Pull / Push, a ▾ menu with pull strategies and force push, and the layout toggles. Changed files are colored in Explorer and the gutter; `F7` / `Shift+F7` move between hunks. Clicking a changed row opens a diff against HEAD; +/− stage or unstage. Type a commit message and press `Ctrl+Enter` (Enter inserts a newline). Repo hooks run for commit and push. The message field auto-grows while you type; drag the splitter on the composer's top edge to pin a taller field (persists per repository). The ✨ button generates a commit message with the default agent; its tooltip names the agent and the model that will run.
- The panel creates branches/worktrees and GitHub PRs (requires `gh`). Conflicts show a bar with Current / Incoming / Both / Next and a side-by-side Result field; `Ctrl+Enter` resolves a conflict.
- "Git: Review changes" opens one read-only surface with a file tree, folded unchanged spans, added/removed line surfaces and a comparison-base menu. Hover a line and click + (or press `c`) to add a note; `Ctrl+Enter` saves it. Notes persist and "Send ▾" delivers them as one message to a chosen thread.

### Terminal

- `Ctrl+J` toggles the bottom dock; drag its top edge to resize. `Ctrl+Shift+T/W` open/close tabs, `Ctrl+Shift+\` splits, double-click renames a tab, `Ctrl+Shift+F` finds in scrollback, `Ctrl+Shift+K` clears, and `Ctrl+Shift+C/V/A` copy/paste/select all.
- `Shift+Enter` inserts a newline for agent CLIs; Alt acts as Meta. `Ctrl+\`` floats a terminal over any screen; pressing again hides it without stopping the shell. Palette actions open terminals in the editor area.
- Plain `Ctrl` + letter goes to the shell/TUI, so use the Ctrl+Shift variants for mycoder commands. Quick commands from settings appear at ▶ in the tab row. Links to `file:line` open the editor.
- Terminal settings (`terminal_shell`, fonts, scrollback, cursor, colors) live in Settings → Behavior & editor or settings.json; "Import from Ghostty" copies font, size, cursor and colors.

## 8. Agents

### Starting a thread

`Ctrl+Shift+A` creates a thread with the default agent; write the request and press `Ctrl+Enter` (Enter inserts a newline, protecting IME confirmation). The composer's pills choose agent, permission mode, model and effort. You can change the agent **after** a conversation has started: choosing another opens a new thread and keeps the old one.

### Workbench layout

The thread tab/tools/token band is one row whose height never grows; overflow goes into the ☰ all-threads drawer, and a live digest gives one line per thread. A 248px work gutter holds Todos / Queued / Goal / Threads / Context (folding automatically in narrow panels); approval and sign-in cards stay above the composer. The token meter is always visible with a `/compact` chip.

### Composer completion and shell mode

- `/` at line start shows agent slash commands and `.mycoder/recipes/*.md`; `@` shows file candidates for that one message; files dragged in or added with + stay attached to every send.
- `!` as the first character runs a shell command in the thread's working directory: output appears in the transcript, consumes no tokens, attaches to the next request and can be removed from its pending chip. Escape stops the command first, then the turn. Output is capped at 30,000 characters.

### Queued prompts

Sending while a turn runs queues the prompt for the end of the turn. The Queued gutter shows the count; "Interrupt & send" sends immediately and "Steer now" injects it into the running turn.

### Approvals, questions and checkpoints

- An approval request shows what the agent wants to do before it runs: a summary, the command or arguments as text, and the folder it runs in. Control and bidirectional characters appear as `[U+202E]`-style markers, and risky-looking commands (`sudo`, `rm -rf`, `mkfs`, `dd of=`, `curl | sh`, `chmod 777 /`) get a red "check" alert — a heuristic, not a guarantee. Long bodies fold; "show N more lines" expands them.
- The approval card is keyboard-operable: Up/Down choose an option, Enter activates it, Escape rejects. The default selection is Reject.
- When the agent asks you to choose (AskUserQuestion-style), the question is its own turn in the transcript: a tinted row with your thread color, the question text, one choice row per option (radio for single choice, checkbox for several, with the option descriptions), and a free-text field for your own answer or a note on a pick. Submit sends the answer; Decline tells the agent you dismissed it. The row is keyboard-operable (`↑↓` walk, Enter select, Tab next, Esc declines — from the text field the first Esc returns to the row and keeps your text), and it never steals focus from a half-written prompt.
- A single-choice question with one field answers on the click; anything with several fields or a written note waits for Submit. After it is answered (or declined, or cancelled by the turn ending) the row collapses to a compact "? question ↳ answer" record that stays in the conversation, is restored with the thread and is included in copies and exports.
- Before every approved write, mycoder records a checkpoint. The ⟲ card under the turn lists the changed files: per file Keep or Undo, and for the whole turn Undo turn or Keep; Review shows the diff. Undo is locked while another agent runs in the project, and a file changed after the turn is flagged.
- Hovering a message shows Retry (on a failed last turn), Edit (loads the last prompt into the composer) and Fork (a new thread from that point). The buttons sit in a strip right of the row, so they never cover text.
- Notices above the composer gather sign-in, usage, queued prompts, removed worktrees and handoff recaps; the chip in the tab band counts running, queued and waiting threads (zero counts are hidden).

### Threads and history

- Double-click a thread tab to rename it; right-click for Rename / Continue in a new session / Close. `Ctrl+T` / `Ctrl+W` inside the Threads tab create/close threads; `Ctrl+Tab` / `Ctrl+Shift+Tab` or `Ctrl+Alt+Left/Right` switch them.
- `Ctrl+Shift+H` opens history: this project's threads, the agent's past CLI conversations, and full-text matches across all threads. Continue in a new session keeps the old conversation and attaches an excerpt to the next request.
- The transcript shows `⏺ tool(args)` and `⎿ result`, with long results, thinking and user messages collapsed; subagent steps fold under their parent, and an editable file shows its diff plus a `Preview ↗` link on the step line. A message rail appears at three or more of your messages and "Jump to latest" while reading back.

### To check and notifications

Waiting for you, Unread, Working and Read are the states to watch: Waiting for you is red and clears when you answer; Unread uses a faint thread-color surface and clears when viewed. The bell keeps notification history; toasts appear for completions and waits; OS notifications fire only when the window is not being viewed. Muting a thread stops its toasts.

The statusbar usage chip shows rate limits; its popover separates values by agent, location and auth setup, and "Usage: Open statistics" shows a 30-day table of turns, tokens and estimated cost.

### Integrations and idle agents

Settings → Connectors enables discovered MCP servers; Settings → AI Agents → Skills installs a SKILL.md entry point, and `mycodercli skills get --full` prints the generated command reference. Settings → Connections configures model-provider endpoints (a key a CLI needs comes from that CLI's own login or environment). Idle agents stop after 15 minutes in the editor and 10 minutes in Chat, resuming the conversation on the next send; `agent_prewarm` keeps pills populated and `agent_auto_name` names threads from the first exchange.

## 9. Fleet

Fleet runs agents in parallel on separate worktrees. Enter with `Ctrl+Shift+M` or the titlebar's Fleet segment.

- The sidebar lists Captain, Attention, Task rows and "+ Task"; the stage holds one to three Task cards. `Ctrl+N` creates a Task, `Ctrl+Shift+1/2/3` arranges cards, `Ctrl+Alt+G` toggles Formation, `Ctrl+0` focuses Captain, and `Ctrl+Shift+U` jumps to the next item needing action.
- A card's Next button moves it from running to review to integrate to cleanup; **integration always requires a human press**. `Ctrl+Shift+Backspace` or Delete in the sidebar opens cleanup. Captain proposes Task splits for approval.
- When a Task stops on a question, its Next button reads Answer (and the Attention card offers "Open to answer"): pressing it opens the question's thread and expands the pane — one stage column, bottom dock collapsed — so the question fits without scrolling. Both restore with one click (drag the dock back up, `⤢` for columns).
- Task setup uses `.mycoder/worktree-setup.sh` and `.worktreeinclude`. Full layouts and lifecycle: `docs/FLEET.md`.

## 10. Chat

Chat is for conversations not tied to a project. Press `Ctrl+Shift+J` or the titlebar's Chat segment; the window loses its project color. `Ctrl+N` starts a new chat. Dropped files and images are handed to the agent, and artifacts appear in a preview on the right with a permanent artifact band. Conversations live under `~/Documents/mycoder/`; the agent may write only in that chat's folder and files you hand it. The list can be searched; right-click pins, reveals, exports as Markdown, continues in a new session or deletes (files are kept by default). Full rules: `docs/CHAT.md`.

## 11. Settings & themes

Press `Ctrl+,` or choose Settings from the app menu. The left navigation has five pages: **AI Agents / Connections / Connectors / Appearance / Behavior & editor**. "Connectors" holds claude.ai connectors and MCP servers; "MCP servers" is a search term. The search field above the nav gathers matching settings from all pages. The selected page is view memory, not a setting: closing and reopening Settings returns to the last page you viewed, a new window starts on AI Agents, and nothing is written to `settings.json`.

User settings are `~/.config/mycoder/settings.json`; a project's `.mycoder/settings.json` can override appearance and behavior but never security-sensitive keys (connections, launch commands, MCP, permission defaults, shell settings, Chat settings, connectors). Hand edits propagate within about a second; invalid JSON is never overwritten. The palette's "Settings: Open settings.json" opens the file.

**Text zoom:** `Ctrl+Alt+=` / `Ctrl+Alt+-` raise or lower the text sizes (editor, AI conversation, AI replies and terminal) in 1px steps, clamped to 8–32px; `Ctrl+Alt+0` restores the defaults. The values are written to `settings.json`, so they survive a restart. Only text scales: layout spacing (rail and dock widths, row heights, padding) is defined in pixels and stays fixed. Inside a terminal, its own `Ctrl+=` / `Ctrl+-` / `Ctrl+0` zoom wins. `Ctrl+0` (Fleet: Captain, §9) and `Ctrl+-` (Go: Back) keep their existing meaning.

| Key | Default | Meaning |
|---|---|---|
| `theme`, `theme_overrides`, `density` | `mycoder-dark`, `{}`, `compact` | Theme, per-theme color overrides, row spacing (`compact` / `cozy`) |
| `font_size`, `tab_size`, `agent_user_font_size`, `agent_font_size` | `13`, `4`, `15`, `13` | Editor font size, tab width, AI message and reply font sizes |
| `ui_font_family`, `code_font_family` | empty | Font names (empty = bundled fonts) |
| `soft_wrap`, `format_on_save`, `preview_tabs` | `false`, `false`, `true` | Wrapping, format on save, preview tabs |
| `auto_save` | `off` | `off` / `focus_change` / `after_delay` |
| `submit_on_enter` | `false` | Enter sends in the composer (default: `Ctrl+Enter` sends, Enter inserts a newline) |
| `agent_auto_name`, `agent_prewarm` | `true` | Auto-name threads, prewarm agent sessions |
| `system_notifications` | `true` | OS notifications when the window is not being viewed |
| `update_check`, `reduce_motion`, `tier2_summaries` | `true`, `false`, `true` | Automatic AI-agent list refresh, still animations, Fleet one-line summaries |
| `default_agent`, `enabled_agents`, `agent_permission_default` | empty, `[]`, `default` | Default agent, agents in use, `bypass` starts in a no-ask mode where available |
| `agent_config_defaults` | `{}` | Remembered model / effort / mode per agent (the remembered model is also what AI helper tasks run with) |
| `agent_servers`, `connections`, `agent_connections` | `{}` | Launch overrides, provider connections, connection per agent |
| `oneshot_templates`, `commit_message_prompt` | `{}`, empty | Helper-task command templates, AI commit-message instruction |
| `mcp_servers`, `connectors` | `{}` | MCP servers, claude.ai connector settings |
| `claude_ai_connectors` | `true` | Load a Claude account's connectors into Claude threads |
| `confirm_worktree_delete`, `confirm_quit` | `true`, `running` | Worktree-delete dialog, quit confirmation |
| `rail` | all `true` | Rail icons: `explorer`, `search`, `git`, `terminal`, `todos`, `threads`, `fleet`, `chat` |
| `statusbar_hidden` | `[]` | Items hidden by statusbar right-click |
| `terminal_font_size`, `terminal_font_family`, `terminal_scrollback`, `terminal_cursor`, `terminal_color_scheme` | `12.5`, empty, `10000`, `block`, empty | Terminal font, scrollback, cursor and color scheme |
| `terminal_shell`, `terminal_shell_args`, `quick_commands` | empty | Shell, its arguments, ▶ commands |
| `terminal_float_opacity`, `terminal_float_auto_hide`, `terminal_float_geometry` | `1.0`, `false`, `null` | Floating terminal opacity, auto-hide, remembered geometry |
| `allow_terminal_send` | `false` | Permit `mycodercli terminal send` |
| `agent_idle_stop_minutes`, `chat.idle_stop_minutes` | `15`, `10` | Idle agent shutdown (`0` = never) |
| `chat.directory`, `chat.instructions`, `chat.connectors`, `chat.permission_mode`, `chat.agent` | empty, empty, `false`, empty, empty | Chat folder, extra instructions, claude.ai connectors, starting permission mode, last AI |
| `work_tabs_position`, `captain_agent` | `top`, unset | Work pane position, Captain appointment |

`Ctrl+K Ctrl+T` opens the theme selector with live preview. Bundled themes: mycoder Dark/Light, Solarized Dark/Light, Gruvbox Dark, Catppuccin Mocha, High Contrast Dark. Custom themes are JSON token overrides in `~/.config/mycoder/themes/`; "Change individual colors" writes `theme_overrides`, and "Save as my theme" creates a theme from current colors. Chat surface colors are optional theme tokens. The UI is English only.

## 12. Troubleshooting

| Symptom | What to do |
|---|---|
| An AI thread won't start | Install, log in to and enable the agent CLI in Settings → AI Agents |
| Model pill stays `—` | Still connecting; wait for the model list |
| "Session ended" / "The agent exited" | Press Resume or send again; the conversation is resumed when supported |
| "Exited right after starting" card | Read its stderr line, fix the cause, press Resume; the text is not saved |
| Agent files aren't visible | Click ↻ at the Explorer's top right |
| Keys don't work | Press Escape if the rail has focus; inside a terminal use Ctrl+Shift variants |
| Settings won't save | Fix the JSON error in the toast; invalid settings are never overwritten |
| OS notifications don't appear | They fire only when the window is not being viewed; check `system_notifications` |
| Report a problem | Help → Report a Bug |

Logs are in `~/.local/state/mycoder/logs/` and crash reports in `~/.local/state/mycoder/crashes/` (also via Help → Open Logs Folder). mycoder sends no telemetry; its automatic network activity is the ACP registry refresh, controlled by `update_check` in **Settings → Behavior & editor** (there is no update path on Linux, so nothing is ever downloaded or installed).

## 13. Key list

These are the effective Linux-build defaults. The in-app Shortcut Sheet (`Ctrl+K Ctrl+S`) is authoritative; bindings can be changed there or in `~/.config/mycoder/keymap.json`. Emacs-style `Ctrl+A/E/N/P/F/B` are not bound. Two-stroke chords are written with spaces.

### Global

| Key | Action |
|---|---|
| `Ctrl+P` / `Ctrl+Shift+P` | File finder / command palette |
| `Ctrl+.` | Quick tools & code actions (works in any focus; press again to close) |
| `Ctrl+K Ctrl+S` / `Ctrl+,` | Shortcut sheet / Settings |
| `Ctrl+O`, `Ctrl+1`…`Ctrl+9` | Project switcher, nth rail project |
| `Ctrl+Alt+Shift+Up/Down` | Previous / next project |
| `Ctrl+Shift+N` | New window |
| `Ctrl+F` / `Ctrl+H` / `Ctrl+Shift+F` | Find / replace / project search |
| `Ctrl+J` / `Ctrl+\`` | Terminal dock / floating terminal |
| `Ctrl+Shift+G` | Source control |
| `Ctrl+Shift+A` / `Ctrl+Shift+H` | New thread / thread history |
| `Ctrl+Shift+Enter`, `Ctrl+Shift+M` / `Ctrl+Shift+J` | AI full screen, Fleet / Chat |
| `Ctrl+I` | Inline edit |
| `Ctrl+Alt+C` | Copy path with line |
| `Ctrl+K Ctrl+T` / `Ctrl+K Ctrl+C` | Theme / project color |
| `Ctrl+Alt+=` / `Ctrl+Alt+-` / `Ctrl+Alt+0` | Text zoom in / out / reset (layout does not scale) |
| `Alt+F4` | Quit |

### Editor

| Key | Action |
|---|---|
| `Ctrl+S`, `Ctrl+Z`, `Ctrl+Shift+Z` / `Ctrl+Y` | Save, undo, redo |
| `Ctrl+A/C/X/V` | Select all, copy, cut, paste |
| `Home`/`End`, `Ctrl+Home`/`Ctrl+End` | Line / document ends |
| `Ctrl+Left/Right` | Word movement; add Shift to select |
| `Ctrl+Backspace` / `Ctrl+Shift+Delete` | Delete word / delete to line end |
| `Ctrl+D`, `Ctrl+Alt+Up/Down` | Select next, add cursors |
| `Ctrl+Shift+Up/Down`, `Ctrl+Alt+Shift+Left/Right`, `Ctrl+Shift+\` | Column selection, matching bracket |
| `Alt+Z` | Soft wrap |
| `Ctrl+G`, `Ctrl+Shift+V`, `Ctrl+K V` | Go to line, preview, side preview |
| `F12`/`Shift+F12`/`F2` | Definition / references / rename |
| `Ctrl+Space`, `Ctrl+K Ctrl+I` | Completion, hover |
| `Ctrl+T` / `Ctrl+Shift+O` | Workspace / file symbols |
| `F8` / `F7` | Next diagnostic / next hunk |
| `PageUp`/`PageDown`, `Ctrl+Up`/`Ctrl+Down`, `Ctrl+Alt+Home`/`Ctrl+Alt+End` | Scrolling |

Explorer (focused): `Ctrl+Z` undo file operation, Escape closes a menu or returns to the editor. Threads tab: `Ctrl+T` new thread, `Ctrl+W` close thread, `Ctrl+F` search transcript. Terminal: `Ctrl+Shift+C/V/A` copy/paste/select all, `Ctrl+Shift+F` find, `Ctrl+Shift+K` clear, `Ctrl+Shift+T/W` new/close tab, `Ctrl+Shift+\` split, `Ctrl+Alt+Shift+\` split down, `Ctrl+=`/`Ctrl+-`/`Ctrl+0` zoom, `Shift+PageUp/Down` scrollback, `Shift+Enter` newline. Fleet: `Ctrl+N` new Task, `Ctrl+0` Captain, `Ctrl+Shift+1/2/3` cards, `Ctrl+Alt+G` Formation, `Ctrl+Shift+Backspace` or Delete cleanup.

## 14. CLI

`mycodercli` is the shim that talks to a running GUI (or starts one). Commands print errors to stderr and exit 1 on failure. The generated, always-current reference is `mycodercli skills get --full`.

| Command | Action |
|---|---|
| `mycoder [path...]` | Launch GUI, or hand paths to a running instance |
| `mycoder cli [<path>[:<line>[:<column>]]]...` | Open paths; no argument brings the GUI forward |
| `mycoder cli --diff <left> <right>` | Open a read-only diff tab |
| `mycoder install-cli` / `uninstall-cli` | Install / remove the shim |
| `mycoder config list` / `get <key>` / `set <key> <value>` | Read or write settings.json |
| `mycoder mcp [--captain] [root]` | Start the MCP stdio server |
| `mycoder skills get [--full]` | Print the agent-facing command reference |
| `mycoder skills install [--agent claude\|codex\|all] [--project <dir>] [--force]` | Install an entry-point SKILL.md |
| `mycoder skills list [--project <dir>]` | List discovered skills |
| `mycoder fleet create [root] [title]` / `list [root]` | Create a Task / list Tasks (JSON) |
| `mycoder fleet status <task> <phase> [summary]` / `wait <task> <phase\|activity> [seconds]` | Advance or wait for a phase |
| `mycoder fleet depend <task> <deps...>` / `wait-deps <task> <phase> [seconds]` | Declare and wait on dependencies |
| `mycoder fleet review <task> [root]` / `integrate <task> [root]` | Conflict Radar / human-only integration |
| `mycoder fleet spawn-agent <task> [agent] [prompt...]` / `send <task> <message...>` | Start an agent / follow up (needs GUI) |
| `mycoder fleet digest <task>` / `events [since-id]` | Task summary / ledger events |
| `mycoder terminal list [task]` / `read <terminal> [lines]` | List handles / print screen and scrollback |
| `mycoder terminal send <terminal> [--enter] <text...>` | Type into a terminal (needs `allow_terminal_send`) |
| `mycoder terminal wait <terminal> [idle-seconds] [timeout-seconds]` | Wait for output to go idle |

There is no `terminal kill` subcommand; stop commands in the terminal UI. `<task>` accepts an id, `branch:task/name`, `name:Title` or `active`; `<terminal>` is a handle from `list` or `active`. Handles change when mycoder restarts.
