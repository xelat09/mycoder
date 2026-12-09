//! `mycoder terminal ...` — list the terminals of a running mycoder (tabs in the bottom dock and
//! terminals placed on Fleet task cards), read their screens, send text, and wait for output to go
//! idle (G21).
//!
//! Under the hood this uses the GUI's control IPC (`terminals` / `terminal_read` / `terminal_send` /
//! `terminal_wait` in `control_ipc.rs`). Terminals exist only inside the GUI, so everything works
//! only while the GUI is running.
//! **Sending only works when the GUI setting "Send input to terminal from CLI" is on** (off by
//! default, because sent text is executed directly in that terminal). Listing, reading, and waiting
//! do nothing harmful and need no permission.
//! Shape inspired by stablyai/orca@646e9a5 `docs/site/content/docs/cli/reference.mdx` §Terminals
//! (MIT; the list / read / send / wait split). How handles are made and how waiting works was
//! written independently to fit mycoder's GUI.

use crate::fleet::gui_request;
use anyhow::{Context as _, Result};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// One `mycoder terminal` subcommand (name, argument format, summary).
/// The "usage" text shown for missing arguments and the body of `mycoder skills get` share this table.
pub(crate) struct TerminalCommand {
    pub(crate) name: &'static str,
    pub(crate) arguments: &'static str,
    pub(crate) summary: &'static str,
}

/// All `mycoder terminal` subcommands (same order as the branches in `run`).
pub(crate) const TERMINAL_COMMANDS: &[TerminalCommand] = &[
    TerminalCommand {
        name: "list",
        arguments: "[task]",
        summary: "List terminals (handle, which task, bottom dock or task card, milliseconds since output stopped). Pass task to list only that task's terminals",
    },
    TerminalCommand {
        name: "read",
        arguments: "<terminal> [scrollback-lines]",
        summary: "Print the visible screen lines plus the scrollback above them (0 lines by default) as text",
    },
    TerminalCommand {
        name: "send",
        arguments: "<terminal> [--enter] <text...>",
        summary: "Send text. With --enter, press Enter at the end. Only works when enabled in the GUI settings",
    },
    TerminalCommand {
        name: "wait",
        arguments: "<terminal> [idle-seconds] [timeout-seconds]",
        summary: "Wait for output to stay idle for idle-seconds (default 2). Fails after timeout-seconds (default 600)",
    },
];

/// Upper bound for how long the GUI waits on one `terminal_wait` request (same as the GUI's 20s limit).
const WAIT_REQUEST_LIMIT: Duration = Duration::from_secs(20);

fn usage_error(name: &str) -> anyhow::Error {
    match TERMINAL_COMMANDS
        .iter()
        .find(|command| command.name == name)
    {
        Some(command) => anyhow::anyhow!(
            "Usage: mycoder terminal {} {}",
            command.name,
            command.arguments
        ),
        None => anyhow::anyhow!("{}", terminal_usage()),
    }
}

fn terminal_usage() -> String {
    let commands = TERMINAL_COMMANDS
        .iter()
        .map(|command| format!("{} {}", command.name, command.arguments))
        .collect::<Vec<_>>()
        .join(" | ");
    format!("Usage: mycoder terminal <{commands}>")
}

/// Returns true if `mycoder terminal ...` was handled (the GUI is not opened). Failure exits with code 1.
pub(crate) fn run_cli() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("terminal") {
        return false;
    }
    if let Err(error) = run(&args[1..]) {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
    true
}

fn print_json(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
}

/// Read a seconds argument (fractions allowed).
fn parse_seconds(value: Option<&String>, default: f64, name: &str) -> Result<Duration> {
    let Some(value) = value else {
        return Ok(Duration::from_secs_f64(default));
    };
    let seconds: f64 = value
        .parse()
        .ok()
        .filter(|seconds: &f64| seconds.is_finite() && *seconds >= 0.0)
        .with_context(|| {
            format!("{name} must be a non-negative number of seconds (cannot read {value})")
        })?;
    Ok(Duration::from_secs_f64(seconds))
}

/// Handle the arguments following `terminal` (the old `mycodercli` shim comes via `mycoder cli terminal ...`).
pub(crate) fn run(args: &[String]) -> Result<()> {
    let argument = |index: usize| args.get(index).map(String::as_str);
    match argument(0) {
        Some("list") => {
            let params = match argument(1) {
                Some(task) => json!({ "task_id": crate::fleet::resolve_task(task)?.id }),
                None => json!({}),
            };
            print_json(&gui_request("terminals", params)?);
        }
        Some("read") => {
            let Some(terminal) = argument(1) else {
                return Err(usage_error("read"));
            };
            let scrollback: u64 = match argument(2) {
                Some(value) => value.parse().with_context(|| {
                    format!("scrollback-lines must be a line count (cannot read {value})")
                })?,
                None => 0,
            };
            let screen = gui_request(
                "terminal_read",
                json!({ "terminal": terminal, "scrollback": scrollback }),
            )?;
            print!("{}", screen_text(&screen));
        }
        Some("send") => {
            let Some(terminal) = argument(1) else {
                return Err(usage_error("send"));
            };
            let (enter, text) = parse_send(&args[2..]);
            if text.is_empty() && !enter {
                return Err(usage_error("send"));
            }
            print_json(&gui_request(
                "terminal_send",
                json!({ "terminal": terminal, "text": text, "enter": enter }),
            )?);
        }
        Some("wait") => {
            let Some(terminal) = argument(1) else {
                return Err(usage_error("wait"));
            };
            let idle = parse_seconds(args.get(2), 2.0, "idle-seconds")?;
            let timeout = parse_seconds(args.get(3), 600.0, "timeout-seconds")?;
            print_json(&wait_idle(terminal, idle, timeout)?);
        }
        _ => anyhow::bail!("{}", terminal_usage()),
    }
    Ok(())
}

/// Wait until output has been idle for `idle`. Ask the GUI to wait in 20-second chunks and repeat
/// if needed (because there is a limit on how long one request waits for a response). A terminal
/// whose shell has exited returns immediately.
fn wait_idle(terminal: &str, idle: Duration, timeout: Duration) -> Result<Value> {
    let started = Instant::now();
    loop {
        let remaining = timeout.saturating_sub(started.elapsed());
        let result = gui_request(
            "terminal_wait",
            json!({
                "terminal": terminal,
                "idle_ms": idle.as_millis() as u64,
                "timeout_ms": remaining.min(WAIT_REQUEST_LIMIT).as_millis() as u64,
            }),
        )?;
        let reached = result.get("idle").and_then(Value::as_bool) == Some(true);
        let exited = result.get("exited").and_then(Value::as_bool) == Some(true);
        if reached || exited {
            return Ok(result);
        }
        anyhow::ensure!(
            started.elapsed() < timeout,
            "terminal wait timed out: {terminal}'s output did not go idle for {:.1} seconds",
            idle.as_secs_f64()
        );
    }
}

/// Remaining `send` arguments → (whether to press Enter, text to send). `--enter` can appear
/// anywhere; everything after `--` is treated as text (for sending the literal string `--enter`).
fn parse_send(args: &[String]) -> (bool, String) {
    let mut enter = false;
    let mut words = Vec::new();
    let mut literal = false;
    for argument in args {
        if !literal && argument == "--" {
            literal = true;
        } else if !literal && argument == "--enter" {
            enter = true;
        } else {
            words.push(argument.as_str());
        }
    }
    (enter, words.join(" "))
}

/// `terminal_read` response → terminal text (scrollback first, then screen). Trailing blank screen
/// lines are dropped.
fn screen_text(screen: &Value) -> String {
    let lines = |key: &str| -> Vec<String> {
        screen
            .get(key)
            .and_then(Value::as_array)
            .map(|lines| {
                lines
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut all = lines("scrollback");
    let mut visible = lines("lines");
    while visible.last().is_some_and(String::is_empty) {
        visible.pop();
    }
    all.extend(visible);
    let mut text = all.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn send_takes_enter_anywhere_and_literal_text_after_double_dash() {
        assert_eq!(
            parse_send(&strings(&["--enter", "npm", "test"])),
            (true, "npm test".to_string())
        );
        assert_eq!(
            parse_send(&strings(&["cargo test", "--enter"])),
            (true, "cargo test".to_string())
        );
        assert_eq!(
            parse_send(&strings(&["--", "--enter"])),
            (false, "--enter".to_string())
        );
        assert_eq!(parse_send(&strings(&["--enter"])), (true, String::new()));
    }

    #[test]
    fn screen_text_puts_scrollback_first_and_drops_blank_tail() {
        let screen = json!({
            "scrollback": ["old 1", "old 2"],
            "lines": ["$ cargo test", "ok", "", ""],
        });
        assert_eq!(screen_text(&screen), "old 1\nold 2\n$ cargo test\nok\n");
        assert_eq!(screen_text(&json!({ "lines": ["", ""] })), "");
    }

    #[test]
    fn seconds_accept_fractions_and_reject_garbage() {
        let half = "0.5".to_string();
        assert_eq!(
            parse_seconds(Some(&half), 2.0, "idle-seconds").expect("parseable"),
            Duration::from_millis(500)
        );
        assert_eq!(
            parse_seconds(None, 2.0, "idle-seconds").expect("default"),
            Duration::from_secs(2)
        );
        assert!(parse_seconds(Some(&"-1".to_string()), 2.0, "idle-seconds").is_err());
        assert!(parse_seconds(Some(&"soon".to_string()), 2.0, "idle-seconds").is_err());
    }

    #[test]
    fn usage_comes_from_the_command_table() {
        assert_eq!(
            usage_error("read").to_string(),
            "Usage: mycoder terminal read <terminal> [scrollback-lines]"
        );
        let usage = terminal_usage();
        for command in TERMINAL_COMMANDS {
            assert!(usage.contains(command.name));
        }
    }
}
