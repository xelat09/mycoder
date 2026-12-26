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
fn oneshot_temp_paths_are_unique_per_call() {
    let (first, first_out) = oneshot_temp_paths();
    let (second, second_out) = oneshot_temp_paths();
    assert_ne!(first, second);
    assert_ne!(first_out, second_out);
    assert_ne!(first, first_out);
    assert!(first
        .to_string_lossy()
        .contains(&std::process::id().to_string()));
}

#[test]
fn timeout_is_detected_in_the_template_only() {
    assert!(template_has_timeout(
        r#"timeout 30 claude -p "{prompt}" < {excerpt}"#
    ));
    assert!(template_has_timeout(
        r#"gtimeout 30 claude -p "{prompt}" < {excerpt}"#
    ));
    assert!(!template_has_timeout(r#"claude -p "{prompt}" < {excerpt}"#));
    // The instruction is no longer part of the checked text, so its words cannot disable the cap.
    assert!(!template_has_timeout(
        r#"claude -p "$MYCODER_ONESHOT_PROMPT" < {excerpt}"#
    ));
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

/// The diff is bounded before the untracked section is added, so a huge diff cannot truncate the
/// only signal for new files away.
#[test]
fn commit_message_input_keeps_untracked_after_a_huge_diff() {
    let long = (0..500)
        .map(|index| format!("+line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    let untracked = vec!["new.rs".to_string()];
    let input = commit_message_input(&long, &untracked).expect("diff + untracked");
    assert!(input.contains("... diff truncated ..."));
    assert!(input.contains("- new.rs"), "{input}");
}

#[test]
fn commit_message_input_caps_the_untracked_list() {
    let untracked: Vec<String> = (0..COMMIT_UNTRACKED_MAX + 7)
        .map(|index| format!("f{index}.rs"))
        .collect();
    let input = commit_message_input("", &untracked).expect("untracked only");
    assert!(input.contains("- f0.rs"));
    assert!(!input.contains(&format!("- f{}.rs", COMMIT_UNTRACKED_MAX)));
    assert!(input.contains("7 more new files"), "{input}");
}

/// The built-in commit-message instruction must survive validation, and the resolver prefers a
/// non-empty custom setting.
#[test]
fn commit_message_prompt_is_resolved() {
    settings_core::validate_commit_message_prompt(COMMIT_MESSAGE_PROMPT)
        .expect("built-in instruction is valid");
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

// ── the real pipeline: a temp git repo + LocalHost + a stub one-shot template ──

fn git(root: &Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// The instruction reaches the CLI through the environment: quotes, `$`, backticks and newlines
/// are data, not shell syntax.
#[cfg(unix)]
#[test]
fn oneshot_passes_the_prompt_through_the_environment() {
    let dir = crate::test_support::scratch("oneshot_prompt_env");
    std::fs::create_dir_all(&dir).expect("working directory");
    let host = host::LocalHost::shared();
    let prompt = "say \"hi\" $HOME `id`\nsecond line";
    // The built-in templates put {prompt} inside double quotes; the substitution must stay safe.
    let text = oneshot_text_on(
        host.as_ref(),
        &dir,
        "input",
        r#"printf '%s' "{prompt}""#,
        prompt,
        None,
    )
    .expect("the prompt is not shell text");
    assert_eq!(text, prompt);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A chosen model reaches the CLI through the environment, so a template's conditional flag
/// expands to the exact value (with spaces kept as one field).
#[cfg(unix)]
#[test]
fn oneshot_passes_the_chosen_model_through_the_environment() {
    let dir = crate::test_support::scratch("oneshot_model_env");
    std::fs::create_dir_all(&dir).expect("working directory");
    let host = host::LocalHost::shared();
    // The same conditional the built-in templates use.
    let template = r#"for word in ${MYCODER_ONESHOT_MODEL:+--model "$MYCODER_ONESHOT_MODEL"}; do printf '%s\n' "$word"; done"#;
    let text = oneshot_text_on(
        host.as_ref(),
        &dir,
        "input",
        template,
        "p",
        Some("opus[1m]"),
    )
    .expect("the model is exported");
    assert_eq!(text, "--model\nopus[1m]");
    let spaced = oneshot_text_on(host.as_ref(), &dir, "input", template, "p", Some("a b"))
        .expect("a spaced model stays one field");
    assert_eq!(spaced, "--model\na b");
    let _ = std::fs::remove_dir_all(&dir);
}

/// No model chosen (`None`) = the variable is not exported at all, so a template's conditional
/// flag expands to nothing and the CLI's own default model runs (the pre-model behavior).
#[cfg(unix)]
#[test]
fn oneshot_without_a_model_exports_nothing() {
    let dir = crate::test_support::scratch("oneshot_no_model_env");
    std::fs::create_dir_all(&dir).expect("working directory");
    let host = host::LocalHost::shared();
    let template = r#"for word in ${MYCODER_ONESHOT_MODEL:+--model "$MYCODER_ONESHOT_MODEL"}; do printf '%s\n' "$word"; done; printf 'set=%s\n' "${MYCODER_ONESHOT_MODEL-unset}""#;
    let text = oneshot_text_on(host.as_ref(), &dir, "input", template, "p", None)
        .expect("no model = no flag");
    assert_eq!(text, "set=unset");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The first commit of a repository has an unborn HEAD where `git diff HEAD` fails.
#[cfg(unix)]
#[test]
fn commit_message_works_on_an_unborn_head() {
    let Some(root) = crate::test_support::hook_repo("commit_message_unborn") else {
        return; // no git in this environment
    };
    std::fs::write(root.join("a.txt"), "hello\n").unwrap();
    assert!(git(&root, &["add", "-A"]));
    let host = host::LocalHost::shared();
    let message = ai_commit_message_on(
        host.as_ref(),
        &root,
        "cat {excerpt}",
        "write a message",
        None,
    )
    .expect("unborn HEAD is not an error");
    assert!(message.contains("a.txt"), "{message}");
    let _ = std::fs::remove_dir_all(&root);
}

/// When something is staged, `git commit` takes the index only, so the message must not describe
/// unstaged or untracked work.
#[cfg(unix)]
#[test]
fn commit_message_uses_the_staged_diff_when_something_is_staged() {
    let Some(root) = crate::test_support::hook_repo("commit_message_staged") else {
        return;
    };
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    std::fs::write(root.join("b.txt"), "one\n").unwrap();
    assert!(git(&root, &["add", "-A"]));
    assert!(git(&root, &["commit", "-qm", "init"]));

    std::fs::write(root.join("a.txt"), "two\n").unwrap();
    assert!(git(&root, &["add", "a.txt"]));
    std::fs::write(root.join("b.txt"), "two\n").unwrap();
    std::fs::write(root.join("c.txt"), "new\n").unwrap();

    let host = host::LocalHost::shared();
    let message = ai_commit_message_on(
        host.as_ref(),
        &root,
        "cat {excerpt}",
        "write a message",
        None,
    )
    .expect("staged diff");
    assert!(message.contains("a.txt"), "{message}");
    assert!(
        !message.contains("b.txt"),
        "unstaged work is not committed: {message}"
    );
    assert!(
        !message.contains("c.txt"),
        "untracked work is not committed: {message}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// New files only: no tracked diff, but the untracked listing still gives the helper something.
#[cfg(unix)]
#[test]
fn commit_message_lists_untracked_files_when_nothing_is_tracked() {
    let Some(root) = crate::test_support::hook_repo("commit_message_untracked") else {
        return;
    };
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    assert!(git(&root, &["add", "-A"]));
    assert!(git(&root, &["commit", "-qm", "init"]));
    std::fs::write(root.join("new.txt"), "new\n").unwrap();

    let host = host::LocalHost::shared();
    let message = ai_commit_message_on(
        host.as_ref(),
        &root,
        "cat {excerpt}",
        "write a message",
        None,
    )
    .expect("untracked only");
    assert!(message.contains("No tracked changes"), "{message}");
    assert!(message.contains("- new.txt"), "{message}");
    let _ = std::fs::remove_dir_all(&root);
}
