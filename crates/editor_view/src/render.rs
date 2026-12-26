use super::*;
use crate::element::EditorElement;

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Composer can notify [`ComposerEvent`] to the parent (agent_panel) (delegation of Enter transmission).
impl EventEmitter<ComposerEvent> for EditorView {}
impl EventEmitter<PastedImage> for EditorView {}

/// Confirm input notification (used by workspace to auto-trigger completion).
impl EventEmitter<EditorInputEvent> for EditorView {}

/// Hover dwell notification (used by workspace for LSP hover requests).
impl EventEmitter<EditorHoverEvent> for EditorView {}

/// Notification of formatted preview link (workspace opens as URL/file).
impl EventEmitter<PreviewLinkClicked> for EditorView {}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The font settings (O27) are reset every time you draw (it takes effect from the next drawing after the settings are changed).
        if let Some(fonts) = cx.try_global::<ui::FontFamilies>() {
            if *fonts != self.fonts {
                self.fonts = fonts.clone();
            }
        }
        // CSV/TSV table (O29): Just read. The table will be restored with the edition (it will not be reread by redrawing the idle).
        if self.rendered_markdown && self.is_table() {
            let version = self.buffer.version();
            if self.table_version != version {
                let delimiter = self
                    .buffer
                    .path()
                    .and_then(table_preview::table_delimiter)
                    .unwrap_or(',');
                self.table = Rc::new(table_preview::parse_delimited(
                    &self.buffer.text(),
                    delimiter,
                    table_preview::MAX_ROWS,
                ));
                self.table_version = version;
            }
            let truncated = self.table.truncated.then(|| {
                SharedString::from(i18n::t!(
                    "editor.table_truncated",
                    "n" => table_preview::MAX_ROWS,
                    "key" => keymap_core::keystroke_label("ctrl-shift-v")
                ))
            });
            return div()
                .key_context("Editor")
                .track_focus(&self.focus_handle)
                .size_full()
                .on_action(cx.listener(Self::toggle_rendered_markdown))
                .child(table_preview::render_table(
                    self.table.clone(),
                    &self.theme,
                    self.fonts.code.clone(),
                    self.font_size,
                    &self.table_scroll,
                    truncated,
                ))
                .into_any_element();
        }
        // `.md` Formatting preview (rendered side): Replace EditorElement and do not include the editing handler/mouse.
        // Cache the block with the version key (do not reparse with idle redraw).
        if self.rendered_markdown && self.is_markdown() {
            let preview = self.markdown_preview_element(cx);
            return div()
                .key_context("Editor")
                .track_focus(&self.focus_handle)
                .size_full()
                .bg(self.theme.bg1)
                .text_color(self.theme.fg0)
                .font_family(self.fonts.ui.clone())
                .on_action(cx.listener(Self::toggle_rendered_markdown))
                .on_action(cx.listener(Self::toggle_side_preview))
                .child(preview)
                .into_any_element();
        }
        // ⌘K V: Formatting preview to the right of the main text (catch up every time you type / O29).
        let side_preview =
            (self.side_preview && self.is_markdown()).then(|| self.markdown_preview_element(cx));
        let source = div()
            .key_context("Editor")
            .track_focus(&self.focus_handle)
            .size_full()
            .when(!self.plain, |element| element.bg(self.theme.bg1))
            .text_color(self.theme.fg0)
            // Code / composer(plain) font ([`Self::font_family`], Can be changed in settings, O27)
            .font_family(self.font_family())
            .text_size(px(self.font_size))
            .line_height(px(self.line_height_value()))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::move_word_left))
            .on_action(cx.listener(Self::move_word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::delete_word_backward))
            .on_action(cx.listener(Self::delete_word_forward))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::delete_to_line_end))
            .on_action(cx.listener(Self::move_to_start))
            .on_action(cx.listener(Self::move_to_end))
            .on_action(cx.listener(Self::select_to_line_start))
            .on_action(cx.listener(Self::select_to_line_end))
            .on_action(cx.listener(Self::select_to_start))
            .on_action(cx.listener(Self::select_to_end))
            .on_action(cx.listener(Self::move_line_up))
            .on_action(cx.listener(Self::move_line_down))
            .on_action(cx.listener(Self::duplicate_line_up))
            .on_action(cx.listener(Self::duplicate_line_down))
            .on_action(cx.listener(Self::delete_line))
            .on_action(cx.listener(Self::toggle_comment))
            .on_action(cx.listener(Self::tab_indent))
            .on_action(cx.listener(Self::indent))
            .on_action(cx.listener(Self::outdent))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::add_cursor_above))
            .on_action(cx.listener(Self::add_cursor_below))
            .on_action(cx.listener(Self::select_column_up))
            .on_action(cx.listener(Self::select_column_down))
            .on_action(cx.listener(Self::select_column_left))
            .on_action(cx.listener(Self::select_column_right))
            .on_action(cx.listener(Self::match_bracket))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::toggle_soft_wrap))
            .on_action(cx.listener(Self::fold_at_caret))
            .on_action(cx.listener(Self::unfold_at_caret))
            .on_action(cx.listener(Self::toggle_fold))
            .on_action(cx.listener(Self::unfold_all_folds))
            .on_action(cx.listener(Self::toggle_rendered_markdown))
            .on_action(cx.listener(Self::toggle_side_preview))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::insert_newline))
            .on_action(cx.listener(Self::move_left))
            .on_action(cx.listener(Self::move_right))
            .on_action(cx.listener(Self::move_up))
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(Self::move_to_line_start))
            .on_action(cx.listener(Self::move_to_line_end))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::save))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            // Keyboard scroll (PageUp/PageDown, ⌃↑/⌃↓, ⌃Home/⌃End, shared ui action).
            // plain (composer) is not picked up = action bubbles to parent surface (transcript etc.)
            // Keep the previous behavior (scrolling on the panel side).
            .when(!self.plain, |element| {
                element
                    .on_action(cx.listener(Self::scroll_page_up))
                    .on_action(cx.listener(Self::scroll_page_down))
                    .on_action(cx.listener(Self::scroll_line_up))
                    .on_action(cx.listener(Self::scroll_line_down))
                    .on_action(cx.listener(Self::scroll_to_top))
                    .on_action(cx.listener(Self::scroll_to_bottom))
            })
            .child(EditorElement {
                editor: cx.entity(),
            });
        // Scroll bar that automatically hides (vertical = right edge, horizontal = bottom edge). The value is from the state of the most recent frame.
        // Pass in Delegate target, drag/track press writes back to view.
        // Not in plain(composer). The horizontal side only appears when the main text exceeds the width.
        // (If max is 0, only transparent hit detection will be placed).
        let source = if self.plain {
            source
        } else {
            let entity = cx.entity();
            let v_target = ui::DelegateTarget::new(
                f32::from(self.scroll_top),
                f32::from(self.max_scroll_top()),
                f32::from(self.viewport_height),
                move |offset, cx: &mut App| {
                    entity.update(cx, |view, cx| view.set_scroll_top(px(offset), cx));
                },
            );
            let entity = cx.entity();
            let h_target = ui::DelegateTarget::new(
                f32::from(self.scroll_left),
                f32::from(self.max_scroll_left()),
                f32::from(self.content_width),
                move |offset, cx: &mut App| {
                    entity.update(cx, |view, cx| view.set_scroll_left(px(offset), cx));
                },
            );
            div()
                .relative()
                .size_full()
                .child(source)
                .child(ui::scrollbar(
                    "editor-vscroll",
                    ui::ScrollTarget::Delegate(v_target),
                    &self.v_scrollbar,
                    &self.theme,
                    window,
                ))
                .child(ui::scrollbar_horizontal(
                    "editor-hscroll",
                    ui::ScrollTarget::Delegate(h_target),
                    &self.h_scrollbar,
                    &self.theme,
                    window,
                ))
        };
        match side_preview {
            None => source.into_any_element(),
            Some(preview) => div()
                .size_full()
                .flex()
                .child(div().flex_1().min_w_0().h_full().child(source))
                .child(div().flex_none().w(px(1.)).h_full().bg(self.theme.border))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .bg(self.theme.bg1)
                        .text_color(self.theme.fg0)
                        .font_family(self.fonts.ui.clone())
                        .child(preview),
                )
                .into_any_element(),
        }
    }
}
