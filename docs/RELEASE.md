# RELEASE — publishing procedure

mycoder is Linux-only (Wayland / X11). A tag push creates a GitHub Release with GitHub's auto-generated notes; no binaries or installers are attached. There is no packaged desktop distribution and no changelog file.

## What the workflow does

- Trigger: a push of a tag matching `v*` (`.github/workflows/release.yml`). There is no manual dispatch.
- `Verify tag matches Cargo.toml version`: the tag (with the leading `v` stripped) must equal `[workspace.package] version` in `Cargo.toml`, the single source of truth for the app version.
- `Create Release`: `softprops/action-gh-release@v2` publishes the Release with `generate_release_notes: true`; GitHub writes the notes from the commits and merged pull requests since the previous tag. Nothing is uploaded besides the notes.

## Before tagging

1. Bump `[workspace.package] version` in `Cargo.toml`.
2. CI (`test-linux` and `audit-deps`) must be green on the commit being tagged.

## Tagging

- `git tag v<version> && git push origin v<version>` triggers the workflow above.

## Notes

- Release notes live on the GitHub Release only; no changelog file is maintained.
- There is no update check or download: `crates/workspace/src/updater.rs` only records the last version and shows a one-time "What's new" notice, and no update chip is shown while there is no distribution.
