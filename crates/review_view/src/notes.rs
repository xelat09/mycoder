//! Change review notes (line comments): target, state, save format, prompt formatting. GPUI independent.
//!
//! Annotation is "target + body + status" data. The target is in a format that can be extended (currently only the diff line;
//! add the type to `NoteTarget`).
//! Save `review_notes` in storage (target is JSON 1 column, type is `target_kind`).
//!
//! Reference: stablyai/orca@646e9a5's `src/shared/diff-comment-types.ts` and
//! `src/shared/diff-comments-format.ts` (How to hold notes and send only unsent notes in one message).
//! The format of the prompt (excerpt code fence/comparison criteria heading) was created independently based on the specifications of mycoder.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use storage::{ReviewNoteRecord, ReviewNoteState};

/// Maximum number of excerpts (lines) in one prompt. For long ranges, show only the beginning and ask them to fill in the text.
pub const EXCERPT_MAX_LINES: usize = 40;

/// The side that added the annotation. Added lines and context lines are attached to the new side, and deleted lines are attached to the old side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteSide {
    Old,
    New,
}

/// Single line type of excerpt (diff symbol).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExcerptKind {
    Context,
    Added,
    Removed,
}

impl ExcerptKind {
    /// Diff symbol shown in front of an excerpt line.
    pub(crate) fn marker(self) -> char {
        match self {
            Self::Context => ' ',
            Self::Added => '+',
            Self::Removed => '-',
        }
    }
}

/// One line of excerpt (line of diff at the time of annotation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcerptLine {
    pub kind: ExcerptKind,
    pub text: String,
}

/// Target of annotation to line (range) of diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLinesTarget {
    /// Path relative to the repository root (`/` delimited).
    pub path: String,
    pub side: NoteSide,
    /// 1 Including the beginning and both ends.
    pub start: u32,
    pub end: u32,
    /// Criteria for comparison when attached (resolved oid).
    pub base: String,
    /// The corresponding line at the time it was added.
    pub excerpt: Vec<ExcerptLine>,
}

/// Target of note. The string `kind` becomes `target_kind` in storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoteTarget {
    DiffLines(DiffLinesTarget),
}

impl NoteTarget {
    /// `target_kind` for storage.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::DiffLines(_) => "diff_lines",
        }
    }

    /// `path:10` / `path:10-14`. You can open it directly using the transcript path link.
    pub fn location(&self) -> String {
        match self {
            Self::DiffLines(target) if target.start == target.end => {
                format!("{}:{}", target.path, target.start)
            }
            Self::DiffLines(target) => format!("{}:{}-{}", target.path, target.start, target.end),
        }
    }
}

/// 1 note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewNote {
    pub id: String,
    pub target: NoteTarget,
    pub body: String,
    pub state: ReviewNoteState,
    pub sent_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ReviewNote {
    /// Not yet resolved (unsent + sent).
    pub fn is_unresolved(&self) -> bool {
        self.state != ReviewNoteState::Resolved
    }

    /// Destination to return the resolution to (if it has been sent at least once, it has been sent; if not, it has not been sent).
    pub fn reopened_state(&self) -> ReviewNoteState {
        if self.sent_at.is_some() {
            ReviewNoteState::Sent
        } else {
            ReviewNoteState::Unsent
        }
    }

    pub fn to_record(&self, scope: &str) -> Result<ReviewNoteRecord, serde_json::Error> {
        Ok(ReviewNoteRecord {
            id: self.id.clone(),
            scope: scope.to_string(),
            target_kind: self.target.kind().to_string(),
            target: serde_json::to_string(&self.target)?,
            body: self.body.clone(),
            state: self.state,
            sent_at: self.sent_at,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }

    /// Restore from save format. I can't read unknown types of objects (added in the new edition), so `Err`.
    pub fn from_record(record: &ReviewNoteRecord) -> Result<Self, serde_json::Error> {
        Ok(Self {
            id: record.id.clone(),
            target: serde_json::from_str(&record.target)?,
            body: record.body.clone(),
            state: record.state,
            sent_at: record.sent_at,
            created_at: record.created_at,
            updated_at: record.updated_at,
        })
    }
}

/// Combine notes into one prompt. The order is path → line (same as reading order).
///
/// ````text
/// Review comments (2) — Comparison: 1a2b3c4..Working tree
/// 1. src/foo.rs:10-14
/// ```rust
/// (excerpt of relevant line)
/// ```
/// (comment body)
/// ````
pub fn format_prompt(notes: &[&ReviewNote]) -> String {
    format_prompt_marking_lost(notes, &HashSet::new())
}

/// [`format_prompt`] marked with a note whose position has changed (id of R01/`lost`). in the row of places
/// Add "Where it was when it was added, it cannot be found in the current difference" (the excerpt is posted as it was when it was added).
pub fn format_prompt_marking_lost(notes: &[&ReviewNote], lost: &HashSet<String>) -> String {
    let mut notes: Vec<&ReviewNote> = notes.to_vec();
    notes.sort_by_key(|left| sort_key(left));
    let mut bases: Vec<String> = Vec::new();
    for note in &notes {
        let NoteTarget::DiffLines(target) = &note.target;
        let short: String = target.base.chars().take(7).collect();
        if !bases.contains(&short) {
            bases.push(short);
        }
    }
    let mut out = i18n::t!(
        "review.prompt_header",
        "count" => notes.len(),
        "base" => bases.join(", ")
    );
    for (index, note) in notes.iter().enumerate() {
        out.push('\n');
        let NoteTarget::DiffLines(target) = &note.target;
        let location = note.target.location();
        let location = match target.side {
            NoteSide::New => location,
            NoteSide::Old => i18n::t!("review.prompt_old_side", "location" => location),
        };
        let location = if lost.contains(&note.id) {
            i18n::t!("review.prompt_lost", "location" => location)
        } else {
            location
        };
        out.push_str(&format!("{}. {location}\n", index + 1));
        out.push_str(&excerpt_block(target));
        out.push_str(note.body.trim_end());
        out.push('\n');
    }
    out
}

fn sort_key(note: &ReviewNote) -> (String, u32, u8) {
    let NoteTarget::DiffLines(target) = &note.target;
    let side = match target.side {
        NoteSide::Old => 0,
        NoteSide::New => 1,
    };
    (target.path.clone(), target.start, side)
}

/// Code fence for excerpt. `diff` (with symbol) if it contains a deleted line, otherwise the language of the file.
/// If ``` is in the text, the fence will not be stretched and destroyed.
fn excerpt_block(target: &DiffLinesTarget) -> String {
    let with_markers = target
        .excerpt
        .iter()
        .any(|line| line.kind == ExcerptKind::Removed);
    let language = if with_markers {
        "diff".to_string()
    } else {
        lang::language_for_path(std::path::Path::new(&target.path))
            .map(|language| language.canonical_id().to_string())
            .unwrap_or_default()
    };
    let mut fence = "```".to_string();
    while target
        .excerpt
        .iter()
        .any(|line| line.text.contains(fence.as_str()))
    {
        fence.push('`');
    }
    let mut block = format!("{fence}{language}\n");
    for line in target.excerpt.iter().take(EXCERPT_MAX_LINES) {
        if with_markers {
            block.push(line.kind.marker());
        }
        block.push_str(&line.text);
        block.push('\n');
    }
    if target.excerpt.len() > EXCERPT_MAX_LINES {
        block.push_str("…\n");
    }
    block.push_str(&fence);
    block.push('\n');
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(
        id: &str,
        path: &str,
        side: NoteSide,
        range: (u32, u32),
        excerpt: &[(ExcerptKind, &str)],
        body: &str,
    ) -> ReviewNote {
        ReviewNote {
            id: id.to_string(),
            target: NoteTarget::DiffLines(DiffLinesTarget {
                path: path.to_string(),
                side,
                start: range.0,
                end: range.1,
                base: "1a2b3c4d5e6f".to_string(),
                excerpt: excerpt
                    .iter()
                    .map(|(kind, text)| ExcerptLine {
                        kind: *kind,
                        text: text.to_string(),
                    })
                    .collect(),
            }),
            body: body.to_string(),
            state: ReviewNoteState::Unsent,
            sent_at: None,
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn prompt_bundles_notes_in_reading_order() {
        let second = note(
            "b",
            "src/lib.rs",
            NoteSide::Old,
            (7, 7),
            &[(ExcerptKind::Removed, "fn old() {}")],
            "Don't erase",
        );
        let first = note(
            "a",
            "src/foo.rs",
            NoteSide::New,
            (10, 11),
            &[
                (ExcerptKind::Added, "let x = 1;"),
                (ExcerptKind::Context, "run(x);"),
            ],
            "name to value\n",
        );
        let prompt = format_prompt(&[&second, &first]);
        assert_eq!(
            prompt,
            "Review comments (2) — compared: 1a2b3c4..working tree\n\
             1. src/foo.rs:10-11\n\
             ```rust\n\
             let x = 1;\n\
             run(x);\n\
             ```\n\
             name to value\n\
             \n\
             2. src/lib.rs:7 (removed lines, base-side line numbers)\n\
             ```diff\n\
             -fn old() {}\n\
             ```\n\
             Don't erase\n"
        );
    }

    /// The `path: line` of the sent text can be opened as is using transcript's existing link detection (`ui::links`)
    /// (range `10-14` to the first 10th line). If you change the shape, this will fall.
    #[test]
    fn prompt_locations_are_transcript_links() {
        let range = note(
            "a",
            "src/foo.rs",
            NoteSide::New,
            (10, 14),
            &[(ExcerptKind::Added, "x")],
            "\u{672c}\u{6587}",
        );
        let single = note(
            "b",
            "crates/b.rs",
            NoteSide::New,
            (3, 3),
            &[(ExcerptKind::Added, "y")],
            "\u{672c}\u{6587}",
        );
        let prompt = format_prompt(&[&range, &single]);
        let paths: Vec<(String, Option<u32>)> = ui::links::find_links(&prompt)
            .into_iter()
            .filter_map(|link| match link.target {
                ui::links::LinkTarget::Path { path, line, .. } => Some((path, line)),
                ui::links::LinkTarget::Url(_) => None,
            })
            .collect();
        assert!(
            paths.contains(&("src/foo.rs".to_string(), Some(10))),
            "{paths:?}"
        );
        assert!(
            paths.contains(&("crates/b.rs".to_string(), Some(3))),
            "{paths:?}"
        );
    }

    /// R01: For notes whose position has changed, add "Not found in the current diff" at the prompt location.
    #[test]
    fn lost_notes_are_marked_in_the_prompt() {
        let lost = note(
            "a",
            "src/foo.rs",
            NoteSide::New,
            (3, 3),
            &[(ExcerptKind::Added, "x")],
            "\u{672c}\u{6587}",
        );
        let ids: HashSet<String> = ["a".to_string()].into_iter().collect();
        let prompt = format_prompt_marking_lost(&[&lost], &ids);
        assert!(
            prompt
                .contains("1. src/foo.rs:3 (where it was written; not found in the current diff)"),
            "{prompt}"
        );
        assert!(
            !format_prompt(&[&lost]).contains("not found"),
            "\u{5370}\u{306f} lost \u{306e}\u{6642}\u{3060}\u{3051}"
        );
    }

    #[test]
    fn fences_grow_past_backticks_and_long_excerpts_are_cut() {
        let lines: Vec<(ExcerptKind, &str)> = (0..EXCERPT_MAX_LINES + 5)
            .map(|_| (ExcerptKind::Added, "```"))
            .collect();
        let long = note(
            "a",
            "README.md",
            NoteSide::New,
            (1, 45),
            &lines,
            "\u{9577}\u{3044}",
        );
        let NoteTarget::DiffLines(target) = &long.target;
        let block = excerpt_block(target);
        assert!(block.starts_with("````markdown\n"), "{block}");
        assert!(block.ends_with("…\n````\n"));
        assert_eq!(block.lines().count(), EXCERPT_MAX_LINES + 3);
    }

    #[test]
    fn records_round_trip_and_keep_the_target_kind() {
        let original = note(
            "a",
            "src/foo.rs",
            NoteSide::New,
            (3, 3),
            &[(ExcerptKind::Added, "x")],
            "\u{672c}\u{6587}",
        );
        let record = original.to_record("task-1").expect("Can be made into JSON");
        assert_eq!(record.target_kind, "diff_lines");
        assert!(record.target.contains("\"kind\":\"diff_lines\""));
        assert_eq!(
            ReviewNote::from_record(&record).expect("Can be returned"),
            original
        );
        let mut unknown = record.clone();
        unknown.target = "{\"kind\":\"page_element\"}".to_string();
        assert!(
            ReviewNote::from_record(&unknown).is_err(),
            "\u{77e5}\u{3089}\u{306a}\u{3044}\u{7a2e}\u{985e}\u{306f}\u{8aad}\u{307e}\u{306a}\u{3044}"
        );
        let mut sent = original.clone();
        sent.sent_at = Some(5);
        assert_eq!(sent.reopened_state(), ReviewNoteState::Sent);
        assert_eq!(original.reopened_state(), ReviewNoteState::Unsent);
    }
}
