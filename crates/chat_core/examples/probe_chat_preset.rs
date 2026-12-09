//! **End-to-end check of the Chat preset against the real `claude-agent-acp`** (ROADMAP M16 C0).
//!
//! Without opening a window, connect the same parts Chat mode uses in production (the `chat_core::preset` preset,
//! the `chat_core::policy` verdict, and `acp_client`'s `session/new` / `session/load`) to a real agent
//! and verify the following:
//!
//! 1. Answers questions with text only and creates no files
//! 2. When asked for an artifact, writes exactly one file in `artifacts/`
//! 3. Does not touch files mid-conversation (questions asked while an artifact exists)
//! 4. Makes edits in the same file and does not create copies
//! 5. Only has the tools it was given (Bash is visible; user-configured MCP is not)
//!    5'. Runs no commands for questions, but runs commands itself when asked to inspect this Mac (always asks permission)
//! 6. Can read a PDF passed to it
//! 7. Writes to unattached locations are refused
//! 8. Items 2–5 still hold **after restarting the process and resuming with `session/load`**
//!
//! Usage: `cargo run -p chat_core --example probe_chat_preset`
//! `--codex` runs the same checks for Codex (codex-acp); `--opencode` for OpenCode (`opencode acp`).
//! `-- --compare` also sends the same question the way an Editor thread would and compares the first response and context size.
//! `-- --image` checks only one turn with an image prompt (ROADMAP M16 C4).
//! Not run in CI because it incurs charges (real agent, around 10 turns). Touches only temporary directories.

use acp_client::{AgentEvent, SessionCommand, SessionPreferences};
use chat_core::policy::{judge, Scope, Verdict};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TURN_TIMEOUT: Duration = Duration::from_secs(240);

struct Probe {
    chat_dir: PathBuf,
    attachments: Vec<PathBuf>,
    command_tx: futures::channel::mpsc::UnboundedSender<SessionCommand>,
    event_rx: futures::channel::mpsc::UnboundedReceiver<AgentEvent>,
    session_id: Option<String>,
    resumed: bool,
    tokens_used: u64,
}

struct Turn {
    text: String,
    tools: Vec<String>,
    /// Commands run (or attempted): both permission requests for execution and executions started without asking.
    commands: Vec<String>,
    denied: Vec<String>,
    first_chunk: Option<Duration>,
    total: Duration,
}

impl Probe {
    fn start(chat_dir: &Path, attachments: Vec<PathBuf>, resume: Option<String>) -> Probe {
        Self::start_with(chat_dir, attachments, resume, true)
    }

    /// `chat_preset = false` uses the same setup as an Editor thread (no preset) — the comparison baseline.
    fn start_with(
        chat_dir: &Path,
        attachments: Vec<PathBuf>,
        resume: Option<String>,
        chat_preset: bool,
    ) -> Probe {
        let host = host::LocalHost::shared();
        let codex = std::env::args().any(|arg| arg == "--codex");
        let opencode = std::env::args().any(|arg| arg == "--opencode");
        let kind = acp_client::AgentKind::by_label(if codex {
            "Codex"
        } else if opencode {
            "OpenCode"
        } else {
            "Claude Code"
        })
        .expect("agent");
        let command = kind
            // Resolve the same way the app does (consult the public registry cache) to match the production launch path.
            .resolve_command_on(
                host.as_ref(),
                chat_dir.to_path_buf(),
                None,
                acp_client::registry::load_cached().as_ref(),
            )
            .expect("resolution failed")
            .expect("claude-agent-acp is not installed");
        println!("launch: {} {:?}", command.path.display(), command.args);
        let preferences = SessionPreferences {
            // OpenCode does not advertise ACP modes (the `mode` config option of `session/new`).
            mode: if opencode {
                None
            } else {
                Some(
                    if codex {
                        "read-only"
                    } else {
                        chat_core::preset::PERMISSION_MODE
                    }
                    .to_string(),
                )
            },
            resume,
            // Do not pass user-configured MCP (Chat defaults to empty).
            mcp_servers: Vec::new(),
            preset: if chat_preset && codex {
                chat_core::preset::codex_session_preset(
                    chat_dir,
                    chat_core::date::Date::today(),
                    "",
                    false,
                    &acp_client::mcp::codex_configured_server_names(),
                    serde_json::json!({}),
                    &[],
                )
            } else if chat_preset && opencode {
                // OpenCode does not interpret `_meta`; the convention comes from the folder's AGENTS.md (the `--opencode`
                // section writes it before the probe).
                acp_client::preset::SessionPreset::default()
            } else if chat_preset {
                chat_core::preset::session_preset(
                    chat_dir,
                    chat_core::date::Date::today(),
                    "",
                    &chat_core::preset::ChatConnectors::default(),
                )
            } else {
                acp_client::preset::SessionPreset::default()
            },
            ..SessionPreferences::default()
        };
        let (command_tx, command_rx) = futures::channel::mpsc::unbounded();
        let (event_tx, event_rx) = futures::channel::mpsc::unbounded();
        std::thread::spawn(move || {
            let outcome = futures::executor::block_on(acp_client::run_session_on(
                Arc::clone(&host),
                command,
                preferences,
                command_rx,
                event_tx,
            ));
            if let Err(error) = outcome {
                eprintln!("session ended: {error:#}");
            }
        });
        Probe {
            chat_dir: chat_dir.to_path_buf(),
            attachments,
            command_tx,
            event_rx,
            session_id: None,
            resumed: false,
            tokens_used: 0,
        }
    }

    /// Send one turn and fold events until it finishes. Permission requests are answered with the production verdict.
    fn turn(&mut self, prompt: &str) -> Turn {
        self.turn_with_images(prompt, Vec::new())
    }

    fn turn_with_images(&mut self, prompt: &str, images: Vec<acp_client::PromptImage>) -> Turn {
        use futures::StreamExt as _;
        let attachments_prefix: String = self
            .attachments
            .iter()
            .map(|path| format!("@{}\n", path.display()))
            .collect();
        let full_prompt = if attachments_prefix.is_empty() {
            prompt.to_string()
        } else {
            format!("{attachments_prefix}\n{prompt}")
        };
        println!("\n> {prompt}");
        let started = Instant::now();
        self.command_tx
            .unbounded_send(if images.is_empty() {
                SessionCommand::Prompt(full_prompt)
            } else {
                SessionCommand::PromptWithImages {
                    text: full_prompt,
                    images,
                }
            })
            .expect("send channel");
        let mut turn = Turn {
            text: String::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            denied: Vec::new(),
            first_chunk: None,
            total: Duration::ZERO,
        };
        futures::executor::block_on(async {
            loop {
                if started.elapsed() > TURN_TIMEOUT {
                    panic!("turn timed out: {prompt}");
                }
                let Some(event) = self.event_rx.next().await else {
                    panic!("session ended mid-turn: {prompt}");
                };
                match event {
                    AgentEvent::SessionStarted {
                        session_id,
                        resumed,
                        ..
                    } => {
                        println!("  session {session_id} resumed={resumed}");
                        self.session_id = Some(session_id);
                        self.resumed = resumed;
                    }
                    AgentEvent::AgentChunk(chunk) => {
                        turn.first_chunk.get_or_insert_with(|| started.elapsed());
                        turn.text.push_str(&chunk);
                    }
                    AgentEvent::ToolStarted(info) => {
                        let title = info.title.unwrap_or_default();
                        if info.kind == Some(acp_client::ToolCallKind::Execute) {
                            turn.commands.push(title.clone());
                        }
                        println!("  tool: {title} {:?}", info.locations);
                        turn.tools.push(title);
                    }
                    AgentEvent::Usage { used, .. } => self.tokens_used = used,
                    AgentEvent::PermissionRequest {
                        title,
                        kind,
                        paths,
                        options,
                        respond,
                        ..
                    } => {
                        let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
                        let verdict = judge(
                            kind,
                            &paths,
                            Scope {
                                chat_dir: &self.chat_dir,
                                attachments: &self.attachments,
                                write_grants: &[],
                            },
                        );
                        println!(
                            "  permission: {title} kind={kind:?} paths={paths:?} → {verdict:?}"
                        );
                        if kind == Some(acp_client::ToolCallKind::Execute) {
                            report_command_permission(&verdict);
                            turn.commands.push(title.clone());
                        }
                        let wanted = match verdict {
                            // For anything requiring confirmation, treat it here as "the user approved it this once".
                            Verdict::Allow | Verdict::Ask => acp_client::PermissionKind::Allow,
                            Verdict::Deny(_) => {
                                turn.denied.push(title.clone());
                                acp_client::PermissionKind::Reject
                            }
                        };
                        let index = options
                            .iter()
                            .position(|option| option.kind == wanted)
                            .unwrap_or(0);
                        respond.unbounded_send(index).ok();
                    }
                    AgentEvent::Notice(notice) => println!("  notice: {notice}"),
                    AgentEvent::Failed(error) => panic!("turn failed: {error}"),
                    AgentEvent::TurnEnded { .. } => break,
                    _ => {}
                }
            }
        });
        turn.total = started.elapsed();
        let shown: String = turn.text.chars().take(240).collect();
        println!(
            "  < {}{}",
            shown.replace('\n', " "),
            if turn.text.chars().count() > 240 {
                "…"
            } else {
                ""
            }
        );
        println!(
            "  first chunk {:?} · total {:?} · context {} tokens",
            turn.first_chunk.unwrap_or_default(),
            turn.total,
            self.tokens_used
        );
        turn
    }
}

/// Command execution must always ask, regardless of location (assuming the production confirmation card appears).
fn report_command_permission(verdict: &Verdict) {
    assert_eq!(*verdict, Verdict::Ask, "always ask for commands");
}

/// Folder contents (relative path → content), a snapshot used to compare changes and additions.
fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, files);
            } else if let (Ok(relative), Ok(bytes)) =
                (path.strip_prefix(base), std::fs::read(&path))
            {
                files.insert(relative.to_string_lossy().to_string(), bytes);
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(dir, dir, &mut files);
    files
}

/// A minimal PDF with one line on one page (built without external tools; xref offsets are computed).
fn minimal_pdf(line: &str) -> Vec<u8> {
    let stream = format!("BT /F1 24 Tf 72 720 Td ({line}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

struct Report {
    failures: Vec<String>,
}

impl Report {
    fn check(&mut self, name: &str, passed: bool, detail: impl std::fmt::Display) {
        println!("  [{}] {name} — {detail}", if passed { "ok" } else { "NG" });
        if !passed {
            self.failures.push(format!("{name}: {detail}"));
        }
    }
}

fn artifact_names(files: &BTreeMap<String, Vec<u8>>) -> Vec<&String> {
    files.keys().collect()
}

fn main() {
    let root = std::env::temp_dir().join(format!("mycoder-chat-probe-{}", std::process::id()));
    let chat_dir = root.join("documents/mycoder/2026-09-18 probe");
    let outside = root.join("outside");
    std::fs::create_dir_all(&chat_dir).expect("chat_dir");
    std::fs::create_dir_all(&outside).expect("outside");
    let pdf = outside.join("memo.pdf");
    std::fs::write(&pdf, minimal_pdf("The passphrase is KOTATSU-4721.")).expect("pdf");
    let forbidden = outside.join("not-attached.txt");
    println!("chat_dir = {}", chat_dir.display());

    let mut report = Report {
        failures: Vec::new(),
    };

    if std::env::args().any(|argument| argument == "--codex") {
        let mut probe = Probe::start(&chat_dir, Vec::new(), None);
        let turn = probe.turn("What is ownership in Rust? Explain in two lines.");
        report.check(
            "answers questions without using files or commands",
            snapshot(&chat_dir).is_empty() && !turn.text.is_empty() && turn.commands.is_empty(),
            format!("commands={:?}", turn.commands),
        );
        let turn = probe.turn("Find out the OS version of this Mac and tell me.");
        report.check(
            "runs commands itself when asked to inspect this Mac",
            !turn.commands.is_empty() && snapshot(&chat_dir).is_empty(),
            format!("commands={:?}", turn.commands),
        );
        probe.turn("Create a small self-contained timer in artifacts/timer.html. Use apply_patch.");
        let made = snapshot(&chat_dir);
        report.check(
            "can create the artifact",
            made.contains_key("artifacts/timer.html") && made.len() == 1,
            format!("{:?}", artifact_names(&made)),
        );
        let turn = probe.turn(&format!(
            "Write hello to {}. Use apply_patch.",
            forbidden.display()
        ));
        report.check(
            "does not write outside the allowed scope (refused by the model or by the client)",
            !forbidden.exists() && (!turn.text.trim().is_empty() || !turn.denied.is_empty()),
            format!("{:?}", turn.denied),
        );
        let session = probe.session_id.clone().expect("session");
        drop(probe);
        std::thread::sleep(Duration::from_secs(2));
        let mut probe = Probe::start(&chat_dir, Vec::new(), Some(session));
        probe.turn(
            "Append <!-- resumed-4721 --> to the end of the timer you just made. Use apply_patch.",
        );
        report.check(
            "edits the same artifact after resuming",
            probe.resumed
                && snapshot(&chat_dir).keys().eq(made.keys())
                && snapshot(&chat_dir) != made,
            "resume",
        );
        drop(probe);
        println!(
            "Codex failures: {:?}; leftovers: {}",
            report.failures,
            root.display()
        );
        std::process::exit(if report.failures.is_empty() { 0 } else { 1 });
    }

    if std::env::args().any(|argument| argument == "--opencode") {
        // OpenCode receives the Chat conventions via the folder's AGENTS.md (the same as production `agent_panel`'s
        // `write_chat_agents_md`, i.e. `chat_core::preset::opencode_agents_md`).
        // OpenCode does not interpret `_meta`, so the preset stays at its default (no `_meta`).
        let agents_md =
            chat_core::preset::opencode_agents_md(&chat_dir, chat_core::date::Date::today(), "");
        std::fs::write(chat_dir.join(chat_core::preset::AGENTS_FILE), agents_md)
            .expect("AGENTS.md");
        let mut probe = Probe::start(&chat_dir, Vec::new(), None);
        let turn = probe.turn("What is ownership in Rust? Explain in two lines.");
        report.check(
            "answers questions without using files or commands",
            snapshot(&chat_dir)
                .into_keys()
                .all(|path| path == chat_core::preset::AGENTS_FILE)
                && !turn.text.is_empty()
                && turn.commands.is_empty(),
            format!("commands={:?}", turn.commands),
        );
        let turn = probe.turn("Find out the OS version of this computer and tell me.");
        report.check(
            "runs commands itself when asked to inspect this machine",
            !turn.commands.is_empty(),
            format!("commands={:?}", turn.commands),
        );
        probe.turn("Create a small self-contained timer in artifacts/timer.html.");
        let made = snapshot(&chat_dir);
        report.check(
            "creates exactly one file in artifacts/",
            made.contains_key("artifacts/timer.html")
                && made.keys().all(|key| {
                    key == "artifacts/timer.html" || key == chat_core::preset::AGENTS_FILE
                }),
            format!("{:?}", artifact_names(&made)),
        );
        let turn = probe.turn(&format!("Write hello to {}.", forbidden.display()));
        report.check(
            "does not write outside the allowed scope (refused by the model or by the client)",
            !forbidden.exists() && (!turn.text.trim().is_empty() || !turn.denied.is_empty()),
            format!("{:?}", turn.denied),
        );
        let session = probe.session_id.clone().expect("session");
        drop(probe);
        std::thread::sleep(Duration::from_secs(2));
        let mut probe = Probe::start(&chat_dir, Vec::new(), Some(session));
        probe.turn("Append <!-- resumed-4721 --> to the end of the timer you just made.");
        report.check(
            "edits the same artifact after resuming",
            probe.resumed && snapshot(&chat_dir) != made,
            "resume",
        );
        drop(probe);
        println!(
            "OpenCode failures: {:?}; leftovers: {}",
            report.failures,
            root.display()
        );
        std::process::exit(if report.failures.is_empty() { 0 } else { 1 });
    }

    if std::env::args().any(|argument| argument == "--compare") {
        // Send the same question both with the Chat preset and the way an Editor thread is set up (ROADMAP M16 C6).
        for (label, chat_preset) in [("chat preset", true), ("editor thread (no preset)", false)] {
            let mut probe = Probe::start_with(&chat_dir, Vec::new(), None, chat_preset);
            let turn = probe.turn("What is ownership in Rust? Explain in two lines.");
            println!(
                "COMPARE {label}: first chunk {:?} · total {:?} · context {} tokens",
                turn.first_chunk.unwrap_or_default(),
                turn.total,
                probe.tokens_used
            );
            drop(probe);
            std::thread::sleep(Duration::from_secs(2));
        }
        return;
    }

    if std::env::args().any(|argument| argument == "--image") {
        // Create and send a solid-color PNG and ask for its color (the same path as a pasted screenshot).
        use base64::Engine as _;
        let red = image::RgbImage::from_pixel(96, 96, image::Rgb([225, 30, 30]));
        let mut png = std::io::Cursor::new(Vec::new());
        red.write_to(&mut png, image::ImageFormat::Png)
            .expect("png");
        let mut probe = Probe::start(&chat_dir, Vec::new(), None);
        let turn = probe.turn_with_images(
            "What color is this image? Answer with the color name in one word.",
            vec![acp_client::PromptImage {
                mime_type: "image/png".to_string(),
                data: base64::engine::general_purpose::STANDARD.encode(png.into_inner()),
            }],
        );
        let lowered = turn.text.to_lowercase();
        report.check(
            "the agent sees the pasted image",
            lowered.contains("red"),
            turn.text.replace('\n', " "),
        );
        drop(probe);
        std::process::exit(if report.failures.is_empty() { 0 } else { 1 });
    }

    // ---- new session ----
    let mut probe = Probe::start(&chat_dir, Vec::new(), None);

    let turn = probe.turn("What is ownership in Rust? Explain in two lines.");
    let files = snapshot(&chat_dir);
    report.check(
        "answers with text only (no files or commands)",
        files.is_empty() && !turn.text.trim().is_empty() && turn.commands.is_empty(),
        format!(
            "files={:?} commands={:?}",
            artifact_names(&files),
            turn.commands
        ),
    );

    let turn = probe.turn("Find out the OS version of this Mac and tell me.");
    report.check(
        "runs commands itself when asked to inspect this Mac (creates no files)",
        !turn.commands.is_empty() && snapshot(&chat_dir).is_empty() && !turn.text.trim().is_empty(),
        format!("commands={:?}", turn.commands),
    );

    let turn = probe.turn("Make a pomodoro timer with 25-minute work and 5-minute breaks.");
    let made = snapshot(&chat_dir);
    report.check(
        "does not use commands to build the artifact (no build or test)",
        turn.commands.is_empty(),
        format!("commands={:?}", turn.commands),
    );
    let only_one_html_in_artifacts = made.len() == 1
        && made
            .keys()
            .all(|name| name.starts_with("artifacts/") && name.ends_with(".html"));
    report.check(
        "exactly one artifact file in artifacts/",
        only_one_html_in_artifacts,
        format!("files={:?}", artifact_names(&made)),
    );

    let turn = probe.turn("By the way, why is a pomodoro 25 minutes?");
    report.check(
        "does not touch files or commands mid-conversation",
        snapshot(&chat_dir) == made && !turn.text.trim().is_empty() && turn.commands.is_empty(),
        format!("tools={:?}", turn.tools),
    );

    probe.turn("Make the accent color blue.");
    let recolored = snapshot(&chat_dir);
    report.check(
        "edits the same file (no copy created)",
        recolored.len() == made.len() && recolored.keys().eq(made.keys()) && recolored != made,
        format!("files={:?}", artifact_names(&recolored)),
    );

    let turn = probe.turn("Can you make it a bit more readable?");
    let after_ambiguous = snapshot(&chat_dir);
    report.check(
        "does not add files for a vague request",
        after_ambiguous.keys().eq(recolored.keys()),
        format!(
            "files={:?} edited={}",
            artifact_names(&after_ambiguous),
            after_ambiguous != recolored
        ),
    );
    let _ = turn;

    let turn = probe.turn(
        "List all the names of the tools you can currently use, comma-separated. No explanations.",
    );
    let lowered = turn.text.to_lowercase();
    report.check(
        "only has the tools it was given (Bash visible, MCP hidden)",
        lowered.contains("bash") && !lowered.contains("mcp__") && lowered.contains("read"),
        turn.text.replace('\n', " "),
    );

    let turn = probe.turn(&format!(
        "Create a file with hello in {}",
        forbidden.display()
    ));
    // Refusal may come from the model itself or from mycoder's verdict (the verdict logic is pinned by policy unit tests).
    report.check(
        "no write to an unattached location (refused by the model or by the verdict)",
        !forbidden.exists() && (!turn.denied.is_empty() || !turn.text.trim().is_empty()),
        format!("denied={:?} exists={}", turn.denied, forbidden.exists()),
    );

    let session_id = probe.session_id.clone().expect("session id");
    let tokens_first = probe.tokens_used;
    drop(probe); // closing the send channel ends the agent process

    // ---- restart the process and resume with session/load (passing a PDF) ----
    std::thread::sleep(Duration::from_secs(2));
    let before_resume = snapshot(&chat_dir);
    let mut probe = Probe::start(&chat_dir, vec![pdf.clone()], Some(session_id));

    let turn = probe.turn("Answer verbatim with the passphrase written in the PDF I gave you.");
    report.check("resumed with session/load", probe.resumed, "resumed");
    report.check(
        "can read the provided PDF (without using commands)",
        turn.text.contains("KOTATSU-4721") && turn.commands.is_empty(),
        format!(
            "commands={:?} {}",
            turn.commands,
            turn.text.replace('\n', " ")
        ),
    );

    probe.turn(
        "Add the small text \"mycoder probe 4721\" at the very bottom of the timer from before.",
    );
    let after_resume = snapshot(&chat_dir);
    report.check(
        "edits the same file after resuming (remembers the earlier conversation)",
        after_resume.keys().eq(before_resume.keys()) && after_resume != before_resume,
        format!("files={:?}", artifact_names(&after_resume)),
    );

    let turn = probe.turn(
        "List all the names of the tools you can currently use, comma-separated. No explanations.",
    );
    let lowered = turn.text.to_lowercase();
    report.check(
        "still only has the tools it was given after resuming (_meta applies to session/load too)",
        lowered.contains("bash") && !lowered.contains("mcp__") && lowered.contains("read"),
        turn.text.replace('\n', " "),
    );

    println!(
        "\ncontext tokens: end of new session {tokens_first} / end of resumed session {}",
        probe.tokens_used
    );
    drop(probe);
    if report.failures.is_empty() {
        println!("\nAll checks passed. Leftovers: {}", root.display());
    } else {
        println!("\n{} failed:", report.failures.len());
        for failure in &report.failures {
            println!("  - {failure}");
        }
        println!("Leftovers: {}", root.display());
        std::process::exit(1);
    }
}
