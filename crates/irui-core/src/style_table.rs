//! Deduplicating style table addressed by compact [`StyleId`]s, with live-set compaction.

use crate::core::FastMap;
use crate::geom::{Edges, Style, StyleId};
use alloc::vec;
use alloc::vec::Vec;

/// Precomputed style property flags stored in [`StyleTable`] for O(1) hot-path checks.
#[doc(hidden)]
pub mod style_flags {
    pub const HAS_VISUAL: u8 = 1 << 0;
    pub const HAS_CLIP: u8 = 1 << 1;
    pub const HAS_OPACITY: u8 = 1 << 2;
    pub const HAS_GROW: u8 = 1 << 3;
    pub const HAS_MARGIN: u8 = 1 << 4;
    pub const HAS_CLAMP: u8 = 1 << 5;
    pub const HAS_FIXED_SIZE: u8 = 1 << 6;
}

#[inline]
fn compute_style_flags(s: &Style) -> u8 {
    let mut f = 0u8;
    if s.bg.is_some() || s.border.is_some() || s.shadow.is_some() {
        f |= style_flags::HAS_VISUAL;
    }
    if s.clip {
        f |= style_flags::HAS_CLIP;
    }
    if s.opacity < 1.0 {
        f |= style_flags::HAS_OPACITY;
    }
    if s.grow > 0.0 {
        f |= style_flags::HAS_GROW;
    }
    if s.margin != Edges::ZERO {
        f |= style_flags::HAS_MARGIN;
    }
    if s.min_width.is_some()
        || s.max_width.is_some()
        || s.min_height.is_some()
        || s.max_height.is_some()
    {
        f |= style_flags::HAS_CLAMP;
    }
    if s.width.is_some() && s.height.is_some() {
        f |= style_flags::HAS_FIXED_SIZE;
    }
    f
}

/// Deduplicating table of [`Style`] values addressed by compact [`StyleId`]s.
///
/// Slot `0` ([`StyleId::DEFAULT`]) is always [`Style::default()`]. Every
/// distinct style is hashed once on insertion so per-frame node hashing reads
/// a precomputed `u64` in O(1) without touching the style fields.
#[derive(Debug, Clone)]
pub struct StyleTable {
    styles: Vec<Style>,
    hashes: Vec<u64>,
    flags: Vec<u8>,
    recent: [(u64, u32); 8],
    by_hash: FastMap<u64, u32>,
    /// Styles whose hash another style already holds in `by_hash`.
    collided: Vec<u32>,
}

/// Equality for two styles whose hashes already match. NaN never equals
/// itself, and would otherwise add a new entry every frame.
#[allow(clippy::eq_op)]
fn same_style(a: &Style, b: &Style) -> bool {
    a == b || (b != b && a.without_nan() == b.without_nan())
}

impl Default for StyleTable {
    fn default() -> Self {
        Self::new()
    }
}

impl StyleTable {
    /// Creates a table pre-populated with [`StyleId::DEFAULT`].
    pub fn new() -> Self {
        let def = Style::default();
        let h = def.hash();
        let f = compute_style_flags(&def);
        let mut by_hash = FastMap::default();
        by_hash.insert(h, 0);
        let mut recent = [(0u64, u32::MAX); 8];
        recent[(h as usize) & 7] = (h, 0);
        Self {
            styles: vec![def],
            hashes: vec![h],
            flags: vec![f],
            recent,
            by_hash,
            collided: Vec::new(),
        }
    }

    /// Interns `style`, returning a compact [`StyleId`]. Equal styles reuse the
    /// same handle, including ones that hold NaN.
    #[inline]
    #[allow(clippy::eq_op)]
    pub fn intern(&mut self, style: Style) -> StyleId {
        let h = if style != style {
            style.without_nan().hash() ^ 0x9e37_79b9_7f4a_7c15
        } else {
            style.hash()
        };
        let slot = (h as usize) & 7;
        let (rh, ridx) = self.recent[slot];
        if rh == h && ridx != u32::MAX && same_style(&self.styles[ridx as usize], &style) {
            return StyleId(ridx);
        }
        if let Some(&idx) = self.by_hash.get(&h) {
            let found = if same_style(&self.styles[idx as usize], &style) {
                Some(idx)
            } else {
                self.collided
                    .iter()
                    .copied()
                    .find(|&i| same_style(&self.styles[i as usize], &style))
            };
            if let Some(idx) = found {
                self.recent[slot] = (h, idx);
                return StyleId(idx);
            }
            self.collided.push(self.styles.len() as u32);
        }
        let idx = self.styles.len() as u32;
        let f = compute_style_flags(&style);
        self.styles.push(style);
        self.hashes.push(h);
        self.flags.push(f);
        self.by_hash.entry(h).or_insert(idx);
        self.recent[slot] = (h, idx);
        StyleId(idx)
    }

    /// Rebuilds the table keeping only [`StyleId::DEFAULT`] and entries marked
    /// `true` in `live`, freeing dead style slots and hash buckets. Returns a
    /// map `old_id -> new_id` (`u32::MAX` = dead).
    #[doc(hidden)]
    pub fn compact_with_remap(&mut self, live: &[bool]) -> Vec<u32> {
        let len = self.styles.len();
        let mut live_count = 1usize;
        for &is_live in live.iter().skip(1).take(len.saturating_sub(1)) {
            if is_live {
                live_count += 1;
            }
        }
        // Free old lookup structures before allocating compacted tables.
        self.by_hash = FastMap::default();
        self.collided = Vec::new();
        let mut styles = Vec::with_capacity(live_count);
        let mut hashes = Vec::with_capacity(live_count);
        let mut flags = Vec::with_capacity(live_count);
        #[cfg(feature = "std")]
        let mut by_hash =
            FastMap::with_capacity_and_hasher(live_count, crate::core::BuildFastHasher);
        #[cfg(not(feature = "std"))]
        let mut by_hash = FastMap::default();
        let mut collided = Vec::new();
        let mut remap = vec![u32::MAX; len];

        let old_styles = core::mem::take(&mut self.styles);
        let old_hashes = core::mem::take(&mut self.hashes);
        let old_flags = core::mem::take(&mut self.flags);

        for (i, ((style, h), f)) in old_styles
            .into_iter()
            .zip(old_hashes)
            .zip(old_flags)
            .enumerate()
        {
            if i != 0 && !live.get(i).copied().unwrap_or(false) {
                continue;
            }
            let new_id = styles.len() as u32;
            remap[i] = new_id;
            let mut inserted = false;
            by_hash.entry(h).or_insert_with(|| {
                inserted = true;
                new_id
            });
            if !inserted {
                collided.push(new_id);
            }
            styles.push(style);
            hashes.push(h);
            flags.push(f);
        }
        let mut recent = [(0u64, u32::MAX); 8];
        recent[(hashes[0] as usize) & 7] = (hashes[0], 0);
        *self = Self {
            styles,
            hashes,
            flags,
            recent,
            by_hash,
            collided,
        };
        remap
    }

    /// Resolves `id` to its [`Style`]. Falls back to [`StyleId::DEFAULT`] if out of bounds.
    #[inline(always)]
    pub fn get(&self, id: StyleId) -> &Style {
        self.styles.get(id.0 as usize).unwrap_or(&self.styles[0])
    }

    /// Returns the precomputed [`Style::hash`] for `id` in O(1).
    #[inline(always)]
    pub fn hash_of(&self, id: StyleId) -> u64 {
        self.hashes
            .get(id.0 as usize)
            .copied()
            .unwrap_or(self.hashes[0])
    }

    /// Returns the precomputed [`style_flags`] bitmask for `id` in O(1).
    #[doc(hidden)]
    #[inline(always)]
    pub fn flags_of(&self, id: StyleId) -> u8 {
        self.flags
            .get(id.0 as usize)
            .copied()
            .unwrap_or(self.flags[0])
    }

    /// Number of unique styles currently interned (at least 1 for [`StyleId::DEFAULT`]).
    #[inline]
    pub fn len(&self) -> usize {
        self.styles.len()
    }

    /// Returns `true` only if the table has no styles (never true after construction).
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.styles.is_empty()
    }

    /// Resets the table back to just [`StyleId::DEFAULT`], keeping allocated capacity.
    pub fn clear(&mut self) {
        self.styles.truncate(1);
        self.hashes.truncate(1);
        self.flags.truncate(1);
        self.collided.clear();
        self.by_hash.clear();
        self.by_hash.insert(self.hashes[0], 0);
        self.recent = [(0u64, u32::MAX); 8];
        self.recent[(self.hashes[0] as usize) & 7] = (self.hashes[0], 0);
    }

    /// Shrinks excess backing storage when capacity exceeds live length.
    #[doc(hidden)]
    pub fn shrink_excess(&mut self) {
        if self.styles.capacity() > self.styles.len() + 2 {
            self.styles.shrink_to_fit();
        }
        if self.hashes.capacity() > self.hashes.len() + 8 {
            self.hashes.shrink_to_fit();
        }
        if self.flags.capacity() > self.flags.len() + 8 {
            self.flags.shrink_to_fit();
        }
    }
}
