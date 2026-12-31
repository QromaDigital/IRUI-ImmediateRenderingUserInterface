//! Side effects for the Elm-style [`Program`](crate::ui::Program).
//!
//! [`Program::update`](crate::ui::Program::update) returns a [`Task`]: work
//! to run after the model changed, whose results come back as messages.
//! [`Program::subscription`](crate::ui::Program::subscription) declares
//! [`Subscription`]s: long-lived sources of messages, such as a clock tick,
//! that stay active while the model asks for them.
//!
//! | You want to…                         | Use                                   |
//! |--------------------------------------|---------------------------------------|
//! | do nothing                           | [`Task::none`]                     |
//! | send yourself a message right away   | [`Task::done`]                     |
//! | send a message after a delay         | [`Task::after`]                    |
//! | await a future (HTTP client, channel) | [`Task::perform`]                 |
//! | run blocking work (file I/O, CPU)    | [`Task::spawn_blocking`]           |
//! | run several of the above             | [`Task::batch`]                    |
//! | cancel work in flight                | [`Task::abortable`]                |
//! | tick while a condition holds         | [`Subscription::every`]               |
//!
//! `Task` follows Iced's `Task` (`none`, `done`, `perform`, `batch`, `map`,
//! `abortable`). It is unrelated to [`App::spawn_task`](crate::ui::App::spawn_task),
//! which steps a closure once per frame.
//!
//! Everything runs without an async runtime dependency. Futures are polled on
//! the UI thread by a small built-in executor, so they must not block; put
//! blocking calls in [`Task::spawn_blocking`], which uses a `std` thread.
//! Futures that need a specific runtime (for example Tokio's I/O types) can be
//! driven from `spawn_blocking` with that runtime's `block_on`.
//!
//! The [`App`](crate::ui::App) runs effects between frames and folds their
//! messages back through `update` before the next `view`, so a result is on
//! screen in the frame that receives it. Hosts learn when to run that frame
//! from [`App::wake_deadline`](crate::ui::App::wake_deadline) and the callback
//! set with [`App::set_waker`](crate::ui::App::set_waker); an app with no
//! effects in flight still costs nothing while idle.
//!
//! ```
//! use irui_frontends::effect::Task;
//! use irui_frontends::ui::{Program, Ui};
//! use std::time::Duration;
//!
//! #[derive(Default)]
//! struct Model { text: Option<String>, saved: bool }
//!
//! #[derive(Clone)]
//! enum Msg { Load, Loaded(String), Saved, HideSaved }
//!
//! struct Notes;
//! impl Program for Notes {
//!     type Model = Model;
//!     type Msg = Msg;
//!     fn update(m: &mut Model, msg: Msg) -> Task<Msg> {
//!         match msg {
//!             Msg::Load => Task::spawn_blocking(
//!                 || std::fs::read_to_string("notes.txt").unwrap_or_default(),
//!                 Msg::Loaded,
//!             ),
//!             Msg::Loaded(text) => {
//!                 m.text = Some(text);
//!                 Task::none()
//!             }
//!             Msg::Saved => {
//!                 m.saved = true;
//!                 Task::after(Duration::from_secs(2), Msg::HideSaved)
//!             }
//!             Msg::HideSaved => {
//!                 m.saved = false;
//!                 Task::none()
//!             }
//!         }
//!     }
//!     fn view(m: &mut Model, ui: &mut Ui<'_, Msg>) {
//!         ui.label(m.text.as_deref().unwrap_or("Loading…"));
//!     }
//! }
//! ```

use std::cell::Cell;
use std::collections::VecDeque;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

type LocalFuture<M> = Pin<Box<dyn Future<Output = M>>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_aborted(handles: &[AbortHandle]) -> bool {
    handles.iter().any(AbortHandle::is_aborted)
}

type TaskOp<M> = (Op<M>, Vec<AbortHandle>, Option<AbortHandle>);

enum Op<M> {
    Msg(M),
    After(Duration, M),
    Future(LocalFuture<M>),
}

/// Work returned from [`Program::update`](crate::ui::Program::update) whose
/// results come back as messages.
///
/// A `Task` does nothing until the [`App`](crate::ui::App) that received it
/// runs it. Build one with the constructors below and combine several with
/// [`Task::batch`].
#[must_use = "a Task does nothing unless it is returned from update"]
pub struct Task<M> {
    ops: Vec<TaskOp<M>>,
}

impl<M> Default for Task<M> {
    fn default() -> Self {
        Self::none()
    }
}

impl<M> From<()> for Task<M> {
    /// No follow-up work, as in Iced: lets an `update` function that returns
    /// `()` be used wherever `impl Into<Task<M>>` is accepted.
    fn from((): ()) -> Self {
        Self::none()
    }
}

impl<M> std::fmt::Debug for Task<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Task")
            .field("ops", &self.ops.len())
            .finish()
    }
}

impl<M> Task<M> {
    /// A task that does nothing.
    pub const fn none() -> Self {
        Self { ops: Vec::new() }
    }
    /// True if this task does nothing.
    pub fn is_none(&self) -> bool {
        self.ops.is_empty()
    }
    /// Send `msg` back to `update` before the next view.
    pub fn done(msg: M) -> Self {
        Self::one(Op::Msg(msg))
    }
    /// Send `msg` back to `update` once `delay` has passed.
    ///
    /// The host sleeps until then; no thread is used.
    pub fn after(delay: Duration, msg: M) -> Self {
        Self::one(Op::After(delay, msg))
    }
    /// Run all of `tasks`.
    pub fn batch(tasks: impl IntoIterator<Item = Task<M>>) -> Self {
        Self {
            ops: tasks.into_iter().flat_map(|c| c.ops).collect(),
        }
    }
    /// Send `msg` after `delay`, cancelling any prior pending task in `slot`.
    pub fn debounce(delay: Duration, slot: &mut Option<AbortHandle>, msg: M) -> Self {
        if let Some(prev) = slot.take() {
            prev.abort();
        }
        let (task, handle) = Self::after(delay, msg).abortable();
        *slot = Some(handle);
        task
    }
    /// Run `job` on a background thread, retrying up to `attempts` times
    /// (at least 1) on `Err`, and forward the final result through `f`.
    pub fn retry_blocking<T: Send + 'static, E: Send + 'static>(
        attempts: usize,
        mut job: impl FnMut() -> Result<T, E> + Send + 'static,
        f: impl FnOnce(Result<T, E>) -> M + 'static,
    ) -> Self
    where
        M: 'static,
    {
        let tries = attempts.max(1);
        Self::spawn_blocking(
            move || {
                let mut i = 1;
                loop {
                    match job() {
                        Ok(v) => return Ok(v),
                        Err(e) if i >= tries => return Err(e),
                        Err(_) => i += 1,
                    }
                }
            },
            f,
        )
    }
    /// Run `work` alongside a timer; whichever finishes first delivers its
    /// message and cancels the other.
    /// Race a single-op task against `delay`, emitting `on_timeout` if it does not finish first.
    ///
    /// To make the timed task externally cancellable, call [`Self::abortable`] on the
    /// returned task so that cancelling it cancels both work and timer.
    pub fn timeout(delay: Duration, mut work: Self, on_timeout: M) -> Self {
        let work_abort = AbortHandle::default();
        let timer_abort = AbortHandle::default();
        for (_, abort, cancel_other) in &mut work.ops {
            abort.push(work_abort.clone());
            *cancel_other = Some(timer_abort.clone());
        }
        work.ops.push((
            Op::After(delay, on_timeout),
            vec![timer_abort],
            Some(work_abort),
        ));
        work
    }
    /// Make this task cancellable.
    ///
    /// Calling [`AbortHandle::abort`] drops whatever part of the task has
    /// not delivered its message yet. A `spawn_blocking` job that is already
    /// running finishes on its thread, but its result is discarded.
    pub fn abortable(mut self) -> (Self, AbortHandle) {
        let handle = AbortHandle::default();
        for (_, h, _) in &mut self.ops {
            h.push(handle.clone());
        }
        (self, handle)
    }
    fn one(op: Op<M>) -> Self {
        Self {
            ops: vec![(op, Vec::new(), None)],
        }
    }
}

impl<M: 'static> Task<M> {
    /// Await `future` on the UI thread and turn its output into a message.
    ///
    /// The future is polled only when its waker fires, so it must not block.
    pub fn perform<T: 'static>(
        future: impl Future<Output = T> + 'static,
        f: impl FnOnce(T) -> M + 'static,
    ) -> Self {
        Self::one(Op::Future(Box::pin(async move { f(future.await) })))
    }
    /// Run `job` on a background thread and turn its result into a message.
    ///
    /// Use this for blocking work: reading files, a blocking HTTP client, or
    /// heavy computation. `f` runs on the UI thread, so the message type does
    /// not need to be `Send`.
    pub fn spawn_blocking<T: Send + 'static>(
        job: impl FnOnce() -> T + Send + 'static,
        f: impl FnOnce(T) -> M + 'static,
    ) -> Self {
        Self::perform(blocking(job), move |r| {
            f(r.expect("spawn_blocking job panicked"))
        })
    }
    /// Turn every message this task produces into another type, for
    /// example to embed a child component's tasks in a parent's.
    pub fn map<N: 'static>(self, f: impl Fn(M) -> N + 'static) -> Task<N> {
        let f = Rc::new(f);
        Task {
            ops: self
                .ops
                .into_iter()
                .map(|(op, h, c)| {
                    let f = Rc::clone(&f);
                    let op = match op {
                        Op::Msg(m) => Op::Msg(f(m)),
                        Op::After(d, m) => Op::After(d, f(m)),
                        Op::Future(fut) => Op::Future(Box::pin(async move { f(fut.await) })),
                    };
                    (op, h, c)
                })
                .collect(),
        }
    }
}

/// Cancels a task made with [`Task::abortable`].
#[derive(Debug, Clone, Default)]
pub struct AbortHandle(Rc<Cell<bool>>);

impl AbortHandle {
    /// Stop the task. Messages it has already delivered stay delivered.
    pub fn abort(&self) {
        self.0.set(true);
    }
    /// True once [`abort`](Self::abort) has been called.
    pub fn is_aborted(&self) -> bool {
        self.0.get()
    }
}

/// Run `job` on a new thread; the returned future resolves to its result, or
/// to `Err` with the panic payload if it panicked.
async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> std::thread::Result<T> {
    struct Slot<T> {
        value: Option<std::thread::Result<T>>,
        waker: Option<Waker>,
    }
    struct Join<T>(Arc<Mutex<Slot<T>>>);
    impl<T> Future for Join<T> {
        type Output = std::thread::Result<T>;
        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let mut s = lock(&self.0);
            match s.value.take() {
                Some(v) => Poll::Ready(v),
                None => {
                    s.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        }
    }
    let slot = Arc::new(Mutex::new(Slot {
        value: None,
        waker: None,
    }));
    let theirs = Arc::clone(&slot);
    std::thread::spawn(move || {
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        let waker = {
            let mut s = lock(&theirs);
            s.value = Some(out);
            s.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    });
    Join(slot).await
}

/// Long-lived message sources that stay active while
/// [`Program::subscription`](crate::ui::Program::subscription) returns them.
///
/// The app compares the returned set after every `update`: a subscription that
/// is still present keeps running undisturbed, a new one starts, and one that
/// is gone stops. Subscriptions are told apart by the place in the source
/// that created them, plus their period and any [`with_key`](Self::with_key).
pub struct Subscription<M> {
    subs: Vec<Sub<M>>,
}

struct Sub<M> {
    key: u64,
    period: Duration,
    msg: M,
}

impl<M> Default for Subscription<M> {
    fn default() -> Self {
        Self::none()
    }
}

impl<M> std::fmt::Debug for Subscription<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("subs", &self.subs.len())
            .finish()
    }
}

impl<M> Subscription<M> {
    /// No subscriptions.
    pub const fn none() -> Self {
        Self { subs: Vec::new() }
    }
    /// Deliver `msg` every `period`, starting one period from when the
    /// subscription first appears. A zero period is treated as one
    /// millisecond.
    #[track_caller]
    pub fn every(period: Duration, msg: M) -> Self {
        let period = period.max(Duration::from_millis(1));
        let loc = std::panic::Location::caller();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (loc.file(), loc.line(), loc.column(), period).hash(&mut h);
        Self {
            subs: vec![Sub {
                key: h.finish(),
                period,
                msg,
            }],
        }
    }
    /// Tell apart subscriptions created at the same place, such as one per
    /// item in a list.
    pub fn with_key(mut self, key: impl Hash) -> Self {
        for s in &mut self.subs {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (s.key, &key).hash(&mut h);
            s.key = h.finish();
        }
        self
    }
    /// All of `subscriptions`.
    pub fn batch(subscriptions: impl IntoIterator<Item = Subscription<M>>) -> Self {
        Self {
            subs: subscriptions.into_iter().flat_map(|s| s.subs).collect(),
        }
    }
    /// Turn every message into another type.
    pub fn map<N>(self, f: impl Fn(M) -> N) -> Subscription<N> {
        Subscription {
            subs: self
                .subs
                .into_iter()
                .map(|s| Sub {
                    key: s.key,
                    period: s.period,
                    msg: f(s.msg),
                })
                .collect(),
        }
    }
    /// True if there are no subscriptions.
    pub fn is_none(&self) -> bool {
        self.subs.is_empty()
    }
}

type HostWaker = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Shared {
    has_woken: AtomicBool,
    woken: Mutex<Vec<usize>>,
    host: Mutex<Option<HostWaker>>,
}

impl Shared {
    fn wake(&self, id: usize) {
        lock(&self.woken).push(id);
        self.has_woken.store(true, Ordering::Release);
        let host = lock(&self.host).clone();
        if let Some(h) = host {
            h();
        }
    }
}

struct TaskWaker {
    id: usize,
    shared: Arc<Shared>,
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        self.shared.wake(self.id);
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.shared.wake(self.id);
    }
}

struct Job<M> {
    future: LocalFuture<M>,
    abort: Vec<AbortHandle>,
    cancel_on_fire: Option<AbortHandle>,
}

struct Timer<M> {
    at: Instant,
    msg: M,
    abort: Vec<AbortHandle>,
    cancel_on_fire: Option<AbortHandle>,
}

struct Running<M> {
    key: u64,
    period: Duration,
    next: Instant,
    msg: M,
}

/// The effect executor owned by an [`App`](crate::ui::App).
pub(crate) struct Runtime<M> {
    queue: VecDeque<M>,
    timers: Vec<Timer<M>>,
    tasks: Vec<Option<Job<M>>>,
    free: Vec<usize>,
    subs: Vec<Running<M>>,
    shared: Arc<Shared>,
}

impl<M> Default for Runtime<M> {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            timers: Vec::new(),
            tasks: Vec::new(),
            free: Vec::new(),
            subs: Vec::new(),
            shared: Arc::default(),
        }
    }
}

impl<M: Clone> Runtime<M> {
    pub(crate) fn set_waker(&self, f: HostWaker) {
        *lock(&self.shared.host) = Some(f);
    }

    pub(crate) fn spawn(&mut self, cmd: Task<M>) {
        let now = Instant::now();
        for (op, abort, cancel_on_fire) in cmd.ops {
            if is_aborted(&abort) {
                continue;
            }
            match op {
                Op::Msg(m) => {
                    if let Some(c) = cancel_on_fire {
                        c.abort();
                    }
                    self.queue.push_back(m);
                }
                Op::After(d, msg) => self.timers.push(Timer {
                    at: now + d,
                    msg,
                    abort,
                    cancel_on_fire,
                }),
                Op::Future(future) => {
                    let task = Some(Job {
                        future,
                        abort,
                        cancel_on_fire,
                    });
                    let id = match self.free.pop() {
                        Some(id) => {
                            self.tasks[id] = task;
                            id
                        }
                        None => {
                            self.tasks.push(task);
                            self.tasks.len() - 1
                        }
                    };
                    lock(&self.shared.woken).push(id);
                    self.shared.has_woken.store(true, Ordering::Release);
                }
            }
        }
    }

    /// Replace the running subscriptions with `next`, keeping the schedule of
    /// any that are still present.
    pub(crate) fn subscribe(&mut self, next: Subscription<M>) {
        let now = Instant::now();
        let mut old = std::mem::take(&mut self.subs);
        for s in next.subs {
            if self.subs.iter().any(|r| r.key == s.key) {
                continue;
            }
            let next = match old.iter().position(|r| r.key == s.key) {
                Some(i) => old.swap_remove(i).next,
                None => now + s.period,
            };
            self.subs.push(Running {
                key: s.key,
                period: s.period,
                next,
                msg: s.msg,
            });
        }
    }

    /// Move everything that is due into the message queue: expired timers and
    /// subscriptions, and the output of futures whose wakers fired.
    pub(crate) fn poll(&mut self, now: Instant) {
        if !self.timers.is_empty() {
            let needs_work = self
                .timers
                .iter()
                .any(|t| is_aborted(&t.abort) || t.at <= now);
            if needs_work {
                let (mut due, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.timers)
                    .into_iter()
                    .filter(|t| !is_aborted(&t.abort))
                    .partition(|t| t.at <= now);
                self.timers = keep;
                due.sort_by_key(|t| t.at);
                for t in due {
                    if is_aborted(&t.abort) {
                        continue;
                    }
                    if let Some(c) = t.cancel_on_fire {
                        c.abort();
                    }
                    self.queue.push_back(t.msg);
                }
            }
        }
        for s in &mut self.subs {
            if s.next <= now {
                self.queue.push_back(s.msg.clone());
                s.next += s.period;
                if s.next <= now {
                    s.next = now + s.period;
                }
            }
        }
        let woken = if self.shared.has_woken.swap(false, Ordering::AcqRel) {
            std::mem::take(&mut *lock(&self.shared.woken))
        } else {
            Vec::new()
        };
        for id in woken {
            let Some(Some(task)) = self.tasks.get_mut(id) else {
                continue;
            };
            let done = if is_aborted(&task.abort) {
                true
            } else {
                let waker = Waker::from(Arc::new(TaskWaker {
                    id,
                    shared: Arc::clone(&self.shared),
                }));
                match task.future.as_mut().poll(&mut Context::from_waker(&waker)) {
                    Poll::Ready(msg) => {
                        if let Some(c) = task.cancel_on_fire.take() {
                            c.abort();
                        }
                        self.queue.push_back(msg);
                        true
                    }
                    Poll::Pending => false,
                }
            };
            if done {
                self.tasks[id] = None;
                self.free.push(id);
            }
        }
        // A pending future need not wake again after its timeout or external
        // cancellation. Drop it even if its ID was absent from the wake queue.
        for (id, task) in self.tasks.iter_mut().enumerate() {
            if task.as_ref().is_some_and(|task| is_aborted(&task.abort)) {
                *task = None;
                self.free.push(id);
            }
        }
    }

    pub(crate) fn pop(&mut self) -> Option<M> {
        self.queue.pop_front()
    }

    /// True if messages are queued or a future was woken.
    pub(crate) fn has_ready(&self) -> bool {
        !self.queue.is_empty() || !lock(&self.shared.woken).is_empty()
    }

    /// When the host must run the next frame for effects: now if work is
    /// ready, else the earliest timer or subscription tick.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        if self.has_ready() {
            return Some(Instant::now());
        }
        self.timers
            .iter()
            .filter(|t| !is_aborted(&t.abort))
            .map(|t| t.at)
            .chain(self.subs.iter().map(|s| s.next))
            .min()
    }

    /// Futures, timers and queued messages not yet delivered. Subscriptions
    /// are not counted: they run for as long as the model asks for them.
    pub(crate) fn in_flight(&self) -> usize {
        self.tasks.len() - self.free.len() + self.timers.len() + self.queue.len()
    }

    /// Subscriptions currently running.
    pub(crate) fn subscriptions(&self) -> usize {
        self.subs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(rt: &mut Runtime<i32>) -> Vec<i32> {
        rt.poll(Instant::now());
        std::iter::from_fn(|| rt.pop()).collect()
    }

    #[test]
    fn done_batch_and_map() {
        let mut rt = Runtime::default();
        let cmd = Task::batch([Task::done(1), Task::none(), Task::done(2)]);
        rt.spawn(cmd.map(|m| m * 10));
        assert_eq!(drain(&mut rt), [10, 20]);
        assert!(Task::<i32>::none().is_none() && rt.deadline().is_none());
    }

    #[test]
    fn futures_resolve_and_abort() {
        let mut rt = Runtime::default();
        rt.spawn(Task::perform(async { 2 }, |v| v + 1));
        assert!(rt.has_ready());
        assert_eq!(drain(&mut rt), [3]);
        assert_eq!(rt.in_flight(), 0);

        let (cmd, h) = Task::perform(std::future::pending::<i32>(), |v| v).abortable();
        rt.spawn(cmd);
        assert_eq!((drain(&mut rt), rt.in_flight()), (vec![], 1));
        h.abort();
        assert_eq!((drain(&mut rt), rt.in_flight()), (vec![], 0));
    }

    #[test]
    fn abortable_timeout_keeps_race_cancellation_and_drops_pending_work() {
        let mut rt = Runtime::default();
        let delay = Duration::from_secs(2);
        let (task, _) = Task::timeout(delay, Task::after(Duration::ZERO, 1), 2).abortable();
        rt.spawn(task);
        assert_eq!(drain(&mut rt), [1]);
        rt.poll(Instant::now() + delay);
        assert_eq!(rt.pop(), None);

        let (task, _) =
            Task::timeout(delay, Task::perform(std::future::pending(), |v: i32| v), 2).abortable();
        rt.spawn(task);
        assert!(drain(&mut rt).is_empty());
        assert_eq!(rt.in_flight(), 2);
        rt.poll(Instant::now() + delay);
        assert_eq!(rt.pop(), Some(2));
        assert_eq!(rt.in_flight(), 0);
    }

    #[test]
    fn discarded_blocking_command_never_starts() {
        let (sent, received) = std::sync::mpsc::channel();
        let cmd = Task::spawn_blocking(move || sent.send(()).unwrap(), |()| 42);
        let (cmd, abort) = cmd.abortable();
        abort.abort();
        Runtime::default().spawn(cmd);
        assert_eq!(
            received.recv_timeout(Duration::from_secs(5)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn blocking_job_wakes_host() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let woke = Arc::new(AtomicUsize::new(0));
        let mut rt = Runtime::default();
        let w = Arc::clone(&woke);
        rt.set_waker(Arc::new(move || {
            w.fetch_add(1, SeqCst);
        }));
        // The job waits until the first poll has parked the future, so its
        // completion has to go through the waker.
        let (go, gate) = std::sync::mpsc::channel::<()>();
        rt.spawn(Task::spawn_blocking(
            move || {
                gate.recv().unwrap();
                6 * 7
            },
            |v: i32| v,
        ));
        assert!(drain(&mut rt).is_empty());
        go.send(()).unwrap();
        let started = Instant::now();
        let mut got = drain(&mut rt);
        while got.is_empty() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(1));
            got = drain(&mut rt);
        }
        assert_eq!(got, [42]);
        assert!(woke.load(SeqCst) >= 1);
    }

    #[test]
    fn timers_fire_after_deadline_and_can_be_aborted() {
        let mut rt = Runtime::default();
        rt.spawn(Task::after(Duration::from_secs(60), 1));
        let (cmd, h) = Task::after(Duration::from_secs(1), 2).abortable();
        rt.spawn(cmd);
        let now = Instant::now();
        assert!(rt
            .deadline()
            .is_some_and(|d| d > now && d < now + Duration::from_secs(2)));
        h.abort();
        assert!(rt
            .deadline()
            .is_some_and(|d| d > now + Duration::from_secs(59)));
        rt.poll(now + Duration::from_secs(61));
        assert_eq!(std::iter::from_fn(|| rt.pop()).collect::<Vec<_>>(), [1]);
        assert_eq!(rt.in_flight(), 0);
    }

    #[test]
    fn subscriptions_keep_schedule_across_updates() {
        let mut rt = Runtime::default();
        let tick = || Subscription::every(Duration::from_secs(1), 7);
        rt.subscribe(tick());
        let first = rt.deadline().unwrap();
        rt.subscribe(tick());
        assert_eq!(rt.deadline(), Some(first));
        rt.poll(first);
        assert_eq!(rt.pop(), Some(7));
        assert_eq!(rt.deadline(), Some(first + Duration::from_secs(1)));
        rt.subscribe(Subscription::batch([
            tick().with_key(1),
            tick().with_key(2),
        ]));
        assert_eq!(rt.subscriptions(), 2);
        rt.subscribe(Subscription::none());
        assert_eq!((rt.subscriptions(), rt.deadline()), (0, None));
    }

    #[test]
    fn debounce_cancels_previous_and_timeout_picks_winner() {
        let mut rt = Runtime::default();
        let mut slot = None;
        rt.spawn(Task::debounce(Duration::from_secs(1), &mut slot, 1));
        rt.spawn(Task::debounce(Duration::from_secs(1), &mut slot, 2));
        rt.poll(Instant::now() + Duration::from_secs(2));
        assert_eq!(std::iter::from_fn(|| rt.pop()).collect::<Vec<_>>(), [2]);

        // Work wins before timeout.
        let t0 = Instant::now();
        rt.spawn(Task::timeout(
            Duration::from_secs(5),
            Task::after(Duration::from_millis(10), 10),
            99,
        ));
        rt.poll(t0 + Duration::from_millis(50));
        rt.poll(t0 + Duration::from_secs(10));
        assert_eq!(std::iter::from_fn(|| rt.pop()).collect::<Vec<_>>(), [10]);

        // Timeout wins before slow work.
        let t1 = Instant::now();
        rt.spawn(Task::timeout(
            Duration::from_millis(10),
            Task::after(Duration::from_secs(5), 20),
            88,
        ));
        rt.poll(t1 + Duration::from_millis(50));
        rt.poll(t1 + Duration::from_secs(10));
        assert_eq!(std::iter::from_fn(|| rt.pop()).collect::<Vec<_>>(), [88]);
    }
}
