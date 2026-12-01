//! Mouse reporting (when an app enables it with `CSI ? 1000 / 1002 / 1003 h` — vim, tmux, TUIs).
//!
//! Reporting granularity (which events to send):
//! - MOUSE_REPORT_CLICK (1000): press, release, wheel
//! - MOUSE_DRAG (1002): the above plus motion while a button is held
//! - MOUSE_MOTION (1003): the above plus motion with no button held
//!
//! Encoding: SGR (1006, `CSI < b ; x ; y M`, or `m` on release) if enabled, UTF-8 (1005) encodes
//! coordinates as UTF-8 characters, otherwise X10 format (`CSI M` + 3 bytes, coordinates up to 223).
//! Button values: left 0 / middle 1 / right 2 / release 3 (X10 and UTF-8 only) / wheel up 64,
//! down 65; motion adds +32; modifiers are ⇧ 4 / ⌥ 8 / ⌃ 16. Coordinates are 1-based.
//!
//! While ⇧ is held, events are not reported and normal terminal selection applies (as in most
//! terminals).

use alacritty_terminal::term::TermMode;
use gpui::Modifiers;

/// Buttons to report.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ReportButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
    /// Motion with no button held (MOUSE_MOTION).
    NoButton,
}

impl ReportButton {
    fn code(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
            Self::NoButton => 3,
            Self::WheelUp => 64,
            Self::WheelDown => 65,
        }
    }

    pub(crate) fn from_gpui(button: gpui::MouseButton) -> Option<Self> {
        match button {
            gpui::MouseButton::Left => Some(Self::Left),
            gpui::MouseButton::Middle => Some(Self::Middle),
            gpui::MouseButton::Right => Some(Self::Right),
            gpui::MouseButton::Navigate(_) => None,
        }
    }
}

/// Action to report.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ReportAction {
    Press,
    Release,
    Motion,
}

/// Whether the app wants mouse reporting (while ⇧ is held, terminal selection takes priority and
/// nothing is reported).
pub(crate) fn wants_report(mode: TermMode, modifiers: Modifiers) -> bool {
    mode.intersects(TermMode::MOUSE_MODE) && !modifiers.shift
}

/// Whether to report this motion (always for 1003, only while a button is held for 1002).
pub(crate) fn wants_motion(mode: TermMode, button_held: bool) -> bool {
    mode.contains(TermMode::MOUSE_MOTION) || (button_held && mode.contains(TermMode::MOUSE_DRAG))
}

/// The bytes for one report. `column` / `line` are 0-based display coordinates. Returns `None`
/// (sends nothing) if the coordinates cannot be represented in X10 format (over 223).
pub(crate) fn encode(
    button: ReportButton,
    action: ReportAction,
    column: usize,
    line: usize,
    modifiers: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let mut code = button.code();
    if action == ReportAction::Motion {
        code += 32;
    }
    if modifiers.shift {
        code += 4;
    }
    if modifiers.alt {
        code += 8;
    }
    if modifiers.control {
        code += 16;
    }
    let (x, y) = (column + 1, line + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let final_byte = if action == ReportAction::Release {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{x};{y}{final_byte}").into_bytes());
    }
    // X10 / UTF-8 do not carry which button was released (3 = released).
    if action == ReportAction::Release {
        code = (code & !0b11) | 3;
    }
    let mut bytes = b"\x1b[M".to_vec();
    bytes.push(32 + code);
    if mode.contains(TermMode::UTF8_MOUSE) {
        for value in [x, y] {
            // Limit to what fits in two UTF-8 bytes (as promised by 1005).
            let encoded = u32::try_from(32 + value)
                .ok()
                .filter(|code| *code <= 0x7ff)?;
            let character = char::from_u32(encoded)?;
            let mut buffer = [0; 4];
            bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
        }
    } else {
        for value in [x, y] {
            bytes.push(u8::try_from(32 + value).ok()?);
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modifiers(shift: bool, alt: bool, control: bool) -> Modifiers {
        Modifiers {
            shift,
            alt,
            control,
            ..Modifiers::default()
        }
    }

    const NONE: Modifiers = Modifiers {
        control: false,
        alt: false,
        shift: false,
        platform: false,
        function: false,
    };

    fn sgr() -> TermMode {
        TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE
    }

    #[test]
    fn sgr_reports_press_release_motion_and_wheel() {
        let press = encode(ReportButton::Left, ReportAction::Press, 4, 2, NONE, sgr());
        assert_eq!(press.as_deref(), Some(&b"\x1b[<0;5;3M"[..]));
        // On release the button is the same and the terminator is `m`.
        let release = encode(ReportButton::Left, ReportAction::Release, 4, 2, NONE, sgr());
        assert_eq!(release.as_deref(), Some(&b"\x1b[<0;5;3m"[..]));
        let drag = encode(ReportButton::Left, ReportAction::Motion, 5, 2, NONE, sgr());
        assert_eq!(drag.as_deref(), Some(&b"\x1b[<32;6;3M"[..]));
        let hover = encode(
            ReportButton::NoButton,
            ReportAction::Motion,
            0,
            0,
            NONE,
            sgr(),
        );
        assert_eq!(hover.as_deref(), Some(&b"\x1b[<35;1;1M"[..]));
        let wheel = encode(
            ReportButton::WheelDown,
            ReportAction::Press,
            0,
            9,
            NONE,
            sgr(),
        );
        assert_eq!(wheel.as_deref(), Some(&b"\x1b[<65;1;10M"[..]));
        // Modifiers: ⌥ 8 + ⌃ 16.
        let right = encode(
            ReportButton::Right,
            ReportAction::Press,
            0,
            0,
            modifiers(false, true, true),
            sgr(),
        );
        assert_eq!(right.as_deref(), Some(&b"\x1b[<26;1;1M"[..]));
        // With SGR, large coordinates pass through unchanged.
        let far = encode(ReportButton::Left, ReportAction::Press, 299, 0, NONE, sgr());
        assert_eq!(far.as_deref(), Some(&b"\x1b[<0;300;1M"[..]));
    }

    #[test]
    fn x10_and_utf8_encodings() {
        let mode = TermMode::MOUSE_REPORT_CLICK;
        let press = encode(ReportButton::Left, ReportAction::Press, 0, 0, NONE, mode);
        assert_eq!(press.as_deref(), Some(&[0x1b, b'[', b'M', 32, 33, 33][..]));
        // On release the button becomes 3.
        let release = encode(ReportButton::Right, ReportAction::Release, 1, 1, NONE, mode);
        assert_eq!(
            release.as_deref(),
            Some(&[0x1b, b'[', b'M', 35, 34, 34][..])
        );
        // X10 cannot represent columns beyond 223 (nothing is sent).
        assert!(encode(ReportButton::Left, ReportAction::Press, 223, 0, NONE, mode).is_none());
        // With UTF-8 (1005), coordinates can be sent as UTF-8 characters.
        let utf8 = encode(
            ReportButton::Left,
            ReportAction::Press,
            299,
            0,
            NONE,
            mode | TermMode::UTF8_MOUSE,
        )
        .unwrap_or_default();
        assert_eq!(&utf8[..4], &[0x1b, b'[', b'M', 32]);
        assert_eq!(String::from_utf8_lossy(&utf8[4..]), "\u{14c}!");
    }

    #[test]
    fn shift_keeps_the_local_selection() {
        let mode = sgr();
        assert!(wants_report(mode, NONE));
        assert!(!wants_report(mode, modifiers(true, false, false)));
        assert!(!wants_report(TermMode::default(), NONE));
        // 1002 reports only motion with a button held; 1003 reports all motion.
        let drag = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
        assert!(wants_motion(drag, true));
        assert!(!wants_motion(drag, false));
        assert!(wants_motion(TermMode::MOUSE_MOTION, false));
        assert!(!wants_motion(sgr(), true));
    }
}
