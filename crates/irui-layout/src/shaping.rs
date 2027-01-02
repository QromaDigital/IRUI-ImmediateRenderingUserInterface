//! Real text shaping backend (feature `shaped-text`): cosmic-text for
//! measurement (HarfBuzz-class shaping with system-font fallback) and swash
//! for glyph rasterization. Install with `App::set_text_system(Rc::new(
//! CosmicTextSystem::new()))`; the CPU renderer and the wgpu glyph atlas then
//! draw real glyphs instead of the built-in 5×7 bitmap font.
//!
//! `FontSystem::new()` scans system fonts (up to ~1s) — create once, share.

use cosmic_text::{
    Attrs, AttrsList, Buffer, CacheKey, Ellipsize, FontSystem, LayoutLine, Metrics, ShapeBuffer,
    ShapeLine, ShapeSpan, ShapeWord, Shaping, Style as FontStyle, SwashCache, Weight, Wrap,
};
use irui_core::core::{
    fnv1a, FastMap, GlyphImage, GlyphRef, OutlineCmd, ShapedGlyph, Size, TextSystem,
};
use std::sync::Mutex;
use unicode_bidi::{BidiClass, BidiInfo};

const MAX_RASTER_KEYS: usize = 256;
const MAX_SHAPED_RUNS: usize = 4;
const MAX_WORDS_PER_GEN: usize = 48;
const MAX_WORD_BYTES: usize = 64;

#[derive(Default)]
struct DirectionalSpans {
    by_direction: [FastMap<String, ShapeSpan>; 4],
    bytes: usize,
    count: usize,
}

impl DirectionalSpans {
    fn width(&mut self, fs: &mut FontSystem, text: &str, px: f32) -> Option<f32> {
        const MAX_BYTES: usize = 32 * 1024;
        const MAX_SPANS: usize = 128;
        let bidi = BidiInfo::new(text, None);
        let [paragraph] = bidi.paragraphs.as_slice() else {
            return None;
        };
        if bidi.original_classes.iter().any(|class| {
            matches!(
                class,
                BidiClass::B
                    | BidiClass::S
                    | BidiClass::BN
                    | BidiClass::LRE
                    | BidiClass::RLE
                    | BidiClass::LRO
                    | BidiClass::RLO
                    | BidiClass::PDF
                    | BidiClass::LRI
                    | BidiClass::RLI
                    | BidiClass::FSI
                    | BidiClass::PDI
            )
        }) {
            return None;
        }
        let levels = bidi.reordered_levels(paragraph, paragraph.range.clone());
        let rtl = paragraph.level.is_rtl();
        let attrs = AttrsList::new(&Attrs::new());
        let mut width = 0.0;
        let mut start = 0;
        for end in 1..=levels.len() {
            let level = levels[start];
            if end < levels.len() && levels[end] == level {
                continue;
            }
            let fragment = &text[start..end];
            let direction = 2 * usize::from(rtl) + usize::from(level.is_rtl());
            let span = if let Some(span) = self.by_direction[direction].get(fragment) {
                span
            } else {
                if fragment.len() > MAX_BYTES {
                    return None;
                }
                if self.count >= MAX_SPANS || self.bytes + fragment.len() > MAX_BYTES {
                    *self = Self::default();
                }
                let span = ShapeSpan::new(
                    fs,
                    fragment,
                    &attrs,
                    0..fragment.len(),
                    rtl,
                    level,
                    Shaping::Advanced,
                );
                self.count += 1;
                self.bytes += fragment.len();
                self.by_direction[direction]
                    .entry(fragment.to_owned())
                    .or_insert(span)
            };
            let widths = span.words.iter().map(|word| word.width(px));
            width += if rtl == level.is_rtl() {
                widths.sum::<f32>()
            } else {
                widths.rev().sum::<f32>()
            };
            start = end;
        }
        Some(width)
    }
}

struct AsciiWords {
    attrs: AttrsList,
    line: ShapeLine,
    cur_words: FastMap<String, ShapeWord>,
    prev_words: FastMap<String, ShapeWord>,
}

impl AsciiWords {
    fn new(fs: &mut FontSystem, buffer: &mut Buffer) -> Self {
        let attrs = Attrs::new();
        buffer.set_text(" ", &attrs, Shaping::Advanced, None);
        let line = buffer.line_shape(fs, 0).expect("single ASCII span").clone();
        Self {
            attrs: AttrsList::new(&attrs),
            line,
            cur_words: FastMap::default(),
            prev_words: FastMap::default(),
        }
    }

    fn rotate_if_full(&mut self) {
        if self.cur_words.len() >= MAX_WORDS_PER_GEN {
            self.prev_words = std::mem::take(&mut self.cur_words);
            if self.prev_words.capacity() > MAX_WORDS_PER_GEN * 4 {
                self.prev_words.shrink_to_fit();
            }
        }
    }

    fn write_word(&mut self, fs: &mut FontSystem, token: &str, offset: usize, index: usize) {
        let blank = token == " ";
        if !self.cur_words.contains_key(token) {
            if let Some((k, v)) = self.prev_words.remove_entry(token) {
                self.rotate_if_full();
                self.cur_words.insert(k, v);
            } else {
                self.rotate_if_full();
                let level = self.line.spans[0].level;
                let shaped = ShapeWord::new(
                    fs,
                    token,
                    &self.attrs,
                    0..token.len(),
                    level,
                    blank,
                    Shaping::Advanced,
                );
                self.cur_words.insert(token.to_owned(), shaped);
            }
        }
        let span = &mut self.line.spans[0];
        let shaped = &self.cur_words[token];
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
    ch: char,
}

struct RunCacheEntry {
    key: (u64, u32, u8),
    text: String,
    slots: Vec<ShapedGlyphSlot>,
}

#[derive(Default)]
struct RunCache {
    entries: Vec<RunCacheEntry>,
    next_evict: usize,
}

impl RunCache {
    #[inline]
    fn find(&self, key: (u64, u32, u8), text: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.key == key && e.text == text)
    }

    fn alloc_slot(&mut self, key: (u64, u32, u8), text: &str) -> usize {
        if self.entries.len() < MAX_SHAPED_RUNS {
            let idx = self.entries.len();
            self.entries.push(RunCacheEntry {
                key,
                text: text.to_owned(),
                slots: Vec::new(),
            });
            return idx;
        }
        let idx = self.next_evict;
        self.next_evict = (idx + 1) % MAX_SHAPED_RUNS;
        let entry = &mut self.entries[idx];
        entry.key = key;
        entry.text.clear();
        if entry.text.capacity() > 1024 {
            entry.text.shrink_to_fit();
        }
        entry.text.push_str(text);
        entry.slots.clear();
        if entry.slots.capacity() > 256 {
            entry.slots.shrink_to_fit();
        }
        idx
    }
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
    spans: DirectionalSpans,
    layout_scratch: ShapeBuffer,
    layout_lines: Vec<LayoutLine>,
    glyph_keys: FastMap<(char, u32), Option<(CacheKey, f32)>>,
    run_cache: RunCache,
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

#[cfg(windows)]
fn windows_fonts() -> Option<FontSystem> {
    use cosmic_text::fontdb::Database;
    use std::{env, fs, io, path::PathBuf, thread};

    let workers = thread::available_parallelism().ok()?.get().min(6);
    if workers == 1 {
        return None;
    }
    let system = PathBuf::from(env::var_os("SYSTEMROOT")?).join("Fonts");
    let mut directories = vec![system];
    if let Ok(home) = env::var("USERPROFILE") {
        let app_data = PathBuf::from(home).join("AppData");
        for area in ["Local", "Roaming"] {
            directories.push(
                app_data
                    .join(area)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Fonts"),
            );
        }
    }
    let mut files = Vec::new();
    for dir in directories {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for entry in entries {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let path = entry.path();
            if matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("ttf" | "ttc" | "otf" | "otc" | "TTF" | "TTC" | "OTF" | "OTC")
            ) {
                files.push(path);
            }
        }
    }
    if files.len() < workers {
        return None;
    }
    let mut database = Database::new();
    thread::scope(|scope| {
        let mut batches = Vec::new();
        for paths in files.chunks(files.len().div_ceil(workers)) {
            batches.push(
                thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let mut batch = Database::new();
                        for path in paths {
                            batch.load_font_file(path).ok()?;
                        }
                        Some(batch)
                    })
                    .ok()?,
            );
        }
        for batch in batches {
            for face in batch.join().ok()??.faces() {
                database.push_face_info(face.clone());
            }
        }
        Some(())
    })?;
    database.set_monospace_family("Noto Sans Mono");
    database.set_sans_serif_family("Open Sans");
    database.set_serif_family("DejaVu Serif");
    Some(FontSystem::new_with_locale_and_db(
        sys_locale::get_locale()?,
        database,
    ))
}

impl CosmicTextSystem {
    /// Scans system fonts, which can take up to a second. Create once and share.
    pub fn new() -> Self {
        #[cfg(windows)]
        let mut fs = windows_fonts().unwrap_or_else(FontSystem::new);
        #[cfg(not(windows))]
        let mut fs = FontSystem::new();
        let scratch_buf = Buffer::new(&mut fs, Metrics::new(14.0, 14.0 * 1.25));
        Self {
            inner: Mutex::new(Inner {
                fs,
                cache: SwashCache::new(),
                scratch_buf,
                ascii_words: None,
                spans: DirectionalSpans::default(),
                layout_scratch: ShapeBuffer::default(),
                layout_lines: Vec::new(),
                glyph_keys: FastMap::default(),
                run_cache: RunCache::default(),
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
            if text.len() >= 128
                && !text.is_ascii()
                && font_size > 0.0
                && line_height <= 1_000_000.0
            {
                let Inner { fs, spans, .. } = &mut *inner;
                if let Some(width) = spans.width(fs, text, font_size) {
                    return Size::new(width.max(0.0), line_height);
                }
            }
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
        Self::shape_into_scratch_styled(inner, text, font_size, false, false, wrap, width);
    }

    fn shape_into_scratch_styled(
        inner: &mut Inner,
        text: &str,
        font_size: f32,
        bold: bool,
        italic: bool,
        wrap: Wrap,
        width: f32,
    ) {
        let Inner {
            fs, scratch_buf, ..
        } = inner;
        scratch_buf.set_metrics_and_size(
            Metrics::new(font_size, font_size * 1.25),
            Some(width),
            Some(1_000_000.0),
        );
        scratch_buf.set_wrap(wrap);
        let attrs = Attrs::new()
            .weight(if bold { Weight::BOLD } else { Weight::NORMAL })
            .style(if italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            });
        scratch_buf.set_text(text, &attrs, Shaping::Advanced, None);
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

    fn ensure_shaped_run(inner: &mut Inner, text: &str, px: f32) -> usize {
        Self::ensure_shaped_run_styled(inner, text, px, false, false)
    }

    fn ensure_shaped_run_styled(
        inner: &mut Inner,
        text: &str,
        px: f32,
        bold: bool,
        italic: bool,
    ) -> usize {
        let px_bits = px.to_bits();
        let style_bits = u8::from(bold) | (u8::from(italic) << 1);
        let run_key = (
            fnv1a(0xcbf2_9ce4_8422_2325, text.as_bytes()),
            px_bits,
            style_bits,
        );
        if let Some(idx) = inner.run_cache.find(run_key, text) {
            return idx;
        }
        let idx = inner.run_cache.alloc_slot(run_key, text);
        let mut slots = std::mem::take(&mut inner.run_cache.entries[idx].slots);
        let mut collect = |glyphs: &[cosmic_text::LayoutGlyph]| {
            slots.reserve(glyphs.len());
            for g in glyphs {
                let phys = g.physical((0.0, 0.0), 1.0);
                let key = phys.cache_key;
                let ch = text
                    .get(g.start..g.end)
                    .and_then(|s| s.chars().next())
                    .unwrap_or(' ');
                slots.push(ShapedGlyphSlot {
                    x: phys.x as f32,
                    y: phys.y as f32,
                    key,
                    ch,
                });
            }
        };
        let hinting = inner.scratch_buf.hinting();
        let mut scratch = std::mem::take(&mut inner.layout_scratch);
        let mut lines = std::mem::take(&mut inner.layout_lines);
        if !bold && !italic {
            if let Some(line) = Self::ascii_line(inner, text, px) {
                line.layout_to_buffer(
                    &mut scratch,
                    px,
                    Some(1_000_000.0),
                    Wrap::None,
                    Ellipsize::None,
                    None,
                    &mut lines,
                    None,
                    hinting,
                );
                for run in &lines {
                    collect(&run.glyphs);
                }
            } else {
                Self::shape_into_scratch_styled(
                    inner,
                    text,
                    px,
                    false,
                    false,
                    Wrap::None,
                    1_000_000.0,
                );
                for run in inner.scratch_buf.layout_runs() {
                    collect(run.glyphs);
                }
            }
        } else {
            Self::shape_into_scratch_styled(inner, text, px, bold, italic, Wrap::None, 1_000_000.0);
            for run in inner.scratch_buf.layout_runs() {
                collect(run.glyphs);
            }
        }
        inner.layout_scratch = scratch;
        inner.layout_lines = lines;
        inner.run_cache.entries[idx].slots = slots;
        idx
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

    fn has_styled_shaping(&self) -> bool {
        true
    }

    #[allow(clippy::type_complexity)]
    fn for_each_shaped_glyph_styled(
        &self,
        text: &str,
        px: f32,
        bold: bool,
        italic: bool,
        f: &mut dyn FnMut(f32, f32, u64, Option<ShapedGlyph<'_>>, char),
    ) {
        if text.is_empty() {
            return;
        }
        let mut inner = self.lock();
        let run_idx = Self::ensure_shaped_run_styled(&mut inner, text, px, bold, italic);
        let Inner {
            fs,
            cache,
            run_cache,
            ..
        } = &mut *inner;
        let slots = &run_cache.entries[run_idx].slots;
        let mut straight_rgba = Vec::new();
        for slot in slots {
            let key_u64 = hash_cache_key(&slot.key);
            if cache.image_cache.len() >= MAX_RASTER_KEYS
                && !cache.image_cache.contains_key(&slot.key)
            {
                cache.image_cache.clear();
            }
            let Some(img) = cache.get_image(fs, slot.key).as_ref() else {
                f(slot.x, slot.y, key_u64, None, slot.ch);
                continue;
            };
            let (w, h) = (img.placement.width, img.placement.height);
            let n = (w * h) as usize;
            if img.data.len() == n {
                f(
                    slot.x,
                    slot.y,
                    key_u64,
                    Some(ShapedGlyph::Alpha(GlyphRef {
                        width: w,
                        height: h,
                        left: img.placement.left,
                        top: img.placement.top,
                        advance: 0.0,
                        alpha: &img.data,
                    })),
                    slot.ch,
                );
            } else if img.content == cosmic_text::SwashContent::Color && img.data.len() == n * 4 {
                let rgba = if matches!(img.source, swash::scale::Source::ColorOutline(_)) {
                    straight_rgba.clear();
                    straight_rgba.extend_from_slice(&img.data);
                    for pixel in straight_rgba.as_chunks_mut::<4>().0 {
                        let alpha = u32::from(pixel[3]);
                        if alpha > 0 && alpha < 255 {
                            for component in &mut pixel[..3] {
                                *component = ((u32::from(*component) * 255 + alpha / 2) / alpha)
                                    .min(255) as u8;
                            }
                        }
                    }
                    straight_rgba.as_slice()
                } else {
                    img.data.as_slice()
                };
                f(
                    slot.x,
                    slot.y,
                    key_u64,
                    Some(ShapedGlyph::Rgba {
                        width: w,
                        height: h,
                        left: img.placement.left,
                        top: img.placement.top,
                        advance: 0.0,
                        rgba,
                    }),
                    slot.ch,
                );
            } else {
                f(slot.x, slot.y, key_u64, None, slot.ch);
            }
        }
    }

    fn for_each_shaped_glyph_styled_keys(
        &self,
        text: &str,
        px: f32,
        bold: bool,
        italic: bool,
        f: &mut dyn FnMut(f32, f32, u64, char) -> bool,
    ) -> bool {
        if text.is_empty() {
            return true;
        }
        let mut inner = self.lock();
        let run_idx = Self::ensure_shaped_run_styled(&mut inner, text, px, bold, italic);
        for slot in &inner.run_cache.entries[run_idx].slots {
            if !f(slot.x, slot.y, hash_cache_key(&slot.key), slot.ch) {
                return false;
            }
        }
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
        let run_idx = Self::ensure_shaped_run(&mut inner, text, px);
        let Inner {
            fs,
            cache,
            scratch_alpha,
            run_cache,
            ..
        } = &mut *inner;
        let slots = &run_cache.entries[run_idx].slots;
        for slot in slots {
            let key_u64 = hash_cache_key(&slot.key);
            if cache.image_cache.len() >= MAX_RASTER_KEYS
                && !cache.image_cache.contains_key(&slot.key)
            {
                cache.image_cache.clear();
            }
            let Some(img) = cache.get_image(fs, slot.key).as_ref() else {
                f(slot.x, slot.y, key_u64, None, slot.ch);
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
                f(slot.x, slot.y, key_u64, None, slot.ch);
                continue;
            };
            f(
                slot.x,
                slot.y,
                key_u64,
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
        let run_idx = Self::ensure_shaped_run(&mut inner, text, px);
        for slot in &inner.run_cache.entries[run_idx].slots {
            if !f(slot.x, slot.y, hash_cache_key(&slot.key), slot.ch) {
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
                if inner.ascii_caches.len() >= 4 {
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

    fn measure_styled(&self, text: &str, font_size: f32, bold: bool, italic: bool) -> Size {
        if (!bold && !italic) || text.is_empty() {
            return self.measure(text, font_size);
        }
        let mut inner = self.lock();
        Self::shape_into_scratch_styled(
            &mut inner,
            text,
            font_size,
            bold,
            italic,
            Wrap::None,
            1_000_000.0,
        );
        let (width, height) = Self::measure_buf(&inner.scratch_buf, font_size);
        Size::new(width, height)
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
            for s in 0..(MAX_RASTER_KEYS - 2) as u32 {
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
    fn directional_prefixes_match_full_layout() {
        let system = CosmicTextSystem::new();
        for prefix in ["office AV ", "\u{05d0}\u{05d1} "] {
            let base = prefix.repeat(32);
            let suffix = "(fr)- 123 \u{0633}\u{0644}\u{0627}\u{0645} AV \u{05d0}\u{05d1} 42  \t\u{2067}RTL\u{2069}\nnext";
            for (end, _) in suffix.char_indices() {
                let text = format!("{base}{}", &suffix[..end]);
                for px in [13.0, 18.75] {
                    let measured = system.measure(&text, px);
                    let mut inner = system.lock();
                    CosmicTextSystem::shape_into_scratch(
                        &mut inner,
                        &text,
                        px,
                        Wrap::None,
                        1_000_000.0,
                    );
                    let (width, height) = CosmicTextSystem::measure_buf(&inner.scratch_buf, px);
                    assert_eq!(measured, Size::new(width, height), "{text:?} at {px}");
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_discovery_preserves_font_order_and_defaults() {
        let Some(parallel) = windows_fonts() else {
            return;
        };
        let reference = FontSystem::new();
        assert_eq!(parallel.locale(), reference.locale());
        let faces = |system: &FontSystem| {
            system
                .db()
                .faces()
                .map(|face| (face.id, face.index, face.post_script_name.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(faces(&parallel), faces(&reference));
        use cosmic_text::Family;
        for family in [Family::Serif, Family::SansSerif, Family::Monospace] {
            assert_eq!(
                parallel.db().family_name(&family),
                reference.db().family_name(&family)
            );
        }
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
                for slot in &inner.run_cache.entries[key].slots {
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
