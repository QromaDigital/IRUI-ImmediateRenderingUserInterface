//! Real text shaping backend (feature `shaped-text`): cosmic-text for
//! measurement (HarfBuzz-class shaping with system-font fallback) and swash
//! for glyph rasterization. Install with `App::set_text_system(Rc::new(
//! CosmicTextSystem::new()))`; the CPU renderer and the wgpu glyph atlas then
//! draw real glyphs instead of the built-in 5×7 bitmap font.
//!
//! `FontSystem::new()` scans system fonts (up to ~1s) — create once, share.

use cosmic_text::{
    Attrs, AttrsList, Buffer, CacheKey, FontSystem, Metrics, ShapeLine, ShapeWord, Shaping,
    SwashCache, Wrap,
};
use irui_core::core::{fnv1a, FastMap, GlyphImage, GlyphRef, OutlineCmd, Size, TextSystem};
use std::sync::Mutex;

const MAX_RASTER_KEYS: usize = 4096;
const MAX_SHAPED_RUNS: usize = 2048;
const MAX_WORDS: usize = 2048;
const MAX_WORD_BYTES: usize = 64;

struct AsciiWords {
    attrs: AttrsList,
    line: ShapeLine,
    words: FastMap<String, ShapeWord>,
}

impl AsciiWords {
    fn new(fs: &mut FontSystem, buffer: &mut Buffer) -> Self {
        let attrs = Attrs::new();
        buffer.set_text(" ", &attrs, Shaping::Advanced, None);
        let line = buffer.line_shape(fs, 0).expect("single ASCII span").clone();
        Self {
            attrs: AttrsList::new(&attrs),
            line,
            words: FastMap::default(),
        }
    }

    fn write_word(&mut self, fs: &mut FontSystem, token: &str, offset: usize, index: usize) {
        let span = &mut self.line.spans[0];
        let blank = token == " ";
        let shaped = if let Some(shaped) = self.words.get(token) {
            shaped
        } else {
            if self.words.len() >= MAX_WORDS {
                self.words.clear();
            }
            let shaped = ShapeWord::new(
                fs,
                token,
                &self.attrs,
                0..token.len(),
                span.level,
                blank,
                Shaping::Advanced,
            );
            self.words.entry(token.to_owned()).or_insert(shaped)
        };
        if index == span.words.len() {
            span.words.push(shaped.clone());
        } else {
            span.words[index].blank = blank;
            span.words[index].glyphs.clone_from(&shaped.glyphs);
        }
        for glyph in &mut span.words[index].glyphs {
            glyph.start += offset;
            glyph.end += offset;
        }
    }

    fn shape(&mut self, fs: &mut FontSystem, text: &str) -> Option<&ShapeLine> {
        let mut start = 0;
        let mut count = 0;
        for (end, _) in unicode_linebreak::linebreaks(text) {
            if end < text.len()
                && text.as_bytes()[end - 1].is_ascii_punctuation()
                && text.as_bytes()[end].is_ascii_punctuation()
            {
                return None;
            }
            let word = text[start..end].trim_end_matches(' ');
            if word.len() > MAX_WORD_BYTES {
                return None;
            }
            if !word.is_empty() {
                self.write_word(fs, word, start, count);
                count += 1;
                start += word.len();
            }
            while start < end {
                self.write_word(fs, " ", start, count);
                count += 1;
                start += 1;
            }
        }
        self.line.spans[0].words.truncate(count);
        Some(&self.line)
    }
}

#[derive(Clone, Copy)]
struct ShapedGlyphSlot {
    x: f32,
    y: f32,
    key: CacheKey,
    key_u64: u64,
    ch: char,
}

#[derive(Clone)]
struct CachedAsciiGlyph {
    width: u32,
    height: u32,
    left: i32,
    top: i32,
    advance: f32,
    alpha: Vec<u8>,
}

struct Inner {
    fs: FontSystem,
    cache: SwashCache,
    scratch_buf: Buffer,
    ascii_words: Option<AsciiWords>,
    glyph_keys: FastMap<(char, u32), Option<(CacheKey, f32)>>,
    run_cache: FastMap<(u64, u32), (String, Vec<ShapedGlyphSlot>)>,
    scratch_alpha: Vec<u8>,
    ascii_caches: Vec<(u32, Vec<Option<Option<CachedAsciiGlyph>>>)>,
}

/// Text system backed by cosmic-text: real shaping, system font fallback and swash rasterization.
pub struct CosmicTextSystem {
    inner: Mutex<Inner>,
}

#[inline]
fn hash_cache_key(key: &CacheKey) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut fh = irui_core::core::FastHasher::default();
    key.hash(&mut fh);
    fh.finish()
}

impl CosmicTextSystem {
    /// Scans system fonts, which can take up to a second. Create once and share.
    pub fn new() -> Self {
        let mut fs = FontSystem::new();
        let scratch_buf = Buffer::new(&mut fs, Metrics::new(14.0, 14.0 * 1.25));
        Self {
            inner: Mutex::new(Inner {
                fs,
                cache: SwashCache::new(),
                scratch_buf,
                ascii_words: None,
                glyph_keys: FastMap::default(),
                run_cache: FastMap::default(),
                scratch_alpha: Vec::new(),
                ascii_caches: Vec::new(),
            }),
        }
    }

    fn glyph_key(inner: &mut Inner, ch: char, px: f32) -> Option<(CacheKey, f32)> {
        let id = (ch, px.to_bits());
        if let Some(&mapped) = inner.glyph_keys.get(&id) {
            return mapped;
        }
        let mut text = [0; 4];
        Self::shape_into_scratch(
            inner,
            ch.encode_utf8(&mut text),
            px,
            Wrap::None,
            1_000_000.0,
        );
        let mapped = inner.scratch_buf.layout_runs().next().and_then(|run| {
            let g = run.glyphs.first()?;
            let (key, _, _) = CacheKey::new(
                g.font_id,
                g.glyph_id,
                px,
                (0.0, 0.0),
                g.font_weight,
                g.cache_key_flags,
            );
            Some((key, g.w))
        });
        if inner.glyph_keys.len() == MAX_RASTER_KEYS {
            inner.glyph_keys.clear();
        }
        inner.glyph_keys.insert(id, mapped);
        mapped
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("cosmic-text lock poisoned")
    }

    fn ascii_line<'inner>(
        inner: &'inner mut Inner,
        text: &str,
        px: f32,
    ) -> Option<&'inner ShapeLine> {
        if !(px > 0.0 && px * 1.25 <= 1_000_000.0)
            || !text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
        {
            return None;
        }
        let Inner {
            fs,
            scratch_buf,
            ascii_words,
            ..
        } = inner;
        if text.as_bytes().contains(&b' ') {
            if let Some(line) = ascii_words
                .get_or_insert_with(|| AsciiWords::new(fs, scratch_buf))
                .shape(fs, text)
            {
                return Some(line);
            }
        }
        scratch_buf.set_text(text, &Attrs::new(), Shaping::Advanced, None);
        scratch_buf.line_shape(fs, 0)
    }

    fn measure_inner(&self, text: &str, font_size: f32, max_w: Option<f32>) -> Size {
        if text.is_empty() && max_w.is_none() {
            return Size::new(0.0, font_size * 1.25);
        }
        let (wrap, limit) = match max_w {
            Some(w) if w > 0.0 => (Wrap::Word, w),
            _ => (Wrap::None, 1_000_000.0),
        };
        let mut inner = self.lock();
        let line_height = font_size * 1.25;
        if wrap == Wrap::None {
            if let Some(line) = Self::ascii_line(&mut inner, text, font_size) {
                // shortcut: single unwrapped LTR line; bidirectional text needs visual ordering.
                // Keep Cosmic Text's per-word and per-span addition order without positioning glyphs.
                let width = line
                    .spans
                    .iter()
                    .map(|span| {
                        span.words
                            .iter()
                            .map(|word| word.width(font_size))
                            .sum::<f32>()
                    })
                    .sum::<f32>();
                return Size::new(width.max(0.0), line_height);
            }
        }
        Self::shape_into_scratch(&mut inner, text, font_size, wrap, limit);
        let (w, h) = Self::measure_buf(&inner.scratch_buf, font_size);
        Size::new(if wrap == Wrap::Word { w.min(limit) } else { w }, h)
    }

    fn shape_into_scratch(inner: &mut Inner, text: &str, font_size: f32, wrap: Wrap, width: f32) {
        let Inner {
            fs, scratch_buf, ..
        } = inner;
        scratch_buf.set_metrics_and_size(
            Metrics::new(font_size, font_size * 1.25),
            Some(width),
            Some(1_000_000.0),
        );
        scratch_buf.set_wrap(wrap);
        scratch_buf.set_text(text, &Attrs::new(), Shaping::Advanced, None);
        scratch_buf.shape_until_scroll(fs, false);
    }

    fn measure_buf(buf: &Buffer, font_size: f32) -> (f32, f32) {
        let (mut w, mut lines) = (0.0f32, 0usize);
        for run in buf.layout_runs() {
            w = w.max(run.line_w);
            lines += 1;
        }
        (w, font_size * 1.25 * lines.max(1) as f32)
    }

    fn ensure_shaped_run(inner: &mut Inner, text: &str, px: f32) -> (u64, u32) {
        let px_bits = px.to_bits();
        let run_key = (fnv1a(0xcbf2_9ce4_8422_2325, text.as_bytes()), px_bits);
        let hit = inner
            .run_cache
            .get(&run_key)
            .is_some_and(|(cached_text, _)| cached_text == text);
        if !hit {
            let mut slots = Vec::new();
            let mut collect = |glyphs: &[cosmic_text::LayoutGlyph]| {
                slots.reserve(glyphs.len());
                for g in glyphs {
                    let phys = g.physical((0.0, 0.0), 1.0);
                    let key = phys.cache_key;
                    let key_u64 = hash_cache_key(&key);
                    let ch = text
                        .get(g.start..g.end)
                        .and_then(|s| s.chars().next())
                        .unwrap_or(' ');
                    slots.push(ShapedGlyphSlot {
                        x: phys.x as f32,
                        y: phys.y as f32,
                        key,
                        key_u64,
                        ch,
                    });
                }
            };
            let hinting = inner.scratch_buf.hinting();
            if let Some(line) = Self::ascii_line(inner, text, px) {
                for run in line.layout(px, Some(1_000_000.0), Wrap::None, None, None, hinting) {
                    collect(&run.glyphs);
                }
            } else {
                Self::shape_into_scratch(inner, text, px, Wrap::None, 1_000_000.0);
                for run in inner.scratch_buf.layout_runs() {
                    collect(run.glyphs);
                }
            }
            if inner.run_cache.len() >= MAX_SHAPED_RUNS {
                inner.run_cache.clear();
            }
            inner.run_cache.insert(run_key, (text.to_owned(), slots));
        }
        run_key
    }
}

impl Default for CosmicTextSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl TextSystem for CosmicTextSystem {
    fn stable_glyphs(&self) -> bool {
        true
    }

    fn has_shaped_runs(&self) -> bool {
        true
    }

    #[allow(clippy::type_complexity)]
    fn for_each_shaped_glyph(
        &self,
        text: &str,
        px: f32,
        f: &mut dyn FnMut(f32, f32, u64, Option<GlyphRef<'_>>, char),
    ) {
        if text.is_empty() {
            return;
        }
        let mut inner = self.lock();
        let run_key = Self::ensure_shaped_run(&mut inner, text, px);
        let Inner {
            fs,
            cache,
            scratch_alpha,
            run_cache,
            ..
        } = &mut *inner;
        let slots = &run_cache[&run_key].1;
        for slot in slots {
            if cache.image_cache.len() >= MAX_RASTER_KEYS
                && !cache.image_cache.contains_key(&slot.key)
            {
                cache.image_cache.clear();
            }
            let Some(img) = cache.get_image(fs, slot.key).as_ref() else {
                f(slot.x, slot.y, slot.key_u64, None, slot.ch);
                continue;
            };
            let (w, h) = (img.placement.width, img.placement.height);
            let n = (w * h) as usize;
            let alpha: &[u8] = if img.data.len() == n {
                &img.data
            } else if img.data.len() == n * 4 {
                scratch_alpha.clear();
                scratch_alpha.extend(
                    img.data
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|p| p[0].max(p[1]).max(p[2])),
                );
                scratch_alpha.as_slice()
            } else {
                f(slot.x, slot.y, slot.key_u64, None, slot.ch);
                continue;
            };
            f(
                slot.x,
                slot.y,
                slot.key_u64,
                Some(GlyphRef {
                    width: w,
                    height: h,
                    left: img.placement.left,
                    top: img.placement.top,
                    advance: 0.0,
                    alpha,
                }),
                slot.ch,
            );
        }
    }

    fn for_each_shaped_glyph_keys(
        &self,
        text: &str,
        px: f32,
        f: &mut dyn FnMut(f32, f32, u64, char) -> bool,
    ) -> bool {
        if text.is_empty() {
            return true;
        }
        let mut inner = self.lock();
        let run_key = Self::ensure_shaped_run(&mut inner, text, px);
        for slot in &inner.run_cache[&run_key].1 {
            if !f(slot.x, slot.y, slot.key_u64, slot.ch) {
                return false;
            }
        }
        true
    }

    fn for_each_glyph(&self, text: &str, px: f32, f: &mut dyn FnMut(char, Option<GlyphRef<'_>>)) {
        let mut inner = self.lock();
        if text.is_ascii() {
            let px_bits = px.to_bits();
            let slot = if let Some(pos) = inner.ascii_caches.iter().position(|(k, _)| *k == px_bits)
            {
                pos
            } else {
                if inner.ascii_caches.len() >= 8 {
                    inner.ascii_caches.remove(0);
                }
                inner.ascii_caches.push((px_bits, vec![None; 128]));
                inner.ascii_caches.len() - 1
            };
            for &b in text.as_bytes() {
                let idx = b as usize;
                let ch = b as char;
                if inner.ascii_caches[slot].1[idx].is_none() {
                    let entry = Self::glyph_key(&mut inner, ch, px).and_then(|(key, advance)| {
                        let Inner { fs, cache, .. } = &mut *inner;
                        if cache.image_cache.len() >= MAX_RASTER_KEYS
                            && !cache.image_cache.contains_key(&key)
                        {
                            cache.image_cache.clear();
                        }
                        let img = cache.get_image(fs, key).as_ref()?;
                        let (w, h) = (img.placement.width, img.placement.height);
                        let n = (w * h) as usize;
                        let alpha = if img.data.len() == n {
                            img.data.clone()
                        } else if img.data.len() == n * 4 {
                            img.data
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .map(|p| p[0].max(p[1]).max(p[2]))
                                .collect()
                        } else {
                            return None;
                        };
                        Some(CachedAsciiGlyph {
                            width: w,
                            height: h,
                            left: img.placement.left,
                            top: img.placement.top,
                            advance,
                            alpha,
                        })
                    });
                    inner.ascii_caches[slot].1[idx] = Some(entry);
                }
                match inner.ascii_caches[slot].1[idx]
                    .as_ref()
                    .and_then(|o| o.as_ref())
                {
                    Some(g) => f(
                        ch,
                        Some(GlyphRef {
                            width: g.width,
                            height: g.height,
                            left: g.left,
                            top: g.top,
                            advance: g.advance,
                            alpha: &g.alpha,
                        }),
                    ),
                    None => f(ch, None),
                }
            }
            return;
        }
        for ch in text.chars() {
            let Some((key, advance)) = Self::glyph_key(&mut inner, ch, px) else {
                f(ch, None);
                continue;
            };
            let Inner {
                fs,
                cache,
                scratch_alpha,
                ..
            } = &mut *inner;
            if cache.image_cache.len() >= MAX_RASTER_KEYS && !cache.image_cache.contains_key(&key) {
                cache.image_cache.clear();
            }
            let Some(img) = cache.get_image(fs, key).as_ref() else {
                f(ch, None);
                continue;
            };
            let (w, h) = (img.placement.width, img.placement.height);
            let n = (w * h) as usize;
            let alpha: &[u8] = if img.data.len() == n {
                &img.data
            } else if img.data.len() == n * 4 {
                scratch_alpha.clear();
                scratch_alpha.extend(
                    img.data
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|p| p[0].max(p[1]).max(p[2])),
                );
                scratch_alpha.as_slice()
            } else {
                f(ch, None);
                continue;
            };
            f(
                ch,
                Some(GlyphRef {
                    width: w,
                    height: h,
                    left: img.placement.left,
                    top: img.placement.top,
                    advance,
                    alpha,
                }),
            );
        }
    }

    fn glyph_outline(&self, ch: char, px: f32) -> Option<(f32, Vec<OutlineCmd>)> {
        use cosmic_text::Command;
        let mut inner = self.lock();
        let (key, advance) = Self::glyph_key(&mut inner, ch, px)?;
        let Inner { fs, cache, .. } = &mut *inner;
        let out = cache
            .get_outline_commands(fs, key)?
            .iter()
            .map(|c| match c {
                Command::MoveTo(p) => OutlineCmd::MoveTo(p.x, -p.y),
                Command::LineTo(p) => OutlineCmd::LineTo(p.x, -p.y),
                Command::QuadTo(c, p) => OutlineCmd::QuadTo(c.x, -c.y, p.x, -p.y),
                Command::CurveTo(c1, c2, p) => {
                    OutlineCmd::CubicTo(c1.x, -c1.y, c2.x, -c2.y, p.x, -p.y)
                }
                Command::Close => OutlineCmd::Close,
            })
            .collect();
        Some((advance, out))
    }

    fn measure(&self, text: &str, font_size: f32) -> Size {
        self.measure_inner(text, font_size, None)
    }

    fn measure_wrapped(&self, text: &str, font_size: f32, max_w: f32) -> Size {
        self.measure_inner(text, font_size, (max_w > 0.0).then_some(max_w))
    }

    fn glyph(&self, ch: char, px: f32) -> Option<GlyphImage> {
        let mut inner = self.lock();
        let (key, advance) = Self::glyph_key(&mut inner, ch, px)?;
        let Inner { fs, cache, .. } = &mut *inner;
        if cache.image_cache.len() >= MAX_RASTER_KEYS && !cache.image_cache.contains_key(&key) {
            cache.image_cache.clear();
        }
        let img = cache.get_image(fs, key).as_ref()?;
        let (w, h) = (img.placement.width, img.placement.height);
        let alpha = if img.data.len() == (w * h) as usize {
            img.data.clone()
        } else if img.data.len() == (w * h * 4) as usize {
            img.data
                .chunks(4)
                .map(|p| p[0].max(p[1]).max(p[2]))
                .collect()
        } else {
            return None;
        };
        Some(GlyphImage {
            width: w,
            height: h,
            left: img.placement.left,
            top: img.placement.top,
            advance,
            alpha,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_cache_preserves_pixels_and_distinguishes_sizes() {
        let sys = CosmicTextSystem::new();
        let (cold, warm, larger) = (
            sys.glyph('É', 14.0).unwrap(),
            sys.glyph('É', 14.0).unwrap(),
            sys.glyph('É', 21.0).unwrap(),
        );
        assert!(
            cold.alpha == warm.alpha
                && (cold.advance, cold.left, cold.top) == (warm.advance, warm.left, warm.top)
                && larger.advance > cold.advance
        );
        {
            let mut inner = sys.inner.lock().unwrap();
            assert_eq!(inner.glyph_keys.len(), 2);
            for s in 0..4094 {
                inner.glyph_keys.insert((' ', s), None);
            }
            CosmicTextSystem::glyph_key(&mut inner, 'W', 14.0).unwrap();
            assert_eq!(inner.glyph_keys.len(), 1);
        }
    }

    #[test]
    fn raster_cache_only_resets_on_a_new_key_at_capacity() {
        let sys = CosmicTextSystem::new();
        let image = sys.glyph('A', 16.0).unwrap();
        {
            let mut inner = sys.inner.lock().unwrap();
            let key = *inner.cache.image_cache.keys().next().unwrap();
            for n in 0..MAX_RASTER_KEYS - 1 {
                inner.cache.image_cache.insert(
                    CacheKey {
                        font_size_bits: n as u32,
                        ..key
                    },
                    None,
                );
            }
        }
        assert_eq!(sys.glyph('A', 16.0).unwrap().alpha, image.alpha);
        assert_eq!(
            sys.inner.lock().unwrap().cache.image_cache.len(),
            MAX_RASTER_KEYS
        );
        assert!(
            sys.glyph('A', 17.0).is_some()
                && sys.inner.lock().unwrap().cache.image_cache.len() == 1
        );
    }

    #[test]
    fn cosmic_measures_and_rasterizes() {
        let sys = CosmicTextSystem::new();
        let size = sys.measure("Hello, IRUI!", 16.0);
        assert!(
            size.w > 40.0
                && size.h >= 20.0
                && sys.measure("WWWW", 16.0).w > sys.measure("iiii", 16.0).w * 2.0
        );
        let g = sys.glyph('A', 32.0).unwrap();
        assert!(
            g.width > 0
                && g.height > 0
                && g.advance > 0.0
                && g.alpha.len() == (g.width * g.height) as usize
                && g.alpha.iter().any(|&a| a > 128)
        );
        assert!(sys
            .glyph(' ', 16.0)
            .is_none_or(|g| g.alpha.iter().all(|&a| a == 0)));
        let (adv, cmds) = sys.glyph_outline('A', 32.0).unwrap();
        assert!(
            adv > 0.0
                && cmds.iter().any(|c| matches!(c, OutlineCmd::Close))
                && cmds.iter().any(|c| matches!(c, OutlineCmd::MoveTo(..)))
        );
    }

    #[test]
    fn single_line_measurement_matches_the_full_layout() {
        let system = CosmicTextSystem::new();
        let printable: String = (b' '..=b'~').map(char::from).collect();
        for font_size in [1.5, 14.0, 18.75, 128.0] {
            for text in [
                "",
                "   ",
                "  01-23 + 45  ",
                "AVATAR office efficient",
                "row 1999: value 42",
                printable.as_str(),
                "one\r\ntwo",
                "a\tb",
                "en العربية",
            ] {
                let measured = system.measure(text, font_size);
                let mut inner = system.lock();
                CosmicTextSystem::shape_into_scratch(
                    &mut inner,
                    text,
                    font_size,
                    Wrap::None,
                    1_000_000.0,
                );
                let (width, height) = CosmicTextSystem::measure_buf(&inner.scratch_buf, font_size);
                assert_eq!(
                    measured,
                    Size::new(width, height),
                    "{text:?} at {font_size}"
                );
            }
        }
    }

    #[test]
    fn reused_words_match_full_glyph_positions_and_keys() {
        let system = CosmicTextSystem::new();
        let mut inner = system.lock();
        for px in [13.25, 18.0, 41.5] {
            for text in [
                "AVATAR office efficient",
                "  office  AVATAR   ",
                "a longer prefix office AVATAR",
                "a ( b )  12.34  12:34 - next",
                "!= |> -> foo-bar/baz ...",
                "abc\t123",
                "abc \u{627}\u{644} 123",
                "123 \u{5d0}\u{5d1} (abc)",
                "\u{301} office\nAVATAR",
                &format!("{} office", "a".repeat(MAX_WORD_BYTES + 1)),
            ] {
                let key = CosmicTextSystem::ensure_shaped_run(&mut inner, text, px);
                CosmicTextSystem::shape_into_scratch(&mut inner, text, px, Wrap::None, 1_000_000.0);
                let mut expected = inner.scratch_buf.layout_runs().flat_map(|run| run.glyphs);
                for slot in &inner.run_cache[&key].1 {
                    let glyph = expected.next().expect(text);
                    let physical = glyph.physical((0.0, 0.0), 1.0);
                    assert_eq!(slot.key, physical.cache_key, "{text}");
                    assert_eq!(
                        (slot.x, slot.y),
                        (physical.x as f32, physical.y as f32),
                        "{text}"
                    );
                    assert_eq!(
                        slot.ch,
                        text.get(glyph.start..glyph.end)
                            .and_then(|cluster| cluster.chars().next())
                            .unwrap_or(' '),
                        "{text}"
                    );
                }
                assert!(expected.next().is_none(), "{text}");
            }
        }
    }

    #[test]
    fn shaped_glyph_keys_match_rasterized_runs_and_stop_on_a_miss() {
        let system = CosmicTextSystem::new();
        for text in ["AVATAR office", "e\u{301} العربية", "one\r\ntwo"] {
            let mut rasterized = Vec::new();
            system.for_each_shaped_glyph(text, 14.0, &mut |x, y, key, _, ch| {
                rasterized.push((x, y, key, ch));
            });
            let mut keys = Vec::new();
            assert!(
                system.for_each_shaped_glyph_keys(text, 14.0, &mut |x, y, key, ch| {
                    keys.push((x, y, key, ch));
                    true
                })
            );
            assert_eq!(keys, rasterized);

            let mut calls = 0;
            assert!(
                !system.for_each_shaped_glyph_keys(text, 14.0, &mut |_, _, _, _| {
                    calls += 1;
                    false
                })
            );
            assert_eq!(calls, 1);
        }
    }
}
