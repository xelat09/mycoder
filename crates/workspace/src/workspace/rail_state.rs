//! Rail index bookkeeping when projects are removed or switched.

/// Active index after removing a slot from the rail (`new_len` = number of projects after removal, assumes >= 1).
/// Removing before active shifts back one, removing after leaves it unchanged, removing active itself keeps the index (or one back at the end).
pub(crate) fn active_index_after_removal(active: usize, removed: usize, new_len: usize) -> usize {
    match active.cmp(&removed) {
        std::cmp::Ordering::Greater => active - 1,
        std::cmp::Ordering::Equal => active.min(new_len - 1),
        std::cmp::Ordering::Less => active,
    }
}

/// Normal rail switching may change only the active index.
/// Same index and out-of-range are no-ops; never touch the session array.
pub(crate) fn active_index_after_switch(
    active: usize,
    requested: usize,
    project_count: usize,
) -> Option<usize> {
    (requested < project_count && requested != active).then_some(requested)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_index_after_removal_shifts_correctly() {
        // [A,B,C,D] active=C(2)
        // Remove the one before (A, 0) → the next moves back one = index 1 (C).
        assert_eq!(active_index_after_removal(2, 0, 3), 1);
        // Remove the one after (D, 3) → active unchanged (C).
        assert_eq!(active_index_after_removal(2, 3, 3), 2);
        // Remove active itself (C, 2, not last) → same index (D moves up).
        assert_eq!(active_index_after_removal(2, 2, 3), 2);
        // Remove the last and active (D, 3 of [A,B,C,D]) → one back (C=2).
        assert_eq!(active_index_after_removal(3, 3, 3), 2);
        // Remove the first and active (A, 0) → 0 (B moves up).
        assert_eq!(active_index_after_removal(0, 0, 3), 0);
        // Remove active(1) from two items → 0.
        assert_eq!(active_index_after_removal(1, 1, 1), 0);
    }

    #[test]
    fn project_switch_only_selects_an_existing_different_session() {
        assert_eq!(active_index_after_switch(0, 1, 2), Some(1));
        assert_eq!(active_index_after_switch(1, 0, 2), Some(0));
        assert_eq!(active_index_after_switch(1, 1, 2), None);
        assert_eq!(active_index_after_switch(0, 2, 2), None);
    }
}
