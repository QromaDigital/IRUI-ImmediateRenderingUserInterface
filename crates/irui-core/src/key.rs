//! Typed identity keys for widgets, list rows, and scoped state (`no_std`).
//!
//! Wraps a deterministic FNV-1a `u64` hash so callers can derive hierarchical
//! keys (`WidgetKey::from("sidebar").child(row_idx)`) without manual seed
//! constants.

use crate::core::{fnv1a, mix_u64};

/// Deterministic, typed identity key for widgets and stateful entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WidgetKey(pub u64);

impl WidgetKey {
    /// Base seed used for root keys.
    const ROOT_SEED: u64 = 0xcbf2_9ce4_8422_2325;

    /// Construct a key from a raw `u64`.
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Return the underlying `u64` value.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Derive a child key scoped under `self`.
    pub fn child(self, sub: impl Into<Self>) -> Self {
        Self(mix_u64(self.0, sub.into().0))
    }
}

impl From<u64> for WidgetKey {
    fn from(v: u64) -> Self {
        Self(mix_u64(Self::ROOT_SEED, v))
    }
}

impl From<usize> for WidgetKey {
    fn from(v: usize) -> Self {
        Self::from(v as u64)
    }
}

impl From<&str> for WidgetKey {
    fn from(s: &str) -> Self {
        Self(fnv1a(Self::ROOT_SEED, s.as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widget_key_is_deterministic_and_scoped() {
        let a = WidgetKey::from("list").child(1usize);
        let b = WidgetKey::from("list").child(1usize);
        let c = WidgetKey::from("list").child(2usize);
        let d = WidgetKey::from("other").child(1usize);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_eq!(WidgetKey::from_raw(42).get(), 42);
    }
}
