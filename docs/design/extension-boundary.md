Status: design, not built.

# Extension boundary (design)

Design record for FEATURES.md §9. It fixes the boundary only: what an extension may
contribute, in what format, under which trust rules, and how contributions reach the
existing registries. Nothing here is implemented. "Extension" means an installed
extension package; the file-suffix sense (`LanguageId::from_extension`) is unrelated.

## 1. Where we are

- There is no extension model. Every feature is a built-in crate among the 31 workspace
  members; nothing is loaded at runtime, and the binary is the whole product.
- `CommandRegistry` (action id ↔ i18n label key) and `PanelRegistry` (typed child panel
  event → shell subscription) are the internal registration boundary. Both are
  `pub(crate)` inside `workspace` (`crates/workspace/src/workspace/commands.rs`,
  `panels.rs`). `COMMAND_REGISTRY` is a static slice; `ACTION_LABELS` covers bound
  actions that are not palette rows.
- The statusbar is the same shape: a fixed `STATUSBAR_ITEMS` array of ten toggleable
  ids rendered natively (`crates/workspace/src/workspace/statusbar_items.rs`).
- What is already data-driven, and is the precedent to build on:
  - Themes: user JSON token overrides under `themes/` next to `settings.json`
    (`theme_core::{ThemeSource, available_themes, resolve}`).
  - Keybindings: `keymap.json` sections with context predicates, parsed by
    `keymap_core` into gpui bindings.
  - Settings: `settings_core` merges defaults → user `settings.json` → project
    `.mycoder/settings.json`, with `USER_ONLY_KEYS` stripped from the project layer.
  - Locales: one embedded `locales/en.toml`; no language-pack mechanism exists.
- What is compiled in and has no registration seam: languages (`LanguageId` is a fixed
  enum with a `grammar()` table of native tree-sitter grammars), snippets (now built-in
  per-language tables in `editor_view/src/snippets.rs`, with no user file yet), and every
  view and panel type.

## 2. The boundary

An extension is data or a sandboxed module that contributes at named contribution
points. It never links Rust, never draws pixels directly, and never spawns processes on
its own. The host decides what a contribution becomes.

| Contribution point | Exists today? | Declarative or code? | Security notes |
|---|---|---|---|
| Commands | Partial: `CommandRegistry` + `ACTION_LABELS` list built-ins only; dispatch is a Rust action | Declarative descriptor (id, label, optional key hint); logic only through a WASM host later | An extension command must map to one generic host action, never to a new native action or shell string |
| Keybindings | Yes for users: `keymap.json` via `keymap_core` | Declarative JSON sections with context predicates | Extension defaults rank below the user keymap; a user can always override or remove them |
| Themes | Yes: user theme JSON (`ThemeSource::User`) | Declarative token overrides | Parse-only data; unknown tokens skipped; can change colors only |
| Status-bar items | Partial: fixed ten-item array; UI-SPEC already names "extension items" but no mechanism exists | Declarative descriptor (id, label, side, icon) rendered natively | Text/icon only; toggled by the existing `statusbar_hidden`; cannot inject element trees |
| Panels | No for extensions: `PanelRegistry` binds concrete entity types | Declarative assembly of native parts (stage B); retained WASM event handler only later | No webview; extension text is untrusted data rendered by native widgets |
| Languages / highlighting | Built-in only: `LanguageId` enum, `grammar()` table, LSP client | Declarative metadata (file associations, grammar/queries) plus parser asset | A grammar runs on user buffers: needs crash isolation, resource limits, and a runtime parser path (open question) |
| Snippets | Built-in only: per-language tables in `editor_view`, no user file | Declarative JSON (prefix, scope, body) | Low risk; insertion is a normal edit through the undo stack |
| Settings | Settings merge exists, but no extension namespace | Declarative schema fragment under a namespaced key | Execution-affecting keys are user-layer only, like `USER_ONLY_KEYS`; project layer must not configure extensions |
| Locale packs | No mechanism; `en.toml` is embedded | Declarative catalog files | Labels only; falls back to the key like `t!` does |

## 3. Two formats and a recommendation

### 3.1 Declarative JSON UI

A manifest plus JSON contribution files. Panels and status items are assembled from a
fixed catalog of native parts (label, button, list, tree, input, badge) with data
bindings to host-provided values, not an expression language. There are no scripts,
no templates that evaluate, and no URLs fetched at parse time.

Properties: trusted data, so no sandbox is required; hot-reloadable and testable with
golden files; schema-versioned and reviewable. Limit: it can only express what the
native part catalog already provides, and every new capability is a core change.

### 3.2 WASM host

One `wasmtime` module per extension behind a versioned ABI. The manifest declares
capabilities; host imports are gated by them. Visible UI is still a declarative tree or
a command; the module supplies logic and state.

Properties: real logic in any language compiled to WASM; memory-safe and sandboxed by
construction; fuel/epoch limits and a memory cap are enforceable. Limit: a long ABI
commitment, a large dependency, harder debugging, and it still needs the declarative
surface for anything the user sees.

### 3.3 Recommendation: staged

1. **Assets first (v1):** themes, snippets, language metadata/queries, locale packs.
   No executable extension code. This is where most of the value is and the formats
   already exist (user themes load today).
2. **Declarative UI (v1):** commands, status-bar items, panels from native parts,
   menus. Extension commands dispatch through one generic action.
3. **WASM host (later):** logic-bearing commands behind explicit capabilities, reusing
   the same contribution registry.

Reasons: each stage is useful alone; stages 1–2 define the contribution schema that a
WASM extension would target anyway, so the ABI is designed once the points are known;
the riskiest dependency (`wasmtime`) is deferred until then; built-in features migrate
to the registry first to prove it (FEATURES §9); and the no-webview decision makes the
declarative native-part tree the only possible UI path in every stage.

## 4. Security model

- Owner decision: no general-purpose webviews, and no arbitrary native code (no
  `dlopen`, no extension subprocess as a plugin host) in any stage.
- Capabilities are explicit and deny-by-default. A manifest lists what it uses; the
  user sees that list when enabling. The v1 vocabulary is: `commands`, `keybindings`,
  `themes`, `statusbar`, `panels`, `languages`, `snippets`, `settings` (namespaced
  read). WASM-only capabilities come later: `editor.read` (active buffer/selection),
  `editor.write` (edits through the undo stack). `network` and `process` are not in
  the vocabulary in v1.
- Storage follows the existing split (`crates/paths/src/paths.rs`): extension
  payloads are machine-managed and live under `$XDG_DATA_HOME/mycoder/extensions/
  <publisher>.<id>/<version>/` (like `external_agents`), while the enabled list and
  grants are human-edited and live in user `settings.json`
  (`extensions.<id>.enabled`). The project layer never enables an extension, the same
  rule `USER_ONLY_KEYS` applies to launch commands.
- Trust: install is an explicit user action; nothing auto-enables or auto-updates; a
  disabled extension contributes nothing, including keybindings. The precedent is
  `enabled_agents`: downloaded into the data dir, but only used when named in
  settings.
- WASM runtime limits: no WASI ambient filesystem or network, epoch/fuel timeout, a
  memory cap, single-threaded, panics trapped and reported as an extension error.
- Declarative files are parsed as data with unknown fields rejected, so a typo cannot
  silently widen a grant; nothing in a manifest is ever evaluated as a shell command.

## 5. Registration

One direction only: core defines contribution types and registries, extensions produce
contribution records, and the registries own the merged table. Core code never matches
on an extension id.

- **Startup:** discover enabled manifests → parse/validate against the schema version →
  merge contributions into the registries before the first render.
- **CommandRegistry:** becomes a table built at startup (built-ins first, extension
  entries after) instead of a static slice. Each extension command is one generic
  `extension::Run` action carrying (extension id, command id), so the set of gpui
  action types stays fixed and palette rows remain data.
- **PanelRegistry:** extension panels bind through one generic event type; the shell
  routes by panel id, not by concrete feature type. Built-in panels keep their typed
  subscriptions until migrated one at a time.
- **Keymap:** precedence is core defaults → extension defaults → user `keymap.json`.
  Extension sections carry a context predicate naming the extension context, so their
  bindings are scoped and always visible in the Shortcut Sheet as overridable.
- **Statusbar:** items are descriptors appended to `STATUSBAR_ITEMS`; the right-click
  menu and `statusbar_hidden` work unchanged.
- **Migration criterion:** a feature is "an extension" when deleting it leaves no
  `match` arm in core. Built-ins implement the same interface first, which is the test
  that the boundary is real and not a wrapper around the existing hard-coding.

## 6. Non-goals and open questions

Non-goals:

- General-purpose webviews, an embedded browser, or any HTML extension surface.
- Native code, dynamic libraries, or an extension process that outlives the window.
- A marketplace, automatic install/update, telemetry, or settings sync.
- Project-scoped executable extensions: opening a cloned repository must not run code.
- Extensions that start agents, terminals or network connections without an explicit
  user gesture.
- Extension-provided agent launch commands or permission defaults; those stay under the
  existing user-only settings.

Open questions:

- Where do the enabled list and per-extension grants live: user `settings.json` (the
  human-readable truth, consistent with `enabled_agents`) or a separate state file
  written by the UI?
- Can a WASM extension contribute UI at all, or only commands and logic that operate
  through core contributions?
- Grammar delivery: tree-sitter grammars are C linked into the binary today. A shipped
  grammar needs a runtime parser path (WASM grammar under `wasmtime`?) and a decision
  on query/grammar resource limits for large buffers.
- Versioning: manifest schema version and per-contribution compatibility; do we keep
  N-1 manifests loadable?
- i18n: extension labels come from the extension's own catalog; do we require English
  keys, or allow any language with fallback to the key?
- Do asset extensions share the registry and directory with code extensions, or live
  in a separate data-only directory?
- Hot reload: watch the extension directory like `keymap.json`, or require a restart?
- May the project layer *select* data-only contributions (a theme or snippet shipped in
  the repository) while never enabling code?
