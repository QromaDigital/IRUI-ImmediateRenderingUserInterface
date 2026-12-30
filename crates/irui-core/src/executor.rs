//! Cooperative frame-stepped task executor (Blit `executor/` analogue):
//! named tasks stepped once per frame from `App::frame_with` (before the
//! view). A task returns `true` when finished. Tasks typically mutate
//! `Signal`s, whose change then wakes/redraws through the normal pipeline.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

/// Handle to a task spawned on an [`Executor`], used to cancel it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TaskId(pub u64);

type TaskFn = Box<dyn FnMut() -> bool>;

/// Runs named tasks one step per frame. See the module docs.
pub struct Executor {
    tasks: Vec<(TaskId, String, TaskFn)>,
    next_id: u64,
    completed: Vec<String>,
}

impl Default for Executor {
    fn default() -> Self {
        Self::new()
    }
}

impl Executor {
    /// An executor with no tasks.
    pub fn new() -> Self {
        Self {
            tasks: Vec::new(),
            next_id: 1,
            completed: Vec::new(),
        }
    }
    /// Adds a task that runs once per frame until it returns `true`.
    pub fn spawn(&mut self, name: impl Into<String>, f: impl FnMut() -> bool + 'static) -> TaskId {
        let id = TaskId(self.next_id);
        self.next_id += 1;
        self.tasks.push((id, name.into(), Box::new(f)));
        id
    }
    /// Removes a task before it finishes. Returns whether it was still active.
    pub fn cancel(&mut self, id: TaskId) -> bool {
        let before = self.tasks.len();
        self.tasks.retain(|(t, _, _)| *t != id);
        self.tasks.len() != before
    }
    /// Number of tasks still running.
    pub fn active_count(&self) -> usize {
        self.tasks.len()
    }
    /// Names of finished tasks, oldest first.
    pub fn completed_names(&self) -> &[String] {
        &self.completed
    }
    /// Step every active task once; finished tasks are removed and recorded.
    /// Returns the number of tasks still active afterwards.
    pub fn step_all(&mut self) -> usize {
        self.completed.extend(
            self.tasks
                .extract_if(.., |t| (t.2)())
                .map(|(_, name, _)| name),
        );
        self.tasks.len()
    }
}

/// Cooperative cancellation flag with optional parent propagation (`no_std + alloc`).
#[derive(Debug, Clone)]
pub struct CancelToken {
    state: Rc<CancelState>,
}

#[derive(Debug)]
struct CancelState {
    cancelled: Cell<bool>,
    parent: Option<Rc<CancelState>>,
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    /// Create a fresh, uncancelled token.
    pub fn new() -> Self {
        Self {
            state: Rc::new(CancelState {
                cancelled: Cell::new(false),
                parent: None,
            }),
        }
    }

    /// Create a child token that observes cancellation of `self` without
    /// cancelling `self` when the child is cancelled.
    pub fn child(&self) -> Self {
        Self {
            state: Rc::new(CancelState {
                cancelled: Cell::new(false),
                parent: Some(Rc::clone(&self.state)),
            }),
        }
    }

    /// Signal cancellation to this token and any children derived from it.
    pub fn cancel(&self) {
        self.state.cancelled.set(true);
    }

    /// Return `true` if this token or any ancestor has been cancelled.
    pub fn is_cancelled(&self) -> bool {
        let mut ancestor = Some(self.state.as_ref());
        while let Some(state) = ancestor {
            if state.cancelled.get() {
                return true;
            }
            ancestor = state.parent.as_deref();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::rc::Rc;
    use core::cell::Cell;

    #[test]
    fn step_complete_and_cancel() {
        let mut ex = Executor::new();
        let n = Rc::new(Cell::new(0));
        let n2 = Rc::clone(&n);
        let id = ex.spawn("countdown", move || {
            n2.set(n2.get() + 1);
            n2.get() >= 3
        });
        assert_eq!((ex.step_all(), ex.step_all(), ex.step_all()), (1, 1, 0));
        assert_eq!(ex.completed_names(), ["countdown"]);
        assert_eq!((n.get(), ex.cancel(id)), (3, false));
        let id2 = ex.spawn("never", || false);
        assert!(ex.cancel(id2) && ex.step_all() == 0);
    }

    #[test]
    fn cancel_token_propagates_down_only() {
        let root = CancelToken::new();
        let child = root.child();
        let grandchild = child.child();
        assert!(!root.is_cancelled());
        assert!(!grandchild.is_cancelled());

        child.cancel();
        assert!(!root.is_cancelled());
        assert!(child.is_cancelled());
        assert!(grandchild.is_cancelled());

        let sibling = root.child();
        assert!(!sibling.is_cancelled());
        root.cancel();
        assert!(sibling.is_cancelled());
    }

    #[test]
    fn nested_cancellation_shares_ancestors_and_observes_parent_cancellation() {
        let root = CancelToken::new();
        let mut leaf = root.clone();
        for _ in 0..1024 {
            leaf = leaf.child();
        }
        let cloned_leaf = leaf.clone();
        assert!(Rc::ptr_eq(&leaf.state, &cloned_leaf.state));
        assert!(!leaf.is_cancelled());
        root.cancel();
        assert!(cloned_leaf.is_cancelled());
    }
}
