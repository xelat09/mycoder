use super::*;
use gpui::{FontWeight, MouseButton, Role, Toggled};

impl SettingsView {
    /// "+ Add connection" (`None`) / "Change…" (`Some(id)`): open the dialog.
    pub(crate) fn open_connection_editor(
        &mut self,
        editing: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = get(cx);
        let current = editing
            .as_deref()
            .and_then(|id| settings.connections.get(id).map(|setting| (id, setting)));
        let (preset, protocol, name, base_url) = match current {
            Some((id, setting)) => (
                setting.preset.clone(),
                connection_of(id, setting).protocol,
                connection_name(id, setting),
                setting.base_url.clone(),
            ),
            None => {
                let preset = &conn::PRESETS[0];
                let protocol = preset.protocols()[0];
                (
                    preset.id.to_string(),
                    protocol,
                    preset_label(preset),
                    preset.base_url(protocol).unwrap_or_default().to_string(),
                )
            }
        };
        let theme = self.theme.clone();
        let accent = self.accent;
        let field = |text: String, cx: &mut Context<Self>| {
            let input = cx.new(|cx| {
                let mut view = EditorView::plain(theme.clone(), accent, true, cx);
                view.set_plain_text(&text, cx);
                view
            });
            cx.subscribe(&input, |view, _input, event, cx| {
                if matches!(event, editor_view::ComposerEvent::Submit) {
                    view.save_connection_editor(cx);
                }
            })
            .detach();
            input
        };
        let name = field(name, cx);
        let base_url = field(base_url, cx);
        window.focus(&name.read(cx).focus_handle(cx), cx);
        self.connection_editor = Some(ConnectionEditor {
            editing: current.map(|(id, _)| id.to_string()),
            preset,
            protocol,
            name,
            base_url,
            error: None,
        });
        cx.notify();
    }

    /// Development (offscreen verification): open "Add connection" on the Connections page and pick a template.
    #[cfg(debug_assertions)]
    pub fn debug_open_connection_editor(
        &mut self,
        preset: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_page(SettingsPage::Connections, cx);
        self.open_connection_editor(None, window, cx);
        if !preset.is_empty() {
            self.choose_connection_preset(preset, cx);
        }
    }

    pub(crate) fn close_connection_editor(&mut self, cx: &mut Context<Self>) {
        if self.connection_editor.take().is_some() {
            cx.notify();
        }
    }

    /// Choose a template (only when adding a new connection). If the name and endpoint have not been hand-edited, replace them with the template's.
    pub(crate) fn choose_connection_preset(&mut self, preset_id: &str, cx: &mut Context<Self>) {
        let Some(preset) = conn::preset(preset_id) else {
            return;
        };
        let Some(editor) = self.connection_editor.as_mut() else {
            return;
        };
        if editor.editing.is_some() {
            return;
        }
        let previous = conn::preset(&editor.preset);
        let name = editor.name.read(cx).plain_text();
        let base_url = editor.base_url.read(cx).plain_text();
        let untouched_name = name.trim().is_empty()
            || previous.is_some_and(|previous| preset_label(previous) == name.trim());
        let untouched_url = base_url.trim().is_empty()
            || previous
                .and_then(|previous| previous.base_url(editor.protocol))
                .is_some_and(|url| url == base_url.trim());
        let protocol = if preset.base_url(editor.protocol).is_some() {
            editor.protocol
        } else {
            preset.protocols()[0]
        };
        editor.preset = preset.id.to_string();
        editor.protocol = protocol;
        editor.error = None;
        let (name_input, url_input) = (editor.name.clone(), editor.base_url.clone());
        if untouched_name {
            name_input.update(cx, |input, cx| {
                input.set_plain_text(&preset_label(preset), cx)
            });
        }
        if untouched_url {
            let url = preset.base_url(protocol).unwrap_or_default();
            url_input.update(cx, |input, cx| input.set_plain_text(url, cx));
        }
        cx.notify();
    }

    /// Choose a format. If the endpoint is still the template's, replace it with that format's endpoint.
    pub(crate) fn choose_connection_protocol(
        &mut self,
        protocol: Protocol,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.connection_editor.as_mut() else {
            return;
        };
        let preset = conn::preset(&editor.preset);
        if preset.is_some_and(|preset| preset.base_url(protocol).is_none()) {
            return;
        }
        let base_url = editor.base_url.read(cx).plain_text();
        let untouched = base_url.trim().is_empty()
            || preset
                .and_then(|preset| preset.base_url(editor.protocol))
                .is_some_and(|url| url == base_url.trim());
        editor.protocol = protocol;
        editor.error = None;
        if untouched {
            let url = preset
                .and_then(|preset| preset.base_url(protocol))
                .unwrap_or_default();
            let input = editor.base_url.clone();
            input.update(cx, |input, cx| input.set_plain_text(url, cx));
        }
        cx.notify();
    }

    /// "Save": validate the endpoint and write the connection to settings.json.
    pub(crate) fn save_connection_editor(&mut self, cx: &mut Context<Self>) {
        let settings = get(cx);
        let Some(editor) = self.connection_editor.as_ref() else {
            return;
        };
        let name = editor.name.read(cx).plain_text().trim().to_string();
        let base_url = editor.base_url.read(cx).plain_text().trim().to_string();
        if !conn::is_valid_base_url(&base_url) {
            let error = i18n::t!("settings.connection_url_invalid");
            if let Some(editor) = self.connection_editor.as_mut() {
                editor.error = Some(SharedString::from(error));
            }
            cx.notify();
            return;
        }
        let preset = conn::preset(&editor.preset);
        let id = editor
            .editing
            .clone()
            .unwrap_or_else(|| next_connection_id(&editor.preset, &settings));
        let fallback_name = preset.map(preset_label).unwrap_or_else(|| id.clone());
        let setting = ConnectionSetting {
            name: (!name.is_empty() && name != fallback_name).then_some(name),
            preset: editor.preset.clone(),
            protocol: match editor.protocol {
                Protocol::Anthropic => ConnectionProtocol::Anthropic,
                Protocol::OpenAi => ConnectionProtocol::OpenAi,
            },
            base_url,
        };
        match set_connection(cx, &id, Some(&setting)) {
            Ok(()) => self.connection_editor = None,
            Err(error) => {
                if let Some(editor) = self.connection_editor.as_mut() {
                    editor.error = Some(save_failure_message(&error));
                }
            }
        }
        cx.notify();
    }

    /// The connection dialog (over the Settings surface, centered, width 560).
    pub(crate) fn render_connection_editor(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let editor = self.connection_editor.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent;
        let preset = conn::preset(&editor.preset);
        let chip = |id: (&'static str, usize), label: String, chosen: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .aria_toggled(if chosen {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .flex_none()
                .px(px(9.))
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_size(px(11.5))
                .cursor_pointer()
                .when(chosen, |chip| chip.bg(theme.bg3).text_color(theme.fg0))
                .when(!chosen, |chip| {
                    chip.border_1()
                        .border_color(theme.border)
                        .text_color(theme.fg1)
                        .hover(|style| style.text_color(theme.fg0))
                })
                .child(SharedString::from(label))
        };
        let label = |text: String| {
            div()
                .text_size(px(11.5))
                .text_color(theme.fg1)
                .child(SharedString::from(text))
        };
        let field = |input: Entity<EditorView>| {
            div()
                .h(px(30.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.bg0)
                .overflow_hidden()
                .child(input)
        };
        let button = |id: &'static str, text: String, primary: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(text.clone())
                .px(px(13.))
                .py(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(if primary { accent } else { theme.border })
                .bg(if primary {
                    accent.alpha(0.16)
                } else {
                    theme.bg1
                })
                .text_size(px(12.))
                .text_color(if primary { accent } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3))
                .child(SharedString::from(text))
        };
        let mut presets = div().flex().flex_wrap().gap(px(4.));
        if editor.editing.is_none() {
            for (index, candidate) in conn::PRESETS.iter().enumerate() {
                let preset_id = candidate.id;
                let focused =
                    self.focus_run(move |view, _, cx| view.choose_connection_preset(preset_id, cx));
                presets = presets.child(
                    self.focus_ring(
                        focused,
                        chip(
                            ("connection-preset", index),
                            preset_label(candidate),
                            candidate.id == editor.preset,
                        ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| {
                            view.choose_connection_preset(preset_id, cx)
                        }),
                    ),
                );
            }
        }
        let protocols = preset
            .map(Preset::protocols)
            .unwrap_or_else(|| vec![editor.protocol]);
        let mut protocol_chips = div().flex().gap(px(4.));
        for (index, protocol) in protocols.into_iter().enumerate() {
            let focused =
                self.focus_run(move |view, _, cx| view.choose_connection_protocol(protocol, cx));
            protocol_chips = protocol_chips.child(
                self.focus_ring(
                    focused,
                    chip(
                        ("connection-protocol", index),
                        protocol_label(protocol),
                        protocol == editor.protocol,
                    ),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        view.choose_connection_protocol(protocol, cx)
                    }),
                ),
            );
        }
        let docs = preset
            .map(|preset| preset.docs)
            .filter(|docs| !docs.is_empty());
        let title = if editor.editing.is_some() {
            i18n::t!("settings.connection_edit_title")
        } else {
            i18n::t!("settings.connection_add_title")
        };
        let card = div()
            .id("connection-editor-dialog")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .w(px(560.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(28.))])
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _window, cx| {
                if event.keystroke.key.as_str() == "escape" {
                    view.close_connection_editor(cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(title)),
            )
            .when(editor.editing.is_none(), |card| {
                card.child(label(i18n::t!("settings.connection_preset"))).child(presets)
            })
            .when(editor.editing.is_some(), |card| {
                card.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!(
                            "settings.connection_preset_fixed",
                            "preset" => preset.map(preset_label).unwrap_or_else(|| editor.preset.clone())
                        ))),
                )
            })
            .child(label(i18n::t!("settings.connection_name")))
            .child(field(editor.name.clone()))
            .child(label(i18n::t!("settings.connection_protocol")))
            .child(protocol_chips)
            .child(label(i18n::t!("settings.connection_base_url")))
            .child(field(editor.base_url.clone()))
            .when_some(docs, |card, docs| {
                card.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!(
                            "settings.connection_docs",
                            "url" => docs
                        ))),
                )
            })
            .when_some(editor.error.clone(), |card, error| {
                card.child(div().text_size(px(11.5)).text_color(theme.err).child(error))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child({
                        let focused =
                            self.focus_run(|view, _, cx| view.close_connection_editor(cx));
                        self.focus_ring(
                            focused,
                            button("connection-cancel", i18n::t!("settings.launch_cancel"), false),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.close_connection_editor(cx)),
                        )
                    })
                    .child({
                        let focused =
                            self.focus_run(|view, _, cx| view.save_connection_editor(cx));
                        self.focus_ring(
                            focused,
                            button("connection-save", i18n::t!("settings.launch_save"), true),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.save_connection_editor(cx)),
                        )
                    }),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.25))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.close_connection_editor(cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}
