//! child_process — The single entry point for creating child-process `Command`s.
//!
//! This module used to add `CREATE_NO_WINDOW` here so Windows' GUI subsystem would not show a child console window
//! (WINDOWS-PORT.md). Going Linux-only removed that need; now it just returns the same thing as
//! `std::process::Command::new`.
//! Keeping one entry point preserves a common policy for launching child processes
//! (a place to consolidate future shared behavior).

use std::ffi::OsStr;
use std::process::Command;

/// Create a `Command` for a child process.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_keeps_the_program_and_arguments() {
        let mut built = command("git");
        built.args(["status", "--porcelain"]);
        assert_eq!(built.get_program(), "git");
        let args: Vec<_> = built.get_args().collect();
        assert_eq!(args, ["status", "--porcelain"]);
    }

    #[test]
    fn command_runs_like_std_command() {
        let output = command("sh")
            .args(["-c", "printf mycoder"])
            .output()
            .expect("sh can be started");
        assert_eq!(output.stdout, b"mycoder");
    }
}
