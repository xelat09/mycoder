# RELEASE — publishing procedure

mycoder is Linux-only (Wayland / X11). A tag push creates a GitHub Release whose body is generated from the matching `CHANGELOG.md` section; no binaries or installers are attached. There is no packaged desktop distribution.

## What the workflow does

- Trigger: a push of a tag matching `v*` (`.github/workflows/release.yml`). There is no manual dispatch — every step is gated on a tag ref.
- `Verify tag matches Cargo.toml version`: the tag (with the leading `v` stripped) must equal `[workspace.package] version` in `Cargo.toml`, the single source of truth for the app version.
- `Generate Release body from CHANGELOG`: creates `dist/`, then `scripts/release-notes.sh <version>` extracts the `## [<version>]` section from `CHANGELOG.md` and writes it to `dist/release-notes.md`. A missing or empty section fails the job, so an empty release body is never published.
- `Attach to Release`: `softprops/action-gh-release@v2` publishes that file as the Release body (`body_path`). No upload steps, no signatures. The script appends a short footer pointing at building from source and the changelog.

## Before tagging

1. Add a `## [<version>] - <date>` section at the top of `CHANGELOG.md` (below `## [Unreleased]`) summarizing the changes since the last tag, and move finished `Unreleased` bullets into it.
2. Bump `[workspace.package] version` in `Cargo.toml` to match.
3. CI (`test-linux` and `audit-deps`) must be green on the commit being tagged.

## Tagging

- `git tag v<version> && git push origin v<version>` triggers the workflow above.

## Notes

- The update check has no Linux install path: `crates/workspace/src/updater.rs` keeps the mechanism, but no update chip is shown while there is no distribution.
- `AGENTS.md` is the agent working guide for this repository.
