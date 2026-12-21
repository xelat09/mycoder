# AGENTS.md

Guide for AI coding agents working on mycoder. One line per rule, then a pointer to the doc that
owns the detail. Keep it that way, and keep out line numbers, counts and dates: they rot.

## What this is

mycoder is a native Linux code editor built around AI agents. It runs the agent CLIs the user
already has as ACP threads, runs several of them in parallel in Fleet mode, and keeps a
project-less Chat. Rust workspace in `crates/`, UI on GPUI through the pinned `gpui-fast` fork.
Linux only (Wayland or X11), built from source, no telemetry.

## Read first

| You need | Read |
|---|---|
| What each crate owns, boundaries, canonical terms | `docs/ARCHITECTURE.md` |
| How the app behaves: keys, settings, CLI | `docs/MANUAL.md` |
| UI contract: tokens, colors, layout, key policy | `docs/UI-SPEC.md` |
| Fleet and Captain, Chat | `docs/FLEET.md`, `docs/CHAT.md` |
| Performance budgets and baseline policy | `docs/PERF.md` |
| Backlog, including what will never be built | `FEATURES.md` |
| Releasing | `docs/RELEASE.md` |

Before grepping for a product term, look it up in the glossary at the end of `docs/ARCHITECTURE.md`.
It maps each term to its identifiers.

## Build and run

```sh
cargo run -p mycoder --release        # the first build compiles GPUI and is slow
cargo run -p mycoder --profile dbg    # full debug info
```

The toolchain is pinned in `rust-toolchain.toml`; system packages are listed in `README.md`.

## Verify before calling a change done

CI runs these (`.github/workflows/ci.yml`). All must pass.

```sh
cargo fmt --check
cargo check --workspace --all-targets                    # CI adds RUSTFLAGS=-D warnings
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
sh scripts/check-docs.sh                                 # needs python3
sh scripts/check-file-sizes.sh                           # needs loq 0.2.0
cargo run --release -p editor_core --example bench_editor
cargo deny check                                         # when dependencies changed
```

- While iterating, scope to a crate: `cargo check -p <crate>`, `cargo test -p <crate> [filter]`.
  Run the full list once before handing over.
- Tests run in the dev profile only: the release profile sets `panic = "abort"`.
- Most other `#[ignore]`d tests need a network, a real agent CLI, credentials or a real login
  shell. Leave them ignored.
- Fleet worktrees share one `target/`, so concurrent cargo runs block each other. Prefer `-p`.

## Check a UI change offscreen

mycoder takes an exclusive lock on its database. Never launch a verification instance against the
real profile; redirect it first.

```sh
export MYCODER_HOME=/tmp/mc-home MYCODER_GUI_SOCK=/tmp/mc-gui.sock
cargo run -p mycoder                        # isolated config, data, state and cache
MYCODER_SCREENSHOT=/tmp/shot.png cargo run -p mycoder --features screenshot   # render, save PNG, exit
```

- The first `--features screenshot` build recompiles GPUI.
- A screenshot is taken `MYCODER_SCREENSHOT_DELAY_MS` after startup (default 600).
- Debug builds also read `MYCODER_*_PROBE` variables that drive the window: open a tab, seed data,
  type, hover and so on. They are documented where they are defined:
  `crates/mycoder/src/startup/probes.rs`, `probes_more.rs`,
  `crates/workspace/src/workspace/dev_probes.rs`.
- Probes are `#[cfg(debug_assertions)]`. Keep production code out of those files.
- `MYCODER_HOME` does not cover Chat's documents folder; `MYCODER_DOCUMENTS_DIR` does.

## Codebase map

Dependencies point downward only: a crate may use the rows below it, never above.

| Row | Crates |
|---|---|
| 0 | `paths` (where config, data and logs live) · `child_process` · `cli_shim` · `i18n` · `keymap_core` · `markdown` · `diff_view` · `theme_core` |
| 1 | `host` (blocking `Host` seam: FS, processes, PTY) · `storage` (redb) · `settings_core` · `ui` · `agent_skills` |
| 2 | `editor_core` (GPUI-free buffer) · `git_core` · `lang` (tree-sitter, LSP) · `search` · `acp_client` |
| 3 | `project` (worktree, watcher, review diff) · `git_service` (background Git reads) · `chat_core` |
| 4 | `editor_view` · `explorer` |
| 5 | `review_view` · `search_ui` · `settings` · `terminal_view` |
| 6 | `agent_panel` (threads, transcript, composer) |
| 7 | `git_ui` |
| 8 | `workspace` (the shell: rail, docks, tabs, Fleet, persistence) |
| 9 | `mycoder` (binary: startup, CLI subcommands, control IPC, MCP server) |

- Editing a crate rebuilds every row above it. A change to `paths` or `host` is a workspace-wide
  rebuild; a change to `workspace` recompiles only it and `mycoder`.
- New crate: `members = ["crates/*"]` picks it up. Give it `[lints] workspace = true`, and add it
  here and to the crate map in `docs/ARCHITECTURE.md`.

## Invariants

**Architecture.** `docs/ARCHITECTURE.md`, "Boundaries and invariants", is the source.

- `editor_core`, `markdown` and `diff_view` are logic crates and do not depend on GPUI.
- No view crate depends on `workspace`. Views emit typed events; the shell mounts them.
- `ui` depends on `gpui` and `theme_core` only.
- `Host` and `storage` are blocking. Call them from the background executor, never from `Render` or
  an action handler. `Render` only composites.
- redb types stay inside `storage`. `paths` is the only place that decides where a file lives.
- Git is reached only through `git_core`.

**Security and privacy.** These are product promises. Do not weaken them.

- A repository's `.mycoder/settings.json` can never set `USER_ONLY_KEYS` in `settings_core`: agent
  commands, MCP servers, permission defaults, the terminal shell, Captain, connectors.
- Agent binaries are downloaded only from the registry URL over https, verified by sha256 when the
  registry provides one, and rejected on absolute or `..` archive entries (`acp_client::deploy`).
- The Captain proposes Tasks and spawns agents, but may not integrate, delete worktrees, edit
  files, run shell or change settings. A human approves (`docs/FLEET.md` §5.2).
- mycoder stores no API keys and sends no telemetry. Its only automatic network activity is the
  ACP registry refresh.

## Conventions

**Code**

- A crate root opens with a `//!` doc stating its scope. Comments explain why, in English.
- Errors are `anyhow::Result` with `.context()` saying what failed. There are no custom error types.
- Diagnostics are `eprintln!`; there is no log or tracing crate. `mycoder mcp` writes its protocol
  to stdout, so nothing else may print there.
- Concurrency is GPUI's executors: `cx.spawn`, `cx.background_executor()`. No tokio, never block
  the UI thread. A `Task` from `cx.*` is `.detach()`ed or awaited, never `let _ =`.
- Tests sit in an inline `#[cfg(test)] mod tests`, or move to a sibling `tests.rs` or `tests/`.

**Lints and size**

- Fix warnings. Never silence one with `#[allow]`, a raised threshold or `let _ =`. A crate-level
  `#![allow(clippy::…)]` is a documented baseline: add one only with a comment saying why.
- No invisible characters (zero-width spaces) in string literals; clippy denies them.
- Rust files stay under 800 lines. `loq.toml` freezes the files that were already larger, and that
  list may only shrink. Split by responsibility.

**Dependencies**

- Declare in `[workspace.dependencies]` of the root `Cargo.toml`, with a comment on why.
- Take `default-features = false` and enable only what is used. Binary size is a budget.
- Keep `=` pins, drop what is unused. crates.io only; a new license must be allowed in `deny.toml`.

**UI**

- Every visible string is `i18n::t!("area.key")`, with the key in `locales/en.toml`.
- Colors come from `theme_core` tokens.
- A palette command is an entry in `CommandRegistry`, `crates/workspace/src/workspace/commands.rs`.
- Bindings are JSON sections in `keymap_core`. The mac map is the source; the Linux map is derived.

**Data and budgets**

- `storage` rows are JSON. Give a new field `#[serde(default)]`, or make it an `Option`, so rows
  written before it still load.
- `crates/editor_core/examples/bench_editor.rs` and `bench/baseline.json` are budgets. Never edit
  one to make a run pass. Re-record a baseline only on purpose, on an idle machine, with
  `scripts/bench.sh --save-baseline`.

## Looks wrong, is intentional

Leave these alone:

- Linux-only, yet macOS and Windows branches remain in `paths`, and the mac keymap is the source of
  the Linux keymap.
- The UI is English-only behind a full `t!` layer.
- `agent-client-protocol` is an unstable API. Its uses are upgraded as a set.
- A legacy SQLite database is renamed `*.unused-sqlite`, not migrated.
- Dock badge and keep-awake count state but do nothing. There is no SSH, no WebView and no PDF tab.
- There is no changelog file. Release notes are generated from commits.
- `GPUI_VIEW_RETENTION=0` switches the retained renderer back to upstream-like behavior.

## Out of scope

`FEATURES.md` lists what will never be built. Do not propose or start: telemetry, a web version,
real-time co-editing or CRDTs, non-Git SCMs, a commit graph, own models or edit prediction,
Helix mode, Windows or macOS support.

## Done means

- Every command under "Verify" passes.
- `docs/ARCHITECTURE.md` names every crate. `scripts/check-docs.sh` enforces that, plus link
  resolution, a list of banned and deleted strings, and that this file is still the agent guide
  rather than the Chat prompt older mycoder builds once wrote over it. Do not reintroduce
  `CHANGELOG.md`.
- User-visible behavior, a key or a setting changed: `docs/MANUAL.md` and `docs/UI-SPEC.md` changed
  with it. A backlog item shipped: its `FEATURES.md` line is updated.
- Terms in comments, docs and UI follow the glossary. Its "deprecated / forbidden terms" table
  applies everywhere.
- A crate, CI check, environment variable or invariant named here changed: update this file in the
  same change.
