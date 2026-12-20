use super::*;

impl EditorView {
    /// Is this buffer markdown (preview availability/slash menu)? Untitled/unsupported extension is false.
    pub fn is_markdown(&self) -> bool {
        self.buffer
            .path()
            .map(|path| lang::language_for_path(path) == Some(lang::LanguageId::Markdown))
            .unwrap_or(false)
    }

    /// CSV / TSV (viewed as a table with ⌘⇧V, O29).
    pub(crate) fn is_table(&self) -> bool {
        self.buffer
            .path()
            .and_then(table_preview::table_delimiter)
            .is_some()
    }

    /// Main text ⇄ Is it possible to switch formatting display (Markdown formatting preview/CSV/TSV table)?
    /// Used to determine whether to toggle breadcrumbs.
    pub fn has_text_preview(&self) -> bool {
        self.is_markdown() || self.is_table()
    }

    /// ⌘⇧V: source ⇄ Toggle rendered preview (Markdown / CSV/TSV table / local HTML).
    pub(crate) fn toggle_rendered_markdown(
        &mut self,
        _: &ToggleRenderedMarkdown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_rendered_markdown(!self.rendered_markdown, cx);
    }

    /// ⌘K V: Arrange/remove formatted previews to the right of Markdown text (O29).
    pub(crate) fn toggle_side_preview(
        &mut self,
        _: &ToggleSidePreview,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_side_preview(!self.side_preview, cx);
    }

    /// On/off of side-by-side preview. ON is ignored unless it is Markdown. When set to ON, only the formatted display is displayed.
    /// Solve (so you can see the text).
    pub fn set_side_preview(&mut self, on: bool, cx: &mut Context<Self>) {
        if on && !self.is_markdown() {
            return;
        }
        if on {
            self.rendered_markdown = false;
        }
        if self.side_preview != on {
            self.side_preview = on;
            cx.notify();
        }
    }

    /// Are you in the horizontal preview mode (read the breadcrumb button in the status display)?
    pub fn side_preview(&self) -> bool {
        self.side_preview
    }

    /// Markdown formatting preview (shared on the entire surface of ⌘⇧V and the right half of ⌘K V). The block picks up with the text version.
    /// (Do not reread on idle redraw).
    pub(crate) fn markdown_preview_element(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let version = self.buffer.version();
        if self.markdown_blocks_version != version {
            let text = self.buffer.text();
            let (front_matter, body) = markdown::split_front_matter(&text);
            self.markdown_blocks = markdown::parse(body);
            self.markdown_front_matter = front_matter;
            self.markdown_blocks_version = version;
        }
        markdown_preview::render_preview(
            &self.markdown_blocks,
            self.markdown_front_matter.as_ref(),
            &self.theme,
            self.font_size,
            self.fonts.code.clone(),
            &self.markdown_scroll,
            self.buffer.path().and_then(|path| path.parent()),
            {
                let editor = cx.entity().downgrade();
                std::rc::Rc::new(move |destination, _window, cx| {
                    // It doesn't press the preview of a closed tab, but if it's gone, it doesn't do anything.
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |_, cx| cx.emit(PreviewLinkClicked { destination }));
                    }
                })
            },
        )
    }

    /// Is the formatting preview in progress (the toggle button on the chrome side reads the status display)?
    pub fn rendered_markdown(&self) -> bool {
        self.rendered_markdown
    }

    /// On/off of formatted preview (from toggle handler/offscreen probe). ON in non-md is ignored.
    /// With ON, EditorElement is not drawn = the blinking paint side management (should_blink) will not run, so
    /// Explicitly stop the blinking task here to stop idle redrawing (stop blinking = protect idle CPU budget).
    pub fn set_rendered_markdown(&mut self, on: bool, cx: &mut Context<Self>) {
        if on && !self.has_text_preview() {
            return;
        }
        if self.rendered_markdown == on {
            return;
        }
        self.rendered_markdown = on;
        if on {
            self._blink_task = None;
            self.blink_visible = true;
        }
        cx.notify();
    }
}
