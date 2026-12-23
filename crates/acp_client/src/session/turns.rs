//! The turn loop: prompt, updates, steering, cancel, and connector restarts.

use super::*;
use std::collections::VecDeque;

/// Booleans that shape one turn loop, grouped so the signature stays readable.
#[derive(Clone, Copy, Default)]
pub(crate) struct TurnFlags {
    pub steerable: bool,
    pub watch_connectors: bool,
    pub first_prompt: bool,
    pub accepts_images: bool,
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_turns(
    connection: &acp::v1::ConnectionTo<acp::Agent>,
    session: &mut acp::v1::ActiveSession<'_, acp::Agent>,
    command_rx: &mut mpsc::UnboundedReceiver<SessionCommand>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
    deferred: &mut VecDeque<SessionCommand>,
    steering: &mut Steering,
    session_id: &v1::SessionId,
    restarts: usize,
    spawned_at: std::time::Instant,
    login_stderr: &host::StderrTail,
    login_choices: &[AuthChoice],
    send_steer: impl Fn(
        String,
        Vec<PromptImage>,
    ) -> futures::future::Fuse<
        futures::future::BoxFuture<'static, Result<serde_json::Value, acp::Error>>,
    >,
    send_goal_action: impl Fn(GoalAction),
    mut flags: TurnFlags,
) -> Result<Attempt, acp::Error> {
    // Handle instructions from the UI (prompt/mode change) in a single channel.
    loop {
        let session_command = match deferred.pop_front() {
            Some(command) => command,
            None => {
                // Keep an eye on transport's EOF even while waiting. If you wait only for command, SSH will disconnect.
                // Even if the agent disappears, you won't notice it until the next send, and only after sending
                // Becomes "Incoming transport closed" (part of 2026-09-08's report).
                //
                // Also read updates from the agent while waiting (pass through the same path as during the turn). command
                // The list usually arrives immediately after `session/new`, and the conversation name arrives a few seconds after the end of the turn.
                // If you don't read it, the UI won't reach the beginning of the next prompt (O2). Read updates first
                // Same reason as during turn (don't postpone updates that arrived before the sent prompt).
                use futures::future::FutureExt as _;
                let idle_event = {
                    let update = session.read_update().fuse();
                    let next_command = command_rx.next().fuse();
                    let closed = connection.incoming_closed().fuse();
                    futures::pin_mut!(update, next_command, closed);
                    futures::select_biased! {
                        update = update => IdleEvent::Update(Box::new(update)),
                        response = &mut steering.response => IdleEvent::Steered(response),
                        command = next_command => IdleEvent::Command(command),
                        _ = closed => IdleEvent::Closed,
                    }
                };
                match idle_event {
                    IdleEvent::Update(result) => match *result {
                        Ok(message) => {
                            handle_session_message(message, event_tx).await?;
                            continue;
                        }
                        Err(error) => {
                            if acp::is_incoming_transport_closed(&error) {
                                event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                                break;
                            }
                            // The update channel is broken (this will not happen as long as the session lasts). Even if I reread it
                            // Since the same failure returns immediately, close the session without letting it run idly.
                            return Err(error);
                        }
                    },
                    // Insertion response sent at turn close. Even if there is a waiting period, it is already
                    // Since there is no turn, return without sending.
                    IdleEvent::Steered(response) => {
                        if response
                            .as_ref()
                            .is_err_and(acp::is_incoming_transport_closed)
                        {
                            event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                            break;
                        }
                        steering.settle(response, event_tx);
                        steering.release_waiting(event_tx);
                        continue;
                    }
                    IdleEvent::Command(Some(command)) => command,
                    // UI drops the send handle = this session is over.
                    IdleEvent::Command(None) => break,
                    IdleEvent::Closed => {
                        // Delete any updates that arrived just before closing (conversation names, etc.) without missing them, then fold.
                        while let Some(Ok(message)) = session.read_update().now_or_never() {
                            if let Err(error) = handle_session_message(message, event_tx).await {
                                eprintln!("Unable to process update immediately before disconnect: {error}");
                            }
                        }
                        event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                        break;
                    }
                }
            }
        };
        let (prompt, images) = match session_command {
            SessionCommand::Prompt(prompt) => (prompt, Vec::new()),
            SessionCommand::PromptWithImages { text, images } => (text, images),
            // Cancel outside the turn is silently discarded since there is nothing to fold.
            SessionCommand::Cancel => continue,
            // Login when the token expires in the open session. Once passed, the UI will resend the last utterance.
            SessionCommand::Authenticate(method_id) => {
                match run_login(
                    connection,
                    method_id,
                    login_stderr,
                    login_choices,
                    &mut *command_rx,
                    deferred,
                    event_tx,
                )
                .await?
                {
                    LoginOutcome::Completed => {
                        event_tx.unbounded_send(AgentEvent::AuthLoginCompleted).ok();
                    }
                    LoginOutcome::Failed(reason) => {
                        event_tx
                            .unbounded_send(AgentEvent::AuthRequired {
                                choices: login_choices.to_vec(),
                                detail: Some(reason),
                            })
                            .ok();
                    }
                    LoginOutcome::Abandoned => break,
                }
                continue;
            }
            // There is no turn to insert. Return without sending (UI resends as normal send).
            SessionCommand::Steer { id, .. } => {
                event_tx
                    .unbounded_send(AgentEvent::Steered {
                        id,
                        outcome: SteerOutcome::TurnOver,
                    })
                    .ok();
                continue;
            }
            SessionCommand::Goal(action) => {
                send_goal_action(action);
                continue;
            }
            SessionCommand::SetMode(mode_id) => {
                connection
                    .send_request(v1::SetSessionModeRequest::new(
                        session.session_id().clone(),
                        mode_id,
                    ))
                    .block_task()
                    .await
                    .ok();
                continue;
            }
            SessionCommand::SetConfig { config_id, value } => {
                // Change model/thinking level/Fast mode etc. The response is an updated list, so it will be reflected on the UI.
                if let Ok(response) = connection
                    .send_request(v1::SetSessionConfigOptionRequest::new(
                        session.session_id().clone(),
                        config_id,
                        value.to_acp(),
                    ))
                    .block_task()
                    .await
                {
                    event_tx
                        .unbounded_send(AgentEvent::Configs(map_config_options(
                            &response.config_options,
                        )))
                        .ok();
                }
                continue;
            }
        };
        // Don't use `Session::send_prompt`: it spawns the response handler as an in-connection task
        // so that if the agent returns an error response (e.g. API disconnected from streaming)
        // The connection driver crashes via the task actor, resulting in "ACP session abnormally terminated".
        // If you send it yourself and wait for the response in the turn loop, you can limit the failure to just that turn.
        // (A response is returned = the connection and process are alive, so the session can be maintained and retransmitted).
        // The session that monitors the connector makes the immediate instruction wait until the list is complete
        // ([`connector_grace`]). If it happens while you're waiting ahead or typing, there's usually no time left.
        if flags.watch_connectors && std::mem::take(&mut flags.first_prompt) {
            let grace = connector_grace(restarts);
            let waited = spawned_at.elapsed();
            if waited < grace {
                let rest = grace - waited;
                blocking::unblock(move || std::thread::sleep(rest)).await;
            }
        }
        // Write down the instructions before sending so that you can resend the same instructions when you wake up again.
        let resend = flags.watch_connectors.then(|| {
            if images.is_empty() {
                SessionCommand::Prompt(prompt.clone())
            } else {
                SessionCommand::PromptWithImages {
                    text: prompt.clone(),
                    images: images.clone(),
                }
            }
        });
        // The turn I decided to restart. Subsequent updates will not be sent to the UI (they will be sent to the destination where they will be discarded), but at the end.
        // Return [`Attempt::Restart`]. Since there is no one to answer the question about authority, it will be treated as canceled.
        let mut restarting = false;
        let (discard_tx, _discarded) = mpsc::unbounded::<AgentEvent>();
        let prompt_response = connection
            .send_request(v1::PromptRequest::new(
                session_id.clone(),
                prompt_blocks(prompt, images, flags.accepts_images, event_tx),
            ))
            .block_task()
            .fuse();
        futures::pin_mut!(prompt_response);
        // This is where the real turn begins. In the UI, including the second run from deferred.
        // Make running stand up (to block the loss of optimistic UI). Pairs with TurnEnded.
        event_tx.unbounded_send(AgentEvent::TurnStarted).ok();
        loop {
            // Agent update, merge response, prompt response, and UI command **simultaneously**
            // wait. If you don't do this, you won't be able to receive cancel during your turn (while waiting at `read_update`).
            // Since `read_update` is a channel reception, even if future is discarded midway, it will not be missed.
            // `select_biased!` order (ARCHITECTURE §7.6):
            // - Updates first: There are unprocessed updates left on the channel when the response (termination) arrives.
            // (the response is the last on the stream, but both become ready at the same time),
            // A fair select will miss the last chunk.
            // - Merge response before prompt response: If they arrive at the same time, insert the merged sentence
            // Put it before the end of the turn (the UI goes into the transcript there).
            // - Prompt response before command: `Steer` even though the end is at hand
            // Don't send it to the finished turn (codex-acp makes it your turn).
            let turn_event = {
                use futures::future::FutureExt as _;
                let update = session.read_update().fuse();
                let command = command_rx.next().fuse();
                futures::pin_mut!(update, command);
                futures::select_biased! {
                    update = update => TurnEvent::Update(Box::new(update)),
                    response = &mut steering.response => TurnEvent::Steered(response),
                    result = prompt_response => TurnEvent::PromptFinished(result),
                    command = command => TurnEvent::Command(command),
                }
            };
            let update = match turn_event {
                TurnEvent::Command(Some(SessionCommand::Cancel)) => {
                    // People stopped it. Even if you are in the middle of raising it again, fold it normally without sending it again.
                    restarting = false;
                    // Since this is a notification, there is no response. agent `StopReason::Cancelled`
                    // Return and fold the turn → TurnEnded flows in the StopReason branch below.
                    connection
                        .send_notification(v1::CancelNotification::new(session_id.clone()))
                        .ok();
                    continue;
                }
                // Send the target's operation without waiting (use this only when you want to stop the turn the target is running on its own).
                TurnEvent::Command(Some(SessionCommand::Goal(action))) => {
                    send_goal_action(action);
                    continue;
                }
                // Insertion into the running turn. Don’t deferred — if you wait, your turn will end.
                // It arrives after you close it, so there's no point in plugging it in. Do not send to agents without advertising.
                TurnEvent::Command(Some(SessionCommand::Steer { id, text, images })) => {
                    if !flags.steerable {
                        event_tx
                            .unbounded_send(AgentEvent::Steered {
                                id,
                                outcome: SteerOutcome::Refused(
                                    "This agent does not advertise merges".to_string(),
                                ),
                            })
                            .ok();
                    } else if steering.in_flight.is_some() {
                        steering.waiting.push_back((id, text, images));
                    } else {
                        steering.in_flight = Some(id);
                        steering.response = send_steer(text, images);
                    }
                    continue;
                }
                TurnEvent::Steered(response) => {
                    if response
                        .as_ref()
                        .is_err_and(acp::is_incoming_transport_closed)
                    {
                        event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                        return Ok(Attempt::Finished);
                    }
                    steering.settle(response, event_tx);
                    // Send the next item you were waiting for (still in turn).
                    if let Some((id, text, images)) = steering.waiting.pop_front() {
                        steering.in_flight = Some(id);
                        steering.response = send_steer(text, images);
                    }
                    continue;
                }
                // Model changes etc. during a turn are processed after folding (so that they are not missed).
                TurnEvent::Command(Some(other)) => {
                    deferred.push_back(other);
                    continue;
                }
                // UI dropped. Fold the turn and go through the outside.
                TurnEvent::Command(None) => break,
                TurnEvent::Update(result) => match *result {
                    Ok(update) => update,
                    Err(error) => {
                        if acp::is_incoming_transport_closed(&error) {
                            event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                            return Ok(Attempt::Finished);
                        }
                        steering.release_waiting(event_tx);
                        event_tx
                            .unbounded_send(AgentEvent::Failed(error.to_string()))
                            .ok();
                        break;
                    }
                },
                // End of turn. Interruption (rejection/cancellation) is considered a "ending that requires caution"
                // Distinguish. Reaching the upper limit and unknown variants are treated as completed (conversation can continue).
                TurnEvent::PromptFinished(Ok(_)) | TurnEvent::PromptFinished(Err(_))
                    if restarting =>
                {
                    steering.release_waiting(event_tx);
                    if let Some(resend) = resend {
                        deferred.push_front(resend);
                    }
                    return Ok(Attempt::Restart {
                        session_id: session_id.to_string(),
                        pending: std::mem::take(&mut *deferred),
                    });
                }
                TurnEvent::PromptFinished(Ok(response)) => {
                    let end = match response.stop_reason {
                        v1::StopReason::Refusal | v1::StopReason::Cancelled => TurnEnd::Interrupted,
                        _ => TurnEnd::Completed,
                    };
                    // Token used this turn (O11). The UI is written in the ledger along with the cost using TurnEnded.
                    if let Some(tokens) = response
                        .meta
                        .as_ref()
                        .and_then(usage::turn_tokens_from_quota)
                    {
                        event_tx.unbounded_send(AgentEvent::TurnUsage(tokens)).ok();
                    }
                    // Inserts that have not yet been sent will not be sent in the closed turn (the UI will resend them).
                    // Waiting for a response will arrive while waiting.
                    steering.release_waiting(event_tx);
                    event_tx
                        .unbounded_send(AgentEvent::TurnEnded { reason: end })
                        .ok();
                    break;
                }
                // prompt ended with an error response (e.g. "Connection closed mid-response" =
                // API streaming disconnect). Failed drops running on the UI side.
                // Terminal event that causes an error in transcript. Fold this turn only and go to the outer loop
                // Go back and maintain the session (user can resend in the same thread).
                TurnEvent::PromptFinished(Err(error)) => {
                    if acp::is_incoming_transport_closed(&error) {
                        // Agent disappeared (process terminated/SSH disconnected). This session
                        // Never respond again (crate immediately responds to request after EOF with the same error)
                        // Drop), so not only turns but also sessions are folded. If you maintain
                        // "Incoming transport closed" keeps returning every time I send something
                        // (reported by 2026-09-08). The UI uses SessionLost to discard the transmission path and
                        //Restart on next transmission.
                        event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                        return Ok(Attempt::Finished);
                    }
                    steering.release_waiting(event_tx);
                    event_tx
                        .unbounded_send(AgentEvent::Failed(error.to_string()))
                        .ok();
                    // Login expired in a running session. Show them the method and let them choose again.
                    if !login_choices.is_empty() && is_auth_required(&error) {
                        event_tx
                            .unbounded_send(AgentEvent::AuthRequired {
                                choices: login_choices.to_vec(),
                                detail: None,
                            })
                            .ok();
                    }
                    break;
                }
            };
            // Handle notifications (text, tools, status) and requests (authority confirmation, elicitation). The request is
            // Do not return until a response = turn is correctly blocked (agent side is also waiting).
            let sink = if restarting { &discard_tx } else { event_tx };
            let report = handle_session_message(update, sink).await?;
            let Some(report) = report.filter(|_| flags.watch_connectors && !restarting) else {
                continue;
            };
            if report.any_listed() {
                remember_connectors(true);
            }
            match judge_connectors(&report, connectors_expected(), restarts) {
                ConnectorVerdict::Fine => {}
                ConnectorVerdict::Restart => {
                    eprintln!(
                        "None of claude.ai's connectors can be used (restarted {} times)",
                        restarts + 1
                    );
                    restarting = true;
                    connection
                        .send_notification(v1::CancelNotification::new(session_id.clone()))
                        .ok();
                    event_tx
                        .unbounded_send(AgentEvent::ConnectorsReconnecting)
                        .ok();
                }
                ConnectorVerdict::GiveUp => {
                    // Even if I wake it up again, it's still empty = maybe it really isn't there (I removed it). I won't wait next time.
                    remember_connectors(false);
                    event_tx
                        .unbounded_send(AgentEvent::ConnectorsUnavailable)
                        .ok();
                }
            }
        }
    }
    Ok(Attempt::Finished)
}

/// Prompt to ACP's content block column. Place the image **before** the main text ("About this image...")
/// The order in which the following sentences can be read naturally). Don't send it to an agent who won't accept it, and don't just drop it silently.
///
/// **slash commands (`/compact`, etc.) should be sent with only one block of text** (no images or attachments).
/// It is the responsibility of the UI side = agent_panel to not add it). Each agent has a "block that can be read as a command".
/// Difference, multiple blocks are not compatible: Claude Code is the **last** block (CLI input processing),
/// Partial judgment of `claude-agent-acp` and `codex-acp` look at the **first** block. One block will work on both.
pub(crate) fn prompt_blocks(
    text: String,
    images: Vec<PromptImage>,
    accepts_images: bool,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> Vec<v1::ContentBlock> {
    let mut blocks: Vec<v1::ContentBlock> = Vec::new();
    if accepts_images {
        blocks.extend(images.into_iter().map(|image| {
            v1::ContentBlock::Image(v1::ImageContent::new(image.data, image.mime_type))
        }));
    } else if !images.is_empty() {
        event_tx
            .unbounded_send(AgentEvent::Notice(
                "This agent cannot accept images, so I sent them without them.".to_string(),
            ))
            .ok();
    }
    blocks.push(text.into());
    blocks
}
