use super::*;
use shelf::{Shelf, ATLAS_SIZE, MAX_ATLAS_DIM, MAX_ENTRIES, MAX_GLYPH_PX};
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

const COLOR_ATLAS_INITIAL: [u32; 2] = [512, 512];
const COLOR_ATLAS_MAX_DIM: u32 = 2048;

struct PendingUpload {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    data: Vec<u8>,
}

fn gpu_copy_texture_region(dev: &Device, q: &Queue, src: &Texture, dst: &Texture, size: [u32; 2]) {
    let mut encoder = dev.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("irui-atlas-grow"),
    });
    encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: src,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: dst,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
    q.submit(std::iter::once(encoder.finish()));
}

pub(super) struct ColorAtlas {
    pub(super) texture: Texture,
    pub(super) bind_group: BindGroup,
    size: [u32; 2],
    max_dim: u32,
    pending: Vec<PendingUpload>,
    entries: FastMap<u64, Slot>,
    shelf: Shelf,
    format: TextureFormat,
}

impl ColorAtlas {
    fn new(
        dev: &Device,
        layout: &BindGroupLayout,
        uniform: &Buffer,
        sampler: &wgpu::Sampler,
        lin: bool,
    ) -> Self {
        let size = COLOR_ATLAS_INITIAL;
        let max_dim = COLOR_ATLAS_MAX_DIM
            .min(dev.limits().max_texture_dimension_2d)
            .max(size[0]);
        let format = if lin {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba8Unorm
        };
        let texture = Self::make_texture(dev, size, format);
        let bind_group = WgpuRenderer::make_bind_group(dev, layout, uniform, &texture, sampler);
        Self {
            texture,
            bind_group,
            size,
            max_dim,
            pending: Vec::new(),
            entries: FastMap::default(),
            shelf: Shelf::default(),
            format,
        }
    }

    fn make_texture(dev: &Device, size: [u32; 2], format: TextureFormat) -> Texture {
        tex2d(
            dev,
            Some("irui-color-glyph-atlas"),
            size,
            format,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST | TextureUsages::COPY_SRC,
        )
    }

    fn reset(
        &mut self,
        dev: &Device,
        layout: &BindGroupLayout,
        uniform: &Buffer,
        sampler: &wgpu::Sampler,
    ) {
        // A fresh texture guarantees zeroed texels outside the new glyphs,
        // including the padding that linear filtering can sample.
        self.texture = Self::make_texture(dev, self.size, self.format);
        self.bind_group =
            WgpuRenderer::make_bind_group(dev, layout, uniform, &self.texture, sampler);
        self.entries.clear();
        self.shelf = Shelf::default();
        self.pending.clear();
    }

    fn grow(
        &mut self,
        dev: &Device,
        q: &Queue,
        layout: &BindGroupLayout,
        uniform: &Buffer,
        sampler: &wgpu::Sampler,
    ) -> bool {
        let [old_w, old_h] = self.size;
        let [new_w, new_h] = if old_h < self.max_dim && old_h <= old_w {
            [old_w, old_h.saturating_mul(2).min(self.max_dim)]
        } else if old_w < self.max_dim {
            [old_w.saturating_mul(2).min(self.max_dim), old_h]
        } else {
            return false;
        };
        // Flush glyphs placed before grow() into the old texture first.
        self.upload(q);
        let sx = old_w as f32 / new_w as f32;
        let sy = old_h as f32 / new_h as f32;
        self.entries.retain(|_, s| !matches!(s, Slot::Full));
        for slot in self.entries.values_mut() {
            if let Slot::Placed(ag) = slot {
                ag.u0 *= sx;
                ag.u1 *= sx;
                ag.v0 *= sy;
                ag.v1 *= sy;
            }
        }
        let new_tex = Self::make_texture(dev, [new_w, new_h], self.format);
        gpu_copy_texture_region(dev, q, &self.texture, &new_tex, [old_w, old_h]);
        self.bind_group = WgpuRenderer::make_bind_group(dev, layout, uniform, &new_tex, sampler);
        self.texture = new_tex;
        self.size = [new_w, new_h];
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn place_rgba(
        &mut self,
        key: u64,
        width: u32,
        height: u32,
        left: i32,
        top: i32,
        advance: f32,
        rgba: &[u8],
    ) -> Slot {
        if let Some(&s) = self.entries.get(&key) {
            return s;
        }
        if self.entries.len() >= MAX_ENTRIES {
            return Slot::Full;
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4));
        if width > MAX_GLYPH_PX || height > MAX_GLYPH_PX || expected != Some(rgba.len()) {
            self.entries.insert(key, Slot::Missing);
            return Slot::Missing;
        }
        if width == 0 || height == 0 {
            let s = Slot::Placed(AtlasGlyph {
                u0: 0.0,
                v0: 0.0,
                u1: 0.0,
                v1: 0.0,
                left: left as f32,
                top: top as f32,
                w: 0.0,
                h: 0.0,
                advance,
            });
            self.entries.insert(key, s);
            return s;
        }
        let Some([x, y]) = self.shelf.allocate(self.size, width, height) else {
            return Slot::Full;
        };
        self.pending.push(PendingUpload {
            x,
            y,
            w: width,
            h: height,
            data: rgba.to_vec(),
        });
        let [tw, th] = [self.size[0] as f32, self.size[1] as f32];
        let s = Slot::Placed(AtlasGlyph {
            u0: x as f32 / tw,
            v0: y as f32 / th,
            u1: (x + width) as f32 / tw,
            v1: (y + height) as f32 / th,
            left: left as f32,
            top: top as f32,
            w: width as f32,
            h: height as f32,
            advance,
        });
        self.entries.insert(key, s);
        s
    }

    fn upload(&mut self, q: &Queue) {
        for p in self.pending.drain(..) {
            upload_rgba_region(q, &self.texture, [p.x, p.y], [p.w, p.h], p.w, &p.data);
        }
    }
}

fn upload_rgba_region(
    q: &Queue,
    tex: &Texture,
    origin: [u32; 2],
    size: [u32; 2],
    stride_px: u32,
    pixels: &[u8],
) {
    q.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: origin[0],
                y: origin[1],
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride_px * 4),
            rows_per_image: None,
        },
        Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
}

pub(super) struct DynamicAtlas {
    pub(super) texture: Texture,
    pub(super) mask_sampler: wgpu::Sampler,
    pub(super) color: Option<ColorAtlas>,
    color_keys: FastMap<u64, ()>,
    system: Rc<dyn TextSystem>,
    size: [u32; 2],
    max_dim: u32,
    pending: Vec<PendingUpload>,
    entries: FastMap<(char, u32), Slot>,
    shaped_entries: FastMap<u64, Slot>,
    shelf: Shelf,
    pressure: bool,
    needs_rebind: bool,
    evictions: u64,
    #[cfg(test)]
    uploads: usize,
    #[cfg(test)]
    growths: u64,
}

impl DynamicAtlas {
    pub(super) fn new(dev: &Device, q: &Queue, system: Rc<dyn TextSystem>) -> Self {
        let [w, h] = ATLAS_SIZE;
        let max_dim = MAX_ATLAS_DIM
            .min(dev.limits().max_texture_dimension_2d)
            .max(w)
            .max(h);
        let texture = create_mask_texture(dev, ATLAS_SIZE);
        let bitmap = bitmap_mask(w, shelf::RESERVED_ROWS);
        upload_mask(q, &texture, [0, 0], [ATLAS_W, ATLAS_H], w, &bitmap);
        Self {
            texture,
            mask_sampler: dev.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Nearest,
                ..Default::default()
            }),
            color: None,
            color_keys: FastMap::default(),
            system,
            size: ATLAS_SIZE,
            max_dim,
            pending: Vec::new(),
            entries: FastMap::default(),
            shaped_entries: FastMap::default(),
            shelf: Shelf::default(),
            pressure: false,
            needs_rebind: false,
            evictions: 0,
            #[cfg(test)]
            uploads: 0,
            #[cfg(test)]
            growths: 0,
        }
    }

    pub(super) fn take_needs_rebind(&mut self) -> bool {
        std::mem::take(&mut self.needs_rebind)
    }

    #[cfg(test)]
    pub(super) fn size(&self) -> [u32; 2] {
        self.size
    }

    fn next_size(&self) -> Option<[u32; 2]> {
        let [w, h] = self.size;
        if h < self.max_dim && h <= w {
            Some([w, h.saturating_mul(2).min(self.max_dim)])
        } else if w < self.max_dim {
            Some([w.saturating_mul(2).min(self.max_dim), h])
        } else {
            None
        }
    }

    /// Grows the atlas texture on the GPU while keeping all cached glyphs and
    /// shelf state intact (only rescaling UVs). Zero persistent CPU shadow RAM.
    fn grow(&mut self, dev: &Device, q: &Queue) -> bool {
        let Some([new_w, new_h]) = self.next_size() else {
            return false;
        };
        let [old_w, old_h] = self.size;
        // Flush pending glyphs into the old texture before GPU-copying it.
        self.flush_pending(q);
        let sx = old_w as f32 / new_w as f32;
        let sy = old_h as f32 / new_h as f32;
        let rescale = |slot: &mut Slot| {
            if let Slot::Placed(ag) = slot {
                ag.u0 *= sx;
                ag.u1 *= sx;
                ag.v0 *= sy;
                ag.v1 *= sy;
            }
        };
        self.entries.retain(|_, s| !matches!(s, Slot::Full));
        self.shaped_entries.retain(|_, s| !matches!(s, Slot::Full));
        for slot in self.entries.values_mut() {
            rescale(slot);
        }
        for slot in self.shaped_entries.values_mut() {
            rescale(slot);
        }
        let new_tex = create_mask_texture(dev, [new_w, new_h]);
        gpu_copy_texture_region(dev, q, &self.texture, &new_tex, [old_w, old_h]);
        self.texture = new_tex;
        self.size = [new_w, new_h];
        self.needs_rebind = true;
        #[cfg(test)]
        {
            self.growths += 1;
        }
        true
    }

    fn flush_pending(&mut self, q: &Queue) {
        for p in self.pending.drain(..) {
            upload_mask(q, &self.texture, [p.x, p.y], [p.w, p.h], p.w, &p.data);
        }
    }

    pub(super) fn stats(&self) -> AtlasStats {
        AtlasStats {
            entries: self.entries.len(),
            shaped_entries: self.shaped_entries.len(),
            capacity: MAX_ENTRIES,
            evictions: self.evictions,
            used_rows: self.shelf.used_rows(),
            usable_rows: self.size[1].saturating_sub(shelf::RESERVED_ROWS),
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
                            Slot::Placed(glyph_placement_ref(self.size, 0, 0, &m))
                        } else if let Some([x, y]) =
                            self.shelf.allocate(self.size, m.width, m.height)
                        {
                            self.pending.push(PendingUpload {
                                x,
                                y,
                                w: m.width,
                                h: m.height,
                                data: m.alpha.to_vec(),
                            });
                            Slot::Placed(glyph_placement_ref(self.size, x, y, &m))
                        } else {
                            return Slot::Full;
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
            return Slot::Placed(glyph_placement(self.size, 0, 0, &m));
        }
        let Some([x, y]) = self.shelf.allocate(self.size, m.width, m.height) else {
            return Slot::Full;
        };
        let slot = Slot::Placed(glyph_placement(self.size, x, y, &m));
        self.pending.push(PendingUpload {
            x,
            y,
            w: m.width,
            h: m.height,
            data: m.alpha,
        });
        slot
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
                if !matches!(s, Slot::Full) {
                    self.entries.insert(key, s);
                }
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
        dev: &Device,
        q: &Queue,
        layout: &BindGroupLayout,
        uniform: &Buffer,
        sampler: &wgpu::Sampler,
        insts: &mut Vec<InstanceData>,
        cmds: &mut Vec<DrawCmd>,
        items: &[DisplayItem],
        inr: &Interner,
        lin: bool,
        viewport: Size,
        target_size: [u32; 2],
        has_image: impl Fn(u64) -> bool,
    ) {
        let sys = Rc::clone(&self.system);
        let use_shaped = sys.has_shaped_runs();
        let use_styled = sys.has_styled_shaping();
        let mut evicted = false;
        let mut color_evicted = false;
        loop {
            let warm = !self.entries.is_empty()
                || !self.shaped_entries.is_empty()
                || self.color.as_ref().is_some_and(|c| !c.entries.is_empty());
            let atlas_size = self.size;
            self.pressure = false;
            let mut color_pressure = false;
            if use_styled {
                build_instances_with_text_opts(
                    insts,
                    cmds,
                    items,
                    inr,
                    lin,
                    viewport,
                    target_size,
                    &has_image,
                    false,
                    |t, raw, insts, color_ranges| {
                        let lh = t.size * 1.25;
                        if !lh.is_finite() || lh <= 0.0 || t.color.a == 0 {
                            return;
                        }
                        let text_rgba = c4_lin(t.color, lin);
                        if !(t.size > 0.0 && t.size <= MAX_GLYPH_PX as f32) {
                            let first = insts.len();
                            emit_char_text(insts, t, raw, lin, atlas_size, true, |_, _| None);
                            emphasize_text_instances(&mut insts[first..], t);
                            return;
                        }
                        let emit_fallback = |insts: &mut Vec<InstanceData>, ch, x, y| {
                            let first = insts.len();
                            emit_bitmap_fallback(
                                insts,
                                ch,
                                t.origin.x + x,
                                t.origin.y + y,
                                t,
                                lh,
                                text_rgba,
                                atlas_size,
                            );
                            emphasize_text_instances(&mut insts[first..], t);
                        };
                        let emit_alpha =
                            |insts: &mut Vec<InstanceData>,
                             pen_x: f32,
                             base_dy: f32,
                             slot,
                             ch,
                             pressure: &mut bool| {
                                if let Slot::Placed(ag) = slot {
                                    if ag.w > 0.0 && ag.h > 0.0 {
                                        let gx = (t.origin.x + pen_x + ag.left).floor();
                                        let gy =
                                            (t.origin.y + base_dy + t.size * 0.9 - ag.top).floor();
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
                                    emit_fallback(insts, ch, pen_x, base_dy);
                                }
                            };
                        let emit_color = |insts: &mut Vec<InstanceData>,
                                          color_ranges: &mut Vec<(usize, usize)>,
                                          pen_x: f32,
                                          base_dy: f32,
                                          ag: AtlasGlyph| {
                            if ag.w > 0.0 && ag.h > 0.0 {
                                let gx = (t.origin.x + pen_x + ag.left).floor();
                                let gy = (t.origin.y + base_dy + t.size * 0.9 - ag.top).floor();
                                let idx = insts.len();
                                push_quad_rgba(
                                    insts,
                                    Rect::new(gx, gy, ag.w, ag.h),
                                    [ag.u0, ag.v0],
                                    [ag.u1 - ag.u0, ag.v1 - ag.v0],
                                    [1.0, 1.0, 1.0, text_rgba[3]],
                                    0.0,
                                    0.0,
                                );
                                color_ranges.push((idx, idx + 1));
                            }
                        };
                        let start = insts.len();
                        let color_start = color_ranges.len();
                        let all_cached = sys.for_each_shaped_glyph_styled_keys(
                            raw,
                            t.size,
                            t.bold,
                            t.italic,
                            &mut |x, y, key, ch| {
                                if let Some(&slot) = self.shaped_entries.get(&key) {
                                    emit_alpha(insts, x, y, slot, ch, &mut self.pressure);
                                    return true;
                                }
                                if self.color_keys.contains_key(&key) {
                                    if let Some(ca) = self.color.as_ref() {
                                        if let Some(&Slot::Placed(ag)) = ca.entries.get(&key) {
                                            emit_color(insts, color_ranges, x, y, ag);
                                            return true;
                                        }
                                    }
                                }
                                false
                            },
                        );
                        if !all_cached {
                            insts.truncate(start);
                            color_ranges.truncate(color_start);
                            sys.for_each_shaped_glyph_styled(
                                raw,
                                t.size,
                                t.bold,
                                t.italic,
                                &mut |x, y, key, glyph, ch| match glyph {
                                    Some(ShapedGlyph::Rgba {
                                        width,
                                        height,
                                        left,
                                        top,
                                        advance,
                                        rgba,
                                    }) => {
                                        let ca = self.color.get_or_insert_with(|| {
                                            ColorAtlas::new(dev, layout, uniform, sampler, lin)
                                        });
                                        let slot = ca.place_rgba(
                                            key, width, height, left, top, advance, rgba,
                                        );
                                        match slot {
                                            Slot::Placed(ag) => {
                                                self.color_keys.insert(key, ());
                                                emit_color(insts, color_ranges, x, y, ag);
                                            }
                                            Slot::Full | Slot::Missing => {
                                                color_pressure |= matches!(slot, Slot::Full);
                                                emit_fallback(insts, ch, x, y);
                                            }
                                        }
                                    }
                                    Some(ShapedGlyph::Alpha(g)) => {
                                        let slot = self.place_ref(key, Some(g));
                                        emit_alpha(insts, x, y, slot, ch, &mut self.pressure);
                                    }
                                    None => {
                                        let slot = self.place_ref(key, None);
                                        emit_alpha(insts, x, y, slot, ch, &mut self.pressure);
                                    }
                                },
                            );
                        }
                    },
                );
            } else if use_shaped {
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
                            emit_char_text(insts, t, raw, lin, atlas_size, true, |_, _| None);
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
                                    t,
                                    lh,
                                    text_rgba,
                                    atlas_size,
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
                    atlas_size,
                    true,
                    viewport,
                    target_size,
                    &has_image,
                    |c, px| self.glyph(c, px),
                );
            }
            if !self.pressure && !color_pressure {
                break;
            }
            let mut retried = false;
            if self.pressure
                && self.entries.len() + self.shaped_entries.len() < MAX_ENTRIES
                && self.grow(dev, q)
            {
                retried = true;
            }
            if color_pressure {
                if let Some(ca) = self.color.as_mut() {
                    if ca.entries.len() < MAX_ENTRIES && ca.grow(dev, q, layout, uniform, sampler) {
                        retried = true;
                    }
                }
            }
            if retried {
                insts.clear();
                cmds.clear();
                continue;
            }
            if !warm || (self.pressure && evicted) || (color_pressure && color_evicted) {
                break;
            }
            if self.pressure && !evicted {
                self.entries.clear();
                self.shaped_entries.clear();
                self.shelf = Shelf::default();
                self.pending.clear();
                self.evictions += 1;
                evicted = true;
            }
            if color_pressure && !color_evicted {
                if let Some(ca) = self.color.as_mut() {
                    ca.reset(dev, layout, uniform, sampler);
                }
                self.color_keys.clear();
                color_evicted = true;
            }
            insts.clear();
            cmds.clear();
        }
    }

    pub(super) fn upload(&mut self, q: &Queue) {
        if !self.pending.is_empty() {
            #[cfg(test)]
            {
                self.uploads += 1;
            }
            self.flush_pending(q);
        }
        if let Some(ca) = &mut self.color {
            ca.upload(q);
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
        let kept_before_grow = atlas.entries.len();
        let mut insts = Vec::new();
        let mut cmds = Vec::new();
        let one = [mk(&mut inr, &full.to_string(), Point::new(0.0, 0.0), 128.0)];
        let sampler = gpu
            .device()
            .create_sampler(&wgpu::SamplerDescriptor::default());
        atlas.build(
            gpu.device(),
            gpu.queue(),
            &gpu.bind_layout,
            &gpu.uniform,
            &sampler,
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
        assert_eq!(atlas.growths, 1);
        assert_eq!(atlas.size(), [1024, 2048]);
        assert_eq!(atlas.entries.len(), kept_before_grow + 1);
        assert_eq!(atlas.stats().evictions, 0);
        assert!(atlas.take_needs_rebind());
        assert!(atlas.stats().utilization() > 0.0);
        for i in 0x2000..0x2000 + MAX_ENTRIES as u32 + 16 {
            let _ = atlas.glyph(char::from_u32(i).unwrap(), 14.0);
        }
        assert_eq!(atlas.entries.len(), MAX_ENTRIES);
    }

    #[test]
    fn color_atlas_reset_clears_texels_next_to_reused_glyphs() {
        let Some(gpu) = test_offscreen(32, 32) else {
            return;
        };
        let mut atlas = ColorAtlas::new(
            gpu.device(),
            &gpu.bind_layout,
            &gpu.uniform,
            &gpu.sampler,
            false,
        );
        assert!(matches!(
            atlas.place_rgba(1, 2, 2, 0, 0, 2.0, &[255; 16]),
            Slot::Placed(_)
        ));
        atlas.upload(gpu.queue());
        atlas.reset(gpu.device(), &gpu.bind_layout, &gpu.uniform, &gpu.sampler);
        let Slot::Placed(glyph) = atlas.place_rgba(2, 1, 1, 0, 0, 1.0, &[0, 255, 0, 255]) else {
            panic!("expected reset shelf to fit a glyph");
        };
        atlas.upload(gpu.queue());
        let [w, h] = atlas.size;
        let pixels = rgba8(
            gpu.device(),
            gpu.queue(),
            &atlas.texture,
            (w, h),
            "atlas-test",
            "atlas-copy",
        )
        .unwrap();
        let x = (glyph.u0 * w as f32) as usize;
        let y = (glyph.v0 * h as f32) as usize;
        let at = (y * w as usize + x) * 4;
        assert_eq!(&pixels[at..at + 4], &[0, 255, 0, 255]);
        assert_eq!(&pixels[at + 4..at + 8], &[0; 4]);
        let below = at + w as usize * 4;
        assert_eq!(&pixels[below..below + 4], &[0; 4]);
    }

    #[test]
    fn mask_growth_keeps_bitmap_fallback_pixels_unchanged() {
        let Some(mut gpu) = test_offscreen(32, 32) else {
            return;
        };
        gpu.set_dynamic_text_system(Rc::new(TestText::default()));
        let mut inr = Interner::new();
        let items = [DisplayItem::Text(TextItem {
            origin: Point::new(3.0, 4.0),
            text: inr.get_or_intern("A"),
            size: 14.0,
            color: Color::WHITE,
            bold: false,
            italic: false,
        })];
        gpu.draw(&[], &items, &inr);
        let before = gpu.read_offscreen().unwrap().2;
        assert!(before.as_chunks::<4>().0.contains(&[255; 4]));
        let (dev, queue) = (gpu.device().clone(), gpu.queue().clone());
        assert!(gpu.dynamic.as_mut().unwrap().grow(&dev, &queue));
        gpu.draw(&[], &items, &inr);
        assert_eq!(gpu.read_offscreen().unwrap().2, before);
    }

    #[test]
    fn styled_shaping_renders_rgba_color_glyph_untinted() {
        let Some(mut gpu) = test_offscreen(32, 32) else {
            return;
        };
        struct StyledTestText(std::cell::Cell<(bool, bool)>);
        impl TextSystem for StyledTestText {
            fn measure(&self, _: &str, px: f32) -> Size {
                Size::new(px, px)
            }
            fn has_shaped_runs(&self) -> bool {
                true
            }
            fn has_styled_shaping(&self) -> bool {
                true
            }
            fn for_each_shaped_glyph_styled(
                &self,
                _text: &str,
                _px: f32,
                bold: bool,
                italic: bool,
                f: &mut dyn FnMut(f32, f32, u64, Option<ShapedGlyph<'_>>, char),
            ) {
                self.0.set((bold, italic));
                let rgba = [
                    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 200, 0, 255,
                ];
                f(
                    0.0,
                    0.0,
                    0xE001,
                    Some(ShapedGlyph::Rgba {
                        width: 2,
                        height: 2,
                        left: 0,
                        top: 2,
                        advance: 2.0,
                        rgba: &rgba,
                    }),
                    '😀',
                );
            }
        }
        let sys = Rc::new(StyledTestText(std::cell::Cell::new((false, false))));
        gpu.set_dynamic_text_system(sys.clone());
        let mut cpu = CpuRenderer::new(32, 32, Color::BLACK);
        let mut inr = Interner::new();
        let items = [DisplayItem::Text(TextItem {
            origin: Point::new(4.0, 4.0),
            text: inr.get_or_intern("😀"),
            size: 10.0,
            color: Color::WHITE,
            bold: true,
            italic: true,
        })];
        let mut dmg = Damage::default();
        dmg.add(Rect::new(0.0, 0.0, 32.0, 32.0));
        cpu.render_with_sys(&items, &inr, &dmg, Some(sys.as_ref()));
        assert_eq!(sys.0.get(), (true, true));
        gpu.draw(&[], &items, &inr);
        assert!(gpu.dynamic.as_ref().unwrap().color.is_some());
        let gpu_rgba = gpu.read_offscreen().unwrap().2;
        // Origin (4, 4), baseline = 4 + 9 = 13, top = 2 -> y = 11.
        let px = |x: usize, y: usize| {
            let i = (y * 32 + x) * 4;
            [gpu_rgba[i], gpu_rgba[i + 1], gpu_rgba[i + 2]]
        };
        assert_eq!(px(4, 11), [255, 0, 0]);
        assert_eq!(px(5, 11), [0, 255, 0]);
        assert_eq!(px(4, 12), [0, 0, 255]);
        assert_eq!(px(5, 12), [255, 200, 0]);
        let c = Color::from_argb(cpu.fb[11 * 32 + 4]);
        assert_eq!([c.r, c.g, c.b], [255, 0, 0]);
        let c2 = Color::from_argb(cpu.fb[11 * 32 + 5]);
        assert_eq!([c2.r, c2.g, c2.b], [0, 255, 0]);
        // Confirm real bold/italic shaping skipped synthetic shader dilation/shear.
        assert_eq!(gpu.instances[0].radius_kind, [0.0, 0.0]);
    }
}
