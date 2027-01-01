//! vello_cpu software device with complete reference fallback for complex scenes.
//! Native simple shapes remain in vello; clipping, images, lines, rounded shapes,
//! shadows and text use the reference rasterizer, with optional shaping.

use irui_core::core::*;
use irui_core::render::*;
use vello_cpu::{Pixmap, RenderContext, Resources};

/// CPU device that renders the scene with vello_cpu.
pub struct VelloCpuDevice {
    fallback: crate::scene_fallback::SceneFallback,
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
    /// The rendered image.
    pub pixmap: Pixmap,
    resources: Resources,
    /// Frames drawn so far.
    pub frames: u64,
}

impl VelloCpuDevice {
    /// A device with a `width` × `height` pixmap.
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            fallback: Default::default(),
            pixmap: Pixmap::new(width, height),
            width,
            height,
            resources: Resources::new(),
            frames: 0,
        }
    }

    /// Current pixmap as packed ARGB (matching `CpuRenderer`'s framebuffer).
    pub fn framebuffer_argb(&self) -> Vec<u32> {
        self.pixmap
            .data()
            .iter()
            .map(|p| {
                Color::rgba(
                    crate::scene_fallback::straight(p.r, p.a),
                    crate::scene_fallback::straight(p.g, p.a),
                    crate::scene_fallback::straight(p.b, p.a),
                    p.a,
                )
                .to_argb()
            })
            .collect()
    }

    /// Install a shaping/rasterization text system; None retains bitmap text.
    pub fn set_text_system(&mut self, system: Option<std::rc::Rc<dyn TextSystem>>) {
        self.fallback.text_system = system;
    }

    fn fill(ctx: &mut RenderContext, c: Color, r: Rect) {
        ctx.set_paint(vello_cpu::peniko::Color::from_rgba8(c.r, c.g, c.b, c.a));
        ctx.fill_rect(&vello_cpu::kurbo::Rect::new(
            r.x as f64,
            r.y as f64,
            r.right() as f64,
            r.bottom() as f64,
        ));
    }
}

impl GpuDevice for VelloCpuDevice {
    fn draw(&mut self, _: &[Batch], items: &[DisplayItem], inr: &Interner) {
        if self.fallback.needed(items)
            || items.iter().any(|item| {
                if let DisplayItem::Rect { rect, .. } = item {
                    [rect.x, rect.y, rect.right(), rect.bottom()]
                        .iter()
                        .any(|edge| edge.fract() != 0.0)
                } else {
                    false
                }
            })
        {
            let pixels =
                self.fallback
                    .rasterize(u32::from(self.width), u32::from(self.height), items, inr);
            for (target, &pixel) in self.pixmap.data_mut().iter_mut().zip(pixels) {
                let color = Color::from_argb(pixel);
                target.r = crate::scene_fallback::premultiply(color.r, color.a);
                target.g = crate::scene_fallback::premultiply(color.g, color.a);
                target.b = crate::scene_fallback::premultiply(color.b, color.a);
                target.a = color.a;
            }
            self.frames += 1;
            return;
        }
        let mut ctx = RenderContext::new(self.width, self.height);
        Self::fill(
            &mut ctx,
            DEFAULT_CLEAR,
            Rect::new(0.0, 0.0, self.width as f32, self.height as f32),
        );
        for item in items {
            match item {
                DisplayItem::Rect { rect, color, .. } => Self::fill(&mut ctx, *color, *rect),
                DisplayItem::Image {
                    rect,
                    path,
                    opacity,
                    ..
                } => Self::fill(
                    &mut ctx,
                    image_tint(inr.resolve(*path)).with_alpha(*opacity),
                    *rect,
                ),
                DisplayItem::Border { rect, color, .. } => {
                    for br in border_rects(*rect) {
                        Self::fill(&mut ctx, *color, br);
                    }
                }
                DisplayItem::Text(_)
                | DisplayItem::Shadow { .. }
                | DisplayItem::Line { .. }
                | DisplayItem::PushClip { .. }
                | DisplayItem::PopClip => {}
            }
        }
        ctx.flush();
        let mut target = Pixmap::new(self.width, self.height);
        ctx.render(&mut target, &mut self.resources);

        let (w, iw, ih) = (self.width as usize, self.width as i32, self.height as i32);
        for item in items {
            let DisplayItem::Text(t) = item else { continue };
            for_each_glyph_cell(t, inr, |gx, gy, _, _| {
                let (px, py) = (gx as i32, gy as i32);
                if px >= 0 && py >= 0 && px < iw && py < ih {
                    let p = &mut target.data_mut()[py as usize * w + px as usize];
                    let a = t.color.a as u32;
                    p.r = ((t.color.r as u32 * a + p.r as u32 * (255 - a)) / 255) as u8;
                    p.g = ((t.color.g as u32 * a + p.g as u32 * (255 - a)) / 255) as u8;
                    p.b = ((t.color.b as u32 * a + p.b as u32 * (255 - a)) / 255) as u8;
                    p.a = 255;
                }
            });
        }
        self.pixmap = target;
        self.frames += 1;
    }
    fn set_clear(&mut self, color: Color) {
        self.fallback.clear = color;
    }
    fn sync_images(&mut self, images: &ImageStore) {
        self.fallback.images.clone_from(images);
    }
}

irui_core::impl_gpu_backend!(
    VelloCpuDevice,
    core::convert::Infallible,
    irui_frontends::ui::FrameInput
);

#[cfg(test)]
mod tests {
    use super::*;
    use irui_core::backend::{Frame, IRUIBackend};

    #[test]
    fn fractional_rectangle_is_stable_when_an_unrelated_clip_is_added() {
        let mut device = VelloCpuDevice::new(8, 4);
        let interner = Interner::new();
        let rect = DisplayItem::Rect {
            rect: Rect::new(0.75, 0.75, 3.0, 2.0),
            color: Color::WHITE,
            radius: 0.0,
            border: None,
        };
        device.draw(&[], std::slice::from_ref(&rect), &interner);
        let expected = device.framebuffer_argb();
        device.draw(
            &[],
            &[
                rect,
                DisplayItem::PushClip {
                    rect: Rect::new(6.0, 0.0, 2.0, 4.0),
                },
                DisplayItem::PopClip,
            ],
            &interner,
        );
        assert_eq!(device.framebuffer_argb(), expected);
    }

    #[test]
    fn vello_cpu_draw_and_backend() {
        let mut inr = Interner::new();
        let red = Color::rgb(200, 30, 30);
        let items = [
            DisplayItem::Rect {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
                color: red,
                radius: 0.0,
                border: None,
            },
            DisplayItem::Text(TextItem {
                origin: Point::new(2.0, 2.0),
                text: inr.get_or_intern("hi"),
                size: 14.0,
                color: Color::WHITE,
                bold: false,
                italic: false,
            }),
        ];
        let mut dev = VelloCpuDevice::new(40, 20);
        dev.draw(&[], &items, &inr);
        let fb = dev.framebuffer_argb();
        assert_eq!(
            (fb[0], fb[39], dev.frames),
            (red.to_argb(), Color::from_hex(0x14141a).to_argb(), 1)
        );

        let mut d2 = VelloCpuDevice::new(20, 20);
        d2.render_frame(&Frame {
            items: &items[..1],
            batches: &[],
            interner: &inr,
            damage_rects: &[],
        })
        .unwrap();
        assert_eq!((d2.frames, d2.framebuffer_argb()[0]), (1, red.to_argb()));
    }
}
