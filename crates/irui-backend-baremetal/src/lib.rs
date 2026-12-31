//! # irui-backend-baremetal — IRUI Layer 4, fixed-buffer `no_std` bare-metal backend
//!
//! Runs IRUI on microcontrollers with no operating system and no
//! framebuffer:
//!
//! - [`screen::Screen`] is the frame loop: an immediate-mode [`screen::Ui`]
//!   builder (columns, rows, labels, buttons, checkboxes, sliders, progress
//!   bars), touch and button-focus input, layout, and damage tracking. An
//!   unchanged frame does no layout and sends no pixels.
//! - [`stream::StreamSurface`] renders only the damaged pixels, a strip of
//!   rows at a time, into a caller-owned scratch buffer and hands each strip
//!   to a [`stream::StripSink`] such as a SPI display. With the
//!   `embedded-graphics` feature, [`stream::DrawTargetSink`] drives any
//!   `embedded-graphics` display driver.
//! - [`FixedSurface`] keeps a full caller-owned framebuffer instead, for
//!   chips with the RAM for one.
//!
//! The `embedded/` directory of the repository has a complete STM32F411 +
//! ST7789 demo, a desktop simulator and a QEMU Cortex-M4 run.
//!
//! Every pixel buffer is caller-owned: the framebuffer and the strip scratch
//! are slices handed in at construction, and the input queue is a
//! const-generic ring array. [`FixedSurface::ram_bytes`],
//! [`stream::StreamSurface::ram_bytes`] and [`InputQueue::bytes`] report the
//! exact footprint, so a target's RAM budget is checkable arithmetic. The
//! surfaces never allocate; [`screen::Screen`] keeps its node tree and
//! layout cache on the heap (`alloc`).
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]
#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod format;
pub mod panel_sinks;
pub mod screen;
pub mod stream;

use alloc::vec::Vec;
use core::convert::Infallible;
use irui_core::backend::{Frame, IRUIBackend};
use irui_core::core::{Color, Interner, Rect};
use irui_core::render::{CpuRenderer, DisplayItem};

const MAX_RASTER_DIMENSION: u32 = 1 << 24;

/// Caller-owned framebuffer plus strip scratch. Rendering paints through
/// [`CpuRenderer::render_strips`] into scratch strips and copies into the
/// framebuffer — every row for a full repaint, or only the rows
/// intersecting the damage for [`render_damage`](FixedSurface::render_damage),
/// leaving untouched framebuffer rows exactly as they were.
pub struct FixedSurface<'a> {
    fb: &'a mut [u32],
    scratch: &'a mut [u32],
    w: u32,
    h: u32,
    clear: Color,
}

impl<'a> FixedSurface<'a> {
    /// `fb` must hold exactly `w * h` ARGB pixels; `scratch` must hold a
    /// nonzero whole number of rows. Dimensions must be in 1..=2²⁴.
    /// Returns `None` otherwise.
    pub fn new(
        w: u32,
        h: u32,
        clear: Color,
        fb: &'a mut [u32],
        scratch: &'a mut [u32],
    ) -> Option<Self> {
        let pixels = usize::try_from(w.checked_mul(h)?).ok()?;
        let valid = w > 0
            && h > 0
            && w <= MAX_RASTER_DIMENSION
            && h <= MAX_RASTER_DIMENSION
            && fb.len() == pixels
            && !scratch.is_empty()
            && scratch.len().is_multiple_of(w as usize);
        valid.then_some(Self {
            fb,
            scratch,
            w,
            h,
            clear,
        })
    }
    /// The framebuffer, row-major ARGB.
    pub fn framebuffer(&self) -> &[u32] {
        self.fb
    }
    /// Exact static footprint: framebuffer bytes + scratch bytes + the
    /// surface state itself. No heap is used at any point.
    pub fn ram_bytes(&self) -> usize {
        (self.fb.len() + self.scratch.len()) * size_of::<u32>() + size_of::<Self>()
    }
    /// Paint the full scene.
    pub fn render(&mut self, items: &[DisplayItem], interner: &Interner) -> bool {
        self.paint_area(items, interner, (0, 0, self.w, self.h))
    }
    /// Paint the scene but copy only pixels inside each damage rectangle
    /// (both row and column clipped) into the framebuffer. An empty damage list
    /// (or one whose rects are all empty) copies nothing.
    pub fn render_damage(
        &mut self,
        items: &[DisplayItem],
        interner: &Interner,
        damage: &[Rect],
    ) -> bool {
        for r in damage {
            let Some((x, y, cw, ch)) = r.pixel_bounds(self.w, self.h) else {
                continue;
            };
            if !self.paint_area(items, interner, (x, y, cw, ch)) {
                return false;
            }
        }
        true
    }
    fn paint_area(
        &mut self,
        items: &[DisplayItem],
        interner: &Interner,
        area: (u32, u32, u32, u32),
    ) -> bool {
        let Self {
            fb,
            scratch,
            w,
            h,
            clear,
        } = self;
        let stride = *w as usize;
        let (x, _, cw, _) = area;
        let x0 = x as usize;
        let x1 = x0 + cw as usize;
        CpuRenderer::render_strips_in(
            *w,
            *h,
            area,
            *clear,
            items,
            interner,
            scratch,
            |first, strip| {
                let start = first as usize * stride;
                if x0 == 0 && x1 == stride {
                    fb[start..start + strip.len()].copy_from_slice(strip);
                    return;
                }
                let rows = strip.len() / stride;
                for row in 0..rows {
                    let src_start = row * stride;
                    let row_start = start + src_start;
                    fb[row_start + x0..row_start + x1]
                        .copy_from_slice(&strip[src_start + x0..src_start + x1]);
                }
            },
        )
    }
}

/// Bounded FIFO ring queue. [`push`](InputQueue::push) rejects the newest
/// value when full (returning it to the caller) and counts the drop, so
/// memory use is a compile-time constant and overflow is observable.
pub struct InputQueue<T: Copy, const N: usize> {
    buf: [Option<T>; N],
    head: usize,
    len: usize,
    dropped: u64,
}

impl<T: Copy, const N: usize> InputQueue<T, N> {
    /// An empty queue.
    pub const fn new() -> Self {
        Self {
            buf: [None; N],
            head: 0,
            len: 0,
            dropped: 0,
        }
    }
    /// Maximum number of queued values, `N`.
    pub const fn capacity(&self) -> usize {
        N
    }
    /// Number of queued values.
    pub fn len(&self) -> usize {
        self.len
    }
    /// Whether nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Whether the next push will be rejected.
    pub fn is_full(&self) -> bool {
        self.len == N
    }
    /// Values rejected because the queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
    /// Static footprint of the whole queue state, array included.
    pub fn bytes(&self) -> usize {
        size_of::<Self>()
    }
    /// Appends `value`, or returns it back if the queue is full.
    pub fn push(&mut self, value: T) -> Result<(), T> {
        if self.len == N {
            self.dropped += 1;
            return Err(value);
        }
        self.buf[(self.head + self.len) % N] = Some(value);
        self.len += 1;
        Ok(())
    }
    /// Removes and returns the oldest value.
    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let v = self.buf[self.head].take();
        self.head = (self.head + 1) % N;
        self.len -= 1;
        v
    }
}

impl<T: Copy, const N: usize> Default for InputQueue<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

/// `IRUIBackend` device over a [`FixedSurface`] and a bounded input queue.
/// `poll_events` appends the queued inputs in FIFO order; callers clear
/// their out-vec per the usual backend convention.
pub struct BareMetalDevice<'a, T: Copy, const N: usize> {
    surface: FixedSurface<'a>,
    queue: InputQueue<T, N>,
}

impl<'a, T: Copy, const N: usize> BareMetalDevice<'a, T, N> {
    /// A device drawing to `surface` with an empty input queue.
    pub fn new(surface: FixedSurface<'a>) -> Self {
        Self {
            surface,
            queue: InputQueue::new(),
        }
    }
    /// The surface this device draws to.
    pub fn surface(&self) -> &FixedSurface<'a> {
        &self.surface
    }
    /// The pending input queue.
    pub fn queue(&self) -> &InputQueue<T, N> {
        &self.queue
    }
    /// Queues an input event (from an interrupt or poll loop). Returns it back if the queue is full.
    pub fn push_input(&mut self, value: T) -> Result<(), T> {
        self.queue.push(value)
    }
    /// Exact static footprint: surface slices and state plus queue state.
    pub fn ram_bytes(&self) -> usize {
        self.surface.ram_bytes() + self.queue.bytes()
    }
}

impl<'a, T: Copy, const N: usize> IRUIBackend for BareMetalDevice<'a, T, N> {
    type Error = Infallible;
    type Input = T;
    fn render_frame(&mut self, frame: &Frame<'_>) -> Result<(), Self::Error> {
        if frame.damage_rects.is_empty() {
            self.surface.render(frame.items, frame.interner);
        } else {
            self.surface
                .render_damage(frame.items, frame.interner, frame.damage_rects);
        }
        Ok(())
    }
    fn poll_events(&mut self, out: &mut Vec<T>) -> Result<(), Self::Error> {
        while let Some(v) = self.queue.pop() {
            out.push(v);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_surface_render_damage_is_column_clipped() {
        let (w, h) = (16u32, 8u32);
        let sentinel = 0xDEAD_BEEFu32;
        let mut fb = vec![sentinel; (w * h) as usize];
        let mut scratch = vec![0u32; (w * 4) as usize];
        let mut surf = FixedSurface::new(w, h, Color::rgb(0, 0, 0), &mut fb, &mut scratch).unwrap();
        let interner = Interner::default();
        let rect = Rect::new(4.0, 2.0, 6.0, 3.0);
        let items = [DisplayItem::Rect {
            rect,
            color: irui_core::Color::rgb(0x11, 0x22, 0x33),
            border: None,
            radius: 0.0,
        }];
        assert!(surf.render_damage(&items, &interner, &[rect]));
        // Outside columns [4..10) on the damaged rows must remain untouched.
        assert_eq!(surf.fb[2 * w as usize + 3], sentinel);
        assert_eq!(surf.fb[2 * w as usize + 10], sentinel);
        // Inside the damaged rect must be painted.
        assert_eq!(surf.fb[2 * w as usize + 4], 0xFF11_2233);
        assert_eq!(surf.fb[4 * w as usize + 9], 0xFF11_2233);
    }
    use alloc::vec;
    use irui_core::core::Point;
    use irui_core::render::TextItem;
    use irui_core::tree::Damage;

    fn rect_item(w: f32, h: f32, color: Color) -> DisplayItem {
        DisplayItem::Rect {
            rect: Rect::new(0.0, 0.0, w, h),
            color,
            radius: 0.0,
            border: None,
        }
    }

    fn scene(inr: &mut Interner) -> Vec<DisplayItem> {
        vec![
            rect_item(20.0, 20.0, Color::rgb(200, 30, 30)),
            DisplayItem::Text(TextItem {
                origin: Point::new(24.0, 2.0),
                text: inr.get_or_intern("hi"),
                size: 14.0,
                color: Color::WHITE,
                bold: false,
                italic: false,
            }),
        ]
    }

    #[test]
    fn surface_validation_strips_ram_and_device() {
        let (mut fb8, mut sc8, mut odd) = ([0u32; 32], [0u32; 8], [0u32; 7]);
        assert!(FixedSurface::new(8, 4, Color::BLACK, &mut fb8, &mut sc8).is_some());
        assert!(FixedSurface::new(8, 4, Color::BLACK, &mut fb8[..31], &mut sc8).is_none());
        assert!(FixedSurface::new(8, 4, Color::BLACK, &mut fb8, &mut odd).is_none());
        assert!(FixedSurface::new(0, 4, Color::BLACK, &mut fb8, &mut sc8).is_none());

        let inr = &mut Interner::new();
        let items = scene(inr);
        let bg = Color::from_hex(0x14141a);
        let mut reference = CpuRenderer::new(40, 20, bg);
        let mut dmg = Damage::default();
        dmg.add(Rect::new(0.0, 0.0, 40.0, 20.0));
        reference.render(&items, inr, &dmg);

        let (mut fb, mut scratch) = ([0u32; 40 * 20], [0u32; 40 * 3]);
        let mut surface = FixedSurface::new(40, 20, bg, &mut fb, &mut scratch).unwrap();
        let expected = (40 * 20 + 40 * 3) * 4 + size_of::<FixedSurface<'_>>();
        assert_eq!(surface.ram_bytes(), expected);
        assert!(surface.render(&items, inr));
        assert_eq!(surface.framebuffer(), reference.fb.as_slice());

        let mut device = BareMetalDevice::<u8, 4>::new(surface);
        assert_eq!(
            device.ram_bytes(),
            expected + size_of::<InputQueue<u8, 4>>()
        );
        assert_eq!(
            (device.push_input(b'a'), device.push_input(b'b')),
            (Ok(()), Ok(()))
        );
        device
            .render_frame(&Frame {
                items: &items,
                batches: &[],
                interner: inr,
                damage_rects: &[],
            })
            .unwrap();
        assert_eq!(
            device.surface().framebuffer()[2 * 40 + 2],
            Color::rgb(200, 30, 30).to_argb()
        );
        let mut out = Vec::new();
        device.poll_events(&mut out).unwrap();
        assert_eq!(out, [b'a', b'b']);
        assert!(device.queue().is_empty());
    }

    #[test]
    fn queue_fifo_and_damage_rows() {
        let mut q: InputQueue<u32, 3> = InputQueue::new();
        assert!(q.is_empty());
        for i in 1..=3 {
            assert_eq!(q.push(i), Ok(()));
        }
        assert!(q.is_full());
        assert_eq!(
            (q.push(4), q.dropped(), q.pop(), q.push(4)),
            (Err(4), 1, Some(1), Ok(()))
        );
        assert_eq!(
            (q.pop(), q.pop(), q.pop(), q.pop()),
            (Some(2), Some(3), Some(4), None)
        );

        let inr = Interner::new();
        let (red, blue) = (Color::rgb(200, 30, 30), Color::rgb(30, 30, 200));
        let (mut fb, mut sc) = ([0u32; 40 * 20], [0u32; 40 * 3]);
        let mut s = FixedSurface::new(40, 20, Color::BLACK, &mut fb, &mut sc).unwrap();
        let budget = s.ram_bytes();
        assert!(s.render(&[rect_item(40.0, 20.0, red)], &inr));
        assert!(s.render_damage(
            &[rect_item(40.0, 20.0, blue)],
            &inr,
            &[Rect::new(0.0, 0.0, 40.0, 10.0)]
        ));
        assert_eq!(
            (
                s.ram_bytes(),
                s.framebuffer()[5 * 40 + 2],
                s.framebuffer()[15 * 40 + 2]
            ),
            (budget, blue.to_argb(), red.to_argb())
        );
        assert!(s.render_damage(&[rect_item(40.0, 20.0, Color::rgb(1, 2, 3))], &inr, &[]));
        assert_eq!(s.framebuffer()[5 * 40 + 2], blue.to_argb());

        assert!(s.render(&[rect_item(40.0, 20.0, red)], &inr));
        assert!(s.render_damage(
            &[rect_item(40.0, 20.0, blue)],
            &inr,
            &[Rect::new(0.0, 2.25, 40.0, 2.5)]
        ));
        assert_eq!(
            (
                s.framebuffer()[42],
                s.framebuffer()[122],
                s.framebuffer()[202]
            ),
            (red.to_argb(), blue.to_argb(), red.to_argb())
        );

        let (mut fb2, mut sc2) = ([0u32; 40 * 20], [0u32; 40 * 3]);
        let mut s2 = FixedSurface::new(40, 20, Color::BLACK, &mut fb2, &mut sc2).unwrap();
        assert!(s2.render_damage(
            &[rect_item(40.0, 20.0, Color::WHITE)],
            &inr,
            &[Rect::new(0.0, 19.0, 40.0, 5e9)],
        ));
        assert_eq!(
            (s2.framebuffer()[18 * 40], s2.framebuffer()[19 * 40]),
            (0, Color::WHITE.to_argb())
        );
    }
}
