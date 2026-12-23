//! Mapping agent messages and `SessionUpdate`s to UI events.

use super::*;

/// Handle one message from the agent (`session/update` notification/Authority confirmation/Elicitation). **During the turn
/// Pass the same path** while waiting — Updates that arrive while waiting are also passed through the same mapping ([`session_update_events`]) as during the turn.
/// Flows to the UI. The request does not return until a response is received; the calling loop also stops accordingly.
/// (Agent side is also waiting).
///
/// The return value is a list of connectors (only if one of them was `system/init` at the beginning of the turn).
pub(crate) async fn handle_session_message(
    message: SessionMessage,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> Result<Option<ConnectorReport>, acp::Error> {
    let SessionMessage::Message(dispatch) = message else {
        // StopReason only flows through `send_prompt`, where it is sent by itself (terminated with PromptFinished)
        // Receive) so it doesn't arrive. Future variants (enums are
        return Ok(None);
    };
    let mut connectors = None;
    acp::util::MatchDispatch::new(dispatch.into_raw())
        .if_notification(async |notification: v1::SessionNotification| {
            session_update_events(notification.update, |event| {
                event_tx.unbounded_send(event).ok();
            });
            Ok(())
        })
        .await
        // SDK `system/init` at the beginning of the turn (only received by the session watching the connector).
        .if_notification(async |notification: ClaudeSdkMessage| {
            if let Some(report) = connector_report(&notification.message) {
                event_tx
                    .unbounded_send(AgentEvent::Connectors(report.clone()))
                    .ok();
                connectors = Some(report);
            }
            Ok(())
        })
        .await
        // Handle the **request** (authority confirmation) from the agent. This await will not return until a response is received.
        .if_request(
            async |request: v1::RequestPermissionRequest,
                   responder: acp::Responder<v1::RequestPermissionResponse>| {
                handle_permission_request(request, responder, event_tx).await
            },
        )
        .await
        // Elicitation (question with multiple choice). As with permission confirmation, await does not return until a response is received.
        .if_request(
            async |request: v1::CreateElicitationRequest,
                   responder: acp::Responder<v1::CreateElicitationResponse>| {
                handle_elicitation_request(request, responder, event_tx).await
            },
        )
        .await
        .otherwise_ignore()?;
    Ok(connectors)
}

/// Out of the history played by `session/load`, only the **state** ([`is_session_state_event`]) is sent to the UI.
/// The main text/tool ​​calls will be listed twice in the transcript, so don't stream it — if `replay` exists, fold it there
/// (When opening a past conversation on the agent side/O15). Requests are not expected during playback; if one
/// arrives, it is answered with `-32601` (`otherwise_ignore`), which agents treat as unsupported.
pub(crate) async fn forward_replayed_state(
    message: SessionMessage,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
    replay: Option<&mut history::ReplayLog>,
) {
    let SessionMessage::Message(dispatch) = message else {
        return;
    };
    let result = acp::util::MatchDispatch::new(dispatch.into_raw())
        .if_notification(async |notification: v1::SessionNotification| {
            if let Some(replay) = replay {
                replay.push(notification.update.clone());
            }
            session_update_events(notification.update, |event| {
                if is_session_state_event(&event) {
                    event_tx.unbounded_send(event).ok();
                }
            });
            Ok(())
        })
        .await
        .otherwise_ignore();
    if let Err(error) = result {
        eprintln!("Unable to read updates during session/load playback: {error}");
    }
}

/// Is this an event that carries the **state** of the session instead of the body of the conversation (something that doesn't get thrown away even during playback)?
pub(crate) fn is_session_state_event(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::Commands(_) | AgentEvent::TitleChanged(_) | AgentEvent::GoalChanged(_)
    )
}

/// Reduce the start of a tool call (`ToolCall`) to [`ToolCallInfo`] (the same reduction live and in replay).
pub(crate) fn tool_call_info(tool_call: v1::ToolCall) -> ToolCallInfo {
    ToolCallInfo {
        id: tool_call.tool_call_id.0.to_string(),
        title: Some(tool_call.title),
        kind: Some(map_tool_kind(tool_call.kind)),
        locations: tool_locations(&tool_call.locations),
        diffs: tool_diffs(&tool_call.content),
        output: tool_output(&tool_call.content),
        completed: tool_completed(tool_call.status),
        parent: subagent_parent(tool_call.meta.as_ref()),
    }
}

/// Simplify one `SessionUpdate` of ACP to [`AgentEvent`] for UI and pass it to `emit` (do not output to UI)
/// Pass nothing for type). The same mapping is used during turn, standby, and `session/load` playback.
/// Two items may appear from one item (when the conversation name and goal are listed in the same `SessionInfoUpdate`).
pub(crate) fn session_update_events(update: v1::SessionUpdate, mut emit: impl FnMut(AgentEvent)) {
    match update {
        v1::SessionUpdate::AgentMessageChunk(v1::ContentChunk {
            content: v1::ContentBlock::Text(text),
            ..
        }) => emit(AgentEvent::AgentChunk(text.text)),
        v1::SessionUpdate::AgentThoughtChunk(v1::ContentChunk {
            content: v1::ContentBlock::Text(text),
            ..
        }) => emit(AgentEvent::ThoughtChunk(text.text)),
        v1::SessionUpdate::ToolCall(tool_call) => {
            emit(AgentEvent::ToolStarted(tool_call_info(tool_call)))
        }
        v1::SessionUpdate::ToolCallUpdate(update) => {
            let content = update.fields.content.as_deref().unwrap_or(&[]);
            emit(AgentEvent::ToolUpdated(ToolCallInfo {
                id: update.tool_call_id.0.to_string(),
                title: update.fields.title.clone(),
                kind: update.fields.kind.map(map_tool_kind),
                locations: update
                    .fields
                    .locations
                    .as_deref()
                    .map(tool_locations)
                    .unwrap_or_default(),
                diffs: tool_diffs(content),
                output: tool_output(content),
                completed: update.fields.status.and_then(tool_completed),
                parent: subagent_parent(update.meta.as_ref()),
            }));
        }
        v1::SessionUpdate::UsageUpdate(update) => {
            emit(AgentEvent::Usage {
                used: update.used,
                size: update.size,
            });
            // Cumulative cost of the conversation (Claude is only added to the result of the turn). Negative/NaN values ​​are discarded.
            if let Some(cost) = update.cost {
                if cost.amount.is_finite() && cost.amount >= 0.0 {
                    emit(AgentEvent::SessionCost {
                        amount: cost.amount,
                        currency: cost.currency,
                    });
                }
            }
            // Rate limit for Claude (relay for `rate_limit_event`).
            if let Some(limits) = update
                .meta
                .as_ref()
                .and_then(|meta| meta.get("_claude/rateLimit"))
                .and_then(usage::rate_limits_from_claude)
            {
                emit(AgentEvent::RateLimits(limits));
            }
        }
        v1::SessionUpdate::CurrentModeUpdate(update) => {
            emit(AgentEvent::ModeChanged(update.current_mode_id.to_string()))
        }
        v1::SessionUpdate::ConfigOptionUpdate(update) => emit(AgentEvent::Configs(
            map_config_options(&update.config_options),
        )),
        v1::SessionUpdate::Plan(plan) => {
            let items = plan
                .entries
                .iter()
                .map(|entry| PlanItem {
                    content: entry.content.clone(),
                    status: match entry.status {
                        v1::PlanEntryStatus::InProgress => PlanStatus::InProgress,
                        v1::PlanEntryStatus::Completed => PlanStatus::Completed,
                        // Pending Future unknown values ​​are treated as unstarted (non_exhaustive).
                        _ => PlanStatus::Pending,
                    },
                })
                .collect();
            emit(AgentEvent::Plan(items));
        }
        // The list is delivered in its entirety each time (not a difference) = it is passed as is in a form that can be used for replacement.
        v1::SessionUpdate::AvailableCommandsUpdate(update) => emit(AgentEvent::Commands(
            update
                .available_commands
                .into_iter()
                .map(slash_command_from)
                .collect(),
        )),
        v1::SessionUpdate::SessionInfoUpdate(update) => {
            // `title` is different from "not present (undefined)" and "deleted (null)". Notifications only for `_meta` (Claude's
            // Since names should not be deleted in file change reports, goals, etc.), nothing is output if they are undefined.
            match update.title {
                acp::schema::MaybeUndefined::Value(title) => {
                    emit(AgentEvent::TitleChanged(Some(title)))
                }
                acp::schema::MaybeUndefined::Null => emit(AgentEvent::TitleChanged(None)),
                acp::schema::MaybeUndefined::Undefined => {}
            }
            if let Some(goal) = update.meta.as_ref().and_then(|meta| meta.get("goal")) {
                emit(AgentEvent::GoalChanged(goal_from_meta(goal)));
            }
        }
        _ => {}
    }
}
