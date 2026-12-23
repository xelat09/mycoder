//! ui — reusable UI components. The core is [`Picker`] (one fuzzy list reused by every modal).
//!
//! ARCHITECTURE §4: the command palette, file finder and project switcher all ride on this Picker.
//! It holds a list of [`PickerItem`]s and reports confirm/cancel via [`PickerEvent`]
//! (the host interprets the ids). Colors are used only in the positions allowed by UI-SPEC §1.3 (selected face = accent-dim).
// Clippy baseline: type_complexity: GPUI callbacks and protocol payloads intentionally carry wide tuple types.
#![allow(clippy::type_complexity)]

/// Font settings (UI and code, O27). Pull names from here instead of hardcoding them.
mod density;
pub mod emoji;
pub mod fonts;
/// Path and URL detection in body text (shared by `agent_panel` transcripts and `terminal_view`).
pub mod links;
/// The fuzzy list behind every modal (⌘P, ⌘O, …), split out of this hub.
mod picker;
/// Keyboard scrolling and auto-hiding scrollbars (shared by all screens).
pub mod scroll;
pub use density::{row_height, row_padding, RowDensity};
pub use fonts::{code_font, ui_font, FontFamilies};
pub use picker::{Picker, PickerEvent, PickerItem};
pub use scroll::{
    on_scroll_actions, on_scroll_actions_with_edges, scrollbar, scrollbar_horizontal,
    DelegateTarget, ScrollLineDown, ScrollLineUp, ScrollPageDown, ScrollPageUp, ScrollTarget,
    ScrollToBottom, ScrollToTop, ScrollbarState, PAGE_OVERLAP,
};

use gpui::{
    div, ease_out_quint, hsla, prelude::*, px, svg, Animation, AnimationExt, AnyView, App,
    BoxShadow, Context, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement, KeyDownEvent,
    MouseButton, Render, ScrollHandle, SharedString, Window,
};
use std::cmp::Reverse;
use std::path::PathBuf;
use std::time::Duration;
use theme_core::Theme;

/// Payload and ghost when dragging an explorer row. Three possible destinations:
/// the chat composer (@mention reference), a folder/background in the explorer (Finder-style move), and
/// the terminal (paste the quoted path).
/// `path` is the display string for @mentions (preferably project-relative); `source` is the absolute path used for moving.
#[derive(Clone)]
pub struct DraggedFile {
    pub path: SharedString,
    pub source: PathBuf,
    pub theme: Theme,
}

impl Render for DraggedFile {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(self.theme.bg2)
            .border_1()
            .border_color(self.theme.border)
            .text_size(px(12.))
            .text_color(self.theme.fg0)
            .child(format!("@{}", self.path))
    }
}

/// A simple tooltip that fades in on hover. gpui creates the tooltip view after a 500ms delay, but
/// **does not animate it**, so we apply a one-shot opacity 0→1 fade-in here on appearance
/// (one-shot, so no redraw after settling = does not break idle 0%).
/// Usage: `div().id("x").tooltip(ui::Tooltip::text("Description", theme))`.
pub struct Tooltip {
    text: SharedString,
    theme: Theme,
}

impl Tooltip {
    /// Returns a builder (`Fn(&mut Window, &mut App) -> AnyView`) that can be passed straight to `.tooltip(...)`.
    pub fn text(
        text: impl Into<SharedString>,
        theme: Theme,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        let text = text.into();
        move |_window, cx| {
            let tooltip = Tooltip {
                text: text.clone(),
                theme: theme.clone(),
            };
            cx.new(|_cx| tooltip).into()
        }
    }

    /// Dev preview: returns the tooltip contents (a static box with no fade). Check its look in headless capture.
    pub fn preview(text: impl Into<SharedString>, theme: &Theme) -> impl IntoElement {
        tooltip_box(text.into(), theme)
    }
}

/// Tooltip appearance (rounded corners, bg2, border, drop shadow, text). Shared by render and preview.
fn tooltip_box(text: SharedString, theme: &Theme) -> impl IntoElement {
    div()
        .px(px(8.))
        .py(px(4.))
        .rounded(px(6.))
        .bg(theme.bg2)
        .border_1()
        .border_color(theme.border)
        .text_size(px(11.5))
        .text_color(theme.fg0)
        // Shadow for a floating feel (slightly darker for the dark UI).
        .shadow(vec![
            BoxShadow::new(px(0.), px(4.), hsla(0., 0., 0., 0.36)).blur_radius(px(12.))
        ])
        .child(text)
}

impl Render for Tooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // Add padding for the shadow so it looks like it floats. One-shot fade-in on appearance (gpui does not
        // animate tooltips, so we add the fade-in here; one-shot = no redraw after settling; reduce motion is
        // handled by the animation itself).
        div()
            .p(px(4.))
            .child(tooltip_box(self.text.clone(), &self.theme))
            .with_animation(
                "tooltip-fade",
                Animation::new(Duration::from_millis(110)).with_easing(ease_out_quint()),
                |element, delta| element.opacity(delta),
            )
            .into_any_element()
    }
}

/// Penalty that pushes `detail` matches ([`PickerItem::match_detail`]) below name matches.
const DETAIL_MATCH_PENALTY: i32 = 1000;

/// Returns the indices of items matching the query, in best-first order (the Picker's refilter core).
/// Rank = fuzzy-match score + [`PickerItem::boost`]. Ties keep the original order (stable sort).
/// Non-matching items never appear, even with a boost.
pub fn rank_items(query: &str, items: &[PickerItem]) -> Vec<usize> {
    let mut scored: Vec<(usize, i32)> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            fuzzy_score(query, &item.label)
                .or_else(|| {
                    // Only search the path etc. when the name did not match. Always rank below name matches.
                    item.match_detail
                        .then_some(item.detail.as_ref())
                        .flatten()
                        .and_then(|detail| detail_score(query, detail))
                        .map(|score| score.saturating_sub(DETAIL_MATCH_PENALTY))
                })
                .map(|score| (index, score.saturating_add(item.boost)))
        })
        .collect();
    scored.sort_by_key(|a| Reverse(a.1));
    scored.into_iter().map(|(index, _)| index).collect()
}

/// Matching on paths etc. ([`PickerItem::match_detail`]). Only matches when the typed word appears verbatim
/// (fuzzy matching would hit scattered characters in long paths, leaving nearly everything for `api`). Matches nearer the end
/// (closer to the folder name) rank higher.
fn detail_score(query: &str, detail: &str) -> Option<i32> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let detail = detail.to_lowercase();
    let position = detail.rfind(&query)?;
    let distance_from_end = detail.len() - position - query.len();
    Some(-(distance_from_end as i32) / 4)
}

/// Public wrapper for benchmarks (so examples/bench_fuzzy can measure ⌘P refilter cost).
#[doc(hidden)]
pub fn fuzzy_score_for_bench(query: &str, text: &str) -> Option<i32> {
    fuzzy_score(query, text)
}

/// Simple subsequence fuzzy score. Returns `Some(score)` if every character of query appears in text in order.
/// Rewards consecutive matches and matches near the start. Case-insensitive. An empty query matches everything (score 0).
/// Shared so the Picker (⌘P etc.) and the composer's `/` completion sort the same way.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let text_chars: Vec<char> = text.to_lowercase().chars().collect();
    let mut score = 0i32;
    let mut cursor = 0usize;
    let mut last_match: Option<usize> = None;
    for query_char in query.to_lowercase().chars() {
        let mut matched = None;
        while cursor < text_chars.len() {
            if text_chars[cursor] == query_char {
                matched = Some(cursor);
                cursor += 1;
                break;
            }
            cursor += 1;
        }
        let position = matched?;
        if last_match == Some(position.wrapping_sub(1)) {
            score += 6; // consecutive-match bonus
        }
        score -= position as i32 / 4; // slight bonus for matches near the start
        last_match = Some(position);
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matches_subsequence() {
        assert!(fuzzy_score("mn", "main.rs").is_some());
        assert!(fuzzy_score("xyz", "main.rs").is_none());
        assert_eq!(fuzzy_score("", "anything"), Some(0));
    }

    fn items(labels: &[(&str, i32)]) -> Vec<PickerItem> {
        labels
            .iter()
            .enumerate()
            .map(|(id, (label, boost))| PickerItem::new(id, *label).with_boost(*boost))
            .collect()
    }

    /// ⌘P ordering (D19): boosts (recently opened = +, ignored = −) are added to the score;
    /// with an empty query, order follows the boosts (ties keep the original order). Non-matching items never appear, even with a boost.
    #[test]
    fn rank_items_adds_boost_to_the_fuzzy_score() {
        let list = items(&[
            ("src/a.rs", 0),
            ("src/main.rs", 0),
            ("src/recent.rs", 10_000),
            ("build/ignored.rs", -10_000),
        ]);
        assert_eq!(rank_items("", &list), vec![2, 0, 1, 3]);
        assert_eq!(
            rank_items("rs", &list).first(),
            Some(&2),
            "Recently opened files come first"
        );
        assert_eq!(
            rank_items("rs", &list).last(),
            Some(&3),
            "Ignored files come last"
        );
        assert_eq!(
            rank_items("main", &list),
            vec![1],
            "Non-matching items do not appear"
        );
    }

    /// Recently used items (`match_detail`): a name miss can still match on the path. Name matches always rank above.
    /// Items without the mark (e.g. ⌘P) are not searched by path.
    #[test]
    fn rank_items_matches_detail_only_when_asked() {
        let list = vec![
            PickerItem::new(0, "api")
                .with_detail("/Users/me/Work/mycoder-api")
                .with_match_detail(),
            PickerItem::new(1, "mycoder")
                .with_detail("/Users/me/Work/mycoder")
                .with_match_detail(),
            PickerItem::new(2, "notes").with_detail("/Users/me/mycoder-notes"),
        ];
        assert_eq!(
            rank_items("mycoder", &list),
            vec![1, 0],
            "Name matches first, path-only matches below, unmarked items do not appear"
        );
        assert_eq!(
            rank_items("work", &list),
            vec![1, 0],
            "Matches a name in the middle of a folder path; matches nearer the folder name rank higher"
        );
        assert_eq!(
            rank_items("mwk", &list),
            Vec::<usize>::new(),
            "Paths do not match scattered characters"
        );
    }

    #[test]
    fn contiguous_scores_higher_than_scattered() {
        let contiguous = fuzzy_score("main", "main.rs").unwrap();
        let scattered = fuzzy_score("main", "m-a-i-n.rs").unwrap();
        assert!(
            contiguous > scattered,
            "Consecutive matches score higher than scattered ones"
        );
    }
}
