use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Bounded, linear undo/redo history for pure value snapshots.
#[derive(Clone, Debug)]
pub struct UndoStack<T> {
    history: VecDeque<T>,
    cursor: usize,
    max_entries: usize,
    run_pushed_at: Option<Instant>,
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
            run_pushed_at: None,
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
        self.run_pushed_at = None;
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

    /// Pushes a small change that may be one of a run. It takes the place of the last one when
    /// that was less than `gap` ago and nothing else was pushed, undone or redone since.
    pub fn push_run(&mut self, next: T, now: Instant, gap: Duration) {
        let joins = self
            .run_pushed_at
            .is_some_and(|last| now.duration_since(last) < gap);
        if joins && self.can_undo() {
            self.history.truncate(self.cursor);
            self.cursor -= 1;
        }
        self.run_pushed_at = self.push(next).then_some(now);
    }

    pub fn undo(&mut self) -> Option<&T> {
        self.run_pushed_at = None;
        if !self.can_undo() {
            return None;
        }
        self.cursor -= 1;
        Some(&self.history[self.cursor])
    }

    pub fn redo(&mut self) -> Option<&T> {
        self.run_pushed_at = None;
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

    #[test]
    fn a_run_is_one_step_until_a_pause_or_another_change() {
        let gap = Duration::from_secs(1);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let steps_back = |stack: &UndoStack<u32>| {
            let mut stack = stack.clone();
            std::iter::from_fn(|| stack.undo().copied()).collect::<Vec<_>>()
        };
        let mut stack = UndoStack::new(0, 8);
        for (value, ms) in [(1, 0), (2, 999), (3, 1900)] {
            stack.push_run(value, at(ms), gap);
        }
        assert_eq!((*stack.current(), steps_back(&stack)), (3, vec![0]));

        stack.push_run(4, at(2900), gap);
        assert_eq!(steps_back(&stack), [3, 0], "a second later");

        stack.push(5);
        stack.push_run(6, at(2950), gap);
        assert_eq!(steps_back(&stack), [5, 4, 3, 0], "after another edit");

        stack.undo();
        stack.redo();
        stack.push_run(7, at(2960), gap);
        assert_eq!(steps_back(&stack), [6, 5, 4, 3, 0], "after undo and redo");

        stack.push_run(8, at(2970), gap);
        stack.push_run(6, at(2980), gap);
        assert_eq!(
            (*stack.current(), steps_back(&stack)),
            (6, vec![5, 4, 3, 0]),
            "a run that ends where it began is no step"
        );
        assert!(!stack.can_redo());
        stack.push_run(6, at(2990), gap);
        stack.push_run(9, at(2995), gap);
        assert_eq!(steps_back(&stack), [6, 5, 4, 3, 0]);
    }
}
