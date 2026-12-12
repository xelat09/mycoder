use super::*;

#[gpui::test]
fn oneshot_template_override_wins_for_the_default_agent(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder-oneshot-resolver-{}.json",
        std::process::id()
    ));
    std::fs::write(
            &path,
            r#"{"onboarded":true,"agent_prewarm":false,"default_agent":"OpenCode","enabled_agents":["opencode"],"oneshot_templates":{"opencode":"opencode run --model fast \"{prompt}\" < {excerpt}"}}"#,
        )
        .expect("seed settings");
    cx.update(|cx| settings::init(Some(path.clone()), None, cx));
    let template = cx.update(|cx| default_oneshot_or_reason(cx));
    assert_eq!(
        template.ok().as_deref(),
        Some("opencode run --model fast \"{prompt}\" < {excerpt}")
    );
    let _ = std::fs::remove_file(&path);
}

/// Spelling that makes Claude Code **read an `@` reference as a file** (measured on 2026-09-30 by running the bundled claude
/// without an API connection: `@a b/memo 1.txt` attached nothing, while `@"a b/memo 1.txt"` attached the contents).
#[test]
fn mention_tokens_quote_what_claude_code_would_cut_short() {
    assert_eq!(mention_token("src/main.rs"), "@src/main.rs");
    assert_eq!(mention_token("docs/FLEET.md"), "@docs/FLEET.md");
    // It cuts at whitespace (the form that actually failed only read up to `@docs/hospital-ai-features`).
    assert_eq!(
        mention_token("docs/hospital-ai-features scene notes (3).pdf"),
        "@\"docs/hospital-ai-features scene notes (3).pdf\""
    );
    // A path not ending in an ASCII alphanumeric shrinks back at the trailing `\b` (`docs/café` → `docs`).
    assert_eq!(mention_token("docs/café"), "@\"docs/café\"");
    assert_eq!(mention_token("crates/"), "@\"crates/\"");
    // Paths containing `"` cannot be quoted, so pass through as-is (the agent sees the path in the text and reads it itself).
    assert_eq!(mention_token("a \"b\".txt"), "@a \"b\".txt");
}

/// Show candidates only while typing after `@`. Do not show them for email addresses, completed references, or mid-word.
#[test]
fn mention_word_is_read_only_while_typing_after_an_at_sign() {
    let at_end = |text: &str| mention_query_at(text, "");
    assert_eq!(at_end("@"), Some((0, String::new())));
    assert_eq!(
        at_end("Look at @fle"),
        Some(("Look at ".len(), "fle".to_string()))
    );
    // Also opens right after non-ASCII text (a space is inserted on confirm).
    assert_eq!(at_end("é@src"), Some(("é".len(), "src".to_string())));
    // Full-width characters typed with a Japanese IME are also read.
    assert_eq!(at_end("＠ｆｌｅ"), Some((0, "fle".to_string())));
    // Do not open for email addresses, words with spaces, or completed references (trailing space).
    assert_eq!(at_end("mail me at foo@example.com"), None);
    assert_eq!(at_end("@src main"), None);
    assert_eq!(at_end("@src/main.rs "), None);
    // Merely moving the caret back into a completed word does not open it.
    assert_eq!(mention_query_at("@src", "/main.rs"), None);
    // If the character after the word is whitespace, it opens even in a middle line.
    assert_eq!(
        mention_query_at("@doc", " continue"),
        Some((0, "doc".to_string()))
    );
}

/// Confirmation replaces `@word` with `@path `. Insert a space after non-ASCII text (Claude Code treats `@` as a reference
/// only when preceded by start-of-line, whitespace, or `。、？！`).
#[test]
fn accepted_mention_is_separated_so_claude_code_reads_it() {
    assert_eq!(mention_insertion(None, "src/main.rs"), "@src/main.rs ");
    assert_eq!(mention_insertion(Some(' '), "src/main.rs"), "@src/main.rs ");
    assert_eq!(
        mention_insertion(Some('。'), "src/main.rs"),
        "@src/main.rs "
    );
    assert_eq!(
        mention_insertion(Some('é'), "src/main.rs"),
        " @src/main.rs "
    );
    assert_eq!(mention_insertion(Some('é'), "a b.txt"), " @\"a b.txt\" ");
}

/// Candidate order uses the same `ui::rank_items` as ⌘P (filename as label, folder as detail).
/// Verify that the ＋context picker and inline `@` candidates produce consistent results.
#[test]
fn file_candidates_use_the_command_palette_ranking() {
    let files: Vec<SharedString> = vec![
        "crates/workspace/src/workspace/fleet_view.rs".into(),
        "docs/FLEET.md".into(),
        "crates/foo/lib_extra.rs".into(),
    ];
    assert_eq!(
        file_candidates(&files, "fle", 8),
        vec![
            SharedString::from("crates/workspace/src/workspace/fleet_view.rs"),
            SharedString::from("docs/FLEET.md"),
        ]
    );
    assert_eq!(file_candidates(&files, "fle", 1).len(), 1);
    assert!(file_candidates(&files, "zzz", 8).is_empty());
}

/// Filename matches come before directory-name matches (intuitive when only one side matches).
#[test]
fn file_candidates_prefer_basename_matches() {
    let files: Vec<SharedString> = vec![
        "src/very/deep/fleet/helper.rs".into(),
        "notes/meeting.md".into(),
        "FLEET.md".into(),
    ];
    assert_eq!(
        file_candidates(&files, "fleet", 8),
        vec![
            SharedString::from("FLEET.md"),
            SharedString::from("src/very/deep/fleet/helper.rs"),
        ]
    );
}

#[test]
fn a_chip_shows_a_short_readable_name() {
    // Keep relative paths inside the project (so the file's location is clear).
    assert_eq!(context_chip_label("src/main.rs"), "src/main.rs");
    // Files outside the project show only the filename (full path in tooltip). **Regardless of the host OS,**
    // absolute paths in both conventions are treated as absolute (do not use the running OS's rules).
    assert_eq!(context_chip_label("/Users/me/work/notes.md"), "notes.md");
    assert_eq!(context_chip_label(r"C:\Users\me\work\notes.md"), "notes.md");
    assert_eq!(context_chip_label(r"\\\\server\share\notes.md"), "notes.md");
    assert!(looks_absolute("/x") && looks_absolute(r"C:\x") && looks_absolute("D:/x"));
    assert!(!looks_absolute("src/main.rs") && !looks_absolute("x:y"));
    // Pasted images have machine-generated names, so replace them with a readable label.
    assert_eq!(
        context_chip_label("/var/cache/mycoder/chat-paste/paste-123-4.png"),
        i18n::translate("agent.pasted_image").as_str()
    );
}

/// Picked-page elements are only appended to the composer body, not sent (the human reviews and sends).
/// Adding several elements still produces a single draft.
#[gpui::test]
fn design_elements_are_appended_to_the_composer_without_sending(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "design_append");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
            panel
                .composer
                .update(cx, |composer, cx| composer.set_plain_text("Fix this button", cx));
            panel.append_to_composer("### Screen element: button#start\n- Page: http://localhost:5173/", cx);
            panel.append_to_composer("### Screen element: h1\n", cx);
            assert_eq!(
                panel.composer_text(cx),
                "Fix this button\n\n### Screen element: button#start\n- Page: http://localhost:5173/\n\n### Screen element: h1"
            );
            let thread = &panel.threads[panel.active];
            assert!(thread.entries.is_empty(), "not sent");
            assert!(!thread.running);
        });
    if let Err(error) = std::fs::remove_file(settings_path) {
        eprintln!("Could not remove temporary settings: {error}");
    }
}

/// Replacing the composer body wholesale (restored draft, Design elements) shows all lines on the next render.
/// The buffer version starts at 0 both before and after replacement, so the wrap map must be rebuilt or only line 1 appears.
#[gpui::test]
fn replaced_composer_text_shows_every_line(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "composer_lines");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.run_until_parked();
    let one_line = panel.read_with(cx, |panel, cx| panel.composer.read(cx).content_height());
    panel.update(cx, |panel, cx| {
        panel.append_to_composer("one\ntwo\nthree", cx)
    });
    cx.run_until_parked();
    let three_lines = panel.read_with(cx, |panel, cx| panel.composer.read(cx).content_height());
    assert!(
        f32::from(three_lines) >= f32::from(one_line) * 2.5,
        "three lines not shown: {three_lines:?} (one line = {one_line:?})"
    );
    if let Err(error) = std::fs::remove_file(settings_path) {
        eprintln!("Could not remove temporary settings: {error}");
    }
}

/// An image attachment can carry a label on the chip; removing it also removes the label.
#[gpui::test]
fn labeled_images_show_their_label_on_the_chip(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "design_chip");
    let directory = std::env::temp_dir().join(format!(
        "mycoder_design_chip_{}_{}",
        std::process::id(),
        now_unix_ms()
    ));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let path = panel
            .attach_image_in(
                &editor_view::PastedImage {
                    format: gpui::ImageFormat::Png,
                    bytes: vec![1, 2, 3],
                },
                &directory,
                cx,
            )
            .expect("becomes an attachment");
        panel
            .context_labels
            .insert(path.clone(), SharedString::from("◎ button#start"));
        let thread = &panel.threads[panel.active];
        assert_eq!(thread.context, vec![path.clone()]);
        assert_eq!(std::fs::read(path.as_ref()).ok(), Some(vec![1, 2, 3]));
        panel.remove_context(0, cx);
        assert!(
            !panel.context_labels.contains_key(&path),
            "the name disappears when removed"
        );
    });
    if let Err(error) = std::fs::remove_dir_all(&directory) {
        eprintln!("Could not remove the temporary folder: {error}");
    }
    if let Err(error) = std::fs::remove_file(settings_path) {
        eprintln!("Could not remove temporary settings: {error}");
    }
}

/// Even in a restored conversation, "what was asked" is the **last** human utterance (FLEET §3.2-3 / P1 leftover).
/// Do not get pulled in by intermediate assistant messages or tool rows.
#[test]
fn last_prompt_comes_from_the_latest_user_turn() {
    assert_eq!(last_prompt_from_entries(&[]), None);
    let entries = vec![
        Entry::User("Design the rope".into()),
        Entry::Agent("Done".into()),
        Entry::User("Add tests too".into()),
        Entry::Agent("Added".into()),
    ];
    assert_eq!(
        last_prompt_from_entries(&entries).as_deref(),
        Some("Add tests too")
    );
}

/// Do not collapse short input (a "▸ all N lines" chip on a few-line instruction is only noise).
#[test]
fn short_input_is_not_foldable() {
    assert!(!user_entry_foldable("Fix it"));
    assert!(!user_entry_foldable(
        &"line\n".repeat(USER_COLLAPSE_MIN_LINES)
    ));
}

/// Collapsible once the line count exceeds the threshold.
#[test]
fn many_lines_are_foldable() {
    let text = "line\n".repeat(USER_COLLAPSE_MIN_LINES + 1);
    assert!(user_entry_foldable(&text));
}

/// Also collapse a long paste without newlines (it wraps into dozens of lines).
#[test]
fn one_long_line_is_foldable() {
    let text = "a".repeat(USER_COLLAPSE_MIN_BYTES + 1);
    assert!(user_entry_foldable(&text));
}

/// Preview shows the first [`USER_PREVIEW_LINES`] lines plus `…` (so you can tell what was sent).
#[test]
fn preview_keeps_the_head_and_marks_the_rest() {
    let text = (1..=30)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let preview = user_entry_preview(&text);
    assert!(
        preview.starts_with("line 1\nline 2"),
        "show from the start: {preview}"
    );
    assert_eq!(
        preview.lines().count(),
        USER_PREVIEW_LINES,
        "line count matches the threshold: {preview}"
    );
    assert!(preview.ends_with('…'), "indicates there is more: {preview}");
    assert!(
        !preview.contains("line 9"),
        "do not show line 9 onward: {preview}"
    );
}

/// Cut long text without newlines by character count (looking only at lines would leave one giant line).
#[test]
fn preview_clips_a_single_long_line_by_chars() {
    let text = "b".repeat(USER_COLLAPSE_MIN_BYTES * 2);
    let preview = user_entry_preview(&text);
    assert_eq!(
        preview.chars().count(),
        USER_PREVIEW_CHARS + 1,
        "… one character"
    );
}

fn tones(diff: &[(DiffTone, String)]) -> String {
    diff.iter()
        .map(|(tone, text)| {
            let mark = match tone {
                DiffTone::Context => " ",
                DiffTone::Removed => "-",
                DiffTone::Added => "+",
            };
            format!("{mark}{text}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn snap_highlights_never_splits_multibyte_chars() {
    // Crash repro: a run crossing byte 9 inside the multibyte 'é' (bytes 8..10). gpui's layout_line would
    // `split_at(9)` on this run and abort. After sanitizing, all endpoints must land on char boundaries.
    let text = " TextRuné (=font run)";
    let style = HighlightStyle::default();
    let dirty = vec![
        (0..9, style),              // ends inside 'é' (mid-char)
        (9..text.len() + 5, style), // mid-char start + out-of-range end
        (3..3, style),              // empty (discard)
    ];
    let snapped = snap_highlights_to_char_boundaries(text, dirty);
    for (range, _) in &snapped {
        assert!(
            text.is_char_boundary(range.start) && text.is_char_boundary(range.end),
            "run {range:?} does not land on a char boundary",
        );
        assert!(range.start < range.end, "empty run remains");
        assert!(range.end <= text.len(), "out of range");
    }
    // The first run shrinks to before 'é' (byte 8).
    assert_eq!(snapped[0].0, 0..8);
}

#[test]
fn streaming_overlapping_markdown_spans_stay_within_text() {
    // Crash recurrence: nested markdown while streaming (`***bold***` overlaps Strong and Emphasis over
    // the same range; `**`code`**` has Strong containing Code) makes runs overlap, and snapping alone
    // leaves the total run length exceeding the body, so gpui's layout_line aborts via split_at. Passing through
    // combine→snap before drawing leaves runs non-overlapping, ascending, on char boundaries, with total ≤ body length.
    let text = "bold code";
    let style = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    // Equivalent to `***bold code***`: Strong and Emphasis overlap over the whole range (total 2× body length).
    let overlapping = vec![(0..text.len(), style), (0..text.len(), style)];
    let combined = gpui::combine_highlights(overlapping, std::iter::empty()).collect::<Vec<_>>();
    let runs = snap_highlights_to_char_boundaries(text, combined);

    let mut covered = 0usize;
    let mut prev_end = 0usize;
    for (range, _) in &runs {
        assert!(
            text.is_char_boundary(range.start) && text.is_char_boundary(range.end),
            "run {range:?} does not land on a char boundary",
        );
        assert!(range.start < range.end, "empty run");
        assert!(range.end <= text.len(), "out-of-range run {range:?}");
        assert!(range.start >= prev_end, "overlapping run {range:?}");
        prev_end = range.end;
        covered += range.len();
    }
    assert!(
        covered <= text.len(),
        "total run length {covered} exceeds body length {} (layout_line would abort)",
        text.len(),
    );
}

#[test]
fn word_range_in_selects_word_cjk_and_underscore() {
    // English words: the same word both mid-word and at the boundary right after it (same rules as editor_core::word_range_at).
    assert_eq!(word_range_in("hello world", 2), (0, 5));
    assert_eq!(word_range_in("hello world", 5), (0, 5)); // boundary right after a word selects that word
    assert_eq!(word_range_in("hello world", 8), (6, 11));
    // Underscores count as word characters (select an identifier as one word).
    assert_eq!(word_range_in("foo_bar", 3), (0, 7));
    // A contiguous run of CJK characters is selected as one word.
    assert_eq!(word_range_in("αβγAPI", 0), (0, "αβγAPI".len()));
    // No selection on symbols/whitespace (empty range).
    assert_eq!(word_range_in("a - b", 2), (2, 2));
    // Clamp offset to the end (no panic even when out of range).
    assert_eq!(word_range_in("hi", 99), (0, 2));
}

#[test]
fn digest_tail_takes_last_sentences() {
    // Flatten only the last two sentences of the final paragraph into one line (P1 material ②).
    let text = "## Conclusion\n\nIntermediate explanation. This is a long preamble. Here is the final decision. Next, write tests.";
    assert_eq!(
        digest_tail(text).unwrap().as_ref(),
        "Here is the final decision. Next, write tests."
    );
    // Split English sentences at period + space (do not split on `.` inside paths like `src/main.rs`).
    let english = "Refactored src/main.rs cleanly. All tests pass now.";
    assert_eq!(digest_tail(english).unwrap().as_ref(), english);
    // Empty or whitespace-only yields None.
    assert_eq!(digest_tail("  \n "), None);
    // Long text collapses to the last 140 chars with …; newlines become one space.
    let long = format!("{}. done", "a".repeat(200));
    let digest = digest_tail(&long).unwrap();
    assert!(digest.starts_with('…'));
    assert!(digest.chars().count() <= 141);
    assert!(!digest_tail("line one\nstill more").unwrap().contains('\n'));
}

/// The pinned "current question" is always one line by default. A long input with newlines used to grow the band and
/// push the answer off screen (reported 2026-09-11), so guarantee the collapsed-side height.
#[test]
fn pinned_prompt_folds_to_one_line_and_expands_on_request() {
    let prompt = "Fix the ACP pinned band\n\n- shrink when long\n- click to expand";
    let (folded, foldable) = pinned_prompt_body(prompt, false);
    assert!(foldable, "foldable, so show ▸");
    assert!(!folded.contains('\n'), "collapsed side is always one line");
    assert_eq!(folded.as_ref(), "Fix the ACP pinned band …");

    let (full, _) = pinned_prompt_body(prompt, true);
    assert_eq!(full.as_ref(), prompt, "expanded shows the full text");

    // A short one-line question is unchanged when collapsed, so no control is shown.
    let (body, foldable) = pinned_prompt_body("Fix it", false);
    assert!(!foldable);
    assert_eq!(body.as_ref(), "Fix it");
}

#[test]
fn flatten_digest_line_folds_multiline_tool_titles() {
    // Multi-line shell commands collapse to the first line + … (so the working line never grows vertically).
    assert_eq!(
        flatten_digest_line("cargo build \\\n  --release \\\n  -p mycoder").as_ref(),
        "cargo build \\ …"
    );
    // A single line over 100 chars is truncated with … (the generating line has no truncate and wraps).
    let long = "x".repeat(200);
    let flat = flatten_digest_line(&long);
    assert_eq!(flat.chars().count(), 100 + " …".chars().count());
    // A short single line is unchanged; trim leading/trailing whitespace.
    assert_eq!(flatten_digest_line("  Bash(ls)  ").as_ref(), "Bash(ls)");
}

#[test]
fn claude_cat_heredoc_is_compacted_into_a_file_write_step() {
    let title = r#"cd /Users/daichi/Work/experience/new-vc; cat > src/tinyvc/data/acoustic_dataset.py <<'PYEOF'
"""Stage B dataset."""

import torch
PYEOF"#;
    assert_eq!(
        compact_shell_heredoc(title),
        Some(CompactHeredoc::Write {
            path: "src/tinyvc/data/acoustic_dataset.py".to_string(),
            append: false,
            content: "\"\"\"Stage B dataset.\"\"\"\n\nimport torch".to_string(),
        })
    );
}

#[test]
fn wrapped_claude_heredoc_is_compacted_but_other_commands_are_not() {
    let title = "Bash(cat >> 'notes.txt' <<EOF\nnext\nEOF)";
    assert_eq!(
        compact_shell_heredoc(title),
        Some(CompactHeredoc::Write {
            path: "notes.txt".to_string(),
            append: true,
            content: "next".to_string(),
        })
    );
    assert_eq!(compact_shell_heredoc("cat README.md"), None);
    // A `<<` without a terminator is not a heredoc (do not collapse false positives like `grep "a<<b"`).
    assert_eq!(compact_shell_heredoc("python3 - <<'PY'\nprint(1)"), None);
}

/// A script piped to stdin (`python3 - <<'PY'`) keeps **only the command in the heading** and
/// routes the body to the expandable area. Without this, the full script takes over the transcript (reported 2026-09-11).
#[test]
fn stdin_script_heredoc_keeps_the_command_and_folds_the_body() {
    assert_eq!(
        compact_shell_heredoc("python3 - <<'PY'\nimport pathlib\nprint(1)\nPY"),
        Some(CompactHeredoc::Script {
            command: "python3 -".to_string(),
            content: "import pathlib\nprint(1)".to_string(),
        })
    );
}

/// Keep commands following the heredoc in the heading (do not collapse them away). A `cat >` in this case would also
/// lose the follow-up if labeled "write", so show the command instead.
#[test]
fn commands_after_the_heredoc_stay_visible_in_the_label() {
    assert_eq!(
        compact_shell_heredoc("python3 - <<'PY'\nprint(1)\nPY\ncargo test -p agent_panel"),
        Some(CompactHeredoc::Script {
            command: "python3 -\ncargo test -p agent_panel".to_string(),
            content: "print(1)".to_string(),
        })
    );
    assert_eq!(
        compact_shell_heredoc("cat > a.txt <<EOF\nx\nEOF\nls"),
        Some(CompactHeredoc::Script {
            command: "cat > a.txt\nls".to_string(),
            content: "x".to_string(),
        })
    );
}

#[test]
fn diff_trims_common_prefix_and_suffix() {
    // A single middle-line change → surrounding lines are context, only the middle is -/+.
    let old = "a\nb\nc\nd\ne";
    let new = "a\nb\nX\nd\ne";
    let result = tones(&compact_line_diff(Some(old), new));
    assert_eq!(result, " a\n b\n-c\n+X\n d\n e");
}

#[test]
fn diff_new_file_is_all_added() {
    let result = compact_line_diff(None, "l1\nl2");
    assert_eq!(result.len(), 2);
    assert!(result
        .iter()
        .all(|(tone, _)| matches!(tone, DiffTone::Added)));
}

#[test]
fn diff_caps_large_blocks_with_summary() {
    // Adding 30 lines → 14 lines plus one "N more lines" summary (wording is locale-dependent, so check numbers).
    let new: String = (0..30).map(|i| format!("line{i}\n")).collect();
    let result = compact_line_diff(Some(""), &new);
    assert_eq!(result.len(), 15); // 14 + summary
    let summary = &result.last().unwrap().1;
    assert!(
        summary.contains("16"),
        "summary includes the remaining count: {summary}"
    );
    assert!(
        !summary.starts_with("line"),
        "summary line is not body text: {summary}"
    );
}

/// Short output is unchanged and the line count is returned as-is.
#[test]
fn short_tool_output_is_left_alone() {
    let (text, lines) = cap_output("ok\ndone\n");
    assert_eq!(text, "ok\ndone");
    assert_eq!(lines, 2);
}

/// Long output keeps **both ends**, so neither the head of `Read` nor the tail of `cargo build` is lost.
#[test]
fn long_tool_output_keeps_both_ends() {
    let source: String = (0..1000).map(|i| format!("line{i}\n")).collect();
    let (text, lines) = cap_output(&source);
    assert_eq!(lines, 1000, "return the line count before rounding");
    assert!(text.contains("line0"), "head is kept: {}", &text[..40]);
    assert!(text.contains("line999"), "tail is kept");
    assert!(!text.contains("line500"), "middle is collapsed");
    assert!(
        text.lines().count() < 250,
        "displayed body fits within both ends: {}",
        text.lines().count()
    );
}

/// **The collapsed summary shows the size before rounding** (2026-09-05 user complaint: "it doesn't collapse nicely").
/// It used to count after rounding to the last 24 lines, so a 1000-line output looked like "24 lines".
#[test]
fn collapsed_summary_reports_the_original_size() {
    let source: String = (0..1000).map(|i| format!("line{i}\n")).collect();
    let (text, lines) = cap_output(&source);
    let summary = step_result_summary(&text, lines.max(text.lines().count()));
    assert!(
        summary.contains("1000"),
        "summary shows the original line count: {summary}"
    );
}

#[test]
fn human_tokens_formats_thousands() {
    assert_eq!(human_tokens(999), "999");
    assert_eq!(human_tokens(23_400), "23.4k");
    assert_eq!(human_tokens(200_000), "200k");
}

#[test]
fn human_elapsed_adds_hours_and_minutes() {
    assert_eq!(human_elapsed(45), "45s");
    assert_eq!(human_elapsed(60), "1m 0s");
    assert_eq!(human_elapsed(83), "1m 23s");
    assert_eq!(human_elapsed(3600), "1h 0m 0s");
    assert_eq!(human_elapsed(3723), "1h 2m 3s");
}

#[test]
fn closed_transcript_releases_entries_and_restores_full_tool_output() {
    let mut thread = Thread::empty("stash", 0);
    thread.entries = vec![
        Entry::User("request".into()),
        Entry::Step {
            id: Some("call-1".into()),
            tool: "Edit".into(),
            args: "args".into(),
            result: Some("result".repeat(100_000).into()),
            result_lines: 100_000,
            diffs: vec![PermissionDiff {
                path: "a.rs".into(),
                old_text: Some("before".into()),
                new_text: "after".into(),
            }],
            parent: None,
        },
    ];
    let expected = serde_json::to_value(&thread.entries).unwrap();
    let mut closed = ClosedThread::new(thread);
    assert!(closed.thread.entries.is_empty());
    assert_eq!(closed.thread.entries.capacity(), 0);
    let path = closed.transcript.as_ref().unwrap().to_path_buf();
    assert!(path.exists());
    closed.restore_entries().unwrap();
    assert_eq!(
        serde_json::to_value(&closed.thread.entries).unwrap(),
        expected
    );
    assert_eq!(closed.thread.last_prompt.as_deref(), Some("request"));
    assert!(!path.exists());
}

#[test]
fn failed_transcript_restore_keeps_retry_state() {
    let mut thread = Thread::empty("stash", 0);
    thread.entries.push(Entry::Agent("body".into()));
    let mut closed = ClosedThread::new(thread);
    let path = closed.transcript.as_ref().unwrap().to_path_buf();
    let contents = std::fs::read(&path).unwrap();
    std::fs::write(&path, "broken").unwrap();
    assert!(closed.restore_entries().is_err());
    assert!(closed.transcript.is_some());
    std::fs::write(&path, contents).unwrap();
    closed.restore_entries().unwrap();
    assert!(matches!(&closed.thread.entries[0], Entry::Agent(text) if text.as_ref() == "body"));
}

#[test]
fn streaming_markdown_cache_bounds_source_bytes() {
    let mut cache = MarkdownBlockCache::default();
    let mut text = "a".repeat(32 * 1024);
    for _ in 0..100 {
        text.push('b');
        cache.parse(&text);
        assert!(
            cache.order.iter().map(|key| key.len).sum::<usize>() <= TRANSCRIPT_CACHE_SOURCE_BYTES
        );
    }
    assert!(cache.blocks.len() < MarkdownBlockCache::CAPACITY);
    let count = cache.blocks.len();
    let oversized = "x".repeat(TRANSCRIPT_CACHE_SOURCE_BYTES + 1);
    assert!(!cache.parse(&oversized).is_empty());
    assert_eq!(cache.blocks.len(), count);
}

#[test]
fn tool_location_infers_language_with_line_and_quotes() {
    assert_eq!(
        infer_language_from_tool_argument("src/main.rs:42:7"),
        Some(lang::LanguageId::Rust)
    );
    assert_eq!(
        infer_language_from_tool_argument("Read (config/app.yaml)"),
        Some(lang::LanguageId::Yaml)
    );
    assert_eq!(infer_language_from_tool_argument("cargo test"), None);
}

#[test]
fn acp_syntax_cache_reuses_and_bounds_entries() {
    let mut cache = SyntaxHighlightCache::default();
    let source = "fn main() { let value = 1; }";
    let first = cache.highlight(lang::LanguageId::Rust, source);
    let second = cache.highlight(lang::LanguageId::Rust, source);
    assert!(!first.is_empty());
    assert_eq!(first, second);
    assert_eq!(cache.highlighters.len(), 1);
    assert_eq!(cache.spans.len(), 1);

    let markdown = cache.highlight(
        lang::LanguageId::Markdown,
        "# Title\n\nA **strong** value.\n",
    );
    assert!(markdown
        .iter()
        .any(|span| span.kind == lang::HighlightKind::Heading));

    for index in 0..(SyntaxHighlightCache::CAPACITY + 8) {
        cache.highlight(
            lang::LanguageId::Rust,
            &format!("fn generated_{index}() {{}}"),
        );
    }
    assert!(cache.spans.len() <= SyntaxHighlightCache::CAPACITY);
}

#[test]
fn markdown_block_cache_reuses_and_bounds_entries() {
    let mut cache = MarkdownBlockCache::default();
    let source = "# Result\n\nA **cached** paragraph.\n";
    let first = cache.parse(source);
    let second = cache.parse(source);
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(cache.blocks.len(), 1);

    for index in 0..(MarkdownBlockCache::CAPACITY + 8) {
        cache.parse(&format!("## Generated {index}\n"));
    }
    assert!(cache.blocks.len() <= MarkdownBlockCache::CAPACITY);
}

#[test]
fn previous_user_entry_follows_prompt_boundaries() {
    let entries = vec![
        Entry::User("first".into()),
        Entry::Agent("answer".into()),
        Entry::User("second".into()),
        Entry::Agent("long answer".into()),
    ];

    assert_eq!(previous_user_entry_index(&entries, 4), Some(2));
    assert_eq!(previous_user_entry_index(&entries, 2), Some(0));
    assert_eq!(previous_user_entry_index(&entries, 0), None);
    assert_eq!(previous_user_entry_index(&entries, usize::MAX), Some(2));
}

/// Message rail (O17): marks per utterance only when there are three or more. Position is divided by entry order,
/// and only the instruction currently being read (the preceding utterance under the top) is current.
#[test]
fn message_rail_marks_each_prompt() {
    let short = vec![
        Entry::User("a".into()),
        Entry::Agent("b".into()),
        Entry::User("c".into()),
    ];
    assert!(
        message_rail_marks(&short, 0).is_empty(),
        "no marks for only two utterances"
    );
    let entries = vec![
        Entry::User("first".into()),
        Entry::Agent("answer".into()),
        Entry::User("second".into()),
        Entry::Agent("long answer".into()),
        Entry::User("third".into()),
    ];
    let marks = message_rail_marks(&entries, 3);
    assert_eq!(
        marks.iter().map(|mark| mark.entry).collect::<Vec<_>>(),
        vec![0, 2, 4]
    );
    assert_eq!(
        marks.iter().map(|mark| mark.position).collect::<Vec<_>>(),
        vec![0.0, 0.5, 1.0]
    );
    assert_eq!(
        marks.iter().map(|mark| mark.current).collect::<Vec<_>>(),
        vec![false, true, false],
        "top is over the second answer, so the second instruction is being read"
    );
}

#[gpui::test]
fn the_message_rail_appears_with_enough_prompts(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "message-rail");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.threads[active].entries = vec![
            Entry::User("a".into()),
            Entry::Agent("b".into()),
            Entry::User("c".into()),
        ];
        assert!(panel.render_message_rail(cx).is_none());
        panel.threads[active].entries.push(Entry::User("d".into()));
        assert!(panel.render_message_rail(cx).is_some());
    });
    let _ = std::fs::remove_file(settings_path);
}

#[gpui::test]
fn rename_dialog_trims_name_and_ignores_empty_input(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "rename_dialog");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let index = panel.active;
        let original = panel.threads[index].name.clone();
        let theme = panel.theme.clone();
        let color = panel.threads[index].color;
        let editor = cx.new(|cx| {
            let mut editor = EditorView::plain(theme, color, true, cx);
            editor.set_plain_text("  New thread name  ", cx);
            editor
        });
        panel.renaming = Some((index, editor));
        assert!(panel.render_rename_dialog(cx).is_some());
        panel.confirm_rename(cx);
        assert_eq!(panel.threads[index].name.as_ref(), "New thread name");
        assert!(panel.threads[index].name_is_custom);

        let theme = panel.theme.clone();
        let editor = cx.new(|cx| {
            let mut editor = EditorView::plain(theme, color, true, cx);
            editor.set_plain_text("   \n  ", cx);
            editor
        });
        panel.renaming = Some((index, editor));
        panel.confirm_rename(cx);
        assert_eq!(
            panel.threads[index].name.as_ref(),
            "New thread name",
            "empty input keeps the previous name (original: {original})"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

#[gpui::test]
fn transcript_focus_dispatches_copy_to_panel(cx: &mut gpui::TestAppContext) {
    let settings_path = std::env::temp_dir().join(format!(
        "mycoder_agent_copy_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));

    // The normal startup transcript is empty (demo seeds removed, 2026-08-17), so the test pushes the body to copy itself
    // (added before the first render so it appears in transcript_regions).
    let (panel, cx) = cx.add_window_view(|_window, cx| {
        let mut panel = AgentPanel::new(Theme::dark(), cx);
        if let Some(thread) = panel.threads.get_mut(panel.active) {
            thread
                .entries
                .push(Entry::Agent("body for copy check".into()));
        }
        panel
    });
    let expected = panel.update(cx, |panel, _cx| {
        let regions = panel.transcript_regions.borrow();
        let first = regions
            .first()
            .expect("transcript has selectable body text");
        let text = first.text.to_string();
        panel.transcript_selection = Some(TranscriptSelection {
            start: TranscriptPoint {
                region: first.id,
                offset: 0,
            },
            end: TranscriptPoint {
                region: first.id,
                offset: first.text.len(),
            },
            selecting: false,
        });
        text
    });
    let focus = panel.read_with(cx, |panel, _cx| panel.transcript_focus.clone());
    cx.update(|window, cx| {
        focus.focus(window, cx);
        focus.dispatch_action(&editor_view::Copy, window, cx);
    });

    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(expected)
    );
    let _ = std::fs::remove_file(settings_path);
}

/// Regression: the trailing body **while generating** is also on the same selectable path (`push_selectable`) as past text,
/// so drag selection and ⌘C can copy it (previously generation used a separate unselectable StreamingTextView view;
/// unified 2026-08-26). Use long text (>256 chars) so reveal completes immediately, avoiding nondeterminism from the typewriter clock
/// (a new stream over 256 chars is shown fully without retyping; also fully shown under reduce/inactive).
#[gpui::test]
fn live_streaming_text_is_selectable(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "live_select");
    let live_text = "a".repeat(300); // one paragraph, 300 chars (>256 = immediate full reveal)
    let (panel, cx) = cx.add_window_view(|_window, cx| {
        let mut panel = AgentPanel::new(Theme::dark(), cx);
        if let Some(thread) = panel.threads.get_mut(panel.active) {
            thread.running = true; // simulate generating
            thread.entries.push(Entry::Agent(live_text.clone().into()));
        }
        panel
    });
    let copied = panel.update(cx, |panel, _cx| {
        assert!(
            panel.live_reveal >= 300,
            "long new stream is revealed immediately"
        );
        let regions = panel.transcript_regions.borrow();
        let live = regions
            .last()
            .expect("generated body appears in a selectable region");
        assert_eq!(
            live.text.as_ref(),
            live_text,
            "the whole generated body is selectable as one region"
        );
        let end = live.text.len();
        let live_region = live.id;
        let first_region = regions
            .iter()
            .map(|region| region.id)
            .min()
            .expect("there is at least one region");
        drop(regions);
        panel.transcript_selection = Some(TranscriptSelection {
            start: TranscriptPoint {
                region: first_region,
                offset: 0,
            },
            end: TranscriptPoint {
                region: live_region,
                offset: end,
            },
            selecting: false,
        });
        panel.transcript_selected_text()
    });
    assert!(
        copied.is_some_and(|text| text.contains(&live_text)),
        "generated body is included in the selected text (= copyable with ⌘C)"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// Reuse body Entities even when scrolling changes the order of visible items.
/// Building the same item multiple times for measurement and painting requires separate TextLayouts.
#[gpui::test]
fn transcript_text_cache_survives_visible_range_changes(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "scroll_text_cache");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.run_until_parked();
    panel.update_in(cx, |panel, window, cx| {
        let frame = |panel: &mut AgentPanel,
                     window: &mut gpui::Window,
                     items: &[usize],
                     cx: &mut Context<AgentPanel>| {
            // Initialize in-frame registrations via the same path as real drawing.
            let _transcript = panel.render_transcript(window, cx);
            for &item in items {
                panel
                    .transcript_region_cursor
                    .set(RegionId { item, sub: 0 });
                let text = if item == 11 || item == 12 {
                    "same body repeated".into()
                } else {
                    format!("body {item} repeated").into()
                };
                let _element = panel.selectable_text(text, cx);
            }
            panel
                .transcript_regions
                .borrow()
                .iter()
                .map(|region| region.styled.clone())
                .collect::<Vec<_>>()
        };
        let first = frame(panel, window, &[10, 11, 11, 12], cx);
        assert_ne!(
            first[0].entity_id(),
            first[1].entity_id(),
            "different items use different layouts"
        );
        assert_ne!(
            first[1].entity_id(),
            first[2].entity_id(),
            "duplicate measurements in the same frame are also separate"
        );
        let scrolled = frame(panel, window, &[11, 11, 12, 13], cx);
        assert_eq!(
            first[1].entity_id(),
            scrolled[0].entity_id(),
            "reuse even when the visible range moves"
        );
        assert_eq!(first[2].entity_id(), scrolled[1].entity_id());
        assert_eq!(first[3].entity_id(), scrolled[2].entity_id());
        let reversed = frame(panel, window, &[12, 11, 11, 10], cx);
        assert_eq!(
            first[0].entity_id(),
            reversed[3].entity_id(),
            "reuse even in the reverse order of tail-following"
        );
        assert_eq!(first[1].entity_id(), reversed[1].entity_id());
        assert_eq!(first[2].entity_id(), reversed[2].entity_id());
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Deliver real wheel events and verify the displayed position updates from List notifications alone.
#[gpui::test]
fn transcript_wheel_scroll_updates_view_and_reuses_text(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "scroll_reuse_wheel");
    let (panel, cx) = cx.add_window_view(|_window, cx| {
        let mut panel = AgentPanel::new(Theme::dark(), cx);
        let active = panel.active;
        panel.threads[active].entries = (0..12)
            .map(|index| {
                Entry::Agent(
                    format!("Body paragraph {index} here.\n\nSecond paragraph {index} here.")
                        .into(),
                )
            })
            .collect();
        panel.reset_transcript_list(true);
        panel
    });
    cx.simulate_resize(gpui::size(px(600.), px(800.)));
    cx.run_until_parked();
    let (position, before, entities) = panel.update(cx, |panel, _cx| {
        let entities: HashSet<_> = panel
            .transcript_regions
            .borrow()
            .iter()
            .map(|region| region.styled.entity_id())
            .collect();
        (
            panel.transcript_list.viewport_bounds().center(),
            panel.transcript_list.logical_scroll_top(),
            entities,
        )
    });
    cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(120.))),
        ..Default::default()
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        let after = panel.transcript_list.logical_scroll_top();
        assert!(
            after.item_ix < before.item_ix
                || (after.item_ix == before.item_ix
                    && after.offset_in_item < before.offset_in_item),
            "wheel moves to older body text"
        );
        assert!(
            panel.render_jump_to_latest(cx).is_some(),
            "the go-to-latest button also updates"
        );
        let regions = panel.transcript_regions.borrow();
        assert!(
            regions.iter().any(|region| region.bounds.get().is_some()
                && entities.contains(&region.styled.entity_id())),
            "reuse the displayed body Entity"
        );
        // Text can be picked up from the post-scroll position (do not use stale TextLayout coordinates).
        let region = regions
            .iter()
            .find(|region| region.bounds.get().is_some())
            .unwrap();
        let point = region.bounds.get().unwrap().center();
        let expected = region.id;
        drop(regions);
        assert_eq!(
            panel.transcript_point_at(point, cx).unwrap().region,
            expected
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Regression: clicking the transcript does not crash even on a region `list` **drew only to measure height**
/// (v0.1.15 crash, 2026-09-11). `list` draws only the visible range and draws off-screen entries only to
/// measure and discard them (i.e. no on-screen position). Moreover, tail-following draws bottom-to-top,
/// so the old hit test, which assumed "registration order = screen order", hit two bugs: (1) grabbing the bounds of a region
/// with no position and panicking, and (2) any press anywhere returned the bottom entry's start.
#[gpui::test]
fn transcript_hit_test_skips_unpainted_regions(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "transcript_hit");
    let (panel, cx) = cx.add_window_view(|_window, cx| {
        let mut panel = AgentPanel::new(Theme::dark(), cx);
        if let Some(thread) = panel.threads.get_mut(panel.active) {
            for index in 0..40 {
                thread
                    .entries
                    .push(Entry::Agent(format!("body line {index}").into()));
            }
        }
        panel
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        {
            let regions = panel.transcript_regions.borrow();
            let painted = regions
                .iter()
                .filter(|region| region.bounds.get().is_some())
                .count();
            assert!(
                painted > 0 && painted < regions.len(),
                "of the {} pushed regions, only visible ones were painted (actually {painted})",
                regions.len()
            );
        }
        // Any press anywhere is safe (the old implementation panicked below the bottom region).
        let points: Vec<TranscriptPoint> = [0., 80., 300., 700., 2000.]
            .into_iter()
            .map(|y| {
                panel
                    .transcript_point_at(gpui::point(px(100.), px(y)), cx)
                    .expect("a painted region exists, so a point is returned")
            })
            .collect();
        // Pressing lower yields a later point = scanning in screen order, not registration order.
        assert!(
            points.windows(2).all(|pair| pair[0] <= pair[1]),
            "not in screen order: {points:?}"
        );
        assert!(
            points[0].region < points[points.len() - 1].region,
            "top and bottom were rounded into the same region: {points:?}"
        );
        // Copy also joins in screen order (top → bottom); registration order would join backwards.
        let regions = panel.transcript_regions.borrow();
        let first = regions.iter().map(|region| region.id).min().unwrap();
        let last = regions.iter().map(|region| region.id).max().unwrap();
        let last_len = regions
            .iter()
            .find(|region| region.id == last)
            .map(|region| region.text.len())
            .unwrap();
        drop(regions);
        panel.transcript_selection = Some(TranscriptSelection {
            start: TranscriptPoint {
                region: first,
                offset: 0,
            },
            end: TranscriptPoint {
                region: last,
                offset: last_len,
            },
            selecting: false,
        });
        let copied = panel
            .transcript_selected_text()
            .expect("copy of full selection");
        let zero = copied.find("body line 0").expect("first entry is included");
        let one = copied.find("body line 1").expect("next entry is included");
        assert!(zero < one, "not joined in screen order:\n{copied}");
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Submit while running queues the prompt instead of sending immediately (no new User entry).
/// Cancellation empties the queue. Auto-flush on turn completion needs a session, so it is not checked here.
#[gpui::test]
fn submit_queues_prompt_while_running(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "queue");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.threads[active].running = true; // simulate generating
        let entries_before = panel.threads[active].entries.len();
        panel.composer.update(cx, |composer, cx| {
            composer.set_plain_text("Next instruction", cx)
        });
        panel.submit(cx);
        let thread = &panel.threads[active];
        assert_eq!(thread.queued_prompts, vec!["Next instruction".to_string()]);
        assert_eq!(thread.entries.len(), entries_before, "not sent immediately");
        assert!(thread.running, "still running");
        panel.remove_queued_prompt(0, cx);
        assert!(panel.threads[active].queued_prompts.is_empty());
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Send a human utterance to a specified thread from outside (change-review note). Without stealing the displayed tab,
/// it remains a User entry in the transcript. If generating, queue it and flush on that thread's turn completion,
/// even in a background tab.
#[gpui::test]
fn send_user_prompt_to_reaches_a_background_thread_without_switching(
    cx: &mut gpui::TestAppContext,
) {
    let settings_path = std::env::temp_dir().join(format!(
        "mycoder_agent_send_to_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(
        &settings_path,
        r#"{"onboarded":true,"agent_prewarm":false}"#,
    )
    .unwrap();
    cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let shown = panel.active;
        let target = panel.new_thread_index(cx);
        panel.switch_thread(shown, cx);
        assert_ne!(shown, target);
        let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.threads[target].command_tx = Some(command_tx);
        panel.dest_cwd = Some(std::env::temp_dir());

        assert!(panel.send_user_prompt_to(target, "Review comment (1 item)".into(), cx));
        assert_eq!(panel.active, shown, "do not steal the displayed tab");
        assert!(matches!(
            panel.threads[target].entries.last(),
            Some(Entry::User(text)) if text.as_ref() == "Review comment (1 item)"
        ));
        match command_rx.try_recv() {
            Ok(SessionCommand::Prompt(text)) => assert_eq!(text, "Review comment (1 item)"),
            other => panic!("prompt was not sent: {other:?}"),
        }

        // While generating, queue it. On turn completion it flushes even in a background tab.
        assert!(panel.threads[target].running);
        assert!(panel.send_user_prompt_to(target, "second message".into(), cx));
        assert_eq!(
            panel.threads[target].queued_prompts,
            vec!["second message".to_string()]
        );
        panel.on_event(
            target,
            AgentEvent::TurnEnded {
                reason: TurnEnd::Completed,
            },
            cx,
        );
        assert!(panel.threads[target].queued_prompts.is_empty());
        match command_rx.try_recv() {
            Ok(SessionCommand::Prompt(text)) => assert_eq!(text, "second message"),
            other => panic!("queued prompt was not flushed: {other:?}"),
        }
        assert_eq!(panel.active, shown);
        assert!(
            !panel.send_user_prompt_to(99, "x".into(), cx),
            "nonexistent thread returns false"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Test helper for queued "Now": manually attach a send channel to a running active thread and queue a prompt.
/// Open with settings that do not launch real agents (auto-naming, summary, prewarm) at turn end.
fn running_thread_with_queue<'a>(
    cx: &'a mut gpui::TestAppContext,
    label: &str,
    steerable: bool,
    queue: &[&str],
) -> (
    Entity<AgentPanel>,
    &'a mut gpui::VisualTestContext,
    mpsc::UnboundedReceiver<SessionCommand>,
    PathBuf,
) {
    let settings_path = std::env::temp_dir().join(format!(
        "mycoder_agent_{label}_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false,"agent_auto_name":false,"tier2_summaries":false}"#,
        )
        .expect("can write test settings");
    cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let (command_tx, command_rx) = mpsc::unbounded::<SessionCommand>();
    panel.update(cx, |panel, _cx| {
        let active = panel.active;
        panel.dest_cwd = Some(std::env::temp_dir());
        let thread = &mut panel.threads[active];
        thread.command_tx = Some(command_tx);
        thread.running = true;
        thread.steerable = steerable;
        thread.queued_prompts = queue.iter().map(|prompt| prompt.to_string()).collect();
    });
    (panel, cx, command_rx, settings_path)
}

fn last_user_text(panel: &AgentPanel) -> Option<String> {
    panel.threads[panel.active]
        .entries
        .iter()
        .rev()
        .find_map(|entry| match entry {
            Entry::User(text) => Some(text.to_string()),
            _ => None,
        })
}

/// "Now" for a steerable agent: send `Steer` without stopping the turn (no `Cancel`).
/// Until accepted (`Injected`), keep it out of the transcript and wait at the top of the card. Once accepted,
/// it enters **the transcript tail at that moment** as a human utterance and the turn keeps running. The remaining queued prompts
/// flush at turn end. "Now" is disabled while waiting.
#[gpui::test]
fn queued_now_steers_into_the_running_turn_when_advertised(cx: &mut gpui::TestAppContext) {
    let (panel, cx, mut command_rx, settings_path) = running_thread_with_queue(
        cx,
        "steer_now",
        true,
        &["Next: tests", "Fix the README too"],
    );
    panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.on_event(active, AgentEvent::AgentChunk("body being written".into()), cx);
            let entries_before = panel.threads[active].entries.len();
            panel.send_queued_now(1, cx);
            let id = match command_rx.try_recv() {
                Ok(SessionCommand::Steer { id, text, images }) => {
                    assert_eq!(text, "Fix the README too");
                    assert!(images.is_empty());
                    id
                }
                other => panic!("expected Steer: {other:?}"),
            };
            assert!(command_rx.try_recv().is_err(), "do not send Cancel");
            let thread = &panel.threads[active];
            assert_eq!(thread.queued_prompts, vec!["Next: tests".to_string()]);
            assert_eq!(
                thread.steering.as_ref().map(|steer| steer.prompt.as_str()),
                Some("Fix the README too")
            );
            assert_eq!(thread.entries.len(), entries_before, "do not show until accepted");
            assert!(thread.running);

            // One at a time while waiting (pressing sends nothing).
            panel.send_queued_now(0, cx);
            assert!(command_rx.try_recv().is_err(), "do not send a second one");

            panel.on_event(
                active,
                AgentEvent::Steered {
                    id,
                    outcome: SteerOutcome::Injected,
                },
                cx,
            );
            let thread = &panel.threads[active];
            assert!(thread.steering.is_none());
            assert!(thread.running, "continuation of the same turn");
            assert!(
                matches!(thread.entries.last(), Some(Entry::User(text)) if text.as_ref() == "Fix the README too"),
                "enters the transcript tail as a human utterance"
            );
            assert_eq!(
                thread.last_prompt.as_ref().map(|prompt| prompt.as_ref()),
                Some("Fix the README too")
            );
            // The body after steering becomes a new body below the steering.
            panel.on_event(active, AgentEvent::AgentChunk("Understood".into()), cx);
            assert!(matches!(
                panel.threads[active].entries.last(),
                Some(Entry::Agent(text)) if text.as_ref() == "Understood"
            ));
            assert!(command_rx.try_recv().is_err());

            panel.on_event(
                active,
                AgentEvent::TurnEnded {
                    reason: TurnEnd::Completed,
                },
                cx,
            );
            match command_rx.try_recv() {
                Ok(SessionCommand::Prompt(text)) => assert_eq!(text, "Next: tests"),
                other => panic!("remaining queued prompt was not flushed: {other:?}"),
            }
        });
    let _ = std::fs::remove_file(settings_path);
}

/// "Now" for an agent without steering support works as before: move the line to the head, interrupt, and send after it closes.
/// A slash-command line is sent with an interrupt even for steerable agents (it only works at turn start).
#[gpui::test]
fn queued_now_interrupts_then_resends_without_the_advertisement(cx: &mut gpui::TestAppContext) {
    for (steerable, prompt) in [(false, "Fix the README too"), (true, "/compact")] {
        let (panel, cx, mut command_rx, settings_path) =
            running_thread_with_queue(cx, "interrupt_now", steerable, &["Next: tests", prompt]);
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.send_queued_now(1, cx);
            assert!(
                matches!(command_rx.try_recv(), Ok(SessionCommand::Cancel)),
                "interrupt (steerable={steerable})"
            );
            assert_eq!(
                panel.threads[active].queued_prompts,
                vec![prompt.to_string(), "Next: tests".to_string()],
                "pressed line moved to the head"
            );
            assert!(panel.threads[active].steering.is_none());
            panel.on_event(
                active,
                AgentEvent::TurnEnded {
                    reason: TurnEnd::Interrupted,
                },
                cx,
            );
            match command_rx.try_recv() {
                Ok(SessionCommand::Prompt(text)) => assert_eq!(text, prompt),
                other => panic!("did not re-send after interrupt: {other:?}"),
            }
            assert_eq!(last_user_text(panel).as_deref(), Some(prompt));
        });
        let _ = std::fs::remove_file(settings_path);
    }
}

/// Steering arriving at turn close (`TurnOver`): while awaiting a response, do not flush the queue even at turn end;
/// on a response return the line to the head and send it as the next turn (before later lines). After relaunch,
/// the awaited steering returns to the queue and old-session echoes (stale ids) are discarded.
#[gpui::test]
fn a_steer_that_missed_the_turn_is_sent_first_next_turn(cx: &mut gpui::TestAppContext) {
    let (panel, cx, mut command_rx, settings_path) = running_thread_with_queue(
        cx,
        "steer_late",
        true,
        &["Next: tests", "Fix the README too"],
    );
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.send_queued_now(1, cx);
        let Ok(SessionCommand::Steer { id, .. }) = command_rx.try_recv() else {
            panic!("expected Steer");
        };
        panel.on_event(
            active,
            AgentEvent::TurnEnded {
                reason: TurnEnd::Completed,
            },
            cx,
        );
        assert!(
            command_rx.try_recv().is_err(),
            "do not flush while awaiting a response"
        );
        panel.on_event(
            active,
            AgentEvent::Steered {
                id,
                outcome: SteerOutcome::TurnOver,
            },
            cx,
        );
        match command_rx.try_recv() {
            Ok(SessionCommand::Prompt(text)) => assert_eq!(text, "Fix the README too"),
            other => panic!("line that could not be steered was not sent first: {other:?}"),
        }
        assert_eq!(
            panel.threads[active].queued_prompts,
            vec!["Next: tests".to_string()]
        );
        assert_eq!(last_user_text(panel).as_deref(), Some("Fix the README too"));

        // Relaunch: the awaited steering returns to the head of the queue and a stale-id result does nothing.
        panel.send_queued_now(0, cx);
        let Ok(SessionCommand::Steer { id: stale, .. }) = command_rx.try_recv() else {
            panic!("expected Steer");
        };
        panel.on_event(
            active,
            AgentEvent::SessionStarted {
                session_id: "next".into(),
                resumed: true,
                resumable: true,
                steerable: true,
            },
            cx,
        );
        assert!(panel.threads[active].steering.is_none());
        assert_eq!(
            panel.threads[active].queued_prompts,
            vec!["Next: tests".to_string()]
        );
        let entries = panel.threads[active].entries.len();
        panel.on_event(
            active,
            AgentEvent::Steered {
                id: stale,
                outcome: SteerOutcome::Injected,
            },
            cx,
        );
        assert_eq!(
            panel.threads[active].entries.len(),
            entries,
            "discard the echo"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Steering refused (`Refused`): emit a one-line reason, return the line to the head, and fall back to "interrupt → re-send".
#[gpui::test]
fn a_refused_steer_falls_back_to_interrupt_and_resend(cx: &mut gpui::TestAppContext) {
    let (panel, cx, mut command_rx, settings_path) =
        running_thread_with_queue(cx, "steer_refused", true, &["Fix the README too"]);
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.send_queued_now(0, cx);
        let Ok(SessionCommand::Steer { id, .. }) = command_rx.try_recv() else {
            panic!("expected Steer");
        };
        panel.on_event(
            active,
            AgentEvent::Steered {
                id,
                outcome: SteerOutcome::Refused("model rejected images".into()),
            },
            cx,
        );
        assert!(matches!(command_rx.try_recv(), Ok(SessionCommand::Cancel)));
        assert!(matches!(
            panel.threads[active].entries.last(),
            Some(Entry::Agent(text)) if text.contains("model rejected images")
        ));
        assert_eq!(
            panel.threads[active].queued_prompts,
            vec!["Fix the README too".to_string()]
        );
        panel.on_event(
            active,
            AgentEvent::TurnEnded {
                reason: TurnEnd::Interrupted,
            },
            cx,
        );
        match command_rx.try_recv() {
            Ok(SessionCommand::Prompt(text)) => assert_eq!(text, "Fix the README too"),
            other => panic!("did not re-send: {other:?}"),
        }
    });
    let _ = std::fs::remove_file(settings_path);
}
/// ＋context uses the same Picker as ⌘P: typing in the search field filters candidates,
/// Enter attaches the **selected row**, and closing returns focus to the composer.
#[gpui::test]
fn context_picker_filters_and_attaches_selected_file(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "context_picker");
    cx.update(|cx| {
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("default keymap loads");
        cx.bind_keys(bindings);
    });
    let (panel, cx) = cx.add_window_view(|_window, cx| {
        let mut panel = AgentPanel::new(Theme::dark(), cx);
        panel.context_files = vec!["a.rs".into(), "bb.rs".into(), "ccc.rs".into()];
        panel
    });
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.toggle_context_menu(window, cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let input = panel
            .read(cx)
            .context_picker_input
            .clone()
            .expect("there is an input");
        assert!(input.read(cx).focus_handle(cx).is_focused(window));
    });
    // Real keystrokes enter the Picker query and filter candidates.
    cx.simulate_keystrokes("b b");
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        let picker = panel.context_picker.clone().expect("it is open");
        let picker = picker.read(cx);
        assert_eq!(picker.query(), "bb");
        assert_eq!(picker.matched_ids(), vec![1], "only bb.rs remains");
    });
    // Enter attaches the selected row (the modal closes).
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    panel.read_with(cx, |panel, _cx| {
        assert!(panel.context_picker.is_none(), "closed");
        assert_eq!(
            panel.threads[panel.active].context,
            vec![SharedString::from("bb.rs")]
        );
    });
    cx.update(|window, cx| {
        let panel = panel.read(cx);
        assert!(
            panel.composer.read(cx).focus_handle(cx).is_focused(window),
            "return to composer"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Thread context (Captain's role, status table) is prepended to normal utterances but not to slash commands:
/// prepending would make the first character no longer `/`, so `/clear` would reach the agent as plain text.
#[gpui::test]
fn prompt_context_is_not_prepended_to_slash_commands(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "prompt_context_slash");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.threads[active].command_tx = Some(command_tx);
        panel.dest_cwd = Some(std::env::temp_dir());
        panel.set_prompt_context(active, "ROLE\n".to_string());
        let mut sent = |panel: &mut AgentPanel, prompt: &str, cx: &mut Context<AgentPanel>| {
            panel.send_prompt_text(prompt.to_string(), cx);
            panel.threads[active].running = false;
            match command_rx.try_recv() {
                Ok(SessionCommand::Prompt(text)) => text,
                other => panic!("prompt was not sent: {other:?}"),
            }
        };
        assert_eq!(
            sent(panel, "goal", cx),
            "<mycoder-context>\nROLE\n</mycoder-context>\n\ngoal"
        );
        assert_eq!(sent(panel, "/clear", cx), "/clear");
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Distinguish an expired-auth (OAuth revoked) Failed from a normal error: raise a re-login card, but
/// **keep the session** (the adapter resumes on the next prompt). Only a session-end Failed discards the send channel.
/// Reconnect re-sends the latest instruction (with no destination it folds as err_no_project, but verify that
/// a User entry is added and the card disappears).
#[gpui::test]
fn auth_failure_raises_relogin_card_and_reconnect_resends(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "auth_card");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        let (command_tx, _command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.threads[active].command_tx = Some(command_tx);
        panel.threads[active]
            .entries
            .push(Entry::User("Continue the work".into()));

        // A normal error (streaming disconnect) raises no card and keeps the session.
        panel.threads[active].running = true;
        panel.on_event(
            active,
            AgentEvent::Failed("Internal error: API Error: Connection closed mid-response".into()),
            cx,
        );
        assert!(!panel.threads[active].auth_required);
        assert!(panel.threads[active].command_tx.is_some());

        // Expired auth raises a card and discards the process (send channel).
        panel.threads[active].running = true;
        panel.on_event(
            active,
            AgentEvent::Failed(
                "Internal error: Failed to authenticate: OAuth session expired and could not \
                     be refreshed: {\"errorKind\":\"authentication_failed\"}"
                    .into(),
            ),
            cx,
        );
        let thread = &panel.threads[active];
        assert!(thread.auth_required, "re-login card is raised");
        assert!(
            thread.command_tx.is_some(),
            "keep the session (the adapter resumes on the next prompt)"
        );
        assert!(!thread.running);

        // If resume also fails and returns "session has ended", discard the send channel and use a new process next time.
        panel.threads[active].running = true;
        panel.on_event(
            active,
            AgentEvent::Failed(
                "Internal error: The Claude Agent session has ended. Please start a new session."
                    .into(),
            ),
            cx,
        );
        assert!(
            panel.threads[active].command_tx.is_none(),
            "discard the send channel of an ended session"
        );

        panel.reconnect_after_auth(cx);
        let thread = &panel.threads[active];
        assert!(!thread.auth_required, "card disappears on reconnect");
        let resent = thread
            .entries
            .iter()
            .filter(
                |entry| matches!(entry, Entry::User(text) if text.as_ref() == "Continue the work"),
            )
            .count();
        assert_eq!(resent, 2, "re-send the latest instruction");
    });
    let _ = std::fs::remove_file(settings_path);
}

fn auth_choices_for_test() -> Vec<acp_client::AuthChoice> {
    vec![
        acp_client::AuthChoice {
            id: "oauth".into(),
            name: "Log in with Google".into(),
        },
        acp_client::AuthChoice {
            id: "api-key".into(),
            name: "API key".into(),
        },
    ]
}

/// ACP login: receiving methods raises a card, emits no failure line, and folds the running state. Pressing a method
/// requests `authenticate`, and on success re-sends the last utterance **without duplicating it**.
#[gpui::test]
fn auth_required_offers_methods_and_resends_once_after_login(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "auth_methods");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.threads[active].command_tx = Some(command_tx);
        panel.threads[active].entries.push(Entry::User("Hi".into()));
        panel.threads[active].running = true;

        panel.on_event(
            active,
            AgentEvent::AuthRequired {
                choices: auth_choices_for_test(),
                detail: None,
            },
            cx,
        );
        let thread = &panel.threads[active];
        assert!(thread.auth_required);
        assert!(!thread.running, "login wait is not marked running");
        assert_eq!(thread.auth_choices.len(), 2);
        assert_eq!(thread.entries.len(), 1, "do not add a failure line");

        panel.start_auth_login(auth_choices_for_test()[0].clone(), cx);
        assert!(matches!(
            command_rx.try_recv(),
            Ok(SessionCommand::Authenticate(id)) if id == "oauth"
        ));
        let login = panel.threads[active]
            .auth_login
            .clone()
            .expect("in progress");
        assert_eq!(login.method, "Log in with Google");

        panel.on_event(
            active,
            AgentEvent::AuthLoginUrl("https://accounts.example/auth".into()),
            cx,
        );
        let login = panel.threads[active]
            .auth_login
            .clone()
            .expect("in progress");
        assert_eq!(login.url.as_deref(), Some("https://accounts.example/auth"));

        // A notice for a discarded prompt (no reason) does not clear the in-progress login.
        panel.on_event(
            active,
            AgentEvent::AuthRequired {
                choices: auth_choices_for_test(),
                detail: None,
            },
            cx,
        );
        assert!(panel.threads[active].auth_login.is_some());

        // The failure reason appears on the card and the user can choose a method again.
        panel.on_event(
            active,
            AgentEvent::AuthRequired {
                choices: auth_choices_for_test(),
                detail: Some("API key is not set".into()),
            },
            cx,
        );
        let thread = &panel.threads[active];
        assert!(thread.auth_login.is_none());
        assert_eq!(thread.auth_detail.as_deref(), Some("API key is not set"));

        panel.on_event(active, AgentEvent::AuthLoginCompleted, cx);
        let thread = &panel.threads[active];
        assert!(!thread.auth_required, "card disappears on success");
        assert!(thread.auth_choices.is_empty());
        assert!(thread.auth_detail.is_none());
        let users = thread
            .entries
            .iter()
            .filter(|entry| matches!(entry, Entry::User(text) if text.as_ref() == "Hi"))
            .count();
        assert_eq!(users, 1, "do not duplicate an unanswered utterance");
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Even when a session that has never sent an utterance (prewarmed or restored) is rejected at login, do not re-send old
/// utterances once login succeeds. Do not mark unseen on a background thread either.
#[gpui::test]
fn login_without_a_refused_prompt_resends_nothing(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "auth_prewarm");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        let (command_tx, _command_rx) = mpsc::unbounded::<SessionCommand>();
        let thread = &mut panel.threads[active];
        thread.command_tx = Some(command_tx);
        thread
            .entries
            .push(Entry::User("previous utterance".into()));
        thread.entries.push(Entry::Agent("previous reply".into()));
        let before = thread.entries.len();
        thread.running = false;
        thread.done = None;

        panel.on_event(
            active,
            AgentEvent::AuthRequired {
                choices: auth_choices_for_test(),
                detail: None,
            },
            cx,
        );
        assert!(panel.threads[active].auth_required, "show the method");
        panel.on_event(active, AgentEvent::AuthLoginCompleted, cx);
        let thread = &panel.threads[active];
        assert!(!thread.auth_required);
        assert_eq!(
            thread.entries.len(),
            before,
            "do not re-send old utterances"
        );
        assert!(!thread.running);
    });
    let _ = std::fs::remove_file(settings_path);
}

/// "Cancel" during login stops the whole process (does not keep waiting for the browser). Merely closing before login
/// keeps the session.
#[gpui::test]
fn cancelling_a_login_drops_the_session(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "auth_cancel");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        let (command_tx, _command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.threads[active].command_tx = Some(command_tx);
        panel.on_event(
            active,
            AgentEvent::AuthRequired {
                choices: auth_choices_for_test(),
                detail: None,
            },
            cx,
        );
        panel.dismiss_auth_card(cx);
        assert!(!panel.threads[active].auth_required);
        assert!(panel.threads[active].command_tx.is_some(), "just closing");

        panel.start_auth_login(auth_choices_for_test()[0].clone(), cx);
        panel.dismiss_auth_card(cx);
        assert!(panel.threads[active].auth_login.is_none());
        assert!(
            panel.threads[active].command_tx.is_none(),
            "cancel stops it"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Permission requests arriving while bypass permissions is selected are immediately Allowed in the UI
/// (closing the race window for the agent-side set_mode update). They are not added to Blocked.
#[gpui::test]
fn permission_request_auto_allows_in_bypass_mode(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "bypass_auto");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let (respond_tx, mut respond_rx) = mpsc::unbounded::<usize>();
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.threads[active].permission_mode = "bypassPermissions".into();
        panel.on_event(
            active,
            AgentEvent::PermissionRequest {
                title: "Bash: cargo test".into(),
                kind: None,
                paths: Vec::new(),
                diffs: Vec::new(), // no diff = synchronous response path needing no snapshot
                raw_input: None,
                options: vec![
                    PermissionChoice {
                        label: "Deny".into(),
                        kind: PermissionKind::Reject,
                    },
                    PermissionChoice {
                        label: "Allow".into(),
                        kind: PermissionKind::Allow,
                    },
                ],
                tool_call_id: String::new(),
                mcp_tool: false,
                respond: respond_tx,
            },
            cx,
        );
        assert!(
            panel.threads[active].pending_permission.is_none(),
            "do not add to Blocked while in bypass"
        );
    });
    assert_eq!(
        respond_rx.try_recv().ok(),
        Some(1),
        "respond immediately with the Allow index"
    );
    let _ = std::fs::remove_file(settings_path);
}

fn test_seat(mcp: Vec<acp_client::mcp::McpServerConfig>) -> SeatPolicy {
    SeatPolicy {
        id: "captain",
        mcp_servers: mcp,
        allowed_tools: vec!["fleet_list_tasks".into()],
        denied_notice: "Denied:".into(),
        violation_notice: "Leaked:".into(),
    }
}

fn two_choice_request(
    title: &str,
    kind: Option<acp_client::ToolCallKind>,
    respond: mpsc::UnboundedSender<usize>,
) -> AgentEvent {
    mcp_approval(title, kind, "", false, respond)
}

fn mcp_approval(
    title: &str,
    kind: Option<acp_client::ToolCallKind>,
    tool_call_id: &str,
    mcp_tool: bool,
    respond: mpsc::UnboundedSender<usize>,
) -> AgentEvent {
    AgentEvent::PermissionRequest {
        title: title.into(),
        kind,
        paths: Vec::new(),
        diffs: Vec::new(),
        raw_input: None,
        tool_call_id: tool_call_id.into(),
        mcp_tool,
        options: vec![
            PermissionChoice {
                label: "Deny".into(),
                kind: PermissionKind::Reject,
            },
            PermissionChoice {
                label: "Allow".into(),
                kind: PermissionKind::Allow,
            },
        ],
        respond,
    }
}

/// Permission questions on a seat thread are answered by mycoder according to the rules (FLEET §5.8-3), not shown to humans.
/// Even if Bypass is selected, taking a seat moves to an "ask" mode and edits are denied.
#[gpui::test]
fn a_seated_thread_answers_permissions_by_its_seat(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "seat_permissions");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let (respond_tx, mut respond_rx) = mpsc::unbounded::<usize>();
    panel.update(cx, |panel, cx| {
            let active = panel.active;
            // The seat's asking mode is defined per agent (Claude Code = `default`); a fresh thread
            // presets OpenCode now, which has no seat mode.
            panel.threads[active].agent = "Claude Code".into();
            panel.threads[active].permission_mode = "bypassPermissions".into();
            panel.assign_seat(active, test_seat(Vec::new()), cx);
            assert_eq!(panel.threads[active].permission_mode.as_ref(), "default");
            panel.on_event(
                active,
                two_choice_request("Edit src/main.rs", Some(acp_client::ToolCallKind::Edit), respond_tx.clone()),
                cx,
            );
            assert!(panel.threads[active].pending_permission.is_none(), "do not ask the human");
            assert!(panel.threads[active].entries.iter().any(
                |entry| matches!(entry, Entry::Agent(text) if text.starts_with("Denied:") && text.contains("Edit src/main.rs"))
            ));
            panel.on_event(
                active,
                two_choice_request("mcp__mycoder__fleet_list_tasks", Some(acp_client::ToolCallKind::Other), respond_tx),
                cx,
            );
            assert!(panel.threads[active].pending_permission.is_none());
        });
    assert_eq!(respond_rx.try_recv().ok(), Some(0), "edit denied");
    assert_eq!(
        respond_rx.try_recv().ok(),
        Some(1),
        "seat tools are allowed (one-time)"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// Codex (codex-acp) MCP approvals arrive without a title, with kind "Execute", and with a mark, and are matched
/// to an earlier call with the same id (`mcp.<server>.<tool>`). Allow mycoder's tools; deny other servers' tools and shell.
#[gpui::test]
fn codex_style_mcp_approvals_are_judged_by_the_call_they_belong_to(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "seat_codex");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let (respond_tx, mut respond_rx) = mpsc::unbounded::<usize>();
    let started = |id: &str, title: &str| {
        AgentEvent::ToolStarted(acp_client::ToolCallInfo {
            id: id.into(),
            title: Some(title.into()),
            kind: Some(acp_client::ToolCallKind::Execute),
            locations: Vec::new(),
            diffs: Vec::new(),
            output: None,
            completed: None,
            parent: None,
        })
    };
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.assign_seat(active, test_seat(Vec::new()), cx);
        let execute = Some(acp_client::ToolCallKind::Execute);
        panel.on_event(
            active,
            started("call-1", "mcp.mycoder.fleet_list_tasks"),
            cx,
        );
        panel.on_event(
            active,
            mcp_approval(
                "Allow tool execution",
                execute,
                "call-1",
                true,
                respond_tx.clone(),
            ),
            cx,
        );
        panel.on_event(active, started("call-2", "mcp.computer-use.click"), cx);
        panel.on_event(
            active,
            mcp_approval(
                "Allow tool execution",
                execute,
                "call-2",
                true,
                respond_tx.clone(),
            ),
            cx,
        );
        panel.on_event(active, started("call-3", "echo fleet_list_tasks"), cx);
        panel.on_event(
            active,
            mcp_approval(
                "echo fleet_list_tasks",
                execute,
                "call-3",
                false,
                respond_tx,
            ),
            cx,
        );
        assert!(
            panel.threads[active].pending_permission.is_none(),
            "do not ask the human for any of them"
        );
    });
    assert_eq!(respond_rx.try_recv().ok(), Some(1), "mycoder tool allowed");
    assert_eq!(
        respond_rx.try_recv().ok(),
        Some(0),
        "other MCP server tools denied"
    );
    assert_eq!(
        respond_rx.try_recv().ok(),
        Some(0),
        "unmarked execution denied as shell"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// A seat session is built only from the seat's mode and MCP (no user Bypass or MCP servers carried over).
#[gpui::test]
fn seat_sessions_use_the_asking_mode_and_only_the_seat_tools(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "seat_preferences");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let server = |name: &str| acp_client::mcp::McpServerConfig {
        name: name.to_string(),
        source: acp_client::mcp::McpSource::Mycoder,
        enabled: true,
        transport: acp_client::mcp::McpTransport::Stdio {
            command: "mycoder".into(),
            args: vec!["mcp".into(), "--captain".into()],
            env: Default::default(),
        },
    };
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        // The seat's asking mode is defined per agent (Claude Code = `default`); pin it (a fresh
        // thread presets OpenCode now, which has no seat mode).
        panel.threads[active].agent = "Claude Code".into();
        let user_choice = acp_client::SessionPreferences {
            mode: Some("bypassPermissions".into()),
            mcp_servers: vec![server("higgsfield")],
            ..Default::default()
        };
        let unchanged = panel.seat_session_preferences(active, user_choice.clone(), cx);
        assert_eq!(
            unchanged.mode.as_deref(),
            Some("bypassPermissions"),
            "do not touch non-seat threads"
        );
        panel.assign_seat(active, test_seat(vec![server("mycoder")]), cx);
        let seated = panel.seat_session_preferences(active, user_choice, cx);
        assert_eq!(seated.mode.as_deref(), Some("default"));
        assert_eq!(seated.mcp_servers, vec![server("mycoder")]);
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Only one seat exists (reassigning makes the previous thread lose the seat and preamble). A renamed seat thread returns to normal (§5.8-5).
#[gpui::test]
fn a_seat_follows_the_seat_not_the_name(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "seat_move");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let first = panel.active;
        let second = panel.new_thread_index(cx);
        panel.assign_seat(first, test_seat(Vec::new()), cx);
        panel.set_prompt_context(first, "ROLE".into());
        panel.assign_seat(second, test_seat(Vec::new()), cx);
        assert!(panel.threads[first].seat.is_none());
        assert!(
            !panel.prompt_context.contains_key(&panel.threads[first].id),
            "preamble is also removed"
        );
        assert_eq!(panel.seat_thread("captain"), Some(second));

        panel.set_prompt_context(second, "ROLE".into());
        let theme = panel.theme.clone();
        let color = panel.threads[second].color;
        let editor = cx.new(|cx| {
            let mut editor = EditorView::plain(theme, color, true, cx);
            editor.set_plain_text("Discussion", cx);
            editor
        });
        panel.renaming = Some((second, editor));
        panel.confirm_rename(cx);
        assert!(
            panel.threads[second].seat.is_none(),
            "rename = leave the seat"
        );
        assert!(!panel.prompt_context.contains_key(&panel.threads[second].id));
        assert_eq!(panel.seat_thread("captain"), None);
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Conversation rotation (FLEET §5.6): discard the send channel and conversation id, leaving a boundary note. No rotation while running.
#[gpui::test]
fn rotating_forgets_the_conversation_but_not_while_running(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "seat_rotate");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        let (command_tx, _command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.threads[active].command_tx = Some(command_tx);
        panel.threads[active].acp_session_id = Some("old-session".into());
        panel.threads[active].tokens_used = 90_000;
        panel.threads[active].running = true;
        assert!(!panel.rotate_thread_session(active, "Rotate".into(), cx));
        assert!(panel.threads[active].acp_session_id.is_some());
        panel.threads[active].running = false;
        assert!(panel.rotate_thread_session(active, "Rotate".into(), cx));
        let thread = &panel.threads[active];
        assert!(thread.command_tx.is_none() && thread.acp_session_id.is_none());
        assert_eq!(thread.tokens_used, 0);
        assert!(
            matches!(thread.entries.last(), Some(Entry::Notice(text)) if text.as_ref() == "Rotate"),
            "a boundary is a one-line note, not conversation (not sent to the agent)"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Watcher (FLEET §5.8-4): when an edit tool succeeds on a seat thread, leave a note in the transcript and stop the turn.
/// A denied edit (ending in failure) and read-only tools do not trigger the watcher.
#[gpui::test]
fn the_seat_watch_catches_an_edit_that_ran_without_asking(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "seat_watch");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let info = |id: &str, kind: Option<acp_client::ToolCallKind>, completed: Option<bool>| {
        acp_client::ToolCallInfo {
            id: id.into(),
            title: Some(format!("tool {id}")),
            kind,
            locations: Vec::new(),
            diffs: Vec::new(),
            output: None,
            completed,
            parent: None,
        }
    };
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.assign_seat(active, test_seat(Vec::new()), cx);
        let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.threads[active].command_tx = Some(command_tx);
        panel.threads[active].running = true;
        let caught = |panel: &AgentPanel| {
            panel.threads[active]
                .entries
                .iter()
                .filter(|entry| matches!(entry, Entry::Agent(text) if text.starts_with("Leaked:")))
                .count()
        };
        // Read-only and denied edits do not trigger it.
        panel.on_event(
            active,
            AgentEvent::ToolStarted(info("r", Some(acp_client::ToolCallKind::Read), None)),
            cx,
        );
        panel.on_event(
            active,
            AgentEvent::ToolUpdated(info("r", None, Some(true))),
            cx,
        );
        panel.on_event(
            active,
            AgentEvent::ToolStarted(info("d", Some(acp_client::ToolCallKind::Edit), None)),
            cx,
        );
        panel.on_event(
            active,
            AgentEvent::ToolUpdated(info("d", None, Some(false))),
            cx,
        );
        assert_eq!(caught(panel), 0);
        // A successful edit without asking permission triggers it and stops the turn.
        panel.on_event(
            active,
            AgentEvent::ToolStarted(info("e", Some(acp_client::ToolCallKind::Edit), None)),
            cx,
        );
        panel.on_event(
            active,
            AgentEvent::ToolUpdated(info("e", None, Some(true))),
            cx,
        );
        assert_eq!(caught(panel), 1);
        assert!(
            matches!(command_rx.try_recv(), Ok(SessionCommand::Cancel)),
            "stop the turn"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Switching to bypass while awaiting approval returns Allow immediately and clears the wait
/// (set_mode is deferred mid-turn, so without this the thread would stay blocked after switching to bypass).
#[gpui::test]
fn switching_to_bypass_flushes_pending_permission(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "bypass_flush");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let (respond_tx, mut respond_rx) = mpsc::unbounded::<usize>();
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.threads[active].pending_permission = Some(PendingPermission {
            remote_id: new_thread_id(),
            title: "Edit: main.rs".into(),
            diffs: Vec::new(),
            raw_input: None,
            options: vec![
                PermissionChoice {
                    label: "Deny".into(),
                    kind: PermissionKind::Reject,
                },
                PermissionChoice {
                    label: "Allow".into(),
                    kind: PermissionKind::Allow,
                },
            ],
            respond: respond_tx,
            since: std::time::Instant::now(),
            chat_grantable: Vec::new(),
        });
        panel.select_option(Selector::Mode, "bypassPermissions".into(), cx);
        assert!(
            panel.threads[active].pending_permission.is_none(),
            "switching clears the wait"
        );
    });
    assert_eq!(
        respond_rx.try_recv().ok(),
        Some(1),
        "respond with the Allow index"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// Play the completion sound only "when this panel is not visible". `window_active` is updated only in render,
/// so **undrawn panels keep a stale value** and looking only at it would keep the panel silent forever
/// (the cause of the 2026-09-18 "no completion sound with Codex" bug. Fleet's extra agents, Task cells, and
/// hidden chat surfaces are not drawn even when the window is active).
#[gpui::test]
fn the_done_sound_rings_for_a_panel_that_is_not_on_screen(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "done-sound");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, _cx| {
        let active = panel.active;
        // Finished right in front of the user = no sound (window active and recently drawn).
        panel.window_active = true;
        panel.last_rendered_at = Some(std::time::Instant::now());
        assert!(
            !panel.wants_done_sound(active),
            "no sound for completion on the visible screen"
        );

        // Moved to another app = play (the original purpose).
        panel.window_active = false;
        assert!(
            panel.wants_done_sound(active),
            "sounds for completion while in another app"
        );

        // Window is active but **this panel is not drawn** = unseen, so play.
        // When drawing stops, `window_active` is not updated and stays `true`.
        panel.window_active = true;
        panel.last_rendered_at = None;
        assert!(
            panel.wants_done_sound(active),
            "sounds for completion in an off-screen panel (not fooled by stale window_active)"
        );

        panel.threads[active].muted = true;
        assert!(
            !panel.wants_done_sound(active),
            "no sound for muted threads"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Play the waiting-input sound only "when it could go unnoticed". Playing it for the viewed thread would mean
/// being showered with sound while the approval card is right in front of you (P2: "no sound for what you are watching").
#[gpui::test]
fn the_waiting_sound_only_rings_for_a_thread_you_cannot_see(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "waiting-sound");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let (respond, _rx) = mpsc::unbounded();
        let active = panel.active;
        panel.threads[active].pending_permission = Some(PendingPermission {
            remote_id: "waiting-sound".into(),
            title: "Bash".into(),
            diffs: vec![],
            raw_input: None,
            options: vec![],
            respond,
            since: std::time::Instant::now(),
            chat_grantable: Vec::new(),
        });
        // "Visible" = window active + recently drawn + that thread is selected.
        panel.window_active = true;
        panel.last_rendered_at = Some(std::time::Instant::now());
        assert!(
            !panel.wants_waiting_sound(active),
            "no sound for a thread blocked right in front of the user"
        );

        panel.window_active = false;
        assert!(
            panel.wants_waiting_sound(active),
            "sound when blocked while in another app"
        );

        // Viewing another thread in the same window also goes unnoticed (this is why the condition is broader than the completion sound).
        panel.window_active = true;
        panel.new_thread(cx);
        assert_ne!(panel.active, active, "moved to a new tab");
        assert!(
            panel.wants_waiting_sound(active),
            "sound when blocked in a background tab"
        );

        panel.threads[active].muted = true;
        assert!(
            !panel.wants_waiting_sound(active),
            "no sound for muted threads"
        );
        panel.threads[active].muted = false;

        panel.threads[active].pending_permission = None;
        assert!(
            !panel.wants_waiting_sound(active),
            "no sound if not blocked (passed through by auto-allow)"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

fn elicitation_choice(value: &str) -> acp_client::ElicitationChoice {
    acp_client::ElicitationChoice {
        value: value.to_string(),
        title: value.to_string(),
        description: None,
    }
}

/// One single-select question (`custom` = name of the Other field).
fn single_question(name: &str, options: &[&str], custom: Option<&str>) -> ElicitationField {
    ElicitationField {
        name: name.to_string(),
        label: name.to_string(),
        options: options
            .iter()
            .map(|option| elicitation_choice(option))
            .collect(),
        multi: false,
        custom_answer: custom.map(str::to_string),
    }
}

/// A question as delivered to the thread at `index` (built like the real thing, with free-text subscriptions).
fn test_question(
    panel: &AgentPanel,
    index: usize,
    message: &str,
    fields: Vec<ElicitationField>,
    respond: mpsc::UnboundedSender<Option<Vec<(String, Vec<String>)>>>,
    cx: &mut Context<AgentPanel>,
) -> PendingElicitation {
    let thread = &panel.threads[index];
    PendingElicitation::new(
        &thread.id,
        message.to_string(),
        fields,
        respond,
        &panel.theme,
        thread.color,
        cx,
    )
}

/// Subagent steps (O17): collapse under the parent Task. Steps without a parent stay as normal steps;
/// steps whose parent becomes known on an update also move under it. ⌘F matching a collapsed step opens the parent and moves to its row.
#[gpui::test]
fn subagent_steps_fold_under_their_parent(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "subagent_steps");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let tool = |id: &str, title: &str, parent: Option<&str>| ToolCallInfo {
        id: id.to_string(),
        title: (!title.is_empty()).then(|| title.to_string()),
        kind: None,
        locations: Vec::new(),
        diffs: Vec::new(),
        output: None,
        completed: None,
        parent: parent.map(str::to_string),
    };
    let base = panel.update(cx, |panel, cx| {
        let active = panel.active;
        let base = panel.threads[active].entries.len();
        for event in [
            AgentEvent::ToolStarted(tool("task", "Task investigate", None)),
            AgentEvent::ToolStarted(tool("read", "Read src/lib.rs", Some("task"))),
            AgentEvent::ToolStarted(tool("main", "Edit main.rs", None)),
            AgentEvent::ToolStarted(tool("grep", "Grep needle", Some("task"))),
            AgentEvent::ToolStarted(tool("orphan", "Read orphan.rs", Some("gone"))),
            AgentEvent::ToolStarted(tool("late", "Bash ls", None)),
            AgentEvent::ToolUpdated(tool("late", "", Some("task"))),
        ] {
            panel.on_event(active, event, cx);
        }
        let entries = &panel.threads[active].entries;
        let parents: Vec<Option<&str>> = entries[base..]
            .iter()
            .map(|entry| match entry {
                Entry::Step { parent, .. } => parent.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(
            parents,
            [None, Some("task"), None, Some("task"), None, Some("task")],
            "a step with no parent (gone) stays normal; a parent learned on update is attached"
        );
        assert_eq!(
            subagent_step_indices(entries, base, "task"),
            vec![base + 1, base + 3, base + 5]
        );
        let color = panel.active_color();
        assert!(panel
            .render_subagent_steps(base, &"task".into(), color, cx)
            .is_some());
        assert!(
            panel
                .render_subagent_steps(base + 2, &"main".into(), color, cx)
                .is_none(),
            "do not show for a step with no children"
        );
        assert!(!panel.is_subagent_expanded(base), "collapsed by default");
        base
    });
    panel.update_in(cx, |panel, window, cx| {
        panel.debug_find_in_transcript("needle", window, cx);
        panel.step_transcript_match(1, cx);
        assert!(
            panel.is_subagent_expanded(base),
            "matching a collapsed step opens the parent"
        );
        assert_eq!(
            panel.reveal_subagent_step(base + 3),
            base,
            "the drawn row is the parent"
        );
        assert_eq!(panel.reveal_subagent_step(base + 2), base + 2);
    });
    let _ = std::fs::remove_file(settings_path);
}

/// New thread with a chosen agent (B28): the new tab opens with that agent (if it is the default,
/// do not swap it). Disable prewarm so a real agent is not launched.
#[gpui::test]
fn a_new_thread_can_start_on_a_chosen_agent(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder_agent_thread_with_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(&path, r#"{"onboarded":true,"agent_prewarm":false}"#).unwrap();
    cx.update(|cx| settings::init(Some(path.clone()), None, cx));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let before = panel.threads.len();
        panel.new_thread_with_agent("Codex", cx);
        assert_eq!(panel.threads.len(), before + 1, "new tab");
        assert_eq!(panel.threads[panel.active].agent.as_ref(), "Codex");
        let default_agent = panel.threads[panel.active].agent.clone();
        panel.new_thread_with_agent(default_agent.as_ref(), cx);
        assert_eq!(panel.threads.len(), before + 2);
        assert_eq!(panel.threads[panel.active].agent, default_agent);
    });
    let _ = std::fs::remove_file(path);
}

/// Free text on a question card (O17): typed text is returned under the Other field's name, along with the selection if both exist.
/// An answer written without selecting is confirmed with Enter and focus returns to the composer (the input disappears with the card).
/// Whitespace-only input does not count as written.
#[gpui::test]
fn question_cards_take_a_written_answer(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "elicit_custom");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let (respond, mut answers) = mpsc::unbounded::<Option<Vec<(String, Vec<String>)>>>();
    let ask = |fields: Vec<ElicitationField>,
               respond: mpsc::UnboundedSender<Option<Vec<(String, Vec<String>)>>>,
               cx: &mut gpui::VisualTestContext| {
        panel.update(cx, |panel, cx| {
            let index = panel.active;
            let pending = test_question(panel, index, "What should we do?", fields, respond, cx);
            panel.threads[index].pending_elicitation = Some(pending);
        });
    };
    let input = |field: &str, cx: &mut gpui::VisualTestContext| {
        panel.read_with(cx, |panel, _| {
            panel.threads[panel.active]
                .pending_elicitation
                .as_ref()
                .and_then(|pending| pending.custom_inputs.get(field).cloned())
                .expect("a question with an Other field has an input")
        })
    };
    let write = |field: &str, text: &str, cx: &mut gpui::VisualTestContext| {
        let editor = input(field, cx);
        editor.update(cx, |editor, cx| editor.set_plain_text(text, cx));
        cx.run_until_parked();
    };

    // ① Write without selecting, then Enter = the typed text is the answer.
    ask(
        vec![single_question(
            "question_0",
            &["A", "B"],
            Some("question_0_custom"),
        )],
        respond.clone(),
        cx,
    );
    let editor = input("question_0", cx);
    cx.update(|window, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    write("question_0", "   ", cx);
    panel.update(cx, |panel, cx| {
        assert!(
            !panel.submit_elicitation_at(panel.active, cx),
            "whitespace alone does not count as an answer"
        );
    });
    write("question_0", "  Go with C ", cx);
    editor.update(cx, |_, cx| cx.emit(ComposerEvent::Submit));
    cx.run_until_parked();
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![(
            "question_0_custom".to_string(),
            vec!["Go with C".to_string()]
        )])
    );
    panel.update_in(cx, |panel, window, cx| {
        assert!(panel.threads[panel.active].pending_elicitation.is_none());
        assert!(
            panel.composer.read(cx).focus_handle(cx).is_focused(window),
            "return to composer on confirm"
        );
    });

    // ② Type then press an option = the option is the answer and the typed text is appended (confirmation on press as before).
    ask(
        vec![single_question(
            "question_0",
            &["A", "B"],
            Some("question_0_custom"),
        )],
        respond.clone(),
        cx,
    );
    write("question_0", "urgently", cx);
    panel.update(cx, |panel, cx| {
        panel.choose_elicitation_option("question_0".into(), "B".into(), cx);
    });
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![
            ("question_0".to_string(), vec!["B".to_string()]),
            (
                "question_0_custom".to_string(),
                vec!["urgently".to_string()]
            ),
        ])
    );

    // ③ Two questions: selecting one and writing the other still completes the answers.
    ask(
        vec![
            single_question("question_0", &["A", "B"], Some("question_0_custom")),
            single_question("question_1", &["X", "Y"], Some("question_1_custom")),
        ],
        respond,
        cx,
    );
    panel.update(cx, |panel, cx| {
        panel.choose_elicitation_option("question_0".into(), "A".into(), cx);
        assert!(
            !panel.submit_elicitation_at(panel.active, cx),
            "the second is not answered yet"
        );
    });
    write("question_1", "I want Z", cx);
    panel.update(cx, |panel, cx| {
        assert!(panel.submit_elicitation_at(panel.active, cx));
    });
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![
            ("question_0".to_string(), vec!["A".to_string()]),
            (
                "question_1_custom".to_string(),
                vec!["I want Z".to_string()]
            ),
        ])
    );
    let _ = std::fs::remove_file(settings_path);
}

/// A multi-select question **toggles on each press**, and submission happens only via "Answer".
/// Using the single-select "send on press" behavior would finalize the answer on the first selection.
#[gpui::test]
fn multi_select_question_toggles_and_waits_for_submit(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "elicit_multi");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let (respond, mut answers) = mpsc::unbounded::<Option<Vec<(String, Vec<String>)>>>();
    panel.update(cx, |panel, cx| {
        let index = panel.active;
        let pending = test_question(
            panel,
            index,
            "Which features should we include?",
            vec![ElicitationField {
                name: "question_0".into(),
                label: "Features".into(),
                options: vec![
                    elicitation_choice("Search"),
                    elicitation_choice("Git"),
                    elicitation_choice("LSP"),
                ],
                multi: true,
                custom_answer: None,
            }],
            respond,
            cx,
        );
        panel.threads[index].pending_elicitation = Some(pending);
        assert!(
            panel.render_elicitation_card(cx).is_some(),
            "multi-select questions also show a card (previously acp_client rejected them)"
        );

        panel.choose_elicitation_option("question_0".into(), "Search".into(), cx);
        assert!(
            panel.threads[index].pending_elicitation.is_some(),
            "one press does not submit"
        );
        panel.choose_elicitation_option("question_0".into(), "LSP".into(), cx);
        panel.choose_elicitation_option("question_0".into(), "Search".into(), cx); // pressing again = deselect
        assert_eq!(
            panel.threads[index]
                .pending_elicitation
                .as_ref()
                .and_then(|pending| pending.selections.get("question_0")),
            Some(&vec!["LSP".to_string()]),
            "pressing again deselects, leaving only the remaining choice"
        );

        panel.submit_elicitation(cx);
        assert!(
            panel.threads[index].pending_elicitation.is_none(),
            "\"Answer\" collapses the card"
        );
    });
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![("question_0".to_string(), vec!["LSP".to_string()])]),
        "selected values are passed through in order"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// A question with exactly one single-select field (four choices) still submits on press (regression guard).
#[gpui::test]
fn single_select_question_still_submits_on_click(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "elicit_single");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let (respond, mut answers) = mpsc::unbounded::<Option<Vec<(String, Vec<String>)>>>();
    panel.update(cx, |panel, cx| {
        let index = panel.active;
        let pending = test_question(
            panel,
            index,
            "Which one?",
            vec![single_question("question_0", &["A", "B"], None)],
            respond,
            cx,
        );
        panel.threads[index].pending_elicitation = Some(pending);
        panel.choose_elicitation_option("question_0".into(), "B".into(), cx);
        assert!(panel.threads[index].pending_elicitation.is_none());
    });
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![("question_0".to_string(), vec!["B".to_string()])]),
        "single-select is returned as a one-element array"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// A settings change rebuilds body caches and applies them to open conversations; unrelated settings do not discard them.
#[gpui::test]
fn transcript_font_sizes_follow_saved_settings(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "transcript_fonts");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let cached_text = panel.update(cx, |panel, cx| {
        assert_eq!(panel.transcript_font_sizes, (15.0, 13.0));
        panel.threads[panel.active]
            .entries
            .push(Entry::Agent("response body".into()));
        let _element = panel.push_selectable("response body".into(), Vec::new(), cx);
        let cached_text = panel
            .styled_text_cache
            .borrow()
            .items
            .values()
            .next()
            .unwrap()
            .2
            .entity_id();
        settings::set_user_value(cx, "tab_size", serde_json::json!(2)).unwrap();
        cached_text
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert!(panel
            .styled_text_cache
            .borrow()
            .items
            .values()
            .any(|(_, _, text)| text.entity_id() == cached_text));
        settings::set_user_value(cx, "agent_user_font_size", serde_json::json!(18)).unwrap();
        settings::set_user_value(cx, "agent_font_size", serde_json::json!(16.5)).unwrap();
    });
    cx.run_until_parked();
    panel.update(cx, |panel, _cx| {
        assert_eq!(panel.transcript_font_sizes, (18.0, 16.5));
        assert!(panel
            .styled_text_cache
            .borrow()
            .items
            .values()
            .all(|(_, _, text)| text.entity_id() != cached_text));
        assert!(matches!(
            panel.threads[panel.active].entries.last(),
            Some(Entry::Agent(text)) if text == "response body"
        ));
    });
    let saved =
        settings_core::SettingsStore::from_json_layers(&[
            &std::fs::read_to_string(&settings_path).unwrap()
        ])
        .unwrap();
    assert_eq!(saved.settings().agent_font_sizes(), (18.0, 16.5));
    std::fs::remove_file(settings_path).unwrap();
}

fn init_test_settings(cx: &mut gpui::TestAppContext, label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "mycoder_agent_{label}_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(&path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(path.clone()), None, cx));
    path
}

fn config(category: ConfigCategory, current: &str, choices: &[(&str, &str)]) -> ConfigOption {
    ConfigOption {
        config_id: format!("{category:?}"),
        name: format!("{category:?}"),
        description: None,
        category,
        kind: acp_client::ConfigKind::Select {
            current: current.to_string(),
            choices: choices
                .iter()
                .map(|(id, name)| acp_client::ConfigChoice {
                    value_id: id.to_string(),
                    name: name.to_string(),
                    description: None,
                })
                .collect(),
        },
    }
}

/// Regression test feeding real Claude Code vocabulary verbatim.
///
/// Reproduces and fixes "it keeps switching to Fable on its own". The value_id is `opus[1m]` and the display name is
/// spelled `Opus (1M context)`. Since saving, comparison, and sending use **only value_id**,
/// the selection does not change even if the agent advertises Fable as current, and we align the agent via `set_config`.
/// Only the pill's display becomes the display name.
#[gpui::test]
fn claude_code_value_ids_survive_advertisement(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "configs-value-id");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        // Claude Code's vocabulary is the fixture; pin the agent (a fresh thread presets OpenCode).
        panel.threads[active].agent = "Claude Code".into();
        let (command_tx, mut command_rx) = futures::channel::mpsc::unbounded();
        panel.threads[active].command_tx = Some(command_tx);
        // The agent advertises its own default (Fable / high) as current.
        let advertise = || {
            vec![
                config(
                    ConfigCategory::Model,
                    "fable",
                    &[
                        ("default", "Default (recommended)"),
                        ("opus", "Opus"),
                        ("opus[1m]", "Opus (1M context)"),
                        ("fable", "Fable"),
                    ],
                ),
                config(
                    ConfigCategory::ThoughtLevel,
                    "high",
                    &[("high", "High"), ("xhigh", "Xhigh")],
                ),
            ]
        };
        panel.on_event(active, AgentEvent::Configs(advertise()), cx);
        // Nothing was selected, so adopt the advertised current as-is.
        assert_eq!(panel.threads[active].model.as_ref(), "fable");

        // Select the 1M version via the pill (the menu row passes value_id).
        panel.select_option(Selector::Model, "opus[1m]".into(), cx);
        panel.select_option(Selector::Effort, "xhigh".into(), cx);

        // Save the value_id verbatim, keeping the brackets.
        let defaults = settings::get(cx).agent_config_defaults;
        assert_eq!(defaults["claude"]["model"], "opus[1m]");
        assert_eq!(defaults["claude"]["effort"], "xhigh");

        // The next session again says "my default is Fable", but the selection does not move.
        panel.on_event(active, AgentEvent::Configs(advertise()), cx);
        let thread = &panel.threads[active];
        assert_eq!(
            thread.model.as_ref(),
            "opus[1m]",
            "selection does not change on advertisement"
        );
        assert_eq!(thread.effort.as_ref(), "xhigh");
        // Display maps to the advertised display name (not saved).
        assert_eq!(
            panel.selector_label(Selector::Model, cx).as_ref(),
            "Opus (1M context)"
        );
        assert_eq!(panel.selector_label(Selector::Effort, cx).as_ref(), "Xhigh");

        let sent: Vec<String> = std::iter::from_fn(|| command_rx.try_recv().ok())
            .filter_map(|command| match command {
                SessionCommand::SetConfig {
                    value: ConfigValue::Id(value_id),
                    ..
                } => Some(value_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            sent,
            vec!["opus[1m]", "xhigh", "opus[1m]", "xhigh"],
            "align both when the pill is selected and when re-advertisement changes current"
        );
    });
    let _ = std::fs::remove_file(path);
}

/// issue #38 H3: model stock is separated per connection. After switching connections, neither a tab without a session
/// nor a thread's own advertisement from the previous connection shows the old connection's models. Switching back restores the original stock.
/// The agent pill shows the connection name (do not hide that it is not Claude underneath).
#[gpui::test]
fn the_model_stock_is_split_by_connection(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder_agent_connection_stock_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(
        &path,
        r#"{"onboarded":true,"default_agent":"Claude Code","enabled_agents":["claude"],
                "connections":{"glm":{"name":"GLM","preset":"zai-coding-plan",
                "protocol":"anthropic","base_url":"https://api.z.ai/api/anthropic"}}}"#,
    )
    .unwrap();
    cx.update(|cx| settings::init(Some(path.clone()), None, cx));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let claude_models = || {
        vec![config(
            ConfigCategory::Model,
            "opus",
            &[("opus", "Opus"), ("fable", "Fable")],
        )]
    };
    let glm_models = || {
        vec![config(
            ConfigCategory::Model,
            "glm-5.3",
            &[("glm-5.3", "GLM-5.3"), ("glm-5.3-flash", "GLM-5.3 Flash")],
        )]
    };
    let labels = |panel: &AgentPanel, cx: &App| -> Vec<String> {
        panel
            .selector_choices(Selector::Model, cx)
            .into_iter()
            .map(|choice| choice.label.to_string())
            .collect()
    };
    // Record the list advertised by our own login's session (launch key = current settings key).
    let start = |panel: &mut AgentPanel, index: usize, cx: &mut Context<AgentPanel>| {
        let key = panel.prospective_stock_key(&panel.threads[index], cx);
        let (command_tx, _command_rx) = futures::channel::mpsc::unbounded();
        panel.threads[index].stock_key = Some(key);
        panel.threads[index].command_tx = Some(command_tx);
    };
    panel.update(cx, |panel, cx| {
        let first = panel.active;
        start(panel, first, cx);
        panel.on_event(first, AgentEvent::Configs(claude_models()), cx);
        panel.threads[first].command_tx = None;
        panel.add_thread(cx);
        assert_eq!(
            labels(panel, cx),
            vec!["Opus", "Fable"],
            "stock under the same key"
        );
        assert_eq!(panel.active_connection_name(cx), None);
    });
    // Switch the Claude Code connection to GLM.
    cx.update(|_window, cx| {
        settings::set_agent_connection(cx, "claude", Some("glm")).expect("writable")
    });
    panel.update(cx, |panel, cx| {
        assert!(
            labels(panel, cx).is_empty(),
            "do not show another connection's models (GLM's list has not arrived)"
        );
        assert_eq!(
            panel.active_connection_name(cx).as_deref(),
            Some("GLM"),
            "connection name on the pill"
        );
        let second = panel.active;
        start(panel, second, cx);
        panel.on_event(second, AgentEvent::Configs(glm_models()), cx);
        panel.threads[second].command_tx = None;
        assert_eq!(labels(panel, cx), vec!["GLM-5.3", "GLM-5.3 Flash"]);
        panel.add_thread(cx);
        assert_eq!(
            labels(panel, cx),
            vec!["GLM-5.3", "GLM-5.3 Flash"],
            "a new tab with the same connection uses GLM stock"
        );
        panel.active = second;
    });
    // Switch back to our own login: a thread launched with GLM should not show GLM models either.
    cx.update(|_window, cx| settings::set_agent_connection(cx, "claude", None).expect("writable"));
    panel.update(cx, |panel, cx| {
        assert_eq!(
            labels(panel, cx),
            vec!["Opus", "Fable"],
            "current key's stock, not the previous connection's session advertisement"
        );
        assert_eq!(panel.active_connection_name(cx), None);
    });
    let _ = std::fs::remove_file(path);
}

/// Per-connection stock (issue #38 H3) × model-pill menu: opening the menu rechecks the login,
/// but stock is not cleared when the login is unchanged. Switching connections hides the old models; switching back restores the stock,
/// and the agent pill shows the connection name.
#[gpui::test]
fn the_model_menu_follows_the_connection(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder_agent_menu_connection_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(
        &path,
        r#"{"onboarded":true,"agent_prewarm":false,"default_agent":"Claude Code","enabled_agents":["claude"],
                "connections":{"glm":{"name":"GLM",
                "preset":"zai-coding-plan","protocol":"anthropic",
                "base_url":"https://api.z.ai/api/anthropic"}}}"#,
    )
    .unwrap();
    cx.update(|cx| settings::init(Some(path.clone()), None, cx));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let menu_models = |panel: &AgentPanel, cx: &App| -> Vec<String> {
        panel
            .selector_choices(Selector::Model, cx)
            .into_iter()
            .map(|choice| choice.label.to_string())
            .collect()
    };
    // Press the model pill again (opens if closed; closes then reopens if open).
    let reopen_model_menu =
        |panel: &mut AgentPanel, window: &mut Window, cx: &mut Context<AgentPanel>| {
            panel.open_menu = None;
            panel.close_selector_menu_state(cx);
            panel.toggle_menu(Selector::Model, window, cx);
            assert_eq!(panel.open_menu, Some(Selector::Model));
        };
    panel.update_in(cx, |panel, window, cx| {
        // Our own login's tab (no session yet); opening the menu records the checked login.
        reopen_model_menu(panel, window, cx);
        let active = panel.active;
        panel.on_event(
            active,
            AgentEvent::Configs(vec![config(
                ConfigCategory::Model,
                "opus",
                &[("opus", "Opus"), ("fable", "Fable")],
            )]),
            cx,
        );
        reopen_model_menu(panel, window, cx);
        assert_eq!(menu_models(panel, cx), vec!["Opus", "Fable"]);
        assert_eq!(panel.active_connection_name(cx), None);
    });
    cx.update(|_window, cx| {
        settings::set_agent_connection(cx, "claude", Some("glm")).expect("writable")
    });
    panel.update_in(cx, |panel, window, cx| {
        reopen_model_menu(panel, window, cx);
        assert!(
            menu_models(panel, cx).is_empty(),
            "menu does not show another connection's models either"
        );
        assert_eq!(
            panel.active_connection_name(cx).as_deref(),
            Some("GLM"),
            "connection name on the agent pill"
        );
    });
    cx.update(|_window, cx| settings::set_agent_connection(cx, "claude", None).expect("writable"));
    panel.update(cx, |panel, cx| {
        assert_eq!(
            menu_models(panel, cx),
            vec!["Opus", "Fable"],
            "switching back restores the original stock"
        );
    });
    let _ = std::fs::remove_file(path);
}

/// A value_id absent from advertisements is **not guessed by similarity**; adopt the agent's current.
/// Both a leftover vocabulary from another agent and nothing selected take this path.
#[gpui::test]
fn unoffered_value_id_falls_back_to_advertised_current(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "configs-unoffered");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        // Another vendor's spelling is present (e.g. right after switching agents).
        panel.threads[active].model = "gpt-5.6-sol".into();
        panel.on_event(
            active,
            AgentEvent::Configs(vec![config(
                ConfigCategory::Model,
                "fable",
                &[("opus", "Opus"), ("fable", "Fable")],
            )]),
            cx,
        );
        assert_eq!(
            panel.threads[active].model.as_ref(),
            "fable",
            "unavailable choice uses advertised current (do not pick a similar name)"
        );

        // Unset (empty) takes the same path.
        panel.threads[active].model = SharedString::default();
        panel.on_event(
            active,
            AgentEvent::Configs(vec![config(
                ConfigCategory::Model,
                "opus",
                &[("opus", "Opus"), ("fable", "Fable")],
            )]),
            cx,
        );
        assert_eq!(panel.threads[active].model.as_ref(), "opus");
    });
    let _ = std::fs::remove_file(path);
}

/// The previously used model name appears in the pill even right after launch (no session, no advertisements yet).
///
/// Regression for a real 0.1.14 bug: after making restore depend only on sticky, users who had never
/// chosen a model in the pill saw "—" **until the first send** (sending started a session, advertisements
/// arrived, and only then did the name appear). Fall back to the DB record only when sticky is empty.
#[gpui::test]
fn restored_thread_shows_last_used_model_before_advertisement(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "restore-model");
    let db_path = std::env::temp_dir().join(format!(
        "mycoder_agent_restore_model_{}_{}.db",
        std::process::id(),
        now_unix_ms()
    ));
    let storage = storage::Storage::open(&db_path).expect("can open DB");
    storage
        .upsert_thread(
            "restored-1",
            "Design notes",
            0,
            "",
            None,
            Some("OpenCode"),
            Some("opus[1m]"),
            0,
            0,
        )
        .expect("can write thread row");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        panel.set_storage(storage, cx);
        let thread = &panel.threads[panel.active];
        assert_eq!(thread.agent.as_ref(), "OpenCode");
        assert_eq!(
            thread.model.as_ref(),
            "opus[1m]",
            "use the DB record when there is no sticky (not empty before advertisements)"
        );
        // No advertisement, so no display name lookup = show value_id as-is (no fabrication).
        assert_eq!(
            panel.selector_label(Selector::Model, cx).as_ref(),
            "opus[1m]"
        );
        // A new tab with the same agent opens with the previous tab's value (does not revert to "—").
        panel.add_thread(cx);
        assert_eq!(panel.threads[panel.active].model.as_ref(), "opus[1m]");
    });
    let _ = std::fs::remove_file(settings_path);
    let _ = std::fs::remove_file(db_path);
}

/// Thread mutes persist across restarts (O12). Previously there was no DB slot, so they were silently
/// cleared at every launch (a thread you wanted quiet would ring again the next morning).
/// Even an open tab becomes unseen if it finishes while not being viewed (UI-SPEC §8). Previously it assumed "active
/// tab = viewed", so completion of an open tab in a background project was not recorded.
#[gpui::test]
fn a_turn_that_ends_off_screen_stays_unread_even_on_the_open_tab(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "unread-open-tab");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.threads[active].muted = true; // do not play the completion sound
        let end_turn = |panel: &mut AgentPanel, cx: &mut Context<AgentPanel>| {
            panel.threads[active].running = true;
            panel.on_event(
                active,
                AgentEvent::TurnEnded {
                    reason: TurnEnd::Completed,
                },
                cx,
            );
        };

        // Not on screen (hidden panel or background project).
        panel.window_active = true;
        panel.last_rendered_at = None;
        end_turn(panel, cx);
        assert_eq!(
            panel.threads[active].activity(),
            ThreadActivity::Done { interrupted: false }
        );

        // Viewing another app.
        panel.threads[active].done = None;
        panel.window_active = false;
        panel.last_rendered_at = Some(std::time::Instant::now());
        end_turn(panel, cx);
        assert_eq!(
            panel.threads[active].activity(),
            ThreadActivity::Done { interrupted: false }
        );

        // Finished right in front of the user.
        panel.threads[active].done = None;
        panel.window_active = true;
        panel.last_rendered_at = Some(std::time::Instant::now());
        end_turn(panel, cx);
        assert_eq!(panel.threads[active].activity(), ThreadActivity::Idle);
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Passing by does not clear unseen; dwelling clears it. Deliberately opening clears it immediately.
#[gpui::test]
fn passing_through_a_tab_keeps_it_unread_but_staying_or_opening_clears_it(
    cx: &mut gpui::TestAppContext,
) {
    let settings_path = init_test_settings(cx, "unread-dwell");
    let (panel, vcx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let done = ThreadActivity::Done { interrupted: false };
    vcx.update(|window, _cx| window.activate_window());
    vcx.run_until_parked();
    panel.update(vcx, |panel, cx| {
        panel.new_thread(cx);
        panel.new_thread(cx);
        panel.new_thread(cx);
        panel.switch_thread(0, cx);
        for thread in panel.threads.iter_mut().skip(1).take(3) {
            thread.done = Some(TurnEnd::Completed);
        }
        panel.window_active = true;
        panel.last_rendered_at = Some(std::time::Instant::now());

        // Pass thread 1 with ⌃Tab to reach thread 2.
        panel.switch_thread(1, cx);
        panel.note_thread_on_screen(true, cx);
        assert_eq!(
            panel.threads[1].activity(),
            done,
            "switching alone does not clear it"
        );
        panel.switch_thread(2, cx);
        panel.note_thread_on_screen(true, cx);
    });
    vcx.executor().advance_clock(VIEW_DWELL * 2);
    vcx.run_until_parked();
    panel.update(vcx, |panel, cx| {
        assert_eq!(
            panel.threads[1].activity(),
            done,
            "a passed-through tab stays unseen"
        );
        assert_eq!(
            panel.threads[2].activity(),
            ThreadActivity::Idle,
            "cleared after dwelling"
        );

        // Deliberately opened = clears without waiting.
        panel.focus_thread(3, cx);
        assert_eq!(panel.threads[3].activity(), ThreadActivity::Idle);
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Items waiting for you do not clear when viewed (they remain until answered).
#[gpui::test]
fn viewing_a_waiting_thread_does_not_clear_it(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "viewed-waiting");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        panel.debug_ask_question(cx);
        let active = panel.active;
        panel.threads[active].done = Some(TurnEnd::Completed);
        panel.mark_thread_viewed(active, cx);
        assert_eq!(panel.threads[active].activity(), ThreadActivity::Blocked);
        assert_eq!(
            panel.attention_counts(),
            AttentionCounts {
                waiting: 1,
                unread: 0,
                working: 0
            }
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

#[gpui::test]
fn an_unread_mark_survives_a_restart_until_the_thread_is_viewed(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "unread-restart");
    let db_path = std::env::temp_dir().join(format!(
        "mycoder_agent_unread_restart_{}_{}.db",
        std::process::id(),
        now_unix_ms()
    ));
    let storage = storage::Storage::open(&db_path).expect("can open DB");
    storage
        .upsert_thread(
            "unread-1",
            "thread finished in the background",
            0,
            "",
            None,
            Some("Claude Code"),
            None,
            0,
            0,
        )
        .expect("can write thread row");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        panel.set_storage(storage.clone(), cx);
        let active = panel.active;
        panel.threads[active].muted = true;
        panel.threads[active].running = true;
        panel.last_rendered_at = None; // not viewed
        panel.on_event(
            active,
            AgentEvent::TurnEnded {
                reason: TurnEnd::Interrupted,
            },
            cx,
        );
    });
    assert_eq!(
        storage.load_unseen_threads().expect("readable"),
        vec![("unread-1".to_string(), true)]
    );

    let restarted = cx.new(|cx| AgentPanel::new(Theme::dark(), cx));
    restarted.update(cx, |panel, cx| {
        panel.set_storage(storage.clone(), cx);
        let active = panel.active;
        assert_eq!(
            panel.threads[active].activity(),
            ThreadActivity::Done { interrupted: true },
            "unseen mark was lost on restart"
        );
        panel.mark_thread_viewed(active, cx);
    });
    assert!(storage.load_unseen_threads().expect("readable").is_empty());
    let _ = std::fs::remove_file(settings_path);
    let _ = std::fs::remove_file(db_path);
}

#[gpui::test]
fn thread_mute_survives_a_restart(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "mute-restart");
    let db_path = std::env::temp_dir().join(format!(
        "mycoder_agent_mute_restart_{}_{}.db",
        std::process::id(),
        now_unix_ms()
    ));
    let storage = storage::Storage::open(&db_path).expect("can open DB");
    storage
        .upsert_thread(
            "muted-1",
            "noisy thread",
            0,
            "",
            None,
            Some("Claude Code"),
            None,
            0,
            0,
        )
        .expect("can write thread row");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        panel.set_storage(storage.clone(), cx);
        let index = panel.active;
        assert!(!panel.threads[index].muted);
        panel.toggle_thread_mute(index, cx);
        assert!(panel.threads[index].muted);
    });

    // Restart = a different panel re-reads the same DB.
    let restarted = cx.new(|cx| AgentPanel::new(Theme::dark(), cx));
    restarted.update(cx, |panel, cx| {
        panel.set_storage(storage.clone(), cx);
        let index = panel.active;
        assert_eq!(panel.threads[index].id, "muted-1");
        assert!(panel.threads[index].muted, "mute was cleared on restart");
        assert!(
            panel.statuses()[index].muted,
            "also appears as 🔕 in the herd"
        );
        // Unmuting also persists.
        panel.toggle_thread_mute(index, cx);
    });
    assert!(storage.load_muted_threads().expect("readable").is_empty());
    let _ = std::fs::remove_file(settings_path);
    let _ = std::fs::remove_file(db_path);
}

/// Esc while the composer has focus stops the running turn.
///
/// Regression for a real bug: the default keymap binds `escape` in the `Editor` context to `editor::Cancel`
/// and GPUI stops propagation before calling action listeners. `EditorView::cancel` does nothing with no multi-selection
/// but still stopped propagation, so the panel root's Esc (interrupt) never arrived and the turn could only be stopped
/// with the Stop button. Verify through real key delivery.
#[gpui::test]
fn escape_in_composer_interrupts_the_running_turn(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "escape-cancel");
    cx.update(|cx| {
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("default keymap loads");
        cx.bind_keys(bindings);
    });

    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update_in(cx, |panel, window, cx| {
        panel.focus_composer(window, cx);
        // A running turn with no send channel (same as after a session died). Interruption folds locally.
        panel.threads[panel.active].running = true;
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    cx.simulate_keystrokes("escape");
    assert!(
        !panel.read_with(cx, |panel, _cx| panel.threads[panel.active].running),
        "Esc stops the turn even when the composer has focus"
    );

    let _ = std::fs::remove_file(settings_path);
}

/// Threads closed via tab × / ⌘W are also archived in the ledger and do not return on the next startup.
///
/// Regression for a real bug up to 0.1.15: the actual close path (`remove_thread`) did not touch the ledger,
/// and only `close_thread` (formation cell × and workspace ⌘W) archived it, so every tab closed via
/// the tab's × came back on every restart. Conversely, threads restored with ⌘⇧T must have the archive cleared
/// or they silently disappear on the next startup.
#[gpui::test]
fn closed_thread_tab_stays_closed_across_restart(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "close-thread-archive");
    let db_path = std::env::temp_dir().join(format!(
        "mycoder_agent_close_archive_{}_{}.db",
        std::process::id(),
        now_unix_ms()
    ));
    let storage = storage::Storage::open(&db_path).expect("can open DB");
    for (id, name) in [("keep-1", "thread to keep"), ("close-1", "thread to close")] {
        storage
            .upsert_thread(id, name, 0, "", None, Some("Claude Code"), None, 0, 0)
            .expect("can write thread row");
    }
    let live_ids = |storage: &storage::Storage| {
        let mut ids = storage
            .load_threads()
            .expect("can read the list")
            .into_iter()
            .map(|row| row.0)
            .collect::<Vec<_>>();
        ids.sort();
        ids
    };

    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        panel.set_storage(storage.clone(), cx);
        let index = panel
            .threads
            .iter()
            .position(|thread| thread.id == "close-1")
            .expect("restored");
        panel.remove_thread(index, cx); // same path as the tab's ×
    });
    assert_eq!(
        live_ids(&storage),
        vec!["keep-1".to_string()],
        "closed thread is excluded from next startup restore"
    );

    panel.update(cx, |panel, cx| panel.restore_closed_thread(cx)); // ⌘⇧T
    assert_eq!(
        live_ids(&storage),
        vec!["close-1".to_string(), "keep-1".to_string()],
        "restored thread also returns on the next startup"
    );

    let _ = std::fs::remove_file(settings_path);
    let _ = std::fs::remove_file(db_path);
}

/// Prewarm targeting (Zed's "connect first, then draw"). Only **the one panel a human is viewing** is targeted;
/// not a panel with no destination, disabled settings, an existing connection, a prior attempt at this destination, or a Fleet Task cell
/// (so merely displaying them does not launch N agent processes).
#[gpui::test]
fn prewarm_targets_only_the_visible_thread(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "prewarm-target");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        // Cannot launch before the destination (cwd) is determined.
        assert_eq!(panel.prewarm_target(cx), None);
        panel.set_destination(
            "mycoder".into(),
            None,
            LocalHost::shared(),
            Some(std::env::temp_dir()),
            cx,
        );
        let active_id = panel.threads[panel.active].id.clone();
        assert_eq!(
            panel.prewarm_target(cx).as_deref(),
            Some(active_id.as_str())
        );

        // Do not target an already-connected tab.
        let (command_tx, _command_rx) = futures::channel::mpsc::unbounded();
        panel.threads[panel.active].command_tx = Some(command_tx);
        assert_eq!(panel.prewarm_target(cx), None);
        panel.threads[panel.active].command_tx = None;

        // Do not retry after one attempt (the "Resume" chip above the composer handles relaunch after a crash).
        panel.prewarmed.insert(active_id.clone());
        assert_eq!(panel.prewarm_target(cx), None);
        panel.prewarmed.remove(&active_id);

        // Fleet Task cell.
        panel.prewarm_allowed = false;
        assert_eq!(panel.prewarm_target(cx), None);
        panel.prewarm_allowed = true;

        // Panel of a project not being viewed (do not launch one per rail slot at startup).
        panel.set_on_screen(false, cx);
        assert_eq!(panel.prewarm_target(cx), None);
        let generation = panel.prewarm_gen;
        panel.set_on_screen(true, cx);
        assert_ne!(
            panel.prewarm_gen, generation,
            "schedule when it becomes visible"
        );
        assert_eq!(
            panel.prewarm_target(cx).as_deref(),
            Some(active_id.as_str())
        );

        // Can be turned off in settings (for people who prioritize idle memory; default on).
        settings::set_user_value(cx, "agent_prewarm", serde_json::Value::Bool(false))
            .expect("can save settings");
        assert_eq!(panel.prewarm_target(cx), None);
        settings::set_user_value(cx, "agent_prewarm", serde_json::Value::Bool(true))
            .expect("can save settings");
        assert_eq!(
            panel.prewarm_target(cx).as_deref(),
            Some(active_id.as_str())
        );
    });
    let _ = std::fs::remove_file(path);
}

/// Prewarm of a disabled agent is refused before launch. Leaving an attempt mark in that case means that even after enabling it in settings,
/// the viewed tab is never retried and pills (model, etc.) stay empty until the first send
/// (2026-10-21: an update turned them all off and re-enabling did not populate the list). Leave no mark when refused,
/// and schedule a retry when settings change.
#[gpui::test]
fn turning_an_agent_on_prewarms_the_visible_thread(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder_agent_prewarm_after_enable_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(
        &path,
        r#"{"onboarded":true,"default_agent":"DeepSeek Harness","enabled_agents":[],
                "agent_servers":{"dsh":{"name":"DeepSeek Harness",
                                        "command":"definitely-not-dsh-acp","args":["--stdio"]}}}"#,
    )
    .expect("can write settings");
    cx.update(|cx| settings::init(Some(path.clone()), None, cx));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let active_id = panel.update(cx, |panel, cx| {
        panel.set_destination(
            "mycoder".into(),
            None,
            LocalHost::shared(),
            Some(std::env::temp_dir()),
            cx,
        );
        let active_id = panel.threads[panel.active].id.clone();
        panel.threads[panel.active].agent = "DeepSeek Harness".into();
        // Try prewarm while disabled (same as just after restart or just after an update turned everything off).
        panel.prewarm_thread(&active_id, cx);
        assert!(panel.threads[panel.active].command_tx.is_none());
        assert!(
            !panel.prewarmed.contains(&active_id),
            "refused prewarm leaves no attempt mark"
        );
        assert_eq!(
            panel.prewarm_target(cx).as_deref(),
            Some(active_id.as_str()),
            "can be retried once enabled"
        );
        active_id
    });
    let generation = panel.update(cx, |panel, _cx| panel.prewarm_gen);
    // Enable it in Settings › Agents. The settings observer schedules a retry.
    cx.update(|_window, cx| {
        settings::set_user_value(cx, "enabled_agents", serde_json::json!(["dsh"]))
            .expect("writable")
    });
    panel.update(cx, |panel, cx| {
        assert_ne!(
            panel.prewarm_gen, generation,
            "enabling schedules prewarm of the viewed tab"
        );
        // Prewarm after enabling really launches a session and sets the one-time mark (a post-launch
        // failure, e.g. command not found, happens in the background and falls under "do not retry").
        panel.prewarm_thread(&active_id, cx);
        assert!(panel.threads[panel.active].command_tx.is_some());
        assert!(panel.prewarmed.contains(&active_id));
    });
    let _ = std::fs::remove_file(path);
}

/// Hold at most two prewarmed sessions that have **never been used** (do not keep agents resident for merely-viewed tabs;
/// even an unsent session measured ~16MB). Used sessions,
/// running ones, and ones awaiting approval are not retired. After retiring, `session_serial = 0` prevents a disconnect banner.
#[gpui::test]
fn idle_prewarmed_sessions_are_capped(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "prewarm-cap");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        while panel.threads.len() < 4 {
            panel.add_thread(cx);
        }
        let mut keep_alive = Vec::new();
        for index in 0..4 {
            let id = panel.threads[index].id.clone();
            let (command_tx, command_rx) = futures::channel::mpsc::unbounded();
            keep_alive.push(command_rx);
            let thread = &mut panel.threads[index];
            thread.command_tx = Some(command_tx);
            thread.session_serial = index as u64 + 1;
            thread.session_used = index == 0; // only the first has been sent to
            panel.prewarm_order.push(id);
        }
        panel.retire_idle_prewarms();

        assert!(
            panel.threads[0].command_tx.is_some(),
            "do not retire used sessions (they carry conversation context)"
        );
        assert!(
            panel.threads[1].command_tx.is_none(),
            "retire the oldest unused session"
        );
        assert!(panel.threads[2].command_tx.is_some());
        assert!(panel.threads[3].command_tx.is_some());
        assert_eq!(
            panel.threads[1].session_serial, 0,
            "intentional-retire mark; pump-end cleanup shows no disconnect banner"
        );
        assert!(!panel.threads[1].session_lost);
        assert!(
            !panel.prewarmed.contains(&panel.threads[1].id),
            "can be prewarmed again on return"
        );
    });
    let _ = std::fs::remove_file(path);
}

/// Advertisements are **agent-specific and thread-independent**, so reuse them as stock: even a tab with no session shows models
/// by display name that can be **clicked to select**. Conversely, a session created by prewarm alone does not lock the Agent pill;
/// it locks only once conversation starts. Switching agents folds the previous process.
#[gpui::test]
fn advertisement_stock_feeds_tabs_without_a_session(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "advertisement-stock");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.on_event(
            active,
            AgentEvent::Configs(vec![config(
                ConfigCategory::Model,
                "opus[1m]",
                &[("opus", "Opus"), ("opus[1m]", "Opus (1M context)")],
            )]),
            cx,
        );
        panel.on_event(
            active,
            AgentEvent::Modes {
                modes: vec![("default".to_string(), "Always Ask".to_string())],
                current: "default".to_string(),
            },
            cx,
        );

        // The new tab has no session, yet choices still come from stock for the same agent.
        panel.add_thread(cx);
        let fresh = panel.active;
        assert!(
            panel.threads[fresh].configs.is_empty(),
            "this tab has not received advertisements itself"
        );
        assert_eq!(panel.selector_choices(Selector::Model, cx).len(), 2);
        assert_eq!(panel.selector_choices(Selector::Mode, cx).len(), 1);
        assert_eq!(
            panel.selector_label(Selector::Model, cx).as_ref(),
            "Opus (1M context)",
            "display name comes from stock"
        );

        // A session created by prewarm alone = no conversation yet → Agent is still selectable.
        let (command_tx, _command_rx) = futures::channel::mpsc::unbounded();
        panel.threads[fresh].command_tx = Some(command_tx);
        assert!(!panel.agent_selector_locked());

        // Switching agents folds the previous agent's process and advertisements (dropping the send channel kills the process).
        panel.select_option(Selector::Agent, "Codex".into(), cx);
        let thread = &panel.threads[panel.active];
        assert_eq!(thread.agent.as_ref(), "Codex");
        assert!(
            thread.command_tx.is_none(),
            "previous agent's session is folded"
        );
        assert!(thread.acp_session_id.is_none());
        assert!(
            panel.selector_choices(Selector::Model, cx).is_empty(),
            "no Codex advertisements yet = do not fabricate"
        );

        // Once conversation starts, Agent is locked (do not mix another AI's context into the same transcript).
        panel.threads[panel.active]
            .entries
            .push(Entry::User("Hello".into()));
        assert!(panel.agent_selector_locked());
    });
    let _ = std::fs::remove_file(path);
}

/// The Agent pill still opens after conversation starts and moves to a **new thread** for the chosen agent (A8/A33).
/// Previously `toggle_menu` returned early due to `agent_selector_locked()`, so the new-thread path in `select_option`
/// was unreachable from the UI. The transcript stays in the original tab.
#[gpui::test]
fn agent_pill_opens_after_entries_and_switches_in_a_new_thread(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "agent-pill-entries");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update_in(cx, |panel, window, cx| {
        let old_thread = panel.active;
        let old_agent = panel.threads[old_thread].agent.clone();
        panel.threads[old_thread]
            .entries
            .push(Entry::User("Hello".into()));
        assert!(panel.agent_selector_locked(), "conversation has started");

        // Clicking the pill opens the menu. The early return here was the bug.
        panel.toggle_menu(Selector::Agent, window, cx);
        assert_eq!(
            panel.open_menu,
            Some(Selector::Agent),
            "Agent menu opens after conversation starts"
        );

        panel.select_option(Selector::Agent, "Codex".into(), cx);
        assert_ne!(
            panel.active, old_thread,
            "another agent opens in a new thread"
        );
        assert_eq!(
            panel.threads[old_thread].agent, old_agent,
            "do not change the agent of the original transcript"
        );
        assert_eq!(panel.threads[panel.active].agent.as_ref(), "Codex");
        assert!(
            panel.threads[panel.active].entries.is_empty(),
            "the new thread starts empty"
        );
    });
    let _ = std::fs::remove_file(path);
}

/// Even for an agent that does not advertise ACP modes (OpenCode), if the `mode` config option offers build/plan,
/// they appear in the Mode pill and selection sends `set_config_option` rather than `set_mode`.
#[gpui::test]
fn mode_selector_uses_config_when_acp_modes_are_absent(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "mode-config");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        // OpenCode does not advertise modes; the config `mode` offers build/plan instead.
        panel.on_event(
            active,
            AgentEvent::Configs(vec![config(
                ConfigCategory::Mode,
                "build",
                &[("build", "Build"), ("plan", "Plan")],
            )]),
            cx,
        );
        let choices = panel.selector_choices(Selector::Mode, cx);
        assert_eq!(choices.len(), 2, "config Mode appears in the pill");
        assert_eq!(choices[0].value.as_ref(), "build");
        assert_eq!(choices[1].value.as_ref(), "plan");

        let (command_tx, mut command_rx) = mpsc::unbounded();
        panel.threads[active].command_tx = Some(command_tx);
        panel.select_option(Selector::Mode, "plan".into(), cx);
        assert_eq!(panel.threads[active].permission_mode.as_ref(), "plan");

        match command_rx.try_recv() {
            Ok(SessionCommand::SetConfig { config_id, value }) => {
                assert_eq!(config_id, "Mode");
                assert_eq!(value, ConfigValue::Id("plan".to_string()));
            }
            other => panic!("set_config_option was not sent: {other:?}"),
        }
        assert!(command_rx.try_recv().is_err(), "do not send set_mode");
    });
    let _ = std::fs::remove_file(path);
}

/// Do not deliver notices from the previous session to the current thread after switching agents.
/// 2026-11-02: a thread switched to Codex while Claude's prewarm was launching kept Claude's conversation id and
/// model "opus", and the sent turn closed with "exited immediately after launch (exit code 0)".
#[gpui::test]
fn a_replaced_session_cannot_touch_the_thread(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "replaced-session");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        let thread_id = panel.threads[active].id.clone();
        // Switch to Codex while Claude's prewarm (serial 7) is launching.
        let (claude_tx, _claude_rx) = futures::channel::mpsc::unbounded();
        panel.threads[active].command_tx = Some(claude_tx);
        panel.threads[active].session_serial = 7;
        panel.select_option(Selector::Agent, "Codex".into(), cx);
        assert_eq!(
            panel.threads[active].session_serial, 0,
            "clear the previous session's serial"
        );
        // A turn sent on Codex's session (serial 8) is running.
        let (codex_tx, _codex_rx) = futures::channel::mpsc::unbounded();
        panel.threads[active].command_tx = Some(codex_tx);
        panel.threads[active].session_serial = 8;
        panel.threads[active]
            .entries
            .push(Entry::User("What assumptions does the chart need?".into()));
        panel.threads[active].running = true;
        let entries_before = panel.threads[active].entries.len();

        // Notices the old Claude process sends before it dies.
        for event in [
            AgentEvent::SessionStarted {
                session_id: "claude-session".into(),
                resumed: false,
                resumable: true,
                steerable: true,
            },
            AgentEvent::Configs(vec![config(
                ConfigCategory::Model,
                "opus",
                &[("opus", "Opus")],
            )]),
            AgentEvent::Failed("Agent exited immediately after launch (exit code 0)".into()),
        ] {
            panel.deliver_session_event(&thread_id, 7, event, cx);
        }
        let thread = &panel.threads[active];
        assert!(thread.acp_session_id.is_none(), "no Claude conversation id");
        assert!(thread.configs.is_empty(), "no Claude model list");
        assert!(
            thread.running,
            "do not close the current turn on the old process's failure"
        );
        assert_eq!(
            thread.entries.len(),
            entries_before,
            "add nothing to the transcript"
        );

        // Notices from the current session (Codex) do arrive.
        panel.deliver_session_event(
            &thread_id,
            8,
            AgentEvent::Configs(vec![config(
                ConfigCategory::Model,
                "gpt-6.1-sol",
                &[("gpt-6.1-sol", "6.1 Sol")],
            )]),
            cx,
        );
        assert_eq!(panel.threads[active].configs.len(), 1);
    });
    let _ = std::fs::remove_file(path);
}

/// Before advertisements arrive, do not fabricate candidates = empty menu and unclickable pill (no dead click target).
#[gpui::test]
fn selectors_are_empty_before_advertisement(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "no-advertisement");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update_in(cx, |panel, window, cx| {
        assert!(panel.selector_choices(Selector::Model, cx).is_empty());
        assert!(panel.selector_choices(Selector::Effort, cx).is_empty());
        assert!(panel.selector_choices(Selector::Mode, cx).is_empty());
        // Nothing selected, so show the symbol (do not pretend an old model name).
        assert_eq!(
            panel.selector_label(Selector::Model, cx).as_ref(),
            SELECTOR_UNSET
        );
        // Only Agent is selectable before connection (built from the authenticated list).
        assert!(!panel.selector_choices(Selector::Agent, cx).is_empty());
        panel.toggle_menu(Selector::Model, window, cx);
        assert_eq!(panel.open_menu, Some(Selector::Model));
    });
    let _ = std::fs::remove_file(path);
}

/// Settings outside model/thinking (Fast mode, etc.) load the value previously aligned with the agent from that agent's memory
/// (`agent_config_defaults.<agent>.<config_id>`) into the next thread and align it right after opening the session
/// ([`acp_client::SessionPreferences::options`]). Do not mix category keys (model / effort / mode).
#[gpui::test]
fn remembered_options_ride_on_the_next_thread(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder_agent_remembered_options_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(
        &path,
        r#"{"onboarded":true,"agent_prewarm":false,
                "agent_config_defaults":{"opencode":{"model":"opus","fast":"true"}}}"#,
    )
    .expect("can write settings");
    cx.update(|cx| settings::init(Some(path.clone()), None, cx));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        panel.add_thread(cx);
        let fresh = &panel.threads[panel.active];
        assert_eq!(fresh.options.get("fast").map(String::as_str), Some("true"));
        assert!(
            !fresh.options.contains_key("model"),
            "do not mix category keys"
        );
        assert_eq!(fresh.model.as_ref(), "opus");
    });
    let _ = std::fs::remove_file(path);
}

/// O16: agents marked unused are hidden from agent choices. Keep only the current thread's value
/// (held until reselected). Whether an agent is logged in depends on the environment, so remove all and check.
#[gpui::test]
fn disabled_agents_leave_the_agent_choices(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "disabled-agents");
    cx.update(|cx| {
        settings::set_user_value(cx, "enabled_agents", serde_json::json!([])).expect("writable")
    });
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let current = panel.selector_value(Selector::Agent);
        let choices = panel.selector_choices(Selector::Agent, cx);
        assert_eq!(
            choices
                .iter()
                .map(|choice| choice.value.clone())
                .collect::<Vec<_>>(),
            vec![current],
            "hidden ones are not shown; only the current value remains"
        );
    });
    let _ = std::fs::remove_file(path);
}

/// H1: an agent added in settings.json appears in pill choices, as the default agent, in pill memory (by id), and
/// in the usage key (via that config's env) through the same paths as built-ins. Launch uses the written command verbatim
/// (ACP initialize → session/new is covered by acp_client's fake-agent tests).
#[gpui::test]
fn a_custom_agent_is_chosen_like_a_builtin(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder_agent_custom_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(
            &path,
            r#"{"onboarded":true,"agent_prewarm":false,"default_agent":"DeepSeek Harness",
                "enabled_agents":["dsh"],
                "agent_config_defaults":{"dsh":{"model":"deepseek-v4"}},
                "agent_servers":{"dsh":{"name":"DeepSeek Harness","command":"definitely-not-dsh-acp",
                                        "args":["--stdio"],"env":{"DEEPSEEK_API_KEY":"secret"}}}}"#,
        )
        .expect("can write settings");
    cx.update(|cx| settings::init(Some(path.clone()), None, cx));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        assert_eq!(
            panel.threads[active].agent.as_ref(),
            "DeepSeek Harness",
            "an added agent can be the default too"
        );
        assert_eq!(
            panel.threads[active].model.as_ref(),
            "deepseek-v4",
            "pill memory is looked up by id (dsh)"
        );
        assert!(panel
            .selector_choices(Selector::Agent, cx)
            .iter()
            .any(|choice| choice.value.as_ref() == "DeepSeek Harness"));
        let agent = settings::agent_by_label(cx, "DeepSeek Harness").expect("in the list");
        let command = agent
            .resolve_command_on(
                host::LocalHost::shared().as_ref(),
                std::env::temp_dir(),
                agent_server_override(agent.id(), cx).as_ref(),
                None,
            )
            .expect("local lookup does not fail")
            .expect("an added agent is always constructible");
        assert!(command.path.ends_with("definitely-not-dsh-acp"));
        assert_eq!(command.args, vec!["--stdio".to_string()]);
        assert_eq!(
            command.env.get("DEEPSEEK_API_KEY").map(String::as_str),
            Some("secret")
        );
        // The usage key is also built from the same config's env (like built-ins, a different auth env gives a different key).
        let key = panel.prospective_usage_key(active, cx);
        assert_ne!(
            key,
            usage::UsageKey::local("DeepSeek Harness"),
            "config env is included in the key"
        );
    });
    let _ = std::fs::remove_file(path);
}

/// Verbalize why an added agent cannot be launched (it arrives as a typed value from acp_client).
/// Other failures (e.g. SSH down so lookup failed) still use "Could not find: cause".
#[test]
fn launch_problems_are_put_into_words() {
    let needs_node = anyhow::Error::new(acp_client::LaunchError::NeedsNode);
    assert_eq!(
        launch_error_text(&needs_node),
        i18n::t!("agent.err_launch_needs_node")
    );
    // On a machine without uv, advise that uv is required (mycoder does not install it, H2-c).
    let needs_uv = anyhow::Error::new(acp_client::LaunchError::NeedsUv);
    assert_eq!(
        launch_error_text(&needs_uv),
        i18n::t!("agent.err_launch_needs_uv")
    );
    let missing = anyhow::Error::new(acp_client::LaunchError::NotInRegistry {
        id: "pi-acp".to_string(),
    });
    assert!(launch_error_text(&missing).contains("pi-acp"));
    let lookup = anyhow::anyhow!("ssh disconnected");
    assert!(launch_error_text(&lookup).contains("ssh disconnected"));
    let mismatch = anyhow::Error::new(acp_client::LaunchError::Deploy(
        acp_client::deploy::DeployError::ChecksumMismatch {
            expected: "aa".to_string(),
            actual: "bb".to_string(),
        },
    ));
    let text = launch_error_text(&mismatch);
    assert!(text.contains("aa") && text.contains("bb"), "{text}");
    // Notice after deployment: launched a stale local version, or no checksum value.
    let notes = deploy_notes(&acp_client::DeployOutcome {
        version: "0.8.0".to_string(),
        verified: false,
        fallback_from: Some("0.9.0".to_string()),
    });
    assert_eq!(notes.len(), 2);
    assert!(notes[0].contains("0.9.0") && notes[0].contains("0.8.0"));
    assert_eq!(
        deploy_notes(&acp_client::DeployOutcome {
            version: "0.9.0".to_string(),
            verified: true,
            fallback_from: None,
        }),
        vec![i18n::t!("agent.deploy_verified")],
        "also emit a one-line verification note"
    );
}

/// An agent that exits immediately (writes a reason to stderr and exits 1): the reason (tail of stderr) is shown
/// on a card, while the transcript (persisted side) keeps only how it ended and omits stderr. The passed key is
/// hidden. Since it is a local agent, do not mention SSH. Launch a real process (no prompt sent).
#[cfg(unix)]
#[gpui::test]
fn an_agent_that_exits_at_startup_shows_why(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_agent_exit_{}_{}",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::create_dir_all(&root).expect("can create the working folder");
    let settings_path = root.join("settings.json");
    std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false,"agent_auto_name":false,"sound_done":"off",
                "default_agent":"Broken Agent","enabled_agents":["broken"],
                "agent_servers":{"broken":{"name":"Broken Agent","command":"/bin/sh",
                  "args":["-c","echo 'booting the fake agent' >&2; echo \"error: BROKEN_API_KEY=$BROKEN_API_KEY is invalid\" >&2; exit 1"],
                  "env":{"BROKEN_API_KEY":"secret-0123456789"}}}}"#,
        )
        .expect("can write settings");
    cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
    // Wait for the real process to finish (background I/O runs in real time).
    cx.executor().allow_parking();
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        panel.dest_cwd = Some(root.clone());
        let active = panel.active;
        assert_eq!(panel.threads[active].agent.as_ref(), "Broken Agent");
        panel.resume_session(active, cx);
    });
    let mut settled = false;
    for _ in 0..200 {
        cx.run_until_parked();
        settled = panel.read_with(cx, |panel, _| {
            let thread = &panel.threads[panel.active];
            thread.startup_exit.is_some() && thread.session_lost
        });
        if settled {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(settled, "immediate exit is reported to the UI");
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        let thread = &panel.threads[active];
        let exited = thread.startup_exit.clone().expect("shown on a card");
        assert_eq!(exited.code, Some(1));
        assert_eq!(
            exited.stderr,
            vec![
                "booting the fake agent".to_string(),
                "error: BROKEN_API_KEY=•••• is invalid".to_string()
            ],
            "hide the passed key"
        );
        let saved: Vec<String> = thread
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Agent(text) => Some(text.to_string()),
                _ => None,
            })
            .collect();
        let failure = saved.last().expect("a one-line failure is kept");
        assert!(
            failure.contains(&exit_status_text(&exited)),
            "keep how it ended: {failure}"
        );
        assert!(
            saved.iter().all(|text| !text.contains("invalid")
                && !text.contains("booting")
                && !text.contains("secret-0123456789")),
            "no stderr in the persisted transcript: {saved:?}"
        );
        assert!(panel.render_exit_card(cx).is_some(), "show the card");
        assert!(
            panel.render_session_banner(cx).is_none(),
            "do not overlay the banner while the card is shown"
        );
        // Local agent, so do not mention SSH (in the post-close banner or the mid-turn disconnect line either).
        panel.dismiss_exit_card(active, cx);
        assert!(panel.render_session_banner(cx).is_some());
        assert!(!panel.session_lost_banner_text().contains("SSH"));
        assert!(!panel.session_lost_reason().contains("SSH"));
    });
    std::fs::remove_dir_all(&root).ok();
}

/// Modes use the same discipline: mode_id only. A new tab inherits the previous tab's permission mode.
#[gpui::test]
fn mode_uses_ids_and_new_tab_inherits(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "modes");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.threads[active].permission_mode = "acceptEdits".into();
        let modes = vec![
            ("default".to_string(), "Always Ask".to_string()),
            ("acceptEdits".to_string(), "Accept Edits".to_string()),
        ];
        panel.on_event(
            active,
            AgentEvent::Modes {
                modes,
                current: "default".to_string(),
            },
            cx,
        );
        let thread = &panel.threads[active];
        assert_eq!(
            thread.permission_mode.as_ref(),
            "acceptEdits",
            "keep the selected mode (do not overwrite with advertised current)"
        );
        assert_eq!(thread.current_mode_id.as_ref(), "acceptEdits");
        assert_eq!(
            panel.selector_label(Selector::Mode, cx).as_ref(),
            "Accept Edits"
        );

        // A new tab inherits the previous tab's mode.
        panel.add_thread(cx);
        assert_eq!(
            panel.threads[panel.active].permission_mode.as_ref(),
            "acceptEdits",
            "new tab inherits the previous tab's permission mode"
        );

        // An unavailable mode_id adopts the advertised current.
        let active = panel.active;
        panel.threads[active].permission_mode = "plan".into();
        panel.on_event(
            active,
            AgentEvent::Modes {
                modes: vec![
                    ("default".to_string(), "Always Ask".to_string()),
                    ("acceptEdits".to_string(), "Accept Edits".to_string()),
                ],
                current: "default".to_string(),
            },
            cx,
        );
        assert_eq!(
            panel.threads[active].permission_mode.as_ref(),
            "default",
            "unavailable mode falls back to advertised current"
        );
    });
    let _ = std::fs::remove_file(path);
}

/// O16: if the permission default is "proceed without asking", a thread with no pill memory starts in the "don't ask"
/// mode from the advertisements (and aligns the agent). Stored memory wins; an agent without a "don't ask"
/// mode keeps its default.
#[gpui::test]
fn bypass_by_default_starts_in_the_advertised_bypass_mode(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "bypass-default");
    cx.update(|cx| settings::set_permission_default(cx, "bypass").expect("writable"));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let claude_modes = || {
        vec![
            ("default".to_string(), "Always Ask".to_string()),
            ("acceptEdits".to_string(), "Accept Edits".to_string()),
            (
                "bypassPermissions".to_string(),
                "Bypass Permissions".to_string(),
            ),
        ]
    };
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        assert!(
            panel.threads[active].permission_mode.is_empty(),
            "no pill memory"
        );
        let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.threads[active].command_tx = Some(command_tx);
        panel.on_event(
            active,
            AgentEvent::Modes {
                modes: claude_modes(),
                current: "default".to_string(),
            },
            cx,
        );
        assert_eq!(
            panel.threads[active].permission_mode.as_ref(),
            "bypassPermissions"
        );
        match command_rx.try_recv() {
            Ok(SessionCommand::SetMode(mode)) => assert_eq!(mode, "bypassPermissions"),
            other => panic!("did not align the mode: {other:?}"),
        }

        // The mode selected via the pill (memory) wins.
        panel.add_thread(cx);
        let remembered = panel.active;
        panel.threads[remembered].permission_mode = "acceptEdits".into();
        panel.on_event(
            remembered,
            AgentEvent::Modes {
                modes: claude_modes(),
                current: "default".to_string(),
            },
            cx,
        );
        assert_eq!(
            panel.threads[remembered].permission_mode.as_ref(),
            "acceptEdits"
        );

        // An agent without a "don't ask" mode keeps its default.
        panel.add_thread(cx);
        let plain = panel.active;
        panel.threads[plain].permission_mode = SharedString::default();
        panel.on_event(
            plain,
            AgentEvent::Modes {
                modes: vec![
                    ("build".to_string(), "Build".to_string()),
                    ("plan".to_string(), "Plan".to_string()),
                ],
                current: "build".to_string(),
            },
            cx,
        );
        assert_eq!(panel.threads[plain].permission_mode.as_ref(), "build");
    });
    assert!(is_bypass_mode("yolo") && is_bypass_mode("full-access"));
    assert!(!is_bypass_mode("auto-edit") && !is_bypass_mode("default"));
    let _ = std::fs::remove_file(path);
}

/// Sticky is **per agent** (a separate layer from §8's default_agent). A value_id chosen for one agent
/// does not leak to another; switching agents reopens with each one's last selection, or blank if none.
#[gpui::test]
fn sticky_defaults_are_per_agent(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "per-agent-sticky");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        // Select with the default agent (OpenCode, the preset) → persisted only under that agent's id.
        panel.select_option(Selector::Model, "opus".into(), cx);
        panel.select_option(Selector::Effort, "xhigh".into(), cx);
        let defaults = settings::get(cx).agent_config_defaults;
        assert_eq!(defaults["opencode"]["model"], "opus");
        assert_eq!(defaults["opencode"]["effort"], "xhigh");
        assert!(
            !defaults.contains_key("codex"),
            "do not write to other agents"
        );

        // Switch to Codex → open blank without carrying OpenCode's value_id (another vendor's vocabulary is invalid).
        panel.select_option(Selector::Agent, "Codex".into(), cx);
        assert_eq!(panel.threads[panel.active].agent.as_ref(), "Codex");
        assert!(
            panel.threads[panel.active].model.is_empty(),
            "no Codex selection yet = follow advertised current"
        );

        // Select with Codex → bound only to Codex, OpenCode's side unchanged.
        panel.select_option(Selector::Model, "gpt-5.6-sol".into(), cx);
        let defaults = settings::get(cx).agent_config_defaults;
        assert_eq!(defaults["codex"]["model"], "gpt-5.6-sol");
        assert_eq!(
            defaults["opencode"]["model"], "opus",
            "Codex selection does not pollute OpenCode's sticky"
        );

        // Back to OpenCode → reopen with OpenCode's sticky (opus / xhigh).
        panel.select_option(Selector::Agent, "OpenCode".into(), cx);
        assert_eq!(panel.threads[panel.active].model.as_ref(), "opus");
        assert_eq!(panel.threads[panel.active].effort.as_ref(), "xhigh");

        // §8: the global default_agent is not changed by pill operations.
        assert_eq!(
            settings::get(cx).default_agent,
            "",
            "not written by pill operations (stays automatic)"
        );
    });
    let _ = std::fs::remove_file(path);
}

#[test]
fn mascot_atlases_decode_from_embedded_bytes() {
    // Regression: the mascot decodes from embedded bytes (does not read the build machine's path at runtime)
    // and frame splitting matches the atlas definition.
    let atlases = MascotAtlases::load();
    for (name, image, frame_count) in [
        ("idle", &atlases.idle, 1),
        ("doze", &atlases.doze, 15),
        ("typing", &atlases.typing, 15),
        ("think", &atlases.think, 15),
        ("celebrate", &atlases.celebrate, 15),
        ("plead", &atlases.plead, 15),
        ("worry", &atlases.worry, 15),
    ] {
        assert_eq!(image.frame_count(), frame_count, "frame count for {name}");
        let size = image.size(0);
        assert!(
            size.width.0 > 0 && size.height.0 > 0,
            "{name} is an empty image"
        );
    }
}

/// Transcript links (M12-17). Regression test for the rule that **only resolved links** get underlined.
/// Expected values are taken verbatim from measurements over 2,734 turns of a real thread (JOURNAL 2026-09-16).
#[gpui::test]
fn transcript_links_only_cover_what_resolves(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "transcript-links");
    let root = std::env::temp_dir().join(format!(
        "mycoder_links_{}_{}",
        std::process::id(),
        now_unix_ms()
    ));
    for relative in [
        "crates/agent_panel/src/agent_panel.rs",
        "crates/explorer/src/lib.rs",
        "crates/git_ui/src/lib.rs",
        "docs/ROADMAP.md",
        "target/debug/build.log",
    ] {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("cannot create test directory");
        }
        std::fs::write(&path, "test").expect("cannot write test file");
    }
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        panel.set_destination(
            "mycoder".into(),
            None,
            LocalHost::shared(),
            Some(root.clone()),
            cx,
        );
        // Before the index arrives, bare filenames cannot be resolved (absolute paths and URLs work immediately).
        assert!(panel
            .transcript_links("fixed agent_panel.rs", &[])
            .is_empty());

        // Same list as @mention (gitignored target/ is excluded).
        panel.set_context_files(
            vec![
                "crates/agent_panel/src/agent_panel.rs".into(),
                "crates/explorer/src/lib.rs".into(),
                "crates/git_ui/src/lib.rs".into(),
                "docs/ROADMAP.md".into(),
            ],
            cx,
        );

        // ① Bare filename + line number = the most common measured form; uniquely matched in the index, so openable.
        let text = "fixed agent_panel.rs:42";
        let links = panel.transcript_links(text, &[]);
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(&text[links[0].range.clone()], "agent_panel.rs:42");
        assert_eq!(
            links[0].destination,
            LinkDestination::File {
                path: root.join("crates/agent_panel/src/agent_panel.rs"),
                line: Some(42),
                column: None,
            }
        );

        // ② Multiple files with the same name (there are two `lib.rs`) = cannot decide, so not linkified.
        assert!(panel.transcript_links("look at lib.rs", &[]).is_empty());

        // ③ Common false positives (version numbers, seconds, side-by-side forms like `ja/en`).
        assert!(panel
            .transcript_links("release at 0.5x with v0.1.17. Write both ja/en", &[])
            .is_empty());

        // ④ Files absent from the index but present on disk are openable (rescues generated/gitignored files).
        let links = panel.transcript_links("look at target/debug/build.log", &[]);
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(
            links[0].destination,
            LinkDestination::File {
                path: root.join("target/debug/build.log"),
                line: None,
                column: None,
            }
        );

        // ⑤ Non-existent paths are not underlined (no dead links).
        assert!(panel
            .transcript_links("docs/NOPE.md does not exist", &[])
            .is_empty());

        // ⑥ Markdown links (163 measured citations). Destination is taken from dest, which is not shown in the body.
        let absolute = root.join("docs/ROADMAP.md");
        let source = format!("Look at [ROADMAP.md]({}:157)", absolute.display());
        let blocks = markdown::parse(&source);
        let Some(markdown::Block::Paragraph { text, spans }) = blocks.first() else {
            panic!("no paragraph arrived: {blocks:?}");
        };
        let links = panel.transcript_links(text, spans);
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(&text[links[0].range.clone()], "ROADMAP.md");
        assert_eq!(
            links[0].destination,
            LinkDestination::File {
                path: absolute,
                line: Some(157),
                column: None,
            }
        );

        // ⑦ URLs go to the browser (existence is not checked).
        let links = panel.transcript_links("See https://example.invalid/docs for details", &[]);
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(
            links[0].destination,
            LinkDestination::Url("https://example.invalid/docs".into())
        );
    });
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_file(settings_path);
}

/// In-window toasts (`PanelEvent::TurnEnded` summary) are worded by outcome. It used to say "Completed"
/// even for threads that failed to launch (noticed with the #38 added agent).
#[gpui::test]
fn the_turn_toast_says_how_the_turn_ended(cx: &mut gpui::TestAppContext) {
    let settings_path = std::env::temp_dir().join(format!(
        "mycoder_agent_turn_toast_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    // Do not run AI naming/summary after finish (no real agent is launched in tests).
    std::fs::write(
        &settings_path,
        r#"{"onboarded":true,"agent_auto_name":false,"tier2_summaries":false}"#,
    )
    .expect("can write test settings");
    cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let recorder = seen.clone();
    cx.update(|_window, cx| {
        cx.subscribe(&panel, move |_panel, event: &PanelEvent, _cx| {
            if let PanelEvent::TurnEnded {
                summary, outcome, ..
            } = event
            {
                recorder.borrow_mut().push((*outcome, summary.to_string()));
            }
        })
        .detach();
    });
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        for ending in [
            AgentEvent::TurnEnded {
                reason: TurnEnd::Completed,
            },
            AgentEvent::TurnEnded {
                reason: TurnEnd::Interrupted,
            },
            AgentEvent::Failed("agent exited right after starting".into()),
        ] {
            panel.on_event(active, AgentEvent::TurnStarted, cx);
            panel.on_event(active, ending, cx);
        }
    });
    cx.run_until_parked();
    let head = |key: &str| i18n::t!(key, "elapsed" => "").trim().to_string();
    let seen = seen.borrow();
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert_eq!(seen[0].0, TurnOutcome::Completed);
    assert!(seen[0].1.starts_with(&head("agent.done")), "{seen:?}");
    assert_eq!(seen[1].0, TurnOutcome::Interrupted);
    assert!(
        seen[1].1.starts_with(&head("agent.turn_interrupted")),
        "{seen:?}"
    );
    assert_eq!(seen[2].0, TurnOutcome::Failed);
    assert!(
        seen[2].1.starts_with(&head("agent.turn_failed")),
        "{seen:?}"
    );
    if let Err(error) = std::fs::remove_file(settings_path) {
        eprintln!("Could not remove test settings: {error}");
    }
}

/// Click → event. Pass line/column **as 1-based** (conversion to 0-based is workspace's job).
#[gpui::test]
fn activating_a_link_emits_the_open_request(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "link-activate");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let recorder = seen.clone();
    cx.update(|_window, cx| {
        cx.subscribe(&panel, move |_panel, event: &PanelEvent, _cx| match event {
            PanelEvent::OpenPathRequest { path, line, column } => recorder
                .borrow_mut()
                .push(format!("path {} {line:?} {column:?}", path.display())),
            PanelEvent::OpenUrlRequest { url } => recorder.borrow_mut().push(format!("url {url}")),
            _ => {}
        })
        .detach();
    });
    panel.update(cx, |panel, cx| {
        panel.activate_link(
            LinkDestination::File {
                path: PathBuf::from("/tmp/a.rs"),
                line: Some(42),
                column: Some(7),
            },
            cx,
        );
        panel.activate_link(LinkDestination::Url("https://example.invalid".into()), cx);
    });
    cx.run_until_parked();
    assert_eq!(
        seen.borrow().as_slice(),
        [
            "path /tmp/a.rs Some(42) Some(7)",
            "url https://example.invalid"
        ]
    );
    let _ = std::fs::remove_file(settings_path);
}
/// Link right-click menu: local files offer Finder / default app / copy;
/// relative paths only inside the project. URLs offer only open and copy. Copy writes to the clipboard.
#[gpui::test]
fn link_menu_lists_actions_and_copies(cx: &mut gpui::TestAppContext) {
    use link_menu::LinkMenuAction;
    let settings_path = init_test_settings(cx, "link-menu");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let root = PathBuf::from("/tmp/mycoder-link-menu");
    let inside = LinkDestination::File {
        path: root.join("mockups/history-lr.html"),
        line: None,
        column: None,
    };
    let outside = LinkDestination::File {
        path: PathBuf::from("/etc/hosts"),
        line: None,
        column: None,
    };
    let url = LinkDestination::Url("https://example.invalid".into());
    panel.update(cx, |panel, cx| {
        panel.dest_cwd = Some(root.clone());
        assert_eq!(
            panel.link_menu_actions(&inside),
            [
                LinkMenuAction::Open,
                LinkMenuAction::Reveal,
                LinkMenuAction::OpenWithDefaultApp,
                LinkMenuAction::CopyPath,
                LinkMenuAction::CopyRelativePath,
            ]
        );
        assert!(
            !panel
                .link_menu_actions(&outside)
                .contains(&LinkMenuAction::CopyRelativePath),
            "no relative path outside the project"
        );
        assert_eq!(
            panel.link_menu_actions(&url),
            [LinkMenuAction::Open, LinkMenuAction::CopyPath]
        );
        panel.run_link_menu_action(inside.clone(), LinkMenuAction::CopyRelativePath, cx);
    });
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("mockups/history-lr.html".to_string())
    );
    panel.update(cx, |panel, cx| {
        panel.run_link_menu_action(url.clone(), LinkMenuAction::CopyPath, cx);
        assert!(panel.link_menu.is_none(), "closes after action");
    });
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("https://example.invalid".to_string())
    );
    let _ = std::fs::remove_file(settings_path);
}
/// Regression: while streaming, the transcript does not jump vertically while the recent question is still visible
/// (2026-09-17). Right after `scroll_to_end`, `logical_scroll_top` is the tail sentinel (the item count),
/// and the pinned prompt that read it wrongly judged "the question is hidden above" and flickered every other frame,
/// moving the transcript top and body back and forth by 31.5px. Check the pre-draw (sentinel) decision directly.
#[gpui::test]
fn streaming_does_not_toggle_pinned_prompt(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "stream_pinned_jitter");
    let (panel, cx) = cx.add_window_view(|_window, cx| {
        let mut panel = AgentPanel::new(Theme::dark(), cx);
        if let Some(thread) = panel.threads.get_mut(panel.active) {
            thread.entries.push(Entry::User("I have a question".into()));
            thread.running = true;
        }
        panel.reset_transcript_list(true);
        panel
    });
    // The typewriter runs only in the active window (same path as production).
    cx.update(|window, _cx| window.activate_window());
    cx.run_until_parked();
    for step in 0..4 {
        panel.update(cx, |panel, cx| {
                let active = panel.active;
                panel.on_event(
                    active,
                    AgentEvent::AgentChunk(format!("Additional text {step}.")),
                    cx,
                );
                assert!(
                    !panel.transcript_top_item_pending(),
                    "chunk arrival does not overwrite scroll position with the sentinel (following is FollowMode::Tail)"
                );
                assert!(
                    panel.render_pinned_prompt(cx).is_none(),
                    "no pinned prompt on chunk-arrival draw while the question is visible"
                );
            });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(40));
    }
    // Right after jumping to the tail (sentinel value) via "Go to latest", use the previous real value before layout.
    panel.update(cx, |panel, cx| {
        panel.transcript_list.scroll_to_end();
        assert!(panel.transcript_top_item_pending());
        assert_eq!(panel.transcript_top_item(), 0);
        assert!(panel.render_pinned_prompt(cx).is_none());
        cx.notify();
    });
    cx.run_until_parked();
    panel.update(cx, |panel, _cx| {
        assert!(
            !panel.transcript_top_item_pending(),
            "returns to the real value after prepaint"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}
/// Regression: while tail-following, past lines **only move up** (2026-09-17). Previously (1) Thinking auto-expanded only while generating
/// and collapsed when switching to the body, jumping down by that many lines; and (2) the moment a table delimiter row became complete,
/// it was reinterpreted from two paragraph lines into one header line, moving down 6px. Run real event paths and verify that
/// the preceding entry's y never increases.
#[gpui::test]
fn streaming_never_pushes_earlier_lines_down(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "stream_monotonic");
    let (panel, cx) = cx.add_window_view(|_window, cx| {
        let mut panel = AgentPanel::new(Theme::dark(), cx);
        if let Some(thread) = panel.threads.get_mut(panel.active) {
            for index in 0..30 {
                thread.entries.push(Entry::Agent(
                    format!("Body line {index}\n\nSecond paragraph {index}.").into(),
                ));
            }
            thread.entries.push(Entry::User("I have a question".into()));
            thread.running = true;
        }
        panel.reset_transcript_list(true);
        panel
    });
    cx.update(|window, _cx| window.activate_window());
    cx.simulate_resize(gpui::size(px(420.), px(800.)));
    cx.run_until_parked();
    let mut events: Vec<AgentEvent> = (0..8)
        .map(|step| AgentEvent::ThoughtChunk(format!("Thinking about step {step}.\n")))
        .collect();
    let message =
            "Here is the result.\n\n| Item | Value |\n|---|---|\n| Width | 420 |\n| Height | 800 |\n\nDone.";
    let characters: Vec<char> = message.chars().collect();
    events.extend(
        characters
            .chunks(2)
            .map(|chunk| AgentEvent::AgentChunk(chunk.iter().collect())),
    );
    let mut previous: Option<Pixels> = None;
    for event in events {
        let label = format!("{event:?}");
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.on_event(active, event, cx);
        });
        cx.run_until_parked();
        let current = panel.update(cx, |panel, _cx| {
            panel
                .transcript_regions
                .borrow()
                .iter()
                .filter(|region| region.id.item == 30)
                .find_map(|region| region.bounds.get())
                .map(|bounds| bounds.origin.y)
        });
        if let (Some(before), Some(now)) = (previous, current) {
            assert!(
                now <= before,
                "{label} moved the question row down: {before} -> {now}"
            );
        }
        previous = current.or(previous);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(40));
    }
    assert!(
        previous.is_some(),
        "the question row was drawn at least once"
    );
    let _ = std::fs::remove_file(settings_path);
}

#[test]
fn partial_table_delimiter_is_held_back_until_newline() {
    let held = |text: &str| hold_back_partial_table_delimiter(text.to_string().into()).to_string();
    assert_eq!(held("| Item | Value |\n|--"), "| Item | Value |\n");
    assert_eq!(held("| Item | Value |\n|---|---|"), "| Item | Value |\n");
    // Once the newline arrives it is finalized as a table, so pass through as-is.
    assert_eq!(
        held("| Item | Value |\n|---|---|\n"),
        "| Item | Value |\n|---|---|\n"
    );
    // Do not touch `--` not following a table header, or ordinary prose.
    assert_eq!(held("Body text\n--"), "Body text\n--");
    assert_eq!(
        held("| Item | Value |\n| Width"),
        "| Item | Value |\n| Width"
    );
    assert_eq!(held("|--"), "|--");
}

#[test]
fn live_thought_preview_shows_the_tail_being_written() {
    assert_eq!(
        thought_live_preview("first line\nwriting the second line\n").as_ref(),
        "writing the second line"
    );
    let long_line = "a".repeat(100);
    let preview = thought_live_preview(&long_line);
    assert_eq!(preview.chars().count(), 65);
    assert!(preview.starts_with('…'));
    assert_eq!(thought_live_preview("").as_ref(), "");
}

// ── O2: agent conversation titles ──

/// An agent's conversation title applies to default-named threads, and that agent never gets our own naming again.
/// Do not overwrite human-renamed threads. null (name cleared) keeps the current name.
#[gpui::test]
fn agent_title_names_the_thread_unless_a_human_renamed_it(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "agent_title");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let index = panel.active;
        assert!(is_placeholder_name(&panel.threads[index].name));
        assert!(panel.needs_own_auto_name(&panel.threads[index], cx));

        panel.on_event(
            index,
            AgentEvent::TitleChanged(Some("Login\nFix".into())),
            cx,
        );
        assert_eq!(panel.threads[index].name.as_ref(), "Login Fix");
        assert!(
            !panel.needs_own_auto_name(&panel.threads[index], cx),
            "named = no need for our own naming"
        );
        // Another thread of the same agent (still default-named) also shows this agent self-names.
        panel.add_thread(cx);
        let fresh = panel.active;
        assert!(is_placeholder_name(&panel.threads[fresh].name));
        assert!(
            !panel.needs_own_auto_name(&panel.threads[fresh], cx),
            "do not run claude -p for an agent that sends its own title"
        );

        // null keeps the current name.
        panel.on_event(index, AgentEvent::TitleChanged(None), cx);
        assert_eq!(panel.threads[index].name.as_ref(), "Login Fix");

        // Once the human renames, later conversation titles do not overwrite it.
        let theme = panel.theme.clone();
        let color = panel.threads[index].color;
        let editor = cx.new(|cx| {
            let mut editor = EditorView::plain(theme, color, true, cx);
            editor.set_plain_text("My chosen name", cx);
            editor
        });
        panel.renaming = Some((index, editor));
        panel.confirm_rename(cx);
        panel.on_event(
            index,
            AgentEvent::TitleChanged(Some("Agent's name".into())),
            cx,
        );
        assert_eq!(panel.threads[index].name.as_ref(), "My chosen name");
    });
    let _ = std::fs::remove_file(settings_path);
}

/// The manual-rename mark persists in the DB and is not overwritten by conversation titles after restart (panel rebuild + restore).
/// Threads without the mark still accept conversation titles after restore.
#[gpui::test]
fn a_human_rename_survives_restart(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "agent_title_restart");
    let db_path = std::env::temp_dir().join(format!(
        "mycoder_agent_title_restart_{}_{}.db",
        std::process::id(),
        now_unix_ms()
    ));
    let storage = storage::Storage::open(&db_path).expect("can open DB");
    for (id, name) in [
        ("renamed-1", "Hand-picked name"),
        ("auto-1", "Design discussion"),
    ] {
        storage
            .upsert_thread(id, name, 0, "", None, Some("Claude Code"), None, 0, 0)
            .expect("can write thread row");
    }
    storage
        .set_thread_name_custom("renamed-1", true)
        .expect("can write mark");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        panel.set_storage(storage.clone(), cx);
        let renamed = panel
            .thread_index_by_id("renamed-1")
            .expect("manually renamed thread is restored");
        let auto = panel
            .thread_index_by_id("auto-1")
            .expect("the other thread is also restored");
        assert!(panel.threads[renamed].name_is_custom);
        assert!(!panel.threads[auto].name_is_custom);
        for index in [renamed, auto] {
            panel.on_event(
                index,
                AgentEvent::TitleChanged(Some("Conversation title".into())),
                cx,
            );
        }
        assert_eq!(panel.threads[renamed].name.as_ref(), "Hand-picked name");
        assert_eq!(panel.threads[auto].name.as_ref(), "Conversation title");
    });
    let names: Vec<(String, String)> = storage
        .load_threads()
        .expect("can read the list")
        .into_iter()
        .map(|row| (row.0, row.1))
        .collect();
    assert!(
        names.contains(&("auto-1".to_string(), "Conversation title".to_string())),
        "conversation title is saved: {names:?}"
    );
    let _ = std::fs::remove_file(settings_path);
    let _ = std::fs::remove_file(db_path);
}

// ── O2: composer `/` completion ──

fn slash(name: &str, description: &str, hint: Option<&str>) -> acp_client::SlashCommand {
    acp_client::SlashCommand {
        name: name.into(),
        description: description.into(),
        hint: hint.map(str::to_string),
    }
}

/// Only the text between a leading `/` and whitespace is the filter word. Through `/name ` means awaiting an argument.
/// Multiple lines, IME composition, and a `/` not at line start are excluded.
#[test]
fn slash_input_reads_the_leading_command_word() {
    assert_eq!(
        slash_input("/", true, false),
        SlashInput::Query(String::new())
    );
    assert_eq!(
        slash_input("/co", true, false),
        SlashInput::Query("co".into())
    );
    assert_eq!(
        slash_input("/review ", true, false),
        SlashInput::AwaitingArgs("review".into())
    );
    assert_eq!(
        slash_input("/review auth", true, false),
        SlashInput::Inactive
    );
    assert_eq!(
        slash_input("/co", false, false),
        SlashInput::Inactive,
        "multiple lines"
    );
    assert_eq!(
        slash_input("/é", true, true),
        SlashInput::Inactive,
        "IME composing"
    );
    assert_eq!(slash_input("see /co", true, false), SlashInput::Inactive);
    assert_eq!(slash_input("", true, false), SlashInput::Inactive);
}

/// Highest fuzzy-match score first (same scoring as ⌘P), ties in agent order. Non-matches are hidden.
#[test]
fn slash_matches_rank_by_fuzzy_score_then_agent_order() {
    let commands = vec![
        slash("review-commit", "Review a commit", Some("commit sha")),
        slash("compact", "Compact", None),
        slash("mcp:github:pr", "Open a PR", None),
        slash("context", "Context usage", None),
    ];
    let names = |query: &str| -> Vec<&str> {
        slash_matches(&commands, query)
            .into_iter()
            .map(|index| commands[index].name.as_str())
            .collect()
    };
    assert_eq!(names("co"), vec!["compact", "context", "review-commit"]);
    assert_eq!(names("pr"), vec!["mcp:github:pr"]);
    assert_eq!(
        names(""),
        vec!["review-commit", "compact", "mcp:github:pr", "context"],
        "empty filter shows all in advertised order"
    );
    assert!(names("zz").is_empty());
    assert_eq!(slash_insertion("compact"), "/compact ");
    assert_eq!(
        slash_insertion("$lint-fix"),
        "$lint-fix ",
        "Codex skills are invoked with $"
    );
}

#[test]
fn a_leading_path_is_not_a_slash_command() {
    assert!(is_slash_command("/compact"));
    assert!(is_slash_command("/review auth"));
    assert!(is_slash_command("/mcp:github:pr 12"));
    assert!(!is_slash_command("look at /Users/me/a.rs"));
    assert!(!is_slash_command("/"));
    assert!(!is_slash_command("compact"));
}

/// O16: `.mycoder/recipes/*.md` appears in `/` completion as `mycoder:<name>`; selecting it inserts its body (no send).
#[gpui::test]
fn recipes_show_up_in_slash_completion_and_insert_their_text(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "recipes");
    let root = std::env::temp_dir().join(format!("mycoder_recipe_panel_{}", std::process::id()));
    std::fs::remove_dir_all(&root).ok();
    std::fs::create_dir_all(root.join(".mycoder/recipes")).expect("can create");
    std::fs::write(
        root.join(".mycoder/recipes/review.md"),
        "# Review the changes and comment\nRead the diff and list problems.",
    )
    .expect("writable");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update_in(cx, |panel, window, cx| {
        panel.set_destination(
            "project".into(),
            None,
            LocalHost::shared(),
            Some(root.clone()),
            cx,
        );
        panel.focus_composer(window, cx);
    });
    cx.run_until_parked();
    panel.update_in(cx, |panel, _window, cx| {
        panel.composer.update(cx, |composer, cx| {
            composer.set_plain_text("/mycoder:rev", cx)
        });
    });
    cx.run_until_parked();
    let items = panel.read_with(cx, |panel, cx| {
        panel
            .slash_popup_items(cx)
            .into_iter()
            .map(|index| panel.slash_commands(cx)[index].clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].name, "mycoder:review");
    assert_eq!(items[0].description, "Review the changes and comment");
    panel.update_in(cx, |panel, _window, cx| {
        let index = panel.slash_popup_items(cx)[0];
        panel.accept_slash_command(index, cx);
    });
    assert_eq!(
        panel.read_with(cx, |panel, cx| panel.composer.read(cx).plain_text()),
        "Read the diff and list problems."
    );
    std::fs::remove_dir_all(&root).ok();
    std::fs::remove_file(settings_path).ok();
}

/// With real key delivery (default keymap's Editor context): select with ↑↓ and insert `/name ` with Enter / Tab.
/// Esc closes only completion and does not stop the turn (Esc after closing interrupts as before).
/// Does not open during IME composition.
#[gpui::test]
fn slash_popup_keys_choose_and_insert_a_command(cx: &mut gpui::TestAppContext) {
    use gpui::EntityInputHandler as _;
    let settings_path = init_test_settings(cx, "slash-keys");
    cx.update(|cx| {
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("default keymap loads");
        cx.bind_keys(bindings);
    });
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let set_text = |cx: &mut gpui::VisualTestContext, text: &'static str| {
        panel.update_in(cx, |panel, _window, cx| {
            panel
                .composer
                .update(cx, |composer, cx| composer.set_plain_text(text, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };
    let composer_text = |cx: &mut gpui::VisualTestContext| {
        panel.read_with(cx, |panel, cx| panel.composer.read(cx).plain_text())
    };
    panel.update_in(cx, |panel, window, cx| {
        let active = panel.active;
        panel.on_event(
            active,
            AgentEvent::Commands(vec![
                slash("compact", "Compact", None),
                slash("context", "Context usage", None),
                slash("cost", "Cost", None),
                slash("review", "Review", Some("instructions")),
            ]),
            cx,
        );
        panel.focus_composer(window, cx);
    });
    set_text(cx, "/co");
    let names = |cx: &mut gpui::VisualTestContext| -> Vec<String> {
        panel.read_with(cx, |panel, cx| {
            panel
                .slash_popup_items(cx)
                .into_iter()
                .map(|index| panel.slash_commands(cx)[index].name.clone())
                .collect()
        })
    };
    assert_eq!(names(cx), vec!["compact", "context", "cost"]);

    cx.simulate_keystrokes("down");
    cx.simulate_keystrokes("up up");
    assert_eq!(
        panel.read_with(cx, |panel, _cx| panel.slash.selected),
        2,
        "at the first item, ↑ wraps to the last"
    );
    cx.simulate_keystrokes("down down enter");
    assert_eq!(
        composer_text(cx),
        "/context ",
        "Enter inserts the candidate, not a newline"
    );
    assert!(names(cx).is_empty(), "closes after insertion");

    set_text(cx, "/rev");
    cx.simulate_keystrokes("tab");
    assert_eq!(composer_text(cx), "/review ");
    assert_eq!(
        panel.read_with(cx, |panel, _cx| panel.slash.input.clone()),
        SlashInput::AwaitingArgs("review".into()),
        "state where the argument hint is shown"
    );

    // Esc closes only completion (does not stop the turn). Esc after closing interrupts as before.
    set_text(cx, "/c");
    panel.update(cx, |panel, _cx| {
        let active = panel.active;
        panel.threads[active].running = true;
    });
    cx.simulate_keystrokes("escape");
    assert!(names(cx).is_empty(), "closed by Esc");
    assert!(
        panel.read_with(cx, |panel, _cx| panel.threads[panel.active].running),
        "Esc that closes completion does not stop the turn"
    );
    cx.simulate_keystrokes("o");
    assert!(
        names(cx).is_empty(),
        "does not reopen until the leading `/` is gone"
    );
    cx.simulate_keystrokes("escape");
    assert!(
        !panel.read_with(cx, |panel, _cx| panel.threads[panel.active].running),
        "with completion closed, Esc interrupts"
    );

    // Do not open during IME composition (Enter confirms the composition, so do not steal it).
    set_text(cx, "");
    panel.update_in(cx, |panel, window, cx| {
        panel.composer.update(cx, |composer, cx| {
            composer.replace_and_mark_text_in_range(None, "/é", None, window, cx)
        });
    });
    cx.run_until_parked();
    assert_eq!(
        panel.read_with(cx, |panel, _cx| panel.slash.input.clone()),
        SlashInput::Inactive
    );
    assert!(names(cx).is_empty());
    let _ = std::fs::remove_file(settings_path);
}

/// Completion works from the current line even at the end of a long draft, and the replacement position keeps full-text byte coordinates.
#[gpui::test]
fn mention_completion_preserves_multiline_offsets(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "mention-multiline-offsets");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        let prefix = "Previous explanation.\n".repeat(1000);
        panel.set_context_files(vec!["src/file.rs".into()], cx);
        panel.composer.update(cx, |composer, cx| {
            composer.set_plain_text(&format!("{prefix}look ＠ｆｉｌ"), cx);
        });
        panel.refresh_mention_state(cx);
        assert_eq!(
            panel.mention.word,
            Some((prefix.len() + "look ".len(), "fil".into()))
        );
        assert_eq!(
            panel.mention.candidates,
            vec![SharedString::from("src/file.rs")]
        );
        panel.accept_mention(0, cx);
        assert_eq!(
            panel.composer.read(cx).plain_text(),
            format!("{prefix}look @src/file.rs ")
        );
        // Even if an @ remains on an earlier line, do not show candidates for ordinary text on the current line.
        panel.composer.update(cx, |composer, cx| {
            composer.set_plain_text("@file\nordinary input", cx);
        });
        panel.refresh_mention_state(cx);
        assert!(panel.mention.word.is_none());
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Typing `@` in the composer opens project file candidates; select with ↑↓ and insert `@path ` into the body with Enter / Tab.
/// While candidates are open, Enter confirms rather than sends, and Esc closes candidates rather than interrupting.
/// Verify through the default keymap (`Editor` context enter / tab / down / escape).
#[gpui::test]
fn mention_popup_keys_choose_and_insert_a_file(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "mention-keys");
    cx.update(|cx| {
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("default keymap loads");
        cx.bind_keys(bindings);
    });
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let set_text = |cx: &mut gpui::VisualTestContext, text: &str| {
        let text = text.to_string();
        panel.update_in(cx, |panel, _window, cx| {
            panel
                .composer
                .update(cx, |composer, cx| composer.set_plain_text(&text, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };
    let composer_text = |cx: &mut gpui::VisualTestContext| {
        panel.read_with(cx, |panel, cx| panel.composer.read(cx).plain_text())
    };
    let candidates = |cx: &mut gpui::VisualTestContext| -> Vec<String> {
        panel.read_with(cx, |panel, _cx| {
            if !panel.mention.open() {
                return Vec::new();
            }
            panel
                .mention
                .candidates
                .iter()
                .map(|path| path.to_string())
                .collect()
        })
    };
    panel.update_in(cx, |panel, window, cx| {
        panel.set_context_files(
            vec![
                "crates/workspace/src/workspace/fleet_view.rs".into(),
                "docs/FLEET.md".into(),
                "docs/hospital-ai-features scene notes (3).pdf".into(),
            ],
            cx,
        );
        panel.focus_composer(window, cx);
    });

    set_text(cx, "Look at @fle");
    assert_eq!(
        candidates(cx),
        vec![
            "crates/workspace/src/workspace/fleet_view.rs",
            "docs/FLEET.md"
        ],
        "candidates open for the word after `@` (same order as ⌘P)"
    );
    cx.simulate_keystrokes("down enter");
    assert_eq!(
        composer_text(cx),
        "Look at @docs/FLEET.md ",
        "Enter inserts the selected row, not send"
    );
    assert!(candidates(cx).is_empty(), "closes after insertion");
    assert!(
        panel.read_with(cx, |panel, _cx| panel.threads[panel.active]
            .entries
            .is_empty()),
        "Enter is not send while candidates are open"
    );

    // Insert a space after non-ASCII text and quote paths containing spaces (`@"…"`; Tab also inserts).
    set_text(cx, "é@hospital");
    cx.simulate_keystrokes("tab");
    assert_eq!(
        composer_text(cx),
        "é @\"docs/hospital-ai-features scene notes (3).pdf\" "
    );

    // Esc only closes candidates (does not stop the turn). Does not reopen for the same `@`.
    set_text(cx, "@doc");
    panel.update(cx, |panel, _cx| {
        let active = panel.active;
        panel.threads[active].running = true;
    });
    assert!(!candidates(cx).is_empty());
    cx.simulate_keystrokes("escape");
    assert!(candidates(cx).is_empty(), "closed by Esc");
    assert!(
        panel.read_with(cx, |panel, _cx| panel.threads[panel.active].running),
        "Esc that closes candidates does not stop the turn"
    );
    cx.simulate_keystrokes("s");
    assert!(
        candidates(cx).is_empty(),
        "does not reopen for the dismissed `@`"
    );
    assert_eq!(composer_text(cx), "@docs");

    // Do not open for email addresses.
    set_text(cx, "mail foo@fle");
    assert!(candidates(cx).is_empty());
    let _ = std::fs::remove_file(settings_path);
}

/// Attachments (＋context chips) are prepended as `@path` **every time** until removed with ×. Paths with spaces are
/// wrapped in `@"…"` — otherwise Claude Code cuts at the space and does not attach the contents (measured on 2026-09-30
/// by running the bundled claude without an API connection).
#[gpui::test]
fn attachments_ride_every_turn_and_spaced_paths_are_quoted(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "attachment-prefix");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.threads[active].command_tx = Some(command_tx);
        panel.dest_cwd = Some(std::env::temp_dir());
        panel.threads[active].context = vec![
            "docs/FLEET.md".into(),
            "docs/hospital-ai-features scene notes (3).pdf".into(),
        ];
        let mut sent = |panel: &mut AgentPanel, prompt: &str, cx: &mut Context<AgentPanel>| {
            panel.send_prompt_text(prompt.to_string(), cx);
            panel.threads[active].running = false;
            match command_rx.try_recv() {
                Ok(SessionCommand::Prompt(text)) => text,
                other => panic!("prompt was not sent: {other:?}"),
            }
        };
        let expected = |prompt: &str| {
            format!(
                "@docs/FLEET.md\n@\"docs/hospital-ai-features scene notes (3).pdf\"\n\n{prompt}"
            )
        };
        assert_eq!(sent(panel, "Look", cx), expected("Look"));
        assert_eq!(
            sent(panel, "Continue", cx),
            expected("Continue"),
            "also attached to the second message"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Slash commands are sent with one body block only: no `@path` attachments or images (Claude reads the last block,
/// Codex the first). Attachments stay in place and attach to the next normal send.
#[gpui::test]
fn a_slash_command_is_sent_alone_and_keeps_the_attachments(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "slash-send");
    let root = std::env::temp_dir().join(format!(
        "mycoder_slash_send_{}_{}",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::create_dir_all(&root).expect("can create temp directory");
    std::fs::write(root.join("shot.png"), [0x89, b'P', b'N', b'G']).expect("can write image");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
            let active = panel.active;
            let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
            panel.threads[active].command_tx = Some(command_tx);
            panel.dest_cwd = Some(root.clone());
            panel.set_prompt_context(active, "ROLE\n".to_string());
            panel.threads[active].context = vec!["src/lib.rs".into(), "shot.png".into()];

            panel.send_prompt_text("/compact".to_string(), cx);
            panel.threads[active].running = false;
            match command_rx.try_recv() {
                Ok(SessionCommand::Prompt(text)) => assert_eq!(text, "/compact"),
                other => panic!("slash must be sent as a body-only Prompt: {other:?}"),
            }
            assert_eq!(
                panel.threads[active].context,
                vec![
                    SharedString::from("src/lib.rs"),
                    SharedString::from("shot.png")
                ],
                "do not remove attachments (images also remain until the next normal send)"
            );

            // A request starting with a path is not a slash command = send with attachments, images, and context.
            panel.send_prompt_text("look at /Users/me/a.rs".to_string(), cx);
            panel.threads[active].running = false;
            match command_rx.try_recv() {
                Ok(SessionCommand::PromptWithImages { text, images }) => {
                    assert_eq!(
                        text,
                        "@src/lib.rs\n<mycoder-context>\nROLE\n</mycoder-context>\n\nlook at /Users/me/a.rs"
                    );
                    assert_eq!(images.len(), 1);
                }
                other => panic!("normal request includes attachments: {other:?}"),
            }
            assert_eq!(
                panel.threads[active].context,
                vec![SharedString::from("src/lib.rs")],
                "image is removed on the message it was sent with"
            );
        });
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(settings_path);
}

/// Workbench's one-line live digest (spec "live thread digests"): while working, a live composition of the current tool and
/// in-progress plan items; when done, the summary saved at turn end; when idle, the last request
/// (flattened to one line); with no conversation, an idle phrase. Always one line (row height never grows).
#[gpui::test]
fn digest_line_follows_the_thread_state(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "digest-line");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, _cx| {
        let thread = &mut panel.threads[0];

        // Idle, no conversation = idle phrase.
        assert_eq!(
            thread.digest_line(),
            SharedString::from(i18n::t!("agent.digest_idle"))
        );

        // Idle with a request = the last request flattened to one line (multi-line requests use the first line + …).
        thread.last_prompt = Some("first line\nsecond line".into());
        assert_eq!(thread.digest_line().as_ref(), "first line …");

        // Working = live composition of current tool + in-progress plan items; ignore the saved summary.
        thread.running = true;
        thread.digest = Some("previous turn summary".into());
        thread.plan.push(acp_client::PlanItem {
            content: "Make it green".into(),
            status: acp_client::PlanStatus::InProgress,
        });
        thread.entries.push(Entry::Step {
            id: None,
            tool: "Bash".into(),
            args: String::new().into(),
            result: None,
            result_lines: 0,
            diffs: Vec::new(),
            parent: None,
        });
        let working = thread.digest_line();
        assert!(
            working.contains("Bash"),
            "working shows the current tool: {working}"
        );
        assert!(
            working.contains("Make it green"),
            "also shows the in-progress plan item: {working}"
        );

        // Done = the summary saved at turn end (neither live composition nor idle request).
        thread.running = false;
        thread.done = Some(TurnEnd::Completed);
        thread.digest = Some("Conclusion: tests are green".into());
        assert_eq!(thread.digest_line().as_ref(), "Conclusion: tests are green");

        // Interrupted = say so (state takes priority over the saved summary).
        thread.done = Some(TurnEnd::Interrupted);
        assert_eq!(
            thread.digest_line(),
            SharedString::from(i18n::t!("agent.digest_interrupted"))
        );
    });
    let _ = std::fs::remove_file(path);
}

/// The goal (`/goal`) is shown as received and cleared by null. It clears in a new conversation and remains in a continued one
/// until the agent re-sends it.
#[gpui::test]
fn the_goal_follows_the_agent_and_resets_with_a_fresh_session(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "agent-goal");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        assert!(panel.render_gutter_goal(cx).is_none());
        let goal = acp_client::AgentGoal {
            objective: "Make the tests green".into(),
            status: acp_client::GoalStatus::Paused,
        };
        panel.on_event(active, AgentEvent::GoalChanged(Some(goal.clone())), cx);
        assert_eq!(panel.threads[active].goal.as_ref(), Some(&goal));
        assert!(
            panel.render_gutter_goal(cx).is_some(),
            "appears in the gutter's Goal section"
        );

        // Goal operations (O17): show only advertised ones that fit the state; pressing sends to the agent.
        use acp_client::GoalAction::{Clear, Pause, Resume};
        assert_eq!(
            goal_actions_for(acp_client::GoalStatus::Paused, &[]),
            Vec::new(),
            "hidden when nothing is advertised"
        );
        panel.on_event(
            active,
            AgentEvent::GoalControls(vec![Pause, Resume, Clear]),
            cx,
        );
        // A new session decides operations again (none if no advertisement arrives).
        panel.on_event(
            active,
            AgentEvent::SessionStarted {
                session_id: "other".into(),
                resumed: true,
                resumable: true,
                steerable: false,
            },
            cx,
        );
        assert!(panel.threads[active].goal_actions.is_empty());
        panel.on_event(
            active,
            AgentEvent::GoalControls(vec![Pause, Resume, Clear]),
            cx,
        );
        assert_eq!(
            goal_actions_for(goal.status, &panel.threads[active].goal_actions),
            vec![Resume, Clear],
            "while paused, show resume and cancel"
        );
        assert_eq!(
            goal_actions_for(acp_client::GoalStatus::Active, &[Pause, Clear]),
            vec![Pause, Clear]
        );
        assert_eq!(
            goal_actions_for(acp_client::GoalStatus::Complete, &[Pause, Resume]),
            Vec::new()
        );
        let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.threads[active].command_tx = Some(command_tx);
        panel.send_goal_action(Resume, cx);
        assert!(
            matches!(command_rx.try_recv(), Ok(SessionCommand::Goal(Resume))),
            "pressed operation flows to the agent"
        );
        panel.threads[active].command_tx = None;

        let started = |resumed: bool| AgentEvent::SessionStarted {
            session_id: "sess".into(),
            resumed,
            resumable: true,
            steerable: false,
        };
        panel.on_event(active, started(true), cx);
        assert!(
            panel.threads[active].goal.is_some(),
            "kept in a continued conversation"
        );
        panel.on_event(active, started(false), cx);
        assert!(
            panel.threads[active].goal.is_none(),
            "clears in a new conversation"
        );

        panel.on_event(active, AgentEvent::GoalChanged(Some(goal)), cx);
        panel.on_event(active, AgentEvent::GoalChanged(None), cx);
        assert!(panel.threads[active].goal.is_none(), "cleared by null");
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Regression test (handling a side effect of reading updates while idle from O2): do not concatenate increments received while idle
/// onto a body saved at turn end; those increments would never be written to the DB. Put them in a new entry so the next save
/// persists them. Mid-turn increments still concatenate into one entry.
#[gpui::test]
fn chunks_after_a_saved_turn_start_a_new_entry(cx: &mut gpui::TestAppContext) {
    let settings_path = init_test_settings(cx, "idle-chunks");
    let db_path = std::env::temp_dir().join(format!(
        "mycoder_agent_idle_chunks_{}_{}.db",
        std::process::id(),
        now_unix_ms()
    ));
    let storage = storage::Storage::open(&db_path).expect("can open DB");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let thread_id = panel.update(cx, |panel, cx| {
        panel.set_storage(storage.clone(), cx);
        let active = panel.active;
        panel.on_event(active, AgentEvent::TurnStarted, cx);
        panel.on_event(active, AgentEvent::AgentChunk("first answer".into()), cx);
        panel.on_event(active, AgentEvent::AgentChunk(" continued".into()), cx);
        panel.on_event(
            active,
            AgentEvent::TurnEnded {
                reason: TurnEnd::Completed,
            },
            cx,
        );
        // Body received while idle (the agent continued on its own or a background task reported).
        panel.on_event(active, AgentEvent::AgentChunk("idle report".into()), cx);
        let texts: Vec<String> = panel.threads[active]
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Agent(text) => Some(text.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["first answer continued", "idle report"]);
        panel.persist_thread(active);
        panel.threads[active].id.clone()
    });
    let saved: Vec<String> = storage
        .load_recent_turns(&thread_id, 10)
        .expect("can read turns")
        .into_iter()
        .map(|(_, content)| content)
        .collect();
    assert_eq!(saved, vec!["first answer continued", "idle report"]);
    let _ = std::fs::remove_file(settings_path);
    let _ = std::fs::remove_file(db_path);
}

/// O11: write turn tokens and cost (deltas of conversation totals) to the ledger; accumulate rate limits into the per-agent
/// global store. For a conversation continued after restart, cost is based on the ledger's last cumulative total
/// (do not put past amounts on one turn).
#[gpui::test]
fn turn_usage_is_recorded_and_rate_limits_are_shared(cx: &mut gpui::TestAppContext) {
    use acp_client::usage::{LimitStatus, LimitWindow, RateLimits, TurnTokens, WindowUsage};
    let settings_path = std::env::temp_dir().join(format!(
        "mycoder_agent_usage_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(
        &settings_path,
        r#"{"onboarded":true,"agent_auto_name":false,"tier2_summaries":false,"sound_done":"off"}"#,
    )
    .expect("can write settings");
    cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
    let db_path = std::env::temp_dir().join(format!(
        "mycoder_agent_usage_{}_{}.db",
        std::process::id(),
        now_unix_ms()
    ));
    let storage = storage::Storage::open(&db_path).expect("can open DB");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let now_secs = now_unix_ms() / 1000;
    let turn = |panel: &mut AgentPanel, cost: f64, tokens: u64, cx: &mut Context<AgentPanel>| {
        let active = panel.active;
        panel.on_event(active, AgentEvent::TurnStarted, cx);
        panel.on_event(
            active,
            AgentEvent::SessionCost {
                amount: cost,
                currency: "USD".into(),
            },
            cx,
        );
        panel.on_event(
            active,
            AgentEvent::TurnUsage(TurnTokens {
                input: tokens / 2,
                output: tokens / 2,
                total: tokens,
                ..TurnTokens::default()
            }),
            cx,
        );
        panel.on_event(
            active,
            AgentEvent::TurnEnded {
                reason: TurnEnd::Completed,
            },
            cx,
        );
    };
    let thread_id = panel.update(cx, |panel, cx| {
        panel.set_storage(storage.clone(), cx);
        let active = panel.active;
        panel.on_event(
            active,
            AgentEvent::SessionStarted {
                session_id: "session-1".into(),
                resumed: false,
                resumable: true,
                steerable: false,
            },
            cx,
        );
        panel.on_event(
            active,
            AgentEvent::RateLimits(RateLimits {
                status: Some(LimitStatus::Warning),
                windows: vec![WindowUsage {
                    window: LimitWindow::FiveHour,
                    used_percent: Some(85.0),
                    resets_at: Some(now_secs + 3_600),
                }],
            }),
            cx,
        );
        turn(panel, 0.4, 100, cx);
        turn(panel, 1.0, 50, cx);
        let limits = cx
            .try_global::<usage::UsageLimits>()
            .expect("rate-limit store exists");
        let preset = limits.agent("OpenCode").expect("the thread's agent value");
        assert!(preset.near_limit(now_secs), "85% should be highlighted");
        assert_eq!(panel.active_agent().as_deref(), Some("OpenCode"));
        panel.threads[active].id.clone()
    });
    // Ledger append runs in the background (R11, do not block the UI thread on DB).
    cx.run_until_parked();
    let rows = storage.daily_usage(0, 0).expect("can read totals");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].agent, "OpenCode");
    assert_eq!(rows[0].turns, 2);
    assert_eq!(rows[0].total_tokens, Some(150));
    assert!(
        (rows[0].cost_usd.expect("cost") - 1.0).abs() < 1e-9,
        "{rows:?}"
    );

    // Simulate restart: clear the thread's memory and continue the same conversation. The first total (1.3) includes the past 1.0.
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.threads[active].usage = usage::CostMeter::default();
        panel.on_event(
            active,
            AgentEvent::SessionStarted {
                session_id: "session-1".into(),
                resumed: true,
                resumable: true,
                steerable: false,
            },
            cx,
        );
        turn(panel, 1.3, 10, cx);
    });
    cx.run_until_parked();
    let rows = storage.daily_usage(0, 0).expect("can read totals");
    assert!(
        (rows[0].cost_usd.expect("cost") - 1.3).abs() < 1e-9,
        "continued conversation adds only the 0.3 delta: {rows:?}"
    );
    assert_eq!(
        storage.last_session_cost(&thread_id).expect("readable"),
        Some(1.3)
    );

    // A turn reporting cost but no tokens (R08): write tokens as absent, not 0,
    // and do not add to the total (the count of reporting turns makes this clear).
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.on_event(active, AgentEvent::TurnStarted, cx);
        panel.on_event(
            active,
            AgentEvent::SessionCost {
                amount: 1.5,
                currency: "USD".into(),
            },
            cx,
        );
        panel.on_event(
            active,
            AgentEvent::TurnEnded {
                reason: TurnEnd::Completed,
            },
            cx,
        );
    });
    cx.run_until_parked();
    let rows = storage.daily_usage(0, 0).expect("can read totals");
    assert_eq!(rows[0].turns, 4, "{rows:?}");
    assert_eq!(
        rows[0].total_tokens,
        Some(160),
        "do not add turns with no report"
    );
    assert_eq!(rows[0].token_turns, 3, "three turns reported tokens");
    assert_eq!(rows[0].cost_turns, 4, "{rows:?}");
    assert!(
        (rows[0].cost_usd.expect("cost") - 1.5).abs() < 1e-9,
        "{rows:?}"
    );
    let _ = std::fs::remove_file(settings_path);
    let _ = std::fs::remove_file(db_path);
}

/// R08: even for the same Claude Code, sessions launched before and after changing the auth environment (config `agent_servers.claude.env`)
/// accumulate under separate keys and do not mix. A running session keeps its launch key even if settings change later;
/// the statusbar chip (`active_usage_key`) follows the current thread's key.
/// No process is launched (the key is built from the launch destination and settings, just like production `start_session`).
#[gpui::test]
fn rate_limits_of_two_auth_environments_do_not_mix(cx: &mut gpui::TestAppContext) {
    use acp_client::usage::{LimitStatus, LimitWindow, RateLimits, WindowUsage};
    let settings_path = std::env::temp_dir().join(format!(
        "mycoder_agent_usage_keys_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_auto_name":false,"tier2_summaries":false,"sound_done":"off","agent_prewarm":false,
                "agent_servers":{"claude":{"type":"registry","env":{"CLAUDE_CODE_OAUTH_TOKEN":"token-work"}}}}"#,
        )
        .expect("can write settings");
    cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let now_secs = now_unix_ms() / 1000;
    let limits_at = |percent: f64| {
        AgentEvent::RateLimits(RateLimits {
            status: Some(LimitStatus::Allowed),
            windows: vec![WindowUsage {
                window: LimitWindow::FiveHour,
                used_percent: Some(percent),
                resets_at: Some(now_secs + 3_600),
            }],
        })
    };
    // Mimic a launched session: give the thread a send channel and the key determined by the launch destination and settings.
    let attach = |panel: &mut AgentPanel,
                  index: usize,
                  cx: &mut Context<AgentPanel>|
     -> (usage::UsageKey, mpsc::UnboundedReceiver<SessionCommand>) {
        // This test fingerprints Claude's `agent_servers.claude.env`, so pin the agent (with
        // nothing enabled, the placeholder is the preset OpenCode, which ignores that config).
        panel.threads[index].agent = "Claude Code".into();
        let key = panel.prospective_usage_key(index, cx);
        let (command_tx, commands) = mpsc::unbounded::<SessionCommand>();
        panel.threads[index].command_tx = Some(command_tx);
        panel.threads[index].usage_key = Some(key.clone());
        (key, commands)
    };

    // First session: launch with the work token.
    let (first, work, _first_commands) = panel.update(cx, |panel, cx| {
        let first = panel.active;
        let (work, commands) = attach(panel, first, cx);
        (first, work, commands)
    });
    // Change the config env to the personal token, then launch the second session.
    cx.update(|_window, cx| {
        settings::set_user_value(
            cx,
            "agent_servers",
            serde_json::json!({
                "claude": {"type": "registry", "env": {"CLAUDE_CODE_OAUTH_TOKEN": "token-personal"}}
            }),
        )
        .expect("can rewrite settings");
    });
    let (second, personal, _second_commands) = panel.update(cx, |panel, cx| {
        let second = panel.new_thread_index(cx);
        let (personal, commands) = attach(panel, second, cx);
        (second, personal, commands)
    });
    assert_ne!(
        work, personal,
        "different auth environment gives a different key"
    );
    assert_eq!(
        work.profile.as_ref(),
        "",
        "separated by the env fingerprint, not the store path"
    );

    panel.update(cx, |panel, cx| {
        // Even after settings changed to personal, the first session's notices go to the work key.
        panel.on_event(first, limits_at(20.0), cx);
        panel.on_event(second, limits_at(70.0), cx);
        let limits = cx
            .try_global::<usage::UsageLimits>()
            .expect("rate-limit store exists");
        assert_eq!(
            limits.get(&work).map(|limits| limits.headline(now_secs)),
            Some(vec![(LimitWindow::FiveHour, 20.0)])
        );
        assert_eq!(
            limits
                .get(&personal)
                .map(|limits| limits.headline(now_secs)),
            Some(vec![(LimitWindow::FiveHour, 70.0)])
        );
        assert!(
            limits.agent("Claude Code").is_none(),
            "nothing accumulates under the default environment key"
        );
        assert_eq!(limits.agents().count(), 2);

        // The chip follows the current thread's key.
        assert_eq!(panel.active, second);
        assert_eq!(panel.active_usage_key(cx), Some(personal.clone()));
        panel.focus_thread(first, cx);
        assert_eq!(
            panel.active_usage_key(cx),
            Some(work.clone()),
            "a thread launched with the previous settings shows the previous key's value"
        );
        // A thread whose session was folded looks at the key it would have when relaunched with current settings
        // (it does not show the previous key's value as current).
        panel.threads[first].command_tx = None;
        assert_eq!(panel.active_usage_key(cx), Some(personal.clone()));
        // A late notice from the previous session after folding also goes to that session's key.
        panel.on_event(first, limits_at(25.0), cx);
        let limits = cx
            .try_global::<usage::UsageLimits>()
            .expect("rate-limit store exists");
        assert_eq!(
            limits.get(&work).map(|limits| limits.headline(now_secs)),
            Some(vec![(LimitWindow::FiveHour, 25.0)])
        );
        assert_eq!(
            limits
                .get(&personal)
                .map(|limits| limits.headline(now_secs)),
            Some(vec![(LimitWindow::FiveHour, 70.0)])
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

#[test]
fn markdown_export_renders_a_turn() {
    let entries = vec![
        Entry::User("fix the bug".into()),
        Entry::Step {
            id: None,
            tool: "Bash".into(),
            args: "cargo test".into(),
            result: Some("ok".into()),
            result_lines: 1,
            diffs: Vec::new(),
            parent: None,
        },
        Entry::Agent("done".into()),
        Entry::User("thanks".into()),
        Entry::Agent("you are welcome".into()),
    ];
    let md = thread_to_markdown(&entries);
    assert!(md.contains("## You"));
    assert!(md.contains("fix the bug"));
    assert!(md.contains("**\u{23FA} Bash**"));
    assert!(md.contains("## Agent"));
    assert!(md.contains("done"));
    assert!(md.contains("thanks"));
    // The response around entry 1 (the step) covers the first question and its answer only.
    let resp = response_to_markdown(&entries, 1);
    assert!(resp.contains("fix the bug"));
    assert!(!resp.contains("thanks"));
    assert!(resp.contains("done"));
}

// ── Keyboard agent/model switching (opencode CLI conventions) ──

/// Shift+Tab (`agent::CycleAgent`) switches to the **next** enabled agent and wraps around after
/// the last. Agent availability depends on the environment, so the expectation is derived from the
/// panel's own choice list (fewer than two choices = nothing to cycle, the call must be a no-op).
#[gpui::test]
fn cycle_agent_switches_to_the_next_enabled_agent(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "cycle-agent");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let choices = panel.selector_choices(Selector::Agent, cx);
        if choices.len() < 2 {
            panel.cycle_agent(cx);
            return; // nothing to cycle on this machine; the call must simply not panic
        }
        let start_value = panel.selector_value(Selector::Agent);
        let position = choices
            .iter()
            .position(|choice| choice.value == start_value)
            .unwrap_or(0);
        panel.cycle_agent(cx);
        assert_eq!(
            panel.selector_value(Selector::Agent),
            choices[(position + 1) % choices.len()].value,
            "one Shift+Tab = the next agent in the pill's order"
        );
        // Cycling through every choice lands back on the starting agent (wrap-around).
        for _ in 1..choices.len() {
            panel.cycle_agent(cx);
        }
        assert_eq!(panel.selector_value(Selector::Agent), start_value);
    });
    let _ = std::fs::remove_file(path);
}

/// On a thread whose conversation has started, cycling does **not** swap the agent in place
/// (transcripts would mix): it opens a new thread for the chosen agent, exactly like the pill.
#[gpui::test]
fn cycle_agent_on_a_started_thread_opens_a_new_thread(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "cycle-agent-started");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let choices = panel.selector_choices(Selector::Agent, cx);
        if choices.len() < 2 {
            return; // environment-dependent: nothing to switch to
        }
        let active = panel.active;
        panel.threads[active].entries.push(Entry::User("hi".into()));
        let original_agent = panel.threads[active].agent.clone();
        let expected = {
            let position = choices
                .iter()
                .position(|choice| choice.value == original_agent)
                .unwrap_or(0);
            choices[(position + 1) % choices.len()].value.clone()
        };
        let before = panel.threads.len();
        panel.cycle_agent(cx);
        assert_eq!(panel.threads.len(), before + 1, "a new thread was opened");
        assert_eq!(panel.active, before, "the new thread is in front");
        assert_eq!(panel.threads[before].agent, expected);
        assert_eq!(
            panel.threads[active].agent, original_agent,
            "the started conversation keeps its agent"
        );
    });
    let _ = std::fs::remove_file(path);
}

/// ⌃⇧T cycles to the next advertised variant (wrapping), ⌃X M toggles the model menu, and locked
/// pills are no-ops (opencode CLI conventions, real key dispatch with the non-mac keymap the
/// Linux/Windows builds actually use). ⌃T stays NewThread (see the keymap_core derivation test).
#[gpui::test]
fn model_and_variant_keys_open_the_menus(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "agent-selector-keys");
    cx.update(|cx| {
        let json = keymap_core::default_keymap_json(keymap_core::KeymapPlatform::Windows);
        let bindings = keymap_core::load_bindings(&json, cx).expect("the default keymap loads");
        cx.bind_keys(bindings);
    });
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update_in(cx, |panel, window, cx| {
        // Locked: no advertisements in stock yet → both keys must be no-ops.
        assert!(panel.selector_choices(Selector::Model, cx).is_empty());
        panel.toggle_selector_menu_from_key(Selector::Model, window, cx);
        assert_eq!(panel.open_menu, None);
        panel.toggle_selector_menu_from_key(Selector::Effort, window, cx);
        assert_eq!(panel.open_menu, None);
    });
    // Seed the advertisement stock the way a real session would (Configs event under the
    // launch-time key), then drop the session so the stock path is the one being tested. The
    // login fingerprint is refreshed first so the seeded key matches the key the menu-open path
    // re-derives (`toggle_menu` rechecks the login, issue #38 H3).
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.refresh_login_fingerprint(cx);
        let key = panel.prospective_stock_key(&panel.threads[active], cx);
        let (command_tx, _command_rx) = futures::channel::mpsc::unbounded();
        panel.threads[active].stock_key = Some(key);
        panel.threads[active].command_tx = Some(command_tx);
        panel.on_event(
            active,
            AgentEvent::Configs(vec![
                config(
                    ConfigCategory::Model,
                    "fable",
                    &[("fable", "Fable"), ("opus", "Opus")],
                ),
                config(
                    ConfigCategory::ThoughtLevel,
                    "medium",
                    &[("low", "Low"), ("high", "High")],
                ),
            ]),
            cx,
        );
        panel.threads[active].command_tx = None;
    });
    panel.update_in(cx, |panel, window, cx| panel.focus_composer(window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("ctrl-shift-t");
    panel.read_with(cx, |panel, _| {
        assert_eq!(
            panel.selector_value(Selector::Effort),
            SharedString::from("low"),
            "unset effort: ctrl-shift-t picks the first advertised variant"
        );
    });
    cx.simulate_keystrokes("ctrl-shift-t");
    cx.simulate_keystrokes("ctrl-shift-t");
    panel.read_with(cx, |panel, _| {
        assert_eq!(
            panel.selector_value(Selector::Effort),
            SharedString::from("low"),
            "cycling wraps around after the last variant"
        );
    });
    panel.read_with(cx, |panel, _| {
        assert_eq!(panel.open_menu, None, "cycling does not open a menu");
    });
    // ⌃X T opens the variant menu; Esc closes it (while the menu is open the panel owns the keys,
    // so Esc reaches the menu instead of the composer / transcript).
    cx.simulate_keystrokes("ctrl-x t");
    panel.read_with(cx, |panel, _| {
        assert_eq!(
            panel.open_menu,
            Some(Selector::Effort),
            "ctrl-x t opens variant"
        );
    });
    cx.simulate_keystrokes("escape");
    panel.read_with(cx, |panel, _| {
        assert_eq!(panel.open_menu, None, "esc closes the selector menu");
    });
    // ⌃X P cycles the permission mode; nothing advertised here → a no-op.
    cx.simulate_keystrokes("ctrl-x p");
    panel.read_with(cx, |panel, _| {
        assert_eq!(
            panel.open_menu, None,
            "nothing advertised = nothing happens"
        );
    });
    // ⌃X M + type-to-filter + Enter accepts. The typed letters must NOT reach the composer.
    cx.simulate_keystrokes("ctrl-x m");
    panel.read_with(cx, |panel, _| {
        assert_eq!(
            panel.open_menu,
            Some(Selector::Model),
            "ctrl-x m opens model"
        );
    });
    cx.simulate_keystrokes("op");
    panel.read_with(cx, |panel, cx| {
        assert_eq!(
            panel
                .selector_filter
                .as_ref()
                .map(|(filter, _)| filter.clone()),
            Some("op".to_string()),
            "typing filters the open menu"
        );
        assert_eq!(
            panel.composer.read(cx).plain_text(),
            "",
            "filtering must not leak into the composer"
        );
    });
    cx.simulate_keystrokes("enter");
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.open_menu, None, "enter accepts the highlighted row");
        assert_eq!(
            panel.selector_value(Selector::Model),
            SharedString::from("opus")
        );
        assert_eq!(
            panel.composer.read(cx).plain_text(),
            "",
            "enter in the menu must not submit the composer"
        );
    });
    // ⌃X A opens the agent menu (needs at least one usable agent on this machine).
    let agent_choices =
        panel.read_with(cx, |panel, cx| panel.selector_choices(Selector::Agent, cx));
    if !agent_choices.is_empty() {
        cx.simulate_keystrokes("ctrl-x a");
        panel.read_with(cx, |panel, _| {
            assert_eq!(
                panel.open_menu,
                Some(Selector::Agent),
                "ctrl-x a opens agent"
            );
        });
        cx.simulate_keystrokes("escape");
        panel.read_with(cx, |panel, _| {
            assert_eq!(panel.open_menu, None);
        });
    }
    // Shift+Tab cycles the agent from the composer as well (needs ≥2 usable agents).
    let choices = panel.read_with(cx, |panel, cx| panel.selector_choices(Selector::Agent, cx));
    if choices.len() >= 2 {
        let before = panel.read_with(cx, |panel, _| panel.selector_value(Selector::Agent));
        let position = choices
            .iter()
            .position(|choice| choice.value == before)
            .unwrap_or(0);
        cx.simulate_keystrokes("shift-tab");
        panel.read_with(cx, |panel, _| {
            assert_eq!(
                panel.selector_value(Selector::Agent),
                choices[(position + 1) % choices.len()].value,
                "shift-tab switches the agent with the composer focused"
            );
        });
    }
    let _ = std::fs::remove_file(path);
}

/// ⌃⌥⇧T (`agent::CycleVariantBackward`) walks to the **previous** variant, wrapping from the
/// first advertised variant back to the last (seeded stock; no keymap needed).
#[gpui::test]
fn cycle_variant_backward_walks_backwards(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "cycle-variant-backward");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.refresh_login_fingerprint(cx);
        let key = panel.prospective_stock_key(&panel.threads[active], cx);
        let (command_tx, _command_rx) = futures::channel::mpsc::unbounded();
        panel.threads[active].stock_key = Some(key);
        panel.threads[active].command_tx = Some(command_tx);
        panel.on_event(
            active,
            AgentEvent::Configs(vec![config(
                ConfigCategory::ThoughtLevel,
                "medium",
                &[("low", "Low"), ("high", "High")],
            )]),
            cx,
        );
        panel.threads[active].command_tx = None;
        panel.threads[active].effort = "low".into();
        panel.cycle_variant_backward(cx);
        assert_eq!(
            panel.selector_value(Selector::Effort),
            SharedString::from("high"),
            "backward from the first choice wraps to the last"
        );
        panel.cycle_variant_backward(cx);
        assert_eq!(
            panel.selector_value(Selector::Effort),
            SharedString::from("low"),
            "backward moves to the previous variant"
        );
    });
    let _ = std::fs::remove_file(path);
}

/// Cycling emits `PanelEvent::SelectorChanged` with the new display name, so workspace can flash
/// the one-line HUD ("Variant → High") while the user is looking at the prompt, not the pill.
#[gpui::test]
fn cycling_emits_the_selector_changed_hud_event(cx: &mut gpui::TestAppContext) {
    let path = init_test_settings(cx, "cycle-hud");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let recorder = seen.clone();
    cx.update(|_window, cx| {
        cx.subscribe(&panel, move |_panel, event: &PanelEvent, _cx| {
            if let PanelEvent::SelectorChanged { selector, label } = event {
                recorder.borrow_mut().push(format!("{selector} {label}"));
            }
        })
        .detach();
    });
    panel.update(cx, |panel, cx| {
        let active = panel.active;
        panel.refresh_login_fingerprint(cx);
        let key = panel.prospective_stock_key(&panel.threads[active], cx);
        let (command_tx, _command_rx) = futures::channel::mpsc::unbounded();
        panel.threads[active].stock_key = Some(key);
        panel.threads[active].command_tx = Some(command_tx);
        panel.on_event(
            active,
            AgentEvent::Configs(vec![config(
                ConfigCategory::ThoughtLevel,
                "medium",
                &[("low", "Low"), ("high", "High")],
            )]),
            cx,
        );
        panel.threads[active].command_tx = None;
        panel.cycle_variant(cx);
        panel.cycle_variant(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        seen.borrow().as_slice(),
        ["variant Low", "variant High"],
        "each cycle surfaces the new value as the HUD"
    );
    let _ = std::fs::remove_file(path);
}
