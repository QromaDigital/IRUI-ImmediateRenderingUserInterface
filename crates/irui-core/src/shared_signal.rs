//! Thread-safe external-store bridge (`std` feature): lets background worker
//! threads publish values to the UI thread and trigger a wakeup only when the
//! value actually changes (preserving IRUI's 0-frame idle contract).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

type WakeFn = Arc<dyn Fn() + Send + Sync>;

struct Inner<T> {
    value: Mutex<T>,
    version: AtomicU64,
    waker: Mutex<Option<WakeFn>>,
}

/// A thread-safe reactive cell (`Send + Sync`) for bridging background workers
/// and external stores into IRUI's UI thread.
///
/// Reads via [`Self::with`] borrow the value under a short lock without
/// cloning. Writes via [`Self::set`] or [`Self::update`] bump [`Self::version`]
/// and invoke the registered wakeup callback so idle apps stay asleep until a
/// real change arrives.
pub struct SharedSignal<T> {
    inner: Arc<Inner<T>>,
}

impl<T> Clone for SharedSignal<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T: core::fmt::Debug> core::fmt::Debug for SharedSignal<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let guard = self
            .inner
            .value
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        f.debug_struct("SharedSignal")
            .field("value", &*guard)
            .field("version", &self.version())
            .finish()
    }
}

impl<T> SharedSignal<T> {
    /// Create a new shared signal initialized to `value`.
    pub fn new(value: T) -> Self {
        Self {
            inner: Arc::new(Inner {
                value: Mutex::new(value),
                version: AtomicU64::new(0),
                waker: Mutex::new(None),
            }),
        }
    }

    /// Monotonic write counter, incremented on every mutation.
    #[inline]
    pub fn version(&self) -> u64 {
        self.inner.version.load(Ordering::Acquire)
    }

    /// Register (or replace) a thread-safe wakeup callback fired after each mutation.
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        let mut guard = self
            .inner
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = Some(Arc::new(waker));
    }

    /// Remove any registered wakeup callback.
    pub fn clear_waker(&self) {
        let mut guard = self
            .inner
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = None;
    }

    /// Borrow the current value without cloning.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let guard = self
            .inner
            .value
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        f(&guard)
    }

    /// Clone the current value.
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.with(Clone::clone)
    }

    /// Replace the value unconditionally, bump version, and wake listeners.
    pub fn set(&self, value: T) {
        {
            let mut guard = self
                .inner
                .value
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *guard = value;
        }
        self.notify();
    }

    /// Replace the value only if `value != current`, avoiding spurious wakeups.
    /// Returns `true` when the value changed.
    pub fn set_if_changed(&self, value: T) -> bool
    where
        T: PartialEq,
    {
        let changed = {
            let mut guard = self
                .inner
                .value
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if *guard == value {
                false
            } else {
                *guard = value;
                true
            }
        };
        if changed {
            self.notify();
        }
        changed
    }

    /// Mutate the value in place, bump version, and wake listeners.
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let out = {
            let mut guard = self
                .inner
                .value
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            f(&mut guard)
        };
        self.notify();
        out
    }

    /// Returns `true` if the signal's version has advanced past `*seen`, updating `*seen`.
    pub fn poll_changed(&self, seen: &mut u64) -> bool {
        let cur = self.version();
        if cur != *seen {
            *seen = cur;
            true
        } else {
            false
        }
    }

    fn notify(&self) {
        self.inner.version.fetch_add(1, Ordering::Release);
        let waker = self
            .inner
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(w) = waker {
            w();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn shared_signal_bridges_threads_and_coalesces_equal_sets() {
        let sig = SharedSignal::new(10u32);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        sig.set_waker(move || {
            wakes_cb.fetch_add(1, Ordering::SeqCst);
        });

        let mut seen = sig.version();
        assert!(!sig.poll_changed(&mut seen));
        assert!(!sig.set_if_changed(10));
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert_eq!(sig.version(), 0);

        let bg = sig.clone();
        std::thread::spawn(move || {
            assert!(bg.set_if_changed(42));
            bg.update(|v| *v += 8);
        })
        .join()
        .unwrap();

        assert_eq!(sig.with(|v| *v * 2), 100);
        assert_eq!(sig.get(), 50);
        assert_eq!(sig.version(), 2);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        assert!(sig.poll_changed(&mut seen));
        assert_eq!(seen, 2);
        assert!(!sig.poll_changed(&mut seen));

        sig.clear_waker();
        sig.set(7);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }
}
