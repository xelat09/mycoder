//! Change Review: A one-screen reading view of worktree's changes.
//!
//! From the comparison criteria (base of Task / HEAD / branch point / any commit) to the working tree
//! Arrange diff of all files vertically. File tree on the left, +/− lines are thin sides of ok / err, old and new
//! Analyze the old and new full text using the highlighter in the 2 row number columns, `crates/lang`, and assign it to the row. no change
//! The area is collapsed into "...N lines" and when pressed, it opens 20 lines before and after. git and analysis run in the background and do not stop UI.
//! When you change the criteria, reload, or close the tab, unload the background (R02, just throw away the results)
//! (do not read/highlight the remaining git).
//!
//! The editor core (`editor_view`) is not extended. API inserts blocks between rows and row backgrounds with arbitrary colors
//! Since there is not, arrange "file heading / line / folded area" in a variable height virtual list (`ListState`)
//! Made it an independent view (ARCHITECTURE §1 dependency direction = core does not know the function).
//! Workspace is placed on the editor tab and Fleet's Task card's "Change" tab.
//!
//! Line comment (note): Hover over a line and press + on the left edge, or select `c` → Markdown below that line.
//! Input field (flat mode of `EditorView` = IME safe, save with ⌘⏎, cancel with Esc). ⇧Click or drag
//! Multiple lines. Leave the notes in storage (they won't go away even after reboot) and bundle them into one prompt from the bottom tray.
//! Send to the thread destination (Workspace owns the list and sending of destination = this view does not know AI).
//!
//! Reference: `docs/site/content/docs/review/diff-viewer.mdx` of stablyai/orca@646e9a5 (switching comparison standard/
//! File tree/folding/white space handling) and `docs/site/content/docs/review/annotate-ai-diff.mdx`
//! (+ / `c` to note lines, send all together, Resolve to resend unresolved items). The code is not shown, just a comparison of functions.
// Clippy baseline: type_complexity: GPUI callbacks and protocol payloads intentionally carry wide tuple types.
#![allow(clippy::type_complexity)]

mod annotations;
mod notes;
mod positions;
mod rows;
mod syntax;

pub use notes::{
    format_prompt, format_prompt_marking_lost, DiffLinesTarget, ExcerptKind, ExcerptLine, NoteSide,
    NoteTarget, ReviewNote,
};
pub use positions::{locate, NotePosition};
pub use rows::{
    build_rows, build_tree, expand_gap, file_gaps, Gap, GapExpansion, GapPosition, Notice, Row,
    RowInputs, RowNote, TreeEntry, EXPAND_STEP,
};
pub use syntax::{highlight_text, split_highlights, FileSyntax, HighlightedText};

use annotations::NoteWrite;
use editor_view::EditorView;
use gpui::{
    div, list, prelude::*, px, App, AsyncApp, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, FontWeight, HighlightStyle, Hsla, KeyDownEvent, ListAlignment, ListOffset,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, SharedString, StyledText, WeakEntity,
    Window,
};
use host::Host;
use project::review::{
    DiffLineKind, FileChangeKind, FileDiff, ReviewBase, ReviewCancel, ReviewDiff, ReviewError,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use storage::{ReviewNoteState, Storage};
use theme_core::Theme;
use ui::Tooltip;

const CODE_FONT_SIZE: f32 = 12.5;
const ROW_MIN_HEIGHT: f32 = 20.;
const NUMBER_COLUMN_WIDTH: f32 = 42.;
const MARKER_COLUMN_WIDTH: f32 = 16.;
const TOOLBAR_HEIGHT: f32 = 34.;
const TREE_WIDTH: f32 = 220.;
/// Tabs open to 4 spaces (without breaking line wrapping and monospace alignment).
const TAB_SPACES: &str = "    ";
/// Add/delete line surface density (low transparency of ok/err/UI-SPEC §14).
const LINE_TINT: f32 = 0.12;
/// Number of commits to display in the standard menu.
const MENU_COMMITS: usize = 30;
/// The number of files to calculate the full text and highlights at once in the background (colors are added based on the number of files received).
const SYNTAX_CHUNK: usize = 8;
/// Interval of reordering lines each time a full text is received (R02 - Do not reorder all lines for each chunk).
const ROW_REBUILD_INTERVAL: std::time::Duration = std::time::Duration::from_millis(120);
/// Height of the bottom tray strip.
const TRAY_HEIGHT: f32 = 34.;

/// Workspace gives "What to compare and what to compare".
#[derive(Clone)]
pub struct ReviewContext {
    pub host: Arc<dyn Host>,
    /// Root of project (worktree). View the entire repository including the differences.
    pub root: PathBuf,
    /// base of Task (only Task of Fleet). If so, this is the default standard, otherwise HEAD.
    pub task_base: Option<String>,
    /// Project color (used for the thin side of the selection left bar/toggle/UI-SPEC §1.3).
    pub accent: Hsla,
    /// Storage destination for notes (windows that do not persist are `None` = last only for the duration of that window).
    pub storage: Option<Storage>,
    /// Unit for bundling notes (Fleet = Task, Editor = project. Both are id of TaskSpace).
    pub scope: String,
}

/// Contents of the "seen" mark (R01). The standard of comparison at the time of viewing and the fingerprint of the difference between the files at that time.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReviewedMark {
    base: String,
    fingerprint: u64,
}

/// File difference fingerprint (R01). It is used only to determine whether the line has changed after viewing it (does not save it).
/// Binary/oversized files do not have lines of content, so only changes in the number and types of lines can be picked up.
fn file_fingerprint(file: &FileDiff) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    file.path.hash(&mut hasher);
    file.old_path.hash(&mut hasher);
    file.kind.letter().hash(&mut hasher);
    (file.binary, file.too_large, file.mode_changed).hash(&mut hasher);
    (file.additions, file.deletions).hash(&mut hasher);
    for hunk in &file.hunks {
        (
            hunk.old_start,
            hunk.old_count,
            hunk.new_start,
            hunk.new_count,
        )
            .hash(&mut hasher);
        for line in &hunk.lines {
            let kind: u8 = match line.kind {
                DiffLineKind::Context => 0,
                DiffLineKind::Added => 1,
                DiffLineKind::Removed => 2,
            };
            (kind, line.no_newline).hash(&mut hasher);
            line.text.hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Send a note destination (the list is created by Workspace. This view simply returns the selected item as is).
///
/// destination has **stable id** (R07). The thread may be closed between opening the menu and selecting it.
/// Even if it is rearranged, it will not be sent to another thread due to a misalignment of subscripts. Subtracting the current subscript from id is
/// If Workspace just before sending does not close, do not mark the note as sent and reopen the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendTarget {
    /// Panel of destination (interpreted by Entity id and Workspace of AgentPanel).
    pub panel: EntityId,
    /// Persistence of threads in panels id. `None` = Create and send a new thread.
    pub thread: Option<SharedString>,
    pub label: SharedString,
    pub detail: SharedString,
    /// Thread color (destination dots/UI-SPEC §1.3).
    pub color: Hsla,
    /// Default destination (Fleet = threads of Task / Editor = active threads).
    pub is_default: bool,
}

/// Notification raised to Workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewEvent {
    /// Open the file in an editor (`line` starts at 1).
    OpenFile { path: PathBuf, line: Option<u32> },
    /// I want to open a menu to select the notes destination (pass the list of destination with [`ReviewView::show_send_menu`]).
    /// `resend` = Send unresolved (including sent) again.
    SendMenuRequested { resend: bool },
    /// Send notes in one prompt. When it arrives, call [`ReviewView::mark_notes_sent`].
    /// `resend` is the type of menu you selected (to reopen with the same type if it does not arrive).
    SendNotes {
        target: SendTarget,
        prompt: String,
        note_ids: Vec<String>,
        resend: bool,
    },
}

/// Row selection (list row index/only within the same file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LineSelection {
    anchor: usize,
    head: usize,
}

/// Unfinished notes (input field appears below the line).
struct NoteDraft {
    target: DiffLinesTarget,
    editor: Entity<EditorView>,
    /// Correcting an existing note (its id).
    editing: Option<String>,
}

/// destination's menu (opens only when Workspace passes a list).
struct SendMenu {
    targets: Vec<SendTarget>,
    resend: bool,
}

/// loading status.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Load {
    /// It has never been opened yet (don't hit git until it appears).
    Idle,
    Loading,
    Ready,
    Failed(ReviewError),
}

/// Criteria selection menu. Read branches and commits in the background when opened.
struct BaseMenu {
    branches: Option<Vec<String>>,
    commits: Option<Vec<(String, String)>>,
}

/// "Which line" to keep the scroll position before and after reload.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RowAnchor {
    File(String),
    Line {
        path: String,
        old: Option<u32>,
        new: Option<u32>,
    },
    Fold {
        path: String,
        gap: usize,
    },
    Note(String),
    Draft,
}

pub struct ReviewView {
    theme: Theme,
    accent: Hsla,
    focus_handle: FocusHandle,
    context: Option<ReviewContext>,
    base: ReviewBase,
    /// The user selected the criteria (which will not be overridden by subsequent updates to base in Task).
    base_chosen: bool,
    ignore_whitespace: bool,
    load: Load,
    diff: Option<Arc<ReviewDiff>>,
    /// Full text highlights for each file (same subscript as `diff.files`, `Some` only for the received part).
    syntax: Vec<Option<Arc<FileSyntax>>>,
    /// Bytes of the full text held in `syntax` (the full text budget R02 is maintained even when closing midway and reading from the rest).
    syntax_text_bytes: usize,
    /// Read the full article A generation whose background work is moving (`None` = not moving).
    syntax_loader: Option<u64>,
    /// cancel mark of current read (difference/full text). Changed standards·reloadta·Stands up when closed (R02).
    load_cancel: ReviewCancel,
    rows: Vec<Row>,
    list: ListState,
    expansions: HashMap<(String, usize), GapExpansion>,
    collapsed_files: HashSet<String>,
    collapsed_dirs: HashSet<String>,
    /// "Seen" mark (path → standard of comparison and fingerprint of difference when seen). reload but leave it behind and see what's inside after looking at it.
    /// If it changes, remove it (R01: Connect the mark to the "viewed version". Leave it if you just change the standard).
    reviewed: HashMap<String, ReviewedMark>,
    /// Files whose contents have changed after viewing (display "changed after viewing" or delete after reviewing and marking).
    reviewed_stale: HashSet<String>,
    /// Difference fingerprint with the same index as `diff.files` (calculated on the same background as the read).
    fingerprints: Vec<u64>,
    show_tree: bool,
    /// File selected in the file tree (immediately after pressing the button, it will be lit with priority over the scroll position).
    picked_file: Option<usize>,
    /// The working tree has changed (produces "There are new changes").
    outdated: bool,
    base_menu: Option<BaseMenu>,
    /// Generation of reads (discarding old results).
    generation: u64,
    /// Notes (in the order they were made). Only for the bundling unit (`context.scope`).
    notes: Vec<ReviewNote>,
    /// Unit read `notes` (reload when switched).
    notes_scope: Option<String>,
    /// Repositioned notes id (R01 - not attached to the line, but placed immediately after the file heading with the original excerpt).
    lost_notes: HashSet<String>,
    selection: Option<LineSelection>,
    /// While selecting the range by dragging.
    selecting: bool,
    draft: Option<NoteDraft>,
    /// Are you opening the list of trays at the bottom?
    tray_open: bool,
    send_menu: Option<SendMenu>,
    /// A column in which notes are written in order (R03, created when writing for the first time). Different background tasks for each entry
    /// If you throw it, the order in which it arrives at DB will be changed, potentially rewinding to an old text or reviving deleted notes.
    note_writes: Option<futures::channel::mpsc::UnboundedSender<NoteWrite>>,
    /// Posts that could not be saved (you can put them in the tray and try again; the text will remain here).
    failed_note_writes: Vec<NoteWrite>,
    /// id for notes deleted in this view (do not write back deleted notes on retry).
    deleted_note_ids: HashSet<String>,
}

impl EventEmitter<ReviewEvent> for ReviewView {}

impl Focusable for ReviewView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for ReviewView {
    /// Closed session: Stops loading the background (R02, remaining git, does not load or highlight).
    fn drop(&mut self) {
        self.load_cancel.cancel();
    }
}

impl ReviewView {
    pub fn new(theme: Theme, cx: &mut Context<Self>) -> Self {
        let accent = theme.fg1;
        Self {
            theme,
            accent,
            focus_handle: cx.focus_handle(),
            context: None,
            base: ReviewBase::Head,
            base_chosen: false,
            ignore_whitespace: false,
            load: Load::Idle,
            diff: None,
            syntax: Vec::new(),
            syntax_text_bytes: 0,
            syntax_loader: None,
            load_cancel: ReviewCancel::new(),
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(600.)),
            expansions: HashMap::new(),
            collapsed_files: HashSet::new(),
            collapsed_dirs: HashSet::new(),
            reviewed: HashMap::new(),
            reviewed_stale: HashSet::new(),
            fingerprints: Vec::new(),
            show_tree: true,
            picked_file: None,
            outdated: false,
            base_menu: None,
            generation: 0,
            notes: Vec::new(),
            notes_scope: None,
            lost_notes: HashSet::new(),
            selection: None,
            selecting: false,
            draft: None,
            tray_open: false,
            send_menu: None,
            note_writes: None,
            failed_note_writes: Vec::new(),
            deleted_note_ids: HashSet::new(),
        }
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    /// Pass the comparison location (call each time before displaying). When the location changes, discard the contents and make sure that base of Task is
    /// If it is only received later (restoration of ledger), the default criteria will be override unless the user has selected it.
    pub fn set_context(&mut self, context: ReviewContext, cx: &mut Context<Self>) {
        let same_place = self.context.as_ref().is_some_and(|current| {
            current.host.id() == context.host.id() && current.root == context.root
        });
        let base_moved = self
            .context
            .as_ref()
            .is_some_and(|current| current.task_base != context.task_base);
        self.accent = context.accent;
        let default_base = default_base(&context);
        self.context = Some(context);
        if !same_place {
            // There is no need to read the previous location (do not read the rest).
            self.cancel_loading();
            self.base = default_base;
            self.base_chosen = false;
            self.load = Load::Idle;
            self.diff = None;
            self.syntax.clear();
            self.syntax_text_bytes = 0;
            self.rows.clear();
            self.list.reset(0);
            self.expansions.clear();
            self.collapsed_files.clear();
            self.reviewed.clear();
            self.reviewed_stale.clear();
            self.fingerprints.clear();
            self.outdated = false;
            self.base_menu = None;
            self.selection = None;
            self.draft = None;
            self.send_menu = None;
        } else if base_moved && !self.base_chosen && self.base != default_base {
            self.base = default_base;
            if self.load != Load::Idle {
                self.reload(cx);
            }
        }
        self.load_notes_if_needed(cx);
        cx.notify();
    }

    /// Displayed: Read if you haven't already. If you close it in the middle of the whole sentence ([`Self::deactivate`]),
    /// Continue reading from the unfinished file.
    pub fn activate(&mut self, cx: &mut Context<Self>) {
        match self.load {
            Load::Idle => self.reload(cx),
            Load::Ready => {
                if let Some(job) = self.start_syntax_job() {
                    cx.spawn(async move |this, cx| job.run(this, cx).await)
                        .detach();
                }
            }
            Load::Loading | Load::Failed(_) => {}
        }
    }

    /// Off the screen (closed tab): Cancel loading of background (R02, remaining git, loading,
    /// (no highlighting). Leave the differences, full text, viewed marker, and notes that you have finished reading. If you are in the middle of the difference, then
    /// When displayed, reload, if it is in the middle of the full text, read from where it continues ([`Self::activate`]).
    pub fn deactivate(&mut self, cx: &mut Context<Self>) {
        let loading = self.load == Load::Loading;
        let highlighting = self.syntax_loader == Some(self.generation);
        if !loading && !highlighting {
            return;
        }
        self.cancel_loading();
        if loading {
            self.load = Load::Idle;
        }
        cx.notify();
    }

    /// cancel the current read (difference/full text) and advance the generation. The background work stops at the break (the rest
    /// (I don't read it), and the results that arrive before it stops are discarded in generations.
    fn cancel_loading(&mut self) {
        self.load_cancel.cancel();
        self.load_cancel = ReviewCancel::new();
        self.generation += 1;
        self.syntax_loader = None;
    }

    /// Signal that the work tree has changed (reload only when pressed by the user = does not move the line being read).
    pub fn mark_outdated(&mut self, cx: &mut Context<Self>) {
        if self.load == Load::Ready && !self.outdated {
            self.outdated = true;
            cx.notify();
        }
    }

    /// Opened (not Idle)?
    pub fn has_loaded(&self) -> bool {
        self.load != Load::Idle
    }

    /// Resolved criteria (after loading).
    pub fn base_oid(&self) -> Option<&str> {
        self.diff.as_ref().map(|diff| diff.base_oid.as_str())
    }

    /// Current standards (for test probes).
    pub fn base(&self) -> &ReviewBase {
        &self.base
    }

    /// Number of files in line (for test probes).
    pub fn file_count(&self) -> usize {
        self.diff.as_ref().map_or(0, |diff| diff.files.len())
    }

    /// Reading status (for probe): Status, number of files whose entire text has been read, and number of files.
    pub fn load_progress(&self) -> (&'static str, usize, usize) {
        let state = match self.load {
            Load::Idle => "idle",
            Load::Loading => "loading",
            Load::Ready => "ready",
            Load::Failed(_) => "failed",
        };
        let loaded = self.syntax.iter().filter(|syntax| syntax.is_some()).count();
        (state, loaded, self.syntax.len())
    }

    /// Select criteria (menu probe).
    pub fn select_base(&mut self, base: ReviewBase, cx: &mut Context<Self>) {
        self.base_menu = None;
        self.base_chosen = true;
        if self.base != base || self.load != Load::Ready {
            self.base = base;
            self.reload(cx);
        }
        cx.notify();
    }

    /// Are you ignoring white space?
    pub fn ignores_whitespace(&self) -> bool {
        self.ignore_whitespace
    }

    /// Ignore whitespace (`git diff -w`)?
    pub fn set_ignore_whitespace(&mut self, ignore: bool, cx: &mut Context<Self>) {
        if self.ignore_whitespace != ignore {
            self.ignore_whitespace = ignore;
            self.reload(cx);
        }
    }

    /// Open all folds one step (create an "open state" with probe/photography).
    pub fn expand_first_fold(&mut self, cx: &mut Context<Self>) {
        let target = self.rows.iter().find_map(|row| match row {
            Row::Fold {
                file,
                gap,
                expandable: true,
                ..
            } => Some((*file, *gap)),
            _ => None,
        });
        if let Some((file, gap)) = target {
            self.expand(file, gap, cx);
        }
    }

    /// reload (Standard `-w` remains the same. Open fold viewed marker Keep scroll position). The previous loading was
    /// Cancel (R02, remaining git of old standard, do not read or highlight).
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(context) = self.context.clone() else {
            return;
        };
        self.cancel_loading();
        let generation = self.generation;
        let cancel = self.load_cancel.clone();
        self.load = Load::Loading;
        self.outdated = false;
        cx.notify();
        let base = self.base.clone();
        let ignore_whitespace = self.ignore_whitespace;
        cx.spawn(async move |this, cx| {
            let host = context.host.clone();
            let root = context.root.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    project::review::review_diff_on(
                        host.as_ref(),
                        &root,
                        &base,
                        ignore_whitespace,
                        &cancel,
                    )
                    .map(|diff| {
                        let fingerprints = diff.files.iter().map(file_fingerprint).collect();
                        (diff, fingerprints)
                    })
                })
                .await;
            let job = this.update(cx, |this, cx| {
                // Discard the results received after cancelta (reloadta/closed).
                if this.generation != generation {
                    return None;
                }
                match result {
                    Ok((diff, fingerprints)) => {
                        this.apply_diff(Arc::new(diff), fingerprints, cx);
                        this.start_syntax_job()
                    }
                    // cancel also advances the generation, so it will not come here (even if it does, it will not be marked as a failure).
                    Err(ReviewError::Cancelled) => None,
                    Err(error) => {
                        this.load = Load::Failed(error);
                        cx.notify();
                        None
                    }
                }
            });
            // The full text and highlights are colored as they arrive (don't wait for the first display).
            if let Ok(Some(job)) = job {
                job.run(this, cx).await;
            }
        })
        .detach();
    }

    /// If there is a file whose entire text has not been read, create a background job that reads from the beginning (immediately after loading,
    /// (When it is re-displayed after being closed in the middle of a full text). `None` while reading/read all/no differences.
    /// Read the full text only within the remainder of the entire review budget (R02).
    fn start_syntax_job(&mut self) -> Option<SyntaxJob> {
        if self.load != Load::Ready {
            return None;
        }
        if self.load_cancel.is_cancelled() {
            // Previous work ceases to be undone: read more in New Signs and Generations.
            self.cancel_loading();
        } else if self.syntax_loader == Some(self.generation) {
            return None;
        }
        let host = self.context.as_ref()?.host.clone();
        let diff = self.diff.clone()?;
        let first = self.syntax.iter().position(Option::is_none)?;
        let budget = project::review::MAX_TOTAL_TEXT_BYTES.saturating_sub(self.syntax_text_bytes);
        self.syntax_loader = Some(self.generation);
        Some(SyntaxJob {
            generation: self.generation,
            cancel: self.load_cancel.clone(),
            host,
            diff,
            first,
            budget: Arc::new(AtomicUsize::new(budget)),
        })
    }

    fn apply_diff(
        &mut self,
        diff: Arc<ReviewDiff>,
        fingerprints: Vec<u64>,
        cx: &mut Context<Self>,
    ) {
        let anchor = self.scroll_anchor();
        self.refresh_reviewed_marks(&diff, &fingerprints);
        self.fingerprints = fingerprints;
        self.syntax = vec![None; diff.files.len()];
        self.syntax_text_bytes = 0;
        self.diff = Some(diff);
        self.load = Load::Ready;
        self.picked_file = None;
        self.reconcile_notes(cx);
        self.rebuild_rows_at(anchor);
        cx.notify();
    }

    /// Reorder the lines (keep the scroll position on the same line).
    fn rebuild_rows(&mut self) {
        let anchor = self.scroll_anchor();
        self.rebuild_rows_at(anchor);
    }

    fn rebuild_rows_at(&mut self, anchor: Option<(RowAnchor, gpui::Pixels)>) {
        let Some(diff) = self.diff.clone() else {
            self.rows.clear();
            self.list.reset(0);
            return;
        };
        let totals: Vec<Option<u32>> = self
            .syntax
            .iter()
            .map(|syntax| {
                syntax
                    .as_ref()
                    .and_then(|syntax| syntax.new.as_ref())
                    .map(|text| text.lines.len() as u32)
            })
            .collect();
        let editing = self.draft.as_ref().and_then(|draft| draft.editing.clone());
        let mut row_notes: Vec<RowNote> = self
            .notes
            .iter()
            .enumerate()
            .filter(|(_, note)| Some(&note.id) != editing.as_ref())
            .map(|(index, note)| {
                let NoteTarget::DiffLines(target) = &note.target;
                RowNote {
                    path: target.path.clone(),
                    side: target.side,
                    // Notes whose positions have changed (R01) are not attached to the line. There is no line 0 = it appears immediately after the heading.
                    line: if self.lost_notes.contains(&note.id) {
                        0
                    } else {
                        target.end
                    },
                    note: Some(index),
                }
            })
            .collect();
        if let Some(draft) = &self.draft {
            row_notes.push(RowNote {
                path: draft.target.path.clone(),
                side: draft.target.side,
                line: draft.target.end,
                note: None,
            });
        }
        // The selection is carried over to "which row" (points to the same row even if the row order changes).
        let selection = self.selection.and_then(|selection| {
            Some((
                self.row_anchor(selection.anchor)?,
                self.row_anchor(selection.head)?,
            ))
        });
        self.rows = build_rows(&RowInputs {
            files: &diff.files,
            new_totals: &totals,
            expansions: &self.expansions,
            collapsed: &self.collapsed_files,
            notes: &row_notes,
        });
        self.list.reset(self.rows.len());
        self.selection = selection.and_then(|(anchor, head)| {
            Some(LineSelection {
                anchor: self.find_exact_anchor(&anchor)?,
                head: self.find_exact_anchor(&head)?,
            })
        });
        if let Some((anchor, offset)) = anchor {
            if let Some(item_ix) = self.find_anchor(&anchor) {
                self.list.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: offset,
                });
            }
        }
    }

    fn scroll_anchor(&self) -> Option<(RowAnchor, gpui::Pixels)> {
        let top = self.list.logical_scroll_top();
        let anchor = self.row_anchor(top.item_ix)?;
        Some((anchor, top.offset_in_item))
    }

    fn row_anchor(&self, index: usize) -> Option<RowAnchor> {
        let diff = self.diff.as_ref()?;
        let row = self.rows.get(index)?;
        let path = diff.files.get(row.file())?.path.clone();
        Some(match row {
            Row::FileHeader { .. } | Row::Notice { .. } => RowAnchor::File(path),
            Row::Line { file, hunk, line } => {
                let line = diff.files[*file].hunks.get(*hunk)?.lines.get(*line)?;
                RowAnchor::Line {
                    path,
                    old: line.old_line,
                    new: line.new_line,
                }
            }
            Row::Context {
                old_line, new_line, ..
            } => RowAnchor::Line {
                path,
                old: Some(*old_line),
                new: Some(*new_line),
            },
            Row::Fold { gap, .. } => RowAnchor::Fold {
                path,
                gap: gap.index,
            },
            Row::Note { note, .. } => RowAnchor::Note(self.notes.get(*note)?.id.clone()),
            Row::Draft { .. } => RowAnchor::Draft,
        })
    }

    fn find_exact_anchor(&self, anchor: &RowAnchor) -> Option<usize> {
        (0..self.rows.len()).find(|index| self.row_anchor(*index).as_ref() == Some(anchor))
    }

    fn find_anchor(&self, anchor: &RowAnchor) -> Option<usize> {
        self.find_exact_anchor(anchor).or_else(|| match anchor {
            RowAnchor::File(path) | RowAnchor::Line { path, .. } | RowAnchor::Fold { path, .. } => {
                self.file_header_row_by_path(path)
            }
            RowAnchor::Note(_) | RowAnchor::Draft => None,
        })
    }

    fn file_header_row_by_path(&self, path: &str) -> Option<usize> {
        let diff = self.diff.as_ref()?;
        let file = diff.files.iter().position(|file| file.path == path)?;
        self.file_header_row(file)
    }

    fn file_header_row(&self, file: usize) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| matches!(row, Row::FileHeader { file: header } if *header == file))
    }

    /// Jump to the heading of the file you pressed from the tree.
    pub fn scroll_to_file(&mut self, file: usize, cx: &mut Context<Self>) {
        if let Some(item_ix) = self.file_header_row(file) {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
            self.picked_file = Some(file);
            cx.notify();
        }
    }

    fn expand(&mut self, file: usize, gap: Gap, cx: &mut Context<Self>) {
        let Some(path) = self
            .diff
            .as_ref()
            .and_then(|diff| diff.files.get(file))
            .map(|file| file.path.clone())
        else {
            return;
        };
        let key = (path, gap.index);
        let current = self.expansions.get(&key).copied().unwrap_or_default();
        self.expansions.insert(key, expand_gap(&gap, current));
        self.rebuild_rows();
        cx.notify();
    }

    fn toggle_file_collapsed(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(path) = self
            .diff
            .as_ref()
            .and_then(|diff| diff.files.get(file))
            .map(|file| file.path.clone())
        else {
            return;
        };
        if !self.collapsed_files.remove(&path) {
            self.collapsed_files.insert(path);
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn toggle_reviewed(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some((path, base)) = self.diff.as_ref().and_then(|diff| {
            let entry = diff.files.get(file)?;
            Some((entry.path.clone(), diff.base_oid.clone()))
        }) else {
            return;
        };
        let Some(fingerprint) = self.fingerprints.get(file).copied() else {
            return;
        };
        // Saw = folded (same feel as Viewed in GitHub). After removing it, open it again.
        if self.is_reviewed(file) {
            self.reviewed.remove(&path);
            self.collapsed_files.remove(&path);
        } else {
            self.reviewed
                .insert(path.clone(), ReviewedMark { base, fingerprint });
            self.reviewed_stale.remove(&path);
            self.collapsed_files.insert(path);
        }
        self.rebuild_rows();
        cx.notify();
    }

    /// Did you "look" at this file with its current contents? (If it has changed after looking, `false`).
    pub(crate) fn is_reviewed(&self, file: usize) -> bool {
        let (Some(diff), Some(fingerprint)) = (self.diff.as_ref(), self.fingerprints.get(file))
        else {
            return false;
        };
        diff.files.get(file).is_some_and(|entry| {
            self.reviewed
                .get(&entry.path)
                .is_some_and(|mark| mark.base == diff.base_oid && mark.fingerprint == *fingerprint)
        })
    }

    /// Did the content change after viewing? (Display "Changes made after viewing").
    pub(crate) fn is_reviewed_stale(&self, file: usize) -> bool {
        self.diff
            .as_ref()
            .and_then(|diff| diff.files.get(file))
            .is_some_and(|entry| self.reviewed_stale.contains(&entry.path))
    }

    /// Match the difference between reload and the "seen" mark (R01). Unmark files whose contents have changed based on the same criteria,
    /// Open the fold and make changes after viewing. Discard marks of files that disappear from the difference. Marks with different standards
    /// Don't touch it (it will recover if you return to the standard).
    fn refresh_reviewed_marks(&mut self, diff: &ReviewDiff, fingerprints: &[u64]) {
        let current: HashMap<&str, u64> = diff
            .files
            .iter()
            .zip(fingerprints)
            .map(|(file, fingerprint)| (file.path.as_str(), *fingerprint))
            .collect();
        let changed: Vec<String> = self
            .reviewed
            .iter()
            .filter(|(path, mark)| {
                mark.base == diff.base_oid && current.get(path.as_str()) != Some(&mark.fingerprint)
            })
            .map(|(path, _)| path.clone())
            .collect();
        for path in changed {
            self.reviewed.remove(&path);
            if current.contains_key(path.as_str()) {
                self.collapsed_files.remove(&path);
                self.reviewed_stale.insert(path);
            }
        }
        self.reviewed_stale
            .retain(|path| current.contains_key(path.as_str()));
    }

    fn open_file(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(diff) = self.diff.as_ref() else {
            return;
        };
        let Some(entry) = diff.files.get(file) else {
            return;
        };
        if entry.kind == FileChangeKind::Deleted {
            return;
        }
        let line = entry
            .hunks
            .iter()
            .flat_map(|hunk| hunk.lines.iter())
            .find(|line| line.kind == DiffLineKind::Added)
            .and_then(|line| line.new_line)
            .or_else(|| entry.hunks.first().map(|hunk| hunk.new_span().start));
        cx.emit(ReviewEvent::OpenFile {
            path: diff.repo_root.join(&entry.path),
            line,
        });
    }

    /// Open/close menu of criteria (Tip Probe in toolbar).
    pub fn toggle_base_menu(&mut self, cx: &mut Context<Self>) {
        if self.base_menu.take().is_some() {
            cx.notify();
            return;
        }
        let Some(context) = self.context.clone() else {
            return;
        };
        self.base_menu = Some(BaseMenu {
            branches: None,
            commits: None,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let host = context.host.clone();
            let root = context.root.clone();
            let (branches, commits) = cx
                .background_executor()
                .spawn(async move {
                    let branches = project::git_branches_on(host.as_ref(), &root);
                    let commits = project::git_log_graph_on(host.as_ref(), &root, MENU_COMMITS)
                        .into_iter()
                        .map(|commit| (commit.short_hash, commit.summary))
                        .collect::<Vec<_>>();
                    (branches, commits)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(menu) = this.base_menu.as_mut() {
                    menu.branches = Some(branches);
                    menu.commits = Some(commits);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.key == "escape" {
            if self.send_menu.take().is_some()
                || self.base_menu.take().is_some()
                || self.selection.take().is_some()
            {
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        // From then on, only when the focus is on the list itself (does not steal keystroke in the note input field).
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let modifiers = keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
            return;
        }
        match keystroke.key.as_str() {
            "up" => self.move_selection(-1, modifiers.shift, cx),
            "down" => self.move_selection(1, modifiers.shift, cx),
            "c" if !modifiers.shift => self.open_draft(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Display of standards (shared with toolbar tips and empty guides).
    fn base_label(&self) -> String {
        let resolved = self.base_oid().map(short_sha).unwrap_or_default();
        match &self.base {
            ReviewBase::Head => i18n::t!("review.base_head"),
            ReviewBase::Commit(rev) => {
                let task = self
                    .context
                    .as_ref()
                    .and_then(|context| context.task_base.as_deref());
                let sha = if resolved.is_empty() {
                    short_sha(rev)
                } else {
                    resolved
                };
                if task == Some(rev.as_str()) {
                    i18n::t!("review.base_task", "sha" => sha)
                } else {
                    i18n::t!("review.base_commit", "sha" => sha)
                }
            }
            ReviewBase::Branch(name) if resolved.is_empty() => {
                i18n::t!("review.base_branch_pending", "branch" => name)
            }
            ReviewBase::Branch(name) => {
                i18n::t!("review.base_branch", "branch" => name, "sha" => resolved)
            }
        }
    }
}

/// What is required to draw one line.
struct CodeLine<'a> {
    index: usize,
    kind: DiffLineKind,
    old_line: Option<u32>,
    new_line: Option<u32>,
    text: &'a str,
    spans: &'a [(Range<usize>, lang::HighlightKind)],
    no_newline: bool,
}

/// Select (top, bottom).
fn ordered(selection: LineSelection) -> (usize, usize) {
    if selection.anchor <= selection.head {
        (selection.anchor, selection.head)
    } else {
        (selection.head, selection.anchor)
    }
}

/// If there is base of Task, then it is, otherwise HEAD.
fn default_base(context: &ReviewContext) -> ReviewBase {
    match &context.task_base {
        Some(oid) if !oid.is_empty() => ReviewBase::Commit(oid.clone()),
        _ => ReviewBase::Head,
    }
}

/// Short SHA (7 digits) for display.
pub fn short_sha(oid: &str) -> String {
    oid.chars().take(7).collect()
}

/// Read the full text and highlights background work ([`ReviewView::start_syntax_job`]). From the file `first`
/// Read each chunk and color as you receive it. Once canceled, the remaining files will not be read (R02).
struct SyntaxJob {
    generation: u64,
    cancel: ReviewCancel,
    host: Arc<dyn Host>,
    diff: Arc<ReviewDiff>,
    /// The first file to read (if you close it in the middle of a full text, the first file you haven't finished reading).
    first: usize,
    /// The remaining bytes (R02) that can be used for the full text of the entire review.
    budget: Arc<AtomicUsize>,
}

impl SyntaxJob {
    async fn run(self, this: WeakEntity<ReviewView>, cx: &mut AsyncApp) {
        // Since the color is subtracted from the entire text when drawing, rearrange the lines (determines the number of lines to fold) once every few chunks.
        // Summary: Be sure to do this in the last chunk.
        let count = self.diff.files.len();
        let generation = self.generation;
        let mut rebuilt_at: Option<Instant> = None;
        for start in (self.first..count).step_by(SYNTAX_CHUNK) {
            if self.cancel.is_cancelled() {
                break;
            }
            let end = (start + SYNTAX_CHUNK).min(count);
            let last_chunk = end == count;
            let host = self.host.clone();
            let diff = self.diff.clone();
            let budget = self.budget.clone();
            let cancel = self.cancel.clone();
            let loaded = cx
                .background_executor()
                .spawn(
                    async move { load_syntax(host.as_ref(), &diff, start..end, &budget, &cancel) },
                )
                .await;
            let current = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return false;
                }
                // Only the chunks that were read were canceled (the rest will be read when you continue reading).
                let finished = last_chunk && loaded.len() == end - start;
                for (offset, (file_syntax, bytes)) in loaded.into_iter().enumerate() {
                    if let Some(slot) = this.syntax.get_mut(start + offset) {
                        *slot = Some(Arc::new(file_syntax));
                        this.syntax_text_bytes += bytes;
                    }
                }
                if finished {
                    this.syntax_loader = None;
                }
                let due =
                    finished || rebuilt_at.is_none_or(|at| at.elapsed() >= ROW_REBUILD_INTERVAL);
                if due {
                    // You can also check the lines outside (open and folded lines) where the whole text has arrived = diff.
                    this.reconcile_notes(cx);
                    this.rebuild_rows();
                    rebuilt_at = Some(Instant::now());
                }
                cx.notify();
                true
            });
            if !matches!(current, Ok(true)) {
                break;
            }
        }
    }
}

/// Read and highlight the full text in the background thread (`range` files only). `budget` throughout the review
/// Files that could not be subtracted from the remaining bytes (R02) that can be used for the full text do not have the full text (uncolored/folded
/// I can't open it. (The difference line is visible as is.) The return value is the entire text for each file and the bytes used for it.
/// When `cancel` is set, stop there and return only the files that have been read (do not have the one file that has been read).
fn load_syntax(
    host: &dyn Host,
    diff: &ReviewDiff,
    range: Range<usize>,
    budget: &AtomicUsize,
    cancel: &ReviewCancel,
) -> Vec<(FileSyntax, usize)> {
    let mut loaded = Vec::new();
    for file in &diff.files[range] {
        if cancel.is_cancelled() {
            break;
        }
        if budget.load(Ordering::Relaxed) == 0 {
            loaded.push((FileSyntax::default(), 0));
            continue;
        }
        let Ok(texts) = project::review::review_file_texts_on(
            host,
            &diff.repo_root,
            &diff.base_oid,
            file,
            cancel,
        ) else {
            // It was canceled while I was reading it (I also stopped git on the old side).
            break;
        };
        // Also view before highlighting (analysis). The full text of cancel is not analyzed.
        if cancel.is_cancelled() {
            break;
        }
        let bytes =
            texts.old.as_ref().map_or(0, String::len) + texts.new.as_ref().map_or(0, String::len);
        let reserved = budget
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(bytes)
            })
            .is_ok();
        if !reserved {
            loaded.push((FileSyntax::default(), 0));
            continue;
        }
        loaded.push((
            FileSyntax {
                old: texts
                    .old
                    .map(|text| highlight_text(Path::new(file.base_path()), &text)),
                new: texts
                    .new
                    .map(|text| highlight_text(Path::new(&file.path), &text)),
            },
            bytes,
        ));
    }
    loaded
}

/// Make the body of the line colored StyledText (open the tab blank and shift the color range accordingly).
fn styled_code(
    text: &str,
    spans: &[(Range<usize>, lang::HighlightKind)],
    theme: &Theme,
) -> StyledText {
    if !text.contains('\t') {
        let highlights = spans
            .iter()
            .filter(|(range, _)| range.end <= text.len())
            .map(|(range, kind)| {
                (
                    range.clone(),
                    HighlightStyle {
                        color: Some(editor_view::syntax_color(*kind, &theme.syntax)),
                        ..Default::default()
                    },
                )
            })
            .collect::<Vec<_>>();
        let styled = StyledText::new(SharedString::from(text.to_string()));
        return if highlights.is_empty() {
            styled
        } else {
            styled.with_highlights(highlights)
        };
    }
    // Mapping from the string used to open the tab to positions after expansion (original byte positions).
    let mut expanded = String::with_capacity(text.len() + 8);
    let mut map = vec![0usize; text.len() + 1];
    for (index, character) in text.char_indices() {
        map[index] = expanded.len();
        if character == '\t' {
            expanded.push_str(TAB_SPACES);
        } else {
            expanded.push(character);
        }
    }
    map[text.len()] = expanded.len();
    let highlights = spans
        .iter()
        .filter(|(range, _)| range.end <= text.len())
        .map(|(range, kind)| {
            (
                map[range.start]..map[range.end],
                HighlightStyle {
                    color: Some(editor_view::syntax_color(*kind, &theme.syntax)),
                    ..Default::default()
                },
            )
        })
        .filter(|(range, _)| !range.is_empty())
        .collect::<Vec<_>>();
    let styled = StyledText::new(SharedString::from(expanded));
    if highlights.is_empty() {
        styled
    } else {
        styled.with_highlights(highlights)
    }
}

// ── Rendering ──

impl ReviewView {
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let (files, additions, deletions) = self
            .diff
            .as_ref()
            .map(|diff| {
                diff.files
                    .iter()
                    .fold((0, 0, 0), |(files, additions, deletions), file| {
                        (
                            files + 1,
                            additions + file.additions,
                            deletions + file.deletions,
                        )
                    })
            })
            .unwrap_or((0, 0, 0));
        let chip = |id: &'static str, label: SharedString, active: bool| {
            div()
                .id(id)
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.))
                .h(px(22.))
                .px(px(8.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.5))
                .text_color(if active { theme.fg0 } else { theme.fg1 })
                .when(active, |chip| chip.bg(self.accent.alpha(0.16)))
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(label)
        };
        div()
            .flex_none()
            .h(px(TOOLBAR_HEIGHT))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .bg(theme.bg0)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("review-tree-toggle")
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(4.))
                    .text_size(px(13.))
                    .text_color(if self.show_tree { theme.fg0 } else { theme.fg2 })
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child("☰")
                    .tooltip(Tooltip::text(i18n::t!("review.tree_tip"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.show_tree = !this.show_tree;
                            cx.notify();
                        }),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("review.compare"))),
            )
            .child(
                chip(
                    "review-base",
                    SharedString::from(format!("{} ▾", self.base_label())),
                    self.base_menu.is_some(),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_base_menu(cx);
                    }),
                ),
            )
            .child(
                chip(
                    "review-whitespace",
                    SharedString::from(i18n::t!("review.ignore_whitespace")),
                    self.ignore_whitespace,
                )
                .tooltip(Tooltip::text(
                    i18n::t!("review.ignore_whitespace_tip"),
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        let ignore = !this.ignore_whitespace;
                        this.set_ignore_whitespace(ignore, cx);
                    }),
                ),
            )
            .child(div().flex_1())
            .when(self.load == Load::Loading, |bar| {
                bar.child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!("review.loading"))),
                )
            })
            .when(self.diff.is_some(), |bar| {
                bar.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(11.5))
                        .child(div().text_color(theme.fg1).child(SharedString::from(
                            i18n::t!("review.files", "count" => files),
                        )))
                        .child(
                            div()
                                .text_color(theme.ok)
                                .child(SharedString::from(format!("+{additions}"))),
                        )
                        .child(
                            div()
                                .text_color(theme.err)
                                .child(SharedString::from(format!("−{deletions}"))),
                        ),
                )
            })
            .child(
                div()
                    .id("review-refresh")
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(6.))
                    .h(px(22.))
                    .rounded(px(5.))
                    .text_size(px(11.5))
                    .text_color(if self.outdated { theme.fg0 } else { theme.fg2 })
                    .when(self.outdated, |button| {
                        button.border_1().border_color(theme.border)
                    })
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child("↻")
                    .when(self.outdated, |button| {
                        button.child(SharedString::from(i18n::t!("review.outdated")))
                    })
                    .tooltip(Tooltip::text(i18n::t!("review.refresh_tip"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.reload(cx)),
                    ),
            )
    }

    fn render_base_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.base_menu.as_ref()?;
        let theme = self.theme.clone();
        let heading = |label: String| {
            div()
                .px(px(10.))
                .pt(px(8.))
                .pb(px(3.))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg2)
                .child(SharedString::from(label))
        };
        let item =
            |id: (&'static str, usize), label: String, detail: Option<String>, selected: bool| {
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .text_color(if selected { theme.fg0 } else { theme.fg1 })
                    .when(selected, |item| item.bg(self.accent.alpha(0.16)))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(SharedString::from(label)),
                    )
                    .when_some(detail, |item, detail| {
                        item.child(
                            div()
                                .ml_auto()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(detail)),
                        )
                    })
            };
        let mut body = div().flex().flex_col().p(px(4.));
        if let Some(task_base) = self
            .context
            .as_ref()
            .and_then(|context| context.task_base.clone())
        {
            let selected = self.base == ReviewBase::Commit(task_base.clone());
            let target = ReviewBase::Commit(task_base.clone());
            body = body.child(
                item(
                    ("review-base-task", 0),
                    i18n::t!("review.menu_task"),
                    Some(short_sha(&task_base)),
                    selected,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.select_base(target.clone(), cx);
                    }),
                ),
            );
        }
        body = body.child(
            item(
                ("review-base-head", 0),
                i18n::t!("review.menu_head"),
                None,
                self.base == ReviewBase::Head,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.select_base(ReviewBase::Head, cx);
                }),
            ),
        );
        body = body.child(heading(i18n::t!("review.menu_branches")));
        match &menu.branches {
            None => body = body.child(heading(i18n::t!("review.menu_loading"))),
            Some(branches) => {
                for (index, branch) in branches.iter().enumerate() {
                    let target = ReviewBase::Branch(branch.clone());
                    let selected = self.base == target;
                    body = body.child(
                        item(
                            ("review-base-branch", index),
                            format!("⎇ {branch}"),
                            None,
                            selected,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.select_base(target.clone(), cx);
                            }),
                        ),
                    );
                }
            }
        }
        body = body.child(heading(i18n::t!("review.menu_commits")));
        if let Some(commits) = &menu.commits {
            for (index, (sha, summary)) in commits.iter().enumerate() {
                let target = ReviewBase::Commit(sha.clone());
                let selected = matches!(&self.base, ReviewBase::Commit(rev) if rev.starts_with(sha.as_str()) || sha.starts_with(rev.as_str()));
                body = body.child(
                    item(
                        ("review-base-commit", index),
                        summary.clone(),
                        Some(sha.clone()),
                        selected,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.select_base(target.clone(), cx);
                        }),
                    ),
                );
            }
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.base_menu = None;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("review-base-menu")
                        .absolute()
                        .top(px(TOOLBAR_HEIGHT - 2.))
                        .left(px(64.))
                        .w(px(380.))
                        .max_h(px(380.))
                        .overflow_y_scroll()
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(px(8.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(6.),
                            gpui::hsla(0., 0., 0., 0.35),
                        )
                        .blur_radius(px(16.))])
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(body),
                )
                .into_any_element(),
        )
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let Some(diff) = self.diff.clone() else {
            return div()
                .w(px(TREE_WIDTH))
                .h_full()
                .flex_none()
                .bg(theme.bg0)
                .border_r_1()
                .border_color(theme.border)
                .into_any_element();
        };
        let current = self.picked_file.or_else(|| {
            self.rows
                .get(self.list.logical_scroll_top().item_ix)
                .map(Row::file)
        });
        let mut tree = div()
            .id("review-tree")
            .w(px(TREE_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .py(px(4.))
            .overflow_y_scroll()
            .bg(theme.bg0)
            .border_r_1()
            .border_color(theme.border);
        for (index, entry) in build_tree(&diff.files, &self.collapsed_dirs)
            .into_iter()
            .enumerate()
        {
            tree = tree.child(match entry {
                TreeEntry::Directory { path, label, depth } => {
                    let open = !self.collapsed_dirs.contains(&path);
                    div()
                        .id(("review-tree-dir", index))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .h(px(22.))
                        .pl(px(8. + depth as f32 * 12.))
                        .pr(px(8.))
                        .text_size(px(11.5))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3))
                        .child(
                            div()
                                .flex_none()
                                .w(px(10.))
                                .child(if open { "▾" } else { "▸" }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(SharedString::from(label)),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if !this.collapsed_dirs.remove(&path) {
                                    this.collapsed_dirs.insert(path.clone());
                                }
                                cx.notify();
                            }),
                        )
                        .into_any_element()
                }
                TreeEntry::File { file, label, depth } => {
                    let entry = &diff.files[file];
                    let selected = current == Some(file);
                    let reviewed = self.is_reviewed(file);
                    let stale = !reviewed && self.is_reviewed_stale(file);
                    div()
                        .id(("review-tree-file", index))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .h(px(22.))
                        .pl(px(8. + depth as f32 * 12.))
                        .pr(px(8.))
                        .border_l_2()
                        .border_color(if selected {
                            self.accent
                        } else {
                            gpui::transparent_black()
                        })
                        .when(selected, |row| row.bg(theme.bg3))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3))
                        .child(
                            div()
                                .flex_none()
                                .w(px(10.))
                                .text_size(px(10.5))
                                .text_color(status_tint(&theme, entry.kind))
                                .child(entry.kind.letter()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(if reviewed { theme.fg2 } else { theme.fg0 })
                                .child(SharedString::from(label)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(if stale { theme.warn } else { theme.fg2 })
                                .child(SharedString::from(if reviewed {
                                    "✓".to_string()
                                } else if stale {
                                    format!("↻ {}", counts_label(entry))
                                } else {
                                    counts_label(entry)
                                })),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| this.scroll_to_file(file, cx)),
                        )
                        .into_any_element()
                }
            });
        }
        tree.into_any_element()
    }

    fn render_body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let centered = |text: String| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px(px(20.))
                .text_size(px(12.5))
                .text_color(theme.fg2)
                .child(SharedString::from(text))
                .into_any_element()
        };
        if let Load::Failed(error) = &self.load {
            return centered(error_label(error));
        }
        let Some(diff) = self.diff.as_ref() else {
            return centered(i18n::t!("review.loading"));
        };
        if diff.files.is_empty() {
            return centered(i18n::t!("review.empty", "base" => self.base_label()));
        }
        list(self.list.clone(), cx.processor(Self::render_row))
            .size_full()
            .into_any_element()
    }

    fn render_row(
        &mut self,
        index: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (Some(diff), Some(row)) = (self.diff.clone(), self.rows.get(index).cloned()) else {
            return div().into_any_element();
        };
        match row {
            Row::FileHeader { file } => self.render_file_header(&diff, file, cx),
            Row::Notice { file, notice } => self.render_notice(&diff.files[file], notice),
            Row::Line { file, hunk, line } => {
                let entry = &diff.files[file];
                let Some(line) = entry.hunks.get(hunk).and_then(|hunk| hunk.lines.get(line)) else {
                    return div().into_any_element();
                };
                let syntax = self.syntax.get(file).cloned().flatten();
                let highlighted = syntax.as_ref().and_then(|syntax| match line.kind {
                    DiffLineKind::Removed => syntax
                        .old
                        .as_ref()
                        .zip(line.old_line)
                        .and_then(|(text, number)| text.line(number)),
                    _ => syntax
                        .new
                        .as_ref()
                        .zip(line.new_line)
                        .and_then(|(text, number)| text.line(number)),
                });
                // Apply color only when the full-text line matches the diff line (plain text if they differ, e.g. with `-w`).
                let spans = highlighted
                    .filter(|(text, _)| *text == line.text)
                    .map(|(_, spans)| spans.to_vec())
                    .unwrap_or_default();
                self.render_code_line(
                    CodeLine {
                        index,
                        kind: line.kind,
                        old_line: line.old_line,
                        new_line: line.new_line,
                        text: &line.text,
                        spans: &spans,
                        no_newline: line.no_newline,
                    },
                    cx,
                )
            }
            Row::Context {
                file,
                old_line,
                new_line,
            } => {
                let syntax = self.syntax.get(file).cloned().flatten();
                let (text, spans) = syntax
                    .as_ref()
                    .and_then(|syntax| syntax.new.as_ref())
                    .and_then(|text| text.line(new_line))
                    .map(|(text, spans)| (text.to_string(), spans.to_vec()))
                    .unwrap_or_default();
                self.render_code_line(
                    CodeLine {
                        index,
                        kind: DiffLineKind::Context,
                        old_line: Some(old_line),
                        new_line: Some(new_line),
                        text: &text,
                        spans: &spans,
                        no_newline: false,
                    },
                    cx,
                )
            }
            Row::Fold {
                file,
                gap,
                hidden,
                expandable,
                section,
            } => self.render_fold(index, file, gap, hidden, expandable, section, cx),
            Row::Note { note, .. } => self.render_note(index, note, cx),
            Row::Draft { .. } => self.render_draft(cx),
        }
    }

    fn render_file_header(
        &self,
        diff: &ReviewDiff,
        file: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let entry = &diff.files[file];
        let collapsed = self.collapsed_files.contains(&entry.path);
        let reviewed = self.is_reviewed(file);
        let stale = !reviewed && self.is_reviewed_stale(file);
        let (directory, name) = match entry.path.rsplit_once('/') {
            Some((directory, name)) => (format!("{directory}/"), name.to_string()),
            None => (String::new(), entry.path.clone()),
        };
        div()
            .id(("review-file", file))
            .flex()
            .items_center()
            .gap(px(7.))
            .h(px(30.))
            .mt(px(if file == 0 { 0. } else { 6. }))
            .px(px(10.))
            .bg(theme.bg0)
            .border_t_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id(("review-file-chevron", file))
                    .flex_none()
                    .w(px(12.))
                    .text_size(px(10.))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .child(if collapsed { "▸" } else { "▾" })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.toggle_file_collapsed(file, cx)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(status_tint(&theme, entry.kind))
                    .child(entry.kind.letter()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .child(
                                div()
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(directory)),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if reviewed { theme.fg2 } else { theme.fg0 })
                                    .child(SharedString::from(name)),
                            ),
                    )
                    .when_some(entry.old_path.clone(), |header, old| {
                        header.child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(
                                    i18n::t!("review.renamed_from", "path" => old),
                                )),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(5.))
                    .text_size(px(11.))
                    .child(
                        div()
                            .text_color(theme.ok)
                            .child(SharedString::from(format!("+{}", entry.additions))),
                    )
                    .child(
                        div()
                            .text_color(theme.err)
                            .child(SharedString::from(format!("−{}", entry.deletions))),
                    ),
            )
            // Changed after being viewed (R01). The marker is removed and the fold is open. Re-reviewing puts the marker back.
            .when(stale, |header| {
                header.child(
                    div()
                        .flex_none()
                        .text_size(px(10.5))
                        .text_color(theme.warn)
                        .child(SharedString::from(i18n::t!("review.reviewed_stale"))),
                )
            })
            .child(
                div()
                    .id(("review-file-reviewed", file))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(6.))
                    .h(px(20.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.))
                    .text_color(if reviewed { theme.fg0 } else { theme.fg2 })
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(if reviewed { "☑" } else { "☐" })
                    .child(SharedString::from(i18n::t!("review.reviewed")))
                    .tooltip(Tooltip::text(
                        if stale {
                            i18n::t!("review.reviewed_stale_tip")
                        } else {
                            i18n::t!("review.reviewed_tip")
                        },
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.toggle_reviewed(file, cx)),
                    ),
            )
            .when(entry.kind != FileChangeKind::Deleted, |header| {
                header.child(
                    div()
                        .id(("review-file-open", file))
                        .flex_none()
                        .px(px(6.))
                        .h(px(20.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .text_size(px(11.))
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(SharedString::from(format!(
                            "{} ↗",
                            i18n::t!("review.open_file")
                        )))
                        .tooltip(Tooltip::text(
                            i18n::t!("review.open_file_tip"),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| this.open_file(file, cx)),
                        ),
                )
            })
            .into_any_element()
    }

    fn render_notice(&self, file: &FileDiff, notice: Notice) -> gpui::AnyElement {
        let text = match notice {
            Notice::Binary => i18n::t!("review.notice_binary"),
            Notice::TooLarge => i18n::t!("review.notice_too_large", "counts" => counts_label(file)),
            Notice::ModeOnly => i18n::t!("review.notice_mode"),
            Notice::Empty => i18n::t!("review.notice_empty"),
        };
        div()
            .flex()
            .items_center()
            .h(px(28.))
            .pl(px(NUMBER_COLUMN_WIDTH * 2. + MARKER_COLUMN_WIDTH))
            .text_size(px(11.5))
            .text_color(self.theme.fg2)
            .child(SharedString::from(text))
            .into_any_element()
    }

    fn render_code_line(&self, line: CodeLine, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = &self.theme;
        let index = line.index;
        let (tint, marker, marker_color) = match line.kind {
            DiffLineKind::Added => (Some(theme.ok.alpha(LINE_TINT)), "+", theme.ok),
            DiffLineKind::Removed => (Some(theme.err.alpha(LINE_TINT)), "−", theme.err),
            DiffLineKind::Context => (None, " ", theme.fg2),
        };
        let selected = self.selection.is_some_and(|selection| {
            let (low, high) = ordered(selection);
            (low..=high).contains(&index)
        });
        let number = |value: Option<u32>| {
            div()
                .flex_none()
                .w(px(NUMBER_COLUMN_WIDTH))
                .pr(px(8.))
                .flex()
                .justify_end()
                .text_color(theme.fg2)
                .child(SharedString::from(
                    value.map(|value| value.to_string()).unwrap_or_default(),
                ))
        };
        div()
            .id(("review-line", index))
            .group("review-line")
            .relative()
            .flex()
            .items_start()
            .min_h(px(ROW_MIN_HEIGHT))
            .w_full()
            // Selection = 2px left bar (project color, UI-SPEC §1.3 selection bar). Unselected rows keep a transparent bar of the same width.
            .border_l_2()
            .border_color(if selected {
                self.accent
            } else {
                gpui::transparent_black()
            })
            .when_some(tint, |row, tint| row.bg(tint))
            .font_family(ui::code_font(cx))
            .text_size(px(CODE_FONT_SIZE))
            .line_height(px(ROW_MIN_HEIGHT))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.select_row(index, event.modifiers.shift, cx);
                    this.selecting = !event.modifiers.shift;
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                let dragging = this.selecting && event.pressed_button == Some(MouseButton::Left);
                if dragging
                    && this
                        .selection
                        .is_some_and(|selection| selection.head != index)
                {
                    this.select_row(index, true, cx);
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_start()
                    // Draw the selection surface over the added/removed surfaces (do not wash out the hue).
                    .when(selected, |content| content.bg(theme.bg3.alpha(0.7)))
                    .child(number(line.old_line))
                    .child(number(line.new_line))
                    .child(
                        div()
                            .flex_none()
                            .w(px(MARKER_COLUMN_WIDTH))
                            .text_color(marker_color)
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pr(px(12.))
                            .text_color(theme.fg0)
                            .child(styled_code(line.text, line.spans, theme))
                            .when(line.no_newline, |text| {
                                text.child(div().text_size(px(10.5)).text_color(theme.fg2).child(
                                    SharedString::from(format!(
                                        "⏎̸ {}",
                                        i18n::t!("review.no_newline")
                                    )),
                                ))
                            }),
                    ),
            )
            .child(
                // + (appears on hover; clicking annotates this row or the selected range).
                div()
                    .id(("review-line-add", index))
                    .absolute()
                    .left(px(2.))
                    .top(px(2.))
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(12.))
                    .line_height(px(14.))
                    .text_color(theme.fg0)
                    .cursor_pointer()
                    .invisible()
                    .group_hover("review-line", |style| style.visible())
                    .hover(|style| style.bg(theme.bg3))
                    .child("+")
                    .tooltip(Tooltip::text(
                        i18n::t!("review.add_note_tip"),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let inside = this.selection.is_some_and(|selection| {
                                let (low, high) = ordered(selection);
                                (low..=high).contains(&index)
                            });
                            if event.modifiers.shift || !inside {
                                this.select_row(index, event.modifiers.shift, cx);
                            }
                            this.open_draft(window, cx);
                        }),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_fold(
        &self,
        index: usize,
        file: usize,
        gap: Gap,
        hidden: u32,
        expandable: bool,
        section: String,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        div()
            .id(("review-fold", index))
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(24.))
            .pl(px(NUMBER_COLUMN_WIDTH * 2. - 20.))
            .bg(theme.bg0)
            .text_size(px(11.5))
            .text_color(theme.fg2)
            .when(expandable, |fold| {
                fold.cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .tooltip(Tooltip::text(i18n::t!("review.fold_tip"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.expand(file, gap, cx)),
                    )
            })
            .child(SharedString::from(
                i18n::t!("review.fold", "count" => hidden),
            ))
            .when(!section.is_empty(), |fold| {
                fold.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font_family(ui::code_font(cx))
                        .child(SharedString::from(section)),
                )
            })
            .into_any_element()
    }
}

/// Same color assignment as the source-control panel (added = ok, changed = warn, deleted = err).
fn status_tint(theme: &Theme, kind: FileChangeKind) -> Hsla {
    match kind {
        FileChangeKind::Added | FileChangeKind::Untracked => theme.ok,
        FileChangeKind::Modified | FileChangeKind::Renamed => theme.warn,
        FileChangeKind::Deleted => theme.err,
    }
}

fn counts_label(file: &FileDiff) -> String {
    format!("+{} −{}", file.additions, file.deletions)
}

fn error_label(error: &ReviewError) -> String {
    match error {
        ReviewError::NotRepository => i18n::t!("review.error_not_repo"),
        ReviewError::UnknownBase(base) => i18n::t!("review.error_unknown_base", "base" => base),
        ReviewError::Git(message) => i18n::t!("review.error_git", "message" => message),
        // Results from cancelled loads are discarded by generation, so this is never reached.
        ReviewError::Cancelled => i18n::t!("review.loading"),
    }
}

impl Render for ReviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .id("review-view")
            .key_context("ReviewView")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg1)
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.selecting = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.selecting = false),
            )
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(self.show_tree, |body| body.child(self.render_tree(cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.render_body(cx)),
                    ),
            )
            .children(self.render_tray(cx))
            .children(self.render_base_menu(cx))
            .children(self.render_send_menu(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_are_expanded_and_highlights_follow() {
        let theme = Theme::dark();
        let spans = vec![(1..3, lang::HighlightKind::Keyword)];
        // The rendered elements themselves cannot be compared, so only check the mapping function (that it does not panic).
        let _ = styled_code("\tfn x", &spans, &theme);
        assert_eq!(short_sha("0123456789abcdef"), "0123456");
    }

    #[test]
    fn default_base_prefers_the_task_base() {
        let context = ReviewContext {
            host: host::LocalHost::shared(),
            root: PathBuf::from("/tmp"),
            task_base: Some("abc".into()),
            accent: Theme::dark().fg1,
            storage: None,
            scope: "test".into(),
        };
        assert_eq!(default_base(&context), ReviewBase::Commit("abc".into()));
        let editor = ReviewContext {
            task_base: None,
            ..context
        };
        assert_eq!(default_base(&editor), ReviewBase::Head);
    }

    /// Create a temporary repo (80 lines, lines 5 and 60 rewritten). `None` if git is unavailable.
    fn temp_repo(tag: &str) -> Option<PathBuf> {
        let dir =
            std::env::temp_dir().join(format!("mycoder_review_view_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).ok()?;
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&dir)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .output()
        };
        if !git(&["init", "-q", "-b", "main"]).is_ok_and(|output| output.status.success()) {
            return None;
        }
        let original: String = (1..=80).map(|line| format!("line {line}\n")).collect();
        std::fs::write(dir.join("a.rs"), &original).ok()?;
        git(&["add", "-A"]).ok()?;
        git(&["commit", "-qm", "base"]).ok()?;
        let changed = original
            .replace("line 5\n", "LINE 5\n")
            .replace("line 60\n", "LINE 60\n");
        std::fs::write(dir.join("a.rs"), changed).ok()?;
        Some(dir)
    }

    fn open_review(view: &Entity<ReviewView>, dir: &Path, cx: &mut gpui::VisualTestContext) {
        view.update(cx, |view, cx| {
            view.set_context(
                ReviewContext {
                    host: host::LocalHost::shared(),
                    root: dir.to_path_buf(),
                    task_base: None,
                    accent: Theme::dark().fg1,
                    storage: None,
                    scope: "test".into(),
                },
                cx,
            );
            view.activate(cx);
        });
        for _ in 0..200 {
            cx.run_until_parked();
            let ready = view.read_with(cx, |view, _| {
                view.load == Load::Ready && view.syntax.iter().all(Option::is_some)
            });
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Select a line and write a note, then save → send → sent → resolve → unresolved.
    /// This view does not know the send targets (it receives the list and reports the chosen target and prompt).
    #[gpui::test]
    fn notes_are_drafted_saved_sent_and_resolved(cx: &mut gpui::TestAppContext) {
        let Some(dir) = temp_repo("notes") else {
            return;
        };
        let (view, cx) = cx.add_window_view(|_window, cx| ReviewView::new(Theme::dark(), cx));
        open_review(&view, &dir, cx);
        let events: std::rc::Rc<std::cell::RefCell<Vec<ReviewEvent>>> = Default::default();
        let sink = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &ReviewEvent, _| {
                sink.borrow_mut().push(event.clone())
            })
            .detach()
        });
        view.update_in(cx, |view, window, cx| {
            // Select from the deleted line (old 5) to the added line (new 5) = attach to line 5 on the new side.
            assert!(view.select_line("a.rs", NoteSide::Old, 5, false, cx));
            assert!(view.select_line("a.rs", NoteSide::New, 5, true, cx));
            view.open_draft(window, cx);
            let draft = view.draft.as_ref().expect("input field opens");
            assert_eq!(draft.target.side, NoteSide::New);
            assert_eq!((draft.target.start, draft.target.end), (5, 5));
            assert_eq!(
                draft.target.excerpt.len(),
                2,
                "both deleted and added lines appear in the excerpt"
            );
            view.set_draft_text("  Don't capitalize  ", cx);
            view.save_draft(window, cx);
            assert!(view.draft.is_none());
            assert_eq!(view.note_counts(), (1, 1));
            assert_eq!(view.notes[0].body, "Don't capitalize");
            assert!(view
                .rows
                .iter()
                .any(|row| matches!(row, Row::Note { note: 0, .. })));
            // Do not keep an empty body.
            assert!(view.select_line("a.rs", NoteSide::New, 60, false, cx));
            view.open_draft(window, cx);
            view.save_draft(window, cx);
            assert_eq!(view.note_counts(), (1, 1));
        });
        view.update(cx, |view, cx| view.request_send(false, cx));
        cx.run_until_parked();
        assert_eq!(
            events.borrow().last(),
            Some(&ReviewEvent::SendMenuRequested { resend: false })
        );
        let target = SendTarget {
            panel: EntityId::from(7u64),
            thread: Some("thread-2".into()),
            label: "Thread2".into(),
            detail: "Waiting".into(),
            color: Theme::dark().fg1,
            is_default: true,
        };
        view.update(cx, |view, cx| {
            view.show_send_menu(vec![target.clone()], false, cx);
            view.send_to(target.clone(), cx);
            assert!(view.send_menu.is_none(), "closes after selection");
        });
        cx.run_until_parked();
        let sent = events.borrow().last().cloned();
        let Some(ReviewEvent::SendNotes {
            target: chosen,
            prompt,
            note_ids,
            resend,
        }) = sent
        else {
            panic!("note was not sent: {sent:?}");
        };
        assert_eq!(chosen, target, "the chosen target is returned unchanged");
        assert!(!resend, "chosen from the menu that sends only unsent notes");
        assert!(prompt.starts_with("Review comments (1) — compared: "));
        assert!(prompt.contains("1. a.rs:5\n```diff\n-line 5\n+LINE 5\n```\nDon't capitalize"));
        view.update(cx, |view, cx| {
            view.mark_notes_sent(&note_ids, cx);
            assert_eq!(view.note_counts(), (1, 0));
            assert_eq!(view.notes[0].state, ReviewNoteState::Sent);
            // "Send" does nothing when there are no unsent notes; resending unresolved ones is possible.
            let before = view.notes_to_send(false).len();
            assert_eq!(before, 0);
            assert_eq!(view.notes_to_send(true).len(), 1);
            view.toggle_resolved(0, cx);
            assert_eq!(view.notes[0].state, ReviewNoteState::Resolved);
            assert!(
                view.notes_to_send(true).is_empty(),
                "resolved notes are not resent"
            );
            view.toggle_resolved(0, cx);
            assert_eq!(
                view.notes[0].state,
                ReviewNoteState::Sent,
                "returns to sent when it has been sent"
            );
            view.delete_note(0, cx);
            assert_eq!(view.note_counts(), (0, 0));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R02: full text is held only within the review-wide budget. If exhausted, that file has no color (no full text).
    #[test]
    fn full_texts_stay_within_the_review_budget() {
        let Some(dir) = temp_repo("text_budget") else {
            return;
        };
        let host = host::LocalHost::shared();
        let idle = ReviewCancel::new();
        let diff =
            project::review::review_diff_on(host.as_ref(), &dir, &ReviewBase::Head, false, &idle)
                .expect("can read the diff");
        let empty = AtomicUsize::new(0);
        let starved = load_syntax(host.as_ref(), &diff, 0..1, &empty, &idle);
        assert!(starved[0].0.new.is_none() && starved[0].0.old.is_none());
        let plenty = AtomicUsize::new(project::review::MAX_TOTAL_TEXT_BYTES);
        let loaded = load_syntax(host.as_ref(), &diff, 0..1, &plenty, &idle);
        assert!(loaded[0].0.new.is_some() && loaded[0].0.old.is_some());
        let used = project::review::MAX_TOTAL_TEXT_BYTES - plenty.load(Ordering::Relaxed);
        assert!(used > 0, "the budget decreases by what was read");
        assert_eq!(
            loaded[0].1, used,
            "returns the bytes used (budget for continuing the read)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A host that counts calls (wraps LocalHost). Verify through the view that cancellation reduces the actual reading work
    /// (distinguish this from an implementation that only discards results). `gpui::Result` is a re-export of
    /// `anyhow::Result` (this crate does not depend on anyhow directly).
    #[derive(Default)]
    struct CountingHost {
        /// Number of commands such as git requested (including cancellable paths).
        commands: AtomicUsize,
        /// Number of files read.
        reads: AtomicUsize,
        /// Marker to set when the read count reaches this value (the content read is still returned).
        cancel_at_read: std::sync::Mutex<Option<(usize, ReviewCancel)>>,
    }

    impl CountingHost {
        /// (number of commands, number of files read).
        fn counts(&self) -> (usize, usize) {
            (
                self.commands.load(Ordering::SeqCst),
                self.reads.load(Ordering::SeqCst),
            )
        }

        fn cancel_at_read(&self, limit: usize, cancel: ReviewCancel) {
            if let Ok(mut slot) = self.cancel_at_read.lock() {
                *slot = Some((limit, cancel));
            }
        }
    }

    impl Host for CountingHost {
        fn id(&self) -> &str {
            "counting"
        }
        fn display_name(&self) -> &str {
            "counting"
        }
        fn host_for_project(&self, path: &Path) -> gpui::Result<Arc<dyn Host>> {
            host::LocalHost.host_for_project(path)
        }
        fn canonicalize(&self, path: &Path) -> gpui::Result<PathBuf> {
            host::LocalHost.canonicalize(path)
        }
        fn metadata(&self, path: &Path) -> gpui::Result<host::HostMetadata> {
            host::LocalHost.metadata(path)
        }
        fn read_dir(&self, path: &Path) -> gpui::Result<Vec<host::HostEntry>> {
            host::LocalHost.read_dir(path)
        }
        fn read_file(&self, path: &Path) -> gpui::Result<host::FileContent> {
            let count = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
            if let Ok(slot) = self.cancel_at_read.lock() {
                if let Some((limit, cancel)) = slot.as_ref() {
                    if count >= *limit {
                        cancel.cancel();
                    }
                }
            }
            host::LocalHost.read_file(path)
        }
        fn write_file(
            &self,
            path: &Path,
            bytes: &[u8],
            condition: host::WriteCondition,
        ) -> gpui::Result<host::FileRevision> {
            host::LocalHost.write_file(path, bytes, condition)
        }
        fn list_files(&self, root: &Path, limit: usize) -> gpui::Result<Vec<PathBuf>> {
            host::LocalHost.list_files(root, limit)
        }
        fn search_project(
            &self,
            root: &Path,
            spec: &host::TextSearchSpec,
            file_limit: usize,
        ) -> gpui::Result<Vec<host::TextSearchHit>> {
            host::LocalHost.search_project(root, spec, file_limit)
        }
        fn run_command(&self, spec: &host::CommandSpec) -> gpui::Result<host::CommandOutput> {
            self.commands.fetch_add(1, Ordering::SeqCst);
            host::LocalHost.run_command(spec)
        }
        fn run_command_cancellable(
            &self,
            spec: &host::CommandSpec,
            cancel: &std::sync::atomic::AtomicBool,
        ) -> gpui::Result<Option<host::CommandOutput>> {
            self.commands.fetch_add(1, Ordering::SeqCst);
            host::LocalHost.run_command_cancellable(spec, cancel)
        }
        fn spawn_process(&self, spec: &host::CommandSpec) -> gpui::Result<host::HostProcess> {
            host::LocalHost.spawn_process(spec)
        }
        fn terminal_launch(&self, cwd: &Path) -> gpui::Result<Option<host::TerminalLaunch>> {
            host::LocalHost.terminal_launch(cwd)
        }
    }

    fn counting_context(dir: &Path, host: Arc<CountingHost>) -> ReviewContext {
        ReviewContext {
            host,
            root: dir.to_path_buf(),
            task_base: None,
            accent: Theme::dark().fg1,
            storage: None,
            scope: "test".into(),
        }
    }

    /// Finished reading both the diff and the full text.
    fn loaded_fully(view: &ReviewView) -> bool {
        view.load == Load::Ready && view.syntax.iter().all(Option::is_some)
    }

    /// Run until the background loads (git and full text) reach `done`.
    fn run_until(
        view: &Entity<ReviewView>,
        cx: &mut gpui::TestAppContext,
        done: impl Fn(&ReviewView) -> bool,
    ) {
        for _ in 0..200 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| done(view)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("change review never finishes loading");
    }

    /// A temporary repo with `files` Rust files (30 lines each) and line 1 of every file rewritten.
    fn many_files_repo(tag: &str, files: usize) -> Option<PathBuf> {
        let dir =
            std::env::temp_dir().join(format!("mycoder_review_view_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).ok()?;
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&dir)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .output()
        };
        if !git(&["init", "-q", "-b", "main"]).is_ok_and(|output| output.status.success()) {
            return None;
        }
        let body: String = (1..=30)
            .map(|line| format!("let x{line} = {line};\n"))
            .collect();
        for index in 0..files {
            std::fs::write(dir.join(format!("f{index:02}.rs")), &body).ok()?;
        }
        git(&["add", "-A"]).ok()?;
        git(&["commit", "-qm", "base"]).ok()?;
        for index in 0..files {
            let changed = body.replacen("let x1 = 1;", &format!("let y = {index};"), 1);
            std::fs::write(dir.join(format!("f{index:02}.rs")), changed).ok()?;
        }
        Some(dir)
    }

    /// R02: changing the base or reloading while loading cancels the previous load. A cancelled load does
    /// no git or file reads (an implementation that only discards results would still run git for the old load).
    #[gpui::test]
    fn changing_the_base_or_reloading_cancels_the_previous_load(cx: &mut gpui::TestAppContext) {
        let Some(dir) = temp_repo("cancel_base") else {
            return;
        };
        // Amount read when loading once.
        let once = Arc::new(CountingHost::default());
        let view = cx.new(|cx| ReviewView::new(Theme::dark(), cx));
        view.update(cx, |view, cx| {
            view.set_context(counting_context(&dir, once.clone()), cx);
            view.activate(cx);
        });
        run_until(&view, cx, loaded_fully);
        let single = once.counts();
        assert!(single.0 > 0 && single.1 > 0, "{single:?}");

        let host = Arc::new(CountingHost::default());
        let view = cx.new(|cx| ReviewView::new(Theme::dark(), cx));
        let (first, second) = view.update(cx, |view, cx| {
            view.set_context(counting_context(&dir, host.clone()), cx);
            view.activate(cx);
            let first = view.load_cancel.clone();
            view.select_base(ReviewBase::Commit("HEAD".into()), cx);
            let second = view.load_cancel.clone();
            view.reload(cx);
            (first, second)
        });
        assert!(
            first.is_cancelled(),
            "changing the base stops the previous load"
        );
        assert!(second.is_cancelled(), "reloading stops the previous load");
        run_until(&view, cx, loaded_fully);
        assert_eq!(
            host.counts(),
            single,
            "of the three requested loads, only the last one ran git and file reads"
        );
        view.read_with(cx, |view, _| {
            assert_eq!(view.base(), &ReviewBase::Commit("HEAD".into()));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R02: closing the tab during a load (`deactivate`) stops the remaining git and file reads. Next time
    /// it is shown, it reloads. Dropping the view (closing the session) stops it the same way.
    #[gpui::test]
    fn closing_stops_the_load_and_showing_again_reads_it(cx: &mut gpui::TestAppContext) {
        let Some(dir) = temp_repo("cancel_close") else {
            return;
        };
        let host = Arc::new(CountingHost::default());
        let view = cx.new(|cx| ReviewView::new(Theme::dark(), cx));
        let loading = view.update(cx, |view, cx| {
            view.set_context(counting_context(&dir, host.clone()), cx);
            view.activate(cx);
            let loading = view.load_cancel.clone();
            view.deactivate(cx);
            assert_eq!(view.load, Load::Idle, "reloads when shown next time");
            loading
        });
        assert!(loading.is_cancelled(), "closing stops the load");
        cx.run_until_parked();
        assert_eq!(
            host.counts(),
            (0, 0),
            "closed load runs no git or file reads"
        );
        view.update(cx, |view, cx| view.activate(cx));
        run_until(&view, cx, loaded_fully);
        assert!(host.counts().0 > 0, "reads again when shown");

        let dropped = Arc::new(CountingHost::default());
        let view = cx.new(|cx| ReviewView::new(Theme::dark(), cx));
        let loading = view.update(cx, |view, cx| {
            view.set_context(counting_context(&dir, dropped.clone()), cx);
            view.activate(cx);
            view.load_cancel.clone()
        });
        drop(view);
        // Clean up the dropped view (runs Drop).
        cx.update(|_| {});
        assert!(loading.is_cancelled(), "dropping the view stops the load");
        cx.run_until_parked();
        assert_eq!(dropped.counts(), (0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R02: cancelling a full-text read stops reading the remaining files. When shown again after closing,
    /// continue from the first unfinished file (do not reread finished full text; budget continues from there).
    #[gpui::test]
    fn highlighting_stops_when_cancelled_and_resumes_where_it_stopped(
        cx: &mut gpui::TestAppContext,
    ) {
        let Some(dir) = many_files_repo("cancel_syntax", 20) else {
            return;
        };
        let host = Arc::new(CountingHost::default());
        let view = cx.new(|cx| ReviewView::new(Theme::dark(), cx));
        view.update(cx, |view, cx| {
            view.set_context(counting_context(&dir, host.clone()), cx);
            view.activate(cx);
            // Cancel after reading the third file's full text (same marker as closing). The diff load only
            // tracks files already seen, so it reads no files = only full text is read.
            host.cancel_at_read(3, view.load_cancel.clone());
        });
        run_until(&view, cx, |view| {
            view.load == Load::Ready && view.load_progress().1 >= 2
        });
        cx.run_until_parked();
        assert_eq!(host.counts().1, 3, "no files are read after cancellation");
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.load_progress(),
                ("ready", 2, 20),
                "does not keep the half-read third file"
            );
        });
        let held = view.read_with(cx, |view, _| view.syntax_text_bytes);
        assert!(held > 0);

        // Closed the tab and opened it again.
        view.update(cx, |view, cx| {
            view.deactivate(cx);
            view.activate(cx);
        });
        run_until(&view, cx, loaded_fully);
        assert_eq!(
            host.counts().1,
            3 + 18,
            "does not reread the two finished files and continues from the third"
        );
        view.read_with(cx, |view, _| {
            assert!(
                view.syntax_text_bytes > held,
                "the budget continues from where it was"
            );
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R01: the "viewed" marker and notes are tied to the content at the time they were checked.
    /// - If lines are inserted above, the note moves to the line with the same content and the "viewed" marker is removed ("changed after viewing")
    /// - If the annotated line's content changes, it is not attached to an unrelated line; it becomes a "note whose position changed"
    #[gpui::test]
    fn reviewed_marks_and_notes_follow_the_code_they_were_made_on(cx: &mut gpui::TestAppContext) {
        let Some(dir) = temp_repo("r01") else {
            return;
        };
        let (view, cx) = cx.add_window_view(|_window, cx| ReviewView::new(Theme::dark(), cx));
        open_review(&view, &dir, cx);
        view.update_in(cx, |view, window, cx| {
            assert!(view.select_line("a.rs", NoteSide::New, 5, false, cx));
            view.open_draft(window, cx);
            view.set_draft_text("Don't capitalize", cx);
            view.save_draft(window, cx);
            assert_eq!(view.note_counts(), (1, 1));
            view.toggle_reviewed(0, cx);
            assert!(view.is_reviewed(0));
        });

        // Two lines inserted above → note moves to line 7; viewed marker is removed.
        let changed = std::fs::read_to_string(dir.join("a.rs")).unwrap();
        std::fs::write(dir.join("a.rs"), format!("top 1\ntop 2\n{changed}")).unwrap();
        view.update(cx, |view, cx| view.reload(cx));
        wait_until_loaded(&view, cx);
        view.read_with(cx, |view, _| {
            let NoteTarget::DiffLines(target) = &view.notes[0].target;
            assert_eq!(
                (target.start, target.end),
                (7, 7),
                "moves to the line with the same content"
            );
            assert!(!view.is_note_lost(&view.notes[0].id));
            assert!(!view.is_reviewed(0), "content changed after viewing");
            assert!(view.is_reviewed_stale(0), "shows 'changed after viewing'");
        });

        // Rewrite the annotated line itself → attach it nowhere (show it right after the heading).
        let rewritten = std::fs::read_to_string(dir.join("a.rs"))
            .unwrap()
            .replace("LINE 5\n", "LINE FIVE\n");
        std::fs::write(dir.join("a.rs"), rewritten).unwrap();
        view.update(cx, |view, cx| view.reload(cx));
        wait_until_loaded(&view, cx);
        view.read_with(cx, |view, _| {
            assert!(
                view.is_note_lost(&view.notes[0].id),
                "note whose position changed"
            );
            let header = view
                .rows
                .iter()
                .position(|row| matches!(row, Row::FileHeader { file: 0 }))
                .expect("heading exists");
            assert_eq!(
                view.rows.get(header + 1),
                Some(&Row::Note { file: 0, note: 0 }),
                "appears right after the heading, not on an unrelated line"
            );
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn wait_until_loaded(view: &Entity<ReviewView>, cx: &mut gpui::VisualTestContext) {
        for _ in 0..200 {
            cx.run_until_parked();
            let ready = view.read_with(cx, |view, _| {
                view.load == Load::Ready && view.syntax.iter().all(Option::is_some)
            });
            if ready {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("change review never finishes loading");
    }

    /// R03: even when edit → resolve → delete are queued in sequence, the order reaching the DB is the order queued (a deleted note does not come back).
    /// Background task execution order varies by seed, so run several variants.
    #[gpui::test(iterations = 20)]
    fn note_writes_reach_the_db_in_the_order_they_were_made(cx: &mut gpui::TestAppContext) {
        // Use a different DB each round (20 rounds in the same process).
        static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mycoder_review_note_order_{}_{}",
            std::process::id(),
            RUN.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Storage::open(&dir.join("notes.db")).expect("Open DB");
        let view = cx.new(|cx| ReviewView::new(Theme::dark(), cx));
        let context = ReviewContext {
            host: host::LocalHost::shared(),
            root: dir.clone(),
            task_base: None,
            accent: Theme::dark().fg1,
            storage: Some(storage.clone()),
            scope: "order".into(),
        };
        view.update(cx, |view, cx| {
            view.set_context(context, cx);
            let note = ReviewNote {
                id: "note-1".into(),
                target: NoteTarget::DiffLines(DiffLinesTarget {
                    path: "a.rs".into(),
                    side: NoteSide::New,
                    start: 5,
                    end: 5,
                    base: "abc".into(),
                    excerpt: Vec::new(),
                }),
                body: "Original text".into(),
                state: ReviewNoteState::Unsent,
                sent_at: None,
                created_at: 1,
                updated_at: 1,
            };
            view.persist_note(&note, cx);
            view.notes.push(note);
            view.notes[0].body = "Fixed text".into();
            view.notes[0].updated_at = 2;
            let edited = view.notes[0].clone();
            view.persist_note(&edited, cx);
            view.toggle_resolved(0, cx);
            view.delete_note(0, cx);
        });
        cx.run_until_parked();
        assert!(
            storage.load_review_notes("order").unwrap().is_empty(),
            "a deleted note does not come back even if an earlier write arrives later"
        );
        assert!(
            view.read_with(cx, |view, _| view.notes.is_empty()),
            "does not come back from the load result either"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.failed_note_write_count()),
            0
        );
        drop(storage);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R03: a write that failed to save remains in the tray and can be retried (the body is not lost).
    /// A failed write for a deleted note is not written back on retry.
    #[gpui::test]
    fn failed_note_writes_can_be_retried(cx: &mut gpui::TestAppContext) {
        use storage::ReviewNoteRecord;
        let dir =
            std::env::temp_dir().join(format!("mycoder_review_note_retry_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Storage::open(&dir.join("notes.db")).expect("Open DB");
        let view = cx.new(|cx| ReviewView::new(Theme::dark(), cx));
        let record = |id: &str, body: &str| ReviewNoteRecord {
            id: id.into(),
            scope: "retry".into(),
            target_kind: "diff_lines".into(),
            target: "{}".into(),
            body: body.into(),
            state: ReviewNoteState::Unsent,
            sent_at: None,
            created_at: 1,
            updated_at: 1,
        };
        view.update(cx, |view, cx| {
            view.set_context(
                ReviewContext {
                    host: host::LocalHost::shared(),
                    root: dir.clone(),
                    task_base: None,
                    accent: Theme::dark().fg1,
                    storage: Some(storage.clone()),
                    scope: "retry".into(),
                },
                cx,
            );
            // Make two saves fail (the DB was temporarily unable to write).
            view.note_write_failed(NoteWrite::Upsert(record("kept", "Text to keep")), cx);
            view.note_write_failed(NoteWrite::Upsert(record("gone", "Text to delete")), cx);
            assert_eq!(view.failed_note_write_count(), 2);
            // One of them was deleted afterwards (treat it as deleting a note id not in the view's list).
            view.deleted_note_ids.insert("gone".into());
            view.failed_note_writes
                .retain(|write| write.note_id() != "gone");
            view.retry_note_writes(cx);
            assert_eq!(view.failed_note_write_count(), 0);
        });
        cx.run_until_parked();
        let saved = storage.load_review_notes("retry").unwrap();
        assert_eq!(saved.len(), 1, "{saved:?}");
        assert_eq!(saved[0].body, "Text to keep");
        drop(storage);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Register an action with the real name (the target of ⌘⏎ in the default keymap's Editor context). No handler is present;
    // the registration only verifies that, as in the app, the keystroke bubbles up to the input field's parent.
    gpui::actions!(agent, [SubmitPrompt]);

    /// Keys in the input field: ⌘⏎ (Ctrl+Enter on non-mac) saves, Esc cancels. In the list,
    /// `c` opens the input field; `c` inside the field is a literal character (list keys do not steal keystrokes).
    #[gpui::test]
    fn draft_keys_save_cancel_and_do_not_steal_typing(cx: &mut gpui::TestAppContext) {
        let Some(dir) = temp_repo("keys") else {
            return;
        };
        cx.update(|cx| {
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("default keymap loads");
            cx.bind_keys(bindings);
        });
        let (view, cx) = cx.add_window_view(|_window, cx| ReviewView::new(Theme::dark(), cx));
        open_review(&view, &dir, cx);
        let redraw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };

        view.update_in(cx, |view, window, cx| {
            assert!(view.select_line("a.rs", NoteSide::New, 5, false, cx));
            view.open_draft(window, cx);
            view.set_draft_text("saved by key", cx);
        });
        redraw(cx);
        cx.simulate_keystrokes("secondary-enter");
        assert_eq!(
            view.read_with(cx, |view, _| view.note_counts()),
            (1, 1),
            "saved with ⌘⏎"
        );

        view.update_in(cx, |view, window, cx| {
            assert!(view.select_line("a.rs", NoteSide::New, 60, false, cx));
            view.open_draft(window, cx);
            view.set_draft_text("discard", cx);
        });
        redraw(cx);
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |view, _| {
            assert!(view.draft.is_none(), "closes with Esc");
            assert_eq!(
                view.note_counts(),
                (1, 1),
                "cancellation leaves nothing behind"
            );
        });

        view.update_in(cx, |view, window, cx| {
            assert!(view.select_line("a.rs", NoteSide::New, 60, false, cx));
            window.focus(&view.focus_handle, cx);
        });
        redraw(cx);
        cx.simulate_keystrokes("c");
        assert!(
            view.read_with(cx, |view, _| view.draft.is_some()),
            "c in the list = open the input field"
        );
        redraw(cx);
        cx.simulate_keystrokes("c");
        view.read_with(cx, |view, cx| {
            let draft = view.draft.as_ref().expect("input field stays open");
            assert_eq!(
                draft.editor.read(cx).plain_text(),
                "c",
                "c in the field is a character"
            );
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Load a temporary repo for real and verify that expanding a fold keeps the scroll-position row.
    #[gpui::test]
    fn loads_a_temp_repo_and_expands_folds(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("mycoder_review_view_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&dir)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .output()
        };
        if !git(&["init", "-q", "-b", "main"]).is_ok_and(|output| output.status.success()) {
            return;
        }
        let original: String = (1..=80).map(|line| format!("line {line}\n")).collect();
        std::fs::write(dir.join("a.rs"), &original).unwrap();
        git(&["add", "-A"]).ok();
        git(&["commit", "-qm", "base"]).ok();
        let changed = original
            .replace("line 5\n", "LINE 5\n")
            .replace("line 60\n", "LINE 60\n");
        std::fs::write(dir.join("a.rs"), changed).unwrap();

        let view = cx.new(|cx| ReviewView::new(Theme::dark(), cx));
        view.update(cx, |view, cx| {
            view.set_context(
                ReviewContext {
                    host: host::LocalHost::shared(),
                    root: dir.clone(),
                    task_base: None,
                    accent: Theme::dark().fg1,
                    storage: None,
                    scope: "test".into(),
                },
                cx,
            );
            view.activate(cx);
        });
        // git and full-text loading run in the background; keep running until done.
        for _ in 0..200 {
            cx.run_until_parked();
            let ready = view.read_with(cx, |view, _| {
                view.load == Load::Ready && view.syntax.iter().all(Option::is_some)
            });
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        view.update(cx, |view, cx| {
            assert_eq!(view.file_count(), 1);
            let folds = |view: &ReviewView| {
                view.rows
                    .iter()
                    .filter_map(|row| match row {
                        Row::Fold { hidden, .. } => Some(*hidden),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            // From line 1 onward: the change on line 5 is a hunk over lines 2–8 (first line), a 48-line gap, and a 17-line tail.
            assert_eq!(folds(view), vec![1, 48, 17]);
            view.expand_first_fold(cx);
            assert_eq!(folds(view), vec![48, 17], "opened the first line");
            view.expand_first_fold(cx);
            assert_eq!(
                folds(view),
                vec![8, 17],
                "the gap opens 20 lines from each side"
            );
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
