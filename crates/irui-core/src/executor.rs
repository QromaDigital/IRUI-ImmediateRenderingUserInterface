//! Cooperative frame-stepped task executor (Blit `executor/` analogue):
//! named tasks stepped once per frame from `App::frame_with` (before the
//! view). A task returns `true` when finished. Tasks typically mutate
//! `Signal`s, whose change then wakes/redraws through the normal pipeline.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use core::time::Duration;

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

/// Deterministic manual clock with one-shot and repeating timers for tests and
/// headless simulations (`no_std + alloc`).
#[derive(Debug, Clone)]
pub struct FakeClock {
    now: Duration,
    next_id: u64,
    timers: Vec<FakeTimer>,
}

#[derive(Debug, Clone)]
struct FakeTimer {
    id: u64,
    name: String,
    deadline: Duration,
    interval: Option<Duration>,
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeClock {
    /// Create a clock starting at `Duration::ZERO`.
    pub fn new() -> Self {
        Self {
            now: Duration::ZERO,
            next_id: 1,
            timers: Vec::new(),
        }
    }

    /// Current simulated time.
    pub fn now(&self) -> Duration {
        self.now
    }

    /// Advance simulated time by `delta`, returning the new timestamp.
    pub fn advance(&mut self, delta: Duration) -> Duration {
        self.now = self.now.saturating_add(delta);
        self.now
    }

    /// Schedule a one-shot timer firing `delay` from now.
    pub fn schedule_after(&mut self, delay: Duration, name: impl Into<String>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.timers.push(FakeTimer {
            id,
            name: name.into(),
            deadline: self.now.saturating_add(delay),
            interval: None,
        });
        id
    }

    /// Schedule a repeating timer firing every `interval` starting `interval`
    /// from now. A zero interval schedules a single immediate firing.
    pub fn schedule_every(&mut self, interval: Duration, name: impl Into<String>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.timers.push(FakeTimer {
            id,
            name: name.into(),
            deadline: self.now.saturating_add(interval),
            interval: (!interval.is_zero()).then_some(interval),
        });
        id
    }

    /// Cancel a scheduled timer. Returns `true` if it was still pending.
    pub fn cancel_timer(&mut self, id: u64) -> bool {
        let before = self.timers.len();
        self.timers.retain(|t| t.id != id);
        self.timers.len() != before
    }

    /// Earliest upcoming timer deadline, if any.
    pub fn next_deadline(&self) -> Option<Duration> {
        self.timers.iter().map(|t| t.deadline).min()
    }

    /// Number of currently pending timers.
    pub fn pending_count(&self) -> usize {
        self.timers.len()
    }

    /// Fire every timer whose deadline is `<= self.now()`, returning their names
    /// in deadline order. Repeating timers advance by their interval (skipping
    /// missed ticks cleanly if `advance` jumped past multiple intervals).
    pub fn drain_ready(&mut self) -> Vec<String> {
        let mut ready = Vec::new();
        let mut i = 0;
        while i < self.timers.len() {
            if self.timers[i].deadline <= self.now {
                let timer = &mut self.timers[i];
                let next = timer.interval.and_then(|interval| {
                    let interval_ns = interval.as_nanos();
                    let elapsed_ns = (self.now - timer.deadline).as_nanos();
                    let remaining_ns = interval_ns - (elapsed_ns % interval_ns);
                    let seconds = (remaining_ns / 1_000_000_000) as u64;
                    let nanos = (remaining_ns % 1_000_000_000) as u32;
                    self.now.checked_add(Duration::new(seconds, nanos))
                });
                if let Some(next) = next {
                    ready.push((timer.deadline, timer.id, timer.name.clone()));
                    timer.deadline = next;
                    i += 1;
                } else {
                    let t = self.timers.swap_remove(i);
                    ready.push((t.deadline, t.id, t.name));
                }
            } else {
                i += 1;
            }
        }
        ready.sort_unstable_by_key(|(deadline, id, _)| (*deadline, *id));
        ready.into_iter().map(|(_, _, name)| name).collect()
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

    #[test]
    fn fake_clock_fires_and_repeats_deterministically() {
        let mut clk = FakeClock::new();
        let _late = clk.schedule_after(Duration::from_millis(200), "late");
        let _early = clk.schedule_after(Duration::from_millis(50), "early");
        let tick = clk.schedule_every(Duration::from_millis(100), "tick");
        let cancelled = clk.schedule_after(Duration::from_millis(10), "gone");
        assert!(clk.cancel_timer(cancelled));
        assert_eq!(clk.next_deadline(), Some(Duration::from_millis(50)));
        assert!(clk.drain_ready().is_empty());

        clk.advance(Duration::from_millis(120));
        assert_eq!(clk.drain_ready(), ["early", "tick"]);
        assert_eq!(clk.next_deadline(), Some(Duration::from_millis(200)));

        clk.advance(Duration::from_millis(100));
        let batch = clk.drain_ready();
        assert_eq!(batch.len(), 2);
        assert!(batch.contains(&String::from("late")));
        assert!(batch.contains(&String::from("tick")));
        assert!(clk.cancel_timer(tick));
        assert_eq!(clk.pending_count(), 0);
    }

    #[test]
    fn fake_clock_skips_missed_ticks_and_stops_at_the_time_limit() {
        let mut clock = FakeClock::default();
        clock.schedule_every(Duration::ZERO, "zero");
        clock.schedule_every(Duration::from_nanos(3), "repeat");
        clock.advance(Duration::from_secs(2));
        assert_eq!(clock.drain_ready(), ["zero", "repeat"]);
        assert_eq!(clock.next_deadline(), Some(Duration::new(2, 1)));
        assert!(clock.drain_ready().is_empty());

        clock.advance(Duration::MAX);
        assert_eq!(clock.drain_ready(), ["repeat"]);
        assert_eq!(clock.next_deadline(), None);
    }

    #[test]
    fn fake_clock_fires_equal_deadlines_in_schedule_order() {
        let mut clock = FakeClock::new();
        clock.schedule_after(Duration::ZERO, "first");
        clock.schedule_after(Duration::ZERO, "second");
        clock.schedule_after(Duration::ZERO, "third");
        assert_eq!(clock.drain_ready(), ["first", "second", "third"]);
    }
}
