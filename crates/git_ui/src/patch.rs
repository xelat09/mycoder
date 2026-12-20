//! Word-level diff helpers.
//!
//! The patch model itself lives in the `diff_view` crate; this module only
//! computes the segments that let a changed line highlight the edited words
//! instead of the whole line.

/// One run of text inside a changed line, marked when it differs from the
/// counterpart line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub changed: bool,
}

/// Split a removed/added line pair into changed and unchanged segments by
/// their common character prefix and suffix. Cheap (no O(n²) alignment) and
/// good enough to show the edited part of most lines.
pub fn word_segments(old: &str, new: &str) -> (Vec<Segment>, Vec<Segment>) {
    let old_chars: Vec<char> = old.chars().collect();
    let new_chars: Vec<char> = new.chars().collect();
    let prefix = old_chars
        .iter()
        .zip(&new_chars)
        .take_while(|(a, b)| a == b)
        .count();
    let max_suffix = old_chars.len().min(new_chars.len()).saturating_sub(prefix);
    let suffix = old_chars
        .iter()
        .rev()
        .zip(new_chars.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    let segments = |chars: &[char]| -> Vec<Segment> {
        let mut out = Vec::new();
        let mut push = |text: String, changed: bool| {
            if !text.is_empty() {
                out.push(Segment { text, changed });
            }
        };
        push(chars[..prefix].iter().collect(), false);
        push(chars[prefix..chars.len() - suffix].iter().collect(), true);
        push(chars[chars.len() - suffix..].iter().collect(), false);
        out
    };
    (segments(&old_chars), segments(&new_chars))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(segments: &[Segment]) -> Vec<(String, bool)> {
        segments
            .iter()
            .map(|segment| (segment.text.clone(), segment.changed))
            .collect()
    }

    #[test]
    fn marks_only_the_edit() {
        let (old, new) = word_segments("let x = 1;", "let y = 1;");
        assert_eq!(
            render(&old),
            vec![
                ("let ".to_string(), false),
                ("x".to_string(), true),
                (" = 1;".to_string(), false)
            ]
        );
        assert_eq!(
            render(&new),
            vec![
                ("let ".to_string(), false),
                ("y".to_string(), true),
                (" = 1;".to_string(), false)
            ]
        );
    }

    #[test]
    fn identical_and_empty_sides() {
        let (same, _) = word_segments("same", "same");
        assert!(same.iter().all(|segment| !segment.changed));
        let (empty, added) = word_segments("", "new");
        assert!(empty.is_empty());
        assert_eq!(
            added,
            vec![Segment {
                text: "new".to_string(),
                changed: true
            }]
        );
    }
}
