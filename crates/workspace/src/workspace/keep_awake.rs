//! Keep the computer awake while agents are working (O13, B17 Keep computer awake).
//!
//! When idle sleep kicks in, a working agent stops in place and its API
//! connection drops, interrupting the turn. That's the biggest hazard when running jobs overnight, so with the
//! `keep_awake` setting (default `"working"`), hold the OS "keep awake" assertion **only while at least one Working thread exists in any window**,
//! release it when the count reaches zero.
//!
//! - Only idle sleep is prevented; the screen still turns off normally. Manual sleep
//!   (the Sleep menu item) and sleep on closing a laptop lid are not prevented (can't be).
//! - Blocked threads (waiting for approval or an answer) aren't counted — don't stay awake while waiting for a human.
//! - Also hold on battery. It's released when work ends, so the hold is bounded by turn length (a phone-controlled
//!   host isn't held while on battery because its hold has **no end** — JOURNAL 2026-09-13).
//! - macOS `caffeinate` (former) and Windows `SetThreadExecutionState` (former) were removed when this became
//!   Linux-only. Linux still isn't wired to a keep-awake mechanism (D-Bus inhibitor) =
//!   it does nothing (the settings row is hidden too). The counting machinery remains for future implementations.
//!
//! Recount whenever the thread state registry (`RunningRegistry`) or settings change (same path as the Dock badge).

use crate::workspace::*;
use agent_panel::{RunningRegistry, ThreadActivity};
use settings_core::KeepAwake;

/// Whether this OS has a keep-awake mechanism (do nothing on OSes that don't).
/// False on Linux because it isn't wired to the D-Bus inhibitor yet.
pub(crate) const KEEP_AWAKE_SUPPORTED: bool = false;

/// Whether to stay awake: setting is "while working" and at least one thread is Working.
pub(crate) fn wants_wake_lock(mode: KeepAwake, working_threads: usize) -> bool {
    mode == KeepAwake::WhileWorking && working_threads > 0
}

/// Number of Working threads across all windows. Blocked, completed, and idle threads aren't counted.
fn working_threads(cx: &App) -> usize {
    cx.try_global::<RunningRegistry>()
        .map(|registry| {
            registry
                .0
                .values()
                .flatten()
                .filter(|row| row.2 == ThreadActivity::Working)
                .count()
        })
        .unwrap_or(0)
}

/// An OS keep-awake hold. Dropping it releases it.
trait WakeLock {
    /// Whether it's still effective (false if the child process was killed externally).
    fn is_held(&mut self) -> bool;
}

/// The keep-awake hold currently held.
#[derive(Default)]
struct KeepAwakeState {
    lock: Option<Box<dyn WakeLock>>,
    /// A failed attempt to acquire a hold. Don't retry while work continues (to avoid logging the same failure on every
    /// registry change). Forget it when the Working count hits zero and try again on the next job.
    failed: bool,
}

impl gpui::Global for KeepAwakeState {}

impl KeepAwakeState {
    /// Acquire or release to match the desired state. `acquire` performs the hold (tests pass a fake).
    fn apply(&mut self, wanted: bool, acquire: impl FnOnce() -> anyhow::Result<Box<dyn WakeLock>>) {
        // If stopped externally (e.g., the child process died), treat it as not held.
        if self.lock.as_mut().is_some_and(|lock| !lock.is_held()) {
            self.lock = None;
        }
        if !wanted {
            // Release on drop.
            self.lock = None;
            self.failed = false;
            return;
        }
        if self.lock.is_some() || self.failed {
            return;
        }
        match acquire() {
            Ok(lock) => self.lock = Some(lock),
            Err(error) => {
                eprintln!("Could not prevent sleep (giving up for this job): {error:#}");
                self.failed = true;
            }
        }
    }
}

/// Recheck the Working thread count and settings, then switch the hold on or off.
pub(crate) fn refresh_keep_awake(cx: &mut App) {
    if !KEEP_AWAKE_SUPPORTED {
        return;
    }
    // Read just this one setting instead of cloning all settings (the registry changes on every turn event).
    let mode = cx
        .try_global::<settings::SettingsGlobal>()
        .map(|global| global.settings().keep_awake_mode())
        .unwrap_or(KeepAwake::WhileWorking);
    let wanted = wants_wake_lock(mode, working_threads(cx));
    cx.default_global::<KeepAwakeState>()
        .apply(wanted, acquire_wake_lock);
}

/// Wire it up once at startup (called from main): recount whenever the registry or settings change.
pub fn install_keep_awake(cx: &mut App) {
    cx.observe_global::<RunningRegistry>(refresh_keep_awake)
        .detach();
    cx.observe_global::<settings::SettingsGlobal>(refresh_keep_awake)
        .detach();
}

/// This OS has no keep-awake mechanism (never called because `KEEP_AWAKE_SUPPORTED` is false).
fn acquire_wake_lock() -> anyhow::Result<Box<dyn WakeLock>> {
    anyhow::bail!("This OS has no way to prevent sleep")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    /// Fake that counts acquisitions and releases. Setting `alive` to false simulates "killed externally".
    #[derive(Default, Clone)]
    struct Counts {
        acquired: Rc<Cell<usize>>,
        released: Rc<Cell<usize>>,
        alive: Rc<Cell<bool>>,
    }

    struct FakeLock(Counts);

    impl WakeLock for FakeLock {
        fn is_held(&mut self) -> bool {
            self.0.alive.get()
        }
    }

    impl Drop for FakeLock {
        fn drop(&mut self) {
            self.0.released.set(self.0.released.get() + 1);
        }
    }

    fn acquire(counts: &Counts) -> impl FnOnce() -> anyhow::Result<Box<dyn WakeLock>> + '_ {
        move || {
            counts.acquired.set(counts.acquired.get() + 1);
            counts.alive.set(true);
            Ok(Box::new(FakeLock(counts.clone())) as Box<dyn WakeLock>)
        }
    }

    #[test]
    fn only_working_threads_keep_the_computer_awake() {
        assert!(wants_wake_lock(KeepAwake::WhileWorking, 1));
        assert!(!wants_wake_lock(KeepAwake::WhileWorking, 0));
        assert!(
            !wants_wake_lock(KeepAwake::Off, 3),
            "off never prevents sleep, even while working"
        );
    }

    #[test]
    fn the_lock_is_taken_once_and_released_when_work_stops() {
        let counts = Counts::default();
        let mut state = KeepAwakeState::default();
        state.apply(true, acquire(&counts));
        state.apply(true, acquire(&counts));
        state.apply(true, acquire(&counts));
        assert_eq!(
            counts.acquired.get(),
            1,
            "don't reacquire while work continues"
        );
        assert_eq!(counts.released.get(), 0);

        state.apply(false, acquire(&counts));
        assert_eq!(
            counts.released.get(),
            1,
            "release when the Working count reaches zero"
        );
        state.apply(false, acquire(&counts));
        assert_eq!(counts.released.get(), 1, "do nothing after releasing");

        state.apply(true, acquire(&counts));
        assert_eq!(counts.acquired.get(), 2, "acquire again on the next job");
    }

    #[test]
    fn a_lock_killed_from_outside_is_taken_again() {
        let counts = Counts::default();
        let mut state = KeepAwakeState::default();
        state.apply(true, acquire(&counts));
        counts.alive.set(false);
        state.apply(true, acquire(&counts));
        assert_eq!(counts.acquired.get(), 2, "reacquire if stopped externally");
        assert_eq!(counts.released.get(), 1, "clean up a dead hold");
    }

    #[test]
    fn a_failure_is_not_retried_until_the_next_piece_of_work() {
        let attempts = Cell::new(0);
        let failing = || {
            attempts.set(attempts.get() + 1);
            Err(anyhow::anyhow!("no caffeinate"))
        };
        let mut state = KeepAwakeState::default();
        state.apply(true, failing);
        state.apply(true, || {
            attempts.set(attempts.get() + 1);
            Err(anyhow::anyhow!("no caffeinate"))
        });
        assert_eq!(
            attempts.get(),
            1,
            "don't repeat the same failure during the same job"
        );
        state.apply(false, || unreachable!("don't acquire when releasing"));
        let counts = Counts::default();
        state.apply(true, acquire(&counts));
        assert_eq!(counts.acquired.get(), 1, "try again after work ends once");
    }
}
