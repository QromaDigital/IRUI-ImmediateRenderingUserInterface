//! Cooperative frame-stepped task executor (Blit `executor/` analogue):
//! named tasks stepped once per frame from `App::frame_with` (before the
//! view). A task returns `true` when finished. Tasks typically mutate
//! `Signal`s, whose change then wakes/redraws through the normal pipeline.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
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

/// Deterministic manual clock with one-shot and repeating timers for tests and
/// headless simulations (`no_std + alloc`).
#[derive(Debug, Clone, Default)]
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

    /// Schedule a repeating timer firing every `interval` starting `interval` from now.
    pub fn schedule_every(&mut self, interval: Duration, name: impl Into<String>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.timers.push(FakeTimer {
            id,
            name: name.into(),
            deadline: self.now.saturating_add(interval),
            interval: Some(interval),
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
                if let Some(interval) = self.timers[i].interval {
                    let name = self.timers[i].name.clone();
                    let dl = self.timers[i].deadline;
                    if !interval.is_zero() {
                        let mut next = dl.saturating_add(interval);
                        while next <= self.now {
                            next = next.saturating_add(interval);
                        }
                        self.timers[i].deadline = next;
                    }
                    ready.push((dl, name));
                    i += 1;
                } else {
                    let t = self.timers.swap_remove(i);
                    ready.push((t.deadline, t.name));
                }
            } else {
                i += 1;
            }
        }
        ready.sort_by_key(|(dl, _)| *dl);
        ready.into_iter().map(|(_, name)| name).collect()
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
}
