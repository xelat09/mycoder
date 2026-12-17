//! tool_modal — the ⌘. quick-tool modal (Base64 / URL / JSON / JWT / Regex / Timestamp).
//!
//! One shell for every tool: an input pane (a real [`EditorView`], so IME, paste and undo
//! work), a read-only output pane, live recompute on every change, errors inline in the footer
//! and a **Copy** button — never a buffer write (in-place edits are the ⌘. TRANSFORM rows'
//! job; tools only transform text). Per-tool options (direction, flags, secret) are toolbar
//! rows above the panes. Opened from the centered quick-tools launcher (⌘' / statusbar wrench /
//! the ⌘. "All tools…" bridge row); the input is prefilled with the
//! selection and the direction is auto-detected when the prefill already parses as the
//! encoded form. The JWT tool is the exception: it is a live two-way editor (the token on
//! the left, the editable header/payload/key on the right, each side regenerating the other)
//! with no direction switch and no ⇄.
//!
//! The transformations themselves are pure functions in [`crate::workspace::text_tools`].

use crate::workspace::text_tools::{
    self, ConfigFormat, ConverterFamily, JwtAlg, JwtDecoded, JwtKeys, JwtSignature, JwtValidity,
    RegexFlags, UuidVersion,
};
use crate::workspace::*;

/// Which quick tool the modal runs (one modal per tool; the centered launcher lists these).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolKind {
    Base64,
    Url,
    Json,
    Jwt,
    Regex,
    Timestamp,
    /// UUID generator (v4 random / v7 time-ordered): one output pane and a Generate button.
    Uuid,
    /// JSON ↔ YAML ↔ TOML: parse in any format, emit as the chip-selected target.
    Convert,
    /// Number base / data size / color converters (family chips pick the converter).
    Converters,
    /// 5-field cron explainer: meaning + the next runs.
    Cron,
}

impl ToolKind {
    /// i18n key of the modal title / Code Actions row.
    pub(crate) fn title_key(self) -> &'static str {
        match self {
            Self::Base64 => "tools.title_base64",
            Self::Url => "tools.title_url",
            Self::Json => "tools.title_json",
            Self::Jwt => "tools.title_jwt",
            Self::Regex => "tools.title_regex",
            Self::Timestamp => "tools.title_timestamp",
            Self::Uuid => "tools.title_uuid",
            Self::Convert => "tools.title_convert",
            Self::Converters => "tools.title_converters",
            Self::Cron => "tools.title_cron",
        }
    }

    /// i18n key of the one-line technical hint shown right of the direction chips.
    fn hint_key(self) -> &'static str {
        match self {
            Self::Base64 => "tools.hint_base64",
            Self::Url => "tools.hint_url",
            Self::Json => "tools.hint_json",
            Self::Jwt => "tools.hint_jwt",
            Self::Regex => "tools.hint_regex",
            Self::Timestamp => "tools.hint_timestamp",
            Self::Uuid => "tools.hint_uuid",
            Self::Convert => "tools.hint_convert",
            Self::Converters => "tools.hint_converters",
            Self::Cron => "tools.hint_cron",
        }
    }

    /// The direction chips this tool shows (in display order). JWT has none: it is a live
    /// two-way editor; the newer tools pick their mode through dedicated chips instead.
    fn directions(self) -> &'static [ToolDirection] {
        match self {
            Self::Base64 | Self::Url => &[ToolDirection::Encode, ToolDirection::Decode],
            Self::Json => &[ToolDirection::Format, ToolDirection::Minify],
            Self::Jwt
            | Self::Regex
            | Self::Timestamp
            | Self::Uuid
            | Self::Convert
            | Self::Converters
            | Self::Cron => &[],
        }
    }
}

/// Direction chip (each tool uses a subset; see [`ToolKind::directions`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolDirection {
    Encode,
    Decode,
    Format,
    Minify,
}

/// One toolbar option chip (shared look for direction / version / count / target / family
/// chips). `set` applies the chip's value; `label` is already resolved text (i18n where it is
/// a word, raw where it is a technical token like `v4`).
fn toolbar_chip<V: Copy + PartialEq + 'static>(
    id: &'static str,
    label: SharedString,
    value: V,
    current: V,
    tooltip: Option<SharedString>,
    theme: &Theme,
    set: fn(&mut ToolModal, V, &mut Context<ToolModal>),
    cx: &Context<ToolModal>,
) -> gpui::AnyElement {
    let active = value == current;
    let chip = div()
        .id(id)
        .flex_none()
        .px(px(10.))
        .h(px(26.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .text_size(px(12.))
        .cursor_pointer()
        .text_color(if active { theme.fg0 } else { theme.fg2 })
        .when(active, |chip| chip.bg(theme.bg3))
        .when(!active, |chip| {
            chip.hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
        })
        .when_some(tooltip, |chip, tooltip| {
            chip.tooltip(Tooltip::text(tooltip, theme.clone()))
        })
        .child(label)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _window, cx| set(this, value, cx)),
        );
    chip.into_any_element()
}

impl ToolDirection {
    fn label_key(self) -> &'static str {
        match self {
            Self::Encode => "tools.encode",
            Self::Decode => "tools.decode",
            Self::Format => "tools.format",
            Self::Minify => "tools.minify",
        }
    }
}

/// Which side of the JWT editor was edited last: the token (decode into the panes) or the
/// decoded header/payload/key (re-encode the token). The other side is regenerated from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JwtSource {
    Token,
    Decoded,
}

/// How long the Copy button shows "Copied ✓" after a copy.
const COPY_FEEDBACK_MS: u64 = 1400;
/// How many upcoming runs the cron explainer lists.
const CRON_RUNS_SHOWN: usize = 5;
/// How many UUIDs the count chips offer.
const UUID_COUNTS: [usize; 3] = [1, 5, 10];
/// Output pane height per tool (the input pane uses the same height for symmetry).
fn pane_height(kind: ToolKind) -> gpui::Pixels {
    match kind {
        ToolKind::Jwt => px(300.),
        ToolKind::Uuid => px(180.),
        _ => px(220.),
    }
}

/// The only event: close (Esc, backdrop click, ×). The workspace refocuses the editor.
pub(crate) enum ToolEvent {
    Dismissed,
}

pub(crate) struct ToolModal {
    kind: ToolKind,
    direction: ToolDirection,
    theme: Theme,
    accent: Hsla,
    /// Output text for Copy / "use as input" (`Err` = the error shown in the footer; the
    /// output pane is empty then).
    result: Result<String, String>,
    /// Footer status line (the error itself when `result` is `Err`).
    status: String,
    /// JWT: which side was edited last (the other side regenerates from it).
    jwt_source: JwtSource,
    /// JWT: the structured decoded view (verdict + dates).
    decoded: Option<JwtDecoded>,
    input: Entity<EditorView>,
    /// Input buffer version at the last recompute (observes fire on caret blinks too; only a
    /// version change means the text changed).
    input_version: u64,
    output: Entity<EditorView>,
    output_version: u64,
    /// Regex only: the pattern field.
    pattern: Option<Entity<EditorView>>,
    pattern_version: u64,
    flags: RegexFlags,
    /// JWT only: the signing/verification secret (never persisted, only used in memory).
    secret: Option<Entity<EditorView>>,
    secret_version: u64,
    /// JWT only: jwt.io's "secret is base64 encoded" chip.
    secret_base64: bool,
    /// JWT only: the PEM key field — a public key verifies, a private key signs (never
    /// persisted, only used in memory).
    pem: Option<Entity<EditorView>>,
    pem_version: u64,
    /// JWT: the editable header pane.
    jwt_header: Option<Entity<EditorView>>,
    header_version: u64,
    /// JWT: the read-only time-claims pane.
    jwt_dates: Option<Entity<EditorView>>,
    alg: JwtAlg,
    /// UUID tool: which version to generate and how many.
    uuid_version: UuidVersion,
    uuid_count: usize,
    /// Convert tool: the format the input is emitted as (the source is auto-detected).
    config_target: ConfigFormat,
    /// Converters tool: which converter family the input pane feeds.
    family: ConverterFamily,
    /// `Some(generation)` while the Copy button shows "Copied ✓".
    copied: Option<u32>,
    copy_gen: u32,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ToolEvent> for ToolModal {}

/// How much selection text is prefilled into the input pane (very large selections are
/// truncated rather than freezing the modal).
const MAX_PREFILL_BYTES: usize = 256 * 1024;

impl Workspace {
    /// Open the tool modal for `kind`, prefilled with the selection (empty input
    /// otherwise). Closes the Code Actions popup first — one overlay at a time. The modal
    /// never writes to the buffer; its only output is Copy.
    pub(crate) fn open_tool_modal(
        &mut self,
        kind: ToolKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prefill = self
            .active_editor()
            .map(|editor| selected_text_cap(&editor, cx))
            .unwrap_or_default();
        let theme = self.theme.clone();
        let accent = self.accent();
        let modal = cx.new(|cx| ToolModal::new(kind, prefill, theme, accent, cx));
        cx.subscribe_in(
            &modal,
            window,
            |this, _modal, event, window, cx| match event {
                ToolEvent::Dismissed => this.close_tool_modal(window, cx),
            },
        )
        .detach();
        let handle = modal.read(cx).input_handle(cx);
        window.focus(&handle, cx);
        self.overlays.tool_modal = Some(modal);
        cx.notify();
    }

    pub(crate) fn close_tool_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.tool_modal.take().is_none() {
            return;
        }
        if let Some(editor) = self.active_editor() {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// The tool modal overlay (centered dim card; see [`ToolModal`]).
    pub(crate) fn render_tool_modal(&self, _cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let modal = self.overlays.tool_modal.clone()?;
        Some(modal.into_any_element())
    }
}

/// The text to prefill the input pane with: every non-empty selection joined by newlines,
/// capped at [`MAX_PREFILL_BYTES`].
fn selected_text_cap(editor: &Entity<EditorView>, cx: &App) -> String {
    let view = editor.read(cx);
    let buffer = view.buffer();
    let mut text = String::new();
    for selection in buffer.selections() {
        if selection.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&buffer.text_range(selection.range()));
        if text.len() > MAX_PREFILL_BYTES {
            // Round down to a char boundary (`String::truncate` panics mid-char).
            let mut cut = MAX_PREFILL_BYTES;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            break;
        }
    }
    text
}

impl ToolModal {
    /// Build the modal for `kind`. `prefill` is the selection text ("" when nothing is
    /// selected). Focus the input afterwards: [`Self::input_handle`].
    pub(crate) fn new(
        kind: ToolKind,
        prefill: String,
        theme: Theme,
        accent: Hsla,
        cx: &mut Context<Self>,
    ) -> Self {
        // A JSON selection opens as an editable payload (the token is generated beside it);
        // anything else (a token) opens in the token editor and decodes.
        let prefill_is_json = kind == ToolKind::Jwt && prefill.trim().starts_with('{');
        let input_prefill = if prefill_is_json {
            String::new()
        } else {
            prefill.clone()
        };
        let payload_prefill = if prefill_is_json {
            prefill.clone()
        } else {
            String::new()
        };
        let input = cx.new(|cx| {
            let mut editor = EditorView::new(Buffer::new(), theme.clone(), accent, cx);
            editor.set_plain_text(&input_prefill, cx);
            editor.set_typography(13.0, 2, cx);
            editor
        });
        // JWT: the output editor is the editable payload pane; every other tool keeps a
        // read-only result pane.
        let output = cx.new(|cx| {
            let mut editor = EditorView::new(Buffer::new(), theme.clone(), accent, cx);
            editor.set_read_only(kind != ToolKind::Jwt);
            editor.set_typography(13.0, 2, cx);
            if !payload_prefill.is_empty() {
                editor.set_plain_text(&payload_prefill, cx);
            }
            editor
        });
        let pattern = (kind == ToolKind::Regex).then(|| {
            cx.new(|cx| {
                let mut editor = EditorView::new(Buffer::new(), theme.clone(), accent, cx);
                editor.set_typography(13.0, 2, cx);
                editor
            })
        });
        let secret = (kind == ToolKind::Jwt).then(|| {
            cx.new(|cx| {
                let mut editor = EditorView::plain(theme.clone(), accent, false, cx);
                editor.set_typography(12.0, 2, cx);
                editor
            })
        });
        let pem = (kind == ToolKind::Jwt).then(|| {
            cx.new(|cx| {
                let mut editor = EditorView::plain(theme.clone(), accent, false, cx);
                editor.set_typography(11.5, 2, cx);
                editor
            })
        });
        // JWT: the header is editable (it is the algorithm) and the dates are derived.
        let jwt_header = (kind == ToolKind::Jwt).then(|| {
            cx.new(|cx| {
                let mut editor = EditorView::new(Buffer::new(), theme.clone(), accent, cx);
                editor.set_typography(12.5, 2, cx);
                if prefill_is_json {
                    editor.set_plain_text(r#"{"alg": "HS256", "typ": "JWT"}"#, cx);
                }
                editor
            })
        });
        let jwt_dates = (kind == ToolKind::Jwt).then(|| {
            cx.new(|cx| {
                let mut editor = EditorView::new(Buffer::new(), theme.clone(), accent, cx);
                editor.set_read_only(true);
                editor.set_typography(12.5, 2, cx);
                editor
            })
        });
        let mut modal = Self {
            kind,
            direction: initial_direction(kind, prefill.trim()),
            theme,
            accent,
            result: Ok(String::new()),
            status: String::new(),
            jwt_source: if prefill_is_json {
                JwtSource::Decoded
            } else {
                JwtSource::Token
            },
            decoded: None,
            input,
            input_version: 0,
            output,
            output_version: 0,
            pattern,
            pattern_version: 0,
            flags: RegexFlags::default(),
            secret,
            secret_version: 0,
            secret_base64: false,
            pem,
            pem_version: 0,
            jwt_header,
            header_version: 0,
            jwt_dates,
            alg: JwtAlg::Hs256,
            uuid_version: UuidVersion::V4,
            uuid_count: 5,
            config_target: ConfigFormat::Yaml,
            family: ConverterFamily::Base,
            copied: None,
            copy_gen: 0,
            _subscriptions: Vec::new(),
        };
        let mut subscriptions = vec![cx.observe(&modal.input, Self::on_editor_changed)];
        if let Some(pattern) = &modal.pattern {
            subscriptions.push(cx.observe(pattern, Self::on_editor_changed));
        }
        if let Some(secret) = &modal.secret {
            subscriptions.push(cx.observe(secret, Self::on_editor_changed));
        }
        if let Some(pem) = &modal.pem {
            subscriptions.push(cx.observe(pem, Self::on_editor_changed));
        }
        if let Some(header) = &modal.jwt_header {
            subscriptions.push(cx.observe(header, Self::on_editor_changed));
            subscriptions.push(cx.observe(&modal.output, Self::on_editor_changed));
        }
        modal._subscriptions = subscriptions;
        modal.recompute(cx);
        modal
    }

    /// Focus target for the input pane (the workspace focuses it when opening).
    pub(crate) fn input_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }

    /// Any observed editor changed; recompute when its buffer version moved (observes also
    /// fire for caret blinks and scrolling, which never change the text). For the JWT live
    /// editor the changed side becomes the source: the token decodes, the panes re-encode.
    fn on_editor_changed(&mut self, editor: Entity<EditorView>, cx: &mut Context<Self>) {
        let version = |editor: &Option<Entity<EditorView>>, cx: &App| {
            editor
                .as_ref()
                .map(|editor| editor.read(cx).buffer().version())
                .unwrap_or(0)
        };
        let input_version = self.input.read(cx).buffer().version();
        let output_version = self.output.read(cx).buffer().version();
        let pattern_version = version(&self.pattern, cx);
        let secret_version = version(&self.secret, cx);
        let pem_version = version(&self.pem, cx);
        let header_version = version(&self.jwt_header, cx);
        let changed = input_version != self.input_version
            || output_version != self.output_version
            || pattern_version != self.pattern_version
            || secret_version != self.secret_version
            || pem_version != self.pem_version
            || header_version != self.header_version;
        if changed {
            if self.kind == ToolKind::Jwt {
                self.jwt_source = if editor == self.input {
                    JwtSource::Token
                } else {
                    JwtSource::Decoded
                };
            }
            self.recompute(cx);
        }
    }

    /// Run the tool over the current input and update the output pane, status and (Regex)
    /// the match highlighting. For JWT it keeps the token and the header/payload panes in
    /// sync in both directions (the last-edited side wins).
    fn recompute(&mut self, cx: &mut Context<Self>) {
        let input = self.input.read(cx).plain_text();
        let pattern = self
            .pattern
            .as_ref()
            .map(|pattern| pattern.read(cx).plain_text())
            .unwrap_or_default();
        let secret = self
            .secret
            .as_ref()
            .map(|secret| secret.read(cx).plain_text())
            .unwrap_or_default();
        let pem = self
            .pem
            .as_ref()
            .map(|pem| pem.read(cx).plain_text())
            .unwrap_or_default();
        let keys = JwtKeys {
            secret: &secret,
            secret_base64: self.secret_base64,
            pem: &pem,
        };

        let mut decoded = None;
        let mut regex_ranges = Vec::new();
        let mut regex_total = 0;
        let mut detected_format: Option<ConfigFormat> = None;
        // `None` = no input yet (hint status, empty output).
        let output: Option<Result<String, String>> = match self.kind {
            ToolKind::Base64 if input.is_empty() => None,
            ToolKind::Base64 => match self.direction {
                ToolDirection::Encode => Some(Ok(text_tools::base64_encode(&input))),
                _ => Some(text_tools::base64_decode(&input)),
            },
            ToolKind::Url if input.is_empty() => None,
            ToolKind::Url => match self.direction {
                ToolDirection::Encode => Some(Ok(text_tools::url_encode(&input))),
                _ => Some(text_tools::url_decode(&input)),
            },
            ToolKind::Json if input.is_empty() => None,
            ToolKind::Json => match self.direction {
                ToolDirection::Minify => Some(text_tools::json_minify(&input)),
                _ => Some(text_tools::json_format(&input)),
            },
            ToolKind::Jwt => {
                let header = self
                    .jwt_header
                    .as_ref()
                    .map(|header| header.read(cx).plain_text())
                    .unwrap_or_default();
                let payload = self.output.read(cx).plain_text();
                self.jwt_step(&input, &header, &payload, &keys, &mut decoded, cx)
            }
            ToolKind::Regex if pattern.is_empty() => None,
            ToolKind::Regex => match text_tools::regex_run(&pattern, &input, self.flags) {
                Ok(report) => {
                    regex_total = report.total;
                    regex_ranges = report.ranges;
                    Some(Ok(report.lines.join("\n")))
                }
                Err(error) => Some(Err(error)),
            },
            // Empty input means "now" (a fresh conversion is shown immediately).
            ToolKind::Timestamp => Some(text_tools::timestamp_convert(&input)),
            // The generator is never blank: a fresh batch is produced on open and every
            // Generate press (the input pane is not shown for this tool).
            ToolKind::Uuid => Some(Ok(text_tools::uuid_generate(
                self.uuid_version,
                self.uuid_count,
            ))),
            ToolKind::Convert if input.is_empty() => None,
            ToolKind::Convert => Some(text_tools::convert_config(&input, self.config_target).map(
                |(text, detected)| {
                    detected_format = Some(detected);
                    text
                },
            )),
            ToolKind::Converters if input.is_empty() => None,
            ToolKind::Converters => Some(match self.family {
                ConverterFamily::Base => text_tools::convert_number_base(&input),
                ConverterFamily::Size => text_tools::convert_data_size(&input),
                ConverterFamily::Color => text_tools::convert_color(&input),
            }),
            ToolKind::Cron if input.is_empty() => None,
            ToolKind::Cron => Some(text_tools::cron_explain(&input, CRON_RUNS_SHOWN)),
        };

        let (result, status): (Result<String, String>, String) = match output {
            None => (Ok(String::new()), i18n::t!("tools.status_empty")),
            Some(Err(error)) => (Err(error.clone()), error),
            Some(Ok(text)) => {
                let status = match self.kind {
                    // JWT: the verdict is rendered in the footer instead.
                    ToolKind::Jwt => String::new(),
                    ToolKind::Regex => {
                        if regex_total == 0 {
                            i18n::t!("tools.status_no_matches")
                        } else {
                            i18n::t!("tools.status_matches", "count" => regex_total)
                        }
                    }
                    ToolKind::Timestamp if input.trim().is_empty() => {
                        i18n::t!("tools.status_now")
                    }
                    ToolKind::Uuid => {
                        i18n::t!("tools.status_generated", "count" => self.uuid_count)
                    }
                    ToolKind::Convert => i18n::t!(
                        "tools.status_convert",
                        "format" => detected_format
                            .map(ConfigFormat::as_str)
                            .unwrap_or_default(),
                        "in" => input.chars().count(),
                        "out" => text.chars().count()
                    ),
                    _ => i18n::t!(
                        "tools.status_chars",
                        "in" => input.chars().count(),
                        "out" => text.chars().count()
                    ),
                };
                (Ok(text), status)
            }
        };
        self.result = result;
        self.status = status;
        self.decoded = decoded;

        // Non-JWT tools: the result goes into the read-only output pane (empty on error).
        // JWT panes are written by `jwt_step` itself.
        if self.kind != ToolKind::Jwt {
            let output_text = self.result.as_ref().ok().cloned().unwrap_or_default();
            self.output.update(cx, |output, cx| {
                output.set_plain_text(&output_text, cx);
                output.set_read_only(true);
            });
        }
        // Regex: highlight the matches in the test-text pane.
        if self.kind == ToolKind::Regex {
            let ranges = match &self.result {
                Ok(_) => regex_ranges,
                Err(_) => Vec::new(),
            };
            self.input.update(cx, |input, cx| {
                input.set_search_ranges(ranges, cx);
            });
        }
        // Programmatic writes above fire the observes too: storing the new versions makes
        // those deferred callbacks no-ops (they must never echo back into the edited side).
        self.sync_versions(cx);
        cx.notify();
    }

    /// One live JWT step: decode the token when it was the edited side, or re-encode it
    /// from the header/payload/key panes. Only the *other* side is written.
    fn jwt_step(
        &mut self,
        token: &str,
        header: &str,
        payload: &str,
        keys: &JwtKeys,
        decoded: &mut Option<JwtDecoded>,
        cx: &mut Context<Self>,
    ) -> Option<Result<String, String>> {
        if token.trim().is_empty() && header.trim().is_empty() && payload.trim().is_empty() {
            return None;
        }
        match self.jwt_source {
            JwtSource::Token => match text_tools::jwt_decode(token, keys) {
                Ok(view) => {
                    if let Some(alg) = view.alg {
                        self.alg = alg;
                    }
                    // A broken segment keeps its pane untouched (the error is in the footer).
                    if let Ok(header) = &view.header {
                        self.write_pane(&self.jwt_header, header, cx);
                    }
                    if let Ok(payload) = &view.payload {
                        self.write_payload(payload, cx);
                    }
                    self.write_pane(&self.jwt_dates, &view.dates, cx);
                    *decoded = Some(view);
                    Some(Ok(token.to_string()))
                }
                Err(error) => Some(Err(error)),
            },
            JwtSource::Decoded => {
                let signed = text_tools::jwt_resign(header, payload, keys);
                self.input.update(cx, |input, cx| {
                    input.set_plain_text(&signed.token, cx);
                });
                let view = text_tools::jwt_decode(&signed.token, keys).ok();
                if let Some(view) = &view {
                    if let Some(alg) = view.alg {
                        self.alg = alg;
                    }
                    self.write_pane(&self.jwt_dates, &view.dates, cx);
                }
                *decoded = view;
                match signed.error {
                    Some(error) => Some(Err(error)),
                    None => Some(Ok(signed.token)),
                }
            }
        }
    }

    /// Replace a pane's text (programmatic write; versions are synced afterwards).
    fn write_pane(&self, pane: &Option<Entity<EditorView>>, text: &str, cx: &mut Context<Self>) {
        if let Some(pane) = pane {
            pane.update(cx, |pane, cx| {
                pane.set_plain_text(text, cx);
            });
        }
    }

    /// Replace the payload pane's text (the output editor is never `Option`).
    fn write_payload(&self, text: &str, cx: &mut Context<Self>) {
        self.output.update(cx, |output, cx| {
            output.set_plain_text(text, cx);
        });
    }

    /// Store the current buffer versions of every editor, so the deferred observes that
    /// programmatic writes fire compare equal and become no-ops.
    fn sync_versions(&mut self, cx: &mut Context<Self>) {
        self.input_version = self.input.read(cx).buffer().version();
        self.output_version = self.output.read(cx).buffer().version();
        self.pattern_version = self
            .pattern
            .as_ref()
            .map(|pattern| pattern.read(cx).buffer().version())
            .unwrap_or(0);
        self.secret_version = self
            .secret
            .as_ref()
            .map(|secret| secret.read(cx).buffer().version())
            .unwrap_or(0);
        self.pem_version = self
            .pem
            .as_ref()
            .map(|pem| pem.read(cx).buffer().version())
            .unwrap_or(0);
        self.header_version = self
            .jwt_header
            .as_ref()
            .map(|header| header.read(cx).buffer().version())
            .unwrap_or(0);
    }

    /// Direction chip click.
    fn set_direction(&mut self, direction: ToolDirection, cx: &mut Context<Self>) {
        if self.direction != direction {
            self.direction = direction;
            self.recompute(cx);
        }
    }

    /// UUID tool chips: version and batch size (each regenerates).
    fn set_uuid_version(&mut self, version: UuidVersion, cx: &mut Context<Self>) {
        if self.uuid_version != version {
            self.uuid_version = version;
            self.recompute(cx);
        }
    }

    fn set_uuid_count(&mut self, count: usize, cx: &mut Context<Self>) {
        if self.uuid_count != count {
            self.uuid_count = count;
            self.recompute(cx);
        }
    }

    /// Convert tool chip: the output format (the source is auto-detected).
    fn set_config_target(&mut self, target: ConfigFormat, cx: &mut Context<Self>) {
        if self.config_target != target {
            self.config_target = target;
            self.recompute(cx);
        }
    }

    /// Converters tool chip: which converter the input feeds.
    fn set_family(&mut self, family: ConverterFamily, cx: &mut Context<Self>) {
        if self.family != family {
            self.family = family;
            self.recompute(cx);
        }
    }

    /// Regex flag chip click.
    fn toggle_flag(&mut self, flag: RegexToggle, cx: &mut Context<Self>) {
        let flags = &mut self.flags;
        match flag {
            RegexToggle::Case => flags.case_insensitive = !flags.case_insensitive,
            RegexToggle::MultiLine => flags.multi_line = !flags.multi_line,
            RegexToggle::DotAll => flags.dot_all = !flags.dot_all,
            RegexToggle::Whitespace => flags.ignore_whitespace = !flags.ignore_whitespace,
        }
        self.recompute(cx);
    }

    /// JWT "secret is base64 encoded" chip click (jwt.io's checkbox).
    fn set_secret_base64(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.secret_base64 != on {
            self.secret_base64 = on;
            self.recompute(cx);
        }
    }

    /// UUID tool: a fresh batch (same version and count).
    fn regenerate(&mut self, cx: &mut Context<Self>) {
        self.recompute(cx);
    }

    /// Copy button (the modal stays open).
    fn copy_result(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self.result.as_ref().ok() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        self.show_copied(cx);
    }

    /// Flip the Copy button to "Copied ✓" for [`COPY_FEEDBACK_MS`].
    fn show_copied(&mut self, cx: &mut Context<Self>) {
        self.copy_gen = self.copy_gen.wrapping_add(1);
        let generation = self.copy_gen;
        self.copied = Some(generation);
        cx.notify();
        cx.spawn(async move |modal, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(COPY_FEEDBACK_MS))
                .await;
            modal
                .update(cx, |modal, cx| {
                    if modal.copied == Some(generation) {
                        modal.copied = None;
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    /// ⇄: put the result into the input (round-trip checks and chained operations).
    fn use_output_as_input(&mut self, cx: &mut Context<Self>) {
        let Ok(text) = self.result.clone() else {
            return;
        };
        if text.is_empty() {
            return;
        }
        self.input.update(cx, |input, cx| {
            input.set_plain_text(&text, cx);
        });
        self.recompute(cx);
    }
}

/// Which regex flag a chip toggles.
#[derive(Clone, Copy)]
enum RegexToggle {
    Case,
    MultiLine,
    DotAll,
    Whitespace,
}

/// Auto-detect the initial direction: a prefill that already parses as the encoded form
/// starts in Decode (selecting a token means "decode this"). Empty prefill keeps each
/// tool's natural default. (JWT has no direction: it is a live two-way editor.)
fn initial_direction(kind: ToolKind, prefill: &str) -> ToolDirection {
    match kind {
        ToolKind::Base64 => {
            if !prefill.is_empty() && text_tools::base64_decode(prefill).is_ok() {
                ToolDirection::Decode
            } else {
                ToolDirection::Encode
            }
        }
        ToolKind::Url => {
            if prefill.contains('%') && text_tools::url_decode(prefill).is_ok() {
                ToolDirection::Decode
            } else {
                ToolDirection::Encode
            }
        }
        _ => ToolDirection::Format,
    }
}

impl Render for ToolModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = self.accent;
        let kind = self.kind;
        let copied = self.copied.is_some();
        let is_error = self.result.is_err();
        // Card width `min(720, viewport − 64)`; top-anchored at 10% of the height.
        let viewport = window.viewport_size();
        let card_width = (viewport.width - px(64.)).clamp(px(360.), px(720.));
        let top = (viewport.height * 0.1).max(px(24.));
        let input_label = if kind == ToolKind::Regex {
            "tools.test_text_label"
        } else {
            "tools.input_label"
        };
        let output_label = if kind == ToolKind::Regex {
            "tools.matches_label"
        } else {
            "tools.result_label"
        };
        let input_editor = self.input.clone();
        let output_editor = self.output.clone();

        // Header: accent dot + title + close.
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_none().size(px(7.)).rounded_full().bg(accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!(kind.title_key()))),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.))
                    .rounded(px(6.))
                    .text_size(px(14.))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child("×")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, _window, cx| {
                            cx.emit(ToolEvent::Dismissed);
                        }),
                    ),
            );

        // Toolbar: direction chips, technical hint, and (JWT decode) the verdict.
        let verdict = |text: String, color: Hsla| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.))
                .child(div().flex_none().size(px(6.)).rounded_full().bg(color))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(color)
                        .child(SharedString::from(text)),
                )
        };
        let mut toolbar = div().flex().items_center().gap(px(8.));
        if let [first, rest @ ..] = kind.directions() {
            let chips = std::iter::once(*first)
                .chain(rest.iter().copied())
                .map(|direction| {
                    let active = self.direction == direction;
                    div()
                        .flex_none()
                        .px(px(10.))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .text_color(if active { theme.fg0 } else { theme.fg2 })
                        .when(active, |chip| chip.bg(theme.bg3))
                        .when(!active, |chip| {
                            chip.hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        })
                        .child(SharedString::from(i18n::t!(direction.label_key())))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.set_direction(direction, cx);
                            }),
                        )
                });
            toolbar = toolbar.children(chips);
        }
        // Option chips for the newer tools (each click recomputes; technical labels stay raw).
        match kind {
            ToolKind::Uuid => {
                for (version, id, label, tip) in [
                    (UuidVersion::V4, "uuid-v4", "v4", "tools.tip_uuid_v4"),
                    (UuidVersion::V7, "uuid-v7", "v7", "tools.tip_uuid_v7"),
                ] {
                    toolbar = toolbar.child(toolbar_chip(
                        id,
                        SharedString::from(label),
                        version,
                        self.uuid_version,
                        Some(SharedString::from(i18n::t!(tip))),
                        &theme,
                        Self::set_uuid_version,
                        cx,
                    ));
                }
                for count in UUID_COUNTS {
                    toolbar = toolbar.child(toolbar_chip(
                        "uuid-count",
                        SharedString::from(count.to_string()),
                        count,
                        self.uuid_count,
                        None,
                        &theme,
                        Self::set_uuid_count,
                        cx,
                    ));
                }
            }
            ToolKind::Convert => {
                for (target, id, label) in [
                    (ConfigFormat::Json, "target-json", "JSON"),
                    (ConfigFormat::Yaml, "target-yaml", "YAML"),
                    (ConfigFormat::Toml, "target-toml", "TOML"),
                ] {
                    toolbar = toolbar.child(toolbar_chip(
                        id,
                        SharedString::from(label),
                        target,
                        self.config_target,
                        None,
                        &theme,
                        Self::set_config_target,
                        cx,
                    ));
                }
            }
            ToolKind::Converters => {
                for (family, id, label_key) in [
                    (ConverterFamily::Base, "family-base", "tools.family_base"),
                    (ConverterFamily::Size, "family-size", "tools.family_size"),
                    (ConverterFamily::Color, "family-color", "tools.family_color"),
                ] {
                    toolbar = toolbar.child(toolbar_chip(
                        id,
                        SharedString::from(i18n::t!(label_key)),
                        family,
                        self.family,
                        None,
                        &theme,
                        Self::set_family,
                        cx,
                    ));
                }
            }
            _ => {}
        }
        toolbar = toolbar.child(div().flex_1());
        let hint = i18n::t!(kind.hint_key());
        if !hint.is_empty() {
            toolbar = toolbar.child(
                div()
                    .flex_none()
                    .max_w(px(300.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(hint)),
            );
        }
        // JWT has no toolbar: no direction (it is a live two-way editor), no hint, no
        // algorithm chips (the editable header JSON *is* the algorithm).
        let show_toolbar = kind != ToolKind::Jwt;

        // Per-tool options row.
        let options = match kind {
            ToolKind::Regex => {
                let pattern_editor = self.pattern.clone().unwrap();
                let flags = [
                    (RegexToggle::Case, "i", self.flags.case_insensitive),
                    (RegexToggle::MultiLine, "m", self.flags.multi_line),
                    (RegexToggle::DotAll, "s", self.flags.dot_all),
                    (RegexToggle::Whitespace, "x", self.flags.ignore_whitespace),
                ];
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("tools.pattern_label"))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h(px(30.))
                                .bg(theme.bg1)
                                .border_1()
                                .border_color(theme.border)
                                .rounded(px(6.))
                                .overflow_hidden()
                                .child(pattern_editor),
                        )
                        .children(flags.map(|(toggle, label, active)| {
                            div()
                                .flex_none()
                                .w(px(26.))
                                .h(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .font_family("monospace")
                                .text_color(if active { theme.fg0 } else { theme.fg2 })
                                .when(active, |chip| chip.bg(theme.bg3))
                                .when(!active, |chip| {
                                    chip.hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                                })
                                .child(label)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        this.toggle_flag(toggle, cx);
                                    }),
                                )
                        })),
                )
            }
            _ => None,
        };

        // Panes.
        // NOTE: the editor box uses a definite `.h(height)` and **no** `flex_1` — in a
        // content-sized column `flex_1` (flex-basis 0) would collapse it to zero height.
        let pane = |label: SharedString, editor: Entity<EditorView>, height: gpui::Pixels| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div().flex().items_center().pb(px(4.)).child(
                        div()
                            .text_size(px(9.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg2)
                            .child(label),
                    ),
                )
                .child(
                    div()
                        .min_w_0()
                        .h(height)
                        .bg(theme.bg1)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(px(6.))
                        .overflow_hidden()
                        .child(editor),
                )
        };
        // Panes shrink on short windows so the card always stays inside the viewport
        // (each editor scrolls internally when its content is taller than its box).
        let chrome = px(if kind == ToolKind::Jwt { 120. } else { 160. });
        let max_pane = (viewport.height - top - px(48.) - chrome).max(px(120.));
        let pane_height = pane_height(kind).min(max_pane);
        // The JWT editor is live and two-way: the token on the left (key right under it),
        // the editable header / payload and derived dates on the right.
        let panes = if kind == ToolKind::Jwt {
            let dates_present = self
                .decoded
                .as_ref()
                .is_some_and(|decoded| !decoded.dates.is_empty());
            let header_editor = self.jwt_header.clone().unwrap();
            let dates_editor = self.jwt_dates.clone().unwrap();
            let hmac = self.alg.is_hmac();
            let base64_on = self.secret_base64;
            // Fixed sections scale down with the pane so the column never overflows.
            let header_h = px((f32::from(pane_height) * 0.22).clamp(40., 64.));
            let dates_h = px((f32::from(pane_height) * 0.12).clamp(26., 34.));
            let label = |text: String| {
                div().flex().items_center().pb(px(4.)).child(
                    div()
                        .text_size(px(9.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg2)
                        .child(text),
                )
            };
            let editor_box = |editor: Entity<EditorView>| {
                div()
                    .min_w_0()
                    .min_h_0()
                    .bg(theme.bg1)
                    .border_1()
                    .border_color(theme.border)
                    .rounded(px(6.))
                    .overflow_hidden()
                    .child(editor)
            };
            let section = |label_text: String,
                           editor: Entity<EditorView>,
                           fill: bool,
                           height: gpui::Pixels| {
                let mut boxed = editor_box(editor);
                boxed = if fill {
                    boxed.flex_1()
                } else {
                    boxed.h(height)
                };
                let mut section = div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(label(label_text))
                    .child(boxed);
                section = if fill {
                    section.flex_1().min_h_0()
                } else {
                    section.flex_none()
                };
                section
            };
            // Left: the encoded token, key under it (jwt.io/token.dev placement).
            let key_editor = if hmac {
                self.secret.clone().unwrap()
            } else {
                self.pem.clone().unwrap()
            };
            let left = div()
                .flex_1()
                .min_w_0()
                .h(pane_height)
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(label(i18n::t!("tools.jwt_encoded")))
                .child(editor_box(input_editor).flex_1())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!(if hmac {
                                    "tools.secret_label"
                                } else {
                                    "tools.pem_label"
                                }))),
                        )
                        .child(editor_box(key_editor).flex_1().h(px(26.)))
                        .when(hmac, |row| {
                            row.child(
                                div()
                                    .id("jwt-b64-chip")
                                    .flex_none()
                                    .px(px(7.))
                                    .h(px(22.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.))
                                    .text_size(px(10.))
                                    .cursor_pointer()
                                    .font_family("monospace")
                                    .text_color(if base64_on { theme.fg0 } else { theme.fg2 })
                                    .when(base64_on, |chip| chip.bg(theme.bg3))
                                    .when(!base64_on, |chip| {
                                        chip.hover(|style| {
                                            style.bg(theme.bg3).text_color(theme.fg0)
                                        })
                                    })
                                    .tooltip(Tooltip::text(
                                        i18n::t!("tools.tip_secret_base64"),
                                        theme.clone(),
                                    ))
                                    .child("b64")
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _window, cx| {
                                            this.set_secret_base64(!base64_on, cx);
                                        }),
                                    ),
                            )
                        }),
                );
            div().flex().gap(px(12.)).min_h_0().child(left).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(pane_height)
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(section(
                        i18n::t!("tools.header_label"),
                        header_editor,
                        false,
                        header_h,
                    ))
                    .child(section(
                        i18n::t!("tools.payload_label"),
                        output_editor,
                        true,
                        px(0.),
                    ))
                    .when(dates_present, |column| {
                        column.child(section(
                            i18n::t!("tools.dates_label"),
                            dates_editor,
                            false,
                            dates_h,
                        ))
                    }),
            )
        } else if kind == ToolKind::Uuid {
            // A generator has no input: one output pane across the whole card.
            div().flex().min_h_0().child(pane(
                SharedString::from(i18n::t!(output_label)),
                output_editor,
                pane_height,
            ))
        } else {
            div()
                .flex()
                .gap(px(12.))
                .min_h_0()
                .child(pane(
                    SharedString::from(i18n::t!(input_label)),
                    input_editor,
                    pane_height,
                ))
                .child(pane(
                    SharedString::from(i18n::t!(output_label)),
                    output_editor,
                    pane_height,
                ))
        };

        // Footer: status/error left, actions right (the JWT verdict replaces the status).
        let mut footer = div().flex().items_center().gap(px(10.));
        if kind == ToolKind::Jwt {
            let mut left = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(10.))
                .overflow_hidden();
            let segment_error = self
                .decoded
                .as_ref()
                .and_then(|decoded| decoded.segment_error())
                .map(str::to_string);
            if !self.status.is_empty() {
                left = left.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(theme.err)
                        .child(SharedString::from(self.status.clone())),
                );
            } else if let Some(error) = segment_error {
                // The token decoded partially: say which segment failed.
                left = left.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(theme.err)
                        .child(SharedString::from(error)),
                );
            } else if let Some(decoded) = &self.decoded {
                let (signature_text, signature_color) = match &decoded.signature {
                    JwtSignature::Valid => (i18n::t!("tools.jwt_signature_valid"), theme.ok),
                    JwtSignature::Invalid => (i18n::t!("tools.jwt_signature_invalid"), theme.err),
                    JwtSignature::NotVerified => {
                        (i18n::t!("tools.jwt_signature_unverified"), theme.fg2)
                    }
                    JwtSignature::Unsigned => {
                        (i18n::t!("tools.jwt_signature_unsigned"), theme.warn)
                    }
                    JwtSignature::Unverifiable(_) => {
                        (i18n::t!("tools.jwt_signature_unchecked"), theme.warn)
                    }
                };
                left = left.child(verdict(signature_text, signature_color));
                let expiry = match decoded.validity {
                    JwtValidity::Expired(_) => Some((i18n::t!("tools.jwt_expired"), theme.err)),
                    JwtValidity::NotYetValid(_) => {
                        Some((i18n::t!("tools.jwt_not_yet_valid"), theme.warn))
                    }
                    JwtValidity::Ok => None,
                };
                if let Some((text, color)) = expiry {
                    left = left.child(verdict(text, color));
                }
            }
            footer = footer.child(left);
        } else {
            footer = footer.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(px(11.5))
                    .text_color(if is_error { theme.err } else { theme.fg2 })
                    .child(SharedString::from(self.status.clone())),
            );
        }
        // ⇄ use result as input (every tool except JWT, which edits both sides live, and
        // UUID, whose input pane is not shown).
        if kind != ToolKind::Jwt
            && kind != ToolKind::Uuid
            && self.result.as_ref().is_ok_and(|text| !text.is_empty())
        {
            footer = footer.child(
                div()
                    .id("tool-use-output")
                    .flex_none()
                    .h(px(28.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(12.))
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .tooltip(Tooltip::text(
                        i18n::t!("tools.tip_use_output"),
                        theme.clone(),
                    ))
                    .child("⇄")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| this.use_output_as_input(cx)),
                    ),
            );
        }
        // Generate (UUID only): a fresh batch with the current version and count.
        if kind == ToolKind::Uuid {
            footer = footer.child(
                div()
                    .id("tool-generate")
                    .flex_none()
                    .h(px(28.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(12.))
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .tooltip(Tooltip::text(i18n::t!("tools.tip_generate"), theme.clone()))
                    .child(SharedString::from(i18n::t!("tools.generate")))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| this.regenerate(cx)),
                    ),
            );
        }
        // Copy (primary). Muted while there is nothing to copy.
        let copy_enabled = self.result.as_ref().is_ok_and(|text| !text.is_empty());
        footer = footer.child(
            div()
                .id("tool-copy")
                .flex_none()
                .h(px(28.))
                .px(px(14.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .when(copy_enabled, |button| {
                    button
                        .bg(accent)
                        .text_color(theme.bg0)
                        .hover(|style| style.bg(accent.alpha(0.85)))
                })
                .when(!copy_enabled, |button| {
                    button
                        .border_1()
                        .border_color(theme.border)
                        .text_color(theme.fg2)
                })
                .child(SharedString::from(if copied {
                    i18n::t!("tools.copied")
                } else {
                    i18n::t!("tools.copy")
                }))
                .tooltip(Tooltip::text(i18n::t!("tools.tip_copy"), theme.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        if this.result.as_ref().is_ok_and(|text| !text.is_empty()) {
                            this.copy_result(cx);
                        }
                    }),
                ),
        );

        let card = div()
            .w(card_width)
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .rounded(px(12.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(10.),
                gpui::hsla(0., 0., 0., 0.45),
            )
            .blur_radius(px(24.))])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .when(show_toolbar, |card| card.child(toolbar))
            .children(options)
            .child(panes)
            .child(footer);

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(top)
            .bg(gpui::hsla(0., 0., 0., 0.35))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _window, cx| {
                    cx.emit(ToolEvent::Dismissed);
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                // While IME is composing (in any field), Esc confirms the composition instead
                // of closing.
                let composing = std::iter::once(&this.input)
                    .chain(this.pattern.as_ref())
                    .chain(this.secret.as_ref())
                    .chain(this.pem.as_ref())
                    .any(|editor| editor.read(cx).has_marked_text());
                if event.keystroke.key.as_str() == "escape" && !composing {
                    cx.emit(ToolEvent::Dismissed);
                }
            }))
            .child(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modal(cx: &mut gpui::TestAppContext, kind: ToolKind, prefill: &str) -> Entity<ToolModal> {
        let prefill = prefill.to_string();
        cx.new(|cx| ToolModal::new(kind, prefill, Theme::dark(), gpui::red(), cx))
    }

    #[test]
    fn prefill_picks_the_encoded_direction() {
        // A Base64-looking prefill starts in Decode (selecting a token means "decode this").
        assert_eq!(
            initial_direction(ToolKind::Base64, "aGVsbG8="),
            ToolDirection::Decode
        );
        // Plain text starts in Encode.
        assert_eq!(
            initial_direction(ToolKind::Base64, "hello"),
            ToolDirection::Encode
        );
        // URL: only an input that actually contains escapes decodes.
        assert_eq!(
            initial_direction(ToolKind::Url, "a%20b"),
            ToolDirection::Decode
        );
        assert_eq!(
            initial_direction(ToolKind::Url, "plain"),
            ToolDirection::Encode
        );
        // Empty prefills keep each tool's natural default.
        assert_eq!(
            initial_direction(ToolKind::Base64, ""),
            ToolDirection::Encode
        );
        assert_eq!(initial_direction(ToolKind::Json, ""), ToolDirection::Format);
    }

    #[gpui::test]
    fn base64_prefill_decodes_immediately(cx: &mut gpui::TestAppContext) {
        let modal = modal(cx, ToolKind::Base64, "aGVsbG8gd29ybGQ=");
        modal.update(cx, |modal, _cx| {
            assert_eq!(modal.direction, ToolDirection::Decode);
            assert_eq!(modal.result, Ok("hello world".to_string()));
            assert!(modal.status.contains("11 chars"));
        });
    }

    #[gpui::test]
    fn direction_switch_recomputes(cx: &mut gpui::TestAppContext) {
        let modal = modal(cx, ToolKind::Base64, "aGVsbG8=");
        modal.update(cx, |modal, cx| {
            assert_eq!(modal.direction, ToolDirection::Decode);
            assert_eq!(modal.result, Ok("hello".to_string()));
            modal.set_direction(ToolDirection::Encode, cx);
            // Encoding the decoded form is a full round trip.
            assert_eq!(modal.result, Ok(text_tools::base64_encode("aGVsbG8=")));
        });
    }

    #[gpui::test]
    fn url_errors_stay_inline(cx: &mut gpui::TestAppContext) {
        // A trailing `%` does not decode, so the prefill starts in Encode (the text is
        // encoded — `100%` is a plausible thing to escape). Forcing Decode surfaces the
        // error in the footer, and the output pane stays empty.
        let modal = modal(cx, ToolKind::Url, "100%");
        modal.update(cx, |modal, cx| {
            assert_eq!(modal.direction, ToolDirection::Encode);
            assert_eq!(modal.result, Ok("100%25".to_string()));
            modal.set_direction(ToolDirection::Decode, cx);
            let error = modal.result.as_ref().unwrap_err();
            assert!(error.contains("position 3"), "{error}");
            assert!(modal.status.contains("position 3"));
        });
    }

    #[gpui::test]
    fn json_and_timestamp_prefills(cx: &mut gpui::TestAppContext) {
        let json = modal(cx, ToolKind::Json, r#"{"a":1,"b":2}"#);
        json.update(cx, |modal, _cx| {
            assert!(modal.result.as_ref().unwrap().contains("\n"));
        });
        // An empty timestamp input means "now", so the tool is never blank.
        let timestamp = modal(cx, ToolKind::Timestamp, "");
        timestamp.update(cx, |modal, _cx| {
            assert!(modal.result.as_ref().unwrap().contains("UTC:"));
            assert!(modal.status.contains("Now"));
        });
    }

    /// A signed token with a fixed secret (test fixture).
    fn signed_token(payload: &str) -> String {
        text_tools::jwt_encode(
            payload,
            &JwtKeys {
                secret: "secret",
                ..JwtKeys::default()
            },
            JwtAlg::Hs256,
        )
        .unwrap()
    }

    #[gpui::test]
    fn jwt_token_prefill_decodes_into_the_editable_panes(cx: &mut gpui::TestAppContext) {
        let token = signed_token(r#"{"sub":"42"}"#);
        let modal = modal(cx, ToolKind::Jwt, &token);
        modal.update(cx, |modal, _cx| {
            assert_eq!(modal.jwt_source, JwtSource::Token);
            // The algorithm follows the token's header.
            assert_eq!(modal.alg, JwtAlg::Hs256);
            // The panes hold the decoded header and payload (both editable).
            assert!(modal
                .jwt_header
                .as_ref()
                .unwrap()
                .read(_cx)
                .plain_text()
                .contains("HS256"));
            assert!(modal.output.read(_cx).plain_text().contains("\"sub\""));
            // Without a secret the signature is decoded but reported unchecked.
            assert_eq!(
                modal.decoded.as_ref().unwrap().signature,
                JwtSignature::NotVerified
            );
        });
        // The secret field live-updates the verification result.
        modal.update(cx, |modal, cx| {
            let secret = modal.secret.clone().unwrap();
            secret.update(cx, |secret, cx| secret.set_plain_text("secret", cx));
            modal.recompute(cx);
            assert_eq!(
                modal.decoded.as_ref().unwrap().signature,
                JwtSignature::Valid
            );
        });
    }

    #[gpui::test]
    fn jwt_editing_the_panes_re_encodes_and_re_signs(cx: &mut gpui::TestAppContext) {
        let token = signed_token(r#"{"sub":"42"}"#);
        let modal = modal(cx, ToolKind::Jwt, &token);
        modal.update(cx, |modal, cx| {
            // Type the secret so the token verifies.
            let secret = modal.secret.clone().unwrap();
            secret.update(cx, |secret, cx| secret.set_plain_text("secret", cx));
            modal.recompute(cx);
            assert_eq!(
                modal.decoded.as_ref().unwrap().signature,
                JwtSignature::Valid
            );
            // Edit the payload like the user would: the token side is regenerated.
            let payload = modal.output.clone();
            payload.update(cx, |payload, cx| {
                payload.replace_all_text(r#"{"sub":"99"}"#, cx)
            });
            modal.on_editor_changed(payload, cx);
            assert_eq!(modal.jwt_source, JwtSource::Decoded);
            let regenerated = modal.input.read(cx).plain_text();
            assert_ne!(regenerated, token);
            let view = text_tools::jwt_decode(
                &regenerated,
                &JwtKeys {
                    secret: "secret",
                    ..JwtKeys::default()
                },
            )
            .unwrap();
            assert_eq!(view.signature, JwtSignature::Valid);
            assert!(view.payload.as_ref().unwrap().contains("99"));
            // Editing the header switches the algorithm (and so the key field family).
            let header = modal.jwt_header.clone().unwrap();
            header.update(cx, |header, cx| {
                header.replace_all_text(r#"{"alg":"RS256","typ":"JWT"}"#, cx)
            });
            modal.on_editor_changed(header, cx);
            assert_eq!(modal.alg, JwtAlg::Rs256);
            // No PEM: the token is still regenerated, just unsigned.
            assert!(modal.input.read(cx).plain_text().ends_with('.'));
        });
    }

    #[gpui::test]
    fn jwt_wrong_secret_and_base64_chip(cx: &mut gpui::TestAppContext) {
        // "c2VjcmV0" is Base64 for "secret".
        let token = text_tools::jwt_encode(
            r#"{"sub":"42"}"#,
            &JwtKeys {
                secret: "c2VjcmV0",
                secret_base64: true,
                pem: "",
            },
            JwtAlg::Hs256,
        )
        .unwrap();
        let modal = modal(cx, ToolKind::Jwt, &token);
        // Raw secret text does not match.
        modal.update(cx, |modal, cx| {
            let secret = modal.secret.clone().unwrap();
            secret.update(cx, |secret, cx| secret.set_plain_text("c2VjcmV0", cx));
            modal.recompute(cx);
            assert_eq!(
                modal.decoded.as_ref().unwrap().signature,
                JwtSignature::Invalid
            );
            // The b64 chip decodes it into the real key.
            modal.set_secret_base64(true, cx);
            assert_eq!(
                modal.decoded.as_ref().unwrap().signature,
                JwtSignature::Valid
            );
        });
    }

    #[gpui::test]
    fn regex_tool_highlights_matches(cx: &mut gpui::TestAppContext) {
        let modal = modal(cx, ToolKind::Regex, "bob@host alice@site");
        modal.update(cx, |modal, cx| {
            // No pattern yet: nothing to show.
            assert!(modal.result.as_ref().unwrap().is_empty());
            let pattern = modal.pattern.clone().unwrap();
            pattern.update(cx, |pattern, cx| pattern.set_plain_text(r"\w+@\w+", cx));
            modal.recompute(cx);
            let result = modal.result.as_ref().unwrap();
            assert_eq!(modal.status, i18n::t!("tools.status_matches", "count" => 2));
            assert!(result.contains("bob@host"));
            // The test-text pane highlights both matches (the report's byte ranges).
            let ranges = modal.input.read(cx).search_ranges();
            assert_eq!(ranges.len(), 2);
        });
    }

    #[gpui::test]
    fn output_as_input_round_trips(cx: &mut gpui::TestAppContext) {
        let modal = modal(cx, ToolKind::Base64, "hello");
        modal.update(cx, |modal, cx| {
            modal.set_direction(ToolDirection::Encode, cx);
            modal.use_output_as_input(cx);
            assert_eq!(modal.input.read(cx).plain_text(), "aGVsbG8=");
            // Swapped into the encoded form, the direction still says Encode; switching to
            // Decode proves the round trip.
            modal.set_direction(ToolDirection::Decode, cx);
            assert_eq!(modal.result, Ok("hello".to_string()));
        });
    }

    #[gpui::test]
    fn uuid_modal_generates_and_regenerates(cx: &mut gpui::TestAppContext) {
        let modal = modal(cx, ToolKind::Uuid, "");
        modal.update(cx, |modal, cx| {
            // Open with an empty input: five fresh v4 UUIDs (the default count), never blank.
            let first = modal.result.as_ref().unwrap().clone();
            assert_eq!(first.lines().count(), 5);
            let parsed = uuid::Uuid::parse_str(first.lines().next().unwrap()).unwrap();
            assert_eq!(parsed.get_version_num(), 4);
            assert_eq!(
                modal.status,
                i18n::t!("tools.status_generated", "count" => 5)
            );
            // The chips switch version and count; each change regenerates.
            modal.set_uuid_count(1, cx);
            assert_eq!(modal.result.as_ref().unwrap().lines().count(), 1);
            modal.set_uuid_version(UuidVersion::V7, cx);
            let parsed = uuid::Uuid::parse_str(modal.result.as_ref().unwrap()).unwrap();
            assert_eq!(parsed.get_version_num(), 7);
            // Generate makes a fresh batch (v7 carries a millisecond timestamp — force one).
            modal.set_uuid_version(UuidVersion::V4, cx);
            let before = modal.result.as_ref().unwrap().clone();
            modal.regenerate(cx);
            assert_ne!(
                modal.result.as_ref().unwrap(),
                &before,
                "a new random batch"
            );
        });
    }

    #[gpui::test]
    fn convert_modal_detects_and_switches_target(cx: &mut gpui::TestAppContext) {
        let modal = modal(cx, ToolKind::Convert, r#"{"name": "app", "n": 3}"#);
        modal.update(cx, |modal, _cx| {
            // JSON input, YAML target by default: the output is YAML.
            let result = modal.result.as_ref().unwrap();
            assert!(result.contains("name: app"), "{result}");
            assert!(modal.status.starts_with("JSON:"), "{}", modal.status);
        });
        modal.update(cx, |modal, cx| {
            // Switch the target chip to TOML.
            modal.set_config_target(ConfigFormat::Toml, cx);
            assert!(modal.result.as_ref().unwrap().contains("name = \"app\""));
            // ⇄ chains: the TOML result becomes the input (still detected as TOML).
            modal.use_output_as_input(cx);
            assert!(modal.status.starts_with("TOML:"), "{}", modal.status);
            // Garbage is an inline error.
            modal.set_config_target(ConfigFormat::Json, cx);
            modal
                .input
                .update(cx, |input, cx| input.replace_all_text("::: nope :::", cx));
            modal.on_editor_changed(modal.input.clone(), cx);
            assert!(modal.result.is_err());
        });
    }

    #[gpui::test]
    fn converters_modal_families(cx: &mut gpui::TestAppContext) {
        let modal = modal(cx, ToolKind::Converters, "0xff");
        modal.update(cx, |modal, _cx| {
            // Number base by default.
            let result = modal.result.as_ref().unwrap();
            assert!(result.starts_with("DEC: 255\nHEX: 0xff"), "{result}");
        });
        modal.update(cx, |modal, cx| {
            // Data size family: "xff" reads as a unit, so 0xff errors as a bad unit.
            modal.set_family(ConverterFamily::Size, cx);
            assert!(modal.result.as_ref().unwrap_err().contains("not a unit"));
            modal
                .input
                .update(cx, |input, cx| input.replace_all_text("1536", cx));
            modal.on_editor_changed(modal.input.clone(), cx);
            assert!(modal.result.as_ref().unwrap().contains("1.5 KiB"));
            // Color family.
            modal.set_family(ConverterFamily::Color, cx);
            modal
                .input
                .update(cx, |input, cx| input.replace_all_text("#f00", cx));
            modal.on_editor_changed(modal.input.clone(), cx);
            assert!(modal.result.as_ref().unwrap().contains("HEX:  #ff0000"));
        });
    }

    #[gpui::test]
    fn cron_modal_explains_and_reports_never_matches(cx: &mut gpui::TestAppContext) {
        let modal = modal(cx, ToolKind::Cron, "*/10 * * * *");
        modal.update(cx, |modal, _cx| {
            let result = modal.result.as_ref().unwrap();
            assert!(result.starts_with("Meaning: Every 10 minutes"), "{result}");
            assert!(result.contains("Next runs (local):"));
        });
        modal.update(cx, |modal, cx| {
            modal
                .input
                .update(cx, |input, cx| input.replace_all_text("0 0 31 2 *", cx));
            modal.on_editor_changed(modal.input.clone(), cx);
            let error = modal.result.as_ref().unwrap_err();
            assert!(error.contains("never matches"), "{error}");
        });
    }

    /// The new tool layouts render: UUID (single output pane), Converters and Cron (two panes
    /// with option chips).
    #[gpui::test]
    fn new_tool_modals_render(cx: &mut gpui::TestAppContext) {
        for kind in [ToolKind::Uuid, ToolKind::Converters, ToolKind::Cron] {
            let prefill = match kind {
                ToolKind::Uuid => String::new(),
                ToolKind::Converters => "0xff".to_string(),
                _ => "*/5 * * * *".to_string(),
            };
            let (modal, cx) = cx.add_window_view(|_, cx| {
                ToolModal::new(kind, prefill, Theme::dark(), gpui::red(), cx)
            });
            modal.update_in(cx, |modal, _window, _cx| {
                assert!(modal.result.is_ok(), "{:?}", modal.result);
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    /// The prefill is the selected text, and a huge selection is truncated (it must not
    /// freeze the modal).
    #[gpui::test]
    fn selected_text_is_capped(cx: &mut gpui::TestAppContext) {
        let editor = cx.new(|cx| {
            EditorView::new(
                Buffer::from_str("alpha\nbeta\ngamma"),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        editor.update(cx, |editor, cx| editor.select_byte_range(0..5, cx));
        assert_eq!(cx.update(|cx| selected_text_cap(&editor, cx)), "alpha");
        editor.update(cx, |editor, cx| editor.select_byte_range(0..16, cx));
        assert_eq!(
            cx.update(|cx| selected_text_cap(&editor, cx)),
            "alpha\nbeta\ngamma"
        );
        // Over the cap: the prefill is truncated (on a char boundary).
        let long = "é".repeat(MAX_PREFILL_BYTES);
        let editor =
            cx.new(|cx| EditorView::new(Buffer::from_str(&long), Theme::dark(), gpui::red(), cx));
        editor.update(cx, |editor, cx| editor.select_byte_range(0..long.len(), cx));
        let text = cx.update(|cx| selected_text_cap(&editor, cx));
        assert!(text.len() <= MAX_PREFILL_BYTES);
        assert!(text.chars().all(|character| character == 'é'));
    }

    /// The JWT live editor renders in both source states (a token decoded into the panes,
    /// and a JSON prefill that generates the token), catching layout panics without a
    /// display.
    #[gpui::test]
    fn jwt_modal_renders_live_editor(cx: &mut gpui::TestAppContext) {
        let token = signed_token(r#"{"sub":"42","exp":1999999999}"#);
        let (modal, cx) = cx.add_window_view(|_, cx| {
            ToolModal::new(ToolKind::Jwt, token.clone(), Theme::dark(), gpui::red(), cx)
        });
        modal.update_in(cx, |modal, _window, cx| {
            assert_eq!(modal.jwt_source, JwtSource::Token);
            let secret = modal.secret.clone().unwrap();
            secret.update(cx, |secret, cx| secret.set_plain_text("secret", cx));
            modal.set_secret_base64(true, cx);
            modal.set_secret_base64(false, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        modal.update_in(cx, |modal, _window, cx| {
            // Editing the payload flips the source and regenerates the token with the
            // entered secret (re-signed, so no inline error).
            let payload = modal.output.clone();
            payload.update(cx, |payload, cx| {
                payload.replace_all_text(r#"{"sub":"7"}"#, cx)
            });
            modal.on_editor_changed(payload, cx);
            assert_eq!(modal.jwt_source, JwtSource::Decoded);
            assert!(modal.result.is_ok(), "{:?}", modal.result);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // A JSON selection opens on the decoded side with a generated token.
        let (modal, cx) = cx.add_window_view(|_, cx| {
            ToolModal::new(
                ToolKind::Jwt,
                r#"{"sub":"1"}"#.to_string(),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        modal.update_in(cx, |modal, _window, cx| {
            assert_eq!(modal.jwt_source, JwtSource::Decoded);
            assert!(modal.input.read(cx).plain_text().contains('.'));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}
