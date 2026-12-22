use std::collections::VecDeque;

/// Bounded, linear undo/redo history for pure value snapshots.
#[derive(Clone, Debug)]
pub struct UndoStack<T> {
    history: VecDeque<T>,
    cursor: usize,
    max_entries: usize,
}

impl<T: Clone + PartialEq> UndoStack<T> {
    #[must_use]
    pub fn new(initial: T, max_entries: usize) -> Self {
        let cap = max_entries.max(1);
        let mut history = VecDeque::with_capacity(cap.min(256));
        history.push_back(initial);
        Self {
            history,
            cursor: 0,
            max_entries: cap,
        }
    }

    #[must_use]
    pub fn current(&self) -> &T {
        &self.history[self.cursor]
    }

    /// Update view state such as selection without discarding redo history.
    pub fn current_mut(&mut self) -> &mut T {
        &mut self.history[self.cursor]
    }

    /// Edits every snapshot in place, keeping the steps and the position among them.
    pub fn rewrite(&mut self, edit: impl FnMut(&mut T)) {
        self.history.iter_mut().for_each(edit);
    }

    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.cursor + 1 < self.history.len()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.history.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.history.is_empty()
    }

    /// Pushes a new snapshot if it differs from `current()`, discarding any redo branch.
    pub fn push(&mut self, next: T) -> bool {
        if *self.current() == next {
            return false;
        }
        self.history.truncate(self.cursor + 1);
        self.history.push_back(next);
        if self.history.len() > self.max_entries {
            self.history.pop_front();
        }
        self.cursor = self.history.len() - 1;
        true
    }

    pub fn undo(&mut self) -> Option<&T> {
        if !self.can_undo() {
            return None;
        }
        self.cursor -= 1;
        Some(&self.history[self.cursor])
    }

    pub fn redo(&mut self) -> Option<&T> {
        if !self.can_redo() {
            return None;
        }
        self.cursor += 1;
        Some(&self.history[self.cursor])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_undo_redo_dedup_and_capacity_eviction() {
        let mut stack = UndoStack::new(10u32, 3);
        assert!(!stack.can_undo());
        assert!(!stack.push(10));
        assert!(stack.push(20));
        assert!(stack.push(30));
        assert!(stack.push(40)); // evicts 10 -> [20, 30, 40]
        assert_eq!(stack.len(), 3);
        assert_eq!(*stack.undo().unwrap(), 30);
        assert_eq!(*stack.undo().unwrap(), 20);
        assert!(stack.undo().is_none());
        assert_eq!(*stack.redo().unwrap(), 30);
        // Pushing a new branch clears 40.
        assert!(stack.push(99));
        assert!(!stack.can_redo());
        assert_eq!(*stack.current(), 99);
    }
}
