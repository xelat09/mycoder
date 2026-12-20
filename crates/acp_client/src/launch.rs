//! Starting an agent process: initialize, probes, one-shot prompts, and provider routing.

use super::*;

/// An initialize request advertising our (client's) capabilities.
/// To receive **configuration options (model/thinking level)** you need to advertise the config_options ability.
/// (If you don't advertise, agents may not send you `config_options`).
pub(crate) fn initialize_request() -> v1::InitializeRequest {
    v1::InitializeRequest::new(ProtocolVersion::V1)
        // Tell us who we are (client name = mycoder) through the canonical path of the protocol. to system/user prompt
        // It's bad idea to embed "Used by mycoder" (Zed doesn't do it either). clientInfo is correct.
        .client_info(v1::Implementation::new("mycoder", env!("CARGO_PKG_VERSION")).title("mycoder"))
        .client_capabilities(
            v1::ClientCapabilities::new()
                .session(
                    v1::ClientSessionCapabilities::new().config_options(
                        v1::SessionConfigOptionsCapabilities::new()
                            .boolean(v1::BooleanConfigOptionCapabilities::new()),
                    ),
                )
                // Advertise that form mode of Elicitation (questions with multiple choice) is supported. I need to advertise
                // The agent does not present a choice UI. unstable API (type exists only when feature is enabled).
                .elicitation(
                    v1::ElicitationCapabilities::new().form(v1::ElicitationFormCapabilities::new()),
                ),
        )
}

/// ACP Upper limit for handshake (initialize) responses. If this is exceeded, the agent is considered to be silently hanging.
/// Don't wait infinitely and **return an error** (= "Error: ..." appears in the chat, and the silent spinner continuation is interrupted).
/// Local startup initialize is typically 1-3 seconds, but self-extracting binaries have longer initializations (Antigravity's
/// `agy_acp_server` 1.4.5 takes 25 seconds on an arm64 Mac, 3 to 6 seconds after the second time, 2026-11-04 actual measurement). slow machine
/// 60 seconds so you don't miss the first try. If the process dies immediately, an error will occur immediately with EOF on stdout (this
/// timeout is the last resort for ``true silent hangs'' where the process remains alive and does not respond).
pub(crate) const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Thin wrapper waiting for ACP request `future` with [`HANDSHAKE_TIMEOUT`] (entrance of each handshake).
pub(crate) async fn with_handshake_timeout<T>(
    label: &str,
    future: impl std::future::Future<Output = std::result::Result<T, acp::Error>>,
) -> std::result::Result<T, acp::Error> {
    with_timeout(HANDSHAKE_TIMEOUT, label, future).await
}

/// Wait for `future` with `timeout`. If the time is up, `acp::Error` (return type of closure =
/// Since it matches `Result<_, acp::Error>`, the caller's `?` / `.context()` will remain in effect). The reason is
/// Input directly to `message` = UI (`AgentEvent::Failed`) will display "Error: ... does not respond for N seconds".
/// The timer is the same as stdio `blocking` A thread that sleeps in the pool = no new dependencies, independent of the execution runtime of ACP.
/// The reason for using `timeout` as an argument is to pass a short value from the test so that you can verify the behavior without waiting 30 seconds.
pub(crate) async fn with_timeout<T>(
    timeout: std::time::Duration,
    label: &str,
    future: impl std::future::Future<Output = std::result::Result<T, acp::Error>>,
) -> std::result::Result<T, acp::Error> {
    use futures::future::{select, Either};
    let timer = blocking::unblock(move || std::thread::sleep(timeout));
    futures::pin_mut!(future, timer);
    match select(future, timer).await {
        Either::Left((result, _timer)) => result,
        Either::Right(((), _future)) => Err(acp::Error::new(
            acp::ErrorCode::INTERNAL_ERROR,
            format!(
                "{label} does not respond for {} seconds (agent hangs silently)",
                timeout.as_secs()
            ),
        )),
    }
}

/// Result of [`probe_providers`] (with the same response of `providers/list`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProvidersProbe {
    /// Did you advertise `agentCapabilities.providers` (if `false` did not send list / set)?
    pub advertised: bool,
    /// `providers/list` before `providers/set`.
    pub before: serde_json::Value,
    /// `providers/list` after `providers/set`.
    pub after: serde_json::Value,
}

/// Check the actual adapter (issue #38 H3): initialize → `providers/list` → `providers/set` → `providers/list`
/// Send only. **No session is opened and no prompt is sent** (nothing goes to API). Only at hand.
pub async fn probe_providers(
    command: &AgentCommand,
    route: &connections::ProviderRoute,
) -> Result<ProvidersProbe> {
    let spec = CommandSpec::new(command.path.to_string_lossy(), &command.cwd)
        .args(command.args.clone())
        .envs(command.env.clone());
    let mut process = LocalHost::shared()
        .spawn_process(&spec)
        .with_context(|| format!("Unable to start ACP agent: {}", command.path.display()))?;
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(process.take_stdin()?),
        blocking::Unblock::new(process.take_stdout()?),
    );
    let route = route.clone();
    let probe = acp::Client
        .v1()
        .connect_with(transport, async move |connection| {
            let initialized = with_handshake_timeout(
                "ACP initialize",
                connection.send_request(initialize_request()).block_task(),
            )
            .await?;
            if initialized.agent_capabilities.providers.is_none() {
                return Ok(ProvidersProbe {
                    advertised: false,
                    before: serde_json::Value::Null,
                    after: serde_json::Value::Null,
                });
            }
            let list = async || {
                with_handshake_timeout(
                    "ACP providers/list",
                    connection
                        .send_request(acp::UntypedMessage::new(
                            "providers/list",
                            v1::ListProvidersRequest::new(),
                        )?)
                        .block_task(),
                )
                .await
            };
            let before = list().await?;
            set_provider(&connection, &route).await?;
            let after = list().await?;
            Ok(ProvidersProbe {
                advertised: true,
                before,
                after,
            })
        })
        .await
        .context("Failed to check providers/*");
    drop(process);
    probe
}

/// Start the agent and perform the ACP initialize handshake.
/// The return value is an initialization response (protocol version/agent ability). session/prompt will be loaded onto this connection (M4 continues).
pub async fn connect_and_initialize(command: &AgentCommand) -> Result<v1::InitializeResponse> {
    let mut child = child_process::command(&command.path)
        .args(&command.args)
        .current_dir(&command.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit()) // Agent logs to our stderr (easier to verify)
        .spawn()
        .with_context(|| {
            format!(
                "Unable to start claude-agent-acp: {}",
                command.path.display()
            )
        })?;

    let stdin = child.stdin.take().context("child process has no stdin")?;
    let stdout = child.stdout.take().context("child process has no stdout")?;
    // Synchronous pipe to futures' AsyncWrite / AsyncRead (same blocking::Unblock method as ACP crate's own stdio)
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(stdin),
        blocking::Unblock::new(stdout),
    );

    let response = acp::Client
        .v1()
        .connect_with(transport, async |connection| {
            with_handshake_timeout(
                "ACP initialize",
                connection.send_request(initialize_request()).block_task(),
            )
            .await
        })
        .await
        .context("ACP initialize failed")?;

    Ok(response)
}

/// Start the agent, initialize → new session → send 1 prompt → aggregate and return response text.
/// Non-streaming version that can be completed in one go (simple implementation that starts a process every time). The panel GPUI's
/// Call it in a background task and stream the result to transcript. Streaming (sequential reflection of `read_update`) continues.
pub async fn prompt_once(command: &AgentCommand, prompt: &str) -> Result<String> {
    let mut child = child_process::command(&command.path)
        .args(&command.args)
        .current_dir(&command.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| {
            format!(
                "Unable to start claude-agent-acp: {}",
                command.path.display()
            )
        })?;

    let stdin = child.stdin.take().context("child process has no stdin")?;
    let stdout = child.stdout.take().context("child process has no stdout")?;
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(stdin),
        blocking::Unblock::new(stdout),
    );

    // Closure 'moves owned data so it can be static (does not introduce borrowing).
    let prompt = prompt.to_string();
    let cwd = command.cwd.clone();
    let result = acp::Client
        .v1()
        .connect_with(transport, async move |connection| {
            with_handshake_timeout(
                "ACP initialize",
                connection.send_request(initialize_request()).block_task(),
            )
            .await?;
            let acp::v1::SessionSetup { mut session, .. } = connection
                .build_session(&cwd)
                .block_task()
                .start_session()
                .await?;
            session.send_prompt(prompt)?;
            session.read_to_string().await
        })
        .await
        .context("ACP prompt failed");

    // Cleanup: Terminate and collect the child process. If it has already terminated, kill will fail (as expected).
    let _killed = child.kill();
    if let Err(error) = child.wait() {
        eprintln!("Failed to collect claude-agent-acp: {error}");
    }
    result
}

/// Send `providers/set` (before `session/new` / `session/load`/issue #38 H3). Rust's ACP crate
/// Since it does not have a request type, send params assembled with schema types using `UntypedMessage`. If refused, the caller
/// Return with [`connections::ProviderRejected`] without opening a session (silently with the agent's own login)
/// Do not run).
pub(crate) async fn set_provider(
    connection: &acp::v1::ConnectionTo<acp::Agent>,
    route: &connections::ProviderRoute,
) -> std::result::Result<(), acp::Error> {
    let message = acp::UntypedMessage::new("providers/set", route.set_request())?;
    with_handshake_timeout(
        "ACP providers/set",
        connection.send_request(message).block_task(),
    )
    .await
    .map(|_| ())
}
