//! Backends consume a core-owned scene and damage rectangles. Platform
//! accessibility adapters belong in the host. The associated `Input` type
//! lets frontends supply their own input representation.

use crate::core::{Interner, Rect};
use crate::render::{Batch, CpuRenderer, DisplayItem};
use alloc::vec::Vec;

/// One frame's worth of backend input: the batched scene plus the
/// damage to repaint. Mirrors the `GpuDevice::draw` call `App` makes
/// today, so existing backends implement `IRUIBackend` by delegating.
pub struct Frame<'a> {
    /// Scene items in paint order.
    pub items: &'a [DisplayItem],
    /// Draw batches over `items`.
    pub batches: &'a [Batch],
    /// Resolves the text in `items`.
    pub interner: &'a Interner,
    /// Regions to repaint. Empty means repaint everything.
    pub damage_rects: &'a [Rect],
}

/// Universal contract implemented by every Layer 4 target backend.
pub trait IRUIBackend {
    /// Why rendering or polling failed. Use [`core::convert::Infallible`] when it cannot.
    type Error;
    /// Input event type this backend produces.
    type Input;
    /// Draws one frame, repainting only `frame.damage_rects` where the backend can.
    fn render_frame(&mut self, frame: &Frame<'_>) -> Result<(), Self::Error>;
    /// Appends any input events received since the last call to `out`.
    fn poll_events(&mut self, out: &mut Vec<Self::Input>) -> Result<(), Self::Error>;
}

#[doc(hidden)]
pub use alloc::vec::Vec as __Vec;

/// Implement `IRUIBackend` for any `GpuDevice` with no polled events.
#[macro_export]
macro_rules! impl_gpu_backend {
    ($ty:ty, $err:ty, $input:ty $(; where $($g:tt)+)?) => {
        impl $(<$($g)+>)? $crate::backend::IRUIBackend for $ty {
            type Error = $err;
            type Input = $input;
            fn render_frame(&mut self, f: &$crate::backend::Frame<'_>) -> Result<(), Self::Error> {
                $crate::render::GpuDevice::draw(self, f.batches, f.items, f.interner);
                Ok(())
            }
            fn poll_events(&mut self, _: &mut $crate::backend::__Vec<Self::Input>) -> Result<(), Self::Error> {
                Ok(())
            }
        }
    };
}

impl<B: AsRef<[u32]> + AsMut<[u32]>> IRUIBackend for CpuRenderer<B> {
    type Error = core::convert::Infallible;
    type Input = ();
    fn render_frame(&mut self, f: &Frame<'_>) -> Result<(), Self::Error> {
        let full = [Rect::new(0.0, 0.0, self.w as f32, self.h as f32)];
        let dmg = if f.damage_rects.is_empty() {
            &full
        } else {
            f.damage_rects
        };
        self.render_rects_at::<false>(f.items, f.interner, dmg, None, None, None, 0, None);
        Ok(())
    }
    fn poll_events(&mut self, _: &mut Vec<Self::Input>) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Color, Point};
    use crate::render::TextItem;

    /// Null/headless implementation: records what it was given.
    #[derive(Default)]
    struct NullBackend {
        frames: usize,
        drained: usize,
    }
    impl IRUIBackend for NullBackend {
        type Error = core::convert::Infallible;
        type Input = u8;
        fn render_frame(&mut self, _: &Frame<'_>) -> Result<(), Self::Error> {
            self.frames += 1;
            Ok(())
        }
        fn poll_events(&mut self, out: &mut Vec<u8>) -> Result<(), Self::Error> {
            self.drained += out.len();
            out.clear();
            Ok(())
        }
    }

    #[test]
    fn backend_trait_and_borrowed_fb() {
        let (mut b, mut inr, r) = (NullBackend::default(), Interner::new(), Rect::new);
        fn mk<'a>(
            items: &'a [DisplayItem],
            interner: &'a Interner,
            damage_rects: &'a [Rect],
        ) -> Frame<'a> {
            Frame {
                items,
                batches: &[],
                interner,
                damage_rects,
            }
        }
        b.render_frame(&mk(&[], &inr, &[r(0.0, 0.0, 4.0, 4.0)]))
            .unwrap();
        let mut q = alloc::vec![1u8, 2, 3];
        b.poll_events(&mut q).unwrap();
        assert_eq!((b.frames, b.drained, q.is_empty()), (1, 3, true));

        let (mut dev, red) = (
            CpuRenderer::new(20, 20, Color::BLACK),
            Color::rgb(200, 30, 30),
        );
        let items = [DisplayItem::Rect {
            rect: r(2.0, 2.0, 10.0, 10.0),
            color: red,
            radius: 0.0,
            border: None,
        }];
        dev.render_frame(&mk(&items, &inr, &[])).unwrap();
        assert_eq!(dev.pixel(5, 5), red);
        dev.fb.fill(Color::WHITE.to_argb());
        let d2 = [r(4.0, 4.0, 2.0, 2.0), r(15.0, 15.0, 2.0, 2.0)];
        dev.render_frame(&mk(&items, &inr, &d2)).unwrap();
        assert_eq!(dev.pixel(5, 5), red);
        assert_eq!(
            (dev.pixel(15, 15), dev.pixel(8, 8)),
            (Color::BLACK, Color::WHITE)
        );

        let mut buf = [0xabcd_1234; 401];
        assert!(CpuRenderer::from_pixels(20, 20, Color::BLACK, &mut buf).is_none());
        assert!(CpuRenderer::from_pixels(u32::MAX, 20, Color::BLACK, &mut buf).is_none());
        let mut borrowed = CpuRenderer::from_pixels(20, 20, Color::BLACK, &mut buf[..400]).unwrap();
        let mut owned = CpuRenderer::new(20, 20, Color::BLACK);
        let (lbl, img, dirty) = (
            inr.get_or_intern("A雪"),
            inr.get_or_intern("img"),
            [r(4.0, 4.0, 12.0, 12.0)],
        );
        for (dmg, color) in [
            (&[][..], Color::WHITE),
            (&dirty[..], Color::rgba(255, 30, 50, 127)),
        ] {
            let sc = [
                DisplayItem::Rect {
                    rect: r(4.0, 3.0, 12.0, 11.0),
                    color,
                    radius: 2.0,
                    border: None,
                },
                DisplayItem::Text(TextItem {
                    origin: Point::new(4.0, 4.0),
                    text: lbl,
                    size: 7.0,
                    color: Color::rgb(30, 90, 120),
                    bold: false,
                    italic: false,
                }),
                DisplayItem::Image {
                    rect: r(4.0, 10.0, 4.0, 4.0),
                    path: img,
                    radius: 1.0,
                    opacity: 255,
                },
            ];
            let f = mk(&sc, &inr, dmg);
            borrowed.render_frame(&f).unwrap();
            owned.render_frame(&f).unwrap();
            assert_eq!(borrowed.fb, owned.fb);
            assert_eq!(
                (borrowed.pixels_written, borrowed.items_painted),
                (owned.pixels_written, owned.items_painted)
            );
        }
        assert_eq!(buf[400], 0xabcd_1234);
    }
}
