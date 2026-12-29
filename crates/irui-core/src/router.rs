//! Minimal typed navigation stack / router (`no_std + alloc`).
//!
//! Keeps at least one root route on the stack so [`NavStack::current`] is
//! always defined.

use alloc::vec;
use alloc::vec::Vec;

/// Typed back/forward-friendly navigation stack with a guaranteed root route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavStack<R> {
    stack: Vec<R>,
}

impl<R> NavStack<R> {
    /// Create a stack initialized with `root`.
    pub fn new(root: R) -> Self {
        Self { stack: vec![root] }
    }

    /// The active route on top of the stack.
    pub fn current(&self) -> &R {
        self.stack.last().expect("NavStack always has a root route")
    }

    /// Number of routes currently on the stack (`>= 1`).
    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// Whether [`Self::pop`] can go back to a previous route.
    pub fn can_go_back(&self) -> bool {
        self.stack.len() > 1
    }

    /// Push a new route onto the stack.
    pub fn push(&mut self, route: R) {
        self.stack.push(route);
    }

    /// Pop the top route and return it, unless only the root remains.
    pub fn pop(&mut self) -> Option<R> {
        if self.stack.len() > 1 {
            self.stack.pop()
        } else {
            None
        }
    }

    /// Replace the active route without changing stack depth.
    pub fn replace(&mut self, route: R) -> R {
        let last = self
            .stack
            .last_mut()
            .expect("NavStack always has a root route");
        core::mem::replace(last, route)
    }

    /// Drop every route above the root.
    pub fn clear_to_root(&mut self) {
        self.stack.truncate(1);
    }

    /// Slice of all routes from root to current.
    pub fn routes(&self) -> &[R] {
        &self.stack
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_stack_push_pop_replace_and_root() {
        let mut nav = NavStack::new("home");
        assert_eq!(nav.current(), &"home");
        assert!(!nav.can_go_back());
        assert_eq!(nav.pop(), None);

        nav.push("list");
        nav.push("detail");
        assert!(nav.can_go_back());
        assert_eq!(nav.depth(), 3);
        assert_eq!(nav.replace("edit"), "detail");
        assert_eq!(nav.current(), &"edit");
        assert_eq!(nav.pop(), Some("edit"));
        assert_eq!(nav.current(), &"list");

        nav.push("settings");
        nav.clear_to_root();
        assert_eq!(nav.routes(), ["home"]);
    }
}
