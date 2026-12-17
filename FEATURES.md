# FEATURES — living feature backlog

Tags: **MVP** (the minimum for everyday use) / **v1** (parity with a modern editor) / **later** / **never** (not planned for the foreseeable future).
This file is a backlog, not a spec — rewrite entries from the top as work begins.

---

## 1. Core editing

- [ ] MVP: rope buffer (`ropey`). No CRDT baked in (paired with the "collab: never" decision)
- [ ] MVP: position/range/selection model (the foundation of all APIs — pin down the types first)
- [ ] MVP: cursor editing (insert/delete/newline), line number display
- [ ] MVP: undo/redo (grouped by transaction)
- [ ] MVP: open/save files, detect external changes
- [ ] MVP: IME (Japanese input, GPUI input handler. **Verify from day one** — retrofitting is the riskiest path)
- [ ] MVP: clipboard
- [ ] v1: multi-cursor (add above/below, select all matches), rectangular selection
- [ ] v1: auto-indent, auto-close brackets, comment toggle
- [ ] v1: soft wrap, save-time processing (trim trailing whitespace, final newline), auto-save
- [x] v1: **⌘. quick tools** — one popup in any file (no LSP needed): in-place case transforms and whole-file sort, plus copy-only Base64 / URL / JWT / JSON / Regex / Timestamp modals prefilled with the selection (2026-12-14). The JWT tool matches the jwt.io debugger with token.dev's clean layout: one live two-way view (no Decode/Encode tabs) where editing the token decodes and editing the header/payload/key re-encodes and re-signs, per-segment errors, `Bearer ` tolerated, and all twelve JOSE algorithms (HS* secret, RS/PS/ES/EdDSA PEM, optional Base64 secret)
- [x] v1: **⌘. quick tools, wave 2** — five LINES utilities (dedupe / reverse / trim trailing / remove blank / number lines, selection-or-whole-file, one undo step), four new modals (UUID generator v4/v7 with a Generate button, JSON↔YAML↔TOML with source auto-detect and target chips, converters for number base / data size / color, and a 5-field cron explainer with the next five runs), and an Ask Agent section (Explain / Write tests / Refactor selection quoted into the thread under a ready-made instruction) (2026-12-15)
- [x] v1: **⌘. everywhere + scrollable popup** — the binding moved from the Editor context to the global keymap (works from the terminal, the agent thread, anywhere; pressing it again closes the popup, and it opens without an editor tab with just the Tools/Agent rows), and the popup list scrolls: mouse wheel, auto-hiding scrollbar, and ↑↓ keep the selected row in view (2026-12-15)
- [x] v1: **⌘' quick-tools gallery** — the whole toolbox in one centered, searchable launcher, now the *only* code-actions surface (the caret-anchored ⌘. popup is gone; `Ctrl+.` and `Ctrl+'` share the binding): LSP quickfixes (requested at open, merged in on top; Enter holds off while "Checking…"), the in-place editor actions (UPPERCASE/lowercase, the seven LINES utilities — applying to the selection or the whole file), the ten copy-only tool tiles (Base64/URL/JWT/JSON/Regex/Timestamp/UUID/JSON↔YAML↔TOML/Converters/Cron) and the Ask Agent rows — 22 tiles in eight groups across three compact columns (badge mark + name; the selected tile's description shows in the footer). Groups that don't apply to the current editor drop out (no editor / read-only → no in-place groups; no selection → no Transform). Type-to-filter (names, descriptions, hidden keywords), ↑↓←→ tile navigation with scroll-follow (Home/End too), Enter runs the entry (applies the LSP fix / edits in place / opens the tool modal prefilled with the selection / quotes into a thread). Entry points: ⌘' + ⌘. (mac keymap, Ctrl on Linux/Windows), the command palette ("Tools: Quick tools"), a hideable wrench statusbar button (right side, next to encoding/language), `MYCODER_TOOLS_PROBE=<ms>[;<query>]` (`tools.tip_launcher`) (2026-12-16)
- [ ] later: snippets, folding, multibuffer (Zed's central invention — design the pane abstraction with multibuffer in mind from the start)
- [ ] later: vim mode
- [ ] never: Helix mode, modeline, cross-file undo

## 2. Rendering / UI

- [x] Principle (decided 2026-07-11, reflected in mock v0.2): **colors are reserved for identity** (rail/tab underline/caret/thread colors). Never used for decoration such as gradient frames or selection surfaces
- [x] Policy (decided 2026-07-11): **performance budget = ~80% of Zed as a lower bound** (input latency, startup). UX wins. Add automated benchmarks at mycoder-specific measurement boundaries and measure Zed externally under the same conditions
- [x] Decision (2026-07-11): **window model = switch inside the rail, ⌘⏎ / right-click for a new window** (one window = active project × branch. Details in docs/ARCHITECTURE.md §5)
- [ ] MVP: GPUI window + **virtualized line rendering** (visible lines only. The core shared by all three editors)
- [ ] MVP: scrolling, single pane, tab bar
- [ ] MVP: **project color (titlebar frame + active tab + statusbar)** ← the seed of differentiation. Already in the mock
- [ ] MVP: themes (one dark, one light. Tokens map directly from the mock's CSS variables `--bg0..3/--fg0..2/--syn-*`)
- [ ] v1: **theme skinning** (decided 2026-07-11): theme selector with live preview (Zed-style) + **user themes = a single JSON of token overrides** (`themes/*.json`). Coexists independently of project colors (Peacock equivalent)
- [ ] later: import VSCode / Zed themes by parsing their published formats (independent implementation), distribute themes as extensions
- [ ] MVP: status bar (items register themselves — make it registration-based from day one)
- [ ] v1: pane splitting, three-way docks, decoration infrastructure (common foundation for search/diff/diagnostic highlights)
- [ ] v1: notifications/toasts, context menus, toolbar + breadcrumbs
- [ ] later: minimap, sticky scroll, indent guides, Markdown/image preview, Zen mode
- [ ] never: printing, splash animations

## 3. Navigation

- [ ] MVP: file tree (open/create/rename/delete)
- [ ] v1: **three explorer views (tree / columns / icons, switched at the bottom of the left dock)** — the view layer is our own, the model layer (scanning/watching/gitignore/git status) reuses Zed's `worktree`/`fs`, virtualization uses GPUI `uniform_list` (decided 2026-07-11, verified in the mock)
- [ ] v1: **file browser behavior** (back/forward/up navigation, right-click menu: file = open / open split / folder = **open as a project in a new window** / copy path / rename / move to trash) — behavior verified in mock v0.2
- [ ] later: open directories as first-class views (tabs) in the editing area (Finder / dired direction)
- [ ] MVP: go to line (`:42`)
- [ ] v1: **shared picker foundation** (Zed style: reuse one fuzzy picker for the file finder / command palette / theme selection)
- [ ] v1: fuzzy file search (⌘P), command palette (⌘⇧P)
- [ ] v1: navigation history (back/forward)
- [ ] later: outline (driven by tree-sitter queries — works without LSP), tab switcher, workspace symbols
- [ ] never: bookmarks (Zed doesn't have them either)

## 4. Language intelligence

- [ ] MVP: tree-sitter highlighting (start with **Rust only**. Incremental parsing)
- [ ] MVP: language features are **provider-based from the start** (the editor holds no language implementations — the common VSCode/Zed design)
- [ ] v1: LSP client (rust-analyzer: completion/diagnostics/hover/go-to-definition/formatting)
- [ ] v1: tree-sitter indent/bracket queries
- [ ] later: rename, code actions, inlay hints, find references, more languages (adding languages is the main extension use case)
- [ ] later: semantic tokens, signature help
- [ ] never: ML auto-detection of languages

## 5. Search & replace

- [ ] MVP: in-buffer search (incremental, case sensitivity, regex)
- [ ] v1: in-buffer replace
- [ ] v1: project-wide search (**ripgrep subprocess** — the VSCode approach is cheapest and strongest)
- [ ] later: project-wide replace (with preview), search results as a multibuffer
- [ ] never: search editor, structural search

## 6. VCS / Git

- [ ] v1: git status (status colors in tree/tabs — mind that they don't conflict with project colors)
- [ ] v1: gutter diff (hunk markers)
- [ ] later: diff view, branch switching, commit UI, blame, per-hunk staging
- [ ] never: graph/stash UI, hosting integration, non-Git SCMs

## 7. Terminal

- [ ] v1: integrated terminal (`alacritty_terminal` — the same crate Zed uses, usable standalone)
- [ ] v1: linkify paths (click to go to `file:line` — a replacement for problem matchers. Zed style)
- [ ] later: splits/multiple tabs, task runner (tasks.json), shell integration (detect command boundaries)
- [ ] never: type-ahead, auto-responses

## 8. Debugging

- [ ] later: full DAP support (all three editors treat it as "fine without" — deferring the whole thing is correct)

## 9. Extension model ← the real differentiator

- [x] Local HTML preview (source ⇄ view, ⌘⇧V). Removed: the WebView stack was never functional (no backend on any platform), so it, the Web tabs, the PDF tab, Design Mode and the Web Inspector were deleted. `.html` / `.pdf` files now open with the system handler and http(s) links open in the default browser; the GPUI Markdown rendered preview (⌘⇧V) remains
- [ ] v1: **draw the registration boundary first** (core knows nothing about features. Register commands/keymaps/themes/status items/panels — make built-in features implement themselves as the first "extensions")
- [ ] v1: design ADR: the format of declarative UI extensions (how far to allow compositional assembly of native parts without webviews or process isolation. Of VSCode's 53 contribution points, views/statusBarItems/menus/commands/themes are proven declarative — that list is the implementation catalog)
- [ ] later: WASM host (Zed style: wasmtime + capability declarations), starting with asset extensions (languages/themes)
- [ ] later: declarative UI extension implementation, extension distribution
- [ ] never: general-purpose webviews for extensions/APIs, marketplace business (the isolated HTML preview went away with the WebView stack)

## 10. Settings & keymaps

- [ ] MVP: JSON settings (three-layer merge default → user → project, JSON with comments, applied on save)
- [ ] v1: **project-local settings directory** (`.mycoder/settings.json` — the equivalent of `.vscode`/`.claude`): project color, **custom rail icons (image/emoji)**, project-specific settings (decided 2026-07-11)
- [ ] MVP: JSON keymaps + context predicates (`Editor && mode == full` format — the same shape as VSCode's when clauses / Zed's context expressions)
- [ ] v1: automatic JSON schema generation (completion for settings files — Zed style)
- [ ] later: GUI settings editor, base keymap presets (VSCode/Zed compatible), settings profiles
- [ ] never: Settings Sync, enterprise policies

## 11. Collaboration

- [ ] never: real-time co-editing, voice calls, channels (VSCode/Cursor have proven "first-class without it". Paired with the no-CRDT decision)

## 12. AI / agents ← the whole starting point

- [ ] v1: **ACP client** (Agent Client Protocol — connect to Claude Code / Codex / Gemini CLI instead of building our own agent. A path Zed has already proven. **The Claude Code adapter wraps the CLI as a subprocess, so your existing subscription login works as-is with no API-key billing**. Key points confirmed 2026-07-11)
  - Foundation (source verified 2026-07-11): the protocol is crates.io **`agent-client-protocol`** (Apache-2.0, v1.2 series, agentclientprotocol/rust-sdk — Zed itself uses it as an external dependency). On the Claude side, simply spawn the npm package **`@agentclientprotocol/claude-agent-acp`** as a subprocess. **What we write from scratch is neither the protocol nor an adapter — only "UI and process management"**
  - Zed's in-tree `acp_thread` / `agent_servers` are GPL-3.0-or-later, so no code is imported. Use crates.io `agent-client-protocol` and the published ACP spec; implement process management and UI independently from mycoder's requirements
- [ ] v1: chat UI follows the **VSCode Claude Code extension** (⏺/⎿ transcript, ✳ Thinking, Todos). Thread color runs through the input box, send button and destination chip (verified in the mock)
- [ ] v1: **threads = colored tabs** (linked with the titlebar beacon + statusbar dot. Reflected in the mock)
- [ ] v1: **always-visible token usage** (the pain point that was invisible with Zed+ACP. Designed as the client UI's responsibility)
- [ ] v1: thinking always expanded, Enter=newline / ⌘Enter=send (to protect IME input)
- [ ] v1: diff review of agent edits (accept/reject)
- [ ] later: checkpoints/rewind (a concept borrowed from Cursor — Git-independent trust), @-mentions (file/folder/diff/terminal), AGENTS.md loading (a de facto industry standard, cheap to support), MCP
- [ ] later: inline assistant (the equivalent of ⌘K)
- [ ] never: edit prediction (Cursor pulls it off with a dedicated model + online RL — out of reach for an individual), our own models, Cloud Agents / Bugbot / Automations equivalents

## 13. Miscellaneous

- [ ] v1: **i18n from day one** (rust-i18n, the `t!` discipline, **ja/en bundled**. Additional language = a single `locales/xx.yml` = language pack. Decided 2026-07-11, docs/ARCHITECTURE.md §6)
- [ ] later: distributing additional language packs (via the extension mechanism) and a channel for community translations
- [ ] MVP: don't lose work on a crash (backup of unsaved buffers — a minimal equivalent of VSCode's hot exit)
- [ ] v1: state persistence (restore open files/layout — Zed uses SQLite)
- [x] v1: CLI (`mycodercli <path>` opens a path — 2026-08-30. `cli_shim` + `mycoder cli`. IPC forwarding to a running GUI; install via Settings > Command line / `mycoder install-cli`)
- [ ] later: auto-update, better session restore, a Workspace Trust equivalent
- [ ] never: telemetry, notebooks, web version
