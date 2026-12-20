//! The ACP login flow (`authenticate`): waiting, URL polling, and command handling.

use super::*;

/// Limit to one login (wait for someone to interact with the browser; don't leave unattended `authenticate`).
pub(crate) const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Interval between checking URL on standard error during login.
pub(crate) const LOGIN_URL_POLL: Duration = Duration::from_millis(300);

/// Is it `auth_required` (`-32000`) of ACP?
pub(crate) fn is_auth_required(error: &acp::Error) -> bool {
    error.code == acp::ErrorCode::AUTH_REQUIRED
}

/// `initialize` advertising into UI words. Pick up only the `agent` type of ACP (method that advances with `authenticate`).
/// `terminal` / `env_var` did not say they would receive it at `clientCapabilities.auth`, so it is assumed that they will not come.
pub(crate) fn auth_choices(methods: &[v1::AuthMethod]) -> Vec<AuthChoice> {
    methods
        .iter()
        .map(|method| AuthChoice {
            id: method.id().to_string(),
            name: method.name().to_string(),
        })
        .collect()
}

/// A short sentence explaining why the login failed. An agent who writes instructions on `data.message` like Antigravity
/// Since there is, give priority to that (`Display` connects data as JSON, so it is not suitable for the screen).
pub(crate) fn auth_failure_text(error: &acp::Error) -> String {
    error
        .data
        .as_ref()
        .and_then(|data| data.get("message"))
        .and_then(|message| message.as_str())
        .filter(|message| !message.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| error.to_string())
}

/// Result of login.
pub(crate) enum LoginOutcome {
    /// Passed.
    Completed,
    /// Did not pass (reason given). You can change the UI method.
    Failed(String),
    /// The UI abandoned the sending path (quit/closed the thread).
    Abandoned,
}

/// Handling of commands that arrive while waiting for login. Changes to settings will take effect later, the prompt will be discarded, and it will be returned to the UI.
pub(crate) fn hold_command_during_login(
    command: SessionCommand,
    pending: &mut std::collections::VecDeque<SessionCommand>,
    choices: &[AuthChoice],
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) {
    match command {
        SessionCommand::Prompt(_) | SessionCommand::PromptWithImages { .. } => {
            event_tx
                .unbounded_send(AgentEvent::AuthRequired {
                    choices: choices.to_vec(),
                    detail: None,
                })
                .ok();
        }
        SessionCommand::Steer { id, .. } => {
            event_tx
                .unbounded_send(AgentEvent::Steered {
                    id,
                    outcome: SteerOutcome::TurnOver,
                })
                .ok();
        }
        // There is no turn, so there is nothing to fold. Requests for another login will not be accepted until the current login completes.
        SessionCommand::Cancel | SessionCommand::Authenticate(_) => {}
        other => pending.push_back(other),
    }
}

/// Send `authenticate` once and wait for the result. OAuth takes a long time because it waits for the browser, and during that time the UI does not know the transmission path.
/// If you throw it away, it will come out. URL is output by the agent to standard error (Antigravity says “Open the following link…”).
/// Does not output URL, which was on the standard error before starting. Standard error extracts only URL and does not output anything else to the screen.
pub(crate) async fn run_login(
    connection: &acp::v1::ConnectionTo<acp::Agent>,
    method_id: String,
    stderr: &host::StderrTail,
    choices: &[AuthChoice],
    command_rx: &mut mpsc::UnboundedReceiver<SessionCommand>,
    pending: &mut std::collections::VecDeque<SessionCommand>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> std::result::Result<LoginOutcome, acp::Error> {
    use futures::future::FutureExt as _;
    let mut shown_url = setup::login_url(&stderr.lines().join("\n"));
    let response = connection
        .send_request(v1::AuthenticateRequest::new(method_id))
        .block_task()
        .fuse();
    let deadline = FutureExt::fuse(async_io::Timer::after(LOGIN_TIMEOUT));
    futures::pin_mut!(response, deadline);
    loop {
        let poll = FutureExt::fuse(async_io::Timer::after(LOGIN_URL_POLL));
        let command = command_rx.next().fuse();
        futures::pin_mut!(poll, command);
        futures::select_biased! {
            result = response => {
                return match result {
                    Ok(_) => Ok(LoginOutcome::Completed),
                    Err(error) if acp::is_incoming_transport_closed(&error) => Err(error),
                    Err(error) => Ok(LoginOutcome::Failed(auth_failure_text(&error))),
                };
            }
            _ = deadline => {
                return Ok(LoginOutcome::Failed(format!(
                    "Login did not complete within {} minutes",
                    LOGIN_TIMEOUT.as_secs() / 60
                )));
            }
            command = command => match command {
                Some(command) => hold_command_during_login(command, pending, choices, event_tx),
                None => return Ok(LoginOutcome::Abandoned),
            },
            _ = poll => {
                let url = setup::login_url(&stderr.lines().join("\n"));
                if url.is_some() && url != shown_url {
                    shown_url = url.clone();
                    if let Some(url) = url {
                        event_tx.unbounded_send(AgentEvent::AuthLoginUrl(url)).ok();
                    }
                }
            }
        }
    }
}

/// When receiving `auth_required` before opening session: Show method to UI and wait until login passes.
/// `true` = Passed, so reopen. `false` = UI abandoned send path.
pub(crate) async fn wait_for_login(
    connection: &acp::v1::ConnectionTo<acp::Agent>,
    detail: Option<String>,
    stderr: &host::StderrTail,
    choices: &[AuthChoice],
    command_rx: &mut mpsc::UnboundedReceiver<SessionCommand>,
    pending: &mut std::collections::VecDeque<SessionCommand>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> std::result::Result<bool, acp::Error> {
    event_tx
        .unbounded_send(AgentEvent::AuthRequired {
            choices: choices.to_vec(),
            detail,
        })
        .ok();
    while let Some(command) = command_rx.next().await {
        let SessionCommand::Authenticate(method_id) = command else {
            hold_command_during_login(command, pending, choices, event_tx);
            continue;
        };
        match run_login(
            connection, method_id, stderr, choices, command_rx, pending, event_tx,
        )
        .await?
        {
            LoginOutcome::Completed => return Ok(true),
            LoginOutcome::Abandoned => return Ok(false),
            LoginOutcome::Failed(reason) => {
                event_tx
                    .unbounded_send(AgentEvent::AuthRequired {
                        choices: choices.to_vec(),
                        detail: Some(reason),
                    })
                    .ok();
            }
        }
    }
    Ok(false)
}
