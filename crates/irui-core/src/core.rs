//! Geometry, colour, style, arena, string interning, reactive signals, text metrics.
//!
//! The optimisation story lives here: everything per-frame is arena-allocated or
//! interned, signals carry versions so views can be skipped entirely, and text
//! measurement is cached by (interned string, font size).

use alloc::borrow::{Cow, ToOwned};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
#[cfg(feature = "std")]
use core::cell::Cell;
use core::cell::{Ref, RefCell};
use core::hash::{BuildHasher, Hasher};

pub use crate::geom::*;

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
            styles: alloc::vec![def],
            hashes: alloc::vec![h],
            flags: alloc::vec![f],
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
}

/// FxHash-style hasher: std SipHash is needlessly slow for our integer-keyed
/// per-frame maps (node ids, layout keys). Not DoS-resistant; internal only.
#[derive(Default)]
pub struct FastHasher {
    hash: u64,
}
impl FastHasher {
    #[inline(always)]
    fn add(&mut self, w: u64) {
        self.hash = (self.hash.rotate_left(5) ^ w).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}
macro_rules! write_ints {
    ($($fn:ident: $ty:ty),* $(,)?) => { $(fn $fn(&mut self, n: $ty) { self.add(n as u64); })* };
}
impl Hasher for FastHasher {
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.hash
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &c in chunks {
            self.add(u64::from_le_bytes(c));
        }
        if !rem.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rem.len()].copy_from_slice(rem);
            self.add(u64::from_le_bytes(buf));
        }
    }
    write_ints!(write_u8: u8, write_u16: u16, write_u32: u32, write_u64: u64, write_usize: usize, write_i32: i32, write_i64: i64);
}
/// Builds [`FastHasher`]s for [`FastMap`].
#[derive(Default, Clone)]
pub struct BuildFastHasher;
impl BuildHasher for BuildFastHasher {
    type Hasher = FastHasher;
    fn build_hasher(&self) -> FastHasher {
        FastHasher::default()
    }
}
/// Integer-keyed map for hot paths. std builds: FxHash-style HashMap.
/// no_std builds: BTreeMap (`alloc::collections::HashMap` is behind an
/// unstable path on this toolchain) — same API surface we use, sorted
/// iteration order; std behaviour is unchanged.
#[cfg(feature = "std")]
pub type FastMap<K, V> = std::collections::HashMap<K, V, BuildFastHasher>;
/// Integer-keyed map for hot paths (no_std build: a `BTreeMap`).
#[cfg(not(feature = "std"))]
pub type FastMap<K, V> = alloc::collections::BTreeMap<K, V>;

/// Generational handle into an `Arena` (slotmap-style): stale handles
/// (slot reused since issue) resolve to `None` instead of the wrong value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GenHandle {
    /// Slot index.
    pub idx: u32,
    /// Arena generation the handle was issued in.
    pub gen: u32,
}

/// Contiguous bump arena with generation counter. `reset()` keeps capacity and
/// runs in O(1) for non-Drop types: steady-state frames allocate nothing and
/// keep sequential memory locality.
pub struct Arena<T> {
    slots: Vec<T>,
    generation: u32,
}
impl<T> Default for Arena<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            generation: 0,
        }
    }
}
impl<T> Arena<T> {
    /// A handle to slot `i` in the current generation, or `None` if out of range.
    #[inline]
    pub fn handle(&self, i: usize) -> Option<GenHandle> {
        (i < self.slots.len()).then_some(GenHandle {
            idx: i as u32,
            gen: self.generation,
        })
    }
    /// The value behind `h`, or `None` if the arena was reset since `h` was issued.
    #[inline]
    pub fn get_gen(&self, h: GenHandle) -> Option<&T> {
        (h.gen == self.generation)
            .then(|| self.slots.get(h.idx as usize))
            .flatten()
    }
    /// The value in slot `i`. Panics if out of range.
    #[inline(always)]
    pub fn get(&self, i: usize) -> &T {
        &self.slots[i]
    }
    /// Every live value, by slot.
    #[inline(always)]
    pub fn as_slice(&self) -> &[T] {
        &self.slots
    }
    pub(crate) fn into_vec(self) -> Vec<T> {
        self.slots
    }
    /// Number of live values.
    #[inline]
    pub fn alive(&self) -> usize {
        self.slots.len()
    }
    /// Live values with their slot indices.
    #[inline]
    pub fn iter_alive(&self) -> impl Iterator<Item = (usize, &T)> {
        self.slots.iter().enumerate()
    }
    /// Slots the arena can hold before reallocating.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.slots.capacity()
    }
    /// Makes room for at least `additional` more values without reallocating.
    pub fn reserve(&mut self, additional: usize) {
        self.slots.reserve(additional);
    }
    /// Stores `v` and returns its slot index.
    #[inline]
    pub fn alloc(&mut self, v: T) -> usize {
        let i = self.slots.len();
        self.slots.push(v);
        i
    }
    /// Mutable access through a handle; `None` if the handle is stale.
    #[inline]
    pub fn get_gen_mut(&mut self, h: GenHandle) -> Option<&mut T> {
        (h.gen == self.generation)
            .then(|| self.slots.get_mut(h.idx as usize))
            .flatten()
    }
    /// Mutable access to slot `i`. Panics if out of range.
    #[inline(always)]
    pub fn get_mut(&mut self, i: usize) -> &mut T {
        &mut self.slots[i]
    }
    /// Every live value, mutably.
    #[inline(always)]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        &mut self.slots
    }
    /// Drops every value and starts a new generation, keeping the capacity. Old handles stop resolving.
    #[inline]
    pub fn reset(&mut self) {
        self.slots.clear();
        self.generation = self.generation.wrapping_add(1);
    }
}

/// Handle to a string stored in an [`Interner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct InternId(pub u32);

#[inline(always)]
fn hash_str(s: &str) -> u64 {
    let b = s.as_bytes();
    let len = b.len();
    if len <= 8 {
        let mut buf = [0u8; 8];
        buf[..len].copy_from_slice(b);
        let w = u64::from_le_bytes(buf);
        let h = w.wrapping_mul(0x517c_c1b7_2722_0a95);
        return (h.rotate_left(5) ^ len as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    let mut h = FastHasher::default();
    h.write(b);
    h.write_usize(len);
    h.finish()
}

#[derive(Clone, Copy)]
struct InternEntry {
    hash: u64,
    start: u32,
    end: u32,
    next_pred: u32,
}

/// Flat-buffer string interner with open-addressing hash table and sequential/
/// transition hit predictors: zero per-string heap allocations, O(1) empty-string
/// fast path, and zero-hash hits when views emit strings in stable order.
pub struct Interner {
    buf: String,
    entries: Vec<InternEntry>,
    /// Power-of-2 open-addressing table storing `id + 1` (0 = empty).
    table: Vec<u32>,
    /// Last returned id for transition prediction (`entries[last_hit].next_pred`).
    last_hit: u32,
    /// Last monotonically advancing id for sequential unique string prediction.
    last_seq: u32,
}
impl Default for Interner {
    fn default() -> Self {
        Self {
            buf: String::new(),
            entries: Vec::new(),
            table: vec![0; 64],
            last_hit: 0,
            last_seq: 0,
        }
    }
}
impl Interner {
    /// Bytes of interned text held. Every distinct string ever interned
    /// stays until the owner rebuilds the interner.
    pub fn byte_len(&self) -> usize {
        self.buf.len()
    }
    /// An empty interner.
    pub fn new() -> Self {
        let mut s = Self::default();
        s.get_or_intern("");
        s
    }
    #[inline(always)]
    fn eq_entry(&self, e: InternEntry, sb: &[u8]) -> bool {
        (e.end - e.start) as usize == sb.len()
            && &self.buf.as_bytes()[e.start as usize..e.end as usize] == sb
    }
    #[inline]
    fn probe(&self, sb: &[u8], h: u64) -> Result<u32, usize> {
        let mask = self.table.len() - 1;
        let mut slot = (h as usize) & mask;
        loop {
            let entry = self.table[slot];
            if entry == 0 {
                return Err(slot);
            }
            let id = (entry - 1) as usize;
            let e = self.entries[id];
            if e.hash == h && self.eq_entry(e, sb) {
                return Ok(id as u32);
            }
            slot = (slot + 1) & mask;
        }
    }
    #[inline]
    fn rehash(&mut self) {
        let cap = (self.table.len() * 2).max(64);
        let (mask, mut tbl) = (cap - 1, vec![0u32; cap]);
        for (id, e) in self.entries.iter().enumerate() {
            let mut slot = (e.hash as usize) & mask;
            while tbl[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            tbl[slot] = id as u32 + 1;
        }
        self.table = tbl;
    }
    /// Find an existing string without changing insertion or prediction state.
    pub fn lookup(&self, text: &str) -> Option<InternId> {
        self.probe(text.as_bytes(), hash_str(text))
            .ok()
            .map(InternId)
    }

    /// The ID for `s`, storing it first if it is new.
    #[inline]
    pub fn get_or_intern(&mut self, s: &str) -> InternId {
        if s.is_empty() && self.entries.first().is_some_and(|e| e.start == e.end) {
            return InternId(0);
        }
        let sb = s.as_bytes();
        let prev = self.last_hit as usize;
        if prev < self.entries.len() {
            let pred = self.entries[prev].next_pred as usize;
            if pred < self.entries.len() && self.eq_entry(self.entries[pred], sb) {
                self.last_hit = pred as u32;
                return InternId(pred as u32);
            }
        }
        let seq_next = self.last_seq as usize + 1;
        if seq_next < self.entries.len() && self.eq_entry(self.entries[seq_next], sb) {
            let id = seq_next as u32;
            if prev < self.entries.len() {
                self.entries[prev].next_pred = id;
            }
            self.last_hit = id;
            self.last_seq = id;
            return InternId(id);
        }
        let h = hash_str(s);
        let slot = match self.probe(sb, h) {
            Ok(id) => {
                if prev < self.entries.len() {
                    self.entries[prev].next_pred = id;
                }
                self.last_hit = id;
                if id != 0 && (id > self.last_seq || id + 8 < self.last_seq) {
                    self.last_seq = id;
                }
                return InternId(id);
            }
            Err(slot) => slot,
        };
        let (id, start) = (self.entries.len() as u32, self.buf.len() as u32);
        self.buf.push_str(s);
        self.entries.push(InternEntry {
            hash: h,
            start,
            end: self.buf.len() as u32,
            next_pred: id.saturating_add(1),
        });
        if prev < self.entries.len() {
            self.entries[prev].next_pred = id;
        }
        if self.entries.len() * 2 >= self.table.len() {
            self.rehash();
        } else {
            self.table[slot] = id + 1;
        }
        self.last_hit = id;
        self.last_seq = id;
        InternId(id)
    }
    /// The string for `id`. Panics if `id` came from another interner.
    #[inline(always)]
    pub fn resolve(&self, id: InternId) -> &str {
        let e = self.entries[id.0 as usize];
        &self.buf[e.start as usize..e.end as usize]
    }
    /// The ID for `s` if it has been interned.
    #[inline]
    pub fn find(&self, s: &str) -> Option<InternId> {
        if s.is_empty() && self.entries.first().is_some_and(|e| e.start == e.end) {
            return Some(InternId(0));
        }
        self.probe(s.as_bytes(), hash_str(s)).ok().map(InternId)
    }
    /// The ID `s` has, or would get if interned next.
    #[inline]
    pub fn peek_id(&self, s: &str) -> InternId {
        self.find(s).unwrap_or(InternId(self.entries.len() as u32))
    }
    /// Number of interned strings.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// Whether nothing has been interned.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// One shaped character.
#[derive(Debug, Clone)]
pub struct Glyph {
    /// The character.
    pub ch: char,
    /// Horizontal advance in pixels.
    pub advance: f32,
}
/// Text after shaping: glyphs plus the overall size.
#[derive(Debug, Clone)]
pub struct ShapedText {
    /// Glyphs in logical order.
    pub glyphs: Vec<Glyph>,
    /// Width of the widest line by the total line height.
    pub size: Size,
}

/// Width model until a real font backend (cosmic-text / DirectWrite) is plugged
/// in through `TextSystem`. Monospace-ish: 0.6em ASCII, 1.0em wide CJK.
pub fn char_advance(ch: char, font_size: f32) -> f32 {
    font_size * if (ch as u32) >= 0x1100 { 1.0 } else { 0.6 }
}

#[derive(Clone, Copy, PartialEq)]
enum BidiClass {
    L,
    R,
    AL,
    EN,
    AN,
    N,
}

#[inline]
fn rtl_class(ch: char) -> Option<BidiClass> {
    Some(match ch as u32 {
        0x0660..=0x0669 | 0x06F0..=0x06F9 => BidiClass::AN,
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => BidiClass::R,
        0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFD | 0xFE70..=0xFEFF => {
            BidiClass::AL
        }
        _ => return None,
    })
}

fn maybe_rtl(text: &str) -> bool {
    let (chunks, tail) = text.as_bytes().as_chunks::<32>();
    let has = |b: &[u8]| b.iter().any(|&x| matches!(x, 0xD6..=0xDD | 0xE0 | 0xEF));
    chunks.iter().any(|c| !c.is_ascii() && has(c)) || has(tail)
}

/// Reorder `text` from logical to visual order for per-character glyph
/// drawing. Implements the implicit-level core of the Unicode bidi
/// algorithm (rules W/N/I/L1 simplified): paragraph direction from the
/// first strong character, neutral runs resolved by their neighbours,
/// levels assigned, then level-by-level run reversal. No explicit
/// embedding/override controls and no bracket mirroring — those need the
/// shaped glyph-run interface. Pure-LTR text (the common case)
/// returns the input unallocated.
#[inline]
pub fn visual_order(text: &str) -> Cow<'_, str> {
    let Some(indices) = visual_order_indices(text) else {
        return Cow::Borrowed(text);
    };
    let chars: Vec<char> = text.chars().collect();
    Cow::Owned(indices.into_iter().map(|i| chars[i]).collect())
}

/// Logical character indices in visual order, or `None` for unchanged LTR text.
#[doc(hidden)]
pub fn visual_order_indices(text: &str) -> Option<Vec<usize>> {
    if text.is_ascii() || !maybe_rtl(text) || !text.chars().any(|c| rtl_class(c).is_some()) {
        return None;
    }
    let cls: Vec<BidiClass> = text
        .chars()
        .map(|ch| {
            rtl_class(ch).unwrap_or(match ch {
                '0'..='9' => BidiClass::EN,
                _ if ch.is_alphabetic() => BidiClass::L,
                _ => BidiClass::N,
            })
        })
        .collect();
    let para: u8 = cls
        .iter()
        .find_map(|&c| match c {
            BidiClass::L => Some(0),
            BidiClass::R | BidiClass::AL => Some(1),
            _ => None,
        })
        .unwrap_or(0);
    let para_r = para == 1;
    let types: Vec<bool> = cls
        .iter()
        .filter_map(|&c| match c {
            BidiClass::L => Some(false),
            BidiClass::N => None,
            _ => Some(true),
        })
        .collect();
    let (mut res, mut ti, mut i) = (Vec::with_capacity(cls.len()), 0, 0);
    while i < cls.len() {
        if cls[i] != BidiClass::N {
            res.push(types[ti]);
            ti += 1;
            i += 1;
        } else {
            let s = i;
            while i < cls.len() && cls[i] == BidiClass::N {
                i += 1;
            }
            let before = if s == 0 { para_r } else { res[s - 1] };
            let after = types.get(ti).copied().unwrap_or(para_r);
            res.extend(core::iter::repeat_n(
                if before == after { before } else { para_r },
                i - s,
            ));
        }
    }
    let lvls: Vec<u8> = cls
        .iter()
        .zip(&res)
        .map(|(&c, &r)| match c {
            BidiClass::EN | BidiClass::AN => 2,
            BidiClass::R | BidiClass::AL => 1,
            _ if r => 1,
            _ => para * 2,
        })
        .collect();
    let mut ord: Vec<usize> = (0..cls.len()).collect();
    if let Some(low) = lvls.iter().copied().filter(|l| l % 2 == 1).min() {
        for lvl in (low..=lvls.iter().copied().max().unwrap_or(0)).rev() {
            let mut s = 0;
            while s < ord.len() {
                if lvls[ord[s]] < lvl {
                    s += 1;
                    continue;
                }
                let mut e = s + 1;
                while e < ord.len() && lvls[ord[e]] >= lvl {
                    e += 1;
                }
                ord[s..e].reverse();
                s = e;
            }
        }
    }
    Some(ord)
}

/// Zero-allocation size measurement for the built-in advance model.
#[inline]
pub fn measure_text_size(text: &str, font_size: f32) -> Size {
    let (mut w, mut lines) = (0.0f32, 0usize);
    if text.is_ascii() {
        let mut max_len = 0usize;
        for line in text.split('\n') {
            max_len = max_len.max(line.len());
            lines += 1;
        }
        w = max_len as f32 * (font_size * 0.6);
    } else {
        for line in text.split('\n') {
            w = w.max(line.chars().map(|c| char_advance(c, font_size)).sum());
            lines += 1;
        }
    }
    Size::new(w, font_size * 1.25 * lines as f32)
}

/// Shapes `text` with the built-in width model (no font backend), splitting lines at newlines.
pub fn shape_text(text: &str, font_size: f32) -> ShapedText {
    let mut glyphs = Vec::with_capacity(text.len());
    let (mut w, mut lines) = (0.0f32, 0usize);
    for line in text.split('\n') {
        let mut lw = 0.0;
        for ch in line.chars() {
            let advance = char_advance(ch, font_size);
            glyphs.push(Glyph { ch, advance });
            lw += advance;
        }
        w = w.max(lw);
        lines += 1;
    }
    ShapedText {
        glyphs,
        size: Size::new(w, font_size * 1.25 * lines as f32),
    }
}

/// Greedy word-wrap: split `text` into lines fitting `max_w` measured by
/// `measure` (width of a candidate line). Words longer than a line are
/// broken by characters. `max_w <= 0` means no wrapping.
pub fn wrap_lines<F: Fn(&str) -> f32>(text: &str, max_w: f32, measure: F) -> Vec<String> {
    if max_w <= 0.0 || text.is_empty() {
        return vec![text.to_owned()];
    }
    let mut lines = Vec::new();
    for para in text.split('\n') {
        if para.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut cur = String::new();
        for word in para.split(' ') {
            let prefix = cur.len();
            if prefix != 0 {
                cur.push(' ');
            }
            cur.push_str(word);
            let w = measure(&cur);
            if w <= max_w || prefix == 0 {
                if w > max_w && prefix == 0 {
                    cur.clear();
                    for ch in word.chars() {
                        let end = cur.len();
                        cur.push(ch);
                        if !(measure(&cur) <= max_w || end == 0) {
                            cur.truncate(end);
                            lines.push(cur);
                            cur = ch.to_string();
                        }
                    }
                }
            } else {
                cur.truncate(prefix);
                if cur.capacity() > prefix.saturating_mul(2).saturating_add(32) {
                    cur.shrink_to_fit();
                }
                lines.push(core::mem::replace(&mut cur, word.to_owned()));
            }
        }
        lines.push(cur);
    }
    lines
}

/// Pluggable text shaping/measuring backend (cosmic-text, HarfRust+Skrifa as
/// in CPUI, DirectWrite, ...). IRUI's built-in `DefaultTextSystem` uses the
/// monospace-ish advance model; swap this to change measurement without
/// touching layout. Note: one `TextCache` should serve one system.
pub trait TextSystem {
    /// Size of `text` at `font_size`, without wrapping (each newline starts a line).
    fn measure(&self, text: &str, font_size: f32) -> Size;
    /// Measure with word-wrapping at `max_w`. Default: greedy wrap over
    /// `measure`; backends with real line layout (cosmic-text) override.
    fn measure_wrapped(&self, text: &str, font_size: f32, max_w: f32) -> Size {
        if max_w <= 0.0 {
            return self.measure(text, font_size);
        }
        let lines = wrap_lines(text, max_w, |s| self.measure(s, font_size).w);
        let w = lines
            .iter()
            .map(|l| self.measure(l, font_size).w)
            .fold(0.0f32, f32::max);
        Size::new(w, font_size * 1.25 * lines.len().max(1) as f32)
    }
    /// Rasterize one glyph at `px` font size (coverage alpha, row-major).
    /// `None` falls back to the built-in bitmap font.
    fn glyph(&self, _ch: char, _px: f32) -> Option<GlyphImage> {
        None
    }
    #[doc(hidden)]
    fn stable_glyphs(&self) -> bool {
        false
    }
    /// Whether this backend overrides [`for_each_shaped_glyph`](Self::for_each_shaped_glyph)
    /// with cached multi-glyph shaping runs (kerning, ligatures, font fallback).
    #[doc(hidden)]
    fn has_shaped_runs(&self) -> bool {
        false
    }
    /// Borrowed glyph iteration over `text` at `px`: avoids per-glyph mutex locks
    /// and `Vec<u8>` clones in backends that cache coverage bitmaps.
    #[doc(hidden)]
    fn for_each_glyph(&self, text: &str, px: f32, f: &mut dyn FnMut(char, Option<GlyphRef<'_>>)) {
        for ch in text.chars() {
            if let Some(g) = self.glyph(ch, px) {
                f(
                    ch,
                    Some(GlyphRef {
                        width: g.width,
                        height: g.height,
                        left: g.left,
                        top: g.top,
                        advance: g.advance,
                        alpha: &g.alpha,
                    }),
                );
            } else {
                f(ch, None);
            }
        }
    }
    /// Shaped glyph-run iteration over `text` at `px`: yields
    /// `(pen_x, baseline_y_offset, cache_key, glyph_mask, fallback_char)` in
    /// visual order. Shaping backends (like `CosmicTextSystem`) override this
    /// to emit full HarfBuzz-shaped runs with kerning, ligatures, and font
    /// fallback; the default delegates to [`for_each_glyph`](Self::for_each_glyph).
    #[doc(hidden)]
    #[allow(clippy::type_complexity)]
    fn for_each_shaped_glyph(
        &self,
        text: &str,
        px: f32,
        f: &mut dyn FnMut(f32, f32, u64, Option<GlyphRef<'_>>, char),
    ) {
        let mut x = 0.0f32;
        let vis = if text.is_ascii() {
            Cow::Borrowed(text)
        } else {
            visual_order(text)
        };
        self.for_each_glyph(&vis, px, &mut |ch, g| {
            let key = ((ch as u64) << 32) | (px.to_bits() as u64);
            f(x, 0.0, key, g, ch);
            x += g.map_or_else(|| char_advance(ch, px), |m| m.advance);
        });
    }
    /// Key-only shaped glyph iteration over `text` at `px` without rasterizing:
    /// calls `f(pen_x, baseline_y_offset, cache_key, fallback_char)`. Returning
    /// `false` from `f` aborts early and returns `false` so callers (like a GPU
    /// glyph atlas on cache miss) can fall back to
    /// [`for_each_shaped_glyph`](Self::for_each_shaped_glyph). Default returns
    /// `false`.
    #[doc(hidden)]
    fn for_each_shaped_glyph_keys(
        &self,
        _text: &str,
        _px: f32,
        _f: &mut dyn FnMut(f32, f32, u64, char) -> bool,
    ) -> bool {
        false
    }
    /// Whether this backend selects real bold/italic font faces and can yield
    /// full-color RGBA8 glyphs (e.g. color emoji) via
    /// [`for_each_shaped_glyph_styled`](Self::for_each_shaped_glyph_styled).
    /// When `false`, renderers fall back to synthetic bold/oblique transforms.
    #[doc(hidden)]
    fn has_styled_shaping(&self) -> bool {
        false
    }
    /// Styled shaped glyph iteration over `text` at `px` with explicit `bold`
    /// and `italic` attributes, yielding [`ShapedGlyph::Alpha`] masks or
    /// [`ShapedGlyph::Rgba`] full-color glyphs. Default delegates to
    /// [`for_each_shaped_glyph`](Self::for_each_shaped_glyph).
    #[doc(hidden)]
    #[allow(clippy::type_complexity)]
    fn for_each_shaped_glyph_styled(
        &self,
        text: &str,
        px: f32,
        _bold: bool,
        _italic: bool,
        f: &mut dyn FnMut(f32, f32, u64, Option<ShapedGlyph<'_>>, char),
    ) {
        self.for_each_shaped_glyph(text, px, &mut |x, y, key, g, ch| {
            f(x, y, key, g.map(ShapedGlyph::Alpha), ch);
        });
    }
    /// Key-only styled shaped glyph iteration without rasterizing. Default
    /// delegates to [`for_each_shaped_glyph_keys`](Self::for_each_shaped_glyph_keys).
    #[doc(hidden)]
    fn for_each_shaped_glyph_styled_keys(
        &self,
        text: &str,
        px: f32,
        _bold: bool,
        _italic: bool,
        f: &mut dyn FnMut(f32, f32, u64, char) -> bool,
    ) -> bool {
        self.for_each_shaped_glyph_keys(text, px, f)
    }
    /// Vector outline of one glyph at `px` size `(advance, commands)`,
    /// pixel space relative to the glyph origin, y down from the baseline.
    /// `None` = bitmap-only backend (vector-text devices like vello skip
    /// or fall back). Default: none.
    fn glyph_outline(&self, _ch: char, _px: f32) -> Option<(f32, Vec<OutlineCmd>)> {
        None
    }
}

/// OS clipboard seam (arboard implementation behind the `clipboard` feature).
pub trait Clipboard: Send {
    /// Current clipboard text, or `None` when empty, non-text or unavailable.
    fn get_text(&mut self) -> Option<String>;
    /// Replaces the clipboard text. Returns whether it worked.
    fn set_text(&mut self, text: &str) -> bool;
}

/// Native file-dialog seam (rfd implementation behind the `file-dialog`
/// feature). Calls block on the platform dialog: invoke from `update`/
/// event handling, never from `view`. `None` means cancelled/dismissed.
/// std-only: `PathBuf` has no `alloc` equivalent.
#[cfg(feature = "std")]
pub trait FileDialog: Send {
    /// Asks the user for an existing file.
    fn open_file(&self, title: &str) -> Option<std::path::PathBuf>;
    /// Asks the user where to save a file.
    fn save_file(&self, title: &str) -> Option<std::path::PathBuf>;
    /// Asks the user for a folder.
    fn open_folder(&self, title: &str) -> Option<std::path::PathBuf>;
}

/// One outline command of a glyph (backend-neutral path segment).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OutlineCmd {
    /// Starts a new contour at `(x, y)`.
    MoveTo(f32, f32),
    /// Straight line to `(x, y)`.
    LineTo(f32, f32),
    /// Quadratic curve: control point, then end point.
    QuadTo(f32, f32, f32, f32),
    /// Cubic curve: two control points, then end point.
    CubicTo(f32, f32, f32, f32, f32, f32),
    /// Closes the current contour.
    Close,
}

/// Borrowed view of a rasterized glyph for zero-allocation CPU rendering.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct GlyphRef<'a> {
    /// Bitmap width in pixels.
    pub width: u32,
    /// Bitmap height in pixels.
    pub height: u32,
    /// Horizontal offset from the glyph origin to the bitmap's left edge.
    pub left: i32,
    /// Pixels from the baseline up to the bitmap's top edge.
    pub top: i32,
    /// Horizontal advance to the next glyph.
    pub advance: f32,
    /// Coverage, one byte per pixel, row-major.
    pub alpha: &'a [u8],
}

/// Borrowed view of a rasterized glyph for shaped/styled rendering: either a
/// single-channel alpha mask (tinted by text color) or a straight-alpha RGBA8
/// color glyph (such as color emoji, rendered untinted).
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum ShapedGlyph<'a> {
    /// Coverage mask, one byte per pixel, row-major.
    Alpha(GlyphRef<'a>),
    /// Straight-alpha RGBA8 bitmap, `width * height * 4` bytes, row-major.
    Rgba {
        /// Bitmap width in pixels.
        width: u32,
        /// Bitmap height in pixels.
        height: u32,
        /// Horizontal offset from the glyph origin to the bitmap's left edge.
        left: i32,
        /// Pixels from the baseline up to the bitmap's top edge.
        top: i32,
        /// Horizontal advance to the next glyph.
        advance: f32,
        /// Tightly packed straight-alpha RGBA8 pixels.
        rgba: &'a [u8],
    },
}

/// A rasterized glyph: coverage `alpha` is `width*height` bytes, `left` is the
/// bearing from the glyph origin, `top` is pixels above the baseline.
#[derive(Debug, Clone)]
pub struct GlyphImage {
    /// Bitmap width in pixels.
    pub width: u32,
    /// Bitmap height in pixels.
    pub height: u32,
    /// Horizontal offset from the glyph origin to the bitmap's left edge.
    pub left: i32,
    /// Pixels from the baseline up to the bitmap's top edge.
    pub top: i32,
    /// Horizontal advance to the next glyph.
    pub advance: f32,
    /// Coverage, one byte per pixel, row-major.
    pub alpha: Vec<u8>,
}

/// The built-in text system: the monospace-ish width model and a 5×7 bitmap font. Used when no other system is installed.
#[derive(Debug, Default)]
pub struct DefaultTextSystem;
impl TextSystem for DefaultTextSystem {
    fn measure(&self, text: &str, font_size: f32) -> Size {
        measure_text_size(text, font_size)
    }
}

/// Soft cap on dynamic `TextCache` maps so long-running apps with ticking
/// clocks or live logs never grow memory without bound.
const MAX_TEXT_CACHE_ENTRIES: usize = 65_536;
const MAX_WRAPPED_CACHE_ENTRIES: usize = 4096;

/// Two-generation bounded cache: hits in `cur` are a single lookup with zero
/// bookkeeping; when `cur` fills, it rotates into `prev` so hot entries survive
/// and promote back without wiping the whole cache.
pub(crate) struct BoundedCache<K, V> {
    cur: FastMap<K, V>,
    prev: FastMap<K, V>,
    gen_cap: usize,
}

impl<K: Eq + Ord + core::hash::Hash + Copy, V> BoundedCache<K, V> {
    pub(crate) fn new(max_entries: usize) -> Self {
        Self {
            cur: FastMap::default(),
            prev: FastMap::default(),
            gen_cap: (max_entries / 2).max(1),
        }
    }

    #[inline]
    pub(crate) fn get(&mut self, key: &K) -> Option<&V> {
        if self.cur.contains_key(key) {
            return self.cur.get(key);
        }
        if let Some(val) = self.prev.remove(key) {
            self.rotate_if_full();
            self.cur.insert(*key, val);
            return self.cur.get(key);
        }
        None
    }

    #[inline]
    pub(crate) fn insert(&mut self, key: K, value: V) {
        if !self.cur.contains_key(&key) {
            self.rotate_if_full();
        }
        self.cur.insert(key, value);
    }

    #[inline]
    fn rotate_if_full(&mut self) {
        if self.cur.len() >= self.gen_cap {
            self.prev = core::mem::take(&mut self.cur);
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.cur.len() + self.prev.len()
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.cur.is_empty() && self.prev.is_empty()
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.cur.clear();
        self.prev.clear();
    }
}

#[derive(Default)]
struct EditorMetrics {
    font_bits: u32,
    bytes: usize,
    fragments: FastMap<String, Size>,
}

/// `(text, font_size)` -> measured/shaped text. This is the cache that makes
/// repeated frames measure text in O(1) regardless of string length growth.
pub struct TextCache {
    editor: RefCell<EditorMetrics>,
    map: BoundedCache<(InternId, u32, u32), Rc<ShapedText>>,
    sizes: BoundedCache<(InternId, u32, u32), Size>,
    wrapped: BoundedCache<(InternId, u32, u32), Vec<InternId>>,
    ellipsized: FastMap<(InternId, u32, u32), InternId>,
    /// Direct-indexed fast table for the primary font size (unwrapped).
    fast_fs: u32,
    fast_sizes: Vec<Size>,
    fast_len: usize,
    /// Lookups answered from the cache.
    pub hits: u64,
    /// Lookups that had to measure.
    pub misses: u64,
    sys: Option<Rc<dyn TextSystem>>,
}
impl Default for TextCache {
    fn default() -> Self {
        Self {
            editor: RefCell::default(),
            map: BoundedCache::new(MAX_TEXT_CACHE_ENTRIES),
            sizes: BoundedCache::new(MAX_TEXT_CACHE_ENTRIES),
            wrapped: BoundedCache::new(MAX_WRAPPED_CACHE_ENTRIES),
            ellipsized: FastMap::default(),
            fast_fs: 14.0f32.to_bits(),
            fast_sizes: Vec::new(),
            fast_len: 0,
            hits: 0,
            misses: 0,
            sys: None,
        }
    }
}
impl TextCache {
    #[inline]
    pub(crate) fn active_system(&self) -> &dyn TextSystem {
        self.sys.as_deref().unwrap_or(&DefaultTextSystem)
    }
    /// The installed text system, if any.
    pub fn system(&self) -> Option<&dyn TextSystem> {
        self.sys.as_deref()
    }
    /// Width of `s` at size `fs`, measured directly (not cached).
    #[inline]
    pub fn measure_any(&self, s: &str, fs: f32) -> f32 {
        self.active_system().measure(s, fs).w
    }
    /// Exact unwrapped editor measurements, without interning transient line prefixes.
    #[doc(hidden)]
    pub fn measure_editor(&self, text: &str, font_size: f32) -> Size {
        const MAX_BYTES: usize = 2 * 1024 * 1024;
        const MAX_FRAGMENTS: usize = 2048;
        let system = self.active_system();
        if !system.stable_glyphs() || text.len() > MAX_BYTES {
            return system.measure(text, font_size);
        }
        let font_bits = font_size.to_bits();
        {
            let editor = self.editor.borrow();
            if editor.font_bits == font_bits {
                if let Some(&size) = editor.fragments.get(text) {
                    return size;
                }
            }
        }
        let size = system.measure(text, font_size);
        let mut editor = self.editor.borrow_mut();
        if editor.font_bits != font_bits
            || editor.bytes + text.len() > MAX_BYTES
            || editor.fragments.len() >= MAX_FRAGMENTS
        {
            editor.fragments.clear();
            editor.font_bits = font_bits;
            editor.bytes = 0;
        }
        editor.bytes += text.len();
        editor.fragments.insert(text.to_owned(), size);
        size
    }
    /// Number of cached entries.
    pub fn len(&self) -> usize {
        (self.sizes.len() + self.fast_len).max(self.map.len())
            + self.editor.borrow().fragments.len()
    }
    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Use a custom shaping backend for measurement (and glyph rasterization
    /// where the backend provides it). Clears cached measurements.
    pub fn set_system(&mut self, sys: Rc<dyn TextSystem>) {
        self.sys = Some(sys);
        self.clear();
    }
    /// Drops every cached measurement.
    pub fn clear(&mut self) {
        *self.editor.get_mut() = EditorMetrics::default();
        self.map.clear();
        self.sizes.clear();
        self.wrapped.clear();
        self.ellipsized.clear();
        self.fast_sizes.clear();
        self.fast_len = 0;
    }
    /// Cached greedy word-wrapping into interned line IDs for scene building.
    #[doc(hidden)]
    pub fn wrap_lines_cached(
        &mut self,
        inr: &mut Interner,
        text: InternId,
        fs: f32,
        max_w: f32,
    ) -> &[InternId] {
        let key = (text, fs.to_bits(), max_w.to_bits());
        if self.wrapped.get(&key).is_none() {
            let lines = wrap_lines(inr.resolve(text), max_w, |s| self.measure_any(s, fs));
            let ids: Vec<InternId> = if lines.len() <= 1 {
                vec![text]
            } else {
                lines.iter().map(|line| inr.get_or_intern(line)).collect()
            };
            self.wrapped.insert(key, ids);
        }
        self.wrapped
            .get(&key)
            .expect("wrapped entry was just ensured")
            .as_slice()
    }
    /// The first line of `text` cut to fit `max_w`, ending in up to three dots;
    /// `text` itself when it already fits.
    pub(crate) fn ellipsize_cached(
        &mut self,
        inr: &mut Interner,
        text: InternId,
        fs: f32,
        max_w: f32,
    ) -> InternId {
        let key = (text, fs.to_bits(), max_w.to_bits());
        if let Some(&id) = self.ellipsized.get(&key) {
            return id;
        }
        let full = inr.resolve(text);
        let line = full.split('\n').next().unwrap_or("");
        let id = if line.len() == full.len() && self.measure_any(line, fs) <= max_w {
            text
        } else {
            // Three dots: the built-in font has no ellipsis glyph.
            let suffix = ["...", "..", "."]
                .into_iter()
                .find(|suffix| self.measure_any(suffix, fs) <= max_w)
                .unwrap_or("");
            let ends: Vec<usize> = line
                .char_indices()
                .map(|(i, _)| i)
                .chain([line.len()])
                .collect();
            let keep = ends.partition_point(|&end| {
                self.measure_any(&alloc::format!("{}{suffix}", line[..end].trim_end()), fs) <= max_w
            });
            let end = ends[keep.saturating_sub(1)];
            let short = alloc::format!("{}{suffix}", line[..end].trim_end());
            inr.get_or_intern(&short)
        };
        if self.ellipsized.len() >= 4096 {
            self.ellipsized.clear();
        }
        self.ellipsized.insert(key, id);
        id
    }
    #[inline]
    fn cached(
        &mut self,
        key: (InternId, u32, u32),
        f: impl FnOnce(&dyn TextSystem) -> Size,
    ) -> Size {
        if let Some(&sz) = self.sizes.get(&key) {
            self.hits += 1;
            return sz;
        }
        self.misses += 1;
        let sz = f(self.active_system());
        self.sizes.insert(key, sz);
        sz
    }
    /// Fast zero-allocation size measurement, cached by `(InternId, font_size)`.
    #[inline]
    pub fn measure_size(&mut self, inr: &Interner, text: InternId, fs: f32) -> Size {
        let fs_bits = fs.to_bits();
        if fs_bits == self.fast_fs {
            let idx = text.0 as usize;
            if let Some(&sz) = self.fast_sizes.get(idx) {
                if !sz.w.is_nan() {
                    self.hits += 1;
                    return sz;
                }
            }
            self.misses += 1;
            let sz = self.active_system().measure(inr.resolve(text), fs);
            if idx >= self.fast_sizes.len() {
                self.fast_sizes.resize(idx + 1, Size::new(f32::NAN, 0.0));
            }
            self.fast_sizes[idx] = sz;
            self.fast_len += 1;
            return sz;
        }
        self.cached((text, fs_bits, 0), |sys| sys.measure(inr.resolve(text), fs))
    }
    /// Shapes interned `text` at size `fs`, from the cache when possible.
    pub fn measure_str(&mut self, inr: &Interner, text: InternId, fs: f32) -> Rc<ShapedText> {
        let key = (text, fs.to_bits(), 0);
        if let Some(v) = self.map.get(&key) {
            self.hits += 1;
            return Rc::clone(v);
        }
        self.misses += 1;
        let s = inr.resolve(text);
        let sh = Rc::new(match &self.sys {
            Some(sys) => ShapedText {
                glyphs: Vec::new(),
                size: sys.measure(s, fs),
            },
            None => shape_text(s, fs),
        });
        if key.1 == self.fast_fs {
            let idx = text.0 as usize;
            if idx >= self.fast_sizes.len() {
                self.fast_sizes.resize(idx + 1, Size::new(f32::NAN, 0.0));
            }
            if self.fast_sizes[idx].w.is_nan() {
                self.fast_len += 1;
            }
            self.fast_sizes[idx] = sh.size;
        } else {
            self.sizes.insert(key, sh.size);
        }
        self.map.insert(key, Rc::clone(&sh));
        sh
    }
    /// Measure through a custom `TextSystem`, caching by the same key as
    /// `measure_str` (use one system per cache).
    pub fn measure_with(
        &mut self,
        sys: &dyn TextSystem,
        inr: &Interner,
        text: InternId,
        fs: f32,
    ) -> Size {
        self.cached((text, fs.to_bits(), 0), |_| {
            sys.measure(inr.resolve(text), fs)
        })
    }
    /// Wrapped measurement (word-wrap at `max_w`), cached by width bits.
    /// Uses the installed system if any, else the built-in model.
    pub fn measure_wrapped_str(
        &mut self,
        inr: &Interner,
        text: InternId,
        fs: f32,
        max_w: f32,
    ) -> Size {
        self.cached((text, fs.to_bits(), max_w.to_bits()), |sys| {
            sys.measure_wrapped(inr.resolve(text), fs, max_w)
        })
    }
}

/// Discrete keys (platform-filled; see `FrameInput::key`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// Cursor one character left.
    Left,
    /// Cursor one character right.
    Right,
    /// Cursor to line start.
    Home,
    /// Cursor to line end.
    End,
    /// Delete the character after the cursor.
    Delete,
    /// Focus the next widget.
    Tab,
    /// Focus the previous widget (Shift+Tab).
    BackTab,
    /// Enter or Return.
    Enter,
    /// Space bar (activates the focused button or checkbox).
    Space,
    /// Scroll or move up a page.
    PageUp,
    /// Scroll or move down a page.
    PageDown,
    /// Cursor up a line (multi-line fields, lists).
    Up,
    /// Cursor down a line (multi-line fields, lists).
    Down,
    /// Escape key (dismisses popups, menus, dialogs, or command palettes).
    Escape,
}

/// Full keyboard modifier flags for application shortcuts (`Ctrl+S`, `Cmd+K`, etc.).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct KeyModifiers {
    /// Control key held.
    pub ctrl: bool,
    /// Alt / Option key held.
    pub alt: bool,
    /// Shift key held.
    pub shift: bool,
    /// Super / Command / Windows key held.
    pub meta: bool,
}

impl KeyModifiers {
    /// No modifiers held.
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
    };
    /// Control key only.
    pub const CTRL: Self = Self {
        ctrl: true,
        alt: false,
        shift: false,
        meta: false,
    };
    /// Alt / Option key only.
    pub const ALT: Self = Self {
        ctrl: false,
        alt: true,
        shift: false,
        meta: false,
    };
    /// Shift key only.
    pub const SHIFT: Self = Self {
        ctrl: false,
        alt: false,
        shift: true,
        meta: false,
    };
    /// Super / Command / Windows key only.
    pub const META: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        meta: true,
    };
    /// Primary platform shortcut modifier: Command on macOS, Control elsewhere.
    pub const COMMAND: Self = if cfg!(target_os = "macos") {
        Self::META
    } else {
        Self::CTRL
    };

    /// Returns a copy with `shift` set.
    #[inline]
    pub const fn with_shift(mut self) -> Self {
        self.shift = true;
        self
    }

    /// Returns a copy with `alt` set.
    #[inline]
    pub const fn with_alt(mut self) -> Self {
        self.alt = true;
        self
    }

    /// True when the platform primary shortcut modifier (Cmd on macOS, Ctrl
    /// without AltGr elsewhere) is held.
    #[inline]
    pub const fn command(self) -> bool {
        if cfg!(target_os = "macos") {
            self.meta
        } else {
            self.ctrl && !self.alt
        }
    }
}

/// Cursor-based multi-line text buffer for editor widgets (a `String` with a
/// byte cursor; the optional rope-backed editor supports larger documents).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextEditor {
    /// The buffer contents.
    pub text: String,
    /// Cursor position as a byte offset into `text`, kept on a character boundary.
    pub cursor: usize,
}
impl TextEditor {
    /// An editor over `text` with the cursor at the end.
    pub fn new(text: String) -> Self {
        let cursor = text.len();
        Self { text, cursor }
    }
    fn clamp(&mut self) {
        self.cursor = self.text.floor_char_boundary(self.cursor);
    }
    fn prev_len(&self) -> usize {
        self.text[..self.cursor]
            .chars()
            .next_back()
            .map_or(0, char::len_utf8)
    }
    fn next_len(&self) -> usize {
        self.text[self.cursor..]
            .chars()
            .next()
            .map_or(0, char::len_utf8)
    }
    /// Number of lines, counting a trailing empty line.
    pub fn line_count(&self) -> usize {
        self.text.matches('\n').count() + 1
    }
    /// Inserts `s` at the cursor and moves the cursor past it.
    pub fn insert_str(&mut self, s: &str) {
        self.clamp();
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }
    /// Deletes the character before the cursor.
    pub fn backspace(&mut self) {
        self.clamp();
        let n = self.prev_len();
        if n > 0 {
            self.cursor -= n;
            self.text.drain(self.cursor..self.cursor + n);
        }
    }
    /// Deletes the character after the cursor.
    pub fn delete(&mut self) {
        self.clamp();
        let n = self.next_len();
        if n > 0 {
            self.text.drain(self.cursor..self.cursor + n);
        }
    }
    /// Moves the cursor one character left.
    pub fn move_left(&mut self) {
        self.clamp();
        self.cursor -= self.prev_len();
    }
    /// Moves the cursor one character right.
    pub fn move_right(&mut self) {
        self.clamp();
        self.cursor += self.next_len();
    }
    /// Moves the cursor to the start of its line.
    pub fn move_home(&mut self) {
        self.clamp();
        self.cursor = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
    }
    /// Moves the cursor to the end of its line.
    pub fn move_end(&mut self) {
        self.clamp();
        self.cursor = self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i);
    }
    /// Applies a navigation or delete key. Other keys are ignored.
    pub fn apply_key(&mut self, key: KeyAction) {
        match key {
            KeyAction::Left => self.move_left(),
            KeyAction::Right => self.move_right(),
            KeyAction::Home => self.move_home(),
            KeyAction::End => self.move_end(),
            KeyAction::Delete => self.delete(),
            _ => {}
        }
    }
}

#[cfg(feature = "std")]
struct SignalState {
    versions: Vec<u64>,
    free_ids: Vec<u64>,
    track_buf: Vec<(u64, u64)>,
    track_starts: Vec<usize>,
}

#[cfg(feature = "std")]
impl SignalState {
    const fn new() -> Self {
        Self {
            versions: Vec::new(),
            free_ids: Vec::new(),
            track_buf: Vec::new(),
            track_starts: Vec::new(),
        }
    }
    #[inline(always)]
    fn push_dep(&mut self, id: u64, ver: u64) {
        if let Some(&start) = self.track_starts.last() {
            if !self.track_buf[start..].iter().any(|&(i, _)| i == id) {
                self.track_buf.push((id, ver));
            }
        }
    }
}

#[cfg(feature = "std")]
const FAST_TRACK_TOKEN: usize = usize::MAX;

#[cfg(feature = "std")]
// Clippy 1.99 reports this lint on already-const Windows GNU thread locals.
#[cfg_attr(
    all(windows, target_env = "gnu"),
    allow(clippy::missing_const_for_thread_local)
)]
mod signal_tls {
    use super::{Cell, RefCell, SignalState};
    use alloc::vec::Vec;

    type WakerEntry = (u64, alloc::sync::Arc<dyn Fn() + Send + Sync>);
    type EffectEntry = (u64, alloc::rc::Rc<dyn Fn()>);

    thread_local! {
        // Non-Drop cells can use direct TLS loads without a lazy-init guard.
        pub(super) static SIGNAL_CHANGE: Cell<(u64, u64)> = const { Cell::new((1, 0)) };
        pub(super) static TRACK_DEPTH: Cell<u32> = const { Cell::new(0) };
        pub(super) static FAST_ACTIVE: Cell<bool> = const { Cell::new(false) };
        pub(super) static FAST_ID: Cell<u64> = const { Cell::new(0) };
        pub(super) static FAST_VER: Cell<u64> = const { Cell::new(0) };
        pub(super) static SIGNAL_STATE: RefCell<SignalState> = const { RefCell::new(SignalState::new()) };
        pub(super) static WAKERS: RefCell<Vec<WakerEntry>> = const { RefCell::new(Vec::new()) };
        pub(super) static WAKER_COUNT: Cell<usize> = const { Cell::new(0) };
        pub(super) static NEXT_WAKER_ID: Cell<u64> = const { Cell::new(1) };
        pub(super) static EFFECTS: RefCell<Vec<EffectEntry>> = const { RefCell::new(Vec::new()) };
        pub(super) static EFFECT_COUNT: Cell<usize> = const { Cell::new(0) };
        pub(super) static NEXT_EFFECT_ID: Cell<u64> = const { Cell::new(1) };
        pub(super) static BATCH_DEPTH: Cell<u32> = const { Cell::new(0) };
        pub(super) static BATCH_DIRTY: Cell<bool> = const { Cell::new(false) };
    }
}

#[cfg(feature = "std")]
use signal_tls::*;

#[cfg(feature = "std")]
#[cold]
#[inline(never)]
fn spill_fast_track(st: &mut SignalState) {
    FAST_ACTIVE.with(|a| a.set(false));
    let start = st.track_buf.len();
    st.track_starts.push(start);
    let fid = FAST_ID.with(Cell::get);
    if fid != 0 {
        st.track_buf.push((fid, FAST_VER.with(Cell::get)));
    }
}

#[cfg(feature = "std")]
#[inline(always)]
fn record_tracked_dep(id: u64, ver: u64) {
    if FAST_ACTIVE.with(Cell::get) {
        let fid = FAST_ID.with(Cell::get);
        if fid == 0 {
            FAST_ID.with(|f| f.set(id));
            FAST_VER.with(|f| f.set(ver));
            return;
        }
        if fid == id {
            return;
        }
        SIGNAL_STATE.with(|s| {
            let mut st = s.borrow_mut();
            spill_fast_track(&mut st);
            st.track_buf.push((id, ver));
        });
    } else {
        SIGNAL_STATE.with(|s| s.borrow_mut().push_dep(id, ver));
    }
}

/// Guard returned by [`register_wakeup_guard`] that unregisters the callback
/// when dropped so closed windows stop receiving signal wakeups.
#[cfg(feature = "std")]
#[derive(Debug)]
pub struct WakeupGuard {
    id: u64,
}

#[cfg(feature = "std")]
impl Drop for WakeupGuard {
    fn drop(&mut self) {
        let _ = WAKERS.try_with(|w| {
            let mut w = w.borrow_mut();
            if let Some(pos) = w.iter().position(|(id, _)| *id == self.id) {
                w.swap_remove(pos);
                let _ = WAKER_COUNT.try_with(|c| c.set(w.len()));
            }
        });
    }
}

/// Register a callback invoked whenever any `Signal` actually changes value.
/// This is the idle-wakeup trigger: a platform loop (see `run_windowed`)
/// registers a waker that requests a redraw, so the event loop can sleep
/// (`ControlFlow::Wait`) instead of running view+hash at refresh rate.
/// Immediate-mode view execution stays the primary model; signals decide
/// *when* to wake, the structural hash decides *what* to repaint.
#[cfg(feature = "std")]
pub fn register_wakeup<F: Fn() + Send + Sync + 'static>(f: F) {
    let id = NEXT_WAKER_ID.with(|c| {
        let id = c.get();
        c.set(id.wrapping_add(1).max(1));
        id
    });
    WAKERS.with(|w| {
        let mut w = w.borrow_mut();
        w.push((id, alloc::sync::Arc::new(f)));
        WAKER_COUNT.with(|c| c.set(w.len()));
    });
}

/// Like [`register_wakeup`], returning a [`WakeupGuard`] that removes the
/// callback when dropped.
#[cfg(feature = "std")]
pub fn register_wakeup_guard<F: Fn() + Send + Sync + 'static>(f: F) -> WakeupGuard {
    let id = NEXT_WAKER_ID.with(|c| {
        let id = c.get();
        c.set(id.wrapping_add(1).max(1));
        id
    });
    WAKERS.with(|w| {
        let mut w = w.borrow_mut();
        w.push((id, alloc::sync::Arc::new(f)));
        WAKER_COUNT.with(|c| c.set(w.len()));
    });
    WakeupGuard { id }
}
/// Monotonic thread-local epoch bumped whenever any signal changes value.
#[doc(hidden)]
#[cfg(feature = "std")]
#[inline(always)]
pub fn signal_epoch() -> u64 {
    SIGNAL_CHANGE.with(Cell::get).0
}
/// ID of the signal that caused the latest [`signal_epoch`] bump.
#[doc(hidden)]
#[cfg(feature = "std")]
#[inline(always)]
pub fn last_changed_signal() -> u64 {
    SIGNAL_CHANGE.with(Cell::get).1
}
/// Combined fast-path check for cached reactive regions: returns
/// `(current_epoch, changed)` using zero-cost `Cell` TLS checks before
/// touching the version table.
#[doc(hidden)]
#[cfg(feature = "std")]
#[inline(always)]
pub fn check_memo_deps(checked_epoch: u64, deps: &[(u64, u64)]) -> (u64, bool) {
    let (cur, last_changed) = SIGNAL_CHANGE.with(Cell::get);
    if cur == checked_epoch || deps.is_empty() {
        return (cur, false);
    }
    if cur == checked_epoch.wrapping_add(1) && deps.len() == 1 {
        return (cur, deps[0].0 == last_changed);
    }
    (cur, deps_changed(deps))
}
/// Current version of the signal with this ID (0 if unknown).
#[cfg(feature = "std")]
#[inline]
pub fn signal_version(id: u64) -> u64 {
    SIGNAL_STATE.with(|s| s.borrow().versions.get(id as usize).copied().unwrap_or(0))
}

#[cfg(feature = "std")]
fn fire_wakers() {
    let ec = EFFECT_COUNT.with(Cell::get);
    if ec == 1 {
        if let Some((_, cb)) = EFFECTS.with(|e| e.borrow().first().cloned()) {
            cb();
        }
    } else if ec > 1 {
        for (_, cb) in EFFECTS.with(|e| e.borrow().clone()) {
            cb();
        }
    }
    let wc = WAKER_COUNT.with(Cell::get);
    if wc == 1 {
        if let Some((_, cb)) = WAKERS.with(|w| w.borrow().first().cloned()) {
            cb();
        }
    } else if wc > 1 {
        for (_, cb) in WAKERS.with(|w| w.borrow().clone()) {
            cb();
        }
    }
}

/// Runs `f` while coalescing signal wakeup notifications: all wakers run at
/// most once when the outermost batch returns normally, even if multiple
/// signals change. On panic, delivery waits for the next successful batch
/// exit or unbatched signal change.
#[cfg(feature = "std")]
pub fn batch_signals<T>(f: impl FnOnce() -> T) -> T {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            let depth = BATCH_DEPTH.with(|d| {
                let next = d.get().saturating_sub(1);
                d.set(next);
                next
            });
            if depth == 0 && !std::thread::panicking() && BATCH_DIRTY.with(|b| b.replace(false)) {
                fire_wakers();
            }
        }
    }
    BATCH_DEPTH.with(|d| d.set(d.get().saturating_add(1)));
    let _guard = Guard;
    f()
}

/// Runs `f` without recording any `Signal::get` calls into the enclosing
/// [`track`] scope.
#[cfg(feature = "std")]
pub fn untracked<T>(f: impl FnOnce() -> T) -> T {
    struct Guard {
        depth: u32,
        fast: bool,
        id: u64,
        version: u64,
        buffer: Vec<(u64, u64)>,
        starts: Vec<usize>,
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            SIGNAL_STATE.with(|s| {
                let mut st = s.borrow_mut();
                st.track_buf = std::mem::take(&mut self.buffer);
                st.track_starts = std::mem::take(&mut self.starts);
            });
            FAST_ID.with(|id| id.set(self.id));
            FAST_VER.with(|v| v.set(self.version));
            FAST_ACTIVE.with(|a| a.set(self.fast));
            TRACK_DEPTH.with(|d| d.set(self.depth));
        }
    }
    if TRACK_DEPTH.with(Cell::get) == 0 {
        return f();
    }
    let (buffer, starts) = SIGNAL_STATE.with(|s| {
        let mut st = s.borrow_mut();
        (
            std::mem::take(&mut st.track_buf),
            std::mem::take(&mut st.track_starts),
        )
    });
    let _guard = Guard {
        depth: TRACK_DEPTH.with(|d| d.replace(0)),
        fast: FAST_ACTIVE.with(|a| a.replace(false)),
        id: FAST_ID.with(Cell::get),
        version: FAST_VER.with(Cell::get),
        buffer,
        starts,
    };
    f()
}

/// A lazily recomputed, memoized derived value over [`Signal`]s.
///
/// Re-evaluates only when one of the signals read during the previous
/// evaluation changes, and forwards those dependencies to any enclosing
/// [`track`] scope.
#[cfg(feature = "std")]
pub struct Computed<T> {
    compute: alloc::boxed::Box<dyn Fn() -> T>,
    cache: RefCell<ComputedState<T>>,
}

#[cfg(feature = "std")]
struct ComputedState<T> {
    initialized: bool,
    value: Option<T>,
    deps: Vec<(u64, u64)>,
    checked_epoch: u64,
}

#[cfg(feature = "std")]
impl<T: Clone> Computed<T> {
    /// Creates a new derived value computed by `compute`.
    pub fn new(compute: impl Fn() -> T + 'static) -> Self {
        Self {
            compute: alloc::boxed::Box::new(compute),
            cache: RefCell::new(ComputedState {
                initialized: false,
                value: None,
                deps: Vec::new(),
                checked_epoch: 0,
            }),
        }
    }

    /// Returns the current derived value, recomputing only if a dependency changed.
    pub fn get(&self) -> T {
        let needs_recompute = {
            let mut st = self.cache.borrow_mut();
            if !st.initialized {
                true
            } else {
                let (cur, changed) = check_memo_deps(st.checked_epoch, &st.deps);
                if !changed {
                    st.checked_epoch = cur;
                }
                changed
            }
        };
        if needs_recompute {
            let mut deps = Vec::new();
            let before = signal_epoch();
            let val = track_into(&mut deps, || (self.compute)());
            let cur = signal_epoch();
            let mut st = self.cache.borrow_mut();
            st.initialized = before == cur || !deps_changed(&deps);
            st.value = Some(val.clone());
            st.deps = deps;
            st.checked_epoch = cur;
            report_deps(&st.deps);
            return val;
        }
        let st = self.cache.borrow();
        report_deps(&st.deps);
        st.value.clone().expect("initialized computed has a value")
    }
}

/// A reactive side effect that runs once immediately and re-runs whenever any
/// [`Signal`] read during its previous execution changes.
///
/// Dropping the `Effect` unregisters it and stops further runs.
#[cfg(feature = "std")]
pub struct Effect {
    id: u64,
}

#[cfg(feature = "std")]
impl Drop for Effect {
    fn drop(&mut self) {
        let _ = EFFECTS.try_with(|e| {
            let mut list = e.borrow_mut();
            list.retain(|(id, _)| *id != self.id);
            let _ = EFFECT_COUNT.try_with(|c| c.set(list.len()));
        });
    }
}

#[cfg(feature = "std")]
impl Effect {
    /// Creates and immediately runs an effect that tracks [`Signal::get`] calls.
    pub fn new(f: impl Fn() + 'static) -> Self {
        let f = Rc::new(f);
        let deps: Rc<RefCell<Vec<(u64, u64)>>> = Rc::new(RefCell::new(Vec::new()));
        let epoch: Rc<Cell<u64>> = Rc::new(Cell::new(0));
        let running: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let run_once = {
            let f = Rc::clone(&f);
            let deps = Rc::clone(&deps);
            let epoch = Rc::clone(&epoch);
            let running = Rc::clone(&running);
            move |check: bool| {
                if running.get() {
                    return;
                }
                if check {
                    let (cur, changed) = check_memo_deps(epoch.get(), &deps.borrow());
                    if !changed {
                        epoch.set(cur);
                        return;
                    }
                }
                running.set(true);
                struct Reset<'a>(&'a Cell<bool>);
                impl Drop for Reset<'_> {
                    fn drop(&mut self) {
                        self.0.set(false);
                    }
                }
                let _reset = Reset(&running);
                let mut recorded = Vec::new();
                loop {
                    let before = signal_epoch();
                    track_into(&mut recorded, || f());
                    let after = signal_epoch();
                    // Compare the versions actually read, including dependencies
                    // discovered for the first time during this run.
                    if before == after || !deps_changed(&recorded) {
                        *deps.borrow_mut() = recorded;
                        epoch.set(after);
                        break;
                    }
                }
            }
        };
        run_once(false);
        let id = NEXT_EFFECT_ID.with(|n| {
            let id = n.get();
            n.set(id.wrapping_add(1).max(1));
            id
        });
        let cb: Rc<dyn Fn()> = Rc::new(move || run_once(true));
        EFFECTS.with(|e| {
            let mut list = e.borrow_mut();
            list.push((id, cb));
            EFFECT_COUNT.with(|c| c.set(list.len()));
        });
        Self { id }
    }
}
/// Run `f` while recording every `Signal::get`. Returns the deps snapshot
/// `(signal_id, version)` the app compares against next frame.
#[cfg(feature = "std")]
pub fn track<T>(f: impl FnOnce() -> T) -> (T, Vec<(u64, u64)>) {
    let mut deps = Vec::new();
    (track_into(&mut deps, f), deps)
}
/// Like [`track`], reusing `deps`'s allocation across frames.
#[cfg(feature = "std")]
#[inline]
pub fn track_into<T>(deps: &mut Vec<(u64, u64)>, f: impl FnOnce() -> T) -> T {
    /// Closes the scope if `f` panics, so later reads are not recorded.
    struct Unwind(Option<usize>);
    impl Drop for Unwind {
        fn drop(&mut self) {
            if let Some(token) = self.0 {
                exit_track(token, |_| ());
            }
        }
    }
    deps.clear();
    let mut scope = Unwind(Some(enter_track()));
    let out = f();
    if let Some(token) = scope.0.take() {
        exit_track(token, |recorded| deps.extend_from_slice(recorded));
    }
    out
}
/// Begins a tracked scope, returning a token to pass to [`exit_track`].
#[doc(hidden)]
#[cfg(feature = "std")]
#[inline(always)]
pub fn enter_track() -> usize {
    let d = TRACK_DEPTH.with(Cell::get);
    TRACK_DEPTH.with(|td| td.set(d + 1));
    if d == 0 {
        FAST_ACTIVE.with(|a| a.set(true));
        FAST_ID.with(|f| f.set(0));
        return FAST_TRACK_TOKEN;
    }
    SIGNAL_STATE.with(|s| {
        let mut st = s.borrow_mut();
        if FAST_ACTIVE.with(Cell::get) {
            spill_fast_track(&mut st);
        }
        let start = st.track_buf.len();
        st.track_starts.push(start);
        start
    })
}
/// Ends a tracked scope started by [`enter_track`], passing the recorded
/// `(signal_id, version)` slice to `on_deps` and propagating reads to any
/// enclosing tracked scope.
#[doc(hidden)]
#[cfg(feature = "std")]
#[inline(always)]
pub fn exit_track<R>(token: usize, on_deps: impl FnOnce(&[(u64, u64)]) -> R) -> R {
    let d = TRACK_DEPTH.with(Cell::get) - 1;
    TRACK_DEPTH.with(|td| td.set(d));
    if token == FAST_TRACK_TOKEN && FAST_ACTIVE.with(Cell::get) {
        FAST_ACTIVE.with(|a| a.set(false));
        let id = FAST_ID.with(Cell::get);
        return if id != 0 {
            on_deps(&[(id, FAST_VER.with(Cell::get))])
        } else {
            on_deps(&[])
        };
    }
    SIGNAL_STATE.with(|s| {
        let mut st = s.borrow_mut();
        let start = st.track_starts.pop().unwrap_or(0);
        let res = on_deps(&st.track_buf[start..]);
        if let Some(&parent_start) = st.track_starts.last() {
            let mut write = start;
            let total = st.track_buf.len();
            for read in start..total {
                let (id, v) = st.track_buf[read];
                if !st.track_buf[parent_start..write]
                    .iter()
                    .any(|&(i, _)| i == id)
                {
                    st.track_buf[write] = (id, v);
                    write += 1;
                }
            }
            st.track_buf.truncate(write);
        } else {
            st.track_buf.truncate(start);
        }
        res
    })
}
/// Adds already-recorded signal reads to the innermost [`track`] scope.
///
/// A cached view region that skips its closure calls this with the reads
/// it recorded last time, so an enclosing scope still learns that it
/// depends on those signals.
#[cfg(feature = "std")]
#[inline]
pub fn report_deps(deps: &[(u64, u64)]) {
    if deps.is_empty() || TRACK_DEPTH.with(Cell::get) == 0 {
        return;
    }
    for &(id, v) in deps {
        record_tracked_dep(id, v);
    }
}
/// Whether any signal in a [`track`] snapshot has changed since it was taken.
#[cfg(feature = "std")]
#[inline]
pub fn deps_changed(deps: &[(u64, u64)]) -> bool {
    if deps.is_empty() {
        return false;
    }
    SIGNAL_STATE.with(|s| {
        let st = s.borrow();
        let vers = &st.versions;
        if deps.len() == 1 {
            let (id, v) = deps[0];
            return vers.get(id as usize).copied().unwrap_or(0) != v;
        }
        deps.iter()
            .any(|&(id, v)| vers.get(id as usize).copied().unwrap_or(0) != v)
    })
}

/// A reactive property. `get()` inside a tracked view registers a dependency;
/// `set()` bumps the version only when the value actually changes, so
/// equal-value writes never trigger repaint (Slint binding semantics).
#[derive(Debug)]
pub struct Signal<T> {
    #[cfg(feature = "std")]
    id: u64,
    inner: Rc<RefCell<(T, u64)>>,
}
#[cfg(feature = "std")]
impl<T> Drop for Signal<T> {
    fn drop(&mut self) {
        if Rc::strong_count(&self.inner) == 1 && self.id != 0 {
            let id = self.id;
            let _ = SIGNAL_STATE.try_with(|s| {
                if let Ok(mut st) = s.try_borrow_mut() {
                    if (id as usize) < st.versions.len() {
                        st.free_ids.push(id);
                    }
                }
            });
        }
    }
}
impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        Self {
            #[cfg(feature = "std")]
            id: self.id,
            inner: Rc::clone(&self.inner),
        }
    }
}
impl<T: Clone + PartialEq> Signal<T> {
    /// A signal holding `initial`.
    pub fn new(initial: T) -> Self {
        #[cfg(feature = "std")]
        let (id, initial_ver) = SIGNAL_STATE.with(|s| {
            let mut st = s.borrow_mut();
            if st.versions.is_empty() {
                st.versions.push(0); // reserve id 0 as sentinel
            }
            if let Some(reused) = st.free_ids.pop() {
                // Bump the recycled slot's version and global epoch instead of
                // resetting to 0 so stale `(id, old_ver)` snapshots and memo
                // epochs never collide with the new signal (ABA protection).
                let slot = &mut st.versions[reused as usize];
                *slot = slot.wrapping_add(1);
                let _ = SIGNAL_CHANGE.try_with(|c| {
                    let (epoch, _) = c.get();
                    c.set((epoch.wrapping_add(1), reused));
                });
                (reused, *slot)
            } else {
                let id = st.versions.len() as u64;
                st.versions.push(0);
                (id, 0)
            }
        });
        #[cfg(not(feature = "std"))]
        let initial_ver = 0;
        Self {
            #[cfg(feature = "std")]
            id,
            inner: Rc::new(RefCell::new((initial, initial_ver))),
        }
    }
    /// The current value, recording a dependency when called inside [`track`].
    #[inline]
    pub fn get(&self) -> T {
        let (v, _ver) = {
            let b = self.inner.borrow();
            (b.0.clone(), b.1)
        };
        #[cfg(feature = "std")]
        if TRACK_DEPTH.with(Cell::get) != 0 {
            record_tracked_dep(self.id, _ver);
        }
        v
    }
    /// The current value, without recording a dependency.
    #[inline]
    pub fn peek(&self) -> T {
        self.inner.borrow().0.clone()
    }
    /// Borrows the value without cloning it or recording a dependency.
    /// Drop the borrow before writing to this signal, including through a clone.
    #[inline]
    pub fn peek_ref(&self) -> Ref<'_, T> {
        Ref::map(self.inner.borrow(), |state| &state.0)
    }
    /// How many times the value has changed.
    #[inline]
    pub fn version(&self) -> u64 {
        self.inner.borrow().1
    }
    /// Process-unique ID, as used in [`track`] snapshots.
    #[cfg(feature = "std")]
    #[inline]
    pub fn id(&self) -> u64 {
        self.id
    }
    #[inline]
    fn notify(&self, _ver: u64) {
        #[cfg(feature = "std")]
        {
            SIGNAL_STATE.with(|s| {
                let vers = &mut s.borrow_mut().versions;
                let idx = self.id as usize;
                if idx >= vers.len() {
                    vers.resize(idx + 1, 0);
                }
                vers[idx] = _ver;
            });
            SIGNAL_CHANGE.with(|change| {
                change.set((change.get().0.wrapping_add(1), self.id));
            });
            if BATCH_DEPTH.with(Cell::get) > 0 || std::thread::panicking() {
                BATCH_DIRTY.with(|b| b.set(true));
            } else {
                BATCH_DIRTY.with(|b| b.set(false));
                fire_wakers();
            }
        }
    }
    /// Replaces the value. Wakes dependants only if it differs from the old one.
    #[inline]
    pub fn set(&self, v: T) {
        let ver = {
            let mut inner = self.inner.borrow_mut();
            if inner.0 == v {
                return;
            }
            inner.0 = v;
            inner.1 += 1;
            inner.1
        };
        self.notify(ver);
    }
    /// Edits the value in place. Wakes dependants only if the result differs.
    pub fn update(&self, f: impl FnOnce(&mut T)) {
        let ver = {
            let mut inner = self.inner.borrow_mut();
            let old = inner.0.clone();
            f(&mut inner.0);
            if inner.0 == old {
                return;
            }
            inner.1 += 1;
            inner.1
        };
        self.notify(ver);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "std")]
    #[test]
    fn batch_untracked_and_computed_work() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering::SeqCst},
            Arc,
        };
        let a = Signal::new(2);
        let b = Signal::new(3);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let _guard = register_wakeup_guard(move || {
            wakes_cb.fetch_add(1, SeqCst);
        });

        batch_signals(|| {
            a.set(10);
            b.set(20);
        });
        assert_eq!(wakes.load(SeqCst), 1);

        let evals = Arc::new(AtomicUsize::new(0));
        let (a_c, b_c, evals_c) = (a.clone(), b.clone(), Arc::clone(&evals));
        let sum = Computed::new(move || {
            evals_c.fetch_add(1, SeqCst);
            a_c.get() + b_c.get()
        });
        assert_eq!(sum.get(), 30);
        assert_eq!(sum.get(), 30);
        assert_eq!(evals.load(SeqCst), 1);

        let (_, deps) = track(|| {
            let _ = untracked(|| a.get());
        });
        assert!(deps.is_empty());

        a.set(15);
        assert_eq!(sum.get(), 35);
        assert_eq!(evals.load(SeqCst), 2);
    }

    #[cfg(feature = "std")]
    #[test]
    fn a_panicking_batch_defers_callbacks_until_safe_dispatch() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let signal = Signal::new(0);
        let wakes = Arc::new(AtomicUsize::new(0));
        let _guard = register_wakeup_guard({
            let wakes = wakes.clone();
            move || {
                wakes.fetch_add(1, Ordering::Relaxed);
            }
        });
        for via_batch in [true, false] {
            wakes.store(0, Ordering::Relaxed);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                batch_signals(|| {
                    signal.update(|value| *value += 1);
                    panic!("fixture");
                });
            }));
            assert!(result.is_err());
            assert_eq!(wakes.load(Ordering::Relaxed), 0);
            if via_batch {
                batch_signals(|| ());
            } else {
                signal.update(|value| *value += 1);
                batch_signals(|| ());
            }
            assert_eq!(wakes.load(Ordering::Relaxed), 1);
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn computed_retries_if_its_dependency_changed_during_compute() {
        let signal = Signal::new(0);
        let computed = Computed::new(move || {
            let seen = signal.get();
            signal.set(1);
            seen
        });
        assert_eq!(computed.get(), 0);
        assert_eq!(computed.get(), 1);
    }

    #[cfg(feature = "std")]
    #[test]
    fn untracked_computed_keeps_outer_dependencies_in_both_tracking_modes() {
        let outer = Signal::new(1);
        let other = Signal::new(2);
        let hidden = Signal::new(3);
        for buffered in [false, true] {
            let (a, b) = (hidden.clone(), Signal::new(4));
            let computed = Computed::new(move || a.get() + b.get());
            let (_, deps) = track(|| {
                outer.get();
                if buffered {
                    other.get();
                }
                assert_eq!(untracked(|| computed.get()), 7);
            });
            assert_eq!(deps.len(), if buffered { 2 } else { 1 });
            assert_eq!(deps[0].0, outer.id);
            if buffered {
                assert_eq!(deps[1].0, other.id);
            }
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn effect_retries_when_nested_effect_changes_a_value_already_read() {
        let trigger = Signal::new(false);
        let input = Signal::new(0);
        let seen = Rc::new(Cell::new(0));
        let _nested = Effect::new({
            let (trigger, input) = (trigger.clone(), input.clone());
            move || {
                if trigger.get() {
                    input.set(2);
                }
            }
        });
        let _outer = Effect::new({
            let (trigger, input, seen) = (trigger.clone(), input.clone(), seen.clone());
            move || {
                let value = input.get();
                if value == 1 {
                    trigger.set(true);
                }
                seen.set(value);
            }
        });
        input.set(1);
        assert_eq!(seen.get(), 2);
    }

    #[cfg(feature = "std")]
    #[test]
    fn wakeup_guard_unregisters_and_signal_slots_reuse_safely() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering::SeqCst},
            Arc,
        };
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        let guard = register_wakeup_guard(move || {
            hits_cb.fetch_add(1, SeqCst);
        });
        let s = Signal::new(1);
        s.set(2);
        assert_eq!(hits.load(SeqCst), 1);
        drop(guard);
        s.set(3);
        assert_eq!(hits.load(SeqCst), 1);

        let before = SIGNAL_STATE.with(|st| st.borrow().versions.len());
        let old_id;
        let old_ver;
        {
            let temp = Signal::new(10);
            temp.set(20);
            old_id = temp.id();
            old_ver = temp.version();
        }
        let reused = Signal::new(30);
        let after = SIGNAL_STATE.with(|st| st.borrow().versions.len());
        assert_eq!(reused.id(), old_id);
        assert_eq!(reused.version(), old_ver.wrapping_add(1));
        assert!(deps_changed(&[(old_id, old_ver)]));
        assert!(after <= before + 1);
    }

    #[cfg(feature = "std")]
    #[test]
    fn a_panic_inside_track_does_not_leave_the_scope_open() {
        let signal = Signal::new(1);
        let mut deps = Vec::new();
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            track_into(&mut deps, || panic!("view failed"));
        }))
        .is_err());
        let (_, recorded) = track(|| {
            track(|| signal.get());
        });
        assert_eq!(recorded.len(), 1);
        assert_eq!(TRACK_DEPTH.with(Cell::get), 0);
    }

    #[test]
    fn nan_styles_are_interned_once_with_defaults() {
        let mut table = StyleTable::new();
        let bad = || Style::default().padding_all(f32::NAN).font_size(f32::NAN);
        let id = table.intern(bad());
        assert_eq!(table.intern(bad()), id);
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn bounded_cache_rotates_and_promotes_hot_entries() {
        let mut cache = BoundedCache::new(4);
        cache.insert(1u32, "one");
        cache.insert(2u32, "two");
        // Inserting a third key rotates {1, 2} into `prev` instead of clearing all.
        cache.insert(3u32, "three");
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.get(&1), Some(&"one"));
        // Filling `cur` again discards only the untouched entry (2); hot entry 1 survives.
        cache.insert(4u32, "four");
        assert_eq!(cache.get(&2), None);
        assert_eq!(cache.get(&1), Some(&"one"));
        assert_eq!(cache.get(&4), Some(&"four"));
    }

    #[test]
    fn word_wrap_and_capacity() {
        let long = "é".repeat(4096);
        let lines = wrap_lines(&format!("a {long}"), 2.0, |s| s.chars().count() as f32);
        assert!(lines == ["a", long.as_str()] && lines[0].capacity() <= 34);
        let calls = RefCell::new(Vec::new());
        let lines = wrap_lines("ééé x  z\n", 2.0, |s| {
            calls.borrow_mut().push(s.to_owned());
            s.chars().count() as f32
        });
        assert_eq!(lines, ["éé", "é", "x ", "z", ""]);
        assert_eq!(
            calls.into_inner(),
            ["ééé", "é", "éé", "ééé", "é x", "x ", "x  z"]
        );
    }

    #[test]
    fn interner_arena_cache_and_rects() {
        let mut def = Interner::default();
        let first = def.get_or_intern("first");
        assert_eq!(def.find(""), None);
        let empty = def.get_or_intern("");
        assert!(first != empty && def.resolve(empty).is_empty() && def.find("") == Some(empty));

        let mut i = Interner::new();
        let (a, b) = (i.get_or_intern("hello"), i.get_or_intern("hello"));
        assert_eq!((a, i.resolve(a), i.len()), (b, "hello", 2));
        let mut tc = TextCache::default();
        let _ = (tc.measure_str(&i, a, 14.0), tc.measure_str(&i, a, 14.0));
        assert_eq!((tc.hits, tc.misses), (1, 1));

        let mut ar: Arena<i32> = Arena::default();
        let x = ar.alloc(7);
        let (h, cap) = (ar.handle(x).unwrap(), ar.capacity());
        assert_eq!(ar.get_gen(h), Some(&7));
        ar.reset();
        assert_eq!((ar.alive(), ar.get_gen(h)), (0, None));
        let y = ar.alloc(9);
        assert_eq!((ar.capacity(), ar.get_gen(h)), (cap, None));
        *ar.get_gen_mut(ar.handle(y).unwrap()).unwrap() = 10;
        assert_eq!(*ar.get(y), 10);

        let r = Rect::new;
        let (ra, rb) = (r(0.0, 0.0, 10.0, 10.0), r(5.0, 5.0, 10.0, 10.0));
        assert_eq!(
            (ra.union(rb), ra.intersect(rb)),
            (r(0.0, 0.0, 15.0, 15.0), r(5.0, 5.0, 5.0, 5.0))
        );
        assert!(ra.contains(Point::new(9.0, 9.0)) && !ra.contains(Point::new(10.0, 0.0)));
    }

    #[cfg(not(feature = "std"))]
    #[test]
    fn local_signal() {
        let s = Signal::new(1);
        let a = s.clone();
        a.set(1);
        assert_eq!(s.version(), 0);
        a.update(|v| *v += 1);
        assert_eq!((s.get(), s.version()), (2, 1));
    }

    #[cfg(feature = "std")]
    #[test]
    fn signals_track_and_wake() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering::SeqCst},
            Arc,
        };
        let n = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&n);
        register_wakeup(move || {
            c.fetch_add(1, SeqCst);
        });
        let s = Signal::new(1i32);
        let (value, untracked) = track(|| *s.peek_ref());
        assert_eq!(value, 1);
        assert!(untracked.is_empty());
        let (v, deps) = track(|| s.get());
        let before = n.load(SeqCst);
        s.set(1);
        assert_eq!(
            (v, deps.len(), deps_changed(&deps), n.load(SeqCst)),
            (1, 1, false, before)
        );
        s.set(2);
        assert!(deps_changed(&deps) && n.load(SeqCst) > before);
    }

    #[test]
    fn signal_slot_reuse_bumps_memo_epoch() {
        let s1 = Signal::new(10i32);
        let (_, deps) = track(|| s1.get());
        let epoch_before = signal_epoch();
        drop(s1);
        let s2 = Signal::new(10i32);
        let (epoch_after, changed) = check_memo_deps(epoch_before, &deps);
        assert_ne!(epoch_after, epoch_before);
        assert!(changed);
        drop(s2);
    }

    #[test]
    fn bidi_and_editor() {
        assert!(maybe_rtl(&format!("{}א", "x".repeat(31))));
        for ch in (0..=0x10_FFFF)
            .filter_map(char::from_u32)
            .filter(|&c| rtl_class(c).is_some())
        {
            assert!(maybe_rtl(ch.encode_utf8(&mut [0; 4])));
        }
        assert!(matches!(
            visual_order("hello 123"),
            Cow::Borrowed("hello 123")
        ));
        for (i, e) in [
            ("אבג", "גבא"),
            ("ab אבג cd", "ab גבא cd"),
            ("אבג 123", "123 גבא"),
            ("אבג ab", "ab גבא"),
            ("اب ت", "ت با"),
        ] {
            assert_eq!(visual_order(i).as_ref(), e);
        }
        for k in [
            KeyAction::Left,
            KeyAction::Right,
            KeyAction::Home,
            KeyAction::End,
            KeyAction::Delete,
        ] {
            let mut ed = TextEditor::new("hello world".into());
            ed.text = "hi".into();
            ed.apply_key(k);
            assert!(ed.cursor <= 2);
        }
        let mut ed = TextEditor::new("hello".into());
        ed.text.clear();
        ed.backspace();
        assert_eq!((ed.text.as_str(), ed.cursor), ("", 0));
        (ed.text, ed.cursor) = ("é!".into(), 1);
        ed.insert_str("x");
        assert_eq!(ed.text, "xé!");
        ed.cursor = 2;
        ed.backspace();
        assert_eq!(ed.text, "é!");
    }

    #[cfg(feature = "std")]
    #[test]
    fn effect_tracks_reruns_and_stops_on_drop() {
        let count = Signal::new(1i32);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let fx = {
            let count = count.clone();
            let seen = Rc::clone(&seen);
            Effect::new(move || seen.borrow_mut().push(count.get()))
        };
        assert_eq!(*seen.borrow(), [1]);
        count.set(2);
        assert_eq!(*seen.borrow(), [1, 2]);
        count.set(2); // unchanged
        assert_eq!(*seen.borrow(), [1, 2]);
        drop(fx);
        count.set(3);
        assert_eq!(*seen.borrow(), [1, 2]);
    }
}
