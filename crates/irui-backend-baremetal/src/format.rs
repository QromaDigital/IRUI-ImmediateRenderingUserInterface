//! Pixel-format packing (RGB565, RGB332, 4-bit grayscale, 1-bit monochrome
//! with optional 4×4 Bayer dithering) and transport-aware damage merging for
//! SPI/I2C/parallel/e-paper panels.

use alloc::vec::Vec;
use irui_core::core::Rect;

use crate::stream::{argb_to_rgb565, pixel_area, Strip};

/// 4×4 Bayer ordered dithering matrix scaled to `0..=15`.
const BAYER_4X4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Pack a painted [`Strip`] into native-endian RGB565 `u16` words.
/// Returns the number of pixels written (stops if `out` is shorter).
pub fn pack_strip_rgb565(strip: &Strip<'_>, out: &mut [u16]) -> usize {
    let mut written = 0;
    for (dst, px) in out.iter_mut().zip(strip.pixels()) {
        *dst = argb_to_rgb565(px);
        written += 1;
    }
    written
}

/// Pack a painted [`Strip`] into big-endian RGB565 bytes ready for direct
/// SPI DMA transfer to ST7789, ILI9341, or GC9A01 controllers.
/// Returns the number of bytes written (2 per pixel).
pub fn pack_strip_rgb565_be(strip: &Strip<'_>, out: &mut [u8]) -> usize {
    let mut written = 0;
    for (dst, px) in out.as_chunks_mut::<2>().0.iter_mut().zip(strip.pixels()) {
        let bytes = argb_to_rgb565(px).to_be_bytes();
        dst[0] = bytes[0];
        dst[1] = bytes[1];
        written += 2;
    }
    written
}

/// Convert `0xAARRGGBB` to 8-bit RGB332.
#[inline]
pub const fn argb_to_rgb332(p: u32) -> u8 {
    let r = ((p >> 16) & 0xff) as u8;
    let g = ((p >> 8) & 0xff) as u8;
    let b = (p & 0xff) as u8;
    (r & 0xe0) | ((g & 0xe0) >> 3) | (b >> 6)
}

/// Compute perceptual 8-bit luma (BT.601 integer approximation) from `0xAARRGGBB`.
#[inline]
pub const fn argb_to_luma(p: u32) -> u8 {
    let r = (p >> 16) & 0xff;
    let g = (p >> 8) & 0xff;
    let b = p & 0xff;
    ((r * 77 + g * 150 + b * 29) >> 8) as u8
}

/// Pack a row of ARGB pixels into 4-bit grayscale bytes (2 pixels/byte, high nibble first).
/// Returns the number of bytes written.
pub fn pack_row_gray4(row: &[u32], out: &mut [u8]) -> usize {
    let mut written = 0;
    for (dst, pair) in out.iter_mut().zip(row.chunks(2)) {
        let hi = argb_to_luma(pair[0]) >> 4;
        let lo = pair.get(1).map_or(0, |&p| argb_to_luma(p) >> 4);
        *dst = (hi << 4) | lo;
        written += 1;
    }
    written
}

/// Pack a row of ARGB pixels into 1-bit monochrome bytes (MSB = leftmost pixel)
/// using a fixed luma `threshold`. Returns the number of bytes written.
pub fn pack_row_mono_1bit(row: &[u32], threshold: u8, out: &mut [u8]) -> usize {
    let mut written = 0;
    for (dst, group) in out.iter_mut().zip(row.chunks(8)) {
        let mut byte = 0u8;
        for (bit, &px) in group.iter().enumerate() {
            if argb_to_luma(px) >= threshold {
                byte |= 1 << (7 - bit);
            }
        }
        *dst = byte;
        written += 1;
    }
    written
}

/// Pack a row of ARGB pixels into 1-bit monochrome bytes (MSB = leftmost pixel)
/// using 4×4 Bayer ordered dithering for smooth gradients on OLED / e-paper.
/// Returns the number of bytes written.
pub fn pack_row_mono_dithered(row: &[u32], y: u32, out: &mut [u8]) -> usize {
    let bayer_row = &BAYER_4X4[(y & 3) as usize];
    let mut written = 0;
    for (group_idx, (dst, group)) in out.iter_mut().zip(row.chunks(8)).enumerate() {
        let mut byte = 0u8;
        for (bit, &px) in group.iter().enumerate() {
            let x = group_idx * 8 + bit;
            // Threshold centered around Bayer cell value mapped into 8..=248.
            let thresh = bayer_row[x & 3] * 16 + 8;
            if argb_to_luma(px) >= thresh {
                byte |= 1 << (7 - bit);
            }
        }
        *dst = byte;
        written += 1;
    }
    written
}

/// Cost model describing the byte overhead of starting a new transfer window
/// vs sending pixels across a given display bus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransportCost {
    /// Fixed command/address overhead bytes per separate damage rectangle.
    pub setup_bytes: f32,
    /// Payload bytes transferred per pixel (e.g. `2.0` for RGB565, `0.125` for 1-bit mono).
    pub bytes_per_pixel: f32,
    /// Optional cap on emitted rectangles (`0` = unlimited).
    pub max_rects: usize,
}

impl TransportCost {
    /// Typical SPI panel (ST7789 / ILI9341) in RGB565: ~11 command/addr bytes per window.
    pub const fn spi_rgb565() -> Self {
        Self {
            setup_bytes: 11.0,
            bytes_per_pixel: 2.0,
            max_rects: 0,
        }
    }

    /// Typical I2C monochrome OLED (SSD1306): high setup overhead, 1 bit/pixel.
    pub const fn i2c_mono() -> Self {
        Self {
            setup_bytes: 24.0,
            bytes_per_pixel: 0.125,
            max_rects: 8,
        }
    }

    /// 8/16-bit parallel RGB565 panel: low command cost, 2 bytes/pixel.
    pub const fn parallel_rgb565() -> Self {
        Self {
            setup_bytes: 6.0,
            bytes_per_pixel: 2.0,
            max_rects: 0,
        }
    }

    /// E-paper partial refresh: each window triggers a refresh penalty, so prefer fewer rects.
    pub const fn epaper_partial() -> Self {
        Self {
            setup_bytes: 512.0,
            bytes_per_pixel: 0.125,
            max_rects: 2,
        }
    }

    fn rect_cost(&self, area_px: f32) -> f32 {
        self.setup_bytes + area_px * self.bytes_per_pixel
    }
}

/// Merge damage rectangles greedily whenever combining two rects into their
/// bounding box costs no more bytes than transferring them separately under
/// `cost`, or while the count exceeds `cost.max_rects`.
pub fn merge_damage_for_transport(
    rects: &[Rect],
    screen_w: u32,
    screen_h: u32,
    cost: TransportCost,
) -> Vec<Rect> {
    let mut out: Vec<Rect> = rects
        .iter()
        .filter_map(|&r| {
            let (x, y, w, h) = pixel_area(r, screen_w, screen_h)?;
            Some(Rect::new(x as f32, y as f32, w as f32, h as f32))
        })
        .collect();

    loop {
        let mut best_pair: Option<(usize, usize, f32, Rect)> = None;
        for i in 0..out.len() {
            for j in (i + 1)..out.len() {
                let (a, b) = (out[i], out[j]);
                let merged = a.union(b);
                let separate_cost = cost.rect_cost(a.w * a.h) + cost.rect_cost(b.w * b.h);
                let merged_cost = cost.rect_cost(merged.w * merged.h);
                let delta = merged_cost - separate_cost;
                let force = cost.max_rects > 0 && out.len() > cost.max_rects;
                if (delta <= 0.0 || force) && best_pair.is_none_or(|(_, _, d, _)| delta < d) {
                    best_pair = Some((i, j, delta, merged));
                }
            }
        }
        let Some((i, j, _, merged)) = best_pair else {
            break;
        };
        out[i] = merged;
        out.swap_remove(j);
    }

    out.sort_unstable_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::StreamSurface;
    use alloc::vec;
    use irui_core::core::{Color, Interner};

    #[test]
    fn rgb565_strip_packing_matches_conversion() {
        let mut scratch = [0u32; 4 * 2];
        let mut surf = StreamSurface::new(4, 2, Color::rgb(0xff, 0, 0), &mut scratch).unwrap();
        let inr = Interner::new();
        let mut words = [0u16; 8];
        let mut bytes = [0u8; 16];
        surf.render(&[], &inr, &[], &mut |strip: &Strip<'_>| {
            assert_eq!(pack_strip_rgb565(strip, &mut words), 8);
            assert_eq!(pack_strip_rgb565_be(strip, &mut bytes), 16);
        })
        .unwrap();
        assert!(words.iter().all(|&w| w == 0xf800));
        assert!(bytes.as_chunks::<2>().0.iter().all(|b| *b == [0xf8, 0x00]));
    }

    #[test]
    fn rgb332_gray4_and_mono_packing() {
        assert_eq!(argb_to_rgb332(0xffff_ffff), 0xff);
        assert_eq!(argb_to_rgb332(0xff00_0000), 0x00);
        assert_eq!(argb_to_rgb332(0xffff_0000), 0xe0);

        let row = [
            0xff00_0000,
            0xffff_ffff,
            0xff00_0000,
            0xffff_ffff,
            0xff80_8080,
            0xff80_8080,
            0xff00_0000,
            0xffff_ffff,
        ];
        let mut mono = [0u8; 1];
        assert_eq!(pack_row_mono_1bit(&row, 128, &mut mono), 1);
        assert_eq!(mono[0], 0b0101_1101);

        let mut g4 = [0u8; 4];
        assert_eq!(pack_row_gray4(&row, &mut g4), 4);
        assert_eq!(g4[0], 0x0f);
        assert_eq!(g4[1], 0x0f);
        assert_eq!(g4[3], 0x0f);

        // Mid-gray dither produces a mix of 0 and 1 bits instead of solid black/white.
        let mid = [0xff80_8080; 8];
        let mut dither = [0u8; 1];
        assert_eq!(pack_row_mono_dithered(&mid, 0, &mut dither), 1);
        assert!(dither[0] != 0 && dither[0] != 0xff);
    }

    #[test]
    fn transport_cost_keeps_distant_spi_and_merges_epaper() {
        let r1 = Rect::new(0.0, 0.0, 20.0, 10.0);
        let r2 = Rect::new(0.0, 100.0, 20.0, 10.0);
        let spi = merge_damage_for_transport(&[r1, r2], 240, 240, TransportCost::spi_rgb565());
        assert_eq!(spi.len(), 2);

        let epd = merge_damage_for_transport(&[r1, r2], 240, 240, TransportCost::epaper_partial());
        assert_eq!(epd.len(), 1);
        assert_eq!(epd[0], Rect::new(0.0, 0.0, 20.0, 110.0));

        // Adjacent 1px gap on I2C mono merges cheaply.
        let near = [
            Rect::new(0.0, 0.0, 10.0, 4.0),
            Rect::new(0.0, 5.0, 10.0, 4.0),
        ];
        let i2c = merge_damage_for_transport(&near, 128, 64, TransportCost::i2c_mono());
        assert_eq!(i2c.len(), 1);

        // Empty / offscreen rects are dropped cleanly.
        let empty = merge_damage_for_transport(
            &[Rect::new(500.0, 500.0, 10.0, 10.0)],
            128,
            64,
            TransportCost::spi_rgb565(),
        );
        assert_eq!(empty, vec![]);
    }
}
