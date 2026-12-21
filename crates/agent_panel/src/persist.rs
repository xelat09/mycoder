//! Serialized background writes to the local DB.
//!
//! UI call sites enqueue owned data; one background task applies the jobs in order on the storage
//! worker, so the UI thread never blocks and older writes cannot overtake newer ones. Results that
//! the UI still needs (the saved turn id of a running shell row) come back over a second channel.

use storage::Storage;

/// One saved turn, captured from a thread entry.
pub(crate) struct PersistTurn {
    pub(crate) entry_index: usize,
    pub(crate) role: String,
    pub(crate) content: String,
    /// `ShellRun::id` when the entry is a running shell row (the UI remembers the saved row by it).
    pub(crate) shell_run_id: Option<u64>,
}

/// One DB write, owned so it can cross to the background executor.
pub(crate) enum PersistJob {
    Turns {
        thread_id: String,
        turns: Vec<PersistTurn>,
    },
    ThreadMeta {
        id: String,
        name: String,
        color_index: i64,
        project: String,
        branch: Option<String>,
        agent: Option<String>,
        model: Option<String>,
        tokens_used: i64,
        tokens_max: i64,
    },
    ChatState {
        thread_id: String,
        dir: Option<String>,
        attachments: Vec<String>,
        grants: Vec<String>,
    },
    ChatPinned {
        thread_id: String,
        pinned: bool,
    },
    Session {
        thread_id: String,
        session_id: String,
    },
    Muted {
        thread_id: String,
        muted: bool,
    },
    Unseen {
        thread_id: String,
        /// `None` = seen, `Some(false)` = unread done, `Some(true)` = unread interrupted.
        interrupted: Option<bool>,
    },
    Archive {
        thread_id: String,
        archived: bool,
    },
    CustomName {
        thread_id: String,
    },
    /// Signals when every write queued before it has been applied (probe/test bookkeeping).
    Barrier(futures::channel::oneshot::Sender<()>),
}

/// What the worker reports back after inserting turns.
pub(crate) enum PersistOutcome {
    TurnSaved {
        thread_id: String,
        entry_index: usize,
        shell_run_id: Option<u64>,
        turn_id: i64,
    },
    TurnFailed {
        thread_id: String,
        error: String,
    },
}

impl PersistJob {
    /// Apply the job. Runs on the background executor, never the UI thread.
    pub(crate) fn apply(
        self,
        storage: &Storage,
        outcomes: &futures::channel::mpsc::UnboundedSender<PersistOutcome>,
    ) {
        match self {
            PersistJob::Turns { thread_id, turns } => {
                for turn in turns {
                    match storage.insert_turn(&thread_id, &turn.role, &turn.content) {
                        Ok(turn_id) => {
                            let _ = outcomes.unbounded_send(PersistOutcome::TurnSaved {
                                thread_id: thread_id.clone(),
                                entry_index: turn.entry_index,
                                shell_run_id: turn.shell_run_id,
                                turn_id,
                            });
                        }
                        Err(error) => {
                            let _ = outcomes.unbounded_send(PersistOutcome::TurnFailed {
                                thread_id: thread_id.clone(),
                                error: format!("{error:#}"),
                            });
                            return; // do not write later turns out of order
                        }
                    }
                }
            }
            PersistJob::ThreadMeta {
                id,
                name,
                color_index,
                project,
                branch,
                agent,
                model,
                tokens_used,
                tokens_max,
            } => {
                if let Err(error) = storage.upsert_thread(
                    &id,
                    &name,
                    color_index,
                    &project,
                    branch.as_deref(),
                    agent.as_deref(),
                    model.as_deref(),
                    tokens_used,
                    tokens_max,
                ) {
                    eprintln!("Failed to persist the thread: {error:#}");
                }
            }
            PersistJob::ChatState {
                thread_id,
                dir,
                attachments,
                grants,
            } => {
                if let Err(error) =
                    storage.set_thread_chat(&thread_id, dir.as_deref(), &attachments, &grants)
                {
                    eprintln!("Failed to save chat state: {error:#}");
                }
            }
            PersistJob::ChatPinned { thread_id, pinned } => {
                if let Err(error) = storage.set_thread_chat_pinned(&thread_id, pinned) {
                    eprintln!("Failed to save pin: {error:#}");
                }
            }
            PersistJob::Session {
                thread_id,
                session_id,
            } => {
                if let Err(error) = storage.set_thread_session(&thread_id, &session_id) {
                    eprintln!("Failed to save the agent session: {error:#}");
                }
            }
            PersistJob::Muted { thread_id, muted } => {
                if let Err(error) = storage.set_thread_muted(&thread_id, muted) {
                    eprintln!("Failed to save the mute mark: {error:#}");
                }
            }
            PersistJob::Unseen {
                thread_id,
                interrupted,
            } => {
                if let Err(error) = storage.set_thread_unseen(&thread_id, interrupted) {
                    eprintln!("Failed to save the unseen mark: {error:#}");
                }
            }
            PersistJob::Archive {
                thread_id,
                archived,
            } => {
                let result = if archived {
                    storage.archive_thread(&thread_id)
                } else {
                    storage.unarchive_thread(&thread_id)
                };
                if let Err(error) = result {
                    eprintln!("Failed to save the thread archive mark: {error:#}");
                }
            }
            PersistJob::CustomName { thread_id } => {
                if let Err(error) = storage.set_thread_name_custom(&thread_id, true) {
                    eprintln!("Failed to save the manual thread-name mark: {error:#}");
                }
            }
            PersistJob::Barrier(sender) => {
                let _ = sender.send(());
            }
        }
    }
}

/// The write side of the queue, held by the panel.
#[derive(Clone)]
pub(crate) struct PersistQueue {
    jobs: futures::channel::mpsc::UnboundedSender<PersistJob>,
}

impl PersistQueue {
    /// Queue a write. Dropped silently when the panel (and so the worker) is gone.
    pub(crate) fn send(&self, job: PersistJob) {
        let _ = self.jobs.unbounded_send(job);
    }

    /// Resolves once every write queued before it has been applied.
    pub(crate) fn barrier(&self) -> futures::channel::oneshot::Receiver<()> {
        let (sender, receiver) = futures::channel::oneshot::channel();
        self.send(PersistJob::Barrier(sender));
        receiver
    }

    /// Start the worker. The returned receiver carries saved turn ids; the caller consumes it on the
    /// UI executor (it must not update the UI from a background thread).
    pub(crate) fn start(
        storage: Storage,
        executor: &gpui::BackgroundExecutor,
    ) -> (
        Self,
        futures::channel::mpsc::UnboundedReceiver<PersistOutcome>,
    ) {
        use futures::StreamExt as _;
        let (jobs, mut jobs_rx) = futures::channel::mpsc::unbounded::<PersistJob>();
        let (outcomes, outcomes_rx) = futures::channel::mpsc::unbounded::<PersistOutcome>();
        executor
            .spawn(async move {
                while let Some(job) = jobs_rx.next().await {
                    job.apply(&storage, &outcomes);
                }
            })
            .detach();
        (Self { jobs }, outcomes_rx)
    }
}
