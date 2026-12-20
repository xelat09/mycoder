//! One agent startup: handshake, session open, and the turn loop handoff.

use super::*;

/// If the session fails before opening, returns how it ended and the end of stderr if the child is finished (if it is still running)
/// If there is a silent hang or a discrepancy in ACP, then `None`). Immediately after the fall, the final collection and reading of stderr is done.
/// Since it may not be able to catch up, wait a little bit (maximum 1.5 seconds at the end, maximum 0.5 seconds for stderr).
pub(crate) async fn startup_exit(
    process: &mut host::HostProcess,
    env: &std::collections::HashMap<String, String>,
) -> Option<AgentExited> {
    let mut status = process.try_exit_status();
    for _ in 0..30 {
        if status.is_some() {
            break;
        }
        async_io::Timer::after(Duration::from_millis(50)).await;
        status = process.try_exit_status();
    }
    let status = status?;
    let tail = process.stderr_tail();
    let waiting = tail.clone();
    let closed = blocking::unblock(move || waiting.wait_closed(Duration::from_millis(500))).await;
    if !closed {
        eprintln!("I couldn't read the stderr of the agent that finished immediately after starting (the rest was thrown away)");
    }
    Some(AgentExited {
        code: status.code(),
        signal: status.signal(),
        stderr: mask_secrets(tail.lines(), env),
    })
}

/// One start of [`run_session_on`] (wakes up the process and until the session ends).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_session_attempt(
    host: &Arc<dyn Host>,
    command: &AgentCommand,
    task_env: &std::collections::HashMap<String, String>,
    preferences: &SessionPreferences,
    route: ConnectionRoute,
    start: AttemptStart,
    command_rx: &mut mpsc::UnboundedReceiver<SessionCommand>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> Result<Attempt> {
    let connection_env = preferences
        .connection
        .as_ref()
        .filter(|_| route == ConnectionRoute::Env)
        .map(|connection| connection.env.clone())
        .unwrap_or_default();
    let launch_env = launch_model_env(command, preferences);
    // OpenCode Chat merges the layers' `OPENCODE_CONFIG_CONTENT` (last-write-wins would drop the
    // connection's `enabled_providers`), so extract the values **before** the spec moves the maps.
    let opencode_config_layers = [
        launch_env.get(OPENCODE_CONFIG_CONTENT_ENV),
        task_env.get(OPENCODE_CONFIG_CONTENT_ENV),
        command.env.get(OPENCODE_CONFIG_CONTENT_ENV),
        preferences.preset.env.get(OPENCODE_CONFIG_CONTENT_ENV),
        connection_env.get(OPENCODE_CONFIG_CONTENT_ENV),
    ]
    .into_iter()
    .flatten()
    .cloned()
    .collect::<Vec<String>>();
    let mut spec = CommandSpec::new(command.path.to_string_lossy(), &command.cwd)
        .args(command.args.clone())
        // Weakest layer (can be overwritten by any of task.env, agent_servers, presets, and connections).
        .envs(launch_env)
        .envs(task_env.clone())
        .envs(command.env.clone())
        // Preset environment variables take precedence over the user's agent_servers settings (Chat import blocking cannot be removed through settings).
        .envs(preferences.preset.env.clone())
        // Connection variables are the last (do not overwrite any of task.env, agent_servers, or presets).
        .envs(connection_env);
    apply_codex_launch_model(command, preferences, &mut spec)?;
    // OpenCode Chat: merge the layers' `OPENCODE_CONFIG_CONTENT`, then force the Chat agent and
    // the isolation switches (only when the adapter is OpenCode and a Chat prompt is present).
    apply_opencode_chat(command, preferences, &opencode_config_layers, &mut spec)?;
    // Value to hide from stderr when it crashes immediately after startup (in addition to env, `providers/set` header = key).
    let mut secret_env = spec.env.clone();
    if let Some(provider) = preferences
        .connection
        .as_ref()
        .and_then(|connection| connection.provider.as_ref())
    {
        for (name, value) in &provider.headers {
            secret_env.insert(format!("CONNECTION_HEADER_{name}"), value.clone());
        }
    }
    // Don't use `CLAUDE_CODE_EXECUTABLE`, which points to a file that doesn't exist (use Claude Code included with the adapter).
    if let Some(missing) = ignore_missing_claude_executable(host.as_ref(), command, &mut spec) {
        let message = format!(
            "{} pointed to by {CLAUDE_EXECUTABLE_ENV} was not found. Do not use this specification and start with the Claude Code included with the adapter.",
            missing.display()
        );
        eprintln!("{message}");
        if !MISSING_CLAUDE_EXECUTABLE_NOTICED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            event_tx.unbounded_send(AgentEvent::Notice(message)).ok();
        }
    }
    let spawned_at = std::time::Instant::now();
    let watch_connectors = preferences.preset.watch_connectors;
    let AttemptStart {
        pending: mut carried,
        restarts,
    } = start;
    let mut process = host
        .spawn_process(&spec)
        .with_context(|| format!("Unable to start ACP agent: {}", command.path.display()))?;
    let stdin = process.take_stdin()?;
    let stdout = process.take_stdout()?;
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(stdin),
        blocking::Unblock::new(stdout),
    );
    // Read URL while logged in ([`run_login`]).
    let login_stderr = process.stderr_tail();

    let cwd = command.cwd.clone();
    // Did you open the session? (Only failures before opening are treated as ``it started and ended immediately'' and the reason is shown.)
    let session_opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let opened = session_opened.clone();
    let exit_events = event_tx.clone();
    // `providers/set` was refused (session not open/UI says it).
    let mut provider_rejected: Option<connections::ProviderRejected> = None;
    let outcome = acp::Client
        .v1()
        .connect_with(transport, async |connection| {
            let initialized = with_handshake_timeout(
                "ACP initialize",
                connection.send_request(initialize_request()).block_task(),
            )
            .await?;
            // Method to log in with ACP. If it's empty or there's no one to wait for, `auth_required` is a normal failure.
            let login_choices = if preferences.login_prompt {
                auth_choices(&initialized.auth_methods)
            } else {
                Vec::new()
            };
            // Configuration changes that arrive while waiting for login (carry over to turn queue).
            let mut deferred: std::collections::VecDeque<SessionCommand> =
                std::mem::take(&mut carried);
            // Is this the first instruction in this startup (wait for the list of connectors to be completed only once)?
            let first_prompt = true;
            // Were you logged in before opening this session (informs the UI after opening)?
            let mut logged_in = false;
            // Connect (issue #38 H3): send `providers/set` before `session/new` / `session/load`.
            // For agents that do not advertise, return without opening a session and have them wake up again using env.
            if route == ConnectionRoute::Providers {
                if initialized.agent_capabilities.providers.is_none() {
                    return Ok(Attempt::NeedsEnv);
                }
                if let Some((name, provider)) = preferences.connection.as_ref().and_then(|launch| {
                    launch
                        .provider
                        .as_ref()
                        .map(|provider| (launch.name.as_str(), provider))
                }) {
                    if let Err(error) = set_provider(&connection, provider).await {
                        provider_rejected = Some(connections::ProviderRejected {
                            connection: name.to_string(),
                            reason: error.to_string(),
                        });
                        return Err(error);
                    }
                }
            }
            // `session/load` if you have the last session id and the agent advertised `loadSession`
            // Take over the conversation (SSH You can continue talking in the same thread even after disconnecting or restarting).
            //
            // During load, the agent **plays** the history with `session/update` before responding. crate is
            // Instead of discarding notifications addressed to sessions for which handlers have not been registered, **accumulate them and send them at attach**, so first
            // Attach with a temporary response, receive updates that arrive while waiting for load on your own channel, and discard them
            // = Old conversations are not duplicated in the transcript. At the same time as the response, the part that was ready is also discarded.
            // However, the **status** (command list, conversation name, goal) is not discarded ([`forward_replayed_state`]).
            // It may arrive in the same window as playback, and if you discard it, the `/` completion will be empty until the next update.
            // Only when opening a past conversation on the agent side (`replay_history`), playback is changed to transcript
            // Fold into the item and pass it once after successful load (O15/[`history::ReplayLog`]).
            // If load fails (id is old/record on agent side has disappeared), continue with a new session.
            // However, if the transport is closed, there is no point in continuing, so exit.
            // Copy the MCP server that can be used in this session into the ACP type. **The agent will not give it to you unless you give it to them.
            // I don't see any** (beginning of `mcp` module). If you can't give it to me, don't drop it and let me know.
            let (mcp_servers, skipped_mcp) = mcp::to_acp_servers(
                &preferences.mcp_servers,
                &initialized.agent_capabilities.mcp_capabilities,
            );
            for (name, reason) in &skipped_mcp {
                let message = format!("MCP Failed to pass server '{name}': {}", reason.describe());
                eprintln!("{message}");
                event_tx.unbounded_send(AgentEvent::Notice(message)).ok();
            }

            // preset `_meta`. Use the same thing for new and load (see `preset`'s comment above).
            let session_meta = preferences.preset.to_meta();

            let accepts_images = initialized.agent_capabilities.prompt_capabilities.image;
            let can_load = initialized.agent_capabilities.load_session;
            let resume_id = preferences.resume.clone().filter(|_| can_load);
            let mut resumed_session = None;
            if let Some(previous) = resume_id {
                use futures::future::FutureExt as _;
                // If you are not logged in and load is refused, log in and reread it only once (do not lose the conversation).
                let mut may_retry_load = !login_choices.is_empty();
                loop {
                    let mut replay_log = preferences
                        .replay_history
                        .then(|| history::ReplayLog::new(history::REPLAY_KEEP));
                    // The SDK installs the session route before publishing `session/load`, so replay
                    // notifications sent before the response stay buffered in the session instead of
                    // being dropped (no temporary handler is needed).
                    let setup = connection
                        .load_session_from(
                            v1::LoadSessionRequest::new(previous.clone(), &cwd)
                                .mcp_servers(mcp_servers.clone())
                                .meta(session_meta.clone()),
                        )
                        .block_task()
                        .start_session()
                        .await;
                    match setup {
                        Ok(acp::v1::SessionSetup {
                            mut session,
                            response,
                            ..
                        }) => {
                            // Drain the history replayed while `session/load` was in flight.
                            while let Some(Ok(replayed)) = session.read_update().now_or_never() {
                                forward_replayed_state(replayed, event_tx, replay_log.as_mut())
                                    .await;
                            }
                            if let Some(replay_log) = replay_log.take() {
                                let (items, omitted) = replay_log.finish();
                                event_tx
                                    .unbounded_send(AgentEvent::HistoryReplayed { items, omitted })
                                    .ok();
                            }
                            resumed_session =
                                Some((session, response.modes, response.config_options));
                            break;
                        }
                        Err(error) if acp::is_incoming_transport_closed(&error) => {
                            return Err(error)
                        }
                        Err(error) if may_retry_load && is_auth_required(&error) => {
                            may_retry_load = false;
                            if !wait_for_login(
                                &connection,
                                None,
                                &login_stderr,
                                &login_choices,
                                &mut *command_rx,
                                &mut deferred,
                                event_tx,
                            )
                            .await?
                            {
                                return Ok(Attempt::Finished);
                            }
                            logged_in = true;
                            continue;
                        }
                        Err(error) => {
                            eprintln!(
                                "ACP session/load failed (continue with new session): {error}"
                            );
                        }
                    }
                    break;
                }
            }
            let resumed = resumed_session.is_some();
            let (mut session, modes_state, config_options) = match resumed_session {
                Some(resumed_session) => resumed_session,
                None => {
                    // `start_session` keeps the full response, including `config_options` and `modes`.
                    let setup = loop {
                        let attempt = connection
                            .build_session_from(
                                v1::NewSessionRequest::new(&cwd)
                                    .mcp_servers(mcp_servers.clone())
                                    .meta(session_meta.clone()),
                            )
                            .block_task()
                            .start_session()
                            .await;
                        match attempt {
                            Ok(setup) => break setup,
                            Err(error) if !login_choices.is_empty() && is_auth_required(&error) => {
                                // If the login was successful but declined, write the reason on the card
                                // (Example: I could choose the method, but GEMINI_API_KEY is missing).
                                let detail = logged_in.then(|| auth_failure_text(&error));
                                if !wait_for_login(
                                    &connection,
                                    detail,
                                    &login_stderr,
                                    &login_choices,
                                    &mut *command_rx,
                                    &mut deferred,
                                    event_tx,
                                )
                                .await?
                                {
                                    return Ok(Attempt::Finished);
                                }
                                logged_in = true;
                            }
                            Err(error) => return Err(error),
                        }
                    };
                    let modes_state = setup.response.modes.clone();
                    let config_options = setup.response.config_options.clone();
                    (setup.session, modes_state, config_options)
                }
            };
            opened.store(true, std::sync::atomic::Ordering::SeqCst);
            if logged_in {
                event_tx.unbounded_send(AgentEvent::AuthLoginCompleted).ok();
            }
            // Receive insertion (`_session/steering`) into the running turn. Determine by the actual initialize.
            let steerable = steering_supported(initialized.meta.as_ref());
            event_tx
                .unbounded_send(AgentEvent::SessionStarted {
                    session_id: session.session_id().to_string(),
                    resumed,
                    resumable: can_load,
                    steerable,
                })
                .ok();
            // Entrance of operation to target (`_meta.goal`/O17 in Codex). Play only when advertisements are shown (UI is
            // SessionStarted erases the previous operation, so if there are no ads, no operation will be performed).
            let goal_control = goal_controls(initialized.meta.as_ref());
            if let Some((_, actions)) = goal_control.as_ref() {
                event_tx
                    .unbounded_send(AgentEvent::GoalControls(actions.clone()))
                    .ok();
            }
            // Send the operation to the target (do not wait for the response, the result will arrive by updating `_meta.goal`).
            let session_id_text = session.session_id().to_string();
            let send_goal_action = |action: GoalAction| {
                let Some((method, _)) = goal_control.as_ref() else {
                    return;
                };
                let params = serde_json::json!({
                    "sessionId": session_id_text,
                    "action": action.as_str(),
                });
                match acp::UntypedMessage::new(method, params) {
                    Ok(message) => connection.send_request(message).detach(),
                    Err(error) => eprintln!("Unable to set target operation: {error}"),
                }
            };
            // Send the insert and return the response future (wait for the response in the turn/waiting select).
            let send_steer = |text: String, images: Vec<PromptImage>| {
                use futures::future::FutureExt as _;
                let params = SteerParams {
                    session_id: session_id_text.clone(),
                    prompt: prompt_blocks(text, images, accepts_images, event_tx),
                    meta: serde_json::json!({"steering": {"idleBehavior": "promptRequired"}}),
                };
                match acp::UntypedMessage::new(STEER_METHOD, params) {
                    Ok(message) => connection.send_request(message).block_task().boxed(),
                    Err(error) => futures::future::ready(Err(error)).boxed(),
                }
                .fuse()
            };

            //List of authority modes advertised by the agent Set the current mode to the UI (assemble the selector in the actual mode).
            // If the desired mode is in the ad, set_mode **here** (before the first prompt) and go to the UI
            // Stream the applied current = UI side matching matches and double sending does not occur.
            let advertised = modes_state.as_ref().map(|state| {
                let modes: Vec<(String, String)> = state
                    .available_modes
                    .iter()
                    .map(|mode| (mode.id.to_string(), mode.name.clone()))
                    .collect();
                (modes, state.current_mode_id.to_string())
            });
            if let Some((modes, mut current)) = advertised {
                let desired_id = preferences.mode.as_deref().and_then(|desired| {
                    modes
                        .iter()
                        .find(|(id, _)| id == desired)
                        .map(|(id, _)| id.clone())
                });
                if let Some(desired_id) = desired_id {
                    if desired_id != current
                        && connection
                            .send_request(v1::SetSessionModeRequest::new(
                                session.session_id().clone(),
                                desired_id.clone(),
                            ))
                            .block_task()
                            .await
                            .is_ok()
                    {
                        current = desired_id;
                    }
                }
                event_tx
                    .unbounded_send(AgentEvent::Modes { modes, current })
                    .ok();
            }
            // Adjust configuration options (model/thinking level) to the thread's wishes **before the first prompt**.
            // UI sends `SetConfig` after receiving `Configs`, but with delayed startup it is placed after Prompt
            // Lined up, stacked in deferred during turn = first turn runs with agent default model
            // (The pill is Opus, the response is Fable, the true identity. The same structure as the mode bypass race).
            // Don't send a request that isn't in the ad (UI adopts the ad current and matches the pill).
            // If you send the list after application to the UI, the UI side will match and double submission will not occur.
            if let Some(options) = &config_options {
                let mut configs = map_config_options(options);
                //Model → amount of thought → other order. Changing the model changes the amount of thinking and the presence or absence of Fast mode.
                // Since it changes, redraw the list of responses each time you send one.
                let wishes = [
                    (preferences.model.as_deref())
                        .map(|desired| ConfigWish::Category(ConfigCategory::Model, desired)),
                    (preferences.effort.as_deref())
                        .map(|desired| ConfigWish::Category(ConfigCategory::ThoughtLevel, desired)),
                ]
                .into_iter()
                .flatten()
                .chain(
                    preferences
                        .options
                        .iter()
                        .map(|(config_id, stored)| ConfigWish::Stored(config_id, stored)),
                );
                for wish in wishes {
                    let preferred = match wish {
                        ConfigWish::Category(category, desired) => {
                            find_config_choice(&configs, category, desired)
                        }
                        ConfigWish::Stored(config_id, stored) => {
                            find_stored_config(&configs, config_id, stored)
                        }
                    };
                    let Some(preferred) = preferred.filter(|preferred| !preferred.is_current)
                    else {
                        continue;
                    };
                    if let Ok(response) = connection
                        .send_request(v1::SetSessionConfigOptionRequest::new(
                            session.session_id().clone(),
                            preferred.config_id,
                            preferred.value.to_acp(),
                        ))
                        .block_task()
                        .await
                    {
                        configs = map_config_options(&response.config_options);
                    }
                }
                event_tx.unbounded_send(AgentEvent::Configs(configs)).ok();
            }

            // ID for sending `session/cancel` during turn (`session` is
            // It will be variable borrowed in `read_update`, so make a note of it first).
            let session_id = session.session_id().clone();
            // `deferred`: Queue to avoid dropping non-Cancel commands (model changes, etc.) that arrive during the turn.
            // Process in order after the turn is folded (continue from what arrived while waiting for login).
            // Insertion waiting for response (watch across turns).
            let mut steering = Steering::new();

            run_turns(
                &connection,
                &mut session,
                &mut *command_rx,
                event_tx,
                &mut deferred,
                &mut steering,
                &session_id,
                restarts,
                spawned_at,
                &login_stderr,
                &login_choices,
                send_steer,
                send_goal_action,
                TurnFlags {
                    steerable,
                    watch_connectors,
                    first_prompt,
                    accepts_images,
                },
            )
            .await
        })
        .await;
    // If it crashed before opening (process ended before or after initialize), instead of ACP's "Broken pipe"
    // Use the ending and the end of stderr as reasons (only the agent knows what's wrong).
    if let Some(rejected) = provider_rejected {
        drop(process);
        return Err(anyhow::Error::new(rejected));
    }
    if outcome.is_err() && !session_opened.load(std::sync::atomic::Ordering::SeqCst) {
        if let Some(exited) = startup_exit(&mut process, &secret_env).await {
            drop(process);
            exit_events
                .unbounded_send(AgentEvent::ExitedAtStartup(exited.clone()))
                .ok();
            return Err(anyhow::Error::new(exited));
        }
    }
    let outcome = outcome.context("ACP Session terminated abnormally");

    drop(process);
    outcome
}
