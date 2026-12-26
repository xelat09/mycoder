//! Applying a confirmed project-wide replacement request.
//!
//! Open editor tabs are updated in memory through one batched edit (one undo step, left
//! dirty, never silently saved to disk). Unopened files are read and written on the
//! background executor with a revision check so a file changed since the preview is skipped
//! instead of overwritten. Open tabs are checked against the disk revision in the
//! background too; dirty open buffers recompute their edits against the current buffer text
//! off the UI thread and are only applied if the buffer version did not move.

use crate::workspace::*;
use editor_view::EditorView;
use host::{FileRevision, WriteCondition};
use search::{ReplaceReport, ReplaceRequest, ReplaceSkip, SearchQuery};
use std::ops::Range;
use std::path::Path;

struct DirtyJob {
    path: PathBuf,
    revision: FileRevision,
    version: u64,
    text: String,
}

struct CleanJob {
    path: PathBuf,
    revision: FileRevision,
    version: u64,
    edits: Vec<(Range<usize>, String)>,
}

#[derive(Default)]
struct DiskOutcome {
    files_saved: usize,
    edits_applied: usize,
    skipped: Vec<(PathBuf, ReplaceSkip)>,
}

fn open_editor_for_path(workspace: &Workspace, path: &Path) -> Option<Entity<EditorView>> {
    workspace
        .active_session()
        .editor_area
        .tabs
        .iter()
        .filter(|tab| !tab.transient && tab.path == path)
        .find_map(|tab| tab.editor().cloned())
}

fn is_save_conflict(error: &anyhow::Error) -> bool {
    format!("{error:#}").contains("Save conflict")
}

impl Workspace {
    /// Apply a confirmed `SearchPanelEvent::ApplyReplace` request. The heavy work (disk
    /// reads/writes, dirty-buffer edit recomputation) runs on the background executor; the
    /// foreground task only applies verified buffer edits and reports back to the panel.
    pub(crate) fn apply_search_replace(
        &mut self,
        panel: Entity<SearchPanel>,
        request: ReplaceRequest,
        cx: &mut Context<Self>,
    ) {
        let ReplaceRequest {
            query,
            is_regex,
            case_sensitive,
            replacement,
            files,
            skipped,
        } = request;
        let mut open_editors: HashMap<PathBuf, Entity<EditorView>> = HashMap::new();
        for tab in &self.active_session().editor_area.tabs {
            if tab.transient {
                continue;
            }
            if let Some(editor) = tab.editor() {
                open_editors
                    .entry(tab.path.clone())
                    .or_insert_with(|| editor.clone());
            }
        }

        let mut report = ReplaceReport {
            skipped,
            ..ReplaceReport::default()
        };
        let mut dirty_jobs: Vec<DirtyJob> = Vec::new();
        let mut clean_jobs: Vec<CleanJob> = Vec::new();
        let mut disk_plans = Vec::new();

        for plan in files {
            let Some(editor) = open_editors.get(&plan.path).cloned() else {
                disk_plans.push(plan);
                continue;
            };
            let (read_only, is_dirty, externally_changed, revision, version) = {
                let view = editor.read(cx);
                let buffer = view.buffer();
                (
                    buffer.is_read_only(),
                    buffer.is_dirty(),
                    view.is_externally_changed(),
                    buffer.file_revision(),
                    buffer.version(),
                )
            };
            if read_only {
                report.skipped.push((plan.path, ReplaceSkip::ReadOnly));
                continue;
            }
            if externally_changed || revision != Some(plan.revision) {
                report.skipped.push((plan.path, ReplaceSkip::Changed));
                continue;
            }
            if is_dirty {
                let text = editor.read(cx).buffer().text();
                dirty_jobs.push(DirtyJob {
                    path: plan.path,
                    revision: plan.revision,
                    version,
                    text,
                });
            } else {
                clean_jobs.push(CleanJob {
                    path: plan.path,
                    revision: plan.revision,
                    version,
                    edits: plan.edits,
                });
            }
        }

        let host = self.active_host();
        let Some(host) = host else {
            for job in dirty_jobs {
                report.skipped.push((
                    job.path,
                    ReplaceSkip::Unreadable("no active project".to_string()),
                ));
            }
            for job in clean_jobs {
                report.skipped.push((
                    job.path,
                    ReplaceSkip::Unreadable("no active project".to_string()),
                ));
            }
            for plan in disk_plans {
                report.skipped.push((
                    plan.path,
                    ReplaceSkip::Unreadable("no active project".to_string()),
                ));
            }
            self.refresh_git_status(cx);
            panel.update(cx, |panel, cx| panel.replace_finished(report, cx));
            cx.notify();
            return;
        };

        if dirty_jobs.is_empty() && clean_jobs.is_empty() && disk_plans.is_empty() {
            self.refresh_git_status(cx);
            panel.update(cx, |panel, cx| panel.replace_finished(report, cx));
            cx.notify();
            return;
        }

        cx.spawn(async move |workspace, cx| {
            let (dirty_results, clean_results, outcome) = cx
                .background_executor()
                .spawn(async move {
                    let compiled = SearchQuery::new(&query, is_regex, case_sensitive);
                    let mut outcome = DiskOutcome::default();
                    let mut dirty_results = Vec::with_capacity(dirty_jobs.len());
                    for job in dirty_jobs {
                        match host.read_file(&job.path) {
                            Ok(content) if content.revision == job.revision => {
                                let edits = match &compiled {
                                    Ok(query) => {
                                        search::replacement_edits(query, &job.text, &replacement)
                                    }
                                    Err(_) => Vec::new(),
                                };
                                dirty_results.push((job, edits));
                            }
                            Ok(_) => outcome.skipped.push((job.path, ReplaceSkip::Changed)),
                            Err(error) => outcome
                                .skipped
                                .push((job.path, ReplaceSkip::Unreadable(format!("{error:#}")))),
                        }
                    }

                    let mut clean_results = Vec::with_capacity(clean_jobs.len());
                    for job in clean_jobs {
                        match host.read_file(&job.path) {
                            Ok(content) if content.revision == job.revision => {
                                clean_results.push(job);
                            }
                            Ok(_) => outcome.skipped.push((job.path, ReplaceSkip::Changed)),
                            Err(error) => outcome
                                .skipped
                                .push((job.path, ReplaceSkip::Unreadable(format!("{error:#}")))),
                        }
                    }
                    for plan in disk_plans {
                        let path = plan.path;
                        let content = match host.read_file(&path) {
                            Ok(content) => content,
                            Err(error) => {
                                outcome
                                    .skipped
                                    .push((path, ReplaceSkip::Unreadable(format!("{error:#}"))));
                                continue;
                            }
                        };
                        if content.revision != plan.revision {
                            outcome.skipped.push((path, ReplaceSkip::Changed));
                            continue;
                        }
                        let Some(text) = search::decode_replaceable_text(content.bytes) else {
                            outcome
                                .skipped
                                .push((path, ReplaceSkip::UnsupportedEncoding));
                            continue;
                        };
                        let Some(updated) = search::apply_edits(&text, &plan.edits) else {
                            outcome.skipped.push((path, ReplaceSkip::Changed));
                            continue;
                        };
                        match host.write_file(
                            &path,
                            updated.as_bytes(),
                            WriteCondition::Matches(plan.revision),
                        ) {
                            Ok(_) => {
                                outcome.files_saved += 1;
                                outcome.edits_applied += plan.edits.len();
                            }
                            Err(error) if is_save_conflict(&error) => {
                                outcome.skipped.push((path, ReplaceSkip::Changed));
                            }
                            Err(error) => {
                                outcome
                                    .skipped
                                    .push((path, ReplaceSkip::WriteFailed(format!("{error:#}"))));
                            }
                        }
                    }
                    (dirty_results, clean_results, outcome)
                })
                .await;

            let _ = workspace.update(cx, |workspace, cx| {
                report.skipped.extend(outcome.skipped);
                report.files_saved += outcome.files_saved;
                report.edits_applied += outcome.edits_applied;

                for (job, edits) in dirty_results {
                    let DirtyJob {
                        path,
                        revision,
                        version,
                        text: _,
                    } = job;
                    if edits.is_empty() {
                        report.skipped.push((path, ReplaceSkip::Changed));
                        continue;
                    }
                    let Some(editor) = open_editor_for_path(workspace, &path) else {
                        report.skipped.push((path, ReplaceSkip::Changed));
                        continue;
                    };
                    let unchanged = {
                        let view = editor.read(cx);
                        let buffer = view.buffer();
                        !buffer.is_read_only()
                            && !view.is_externally_changed()
                            && buffer.version() == version
                            && buffer.file_revision() == Some(revision)
                    };
                    if !unchanged {
                        report.skipped.push((path, ReplaceSkip::Changed));
                        continue;
                    }
                    let count = edits.len();
                    editor.update(cx, |view, cx| view.apply_lsp_edits(edits, cx));
                    report.open_buffers += 1;
                    report.edits_applied += count;
                }

                for job in clean_results {
                    let CleanJob {
                        path,
                        revision,
                        version,
                        edits,
                    } = job;
                    let Some(editor) = open_editor_for_path(workspace, &path) else {
                        report.skipped.push((path, ReplaceSkip::Changed));
                        continue;
                    };
                    let unchanged = {
                        let view = editor.read(cx);
                        let buffer = view.buffer();
                        !buffer.is_read_only()
                            && !view.is_externally_changed()
                            && buffer.version() == version
                            && buffer.file_revision() == Some(revision)
                    };
                    if !unchanged {
                        report.skipped.push((path, ReplaceSkip::Changed));
                        continue;
                    }
                    let count = edits.len();
                    editor.update(cx, |view, cx| view.apply_lsp_edits(edits, cx));
                    report.open_buffers += 1;
                    report.edits_applied += count;
                }

                workspace.refresh_git_status(cx);
                panel.update(cx, |panel, cx| panel.replace_finished(report, cx));
                cx.notify();
            });
        })
        .detach();
    }
}
