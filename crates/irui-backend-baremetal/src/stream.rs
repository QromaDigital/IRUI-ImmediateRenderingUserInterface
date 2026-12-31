//! Framebuffer-free output: render damaged pixels strip by strip and stream
//! them straight to a display.
//!
//! A 240x320 panel needs 300 KiB for a full ARGB framebuffer, more RAM than
//! most microcontrollers have. [`StreamSurface`] needs only a scratch strip
//! (for example 240 x 8 rows = 7.5 KiB) and sends each damaged region to a
//! [`StripSink`], such as a SPI display driver, as soon as it is painted.

use irui_core::core::{Color, Interner, Rect, TextSystem};
use irui_core::render::{CpuRenderer, DisplayItem};

/// A painted rectangle of pixels, handed to a [`StripSink`].
///
/// Pixels are `0xAARRGGBB`. Use [`Strip::rows`] or [`Strip::pixels`] to read
/// them in row-major order; convert with [`argb_to_rgb565`] for 16-bit panels.
pub struct Strip<'a> {
    /// Left edge on screen, in pixels.
    pub x: u32,
    /// Top edge on screen, in pixels.
    pub y: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    stride: usize,
    px: &'a [u32],
}

impl<'a> Strip<'a> {
    /// Each row of the rectangle, `width` pixels long, top to bottom.
    pub fn rows(&self) -> impl Iterator<Item = &'a [u32]> + 'a {
        let (x, w, px) = (self.x as usize, self.width as usize, self.px);
        px.chunks(self.stride).map(move |row| &row[x..x + w])
    }
    /// Every pixel of the rectangle in row-major order.
    pub fn pixels(&self) -> impl Iterator<Item = u32> + 'a {
        self.rows().flat_map(|r| r.iter().copied())
    }
    /// The rectangle as `(x, y, width, height)`.
    pub fn area(&self) -> (u32, u32, u32, u32) {
        (self.x, self.y, self.width, self.height)
    }
}

/// Receives painted strips, typically by writing them to a display.
pub trait StripSink {
    /// The error the display transport can return.
    type Error;
    /// Write one painted rectangle to the display.
    fn write_strip(&mut self, strip: &Strip<'_>) -> Result<(), Self::Error>;
}

impl<F: FnMut(&Strip<'_>)> StripSink for F {
    type Error = core::convert::Infallible;
    fn write_strip(&mut self, strip: &Strip<'_>) -> Result<(), Self::Error> {
        self(strip);
        Ok(())
    }
}

/// Counts what one [`StreamSurface::render`] call sent to the display.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StreamStats {
    /// Strips written to the sink.
    pub strips: u32,
    /// Pixels written to the sink.
    pub pixels: u64,
}

/// Renders into a caller-owned scratch strip and streams the result.
///
/// RAM use is the scratch slice and nothing else: no framebuffer.
pub struct StreamSurface<'a> {
    scratch: &'a mut [u32],
    w: u32,
    h: u32,
    clear: Color,
}

impl<'a> StreamSurface<'a> {
    /// A `w` x `h` surface with a scratch strip of whole rows.
    ///
    /// Returns `None` when a dimension is zero or `scratch` is empty or not a
    /// whole number of `w`-pixel rows.
    pub fn new(w: u32, h: u32, clear: Color, scratch: &'a mut [u32]) -> Option<Self> {
        let valid = w > 0
            && h > 0
            && w <= 1 << 24
            && h <= 1 << 24
            && !scratch.is_empty()
            && scratch.len().is_multiple_of(w as usize);
        valid.then_some(Self {
            scratch,
            w,
            h,
            clear,
        })
    }
    /// Width and height in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }
    /// Rows painted per strip.
    pub fn strip_rows(&self) -> u32 {
        (self.scratch.len() / self.w as usize) as u32
    }
    /// Bytes of RAM this surface uses, scratch included.
    pub fn ram_bytes(&self) -> usize {
        size_of_val(self.scratch) + size_of::<Self>()
    }
    /// Paint `items` inside each `damage` rectangle and send the pixels to
    /// `sink`. An empty `damage` slice repaints the whole screen.
    ///
    /// Stops at the first sink error and returns it.
    pub fn render<S: StripSink>(
        &mut self,
        items: &[DisplayItem],
        interner: &Interner,
        damage: &[Rect],
        sink: &mut S,
    ) -> Result<StreamStats, S::Error> {
        self.render_with_sys(items, interner, damage, None, sink)
    }
    pub(crate) fn render_with_sys<S: StripSink>(
        &mut self,
        items: &[DisplayItem],
        interner: &Interner,
        damage: &[Rect],
        system: Option<&dyn TextSystem>,
        sink: &mut S,
    ) -> Result<StreamStats, S::Error> {
        let full = [Rect::new(0.0, 0.0, self.w as f32, self.h as f32)];
        let damage = if damage.is_empty() { &full[..] } else { damage };
        let (mut stats, mut err) = (StreamStats::default(), None);
        let stride = self.w as usize;
        for &r in damage {
            let Some((x, y, w, h)) = pixel_area(r, self.w, self.h) else {
                continue;
            };
            CpuRenderer::render_strips_in_with_sys(
                self.w,
                self.h,
                (x, y, w, h),
                self.clear,
                items,
                interner,
                system,
                self.scratch,
                |first, px| {
                    if err.is_some() {
                        return;
                    }
                    let strip = Strip {
                        x,
                        y: first,
                        width: w,
                        height: (px.len() / stride) as u32,
                        stride,
                        px,
                    };
                    match sink.write_strip(&strip) {
                        Ok(()) => {
                            stats.strips += 1;
                            stats.pixels += u64::from(strip.width) * u64::from(strip.height);
                        }
                        Err(e) => err = Some(e),
                    }
                },
            );
            if let Some(e) = err {
                return Err(e);
            }
        }
        Ok(stats)
    }
}

/// Snap a damage rectangle outward to whole pixels inside a `w` x `h` screen.
pub fn pixel_area(r: Rect, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
    r.pixel_bounds(w, h)
}

/// Convert `0xAARRGGBB` to 16-bit RGB565, as most SPI panels (ST7789,
/// ILI9341, GC9A01) expect.
#[inline]
pub const fn argb_to_rgb565(p: u32) -> u16 {
    let (r, g, b) = ((p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff);
    (((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)) as u16
}

/// Expand RGB565 back to opaque `0xAARRGGBB` (low bits replicated).
#[inline]
pub const fn rgb565_to_argb(p: u16) -> u32 {
    let (r, g, b) = (
        (p >> 11) as u32,
        ((p >> 5) & 0x3f) as u32,
        (p & 0x1f) as u32,
    );
    0xff00_0000 | (((r << 3) | (r >> 2)) << 16) | (((g << 2) | (g >> 4)) << 8) | (b << 3) | (b >> 2)
}

#[cfg(feature = "embedded-graphics")]
mod eg {
    use super::{Strip, StripSink};
    use embedded_graphics::pixelcolor::Rgb888;
    use embedded_graphics::prelude::{DrawTarget, PixelColor, Point, Size};
    use embedded_graphics::primitives::Rectangle;

    /// Streams strips to any `embedded-graphics` [`DrawTarget`], such as a
    /// `mipidsi` ST7789 display or `embedded-graphics-simulator`.
    ///
    /// Each strip becomes one `fill_contiguous` call, which display drivers
    /// turn into a single address window and one burst of pixel data.
    pub struct DrawTargetSink<'d, D>(pub &'d mut D);

    impl<D> StripSink for DrawTargetSink<'_, D>
    where
        D: DrawTarget,
        D::Color: PixelColor + From<Rgb888>,
    {
        type Error = D::Error;
        fn write_strip(&mut self, s: &Strip<'_>) -> Result<(), D::Error> {
            let area = Rectangle::new(
                Point::new(s.x as i32, s.y as i32),
                Size::new(s.width, s.height),
            );
            self.0.fill_contiguous(
                &area,
                s.pixels()
                    .map(|p| D::Color::from(Rgb888::new((p >> 16) as u8, (p >> 8) as u8, p as u8))),
            )
        }
    }
}
#[cfg(feature = "embedded-graphics")]
pub use eg::DrawTargetSink;

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    use irui_core::core::Point;
    use irui_core::render::TextItem;
    use irui_core::tree::Damage;

    fn scene(inr: &mut Interner) -> Vec<DisplayItem> {
        vec![
            DisplayItem::Rect {
                rect: Rect::new(3.0, 5.0, 20.0, 12.0),
                color: Color::rgb(200, 30, 30),
                radius: 3.0,
                border: Some(Color::WHITE),
            },
            DisplayItem::Text(TextItem {
                origin: Point::new(6.0, 20.0),
                text: inr.get_or_intern("IRUI"),
                size: 14.0,
                color: Color::WHITE,
                bold: false,
                italic: false,
            }),
        ]
    }

    #[test]
    fn streamed_damage_matches_full_framebuffer() {
        let inr = &mut Interner::new();
        let items = scene(inr);
        let bg = Color::from_hex(0x14141a);
        let (w, h) = (40u32, 40u32);
        let mut reference = CpuRenderer::new(w, h, bg);
        let mut all = Damage::default();
        all.add(Rect::new(0.0, 0.0, w as f32, h as f32));
        reference.render(&items, inr, &all);

        // Streaming the whole screen reproduces the reference exactly.
        let mut scratch = vec![0u32; w as usize * 3];
        let mut s = StreamSurface::new(w, h, bg, &mut scratch).unwrap();
        let mut fb = vec![0u32; (w * h) as usize];
        let mut put = |st: &Strip<'_>| {
            for (i, row) in st.rows().enumerate() {
                let at = (st.y as usize + i) * w as usize + st.x as usize;
                fb[at..at + row.len()].copy_from_slice(row);
            }
        };
        let stats = s.render(&items, inr, &[], &mut put).unwrap();
        assert_eq!(fb, reference.fb);
        assert_eq!((stats.strips, stats.pixels), (14, 1600));

        // A small damage rect only sends its own pixels.
        let mut fb2 = vec![0u32; (w * h) as usize];
        let mut sent = Vec::new();
        let stats = s
            .render(
                &items,
                inr,
                &[Rect::new(4.5, 6.2, 10.0, 4.0)],
                &mut |st: &Strip<'_>| {
                    sent.push(st.area());
                    for (i, row) in st.rows().enumerate() {
                        let at = (st.y as usize + i) * w as usize + st.x as usize;
                        fb2[at..at + row.len()].copy_from_slice(row);
                    }
                },
            )
            .unwrap();
        assert_eq!(sent, [(4, 6, 11, 3), (4, 9, 11, 2)]);
        assert_eq!(stats.pixels, 55);
        for y in 6..11 {
            for x in 4..15 {
                let i = y * w as usize + x;
                assert_eq!(fb2[i], reference.fb[i], "pixel {x},{y}");
            }
        }
        assert!(s.ram_bytes() < 600);
    }

    #[test]
    fn sink_errors_stop_rendering() {
        struct Fail(u32);
        impl StripSink for Fail {
            type Error = u32;
            fn write_strip(&mut self, _: &Strip<'_>) -> Result<(), u32> {
                self.0 += 1;
                Err(self.0)
            }
        }
        let inr = Interner::new();
        let mut scratch = [0u32; 8 * 2];
        let mut s = StreamSurface::new(8, 8, Color::BLACK, &mut scratch).unwrap();
        let mut f = Fail(0);
        assert_eq!(s.render(&[], &inr, &[], &mut f), Err(1));
        assert_eq!(f.0, 1);
        assert!(StreamSurface::new(8, 8, Color::BLACK, &mut [0u32; 7]).is_none());
    }

    #[test]
    fn rgb565_and_pixel_area() {
        assert_eq!(argb_to_rgb565(0xffff_ffff), 0xffff);
        assert_eq!(argb_to_rgb565(0xff00_0000), 0);
        assert_eq!(argb_to_rgb565(0xffff_0000), 0xf800);
        assert_eq!(rgb565_to_argb(0xffff), 0xffff_ffff);
        assert_eq!(
            rgb565_to_argb(argb_to_rgb565(0xff2e_8bff)) & 0x00f8_fcf8,
            0x0028_88f8
        );
        assert_eq!(
            pixel_area(Rect::new(-3.0, 1.5, 10.0, 2.0), 8, 8),
            Some((0, 1, 7, 3))
        );
        assert_eq!(pixel_area(Rect::new(9.0, 0.0, 4.0, 4.0), 8, 8), None);
        assert_eq!(pixel_area(Rect::EMPTY, 8, 8), None);
    }

    #[test]
    fn panel_sizes_and_strip_heights_match_full_render() {
        let interner = Interner::default();
        let clear = Color::from_hex(0x14141a);
        for &(w, h) in &[(128u32, 64u32), (240, 240), (320, 240)] {
            let items = [
                DisplayItem::Rect {
                    rect: Rect::new(4.0, 4.0, (w - 8) as f32, (h - 8) as f32),
                    color: Color::from_hex(0x1f6feb),
                    border: Some(Color::WHITE),
                    radius: 8.0,
                },
                DisplayItem::Rect {
                    rect: Rect::new((w / 4) as f32, (h / 3) as f32, 36.0, 22.0),
                    color: Color::from_hex(0x4cc38a),
                    border: None,
                    radius: 4.0,
                },
            ];
            let mut full = vec![0u32; (w * h) as usize];
            let mut full_scratch = vec![0u32; (w * 8) as usize];
            let mut fixed = crate::FixedSurface::new(w, h, clear, &mut full, &mut full_scratch)
                .expect("fixed surface");
            assert!(fixed.render(&items, &interner));

            for &strip_h in &[1u32, 3, 8, 16, 64] {
                let mut scratch = vec![0u32; (w * strip_h) as usize];
                let mut got = vec![0u32; (w * h) as usize];
                let mut stream =
                    StreamSurface::new(w, h, clear, &mut scratch).expect("stream surface");
                stream
                    .render(&items, &interner, &[], &mut |strip: &Strip<'_>| {
                        for (dy, row) in strip.rows().enumerate() {
                            let y = strip.y as usize + dy;
                            let x = strip.x as usize;
                            got[y * w as usize + x..y * w as usize + x + row.len()]
                                .copy_from_slice(row);
                        }
                    })
                    .expect("infallible sink");
                assert_eq!(got, full, "mismatch for {w}x{h} strip_h={strip_h}");
            }
        }
    }
}
