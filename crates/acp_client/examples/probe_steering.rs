//! **End-to-end check of steering injection into a real agent (`_session/steering`)** (ARCHITECTURE §7.6).
//!
//! Without opening a window, run one turn with the same component mycoder uses (`acp_client::run_session_on`): in a scratch folder,
//! ask it to "run `sleep 6` and then answer only ALPHA", and once the shell step starts, send `Steer`
//! ("change to BRAVO"). What to verify:
//! - the advertisement at initialize (`SessionStarted.steerable`)
//! - the injection result (should be `Injected`) and that no `session/cancel` was emitted (this probe does not send one)
//! - that the turn closes as a single turn (i.e. the adapters for Claude / Codex that zeron dropped are not "leaving the turn open")
//!   and how long it takes to close
//! - the answer is BRAVO (injection took effect)
//!
//! Usage: `cargo run -p acp_client --example probe_steering -- "Claude Code" haiku`
//! Arguments: agent display name, model, thinking level (the last two are optional; display name or value_id from the advertisement. To keep billing low,
//! pass a light model and low thinking level). This costs money, so do not run it in CI. Answer shell permission with "Allow this time only"
//! (the only request is `sleep 6`).
//!
//! The adapter is resolved the same way as in mycoder (public registry cache → managed install). To check a specific version,
//! override it with `PROBE_ADAPTER=<adapter executable>` (e.g. `node_modules/.bin/codex-acp` in the npx cache)
//! — relying on resolution would install a missing version (npm install into the app's location).
use acp_client::{AgentEvent, PermissionKind, SessionCommand, SessionPreferences, SteerOutcome};
use futures::StreamExt as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Upper bound from turn start to end (beyond this, report that it did not close).
const TURN_TIMEOUT: Duration = Duration::from_secs(240);
/// Inject once this point is reached even if the shell step never started (fallback when the model did not use a tool).
const STEER_FALLBACK: Duration = Duration::from_secs(20);
/// Delay from the start of the shell step to injection (delivered while `sleep 6` is running).
const STEER_INTO_TOOL: Duration = Duration::from_millis(1500);
/// Time to watch for extra turns or updates after the turn closes.
const QUIET_AFTER_END: Duration = Duration::from_secs(5);

const PROMPT: &str = "Use your shell tool to run exactly `sleep 6` (nothing else). \
When it finishes, reply with exactly one word: ALPHA.";
const STEER: &str =
    "Change of plan: when the command finishes, reply with exactly one word: BRAVO \
(not ALPHA).";

fn main() {
    let mut args = std::env::args().skip(1);
    let label = args.next().unwrap_or_else(|| "Claude Code".to_string());
    let model = args.next();
    let effort = args.next();
    let scratch = std::env::temp_dir().join(format!("mycoder-steer-probe-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).expect("cannot create the scratch folder");

    let host = host::LocalHost::shared();
    let kind = acp_client::AgentKind::by_label(&label).expect("unknown agent");
    let adapter = std::env::var("PROBE_ADAPTER")
        .ok()
        .map(|command| acp_client::AgentOverride {
            command: Some(command),
            ..acp_client::AgentOverride::default()
        });
    let command = kind
        .resolve_command_on(
            host.as_ref(),
            scratch.clone(),
            adapter.as_ref(),
            acp_client::registry::load_cached().as_ref(),
        )
        .expect("resolution failed")
        .expect("agent is not installed");
    println!("launch: {} {:?}", command.path.display(), command.args);
    println!("working folder: {}", scratch.display());

    let preferences = SessionPreferences {
        model,
        effort,
        ..SessionPreferences::default()
    };
    let (command_tx, command_rx) = futures::channel::mpsc::unbounded();
    let (event_tx, mut event_rx) = futures::channel::mpsc::unbounded();
    let session = std::thread::spawn(move || {
        if let Err(error) = futures::executor::block_on(acp_client::run_session_on(
            Arc::clone(&host),
            command,
            preferences,
            command_rx,
            event_tx,
        )) {
            eprintln!("session ended: {error:#}");
        }
    });
    command_tx
        .unbounded_send(SessionCommand::Prompt(PROMPT.to_string()))
        .expect("send channel");

    let mut report = Report::default();
    futures::executor::block_on(async {
        let started = Instant::now();
        loop {
            let deadline = match (report.turn_ended, report.turn_started) {
                (Some(ended), _) => ended + QUIET_AFTER_END,
                (None, Some(turn_started)) => turn_started + TURN_TIMEOUT,
                (None, None) => started + TURN_TIMEOUT,
            };
            // Fallback: inject after a fixed time during the turn even if the shell step never starts.
            if report.steered_at.is_none()
                && report.turn_ended.is_none()
                && report
                    .turn_started
                    .is_some_and(|at| at.elapsed() > STEER_FALLBACK)
            {
                report.steer(&command_tx, "(fallback: the shell step never started)");
            }
            let steer_due = report
                .tool_running_since
                .filter(|_| report.steered_at.is_none() && report.turn_ended.is_none())
                .map(|since| since + STEER_INTO_TOOL);
            let wake = steer_due.map_or(deadline, |due| due.min(deadline));
            let Some(event) = next_before(&mut event_rx, wake).await else {
                if steer_due.is_some_and(|due| Instant::now() >= due) {
                    report.steer(&command_tx, "(while the shell step is running)");
                    continue;
                }
                break;
            };
            match event {
                AgentEvent::SessionStarted {
                    session_id,
                    steerable,
                    ..
                } => {
                    println!("[session] {session_id} steerable={steerable}");
                    report.steerable = Some(steerable);
                }
                AgentEvent::Configs(configs) => {
                    for config in configs {
                        let choices: Vec<&str> = config
                            .choices()
                            .iter()
                            .map(|choice| choice.value_id.as_str())
                            .collect();
                        println!(
                            "[config {:?}] current={:?} choices={choices:?}",
                            config.category,
                            config.current()
                        );
                    }
                }
                AgentEvent::TurnStarted => {
                    report.turns_started += 1;
                    report.turn_started.get_or_insert_with(Instant::now);
                    println!("[turn started] #{}", report.turns_started);
                }
                AgentEvent::ToolStarted(info) => {
                    // Once the shell step starts, wait a little before injecting (we want to deliver it while `sleep 6` is running;
                    // Claude is still writing the call here and starts ~0.3 seconds later.
                    // Codex does not send updates while running, so we anchor to the start).
                    if info.kind == Some(acp_client::ToolCallKind::Execute)
                        && report.tool_running_since.is_none()
                    {
                        report.tool_running_since = Some(Instant::now());
                    }
                    let title = info.title.unwrap_or_default();
                    println!(
                        "[tool] {} {title} {:?} {}",
                        info.id,
                        info.kind,
                        report.since_turn_start()
                    );
                }
                AgentEvent::ToolUpdated(info)
                    if info.completed.is_some() || info.output.is_some() =>
                {
                    let output = info.output.unwrap_or_default();
                    println!(
                        "[tool update] {} completed={:?} {} output={:?}",
                        info.id,
                        info.completed,
                        report.since_turn_start(),
                        output.chars().take(120).collect::<String>()
                    );
                }
                AgentEvent::PermissionRequest {
                    title,
                    options,
                    respond,
                    ..
                } => {
                    let allow = options
                        .iter()
                        .position(|option| option.kind == PermissionKind::Allow)
                        .unwrap_or(0);
                    println!("[permission] {title} → {}", options[allow].label);
                    respond.unbounded_send(allow).ok();
                }
                AgentEvent::AgentChunk(text) => {
                    if report.steer_outcome.is_some() {
                        report.text_after_steer.push_str(&text);
                    }
                    report.text.push_str(&text);
                }
                AgentEvent::Steered { id, outcome } => {
                    println!(
                        "[steered] id={id} {outcome:?} {}",
                        report.since_turn_start()
                    );
                    report.steer_outcome = Some(outcome);
                    report.steer_outcome_at = Some(Instant::now());
                }
                AgentEvent::TurnEnded { reason } => {
                    println!("[turn ended] {reason:?} {}", report.since_turn_start());
                    report.turn_end_reason = Some(reason);
                    report.turn_ended = Some(Instant::now());
                }
                AgentEvent::Failed(error) => {
                    println!("[failed] {error}");
                    report.failed = Some(error);
                    report.turn_ended.get_or_insert_with(Instant::now);
                }
                AgentEvent::Notice(notice) => println!("[notice] {notice}"),
                AgentEvent::SessionLost => {
                    println!("[session lost]");
                    break;
                }
                _ => {}
            }
        }
    });
    drop(command_tx);
    if session.join().is_err() {
        eprintln!("session thread panicked");
    }
    report.print();
    if let Err(error) = std::fs::remove_dir_all(&scratch) {
        eprintln!("cannot remove the scratch folder: {error}");
    }
}

/// Wait for the next event until `deadline` (`None` if none arrives).
async fn next_before(
    event_rx: &mut futures::channel::mpsc::UnboundedReceiver<AgentEvent>,
    deadline: Instant,
) -> Option<AgentEvent> {
    use futures::future::{select, Either};
    let timer = async_io::Timer::at(deadline);
    let next = event_rx.next();
    futures::pin_mut!(timer, next);
    match select(next, timer).await {
        Either::Left((event, _)) => event,
        Either::Right(_) => None,
    }
}

#[derive(Default)]
struct Report {
    steerable: Option<bool>,
    turns_started: usize,
    turn_started: Option<Instant>,
    /// The time the shell step started (the first execution-related `ToolStarted`).
    tool_running_since: Option<Instant>,
    steered_at: Option<Instant>,
    steer_outcome: Option<SteerOutcome>,
    steer_outcome_at: Option<Instant>,
    turn_end_reason: Option<acp_client::TurnEnd>,
    turn_ended: Option<Instant>,
    failed: Option<String>,
    text: String,
    text_after_steer: String,
}

impl Report {
    fn steer(
        &mut self,
        command_tx: &futures::channel::mpsc::UnboundedSender<SessionCommand>,
        when: &str,
    ) {
        println!("[steer] {when} {}", self.since_turn_start());
        self.steered_at = Some(Instant::now());
        command_tx
            .unbounded_send(SessionCommand::Steer {
                id: 1,
                text: STEER.to_string(),
                images: Vec::new(),
            })
            .expect("send channel");
    }

    fn since_turn_start(&self) -> String {
        self.turn_started
            .map(|at| format!("+{:.1}s", at.elapsed().as_secs_f64()))
            .unwrap_or_default()
    }

    fn print(&self) {
        let between = |from: Option<Instant>, to: Option<Instant>| match (from, to) {
            (Some(from), Some(to)) => {
                format!("{:.1}s", to.saturating_duration_since(from).as_secs_f64())
            }
            _ => "—".to_string(),
        };
        println!("\n===== steering injection check =====");
        println!("advertisement (steerable): {:?}", self.steerable);
        println!("turns sent: {} (should stay at 1)", self.turns_started);
        println!("session/cancel: not sent (this probe does not send Cancel)");
        println!(
            "injection result: {:?} (after {} from send)",
            self.steer_outcome,
            between(self.steered_at, self.steer_outcome_at)
        );
        println!(
            "turn end: {:?} (from injection {}, from start {})",
            self.turn_end_reason,
            between(self.steered_at, self.turn_ended),
            between(self.turn_started, self.turn_ended)
        );
        if let Some(error) = &self.failed {
            println!("failure: {error}");
        }
        println!("text after steering: {:?}", self.text_after_steer.trim());
        println!("full text: {:?}", self.text.trim());
        let closed = self.turn_end_reason.is_some();
        let effective = self.text.contains("BRAVO");
        println!(
            "verdict: turn closed={closed} / injection effective (BRAVO)={effective} / extra turns={}",
            self.turns_started > 1
        );
    }
}
