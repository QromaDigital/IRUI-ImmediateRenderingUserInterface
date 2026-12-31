//! Configurable undo-history retention for temporarily hidden text fields
//! (`A13`). Pure `no_std`, zero dependencies.
//!
//! IRUI's default behaviour drops an `EditState` as soon as its field is
//! hidden (preserving the existing `edit_state_is_dropped_with_the_field`
//! contract). Callers that want undo history to survive tab switches or
//! transient hides can opt in to [`EditHistoryRetention::KeepFrames`] or
//! [`EditHistoryRetention::KeepAlways`] via [`HiddenEditCache`].

use alloc::collections::BTreeMap;

use crate::core::NodeId;

/// Retention policy controlling how long hidden text-field state is preserved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditHistoryRetention {
    /// Drop immediately when the field is absent for one frame (legacy default).
    #[default]
    DropImmediately,
    /// Preserve state for up to `n` consecutive hidden frames before evicting.
    KeepFrames(u32),
    /// Preserve state indefinitely until explicitly removed or cleared.
    KeepAlways,
}

#[derive(Clone, Debug)]
struct CachedEntry<T> {
    state: T,
    hidden_frames: u32,
}

/// Bounded map retaining hidden field edit state according to an
/// [`EditHistoryRetention`] policy.
#[derive(Clone, Debug)]
pub struct HiddenEditCache<T> {
    policy: EditHistoryRetention,
    entries: BTreeMap<NodeId, CachedEntry<T>>,
}

impl<T> Default for HiddenEditCache<T> {
    fn default() -> Self {
        Self::new(EditHistoryRetention::DropImmediately)
    }
}

impl<T> HiddenEditCache<T> {
    /// Take a field's state while its widget processes this frame's input.
    pub fn remove(&mut self, id: &NodeId) -> Option<T> {
        self.entries.remove(id).map(|entry| entry.state)
    }

    /// Return processed state to the cache and mark the field visible.
    pub fn insert(&mut self, id: NodeId, state: T) {
        self.entries.insert(
            id,
            CachedEntry {
                state,
                hidden_frames: 0,
            },
        );
    }

    /// Create a cache governed by `policy`.
    pub const fn new(policy: EditHistoryRetention) -> Self {
        Self {
            policy,
            entries: BTreeMap::new(),
        }
    }

    /// Return the active retention policy.
    pub const fn policy(&self) -> EditHistoryRetention {
        self.policy
    }

    /// Update the retention policy (immediately prunes if set to `DropImmediately`).
    pub fn set_policy(&mut self, policy: EditHistoryRetention) {
        self.policy = policy;
        if policy == EditHistoryRetention::DropImmediately {
            self.entries.retain(|_, e| e.hidden_frames == 0);
        }
    }

    /// Mark `id` as visible this frame and obtain a mutable reference to its
    /// state, inserting `init()` when absent.
    pub fn touch(&mut self, id: NodeId, init: impl FnOnce() -> T) -> &mut T {
        let entry = self.entries.entry(id).or_insert_with(|| CachedEntry {
            state: init(),
            hidden_frames: 0,
        });
        entry.hidden_frames = 0;
        &mut entry.state
    }

    /// End-of-frame sweep: increments `hidden_frames` for every field not in
    /// `visible` and evicts entries that exceed the configured retention policy.
    pub fn sweep(&mut self, visible: &[NodeId]) {
        let policy = self.policy;
        self.entries.retain(|id, entry| {
            if visible.contains(id) {
                entry.hidden_frames = 0;
                return true;
            }
            entry.hidden_frames = entry.hidden_frames.saturating_add(1);
            match policy {
                EditHistoryRetention::DropImmediately => false,
                EditHistoryRetention::KeepFrames(limit) => entry.hidden_frames <= limit,
                EditHistoryRetention::KeepAlways => true,
            }
        });
    }

    /// Number of retained entries (visible + hidden within TTL).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Clear all cached entries immediately.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_policies_preserve_or_evict_hidden_edit_state() {
        // Default DropImmediately matches legacy contract.
        let mut drop_cache = HiddenEditCache::new(EditHistoryRetention::DropImmediately);
        *drop_cache.touch(1, || 10u32) = 42;
        drop_cache.sweep(&[]);
        assert!(drop_cache.is_empty());

        // KeepFrames(2) keeps state across 1-2 hidden frames and evicts on frame 3.
        let mut ttl_cache = HiddenEditCache::new(EditHistoryRetention::KeepFrames(2));
        *ttl_cache.touch(1, || 0u32) = 99;
        ttl_cache.sweep(&[]); // hidden 1
        assert_eq!(ttl_cache.len(), 1);
        ttl_cache.sweep(&[]); // hidden 2
        assert_eq!(ttl_cache.len(), 1);
        assert_eq!(*ttl_cache.touch(1, || 0), 99);
        ttl_cache.sweep(&[1]); // visible again -> resets counter
        ttl_cache.sweep(&[]); // hidden 1
        ttl_cache.sweep(&[]); // hidden 2
        ttl_cache.sweep(&[]); // hidden 3 -> evicted
        assert!(ttl_cache.is_empty());

        // KeepAlways never evicts on sweep.
        let mut keep = HiddenEditCache::new(EditHistoryRetention::KeepAlways);
        *keep.touch(7, || 1u32) = 55;
        for _ in 0..10 {
            keep.sweep(&[]);
        }
        assert_eq!(keep.len(), 1);
        assert_eq!(*keep.touch(7, || 0), 55);
    }
}
