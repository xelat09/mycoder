//! Side-by-side projection of a hunk.

use crate::model::{DiffHunk, LineKind};

/// One row of the split view. Indices point into `DiffHunk::lines`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitRow {
    pub left: Option<usize>,
    pub right: Option<usize>,
    /// A row spanning both columns (hunk header, marker).
    pub full: Option<usize>,
}

/// Align removed runs with the following added runs; context fills both sides.
pub fn split_rows(hunk: &DiffHunk) -> Vec<SplitRow> {
    let mut rows = Vec::new();
    let mut index = 0;
    while index < hunk.lines.len() {
        match hunk.lines[index].kind {
            LineKind::Removed => {
                let mut removed = Vec::new();
                while index < hunk.lines.len() && hunk.lines[index].kind == LineKind::Removed {
                    removed.push(index);
                    index += 1;
                }
                let mut added = Vec::new();
                while index < hunk.lines.len() && hunk.lines[index].kind == LineKind::Added {
                    added.push(index);
                    index += 1;
                }
                for position in 0..removed.len().max(added.len()) {
                    rows.push(SplitRow {
                        left: removed.get(position).copied(),
                        right: added.get(position).copied(),
                        full: None,
                    });
                }
            }
            LineKind::Added => {
                rows.push(SplitRow {
                    left: None,
                    right: Some(index),
                    full: None,
                });
                index += 1;
            }
            LineKind::Context => {
                rows.push(SplitRow {
                    left: Some(index),
                    right: Some(index),
                    full: None,
                });
                index += 1;
            }
            LineKind::Hunk | LineKind::Meta => {
                rows.push(SplitRow {
                    left: None,
                    right: None,
                    full: Some(index),
                });
                index += 1;
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use crate::model::parse;

    use super::*;

    #[test]
    fn aligns_removed_with_added() {
        let document = parse(
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,4 +1,5 @@\n one\n-two\n+three\n+four\n five\n",
        );
        let hunk = &document.files[0].hunks[0];
        let rows = split_rows(hunk);
        // context, (two/three), (none/four), context
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].left, rows[0].right, "context on both sides");
        assert_eq!(
            rows[1].left.map(|i| hunk.lines[i].text.as_str()),
            Some("two")
        );
        assert_eq!(
            rows[1].right.map(|i| hunk.lines[i].text.as_str()),
            Some("three")
        );
        assert_eq!(rows[2].left, None);
        assert_eq!(
            rows[2].right.map(|i| hunk.lines[i].text.as_str()),
            Some("four")
        );
    }
}
