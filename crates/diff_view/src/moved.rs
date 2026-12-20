//! Moved-code hints.
//!
//! Removed and added runs that carry the same lines are usually a move, not a
//! delete plus an add. This is the exact-match version: normalized lines must be
//! identical, at least [`MIN_MOVED_LINES`] of them. Edited moves are not
//! detected (that needs similarity heuristics).

use crate::model::{DiffDocument, LineKind};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// Minimum run length worth calling a move.
pub const MIN_MOVED_LINES: usize = 3;
/// Cap on indexed windows (pathological diffs just skip hints).
const MAX_WINDOWS: usize = 20_000;

/// A removed range that reappears as an added range (line indices in a hunk).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovedBlock {
    pub from_file: usize,
    pub from_hunk: usize,
    pub from_start: usize,
    pub from_end: usize,
    pub to_file: usize,
    pub to_hunk: usize,
    pub to_start: usize,
    pub to_end: usize,
}

impl MovedBlock {
    /// Lines moved (both sides have the same count).
    pub fn len(&self) -> usize {
        self.from_end.saturating_sub(self.from_start)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, Copy)]
struct Run {
    file: usize,
    hunk: usize,
    start: usize,
    end: usize,
}

fn line_count(document: &DiffDocument, run: &Run) -> usize {
    document.files[run.file].hunks[run.hunk].lines.len()
}

fn line<'a>(document: &'a DiffDocument, run: &Run, index: usize) -> &'a str {
    &document.files[run.file].hunks[run.hunk].lines[index].text
}

fn normalized(text: &str) -> &str {
    text.trim_end()
}

fn runs(document: &DiffDocument, kind: LineKind) -> Vec<Run> {
    let mut runs = Vec::new();
    for (file_index, file) in document.files.iter().enumerate() {
        for (hunk_index, hunk) in file.hunks.iter().enumerate() {
            let mut index = 0;
            while index < hunk.lines.len() {
                if hunk.lines[index].kind != kind {
                    index += 1;
                    continue;
                }
                let start = index;
                while index < hunk.lines.len() && hunk.lines[index].kind == kind {
                    index += 1;
                }
                runs.push(Run {
                    file: file_index,
                    hunk: hunk_index,
                    start,
                    end: index,
                });
            }
        }
    }
    runs
}

fn window_hash(texts: &[&str]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for text in texts {
        normalized(text).hash(&mut hasher);
    }
    hasher.finish()
}

fn texts<'a>(document: &'a DiffDocument, run: &Run, offset: usize) -> Vec<&'a str> {
    (0..MIN_MOVED_LINES)
        .map(|step| normalized(line(document, run, run.start + offset + step)))
        .collect()
}

/// Compare run-relative offsets.
fn same(document: &DiffDocument, from: &Run, from_at: usize, to: &Run, to_at: usize) -> bool {
    normalized(line(document, from, from.start + from_at))
        == normalized(line(document, to, to.start + to_at))
}

/// Detect exact moved blocks across all files of the document.
pub fn moved_blocks(document: &DiffDocument) -> Vec<MovedBlock> {
    let removed = runs(document, LineKind::Removed);
    let added = runs(document, LineKind::Added);

    // Index every MIN_MOVED_LINES window of the added runs.
    let mut index: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
    let mut windows = 0;
    for (run_index, run) in added.iter().enumerate() {
        let length = run.end - run.start;
        if length < MIN_MOVED_LINES {
            continue;
        }
        for offset in 0..=(length - MIN_MOVED_LINES) {
            let window = texts(document, run, offset);
            if window.iter().all(|text| text.trim().is_empty()) {
                continue;
            }
            index
                .entry(window_hash(&window))
                .or_default()
                .push((run_index, offset));
            windows += 1;
            if windows > MAX_WINDOWS {
                break;
            }
        }
    }

    let mut used_removed: HashSet<(usize, usize, usize)> = HashSet::new();
    let mut used_added: HashSet<(usize, usize, usize)> = HashSet::new();
    let mut blocks = Vec::new();

    for run in &removed {
        let length = run.end - run.start;
        if length < MIN_MOVED_LINES {
            continue;
        }
        for offset in 0..=(length - MIN_MOVED_LINES) {
            if used_removed.contains(&(run.file, run.hunk, run.start + offset)) {
                continue;
            }
            let window = texts(document, run, offset);
            let Some(candidates) = index.get(&window_hash(&window)) else {
                continue;
            };
            'candidate: for (added_index, added_offset) in candidates {
                let added = &added[*added_index];
                for step in 0..MIN_MOVED_LINES {
                    if !same(document, run, offset + step, added, added_offset + step) {
                        continue 'candidate;
                    }
                }
                // Extend backwards.
                let mut before = 0;
                while offset > before
                    && *added_offset > before
                    && !used_removed.contains(&(
                        run.file,
                        run.hunk,
                        run.start + offset - before - 1,
                    ))
                    && !used_added.contains(&(
                        added.file,
                        added.hunk,
                        added.start + added_offset - before - 1,
                    ))
                    && same(
                        document,
                        run,
                        offset - before - 1,
                        added,
                        added_offset - before - 1,
                    )
                {
                    before += 1;
                }
                // Extend forwards.
                let mut after = MIN_MOVED_LINES;
                while offset + after < length
                    && added_offset + after < added.end - added.start
                    && !used_removed.contains(&(run.file, run.hunk, run.start + offset + after))
                    && !used_added.contains(&(
                        added.file,
                        added.hunk,
                        added.start + added_offset + after,
                    ))
                    && same(document, run, offset + after, added, added_offset + after)
                {
                    after += 1;
                }
                let from_start = run.start + offset - before;
                let from_end = run.start + offset + after;
                let to_start = added.start + added_offset - before;
                let to_end = added.start + added_offset + after;
                for line in from_start..from_end {
                    used_removed.insert((run.file, run.hunk, line));
                }
                for line in to_start..to_end {
                    used_added.insert((added.file, added.hunk, line));
                }
                blocks.push(MovedBlock {
                    from_file: run.file,
                    from_hunk: run.hunk,
                    from_start,
                    from_end,
                    to_file: added.file,
                    to_hunk: added.hunk,
                    to_start,
                    to_end,
                });
                break;
            }
        }
    }

    // Keep the unused helper referenced for future similarity work.
    let _ = line_count;
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::parse;

    fn patch(body: &str) -> DiffDocument {
        parse(&format!(
            "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n{body}"
        ))
    }

    #[test]
    fn detects_an_exact_move_between_hunks() {
        // First hunk removes three lines, second hunk adds them elsewhere.
        let document = patch(
            "@@ -1,6 +1,3 @@\n keep a\n-moved one\n-moved two\n-moved three\n keep b\n keep c\n@@ -20,3 +17,6 @@\n keep d\n+moved one\n+moved two\n+moved three\n keep e\n",
        );
        let blocks = moved_blocks(&document);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        let block = blocks[0];
        assert_eq!(block.len(), 3);
        assert_eq!((block.from_hunk, block.from_start), (0, 1));
        assert_eq!((block.to_hunk, block.to_start), (1, 1));
    }

    #[test]
    fn detects_a_move_across_files() {
        let document = parse(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,4 +1,1 @@\n-moved one\n-moved two\n-moved three\n keep\n\
             diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1,1 +1,4 @@\n keep\n+moved one\n+moved two\n+moved three\n",
        );
        let blocks = moved_blocks(&document);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert_eq!((blocks[0].from_file, blocks[0].to_file), (0, 1));
    }

    #[test]
    fn short_or_edited_runs_are_not_moves() {
        let short = patch("@@ -1,3 +1,3 @@\n-a\n-b\n+x\n+y\n c\n");
        assert!(moved_blocks(&short).is_empty());
        let edited = patch("@@ -1,5 +1,5 @@\n-a\n-b\n-c\n+A\n+B\n+C\n d\n e\n");
        assert!(moved_blocks(&edited).is_empty());
    }
}
