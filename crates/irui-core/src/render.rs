//! Scene definition, draw-call batching (GPUI), a wgpu-ready GPU device trait,
//! and the software CPU rasterizer (CPUI) that consumes the *same* scene.
//! Damaged regions only are repainted; everything else keeps its pixels.

use crate::core::*;
use crate::geom::{ceilf, floorf, sqrtf};
use crate::tree::Damage;
use alloc::{sync::Arc, vec::Vec};
#[cfg(feature = "std")]
use std::io::Write;

/// Tightly packed, straight-alpha RGBA8 raster image registered for [`DisplayItem::Image`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageData {
    /// Width in pixels.
    width: u32,
    /// Height in pixels.
    height: u32,
    /// Tightly packed RGBA8 pixel bytes (`width * height * 4`).
    rgba: Arc<[u8]>,
}

impl ImageData {
    /// Creates an image after checking that `rgba.len() == width * height * 4`.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let pixels = width.checked_mul(height)?;
        if pixels == 0 || pixels > CpuRenderer::<Vec<u32>>::MAX_RGBA8_PIXELS {
            return None;
        }
        if usize::try_from(pixels).ok()?.checked_mul(4)? != rgba.len() {
            return None;
        }
        Some(Self {
            width,
            height,
            rgba: rgba.into(),
        })
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Tightly packed, straight-alpha RGBA8 bytes.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// Whether both handles share the same immutable pixel data.
    #[doc(hidden)]
    pub fn shares_pixels(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.rgba, &other.rgba)
    }
}

/// Hash key for looking up registered [`ImageData`] by path without allocating.
#[inline]
pub fn image_key(path: &str) -> u64 {
    fnv1a(0x811c_9dc5, path.as_bytes())
}

/// Optional lookup of registered raster images for [`DisplayItem::Image`].
pub type ImageStore = FastMap<u64, ImageData>;

/// One run of text in the scene.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextItem {
    /// Top-left corner of the text's first line box.
    pub origin: Point,
    /// The text, interned in the frame's [`Interner`].
    pub text: InternId,
    /// Font size in logical pixels.
    pub size: f32,
    /// Text colour.
    pub color: Color,
    /// Synthetic emboldening, preserving the font's original advance.
    pub bold: bool,
    /// Synthetic oblique slant, preserving the font's original advance.
    pub italic: bool,
}

/// One paint operation in the backend-neutral scene, in paint order.
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayItem {
    /// A filled, optionally rounded and bordered rectangle.
    Rect {
        /// Area to fill.
        rect: Rect,
        /// Fill colour.
        color: Color,
        /// Corner radius.
        radius: f32,
        /// One-pixel border colour, if any.
        border: Option<Color>,
    },
    /// A run of text.
    Text(TextItem),
    /// An image loaded from a path, scaled to fill `rect`.
    Image {
        /// Area the image covers.
        rect: Rect,
        /// Image path, interned in the frame's [`Interner`].
        path: InternId,
        /// Corner radius used to clip the image.
        radius: f32,
        /// Alpha multiplier from 0 (transparent) to 255 (opaque).
        opacity: u8,
    },
    /// A rounded-rectangle outline stroke (follows curved corners cleanly).
    Border {
        /// Outer bounds of the border.
        rect: Rect,
        /// Stroke colour.
        color: Color,
        /// Corner radius.
        radius: f32,
        /// Border thickness in pixels.
        width: f32,
    },
    /// An analytic soft drop shadow drawn behind a rounded rectangle.
    Shadow {
        /// Base box casting the shadow.
        rect: Rect,
        /// Corner radius of the casting box.
        radius: f32,
        /// Blur radius in pixels.
        blur: f32,
        /// Shadow tint.
        color: Color,
    },
    /// An anti-aliased rounded line segment (checkmarks, chevrons, charts).
    Line {
        /// Start point.
        a: Point,
        /// End point.
        b: Point,
        /// Stroke width in pixels.
        width: f32,
        /// Stroke colour.
        color: Color,
    },
    /// Push an axis-aligned clipping rectangle onto the render clip stack.
    PushClip {
        /// Clip rectangle.
        rect: Rect,
    },
    /// Pop the most recently pushed clipping rectangle.
    PopClip,
}
impl DisplayItem {
    /// Area the item may paint, for damage tests. Text uses a conservative box, since its width depends on the text system.
    pub fn bounds(&self) -> Rect {
        match self {
            Self::Rect { rect, .. }
            | Self::Image { rect, .. }
            | Self::Border { rect, .. }
            | Self::PushClip { rect, .. } => *rect,
            Self::Shadow { rect, blur, .. } => rect.inflate((*blur).max(1.0)),
            Self::Line { a, b, width, .. } => {
                let pad = (*width * 0.5 + 1.0).max(1.0);
                let x0 = a.x.min(b.x) - pad;
                let y0 = a.y.min(b.y) - pad;
                let x1 = a.x.max(b.x) + pad;
                let y1 = a.y.max(b.y) + pad;
                Rect::new(x0, y0, x1 - x0, y1 - y0)
            }
            Self::Text(t) => Rect::new(t.origin.x, t.origin.y, 400.0, t.size * 1.25),
            Self::PopClip => Rect::EMPTY,
        }
    }
}

/// Deterministic placeholder tint for `DisplayItem::Image` shared by all backends.
pub fn image_tint(path: &str) -> Color {
    let h = fnv1a(0x811c_9dc5, path.as_bytes());
    Color::rgb(
        60 + (h % 140) as u8,
        60 + ((h >> 8) % 140) as u8,
        60 + ((h >> 16) % 140) as u8,
    )
}

/// Default dark canvas background shared across backends (`#14141a`).
pub const DEFAULT_CLEAR: Color = Color::rgb(20, 20, 26);

/// The four 1 px edge strips forming the outline of `r`.
pub fn border_rects(r: Rect) -> [Rect; 4] {
    [
        Rect::new(r.x, r.y, r.w, 1.0),
        Rect::new(r.x, r.bottom() - 1.0, r.w, 1.0),
        Rect::new(r.x, r.y, 1.0, r.h),
        Rect::new(r.right() - 1.0, r.y, 1.0, r.h),
    ]
}

fn for_each_char_cell(
    rows: &[u8; 7],
    x: f32,
    y: f32,
    adv: f32,
    rh: f32,
    mut f: impl FnMut(f32, f32, f32, f32),
) {
    let cw = adv / 5.0;
    for (row, &bits) in rows.iter().enumerate() {
        if bits == 0 {
            continue;
        }
        for col in 0..5 {
            if bits & (1u8 << (4 - col)) != 0 {
                f(
                    x + col as f32 * cw,
                    y + row as f32 * rh,
                    cw * 0.85,
                    rh * 0.85,
                );
            }
        }
    }
}

fn bitmap_text_bottom(y: f32, lh: f32, rh: f32) -> f32 {
    ((y + 6.0 * rh) + rh * 0.85).max((y + rh) + (lh - 2.0 * rh))
}

/// Iterate every lit 5x7 bitmap cell `(x, y, w, h)` for a `TextItem`.
pub fn for_each_glyph_cell(t: &TextItem, inr: &Interner, mut f: impl FnMut(f32, f32, f32, f32)) {
    let (lh, mut x) = (t.size * 1.25, t.origin.x);
    if !lh.is_finite() || lh <= 0.0 {
        return;
    }
    for ch in visual_order(inr.resolve(t.text)).chars() {
        bitmap_glyph(t, ch, x, t.origin.y, &mut f);
        x += char_advance(ch, t.size);
    }
}

fn bitmap_glyph(t: &TextItem, ch: char, x: f32, y: f32, mut f: impl FnMut(f32, f32, f32, f32)) {
    let lh = t.size * 1.25;
    let rh = lh / 7.0;
    let adv = char_advance(ch, t.size);
    let weight = if t.bold {
        (t.size * 0.04).max(1.0)
    } else {
        0.0
    };
    let mut cell = |cx, cy, w, h| {
        let slant = if t.italic { (y + lh - cy) * 0.2 } else { 0.0 };
        f(cx + slant, cy, w + weight, h);
    };
    if let Some(rows) = glyph_rows(ch) {
        for_each_char_cell(rows, x, y, adv, rh, cell);
    } else if ch != ' ' && (t.bold || t.italic) {
        if t.italic {
            for row in 1..6 {
                cell(x, y + row as f32 * rh, adv * 0.8, rh);
            }
        } else {
            cell(x, y + rh, adv * 0.8, lh - 2.0 * rh);
        }
    }
}

#[derive(Default)]
#[doc(hidden)]
pub struct InkDamage {
    previous: Vec<InkRun>,
    next: Vec<InkRun>,
    runs: FastMap<(InternId, u32, bool, bool), InkMetrics>,
}
pub(crate) struct InkRun {
    item: TextItem,
    rect: Rect,
    y: Option<(f32, f32)>,
}
#[derive(Clone, Copy)]
struct InkMetrics {
    rect: Rect,
    rows: Option<(i32, i32, u32)>,
}
impl InkMetrics {
    fn y_span(self, t: &TextItem, styled: bool) -> Option<(f32, f32)> {
        let (y, line) = (t.origin.y, t.size * 1.25);
        let mut top = y;
        let mut bot = bitmap_text_bottom(y, line, line / 7.0);
        if styled && !self.rect.is_empty() {
            top = top.min(floorf(y + self.rect.y));
            bot = bot.max(ceilf(y + self.rect.y + self.rect.h));
        }
        if let Some((lo, hi, last)) = self.rows {
            let base = y + t.size * 0.9;
            top = top.min(base - hi as f32);
            bot = bot.max((base - lo as f32) + last as f32);
        }
        (line > 0.0 && top.is_finite() && bot.is_finite()).then_some((top, bot))
    }
}

impl InkDamage {
    /// Remap retained text runs after [`Interner::compact_with_remap`], dropping
    /// cached metrics and any dead run.
    #[doc(hidden)]
    pub fn remap_intern_ids(&mut self, remap: &[u32]) {
        self.runs.clear();
        self.previous.retain_mut(|run| {
            let Some(&new_id) = remap.get(run.item.text.0 as usize) else {
                return false;
            };
            if new_id == u32::MAX {
                return false;
            }
            run.item.text = InternId(new_id);
            true
        });
    }

    #[doc(hidden)]
    pub fn update(
        &mut self,
        items: &[DisplayItem],
        inr: &Interner,
        sys: &dyn TextSystem,
        dmg: &mut Damage,
    ) {
        self.next.clear();
        let stable = sys.stable_glyphs();
        for item in items {
            let DisplayItem::Text(text) = item else {
                continue;
            };
            let prev = self.previous.get(self.next.len());
            let (rect, y) = if let Some(old) = prev.filter(|o| o.item == *text) {
                (old.rect, old.y)
            } else {
                if let Some(old) = prev {
                    dmg.add(old.rect);
                }
                let key = (text.text, text.size.to_bits(), text.bold, text.italic);
                let ink = if let Some(&v) = self.runs.get(&key) {
                    v
                } else {
                    if self.runs.len() == 1024 {
                        self.runs.clear();
                    }
                    let v = shaped_ink(inr.resolve(text.text), text, sys, stable);
                    self.runs.insert(key, v);
                    v
                };
                let y = stable
                    .then(|| ink.y_span(text, sys.has_styled_shaping()))
                    .flatten();
                let rect = if ink.rect.is_empty() {
                    Rect::EMPTY
                } else {
                    Rect::new(
                        ink.rect.x + text.origin.x,
                        ink.rect.y + text.origin.y,
                        ink.rect.w,
                        ink.rect.h,
                    )
                    .inflate(1.0)
                };
                dmg.add(rect);
                (rect, y)
            };
            self.next.push(InkRun {
                item: *text,
                rect,
                y,
            });
        }
        for old in self.previous.iter().skip(self.next.len()) {
            dmg.add(old.rect);
        }
        core::mem::swap(&mut self.previous, &mut self.next);
    }
}

impl InkDamage {
    /// Track only emphasized bitmap items; layout damage covers ordinary text.
    #[doc(hidden)]
    pub fn update_bitmap(&mut self, items: &[DisplayItem], inr: &Interner, dmg: &mut Damage) {
        self.next.clear();
        for item in items {
            let DisplayItem::Text(t) = item else { continue };
            if !t.bold && !t.italic {
                continue;
            }
            let previous = self.previous.get(self.next.len());
            let rect = if let Some(old) = previous.filter(|old| old.item == *t) {
                old.rect
            } else {
                if let Some(old) = previous {
                    dmg.add(old.rect);
                }
                let mut bounds = Rect::EMPTY;
                for_each_glyph_cell(t, inr, |x, y, w, h| {
                    bounds = bounds.union(Rect::new(x, y, w, h));
                });
                if !bounds.is_empty() {
                    bounds = bounds.inflate(1.0);
                    dmg.add(bounds);
                }
                bounds
            };
            self.next.push(InkRun {
                item: *t,
                rect,
                y: None,
            });
        }
        for old in self.previous.iter().skip(self.next.len()) {
            dmg.add(old.rect);
        }
        core::mem::swap(&mut self.previous, &mut self.next);
    }
}

fn emphasis_extension(size: f32, height: u32, bold: bool, italic: bool) -> (u32, u32) {
    let weight = if bold {
        ceilf((size * 0.04).max(1.0)) as u32
    } else {
        0
    };
    let shear = if italic {
        ceilf(height as f32 * 0.2) as u32
    } else {
        0
    };
    (weight, shear)
}

fn shaped_ink(text: &str, t: &TextItem, sys: &dyn TextSystem, stable: bool) -> InkMetrics {
    let size = t.size;
    let (mut bounds, mut rows, base) = (Rect::EMPTY, None::<(i32, i32, u32)>, size * 0.9);
    if sys.has_styled_shaping() {
        sys.for_each_shaped_glyph_styled(
            text,
            size,
            t.bold,
            t.italic,
            &mut |x, y, _, glyph, ch| {
                let (width, height, left, top) = match glyph {
                    Some(ShapedGlyph::Alpha(g)) => (g.width, g.height, g.left, g.top),
                    Some(ShapedGlyph::Rgba {
                        width,
                        height,
                        left,
                        top,
                        ..
                    }) => (width, height, left, top),
                    None => {
                        let (weight, shear) =
                            emphasis_extension(size, ceilf(size * 1.25) as u32, t.bold, t.italic);
                        bounds = bounds.union(Rect::new(
                            x,
                            y,
                            char_advance(ch, size) + weight as f32 + shear as f32,
                            size * 1.25 + 1.0,
                        ));
                        return;
                    }
                };
                bounds = bounds.union(Rect::new(
                    x + left as f32,
                    base + y - top as f32,
                    width as f32,
                    height as f32,
                ));
            },
        );
        return InkMetrics { rect: bounds, rows };
    }
    sys.for_each_shaped_glyph(text, size, &mut |x, y_off, _key, g, ch| {
        if let Some(g) = g {
            let (weight, shear) = emphasis_extension(size, g.height, t.bold, t.italic);
            bounds = bounds.union(Rect::new(
                x + g.left as f32,
                base + y_off - g.top as f32,
                g.width as f32 + weight as f32 + shear as f32,
                g.height as f32,
            ));
            if stable && g.width != 0 && g.height != 0 {
                let top_i = g.top - y_off as i32;
                rows = Some(rows.map_or((top_i, top_i, g.height - 1), |(lo, hi, l)| {
                    (lo.min(top_i), hi.max(top_i), l.max(g.height - 1))
                }));
            }
        } else {
            let (weight, shear) =
                emphasis_extension(size, ceilf(size * 1.25) as u32, t.bold, t.italic);
            bounds = bounds.union(Rect::new(
                x,
                y_off,
                char_advance(ch, size) + weight as f32 + shear as f32,
                size * 1.25,
            ));
        }
    });
    InkMetrics { rect: bounds, rows }
}

/// Synthetic emphasis for a borrowed raster glyph, shared by CPU hosts.
/// Advances remain unchanged so styling never changes cursor byte-to-position mapping.
fn emphasized_glyph(g: GlyphRef<'_>, size: f32, bold: bool, italic: bool) -> Option<GlyphImage> {
    let (weight, shear) = emphasis_extension(size, g.height, bold, italic);
    let width = g.width.checked_add(weight)?.checked_add(shear)?;
    let count = (width as usize).checked_mul(g.height as usize)?;
    if count > 16 * 1024 * 1024
        || (g.width as usize).checked_mul(g.height as usize)? != g.alpha.len()
    {
        return None;
    }
    let mut alpha = alloc::vec![0; count];
    for row in 0..g.height {
        let dx = if italic {
            ((g.height - row) as f32 * 0.2) as u32
        } else {
            0
        };
        for col in 0..g.width {
            let coverage = g.alpha[(row * g.width + col) as usize];
            for offset in 0..=weight {
                let target = (row * width + dx + col + offset) as usize;
                alpha[target] = alpha[target].max(coverage);
            }
        }
    }
    Some(GlyphImage {
        width,
        height: g.height,
        left: g.left,
        top: g.top,
        advance: g.advance,
        alpha,
    })
}

/// The material a [`Batch`] draws with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchKind {
    /// Filled rectangles.
    Rect,
    /// Text.
    Text,
    /// Images.
    Image,
    /// Stroked borders, shadows, and vector lines.
    Vector,
    /// Clip stack transitions.
    Clip,
}

/// A run of consecutive scene items that share one material, so a GPU backend can draw them in one call.
#[derive(Debug, Clone)]
pub struct Batch {
    /// Material of every item in the run.
    pub kind: BatchKind,
    /// Material key: items with equal keys can share pipeline state.
    pub key: u64,
    /// Index of the first item in the scene.
    pub start: usize,
    /// One past the index of the last item.
    pub end: usize,
}

/// Group *consecutive* same-material items into `out` (reusing its capacity).
#[inline]
pub fn batch_into(items: &[DisplayItem], out: &mut Vec<Batch>) {
    out.clear();
    for (i, item) in items.iter().enumerate() {
        let (kind, key) = match item {
            DisplayItem::Rect { color, radius, .. } => (
                BatchKind::Rect,
                mix_u64(color.to_argb() as u64, radius.to_bits() as u64),
            ),
            DisplayItem::Text(t) => (
                BatchKind::Text,
                mix_u64(t.color.to_argb() as u64, t.size.to_bits() as u64),
            ),
            DisplayItem::Image { path, .. } => (BatchKind::Image, path.0 as u64),
            DisplayItem::Border { color, radius, .. } => (
                BatchKind::Vector,
                mix_u64(color.to_argb() as u64, radius.to_bits() as u64),
            ),
            DisplayItem::Shadow { color, blur, .. } => (
                BatchKind::Vector,
                mix_u64(color.to_argb() as u64, blur.to_bits() as u64),
            ),
            DisplayItem::Line { color, width, .. } => (
                BatchKind::Vector,
                mix_u64(color.to_argb() as u64, width.to_bits() as u64),
            ),
            DisplayItem::PushClip { .. } | DisplayItem::PopClip => (BatchKind::Clip, 0),
        };
        match out.last_mut() {
            Some(b) if b.kind == kind && b.key == key && b.end == i => b.end = i + 1,
            _ => out.push(Batch {
                kind,
                key,
                start: i,
                end: i + 1,
            }),
        }
    }
}

/// Group *consecutive* same-material items (painter's order is preserved, so
/// overlapping correctness never depends on the batcher).
pub fn batch(items: &[DisplayItem]) -> Vec<Batch> {
    let mut out = Vec::new();
    batch_into(items, &mut out);
    out
}

/// Remove geometry outside `viewport`, returning how many items were
/// removed. Text is retained because ink can exceed estimated bounds.
/// For owned scenes (exporters,
/// bare-metal strips); the retained-scene pipeline must cull at build
/// time instead, since batches and incremental ranges index into it.
pub fn cull_to_viewport(items: &mut Vec<DisplayItem>, vp: Rect) -> usize {
    let before = items.len();
    items.retain(|it| {
        matches!(
            it,
            DisplayItem::Text(_) | DisplayItem::PushClip { .. } | DisplayItem::PopClip
        ) || !it.bounds().intersect(vp).is_empty()
    });
    before - items.len()
}

fn transform_item(it: &DisplayItem, scale: f32, dx: f32, dy: f32) -> DisplayItem {
    let tr = |r: &Rect| Rect::new(r.x * scale + dx, r.y * scale + dy, r.w * scale, r.h * scale);
    let tp = |p: Point| Point::new(p.x * scale + dx, p.y * scale + dy);
    match it {
        DisplayItem::Rect {
            rect,
            color,
            radius,
            border,
        } => DisplayItem::Rect {
            rect: tr(rect),
            color: *color,
            radius: radius * scale,
            border: *border,
        },
        DisplayItem::Text(t) => DisplayItem::Text(TextItem {
            origin: tp(t.origin),
            size: t.size * scale,
            ..*t
        }),
        DisplayItem::Image {
            rect,
            path,
            radius,
            opacity,
        } => DisplayItem::Image {
            rect: tr(rect),
            path: *path,
            radius: radius * scale,
            opacity: *opacity,
        },
        DisplayItem::Border {
            rect,
            color,
            radius,
            width,
        } => DisplayItem::Border {
            rect: tr(rect),
            color: *color,
            radius: radius * scale,
            width: width * scale,
        },
        DisplayItem::Shadow {
            rect,
            radius,
            blur,
            color,
        } => DisplayItem::Shadow {
            rect: tr(rect),
            radius: radius * scale,
            blur: blur * scale,
            color: *color,
        },
        DisplayItem::Line { a, b, width, color } => DisplayItem::Line {
            a: tp(*a),
            b: tp(*b),
            width: width * scale,
            color: *color,
        },
        DisplayItem::PushClip { rect } => DisplayItem::PushClip { rect: tr(rect) },
        DisplayItem::PopClip => DisplayItem::PopClip,
    }
}

/// Shift every item by `(dx, dy)` (rects and text origins). The XR
/// evaluation's per-eye scene copies are built with this; painter's
/// order is preserved.
pub fn translate_items(items: &[DisplayItem], dx: f32, dy: f32) -> Vec<DisplayItem> {
    items
        .iter()
        .map(|it| transform_item(it, 1.0, dx, dy))
        .collect()
}

/// Append `items` shifted by `(dx, dy)` directly into `out`.
#[doc(hidden)]
#[inline]
pub fn translate_items_into(items: &[DisplayItem], dx: f32, dy: f32, out: &mut Vec<DisplayItem>) {
    out.reserve(items.len());
    for it in items {
        out.push(transform_item(it, 1.0, dx, dy));
    }
}

/// Multiply every coordinate, radius and font size in `items` by `scale`,
/// writing the result to `out` (cleared first).
///
/// Hosts lay out in logical pixels and call this to draw at the window's
/// physical resolution on HiDPI displays, so text is rasterized at its real
/// pixel size instead of being stretched.
pub fn scale_items_into(items: &[DisplayItem], scale: f32, out: &mut Vec<DisplayItem>) {
    out.clear();
    out.extend(items.iter().map(|it| transform_item(it, scale, 0.0, 0.0)));
}

/// Maximum number of raster-backed nodes in one projected frame.
pub const MAX_PROJECTED_IMAGES: usize = 4096;
/// Maximum pixel width or height of a projected image.
pub const MAX_PROJECTED_SIDE: u32 = 1024;
/// Total raster pixels in a projected frame (1 MiB of RGBA).
pub const MAX_PROJECTED_PIXELS: usize = 262_144;

/// Anything that can turn the batched scene into pixels: wgpu/metal/gl backend
/// in production, `NullGpu` in tests, `CpuRenderer` without any GPU at all.
pub trait GpuDevice {
    /// Draws the whole batched scene.
    fn draw(&mut self, batches: &[Batch], items: &[DisplayItem], interner: &Interner);
    /// Updates the clear/background color before the next [`draw`](Self::draw).
    fn set_clear(&mut self, _color: Color) {}
    /// Synchronizes registered RGBA8 images with the device before [`draw`](Self::draw).
    fn sync_images(&mut self, _images: &ImageStore) {}
}

/// A [`GpuDevice`] that draws nothing and counts calls, for tests.
#[derive(Default)]
pub struct NullGpu {
    /// Number of `draw` calls.
    pub draw_calls: u64,
    /// Total batches passed to `draw`.
    pub batches_seen: u64,
}
impl GpuDevice for NullGpu {
    fn draw(&mut self, batches: &[Batch], _: &[DisplayItem], _: &Interner) {
        self.draw_calls += 1;
        self.batches_seen += batches.len() as u64;
    }
}

/// Pure-software rasterizer over a packed `0xAARRGGBB` framebuffer, with damage-scoped repaint. `B` is the pixel storage: an owned `Vec<u32>` or a borrowed slice.
pub struct CpuRenderer<B = Vec<u32>> {
    /// Pixels, row-major, `w * h` long.
    pub fb: B,
    /// Width in pixels.
    pub w: u32,
    /// Height in pixels.
    pub h: u32,
    /// Colour damaged areas are cleared to before repainting.
    pub clear: Color,
    /// Pixels written since creation, for measuring repaint cost.
    pub pixels_written: u64,
    /// Scene items painted since creation.
    pub items_painted: u64,
}
impl<B> CpuRenderer<B> {
    fn with_fb(w: u32, h: u32, clear: Color, fb: B) -> Self {
        Self {
            fb,
            w,
            h,
            clear,
            pixels_written: 0,
            items_painted: 0,
        }
    }
}

impl CpuRenderer {
    /// An owned framebuffer of `w` × `h` filled with `clear`.
    pub fn new(w: u32, h: u32, clear: Color) -> Self {
        Self::with_fb(w, h, clear, vec![clear.to_argb(); (w * h) as usize])
    }
    /// Constructs a renderer with no allocated framebuffer yet. Call
    /// [`ensure_fb`](Self::ensure_fb) right before the first CPU paint.
    #[doc(hidden)]
    pub fn new_deferred(w: u32, h: u32, clear: Color) -> Self {
        Self::with_fb(w, h, clear, Vec::new())
    }
    /// Ensures `fb` is sized to `w * h`, filling with `clear` when allocated.
    /// Returns `true` if the buffer was newly allocated/cleared.
    #[doc(hidden)]
    pub fn ensure_fb(&mut self) -> bool {
        let needed = (self.w as usize).saturating_mul(self.h as usize);
        if self.fb.len() == needed {
            return false;
        }
        self.fb.clear();
        self.fb.resize(needed, self.clear.to_argb());
        true
    }
    /// Render a fresh frame into a reusable, tightly packed ARGB strip.
    ///
    /// Scratch must hold an integral, nonzero number of rows of `w` pixels.
    /// The callback receives the starting row and exactly the pixels for each
    /// strip, including a shorter final strip. This uses the bitmap font and
    /// paints the entire scene; it does not preserve a retained framebuffer.
    /// Returns `false` for invalid dimensions or scratch, without emitting.
    pub fn render_strips(
        w: u32,
        h: u32,
        clear: Color,
        items: &[DisplayItem],
        inr: &Interner,
        scratch: &mut [u32],
        emit: impl FnMut(u32, &[u32]),
    ) -> bool {
        Self::render_strips_in(w, h, (0, 0, w, h), clear, items, inr, scratch, emit)
    }
    /// Like [`CpuRenderer::render_strips`], but only for the pixel rectangle
    /// `(x, y, width, height)`: strips outside its rows are skipped and only
    /// its columns are painted. Each emitted strip is still full `w` wide;
    /// pixels outside the columns hold stale scratch data.
    #[allow(clippy::too_many_arguments)]
    pub fn render_strips_in(
        w: u32,
        h: u32,
        area: (u32, u32, u32, u32),
        clear: Color,
        items: &[DisplayItem],
        inr: &Interner,
        scratch: &mut [u32],
        emit: impl FnMut(u32, &[u32]),
    ) -> bool {
        Self::render_strips_in_with_sys(w, h, area, clear, items, inr, None, scratch, emit)
    }
    /// Like [`Self::render_strips_in`], using `sys` for text when supplied.
    #[allow(clippy::too_many_arguments)]
    pub fn render_strips_in_with_sys(
        w: u32,
        h: u32,
        area: (u32, u32, u32, u32),
        clear: Color,
        items: &[DisplayItem],
        inr: &Interner,
        sys: Option<&dyn TextSystem>,
        scratch: &mut [u32],
        emit: impl FnMut(u32, &[u32]),
    ) -> bool {
        Self::render_strips_in_with_assets(w, h, area, clear, items, inr, sys, None, scratch, emit)
    }
    /// Like [`Self::render_strips_in_with_sys`], also consulting `images` for raster items.
    #[allow(clippy::too_many_arguments)]
    pub fn render_strips_in_with_assets(
        w: u32,
        h: u32,
        area: (u32, u32, u32, u32),
        clear: Color,
        items: &[DisplayItem],
        inr: &Interner,
        sys: Option<&dyn TextSystem>,
        images: Option<&ImageStore>,
        scratch: &mut [u32],
        mut emit: impl FnMut(u32, &[u32]),
    ) -> bool {
        if w == 0 || h == 0 || w > (1 << 24) || h > (1 << 24) || w.checked_mul(h).is_none() {
            return false;
        }
        let (Ok(stride), Ok(height)) = (usize::try_from(w), usize::try_from(h)) else {
            return false;
        };
        if scratch.is_empty() || !scratch.len().is_multiple_of(stride) {
            return false;
        }
        let (ax, ay) = (area.0.min(w), area.1.min(h));
        let (ax1, ay1) = (
            ax.saturating_add(area.2).min(w),
            ay.saturating_add(area.3).min(h),
        );
        let (max_rows, mut first) = ((scratch.len() / stride).min(height) as u32, ay);
        let mut strip_y_spans = sys.map(|_| {
            let text_count = items
                .iter()
                .filter(|item| matches!(item, DisplayItem::Text(_)))
                .count();
            vec![(f32::NAN, f32::NAN); text_count]
        });
        while first < ay1 && ax < ax1 {
            let rows = max_rows.min(ay1 - first);
            let px = &mut scratch[..rows as usize * stride];
            if clear.a != 255 {
                px.fill(clear.to_argb());
            }
            let mut strip = CpuRenderer::with_fb(w, h, clear, px);
            let clip = Rect::new(ax as f32, first as f32, (ax1 - ax) as f32, rows as f32);
            strip.render_rects_at::<true>(
                items,
                inr,
                &[clip],
                sys,
                None,
                images,
                first,
                strip_y_spans.as_deref_mut(),
            );
            emit(first, strip.fb);
            first += rows;
        }
        true
    }
    /// Resizes the framebuffer, clearing it when the size changes.
    pub fn resize(&mut self, w: u32, h: u32) {
        if w != self.w || h != self.h {
            (self.w, self.h) = (w, h);
            self.fb.clear();
            self.fb.resize((w * h) as usize, self.clear.to_argb());
        }
    }
}

impl<'a> CpuRenderer<&'a mut [u32]> {
    /// Borrow a tightly packed ARGB buffer without allocating or clearing it.
    /// The first frame must cover the whole surface unless the caller already
    /// holds its prior pixels. A fixed surface cannot be resized.
    pub fn from_pixels(w: u32, h: u32, clear: Color, fb: &'a mut [u32]) -> Option<Self> {
        if w > i32::MAX as u32 || h > i32::MAX as u32 || fb.len() != w.checked_mul(h)? as usize {
            return None;
        }
        Some(Self::with_fb(w, h, clear, fb))
    }
}

#[inline(always)]
fn strip_row<const STRIP: bool>(row: usize, first: u32) -> usize {
    if STRIP {
        row - first as usize
    } else {
        row
    }
}

impl<B: AsRef<[u32]> + AsMut<[u32]>> CpuRenderer<B> {
    /// Largest source accepted by [`Self::blit_rgba8`]: 16,777,216 pixels (64 MiB).
    pub const MAX_RGBA8_PIXELS: u32 = 1 << 24;

    /// Composite tightly packed, straight-alpha RGBA8 over the framebuffer.
    ///
    /// Draws at the integer destination `(x, y)` without scaling or allocation.
    /// The image is clipped to the surface; pixels outside it are untouched.
    /// This does not retain the image or update scene damage.
    /// Blending uses the same opaque-destination convention as scene rendering.
    /// Returns `false` without writing for an empty, oversized, or wrong-length
    /// source, or mismatched framebuffer storage. Fully clipped images succeed.
    pub fn blit_rgba8(&mut self, x: i32, y: i32, width: u32, height: u32, rgba: &[u8]) -> bool {
        let Some(pixels) = width.checked_mul(height) else {
            return false;
        };
        if !(1..=Self::MAX_RGBA8_PIXELS).contains(&pixels)
            || usize::try_from(pixels).ok().and_then(|n| n.checked_mul(4)) != Some(rgba.len())
        {
            return false;
        }
        let fb = self.fb.as_mut();
        let dst_stride = self.w as usize;
        if dst_stride.checked_mul(self.h as usize) != Some(fb.len()) {
            return false;
        }
        let (x, y) = (i64::from(x), i64::from(y));
        let (left, top) = (x.max(0), y.max(0));
        let right = (x + i64::from(width)).min(i64::from(self.w));
        let bottom = (y + i64::from(height)).min(i64::from(self.h));
        if left >= right || top >= bottom {
            return true;
        }
        let span = (right - left) as usize;
        let src_stride = width as usize * 4;
        let src_x = (left - x) as usize * 4;
        let mut written = 0;
        for row in top..bottom {
            let src = (row - y) as usize * src_stride + src_x;
            let dst = row as usize * dst_stride + left as usize;
            let (source, _) = rgba[src..src + span * 4].as_chunks::<4>();
            for (pixel, &[r, g, b, a]) in fb[dst..dst + span].iter_mut().zip(source) {
                if a != 0 {
                    *pixel = Self::blend(*pixel, Color::rgba(r, g, b, a));
                    written += 1;
                }
            }
        }
        self.pixels_written += written;
        true
    }

    /// The colour at `(x, y)`. Panics if out of bounds.
    pub fn pixel(&self, x: u32, y: u32) -> Color {
        assert!(x < self.w && y < self.h, "pixel coordinates out of bounds");
        let fb = self.fb.as_ref();
        if fb.is_empty() {
            return self.clear;
        }
        Color::from_argb(fb[y as usize * self.w as usize + x as usize])
    }
    #[inline(always)]
    fn blend_swar(dst: u32, src_rb: u32, src_g: u32, a: u32) -> u32 {
        let inv = 255 - a;
        let rb = src_rb * a + (dst & 0x00ff_00ff) * inv + 0x0080_0080;
        let rb = (rb + ((rb >> 8) & 0x00ff_00ff)) >> 8;
        let g = src_g * a + ((dst >> 8) & 0xff) * inv + 128;
        let g = (g + (g >> 8)) >> 8;
        0xff00_0000 | (rb & 0x00ff_00ff) | (g << 8)
    }

    #[inline(always)]
    fn blend_pre(dst: u32, sa_rb: u32, sa_g: u32, inv: u32) -> u32 {
        let rb = sa_rb + (dst & 0x00ff_00ff) * inv;
        let rb = (rb + ((rb >> 8) & 0x00ff_00ff)) >> 8;
        let g = sa_g + ((dst >> 8) & 0xff) * inv;
        let g = (g + (g >> 8)) >> 8;
        0xff00_0000 | (rb & 0x00ff_00ff) | (g << 8)
    }

    #[inline(always)]
    fn blend(dst: u32, src: Color) -> u32 {
        if src.a == 255 {
            return src.to_argb();
        }
        if src.a == 0 {
            return dst;
        }
        let src_rb = ((src.r as u32) << 16) | (src.b as u32);
        Self::blend_swar(dst, src_rb, src.g as u32, src.a as u32)
    }

    #[inline(always)]
    fn blend_span_pre(dst: &mut [u32], sa_rb: u32, sa_g: u32, inv: u32) {
        let (chunks, rem) = dst.as_chunks_mut::<8>();
        for c in chunks {
            for p in c.iter_mut() {
                *p = Self::blend_pre(*p, sa_rb, sa_g, inv);
            }
        }
        for p in rem {
            *p = Self::blend_pre(*p, sa_rb, sa_g, inv);
        }
    }

    #[inline(always)]
    fn fill_span(dst: &mut [u32], color: Color) {
        if color.a == 255 {
            dst.fill(color.to_argb());
        } else if color.a != 0 {
            let a = color.a as u32;
            let inv = 255 - a;
            let sa_rb = (((color.r as u32) << 16) | (color.b as u32)) * a + 0x0080_0080;
            let sa_g = (color.g as u32) * a + 128;
            Self::blend_span_pre(dst, sa_rb, sa_g, inv);
        }
    }

    fn fill_at<const STRIP: bool>(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        border: Option<Color>,
        clip: Rect,
        first: u32,
    ) {
        let r = rect.intersect(clip);
        if r.is_empty() || (color.a == 0 && border.is_none()) {
            return;
        }
        let (x0, y0) = (r.x.max(0.0) as i32, r.y.max(0.0) as i32);
        let (x1, y1) = (
            (ceilf(r.right()) as i32).min(self.w as i32),
            (ceilf(r.bottom()) as i32).min(self.h as i32),
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let stride = self.w as usize;
        let fb = self.fb.as_mut();
        let (ux0, ux1) = (x0 as usize, x1 as usize);

        if radius <= 0.0 && border.is_none() {
            if color.a == 255 {
                let val = color.to_argb();
                for y in y0 as usize..y1 as usize {
                    let row = strip_row::<STRIP>(y, first) * stride;
                    fb[row + ux0..row + ux1].fill(val);
                }
            } else {
                let a = color.a as u32;
                let inv = 255 - a;
                let sa_rb = (((color.r as u32) << 16) | (color.b as u32)) * a + 0x0080_0080;
                let sa_g = (color.g as u32) * a + 128;
                for y in y0 as usize..y1 as usize {
                    let row = strip_row::<STRIP>(y, first) * stride;
                    Self::blend_span_pre(&mut fb[row + ux0..row + ux1], sa_rb, sa_g, inv);
                }
            }
            self.pixels_written += (x1 - x0) as u64 * (y1 - y0) as u64;
            return;
        }

        let rad = if radius > 0.0 {
            radius.min(rect.w * 0.5).min(rect.h * 0.5)
        } else {
            0.0
        };
        let (rect_right, rect_bottom) = (rect.right(), rect.bottom());

        if rad <= 0.0 {
            // Unrounded bordered rectangle: split border vs interior spans.
            let bc = border.unwrap();
            let mut inner_x0 = x0;
            while inner_x0 < x1 && (inner_x0 as f32 - rect.x) < 1.0 {
                inner_x0 += 1;
            }
            let mut inner_x1 = x1;
            while inner_x1 > inner_x0 && (rect_right - (inner_x1 as f32)) < 1.0 {
                inner_x1 -= 1;
            }
            let (ix0, ix1) = (inner_x0 as usize, inner_x1 as usize);
            for y in y0..y1 {
                let row = strip_row::<STRIP>(y as usize, first) * stride;
                let ybdr = (y as f32 - rect.y < 1.0) || (rect_bottom - (y as f32 + 1.0) < 1.0);
                if ybdr || ix0 >= ix1 {
                    Self::fill_span(&mut fb[row + ux0..row + ux1], bc);
                } else {
                    if ux0 < ix0 {
                        Self::fill_span(&mut fb[row + ux0..row + ix0], bc);
                    }
                    Self::fill_span(&mut fb[row + ix0..row + ix1], color);
                    if ix1 < ux1 {
                        Self::fill_span(&mut fb[row + ix1..row + ux1], bc);
                    }
                }
            }
            self.pixels_written += (x1 - x0) as u64 * (y1 - y0) as u64;
            return;
        }

        // Rounded rectangle: only corner bands need circle tests; interior spans use bulk fill.
        let r2 = rad * rad;
        let inner_y0 = rect.y + rad;
        let inner_y1 = (rect_bottom - rad).max(inner_y0);
        let inner_x0 = rect.x + rad;
        let inner_x1 = (rect_right - rad).max(inner_x0);
        let (mut bdr_ix0, mut bdr_ix1) = (x0, x1);
        if border.is_some() {
            while bdr_ix0 < x1 && (bdr_ix0 as f32 - rect.x) < 1.0 {
                bdr_ix0 += 1;
            }
            while bdr_ix1 > bdr_ix0 && (rect_right - (bdr_ix1 as f32)) < 1.0 {
                bdr_ix1 -= 1;
            }
        }
        let mut mid_x0 = x0;
        while mid_x0 < x1 {
            let px = mid_x0 as f32 + 0.5;
            if px >= inner_x0 || (px - inner_x0) * (px - inner_x0) <= r2 {
                break;
            }
            mid_x0 += 1;
        }
        let mut mid_x1 = x1;
        while mid_x1 > mid_x0 {
            let px = (mid_x1 - 1) as f32 + 0.5;
            if px <= inner_x1 || (px - inner_x1) * (px - inner_x1) <= r2 {
                break;
            }
            mid_x1 -= 1;
        }
        let mut written = 0u64;
        for y in y0..y1 {
            let row = strip_row::<STRIP>(y as usize, first) * stride;
            let py = y as f32 + 0.5;
            let ny = py.max(inner_y0).min(inner_y1);
            let dy = py - ny;
            let dy2 = dy * dy;
            let (sx0, sx1) = if dy2 == 0.0 {
                (mid_x0, mid_x1)
            } else {
                if dy2 > r2 {
                    continue;
                }
                let mut lx = x0;
                while lx < x1 {
                    let px = lx as f32 + 0.5;
                    if px >= inner_x0 {
                        break;
                    }
                    let dx = px - inner_x0;
                    if dx * dx + dy2 <= r2 {
                        break;
                    }
                    lx += 1;
                }
                let mut rx = x1;
                while rx > lx {
                    let px = (rx - 1) as f32 + 0.5;
                    if px <= inner_x1 {
                        break;
                    }
                    let dx = px - inner_x1;
                    if dx * dx + dy2 <= r2 {
                        break;
                    }
                    rx -= 1;
                }
                (lx, rx)
            };
            if sx0 >= sx1 {
                continue;
            }
            written += (sx1 - sx0) as u64;
            let (us0, us1) = (sx0 as usize, sx1 as usize);
            match border {
                None => Self::fill_span(&mut fb[row + us0..row + us1], color),
                Some(bc) => {
                    let ybdr = (y as f32 - rect.y < 1.0) || (rect_bottom - (y as f32 + 1.0) < 1.0);
                    if ybdr {
                        Self::fill_span(&mut fb[row + us0..row + us1], bc);
                    } else {
                        let mid0 = (bdr_ix0.max(sx0).min(sx1)) as usize;
                        let mid1 = (bdr_ix1.max(sx0).min(sx1)) as usize;
                        if us0 < mid0 {
                            Self::fill_span(&mut fb[row + us0..row + mid0], bc);
                        }
                        if mid0 < mid1 {
                            Self::fill_span(&mut fb[row + mid0..row + mid1], color);
                        }
                        if mid1 < us1 {
                            Self::fill_span(&mut fb[row + mid1..row + us1], bc);
                        }
                    }
                }
            }
        }
        self.pixels_written += written;
    }

    /// Anti-aliased SDF rounded border ring that follows corner curvature cleanly.
    fn draw_border_at<const STRIP: bool>(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        width: f32,
        clip: Rect,
        first: u32,
    ) {
        if color.a == 0 || width <= 0.0 {
            return;
        }
        let r = rect.intersect(clip);
        if r.is_empty() {
            return;
        }
        let (x0, y0) = (r.x.max(0.0) as i32, r.y.max(0.0) as i32);
        let (x1, y1) = (
            (ceilf(r.right()) as i32).min(self.w as i32),
            (ceilf(r.bottom()) as i32).min(self.h as i32),
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let rad = radius.max(0.0).min(rect.w * 0.5).min(rect.h * 0.5);
        let (hx, hy) = (rect.w * 0.5, rect.h * 0.5);
        let (cx, cy) = (rect.x + hx, rect.y + hy);
        let (bx, by) = (hx - rad, hy - rad);
        let stride = self.w as usize;
        let fb = self.fb.as_mut();
        let src_rb = ((color.r as u32) << 16) | (color.b as u32);
        let src_g = color.g as u32;
        let base_a = color.a as f32;
        let mut written = 0u64;
        // Skip interior rows where only left/right vertical strokes can exist,
        // and fast-path straight horizontal/vertical spans so only the 4 corner
        // boxes execute SDF `sqrtf`.
        let inner_l = (rect.x + width + 1.0) as i32;
        let inner_r = (ceilf(rect.right() - width - 1.0) as i32).max(inner_l);
        let band_t = (rect.y + rad.max(width) + 1.0) as i32;
        let band_b = (ceilf(rect.bottom() - rad.max(width) - 1.0) as i32).max(band_t);
        let mut mid_l = (ceilf(rect.x + rad - 0.5) as i32).max(x0);
        while mid_l < x1 && ((mid_l as f32 + 0.5) - cx).abs() > bx {
            mid_l += 1;
        }
        let mut mid_r = (floorf(rect.right() - rad - 0.5) as i32 + 1).min(x1);
        while mid_r > mid_l && (((mid_r - 1) as f32 + 0.5) - cx).abs() > bx {
            mid_r -= 1;
        }
        let argb_full = color.to_argb();
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let dy = (py - cy).abs() - by;
            let row = strip_row::<STRIP>(y as usize, first) * stride;
            let middle_y = y >= band_t && y < band_b && inner_l < inner_r;
            if middle_y && dy <= 0.0 {
                // Straight left/right vertical segments: `oy == 0` so no `sqrtf`.
                for x in (x0..inner_l.min(x1)).chain(inner_r.max(x0)..x1) {
                    let px = x as f32 + 0.5;
                    let dx = (px - cx).abs() - bx;
                    let dist = dx.max(0.0) + dx.max(dy).min(0.0) - rad;
                    let outer = (0.5 - dist).clamp(0.0, 1.0);
                    let inner = (0.5 - (dist + width)).clamp(0.0, 1.0);
                    let cov = (outer - inner).clamp(0.0, 1.0);
                    if cov > 0.002 {
                        let a = (cov * base_a + 0.5) as u32;
                        if a > 0 {
                            let p = &mut fb[row + x as usize];
                            *p = if a >= 255 {
                                argb_full
                            } else {
                                Self::blend_swar(*p, src_rb, src_g, a)
                            };
                            written += 1;
                        }
                    }
                }
                continue;
            }
            let mut paint_px = |x: i32| {
                let px = x as f32 + 0.5;
                let dx = (px - cx).abs() - bx;
                let ox = dx.max(0.0);
                let oy = dy.max(0.0);
                let dist = sqrtf(ox * ox + oy * oy) + dx.max(dy).min(0.0) - rad;
                let outer = (0.5 - dist).clamp(0.0, 1.0);
                let inner = (0.5 - (dist + width)).clamp(0.0, 1.0);
                let cov = (outer - inner).clamp(0.0, 1.0);
                if cov > 0.002 {
                    let a = (cov * base_a + 0.5) as u32;
                    if a > 0 {
                        let p = &mut fb[row + x as usize];
                        *p = if a >= 255 {
                            argb_full
                        } else {
                            Self::blend_swar(*p, src_rb, src_g, a)
                        };
                        written += 1;
                    }
                }
            };
            if middle_y {
                for x in x0..inner_l.min(x1) {
                    paint_px(x);
                }
                for x in inner_r.max(x0)..x1 {
                    paint_px(x);
                }
            } else if dy >= 0.0 && mid_l < mid_r {
                // Top/bottom corner bands: exact SDF on left/right corners,
                // constant-coverage span fill across the straight horizontal middle.
                for x in (x0..mid_l).chain(mid_r..x1) {
                    paint_px(x);
                }
                let dist = dy - rad;
                let outer = (0.5 - dist).clamp(0.0, 1.0);
                let inner = (0.5 - (dist + width)).clamp(0.0, 1.0);
                let cov = (outer - inner).clamp(0.0, 1.0);
                if cov > 0.002 {
                    let a = (cov * base_a + 0.5) as u32;
                    if a > 0 {
                        let dst = &mut fb[row + mid_l as usize..row + mid_r as usize];
                        if a >= 255 {
                            dst.fill(argb_full);
                        } else {
                            let inv = 255 - a;
                            let sa_rb = src_rb * a + 0x0080_0080;
                            let sa_g = src_g * a + 128;
                            Self::blend_span_pre(dst, sa_rb, sa_g, inv);
                        }
                        written += (mid_r - mid_l) as u64;
                    }
                }
            } else {
                for x in x0..x1 {
                    paint_px(x);
                }
            }
        }
        self.pixels_written += written;
    }

    /// Analytic rounded-box drop shadow rasterizer.
    fn draw_shadow_at<const STRIP: bool>(
        &mut self,
        rect: Rect,
        radius: f32,
        blur: f32,
        color: Color,
        clip: Rect,
        first: u32,
    ) {
        if color.a == 0 || rect.is_empty() {
            return;
        }
        let blur = blur.max(1.0);
        let bounds = rect.inflate(blur);
        let r = bounds.intersect(clip);
        if r.is_empty() {
            return;
        }
        let (x0, y0) = (r.x.max(0.0) as i32, r.y.max(0.0) as i32);
        let (x1, y1) = (
            (ceilf(r.right()) as i32).min(self.w as i32),
            (ceilf(r.bottom()) as i32).min(self.h as i32),
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let rad = radius.max(0.0).min(rect.w * 0.5).min(rect.h * 0.5);
        let (hx, hy) = (rect.w * 0.5, rect.h * 0.5);
        let (cx, cy) = (rect.x + hx, rect.y + hy);
        let (bx, by) = (hx - rad, hy - rad);
        let stride = self.w as usize;
        let fb = self.fb.as_mut();
        let src_rb = ((color.r as u32) << 16) | (color.b as u32);
        let src_g = color.g as u32;
        let base_a = color.a as f32;
        let inv_blur = 1.0 / blur;
        let alpha_at = |dist: f32| {
            let t = ((blur - dist) * 0.5 * inv_blur).clamp(0.0, 1.0);
            let falloff = t * t * (3.0 - 2.0 * t);
            ((falloff * base_a + 0.5) as u32).min(255)
        };
        let mut written = 0u64;
        for y in y0..y1 {
            let dy = ((y as f32 + 0.5) - cy).abs() - by;
            let row = strip_row::<STRIP>(y as usize, first) * stride;
            let oy = dy.max(0.0);
            let oy2 = oy * oy;
            let dx_at = |x| ((x as f32 + 0.5) - cx).abs() - bx;
            // Where dx <= min(dy, 0), the SDF and alpha are constant across the span.
            let threshold = dy.min(0.0);
            let half_span = bx + threshold;
            let (mut lo, mut hi) = (x0, x0);
            if half_span >= 0.0 {
                lo = (ceilf(cx - half_span - 0.5) as i32).clamp(x0, x1);
                hi = (floorf(cx + half_span - 0.5) as i32)
                    .saturating_add(1)
                    .clamp(lo, x1);
                while lo < hi && dx_at(lo) > threshold {
                    lo += 1;
                }
                while hi > lo && dx_at(hi - 1) > threshold {
                    hi -= 1;
                }
            }
            if lo < hi {
                let a = alpha_at(sqrtf(oy2) + threshold - rad);
                if a > 0 {
                    Self::blend_span_pre(
                        &mut fb[row + lo as usize..row + hi as usize],
                        src_rb * a + 0x0080_0080,
                        src_g * a + 128,
                        255 - a,
                    );
                    written += (hi - lo) as u64;
                }
            }
            for x in (x0..lo).chain(hi..x1) {
                let dx = dx_at(x);
                let ox = dx.max(0.0);
                let a = alpha_at(sqrtf(ox * ox + oy2) + dx.max(dy).min(0.0) - rad);
                if a > 0 {
                    let p = &mut fb[row + x as usize];
                    *p = Self::blend_swar(*p, src_rb, src_g, a);
                    written += 1;
                }
            }
        }
        self.pixels_written += written;
    }

    /// Anti-aliased SDF capsule line segment rasterizer.
    fn draw_line_at<const STRIP: bool>(
        &mut self,
        a: Point,
        b: Point,
        width: f32,
        color: Color,
        clip: Rect,
        first: u32,
    ) {
        if color.a == 0 || width <= 0.0 {
            return;
        }
        let hw = width * 0.5;
        let pad = hw + 1.0;
        let bounds = Rect::new(
            a.x.min(b.x) - pad,
            a.y.min(b.y) - pad,
            (a.x - b.x).abs() + 2.0 * pad,
            (a.y - b.y).abs() + 2.0 * pad,
        );
        let r = bounds.intersect(clip);
        if r.is_empty() {
            return;
        }
        let (x0, y0) = (r.x.max(0.0) as i32, r.y.max(0.0) as i32);
        let (x1, y1) = (
            (ceilf(r.right()) as i32).min(self.w as i32),
            (ceilf(r.bottom()) as i32).min(self.h as i32),
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let (abx, aby) = (b.x - a.x, b.y - a.y);
        let len2 = abx * abx + aby * aby;
        let inv_len2 = if len2 > 1e-6 { 1.0 / len2 } else { 0.0 };
        let stride = self.w as usize;
        let fb = self.fb.as_mut();
        let src_rb = ((color.r as u32) << 16) | (color.b as u32);
        let src_g = color.g as u32;
        let base_a = color.a as f32;
        let mut written = 0u64;
        for y in y0..y1 {
            let py = y as f32 + 0.5 - a.y;
            let row = strip_row::<STRIP>(y as usize, first) * stride;
            for x in x0..x1 {
                let px = x as f32 + 0.5 - a.x;
                let h = ((px * abx + py * aby) * inv_len2).clamp(0.0, 1.0);
                let dx = px - abx * h;
                let dy = py - aby * h;
                let dist = sqrtf(dx * dx + dy * dy) - hw;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.002 {
                    let alpha = (cov * base_a + 0.5) as u32;
                    if alpha > 0 {
                        let p = &mut fb[row + x as usize];
                        *p = if alpha >= 255 {
                            color.to_argb()
                        } else {
                            Self::blend_swar(*p, src_rb, src_g, alpha)
                        };
                        written += 1;
                    }
                }
            }
        }
        self.pixels_written += written;
    }

    /// Composite a scaled RGBA8 image with optional rounded-corner masking.
    fn draw_image_at<const STRIP: bool>(
        &mut self,
        rect: Rect,
        img: &ImageData,
        radius: f32,
        opacity: u8,
        clip: Rect,
        first: u32,
    ) {
        let r = rect.intersect(clip);
        if r.is_empty() || opacity == 0 {
            return;
        }
        let (x0, y0) = (r.x.max(0.0) as i32, r.y.max(0.0) as i32);
        let (x1, y1) = (
            (ceilf(r.right()) as i32).min(self.w as i32),
            (ceilf(r.bottom()) as i32).min(self.h as i32),
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let rad = radius.max(0.0).min(rect.w * 0.5).min(rect.h * 0.5);
        let (hx, hy) = (rect.w * 0.5, rect.h * 0.5);
        let (cx, cy) = (rect.x + hx, rect.y + hy);
        let (bx, by) = (hx - rad, hy - rad);
        let stride = self.w as usize;
        let fb = self.fb.as_mut();
        let (sw, sh) = (img.width as f32, img.height as f32);
        let (iw, ih) = (img.width as usize, img.height as usize);
        let max_sx = (iw - 1) as f32;
        let max_sy = (ih - 1) as f32;
        let alpha_mul = f32::from(opacity) / 255.0;
        let mut written = 0u64;
        if rad <= 0.0 {
            let full_opacity = opacity == 255;
            for y in y0..y1 {
                let py = y as f32 + 0.5;
                let sy = (((py - rect.y) / rect.h) * sh).clamp(0.0, max_sy) as usize;
                let row = strip_row::<STRIP>(y as usize, first) * stride;
                let src_row = sy * iw * 4;
                for x in x0..x1 {
                    let px = x as f32 + 0.5;
                    let sx = (((px - rect.x) / rect.w) * sw).clamp(0.0, max_sx) as usize;
                    let off = src_row + sx * 4;
                    let a_raw = img.rgba[off + 3];
                    let ca = if full_opacity {
                        a_raw
                    } else {
                        ((a_raw as f32) * alpha_mul + 0.5) as u8
                    };
                    if ca != 0 {
                        let p = &mut fb[row + x as usize];
                        *p = Self::blend(
                            *p,
                            Color::rgba(img.rgba[off], img.rgba[off + 1], img.rgba[off + 2], ca),
                        );
                        written += 1;
                    }
                }
            }
        } else {
            for y in y0..y1 {
                let py = y as f32 + 0.5;
                let sy = (((py - rect.y) / rect.h) * sh).clamp(0.0, max_sy) as usize;
                let dy = (py - cy).abs() - by;
                let oy = dy.max(0.0);
                let oy2 = oy * oy;
                let row = strip_row::<STRIP>(y as usize, first) * stride;
                let src_row = sy * iw * 4;
                for x in x0..x1 {
                    let px = x as f32 + 0.5;
                    let dx = (px - cx).abs() - bx;
                    let ox = dx.max(0.0);
                    let dist = sqrtf(ox * ox + oy2) + dx.max(dy).min(0.0) - rad;
                    let cov = (0.5 - dist).clamp(0.0, 1.0);
                    if cov <= 0.002 {
                        continue;
                    }
                    let sx = (((px - rect.x) / rect.w) * sw).clamp(0.0, max_sx) as usize;
                    let off = src_row + sx * 4;
                    let ca = ((img.rgba[off + 3] as f32) * cov * alpha_mul + 0.5) as u8;
                    if ca != 0 {
                        let p = &mut fb[row + x as usize];
                        *p = Self::blend(
                            *p,
                            Color::rgba(img.rgba[off], img.rgba[off + 1], img.rgba[off + 2], ca),
                        );
                        written += 1;
                    }
                }
            }
        }
        self.pixels_written += written;
    }

    /// Repaint only damaged rects: clear each to `clear`, redraw clipped items.
    pub fn render(&mut self, items: &[DisplayItem], inr: &Interner, damage: &Damage) {
        self.render_with_sys(items, inr, damage, None);
    }
    /// Like [`render`](Self::render), drawing text with `sys` when given instead of the built-in bitmap font.
    pub fn render_with_sys(
        &mut self,
        items: &[DisplayItem],
        inr: &Interner,
        damage: &Damage,
        sys: Option<&dyn TextSystem>,
    ) {
        self.render_rects_at::<false>(items, inr, &damage.rects, sys, None, None, 0, None);
    }
    /// Like [`render_with_sys`](Self::render_with_sys), also resolving [`DisplayItem::Image`] paths through `images`.
    pub fn render_with_assets(
        &mut self,
        items: &[DisplayItem],
        inr: &Interner,
        damage: &Damage,
        sys: Option<&dyn TextSystem>,
        images: Option<&ImageStore>,
    ) {
        self.render_rects_at::<false>(items, inr, &damage.rects, sys, None, images, 0, None);
    }
    #[doc(hidden)]
    pub fn render_with_ink(
        &mut self,
        items: &[DisplayItem],
        inr: &Interner,
        damage: &Damage,
        sys: &dyn TextSystem,
        ink: &InkDamage,
    ) {
        self.render_rects_at::<false>(
            items,
            inr,
            &damage.rects,
            Some(sys),
            Some(&ink.previous),
            None,
            0,
            None,
        );
    }
    #[doc(hidden)]
    pub fn render_with_ink_and_images(
        &mut self,
        items: &[DisplayItem],
        inr: &Interner,
        damage: &Damage,
        sys: &dyn TextSystem,
        ink: &InkDamage,
        images: Option<&ImageStore>,
    ) {
        self.render_rects_at::<false>(
            items,
            inr,
            &damage.rects,
            Some(sys),
            Some(&ink.previous),
            images,
            0,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_rects_at<const STRIP: bool>(
        &mut self,
        items: &[DisplayItem],
        inr: &Interner,
        damage: &[Rect],
        sys: Option<&dyn TextSystem>,
        runs_in: Option<&[InkRun]>,
        images: Option<&ImageStore>,
        first: u32,
        mut strip_y_spans: Option<&mut [(f32, f32)]>,
    ) {
        if damage.is_empty() {
            return;
        }
        let fb = Rect::new(0.0, 0.0, self.w as f32, self.h as f32);
        let text_out = |t: &TextItem, c: Rect| {
            sys.is_none()
                && t.size > 0.0
                && (t.origin.y >= c.bottom()
                    || t.origin.y + t.size * 1.25 <= c.y
                    || t.origin.x >= c.right())
        };
        let mut clip_stack: Vec<Rect> = Vec::new();
        for &dr in damage {
            let base_clip = dr.intersect(fb);
            if base_clip.is_empty() {
                continue;
            }
            // Repaint every pixel touched by the fractional clear.
            let base_clip = if !STRIP && sys.is_none() {
                let x = floorf(base_clip.x);
                let y = floorf(base_clip.y);
                Rect::new(
                    x,
                    y,
                    ceilf(base_clip.right()) - x,
                    ceilf(base_clip.bottom()) - y,
                )
            } else {
                base_clip
            };
            let (base_l, base_t, base_r, base_b) = (
                base_clip.x,
                base_clip.y,
                base_clip.right(),
                base_clip.bottom(),
            );
            let mut covered = false;
            for item in items {
                match item {
                    DisplayItem::Rect {
                        rect,
                        color,
                        radius,
                        border,
                    } => {
                        if rect.w <= 0.0
                            || rect.h <= 0.0
                            || rect.x >= base_r
                            || rect.right() <= base_l
                            || rect.y >= base_b
                            || rect.bottom() <= base_t
                        {
                            continue;
                        }
                        covered = color.a == 255
                            && *radius <= 0.0
                            && border.is_none_or(|edge| edge.a == 255)
                            && rect.x <= base_l
                            && rect.y <= base_t
                            && rect.right() >= base_r
                            && rect.bottom() >= base_b;
                        break;
                    }
                    DisplayItem::Text(t) if text_out(t, base_clip) => continue,
                    DisplayItem::Image { rect, .. }
                        if rect.w <= 0.0
                            || rect.h <= 0.0
                            || rect.x >= base_r
                            || rect.right() <= base_l
                            || rect.y >= base_b
                            || rect.bottom() <= base_t =>
                    {
                        continue;
                    }
                    _ => break,
                }
            }
            if !covered {
                self.fill_at::<STRIP>(base_clip, self.clear, 0.0, None, base_clip, first);
            }
            clip_stack.clear();
            let mut clip = base_clip;
            let mut runs = runs_in.map(|r| r.iter());
            let mut text_idx = 0usize;
            for item in items {
                let cur_text_idx = if matches!(item, DisplayItem::Text(_)) {
                    let i = text_idx;
                    text_idx += 1;
                    i
                } else {
                    0
                };
                if let (DisplayItem::Text(t), Some(it)) = (item, runs.as_mut()) {
                    if it.next().is_some_and(|r| {
                        r.item == *t
                            && r.y
                                .is_some_and(|(lo, hi)| lo >= clip.bottom() || hi < clip.y)
                    }) {
                        self.items_painted += 1;
                        continue;
                    }
                }
                match item {
                    DisplayItem::PushClip { rect, .. } => {
                        clip_stack.push(clip);
                        clip = clip.intersect(*rect);
                    }
                    DisplayItem::PopClip => {
                        clip = clip_stack.pop().unwrap_or(base_clip);
                    }
                    _ if clip.is_empty() => {}
                    DisplayItem::Rect {
                        rect,
                        color,
                        radius,
                        border,
                    } if rect.w > 0.0
                        && rect.h > 0.0
                        && rect.x < clip.right()
                        && rect.right() > clip.x
                        && rect.y < clip.bottom()
                        && rect.bottom() > clip.y =>
                    {
                        self.items_painted += 1;
                        if *radius > 0.0 && border.is_some() {
                            if color.a != 0 {
                                self.fill_at::<STRIP>(*rect, *color, *radius, None, clip, first);
                            }
                            if let Some(bc) = *border {
                                self.draw_border_at::<STRIP>(*rect, bc, *radius, 1.0, clip, first);
                            }
                        } else {
                            self.fill_at::<STRIP>(*rect, *color, *radius, *border, clip, first);
                        }
                    }
                    DisplayItem::Border {
                        rect,
                        color,
                        radius,
                        width,
                    } if rect.w > 0.0
                        && rect.h > 0.0
                        && rect.x < clip.right()
                        && rect.right() > clip.x
                        && rect.y < clip.bottom()
                        && rect.bottom() > clip.y =>
                    {
                        self.items_painted += 1;
                        self.draw_border_at::<STRIP>(*rect, *color, *radius, *width, clip, first);
                    }
                    DisplayItem::Shadow {
                        rect,
                        radius,
                        blur,
                        color,
                    } => {
                        let sb = rect.inflate((*blur).max(1.0));
                        if !sb.intersect(clip).is_empty() {
                            self.items_painted += 1;
                            self.draw_shadow_at::<STRIP>(
                                *rect, *radius, *blur, *color, clip, first,
                            );
                        }
                    }
                    DisplayItem::Line { a, b, width, color } => {
                        self.items_painted += 1;
                        self.draw_line_at::<STRIP>(*a, *b, *width, *color, clip, first);
                    }
                    DisplayItem::Text(t) if !text_out(t, clip) => {
                        let span_out = if let Some(spans) = strip_y_spans.as_deref_mut() {
                            let slot = &mut spans[cur_text_idx];
                            if !slot.0.is_nan() {
                                if slot.0 > slot.1 || slot.0 >= clip.bottom() || slot.1 <= clip.y {
                                    continue;
                                }
                                None
                            } else {
                                Some(slot)
                            }
                        } else {
                            None
                        };
                        self.items_painted += 1;
                        self.draw_text::<STRIP>(t, inr, clip, sys, first, span_out);
                    }
                    DisplayItem::Image {
                        rect,
                        path,
                        radius,
                        opacity,
                    } if rect.w > 0.0
                        && rect.h > 0.0
                        && rect.x < clip.right()
                        && rect.right() > clip.x
                        && rect.y < clip.bottom()
                        && rect.bottom() > clip.y =>
                    {
                        self.items_painted += 1;
                        let pstr = inr.resolve(*path);
                        if let Some(img) = images.and_then(|m| m.get(&image_key(pstr))) {
                            self.draw_image_at::<STRIP>(*rect, img, *radius, *opacity, clip, first);
                        } else {
                            let tint = image_tint(pstr).with_alpha(*opacity);
                            let border_alpha = ((u16::from(*opacity) * 80 + 127) / 255) as u8;
                            let bdr = Some(Color::WHITE.with_alpha(border_alpha));
                            self.fill_at::<STRIP>(*rect, tint, *radius, bdr, clip, first);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn draw_bitmap_glyph<const STRIP: bool>(
        &mut self,
        t: &TextItem,
        ch: char,
        origin: Point,
        clip: Rect,
        first: u32,
    ) {
        if t.color.a == 0 {
            return;
        }
        if t.color.a == 255 || !(t.bold || t.italic) {
            bitmap_glyph(t, ch, origin.x, origin.y, |x, y, w, h| {
                self.fill_at::<STRIP>(Rect::new(x, y, w, h), t.color, 0.0, None, clip, first);
            });
            return;
        }

        // Union the rasterized cells of this glyph before blending, including
        // rows that touch after rounding their fractional coordinates.
        let clip = clip.intersect(Rect::new(0.0, 0.0, self.w as f32, self.h as f32));
        let mut cells = [(0, 0, 0, 0); 35];
        let mut count = 0;
        bitmap_glyph(t, ch, origin.x, origin.y, |x, y, w, h| {
            let r = Rect::new(x, y, w, h).intersect(clip);
            if !r.is_empty() {
                cells[count] = (
                    r.x as i32,
                    ceilf(r.right()) as i32,
                    r.y as i32,
                    ceilf(r.bottom()) as i32,
                );
                count += 1;
            }
        });
        let cells = &mut cells[..count];
        cells.sort_unstable_by_key(|cell| cell.0);
        let top = cells.iter().map(|c| c.2).min().unwrap_or(0);
        let bottom = cells.iter().map(|c| c.3).max().unwrap_or(0);
        let stride = self.w as usize;
        for y in top..bottom {
            let row = strip_row::<STRIP>(y as usize, first) * stride;
            let mut left = 0;
            let mut right = 0;
            for &(x0, x1, y0, y1) in cells.iter() {
                if y < y0 || y >= y1 {
                    continue;
                }
                let (x0, x1) = (x0 as usize, x1 as usize);
                if x0 > right {
                    Self::fill_span(&mut self.fb.as_mut()[row + left..row + right], t.color);
                    self.pixels_written += (right - left) as u64;
                    left = x0;
                }
                right = right.max(x1);
            }
            Self::fill_span(&mut self.fb.as_mut()[row + left..row + right], t.color);
            self.pixels_written += (right - left) as u64;
        }
    }

    fn draw_text<const STRIP: bool>(
        &mut self,
        t: &TextItem,
        inr: &Interner,
        clip: Rect,
        sys: Option<&dyn TextSystem>,
        first: u32,
        span_out: Option<&mut (f32, f32)>,
    ) {
        let (lh, rh) = (t.size * 1.25, t.size * 1.25 / 7.0);
        let text = inr.resolve(t.text);
        if text.is_empty() {
            if let Some(slot) = span_out {
                *slot = (1.0, -1.0);
            }
            return;
        }
        if let Some(sys) = sys {
            let (clip_l, clip_t, clip_r, clip_b) = (clip.x, clip.y, clip.right(), clip.bottom());
            let (fb_w, fb_h) = (self.w as i32, self.h as i32);
            let stride = self.w as usize;
            let (origin_x, base) = (t.origin.x, t.origin.y + t.size * 0.9);
            let src_rb = ((t.color.r as u32) << 16) | (t.color.b as u32);
            let src_g = t.color.g as u32;
            let color_a = t.color.a;
            let opaque_color = color_a == 255;
            let record_span = span_out.is_some();
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            if sys.has_styled_shaping() {
                sys.for_each_shaped_glyph_styled(
                    text,
                    t.size,
                    t.bold,
                    t.italic,
                    &mut |pen_x, pen_y, _key, sg, ch| {
                        let x = origin_x + pen_x;
                        match sg {
                            Some(ShapedGlyph::Rgba {
                                width,
                                height,
                                left,
                                top,
                                rgba,
                                ..
                            }) => {
                                let (gx, gy) = (x + left as f32, base + pen_y - top as f32);
                                if record_span && height > 0 {
                                    min_y = min_y.min(floorf(gy));
                                    max_y = max_y.max(ceilf(gy + height as f32));
                                }
                                if width == 0
                                    || height == 0
                                    || rgba.len() != (width as usize) * (height as usize) * 4
                                    || gx >= clip_r
                                    || gy >= clip_b
                                    || gx + ((width - 1) as f32) < clip_l
                                    || gy + ((height - 1) as f32) < clip_t
                                {
                                    return;
                                }
                                let mut written = 0u64;
                                let fb = self.fb.as_mut();
                                for row in 0..height {
                                    let sample_y = gy + row as f32;
                                    let iy = sample_y as i32;
                                    if iy < 0
                                        || iy >= fb_h
                                        || sample_y < clip_t
                                        || sample_y >= clip_b
                                    {
                                        continue;
                                    }
                                    let dst_row = strip_row::<STRIP>(iy as usize, first) * stride;
                                    let src_row = (row as usize) * (width as usize) * 4;
                                    for col in 0..width {
                                        let sample_x = gx + col as f32;
                                        let ix = sample_x as i32;
                                        if ix < 0
                                            || ix >= fb_w
                                            || sample_x < clip_l
                                            || sample_x >= clip_r
                                        {
                                            continue;
                                        }
                                        let off = src_row + col as usize * 4;
                                        let a = rgba[off + 3];
                                        if a == 0 {
                                            continue;
                                        }
                                        let ma = if opaque_color {
                                            a
                                        } else {
                                            ((u16::from(a) * u16::from(color_a) + 127) / 255) as u8
                                        };
                                        if ma == 0 {
                                            continue;
                                        }
                                        let p = &mut fb[dst_row + ix as usize];
                                        *p = Self::blend(
                                            *p,
                                            Color::rgba(
                                                rgba[off],
                                                rgba[off + 1],
                                                rgba[off + 2],
                                                ma,
                                            ),
                                        );
                                        written += 1;
                                    }
                                }
                                self.pixels_written += written;
                            }
                            Some(ShapedGlyph::Alpha(g)) => {
                                let (gx, gy) = (x + g.left as f32, base + pen_y - g.top as f32);
                                if record_span && g.height > 0 {
                                    min_y = min_y.min(floorf(gy));
                                    max_y = max_y.max(ceilf(gy + g.height as f32));
                                }
                                if g.width == 0
                                    || g.height == 0
                                    || gx >= clip_r
                                    || gy >= clip_b
                                    || gx + ((g.width - 1) as f32) < clip_l
                                    || gy + ((g.height - 1) as f32) < clip_t
                                {
                                    return;
                                }
                                let mut written = 0u64;
                                let fb = self.fb.as_mut();
                                let gw = g.width as usize;
                                for row in 0..g.height {
                                    let sample_y = gy + row as f32;
                                    let iy = sample_y as i32;
                                    if iy < 0
                                        || iy >= fb_h
                                        || sample_y < clip_t
                                        || sample_y >= clip_b
                                    {
                                        continue;
                                    }
                                    let dst_row = strip_row::<STRIP>(iy as usize, first) * stride;
                                    let src_row = row as usize * gw;
                                    for col in 0..g.width {
                                        let sample_x = gx + col as f32;
                                        let ix = sample_x as i32;
                                        if ix < 0
                                            || ix >= fb_w
                                            || sample_x < clip_l
                                            || sample_x >= clip_r
                                        {
                                            continue;
                                        }
                                        let a = g.alpha[src_row + col as usize];
                                        if a == 0 {
                                            continue;
                                        }
                                        let ma = if opaque_color {
                                            a
                                        } else {
                                            ((u16::from(a) * u16::from(color_a) + 127) / 255) as u8
                                        };
                                        let p = &mut fb[dst_row + ix as usize];
                                        *p = Self::blend(*p, Color { a: ma, ..t.color });
                                        written += 1;
                                    }
                                }
                                self.pixels_written += written;
                            }
                            None => {
                                let y = t.origin.y + pen_y;
                                if record_span {
                                    min_y = min_y.min(floorf(y));
                                    max_y = max_y.max(ceilf(y + lh + 1.0));
                                }
                                if !t.bold && !t.italic && ch != ' ' && glyph_rows(ch).is_none() {
                                    let adv = char_advance(ch, t.size);
                                    let r = Rect::new(x, y + rh, adv * 0.8, lh - 2.0 * rh);
                                    self.fill_at::<STRIP>(
                                        r,
                                        t.color,
                                        0.0,
                                        Some(t.color),
                                        clip,
                                        first,
                                    );
                                } else {
                                    self.draw_bitmap_glyph::<STRIP>(
                                        t,
                                        ch,
                                        Point::new(x, y),
                                        clip,
                                        first,
                                    );
                                }
                            }
                        }
                    },
                );
                if let Some(slot) = span_out {
                    *slot = if min_y <= max_y {
                        (min_y, max_y)
                    } else {
                        (1.0, -1.0)
                    };
                }
                return;
            }
            sys.for_each_shaped_glyph(text, t.size, &mut |pen_x, pen_y, _key, g, ch| {
                let styled = g
                    .filter(|_| t.bold || t.italic)
                    .and_then(|g| emphasized_glyph(g, t.size, t.bold, t.italic));
                let g = styled
                    .as_ref()
                    .map(|g| GlyphRef {
                        width: g.width,
                        height: g.height,
                        left: g.left,
                        top: g.top,
                        advance: g.advance,
                        alpha: &g.alpha,
                    })
                    .or(g);
                let x = origin_x + pen_x;
                if let Some(g) = g {
                    let (gx, gy) = (x + g.left as f32, base + pen_y - g.top as f32);
                    if record_span && g.height > 0 {
                        min_y = min_y.min(floorf(gy));
                        max_y = max_y.max(ceilf(gy + g.height as f32));
                    }
                    if g.width == 0
                        || g.height == 0
                        || gx >= clip_r
                        || gy >= clip_b
                        || gx + ((g.width - 1) as f32) < clip_l
                        || gy + ((g.height - 1) as f32) < clip_t
                    {
                        return;
                    }
                    let lo_x = clip_l.max(0.0);
                    let hi_x = clip_r.min(fb_w as f32);
                    let lo_y = clip_t.max(0.0);
                    let hi_y = clip_b.min(fb_h as f32);
                    let mut c0 = (floorf((lo_x - gx).max(0.0)) as u32).min(g.width);
                    while c0 < g.width {
                        let px = gx + c0 as f32;
                        if px >= clip_l && (px as i32) >= 0 {
                            break;
                        }
                        c0 += 1;
                    }
                    let mut c1 = (ceilf((hi_x - gx).max(0.0)) as u32).min(g.width);
                    while c1 > c0 {
                        let px = gx + (c1 - 1) as f32;
                        if px < clip_r && (px as i32) < fb_w {
                            break;
                        }
                        c1 -= 1;
                    }
                    if c0 >= c1 {
                        return;
                    }
                    let mut r0 = (floorf((lo_y - gy).max(0.0)) as u32).min(g.height);
                    while r0 < g.height {
                        let py = gy + r0 as f32;
                        if py >= clip_t && (py as i32) >= 0 {
                            break;
                        }
                        r0 += 1;
                    }
                    let mut r1 = (ceilf((hi_y - gy).max(0.0)) as u32).min(g.height);
                    while r1 > r0 {
                        let py = gy + (r1 - 1) as f32;
                        if py < clip_b && (py as i32) < fb_h {
                            break;
                        }
                        r1 -= 1;
                    }
                    if r0 >= r1 {
                        return;
                    }
                    let gw = g.width as usize;
                    let ix0 = (gx + c0 as f32) as i32;
                    let ix_last = (gx + (c1 - 1) as f32) as i32;
                    let iy0 = (gy + r0 as f32) as i32;
                    let iy_last = (gy + (r1 - 1) as f32) as i32;
                    let linear_x = (ix_last - ix0) == (c1 - 1 - c0) as i32;
                    let linear_y = (iy_last - iy0) == (r1 - 1 - r0) as i32;
                    let fb = self.fb.as_mut();
                    let mut written = 0u64;
                    let argb_full = t.color.to_argb();
                    if linear_x && linear_y {
                        let span = (c1 - c0) as usize;
                        let dx = ix0 as usize;
                        for row in r0..r1 {
                            let iy = (iy0 + (row - r0) as i32) as usize;
                            let dst_row = strip_row::<STRIP>(iy, first) * stride + dx;
                            let src_row = row as usize * gw + c0 as usize;
                            let alphas = &g.alpha[src_row..src_row + span];
                            let dst = &mut fb[dst_row..dst_row + span];
                            if opaque_color {
                                for (p, &a) in dst.iter_mut().zip(alphas) {
                                    if a == 0 {
                                        continue;
                                    }
                                    *p = if a == 255 {
                                        argb_full
                                    } else {
                                        Self::blend_swar(*p, src_rb, src_g, a as u32)
                                    };
                                    written += 1;
                                }
                            } else {
                                let ca = u32::from(color_a);
                                for (p, &a) in dst.iter_mut().zip(alphas) {
                                    if a == 0 {
                                        continue;
                                    }
                                    let ma = ((u32::from(a) * ca + 127) / 255) as u8;
                                    if ma != 0 {
                                        *p = if ma == 255 {
                                            argb_full
                                        } else {
                                            Self::blend_swar(*p, src_rb, src_g, ma as u32)
                                        };
                                    }
                                    written += 1;
                                }
                            }
                        }
                    } else {
                        for row in r0..r1 {
                            let iy = (gy + row as f32) as i32;
                            if iy < 0 || iy >= fb_h {
                                continue;
                            }
                            let dst_row = strip_row::<STRIP>(iy as usize, first) * stride;
                            let src_row = row as usize * gw;
                            for col in c0..c1 {
                                let a = g.alpha[src_row + col as usize];
                                if a == 0 {
                                    continue;
                                }
                                let ix = (gx + col as f32) as i32;
                                if ix < 0 || ix >= fb_w {
                                    continue;
                                }
                                let ma = if opaque_color {
                                    a
                                } else {
                                    ((u16::from(a) * u16::from(color_a) + 127) / 255) as u8
                                };
                                let p = &mut fb[dst_row + ix as usize];
                                *p = Self::blend(*p, Color { a: ma, ..t.color });
                                written += 1;
                            }
                        }
                    }
                    self.pixels_written += written;
                    return;
                }
                let y = t.origin.y + pen_y;
                if record_span {
                    min_y = min_y.min(floorf(y));
                    max_y = max_y.max(ceilf(y + lh + 1.0));
                }
                if !t.bold && !t.italic && ch != ' ' && glyph_rows(ch).is_none() {
                    let adv = char_advance(ch, t.size);
                    let r = Rect::new(x, y + rh, adv * 0.8, lh - 2.0 * rh);
                    self.fill_at::<STRIP>(r, t.color, 0.0, Some(t.color), clip, first);
                } else {
                    self.draw_bitmap_glyph::<STRIP>(t, ch, Point::new(x, y), clip, first);
                }
            });
            if let Some(slot) = span_out {
                *slot = if min_y <= max_y {
                    (min_y, max_y)
                } else {
                    (1.0, -1.0)
                };
            }
            return;
        }

        if t.bold || t.italic {
            let mut x = t.origin.x;
            for ch in visual_order(text).chars() {
                self.draw_bitmap_glyph::<STRIP>(t, ch, Point::new(x, t.origin.y), clip, first);
                x += char_advance(ch, t.size);
            }
            return;
        }

        // Built-in 5x7 bitmap font fast path.
        if t.color.a == 0 {
            return;
        }
        if lh.is_finite() && lh > 0.0 && t.origin.y.is_finite() {
            let bot = bitmap_text_bottom(t.origin.y, lh, rh);
            if t.origin.y >= clip.bottom() || bot <= clip.y {
                return;
            }
        }
        let (clip_l, clip_t, clip_r, clip_b) = (clip.x, clip.y, clip.right(), clip.bottom());
        let (fb_w, fb_h, stride) = (self.w as i32, self.h as i32, self.w as usize);
        let ch_h = rh * 0.85;
        let mut row_spans = [(0usize, 0usize); 7];
        let mut any_row = false;
        for (row, span) in row_spans.iter_mut().enumerate() {
            let cy = t.origin.y + row as f32 * rh;
            let ry0 = cy.max(clip_t);
            let ry1 = (cy + ch_h).min(clip_b);
            if ry1 > ry0 {
                let y0 = ry0.max(0.0) as i32;
                let y1 = (ceilf(ry0 + (ry1 - ry0)) as i32).min(fb_h);
                if y0 < y1 {
                    *span = (y0 as usize, y1 as usize);
                    any_row = true;
                }
            }
        }
        let opaque = t.color.a == 255;
        let val = t.color.to_argb();
        let a = t.color.a as u32;
        let inv = 255 - a;
        let sa_rb = (((t.color.r as u32) << 16) | (t.color.b as u32)) * a + 0x0080_0080;
        let sa_g = (t.color.g as u32) * a + 128;

        if text.is_ascii() {
            let bytes = text.as_bytes();
            if !any_row && bytes.iter().all(|&b| (b' '..=b'~').contains(&b)) {
                return;
            }
            #[inline(always)]
            fn ceil_pos(v: f32) -> i32 {
                let i = v as i32;
                i + i32::from(v > i as f32)
            }
            let adv = t.size * 0.6;
            let cw = adv / 5.0;
            let cw_fill = cw * 0.85;
            let mut x = t.origin.x;
            let mut start = 0usize;
            if x < clip_l && adv > 0.0 {
                let skip = (floorf((clip_l - x) / adv) as i32 - 1).max(0) as usize;
                if skip >= bytes.len() {
                    return;
                }
                start = skip;
                x += skip as f32 * adv;
            }
            let mut written = 0u64;
            let mut fallback_at = None;
            let fb_wf = fb_w as f32;
            let unclipped_l = clip_l.max(0.0);
            let unclipped_r = clip_r.min(fb_wf);
            let use_mask_batch = opaque && adv > 0.0 && adv <= 14.0 && stride >= 16;
            {
                let fb = self.fb.as_mut();
                let mut pos = start;
                let mut chunk_bx = [0u32; 32];
                let mut chunk_cm = [[0u16; 5]; 32];
                let mut chunk_gi = [0u8; 32];
                while pos < bytes.len() {
                    if x >= clip_r {
                        break;
                    }
                    if use_mask_batch
                        && x >= unclipped_l
                        && x + adv <= unclipped_r
                        && (x as usize) + 16 <= stride
                    {
                        let mut k = 0usize;
                        while pos < bytes.len() && k < 32 {
                            if x >= clip_r {
                                break;
                            }
                            let b = bytes[pos];
                            if b == b' ' {
                                x += adv;
                                pos += 1;
                                continue;
                            }
                            if !(b' '..=b'~').contains(&b) {
                                fallback_at = Some((pos, x));
                                pos = bytes.len();
                                break;
                            }
                            if x + adv > unclipped_r || (x as usize) + 16 > stride {
                                break;
                            }
                            let bx = x as usize;
                            let mut cm = [0u16; 5];
                            let mut cx = x;
                            for m in &mut cm {
                                let rx1 = cx + cw_fill;
                                let x0 = cx as i32;
                                let x1 = ceil_pos(cx + (rx1 - cx));
                                if x0 < x1 {
                                    let sh = (x0 as usize).saturating_sub(bx);
                                    let len = (x1 - x0) as u32;
                                    if sh + len as usize <= 16 {
                                        *m = (((1u32 << len) - 1) << sh) as u16;
                                    }
                                }
                                cx += cw;
                            }
                            chunk_bx[k] = bx as u32;
                            chunk_cm[k] = cm;
                            chunk_gi[k] = b - b' ';
                            k += 1;
                            x += adv;
                            pos += 1;
                        }
                        if k > 0 {
                            for (row, &(y0, y1)) in row_spans.iter().enumerate() {
                                if y0 >= y1 {
                                    continue;
                                }
                                let rows_n = (y1 - y0) as u64;
                                if y1 - y0 == 2 {
                                    let b0 = strip_row::<STRIP>(y0, first) * stride;
                                    let b1 = strip_row::<STRIP>(y0 + 1, first) * stride;
                                    let (s0, s1) = if b0 < b1 {
                                        let (lo, hi) = fb.split_at_mut(b1);
                                        (&mut lo[b0..b0 + stride], &mut hi[..stride])
                                    } else {
                                        let (lo, hi) = fb.split_at_mut(b0);
                                        (&mut hi[..stride], &mut lo[b1..b1 + stride])
                                    };
                                    let mut row_written = 0u64;
                                    for i in 0..k {
                                        let bits = FONT5X7[chunk_gi[i] as usize][row];
                                        if bits == 0 {
                                            continue;
                                        }
                                        let cm = chunk_cm[i];
                                        let mut mask = if bits & 16 != 0 { cm[0] } else { 0 }
                                            | if bits & 8 != 0 { cm[1] } else { 0 }
                                            | if bits & 4 != 0 { cm[2] } else { 0 }
                                            | if bits & 2 != 0 { cm[3] } else { 0 }
                                            | if bits & 1 != 0 { cm[4] } else { 0 };
                                        row_written += mask.count_ones() as u64;
                                        let bx = chunk_bx[i] as usize;
                                        let r0: &mut [u32; 16] =
                                            (&mut s0[bx..bx + 16]).try_into().unwrap();
                                        let r1: &mut [u32; 16] =
                                            (&mut s1[bx..bx + 16]).try_into().unwrap();
                                        while mask != 0 {
                                            let tz = (mask.trailing_zeros() & 15) as usize;
                                            r0[tz] = val;
                                            r1[tz] = val;
                                            mask &= mask - 1;
                                        }
                                    }
                                    written += row_written * 2;
                                } else {
                                    let mut row_written = 0u64;
                                    for i in 0..k {
                                        let bits = FONT5X7[chunk_gi[i] as usize][row];
                                        if bits == 0 {
                                            continue;
                                        }
                                        let cm = chunk_cm[i];
                                        let mask0 = if bits & 16 != 0 { cm[0] } else { 0 }
                                            | if bits & 8 != 0 { cm[1] } else { 0 }
                                            | if bits & 4 != 0 { cm[2] } else { 0 }
                                            | if bits & 2 != 0 { cm[3] } else { 0 }
                                            | if bits & 1 != 0 { cm[4] } else { 0 };
                                        row_written += mask0.count_ones() as u64;
                                        let bx = chunk_bx[i] as usize;
                                        for y in y0..y1 {
                                            let base = strip_row::<STRIP>(y, first) * stride + bx;
                                            let r: &mut [u32; 16] =
                                                (&mut fb[base..base + 16]).try_into().unwrap();
                                            let mut mask = mask0;
                                            while mask != 0 {
                                                let tz = (mask.trailing_zeros() & 15) as usize;
                                                r[tz] = val;
                                                mask &= mask - 1;
                                            }
                                        }
                                    }
                                    written += row_written * rows_n;
                                }
                            }
                        }
                        continue;
                    }
                    let b = bytes[pos];
                    if x + adv <= clip_l || b == b' ' {
                        x += adv;
                        pos += 1;
                        continue;
                    }
                    if (b' '..=b'~').contains(&b) {
                        let rows = &FONT5X7[(b - b' ') as usize];
                        let mut col_spans = [(0usize, 0usize); 5];
                        if x >= unclipped_l && x + adv <= unclipped_r {
                            for (col, span) in col_spans.iter_mut().enumerate() {
                                let cx = x + col as f32 * cw;
                                let rx1 = cx + cw_fill;
                                let x0 = cx as i32;
                                let x1 = ceil_pos(cx + (rx1 - cx));
                                if x0 < x1 {
                                    *span = (x0 as usize, x1 as usize);
                                }
                            }
                        } else {
                            for (col, span) in col_spans.iter_mut().enumerate() {
                                let cx = x + col as f32 * cw;
                                let rx0 = cx.max(clip_l);
                                let rx1 = (cx + cw_fill).min(clip_r);
                                if rx1 > rx0 {
                                    let x0 = rx0.max(0.0) as i32;
                                    let x1 = (ceilf(rx0 + (rx1 - rx0)) as i32).min(fb_w);
                                    if x0 < x1 {
                                        *span = (x0 as usize, x1 as usize);
                                    }
                                }
                            }
                        }
                        if opaque {
                            for row in 0..7 {
                                let bits = rows[row];
                                if bits == 0 {
                                    continue;
                                }
                                let (y0, y1) = row_spans[row];
                                if y0 >= y1 {
                                    continue;
                                }
                                let mut row_px = 0usize;
                                for y in y0..y1 {
                                    let base = strip_row::<STRIP>(y, first) * stride;
                                    let row_fb = &mut fb[base..base + stride];
                                    if bits & 16 != 0 {
                                        let (x0, x1) = col_spans[0];
                                        for p in &mut row_fb[x0..x1] {
                                            *p = val;
                                        }
                                    }
                                    if bits & 8 != 0 {
                                        let (x0, x1) = col_spans[1];
                                        for p in &mut row_fb[x0..x1] {
                                            *p = val;
                                        }
                                    }
                                    if bits & 4 != 0 {
                                        let (x0, x1) = col_spans[2];
                                        for p in &mut row_fb[x0..x1] {
                                            *p = val;
                                        }
                                    }
                                    if bits & 2 != 0 {
                                        let (x0, x1) = col_spans[3];
                                        for p in &mut row_fb[x0..x1] {
                                            *p = val;
                                        }
                                    }
                                    if bits & 1 != 0 {
                                        let (x0, x1) = col_spans[4];
                                        for p in &mut row_fb[x0..x1] {
                                            *p = val;
                                        }
                                    }
                                }
                                if bits & 16 != 0 {
                                    row_px += col_spans[0].1 - col_spans[0].0;
                                }
                                if bits & 8 != 0 {
                                    row_px += col_spans[1].1 - col_spans[1].0;
                                }
                                if bits & 4 != 0 {
                                    row_px += col_spans[2].1 - col_spans[2].0;
                                }
                                if bits & 2 != 0 {
                                    row_px += col_spans[3].1 - col_spans[3].0;
                                }
                                if bits & 1 != 0 {
                                    row_px += col_spans[4].1 - col_spans[4].0;
                                }
                                written += (row_px * (y1 - y0)) as u64;
                            }
                        } else {
                            for row in 0..7 {
                                let bits = rows[row];
                                if bits == 0 {
                                    continue;
                                }
                                let (y0, y1) = row_spans[row];
                                if y0 >= y1 {
                                    continue;
                                }
                                for (col, &(x0, x1)) in col_spans.iter().enumerate() {
                                    if bits & (1u8 << (4 - col)) != 0 && x0 < x1 {
                                        for y in y0..y1 {
                                            let base = strip_row::<STRIP>(y, first) * stride;
                                            for p in &mut fb[base + x0..base + x1] {
                                                *p = Self::blend_pre(*p, sa_rb, sa_g, inv);
                                            }
                                        }
                                        written += ((x1 - x0) * (y1 - y0)) as u64;
                                    }
                                }
                            }
                        }
                    } else {
                        fallback_at = Some((pos, x));
                        break;
                    }
                    x += adv;
                    pos += 1;
                }
            }
            self.pixels_written += written;
            if let Some((idx, fx)) = fallback_at {
                self.draw_bitmap_tail::<STRIP>(&bytes[idx..], fx, adv, t, rh, lh, clip, first);
            }
            return;
        }

        let mut x = t.origin.x;
        for ch in visual_order(text).chars() {
            let adv = char_advance(ch, t.size);
            if x >= clip_r {
                break;
            }
            if x + adv <= clip_l {
                x += adv;
                continue;
            }
            if let Some(rows) = glyph_rows(ch) {
                if any_row && ch != ' ' {
                    let cw = adv / 5.0;
                    let cw_fill = cw * 0.85;
                    let mut col_spans = [(0usize, 0usize); 5];
                    for (col, span) in col_spans.iter_mut().enumerate() {
                        let cx = x + col as f32 * cw;
                        let rx0 = cx.max(clip_l);
                        let rx1 = (cx + cw_fill).min(clip_r);
                        if rx1 > rx0 {
                            let x0 = rx0.max(0.0) as i32;
                            let x1 = (ceilf(rx0 + (rx1 - rx0)) as i32).min(fb_w);
                            if x0 < x1 {
                                *span = (x0 as usize, x1 as usize);
                            }
                        }
                    }
                    let fb = self.fb.as_mut();
                    let mut written = 0u64;
                    for row in 0..7 {
                        let bits = rows[row];
                        if bits == 0 {
                            continue;
                        }
                        let (y0, y1) = row_spans[row];
                        if y0 >= y1 {
                            continue;
                        }
                        for (col, &(x0, x1)) in col_spans.iter().enumerate() {
                            if bits & (1u8 << (4 - col)) != 0 && x0 < x1 {
                                if opaque {
                                    for y in y0..y1 {
                                        let base = strip_row::<STRIP>(y, first) * stride;
                                        for px in x0..x1 {
                                            fb[base + px] = val;
                                        }
                                    }
                                } else {
                                    for y in y0..y1 {
                                        let base = strip_row::<STRIP>(y, first) * stride;
                                        for px in x0..x1 {
                                            fb[base + px] =
                                                Self::blend_pre(fb[base + px], sa_rb, sa_g, inv);
                                        }
                                    }
                                }
                                written += ((x1 - x0) * (y1 - y0)) as u64;
                            }
                        }
                    }
                    self.pixels_written += written;
                }
            } else if ch != ' ' {
                let r = Rect::new(x, t.origin.y + rh, adv * 0.8, lh - 2.0 * rh);
                self.fill_at::<STRIP>(r, t.color, 0.0, Some(t.color), clip, first);
            }
            x += adv;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bitmap_tail<const STRIP: bool>(
        &mut self,
        bytes: &[u8],
        mut x: f32,
        adv: f32,
        t: &TextItem,
        rh: f32,
        lh: f32,
        clip: Rect,
        first: u32,
    ) {
        for &b in bytes {
            if x >= clip.right() {
                break;
            }
            if x + adv <= clip.x {
                x += adv;
                continue;
            }
            let ch = b as char;
            if let Some(rows) = glyph_rows(ch) {
                for_each_char_cell(rows, x, t.origin.y, adv, rh, |cx, cy, cw, ch| {
                    self.fill_at::<STRIP>(
                        Rect::new(cx, cy, cw, ch),
                        t.color,
                        0.0,
                        None,
                        clip,
                        first,
                    );
                });
            } else if ch != ' ' {
                let r = Rect::new(x, t.origin.y + rh, adv * 0.8, lh - 2.0 * rh);
                self.fill_at::<STRIP>(r, t.color, 0.0, Some(t.color), clip, first);
            }
            x += adv;
        }
    }

    /// Export to a caller-selected local path using the process's filesystem permissions.
    #[cfg(feature = "std")]
    pub fn write_ppm(&self, path: &str) -> std::io::Result<()> {
        let mut f = std::fs::File::create(path)?;
        write!(f, "P6\n{} {}\n255\n", self.w, self.h)?;
        let mut row = Vec::with_capacity((self.w * 3) as usize);
        for y in 0..self.h {
            row.clear();
            for x in 0..self.w {
                let c = self.pixel(x, y);
                row.extend_from_slice(&[c.r, c.g, c.b]);
            }
            f.write_all(&row)?;
        }
        Ok(())
    }
}

/// Rows of the built-in 5×7 font for `ch` (bit 4 = leftmost pixel), if ASCII.
pub fn glyph_rows(ch: char) -> Option<&'static [u8; 7]> {
    (' '..='~')
        .contains(&ch)
        .then(|| &FONT5X7[(ch as usize) - 32])
}

const fn unpack_font(enc: &[u8]) -> [[u8; 7]; 95] {
    let (mut out, mut i) = ([[0u8; 7]; 95], 0);
    while i < 95 {
        let mut r = 0;
        while r < 7 {
            out[i][r] = enc[i * 7 + r] - b'0';
            r += 1;
        }
        i += 1;
    }
    out
}

static FONT5X7: [[u8; 7]; 95] = unpack_font(concat!(
    "00000004444404:::0000::O:O::4?D>5N4IJ248;C<BD8EB=4480000248884284222484E>O>E4044?4400000<48000?",
    "00000000<<122488@>ACEIA>4<4444>>A1248OO2421A>26:BO22O@N11A>68@NAA>O124888>AA>AA>>AA?12<0<<0<<00",
    "<<0<48248@84200O0O008421248>A16404>AGEF@>>AAOAAANAANAAN>A@@@A>LBAAABLO@@N@@OO@@N@@@>A@GAA?AAAOA",
    "AA>44444>72222B<ABDHDBA@@@@@@OAKEEAAAAAIECAA>AAAAA>NAAN@@@>AAAEB=NAANDBA?@@>11NO444444AAAAAA>AA",
    "AAA:4AAAEEKAA:444:AAA:4444O1248@O>88888>@@84211>22222>4:A0000000000O842000000>1?A?@@NAAAN00>A@A",
    ">11?AAA?00>AO@>698N88800?AA?1@@NAAAA40<444>20622B<@@BDHDB<44444>00JEEEE00NAAAA00>AAA>0NAAN@@001",
    "?AA?00FI@@@00?@>1N88L889600AAAC=00AAA:400AEEE:00A:4:A00AAA?100O248O688L8864444444<22722<009F000"
).as_bytes());

#[cfg(test)]
fn rounded_contains(rect: Rect, radius: f32, px: f32, py: f32) -> bool {
    let r = radius.min(rect.w / 2.0).min(rect.h / 2.0);
    if r <= 0.0 {
        return true;
    }
    let near = |p: f32, s: f32, e: f32| p.max(s + r).min((e - r).max(s + r));
    let (dx, dy) = (
        px - near(px, rect.x, rect.right()),
        py - near(py, rect.y, rect.bottom()),
    );
    dx * dx + dy * dy <= r * r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ri(
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
        radius: f32,
        border: Option<Color>,
    ) -> DisplayItem {
        DisplayItem::Rect {
            rect: Rect::new(x, y, w, h),
            color,
            radius,
            border,
        }
    }
    fn ti(x: f32, y: f32, text: InternId, size: f32, color: Color) -> DisplayItem {
        DisplayItem::Text(TextItem {
            origin: Point::new(x, y),
            text,
            size,
            color,
            bold: false,
            italic: false,
        })
    }
    fn dmg(r: Rect) -> Damage {
        Damage { rects: vec![r] }
    }

    #[test]
    fn styled_alpha_and_color_glyphs_respect_fractional_clips_and_removal_damage() {
        struct StyledGlyphs;
        impl TextSystem for StyledGlyphs {
            fn measure(&self, _: &str, _: f32) -> Size {
                Size::new(2.0, 10.0)
            }
            fn stable_glyphs(&self) -> bool {
                true
            }
            fn has_styled_shaping(&self) -> bool {
                true
            }
            #[allow(clippy::type_complexity)]
            fn for_each_shaped_glyph_styled(
                &self,
                _: &str,
                _: f32,
                bold: bool,
                _: bool,
                f: &mut dyn FnMut(f32, f32, u64, Option<ShapedGlyph<'_>>, char),
            ) {
                f(
                    0.0,
                    0.0,
                    0,
                    Some(ShapedGlyph::Alpha(GlyphRef {
                        width: 1,
                        height: 1,
                        left: 0,
                        top: 0,
                        advance: 1.0,
                        alpha: &[255],
                    })),
                    'A',
                );
                f(
                    if bold { 12.0 } else { 1.0 },
                    0.0,
                    1,
                    Some(ShapedGlyph::Rgba {
                        width: 1,
                        height: 1,
                        left: 0,
                        top: 0,
                        advance: 1.0,
                        rgba: &[255; 4],
                    }),
                    'B',
                );
            }
        }
        let mut inr = Interner::new();
        let DisplayItem::Text(mut text) =
            ti(6.75, 4.25, inr.get_or_intern("AB"), 10.0, Color::WHITE)
        else {
            unreachable!()
        };
        text.bold = true;
        let items = [DisplayItem::Text(text)];
        let mut renderer = CpuRenderer::new(24, 24, Color::BLACK);
        for x in [6.75, 18.75] {
            renderer.render_with_sys(
                &items,
                &inr,
                &dmg(Rect::new(x, 13.25, 1.0, 1.0)),
                Some(&StyledGlyphs),
            );
            assert_eq!(renderer.pixel(x as u32, 13), Color::WHITE);
        }
        let mut ink = InkDamage::default();
        ink.update(&items, &inr, &StyledGlyphs, &mut Damage::default());
        let mut removal = Damage::default();
        ink.update(&[], &inr, &StyledGlyphs, &mut removal);
        renderer.render_with_ink(&[], &inr, &removal, &StyledGlyphs, &ink);
        for x in [6, 18] {
            assert_eq!(renderer.pixel(x, 13), Color::BLACK);
        }
    }

    #[test]
    fn shaped_ink_damage_tracks_tall_glyph_emphasis() {
        struct TallGlyph;
        impl TextSystem for TallGlyph {
            fn measure(&self, _: &str, _: f32) -> Size {
                Size::new(3.0, 10.0)
            }
            fn glyph(&self, _: char, _: f32) -> Option<GlyphImage> {
                Some(GlyphImage {
                    width: 3,
                    height: 80,
                    left: 0,
                    top: 0,
                    advance: 3.0,
                    alpha: vec![255; 240],
                })
            }
        }
        let mut inr = Interner::new();
        let DisplayItem::Text(mut t) = ti(5.0, 0.0, inr.get_or_intern("T"), 8.0, Color::WHITE)
        else {
            unreachable!()
        };
        let mut ink = InkDamage::default();
        for italic in [true, false] {
            t.italic = italic;
            let mut damage = Damage::default();
            ink.update(&[DisplayItem::Text(t)], &inr, &TallGlyph, &mut damage);
            // The italic top row reaches x=23, far outside the 8px font size.
            assert!(damage.bounds().right() >= 24.0);
        }
    }

    #[test]
    fn overlapping_bitmap_cells_apply_text_opacity_once() {
        let mut inr = Interner::new();
        let DisplayItem::Text(mut t) = ti(
            2.25,
            2.25,
            inr.get_or_intern("T"),
            70.0,
            Color::WHITE.with_alpha(128),
        ) else {
            unreachable!()
        };
        t.bold = true;
        let mut r = CpuRenderer::new(64, 96, Color::BLACK);
        let full = dmg(Rect::new(0.0, 0.0, 64.0, 96.0));
        r.render_with_sys(&[DisplayItem::Text(t)], &inr, &full, None);
        assert_eq!((0..64).map(|x| r.pixel(x, 3).r).max(), Some(128));
        assert_eq!(r.pixel(42, 3).r, 128);
    }

    #[test]
    fn emphasized_bitmap_text_paints_missing_glyphs() {
        let mut inr = Interner::new();
        let DisplayItem::Text(mut t) = ti(0.0, 0.0, inr.get_or_intern("界"), 18.0, Color::WHITE)
        else {
            unreachable!()
        };
        for (bold, italic) in [(true, false), (false, true)] {
            t.bold = bold;
            t.italic = italic;
            let mut r = CpuRenderer::new(32, 32, Color::BLACK);
            r.render_with_sys(
                &[DisplayItem::Text(t)],
                &inr,
                &dmg(Rect::new(0.0, 0.0, 32.0, 32.0)),
                None,
            );
            assert_eq!(r.pixel(8, 10), Color::WHITE);
        }
    }

    #[test]
    fn fast_rounded_fill_matches_reference() {
        for (rect, rad, bdr) in [
            (Rect::new(2.25, 3.75, 21.5, 17.5), 5.0, None),
            (
                Rect::new(1.5, 1.5, 19.0, 11.0),
                4.5,
                Some(Color::rgb(255, 0, 0)),
            ),
            (
                Rect::new(0.0, 0.0, 10.0, 10.0),
                8.0,
                Some(Color::rgba(0, 255, 0, 140)),
            ),
        ] {
            let clip = Rect::new(0.0, 0.0, 32.0, 32.0);
            let col = Color::rgba(40, 120, 220, 200);
            let mut fast = CpuRenderer::new(32, 32, Color::BLACK);
            fast.fill_at::<false>(rect, col, rad, bdr, clip, 0);
            let mut ref_fb = vec![Color::BLACK.to_argb(); 32 * 32];
            let mut ref_written = 0u64;
            let r = rect.intersect(clip);
            let (x0, y0) = (r.x.max(0.0) as i32, r.y.max(0.0) as i32);
            let (x1, y1) = (
                (ceilf(r.right()) as i32).min(32),
                (ceilf(r.bottom()) as i32).min(32),
            );
            for y in y0..y1 {
                for x in x0..x1 {
                    if rad > 0.0 && !rounded_contains(rect, rad, x as f32 + 0.5, y as f32 + 0.5) {
                        continue;
                    }
                    let is_b = bdr.is_some()
                        && (x as f32 - rect.x < 1.0
                            || rect.right() - (x as f32 + 1.0) < 1.0
                            || y as f32 - rect.y < 1.0
                            || rect.bottom() - (y as f32 + 1.0) < 1.0);
                    let p = &mut ref_fb[y as usize * 32 + x as usize];
                    *p = CpuRenderer::<Vec<u32>>::blend(*p, if is_b { bdr.unwrap() } else { col });
                    ref_written += 1;
                }
            }
            assert_eq!(fast.fb, ref_fb);
            assert_eq!(fast.pixels_written, ref_written);
        }
    }

    #[test]
    fn fast_rounded_border_matches_reference() {
        for (rect, rad, width, col) in [
            (
                Rect::new(2.0, 3.0, 26.0, 22.0),
                6.0,
                1.0,
                Color::rgb(60, 60, 72),
            ),
            (
                Rect::new(1.25, 2.75, 25.5, 21.5),
                5.0,
                2.5,
                Color::rgba(220, 140, 40, 180),
            ),
            (
                Rect::new(0.0, 0.0, 14.0, 12.0),
                2.0,
                4.0,
                Color::rgb(100, 200, 255),
            ),
            (
                Rect::new(0.5, 0.5, 30.0, 30.0),
                0.0,
                1.0,
                Color::rgba(255, 255, 255, 128),
            ),
        ] {
            let clip = Rect::new(0.0, 0.0, 32.0, 32.0);
            let mut fast = CpuRenderer::new(32, 32, Color::BLACK);
            fast.draw_border_at::<false>(rect, col, rad, width, clip, 0);

            let mut ref_fb = vec![Color::BLACK.to_argb(); 32 * 32];
            let mut ref_written = 0u64;
            let r = rect.intersect(clip);
            let (x0, y0) = (r.x.max(0.0) as i32, r.y.max(0.0) as i32);
            let (x1, y1) = (
                (ceilf(r.right()) as i32).min(32),
                (ceilf(r.bottom()) as i32).min(32),
            );
            let rr = rad.max(0.0).min(rect.w * 0.5).min(rect.h * 0.5);
            let (hx, hy) = (rect.w * 0.5, rect.h * 0.5);
            let (cx, cy) = (rect.x + hx, rect.y + hy);
            let (bx, by) = (hx - rr, hy - rr);
            let src_rb = ((col.r as u32) << 16) | (col.b as u32);
            let src_g = col.g as u32;
            let base_a = col.a as f32;
            for y in y0..y1 {
                let dy = (y as f32 + 0.5 - cy).abs() - by;
                for x in x0..x1 {
                    let dx = (x as f32 + 0.5 - cx).abs() - bx;
                    let ox = dx.max(0.0);
                    let oy = dy.max(0.0);
                    let dist = sqrtf(ox * ox + oy * oy) + dx.max(dy).min(0.0) - rr;
                    let outer = (0.5 - dist).clamp(0.0, 1.0);
                    let inner = (0.5 - (dist + width)).clamp(0.0, 1.0);
                    let cov = (outer - inner).clamp(0.0, 1.0);
                    if cov > 0.002 {
                        let a = (cov * base_a + 0.5) as u32;
                        if a > 0 {
                            let p = &mut ref_fb[y as usize * 32 + x as usize];
                            *p = if a >= 255 {
                                col.to_argb()
                            } else {
                                CpuRenderer::<Vec<u32>>::blend_swar(*p, src_rb, src_g, a)
                            };
                            ref_written += 1;
                        }
                    }
                }
            }
            assert_eq!(fast.fb, ref_fb);
            assert_eq!(fast.pixels_written, ref_written);
        }
    }

    #[test]
    fn swar_blend_matches_exact_division() {
        for a in [0u8, 1, 2, 64, 127, 128, 172, 253, 254, 255] {
            for s in [0u8, 1, 37, 127, 128, 200, 254, 255] {
                for d in [0u8, 1, 53, 127, 128, 211, 254, 255] {
                    let dst = Color::rgb(d, 255 - d, d / 2).to_argb();
                    let src = Color::rgba(s, 255 - s, s / 3, a);
                    let got = CpuRenderer::<Vec<u32>>::blend(dst, src);
                    let exp = if a == 255 {
                        src.to_argb()
                    } else if a == 0 {
                        dst
                    } else {
                        let (aa, inv) = (a as u32, 255 - a as u32);
                        let ch = |sv: u8, sh: u32| {
                            (sv as u32 * aa + ((dst >> sh) & 0xff) * inv + 127) / 255
                        };
                        0xff00_0000 | (ch(src.r, 16) << 16) | (ch(src.g, 8) << 8) | ch(src.b, 0)
                    };
                    assert_eq!(got, exp, "a={a} s={s} d={d}");
                }
            }
        }
    }

    #[test]
    fn rgba8_blit_clips_composites_and_preserves_the_rest() {
        let bg = Color::rgb(32, 64, 96);
        let mut storage = [bg.to_argb(); 11];
        let mut r = CpuRenderer::from_pixels(3, 3, bg, &mut storage[1..10]).unwrap();
        // The first row and column are clipped. The remaining four pixels
        // cover opaque, translucent, and fully transparent input.
        let mut source = [0; 3 * 3 * 4];
        source[16..24].copy_from_slice(&[255, 0, 0, 128, 0, 0, 255, 255]);
        source[28..36].copy_from_slice(&[0, 255, 0, 0, 255, 255, 255, 255]);
        assert!(r.blit_rgba8(-1, -1, 3, 3, &source));
        assert_eq!(
            &*r.fb,
            &[
                Color::rgb(144, 32, 48).to_argb(),
                Color::rgb(0, 0, 255).to_argb(),
                bg.to_argb(),
                bg.to_argb(),
                Color::WHITE.to_argb(),
                bg.to_argb(),
                bg.to_argb(),
                bg.to_argb(),
                bg.to_argb(),
            ]
        );
        assert_eq!(r.pixels_written, 3);
        assert!(r.blit_rgba8(2, 2, 2, 2, &[255; 16]));
        assert_eq!(r.pixel(2, 2), Color::WHITE);
        assert_eq!(r.pixels_written, 4);
        assert_eq!(storage[0], bg.to_argb());
        assert_eq!(storage[10], bg.to_argb());
    }

    #[test]
    fn rgba8_blit_rejects_invalid_input_without_writing() {
        let mut r = CpuRenderer::new(2, 2, Color::BLACK);
        assert!(!r.blit_rgba8(0, 0, 0, 4, &[]));
        assert!(!r.blit_rgba8(0, 0, u32::MAX, 2, &[]));
        assert!(!r.blit_rgba8(0, 0, CpuRenderer::<Vec<u32>>::MAX_RGBA8_PIXELS + 1, 1, &[]));
        assert!(!r.blit_rgba8(0, 0, 1, 1, &[255; 3]));
        assert!(!r.blit_rgba8(0, 0, 1, 1, &[255; 5]));
        assert!(r.blit_rgba8(i32::MIN, i32::MAX, 1, 1, &[255; 4]));
        assert!(r.blit_rgba8(i32::MAX, 0, 1, 1, &[255; 4]));
        r.w = u32::MAX;
        assert!(!r.blit_rgba8(0, 0, 1, 1, &[255; 4]));
        assert_eq!(r.fb, [Color::BLACK.to_argb(); 4]);
        assert_eq!(r.pixels_written, 0);
    }

    #[test]
    fn only_opaque_borders_can_cover_the_clear() {
        let damage = dmg(Rect::new(0.0, 0.0, 12.0, 8.0));
        let interner = Interner::new();
        for alpha in [0, 128, 255] {
            let border = Color::WHITE.with_alpha(alpha);
            let items = [ri(0.0, 0.0, 12.0, 8.0, Color::BLACK, 0.0, Some(border))];
            let mut renderer = CpuRenderer::new(12, 8, Color::BLACK);
            renderer.fb.fill(Color::WHITE.to_argb());
            renderer.render(&items, &interner, &damage);
            assert_eq!(renderer.pixel(0, 0), Color::rgb(alpha, alpha, alpha));
            assert_eq!(renderer.pixel(5, 4), Color::BLACK);
            assert_eq!(renderer.pixels_written, if alpha == 255 { 96 } else { 192 });
        }
    }

    #[test]
    fn moving_bitmap_text_matches_full_redraw_across_fractional_damage() {
        let (mut retained, mut inr) = (CpuRenderer::new(12, 8, Color::BLACK), Interner::new());
        let text = inr.get_or_intern("H");
        let full = dmg(Rect::new(0.0, 0.0, 12.0, 8.0));
        let mut previous = Rect::EMPTY;
        for (x, y) in [(10.125, 6.125), (1.125, 1.125), (0.125, -0.125)] {
            let items = [ti(x, y, text, 5.0, Color::WHITE)];
            let mut fresh = CpuRenderer::new(12, 8, Color::BLACK);
            fresh.render(&items, &inr, &full);
            assert!(fresh.pixels_written > 0);
            let current = Rect::new(x, y, 3.0, 6.25);
            let overlap = Rect::new(-1.0, -1.0, x + 0.9375, 10.0);
            retained.render(
                &items,
                &inr,
                &Damage {
                    rects: vec![previous, current, overlap],
                },
            );
            assert_eq!(retained.fb, fresh.fb, "text origin ({x}, {y})");
            previous = current;
        }
    }

    #[test]
    fn batching_fill_damage_and_translate() {
        let rr = Rect::new;
        let items: Vec<_> = (0..10)
            .map(|_| ri(0.0, 0.0, 4.0, 4.0, Color::WHITE, 0.0, None))
            .collect();
        let b = batch(&items);
        assert_eq!((b.len(), b[0].start, b[0].end), (1, 0, 10));

        let (mut r, inr) = (CpuRenderer::new(20, 20, Color::BLACK), Interner::new());
        let sc = [
            ri(2.0, 2.0, 10.0, 10.0, Color::WHITE, 0.0, None),
            ri(10.0, 2.0, 8.0, 8.0, Color::rgba(255, 0, 0, 128), 0.0, None),
            ri(2.0, 14.0, 8.0, 6.0, Color::WHITE, 4.0, None),
        ];
        r.render(&sc, &inr, &dmg(rr(0.0, 0.0, 20.0, 20.0)));
        assert!(r.pixel(12, 5).r > 100 && r.pixel(12, 5).g < 80);
        assert_eq!(
            (r.pixel(5, 5), r.pixel(18, 18)),
            (Color::WHITE, Color::BLACK)
        );
        assert_eq!(
            (r.pixel(2, 14), r.pixel(6, 17)),
            (Color::BLACK, Color::WHITE)
        );

        let (red, green) = (Color::rgb(255, 0, 0), Color::rgb(0, 255, 0));
        let mut r = CpuRenderer::new(20, 20, Color::BLACK);
        let a = ri(0.0, 0.0, 10.0, 10.0, red, 0.0, None);
        r.render(
            core::slice::from_ref(&a),
            &inr,
            &dmg(rr(0.0, 0.0, 20.0, 20.0)),
        );
        let b2 = [a, ri(10.0, 0.0, 10.0, 10.0, green, 0.0, None)];
        r.render(&b2, &inr, &dmg(rr(10.0, 0.0, 10.0, 20.0)));
        assert_eq!((r.pixel(5, 5), r.pixel(15, 5)), (red, green));

        let mut r = CpuRenderer::new(8, 5, Color::BLACK);
        r.fill_at::<false>(
            rr(-2.0, 0.25, 13.0, 4.0),
            Color::WHITE,
            0.0,
            None,
            rr(2.25, 1.25, 9.0, 1.5),
            0,
        );
        assert_eq!(r.pixels_written, 12);
        let mut r = CpuRenderer::new(100, 40, Color::BLACK);
        r.fill_at::<false>(
            rr(51.75, 1.0, 24.6, 30.0),
            Color::WHITE,
            15.0,
            None,
            rr(0.0, 0.0, 100.0, 40.0),
            0,
        );
        assert_eq!(
            (r.pixel(64, 15), r.pixel(52, 1)),
            (Color::WHITE, Color::BLACK)
        );

        let sc = [ri(90.0, 40.0, 20.0, 20.0, red, 0.0, None)];
        let xs = |dx| {
            let mut fb = vec![0u32; 200 * 100];
            let mut r = CpuRenderer::from_pixels(200, 100, Color::BLACK, &mut fb).unwrap();
            r.render(
                &translate_items(&sc, dx, 0.0),
                &inr,
                &dmg(rr(0.0, 0.0, 200.0, 100.0)),
            );
            (0..200)
                .filter(|&x| fb[50 * 200 + x] == red.to_argb())
                .collect::<Vec<_>>()
        };
        assert_eq!(xs(-50.0), (40..60).collect::<Vec<_>>());
        assert_eq!(xs(50.0), (140..160).collect::<Vec<_>>());
    }

    #[test]
    fn culling_and_strips() {
        let (mut inr, rr) = (Interner::new(), Rect::new);
        let lbl = inr.get_or_intern("x");
        let mut items: Vec<_> = (0..100)
            .flat_map(|y| {
                (0..100).map(move |x| {
                    ri(
                        (x * 10) as f32,
                        (y * 10) as f32,
                        10.0,
                        10.0,
                        Color::rgb(x as u8, y as u8, 128),
                        0.0,
                        None,
                    )
                })
            })
            .collect();
        items.extend([
            ti(5.0, 5.0, lbl, 14.0, Color::WHITE),
            ti(5000.0, 5000.0, lbl, 14.0, Color::WHITE),
        ]);
        let (vp, mut r1, mut r2) = (
            rr(0.0, 0.0, 320.0, 200.0),
            CpuRenderer::new(320, 200, Color::BLACK),
            CpuRenderer::new(320, 200, Color::BLACK),
        );
        let (d, b1) = (dmg(vp), batch(&items).len());
        r1.render(&items, &inr, &d);
        assert_eq!(cull_to_viewport(&mut items, vp), 10_002 - 642);
        r2.render(&items, &inr, &d);
        assert!(r2.fb == r1.fb && r2.items_painted == r1.items_painted && batch(&items).len() < b1);

        let mut edge = vec![
            ri(320.0, 0.0, 10.0, 10.0, Color::WHITE, 0.0, None),
            ri(319.0, 0.0, 10.0, 10.0, Color::WHITE, 0.0, None),
        ];
        assert_eq!((cull_to_viewport(&mut edge, vp), edge.len()), (1, 1));

        let mut long = vec![ti(
            -430.0,
            0.0,
            inr.get_or_intern(&"A".repeat(80)),
            14.0,
            Color::WHITE,
        )];
        let (mut a, mut b, vp2) = (
            CpuRenderer::new(40, 20, Color::BLACK),
            CpuRenderer::new(40, 20, Color::BLACK),
            rr(0.0, 0.0, 40.0, 20.0),
        );
        a.render(&long, &inr, &dmg(vp2));
        cull_to_viewport(&mut long, vp2);
        b.render(&long, &inr, &dmg(vp2));
        assert!(a.fb.contains(&Color::WHITE.to_argb()) && a.fb == b.fb);

        let (w, h) = (50u32, 27u32);
        let sc = [
            ri(0.0, 4.0, w as f32, 8.0, Color::WHITE, 0.0, None),
            ri(
                -1.25,
                5.75,
                31.5,
                19.5,
                Color::rgb(100, 120, 45),
                5.75,
                None,
            ),
            ri(
                2.5,
                -1.25,
                25.75,
                13.5,
                Color::rgba(240, 60, 90, 125),
                3.0,
                Some(Color::rgba(30, 120, 240, 80)),
            ),
            ti(3.25, 2.75, inr.get_or_intern("A界 Z"), 14.0, Color::BLACK),
            ti(
                1.25,
                11.25,
                inr.get_or_intern("שלום a"),
                10.0,
                Color::rgba(200, 240, 20, 170),
            ),
            DisplayItem::Image {
                rect: rr(29.25, 6.75, 24.0, 22.0),
                path: inr.get_or_intern("fixture"),
                radius: 2.5,
                opacity: 255,
            },
        ];
        for clear in [
            Color::BLACK,
            Color::rgba(25, 23, 81, 0),
            Color::rgba(50, 17, 90, 91),
        ] {
            let mut full = CpuRenderer::new(w, h, clear);
            full.render(&sc, &inr, &dmg(rr(0.0, 0.0, w as f32, h as f32)));
            for rows in [1, 4, 16, 32] {
                let (mut next, px) = (0, w as usize * rows);
                let mut scratch = vec![0x55aa33ee; px + 1];
                let ok = CpuRenderer::render_strips(
                    w,
                    h,
                    clear,
                    &sc,
                    &inr,
                    &mut scratch[..px],
                    |f, s| {
                        assert_eq!(
                            (f, s),
                            (next, &full.fb[(f * w) as usize..(f * w) as usize + s.len()])
                        );
                        next += (s.len() / w as usize) as u32;
                    },
                );
                assert!(ok && next == h && scratch[px] == 0x55aa33ee);
            }
        }
        for (bw, bh, len) in [
            (0, 2, 4),
            (2, 0, 4),
            (2, 2, 0),
            (3, 2, 4),
            (65_536, 65_536, 4),
        ] {
            assert!(!CpuRenderer::render_strips(
                bw,
                bh,
                Color::BLACK,
                &[],
                &inr,
                &mut [0; 4][..len],
                |_, _| panic!()
            ));
        }

        let txt = TextItem {
            origin: Point::new(3.25, 7.25),
            text: inr.get_or_intern(&format!("{}g", " ".repeat(70))),
            size: 14.0,
            color: Color::WHITE,
            bold: false,
            italic: false,
        };
        let (mut full, mut cr) = (
            CpuRenderer::new(650, 35, Color::BLACK),
            CpuRenderer::new(650, 35, Color::BLACK),
        );
        full.draw_text::<false>(&txt, &inr, rr(0.0, 0.0, 650.0, 35.0), None, 0, None);
        cr.draw_text::<false>(&txt, &inr, rr(585.0, 22.0, 20.0, 2.0), None, 0, None);
        assert!(cr.pixels_written > 0);
        for y in 22..24 {
            for x in 585..605 {
                assert_eq!(cr.pixel(x, y), full.pixel(x, y));
            }
        }
        let n = cr.pixels_written;
        cr.draw_text::<false>(&txt, &inr, rr(585.0, 25.0, 20.0, 2.0), None, 0, None);
        assert_eq!(cr.pixels_written, n);
    }

    #[test]
    fn shaped_glyph_clip_and_ink_culling() {
        struct Sys {
            stable: bool,
            calls: core::cell::Cell<usize>,
        }
        impl TextSystem for Sys {
            fn measure(&self, _: &str, _: f32) -> Size {
                unreachable!()
            }
            fn stable_glyphs(&self) -> bool {
                self.stable
            }
            fn glyph(&self, ch: char, _: f32) -> Option<GlyphImage> {
                self.calls.set(self.calls.get() + 1);
                if ch == 'F' {
                    return None;
                }
                let (left, top, advance) = match ch {
                    'X' => (-2, 10, 1.5),
                    'Y' => (-8, 20, 1.5),
                    'A' => (-2, 108, 5.0),
                    'B' => (-2, -30, 5.0),
                    _ => (-2, 12, 5.0),
                };
                Some(GlyphImage {
                    width: 4,
                    height: 4,
                    left,
                    top,
                    advance,
                    alpha: vec![128; 16],
                })
            }
        }
        let (mut inr, rr) = (Interner::new(), Rect::new);
        let sys = Sys {
            stable: false,
            calls: core::cell::Cell::new(0),
        };
        let xy = [ti(7.75, 4.25, inr.get_or_intern("XY"), 20.0, Color::WHITE)];
        for (clip, (px, py)) in [
            (rr(6.75, 13.25, 1.0, 1.0), (6, 13)),
            (rr(0.25, 2.25, 1.01, 1.0), (1, 2)),
        ] {
            let mut r = CpuRenderer::new(20, 20, Color::BLACK);
            r.render_with_sys(&xy, &inr, &dmg(clip), Some(&sys));
            assert_ne!(r.pixel(px, py), Color::BLACK);
        }
        assert_eq!(sys.calls.get(), 4);

        let items: Vec<_> = [("A", 100.25), ("B", -40.25), ("F", 8.25), ("C", 400.25)]
            .into_iter()
            .map(|(s, y)| {
                ti(
                    7.75,
                    y,
                    inr.get_or_intern(s),
                    20.0,
                    Color::WHITE.with_alpha(172),
                )
            })
            .collect();
        let d = Damage {
            rects: vec![rr(1.25, 7.75, 22.5, 5.75), rr(1.25, 13.25, 22.5, 2.25)],
        };
        for stable in [false, true] {
            let (sys, mut idx) = (
                Sys {
                    stable,
                    calls: core::cell::Cell::new(0),
                },
                InkDamage::default(),
            );
            idx.update(&items, &inr, &sys, &mut Damage::default());
            sys.calls.set(0);
            let (mut r1, mut r2) = (
                CpuRenderer::new(30, 30, Color::BLACK),
                CpuRenderer::new(30, 30, Color::BLACK),
            );
            r1.render_with_sys(&items, &inr, &d, Some(&sys));
            let c1 = sys.calls.replace(0);
            r2.render_with_ink(&items, &inr, &d, &sys, &idx);
            assert!(
                r2.fb == r1.fb
                    && r2.pixels_written == r1.pixels_written
                    && r2.items_painted == r1.items_painted
            );
            assert_eq!(sys.calls.get() < c1, stable);
        }
    }

    #[test]
    fn clip_border_shadow_line_and_image_cpu_primitives() {
        let mut inr = Interner::new();
        let mut images = ImageStore::default();
        let mut rgba = Vec::with_capacity(4 * 4 * 4);
        for _ in 0..16 {
            rgba.extend_from_slice(&[20, 200, 90, 255]);
        }
        images.insert(
            image_key("logo.png"),
            ImageData::new(4, 4, rgba).expect("valid image"),
        );
        let items = [
            DisplayItem::Shadow {
                rect: Rect::new(10.0, 10.0, 20.0, 20.0),
                radius: 4.0,
                blur: 4.0,
                color: Color::rgba(0, 0, 0, 140),
            },
            DisplayItem::Border {
                rect: Rect::new(10.0, 10.0, 20.0, 20.0),
                color: Color::rgb(255, 0, 0),
                radius: 6.0,
                width: 2.0,
            },
            DisplayItem::Line {
                a: Point::new(4.0, 4.0),
                b: Point::new(8.0, 8.0),
                width: 2.0,
                color: Color::rgb(0, 0, 255),
            },
            DisplayItem::PushClip {
                rect: Rect::new(35.0, 10.0, 8.0, 10.0),
            },
            DisplayItem::Rect {
                rect: Rect::new(35.0, 10.0, 20.0, 10.0),
                color: Color::rgb(255, 255, 0),
                radius: 0.0,
                border: None,
            },
            DisplayItem::PopClip,
            DisplayItem::Image {
                rect: Rect::new(2.0, 25.0, 8.0, 8.0),
                path: inr.get_or_intern("logo.png"),
                radius: 0.0,
                opacity: 255,
            },
        ];
        let mut r = CpuRenderer::new(60, 40, Color::WHITE);
        let d = Damage {
            rects: vec![Rect::new(0.0, 0.0, 60.0, 40.0)],
        };
        r.render_with_assets(&items, &inr, &d, None, Some(&images));
        // Shadow darkens pixels just outside the box.
        assert!(r.pixel(8, 20).r < 255);
        // Border draws red along top edge and keeps interior clear of red.
        assert!(r.pixel(20, 10).r > 200 && r.pixel(20, 10).g < 60);
        // Line draws blue along the diagonal.
        assert!(r.pixel(6, 6).b > 200 && r.pixel(6, 6).r < 60);
        // Clipped rect paints inside [35..43) and stays white outside.
        assert_eq!(r.pixel(38, 15), Color::rgb(255, 255, 0));
        assert_eq!(r.pixel(48, 15), Color::WHITE);
        // Registered image draws its actual green RGBA8 pixels.
        assert_eq!(r.pixel(5, 28), Color::rgb(20, 200, 90));
    }

    #[test]
    fn draw_shadow_optimized_matches_reference_sdf() {
        fn render_ref(
            (w, h): (u32, u32),
            clear: Color,
            rect: Rect,
            radius: f32,
            blur: f32,
            color: Color,
            clip: Rect,
        ) -> Vec<u32> {
            let mut fb = vec![clear.to_argb(); (w * h) as usize];
            let blur = blur.max(1.0);
            let bounds = rect.inflate(blur);
            let r = bounds.intersect(clip);
            let (x0, y0) = (r.x.max(0.0) as i32, r.y.max(0.0) as i32);
            let (x1, y1) = (
                (ceilf(r.right()) as i32).min(w as i32),
                (ceilf(r.bottom()) as i32).min(h as i32),
            );
            let rad = radius.max(0.0).min(rect.w * 0.5).min(rect.h * 0.5);
            let (hx, hy) = (rect.w * 0.5, rect.h * 0.5);
            let (cx, cy) = (rect.x + hx, rect.y + hy);
            let (bx, by) = (hx - rad, hy - rad);
            let src_rb = ((color.r as u32) << 16) | (color.b as u32);
            let src_g = color.g as u32;
            let base_a = color.a as f32;
            for y in y0..y1 {
                let dy = ((y as f32 + 0.5) - cy).abs() - by;
                for x in x0..x1 {
                    let dx = ((x as f32 + 0.5) - cx).abs() - bx;
                    let ox = dx.max(0.0);
                    let oy = dy.max(0.0);
                    let dist = sqrtf(ox * ox + oy * oy) + dx.max(dy).min(0.0) - rad;
                    let t = ((blur - dist) * 0.5 * (1.0 / blur)).clamp(0.0, 1.0);
                    let falloff = t * t * (3.0 - 2.0 * t);
                    let a = ((falloff * base_a + 0.5) as u32).min(255);
                    if a > 0 {
                        let i = (y as u32 * w + x as u32) as usize;
                        fb[i] = CpuRenderer::<Vec<u32>>::blend_swar(fb[i], src_rb, src_g, a);
                    }
                }
            }
            fb
        }

        let cases = [
            (
                Rect::new(20.0, 18.0, 84.0, 56.0),
                10.0,
                16.0,
                Color::rgba(12, 18, 30, 140),
                Rect::new(0.0, 0.0, 140.0, 110.0),
            ),
            (
                Rect::new(15.5, 12.25, 42.0, 30.0),
                0.0,
                6.0,
                Color::rgba(0, 0, 0, 220),
                Rect::new(10.0, 8.0, 55.0, 45.0),
            ),
            (
                Rect::new(24.0, 24.0, 14.0, 10.0),
                20.0,
                2.0,
                Color::rgba(30, 60, 180, 95),
                Rect::new(0.0, 0.0, 140.0, 110.0),
            ),
            (
                Rect::new(5.0, 5.0, 110.0, 80.0),
                12.0,
                0.25,
                Color::rgba(255, 10, 40, 255),
                Rect::new(20.0, 15.0, 90.0, 60.0),
            ),
        ];
        for (rect, radius, blur, color, clip) in cases {
            let clear = Color::rgb(235, 240, 248);
            let mut r = CpuRenderer::new(140, 110, clear);
            let items = [DisplayItem::Shadow {
                rect,
                radius,
                blur,
                color,
            }];
            let d = Damage { rects: vec![clip] };
            r.render(&items, &Interner::new(), &d);
            let expected = render_ref((140, 110), clear, rect, radius, blur, color, clip);
            assert_eq!(
                r.fb, expected,
                "shadow mismatch for rect={rect:?} radius={radius} blur={blur}"
            );
        }
    }
    #[test]
    fn emphasis_changes_bitmap_and_shaped_pixels_without_moving_advances() {
        let mut interner = Interner::new();
        let text = interner.get_or_intern("Emphasis");
        let render = |bold, italic, shaped| {
            let mut renderer = CpuRenderer::new(140, 40, Color::BLACK);
            let item = TextItem {
                origin: Point::new(2.0, 2.0),
                text,
                size: 18.0,
                color: Color::WHITE,
                bold,
                italic,
            };
            renderer.draw_text::<false>(
                &item,
                &interner,
                Rect::new(0.0, 0.0, 140.0, 40.0),
                if shaped {
                    Some(&DefaultTextSystem)
                } else {
                    None
                },
                0,
                None,
            );
            renderer.fb
        };
        for shaped in [false, true] {
            let plain = render(false, false, shaped);
            let bold = render(true, false, shaped);
            let italic = render(false, true, shaped);
            assert_ne!(plain, bold);
            assert_ne!(plain, italic);
            assert!(
                bold.iter()
                    .filter(|&&p| p != Color::BLACK.to_argb())
                    .count()
                    > plain
                        .iter()
                        .filter(|&&p| p != Color::BLACK.to_argb())
                        .count()
            );
        }
        let mask = GlyphRef {
            width: 2,
            height: 5,
            left: -1,
            top: 5,
            advance: 7.0,
            alpha: &[255; 10],
        };
        let emphasized = emphasized_glyph(mask, 18.0, true, true).unwrap();
        assert!(emphasized.width > mask.width);
        assert_eq!(emphasized.advance, mask.advance);
    }
}
