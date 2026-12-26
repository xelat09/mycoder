# UI-SPEC — current UI contract

This is the contract the implementation must satisfy. It is deliberately short: the live sources of truth are in code.

- Defaults, contexts and key precedence: `crates/keymap_core/src/keymap_core.rs` (the Linux map `DEFAULT_KEYMAP_JSON`, loaded as `default_keymap_json()`) and `crates/keymap_core/src/os_shortcuts.rs`.
- Color tokens and palettes: `crates/theme_core/src/theme_core.rs`.
- Setting names, defaults and merge rules: `crates/settings_core/src/settings_core.rs`; settings pages and layout: `crates/settings/src/`.
- Visible strings: `locales/en.toml` (the only bundled locale; every label goes through `t!`).
- User steps and commands: `docs/MANUAL.md`. Architecture and canonical terms: `docs/ARCHITECTURE.md` (§ Glossary). Fleet: `docs/FLEET.md`. Chat: `docs/CHAT.md`.

## 1. Design tokens

The theme interface is the token table below. A theme is one JSON of token overrides; missing keys inherit the base appearance. Syntax tokens use dotted keys such as `syntax.keyword`. Chat surface tokens (`chat_step_bg`, `chat_agent_bg`, `chat_user_bg`) are unset by default: tool rows, replies and prompts stay on `bg1` (prompts are flat text with a thread-color edge); setting a token fills that row's surface.

### Colors

| Token | Dark | Light | Use |
|---|---|---|---|
| `bg0` | `#16181e` | `#f0f1f4` | window chrome, docks |
| `bg1` | `#1b1e25` | `#ffffff` | editor and chat surface |
| `bg2` | `#232733` | `#ffffff` | cards, palettes, input boxes |
| `bg3` | `#2b3040` | `#e7eaf0` | hover, neutral selection surface |
| `fg0 / fg1 / fg2` | `#d7dae3 / #9aa1b2 / #646b7a` | `#333845 / #5c6370 / #9aa1b2` | primary, secondary, muted text and line numbers |
| `border` | `#262b36` | `#d8dce3` | all 1px rules |
| `ok / warn / err` | `#7bc96f / #e5c07b / #e06c75` | `#3e9d32 / #bf8803 / #e45649` | diagnostics and git |
| Syntax `kw / fn / type / str / num / cmt / mac / punct` | `#c678dd / #61afef / #e5c07b / #98c379 / #d19a66 / #5f6672 / #56b6c2 / #abb2bf` | `#a626a4 / #4078f2 / #c18401 / #50a14f / #986801 / #a3a6ae / #0184bc / #383a42` | highlighting; comments italic |

Theme-independent colors: editor selection `#7d9bd8` at 28%, folder icon `#7d9bd8` at 55% mixed with `bg3`, Claude tool bullet `#d97757`. Review surfaces use 12% of `ok`/`err` for added/removed lines.

### Typography and density

- Compact (default): list row 23px, padding 6, UI 12.5px, code 13px. Cozy: 27 / 9 / 13 / 13.5.
- Density changes list row heights only: Explorer, pickers, search results and Fleet rows.
- `ui_font_family` / `code_font_family` select UI and code fonts (empty = bundled IBM Plex Sans JP / Guguru Sans Code). `terminal_font_family` falls back to the code font.
- Fixed dimensions: rail 46, left dock 218, titlebar 32, tab row 34, breadcrumbs 26, statusbar 26, bottom dock 240 (drag 60–900), code gutter 46 minimum plus a 2.5px git/diff mark. The transcript is not width-capped: it follows the panel width.

### Themes

- User themes live in `themes/` next to `settings.json`.
- Theme selection: theme selector with live preview, Appearance chips, or `theme` in settings.json.
- Per-theme overrides are stored as `theme_overrides.<theme name>.<token>`.
- "Save as my theme" writes current colors as a new theme, clears overrides on the old theme and switches to it.

## 2. Identity and state

### Palettes and priority

- Project identity colors, both for auto-assignment and the picker, come from one constant, `theme_core::IDENTITY_PALETTE_HEXES`: `#ef4444, #22c55e, #3b82f6, #f97316, #a855f7` (the five cycling colors) plus `#06b6d4, #ec4899, #eab308, #14b8a6, #d946ef`.
- Thread colors cycle independently: `#61afef, #e5c07b, #c678dd`.
- A project color comes from `color` in `.mycoder/settings.json`, then the local color database, then an unused palette slot; it does not change with rail order, windows or restarts.
- Manual selection offers curated swatches or arbitrary hex; arbitrary hex is an escape hatch with no automatic contrast calculation.

### Where colors may appear

- Project color: 2px window frame, rail item border and active ring, active rail activity icon, pill/tab/tree selection bars, caret, faint tile outlines, palette selection surfaces, extension badges, current thread-list frame.
- Thread color: thread tab top line and dot, titlebar beacon, statusbar dot, token meter, thinking and user-message left edges, composer border, destination chip, send button.
- Shell mode: `#d97757` on the composer border, caret, `! shell` badge and the transcript's `!` line.
- Forbidden: gradient frames, colored selection surfaces, colored folder icons, colored terminal tabs, hue as an agent-status signal.

### Status surfaces

Agent status is carried by surfaces and lines, not hue:

- **Waiting for you**: `err` surface and top/left line, bold text, still.
- **Unread**: faint thread-color surface and thread-color line, bold, one light sweep on completion.
- **Working**: only the spinner in the status dot moves.
- **Read**: plain text, no added surface.

`err` is used only for Waiting for you; the only other status color is the faint Unread thread surface. A thread becomes "seen" when opened, or after a 0.7s dwell when reached by thread switching; Waiting for you clears only when answered. Unread is persisted; notification history is in-memory.

## 3. Layout contract

### Rail and titlebar

- The rail is always present; project items are 30×30 with a color border and an image, emoji or first-letter icon.
- The plus button opens Unified open (folders, files and recents).
- The rail context menu offers color, new window, copy path/branch, new Task from this Task, worktree details, remove and delete; destructive actions require confirmation.
- Bottom activity icons select threads / Explorer / Search / Git / Todo / Fleet / Chat / Terminal (each hideable through `rail` settings); only the displayed one uses the project color. The Search icon keeps the project color while the Search tab is the active tab.
- Clicking the rail moves focus there and plain Up/Down cycles projects; Escape returns to the work surface.
- A red circle counts things needing action; a white dot means unread.
- The titlebar holds the project chip (name and branch), the `Editor | Fleet | Chat` mode switch, running-thread beacons, a notification bell with the unread thread count, dock toggles and window controls. While the Git surface is open it also carries the section switcher (Changes / History / Branches / Worktrees / Stashes / Remotes, with counts), Fetch / Pull / Push, a ▾ menu (pull strategies, force push) and the Git layout toggles.
- The Git surface fills the main pane below the titlebar with no second toolbar: the list column (width 240–640, draggable) sits left of the detail pane (or docked below it at height 160–640, draggable). The composer spans the bottom: a 5px splitter above it (visible at rest; its drag follows the pointer at the window level) pins the message field's height (64–420, persisted per repository), the field auto-grows with its content between the pinned height and the cap, and the action row under it holds the Conventional-Commit prefix chips, the message-history and ✨ buttons and the Commit split-button.
- The titlebar carries an 8% tint of the project color; Chat is achromatic. The bell opens in-memory notification history, newest first, 100 items, with per-thread read/unread toggles.

### Statusbar

- Registration-based: branch, diagnostics icons with counts, terminal toggle, LSP, a center attention rollup, extension items, usage, cursor, encoding and language.
- The rollup reads `[n] Waiting for you · Unread n · Working n`, omits zero values and is clickable (same action as next to-check).
- Right-click toggles items through `statusbar_hidden`; notices (connection, approval, crash, update) cannot be hidden.
- Fleet adds the `Σ` token total; the usage chip shows rate-limit percentages and warning/error icons.

### Editor and Threads surface

- A permanent Threads tab sits first in the tab row, icon-only, with a "Threads" tooltip. It stays fixed while file tabs scroll. It has no label, close control, pin or drag.
- The Search tab is on-demand, one per project, transient (never saved in the window session), and closable like terminal tabs; `Ctrl+Shift+F` and the rail's Search icon open or focus it. Its toolbar holds the field with a clear ×, the scope chip, `Aa`, `.*`, hidden-files toggles and the `⇄` replace toggle; the summary line reports the live and final counts plus any cap or skipped-file notice. Results are rows of a virtualized list: a collapsible file header (chevron, name, dimmed directory, count, full-path tooltip) and one row per matching line with a right-aligned line number and a code-font excerpt of at most 200 characters around the first hit, every hit on the line highlighted; past 50 lines a file shows "+N more". With an empty query the area lists recent searches instead. The footer hints are generated from the keymap.
- Replace mode (`⇄`, not in static results) adds a second row with the replacement field and Preview, or Replace All and Cancel once a preview exists. Preview is disabled when results are capped or the file list was truncated, with a tooltip saying to narrow the search. Preview generation runs in the background ("Building replacement preview…"); the staged list then replaces the results in a virtualized list of uniform rows: a file header (name, dimmed directory, count, full-path tooltip), old → new affected-line pairs (line number, code font, removal color then arrow then insertion color), "+N more lines in this file" past 50 affected lines, and skipped files as relative path plus warning-colored reason; an empty preview shows "No replacements to apply". `PageUp` / `PageDown` / `Home` / `End` scroll the preview. Its footer hints switch to Enter to replace all and Escape to cancel preview. After applying, the summary line reports saved files, updated open buffers and replacements; a skipped-file block above the results lists up to eight relative paths with reasons and "+N more". Open editor buffers are updated in memory, left dirty and undoable as one step; unopened files are written to disk. Static results (references, diagnostics) use the same tab with a read-only title field and a button back to live search.
- Selecting it fills the entire main pane below the tab row; file tabs and the Threads surface are mutually exclusive.
- File tabs show dirty dot, name and close button; the active tab has a 2px project-color top line.
- A single click in Explorer opens a preview tab with an italic name, replaced by the next single click; editing, double-click, pinning or opening from a picker makes it normal.
- Opening a file from a picker, search or a tab switch reveals it in Explorer: its folders expand, the row is selected and scrolled into view, and keyboard focus stays in the editor.
- Double-clicking a file in Explorer opens it with the OS default app.
- Breadcrumbs show path and symbols; the editor shows line numbers, git bar, current-line shading, a project-color caret and diagnostic squiggles. The bracket pair around the caret gets a neutral `bg3` surface, and during a rectangular (column) selection every row of the box draws the normal selection surface with one caret per row.
- Soft wrap is a setting and an editor/composer toggle. Keyboard scrolling moves the viewport, not the caret; scrollbars auto-hide.
- There is no in-app web rendering: `.html` and `.pdf` files open with the system default app, and http(s) links (transcript, terminal, panels, Markdown preview) open in the default browser.

### Overlays

- Pickers share one input/list surface with IME-safe input, Up/Down selection and Enter confirm: file finder, command palette, project switcher, theme selector, thread history, shortcut sheet, branch/worktree menu, notifications and modals (About, usage statistics, clean-up, ports, resources).
- The quick-tools gallery (`Ctrl+.` / `Ctrl+'` — one binding pair, the wrench statusbar button, the "Tools: Quick tools" palette entry) is the only code-actions surface; the old caret-anchored `Ctrl+.` popup is gone. Its binding is global: it opens from any focus (editor, terminal, agent thread) and pressing it again closes the gallery. Everything lives on one centered, searchable card: LSP quickfixes (requested for the caret line at open time, merged in on top under "Code Actions" while a muted "Checking…" row holds Enter off until they land), the in-place Transform/LINES actions (selection or whole file, dispatched through `apply_local_action`), the ten copy-only tools and the Ask Agent rows — 22 static tiles in eight groups plus the dynamic LSP section, three columns of single-line tiles (badge mark + name; the selected tile's description shows in the footer next to the match count) with raised, bordered cards. Inapplicable groups drop out via the editor context captured at open: no editor tab or a read-only buffer hides Transform/Lines, a caret without a selection hides Transform only. The list scrolls (wheel, auto-hiding scrollbar) and `↑↓←→` tile navigation keeps the selection in view (rows of three, also Home/End); Enter runs the entry, Escape/backdrop/× close. The gallery takes focus like the poppers and returns it to the editor; with a selection open, the tool modal opens prefilled.
- Tool modals (Base64, URL, JWT, JSON, Regex, Timestamp) use the standard dim backdrop and card, a real IME-safe input and a read-only output; they never write to the buffer and close with Escape, an outside click or ×. The JWT modal is a live two-way editor with token.dev's restraint: no direction tabs, the token (and the key under it) on the left, editable HEADER / PAYLOAD plus derived DATES on the right, and a signature/expiry verdict in the footer. Editing either side updates the other; the card fits the viewport (panes shrink on short windows) and every pane scrolls internally.
- Overlays close with Escape or an outside click and return focus to the origin.
- The file finder can search ignored files when the first pass has no matches and offers file/folder creation rows in an empty project.

### Composer, transcript and work gutter

- Thread tabs carry status dots; the fused band never grows and overflow goes into an all-threads drawer.
- The transcript uses `⏺` tool steps with collapsed results, collapsed thinking, subagent steps folded under the parent and long user messages collapsed; an editable file's diff draws without repeating its path and carries a `Preview ↗` link on the step line. A question the agent asks is its own turn: interactive while it waits (choices with radio/checkbox markers, a free-text Other field, `↑↓`/Enter/Tab/Esc on the keyboard), a compact "? question ↳ answer" record afterwards. A message rail appears at three or more user messages, and "Jump to latest" appears while reading back.
- The composer shows the destination chip (dot plus branch/project), agent/mode/model/effort pills (unset pills show their own kind, dimmed), a placeholder while the draft is empty and a send button; attachments are chips in the work gutter's Context section. A 5px splitter above the input card (visible at rest; its drag follows the pointer at the window level) pins the input height (46–420 for the session), and the input auto-grows with its content between the pinned height and the cap.
- The 248px work gutter (auto-collapsed below 848px panel width) holds Todos / Queued / Goal / Threads / Context as headed sections; approval and sign-in cards stay above the composer, questions do not (they are transcript turns).
- A one-line live digest shows each thread's current state in drawer rows, gutter rows and tab tooltips.
- The composer notice stack gathers sign-in, usage, queued prompts, removed worktrees and handoff recaps above the input; the tab band's chip counts running, queued and waiting threads (zero counts are hidden).
- A checkpoint card under each turn lists changed files with per-file Keep/Undo, a whole-turn Keep/Undo and a Review diff; Undo is locked with a reason while another agent runs. Message hover actions are Retry, Edit and Fork, in a strip right of the row that never covers text (dimmed at rest, full on hover).
- Typing `/` at line start shows agent slash commands and repository recipes; typing `@` shows file candidates; `!` as the first character runs a shell command whose output attaches to the next send.
- Queued prompts can auto-send at turn end, be interrupted and sent, or be steered into the running turn.

### To check, auto-save, review

- The four human states are Waiting for you, Unread, Working and Read (see §2).
- Counts appear on the rail thread icon and the statusbar rollup; tabs never show numbers.
- Next to-check jumps through waiting items, then unread, across all workspaces including Chat.
- The left Threads column shows workspaces as frames with waiting/unread circles, rows ordered by the rail, Up/Down cycling and Enter focusing the thread input.
- `auto_save` is off by default; `focus_change` saves when leaving a tab or window, `after_delay` also saves after one second of inactivity.
- Unsaved, read-only, temporary and externally changed tabs are never auto-saved; mycoder's own settings files skip pause-based saves. Unsaved buffers survive a restart and are offered for restore.
- Review is one surface shared by the editor tab and a Fleet Task card: file tree, diff lines with 12% added/removed surfaces, folded unchanged spans, comparison base menu, "Viewed" marks and line notes.
- Notes persist, can be edited/resolved/deleted, and are sent to a chosen thread as one human message.
- Full Fleet layouts and Task lifecycle are in `docs/FLEET.md`; full Chat layouts are in `docs/CHAT.md`. Neither is duplicated here.

## 4. Key policy

- Bindings are JSON sections with context predicates in `crates/keymap_core/src/keymap_core.rs`.
- The Linux map (`DEFAULT_KEYMAP_JSON`) is the only source; the terminal passthrough is the only load-time adjustment.
- Control-character chords are cancelled only inside the Terminal context.
- gpui resolves a contextless binding at the depth of the deepest context and, at equal depth, the binding added later wins: the Terminal section is last, and scroll keys live in their surface contexts rather than globally.
- The in-app Shortcut Sheet shows the currently effective bindings (defaults overlaid with `keymap.json`) and is the user-facing source of truth; this document does not duplicate the binding list.

## 5. Settings and i18n

- Settings occupies the center surface, not a tab.
- Its navigation has five pages in order: **AI Agents**, **Connections**, **Connectors**, **Appearance**, **Behavior & editor**.
- "Connectors" is both the nav label and the page heading; MCP servers and their filters live on that page, while "MCP servers" remains a search term.
- A search field above the nav gathers matching rows from the row-based pages in place; list and card pages match by page name.
- The selected page is view memory only: closing and reopening Settings returns to the last page, a new window starts on AI Agents, and it is never written to `settings.json`.
- First launch is a normal editor: no wizard, agents off by default, and Settings opens from the rail ⚙ (or `Ctrl+,`).
- Settings rows write user `settings.json` or a project's `.mycoder/settings.json`. Connections, launch methods, permission defaults, shell settings and similar security-sensitive keys are read only from user settings.
- The Behavior & editor page's "AI helper commands" group holds a model field — the default agent's remembered model, the same memory the Chat composer's pill writes — and the raw-template JSON escape hatch beside it.
- Manual JSON edits propagate through a short poll; unreadable JSON is never overwritten.
- Right-clicking the statusbar edits `statusbar_hidden` the same way.
- Every visible label goes through `t!` from `locales/en.toml`. `en` is the only bundled locale and the UI is always English.
- Product terms use the canonical glossary in `docs/ARCHITECTURE.md` (§ Glossary).
