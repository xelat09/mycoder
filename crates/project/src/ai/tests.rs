use super::*;

#[test]
fn oneshot_body_is_single_quoted_for_the_timeout_wrapper() {
    assert_eq!(oneshot_sh_quote("echo hi"), "'echo hi'");
    assert_eq!(
        oneshot_sh_quote("echo 'hi' > out"),
        "'echo '\\''hi'\\'' > out'"
    );
}

#[test]
fn commit_diff_is_bounded_and_marks_truncation() {
    let short = "diff --git a/a b/a\n+one\n-two\n";
    assert_eq!(bound_diff_for_commit_message(short), short);

    let long = (0..500)
        .map(|index| format!("+line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    let bounded = bound_diff_for_commit_message(&long);
    assert!(bounded.lines().count() <= COMMIT_DIFF_MAX_LINES + 1);
    assert!(bounded.contains("... diff truncated ..."));

    let huge_line = format!("+{}\n", "x".repeat(600));
    assert!(bound_diff_for_commit_message(&huge_line).contains("... diff truncated ..."));
}

/// The ✨ input combines the tracked diff with untracked files (the commit stages them too);
/// "nothing at all" stays `None` so the panel can say "no diff".
#[test]
fn commit_message_input_combines_diff_and_untracked_files() {
    let diff = "diff --git a/a b/a\n+one\n";
    let untracked = vec!["new.rs".to_string(), "sub/y.rs".to_string()];

    let both = commit_message_input(diff, &untracked).expect("diff + untracked");
    assert!(both.starts_with(diff), "the tracked diff comes first");
    assert!(both.contains("Also new (untracked"));
    assert!(both.contains("- new.rs"));
    assert!(both.contains("- sub/y.rs"));

    let only_new = commit_message_input("", &untracked).expect("untracked only");
    assert!(only_new.contains("No tracked changes"));
    assert!(!only_new.contains("diff --git"));

    let diff_only = commit_message_input(diff, &[]);
    assert_eq!(
        diff_only.as_deref(),
        Some(diff),
        "no untracked = plain diff"
    );

    assert_eq!(commit_message_input("", &[]), None, "nothing at all");
    assert_eq!(
        commit_message_input("   \n", &[]),
        None,
        "blank diff counts as none"
    );
}

/// The built-in commit-message instruction must survive the shell embedding (double-quoted
/// `{prompt}` of the one-shot template), and the resolver prefers a non-empty custom setting.
#[test]
fn commit_message_prompt_is_shell_safe_and_resolved() {
    settings_core::validate_commit_message_prompt(COMMIT_MESSAGE_PROMPT)
        .expect("built-in instruction is shell-safe");
    assert_eq!(
        commit_message_prompt(""),
        COMMIT_MESSAGE_PROMPT,
        "empty setting = built-in Conventional Commits instruction"
    );
    assert_eq!(
        commit_message_prompt("  "),
        COMMIT_MESSAGE_PROMPT,
        "blank setting counts as empty"
    );
    assert_eq!(commit_message_prompt("KARASHI style"), "KARASHI style");
}

#[test]
fn strip_code_fence_unwraps_and_passes_through() {
    // With fences (including a language tag) → contents only.
    assert_eq!(strip_code_fence("```rust\nfn a() {}\n```"), "fn a() {}");
    // Without fences → trim and pass through.
    assert_eq!(strip_code_fence("  fn a() {}\n"), "fn a() {}");
    // Broken output without a closing fence → pass through (safe side).
    assert_eq!(strip_code_fence("```\nfn a() {}"), "```\nfn a() {}");
}
