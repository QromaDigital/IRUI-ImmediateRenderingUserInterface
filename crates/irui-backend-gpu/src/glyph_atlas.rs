use super::*;
use shelf::{Shelf, ATLAS_SIZE, MAX_ENTRIES, MAX_GLYPH_PX};
use std::rc::Rc;

#[derive(Clone, Copy)]
enum Slot {
    Placed(AtlasGlyph),
    Missing,
    Full,
}

/// Diagnostic snapshot of the dynamic GPU glyph atlas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AtlasStats {
    /// Cached per-character glyph entries.
    pub entries: usize,
    /// Cached shaped-glyph entries.
    pub shaped_entries: usize,
    /// Maximum combined entry count before pressure eviction triggers.
    pub capacity: usize,
    /// Total number of pressure clears/evictions performed so far.
    pub evictions: u64,
    /// Vertical rows consumed in the shelf allocator (excluding reserved bitmap rows).
    pub used_rows: u32,
    /// Total usable rows in the atlas texture (excluding reserved bitmap rows).
    pub usable_rows: u32,
}

impl AtlasStats {
    /// Fraction of usable vertical rows currently consumed, in `[0.0, 1.0]`.
    pub fn utilization(&self) -> f32 {
        if self.usable_rows == 0 {
            0.0
        } else {
            (self.used_rows as f32 / self.usable_rows as f32).clamp(0.0, 1.0)
        }
    }
}

pub(super) struct DynamicAtlas {
    pub(super) texture: Texture,
    system: Rc<dyn TextSystem>,
    pixels: Vec<u8>,
    entries: FastMap<(char, u32), Slot>,
    shaped_entries: FastMap<u64, Slot>,
    shelf: Shelf,
    /// Min x/y, max x/y of the new masks. One copy per dirty frame.
    dirty: Option<[u32; 4]>,
    pressure: bool,
    evictions: u64,
    #[cfg(test)]
    uploads: usize,
}

impl DynamicAtlas {
    pub(super) fn new(dev: &Device, q: &Queue, system: Rc<dyn TextSystem>) -> Self {
        let [w, h] = ATLAS_SIZE;
        let texture = create_mask_texture(dev, ATLAS_SIZE);
        let pixels = bitmap_mask(w, h);
        upload_mask(q, &texture, [0, 0], [ATLAS_W, ATLAS_H], w, &pixels);
        Self {
            texture,
            system,
            pixels,
            entries: FastMap::default(),
            shaped_entries: FastMap::default(),
            shelf: Shelf::default(),
            dirty: None,
            pressure: false,
            evictions: 0,
            #[cfg(test)]
            uploads: 0,
        }
    }

    pub(super) fn stats(&self) -> AtlasStats {
        AtlasStats {
            entries: self.entries.len(),
            shaped_entries: self.shaped_entries.len(),
            capacity: MAX_ENTRIES,
            evictions: self.evictions,
            used_rows: self.shelf.used_rows(),
            usable_rows: ATLAS_SIZE[1].saturating_sub(shelf::RESERVED_ROWS),
        }
    }

    fn place_ref(&mut self, key: u64, g: Option<GlyphRef<'_>>) -> Slot {
        match self.shaped_entries.get(&key) {
            Some(&s) => s,
            None if self.entries.len() + self.shaped_entries.len() >= MAX_ENTRIES => Slot::Full,
            None => {
                let s = match g {
                    None => Slot::Missing,
                    Some(m) => {
                        if m.width > MAX_GLYPH_PX || m.height > MAX_GLYPH_PX || !valid_mask_ref(&m)
                        {
                            Slot::Missing
                        } else if m.width == 0 || m.height == 0 {
                            Slot::Placed(glyph_placement_ref(ATLAS_SIZE, 0, 0, &m))
                        } else if let Some([x, y]) = self.shelf.allocate(m.width, m.height) {
                            write_mask_ref(&mut self.pixels, ATLAS_SIZE[0], x, y, &m);
                            let [a, d, c, e] =
                                self.dirty.unwrap_or([x, y, x + m.width, y + m.height]);
                            self.dirty =
                                Some([a.min(x), d.min(y), c.max(x + m.width), e.max(y + m.height)]);
                            Slot::Placed(glyph_placement_ref(ATLAS_SIZE, x, y, &m))
                        } else {
                            Slot::Full
                        }
                    }
                };
                self.shaped_entries.insert(key, s);
                s
            }
        }
    }

    fn rasterize(&mut self, ch: char, px: f32) -> Slot {
        let Some(m) = self.system.glyph(ch, px) else {
            return Slot::Missing;
        };
        if m.width > MAX_GLYPH_PX || m.height > MAX_GLYPH_PX || !valid_mask(&m) {
            return Slot::Missing;
        }
        if m.width == 0 || m.height == 0 {
            return Slot::Placed(glyph_placement(ATLAS_SIZE, 0, 0, &m));
        }
        let Some([x, y]) = self.shelf.allocate(m.width, m.height) else {
            return Slot::Full;
        };
        write_mask(&mut self.pixels, ATLAS_SIZE[0], x, y, &m);
        let [a, d, c, e] = self.dirty.unwrap_or([x, y, x + m.width, y + m.height]);
        self.dirty = Some([a.min(x), d.min(y), c.max(x + m.width), e.max(y + m.height)]);
        Slot::Placed(glyph_placement(ATLAS_SIZE, x, y, &m))
    }

    fn glyph(&mut self, ch: char, px: f32) -> Option<AtlasGlyph> {
        if !(px > 0.0 && px <= MAX_GLYPH_PX as f32) {
            return None;
        }
        let key = (ch, px.to_bits());
        let slot = match self.entries.get(&key) {
            Some(&s) => s,
            None if self.entries.len() >= MAX_ENTRIES => Slot::Full,
            None => {
                let s = self.rasterize(ch, px);
                self.entries.insert(key, s);
                s
            }
        };
        match slot {
            Slot::Placed(g) => Some(g),
            Slot::Missing => None,
            Slot::Full => {
                self.pressure = true;
                None
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build(
        &mut self,
        insts: &mut Vec<InstanceData>,
        cmds: &mut Vec<DrawCmd>,
        items: &[DisplayItem],
        inr: &Interner,
        lin: bool,
        viewport: Size,
        target_size: [u32; 2],
        has_image: impl Fn(u64) -> bool,
    ) {
        let warm = !self.entries.is_empty() || !self.shaped_entries.is_empty();
        let sys = Rc::clone(&self.system);
        let use_shaped = sys.has_shaped_runs();
        for attempt in 0..2 {
            self.pressure = false;
            if use_shaped {
                build_instances_with_text(
                    insts,
                    cmds,
                    items,
                    inr,
                    lin,
                    viewport,
                    target_size,
                    &has_image,
                    |t, raw, insts| {
                        let lh = t.size * 1.25;
                        if !lh.is_finite() || lh <= 0.0 || t.color.a == 0 {
                            return;
                        }
                        let text_rgba = c4_lin(t.color, lin);
                        if !(t.size > 0.0 && t.size <= MAX_GLYPH_PX as f32) {
                            emit_char_text(insts, t, raw, lin, ATLAS_SIZE, true, |_, _| None);
                            return;
                        }
                        let emit = |insts: &mut Vec<InstanceData>,
                                    pen_x: f32,
                                    base_dy: f32,
                                    slot,
                                    ch,
                                    pressure: &mut bool| {
                            if let Slot::Placed(ag) = slot {
                                if ag.w > 0.0 && ag.h > 0.0 {
                                    let gx = (t.origin.x + pen_x + ag.left).floor();
                                    let gy = (t.origin.y + base_dy + t.size * 0.9 - ag.top).floor();
                                    push_quad_rgba(
                                        insts,
                                        Rect::new(gx, gy, ag.w, ag.h),
                                        [ag.u0, ag.v0],
                                        [ag.u1 - ag.u0, ag.v1 - ag.v0],
                                        text_rgba,
                                        0.0,
                                        1.0,
                                    );
                                }
                            } else {
                                *pressure |= matches!(slot, Slot::Full);
                                emit_bitmap_fallback(
                                    insts,
                                    ch,
                                    t.origin.x + pen_x,
                                    t.origin.y + base_dy,
                                    t.size,
                                    lh,
                                    text_rgba,
                                    ATLAS_SIZE,
                                );
                            }
                        };
                        let start = insts.len();
                        let all_cached =
                            sys.for_each_shaped_glyph_keys(raw, t.size, &mut |x, y, key, ch| {
                                let Some(&slot) = self.shaped_entries.get(&key) else {
                                    return false;
                                };
                                emit(insts, x, y, slot, ch, &mut self.pressure);
                                true
                            });
                        if !all_cached {
                            insts.truncate(start);
                            sys.for_each_shaped_glyph(raw, t.size, &mut |x, y, key, glyph, ch| {
                                let slot = self.place_ref(key, glyph);
                                emit(insts, x, y, slot, ch, &mut self.pressure);
                            });
                        }
                    },
                );
            } else {
                build_instances(
                    insts,
                    cmds,
                    items,
                    inr,
                    lin,
                    ATLAS_SIZE,
                    true,
                    viewport,
                    target_size,
                    &has_image,
                    |c, px| self.glyph(c, px),
                );
            }
            if !warm || !self.pressure || attempt == 1 {
                break;
            }
            self.entries.clear();
            self.shaped_entries.clear();
            self.shelf = Shelf::default();
            self.pixels[(shelf::ATLAS_SIZE[0] * shelf::RESERVED_ROWS) as usize..].fill(0);
            self.dirty = None;
            self.evictions += 1;
            insts.clear();
            cmds.clear();
        }
    }

    pub(super) fn upload(&mut self, q: &Queue) {
        if let Some([x, y, r, b]) = self.dirty.take() {
            #[cfg(test)]
            {
                self.uploads += 1;
            }
            upload_mask(
                q,
                &self.texture,
                [x, y],
                [r - x, b - y],
                ATLAS_SIZE[0],
                &self.pixels,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use irui_core::tree::Damage;
    use std::cell::Cell;

    #[derive(Default)]
    struct TestText(Cell<usize>);
    impl TextSystem for TestText {
        fn measure(&self, _: &str, px: f32) -> Size {
            Size::new(px, px)
        }
        fn glyph(&self, ch: char, px: f32) -> Option<GlyphImage> {
            self.0.set(self.0.get() + 1);
            let mk = |w, h, left, top, adv, alpha| GlyphImage {
                width: w,
                height: h,
                left,
                top,
                advance: adv,
                alpha,
            };
            if px == 128.0 {
                return Some(mk(128, 128, 0, 128, 128.0, vec![255; 128 * 128]));
            }
            match ch {
                ' ' => Some(mk(0, 0, 0, 0, 3.25, vec![])),
                'É' | 'λ' | '界' | 'א' | 'ב' => {
                    let (w, h) = (if px > 16.0 { 6 } else { 4 }, if ch == 'λ' { 5 } else { 3 });
                    let alpha = (0..w * h)
                        .map(|i| {
                            if (i + ch as u32).is_multiple_of(3) {
                                255
                            } else {
                                0
                            }
                        })
                        .collect();
                    Some(mk(w, h, -2, 5, w as f32 + 1.5, alpha))
                }
                '!' => Some(mk(1, 129, 0, 0, 1.0, vec![255; 129])),
                _ => None,
            }
        }
    }

    #[test]
    fn unicode_masks_and_pressure() {
        let Some(mut gpu) = test_offscreen(72, 42) else {
            return;
        };
        let clear = Color::rgb(20, 20, 26);
        let sys = Rc::new(TestText::default());
        gpu.set_dynamic_text_system(sys.clone());
        let mut cpu = CpuRenderer::new(72, 42, clear);
        let mut inr = Interner::new();
        let mk = |inr: &mut Interner, s, o, sz| {
            DisplayItem::Text(TextItem {
                origin: o,
                text: inr.get_or_intern(s),
                size: sz,
                color: Color::WHITE,
                bold: false,
                italic: false,
            })
        };
        let items = [
            mk(&mut inr, "Éλ 界", Point::new(-0.75, 0.5), 14.0),
            mk(&mut inr, "Éλ אב", Point::new(3.75, 13.25), 18.0),
        ];
        let mut dmg = Damage::default();
        dmg.add(Rect::new(0.0, 0.0, 72.0, 42.0));
        cpu.render_with_sys(&items, &inr, &dmg, Some(sys.as_ref()));
        gpu.draw(&[], &items, &inr);
        assert_eq!(gpu.dynamic.as_ref().unwrap().uploads, 1);
        let first = gpu.read_offscreen().unwrap().2;
        let ref_px: Vec<_> = cpu
            .fb
            .iter()
            .flat_map(|&p| {
                let c = Color::from_argb(p);
                [c.r, c.g, c.b, c.a]
            })
            .collect();
        assert!(first.as_chunks::<4>().0.contains(&[255; 4]));
        assert!(first.iter().zip(&ref_px).all(|(&a, &b)| a.abs_diff(b) <= 1));
        let calls = sys.0.get();
        gpu.draw(&[], &items, &inr);
        assert_eq!(
            (sys.0.get(), gpu.dynamic.as_ref().unwrap().uploads),
            (calls, 1)
        );
        gpu.draw(&[], &[], &inr);
        assert!(gpu
            .read_offscreen()
            .unwrap()
            .2
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [clear.r, clear.g, clear.b, 255]));

        let sys2 = Rc::new(TestText::default());
        let mut atlas = DynamicAtlas::new(gpu.device(), gpu.queue(), sys2.clone());
        assert!(atlas.glyph('É', 129.0).is_none() && sys2.0.get() == 0);
        assert!(
            atlas.glyph('!', 14.0).is_none()
                && atlas.glyph('!', 14.0).is_none()
                && sys2.0.get() == 1
        );
        let full = (0x1000..0x1040)
            .map(|i| char::from_u32(i).unwrap())
            .find(|&c| atlas.glyph(c, 128.0).is_none())
            .unwrap();
        assert!(atlas.pressure);
        let mut insts = Vec::new();
        let mut cmds = Vec::new();
        let one = [mk(&mut inr, &full.to_string(), Point::new(0.0, 0.0), 128.0)];
        atlas.build(
            &mut insts,
            &mut cmds,
            &one,
            &inr,
            false,
            Size::new(256.0, 256.0),
            [256, 256],
            |_| false,
        );
        assert_eq!(insts.len(), 1);
        assert_eq!(insts[0].rect[2..], [128.0, 128.0]);
        assert_eq!(atlas.entries.len(), 1);
        assert_eq!(atlas.stats().evictions, 1);
        assert!(atlas.stats().utilization() > 0.0);
        for i in 0x2000..0x2000 + MAX_ENTRIES as u32 + 16 {
            assert!(atlas.glyph(char::from_u32(i).unwrap(), 14.0).is_none());
        }
        assert_eq!(atlas.entries.len(), MAX_ENTRIES);
    }
}
