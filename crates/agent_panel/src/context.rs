use super::*;

/// Size limit for one image sent as an image block. Larger images remain path attachments (the agent
/// reads them itself). Claude's limit is about 5 MB, and base64 inflates by 4/3.
pub(crate) const PROMPT_IMAGE_MAX_BYTES: u64 = 3_500_000;

/// Read attachments that can be sent as images. Returns (images, attachments sent as images).
/// Relative paths are based on the destination project. Unreadable ones (e.g. remote paths) are silently excluded and remain as `@path`.
pub(crate) fn load_prompt_images(
    context: &[SharedString],
    base: Option<&Path>,
) -> (Vec<acp_client::PromptImage>, Vec<SharedString>) {
    use base64::Engine as _;
    let mut images = Vec::new();
    let mut sent = Vec::new();
    for entry in context {
        let path = Path::new(entry.as_ref());
        let Some(mime_type) = prompt_image_mime(path) else {
            continue;
        };
        let absolute = match base {
            Some(base) if path.is_relative() => base.join(path),
            _ => path.to_path_buf(),
        };
        let small_enough = std::fs::metadata(&absolute)
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= PROMPT_IMAGE_MAX_BYTES);
        if !small_enough {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&absolute) {
            images.push(acp_client::PromptImage {
                mime_type: mime_type.to_string(),
                data: base64::engine::general_purpose::STANDARD.encode(bytes),
            });
            sent.push(entry.clone());
        }
    }
    (images, sent)
}

pub(crate) fn prompt_image_mime(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

impl AgentPanel {
    /// Toggle the ＋context file picker. It uses **the same `ui::Picker`** as ⌘P, so
    /// search (IME/paste/undo), filtering, ↑↓ selection, Enter confirmation, and appearance are all app-standard.
    pub(crate) fn toggle_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.context_picker.is_some() {
            self.close_context_menu(window, cx);
            return;
        }
        let theme = self.theme.clone();
        let accent = self.active_color();
        let attached: HashSet<SharedString> = self
            .threads
            .get(self.active)
            .map(|thread| thread.context.iter().cloned().collect())
            .unwrap_or_default();
        let items: Vec<PickerItem> = self
            .context_files
            .iter()
            .enumerate()
            .map(|(id, path)| {
                let (name, directory) = split_file_label(path);
                let mut item = PickerItem::new(id, name)
                    .with_detail(directory)
                    .with_match_detail();
                // Move already-attached files to the back (they are still selectable; add_context ignores duplicates).
                if attached.contains(path) {
                    item = item.with_boost(-200);
                }
                item
            })
            .collect();
        let input = cx.new(|cx| {
            let mut input = EditorView::plain(theme.clone(), accent, true, cx);
            input.set_typography(14.0, 4, cx);
            input
        });
        let picker = cx.new(|cx| {
            let mut picker = Picker::new(
                SharedString::from(i18n::t!("agent.context_filter")),
                items,
                theme,
                accent,
                cx,
            );
            picker.set_input(input.clone().into(), cx);
            picker
        });
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self._context_picker_subscriptions = vec![
            cx.subscribe_in(&picker, window, Self::on_context_picker_event),
            cx.observe(&input, Self::on_context_picker_input_changed),
            cx.subscribe(&input, |panel: &mut Self, _, event: &ComposerEvent, cx| {
                if *event == ComposerEvent::Submit {
                    if let Some(picker) = panel.context_picker.clone() {
                        picker.update(cx, |picker, cx| picker.confirm_selected(cx));
                    }
                }
            }),
        ];
        self.context_picker = Some(picker);
        self.context_picker_input = Some(input);
        self.open_menu = None; // mutually exclusive with the selector menu
        self.close_selector_menu_state(cx);
        cx.notify();
    }

    /// Picker input changed (typing, paste, undo, IME). Wait for confirmation while composing.
    pub(crate) fn on_context_picker_input_changed(
        &mut self,
        input: Entity<EditorView>,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.context_picker.clone() else {
            return;
        };
        let (empty, composing, query) = {
            let input = input.read(cx);
            (
                input.buffer().len_bytes() == 0,
                input.has_marked_text(),
                input.first_line_text(),
            )
        };
        picker.update(cx, |picker, cx| {
            picker.set_input_empty(empty, cx);
            if !composing && picker.query() != query {
                picker.set_query(query, cx);
            }
        });
    }

    /// Receive Picker confirm / dismiss. Candidate ids are indices into `context_files`.
    pub(crate) fn on_context_picker_event(
        &mut self,
        _picker: &Entity<Picker>,
        event: &PickerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PickerEvent::Highlighted(_) => {}
            PickerEvent::Dismissed => self.close_context_menu(window, cx),
            PickerEvent::Confirmed(id) | PickerEvent::ConfirmedSecondary(id) => {
                let Some(path) = self.context_files.get(*id).cloned() else {
                    return;
                };
                self.close_context_menu(window, cx);
                self.add_context(path, cx);
                self.focus_composer(window, cx);
            }
        }
    }

    /// Intercept keys before the input field and route them to Picker (same as the ⌘P overlay).
    pub(crate) fn on_context_picker_key(&mut self, key: CompletionKey, cx: &mut Context<Self>) {
        let Some(picker) = self.context_picker.clone() else {
            return;
        };
        cx.stop_propagation();
        picker.update(cx, |picker, cx| match key {
            CompletionKey::Up => picker.select_previous(cx),
            CompletionKey::Down => picker.select_next(cx),
            CompletionKey::Accept => picker.confirm_selected(cx),
            CompletionKey::Dismiss => picker.dismiss(cx),
        });
    }

    /// Close the picker and return focus to the composer (so keys are not lost on an input removed from the destination tree).
    pub(crate) fn close_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.context_picker = None;
        self.context_picker_input = None;
        self._context_picker_subscriptions.clear();
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// Overlay the ＋context Picker over the whole panel. Capture keys before the input field and route them to Picker
    /// (like the ⌘P overlay: Enter = input Submit → confirm, Esc = Picker dismiss).
    pub(crate) fn render_context_picker_overlay(
        &self,
        picker: &Entity<Picker>,
        input: &Entity<EditorView>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let composing = input.read(cx).has_marked_text();
        div()
            .absolute()
            .inset_0()
            .capture_action(cx.listener(|this, _: &editor_view::MoveUp, _, cx| {
                this.on_context_picker_key(CompletionKey::Up, cx)
            }))
            .capture_action(cx.listener(|this, _: &editor_view::MoveDown, _, cx| {
                this.on_context_picker_key(CompletionKey::Down, cx)
            }))
            .capture_action(cx.listener(|this, _: &editor_view::Newline, _, cx| {
                this.on_context_picker_key(CompletionKey::Accept, cx)
            }))
            .capture_action(cx.listener(|this, _: &editor_view::TabIndent, _, cx| {
                this.on_context_picker_key(CompletionKey::Accept, cx)
            }))
            .capture_action(cx.listener(move |this, _: &editor_view::Cancel, _, cx| {
                // Esc during IME composition cancels the composition (does not close Picker).
                if !composing {
                    this.on_context_picker_key(CompletionKey::Dismiss, cx)
                }
            }))
            .child(picker.clone())
            .into_any_element()
    }

    /// Add a file to context (duplicates are ignored).
    pub(crate) fn add_context(&mut self, path: SharedString, cx: &mut Context<Self>) {
        if let Some(thread) = self.threads.get_mut(self.active) {
            if !thread.context.contains(&path) {
                thread.context.push(path);
            }
        }
        self.persist_chat_state(self.active);
        cx.notify();
    }

    pub(crate) fn remove_context(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(thread) = self.threads.get_mut(self.active) {
            if index < thread.context.len() {
                let removed = thread.context.remove(index);
                self.context_labels.remove(&removed);
            }
        }
        self.persist_chat_state(self.active);
        cx.notify();
    }

    /// Turn an image pasted into the composer (screenshot, etc.) into an attachment. Put the data in a cache —
    /// it is not a user artifact, so do not put it in the chat folder or the project.
    /// Add it to the active thread's attachments and send as an ACP image block on send (send path unchanged).
    /// Returns the path that became an attachment (`None` for an unsupported format or if saving failed).
    pub fn attach_pasted_image(
        &mut self,
        image: &editor_view::PastedImage,
        cx: &mut Context<Self>,
    ) -> Option<SharedString> {
        let directory = paths::cache_dir().map(|cache| cache.join("chat-paste"))?;
        self.attach_image_in(image, &directory, cx)
    }

    /// Write an image into `directory` and attach it (body of [`Self::attach_pasted_image`]; tests use a temp folder).
    pub(crate) fn attach_image_in(
        &mut self,
        image: &editor_view::PastedImage,
        directory: &Path,
        cx: &mut Context<Self>,
    ) -> Option<SharedString> {
        let extension = match image.format {
            gpui::ImageFormat::Png => "png",
            gpui::ImageFormat::Jpeg => "jpg",
            gpui::ImageFormat::Webp => "webp",
            gpui::ImageFormat::Gif => "gif",
            // SVG, BMP, and TIFF are not formats that can be sent as an image block.
            _ => return None,
        };
        let path = directory.join(format!("paste-{}.{extension}", new_thread_id()));
        let written =
            std::fs::create_dir_all(directory).and_then(|()| std::fs::write(&path, &image.bytes));
        match written {
            Ok(()) => {
                let path = SharedString::from(path.display().to_string());
                self.add_context(path.clone(), cx);
                Some(path)
            }
            Err(error) => {
                eprintln!("Could not save the pasted image: {error}");
                None
            }
        }
    }

    /// Attach an image and show `label` on the attachment chip.
    /// Returns `false` if it could not be attached.
    pub fn attach_labeled_image(
        &mut self,
        image: &editor_view::PastedImage,
        label: SharedString,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(path) = self.attach_pasted_image(image, cx) else {
            return false;
        };
        self.context_labels.insert(path, label);
        cx.notify();
        true
    }

    /// Composer body text (draft before sending).
    pub fn composer_text(&self, cx: &App) -> String {
        self.composer.read(cx).plain_text()
    }

    /// Append text to the end of the composer body. **Does not send** —
    /// the human reviews and sends. If there is already text, insert a blank line; can be appended repeatedly (several elements in one message).
    pub fn append_to_composer(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.trim_end();
        if text.is_empty() {
            return;
        }
        let current = self.composer.read(cx).plain_text();
        let current = current.trim_end();
        let next = if current.is_empty() {
            text.to_string()
        } else {
            format!("{current}\n\n{text}")
        };
        self.composer
            .update(cx, |composer, cx| composer.set_plain_text(&next, cx));
        cx.notify();
    }

    /// Append a quote (location and excerpt of selected lines, O29) to the end of the composer and put the caret on the blank line below
    /// (so you can start writing a note without typing a newline; with Enter-to-send, an Enter meant as a newline would otherwise send just the quote).
    /// **Does not send.**
    pub fn append_quote_to_composer(&mut self, quote: &str, cx: &mut Context<Self>) {
        self.append_to_composer(quote, cx);
        let text = format!("{}\n", self.composer.read(cx).plain_text());
        self.composer
            .update(cx, |composer, cx| composer.set_plain_text(&text, cx));
    }

    /// Add a dropped file path as an @mention (relative if under the project root, absolute otherwise).
    /// Entry point for drag-and-drop (Finder / Explorer) → context references.
    pub(crate) fn add_context_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let display = self
            .dest_cwd
            .as_deref()
            .and_then(|root| path.strip_prefix(root).ok())
            .map(|relative| relative.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        self.add_context(SharedString::from(display), cx);
    }
}
