use super::*;
use crate::pages::search_matches;

#[test]
fn search_needs_every_word_somewhere() {
    let haystacks = ["auto save", "save after stopping editing", "auto_save"];
    assert!(search_matches("save", &haystacks));
    assert!(search_matches("AUTO", &haystacks), "ignore case");
    assert!(
        search_matches("auto stopping", &haystacks),
        "each word may be in any field"
    );
    assert!(
        !search_matches("auto font", &haystacks),
        "all words are required"
    );
    assert!(
        !search_matches("   ", &haystacks),
        "whitespace alone is not a search"
    );
}
/// Settings search (O27): for row-matched pages, count only matching rows and omit pages with no
/// matches. Other pages are matched by page name. Opening a page clears the search.
#[gpui::test]
fn search_lists_matching_settings_across_pages(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder-settings-search-{}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{ "onboarded": true }"#).expect("seed");
    cx.update(|cx| init(Some(path.clone()), None, cx));
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        // Don't probe a real CLI during render.
        view.availability_pending = false;
        view
    });
    let search = |query: &str, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, cx| {
            view.search
                .update(cx, |search, cx| search.set_plain_text(query, cx))
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            let settings = get(cx);
            view.search_sections(&settings, cx)
                .into_iter()
                .map(|(page, _, hits)| (page, hits))
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        search("preview_tabs", cx),
        vec![(SettingsPage::Preferences, 1)],
        "also match settings.json keys; omit non-matching pages"
    );
    assert_eq!(
        search("tab_size preview", cx),
        Vec::new(),
        "all words are required"
    );
    assert!(
        search("MCP", cx).contains(&(SettingsPage::Mcp, 1)),
        "pages without rows are matched by page name"
    );
    view.update(cx, |view, cx| {
        assert!(view.searching());
        view.open_page(SettingsPage::Mcp, cx);
        assert!(!view.searching(), "opening a page clears the search");
        assert_eq!(view.page, SettingsPage::Mcp);
        assert!(view.search.read(cx).plain_text().is_empty());
    });
    std::fs::remove_file(&path).ok();
}
