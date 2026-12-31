//! Pure geometry, colour and style types (no_std-ready: core-only dependencies).
//! Extracted from core.rs as the first step of the irui-core split (ADR 0005).

/// `floor` without libm (not in core on this toolchain): exact for
/// pixel-space magnitudes (`as i32` saturates beyond ±2.1e9, far past
/// any layout coordinate).
pub(crate) fn floorf(x: f32) -> f32 {
    let t = x as i32 as f32;
    t - f32::from(t > x)
}
pub(crate) fn ceilf(x: f32) -> f32 {
    let f = floorf(x);
    f + f32::from(f != x)
}
/// Round half away from zero, matching `f32::round`.
pub(crate) fn roundf(x: f32) -> f32 {
    if x >= 0.0 {
        floorf(x + 0.5)
    } else {
        ceilf(x - 0.5)
    }
}
/// Square root without libm (for `no_std` SDF rendering).
#[inline]
pub(crate) fn sqrtf(x: f32) -> f32 {
    #[cfg(feature = "std")]
    {
        x.sqrt()
    }
    #[cfg(not(feature = "std"))]
    {
        if x <= 0.0 || !x.is_finite() {
            return if x == 0.0 { 0.0 } else { f32::NAN };
        }
        // Fast IEEE-754 initial guess + 3 Newton-Raphson steps (~24-bit precision).
        let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1fc0_0000);
        y = 0.5 * (y + x / y);
        y = 0.5 * (y + x / y);
        y = 0.5 * (y + x / y);
        y
    }
}

macro_rules! methods {
    ($(impl $ty:ty { $($item:item)* })*) => { $(impl $ty { $($item)* })* };
}

/// A position in logical pixels, with y growing downward.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    /// Horizontal position.
    pub x: f32,
    /// Vertical position.
    pub y: f32,
}
/// A width and height in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Size {
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}
/// An axis-aligned rectangle: top-left corner plus size.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width. Zero or negative means empty.
    pub w: f32,
    /// Height. Zero or negative means empty.
    pub h: f32,
}
/// Per-side lengths, used for padding and margins.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Edges {
    /// Top side.
    pub top: f32,
    /// Right side.
    pub right: f32,
    /// Bottom side.
    pub bottom: f32,
    /// Left side.
    pub left: f32,
}
/// An 8-bit sRGB colour with straight (not premultiplied) alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Alpha channel; 255 is opaque.
    pub a: u8,
}

/// OKLCH chroma below which a colour counts as grey: sRGB greys measure under
/// 4e-7 (rounding), the least saturated non-grey (254, 255, 255) about 1e-3.
#[cfg(feature = "std")]
const ACHROMATIC_CHROMA: f32 = 1e-4;

methods! {
    impl Point {
        /// The origin, (0, 0).
        pub const ZERO: Self = Self { x: 0.0, y: 0.0 };
        /// A point at `(x, y)`.
        pub fn new(x: f32, y: f32) -> Self { Self { x, y } }
    }
    impl Size {
        /// A zero-sized size.
        pub const ZERO: Self = Self { w: 0.0, h: 0.0 };
        /// A size of `w` × `h`.
        pub fn new(w: f32, h: f32) -> Self { Self { w, h } }
    }
    impl Rect {
        /// The empty rectangle at the origin.
        pub const EMPTY: Self = Self { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
        /// A rectangle with top-left corner `(x, y)` and size `w` × `h`.
        #[inline(always)] pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self { Self { x, y, w, h } }
        /// A rectangle from its top-left corner and size.
        #[inline(always)] pub fn from_origin_size(o: Point, s: Size) -> Self { Self::new(o.x, o.y, s.w, s.h) }
        /// The x coordinate of the right edge.
        #[inline(always)] pub fn right(&self) -> f32 { self.x + self.w }
        /// The y coordinate of the bottom edge.
        #[inline(always)] pub fn bottom(&self) -> f32 { self.y + self.h }
        /// Whether the rectangle has no area (zero or negative width or height).
        #[inline(always)] pub fn is_empty(&self) -> bool { self.w <= 0.0 || self.h <= 0.0 }
        /// Whether `p` lies inside, counting the left and top edges but not the right and bottom ones.
        #[inline(always)] pub fn contains(&self, p: Point) -> bool {
            p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
        }
        /// This rectangle grown by `d` on every side (shrunk when `d` is negative).
        #[inline(always)] pub fn inflate(&self, d: f32) -> Rect {
            Self::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
        }
        /// Width times height, treating negative sizes as zero.
        #[inline(always)] pub fn area(&self) -> f32 { self.w.max(0.0) * self.h.max(0.0) }
        /// Overflow-safe pixel area rounded up, or `None` if non-finite or overflowing `u64`.
        #[inline]
        pub fn checked_pixel_area(&self) -> Option<u64> {
            if !(self.w.is_finite() && self.h.is_finite()) {
                return None;
            }
            if self.w <= 0.0 || self.h <= 0.0 {
                return Some(0);
            }
            // `u64::MAX as f32` rounds up to 2^64, so check before `ceilf`
            // (whose `no_std` `floorf` helper saturates above `i32::MAX`).
            if self.w >= u64::MAX as f32 || self.h >= u64::MAX as f32 {
                return None;
            }
            // Every finite `f32 >= 2^24` is already an exact integer.
            let w = if self.w >= 16_777_216.0 { self.w } else { ceilf(self.w) };
            let h = if self.h >= 16_777_216.0 { self.h } else { ceilf(self.h) };
            (w as u64).checked_mul(h as u64)
        }
        /// Returns a finite rectangle with non-negative dimensions (`NaN`/`Inf` become `0.0`).
        #[inline]
        pub fn sanitized(self) -> Rect {
            let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
            Rect::new(fin(self.x), fin(self.y), fin(self.w).max(0.0), fin(self.h).max(0.0))
        }
        /// The smallest rectangle covering both. An empty side is ignored.
        #[inline(always)] pub fn union(&self, o: Rect) -> Rect {
            if self.is_empty() { return o; }
            if o.is_empty() { return *self; }
            let (x, y) = (self.x.min(o.x), self.y.min(o.y));
            Self::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
        }
        /// The overlap of both rectangles, or an empty rectangle when they do not overlap.
        #[inline(always)] pub fn intersect(&self, o: Rect) -> Rect {
            let (x, y) = (self.x.max(o.x), self.y.max(o.y));
            let (r, b) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
            if r <= x || b <= y { Rect::EMPTY } else { Self::new(x, y, r - x, b - y) }
        }
        /// Snaps this rectangle outward to whole pixel bounds `(x, y, width, height)`
        /// clipped to `(w, h)`, or `None` when empty, non-finite, or outside the surface.
        pub fn pixel_bounds(&self, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
            if self.is_empty() || !(self.x.is_finite() && self.y.is_finite()) {
                return None;
            }
            let snap = |lo: f32, hi: f32, max: u32| -> Option<(u32, u32)> {
                let a = lo.max(0.0) as u32;
                let hi = hi.clamp(0.0, max as f32);
                let b = (hi as u32 + u32::from((hi as u32 as f32) < hi)).min(max);
                (a < b).then(|| (a, b - a))
            };
            let (x, cw) = snap(self.x, self.right(), w)?;
            let (y, ch) = snap(self.y, self.bottom(), h)?;
            Some((x, y, cw, ch))
        }
    }
    impl Edges {
        /// Zero on every side.
        pub const ZERO: Self = Self { top: 0.0, right: 0.0, bottom: 0.0, left: 0.0 };
        /// The same length on every side.
        pub fn all(v: f32) -> Self { Self::symmetric(v, v) }
        /// `h` on the left and right, `v` on the top and bottom.
        pub fn symmetric(h: f32, v: f32) -> Self { Self { top: v, bottom: v, left: h, right: h } }
        /// Left plus right.
        #[inline(always)] pub fn horizontal(&self) -> f32 { self.left + self.right }
        /// Top plus bottom.
        #[inline(always)] pub fn vertical(&self) -> f32 { self.top + self.bottom }
    }
    impl Color {
        /// Fully transparent black.
        pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);
        /// Opaque black.
        pub const BLACK: Self = Self::rgb(0, 0, 0);
        /// Opaque white.
        pub const WHITE: Self = Self::rgb(255, 255, 255);
        /// An opaque colour from red, green and blue.
        pub const fn rgb(r: u8, g: u8, b: u8) -> Self { Self { r, g, b, a: 255 } }
        /// A colour from red, green, blue and alpha.
        pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self { Self { r, g, b, a } }
        /// An opaque colour from `0xRRGGBB`.
        pub const fn from_hex(h: u32) -> Self { Self::rgb((h >> 16) as u8, (h >> 8) as u8, h as u8) }
        /// This colour with its alpha replaced.
        pub fn with_alpha(&self, a: u8) -> Self { Self { a, ..*self } }
        /// Packed 0xAARRGGBB as stored in the CPU framebuffer.
        #[inline(always)] pub const fn to_argb(&self) -> u32 {
            ((self.a as u32) << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
        }
        /// Unpacks `0xAARRGGBB`, the inverse of [`Color::to_argb`].
        pub fn from_argb(v: u32) -> Self {
            Self::rgba((v >> 16) as u8, (v >> 8) as u8, v as u8, (v >> 24) as u8)
        }
        /// Linear blend in sRGB space: `t = 0` gives `self`, `t = 1` gives `o`.
        pub fn lerp(&self, o: Color, t: f32) -> Color {
            Self::rgba(lerp_u8(self.r, o.r, t), lerp_u8(self.g, o.g, t), lerp_u8(self.b, o.b, t), lerp_u8(self.a, o.a, t))
        }
    }
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    roundf(a as f32 + (b as f32 - a as f32) * t).clamp(0.0, 255.0) as u8
}

#[cfg(feature = "std")]
pub(crate) fn srgb_to_linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(feature = "std")]
impl Color {
    /// Converts to OKLab `[L, a, b]`, a perceptually uniform space for blending and contrast.
    #[allow(clippy::inconsistent_digit_grouping, clippy::excessive_precision)]
    pub fn to_oklab(&self) -> [f32; 3] {
        let (r, g, b) = (
            srgb_to_linear(self.r),
            srgb_to_linear(self.g),
            srgb_to_linear(self.b),
        );
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        [
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.977_998_4951 * l - 2.428_592_2050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        ]
    }
    /// Converts from OKLab `[L, a, b]` with the given alpha, clamping to the sRGB gamut.
    #[allow(clippy::inconsistent_digit_grouping, clippy::excessive_precision)]
    pub fn from_oklab([l, a_, b_]: [f32; 3], a: u8) -> Color {
        let l_ = l + 0.3963377774 * a_ + 0.2158037573 * b_;
        let m_ = l - 0.1055613458 * a_ - 0.0638541728 * b_;
        let s_ = l - 0.0894841775 * a_ - 1.291_485_5480 * b_;
        let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
        let srgb = |v: f32| {
            let v = v.clamp(0.0, 1.0);
            let s = if v <= 0.0031308 {
                v * 12.92
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            };
            (s * 255.0).round().clamp(0.0, 255.0) as u8
        };
        Self::rgba(
            srgb(4.076_741_6621 * l3 - 3.307_711_5913 * m3 + 0.2309699292 * s3),
            srgb(-1.268_438_0046 * l3 + 2.609_757_4011 * m3 - 0.3413193965 * s3),
            srgb(-0.0041960863 * l3 - 0.7034186147 * m3 + 1.707_614_7010 * s3),
            a,
        )
    }
    /// OKLCH channels `[L, C, H]`: lightness 0..1, chroma ≥ 0, hue in CSS
    /// degrees normalized to 0..360. Achromatic colours report hue 0
    /// (CSS "powerless hue" serialized), like [`lerp_oklch`](Self::lerp_oklch)
    /// treats them internally. std-only (libm via OKLab).
    pub fn to_oklch(&self) -> [f32; 3] {
        let [l, a, b] = self.to_oklab();
        let c = (a * a + b * b).sqrt();
        [
            l,
            c,
            if c < ACHROMATIC_CHROMA {
                0.0
            } else {
                b.atan2(a).to_degrees().rem_euclid(360.0)
            },
        ]
    }
    /// Build from OKLCH `[L, C, H]` (hue degrees, any sign or magnitude —
    /// wraps). Negative chroma clamps to 0; out-of-gamut channels clamp
    /// through the sRGB conversion. Inverse of [`to_oklch`](Self::to_oklch).
    pub fn from_oklch([l, c, h]: [f32; 3], alpha: u8) -> Color {
        let (c, h) = (c.max(0.0), h.to_radians());
        Self::from_oklab([l, c * h.cos(), c * h.sin()], alpha)
    }
    /// Perceptually-uniform interpolation via OKLCH (avoids muddy midpoints
    /// of naive RGB lerp). std-only: powf/cbrt/atan2/cos/sin are libm.
    pub fn lerp_oklch(&self, o: Color, t: f32) -> Color {
        let ([l1, c1, mut h1], [l2, c2, mut h2]) = (self.to_oklch(), o.to_oklch());
        if c1 < ACHROMATIC_CHROMA {
            h1 = h2;
        } else if c2 < ACHROMATIC_CHROMA {
            h2 = h1;
        }
        let dh = (h2 - h1 + 540.0).rem_euclid(360.0) - 180.0;
        Self::from_oklch(
            [l1 + (l2 - l1) * t, c1 + (c2 - c1) * t, h1 + dh * t],
            lerp_u8(self.a, o.a, t),
        )
    }
    /// Parse a CSS `oklch()` token: `oklch(L C H)` or with alpha
    /// `oklch(L C H / A)`. L accepts 0..1 or percent, C a plain number or
    /// percent (100% = 0.4, per CSS Color 4), H degrees with optional
    /// `deg` suffix, A 0..1 or percent. Returns `None` on any mismatch.
    pub fn parse_oklch(token: &str) -> Option<Color> {
        let inner = token.trim().strip_prefix("oklch(")?.strip_suffix(')')?;
        let (ch, al) = inner
            .split_once('/')
            .map_or((inner, None), |(c, a)| (c, Some(a)));
        let pct = |s: &str, sc: f32| -> Option<f32> {
            let s = s.trim();
            let v = s.strip_suffix('%').map_or_else(
                || s.parse::<f32>().ok(),
                |p| p.parse::<f32>().ok().map(|v| v / 100.0 * sc),
            )?;
            v.is_finite().then_some(v)
        };
        let mut it = ch.split_whitespace();
        let (l, c, h_s) = (
            pct(it.next()?, 1.0)?,
            pct(it.next()?, 0.4)?,
            it.next()?.trim(),
        );
        let h: f32 = h_s.strip_suffix("deg").unwrap_or(h_s).parse().ok()?;
        if it.next().is_some() || !h.is_finite() {
            return None;
        }
        let a = match al {
            None => 255,
            Some(s) => (pct(s, 1.0)?.clamp(0.0, 1.0) * 255.0).round() as u8,
        };
        Some(Self::from_oklch([l, c, h], a))
    }
}

// Conversions and defaults that egui (`Pos2`, `Vec2`, `Color32`, `Margin`)
// and Iced (`Point`, `Size`, `Color`, `Padding`) users expect, so values can
// be written as tuples or arrays wherever `Into<_>` is accepted.

macro_rules! impl_pair_conv {
    ($ty:ty, $a:ident, $b:ident) => {
        impl From<(f32, f32)> for $ty {
            fn from(($a, $b): (f32, f32)) -> Self {
                Self { $a, $b }
            }
        }
        impl From<[f32; 2]> for $ty {
            fn from([$a, $b]: [f32; 2]) -> Self {
                Self { $a, $b }
            }
        }
        impl From<$ty> for (f32, f32) {
            fn from(v: $ty) -> Self {
                (v.$a, v.$b)
            }
        }
        impl From<$ty> for [f32; 2] {
            fn from(v: $ty) -> Self {
                [v.$a, v.$b]
            }
        }
    };
}
impl_pair_conv!(Point, x, y);
impl_pair_conv!(Size, w, h);
impl From<f32> for Edges {
    /// The same length on every side, like [`Edges::all`].
    fn from(v: f32) -> Self {
        Self::all(v)
    }
}
impl From<[f32; 2]> for Edges {
    /// `[horizontal, vertical]`, like [`Edges::symmetric`].
    fn from([h, v]: [f32; 2]) -> Self {
        Self::symmetric(h, v)
    }
}
impl From<[f32; 4]> for Edges {
    /// `[top, right, bottom, left]`, the CSS order.
    fn from([top, right, bottom, left]: [f32; 4]) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }
}
impl From<[u8; 3]> for Color {
    /// Opaque `[r, g, b]`.
    fn from([r, g, b]: [u8; 3]) -> Self {
        Self::rgb(r, g, b)
    }
}
impl From<[u8; 4]> for Color {
    /// `[r, g, b, a]` with straight alpha.
    fn from([r, g, b, a]: [u8; 4]) -> Self {
        Self::rgba(r, g, b, a)
    }
}
impl From<(u8, u8, u8)> for Color {
    /// Opaque `(r, g, b)`.
    fn from((r, g, b): (u8, u8, u8)) -> Self {
        Self::rgb(r, g, b)
    }
}
impl From<Color> for [u8; 4] {
    fn from(c: Color) -> Self {
        [c.r, c.g, c.b, c.a]
    }
}

/// The main axis a container lays its children along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Left to right.
    Row,
    /// Top to bottom (the default).
    Column,
}
/// Where children sit on the cross axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    /// At the start (top or left).
    Start,
    /// Centred.
    Center,
    /// At the end (bottom or right).
    End,
    /// Stretched to fill the container (the default).
    Stretch,
}
/// How leftover space on the main axis is shared out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Justify {
    /// Children packed at the start (the default).
    Start,
    /// Children centred.
    Center,
    /// Children packed at the end.
    End,
    /// Equal gaps between children, none at the ends.
    SpaceBetween,
}

/// Soft drop shadow drawn analytically behind a box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    /// Shadow offset from the box in logical pixels.
    pub offset: Point,
    /// Blur radius in logical pixels (higher = softer falloff).
    pub blur: f32,
    /// Outward expansion (or inward shrink if negative) before blurring.
    pub spread: f32,
    /// Shadow tint (typically low-alpha black).
    pub color: Color,
}
impl Shadow {
    /// Creates a drop shadow with explicit offset, blur, spread, and color.
    pub const fn new(offset: Point, blur: f32, spread: f32, color: Color) -> Self {
        Self {
            offset,
            blur,
            spread,
            color,
        }
    }
    /// Subtle card elevation shadow.
    pub const fn soft() -> Self {
        Self::new(Point { x: 0.0, y: 2.0 }, 8.0, 0.0, Color::rgba(0, 0, 0, 56))
    }
    /// Elevated shadow for floating popups, tooltips, menus, and modals.
    pub const fn elevated() -> Self {
        Self::new(
            Point { x: 0.0, y: 6.0 },
            18.0,
            0.0,
            Color::rgba(0, 0, 0, 96),
        )
    }
    #[inline]
    pub(crate) fn hash(&self) -> u64 {
        let a = ((self.offset.x.to_bits() as u64) << 32) | self.offset.y.to_bits() as u64;
        let b = ((self.blur.to_bits() as u64) << 32) | self.spread.to_bits() as u64;
        mix_u64(mix_u64(a, b), self.color.to_argb() as u64)
    }
}

/// Mouse pointer cursor shape requested by a widget or style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum CursorIcon {
    /// Standard arrow pointer.
    #[default]
    Default,
    /// Hand pointer for clickable controls.
    Pointer,
    /// I-beam for editable text.
    Text,
    /// Open hand for draggable items.
    Grab,
    /// Closed hand while actively dragging.
    Grabbing,
    /// Horizontal resize cursor.
    EwResize,
    /// Vertical resize cursor.
    NsResize,
}

/// Compact handle to an interned [`Style`] stored in a [`crate::core::StyleTable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct StyleId(pub u32);

impl StyleId {
    /// Handle representing [`Style::default()`], always present at slot `0`.
    pub const DEFAULT: Self = Self(0);
}

/// Where a label's lines sit inside its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextAlign {
    /// Against the left edge.
    #[default]
    Start,
    /// In the middle.
    Center,
    /// Against the right edge.
    End,
}

/// How a label's text is laid out and decorated. Applies to labels; other
/// widgets ignore it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextStyle {
    /// Horizontal alignment of each line. A label only as wide as its text
    /// (in a row, for example) has nowhere to move it.
    pub align: TextAlign,
    /// Draw a line under the text.
    pub underline: bool,
    /// Draw a line through the text.
    pub strikethrough: bool,
    /// Keep to one line (or the last line of `max_lines`) and end it with
    /// `...` when it does not fit, instead of wrapping further.
    pub ellipsis: bool,
    /// Disable soft word wrapping.
    pub no_wrap: bool,
    /// Bold weight hint for text renderers.
    pub bold: bool,
    /// Italic slant hint for text renderers.
    pub italic: bool,
    /// Maximum number of wrapped lines (`0` = unlimited).
    pub max_lines: u16,
    /// Line-height multiplier in percent (`0` = default `125`, i.e. `1.25×`).
    pub line_height_pct: u16,
}

impl TextStyle {
    /// Effective line-height multiplier (`1.25` when unset).
    #[inline]
    pub fn line_height(self) -> f32 {
        if self.line_height_pct == 0 {
            1.25
        } else {
            self.line_height_pct as f32 / 100.0
        }
    }
}

/// Layout and paint properties for one node. Build one with the chained setters, starting from `Style::default()`.
#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    /// Background fill; `None` draws nothing.
    pub bg: Option<Color>,
    /// Text and foreground colour.
    pub fg: Color,
    /// Whether `fg` was explicitly set by the caller (prevents a theme from
    /// replacing an explicit [`Style::DEFAULT_FG`]).
    pub fg_explicit: bool,
    /// Border colour; `None` draws no border.
    pub border: Option<Color>,
    /// Border thickness in logical pixels (default `1.0`).
    pub border_width: f32,
    /// Optional drop shadow drawn behind this node.
    pub shadow: Option<Shadow>,
    /// Clip descendant painting to this container's rectangular bounds.
    pub clip: bool,
    /// Subtree opacity multiplier in `0.0..=1.0` (default `1.0`).
    pub opacity: f32,
    /// Optional mouse pointer cursor override while hovered.
    pub cursor: Option<CursorIcon>,
    /// Space between the border and the children.
    pub padding: Edges,
    /// Space outside the border.
    pub margin: Edges,
    /// Space between neighbouring children.
    pub gap: f32,
    /// The main axis for children.
    pub direction: Direction,
    /// Cross-axis alignment of children.
    pub align: Align,
    /// Main-axis distribution of children.
    pub justify: Justify,
    /// Share of the parent's leftover main-axis space; 0 means none.
    pub grow: f32,
    /// Fixed width; `None` sizes to content.
    pub width: Option<f32>,
    /// Fixed height; `None` sizes to content.
    pub height: Option<f32>,
    /// Minimum width constraint in logical pixels.
    pub min_width: Option<f32>,
    /// Maximum width constraint in logical pixels.
    pub max_width: Option<f32>,
    /// Minimum height constraint in logical pixels.
    pub min_height: Option<f32>,
    /// Maximum height constraint in logical pixels.
    pub max_height: Option<f32>,
    /// Text size in logical pixels.
    pub font_size: f32,
    /// Corner radius for the background and border.
    pub radius: f32,
    /// Equal-track grid column count (Taffy-style grid, simplified): when
    /// set on a container, children flow row-major into `cols` equal tracks.
    pub grid_cols: Option<usize>,
    /// Alignment, decoration and overflow of label text.
    pub text: TextStyle,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            bg: None,
            fg: Self::DEFAULT_FG,
            fg_explicit: false,
            border: None,
            border_width: 1.0,
            shadow: None,
            clip: false,
            opacity: 1.0,
            cursor: None,
            padding: Edges::ZERO,
            margin: Edges::ZERO,
            gap: 0.0,
            direction: Direction::Column,
            align: Align::Stretch,
            justify: Justify::Start,
            grow: 0.0,
            width: None,
            height: None,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            font_size: 14.0,
            radius: 0.0,
            grid_cols: None,
            text: TextStyle::default(),
        }
    }
}

impl Style {
    /// The `fg` of [`Style::default`]. A theme treats this value as "not
    /// set" and replaces it with its own text color; any other color is kept.
    pub const DEFAULT_FG: Color = Color::rgb(0xe6, 0xe6, 0xeb);

    /// A copy with every NaN number replaced by that field's default, so it
    /// can be compared: NaN never equals itself.
    pub(crate) fn without_nan(&self) -> Self {
        let mut s = self.clone();
        let or = |v: f32, default: f32| if v.is_nan() { default } else { v };
        let edges = |e: Edges| Edges {
            top: or(e.top, 0.0),
            right: or(e.right, 0.0),
            bottom: or(e.bottom, 0.0),
            left: or(e.left, 0.0),
        };
        let keep = |v: Option<f32>| v.filter(|v| !v.is_nan());
        s.border_width = or(s.border_width, 1.0);
        s.opacity = or(s.opacity, 1.0);
        s.padding = edges(s.padding);
        s.margin = edges(s.margin);
        s.gap = or(s.gap, 0.0);
        s.grow = or(s.grow, 0.0);
        s.width = keep(s.width);
        s.height = keep(s.height);
        s.min_width = keep(s.min_width);
        s.max_width = keep(s.max_width);
        s.min_height = keep(s.min_height);
        s.max_height = keep(s.max_height);
        s.font_size = or(s.font_size, 14.0);
        s.radius = or(s.radius, 0.0);
        if let Some(shadow) = &mut s.shadow {
            shadow.offset.x = or(shadow.offset.x, 0.0);
            shadow.offset.y = or(shadow.offset.y, 0.0);
            shadow.blur = or(shadow.blur, 0.0);
            shadow.spread = or(shadow.spread, 0.0);
        }
        s
    }

    /// Sets the background fill.
    pub fn bg(mut self, v: Color) -> Self {
        self.bg = Some(v);
        self
    }
    /// Sets the text and foreground colour.
    pub fn fg(mut self, v: Color) -> Self {
        self.fg = v;
        self.fg_explicit = true;
        self
    }
    /// Sets the padding on each side.
    pub fn padding(mut self, v: Edges) -> Self {
        self.padding = v;
        self
    }
    /// Sets the same padding on every side.
    pub fn padding_all(mut self, v: f32) -> Self {
        self.padding = Edges::all(v);
        self
    }
    /// Sets the margin on each side.
    pub fn margin(mut self, v: Edges) -> Self {
        self.margin = v;
        self
    }
    /// Sets the space between neighbouring children.
    pub fn gap(mut self, v: f32) -> Self {
        self.gap = v;
        self
    }
    /// Iced-style proportional fill weight (mapped to `grow`).
    pub fn fill_portion(mut self, weight: u16) -> Self {
        self.grow = weight.max(1) as f32;
        self
    }
    /// Sets the main axis for children.
    pub fn direction(mut self, v: Direction) -> Self {
        self.direction = v;
        self
    }
    /// Sets cross-axis alignment of children.
    pub fn align(mut self, v: Align) -> Self {
        self.align = v;
        self
    }
    /// Sets main-axis distribution of children.
    pub fn justify(mut self, v: Justify) -> Self {
        self.justify = v;
        self
    }
    /// Sets this node's share of the parent's leftover space.
    pub fn grow(mut self, v: f32) -> Self {
        self.grow = v;
        self
    }
    /// Fixes the width.
    pub fn width(mut self, v: f32) -> Self {
        self.width = Some(v);
        self
    }
    /// Fixes the height.
    pub fn height(mut self, v: f32) -> Self {
        self.height = Some(v);
        self
    }
    /// Sets the minimum width in logical pixels.
    pub fn min_width(mut self, v: f32) -> Self {
        self.min_width = Some(v.max(0.0));
        self
    }
    /// Sets the maximum width in logical pixels.
    pub fn max_width(mut self, v: f32) -> Self {
        self.max_width = Some(v.max(0.0));
        self
    }
    /// Sets the minimum height in logical pixels.
    pub fn min_height(mut self, v: f32) -> Self {
        self.min_height = Some(v.max(0.0));
        self
    }
    /// Sets the maximum height in logical pixels.
    pub fn max_height(mut self, v: f32) -> Self {
        self.max_height = Some(v.max(0.0));
        self
    }
    /// Sets the text size in logical pixels.
    pub fn font_size(mut self, v: f32) -> Self {
        self.font_size = v;
        self
    }
    /// Sets the horizontal alignment of label text.
    pub fn text_align(mut self, v: TextAlign) -> Self {
        self.text.align = v;
        self
    }
    /// Underlines label text.
    pub fn underline(mut self) -> Self {
        self.text.underline = true;
        self
    }
    /// Draws a line through label text.
    pub fn strikethrough(mut self) -> Self {
        self.text.strikethrough = true;
        self
    }
    /// Truncates a label with `...` instead of wrapping it.
    pub fn ellipsis(mut self) -> Self {
        self.text.ellipsis = true;
        self
    }
    /// Limits a wrapped label to at most `n` lines (`0` = unlimited).
    pub fn max_lines(mut self, n: u16) -> Self {
        self.text.max_lines = n;
        self
    }
    /// Disables soft word wrapping for label text.
    pub fn no_wrap(mut self) -> Self {
        self.text.no_wrap = true;
        self
    }
    /// Sets the line-height multiplier for label text (clamped to `0.5..=5.0`).
    pub fn line_height(mut self, multiplier: f32) -> Self {
        if multiplier.is_finite() && multiplier > 0.0 {
            self.text.line_height_pct = (multiplier.clamp(0.5, 5.0) * 100.0) as u16;
        }
        self
    }
    /// Hints bold weight for label text.
    pub fn bold(mut self) -> Self {
        self.text.bold = true;
        self
    }
    /// Hints italic slant for label text.
    pub fn italic(mut self) -> Self {
        self.text.italic = true;
        self
    }
    /// Sets the corner radius.
    pub fn radius(mut self, v: f32) -> Self {
        self.radius = v;
        self
    }
    /// Draws a border in this colour (1 px by default; adjust with [`border_width`](Self::border_width)).
    pub fn border(mut self, v: Color) -> Self {
        self.border = Some(v);
        self
    }
    /// Sets the border thickness in logical pixels.
    pub fn border_width(mut self, v: f32) -> Self {
        self.border_width = v.max(0.0);
        self
    }
    /// Draws a soft drop shadow behind this node.
    pub fn shadow(mut self, v: Shadow) -> Self {
        self.shadow = Some(v);
        self
    }
    /// Clips descendant painting to this container's rectangular bounds.
    pub fn clip(mut self) -> Self {
        self.clip = true;
        self
    }
    /// Sets subtree opacity in `0.0..=1.0`.
    pub fn opacity(mut self, v: f32) -> Self {
        self.opacity = v.clamp(0.0, 1.0);
        self
    }
    /// Sets the pointer cursor icon shown while hovering this node.
    pub fn cursor(mut self, v: CursorIcon) -> Self {
        self.cursor = Some(v);
        self
    }
    /// Lays children out in this many equal columns (at least 1).
    pub fn grid_cols(mut self, v: usize) -> Self {
        self.grid_cols = Some(v.max(1));
        self
    }
    /// Lays children out left to right.
    pub fn row(mut self) -> Self {
        self.direction = Direction::Row;
        self
    }
    /// Fixes both width and height.
    pub fn size(mut self, w: f32, h: f32) -> Self {
        self.width = Some(w);
        self.height = Some(h);
        self
    }

    /// Clamps `s` to any configured min/max width and height bounds.
    #[inline]
    pub fn clamp_size(&self, mut s: Size) -> Size {
        if let Some(min_w) = self.min_width {
            s.w = s.w.max(min_w);
        }
        if let Some(max_w) = self.max_width {
            s.w = s.w.min(max_w);
        }
        if let Some(min_h) = self.min_height {
            s.h = s.h.max(min_h);
        }
        if let Some(max_h) = self.max_height {
            s.h = s.h.min(max_h);
        }
        s
    }

    /// Fast structural hash; part of the per-node diff key.
    #[inline]
    pub fn hash(&self) -> u64 {
        const K0: u64 = 0x517c_c1b7_2722_0a95;
        const K1: u64 = 0x9e37_79b9_7f4a_7c15;
        const K2: u64 = 0xbf58_476d_1ce4_e5b9;
        const K3: u64 = 0x94d0_49bb_1331_11eb;
        let col = |c: Option<Color>| c.map_or(0u64, |c| (c.to_argb() as u64) | (1u64 << 32));
        let pair = |a: f32, b: f32| ((a.to_bits() as u64) << 32) | b.to_bits() as u64;
        let opt_f = |v: Option<f32>| v.map_or(0u64, |x| x.to_bits() as u64 + 1);
        let a0 = (0xcbf2_9ce4_8422_2325u64 ^ col(self.bg)).wrapping_mul(K0);
        let a1 = (0x2545_f491_4f6c_dd1du64 ^ col(self.border)).wrapping_mul(K1);
        let a2 = (0x811c_9dc5_0100_0193u64
            ^ (((self.fg.to_argb() as u64) << 32)
                | (self.direction as u64)
                | ((self.align as u64) << 2)
                | ((self.justify as u64) << 4)
                | ((self.clip as u64) << 6)
                | ((self.fg_explicit as u64) << 7)
                | (self.cursor.map_or(0u64, |c| (c as u64 + 1) << 8))))
        .wrapping_mul(K2);
        let a3 = (0x6c62_272e_07bb_0142u64 ^ pair(self.font_size, self.radius)).wrapping_mul(K3);

        let b0 = (a0 ^ pair(self.padding.top, self.padding.right)).wrapping_mul(K0);
        let b1 = (a1 ^ pair(self.padding.bottom, self.padding.left)).wrapping_mul(K1);
        let b2 = (a2 ^ pair(self.margin.top, self.margin.right)).wrapping_mul(K2);
        let b3 = (a3 ^ pair(self.margin.bottom, self.margin.left)).wrapping_mul(K3);

        let c0 = (b0 ^ pair(self.gap, self.grow)).wrapping_mul(K0);
        let c1 = (b1 ^ opt_f(self.width)).wrapping_mul(K1);
        let c2 = (b2 ^ opt_f(self.height)).wrapping_mul(K2);
        let mut c3 = match self.grid_cols {
            Some(n) => (b3 ^ (n as u64 + 1)).wrapping_mul(K3),
            None => b3,
        };
        if self.border_width != 1.0 {
            c3 = (c3 ^ (self.border_width.to_bits() as u64)).wrapping_mul(K3);
        }
        if self.opacity != 1.0 {
            c3 = (c3 ^ (self.opacity.to_bits() as u64)).wrapping_mul(K3);
        }
        if let Some(sh) = self.shadow {
            c3 = (c3 ^ (sh.hash() | 1)).wrapping_mul(K3);
        }
        if self.min_width.is_some()
            || self.max_width.is_some()
            || self.min_height.is_some()
            || self.max_height.is_some()
        {
            let m0 = mix_u64(opt_f(self.min_width), opt_f(self.max_width));
            let m1 = mix_u64(opt_f(self.min_height), opt_f(self.max_height));
            c3 = (c3 ^ mix_u64(m0, m1)).wrapping_mul(K3);
        }
        if self.text != TextStyle::default() {
            let t = self.text;
            let bits = (t.align as u64)
                | ((t.underline as u64) << 2)
                | ((t.strikethrough as u64) << 3)
                | ((t.ellipsis as u64) << 4)
                | ((t.no_wrap as u64) << 5)
                | ((t.bold as u64) << 6)
                | ((t.italic as u64) << 7)
                | ((t.max_lines as u64) << 16)
                | ((t.line_height_pct as u64) << 32);
            c3 = (c3 ^ (bits | 1 << 8)).wrapping_mul(K3);
        }
        let h = (c0 ^ c1.rotate_left(17)) ^ (c2.rotate_left(31) ^ c3.rotate_left(47));
        h ^ (h >> 29)
    }
}

/// FNV-1a hash of `bytes`, continuing from `seed`.
#[inline]
pub fn fnv1a(seed: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(seed, |h, &b| {
        (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
    })
}
/// Mixes `v` into hash `h`. Cheap, and good enough for structural hashing.
#[inline(always)]
pub fn mix_u64(mut h: u64, v: u64) -> u64 {
    h = (h ^ v.wrapping_add(0x9e37_79b9_7f4a_7c15)).wrapping_mul(0x0000_0100_0000_01b3);
    h ^ (h >> 29)
}

/// Stable node identity within a frame's structure (path + kind + text).
pub type NodeId = u64;

/// Best-effort zeroing of `bytes` under `#![forbid(unsafe_code)]`.
///
/// Uses a compiler fence and `black_box` to discourage dead-store elimination,
/// though safe Rust cannot guarantee this in the presence of LLVM optimizations
/// (unlike volatile writes). For cryptographic secrets, prefer the `zeroize` crate.
#[inline(never)]
pub fn zeroize_bytes(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        *b = 0;
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    core::hint::black_box(bytes);
}

/// Best-effort zeroing of a `String`'s UTF-8 buffer before clearing it.
/// See [`zeroize_bytes`] for the safe-Rust guarantee caveat.
#[inline(never)]
pub fn zeroize_string(s: &mut alloc::string::String) {
    let mut owned = core::mem::take(s).into_bytes();
    zeroize_bytes(&mut owned);
    owned.clear();
    *s = alloc::string::String::from_utf8(owned).unwrap_or_default();
}

/// A bidirectional optic (`get` / `get_mut`) for editing nested model fields.
pub struct Lens<S, T> {
    get: alloc::boxed::Box<dyn Fn(&S) -> &T>,
    get_mut: alloc::boxed::Box<dyn Fn(&mut S) -> &mut T>,
}

impl<S, T> Lens<S, T> {
    /// Creates a new lens from immutable and mutable field accessors.
    pub fn new(
        get: impl Fn(&S) -> &T + 'static,
        get_mut: impl Fn(&mut S) -> &mut T + 'static,
    ) -> Self {
        Self {
            get: alloc::boxed::Box::new(get),
            get_mut: alloc::boxed::Box::new(get_mut),
        }
    }
    /// Projects an immutable reference to the focused field.
    #[inline]
    pub fn get<'a>(&self, source: &'a S) -> &'a T {
        (self.get)(source)
    }
    /// Projects a mutable reference to the focused field.
    #[inline]
    pub fn get_mut<'a>(&self, source: &'a mut S) -> &'a mut T {
        (self.get_mut)(source)
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn oklch_lerp_roundtrip_and_parse() {
        let (white, blue, red) = (Color::WHITE, Color::rgb(0, 0, 255), Color::rgb(255, 0, 0));
        let (grey, p) = (Color::rgb(128, 128, 128), Color::parse_oklch);
        for m in [white.lerp_oklch(blue, 0.5), blue.lerp_oklch(white, 0.5)] {
            assert!(m.b > m.g && m.b > m.r);
        }
        let gm = grey.lerp_oklch(red, 0.5);
        assert!(gm.r > gm.g && gm.g.abs_diff(gm.b) < 24);
        for c in [
            red,
            blue,
            Color::rgb(30, 200, 120),
            grey,
            Color::from_hex(0x2e8bff),
        ] {
            let g = Color::from_oklch(c.to_oklch(), c.a);
            assert!(g.r.abs_diff(c.r) <= 1 && g.g.abs_diff(c.g) <= 1 && g.b.abs_diff(c.b) <= 1);
            assert_eq!(g.a, c.a);
        }
        let [l, c, h] = grey.to_oklch();
        assert!(c < 1e-4 && h == 0.0 && (0.59..0.61).contains(&l));
        let (r, b) = (
            p("oklch(62.8% 0.2577 29.23)").unwrap(),
            p("oklch(45.2% 0.313 264.05)").unwrap(),
        );
        assert!(r.r > 250 && r.g < 6 && r.b < 6 && b.b > 250 && b.r < 6 && b.g < 6);
        assert_eq!(p("oklch(70% 0.15 240deg / 50%)").unwrap().a, 128);
        assert_eq!(
            Color::from_oklch([0.7, 0.15, 370.0], 255),
            Color::from_oklch([0.7, 0.15, 10.0], 255)
        );
        assert_eq!(
            Color::from_oklch([0.7, 0.15, -10.0], 255),
            Color::from_oklch([0.7, 0.15, 350.0], 255)
        );
        for bad in [
            "oklch(foo)",
            "#ff0000",
            "oklch(0.7 0.15)",
            "oklch(0.7 0.15 240 9)",
            "rgb(255 0 0)",
            "oklch(NaN 0.15 240)",
            "oklch(0.7 inf 240)",
            "oklch(0.7 0.15 NaN)",
            "oklch(0.7 0.15 240 / inf)",
        ] {
            assert_eq!(p(bad), None, "{bad}");
        }
        let cl = red.with_alpha(0);
        assert_eq!(cl.lerp_oklch(red, 0.5).a, cl.lerp(red, 0.5).a);
        assert_eq!(cl.lerp_oklch(red, 1.0), red);
    }

    #[test]
    fn std_conversions() {
        assert_eq!(Point::from((1.0, 2.0)), Point::new(1.0, 2.0));
        assert_eq!(Size::from([3.0, 4.0]), Size::new(3.0, 4.0));
        assert_eq!(<[f32; 2]>::from(Size::new(3.0, 4.0)), [3.0, 4.0]);
        assert_eq!(Point::default(), Point::ZERO);
        assert_eq!(Rect::default(), Rect::EMPTY);
        assert_eq!(Edges::from(4.0), Edges::all(4.0));
        assert_eq!(Edges::from([8.0, 2.0]), Edges::symmetric(8.0, 2.0));
        assert_eq!(Edges::from([1.0, 2.0, 3.0, 4.0]).left, 4.0);
        assert_eq!(Color::from([1, 2, 3]), Color::rgb(1, 2, 3));
        assert_eq!(Color::from((1, 2, 3)), Color::rgb(1, 2, 3));
        assert_eq!(<[u8; 4]>::from(Color::rgba(1, 2, 3, 4)), [1, 2, 3, 4]);
    }

    #[test]
    fn rect_safety_zeroize_and_lens_helpers() {
        let bad = Rect::new(f32::NAN, f32::INFINITY, -5.0, f32::NAN).sanitized();
        assert_eq!(bad, Rect::EMPTY);
        assert_eq!(
            Rect::new(0.0, 0.0, 10.2, 5.0).checked_pixel_area(),
            Some(55)
        );
        assert_eq!(
            Rect::new(0.0, 0.0, f32::INFINITY, 1.0).checked_pixel_area(),
            None
        );
        assert_eq!(
            Rect::new(0.0, 0.0, (1u128 << 64) as f32, 1.0).checked_pixel_area(),
            None
        );
        assert_eq!(
            Rect::new(0.0, 0.0, (1u64 << 32) as f32, 2.0).checked_pixel_area(),
            Some(1u64 << 33)
        );
        assert_eq!(Style::default().fill_portion(3).grow, 3.0);

        let mut buf = *b"hunter2";
        zeroize_bytes(&mut buf);
        assert_eq!(buf, [0u8; 7]);
        let mut secret = alloc::string::String::from("hunter2");
        zeroize_string(&mut secret);
        assert!(secret.is_empty());

        struct Model {
            name: alloc::string::String,
        }
        let lens = Lens::new(|m: &Model| &m.name, |m: &mut Model| &mut m.name);
        let mut m = Model {
            name: "irui".into(),
        };
        assert_eq!(lens.get(&m), "irui");
        lens.get_mut(&mut m).push('!');
        assert_eq!(m.name, "irui!");
    }
}
