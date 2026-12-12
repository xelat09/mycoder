<div align="center">

# mycoder

**A fast, lightweight code editor vibed in Rust, made for messing with AI agents.**
this is a messy fork of necoder (https://necoder.com), go look there.. 
</div>

So mycoder makes what agent-heavy development needs first-class in the editor core:

1. **Identity.** Every project and branch carries a color that runs through the rail, tabs, caret and AI threads, so you always know where you are.
2. **Glanceable state.** Destination chips (thread → project ⎇ branch), an always-visible token meter, and a fleet view showing what is running where.
3. **Native speed.** GPUI, no Electron, no bundled browser engine.

## Highlights

- **Color as a sense of direction.** Per-project colors (auto-assigned or picked) flow through the rail, tab underline, caret and thread chips. Color marks identity, never decoration.
- **AI-agent native (ACP).** Claude Code and other ACP agents run inside: colored threads with destination chips, streaming transcripts (⏺/⎿, ✳ thinking), diff review with accept/reject, checkpoints/rewind, and a todo board the agent checks off by itself. Talks to the agent CLIs you already use (Claude Code, Codex, GitHub Copilot and more), so your existing subscriptions work as-is; **no separate API key**.
- **Fleet view for parallel agents.** Run several agents side by side with a Captain, and see every thread's state at a glance.
- **Across projects and branches.** Worktree-first windows, a `⌘O` dashboard listing every project with `⎇ branch`, dirty state and running agents; tear a rail item off into its own window.
- **Fast and small.** Native GPUI. Dev measurements: cold start ~215ms, idle RSS ~120MB, editor-core ops ~1µs (guarded in CI).
- **Wayland/X11 native.** Built on GPUI for Linux (Wayland and X11); no browser engine is bundled.
- **Editor table stakes.** LSP (diagnostics, completion, hover, rename, code actions, references, formatting), tree-sitter highlighting (Rust/TS/TSX/JS/Python/Go/JSON/YAML/TOML/HTML/CSS) with incremental parsing, Git (status colors, gutter diff, hunk stage/revert, blame, diff tabs, branch/worktree menu), integrated terminal with `file:line` links, project-wide search, multi-cursor, soft wrap, Japanese IME, hot exit.

## Install

mycoder targets **Linux (Wayland or X11)**. There are no packaged release builds yet — build from source (below). A packaged artifact (AppImage / tar.gz) is planned.

To open mycoder from Terminal, install the `mycodercli` command from **Settings → Command line**, then run `mycodercli .`. It opens paths in the running mycoder window; without one it launches the app.

For AI features, install and log in to the CLI of **any one** agent you like: Claude Code, Codex, GitHub Copilot, Qwen Code, OpenCode, Kimi CLI or Grok Build. Other ACP agents can be added in Settings. No agent is required: **Settings → AI Agents** shows which ones were found, and each one can be turned on or off. OpenCode is the preset — it leads the Agents page and becomes the default when it is ready; otherwise the first ready agent becomes the default, and you can pick another. With every agent off, mycoder works as a plain editor. The small helpers (AI commit message, `⌘I` inline edit, today's plan) use the default agent and work with Claude Code, Codex and OpenCode.

Something broke? Help yourself. Logs live in `~/.local/share/mycoder/logs/`, crash reports in `…/mycoder/crashes/`.

## First 10 minutes

| Key | Action |
|---|---|
| `Ctrl+O` | Open a project / worktree (dashboard) |
| `Ctrl+P` / `Ctrl+Shift+P` | File finder / command palette |
| `Ctrl+Shift+A` | New AI thread (uses your default agent) |
| `Ctrl+J` | Integrated terminal |
| `Ctrl+Shift+F` | Project-wide search |
| `Ctrl+K Ctrl+T` | Theme selector (live preview) |

## Build from source

```sh
cargo run -p mycoder          # toolchain pinned by rust-toolchain.toml (rustup fetches it)
```

The first build compiles GPUI and takes a while. Wayland and X11 backends are both enabled; on a pure console (no `WAYLAND_DISPLAY` / `DISPLAY`) it starts headless. Wayland dev packages are not required (the stack is pure Rust), but you need the usual GTK-free runtime bits your distro ships (`libxkbcommon`, fontconfig, ALSA headers are only needed to *build* the audio/font stacks via dependencies).

## Documentation

| What | Where |
|---|---|
| User manual | [`docs/MANUAL.md`](docs/MANUAL.md) |
| Architecture (crates, contracts) | [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) |
| UI spec (tokens, color rules, keys) | [`docs/UI-SPEC.md`](docs/UI-SPEC.md) |
| Feature backlog | [`FEATURES.md`](FEATURES.md) |

There are no teams nor licenses here

**Privacy.** mycoder does not collect or transmit any user data. No telemetry, ever. On its own it only refreshes the AI agent list from the ACP registry; turn it off with **Settings → Behavior & editor**. Everything else happens only when you ask for it (your AI agents, an agent install).

current state: rewriting things, broken.. 

