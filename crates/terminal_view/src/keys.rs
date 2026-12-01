//! Key input → bytes sent to the PTY.
//!
//! There are two encoding schemes:
//! - **Legacy (xterm-compatible)**: control characters (⌃A = 0x01 …), Alt/Option as an `ESC` prefix (Meta),
//!   modified arrows / Home / End / F1–F4 as `CSI 1;<mod>X`, Insert / Delete / PageUp / PageDown /
//!   F5–F12 as `CSI N;<mod>~`. Unmodified arrows and Home / End become `SS3` under APP_CURSOR.
//! - **kitty keyboard protocol**: only when the app pushed a mode with `CSI > flags u`.
//!   Sends `CSI code;mods u`, disambiguating ⇧Enter, ⌃/⌥-modified characters, and Esc.
//!   alacritty_terminal keeps a mode stack but has no encoder, so this is built independently
//!   from the spec at <https://sw.kovidgoyal.net/kitty/keyboard-protocol/>.
//!
//! The modifier value sent is shared by xterm and kitty: `1 + (⇧=1 | ⌥=2 | ⌃=4)`. ⌘ (Windows key) is
//! an app shortcut and is not sent to the terminal.
//!
//! Without kitty, ⇧Enter is `ESC CR` (the same sequence Claude Code's `/terminal-setup` configures for
//! Alacritty, i.e. received as a newline); with kitty's DISAMBIGUATE it is `CSI 13;2u`.
//!
//! **The keypad's APP_KEYPAD (DECKPAM) is unsupported**: GPUI's `Keystroke` does not distinguish the
//! keypad from the main keyboard (both are `"1"` / `"enter"`), so there is no way to change only
//! keypad keys to `SS3`. Main-key behavior does not depend on APP_KEYPAD, so nothing changes here.

use alacritty_terminal::term::TermMode;
use gpui::Keystroke;

/// Modifier bits. The value sent is `1 + (bitwise OR of the bits)`.
const SHIFT: u8 = 1;
const ALT: u8 = 2;
const CONTROL: u8 = 4;

const ESC: u8 = 0x1b;

/// Keys that produce no character.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum NamedKey {
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Right,
    Left,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    /// F1〜F12。
    Function(u8),
}

impl NamedKey {
    fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "enter" => Self::Enter,
            "tab" => Self::Tab,
            "backspace" => Self::Backspace,
            "escape" => Self::Escape,
            "up" => Self::Up,
            "down" => Self::Down,
            "right" => Self::Right,
            "left" => Self::Left,
            "home" => Self::Home,
            "end" => Self::End,
            "insert" => Self::Insert,
            "delete" => Self::Delete,
            "pageup" => Self::PageUp,
            "pagedown" => Self::PageDown,
            _ => {
                let number = key.strip_prefix('f')?.parse::<u8>().ok()?;
                if !(1..=12).contains(&number) {
                    return None;
                }
                Self::Function(number)
            }
        })
    }
}

/// The "number + final byte" for named keys. `Letter` uses `CSI 1;<mod>X` (unmodified: `CSI X` / `SS3 X`);
/// `Tilde` uses `CSI N;<mod>~`.
#[derive(Clone, Copy)]
enum Functional {
    Letter(u8),
    Tilde(u8),
}

fn functional(key: NamedKey, kitty: bool) -> Option<Functional> {
    Some(match key {
        NamedKey::Up => Functional::Letter(b'A'),
        NamedKey::Down => Functional::Letter(b'B'),
        NamedKey::Right => Functional::Letter(b'C'),
        NamedKey::Left => Functional::Letter(b'D'),
        NamedKey::Home => Functional::Letter(b'H'),
        NamedKey::End => Functional::Letter(b'F'),
        NamedKey::Insert => Functional::Tilde(2),
        NamedKey::Delete => Functional::Tilde(3),
        NamedKey::PageUp => Functional::Tilde(5),
        NamedKey::PageDown => Functional::Tilde(6),
        NamedKey::Function(1) => Functional::Letter(b'P'),
        NamedKey::Function(2) => Functional::Letter(b'Q'),
        // In kitty, `CSI 1;<mod>R` collides with the cursor-position report, so only F3 uses `13~`.
        NamedKey::Function(3) if kitty => Functional::Tilde(13),
        NamedKey::Function(3) => Functional::Letter(b'R'),
        NamedKey::Function(4) => Functional::Letter(b'S'),
        NamedKey::Function(number) => Functional::Tilde(match number {
            5 => 15,
            6 => 17,
            7 => 18,
            8 => 19,
            9 => 20,
            10 => 21,
            11 => 23,
            _ => 24,
        }),
        NamedKey::Enter | NamedKey::Tab | NamedKey::Backspace | NamedKey::Escape => return None,
    })
}

/// Convert a keystroke to bytes for the PTY. Returns `None` if nothing should be sent (⌘ held or unsupported key).
///
/// `mode` is the terminal mode (checks APP_CURSOR and kitty flags). `repeat` indicates auto-repeat from
/// holding a key down (adds `:2` under kitty's REPORT_EVENT_TYPES).
pub(crate) fn keystroke_to_bytes(
    keystroke: &Keystroke,
    mode: TermMode,
    repeat: bool,
) -> Option<Vec<u8>> {
    let modifiers = keystroke.modifiers;
    if modifiers.platform {
        return None;
    }
    let composed = composed_text(keystroke);
    let mut bits = 0;
    if modifiers.shift {
        bits |= SHIFT;
    }
    // When a symbol is typed with Option / AltGr, that character is the answer (do not send it as a modifier).
    if composed.is_none() {
        if modifiers.alt {
            bits |= ALT;
        }
        if modifiers.control {
            bits |= CONTROL;
        }
    }
    let named = NamedKey::from_key(&keystroke.key);
    let kitty =
        mode.intersects(TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALL_KEYS_AS_ESC);
    if kitty {
        if let Some(bytes) = kitty_bytes(keystroke, named, composed, bits, mode, repeat) {
            return Some(bytes);
        }
    }
    match named {
        Some(key) => Some(legacy_named(key, bits, mode)),
        None => legacy_text(keystroke, composed, bits),
    }
}

/// The character produced when an ASCII symbol is typed on the Option (mac) / AltGr (Windows, arrives as ctrl+alt) layer.
///
/// Some layouts require Option to type a symbol, e.g. ⌥L = `@` on German or ⌥¥ = `\` on JIS.
/// Turning that into Meta (an `ESC` prefix) would make the symbol untypable, so **only when an ASCII symbol is
/// produced** we send the character as is. Non-ASCII results such as ⌥F = `ƒ` are treated as Meta
/// (this is what terminals expect of Option, e.g. readline word movement).
fn composed_text(keystroke: &Keystroke) -> Option<&str> {
    if !keystroke.modifiers.alt {
        return None;
    }
    let text = keystroke.key_char.as_deref()?;
    let mut characters = text.chars();
    let character = characters.next()?;
    if characters.next().is_some() || !character.is_ascii_graphic() {
        return None;
    }
    // A mere uppercase from ⇧ (Alt+Shift+F → "F") is not a composition.
    if keystroke.key.eq_ignore_ascii_case(text) {
        return None;
    }
    Some(text)
}

/// Legacy (xterm) named keys.
fn legacy_named(key: NamedKey, bits: u8, mode: TermMode) -> Vec<u8> {
    let alt = bits & ALT != 0;
    let with_escape = |bytes: &[u8]| {
        let mut out = Vec::with_capacity(bytes.len() + 1);
        if alt {
            out.push(ESC);
        }
        out.extend_from_slice(bytes);
        out
    };
    match key {
        // ⇧Enter is ESC CR (the sequence Claude Code / Codex accept as a newline). ⌥Enter is the same.
        NamedKey::Enter if bits & (SHIFT | ALT) != 0 => vec![ESC, b'\r'],
        NamedKey::Enter => vec![b'\r'],
        NamedKey::Tab if bits & SHIFT != 0 => with_escape(b"\x1b[Z"),
        NamedKey::Tab => with_escape(b"\t"),
        NamedKey::Backspace if bits & CONTROL != 0 => with_escape(&[0x08]),
        NamedKey::Backspace => with_escape(&[0x7f]),
        NamedKey::Escape => with_escape(&[ESC]),
        _ => match functional(key, false) {
            Some(Functional::Letter(letter)) if bits == 0 => {
                // Unmodified: arrows and Home / End use SS3 under APP_CURSOR. F1–F4 always use SS3.
                let cursor_key = !matches!(key, NamedKey::Function(_));
                if !cursor_key || mode.contains(TermMode::APP_CURSOR) {
                    vec![ESC, b'O', letter]
                } else {
                    vec![ESC, b'[', letter]
                }
            }
            Some(Functional::Letter(letter)) => {
                let mut out = format!("\x1b[1;{}", 1 + bits).into_bytes();
                out.push(letter);
                out
            }
            Some(Functional::Tilde(number)) if bits == 0 => format!("\x1b[{number}~").into_bytes(),
            Some(Functional::Tilde(number)) => format!("\x1b[{number};{}~", 1 + bits).into_bytes(),
            None => Vec::new(),
        },
    }
}

/// ⌃ + key → control character (xterm mapping table). Returns `None` if there is no mapping.
fn control_byte(key: &str) -> Option<u8> {
    if key == "space" {
        return Some(0);
    }
    let mut characters = key.chars();
    let character = characters.next()?;
    if characters.next().is_some() {
        return None;
    }
    Some(match character {
        'a'..='z' => character as u8 - b'a' + 1,
        'A'..='Z' => character as u8 - b'A' + 1,
        '@' | '2' | ' ' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '7' | '/' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

/// The source character to send with Meta (an `ESC` prefix). Letters with ⇧ are uppercase.
fn meta_base(keystroke: &Keystroke) -> Option<String> {
    let key = keystroke.key.as_str();
    if key == "space" {
        return Some(" ".to_string());
    }
    let mut characters = key.chars();
    let character = characters.next()?;
    if characters.next().is_some() {
        return None;
    }
    Some(if keystroke.modifiers.shift {
        character.to_uppercase().collect()
    } else {
        character.to_string()
    })
}

/// The final character of a printable key (IME commits go through `EntityInputHandler`). Control characters are not sent.
fn typed_text(keystroke: &Keystroke) -> Option<&str> {
    let text = keystroke.key_char.as_deref()?;
    (!text.is_empty() && !text.chars().any(char::is_control)).then_some(text)
}

/// Legacy (xterm) character keys.
fn legacy_text(keystroke: &Keystroke, composed: Option<&str>, bits: u8) -> Option<Vec<u8>> {
    if let Some(text) = composed {
        return Some(text.as_bytes().to_vec());
    }
    let alt = bits & ALT != 0;
    if bits & CONTROL != 0 {
        let byte = control_byte(&keystroke.key)?;
        return Some(if alt { vec![ESC, byte] } else { vec![byte] });
    }
    if alt {
        let base = meta_base(keystroke)?;
        let mut out = vec![ESC];
        out.extend_from_slice(base.as_bytes());
        return Some(out);
    }
    typed_text(keystroke).map(|text| text.as_bytes().to_vec())
}

/// Build a kitty `CSI` sequence. Omits `number` when it is 1 and no other fields are present (`CSI A`).
fn kitty_sequence(
    number: u32,
    alternate: Option<u32>,
    bits: u8,
    event_type: Option<u8>,
    text: Option<&str>,
    final_byte: u8,
) -> Vec<u8> {
    let mut out = String::from("\x1b[");
    let modifier_field = bits != 0 || event_type.is_some() || text.is_some();
    if number != 1 || alternate.is_some() || modifier_field || final_byte == b'u' {
        out.push_str(&number.to_string());
    }
    if let Some(alternate) = alternate {
        out.push(':');
        out.push_str(&alternate.to_string());
    }
    if modifier_field {
        out.push(';');
        out.push_str(&(1 + bits).to_string());
        if let Some(event_type) = event_type {
            out.push(':');
            out.push_str(&event_type.to_string());
        }
    }
    if let Some(text) = text {
        out.push(';');
        let codepoints: Vec<String> = text
            .chars()
            .map(|character| (character as u32).to_string())
            .collect();
        out.push_str(&codepoints.join(":"));
    }
    let mut bytes = out.into_bytes();
    bytes.push(final_byte);
    bytes
}

/// Encoding under the kitty keyboard protocol. Returns `None` for keys that are fine with the legacy sequence (the caller sends them that way).
fn kitty_bytes(
    keystroke: &Keystroke,
    named: Option<NamedKey>,
    composed: Option<&str>,
    bits: u8,
    mode: TermMode,
    repeat: bool,
) -> Option<Vec<u8>> {
    let report_all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let event_type = (repeat && mode.contains(TermMode::REPORT_EVENT_TYPES)).then_some(2);
    match named {
        Some(key) => {
            // With only DISAMBIGUATE, unmodified Enter / Tab / Backspace and function keys keep the legacy
            // sequence (a spec exception so `reset` can still be typed if the app crashes leaving the mode on). Esc always uses CSI u.
            if !report_all && bits == 0 && key != NamedKey::Escape {
                return None;
            }
            let (number, final_byte) = match key {
                NamedKey::Escape => (27, b'u'),
                NamedKey::Enter => (13, b'u'),
                NamedKey::Tab => (9, b'u'),
                NamedKey::Backspace => (127, b'u'),
                _ => match functional(key, true)? {
                    Functional::Letter(letter) => (1, letter),
                    Functional::Tilde(number) => (u32::from(number), b'~'),
                },
            };
            Some(kitty_sequence(
                number, None, bits, event_type, None, final_byte,
            ))
        }
        None => {
            // With only DISAMBIGUATE, characters without ⌃ / ⌥ (including those with ⇧) are sent as the character itself.
            if !report_all && bits & (CONTROL | ALT) == 0 {
                return None;
            }
            if composed.is_some() && !report_all {
                return None;
            }
            let code = kitty_key_code(&keystroke.key)?;
            // Characters changed by ⇧ (REPORT_ALTERNATE_KEYS). GPUI folds ⇧ for symbols, so only letters.
            let alternate = (bits & SHIFT != 0 && mode.contains(TermMode::REPORT_ALTERNATE_KEYS))
                .then(|| char::from_u32(code))
                .flatten()
                .filter(char::is_ascii_lowercase)
                .map(|character| character.to_ascii_uppercase() as u32);
            // The character of a character-producing key (meaningful only with REPORT_ASSOCIATED_TEXT / REPORT_ALL).
            let text = (report_all && mode.contains(TermMode::REPORT_ASSOCIATED_TEXT))
                .then(|| composed.or_else(|| typed_text(keystroke)))
                .flatten()
                .filter(|_| bits & (CONTROL | ALT) == 0);
            Some(kitty_sequence(
                code, alternate, bits, event_type, text, b'u',
            ))
        }
    }
}

/// kitty key number = Unicode of the character with ⇧ removed (letters are lowercase).
fn kitty_key_code(key: &str) -> Option<u32> {
    if key == "space" {
        return Some(' ' as u32);
    }
    let mut characters = key.chars();
    let character = characters.next()?;
    if characters.next().is_some() {
        return None;
    }
    Some(character.to_ascii_lowercase() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a notation like `"shift-enter"` together with the actual final character received (key_char).
    fn key(source: &str, key_char: Option<&str>) -> Keystroke {
        let mut keystroke = Keystroke::parse_with_os(source, gpui::OperatingSystem::Linux)
            .expect("key notation");
        keystroke.key_char = key_char.map(str::to_string);
        keystroke
    }

    fn send(source: &str, key_char: Option<&str>, mode: TermMode) -> Vec<u8> {
        keystroke_to_bytes(&key(source, key_char), mode, false).unwrap_or_default()
    }

    fn legacy(source: &str, key_char: Option<&str>) -> Vec<u8> {
        send(source, key_char, TermMode::default())
    }

    fn kitty(source: &str, key_char: Option<&str>) -> Vec<u8> {
        send(
            source,
            key_char,
            TermMode::default() | TermMode::DISAMBIGUATE_ESC_CODES,
        )
    }

    #[test]
    fn shift_enter_inserts_a_newline_for_agent_clis() {
        // Enter is CR as before (IME tests assume this too).
        assert_eq!(legacy("enter", None), b"\r");
        // Without kitty: ⇧Enter = ESC CR (the same sequence as Claude Code's /terminal-setup).
        assert_eq!(legacy("shift-enter", None), b"\x1b\r");
        assert_eq!(legacy("alt-enter", None), b"\x1b\r");
        assert_eq!(legacy("ctrl-enter", None), b"\r");
        // With kitty's DISAMBIGUATE: ⇧Enter = CSI 13;2u, plain Enter remains CR.
        assert_eq!(kitty("shift-enter", None), b"\x1b[13;2u");
        assert_eq!(kitty("enter", None), b"\r");
    }

    #[test]
    fn kitty_disambiguates_escape_and_modified_text_keys() {
        assert_eq!(kitty("escape", None), b"\x1b[27u");
        assert_eq!(kitty("ctrl-c", None), b"\x1b[99;5u");
        assert_eq!(kitty("alt-a", Some("å")), b"\x1b[97;3u");
        assert_eq!(kitty("ctrl-shift-a", None), b"\x1b[97;6u");
        assert_eq!(kitty("shift-tab", None), b"\x1b[9;2u");
        assert_eq!(kitty("alt-backspace", None), b"\x1b[127;3u");
        // Characters with no modifier, or only ⇧, are sent as the character itself.
        assert_eq!(kitty("a", Some("a")), b"a");
        assert_eq!(kitty("shift-a", Some("A")), b"A");
        assert_eq!(kitty("tab", None), b"\t");
        assert_eq!(kitty("backspace", None), b"\x7f");
        // Function keys: unmodified use the legacy sequence; modified use CSI 1;<mod>X (F3 uses 13~).
        assert_eq!(kitty("up", None), b"\x1b[A");
        assert_eq!(kitty("ctrl-up", None), b"\x1b[1;5A");
        assert_eq!(kitty("shift-f3", None), b"\x1b[13;2~");
        // ⌘ is not sent.
        assert!(keystroke_to_bytes(&key("cmd-c", None), TermMode::default(), false).is_none());
    }

    #[test]
    fn kitty_report_all_keys_and_optional_fields() {
        let all = TermMode::default()
            | TermMode::DISAMBIGUATE_ESC_CODES
            | TermMode::REPORT_ALL_KEYS_AS_ESC;
        assert_eq!(send("a", Some("a"), all), b"\x1b[97u");
        assert_eq!(send("enter", None, all), b"\x1b[13u");
        assert_eq!(send("up", None, all), b"\x1b[A");
        // Characters changed by ⇧ (REPORT_ALTERNATE_KEYS).
        assert_eq!(
            send("shift-a", Some("A"), all | TermMode::REPORT_ALTERNATE_KEYS),
            b"\x1b[97:65;2u"
        );
        // Characters (REPORT_ASSOCIATED_TEXT). The modifier field is explicitly 1.
        assert_eq!(
            send("a", Some("a"), all | TermMode::REPORT_ASSOCIATED_TEXT),
            b"\x1b[97;1;97u"
        );
        // Auto-repeat from holding the key (REPORT_EVENT_TYPES).
        let repeat = keystroke_to_bytes(
            &key("ctrl-a", None),
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES,
            true,
        );
        assert_eq!(repeat.as_deref(), Some(&b"\x1b[97;5:2u"[..]));
    }

    #[test]
    fn alt_sends_escape_prefix_unless_the_layout_composed_a_symbol() {
        assert_eq!(legacy("alt-f", Some("ƒ")), b"\x1bf");
        assert_eq!(legacy("alt-shift-f", Some("Ï")), b"\x1bF");
        assert_eq!(legacy("alt-.", Some("≥")), b"\x1b.");
        assert_eq!(legacy("alt-space", Some("\u{a0}")), b"\x1b ");
        assert_eq!(legacy("alt-backspace", None), b"\x1b\x7f");
        // ⌥L = @ on German and ⌥¥ = \ on JIS are sent as symbols (not as Meta).
        assert_eq!(legacy("alt-l", Some("@")), b"@");
        assert_eq!(legacy("alt-¥", Some("\\")), b"\\");
        // The same applies to Windows AltGr (arrives as ctrl+alt).
        assert_eq!(legacy("ctrl-alt-q", Some("@")), b"@");
    }

    #[test]
    fn modified_cursor_and_editing_keys_use_xterm_parameters() {
        assert_eq!(legacy("shift-up", None), b"\x1b[1;2A");
        assert_eq!(legacy("ctrl-left", None), b"\x1b[1;5D");
        assert_eq!(legacy("alt-right", None), b"\x1b[1;3C");
        assert_eq!(legacy("ctrl-shift-end", None), b"\x1b[1;6F");
        assert_eq!(legacy("home", None), b"\x1b[H");
        assert_eq!(legacy("shift-delete", None), b"\x1b[3;2~");
        assert_eq!(legacy("ctrl-pageup", None), b"\x1b[5;5~");
        assert_eq!(legacy("pagedown", None), b"\x1b[6~");
        assert_eq!(legacy("insert", None), b"\x1b[2~");
        assert_eq!(legacy("shift-tab", None), b"\x1b[Z");
        // APP_CURSOR: only unmodified keys use SS3; modified keys stay as CSI.
        let app_cursor = TermMode::default() | TermMode::APP_CURSOR;
        assert_eq!(send("up", None, app_cursor), b"\x1bOA");
        assert_eq!(send("end", None, app_cursor), b"\x1bOF");
        assert_eq!(send("ctrl-up", None, app_cursor), b"\x1b[1;5A");
    }

    #[test]
    fn function_keys() {
        assert_eq!(legacy("f1", None), b"\x1bOP");
        assert_eq!(legacy("f4", None), b"\x1bOS");
        assert_eq!(legacy("f5", None), b"\x1b[15~");
        assert_eq!(legacy("f12", None), b"\x1b[24~");
        assert_eq!(legacy("shift-f1", None), b"\x1b[1;2P");
        assert_eq!(legacy("ctrl-f5", None), b"\x1b[15;5~");
        assert!(legacy("f13", None).is_empty());
    }

    #[test]
    fn control_characters() {
        assert_eq!(legacy("ctrl-a", None), [0x01]);
        assert_eq!(legacy("ctrl-shift-a", None), [0x01]);
        assert_eq!(legacy("ctrl-[", None), [0x1b]);
        assert_eq!(legacy("ctrl-space", None), [0x00]);
        assert_eq!(legacy("ctrl-/", None), [0x1f]);
        assert_eq!(legacy("ctrl-\\", None), [0x1c]);
        assert_eq!(legacy("ctrl-alt-a", None), [0x1b, 0x01]);
        assert_eq!(legacy("ctrl-backspace", None), [0x08]);
        assert_eq!(legacy("escape", None), [0x1b]);
        // Printable keys send the final character as is.
        assert_eq!(legacy("a", Some("a")), b"a");
        assert_eq!(legacy("shift-a", Some("A")), b"A");
        assert_eq!(legacy("space", Some(" ")), b" ");
    }
}
