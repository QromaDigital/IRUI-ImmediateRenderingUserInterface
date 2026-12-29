//! Fixed-capacity overwriting ring buffer (`no_std + alloc`).
//!
//! Handy for bounded event streams, frame-timing windows, and log tails where
//! dropping the oldest entry is preferable to unbounded allocation.

use alloc::collections::VecDeque;

/// Bounded FIFO buffer that drops the oldest item when full.
#[derive(Debug, Clone)]
pub struct RingBuffer<T> {
    buf: VecDeque<T>,
    capacity: usize,
    dropped: u64,
}

impl<T> RingBuffer<T> {
    /// Create a ring buffer holding at most `capacity` items (minimum 1).
    pub fn with_capacity(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            buf: VecDeque::with_capacity(cap),
            capacity: cap,
            dropped: 0,
        }
    }

    /// Maximum number of items retained before overwriting the oldest.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of items currently buffered.
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// True when the buffer holds no items.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// True when `len() == capacity()`.
    pub fn is_full(&self) -> bool {
        self.buf.len() == self.capacity
    }

    /// Total number of items evicted due to capacity limits.
    pub fn dropped_count(&self) -> u64 {
        self.dropped
    }

    /// Push `item`, evicting and returning the oldest item if full.
    pub fn push(&mut self, item: T) -> Option<T> {
        let evicted = if self.buf.len() == self.capacity {
            self.dropped = self.dropped.saturating_add(1);
            self.buf.pop_front()
        } else {
            None
        };
        self.buf.push_back(item);
        evicted
    }

    /// Remove and return the oldest item.
    pub fn pop(&mut self) -> Option<T> {
        self.buf.pop_front()
    }

    /// Iterate from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.buf.iter()
    }

    /// Remove all buffered items without resetting [`Self::dropped_count`].
    pub fn clear(&mut self) {
        self.buf.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn ring_buffer_overwrites_oldest_and_counts_drops() {
        let mut r = RingBuffer::with_capacity(3);
        assert!(r.is_empty() && !r.is_full());
        assert_eq!(r.push(1), None);
        assert_eq!(r.push(2), None);
        assert_eq!(r.push(3), None);
        assert!(r.is_full());
        assert_eq!(r.push(4), Some(1));
        assert_eq!(r.dropped_count(), 1);
        assert_eq!(r.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(r.pop(), Some(2));
        assert_eq!(r.len(), 2);
        r.clear();
        assert!(r.is_empty());
        assert_eq!(r.dropped_count(), 1);
    }
}
