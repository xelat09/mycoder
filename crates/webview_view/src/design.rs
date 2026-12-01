//! design — **Design Mode** on the Web tab (select an element on the page and add its HTML, calculated styles, and
//! (attached to the input to the agent) that does not depend on OS or GPUI.
//!
//! - [`picker_script`]: Web A picker (`design_picker.js`) that is placed in the top-level document of the tab at the beginning of the document.
//!   Usually I don't do anything, but only receive hover frames and clicks while passing nonce with [`start_script`].
//! - [`accept_message`]: Can I accept IPC on page → mycoder? **Design medium** and **nonce matches**,
//!   Only pass through items that are the same shape and size (throw everything else away). IPC's mouth can only be attached during generation.
//!   It is always attached to WebView on the Web tab, so this is the only checkpoint.
//! - [`format_for_prompt`]: Convert the received element into a sentence (Markdown) that is inserted into composer.
//!
//! The received value was created by the page (= user's development server), so here too, drop query of URL,
//! Re-hide the value that seems to be secret (the same thing is done on the picker side = double).

use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Picker body (`design_picker.js`). The source is the beginning of the same file (stablyai/orca·MIT).
const PICKER_SOURCE: &str = include_str!("design_picker.js");

/// debug Verification port (`__mycoderDesignDebug`) added only to the build. It will not be published on the actual page.
#[cfg(debug_assertions)]
const DEBUG_HOOKS: &str = r#"
  Object.defineProperty(window, '__mycoderDesignDebug', {
    value: Object.freeze({
      active: function () { return !!state; },
      hover: function (selector) {
        var element = document.querySelector(selector);
        if (!state || !element) { return false; }
        highlight(element);
        return true;
      },
      pick: function (selector, multi) {
        var element = document.querySelector(selector);
        if (!state || !element) { return false; }
        highlight(element);
        pick(element, !!multi);
        return true;
      }
    }),
    writable: false,
    configurable: false,
    enumerable: false
  });
"#;

/// Web Picker script to put in tab.
pub fn picker_script() -> String {
    #[cfg(debug_assertions)]
    {
        PICKER_SOURCE.replace("/* mycoder:debug-hooks */", DEBUG_HOOKS)
    }
    #[cfg(not(debug_assertions))]
    {
        PICKER_SOURCE.to_string()
    }
}

/// A script that starts Design (nonce is only hexadecimal, so it will not break even if you embed it).
pub fn start_script(nonce: &str) -> String {
    format!("window.__mycoderDesign ? window.__mycoderDesign.start({nonce:?}) : false")
}

pub const STOP_SCRIPT: &str = "window.__mycoderDesign ? window.__mycoderDesign.stop() : false";
pub const RESUME_SCRIPT: &str = "window.__mycoderDesign ? window.__mycoderDesign.resume() : false";

/// Design A one-time password (32 digits hexadecimal) that you create every time you start. I don't know the page script, so
/// Even if the page is `postMessage` during Design, it will not pass. The late news from the previous Design also doesn't go through.
pub fn new_nonce() -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let mut first = std::collections::hash_map::RandomState::new().build_hasher();
    first.write_u128(now);
    first.write_u64(serial);
    let mut second = std::collections::hash_map::RandomState::new().build_hasher();
    second.write_u64(first.finish());
    second.write_u64(serial.rotate_left(17));
    format!("{:016x}{:016x}", first.finish(), second.finish())
}

// ── Upper limit on the shape and size that can be received ──

/// IPC Maximum limit of one. If you exceed this limit, throw it away without looking at the contents.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// HTML excerpt upper limit (number of characters).
pub const MAX_HTML_CHARS: usize = 8 * 1024;
/// Upper limit for element text (number of characters).
pub const MAX_TEXT_CHARS: usize = 2 * 1024;
const MAX_SHORT_CHARS: usize = 1024;
const MAX_NEARBY_ENTRIES: usize = 8;
const MAX_ATTRIBUTES: usize = 24;
const MAX_COMPONENTS: usize = 12;

/// Calculated styles to receive (only these 16 items).
pub const STYLE_PROPERTIES: [&str; 16] = [
    "display",
    "position",
    "width",
    "height",
    "margin",
    "padding",
    "color",
    "background-color",
    "border",
    "border-radius",
    "font-family",
    "font-size",
    "font-weight",
    "line-height",
    "text-align",
    "z-index",
];

/// The values of attributes with similar names (such as `data-api-key`) are hidden.
const SECRET_NAME_PATTERN: &str = r"(?i)(access_token|auth_token|api[_-]?key|apikey|client_secret|oauth_state|session[_-]?id|csrf|secret|passwd|password|token|x-amz-)";
/// This in the value is hidden: "key = value" "key: value", signature of `Bearer …`, AWS, something that seems to be JWT. `type="password"` and
/// Don't hide words like `class="password-field"` (you just lose information, there's nothing to protect).
const SECRET_VALUE_PATTERN: &str = r"(?i)((access_token|auth_token|api[_-]?key|apikey|client_secret|oauth_state|session[_-]?id|csrf[_-]?token|csrf|secret|password|passwd|token)\s*[=:])|(bearer\s+\S)|(x-amz-)|(eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})";

const REDACTED: &str = "[redacted]";

/// Selected elements (after the picker has verified and arranged the collected items).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElementCapture {
    pub page: PageInfo,
    pub element: ElementInfo,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageInfo {
    /// URL which dropped query and fragment.
    pub url: String,
    pub title: String,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub device_pixel_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElementInfo {
    pub tag: String,
    pub selector: String,
    /// Ancestral path for people to read (`main.card > button#start`).
    pub path: String,
    pub text: String,
    pub nearby_text: Vec<String>,
    pub html: String,
    pub role: Option<String>,
    pub accessible_name: Option<String>,
    pub attributes: Vec<Attribute>,
    /// Viewport reference rectangle (CSS px).
    pub rect: Rect,
    /// Calculated styles (only in [`STYLE_PROPERTIES`]).
    pub styles: BTreeMap<String, String>,
    /// Component name of React (outside → inside). Empty if it is not a development build.
    pub components: Vec<String>,
    pub source: Option<SourceLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attribute {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The location of the source where the element was written (only when obtained in a development build).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceLocation {
    pub file: String,
    pub line: u32,
    pub column: Option<u32>,
    /// Where did you take it from (`debugSource` / `debugStack` / `data-inspector` / `data-source`).
    pub via: String,
}

/// News from the page (verified).
#[derive(Debug, Clone, PartialEq)]
pub enum DesignMessage {
    /// Selected one element. `multi` = ⇧ Click (select continuously).
    Pick {
        multi: bool,
        capture: Box<ElementCapture>,
    },
    /// Esc was pressed within the page.
    Cancel,
}

/// Reason for abandonment (for logs and unit test).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejected {
    /// Design Not in progress (delayed notifications before the start/after the end/things sent by the page without permission).
    NotActive,
    TooLarge,
    Malformed,
    WrongNonce,
    UnknownType,
    /// The field has exceeded the upper limit.
    FieldTooLarge(&'static str),
    UnknownStyle(String),
    BadNumber,
    /// URL outside of localhost (the top-level document of the Web tab doesn't come out of there, so it's impossible = broken).
    NotLocalhost,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMessage {
    #[serde(rename = "type")]
    kind: String,
    nonce: String,
    #[serde(default)]
    multi: bool,
    #[serde(default)]
    capture: Option<ElementCapture>,
}

/// Check whether the body of IPC is acceptable. `active_nonce` = current password of Design (if not in Design)
/// `None`). `sender` = URL in sender's document (what wry appends) — also external iframe embedded in the page
/// Since it reaches `window.webkit.messageHandlers`, only the one that comes from the document localhost is passed (the password is the top-level
/// (This is a double protection since I only gave it in writing). Those that pass are rearranged into URL and secret and returned.
pub fn accept_message(
    active_nonce: Option<&str>,
    sender: &str,
    body: &str,
) -> Result<DesignMessage, Rejected> {
    let Some(active_nonce) = active_nonce else {
        return Err(Rejected::NotActive);
    };
    if !crate::localhost::is_allowed(sender) {
        return Err(Rejected::NotLocalhost);
    }
    if body.len() > MAX_MESSAGE_BYTES {
        return Err(Rejected::TooLarge);
    }
    let raw: RawMessage = serde_json::from_str(body).map_err(|_| Rejected::Malformed)?;
    if raw.nonce != active_nonce {
        return Err(Rejected::WrongNonce);
    }
    match raw.kind.as_str() {
        "cancel" => Ok(DesignMessage::Cancel),
        "pick" => {
            let mut capture = raw.capture.ok_or(Rejected::Malformed)?;
            validate(&capture)?;
            sanitize(&mut capture);
            Ok(DesignMessage::Pick {
                multi: raw.multi,
                capture: Box::new(capture),
            })
        }
        _ => Err(Rejected::UnknownType),
    }
}

fn within(text: &str, limit: usize, field: &'static str) -> Result<(), Rejected> {
    if text.chars().count() > limit {
        return Err(Rejected::FieldTooLarge(field));
    }
    Ok(())
}

fn validate(capture: &ElementCapture) -> Result<(), Rejected> {
    let page = &capture.page;
    let element = &capture.element;
    if !crate::localhost::is_allowed(&page.url) {
        return Err(Rejected::NotLocalhost);
    }
    within(&page.url, 2048, "url")?;
    within(&page.title, MAX_SHORT_CHARS, "title")?;
    within(&element.tag, 64, "tag")?;
    within(&element.selector, MAX_SHORT_CHARS, "selector")?;
    within(&element.path, MAX_SHORT_CHARS, "path")?;
    within(&element.text, MAX_TEXT_CHARS, "text")?;
    within(&element.html, MAX_HTML_CHARS, "html")?;
    if element.nearby_text.len() > MAX_NEARBY_ENTRIES {
        return Err(Rejected::FieldTooLarge("nearby_text"));
    }
    for text in &element.nearby_text {
        within(text, 256, "nearby_text")?;
    }
    if let Some(role) = &element.role {
        within(role, 256, "role")?;
    }
    if let Some(name) = &element.accessible_name {
        within(name, 256, "accessible_name")?;
    }
    if element.attributes.len() > MAX_ATTRIBUTES {
        return Err(Rejected::FieldTooLarge("attributes"));
    }
    for attribute in &element.attributes {
        within(&attribute.name, 64, "attributes")?;
        within(&attribute.value, MAX_SHORT_CHARS, "attributes")?;
    }
    if element.styles.len() > STYLE_PROPERTIES.len() {
        return Err(Rejected::FieldTooLarge("styles"));
    }
    for (name, value) in &element.styles {
        if !STYLE_PROPERTIES.contains(&name.as_str()) {
            return Err(Rejected::UnknownStyle(name.clone()));
        }
        within(value, 256, "styles")?;
    }
    if element.components.len() > MAX_COMPONENTS {
        return Err(Rejected::FieldTooLarge("components"));
    }
    for name in &element.components {
        within(name, 128, "components")?;
    }
    if let Some(source) = &element.source {
        within(&source.file, MAX_SHORT_CHARS, "source")?;
        within(&source.via, 32, "source")?;
    }
    let numbers = [
        page.viewport_width,
        page.viewport_height,
        page.device_pixel_ratio,
        element.rect.x,
        element.rect.y,
        element.rect.width,
        element.rect.height,
    ];
    if numbers.iter().any(|number| !number.is_finite())
        || element.rect.width < 0.0
        || element.rect.height < 0.0
        || page.viewport_width <= 0.0
        || page.viewport_height <= 0.0
    {
        return Err(Rejected::BadNumber);
    }
    Ok(())
}

/// Even after the picker arranges it, it drops query of URL again and hides the value that seems to be secret (script on the page is
/// (This is because even items made without going through the picker can be delivered if the password is leaked.)
fn sanitize(capture: &mut ElementCapture) {
    capture.page.url = strip_query(&capture.page.url);
    let element = &mut capture.element;
    for attribute in &mut element.attributes {
        let name = attribute.name.to_ascii_lowercase();
        // URL is seen after dropping query (tokens usually ride on query. Don't lie down until you reach the path).
        if matches!(name.as_str(), "href" | "src" | "action") {
            attribute.value = strip_query(&attribute.value);
        }
        if secret_name(&name) || looks_secret(&attribute.value) {
            attribute.value = REDACTED.to_string();
        }
    }
    element.html = redact_html(&element.html);
    if let Some(source) = &element.source {
        if looks_secret(&source.file) {
            element.source = None;
        }
    }
}

/// Drops `?` and `#` of URL (relative too).
pub fn strip_query(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or_default().to_string()
}

/// Is it a value that seems to be secret (``key = value'', `Bearer …`, JWT, etc., but does not include the word itself)?
pub fn looks_secret(value: &str) -> bool {
    static PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    // Regular expressions are constants, so they never fail. In case of an emergency, lay it down on its face down side.
    PATTERN
        .get_or_init(|| Regex::new(SECRET_VALUE_PATTERN).ok())
        .as_ref()
        .is_none_or(|pattern| pattern.is_match(value))
}

/// Is it an attribute whose name seems to be secret (`data-api-key` / `data-token`, etc.)?
pub fn secret_name(name: &str) -> bool {
    static PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    PATTERN
        .get_or_init(|| Regex::new(SECRET_NAME_PATTERN).ok())
        .as_ref()
        .is_none_or(|pattern| pattern.is_match(name))
}

/// Hidden attributes of HTML excerpt: `value` of password input, name/value attribute that seems to be secret, query of URL attribute.
/// The other party is `outerHTML` written by the browser (the attribute value is always surrounded by `"`, and `"` inside is `&quot;`), so
/// It is enough to look at `name="value"` in the tags in order.
pub fn redact_html(html: &str) -> String {
    static TAG: OnceLock<Option<Regex>> = OnceLock::new();
    static ATTRIBUTE: OnceLock<Option<Regex>> = OnceLock::new();
    let (Some(tag), Some(attribute)) = (
        TAG.get_or_init(|| Regex::new(r"<[A-Za-z][^<>]*>").ok()),
        ATTRIBUTE.get_or_init(|| Regex::new(r#"([^\s"'<>/=]+)="([^"]*)""#).ok()),
    ) else {
        // Regular expressions are constants, so they never fail. In case of an emergency, lay the whole thing face down (do not turn it to the side where it will leak).
        return REDACTED.to_string();
    };
    tag.replace_all(html, |tag_match: &regex::Captures| {
        let text = &tag_match[0];
        let lower = text.to_ascii_lowercase();
        let is_password = lower.starts_with("<input") && lower.contains(r#"type="password""#);
        attribute
            .replace_all(text, |pair: &regex::Captures| {
                let name = pair[1].to_ascii_lowercase();
                // URL is viewed after dropping query (same order as sanitize).
                let value = if matches!(name.as_str(), "href" | "src" | "action") {
                    strip_query(&pair[2])
                } else {
                    pair[2].to_string()
                };
                if (is_password && name == "value") || secret_name(&name) || looks_secret(&value) {
                    format!(r#"{}="{REDACTED}""#, &pair[1])
                } else {
                    format!(r#"{}="{value}""#, &pair[1])
                }
            })
            .into_owned()
    })
    .into_owned()
}

// ── Text inserted into composer ──

/// Upper limit for excerpts of HTML to be placed in composer (shorter than the upper limit to receive and not fill the input field).
const PROMPT_HTML_CHARS: usize = 3000;

/// Element short name (on tooltip and hover): `<Timer> button#start "Start"`.
pub fn element_label(capture: &ElementCapture) -> String {
    let element = &capture.element;
    let last_part = element
        .path
        .rsplit(" > ")
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(&element.tag);
    let mut label = String::new();
    if let Some(component) = element.components.last() {
        label.push('<');
        label.push_str(component);
        label.push_str("> ");
    }
    label.push_str(last_part);
    let name = element
        .accessible_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&element.text);
    let name = truncate(&collapse(name), 40);
    if !name.is_empty() {
        label.push_str(" \"");
        label.push_str(&name);
        label.push('"');
    }
    label
}

/// By default, styles without information are not listed (`auto` / `normal` / `none` types).
fn meaningful_style(name: &str, value: &str) -> bool {
    let value = value.trim();
    !(value.is_empty()
        || value == "auto"
        || value == "normal"
        || value == "none"
        || (name == "position" && value == "static")
        || (name == "background-color" && value == "rgba(0, 0, 0, 0)")
        || (name == "z-index" && value == "auto")
        || (name == "margin" && value == "0px")
        || (name == "padding" && value == "0px")
        || (name == "border-radius" && value == "0px")
        || (name == "text-align" && value == "start")
        || (name == "border" && value.starts_with("0px ")))
}

/// Create a sentence that inserts the element into composer (Markdown). Headings and item names should match the language of UI.
pub fn format_for_prompt(capture: &ElementCapture) -> String {
    let page = &capture.page;
    let element = &capture.element;
    let mut lines = vec![
        i18n::t!("design.prompt_heading", "label" => element_label(capture)),
        format!("- {}: {}", i18n::t!("design.prompt_page"), page.url),
        format!(
            "- {}: `{}`",
            i18n::t!("design.prompt_selector"),
            element.selector.replace('`', "'")
        ),
    ];
    if !element.path.is_empty() && element.path != element.selector {
        lines.push(format!(
            "- {}: {}",
            i18n::t!("design.prompt_path"),
            element.path
        ));
    }
    if let Some(source) = &element.source {
        let mut location = format!("{}:{}", source.file, source.line);
        if let Some(column) = source.column {
            location.push_str(&format!(":{column}"));
        }
        lines.push(format!(
            "- {}: {location}",
            i18n::t!("design.prompt_source")
        ));
    }
    if !element.components.is_empty() {
        let components: Vec<String> = element
            .components
            .iter()
            .map(|name| format!("<{name}>"))
            .collect();
        lines.push(format!(
            "- {}: {}",
            i18n::t!("design.prompt_components"),
            components.join(" ")
        ));
    }
    let mut accessibility = Vec::new();
    if let Some(role) = element.role.as_deref().filter(|role| !role.is_empty()) {
        accessibility.push(format!("role={role}"));
    }
    if let Some(name) = element
        .accessible_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        accessibility.push(format!("name=\"{}\"", truncate(&collapse(name), 120)));
    }
    for attribute in &element.attributes {
        if attribute.name.starts_with("aria-") && attribute.name != "aria-label" {
            accessibility.push(format!("{}=\"{}\"", attribute.name, attribute.value));
        }
    }
    if !accessibility.is_empty() {
        lines.push(format!(
            "- {}: {}",
            i18n::t!("design.prompt_accessibility"),
            accessibility.join(" ")
        ));
    }
    lines.push(format!(
        "- {}: {}",
        i18n::t!("design.prompt_bounds"),
        i18n::t!(
            "design.prompt_bounds_value",
            "x" => element.rect.x.round(),
            "y" => element.rect.y.round(),
            "width" => element.rect.width.round(),
            "height" => element.rect.height.round(),
            "viewport" => format!(
                "{}×{}",
                page.viewport_width.round(),
                page.viewport_height.round()
            )
        )
    ));
    let styles: Vec<String> = STYLE_PROPERTIES
        .iter()
        .filter_map(|name| {
            let value = element.styles.get(*name)?;
            meaningful_style(name, value).then(|| format!("{name}: {}", value.trim()))
        })
        .collect();
    if !styles.is_empty() {
        lines.push(format!(
            "- {}: {}",
            i18n::t!("design.prompt_styles"),
            styles.join("; ")
        ));
    }
    let text = truncate(&collapse(&element.text), 300);
    if !text.is_empty() {
        lines.push(format!("- {}: \"{text}\"", i18n::t!("design.prompt_text")));
    }
    let nearby: Vec<String> = element
        .nearby_text
        .iter()
        .map(|text| truncate(&collapse(text), 80))
        .filter(|text| !text.is_empty())
        .take(4)
        .map(|text| format!("\"{text}\""))
        .collect();
    if !nearby.is_empty() {
        lines.push(format!(
            "- {}: {}",
            i18n::t!("design.prompt_nearby"),
            nearby.join(" / ")
        ));
    }
    let html = truncate(element.html.trim(), PROMPT_HTML_CHARS);
    if !html.is_empty() {
        // Make the fence longer than the longest one inside so that it will not close even if there is ``` inside.
        let fence = "`".repeat(longest_backtick_run(&html).max(2) + 1);
        lines.push(format!("{fence}html\n{html}\n{fence}"));
    }
    lines.join("\n")
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

fn longest_backtick_run(text: &str) -> usize {
    let mut longest = 0;
    let mut current = 0;
    for character in text.chars() {
        if character == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: &str = "0123456789abcdef0123456789abcdef";
    /// Sender of IPC (URL of the sent document, accompanied by wry).
    const SENDER: &str = "http://localhost:5173/app?token=abc";

    fn capture_json() -> serde_json::Value {
        serde_json::json!({
            "page": {
                "url": "http://localhost:5173/app?token=abc#top",
                "title": "Pomodoro",
                "viewport_width": 1280.0,
                "viewport_height": 800.0,
                "device_pixel_ratio": 2.0
            },
            "element": {
                "tag": "button",
                "selector": "main.card > button#start",
                "path": "main.card > button#start",
                "text": "Start",
                "nearby_text": ["25:00", "It's time to focus."],
                "html": "<button id=\"start\" class=\"primary\" data-api-key=\"sk-live-123\" data-href=\"/x\">Start</button>",
                "role": null,
                "accessible_name": "start timer",
                "attributes": [
                    {"name": "id", "value": "start"},
                    {"name": "href", "value": "/next?session_id=42"},
                    {"name": "title", "value": "client_secret=xyz"}
                ],
                "rect": {"x": 312.4, "y": 208.0, "width": 96.0, "height": 40.0},
                "styles": {
                    "display": "inline-block",
                    "position": "static",
                    "color": "rgb(255, 255, 255)",
                    "background-color": "rgb(79, 70, 229)",
                    "border-radius": "8px",
                    "font-size": "15px",
                    "z-index": "auto"
                },
                "components": ["App", "Timer"],
                "source": {"file": "src/Timer.tsx", "line": 42, "column": 7, "via": "debugSource"}
            }
        })
    }

    fn message(kind: &str, nonce: &str) -> String {
        serde_json::json!({
            "type": kind,
            "nonce": nonce,
            "multi": false,
            "capture": capture_json()
        })
        .to_string()
    }

    #[test]
    fn a_pick_with_the_right_nonce_is_accepted_and_cleaned() {
        let accepted = accept_message(Some(NONCE), SENDER, &message("pick", NONCE)).expect("pass through");
        let DesignMessage::Pick { multi, capture } = accepted else {
            panic!("Should be pick");
        };
        assert!(!multi);
        assert_eq!(
            capture.page.url, "http://localhost:5173/app",
            "Drop query and fragment"
        );
        let href = capture
            .element
            .attributes
            .iter()
            .find(|attribute| attribute.name == "href")
            .map(|attribute| attribute.value.clone());
        assert_eq!(
            href.as_deref(),
            Some("/next"),
            "Attribute URL also drops query"
        );
        let title = capture
            .element
            .attributes
            .iter()
            .find(|attribute| attribute.name == "title")
            .map(|attribute| attribute.value.clone());
        assert_eq!(title.as_deref(), Some(REDACTED), "secret I hide values that seem to be");
        assert!(!capture.element.html.contains("sk-live-123"));
        assert!(capture
            .element
            .html
            .contains(r#"data-api-key="[redacted]""#));
    }

    #[test]
    fn messages_outside_design_or_with_another_nonce_are_dropped() {
        assert_eq!(
            accept_message(None, SENDER, &message("pick", NONCE)),
            Err(Rejected::NotActive),
            "Design If not, throw it away"
        );
        assert_eq!(
            accept_message(
                Some(NONCE),
                SENDER,
                &message("pick", "ffffffffffffffffffffffffffffffff")
            ),
            Err(Rejected::WrongNonce)
        );
        assert_eq!(
            accept_message(Some(NONCE), SENDER, &message("steal", NONCE)),
            Err(Rejected::UnknownType)
        );
        assert_eq!(
            accept_message(Some(NONCE), SENDER, "not json"),
            Err(Rejected::Malformed)
        );
        // The embedded external iframe does not know the password, but even if it does know it, it will not pass (it is played by the sender).
        assert_eq!(
            accept_message(
                Some(NONCE),
                "https://ads.example/frame.html",
                &message("pick", NONCE)
            ),
            Err(Rejected::NotLocalhost)
        );
        let cancel = serde_json::json!({"type": "cancel", "nonce": NONCE}).to_string();
        assert_eq!(
            accept_message(Some(NONCE), "https://ads.example/frame.html", &cancel),
            Err(Rejected::NotLocalhost)
        );
        assert_eq!(
            accept_message(Some(NONCE), SENDER, &cancel),
            Ok(DesignMessage::Cancel)
        );
    }

    #[test]
    fn oversized_or_misshapen_captures_are_dropped() {
        let huge = format!("\"{}\"", "x".repeat(MAX_MESSAGE_BYTES));
        assert_eq!(
            accept_message(Some(NONCE), SENDER, &huge),
            Err(Rejected::TooLarge)
        );

        let mut value = capture_json();
        value["element"]["html"] =
            serde_json::json!("<p>".to_string() + &"a".repeat(MAX_HTML_CHARS));
        let body =
            serde_json::json!({"type": "pick", "nonce": NONCE, "capture": value}).to_string();
        assert_eq!(
            accept_message(Some(NONCE), SENDER, &body),
            Err(Rejected::FieldTooLarge("html"))
        );

        let mut value = capture_json();
        value["element"]["text"] = serde_json::json!("a".repeat(MAX_TEXT_CHARS + 1));
        let body =
            serde_json::json!({"type": "pick", "nonce": NONCE, "capture": value}).to_string();
        assert_eq!(
            accept_message(Some(NONCE), SENDER, &body),
            Err(Rejected::FieldTooLarge("text"))
        );

        let mut value = capture_json();
        value["element"]["styles"]["cursor"] = serde_json::json!("pointer");
        let body =
            serde_json::json!({"type": "pick", "nonce": NONCE, "capture": value}).to_string();
        assert_eq!(
            accept_message(Some(NONCE), SENDER, &body),
            Err(Rejected::UnknownStyle("cursor".to_string()))
        );

        let mut value = capture_json();
        value["element"]["unexpected"] = serde_json::json!(1);
        let body =
            serde_json::json!({"type": "pick", "nonce": NONCE, "capture": value}).to_string();
        assert_eq!(
            accept_message(Some(NONCE), SENDER, &body),
            Err(Rejected::Malformed),
            "The unknown column has a different shape = throw it away"
        );

        let mut value = capture_json();
        value["page"]["url"] = serde_json::json!("https://example.com/");
        let body =
            serde_json::json!({"type": "pick", "nonce": NONCE, "capture": value}).to_string();
        assert_eq!(
            accept_message(Some(NONCE), SENDER, &body),
            Err(Rejected::NotLocalhost)
        );
    }

    #[test]
    fn secrets_in_the_html_excerpt_are_redacted() {
        let html = r#"<form action="/login?next=/admin"><input type="password" name="pw" value="hunter2"><input name="q" value="ok"><a href="/a?session_id=1#x" data-token="bearer abc">a</a></form>"#;
        let redacted = redact_html(html);
        assert!(!redacted.contains("hunter2"), "{redacted}");
        assert!(redacted.contains(r#"value="[redacted]""#));
        assert!(redacted.contains(r#"value="ok""#), "Leave the normal value");
        assert!(
            redacted.contains(r#"type="password""#),
            "Do not hide the type of input (the word itself is not secret): {redacted}"
        );
        assert!(redacted.contains(r#"action="/login""#), "{redacted}");
        assert!(redacted.contains(r#"href="/a""#), "{redacted}");
        assert!(!redacted.contains("bearer abc"), "{redacted}");
        assert!(redacted.ends_with("</form>"), "Do not change the content and closing tag");
    }

    #[test]
    fn only_secret_shaped_values_are_redacted() {
        for secret in [
            "api_key=sk-live-123",
            "client_secret: abc",
            "Bearer eyJhbGciOiJIUzI1NiJ9",
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig",
            "https://s3.amazonaws.com/x?X-Amz-Signature=abc",
            "session_id=42",
        ] {
            assert!(looks_secret(secret), "{secret}");
        }
        for plain in [
            "password",
            "password-field",
            "current-password",
            "Sign in",
            "token-list",
        ] {
            assert!(!looks_secret(plain), "{plain}");
        }
        assert!(secret_name("data-api-key"));
        assert!(secret_name("data-csrf"));
        assert!(!secret_name("type"));
        assert!(!secret_name("aria-label"));
    }

    #[test]
    fn query_and_fragment_are_stripped() {
        assert_eq!(
            strip_query("http://localhost:3000/a/b?x=1&token=2#frag"),
            "http://localhost:3000/a/b"
        );
        assert_eq!(strip_query("/rel/path#x"), "/rel/path");
        assert_eq!(strip_query("plain"), "plain");
    }

    #[test]
    fn the_prompt_names_the_element_and_its_source() {
        let DesignMessage::Pick { capture, .. } =
            accept_message(Some(NONCE), SENDER, &message("pick", NONCE)).expect("pass through")
        else {
            panic!("Should be pick");
        };
        let text = format_for_prompt(&capture);
        assert!(
            text.contains("<Timer> button#start \"start timer\""),
            "{text}"
        );
        assert!(text.contains("http://localhost:5173/app"), "{text}");
        assert!(!text.contains("token=abc"), "query is not included: {text}");
        assert!(text.contains("`main.card > button#start`"), "{text}");
        assert!(text.contains("src/Timer.tsx:42:7"), "{text}");
        assert!(text.contains("<App> <Timer>"), "{text}");
        assert!(
            text.contains("background-color: rgb(79, 70, 229)"),
            "{text}"
        );
        assert!(
            !text.contains("position: static"),
            "Do not post default value: {text}"
        );
        assert!(!text.contains("z-index"), "{text}");
        assert!(text.contains("x=312 y=208 96×40"), "{text}");
        assert!(text.contains("```html\n<button"), "{text}");
        assert!(!text.contains("sk-live-123"), "{text}");
    }

    #[test]
    fn html_with_fences_gets_a_longer_fence() {
        let mut capture: ElementCapture = serde_json::from_value(capture_json()).expect("True to form");
        capture.element.html = "<pre>```rust\nfn main() {}\n```</pre>".to_string();
        let text = format_for_prompt(&capture);
        assert!(text.contains("````html\n<pre>"), "{text}");
    }

    #[test]
    fn nonces_are_hex_and_differ() {
        let first = new_nonce();
        let second = new_nonce();
        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|character| character.is_ascii_hexdigit()));
        assert_ne!(first, second);
        assert!(start_script(&first).contains(&format!("\"{first}\"")));
    }

    #[test]
    fn the_picker_script_has_no_debug_marker_left_in_debug_builds() {
        let script = picker_script();
        assert!(script.contains("__mycoderDesign"));
        #[cfg(debug_assertions)]
        assert!(script.contains("__mycoderDesignDebug"));
    }
}
