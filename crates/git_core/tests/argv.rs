//! Pins the exact argv / flags of the Git invocations the domain layer runs.
//!
//! The project crate delegates these operations to `git_core`; these tests are
//! the proof that the delegated command is the same one (same subcommand, same
//! flags, same hardening prefix, same trigger for hooks).

use anyhow::Result;
use git_core::command::{command_args, GitTrigger};
use git_core::ops;
use host::{
    CommandOutput, CommandSpec, FileContent, FileRevision, Host, HostEntry, HostMetadata,
    HostProcess, TerminalLaunch, TextSearchHit, TextSearchSpec, WriteCondition,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Records every command the domain layer runs and succeeds it.
#[derive(Default)]
struct Recorder {
    commands: Mutex<Vec<CommandSpec>>,
    /// Scripted results, consumed one per command; success when empty.
    outputs: Mutex<VecDeque<CommandOutput>>,
}

impl Recorder {
    fn take(&self) -> Vec<CommandSpec> {
        std::mem::take(&mut *self.commands.lock().unwrap())
    }

    fn queue(&self, output: CommandOutput) {
        self.outputs.lock().unwrap().push_back(output);
    }
}

fn output(status: i32, stdout: &[u8], stderr: &[u8]) -> CommandOutput {
    CommandOutput {
        status_code: Some(status),
        stdout: stdout.to_vec(),
        stderr: stderr.to_vec(),
    }
}

impl Host for Recorder {
    fn id(&self) -> &str {
        "recorder"
    }

    fn display_name(&self) -> &str {
        "Recorder"
    }

    fn host_for_project(&self, _path: &Path) -> Result<Arc<dyn Host>> {
        unimplemented!("the recorder never opens another project")
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        Ok(path.to_path_buf())
    }

    fn metadata(&self, _path: &Path) -> Result<HostMetadata> {
        unimplemented!("the recorder never reads the filesystem")
    }

    fn read_dir(&self, _path: &Path) -> Result<Vec<HostEntry>> {
        unimplemented!("the recorder never reads the filesystem")
    }

    fn read_file(&self, _path: &Path) -> Result<FileContent> {
        unimplemented!("the recorder never reads the filesystem")
    }

    fn write_file(
        &self,
        _path: &Path,
        _bytes: &[u8],
        _condition: WriteCondition,
    ) -> Result<FileRevision> {
        unimplemented!("the recorder never writes the filesystem")
    }

    fn list_files(&self, _root: &Path, _limit: usize) -> Result<Vec<PathBuf>> {
        unimplemented!("the recorder never lists files")
    }

    fn search_project(
        &self,
        _root: &Path,
        _spec: &TextSearchSpec,
        _file_limit: usize,
    ) -> Result<Vec<TextSearchHit>> {
        unimplemented!("the recorder never searches")
    }

    fn run_command(&self, spec: &CommandSpec) -> Result<CommandOutput> {
        self.commands.lock().unwrap().push(spec.clone());
        Ok(self
            .outputs
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| output(0, b"", b"")))
    }

    fn spawn_process(&self, _spec: &CommandSpec) -> Result<HostProcess> {
        unimplemented!("the recorder never spawns")
    }

    fn terminal_launch(&self, _cwd: &Path) -> Result<Option<TerminalLaunch>> {
        unimplemented!("the recorder never opens a terminal")
    }
}

const ROOT: &str = "/repo";

fn argv(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// Hardening prefix for commands the app runs by itself: hooks and ext:: are blocked.
const AUTOMATIC: [&str; 6] = [
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "protocol.ext.allow=never",
];

/// Same prefix for explicit user actions, which keep the repository's hooks.
const USER_ACTION: [&str; 4] = [
    "-c",
    "core.fsmonitor=false",
    "-c",
    "protocol.ext.allow=never",
];

fn full<'a>(prefix: &[&'a str], args: &[&'a str]) -> Vec<&'a str> {
    prefix.iter().chain(args).copied().collect()
}

fn assert_command(spec: &CommandSpec, expected: &[&str]) {
    assert_eq!(spec.program, "git");
    assert_eq!(spec.cwd, Path::new(ROOT));
    assert_eq!(argv(&spec.args), expected);
}

#[test]
fn command_args_pin_the_hardening_prefix() {
    assert_eq!(
        command_args(GitTrigger::Automatic, ["status"]),
        [
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.ext.allow=never",
            "status",
        ]
    );
    // Explicit user actions keep the repository's hooks.
    assert_eq!(
        command_args(GitTrigger::UserAction, ["commit", "-m", "x"]),
        [
            "-c",
            "core.fsmonitor=false",
            "-c",
            "protocol.ext.allow=never",
            "commit",
            "-m",
            "x",
        ]
    );
}

#[test]
fn index_commands_pin_their_argv() {
    let host = Recorder::default();
    let root = Path::new(ROOT);
    ops::stage(host_ref(&host), root, &[PathBuf::from("a.txt")]).unwrap();
    ops::stage_all(host_ref(&host), root).unwrap();
    ops::unstage(host_ref(&host), root, &[PathBuf::from("a.txt")]).unwrap();
    let commands = host.take();
    assert_command(&commands[0], &full(&AUTOMATIC, &["add", "--", "a.txt"]));
    assert_command(&commands[1], &full(&AUTOMATIC, &["add", "-A"]));
    assert_command(
        &commands[2],
        &full(&AUTOMATIC, &["restore", "--staged", "--", "a.txt"]),
    );
}

#[test]
fn commit_pins_its_argv_and_keeps_hooks_for_user_actions() {
    let host = Recorder::default();
    let root = Path::new(ROOT);
    ops::commit(host_ref(&host), root, "the message", false).unwrap();
    ops::commit(host_ref(&host), root, "amended", true).unwrap();
    let commands = host.take();
    assert_command(
        &commands[0],
        &full(&USER_ACTION, &["commit", "-m", "the message"]),
    );
    assert_command(
        &commands[1],
        &full(&USER_ACTION, &["commit", "--amend", "-m", "amended"]),
    );
}

#[test]
fn branch_commands_pin_their_argv() {
    let host = Recorder::default();
    let root = Path::new(ROOT);
    ops::switch_branch(host_ref(&host), root, "topic").unwrap();
    ops::create_branch(host_ref(&host), root, "topic").unwrap();
    ops::create_and_switch_branch(host_ref(&host), root, "topic").unwrap();
    ops::delete_branch(host_ref(&host), root, "topic", false).unwrap();
    ops::delete_branch(host_ref(&host), root, "topic", true).unwrap();
    let commands = host.take();
    // switch / switch -c are user actions: hooks stay.
    assert_command(&commands[0], &full(&USER_ACTION, &["switch", "topic"]));
    assert_command(&commands[1], &full(&AUTOMATIC, &["branch", "topic"]));
    assert_command(
        &commands[2],
        &full(&USER_ACTION, &["switch", "-c", "topic"]),
    );
    assert_command(&commands[3], &full(&AUTOMATIC, &["branch", "-d", "topic"]));
    assert_command(&commands[4], &full(&AUTOMATIC, &["branch", "-D", "topic"]));
}

#[test]
fn sync_commands_pin_their_argv() {
    let host = Recorder::default();
    let root = Path::new(ROOT);
    ops::push(host_ref(&host), root).unwrap();
    ops::pull(host_ref(&host), root).unwrap();
    ops::pull_with(host_ref(&host), root, ops::PullStrategy::FastForwardOnly).unwrap();
    ops::fetch(host_ref(&host), root).unwrap();
    let commands = host.take();
    // Network commands are user actions and never wait on a credential prompt.
    for command in &commands {
        assert_eq!(
            command.env.get("GIT_TERMINAL_PROMPT").map(String::as_str),
            Some("0")
        );
    }
    assert_command(&commands[0], &full(&USER_ACTION, &["push"]));
    assert_command(&commands[1], &full(&USER_ACTION, &["pull"]));
    assert_command(&commands[2], &full(&USER_ACTION, &["pull", "--ff-only"]));
    assert_command(&commands[3], &full(&USER_ACTION, &["fetch"]));
}

#[test]
fn worktree_commands_pin_their_argv() {
    let host = Recorder::default();
    let root = Path::new(ROOT);
    let target = Path::new("/repo-wt");
    ops::worktree_add(host_ref(&host), root, target, "topic", false).unwrap();
    ops::worktree_add(host_ref(&host), root, target, "topic", true).unwrap();
    ops::worktree_remove(host_ref(&host), root, target, false).unwrap();
    ops::worktree_remove(host_ref(&host), root, target, true).unwrap();
    let commands = host.take();
    assert_command(
        &commands[0],
        &full(&AUTOMATIC, &["worktree", "add", "/repo-wt", "topic"]),
    );
    assert_command(
        &commands[1],
        &full(&AUTOMATIC, &["worktree", "add", "/repo-wt", "-b", "topic"]),
    );
    assert_command(
        &commands[2],
        &full(&AUTOMATIC, &["worktree", "remove", "/repo-wt"]),
    );
    assert_command(
        &commands[3],
        &full(&AUTOMATIC, &["worktree", "remove", "--force", "/repo-wt"]),
    );
}

#[test]
fn automatic_branch_commands_keep_hooks_disabled() {
    let host = Recorder::default();
    let root = Path::new(ROOT);
    ops::switch_branch_automatic(host_ref(&host), root, "topic").unwrap();
    ops::create_and_switch_branch_automatic(host_ref(&host), root, "topic").unwrap();
    ops::pull_ff_only_automatic(host_ref(&host), root).unwrap();
    let commands = host.take();
    assert_command(&commands[0], &full(&AUTOMATIC, &["switch", "topic"]));
    assert_command(&commands[1], &full(&AUTOMATIC, &["switch", "-c", "topic"]));
    assert_command(&commands[2], &full(&AUTOMATIC, &["pull", "--ff-only"]));
    // No credential prompt is suppressed on this path (unchanged from the caller).
    assert!(commands
        .iter()
        .all(|command| !command.env.contains_key("GIT_TERMINAL_PROMPT")));
}

#[test]
fn push_without_upstream_retries_with_the_branch_name() {
    let host = Recorder::default();
    let root = Path::new(ROOT);
    host.queue(output(
        1,
        b"",
        b"fatal: the current branch topic has no upstream branch",
    ));
    host.queue(output(0, b"topic\n", b""));
    ops::push_or_set_upstream(host_ref(&host), root).unwrap();
    let commands = host.take();
    assert_command(&commands[0], &full(&USER_ACTION, &["push"]));
    assert_command(
        &commands[1],
        &full(&AUTOMATIC, &["rev-parse", "--abbrev-ref", "HEAD"]),
    );
    assert_command(
        &commands[2],
        &full(&USER_ACTION, &["push", "--set-upstream", "origin", "topic"]),
    );
}

fn host_ref(host: &Recorder) -> &dyn Host {
    host
}
