# Changelog

Format: [Keep a Changelog](https://keepachangelog.com/) · [Semantic Versioning](https://semver.org/). New entries are written in English; older versions also carry a Japanese section. Release procedure: [`docs/RELEASE.md`](docs/RELEASE.md).

## [Unreleased]

- The rail no longer has a separate Agents icon; the permanent Agents tab is the single entry, and it now stays fixed at the head of the tab row while file tabs scroll (the `rail.agent` setting is gone).
- OpenCode is the preset agent: it is featured on Settings → AI Agents, preferred by the automatic default for new threads and helpers, leads the agent pill, and is the Chat fallback. Claude Code and Codex remain selectable behind "Show other AI agents"; a human-chosen default is never overridden.
- The Agents tab is a Workbench: one fused header band carries thread tabs, history, the all-threads drawer, the work-gutter toggle and the token meter; a collapsible work gutter holds Todos, queued prompts, the goal and context, and each thread has a one-line live digest.
- The UI is English-only; the Japanese locale and OS-locale following were removed.
- The user and architecture docs were rewritten to match the current build; the release pipeline was repaired.
- Removed the never-functional WebView stack: the `webview_view` crate (`is_supported()` was `const false` on every platform — there was no backend anywhere) and everything built on it — Web tabs, the PDF tab, the editor's HTML preview, Design Mode (`Ctrl+Shift+D`) and the Web Inspector, plus the `html_preview_evict_minutes` setting and the localhost-preview palette command. Opening an `.html` or `.pdf` file now hands it to the system default app (`xdg-open`), and every http(s) link (transcripts, terminal, panels, Markdown preview) opens in your default browser. The Markdown rendered preview (`Ctrl+Shift+V`) still works.
- Internals: the bundled locale moved from `locales/en.yml` to `locales/en.toml` (parsed with the `toml` crate already in the tree), and the archived `serde_yaml` dependency was replaced by the maintained drop-in fork `serde-yaml-ng` for the remaining third-party YAML (Warp terminal themes, SKILL.md front matter). No behavior change.
- Switch to gpui-fas
- Removed remote-ssh stuff
- Focus switch to linux only, windows might work, mac prolly not
- messy start, dream hacking, unknown things