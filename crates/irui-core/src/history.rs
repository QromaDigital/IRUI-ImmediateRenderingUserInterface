//! Undo/redo for any app model.
//!
//! [`History`] keeps snapshots of the state *before* each change, bounded by
//! a limit, with optional coalescing so a burst of related edits (typing in
//! one field, dragging a slider) undoes as one step.
//!
//! ```
//! use irui_core::history::History;
//!
//! let mut doc = vec!["a"];
//! let mut h = History::new(100);
//! h.edit(&mut doc, |d| d.push("b"));
//! h.edit(&mut doc, |d| d.push("c"));
//! assert!(h.undo(&mut doc));
//! assert_eq!(doc, ["a", "b"]);
//! assert!(h.redo(&mut doc));
//! assert_eq!(doc, ["a", "b", "c"]);
//! ```
//!
//! Snapshots are whole clones of `T`. That is the right trade for typical UI
//! models (forms, settings, small documents). For very large documents keep
//! the big buffer out of `T` and record only the part that changes, or use
//! the text editor's own edit log.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Bounded undo/redo stacks of `T` snapshots.
#[derive(Debug, Clone)]
pub struct History<T> {
    undo: VecDeque<T>,
    redo: Vec<T>,
    limit: usize,
    group: Option<u64>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self::new(256)
    }
}

impl<T> History<T> {
    /// A history that keeps at most `limit` undo steps (at least 1). The
    /// oldest step is dropped when a new one would exceed it.
    pub fn new(limit: usize) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            limit: limit.max(1),
            group: None,
        }
    }

    /// Record `before`, the state as it was just before a change. Clears the
    /// redo stack and ends any open group.
    pub fn record(&mut self, before: T) {
        self.group = None;
        self.push(before);
    }

    /// Record `before` unless the previous record had the same `group`: a
    /// run of grouped edits undoes as one step. Pick a group per logical
    /// gesture, such as a field's id while the user types in it.
    pub fn record_grouped(&mut self, before: T, group: u64) {
        if self.group == Some(group) && !self.undo.is_empty() {
            self.redo.clear();
            return;
        }
        self.push(before);
        self.group = Some(group);
    }

    /// End the open group, so the next grouped record starts a new step even
    /// with the same group (for example when a field loses focus).
    pub fn break_group(&mut self) {
        self.group = None;
    }

    fn push_undo(&mut self, before: T) {
        if self.undo.len() == self.limit {
            self.undo.pop_front();
        }
        self.undo.push_back(before);
    }

    fn push(&mut self, before: T) {
        self.redo.clear();
        self.push_undo(before);
    }

    /// Restore the previous state into `current`, keeping what it replaced
    /// for [`redo`](Self::redo). Returns `false` when there is nothing to undo.
    pub fn undo(&mut self, current: &mut T) -> bool {
        let Some(prev) = self.undo.pop_back() else {
            return false;
        };
        self.group = None;
        self.redo.push(core::mem::replace(current, prev));
        true
    }

    /// Re-apply the last undone state. Returns `false` when there is nothing
    /// to redo.
    pub fn redo(&mut self, current: &mut T) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.group = None;
        let before = core::mem::replace(current, next);
        self.push_undo(before);
        true
    }

    /// Whether [`undo`](Self::undo) would do anything.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    /// Whether [`redo`](Self::redo) would do anything.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    /// Number of undo steps held.
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }
    /// Number of redo steps held.
    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }
    /// The step limit given to [`new`](Self::new).
    pub fn limit(&self) -> usize {
        self.limit
    }
    /// Borrow the snapshot that [`undo`](Self::undo) would restore next.
    pub fn peek_undo(&self) -> Option<&T> {
        self.undo.back()
    }
    /// Borrow the snapshot that [`redo`](Self::redo) would restore next.
    pub fn peek_redo(&self) -> Option<&T> {
        self.redo.last()
    }
    /// Undo up to `steps` times, returning the number of steps actually applied.
    pub fn undo_steps(&mut self, current: &mut T, steps: usize) -> usize {
        let mut applied = 0;
        while applied < steps && self.undo(current) {
            applied += 1;
        }
        applied
    }
    /// Redo up to `steps` times, returning the number of steps actually applied.
    pub fn redo_steps(&mut self, current: &mut T, steps: usize) -> usize {
        let mut applied = 0;
        while applied < steps && self.redo(current) {
            applied += 1;
        }
        applied
    }
    /// Forget every step, for example after loading a new document.
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.group = None;
    }
}

impl<T: Clone + PartialEq> History<T> {
    fn edit_with<R>(
        &mut self,
        state: &mut T,
        group: Option<u64>,
        f: impl FnOnce(&mut T) -> R,
    ) -> bool {
        let before = state.clone();
        f(state);
        let changed = *state != before;
        if changed {
            match group {
                Some(g) => self.record_grouped(before, g),
                None => self.record(before),
            }
        }
        changed
    }

    /// Run `f` on `state` and record the old value if `f` changed it.
    /// Returns whether it changed. A no-op edit leaves the history alone, so
    /// a button that sets a value to what it already was adds no undo step.
    pub fn edit<R>(&mut self, state: &mut T, f: impl FnOnce(&mut T) -> R) -> bool {
        self.edit_with(state, None, f)
    }

    /// Like [`edit`](Self::edit) but coalesced with the previous edit of the
    /// same `group` (see [`record_grouped`](Self::record_grouped)).
    pub fn edit_grouped<R>(
        &mut self,
        state: &mut T,
        group: u64,
        f: impl FnOnce(&mut T) -> R,
    ) -> bool {
        self.edit_with(state, Some(group), f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;

    #[test]
    fn undo_redo_roundtrip() {
        let mut s = 0;
        let mut h = History::new(10);
        assert!(!h.undo(&mut s) && !h.redo(&mut s));
        for v in 1..=3 {
            h.edit(&mut s, |s| *s = v);
        }
        assert!(h.undo(&mut s) && s == 2);
        assert!(h.undo(&mut s) && s == 1);
        assert!(h.redo(&mut s) && s == 2);
        assert_eq!((h.undo_len(), h.redo_len()), (2, 1));
        // A fresh edit discards the redo branch.
        h.edit(&mut s, |s| *s = 9);
        assert!(!h.can_redo());
        assert!(h.undo(&mut s) && s == 2);
    }

    #[test]
    fn peek_and_multi_step_undo_redo() {
        let mut s = 0;
        let mut h = History::new(10);
        for v in 1..=3 {
            h.edit(&mut s, |s| *s = v);
        }
        assert_eq!(h.peek_undo(), Some(&2));
        assert_eq!(h.undo_steps(&mut s, 5), 3);
        assert_eq!(s, 0);
        assert_eq!(h.peek_redo(), Some(&1));
        assert_eq!(h.redo_steps(&mut s, 2), 2);
        assert_eq!(s, 2);
    }

    #[test]
    fn no_op_edit_is_not_recorded() {
        let mut s = 5;
        let mut h = History::new(10);
        assert!(!h.edit(&mut s, |s| *s = 5));
        assert!(!h.can_undo());
    }

    #[test]
    fn limit_drops_oldest() {
        let mut s = 0;
        let mut h = History::new(3);
        for v in 1..=5 {
            h.edit(&mut s, |s| *s = v);
        }
        assert_eq!(h.undo_len(), 3);
        while h.undo(&mut s) {}
        assert_eq!(s, 2);
        // Redo past the limit keeps the cap.
        while h.redo(&mut s) {}
        assert_eq!((s, h.undo_len()), (5, 3));
        assert_eq!(History::<u8>::new(0).limit(), 1);
    }

    #[test]
    fn grouped_edits_coalesce_until_broken() {
        let mut s = String::new();
        let mut h = History::new(10);
        for c in ['h', 'i'] {
            h.edit_grouped(&mut s, 1, |s| s.push(c));
        }
        h.break_group();
        h.edit_grouped(&mut s, 1, |s| s.push('!'));
        h.edit_grouped(&mut s, 2, |s| s.push('?'));
        assert_eq!(h.undo_len(), 3);
        h.undo(&mut s);
        assert_eq!(s, "hi!");
        h.undo(&mut s);
        assert_eq!(s, "hi");
        h.undo(&mut s);
        assert_eq!(s, "");
        // Undo ends the group, so typing again starts a new step.
        h.redo(&mut s);
        h.edit_grouped(&mut s, 1, |s| s.push('x'));
        assert_eq!(h.undo_len(), 2);
        h.clear();
        assert!(!h.can_undo() && !h.can_redo());
    }
}
