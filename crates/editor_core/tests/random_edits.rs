//! Random-operation fuzzing — verifies editor_core's invariants by brute force (pre-beta
//! reliability assurance, M13).
//!
//! Approach (a standard model-based randomized test, zero dependencies):
//! - A deterministic PRNG (SplitMix64) generates the edit sequence, so any failure can be
//!   reproduced from the seed in the message.
//! - Strict suite [`strict_ops_match_reference_model`]: checks insert/delete/undo/redo at every
//!   step against a naive reference implementation (String + state stack), including text,
//!   selections, and whether undo/redo is available.
//! - Full suite [`all_ops_hold_global_invariants`]: hammers every public operation and verifies
//!   global invariants (selections always in range and on char boundaries, snapshot agreement,
//!   coordinate round-trips, complete undo rewind).
//!
//! Reproduce / intensify: `MYCODER_FUZZ_SEED=<n>` (run just that seed once) /
//! `MYCODER_FUZZ_ITERS=<n>` (more iterations).

use editor_core::{Buffer, Selection};
use std::ops::Range;

// ── Deterministic PRNG (SplitMix64, zero dependencies) ──

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            0
        } else {
            (self.next() % bound as u64) as usize
        }
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// Building blocks for random text. No `\r` (to keep the LineType::LF line-reconstruction
/// invariant straightforward; CRLF-specific behavior is covered by editor_core's unit tests).
const FRAGMENTS: &[&str] = &[
    "a", "b", "Z", "0", "_", " ", " ", "\n", "\n", "é", "※", "※€", "🦀", "𝄞", "()", "{", "\"", "'",
    "//", "…", "fn ", "let x",
];

fn random_text(rng: &mut Rng, max_pieces: usize) -> String {
    let count = rng.below(max_pieces + 1);
    (0..count)
        .map(|_| FRAGMENTS[rng.below(FRAGMENTS.len())])
        .collect()
}

/// All char boundaries of `model` (including 0 and len).
fn boundaries(model: &str) -> Vec<usize> {
    model
        .char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(model.len()))
        .collect()
}

/// Create 1–3 selection ranges in ascending order and non-overlapping (touching is allowed),
/// including zero-width ones.
fn random_ranges(rng: &mut Rng, model: &str) -> Vec<Range<usize>> {
    let bounds = boundaries(model);
    let count = 1 + rng.below(3);
    let mut picks: Vec<usize> = (0..count * 2)
        .map(|_| bounds[rng.below(bounds.len())])
        .collect();
    picks.sort_unstable();
    picks.dedup();
    // Pair up adjacent picks, which guarantees non-overlap. Fill with zero-width ranges if needed.
    let mut ranges = Vec::new();
    let mut iter = picks.into_iter();
    while let Some(start) = iter.next() {
        let end = iter.next().unwrap_or(start);
        ranges.push(start..end);
        if ranges.len() >= count {
            break;
        }
    }
    if ranges.is_empty() {
        ranges.push(0..0);
    }
    ranges
}

/// Create 1–3 distinct caret positions (char boundaries) in ascending order.
fn random_cursors(rng: &mut Rng, model: &str) -> Vec<usize> {
    let bounds = boundaries(model);
    let count = 1 + rng.below(3);
    let mut picks: Vec<usize> = (0..count)
        .map(|_| bounds[rng.below(bounds.len())])
        .collect();
    picks.sort_unstable();
    picks.dedup();
    picks
}

/// Reference implementation: replace ascending, non-overlapping ranges with the same text.
fn apply_ranges(model: &str, ranges: &[Range<usize>], new_text: &str) -> String {
    let mut out = String::with_capacity(model.len() + ranges.len() * new_text.len());
    let mut last = 0;
    for range in ranges {
        out.push_str(&model[last..range.start]);
        out.push_str(new_text);
        last = range.end;
    }
    out.push_str(&model[last..]);
    out
}

/// Reference implementation: caret positions after replacement (same convention as editor_core's
/// apply_forward: each range's adjusted start plus the inserted text length).
fn expected_cursors(ranges: &[Range<usize>], new_len: usize) -> Vec<Selection> {
    let mut delta: isize = 0;
    let mut cursors = Vec::with_capacity(ranges.len());
    for range in ranges {
        let start = (range.start as isize + delta) as usize;
        cursors.push(Selection::cursor(start + new_len));
        delta += new_len as isize - (range.end - range.start) as isize;
    }
    cursors
}

/// Start of the char just before `c` (0 if `c == 0`).
fn prev_char_start(model: &str, offset: usize) -> usize {
    model[..offset]
        .chars()
        .next_back()
        .map(|c| offset - c.len_utf8())
        .unwrap_or(0)
}

/// End of the char just after `c` (unchanged at the end of the model).
fn next_char_end(model: &str, offset: usize) -> usize {
    model[offset..]
        .chars()
        .next()
        .map(|c| offset + c.len_utf8())
        .unwrap_or(offset)
}

fn iterations(default_count: usize) -> usize {
    std::env::var("MYCODER_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default_count)
}

fn seeds(default_count: usize, base: u64) -> Vec<u64> {
    if let Some(seed) = std::env::var("MYCODER_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return vec![seed];
    }
    (0..iterations(default_count))
        .map(|index| base ^ (index as u64).wrapping_mul(0x9E37_79B9))
        .collect()
}

// ── Strict suite: check insert / delete / undo / redo against the reference model at every step ──

#[test]
fn strict_ops_match_reference_model() {
    for seed in seeds(40, 0x5AFE_C0DE_2026_0001) {
        let mut rng = Rng(seed);
        let initial = random_text(&mut rng, 30);
        let mut buffer = Buffer::from_str(&initial);
        let mut model = initial.clone();

        // states[k] = text after applying transaction k. cursor = current position.
        // before/after[k] = selections just before/after transaction k (what undo/redo should restore).
        let mut states: Vec<String> = vec![initial.clone()];
        let mut before_selections: Vec<Vec<Selection>> = Vec::new();
        let mut after_selections: Vec<Vec<Selection>> = Vec::new();
        let mut cursor = 0usize;

        let steps = 150;
        for step in 0..steps {
            let context =
                || format!("seed={seed} step={step} (reproduce with MYCODER_FUZZ_SEED={seed})");
            match rng.below(6) {
                // insert (replace multiple ranges at once)
                0 | 1 => {
                    let ranges = random_ranges(&mut rng, &model);
                    let selections: Vec<Selection> = ranges
                        .iter()
                        .map(|r| Selection::new(r.start, r.end))
                        .collect();
                    buffer.set_selections(selections.clone());
                    let text = random_text(&mut rng, 6);
                    buffer.insert(&text);

                    model = apply_ranges(&model, &ranges, &text);
                    let after = expected_cursors(&ranges, text.len());
                    states.truncate(cursor + 1);
                    before_selections.truncate(cursor);
                    after_selections.truncate(cursor);
                    states.push(model.clone());
                    before_selections.push(selections);
                    after_selections.push(after.clone());
                    cursor += 1;

                    assert_eq!(
                        buffer.text(),
                        model,
                        "text mismatch after insert: {}",
                        context()
                    );
                    assert_eq!(
                        buffer.selections(),
                        &after[..],
                        "selection mismatch after insert: {}",
                        context()
                    );
                }
                // delete_backward (multiple carets)
                2 => {
                    let cursors = random_cursors(&mut rng, &model);
                    buffer.set_selections(cursors.iter().map(|&c| Selection::cursor(c)).collect());
                    buffer.delete_backward();

                    let ranges: Vec<Range<usize>> = cursors
                        .iter()
                        .map(|&c| prev_char_start(&model, c)..c)
                        .collect();
                    model = apply_ranges(&model, &ranges, "");
                    let after = expected_cursors(&ranges, 0);
                    states.truncate(cursor + 1);
                    before_selections.truncate(cursor);
                    after_selections.truncate(cursor);
                    states.push(model.clone());
                    before_selections.push(cursors.iter().map(|&c| Selection::cursor(c)).collect());
                    after_selections.push(after.clone());
                    cursor += 1;

                    assert_eq!(
                        buffer.text(),
                        model,
                        "text mismatch after backspace: {}",
                        context()
                    );
                    assert_eq!(
                        buffer.selections(),
                        &after[..],
                        "selection mismatch after backspace: {}",
                        context()
                    );
                }
                // delete_forward (multiple carets)
                3 => {
                    let cursors = random_cursors(&mut rng, &model);
                    buffer.set_selections(cursors.iter().map(|&c| Selection::cursor(c)).collect());
                    buffer.delete_forward();

                    let ranges: Vec<Range<usize>> = cursors
                        .iter()
                        .map(|&c| c..next_char_end(&model, c))
                        .collect();
                    model = apply_ranges(&model, &ranges, "");
                    let after = expected_cursors(&ranges, 0);
                    states.truncate(cursor + 1);
                    before_selections.truncate(cursor);
                    after_selections.truncate(cursor);
                    states.push(model.clone());
                    before_selections.push(cursors.iter().map(|&c| Selection::cursor(c)).collect());
                    after_selections.push(after.clone());
                    cursor += 1;

                    assert_eq!(
                        buffer.text(),
                        model,
                        "text mismatch after delete: {}",
                        context()
                    );
                    assert_eq!(
                        buffer.selections(),
                        &after[..],
                        "selection mismatch after delete: {}",
                        context()
                    );
                }
                // undo
                4 => {
                    let result = buffer.undo();
                    if cursor > 0 {
                        assert!(result.is_some(), "undo should be Some: {}", context());
                        cursor -= 1;
                        model = states[cursor].clone();
                        assert_eq!(
                            buffer.text(),
                            model,
                            "text mismatch after undo: {}",
                            context()
                        );
                        assert_eq!(
                            buffer.selections(),
                            &before_selections[cursor][..],
                            "selection mismatch after undo: {}",
                            context()
                        );
                    } else {
                        assert!(
                            result.is_none(),
                            "undo on an empty history should be None: {}",
                            context()
                        );
                    }
                }
                // redo
                _ => {
                    let result = buffer.redo();
                    if cursor < before_selections.len() {
                        assert!(result.is_some(), "redo should be Some: {}", context());
                        model = states[cursor + 1].clone();
                        assert_eq!(
                            buffer.text(),
                            model,
                            "text mismatch after redo: {}",
                            context()
                        );
                        assert_eq!(
                            buffer.selections(),
                            &after_selections[cursor][..],
                            "selection mismatch after redo: {}",
                            context()
                        );
                        cursor += 1;
                    } else {
                        assert!(
                            result.is_none(),
                            "redo at the tip should be None: {}",
                            context()
                        );
                    }
                }
            }
        }
    }
}

// ── Full suite: hammer all public operations and keep global invariants true ──

/// Global invariants: selections always in range and on char boundaries; snapshot matches the
/// buffer; line reconstruction equals the whole text; coordinate round-trips; word boundaries in
/// range.
fn assert_global_invariants(buffer: &Buffer, rng: &mut Rng, context: &dyn Fn() -> String) {
    let text = buffer.text();
    for (index, selection) in buffer.selections().iter().enumerate() {
        for (name, offset) in [("anchor", selection.anchor), ("head", selection.head)] {
            assert!(
                offset <= text.len(),
                "selection {index}'s {name}={offset} exceeds len={}: {}",
                text.len(),
                context()
            );
            assert!(
                text.is_char_boundary(offset),
                "selection {index}'s {name}={offset} is not a char boundary: {}",
                context()
            );
        }
    }

    let snapshot = buffer.snapshot();
    assert_eq!(
        snapshot.text(),
        text,
        "snapshot/buffer mismatch: {}",
        context()
    );
    assert_eq!(
        snapshot.len_bytes(),
        text.len(),
        "len_bytes mismatch: {}",
        context()
    );

    // Line reconstruction equals the whole text (LF rejoining, assuming no `\r` is generated).
    let rebuilt: Vec<String> = (0..snapshot.line_count())
        .map(|row| snapshot.line_text(row))
        .collect();
    assert_eq!(
        rebuilt.join("\n"),
        text,
        "line_text reconstruction does not match the whole text: {}",
        context()
    );

    // Coordinate round-trips and char boundaries (three random points).
    for _ in 0..3 {
        let raw = rng.below(text.len() + 8);
        let clipped = snapshot.clip_offset(raw);
        assert!(
            text.is_char_boundary(clipped),
            "clip_offset is not on a boundary: {}",
            context()
        );
        let point = snapshot.byte_to_point(clipped);
        assert_eq!(
            snapshot.point_to_byte(point),
            clipped,
            "byte↔point round-trip broke at {clipped}: {}",
            context()
        );
        let previous_word = snapshot.prev_word_boundary(clipped);
        let next_word = snapshot.next_word_boundary(clipped);
        assert!(
            previous_word <= clipped && text.is_char_boundary(previous_word),
            "prev_word_boundary is wrong: {}",
            context()
        );
        assert!(
            next_word >= clipped && next_word <= text.len() && text.is_char_boundary(next_word),
            "next_word_boundary is wrong: {}",
            context()
        );
    }
}

#[test]
fn all_ops_hold_global_invariants() {
    for seed in seeds(30, 0x5AFE_C0DE_2026_0002) {
        let mut rng = Rng(seed);
        let initial = random_text(&mut rng, 40);
        let mut buffer = Buffer::from_str(&initial);
        let steps = 120;

        for step in 0..steps {
            let op = if buffer.len_bytes() > 4000 {
                8
            } else {
                rng.below(18)
            };
            let context = || {
                format!("seed={seed} step={step} op={op} (reproduce with MYCODER_FUZZ_SEED={seed})")
            };
            match op {
                0 | 1 => {
                    let model = buffer.text();
                    let ranges = random_ranges(&mut rng, &model);
                    buffer.set_selections(
                        ranges
                            .iter()
                            .map(|r| Selection::new(r.start, r.end))
                            .collect(),
                    );
                    let text = random_text(&mut rng, 6);
                    buffer.insert(&text);
                }
                2 => {
                    buffer.delete_backward();
                }
                3 => {
                    buffer.delete_forward();
                }
                4 => {
                    buffer.delete_word_backward();
                }
                5 => {
                    buffer.move_lines(rng.chance(50));
                }
                6 => {
                    buffer.duplicate_lines(rng.chance(50));
                }
                7 => {
                    buffer.insert_newline_indented(4);
                }
                8 => {
                    buffer.delete_lines();
                }
                9 => {
                    buffer.toggle_comment("//");
                }
                10 => {
                    buffer.indent_lines(4);
                }
                11 => {
                    buffer.outdent_lines(4);
                }
                12 => {
                    buffer.select_next_occurrence();
                }
                13 => {
                    buffer.add_cursor_vertically(rng.chance(50));
                }
                14 => {
                    // Deliberately include out-of-range and non-boundary values (to test clipping).
                    let offset = rng.below(buffer.len_bytes() + 8);
                    buffer.add_cursor_at(offset);
                    if rng.chance(30) {
                        buffer.collapse_to_primary();
                    }
                }
                15 => {
                    // Raw random selections (including non-boundaries and out-of-range values);
                    // set_selections clips them.
                    let len = buffer.len_bytes();
                    let count = 1 + rng.below(3);
                    let selections: Vec<Selection> = (0..count)
                        .map(|_| Selection::new(rng.below(len + 8), rng.below(len + 8)))
                        .collect();
                    buffer.set_selections(selections);
                }
                16 => {
                    // Raw random edit_batch (including overlaps and non-boundaries); normalization
                    // must handle it.
                    let len = buffer.len_bytes();
                    let count = 1 + rng.below(3);
                    let edits: Vec<(Range<usize>, String)> = (0..count)
                        .map(|_| {
                            let a = rng.below(len + 4);
                            let b = rng.below(len + 4);
                            (a.min(b)..a.max(b), random_text(&mut rng, 3))
                        })
                        .collect();
                    buffer.edit_batch(&edits);
                }
                _ => {
                    if rng.chance(50) {
                        buffer.undo();
                    } else {
                        buffer.redo();
                    }
                }
            }
            assert_global_invariants(&buffer, &mut rng, &context);
        }

        // Finish: a full undo rewind should reach the initial text, and redoing as many times as
        // we undid should reach the final text. (If the walk ended with an undo, the redo stack
        // still holds a "future", so advance only by the number of undos, not all redos.)
        let final_text = buffer.text();
        let mut undo_count = 0;
        while buffer.undo().is_some() {
            undo_count += 1;
            assert!(
                undo_count <= steps + 4,
                "undo did not stop after more than {steps} steps: seed={seed}"
            );
        }
        assert_eq!(
            buffer.text(),
            initial,
            "full undo rewind did not reach the initial text: seed={seed} (MYCODER_FUZZ_SEED={seed})"
        );
        for _ in 0..undo_count {
            assert!(
                buffer.redo().is_some(),
                "ran out of redos before matching the undo count: seed={seed}"
            );
        }
        assert_eq!(
            buffer.text(),
            final_text,
            "redo did not reach the final text: seed={seed} (MYCODER_FUZZ_SEED={seed})"
        );
    }
}
