//! Mid-turn steering (`_session/steering`): advertisement, params, outcomes, queue.

use super::*;

/// Extension method for insertion into the running turn (`STEER_METHOD` of claude-agent-acp/codex-acp /
///`SESSION_STEERING_METHOD`). Advertising is [`steering_supported`].
pub(crate) const STEER_METHOD: &str = "_session/steering";

/// Is the **top level** `_meta.steering.supported` of initialize `true` (not inside `agentCapabilities`)?
/// claude-agent-acp 0.81.2 / codex-acp 1.13.1 advertises in this form. No ads except for `true`.
pub(crate) fn steering_supported(meta: Option<&v1::Meta>) -> bool {
    meta.and_then(|meta| meta.get("steering"))
        .and_then(|steering| steering.get("supported"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// params for `_session/steering`. `idleBehavior: promptRequired` says ``If there is no running turn
/// Don't start your own turn, return the sentence" request (claude-agent-acp complies, codex-acp 1.13.1 does not read).
/// Without this, the insertion sent at the end of the turn becomes a turn that mycoder does not know about.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SteerParams {
    pub(crate) session_id: String,
    pub(crate) prompt: Vec<v1::ContentBlock>,
    #[serde(rename = "_meta")]
    pub(crate) meta: serde_json::Value,
}

/// `_session/steering`'s response to [`SteerOutcome`]. unknown outcome (such as `failed` in codex-acp) and
/// Treat error responses as "not received" (change to resend side = do not lose the sentence).
pub(crate) fn steer_outcome(response: Result<serde_json::Value, acp::Error>) -> SteerOutcome {
    match response {
        Ok(response) => match response.get("outcome").and_then(serde_json::Value::as_str) {
            Some("injected") => SteerOutcome::Injected,
            Some("startedNewTurn") => SteerOutcome::StartedTurn,
            Some("promptRequired") => SteerOutcome::TurnOver,
            Some(other) => SteerOutcome::Refused(format!("outcome: {other}")),
            None => SteerOutcome::Refused("There is no outcome".to_string()),
        },
        Err(error) => SteerOutcome::Refused(error.to_string()),
    }
}

/// Merge waiting for response. Send one file per session (codex-acp also handles one file per session),
/// Arrange the items that arrived while you were waiting in `waiting`. The future of the response watches the same thing whether it is a turn or a wait.
/// (responses sent at the end of the turn arrive after the turn).
pub(crate) struct Steering {
    /// The id of the plug-in waiting for a response (`Some` only while `response` is alive).
    pub(crate) in_flight: Option<u64>,
    pub(crate) response: futures::future::Fuse<
        futures::future::BoxFuture<'static, Result<serde_json::Value, acp::Error>>,
    >,
    pub(crate) waiting: std::collections::VecDeque<(u64, String, Vec<PromptImage>)>,
}

impl Steering {
    pub(crate) fn new() -> Self {
        Self {
            in_flight: None,
            response: futures::future::Fuse::terminated(),
            waiting: std::collections::VecDeque::new(),
        }
    }

    /// Received response: Stream the result to the UI. The caller takes the next minute from [`Self::waiting`].
    /// (Send if in turn, [`Self::release_waiting`] if in standby).
    pub(crate) fn settle(
        &mut self,
        response: Result<serde_json::Value, acp::Error>,
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
    ) {
        if let Some(id) = self.in_flight.take() {
            let outcome = steer_outcome(response);
            if let SteerOutcome::Refused(reason) = &outcome {
                eprintln!("Merge not received: {reason}");
            }
            event_tx
                .unbounded_send(AgentEvent::Steered { id, outcome })
                .ok();
        }
    }

    /// The turn has closed: The part that was waiting (not sent yet) is not sent and is returned with "No turn".
    /// The part waiting for the response remains as is (it arrives while waiting).
    pub(crate) fn release_waiting(&mut self, event_tx: &mpsc::UnboundedSender<AgentEvent>) {
        for (id, _, _) in self.waiting.drain(..) {
            event_tx
                .unbounded_send(AgentEvent::Steered {
                    id,
                    outcome: SteerOutcome::TurnOver,
                })
                .ok();
        }
    }
}
