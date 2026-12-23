//! The only place that builds and runs Git commands.
//!
//! Every caller goes through [`run`] / [`run_user_action`] so the hardening flags
//! (repo-local `fsmonitor`, hooks, `ext::` transports) are applied consistently and so
//! read jobs can be cancelled through [`host::Host::run_command_cancellable`].

use anyhow::{ensure, Context as _, Result};
use host::{CommandOutput, CommandSpec, Host, LiveOutput, UserCommandOutput};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether hooks may run. Mirrors the distinction the workspace already documents:
/// state reads never run repo hooks; an explicit commit / push does, exactly like a
/// terminal `git commit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitTrigger {
    /// Reads and housekeeping by the app itself.
    Automatic,
    /// Explicit commit / push / pull from a button or keybinding.
    UserAction,
}

/// Full argument list passed to `git` (hardening `-c` options first, then the
/// subcommand). Git-level options must precede the subcommand.
pub fn command_args<I, S>(trigger: GitTrigger, args: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut command = vec!["-c".to_string(), "core.fsmonitor=false".to_string()];
    if trigger == GitTrigger::Automatic {
        command.extend(["-c".to_string(), "core.hooksPath=/dev/null".to_string()]);
    }
    command.extend(["-c".to_string(), "protocol.ext.allow=never".to_string()]);
    command.extend(args.into_iter().map(Into::into));
    command
}

fn spec(dir: &Path, trigger: GitTrigger, args: &[&str], env: &[(&str, &str)]) -> CommandSpec {
    let mut spec = CommandSpec::new("git", dir)
        .args(command_args(trigger, args.iter().copied()))
        // The app never wants an interactive editor: rebase -i overrides the
        // sequence editor explicitly, and everything else must not block on one.
        .envs([("GIT_EDITOR", "true")]);
    for (key, value) in env {
        spec = spec.envs([(*key, *value)]);
    }
    spec
}

fn run_with(
    host: &dyn Host,
    dir: &Path,
    trigger: GitTrigger,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<CommandOutput> {
    host.run_command(&spec(dir, trigger, args, env))
        .with_context(|| format!("git {}", args.join(" ")))
}

/// Run a read / housekeeping Git command (hooks disabled).
pub fn run(host: &dyn Host, dir: &Path, args: &[&str]) -> Result<CommandOutput> {
    run_with(host, dir, GitTrigger::Automatic, args, &[])
}

/// Run a Git command that carries out an explicit user action (hooks enabled).
pub fn run_user_action(host: &dyn Host, dir: &Path, args: &[&str]) -> Result<CommandOutput> {
    run_with(host, dir, GitTrigger::UserAction, args, &[])
}

/// Run a command that touches the network without ever waiting on a credential
/// prompt (the UI would otherwise hang forever).
pub fn run_network(host: &dyn Host, dir: &Path, args: &[&str]) -> Result<CommandOutput> {
    run_with(
        host,
        dir,
        GitTrigger::UserAction,
        args,
        &[("GIT_TERMINAL_PROMPT", "0")],
    )
}

/// Cancellable read. Returns `Ok(None)` when `cancel` was set before or during the
/// command (only for read-only commands: callers add `--no-optional-locks`).
pub fn run_cancellable(
    host: &dyn Host,
    dir: &Path,
    args: &[&str],
    cancel: &AtomicBool,
) -> Result<Option<CommandOutput>> {
    if cancel.load(Ordering::Acquire) {
        return Ok(None);
    }
    let spec = spec(dir, GitTrigger::Automatic, args, &[]);
    host.run_command_cancellable(&spec, cancel)
        .with_context(|| format!("git {}", args.join(" ")))
}

/// Run a network Git command while its stderr/stdout tail is readable through
/// `live` (progress lines for the UI). Cancellable, user-action semantics
/// (hooks run, no credential prompt).
pub fn run_streaming(
    host: &dyn Host,
    dir: &Path,
    args: &[&str],
    cancel: &AtomicBool,
    live: &LiveOutput,
) -> Result<UserCommandOutput> {
    let spec = spec(
        dir,
        GitTrigger::UserAction,
        args,
        &[("GIT_TERMINAL_PROMPT", "0")],
    );
    host.run_user_command(&spec, cancel, 64 * 1024, live)
        .with_context(|| format!("git {}", args.join(" ")))
}

/// Require a zero exit code, keeping Git's own stderr as the error message.
pub fn ensure_success(output: &CommandOutput, context: &str) -> Result<()> {
    ensure!(
        output.success(),
        "{context}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

/// stdout as lossy UTF-8 (Git paths can be arbitrary bytes; the UI works on paths
/// through `PathBuf` from the raw bytes elsewhere, but log / branch text is UTF-8).
pub fn stdout_text(output: &CommandOutput) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}
