//! The single Git invocation path and its error surface.

use anyhow::Result;
use host::{CommandOutput, CommandSpec, Host};
use std::path::Path;
use std::sync::atomic::AtomicBool;

pub(crate) use git_core::command::{command_args as git_command_args, GitTrigger};
pub(crate) use git_core::status::repository_root as git_repo_root_on;

fn run_git_as<I, S>(
    host: &dyn Host,
    dir: &Path,
    trigger: GitTrigger,
    args: I,
    env: &[(&str, &str)],
) -> Result<CommandOutput>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut spec = CommandSpec::new("git", dir).args(git_command_args(trigger, args));
    for (key, value) in env {
        spec.env.insert((*key).to_string(), (*value).to_string());
    }
    host.run_command(&spec)
}

/// Git run by mycoder itself ([`GitTrigger::Automatic`]; hooks don't run).
pub(crate) fn run_git<I, S>(host: &dyn Host, dir: &Path, args: I) -> Result<CommandOutput>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    run_git_as(host, dir, GitTrigger::Automatic, args, &[])
}

/// Cancellable version of [`run_git`] (for loading change reviews. [`Host::run_command_cancellable`]).
/// `Ok(None)` if `cancel` is set. Only for read-only (`--no-optional-locks`) git commands.
pub(crate) fn run_git_cancellable<I, S>(
    host: &dyn Host,
    dir: &Path,
    args: I,
    cancel: &AtomicBool,
) -> Result<Option<CommandOutput>>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let spec = CommandSpec::new("git", dir).args(git_command_args(GitTrigger::Automatic, args));
    host.run_command_cancellable(&spec, cancel)
}

/// Commits / pushes explicitly triggered by the user ([`GitTrigger::UserAction`]; hooks run).
pub(crate) fn run_git_user_action<I, S>(
    host: &dyn Host,
    dir: &Path,
    args: I,
) -> Result<CommandOutput>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    run_git_as(host, dir, GitTrigger::UserAction, args, &[])
}

/// Version of [`run_git`] with env vars. Used for git commands that touch the network (fetch, etc.) to
/// set `GIT_TERMINAL_PROMPT=0` (prevents hanging forever on credential prompts).
pub(crate) fn run_git_with_env<I, S>(
    host: &dyn Host,
    dir: &Path,
    args: I,
    env: &[(&str, &str)],
) -> Result<CommandOutput>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    run_git_as(host, dir, GitTrigger::Automatic, args, env)
}

// ── Basic git operations (stage / commit / push / pull / branch creation & deletion) ──
// All are `git` CLI wrappers. On failure, return stderr (or stdout if empty) as a human-readable message.

/// Human-readable message for a failed git command (stderr first, stdout if empty; a commit's
/// "nothing to commit", etc. goes to stdout, so handle both).
pub(crate) fn git_fail_message(output: &CommandOutput) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_string();
    }
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Error carrying the output of a failed git / gh command ([`git_fail_message`]). The headline (e.g., "commit failed")
/// is layered with `context`, so `{error:#}` remains "headline: output" as before.
/// The UI uses [`failure_output`] to extract just the output and append it to its own headline
/// (this crate doesn't know i18n). For a commit blocked by a hook, the hook's output goes here.
#[derive(Debug)]
pub struct CommandFailed {
    pub output: String,
}

impl std::fmt::Display for CommandFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.output)
    }
}

impl std::error::Error for CommandFailed {}

/// If unsuccessful, wrap the output in [`CommandFailed`] and layer the headline into an error.
pub(crate) fn ensure_command_success(output: &CommandOutput, headline: &str) -> Result<()> {
    if output.success() {
        return Ok(());
    }
    Err(anyhow::Error::new(CommandFailed {
        output: git_fail_message(output),
    })
    .context(headline.to_string()))
}

/// The "reason" part of an error (appended to the UI headline): the output if git / gh failed,
/// or the whole error chain (`{error:#}`) if the process couldn't start, etc.
pub fn failure_output(error: &anyhow::Error) -> String {
    match error.downcast_ref::<CommandFailed>() {
        Some(failed) => failed.output.clone(),
        None => format!("{error:#}"),
    }
}

#[cfg(test)]
mod tests;
