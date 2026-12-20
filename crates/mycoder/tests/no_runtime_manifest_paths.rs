//! **Mechanically stop build-time paths being opened at runtime** (added 2026-08-25).
//!
//! ## Why this is needed
//!
//! The v0.1.0 and v0.1.1 distributions (`.dmg` / `.zip`) **failed to launch on other people's
//! machines**. The cause was the mascot loading in `crates/agent_panel` being written like this:
//!
//! ```ignore
//! let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/mascot")).join(file);
//! let mut source = image::open(&path)...
//! ```
//!
//! `env!("CARGO_MANIFEST_DIR")` merely **bakes the build-time path into a string**, so trying to
//! open it at runtime always fails on any machine other than the one that built it:
//!
//! ```text
//! mascot asset D:\a\mycoder\mycoder\crates\agent_panel/assets/mascot\idle.png:
//! The specified path was not found. (os error 3)
//! ```
//!
//! (`D:\a\mycoder\mycoder` is a GitHub Actions runner path.)
//!
//! **This bug cannot in principle be reproduced on a development machine**, because that path
//! actually exists there; no amount of launching will reveal it. There is no GUI launch test in CI
//! either. So **human eyes cannot catch it — it has to be stopped by a machine**. It did in fact
//! slip through two releases.
//!
//! ## What is allowed
//!
//! - Inside `include_bytes!` / `include_str!` — **embedded at compile time**, so independent of
//!   the runtime environment. Fonts (`load_fonts` in `mycoder/src/main.rs`) and icons (the same
//!   `Assets`) have always been this way.
//! - The places enumerated in `ALLOWED` below — either inside tests or verified to be harmless
//!   when missing.
//!
//! Everything else fails the check. **If you add a new case, write a reason and add it to
//! `ALLOWED`** (forcing human judgement).

use std::path::{Path, PathBuf};

/// Places already judged safe to use `CARGO_MANIFEST_DIR` as a runtime path.
///
/// `(repo-relative path, count, reason)`. **Fixing the count too** makes it possible to notice when
/// a new use sneaks into the same file.
const ALLOWED: &[(&str, usize, &str)] = &[
    (
        "crates/lang/src/lsp.rs",
        1,
        "Inside `#[cfg(test)]`. An integration test with a real rust-analyzer needs the repo root",
    ),
    (
        "crates/project/src/git/blame/tests.rs",
        1,
        "Inside `#[cfg(test)]`. Verifies git blame using this repo's own commits",
    ),
    (
        "crates/mycoder/src/main.rs",
        1,
        "Inside `#[cfg(test)]`. Checks against real repo files that every SVG in assets/icons/ is registered in the Assets table",
    ),
];

/// `crates/mycoder` → repository root. This is a test, so `CARGO_MANIFEST_DIR` is fine here.
fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("two levels up from crates/mycoder is the repository root")
        .to_path_buf()
}

/// Collect `.rs` files under `crates/*/src`.
fn source_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let crates = root.join("crates");
    let entries = std::fs::read_dir(&crates).expect("cannot read crates/");
    for entry in entries.flatten() {
        let source_dir = entry.path().join("src");
        if source_dir.is_dir() {
            collect_rust_files(&source_dir, &mut found);
        }
    }
    found.sort();
    found
}

fn collect_rust_files(directory: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rust_files(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// Is this a line comment (`//`, `///` and `//!` all count)?
///
/// **Without stripping comments this check trips over its own explanation.** On the day this check
/// was added, it detected its own doc comment saying "it used to be passed as a runtime path".
fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with("//")
}

/// Return the line numbers of `env!("CARGO_MANIFEST_DIR")` uses that are **not** embedded.
///
/// `include_bytes!(concat!(` and `env!(...)` can be split across lines (`load_fonts` in `main.rs`
/// is like that), so **look at the few preceding lines too**.
fn runtime_uses(text: &str) -> Vec<usize> {
    const NEEDLE: &str = r#"env!("CARGO_MANIFEST_DIR")"#;
    const LOOKBEHIND: usize = 3;
    let lines: Vec<&str> = text.lines().collect();
    let mut hits = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if !line.contains(NEEDLE) || is_comment(line) {
            continue;
        }
        let window_start = index.saturating_sub(LOOKBEHIND);
        let embedded = lines[window_start..=index].iter().any(|candidate| {
            candidate.contains("include_bytes!") || candidate.contains("include_str!")
        });
        if !embedded {
            hits.push(index + 1);
        }
    }
    hits
}

#[test]
fn build_time_paths_are_never_opened_at_runtime() {
    let root = repository_root();
    let mut violations = Vec::new();

    for file in source_files(&root) {
        let text = std::fs::read_to_string(&file).expect("cannot read source");
        let hits = runtime_uses(&text);
        if hits.is_empty() {
            continue;
        }
        let relative = file
            .strip_prefix(&root)
            .expect("should be inside the repository")
            .to_string_lossy()
            .replace('\\', "/");
        match ALLOWED.iter().find(|(path, _, _)| *path == relative) {
            Some((_, allowed_count, reason)) if hits.len() == *allowed_count => {}
            Some((_, allowed_count, _)) => violations.push(format!(
                "{relative}: allowed {allowed_count} occurrence(s) but found {} (lines {hits:?}).\
                  Check that the extra ones are really safe, then update the count and reason in ALLOWED",
                hits.len()
            )),
            None => violations.push(format!(
                "{relative}: lines {hits:?} appear to use `env!(\"CARGO_MANIFEST_DIR\")` as a runtime path"
            )),
        }
    }

    assert!(
        violations.is_empty(),
        "There are places that open build-time paths at runtime (distributions will not launch on other people's machines):\n{}\n\n\
          To read assets, **embed them** with `include_bytes!`. If a runtime path is truly needed, verify it is harmless when missing and add it with a reason to ALLOWED in crates/mycoder/tests/no_runtime_manifest_paths.rs.",
        violations.join("\n")
    );
}

/// Every allowance states a reason (prevents "just add it" entries).
#[test]
fn every_allowance_states_a_reason() {
    for (path, _, reason) in ALLOWED {
        assert!(
            reason.len() > 20,
            "{path} allowance reason is too short: {reason:?}"
        );
    }
}

/// **Verify the detector actually fails** using synthetic text.
///
/// The worst thing is to leave a check that never fires (and believe it works), so pin both the
/// passing and failing sides.
#[test]
fn the_detector_itself_catches_the_bug_it_is_meant_to_catch() {
    // Should fail: the real shape that broke v0.1.0 / v0.1.1.
    let broken = r#"
        let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/mascot")).join(file);
        let source = image::open(&path);
    "#;
    assert_eq!(runtime_uses(broken), vec![2], "missed a runtime path");

    // Should pass: embedded on the same line (after the mascot fix / the icons macro).
    let inline = r#"
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/mascot/", $name)).as_slice()
    "#;
    assert!(
        runtime_uses(inline).is_empty(),
        "false positive on embedding"
    );

    // Should pass: split across lines (`load_fonts` in main.rs).
    let wrapped = r#"
        Cow::Borrowed(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/IBMPlexSansJP-Regular.ttf"
        ))),
    "#;
    assert!(
        runtime_uses(wrapped).is_empty(),
        "false positive on a line-wrapped include_bytes!"
    );

    // Should pass: inside a comment (this check's own explanation tripped over this).
    let commented = r#"
        /// Used to open env!("CARGO_MANIFEST_DIR") as a runtime path.
        // let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    "#;
    assert!(
        runtime_uses(commented).is_empty(),
        "false positive on a comment"
    );
}
