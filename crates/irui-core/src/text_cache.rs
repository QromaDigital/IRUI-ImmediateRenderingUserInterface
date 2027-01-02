//! Adaptive bounded caches and text measurement caching.

use crate::core::{
    shape_text, wrap_lines, DefaultTextSystem, FastMap, InternId, Interner, ShapedText, TextSystem,
};
use crate::geom::{Size, Style};
use alloc::borrow::ToOwned;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

/// Soft cap on dynamic `TextCache` maps so long-running apps with ticking
/// clocks or live logs never grow memory without bound.
const MAX_TEXT_CACHE_ENTRIES: usize = 16_384;
const MAX_WRAPPED_CACHE_ENTRIES: usize = 2_048;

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

    pub(crate) fn set_max_entries(&mut self, max_entries: usize) {
        let new_cap = (max_entries / 2).max(1);
        self.gen_cap = new_cap;
        if self.prev.len() > new_cap {
            self.prev.clear();
        }
        if self.cur.len() > new_cap {
            self.prev = core::mem::take(&mut self.cur);
            if self.prev.len() > new_cap {
                self.prev.clear();
            }
        }
        self.shrink_if_oversized();
    }

    #[cfg(feature = "std")]
    pub(crate) fn shrink_if_oversized(&mut self) {
        let limit = self.gen_cap.saturating_mul(4).max(64);
        if self.cur.capacity() > limit {
            self.cur.shrink_to_fit();
        }
        if self.prev.capacity() > limit {
            self.prev.shrink_to_fit();
        }
    }

    #[cfg(not(feature = "std"))]
    pub(crate) fn shrink_if_oversized(&mut self) {}

    pub(crate) fn retain_map(&mut self, mut f: impl FnMut(K, V) -> Option<(K, V)>) {
        fn remap_map<K: Eq + Ord + core::hash::Hash + Copy, V>(
            old: FastMap<K, V>,
            f: &mut impl FnMut(K, V) -> Option<(K, V)>,
        ) -> FastMap<K, V> {
            let mut next = FastMap::default();
            for (k, v) in old {
                if let Some((nk, nv)) = f(k, v) {
                    next.insert(nk, nv);
                }
            }
            next
        }
        let cur = core::mem::take(&mut self.cur);
        let prev = core::mem::take(&mut self.prev);
        self.cur = remap_map(cur, &mut f);
        self.prev = remap_map(prev, &mut f);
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
    pub(crate) fn clear(&mut self) {
        self.cur.clear();
        self.prev.clear();
    }
}

#[derive(Default)]
struct EditorMetrics {
    font_bits: u32,
    emphasis: (bool, bool),
    bytes: usize,
    fragments: FastMap<String, Size>,
}

type SizeKey = (InternId, u32, u32, (bool, bool));

/// `(text, font_size)` -> measured/shaped text. This is the cache that makes
/// repeated frames measure text in O(1) regardless of string length growth.
pub struct TextCache {
    editor: RefCell<EditorMetrics>,
    map: BoundedCache<(InternId, u32, u32), Rc<ShapedText>>,
    sizes: BoundedCache<SizeKey, Size>,
    wrapped: BoundedCache<SizeKey, Vec<InternId>>,
    ellipsized: FastMap<SizeKey, InternId>,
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

    /// Adapt internal cache limits to the live string working set.
    #[doc(hidden)]
    pub fn set_working_set_hint(&mut self, live_strings: usize) {
        let cap = live_strings
            .saturating_mul(2)
            .clamp(128, MAX_TEXT_CACHE_ENTRIES);
        let wcap = live_strings.clamp(64, MAX_WRAPPED_CACHE_ENTRIES);
        self.map.set_max_entries(cap);
        self.sizes.set_max_entries(cap);
        self.wrapped.set_max_entries(wcap);
    }

    /// Shrinks excess backing storage on the direct-indexed size table.
    #[doc(hidden)]
    pub fn shrink_excess(&mut self) {
        if self.fast_sizes.capacity() > self.fast_sizes.len() + self.fast_sizes.len() / 4 + 8 {
            self.fast_sizes.shrink_to_fit();
        }
    }

    /// Compact and remap cached measurements after [`Interner::compact_with_remap`].
    #[doc(hidden)]
    pub fn remap_intern_ids(&mut self, remap: &[u32], _new_len: usize) {
        let mut max_live = 0usize;
        let mut has_live = false;
        for (old, &sz) in self.fast_sizes.iter().enumerate() {
            if !sz.w.is_nan() {
                if let Some(&new_id) = remap.get(old) {
                    if new_id != u32::MAX {
                        max_live = max_live.max(new_id as usize);
                        has_live = true;
                    }
                }
            }
        }
        let mut new_fast = if has_live {
            vec![Size::new(f32::NAN, 0.0); max_live + 1]
        } else {
            Vec::new()
        };
        let mut new_fast_len = 0usize;
        for (old, &sz) in self.fast_sizes.iter().enumerate() {
            if !sz.w.is_nan() {
                if let Some(&new_id) = remap.get(old) {
                    if new_id != u32::MAX {
                        new_fast[new_id as usize] = sz;
                        new_fast_len += 1;
                    }
                }
            }
        }
        self.fast_sizes = new_fast;
        self.fast_len = new_fast_len;

        self.sizes.retain_map(|(id, fs, w, style), sz| {
            let new_id = *remap.get(id.0 as usize)?;
            (new_id != u32::MAX).then_some(((InternId(new_id), fs, w, style), sz))
        });
        self.map.retain_map(|(id, fs, w), sh| {
            let new_id = *remap.get(id.0 as usize)?;
            (new_id != u32::MAX).then_some(((InternId(new_id), fs, w), sh))
        });
        self.wrapped.retain_map(|(id, fs, w, style), mut lines| {
            let new_id = *remap.get(id.0 as usize)?;
            if new_id == u32::MAX {
                return None;
            }
            for lid in &mut lines {
                let nl = *remap.get(lid.0 as usize)?;
                if nl == u32::MAX {
                    return None;
                }
                *lid = InternId(nl);
            }
            Some(((InternId(new_id), fs, w, style), lines))
        });
        let old_ellipsized = core::mem::take(&mut self.ellipsized);
        for ((id, fs, w, style), out_id) in old_ellipsized {
            let (Some(&new_id), Some(&new_out)) =
                (remap.get(id.0 as usize), remap.get(out_id.0 as usize))
            else {
                continue;
            };
            if new_id != u32::MAX && new_out != u32::MAX {
                self.ellipsized
                    .insert((InternId(new_id), fs, w, style), InternId(new_out));
            }
        }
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
        self.measure_editor_styled(text, font_size, false, false)
    }

    /// Measure an editor fragment using the same emphasis as the painted run.
    #[doc(hidden)]
    pub fn measure_editor_styled(
        &self,
        text: &str,
        font_size: f32,
        bold: bool,
        italic: bool,
    ) -> Size {
        const MAX_BYTES: usize = 2 * 1024 * 1024;
        const MAX_FRAGMENTS: usize = 2048;
        let system = self.active_system();
        let emphasis = if system.has_styled_shaping() {
            (bold, italic)
        } else {
            (false, false)
        };
        let measure = || {
            if emphasis == (false, false) {
                system.measure(text, font_size)
            } else {
                system.measure_styled(text, font_size, emphasis.0, emphasis.1)
            }
        };
        if !system.stable_glyphs() || text.len() > MAX_BYTES {
            return measure();
        }
        let font_bits = font_size.to_bits();
        {
            let editor = self.editor.borrow();
            if editor.font_bits == font_bits && editor.emphasis == emphasis {
                if let Some(&size) = editor.fragments.get(text) {
                    return size;
                }
            }
        }
        let size = measure();
        let mut editor = self.editor.borrow_mut();
        if editor.font_bits != font_bits
            || editor.emphasis != emphasis
            || editor.bytes + text.len() > MAX_BYTES
            || editor.fragments.len() >= MAX_FRAGMENTS
        {
            editor.fragments.clear();
            editor.font_bits = font_bits;
            editor.emphasis = emphasis;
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

    fn emphasis(&self, style: &Style) -> (bool, bool) {
        if (style.text.bold || style.text.italic) && self.active_system().has_styled_shaping() {
            (style.text.bold, style.text.italic)
        } else {
            (false, false)
        }
    }

    pub(crate) fn measure_styled_size(
        &mut self,
        inr: &Interner,
        text: InternId,
        st: &Style,
    ) -> Size {
        let (bold, italic) = self.emphasis(st);
        let fs = st.font_size;
        if !bold && !italic {
            return self.measure_size(inr, text, fs);
        }
        self.cached((text, fs.to_bits(), 0, (bold, italic)), |sys| {
            sys.measure_styled(inr.resolve(text), fs, bold, italic)
        })
    }

    pub(crate) fn measure_styled_wrapped(
        &mut self,
        inr: &Interner,
        text: InternId,
        st: &Style,
        max_w: f32,
    ) -> Size {
        let (bold, italic) = self.emphasis(st);
        let fs = st.font_size;
        if !bold && !italic {
            return self.measure_wrapped_str(inr, text, fs, max_w);
        }
        self.cached(
            (text, fs.to_bits(), max_w.to_bits(), (bold, italic)),
            |sys| sys.measure_wrapped_styled(inr.resolve(text), fs, max_w, bold, italic),
        )
    }

    fn measure_for_style(&self, s: &str, fs: f32, (bold, italic): (bool, bool)) -> f32 {
        if bold || italic {
            self.active_system().measure_styled(s, fs, bold, italic).w
        } else {
            self.measure_any(s, fs)
        }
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
        self.wrap_lines_with_emphasis(inr, text, fs, max_w, (false, false))
    }

    pub(crate) fn wrap_lines_styled(
        &mut self,
        inr: &mut Interner,
        text: InternId,
        st: &Style,
        max_w: f32,
    ) -> &[InternId] {
        self.wrap_lines_with_emphasis(inr, text, st.font_size, max_w, self.emphasis(st))
    }

    fn wrap_lines_with_emphasis(
        &mut self,
        inr: &mut Interner,
        text: InternId,
        fs: f32,
        max_w: f32,
        emphasis: (bool, bool),
    ) -> &[InternId] {
        let key = (text, fs.to_bits(), max_w.to_bits(), emphasis);
        if self.wrapped.get(&key).is_none() {
            let lines = wrap_lines(inr.resolve(text), max_w, |s| {
                self.measure_for_style(s, fs, emphasis)
            });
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
        st: &Style,
        max_w: f32,
    ) -> InternId {
        let fs = st.font_size;
        let emphasis = self.emphasis(st);
        let key = (text, fs.to_bits(), max_w.to_bits(), emphasis);
        if let Some(&id) = self.ellipsized.get(&key) {
            return id;
        }
        let full = inr.resolve(text);
        let line = full.split('\n').next().unwrap_or("");
        let id = if line.len() == full.len() && self.measure_for_style(line, fs, emphasis) <= max_w
        {
            text
        } else {
            // Three dots: the built-in font has no ellipsis glyph.
            let suffix = ["...", "..", "."]
                .into_iter()
                .find(|suffix| self.measure_for_style(suffix, fs, emphasis) <= max_w)
                .unwrap_or("");
            let ends: Vec<usize> = line
                .char_indices()
                .map(|(i, _)| i)
                .chain([line.len()])
                .collect();
            let keep = ends.partition_point(|&end| {
                self.measure_for_style(
                    &alloc::format!("{}{suffix}", line[..end].trim_end()),
                    fs,
                    emphasis,
                ) <= max_w
            });
            let end = ends[keep.saturating_sub(1)];
            let short = alloc::format!("{}{suffix}", line[..end].trim_end());
            inr.get_or_intern(&short)
        };
        if self.ellipsized.len() >= 1024 {
            self.ellipsized.clear();
        }
        self.ellipsized.insert(key, id);
        id
    }

    #[inline]
    fn cached(&mut self, key: SizeKey, f: impl FnOnce(&dyn TextSystem) -> Size) -> Size {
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
            if sz.w.is_nan() {
                return sz;
            }
            if idx >= self.fast_sizes.len() {
                self.fast_sizes.resize(idx + 1, Size::new(f32::NAN, 0.0));
            }
            self.fast_sizes[idx] = sz;
            self.fast_len += 1;
            return sz;
        }
        self.cached((text, fs_bits, 0, (false, false)), |sys| {
            sys.measure(inr.resolve(text), fs)
        })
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
        if key.1 == self.fast_fs && !sh.size.w.is_nan() {
            let idx = text.0 as usize;
            if idx >= self.fast_sizes.len() {
                self.fast_sizes.resize(idx + 1, Size::new(f32::NAN, 0.0));
            }
            if self.fast_sizes[idx].w.is_nan() {
                self.fast_len += 1;
            }
            self.fast_sizes[idx] = sh.size;
        } else if key.1 != self.fast_fs {
            self.sizes
                .insert((key.0, key.1, key.2, (false, false)), sh.size);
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
        self.cached((text, fs.to_bits(), 0, (false, false)), |_| {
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
        self.cached(
            (text, fs.to_bits(), max_w.to_bits(), (false, false)),
            |sys| sys.measure_wrapped(inr.resolve(text), fs, max_w),
        )
    }
}
