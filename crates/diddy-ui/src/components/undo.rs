//! Undo history for small text fields: whole snapshots instead of diffs.
//!
//! The grouping rules (a run of typing, of backspaces or of forward deletes is
//! one step; everything else is a step of its own) follow GPUI Kit's
//! `UndoManager`.

/// What an edit did, for deciding whether it joins the previous undo step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Typing,
    Backspace,
    Delete,
    /// Paste, cut, IME composition, word deletion: always its own step.
    Atomic,
}

#[derive(Debug)]
pub struct UndoStack<T> {
    undo: Vec<T>,
    redo: Vec<T>,
    /// Kind of the last recorded edit while it can still be extended.
    open_group: Option<EditKind>,
    max_steps: usize,
}

impl<T> UndoStack<T> {
    pub fn new(max_steps: usize) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            open_group: None,
            max_steps,
        }
    }

    /// Call before an edit with the state it is about to change.
    pub fn record(&mut self, before: T, kind: EditKind) {
        self.redo.clear();
        if self.max_steps == 0 {
            self.open_group = None;
            return;
        }
        if kind != EditKind::Atomic && self.open_group == Some(kind) {
            return;
        }
        if self.undo.len() == self.max_steps {
            self.undo.remove(0);
        }
        self.undo.push(before);
        self.open_group = (kind != EditKind::Atomic).then_some(kind);
    }

    /// The next edit starts a new step, e.g. after the cursor moved.
    pub fn close_group(&mut self) {
        self.open_group = None;
    }

    /// Returns the state to restore; `current` becomes redoable.
    pub fn undo(&mut self, current: T) -> Option<T> {
        let previous = self.undo.pop()?;
        self.redo.push(current);
        self.open_group = None;
        Some(previous)
    }

    /// Returns the state to restore; `current` becomes undoable again.
    pub fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        self.open_group = None;
        Some(next)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.open_group = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stack_without_steps_records_nothing() {
        let mut stack = UndoStack::new(0);
        stack.record("before", EditKind::Typing);
        stack.record("after", EditKind::Atomic);
        assert!(!stack.can_undo());
        assert_eq!(stack.undo("current"), None);
    }

    #[test]
    fn typing_runs_are_one_step() {
        let mut stack = UndoStack::new(10);
        stack.record("", EditKind::Typing);
        stack.record("a", EditKind::Typing);
        stack.record("ab", EditKind::Typing);
        assert_eq!(stack.undo("abc"), Some(""));
        assert_eq!(stack.undo(""), None);
        assert_eq!(stack.redo(""), Some("abc"));
    }

    #[test]
    fn a_different_kind_or_moving_the_cursor_starts_a_new_step() {
        let mut stack = UndoStack::new(10);
        stack.record("", EditKind::Typing);
        stack.record("ab", EditKind::Backspace);
        stack.close_group();
        stack.record("a", EditKind::Backspace);
        assert_eq!(stack.undo(""), Some("a"));
        assert_eq!(stack.undo("a"), Some("ab"));
        assert_eq!(stack.undo("ab"), Some(""));
    }

    #[test]
    fn atomic_edits_never_merge() {
        let mut stack = UndoStack::new(10);
        stack.record("", EditKind::Atomic);
        stack.record("x", EditKind::Atomic);
        stack.record("xy", EditKind::Typing);
        assert_eq!(stack.undo("xyz"), Some("xy"));
        assert_eq!(stack.undo("xy"), Some("x"));
        assert_eq!(stack.undo("x"), Some(""));
    }

    #[test]
    fn editing_after_undo_drops_redo() {
        let mut stack = UndoStack::new(10);
        stack.record("", EditKind::Typing);
        assert_eq!(stack.undo("a"), Some(""));
        assert!(stack.can_redo());
        stack.record("", EditKind::Typing);
        assert!(!stack.can_redo());
        assert_eq!(stack.redo("b"), None);
    }

    #[test]
    fn undo_after_redo_continues_from_there() {
        let mut stack = UndoStack::new(10);
        stack.record("", EditKind::Atomic);
        stack.record("a", EditKind::Atomic);
        assert_eq!(stack.undo("ab"), Some("a"));
        assert_eq!(stack.undo("a"), Some(""));
        assert_eq!(stack.redo(""), Some("a"));
        assert_eq!(stack.redo("a"), Some("ab"));
        assert_eq!(stack.undo("ab"), Some("a"));
    }

    #[test]
    fn oldest_steps_are_dropped() {
        let mut stack = UndoStack::new(2);
        for state in ["", "a", "ab"] {
            stack.record(state, EditKind::Atomic);
        }
        assert_eq!(stack.undo("abc"), Some("ab"));
        assert_eq!(stack.undo("ab"), Some("a"));
        assert_eq!(stack.undo("a"), None);
    }

    #[test]
    fn clear_forgets_everything() {
        let mut stack = UndoStack::new(10);
        stack.record("", EditKind::Typing);
        stack.clear();
        assert!(!stack.can_undo());
        assert!(!stack.can_redo());
    }
}
