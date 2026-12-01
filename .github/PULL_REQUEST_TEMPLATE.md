## What & why

<!-- Purpose of the change. Link the issue if there is one. -->

## Checklist

- [ ] `cargo test --workspace` green (including ja/en parity tests)
- [ ] UI change: offscreen screenshot attached (`./scripts/screenshot-app.sh`)
- [ ] UI strings go through `i18n::t!` and are added to **both** `locales/ja.yml` and `locales/en.yml`
- [ ] No GPL-source code copied, translated, or adapted (no Zed GPL crates pulled in — CONTRIBUTING §2)
- [ ] Dependencies changed? `cargo deny check` passes
- [ ] CLA signed (on your first PR, follow the bot's instructions)
