//! tiny-skia CPU device with damage-scoped presentation and complete scene fallback.
//! Simple scenes with pixel-aligned rectangles use tiny-skia directly.
//! Fractional rectangles, clips, images, rounded shapes, shadows, lines and text
//! use the reference rasterizer, with optional shaped text.

use irui_core::core::*;
use irui_core::render::*;
use tiny_skia::{Color as SkColor, Paint, Pixmap, Rect as SkRect, Shader, Transform};

/// CPU device that paints simple scenes with tiny-skia and falls back to the reference rasterizer.
pub struct TinySkiaDevice {
    fallback: crate::scene_fallback::SceneFallback,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The painted image, premultiplied RGBA.
    pub pixmap: Pixmap,
    /// Frames drawn so far.
    pub frames: u64,
}

fn fill(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, c: Color) {
    if let Some(r) = SkRect::from_xywh(x, y, w, h) {
        let p = Paint {
            shader: Shader::SolidColor(SkColor::from_rgba8(c.r, c.g, c.b, c.a)),
            anti_alias: true,
            ..Default::default()
        };
        pm.fill_rect(r, &p, Transform::identity(), None);
    }
}

impl TinySkiaDevice {
    /// A device with a transparent `width` × `height` pixmap. Panics if either is zero.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            fallback: Default::default(),
            pixmap: Pixmap::new(width, height).expect("tiny-skia pixmap size"),
            width,
            height,
            frames: 0,
        }
    }

    /// The pixmap as packed `0xAARRGGBB`, matching [`irui_core::render::CpuRenderer`].
    pub fn framebuffer_argb(&self) -> Vec<u32> {
        self.pixmap
            .pixels()
            .iter()
            .map(|p| {
                let p = p.demultiply();
                Color::rgba(p.red(), p.green(), p.blue(), p.alpha()).to_argb()
            })
            .collect()
    }

    /// Install a shaping/rasterization text system; None retains bitmap text.
    pub fn set_text_system(&mut self, system: Option<std::rc::Rc<dyn TextSystem>>) {
        self.fallback.text_system = system;
    }

    fn needs_fallback(&self, items: &[DisplayItem]) -> bool {
        // Keep fractional edges identical when other items require the reference rasterizer.
        self.fallback.needed(items)
            || items.iter().any(|item| {
                if let DisplayItem::Rect { rect, .. } = item {
                    [rect.x, rect.y, rect.right(), rect.bottom()]
                        .iter()
                        .any(|edge| edge.fract() != 0.0)
                } else {
                    false
                }
            })
    }

    fn fallback_damage(&mut self, items: &[DisplayItem], inr: &Interner, damage: &[Rect]) {
        let pixels = self.fallback.rasterize(self.width, self.height, items, inr);
        let target = self.pixmap.pixels_mut();
        for (x, y, width, height) in damage
            .iter()
            .filter_map(|rect| rect.pixel_bounds(self.width, self.height))
        {
            for row in y..y + height {
                for column in x..x + width {
                    let index = row as usize * self.width as usize + column as usize;
                    let color = Color::from_argb(pixels[index]);
                    target[index] = tiny_skia::PremultipliedColorU8::from_rgba(
                        crate::scene_fallback::premultiply(color.r, color.a),
                        crate::scene_fallback::premultiply(color.g, color.a),
                        crate::scene_fallback::premultiply(color.b, color.a),
                        color.a,
                    )
                    .expect("premultiplied channels never exceed alpha");
                }
            }
        }
    }

    fn paint_into_clipped(
        pm: &mut Pixmap,
        items: &[DisplayItem],
        inr: &Interner,
        clip: Rect,
        ox: f32,
        oy: f32,
    ) {
        fill(
            pm,
            0.0,
            0.0,
            pm.width() as f32,
            pm.height() as f32,
            DEFAULT_CLEAR,
        );
        for item in items {
            match item {
                DisplayItem::Rect { rect, color, .. } => {
                    if !rect.intersect(clip).is_empty() {
                        fill(pm, rect.x - ox, rect.y - oy, rect.w, rect.h, *color);
                    }
                }
                DisplayItem::Image {
                    rect,
                    path,
                    opacity,
                    ..
                } => {
                    if !rect.intersect(clip).is_empty() {
                        fill(
                            pm,
                            rect.x - ox,
                            rect.y - oy,
                            rect.w,
                            rect.h,
                            image_tint(inr.resolve(*path)).with_alpha(*opacity),
                        );
                    }
                }
                DisplayItem::Text(t) => {
                    let lh = t.size * 1.25;
                    if lh > 0.0
                        && (t.origin.y >= clip.bottom()
                            || t.origin.y + lh <= clip.y
                            || t.origin.x >= clip.right())
                    {
                        continue;
                    }
                    for_each_glyph_cell(t, inr, |x, y, w, h| {
                        fill(pm, x - ox, y - oy, w, h, t.color)
                    })
                }
                DisplayItem::Border { rect, color, .. } => {
                    if !rect.intersect(clip).is_empty() {
                        for br in border_rects(*rect) {
                            fill(pm, br.x - ox, br.y - oy, br.w, br.h, *color);
                        }
                    }
                }
                DisplayItem::Line { a, b, width, color } => {
                    let x = a.x.min(b.x);
                    let y = a.y.min(b.y);
                    let w = (a.x - b.x).abs().max(*width);
                    let h = (a.y - b.y).abs().max(*width);
                    if !Rect::new(x, y, w, h).intersect(clip).is_empty() {
                        fill(pm, x - ox, y - oy, w, h, *color);
                    }
                }
                DisplayItem::Shadow { .. }
                | DisplayItem::PushClip { .. }
                | DisplayItem::PopClip => {}
            }
        }
    }

    fn paint_into(pm: &mut Pixmap, items: &[DisplayItem], inr: &Interner) {
        let clip = Rect::new(0.0, 0.0, pm.width() as f32, pm.height() as f32);
        Self::paint_into_clipped(pm, items, inr, clip, 0.0, 0.0);
    }

    /// Repaint only `damage` regions: rasterize each damaged tile into a
    /// right-sized scratch pixmap and copy its rows into the persistent pixmap.
    pub fn render_damage(&mut self, items: &[DisplayItem], inr: &Interner, damage: &[Rect]) {
        if damage.iter().all(Rect::is_empty) {
            self.frames += 1;
            return;
        }
        if self.needs_fallback(items) {
            self.fallback_damage(items, inr, damage);
            self.frames += 1;
            return;
        }
        let w = self.width as usize;
        let dst = self.pixmap.pixels_mut();
        for (x, y, cw, ch) in damage
            .iter()
            .filter_map(|r| r.pixel_bounds(self.width, self.height))
        {
            let mut scratch = Pixmap::new(cw, ch).expect("scratch pixmap");
            let clip = Rect::new(x as f32, y as f32, cw as f32, ch as f32);
            Self::paint_into_clipped(&mut scratch, items, inr, clip, x as f32, y as f32);
            let src = scratch.pixels();
            let (x0, cw_u) = (x as usize, cw as usize);
            for row in 0..ch as usize {
                let s = row * cw_u;
                let d = (y as usize + row) * w + x0;
                dst[d..d + cw_u].copy_from_slice(&src[s..s + cw_u]);
            }
        }
        self.frames += 1;
    }
}

impl GpuDevice for TinySkiaDevice {
    fn draw(&mut self, _: &[Batch], items: &[DisplayItem], inr: &Interner) {
        if self.needs_fallback(items) {
            self.fallback_damage(
                items,
                inr,
                &[Rect::new(0.0, 0.0, self.width as f32, self.height as f32)],
            );
        } else {
            Self::paint_into(&mut self.pixmap, items, inr);
        }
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
    TinySkiaDevice,
    core::convert::Infallible,
    irui_frontends::ui::FrameInput
);

#[cfg(test)]
mod tests {
    use super::*;
    use irui_core::backend::{Frame, IRUIBackend};

    #[test]
    fn fractional_edges_match_when_scene_adds_a_clip() {
        let inr = Interner::new();
        let mut dev = TinySkiaDevice::new(8, 4);
        let rect = |rect, color| DisplayItem::Rect {
            rect,
            color,
            radius: 0.0,
            border: None,
        };
        let fractional = rect(Rect::new(0.75, 0.75, 3.0, 2.0), Color::WHITE);
        let outside = Rect::new(6.0, 0.0, 2.0, 4.0);
        dev.draw(
            &[],
            &[fractional.clone(), rect(outside, Color::WHITE)],
            &inr,
        );
        let before = dev.framebuffer_argb();

        let clipped = [
            DisplayItem::PushClip {
                rect: Rect::new(0.0, 0.0, 8.0, 4.0),
            },
            fractional,
            rect(outside, Color::rgb(200, 30, 30)),
            DisplayItem::PopClip,
        ];
        dev.render_damage(&clipped, &inr, &[Rect::new(0.0, 0.0, 2.0, 4.0)]);
        assert_eq!(dev.framebuffer_argb(), before);

        let mut full = TinySkiaDevice::new(8, 4);
        full.draw(&[], &clipped, &inr);
        assert_eq!(full.framebuffer_argb()[0], before[0]);
        assert_ne!(full.framebuffer_argb()[7], before[7]);
    }

    #[test]
    fn tiny_skia_draw_damage_and_backend() {
        let mut inr = Interner::new();
        let tid = inr.get_or_intern("hi");
        let rect = |r, c| DisplayItem::Rect {
            rect: r,
            color: c,
            radius: 0.0,
            border: None,
        };
        let scene = |c| {
            vec![
                rect(Rect::new(0.0, 0.0, 20.0, 20.0), c),
                DisplayItem::Text(TextItem {
                    origin: Point::new(24.0, 2.0),
                    text: tid,
                    size: 14.0,
                    color: Color::WHITE,
                    bold: false,
                    italic: false,
                }),
            ]
        };
        let (red, blue) = (Color::rgb(200, 30, 30), Color::rgb(30, 30, 200));
        let mut dev = TinySkiaDevice::new(40, 20);
        dev.draw(&[], &scene(red), &inr);
        assert_eq!(dev.framebuffer_argb()[82], red.to_argb());
        dev.render_damage(&scene(blue), &inr, &[Rect::new(0.0, 0.0, 20.0, 20.0)]);
        let fb = dev.framebuffer_argb();
        assert_eq!(
            (fb[82], fb[119]),
            (blue.to_argb(), Color::from_hex(0x14141a).to_argb())
        );

        let (mut d2, mut exp) = (TinySkiaDevice::new(8, 8), TinySkiaDevice::new(8, 8));
        d2.draw(&[], &[], &inr);
        let r = Rect::new(2.25, 3.25, 2.5, 2.5);
        let items = [rect(r, Color::WHITE)];
        exp.draw(&[], &items, &inr);
        assert_ne!(d2.pixmap.pixels()[44], exp.pixmap.pixels()[44]);
        d2.render_damage(&items, &inr, &[Rect::new(6.0, 3.0, -2.0, 3.0), r]);
        assert_eq!(d2.pixmap.pixels(), exp.pixmap.pixels());

        let mut d3 = TinySkiaDevice::new(20, 20);
        let it = [rect(Rect::new(2.0, 2.0, 10.0, 10.0), red)];
        d3.render_frame(&Frame {
            items: &it,
            batches: &[],
            interner: &inr,
            damage_rects: &[],
        })
        .unwrap();
        assert_eq!((d3.frames, d3.framebuffer_argb()[105]), (1, red.to_argb()));
    }
}
