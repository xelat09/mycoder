//! Checkpoint card: post-turn Keep / Undo per file (or whole turn), plus a read-only diff review.
//!
//! The pre-change snapshot comes from storage ([`storage::Storage::load_checkpoint_card`]); the
//! post-turn hashes are stamped at turn end ([`AgentPanel::stamp_turn_checkpoint`]). Every file
//! read or write goes through [`Host`] on the background executor - never on the UI thread.

use super::*;
use anyhow::Context as _;
mod view;

/// One file row of a checkpoint card.
#[derive(Clone)]
pub(crate) struct CheckpointFileRow {
    pub(crate) path: PathBuf,
    /// Content just before the turn (`None` = the file did not exist then); what Undo writes back.
    pub(crate) before: Option<String>,
    /// Stamped post-turn hash (`Some(None)` = absent after the turn; outer `None` = not stamped yet).
    pub(crate) after: Option<Option<String>>,
    /// Current content when the card was loaded (`None` = absent or unreadable as text).
    pub(crate) current: Option<String>,
    /// SHA-256 of the current bytes (`None` = absent), compared with the stamp.
    pub(crate) current_hash: Option<String>,
}

/// What the turn did to one file (pre-change snapshot vs the stamped post-turn state).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckpointFileStatus {
    Modified,
    Added,
    Deleted,
}

impl CheckpointFileStatus {
    fn key(self) -> &'static str {
        match self {
            Self::Modified => "agent.checkpoint_file_modified",
            Self::Added => "agent.checkpoint_file_added",
            Self::Deleted => "agent.checkpoint_file_deleted",
        }
    }
}

impl CheckpointFileRow {
    pub(crate) fn status(&self) -> CheckpointFileStatus {
        // Judge by the stamp when there is one; mid-turn, what is on disk now is the best guess.
        let after_exists = match &self.after {
            Some(after) => after.is_some(),
            None => self.current.is_some(),
        };
        match (self.before.is_some(), after_exists) {
            (true, true) => CheckpointFileStatus::Modified,
            (false, true) => CheckpointFileStatus::Added,
            _ => CheckpointFileStatus::Deleted,
        }
    }

    /// The file changed after the turn ended (another agent, the editor, anything).
    /// Only judged when post-turn hashes were stamped.
    pub(crate) fn changed_outside_turn(&self) -> bool {
        self.after
            .as_ref()
            .is_some_and(|after| after != &self.current_hash)
    }

    /// Read-only unified diff of the pre-change content against the current content.
    pub(crate) fn diff(&self) -> Option<String> {
        project::unified_diff_body(
            self.before.as_deref().unwrap_or_default(),
            self.current.as_deref().unwrap_or_default(),
        )
    }
}

/// Cached card state, keyed by checkpoint id on [`AgentPanel`].
pub(crate) struct CheckpointCard {
    pub(crate) loading: bool,
    pub(crate) rows: Vec<CheckpointFileRow>,
    pub(crate) error: Option<SharedString>,
    /// Kept: collapse to the header and stop showing rows for this session.
    pub(crate) kept: bool,
    /// Review expanded (read-only unified diffs).
    pub(crate) review: bool,
    /// One-line progress/result (undo runs, failures).
    pub(crate) note: Option<SharedString>,
    /// An undo is running (buttons disabled).
    pub(crate) undoing: bool,
}

impl CheckpointCard {
    fn pending() -> Self {
        Self {
            loading: true,
            rows: Vec::new(),
            error: None,
            kept: false,
            review: false,
            note: None,
            undoing: false,
        }
    }
}

/// Write the pre-change content back, or remove the file when it did not exist before the turn.
pub(crate) fn restore_checkpoint_file(
    host: &dyn Host,
    path: &Path,
    before: Option<&str>,
) -> anyhow::Result<()> {
    match before {
        Some(content) => {
            host.write_file(path, content.as_bytes(), host::WriteCondition::Any)
                .with_context(|| format!("could not write: {}", path.display()))?;
        }
        None => remove_file_on(host, path)?,
    }
    Ok(())
}

/// Delete a file that the turn created. Host has no delete operation, so a remote host runs
/// `rm` without a shell (the path is one argv element, so it cannot inject).
fn remove_file_on(host: &dyn Host, path: &Path) -> anyhow::Result<()> {
    if host.id() == "local" {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("could not delete: {}", path.display()))
            }
        }
    } else {
        let cwd = path.parent().unwrap_or(Path::new("/"));
        let spec = host::CommandSpec::new("rm", cwd).args(["-f", "--", &path.to_string_lossy()]);
        let output = host
            .run_command(&spec)
            .with_context(|| format!("could not delete: {}", path.display()))?;
        anyhow::ensure!(
            output.status_code == Some(0),
            "could not delete {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

impl AgentPanel {
    /// Id of the checkpoint entry at `entry_index`, if that row is a checkpoint.
    pub(crate) fn checkpoint_id_at(&self, thread_index: usize, entry_index: usize) -> Option<i64> {
        match self.threads.get(thread_index)?.entries.get(entry_index)? {
            Entry::Checkpoint { id, .. } => Some(*id),
            _ => None,
        }
    }

    /// Load a checkpoint card once (files, before contents, current contents and hashes).
    /// Runs on the background executor; the UI thread only receives the finished rows.
    pub(crate) fn ensure_checkpoint_card(&mut self, checkpoint_id: i64, cx: &mut Context<Self>) {
        if self.checkpoint_cards.contains_key(&checkpoint_id) {
            return;
        }
        self.checkpoint_cards
            .insert(checkpoint_id, CheckpointCard::pending());
        let Some(storage) = self.storage.clone() else {
            if let Some(card) = self.checkpoint_cards.get_mut(&checkpoint_id) {
                card.loading = false;
                card.error = Some(SharedString::from(i18n::t!("agent.checkpoint_no_storage")));
            }
            return;
        };
        let host = self.dest_host.clone();
        cx.spawn(async move |panel, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let blobs =
                        storage::default_blobs_dir().context("no checkpoint blob directory")?;
                    let record = storage.load_checkpoint_card(checkpoint_id, &blobs)?;
                    let stamped = record.stamped;
                    let rows = record
                        .files
                        .into_iter()
                        .map(|file| {
                            // Read the current file through Host, off the UI thread.
                            let bytes = host.read_file(&file.path).ok().map(|file| file.bytes);
                            let current_hash = bytes.as_deref().map(storage::sha256_hex);
                            let current = bytes.and_then(|bytes| String::from_utf8(bytes).ok());
                            CheckpointFileRow {
                                path: file.path,
                                before: file.before,
                                after: if stamped { Some(file.after) } else { None },
                                current,
                                current_hash,
                            }
                        })
                        .collect::<Vec<_>>();
                    Ok::<_, anyhow::Error>(rows)
                })
                .await;
            let _ = panel.update(cx, |panel, cx| {
                if let Some(card) = panel.checkpoint_cards.get_mut(&checkpoint_id) {
                    card.loading = false;
                    match loaded {
                        Ok(rows) => card.rows = rows,
                        Err(error) => card.error = Some(SharedString::from(format!("{error:#}"))),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Turn end hook: stamp the checkpoints this turn created with the hashes of the files as they
    /// are now (post-turn). Runs on the background executor; a card loaded earlier is updated in
    /// place so its kept/review state survives.
    pub(crate) fn stamp_turn_checkpoint(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        let checkpoint_ids = self.turn_checkpoints(thread_index);
        if checkpoint_ids.is_empty() {
            return;
        }
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let host = self.dest_host.clone();
        cx.spawn(async move |panel, cx| {
            for checkpoint_id in checkpoint_ids {
                let storage = storage.clone();
                let host = host.clone();
                let stamped = cx
                    .background_executor()
                    .spawn(async move {
                        let blobs =
                            storage::default_blobs_dir().context("no checkpoint blob directory")?;
                        let files: Vec<(PathBuf, Option<String>)> = storage
                            .load_checkpoint(checkpoint_id, &blobs)?
                            .into_iter()
                            .map(|(path, _)| {
                                let content = host
                                    .read_file(&path)
                                    .ok()
                                    .and_then(|file| String::from_utf8(file.bytes).ok());
                                (path, content)
                            })
                            .collect();
                        let hashes: Vec<(PathBuf, Option<String>)> = files
                            .iter()
                            .map(|(path, content)| {
                                (
                                    path.clone(),
                                    content
                                        .as_deref()
                                        .map(|content| storage::sha256_hex(content.as_bytes())),
                                )
                            })
                            .collect();
                        storage.stamp_checkpoint(checkpoint_id, files)?;
                        Ok::<_, anyhow::Error>(hashes)
                    })
                    .await;
                let _ = panel.update(cx, |panel, cx| match stamped {
                    Ok(hashes) => {
                        if let Some(card) = panel.checkpoint_cards.get_mut(&checkpoint_id) {
                            for row in &mut card.rows {
                                if let Some((_, after)) =
                                    hashes.iter().find(|(path, _)| path == &row.path)
                                {
                                    row.after = Some(after.clone());
                                }
                            }
                        }
                        cx.notify();
                    }
                    Err(error) => eprintln!("checkpoint stamp failed: {error:#}"),
                });
            }
        })
        .detach();
    }

    /// The checkpoints created in the current turn (after the latest user utterance).
    fn turn_checkpoints(&self, thread_index: usize) -> Vec<i64> {
        let Some(thread) = self.threads.get(thread_index) else {
            return Vec::new();
        };
        let start = thread
            .entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::User(_) | Entry::AutoPrompt(_)))
            .map_or(0, |index| index + 1);
        thread.entries[start..]
            .iter()
            .filter_map(|entry| match entry {
                Entry::Checkpoint { id, .. } => Some(*id),
                _ => None,
            })
            .collect()
    }

    /// Why Undo is locked right now, if any agent thread is running in this project (including the
    /// thread whose card is shown, which may still be writing files).
    /// `None` = Undo is allowed. Reads only in-memory state (the running registry), never Host.
    pub(crate) fn checkpoint_undo_lock_reason(&self, cx: &App) -> Option<SharedString> {
        let any_here = self.threads.iter().any(|thread| thread.running);
        // The registry covers every panel in this project; subtract this panel's own running
        // threads, which it aggregates, to leave what other panels are running.
        let ours = self.threads.iter().filter(|thread| thread.running).count();
        let elsewhere = self
            .dest_cwd
            .as_ref()
            .and_then(|root| {
                cx.try_global::<RunningRegistry>()
                    .and_then(|registry| registry.0.get(root))
                    .map(|rows| {
                        rows.iter()
                            .filter(|(_, _, activity)| {
                                matches!(
                                    activity,
                                    ThreadActivity::Working | ThreadActivity::Blocked
                                )
                            })
                            .count()
                            .saturating_sub(ours)
                    })
            })
            .unwrap_or(0);
        (any_here || elsewhere > 0)
            .then(|| SharedString::from(i18n::t!("agent.checkpoint_undo_locked")))
    }

    /// Keep the whole card: collapse it and hide its rows for this session.
    pub(crate) fn keep_checkpoint(&mut self, checkpoint_id: i64, cx: &mut Context<Self>) {
        if let Some(card) = self.checkpoint_cards.get_mut(&checkpoint_id) {
            card.kept = true;
            card.review = false;
        }
        cx.notify();
    }

    /// Keep one file (drop its row; nothing is written).
    pub(crate) fn keep_checkpoint_file(
        &mut self,
        checkpoint_id: i64,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if let Some(card) = self.checkpoint_cards.get_mut(&checkpoint_id) {
            card.rows.retain(|row| row.path != path);
            if card.rows.is_empty() {
                card.kept = true;
            }
        }
        cx.notify();
    }

    /// Expand/collapse the read-only diff review.
    pub(crate) fn toggle_checkpoint_review(&mut self, checkpoint_id: i64, cx: &mut Context<Self>) {
        if let Some(card) = self.checkpoint_cards.get_mut(&checkpoint_id) {
            card.review = !card.review;
        }
        cx.notify();
    }

    /// Undo one file: write its pre-change content back (or delete it when it did not exist).
    pub(crate) fn undo_checkpoint_file(
        &mut self,
        checkpoint_id: i64,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.checkpoint_undo_lock_reason(cx).is_some() {
            return;
        }
        let Some(row) = self
            .checkpoint_cards
            .get(&checkpoint_id)
            .filter(|card| !card.undoing)
            .and_then(|card| card.rows.iter().find(|row| row.path == path))
            .cloned()
        else {
            return;
        };
        if let Some(card) = self.checkpoint_cards.get_mut(&checkpoint_id) {
            card.undoing = true;
            card.note = Some(SharedString::from(i18n::t!(
                "agent.checkpoint_undoing",
                "done" => 0,
                "total" => 1
            )));
        }
        let host = self.dest_host.clone();
        cx.spawn(async move |panel, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    restore_checkpoint_file(host.as_ref(), &row.path, row.before.as_deref())
                })
                .await;
            let _ = panel.update(cx, |panel, cx| {
                if let Some(card) = panel.checkpoint_cards.get_mut(&checkpoint_id) {
                    card.undoing = false;
                    match result {
                        Ok(()) => {
                            card.rows.retain(|candidate| candidate.path != path);
                            card.note = Some(SharedString::from(i18n::t!(
                                "agent.checkpoint_restored",
                                "n" => 1
                            )));
                        }
                        Err(error) => {
                            card.note = Some(SharedString::from(i18n::t!(
                                "agent.checkpoint_undo_failed",
                                "error" => format!("{error:#}")
                            )));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Undo every remaining file of the card, one at a time, with progress in the card.
    pub(crate) fn undo_checkpoint_turn(&mut self, checkpoint_id: i64, cx: &mut Context<Self>) {
        if self.checkpoint_undo_lock_reason(cx).is_some() {
            return;
        }
        let Some(rows) = self
            .checkpoint_cards
            .get(&checkpoint_id)
            .filter(|card| !card.undoing && !card.rows.is_empty())
            .map(|card| card.rows.clone())
        else {
            return;
        };
        let total = rows.len();
        if let Some(card) = self.checkpoint_cards.get_mut(&checkpoint_id) {
            card.undoing = true;
            card.note = Some(SharedString::from(i18n::t!(
                "agent.checkpoint_undoing",
                "done" => 0,
                "total" => total
            )));
        }
        let host = self.dest_host.clone();
        cx.spawn(async move |panel, cx| {
            let (mut restored, mut failed) = (0usize, 0usize);
            for (done, row) in rows.into_iter().enumerate() {
                let host = host.clone();
                let path = row.path.clone();
                let before = row.before.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        restore_checkpoint_file(host.as_ref(), &path, before.as_deref())
                    })
                    .await;
                let failed_here = result.is_err();
                if failed_here {
                    failed += 1;
                } else {
                    restored += 1;
                }
                let row_path = row.path;
                let _ = panel.update(cx, |panel, cx| {
                    if let Some(card) = panel.checkpoint_cards.get_mut(&checkpoint_id) {
                        if !failed_here {
                            card.rows.retain(|candidate| candidate.path != row_path);
                        }
                        card.note = Some(SharedString::from(i18n::t!(
                            "agent.checkpoint_undoing",
                            "done" => done + 1,
                            "total" => total
                        )));
                    }
                    cx.notify();
                });
            }
            let _ = panel.update(cx, |panel, cx| {
                if let Some(card) = panel.checkpoint_cards.get_mut(&checkpoint_id) {
                    card.undoing = false;
                    card.note = Some(SharedString::from(if failed == 0 {
                        i18n::t!("agent.checkpoint_restored", "n" => restored)
                    } else {
                        i18n::t!(
                            "agent.checkpoint_undo_partial",
                            "restored" => restored,
                            "failed" => failed
                        )
                    }));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_settings(cx: &mut gpui::TestAppContext, label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "mycoder_checkpoint_card_{label}_{}_{}.json",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::write(&path, r#"{"agent_prewarm":false}"#).unwrap();
        cx.update(|cx| settings::init(Some(path.clone()), None, cx));
        path
    }

    fn scratch_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mycoder_checkpoint_card_{label}_{}_{}",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn unique(label: &str) -> String {
        // A counter keeps content (and therefore blob hashes) unique even across tests running
        // in parallel in the same millisecond.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        format!(
            "{label}-{}-{}-{}",
            std::process::id(),
            now_unix_ms(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    }

    fn row(path: &Path, before: &str, after: &str) -> CheckpointFileRow {
        CheckpointFileRow {
            path: path.to_path_buf(),
            before: Some(before.to_string()),
            after: Some(Some(storage::sha256_hex(after.as_bytes()))),
            current: Some(after.to_string()),
            current_hash: Some(storage::sha256_hex(after.as_bytes())),
        }
    }

    /// The card loads its files in the background from storage + Host, derives the per-file status
    /// from the stamped post-turn hashes, and flags a file changed after the turn.
    #[gpui::test]
    fn checkpoint_card_lists_files_and_flags_changes_after_the_turn(cx: &mut gpui::TestAppContext) {
        let settings_path = init_settings(cx, "load");
        let project = scratch_dir("load");
        let storage = storage::Storage::open(&project.join("storage.db")).unwrap();
        let blobs = storage::default_blobs_dir().expect("blob directory");
        let modified = project.join("modified.txt");
        let added = project.join("added.txt");
        let before = unique("before");
        let after = unique("after");
        let created = unique("created");
        std::fs::write(&modified, &before).unwrap();
        let checkpoint = storage
            .save_checkpoint(
                "t1",
                "before turn",
                vec![
                    (modified.clone(), Some(before.clone())),
                    (added.clone(), None),
                ],
                &blobs,
            )
            .unwrap();
        storage
            .stamp_checkpoint(
                checkpoint,
                vec![
                    (modified.clone(), Some(after.clone())),
                    (added.clone(), Some(created.clone())),
                ],
            )
            .unwrap();
        // What the turn left on disk: `added` created, `modified` then changed by someone else.
        std::fs::write(&modified, unique("outside")).unwrap();
        std::fs::write(&added, &created).unwrap();

        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.set_storage(storage.clone(), cx);
            panel.dest_cwd = Some(project.clone());
            panel.threads[panel.active].entries.push(Entry::Checkpoint {
                id: checkpoint,
                label: "before turn".into(),
            });
            panel.ensure_checkpoint_card(checkpoint, cx);
        });
        cx.run_until_parked();
        panel.update(cx, |panel, _cx| {
            let card = panel
                .checkpoint_cards
                .get(&checkpoint)
                .expect("card loaded");
            assert!(!card.loading);
            assert!(card.error.is_none());
            assert_eq!(card.rows.len(), 2);
            let modified_row = card.rows.iter().find(|row| row.path == modified).unwrap();
            let added_row = card.rows.iter().find(|row| row.path == added).unwrap();
            assert_eq!(modified_row.status(), CheckpointFileStatus::Modified);
            assert_eq!(added_row.status(), CheckpointFileStatus::Added);
            assert!(
                modified_row.changed_outside_turn(),
                "a file changed after the turn is flagged"
            );
            assert!(
                !added_row.changed_outside_turn(),
                "untouched after the turn"
            );
            assert!(modified_row.diff().is_some());
        });
        // The pre-change content blob is ours; remove it so the shared blob directory stays clean.
        let hash = storage::sha256_hex(before.as_bytes());
        let _ = std::fs::remove_file(blobs.join(&hash[..2]).join(&hash));
        let _ = std::fs::remove_dir_all(&project);
        let _ = std::fs::remove_file(settings_path);
    }

    /// One file Undo writes the pre-change content back and drops its row; Keep drops a row without writing.
    #[gpui::test]
    fn undo_restores_one_file_and_keep_hides_its_row(cx: &mut gpui::TestAppContext) {
        let settings_path = init_settings(cx, "undo");
        let project = scratch_dir("undo");
        let restored = project.join("restored.txt");
        let kept = project.join("kept.txt");
        std::fs::write(&restored, "after").unwrap();
        std::fs::write(&kept, "after kept").unwrap();
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        let checkpoint = 7;
        panel.update(cx, |panel, cx| {
            panel.checkpoint_cards.insert(
                checkpoint,
                CheckpointCard {
                    loading: false,
                    rows: vec![
                        row(&restored, "before", "after"),
                        row(&kept, "before kept", "after kept"),
                    ],
                    error: None,
                    kept: false,
                    review: false,
                    note: None,
                    undoing: false,
                },
            );
            panel.undo_checkpoint_file(checkpoint, restored.clone(), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            std::fs::read_to_string(&restored).unwrap(),
            "before",
            "pre-change content is written back"
        );
        panel.update(cx, |panel, cx| {
            let card = panel.checkpoint_cards.get(&checkpoint).unwrap();
            assert_eq!(card.rows.len(), 1, "the undone row is gone");
            assert_eq!(card.rows[0].path, kept);
            panel.keep_checkpoint_file(checkpoint, kept.clone(), cx);
        });
        panel.update(cx, |panel, _cx| {
            let card = panel.checkpoint_cards.get(&checkpoint).unwrap();
            assert!(card.rows.is_empty(), "the kept file disappears");
        });
        let _ = std::fs::remove_dir_all(&project);
        let _ = std::fs::remove_file(settings_path);
    }

    /// Undo is locked (with a reason) while any agent thread runs in the project, including the
    /// thread whose card is shown.
    #[gpui::test]
    fn undo_is_locked_while_a_thread_runs(cx: &mut gpui::TestAppContext) {
        let settings_path = init_settings(cx, "lock");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.dest_cwd = Some(std::env::temp_dir());
            assert!(panel.checkpoint_undo_lock_reason(cx).is_none());
            let other = panel.new_thread_index(cx);
            panel.threads[other].running = true;
            panel.sync_running_registry(cx);
            assert!(
                panel.checkpoint_undo_lock_reason(cx).is_some(),
                "another running thread locks undo"
            );
            panel.threads[other].running = false;
            panel.sync_running_registry(cx);
            assert!(panel.checkpoint_undo_lock_reason(cx).is_none());
            let active = panel.active;
            panel.threads[active].running = true;
            panel.sync_running_registry(cx);
            assert!(
                panel.checkpoint_undo_lock_reason(cx).is_some(),
                "the card's own running thread locks undo too"
            );
            panel.threads[active].running = false;
            panel.sync_running_registry(cx);
        });
        let _ = std::fs::remove_file(settings_path);
    }

    /// Turn end stamps every checkpoint this turn created with post-turn hashes read through Host,
    /// updating an already-loaded card in place.
    #[gpui::test]
    fn turn_end_stamps_the_turn_checkpoints(cx: &mut gpui::TestAppContext) {
        let settings_path = init_settings(cx, "stamp");
        let project = scratch_dir("stamp");
        let storage = storage::Storage::open(&project.join("storage.db")).unwrap();
        let blobs = storage::default_blobs_dir().expect("blob directory");
        let file = project.join("file.txt");
        let before = unique("before");
        let after = unique("after");
        std::fs::write(&file, &after).unwrap();
        let checkpoint = storage
            .save_checkpoint(
                "t1",
                "before turn",
                vec![(file.clone(), Some(before.clone()))],
                &blobs,
            )
            .unwrap();
        let second_file = project.join("second.txt");
        let second_before = unique("second before");
        let second_after = unique("second after");
        std::fs::write(&second_file, &second_after).unwrap();
        let second_checkpoint = storage
            .save_checkpoint(
                "t1",
                "second checkpoint",
                vec![(second_file, Some(second_before.clone()))],
                &blobs,
            )
            .unwrap();
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.set_storage(storage.clone(), cx);
            let active = panel.active;
            panel.threads[active]
                .entries
                .push(Entry::User("do it".into()));
            panel.threads[active].entries.push(Entry::Checkpoint {
                id: checkpoint,
                label: "before turn".into(),
            });
            panel.threads[active].entries.push(Entry::Checkpoint {
                id: second_checkpoint,
                label: "second checkpoint".into(),
            });
            // A card the user kept or opened for review before the stamp must survive it.
            panel.checkpoint_cards.insert(
                checkpoint,
                CheckpointCard {
                    loading: false,
                    rows: vec![CheckpointFileRow {
                        path: file.clone(),
                        before: Some(before.clone()),
                        after: None,
                        current: Some(after.clone()),
                        current_hash: Some(storage::sha256_hex(after.as_bytes())),
                    }],
                    error: None,
                    kept: true,
                    review: true,
                    note: None,
                    undoing: false,
                },
            );
            panel.stamp_turn_checkpoint(active, cx);
        });
        cx.run_until_parked();
        for id in [checkpoint, second_checkpoint] {
            let card = storage.load_checkpoint_card(id, &blobs).unwrap();
            assert!(card.stamped, "turn end recorded the post-turn hashes");
        }
        let after_hash = storage::sha256_hex(after.as_bytes());
        panel.update(cx, |panel, _cx| {
            let card = panel.checkpoint_cards.get(&checkpoint).expect("card kept");
            assert!(card.kept && card.review, "card state survives the stamp");
            assert_eq!(
                card.rows[0]
                    .after
                    .as_ref()
                    .and_then(|after| after.as_deref()),
                Some(after_hash.as_str())
            );
        });
        for content in [&before, &second_before] {
            let hash = storage::sha256_hex(content.as_bytes());
            let _ = std::fs::remove_file(blobs.join(&hash[..2]).join(&hash));
        }
        let _ = std::fs::remove_dir_all(&project);
        let _ = std::fs::remove_file(settings_path);
    }
}
