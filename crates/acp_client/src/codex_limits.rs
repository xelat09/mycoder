//! codex_limits — Ask `codex app-server` for the 5 hour/week slot of Codex (O11/user displays usage screen)
//! only when opened).
//!
//! codex-acp does not issue rate limit to ACP (only the statement `/status`). Codex CLI The main body app-server is
//! Since we have `account/rateLimits/read` of JSON-RPC, we call it only once and close it. **Authentication is by codex body
//! (mycoder does not read `~/.codex/auth.json` and does not have a token). It does not reside or poll.
//!
//! The shape was confirmed by `codex app-server generate-json-schema` of codex 0.144.6: 1 line 1 JSON (the column of `jsonrpc` is
//! None), `initialize` (`clientInfo` required) → `initialized` notification → request. Not making a request while waiting for a response
//! Sometimes notifications get stuck. If you are not logged in
//! `{"error": {"code": -32600, "message": "codex account authentication required to read rate limits"}}`.

use crate::usage::{rate_limits_from_codex, RateLimits};
use anyhow::{anyhow, bail, Context as _, Result};
use host::{CommandSpec, Host as _, LocalHost};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Upper limit to wait for a response (startup + 2 round trips). codex creates state DB for the first time, so take it a little longer.
const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// Wake up `codex app-server`, call `account/rateLimits/read` once and close it (blocking).
///
/// `env` is `agent_servers.codex.env` of `settings.json` (override of `CODEX_HOME`, etc.). with agent
/// Pass the same to see the same account. UI Do not call from thread (in background).
pub fn read_codex_rate_limits(codex: &Path, env: &BTreeMap<String, String>) -> Result<RateLimits> {
    read_rate_limits_with(
        &codex.to_string_lossy(),
        &["app-server".to_string()],
        env,
        READ_TIMEOUT,
    )
}

/// The main body whose startup method is override (the test is to set up a fake app-server with python).
fn read_rate_limits_with(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<RateLimits> {
    let spec = CommandSpec::new(program, std::env::temp_dir())
        .args(args.iter().cloned())
        .envs(env.clone());
    // `HostProcess` is drop and the children are kill + wait = No matter which way you exit, there will be no children left.
    let mut process = LocalHost
        .spawn_process(&spec)
        .context("codex app-server cannot be started")?;
    let mut stdin = process.take_stdin()?;
    let stdout = process.take_stdout()?;

    // Read to thread (to put a deadline on blocking reading). If the child dies, exit with EOF.
    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::Builder::new()
        .name("codex-limits-reader".into())
        .spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else {
                    break;
                };
                if line_tx.send(line).is_err() {
                    break;
                }
            }
        })
        .context("Unable to start reading thread for codex app-server")?;
    let outcome = exchange(&mut stdin, &line_rx, Instant::now() + timeout);
    // If you close stdin, codex will end by itself. Wait a little bit, and if there are any left, do kill with drop.
    drop(stdin);
    let closing = Instant::now() + Duration::from_millis(500);
    while process.is_alive() && Instant::now() < closing {
        std::thread::sleep(Duration::from_millis(20));
    }
    outcome
}

/// One round trip from initialize → initialized → `account/rateLimits/read`.
fn exchange(
    stdin: &mut Box<dyn Write + Send>,
    lines: &mpsc::Receiver<String>,
    deadline: Instant,
) -> Result<RateLimits> {
    let mut send = |message: Value| -> Result<()> {
        writeln!(stdin, "{message}").context("codex Cannot write to app-server")?;
        stdin.flush().context("codex Cannot write to app-server")
    };
    send(json!({
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": {"name": "mycoder", "title": "mycoder", "version": env!("CARGO_PKG_VERSION")}
        }
    }))?;
    wait_for_response(lines, 1, deadline).context("codex app-server initialize")?;
    send(json!({"method": "initialized"}))?;
    send(json!({"id": 2, "method": "account/rateLimits/read"}))?;
    let result = wait_for_response(lines, 2, deadline)?;
    rate_limits_from_codex(&result).context("codex response has no 5 hour/week frame")
}

/// Read until the specified id response arrives (discard notifications and other id). The error response is returned with the wording codex.
fn wait_for_response(lines: &mpsc::Receiver<String>, id: u64, deadline: Instant) -> Result<Value> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("codex app-server does not respond in time");
        }
        let line = match lines.recv_timeout(remaining) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("codex app-server ended before reply")
            }
        };
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else {
            continue; // Lines that are not JSON (such as output at startup) are discarded.
        };
        if message.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(error) = message.get("error") {
            let text = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(anyhow!("{text}"));
        }
        return message
            .get("result")
            .cloned()
            .context("codex result is missing from the response of app-server");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::LimitWindow;

    /// Fake app-server: Answer initialize, add an unsolicited notification, then return rate limit.
    const FAKE_APP_SERVER: &str = r#"
import json, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
initialized = False
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        assert "jsonrpc" not in msg
        assert msg["params"]["clientInfo"]["name"] == "mycoder"
        send({"id": msg["id"], "result": {"userAgent": "fake", "codexHome": "/tmp/x",
                                          "platformFamily": "unix", "platformOs": "macos"}})
    elif method == "initialized":
        initialized = True
    elif method == "account/rateLimits/read":
        assert initialized, "Request after sending initialized"
        send({"method": "progress", "params": {"message": "working"}})
        send({"id": msg["id"], "result": {"rateLimits": {
            "primary": {"usedPercent": 42, "windowDurationMins": 300, "resetsAt": 1790000000},
            "secondary": {"usedPercent": 18, "windowDurationMins": 10080, "resetsAt": 1790400000}}}})
"#;

    /// Fake app-server: Returns the same error response as codex when not logged in.
    const FAKE_SIGNED_OUT: &str = r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("method") == "initialize":
        sys.stdout.write(json.dumps({"id": msg["id"], "result": {}}) + "\n")
    elif msg.get("method") == "account/rateLimits/read":
        sys.stdout.write(json.dumps({"id": msg["id"], "error": {"code": -32600,
            "message": "codex account authentication required to read rate limits"}}) + "\n")
    sys.stdout.flush()
"#;

    /// Upper limit for false app-server answers. Since the startup of python is included, the tests are lined up and heavy for Windows.
    /// On the runner (inspection runs every time it is started), it may take more than 10 seconds (check-windows in PR #30).
    /// If the answer comes, it will be returned immediately, so even if it takes a long time, it won't be late (it's just an insurance policy in case it gets stuck).
    const FAKE_BUDGET: Duration = Duration::from_secs(60);

    fn run_fake(script: &str, timeout: Duration) -> Option<Result<RateLimits>> {
        let python = crate::find_in_path("python3")?;
        Some(read_rate_limits_with(
            &python.to_string_lossy(),
            &["-c".to_string(), script.to_string()],
            &BTreeMap::new(),
            timeout,
        ))
    }

    #[test]
    fn reads_both_windows_skipping_unrequested_notifications() {
        let Some(result) = run_fake(FAKE_APP_SERVER, FAKE_BUDGET) else {
            eprintln!("Skipping because python3 is not on PATH");
            return;
        };
        let limits = result.expect("Can read");
        let windows: Vec<(LimitWindow, Option<f64>)> = limits
            .windows
            .iter()
            .map(|window| (window.window.clone(), window.used_percent))
            .collect();
        assert_eq!(
            windows,
            vec![
                (LimitWindow::FiveHour, Some(42.0)),
                (LimitWindow::Weekly, Some(18.0))
            ]
        );
    }

    #[test]
    fn signed_out_codex_reports_its_own_message() {
        let Some(result) = run_fake(FAKE_SIGNED_OUT, FAKE_BUDGET) else {
            eprintln!("Skipping because python3 is not on PATH");
            return;
        };
        let error = result.expect_err("fails when not logged in");
        assert!(
            error.to_string().contains("authentication required"),
            "{error:#}"
        );
    }

    /// An unresponsive app-server is abandoned at the deadline (never hangs). The child is cleaned up on drop.
    #[test]
    fn a_silent_app_server_times_out() {
        let Some(result) = run_fake(
            "import sys, time\nfor line in sys.stdin:\n    time.sleep(30)\n",
            Duration::from_millis(500),
        ) else {
            eprintln!("Skipping because python3 is not on PATH");
            return;
        };
        let error = result.expect_err("fails at the deadline");
        assert!(error.to_string().contains("initialize"), "{error:#}");
    }
}
