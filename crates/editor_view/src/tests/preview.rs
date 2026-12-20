use super::*;

/// O29: `.csv` can be drawn as a table with ⌘⇧V (`set_rendered_markdown`), but `.txt` cannot.
/// If you change the text, read the table again.
#[gpui::test]
fn csv_files_toggle_into_a_table(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("mycoder_table_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("I can make it");
    let csv = dir.join("data.csv");
    std::fs::write(&csv, "id,name\n1,Alice\n2,\"Bob, Jr.\"\n").expect("I can write");
    let text = dir.join("notes.txt");
    std::fs::write(&text, "id,name\n").expect("I can write");
    let (table_editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_file(&csv).expect("Readable"),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    table_editor.update_in(cx, |editor, _window, cx| {
        assert!(editor.has_text_preview());
        editor.set_rendered_markdown(true, cx);
        assert!(editor.rendered_markdown());
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    table_editor.update_in(cx, |editor, _window, _cx| {
        let rows: Vec<Vec<String>> = editor.table.rows.clone();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2], vec!["2".to_string(), "Bob, Jr.".to_string()]);
    });
    table_editor.update_in(cx, |editor, _window, cx| {
        editor.set_rendered_markdown(false, cx);
        editor.replace_all_text("id,name\n1,Alice\n2,\"Bob, Jr.\"\n3,Carol\n", cx);
        editor.set_rendered_markdown(true, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    table_editor.update_in(cx, |editor, _window, _cx| {
        assert_eq!(
            editor.table.rows.len(),
            4,
            "Reread if the version of the text changes"
        );
    });

    let (text_editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_file(&text).expect("Readable"),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    text_editor.update_in(cx, |editor, _window, cx| {
        assert!(!editor.has_text_preview());
        editor.set_rendered_markdown(true, cx);
        assert!(!editor.rendered_markdown(), ".txt is not a table");
    });
    std::fs::remove_dir_all(&dir).ok();
}

#[gpui::test]
fn front_matter_is_shown_as_properties_not_as_a_heading(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("mycoder_front_matter_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("I can make it");
    let path = dir.join("post.md");
    let filler: String = (0..80)
        .map(|index| format!("Paragraph {index}\n\n"))
        .collect();
    std::fs::write(
        &path,
        format!(
            "---\ntitle: Hello\ntags: [a, b]\n---\n# Body\n\n[toc]\n\n{filler}## Part\n\nText\n"
        ),
    )
    .expect("I can write");
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_file(&path).expect("Readable"),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    editor.update_in(cx, |editor, _window, cx| {
        editor.set_rendered_markdown(true, cx)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    editor.update_in(cx, |editor, _window, _cx| {
            let front_matter = editor.markdown_front_matter.clone().expect("front matter");
            assert_eq!(
                front_matter.entries,
                vec![
                    ("title".to_string(), "Hello".to_string()),
                    ("tags".to_string(), "a, b".to_string()),
                ]
            );
            assert!(
                matches!(
                    editor.markdown_blocks.first(),
                    Some(markdown::Block::Heading { level: 1, text, .. }) if text == "Body"
                ),
                "\u{9589}\u{3058}\u{306e} --- \u{3067}\u{898b}\u{51fa}\u{3057}\u{306b}\u{306a}\u{3089}\u{306a}\u{3044}: {:?}",
                editor.markdown_blocks.first()
            );
            // The destination from the table of contents is the immediate child of the scrolling element (the front matter table is number 0).
            let part = markdown_preview::toc_entries(&editor.markdown_blocks, 1)
                .into_iter()
                .find(|entry| entry.text == "Part")
                .expect("Listed in Table of Contents");
            assert_eq!(editor.markdown_scroll.offset().y, px(0.));
            editor.markdown_scroll.scroll_to_top_of_item(part.child);
        });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    editor.update_in(cx, |editor, _window, _cx| {
        assert!(
            editor.markdown_scroll.offset().y < px(0.),
            "\u{898b}\u{51fa}\u{3057}\u{307e}\u{3067}\u{6d41}\u{308c}\u{308b}: {:?}",
            editor.markdown_scroll.offset()
        );
    });
    std::fs::remove_dir_all(&dir).ok();
}

#[gpui::test]
fn the_side_preview_follows_typing(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("mycoder_side_preview_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("I can make it");
    let markdown_path = dir.join("notes.md");
    std::fs::write(&markdown_path, "# Notes\n").expect("I can write");
    let text_path = dir.join("notes.txt");
    std::fs::write(&text_path, "# Notes\n").expect("I can write");
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_file(&markdown_path).expect("Readable"),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    editor.update_in(cx, |editor, _window, cx| {
        editor.set_rendered_markdown(true, cx);
        editor.set_side_preview(true, cx);
        assert!(editor.side_preview());
        assert!(
            !editor.rendered_markdown(),
            "Show the main text when arranging them"
        );
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    editor.update_in(cx, |editor, _window, cx| {
        assert!(editor.content_origin.is_some(), "Text is drawn on the left");
        assert_eq!(editor.markdown_blocks.len(), 1, "Preview on the right");
        editor.move_to_end(&MoveToEnd, _window, cx);
        editor.insert_text("\n## Added\n", cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    editor.update_in(cx, |editor, _window, _cx| {
        assert!(
            editor.markdown_blocks.iter().any(|block| matches!(
                block,
                markdown::Block::Heading { level: 2, text, .. } if text == "Added"
            )),
            "\u{6253}\u{3063}\u{305f}\u{5206}\u{304c}\u{53f3}\u{306b}\u{51fa}\u{308b}: {:?}",
            editor.markdown_blocks
        );
    });

    let (text_editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_file(&text_path).expect("Readable"),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    text_editor.update_in(cx, |editor, _window, cx| {
        editor.set_side_preview(true, cx);
        assert!(!editor.side_preview(), "Do not arrange in .txt");
    });
    std::fs::remove_dir_all(&dir).ok();
}

#[gpui::test]
fn dropped_text_lands_on_the_line_under_the_pointer(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_str("first\nsecond\nthird\n"),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    editor.update_in(cx, |editor, window, cx| {
        let origin = editor
            .content_origin
            .expect("After drawing, there is an origin for the text.");
        let row_two = gpui::point(origin.x, origin.y + px(editor.line_height_value() * 1.5));
        editor.insert_dropped_text(Some(row_two), "![a](a.png)", window, cx);
        assert_eq!(
            editor.buffer().text(),
            "first\n![a](a.png)second\nthird\n",
            "\u{843d}\u{3068}\u{3057}\u{305f}\u{884c}\u{306e}\u{982d}"
        );
        // If it is above the main text (tab/breadcrumb), move to the caret (after the inserted text).
        let above = gpui::point(origin.x, origin.y - px(4.));
        editor.insert_dropped_text(Some(above), "!", window, cx);
        assert_eq!(editor.buffer().text(), "first\n![a](a.png)!second\nthird\n");
    });
}
