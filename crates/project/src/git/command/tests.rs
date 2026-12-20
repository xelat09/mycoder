use super::*;
use host::CommandOutput;

#[test]
fn automatic_git_disables_hooks_but_user_actions_keep_them() {
    // Automatic git (status, etc.) also disables hooksPath.
    assert_eq!(
        git_command_args(GitTrigger::Automatic, ["status", "--porcelain"]),
        [
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.ext.allow=never",
            "status",
            "--porcelain",
        ]
    );
    // Explicit commits / pushes keep hooks. fsmonitor and ext:: are blocked on both paths.
    let user = git_command_args(GitTrigger::UserAction, ["commit", "-m", "x"]);
    assert!(
        !user.iter().any(|arg| arg.starts_with("core.hooksPath")),
        "{user:?}"
    );
    assert!(user.contains(&"core.fsmonitor=false".to_string()));
    assert!(user.contains(&"protocol.ext.allow=never".to_string()));
    assert_eq!(user[user.len() - 3..], ["commit", "-m", "x"]);
}

#[test]
fn failure_output_keeps_the_command_output_apart_from_the_headline() {
    let output = CommandOutput {
        status_code: Some(1),
        stdout: b"ignored".to_vec(),
        stderr: b"pre-commit: trailing whitespace\n".to_vec(),
    };
    let error = ensure_command_success(&output, "commit failed").unwrap_err();
    assert_eq!(failure_output(&error), "pre-commit: trailing whitespace");
    // The old log form (headline: output) is unchanged.
    assert_eq!(
        format!("{error:#}"),
        "commit failed: pre-commit: trailing whitespace"
    );
    // If git couldn't be started, etc., use the whole error chain as the reason.
    let spawn = anyhow::anyhow!("No such file or directory").context("git execution failed");
    assert_eq!(
        failure_output(&spawn),
        "git execution failed: No such file or directory"
    );
}
