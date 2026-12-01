//! Playing notification sounds (done / waiting for input).
//!
//! This was designed assuming the wav files in `assets/sounds/` would be **embedded into the
//! binary** (rather than passing a file path to macOS `afplay`). With the Linux-only switch the
//! playback mechanism is not wired up, so nothing plays for now.
//! The embedded sounds and settings (`sound_done` / `sound_waiting` / `sound_volume`) are kept,
//! so once a playback mechanism (a pure-Rust crate such as `rodio`) is connected, [`play`] can be
//! expanded to play them again.

/// When to play a sound. This determines the bundled wav and the settings key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// A turn finished (single chime, `sound_done`).
    Done,
    /// Stopped at an approval or question (two-note call, `sound_waiting`).
    Waiting,
}

/// Play according to the settings. `choice` is `settings.sound_done` / `sound_waiting`:
/// the bundled voice (`SOUND_VOICES`), `"system"` (OS sound), `"off"`, or an arbitrary file path.
/// `volume_percent` is `settings.sound_volume` (0–100; 0 means do not play).
///
/// Linux does not have a playback mechanism wired up yet, so this does nothing (the options in
/// the settings UI are still live).
pub fn play(cue: Cue, choice: &str, volume_percent: u64) {
    let _ = (cue, choice, volume_percent);
}
