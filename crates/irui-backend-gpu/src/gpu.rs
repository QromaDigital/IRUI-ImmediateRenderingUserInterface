//! wgpu instanced-quad renderer (feature `renderer`), usable offscreen or
//! behind the winit runner (feature `window`). It consumes the same batched
//! scene as the CPU rasterizer. Rects are SDF-rounded instanced quads (one shared unit
//! quad + per-instance data, Glacex-style), text samples a glyph atlas
//! backed by a built-in 5×7 font or an on-demand Unicode coverage cache.

#[cfg(test)]
use crate::wgpu_resources::surface_config;
use crate::wgpu_resources::{
    buf, map_read, present_surface_checked, request_offscreen, request_surface_with_options, rgba8,
    tex2d, tex_view, PresentOutcome,
};
pub use crate::wgpu_resources::{PresentPreference, SurfaceOptions};
use crate::GpuError;
#[cfg(feature = "shaped-text")]
pub use glyph_atlas::AtlasStats;
use irui_core::core::*;
use irui_core::render::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use wgpu::{
    BindGroup, BindGroupEntry, BindGroupLayout, BindGroupLayoutEntry, BindingResource, BindingType,
    Buffer, BufferUsages, Device, Extent3d, Queue, Surface, SurfaceConfiguration, Texture,
    TextureFormat, TextureUsages, TextureView,
};

#[cfg(feature = "shaped-text")]
#[path = "glyph_atlas.rs"]
mod glyph_atlas;

#[cfg(feature = "shaped-text")]
#[path = "glyph_atlas_shelf.rs"]
mod shelf;

const SHADER: &str = r#"struct U {
    vp: vec2<f32>,
};
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct Vi {
    @location(0) c: vec2<f32>,
    @location(1) r: vec4<f32>,
    @location(2) col: vec4<f32>,
    @location(3) uv: vec4<f32>,
    @location(4) rk: vec2<f32>,
};

struct Vo {
    @builtin(position) p: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) col: vec4<f32>,
    @location(2) r: vec4<f32>,
    @location(3) rk: vec2<f32>,
    @location(4) fp: vec2<f32>,
    @location(5) param: vec4<f32>,
};

fn rounded_box_sdf(p: vec2<f32>, rect: vec4<f32>, radius: f32) -> f32 {
    let h = rect.zw * 0.5;
    let r = min(radius, min(h.x, h.y));
    let q = abs(p - (rect.xy + h)) - h + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

@vertex fn vs(v: Vi) -> Vo {
    var p = v.r.xy + v.c * v.r.zw;
    let text_kind = abs(v.rk.y);
    if text_kind > 0.5 && text_kind < 1.5 {
        p.x += v.c.x * v.rk.x;
        if text_kind > 1.125 {
            p.x += (1.0 - v.c.y) * v.r.w * 0.2;
        }
    }
    let ndc = vec4<f32>(p.x / u.vp.x * 2.0 - 1.0, 1.0 - p.y / u.vp.y * 2.0, 0.0, 1.0);
    return Vo(ndc, mix(v.uv.xy, v.uv.zw, v.c), v.col, v.r, v.rk, p, v.uv);
}

fn glyph_coverage(f: Vo, x: f32) -> f32 {
    if x < 0.0 || x > f.r.z {
        return 0.0;
    }
    if f.rk.y < 0.0 {
        let y = f.fp.y - f.r.y;
        let edge = min(min(x, f.r.z - x), min(y, f.r.w - y));
        return 1.0 - smoothstep(0.5, 1.5, edge);
    }
    let uv = vec2<f32>(mix(f.param.x, f.param.z, x / f.r.z), f.uv.y);
    // Filter within this glyph's texels; adjacent atlas entries aren't coverage
    // for either copy of the mask.
    let half_texel = 0.5 / vec2<f32>(textureDimensions(atlas));
    return textureSampleLevel(atlas, samp, clamp(uv, f.param.xy + half_texel, f.param.zw - half_texel), 0.0).r;
}

@fragment fn fs(f: Vo) -> @location(0) vec4<f32> {
    let kind = f.rk.y;
    if abs(kind) > 0.5 && abs(kind) < 1.5 {
        if kind == 1.0 && f.rk.x == 0.0 {
            return vec4<f32>(f.col.rgb, f.col.a * textureSampleLevel(atlas, samp, f.uv, 0.0).r);
        }
        var x = f.fp.x - f.r.x;
        if abs(kind) > 1.125 {
            x -= (f.r.y + f.r.w - f.fp.y) * 0.2;
        }
        var coverage = glyph_coverage(f, x);
        if f.rk.x > 0.0 {
            let lo = max(x - f.rk.x, 0.0);
            let hi = min(x, f.r.z);
            if lo <= hi {
                coverage = max(glyph_coverage(f, lo), glyph_coverage(f, hi));
                if kind > 0.0 {
                    // Between texel centers, a filtered mask is linear or nearest.
                    // The maximum lies at an endpoint or a center in the interval.
                    let count = round((f.param.z - f.param.x) * f32(textureDimensions(atlas).x));
                    let step = f.r.z / max(count, 1.0);
                    var center = ceil(lo / step - 0.5) + 0.5;
                    while center * step < hi && coverage < 1.0 {
                        coverage = max(coverage, glyph_coverage(f, center * step));
                        center += 1.0;
                    }
                }
            }
        }
        return vec4<f32>(f.col.rgb, f.col.a * coverage);
    }
    if kind >= 1.5 && kind < 2.5 {
        let a = f.param.xy;
        let b = f.param.zw;
        let ab = b - a;
        let len_sq = dot(ab, ab);
        var t = 0.0;
        if len_sq > 1e-6 {
            t = clamp(dot(f.fp - a, ab) / len_sq, 0.0, 1.0);
        }
        let d = length(f.fp - (a + ab * t)) - f.rk.x;
        let alpha = smoothstep(0.5, -0.5, d);
        if alpha <= 0.001 {
            discard;
        }
        return vec4<f32>(f.col.rgb, f.col.a * alpha);
    }
    if kind >= 2.5 && kind < 3.5 {
        let bw = max(f.param.x, 0.5);
        let d_out = rounded_box_sdf(f.fp, f.r, f.rk.x);
        let inner = vec4<f32>(
            f.r.x + bw,
            f.r.y + bw,
            max(f.r.z - 2.0 * bw, 0.0),
            max(f.r.w - 2.0 * bw, 0.0)
        );
        let d_in = rounded_box_sdf(f.fp, inner, max(f.rk.x - bw, 0.0));
        let a_out = smoothstep(0.5, -0.5, d_out);
        let a_in = smoothstep(0.5, -0.5, d_in);
        let alpha = max(a_out - a_in, 0.0);
        if alpha <= 0.001 {
            discard;
        }
        return vec4<f32>(f.col.rgb, f.col.a * alpha);
    }
    if kind >= 3.5 {
        let blur = max((f.r.z - f.param.z) * 0.25, 0.5);
        let d = rounded_box_sdf(f.fp, f.param, f.rk.x);
        let t = clamp(1.0 - (d + blur * 0.5) / (blur * 2.0), 0.0, 1.0);
        let alpha = t * t * (3.0 - 2.0 * t);
        if alpha <= 0.001 {
            discard;
        }
        return vec4<f32>(f.col.rgb, f.col.a * alpha);
    }
    let d = rounded_box_sdf(f.fp, f.r, f.rk.x);
    let alpha = smoothstep(0.5, -0.5, d);
    if alpha <= 0.001 {
        discard;
    }
    return vec4<f32>(f.col.rgb, f.col.a * alpha);
}

@fragment fn fs_img(f: Vo) -> @location(0) vec4<f32> {
    let texel = textureSampleLevel(atlas, samp, f.uv, 0.0);
    let d = rounded_box_sdf(f.fp, f.r, f.rk.x);
    let mask = smoothstep(0.5, -0.5, d);
    let alpha = texel.a * mask * f.col.a;
    if alpha <= 0.001 {
        discard;
    }
    return vec4<f32>(texel.rgb, alpha);
}
"#;

#[derive(Clone, Copy, Debug)]
enum DrawCmd {
    Instanced {
        start: u32,
        end: u32,
        scissor: [u32; 4],
    },
    Image {
        key: u64,
        instance: u32,
        scissor: [u32; 4],
    },
    #[cfg(feature = "shaped-text")]
    ColorGlyph {
        start: u32,
        end: u32,
        scissor: [u32; 4],
    },
}

struct GpuImage {
    source: ImageData,
    bind_group: Option<BindGroup>,
    origin: ImageOrigin,
}

enum ImageOrigin {
    Registered,
    /// The store supplies the active texture and may temporarily hide a
    /// manually registered image at the same key.
    Store {
        registered: Option<ImageData>,
    },
}

/// One instanced quad (Glacex-style): a shared unit-quad vertex buffer plus
/// per-instance rect/color/uv/radius-kind data, expanded in the shader.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::NoUninit)]
struct InstanceData {
    rect: [f32; 4],
    color: [f32; 4],
    uv_rect: [f32; 4],
    radius_kind: [f32; 2],
}
impl InstanceData {
    const STRIDE: usize = core::mem::size_of::<Self>();

    fn upload_bytes(instances: &[Self]) -> std::borrow::Cow<'_, [u8]> {
        let bytes = bytemuck::cast_slice(instances);
        if cfg!(target_endian = "little") {
            return std::borrow::Cow::Borrowed(bytes);
        }
        let mut little_endian = bytes.to_vec();
        for component in little_endian.as_chunks_mut::<4>().0 {
            component.reverse();
        }
        std::borrow::Cow::Owned(little_endian)
    }
}

/// Unit quad corners (two triangles), one instance each.
const QUAD_CORNERS: [[f32; 2]; 6] = [
    [0.0, 0.0],
    [1.0, 0.0],
    [1.0, 1.0],
    [0.0, 0.0],
    [1.0, 1.0],
    [0.0, 1.0],
];
const ATLAS_W: u32 = 512;
const ATLAS_H: u32 = 7;
#[cfg(feature = "shaped-text")]
const _: () = assert!(ATLAS_H == shelf::BITMAP_ATLAS_H);

/// Coverage and layout metrics of a packed glyph.
#[derive(Debug, Clone, Copy)]
pub struct AtlasGlyph {
    /// Left texture coordinate in the atlas.
    pub u0: f32,
    /// Top texture coordinate in the atlas.
    pub v0: f32,
    /// Right texture coordinate in the atlas.
    pub u1: f32,
    /// Bottom texture coordinate in the atlas.
    pub v1: f32,
    /// Horizontal offset from the pen position to the bitmap.
    pub left: f32,
    /// Vertical offset from the baseline to the bitmap's top.
    pub top: f32,
    /// Bitmap width in pixels.
    pub w: f32,
    /// Bitmap height in pixels.
    pub h: f32,
    /// Horizontal advance to the next glyph.
    pub advance: f32,
}

static SRGB_LUT: std::sync::LazyLock<[f32; 256]> = std::sync::LazyLock::new(|| {
    let mut lut = [0.0f32; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        let s = i as f32 / 255.0;
        *slot = if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        };
    }
    lut
});

/// sRGB framebuffers expect linear shader outputs; convert when the target
/// format is `*UnormSrgb` so stored bytes match the CPU renderer's exactly.
#[inline]
fn c4_lin(c: Color, lin: bool) -> [f32; 4] {
    const INV255: f32 = 1.0 / 255.0;
    if !lin {
        [
            c.r as f32 * INV255,
            c.g as f32 * INV255,
            c.b as f32 * INV255,
            c.a as f32 * INV255,
        ]
    } else {
        let lut = &*SRGB_LUT;
        [
            lut[c.r as usize],
            lut[c.g as usize],
            lut[c.b as usize],
            c.a as f32 * INV255,
        ]
    }
}

#[inline(always)]
fn push_quad_rgba(
    insts: &mut Vec<InstanceData>,
    r: Rect,
    uv: [f32; 2],
    sz: [f32; 2],
    color: [f32; 4],
    radius: f32,
    kind: f32,
) {
    insts.push(InstanceData {
        rect: [r.x, r.y, r.w, r.h],
        color,
        uv_rect: [uv[0], uv[1], uv[0] + sz[0], uv[1] + sz[1]],
        radius_kind: [radius, kind],
    });
}

#[allow(clippy::too_many_arguments)]
fn push_quad(
    insts: &mut Vec<InstanceData>,
    r: Rect,
    uv: [f32; 2],
    sz: [f32; 2],
    color: Color,
    radius: f32,
    kind: f32,
    lin: bool,
) {
    push_quad_rgba(insts, r, uv, sz, c4_lin(color, lin), radius, kind);
}

fn push_border(
    insts: &mut Vec<InstanceData>,
    r: Rect,
    color: Color,
    radius: f32,
    width: f32,
    lin: bool,
) {
    if color.a == 0 || width <= 0.0 || r.is_empty() {
        return;
    }
    insts.push(InstanceData {
        rect: [r.x, r.y, r.w, r.h],
        color: c4_lin(color, lin),
        uv_rect: [width, 0.0, 0.0, 0.0],
        radius_kind: [radius, 3.0],
    });
}

fn push_shadow(
    insts: &mut Vec<InstanceData>,
    r: Rect,
    radius: f32,
    blur: f32,
    color: Color,
    lin: bool,
) {
    if color.a == 0 || r.is_empty() {
        return;
    }
    let pad = (blur.max(0.0) * 2.0).max(1.0);
    insts.push(InstanceData {
        rect: [r.x - pad, r.y - pad, r.w + 2.0 * pad, r.h + 2.0 * pad],
        color: c4_lin(color, lin),
        uv_rect: [r.x, r.y, r.w, r.h],
        radius_kind: [radius, 4.0],
    });
}

fn push_line(
    insts: &mut Vec<InstanceData>,
    a: Point,
    b: Point,
    width: f32,
    color: Color,
    lin: bool,
) {
    if color.a == 0 || width <= 0.0 {
        return;
    }
    let hw = (width * 0.5).max(0.5);
    let pad = hw + 1.5;
    let x0 = a.x.min(b.x) - pad;
    let y0 = a.y.min(b.y) - pad;
    let x1 = a.x.max(b.x) + pad;
    let y1 = a.y.max(b.y) + pad;
    insts.push(InstanceData {
        rect: [x0, y0, x1 - x0, y1 - y0],
        color: c4_lin(color, lin),
        uv_rect: [a.x, a.y, b.x, b.y],
        radius_kind: [hw, 2.0],
    });
}

fn valid_mask(g: &GlyphImage) -> bool {
    g.advance.is_finite()
        && g.advance >= 0.0
        && (g.width as usize).checked_mul(g.height as usize) == Some(g.alpha.len())
}

#[cfg(feature = "shaped-text")]
fn valid_mask_ref(g: &GlyphRef<'_>) -> bool {
    g.advance.is_finite()
        && g.advance >= 0.0
        && (g.width as usize).checked_mul(g.height as usize) == Some(g.alpha.len())
}

fn glyph_placement([w, h]: [u32; 2], x: u32, y: u32, g: &GlyphImage) -> AtlasGlyph {
    let (wf, hf) = (w as f32, h as f32);
    AtlasGlyph {
        u0: x as f32 / wf,
        v0: y as f32 / hf,
        u1: (x + g.width) as f32 / wf,
        v1: (y + g.height) as f32 / hf,
        left: g.left as f32,
        top: g.top as f32,
        w: g.width as f32,
        h: g.height as f32,
        advance: g.advance,
    }
}

#[cfg(feature = "shaped-text")]
fn glyph_placement_ref([w, h]: [u32; 2], x: u32, y: u32, g: &GlyphRef<'_>) -> AtlasGlyph {
    let (wf, hf) = (w as f32, h as f32);
    AtlasGlyph {
        u0: x as f32 / wf,
        v0: y as f32 / hf,
        u1: (x + g.width) as f32 / wf,
        v1: (y + g.height) as f32 / hf,
        left: g.left as f32,
        top: g.top as f32,
        w: g.width as f32,
        h: g.height as f32,
        advance: g.advance,
    }
}

fn bitmap_mask(w: u32, h: u32) -> Vec<u8> {
    let mut px = vec![0; (w * h) as usize];
    for (i, ch) in (' '..='~').enumerate() {
        if let Some(rows) = glyph_rows(ch) {
            for (y, row) in rows.iter().enumerate() {
                for x in 0..5 {
                    px[y * w as usize + i * 5 + x] =
                        if row & (1 << (4 - x)) == 0 { 0 } else { 255 };
                }
            }
        }
    }
    px
}

fn write_mask(px: &mut [u8], stride: u32, x: u32, y: u32, g: &GlyphImage) {
    if g.width == 0 || g.height == 0 {
        return;
    }
    for (row, src) in g.alpha.chunks_exact(g.width as usize).enumerate() {
        let d = (y as usize + row) * stride as usize + x as usize;
        px[d..d + src.len()].copy_from_slice(src);
    }
}

#[cfg(feature = "shaped-text")]
fn write_mask_ref(px: &mut [u8], stride: u32, x: u32, y: u32, g: &GlyphRef<'_>) {
    if g.width == 0 || g.height == 0 {
        return;
    }
    for (row, src) in g.alpha.chunks_exact(g.width as usize).enumerate() {
        let d = (y as usize + row) * stride as usize + x as usize;
        px[d..d + src.len()].copy_from_slice(src);
    }
}

fn create_mask_texture(dev: &Device, size: [u32; 2]) -> Texture {
    tex2d(
        dev,
        Some("irui-glyph-mask"),
        size,
        TextureFormat::R8Unorm,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    )
}

fn upload_mask(
    q: &Queue,
    texture: &Texture,
    [x, y]: [u32; 2],
    [w, h]: [u32; 2],
    stride: u32,
    px: &[u8],
) {
    q.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d { x, y, z: 0 },
            aspect: wgpu::TextureAspect::All,
        },
        &px[(y * stride + x) as usize..],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride),
            rows_per_image: Some(h),
        },
        Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
}

fn rect_to_scissor(r: Rect, viewport: Size, [tw, th]: [u32; 2]) -> [u32; 4] {
    if tw == 0 || th == 0 || r.is_empty() {
        return [0, 0, 0, 0];
    }
    let sx = if viewport.w > 0.0 {
        tw as f32 / viewport.w
    } else {
        1.0
    };
    let sy = if viewport.h > 0.0 {
        th as f32 / viewport.h
    } else {
        1.0
    };
    let x0 = (r.x * sx).floor().clamp(0.0, tw as f32) as u32;
    let y0 = (r.y * sy).floor().clamp(0.0, th as f32) as u32;
    let x1 = (r.right() * sx).ceil().clamp(0.0, tw as f32) as u32;
    let y1 = (r.bottom() * sy).ceil().clamp(0.0, th as f32) as u32;
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
}

fn intersect_scissor(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
}

#[allow(clippy::too_many_arguments)]
fn emit_bitmap_fallback(
    insts: &mut Vec<InstanceData>,
    ch: char,
    x: f32,
    y: f32,
    t: &TextItem,
    lh: f32,
    text_rgba: [f32; 4],
    bsize: [u32; 2],
) {
    let adv = char_advance(ch, t.size);
    if ch == ' ' {
        return;
    }
    let bitmap_width = bsize[0] as f32;
    let uv_w = 5.0 / bitmap_width;
    let uv_h = ATLAS_H as f32 / bsize[1] as f32;
    if (' '..='~').contains(&ch) {
        let u0 = ((ch as u32) - 32) as f32 * 5.0 / bitmap_width;
        push_quad_rgba(
            insts,
            Rect::new(x, y, adv * 0.85, lh),
            [u0, 0.0],
            [uv_w, uv_h],
            text_rgba,
            0.0,
            1.0,
        );
    } else if t.bold || t.italic {
        push_quad_rgba(
            insts,
            Rect::new(x, y, adv * 0.8, lh),
            [0.0; 2],
            [0.0; 2],
            text_rgba,
            0.0,
            -1.0,
        );
    } else {
        for br in border_rects(Rect::new(x, y, adv * 0.8, lh)) {
            push_quad_rgba(insts, br, [0.0; 2], [0.0; 2], text_rgba, 0.0, 0.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_char_text(
    insts: &mut Vec<InstanceData>,
    t: &TextItem,
    raw: &str,
    lin: bool,
    bsize: [u32; 2],
    aligned: bool,
    mut lookup: impl FnMut(char, f32) -> Option<AtlasGlyph>,
) {
    let lh = t.size * 1.25;
    if !lh.is_finite() || lh <= 0.0 || t.color.a == 0 {
        return;
    }
    let text_rgba = c4_lin(t.color, lin);
    let mut x = t.origin.x;
    let vis = if raw.is_ascii() {
        std::borrow::Cow::Borrowed(raw)
    } else {
        visual_order(raw)
    };
    for ch in vis.chars() {
        if let Some(ag) = lookup(ch, t.size) {
            let (mut gx, mut gy) = (x + ag.left, t.origin.y + t.size * 0.9 - ag.top);
            if aligned {
                (gx, gy) = (gx.floor(), gy.floor());
            }
            if ag.w > 0.0 && ag.h > 0.0 {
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
            x += ag.advance;
            continue;
        }
        emit_bitmap_fallback(insts, ch, x, t.origin.y, t, lh, text_rgba, bsize);
        x += char_advance(ch, t.size);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_instances_with_text(
    insts: &mut Vec<InstanceData>,
    cmds: &mut Vec<DrawCmd>,
    items: &[DisplayItem],
    inr: &Interner,
    lin: bool,
    viewport: Size,
    target_size: [u32; 2],
    has_image: impl Fn(u64) -> bool,
    mut emit_text: impl FnMut(&TextItem, &str, &mut Vec<InstanceData>),
) {
    build_instances_with_text_opts(
        insts,
        cmds,
        items,
        inr,
        lin,
        viewport,
        target_size,
        has_image,
        true,
        |t, raw, insts, _color_ranges| emit_text(t, raw, insts),
    );
}

#[allow(clippy::too_many_arguments)]
fn build_instances_with_text_opts(
    insts: &mut Vec<InstanceData>,
    cmds: &mut Vec<DrawCmd>,
    items: &[DisplayItem],
    inr: &Interner,
    lin: bool,
    viewport: Size,
    target_size: [u32; 2],
    has_image: impl Fn(u64) -> bool,
    apply_emphasis: bool,
    mut emit_text: impl FnMut(&TextItem, &str, &mut Vec<InstanceData>, &mut Vec<(usize, usize)>),
) {
    cmds.clear();
    let full_scissor = [0, 0, target_size[0], target_size[1]];
    let mut clip_stack: Vec<[u32; 4]> = Vec::new();
    let mut cur_scissor = full_scissor;
    let mut span_start = insts.len() as u32;
    let mut color_ranges: Vec<(usize, usize)> = Vec::new();

    let flush_span = |insts: &Vec<InstanceData>,
                      cmds: &mut Vec<DrawCmd>,
                      span_start: &mut u32,
                      scissor: [u32; 4]| {
        let end = insts.len() as u32;
        if end > *span_start && scissor[2] > 0 && scissor[3] > 0 {
            cmds.push(DrawCmd::Instanced {
                start: *span_start,
                end,
                scissor,
            });
        }
        *span_start = end;
    };

    for item in items {
        match item {
            DisplayItem::PushClip { rect, .. } => {
                flush_span(insts, cmds, &mut span_start, cur_scissor);
                clip_stack.push(cur_scissor);
                cur_scissor =
                    intersect_scissor(cur_scissor, rect_to_scissor(*rect, viewport, target_size));
            }
            DisplayItem::PopClip => {
                flush_span(insts, cmds, &mut span_start, cur_scissor);
                cur_scissor = clip_stack.pop().unwrap_or(full_scissor);
            }
            _ if cur_scissor[2] == 0 || cur_scissor[3] == 0 => {}
            DisplayItem::Rect {
                rect,
                color,
                radius,
                border,
            } => {
                if color.a > 0 {
                    push_quad(insts, *rect, [0.0; 2], [0.0; 2], *color, *radius, 0.0, lin);
                }
                if let Some(bc) = border {
                    push_border(insts, *rect, *bc, *radius, 1.0, lin);
                }
            }
            DisplayItem::Border {
                rect,
                color,
                radius,
                width,
            } => {
                push_border(insts, *rect, *color, *radius, *width, lin);
            }
            DisplayItem::Shadow {
                rect,
                radius,
                blur,
                color,
            } => {
                push_shadow(insts, *rect, *radius, *blur, *color, lin);
            }
            DisplayItem::Line { a, b, width, color } => {
                push_line(insts, *a, *b, *width, *color, lin);
            }
            DisplayItem::Text(t) => {
                let first = insts.len();
                color_ranges.clear();
                emit_text(t, inr.resolve(t.text), insts, &mut color_ranges);
                if apply_emphasis && (t.bold || t.italic) {
                    for glyph in &mut insts[first..] {
                        let kind = glyph.radius_kind[1];
                        // Signed kinds distinguish atlas glyphs from placeholders;
                        // the fractional part selects oblique geometry.
                        glyph.radius_kind = [
                            if t.bold {
                                (t.size * 0.04).max(1.0)
                            } else {
                                0.0
                            },
                            if t.italic { kind * 1.25 } else { kind },
                        ];
                    }
                }
                #[cfg(feature = "shaped-text")]
                if !color_ranges.is_empty() {
                    for &(cs, ce) in &color_ranges {
                        let cs = cs as u32;
                        let ce = ce as u32;
                        if cs > span_start {
                            cmds.push(DrawCmd::Instanced {
                                start: span_start,
                                end: cs,
                                scissor: cur_scissor,
                            });
                        }
                        if ce > cs {
                            cmds.push(DrawCmd::ColorGlyph {
                                start: cs,
                                end: ce,
                                scissor: cur_scissor,
                            });
                        }
                        span_start = ce;
                    }
                }
            }
            DisplayItem::Image {
                rect,
                path,
                radius,
                opacity,
            } => {
                let raw_path = inr.resolve(*path);
                let key = image_key(raw_path);
                if has_image(key) {
                    flush_span(insts, cmds, &mut span_start, cur_scissor);
                    let idx = insts.len() as u32;
                    push_quad_rgba(
                        insts,
                        *rect,
                        [0.0, 0.0],
                        [1.0, 1.0],
                        [1.0, 1.0, 1.0, f32::from(*opacity) / 255.0],
                        *radius,
                        0.0,
                    );
                    cmds.push(DrawCmd::Image {
                        key,
                        instance: idx,
                        scissor: cur_scissor,
                    });
                    span_start = insts.len() as u32;
                } else {
                    push_quad(
                        insts,
                        *rect,
                        [0.0; 2],
                        [0.0; 2],
                        image_tint(raw_path).with_alpha(*opacity),
                        *radius,
                        0.0,
                        lin,
                    );
                }
            }
        }
    }
    flush_span(insts, cmds, &mut span_start, cur_scissor);
}

#[allow(clippy::too_many_arguments)]
fn build_instances(
    insts: &mut Vec<InstanceData>,
    cmds: &mut Vec<DrawCmd>,
    items: &[DisplayItem],
    inr: &Interner,
    lin: bool,
    bsize: [u32; 2],
    aligned: bool,
    viewport: Size,
    target_size: [u32; 2],
    has_image: impl Fn(u64) -> bool,
    mut lookup: impl FnMut(char, f32) -> Option<AtlasGlyph>,
) {
    build_instances_with_text(
        insts,
        cmds,
        items,
        inr,
        lin,
        viewport,
        target_size,
        has_image,
        |t, raw, insts| emit_char_text(insts, t, raw, lin, bsize, aligned, &mut lookup),
    );
}

fn size_bytes(s: Size) -> [u8; 8] {
    let ([w0, w1, w2, w3], [h0, h1, h2, h3]) = (s.w.to_le_bytes(), s.h.to_le_bytes());
    [w0, w1, w2, w3, h0, h1, h2, h3]
}

struct SurfaceTarget {
    surface: Surface<'static>,
    config: SurfaceConfiguration,
}

struct TimestampProfiler {
    query_set: wgpu::QuerySet,
    query_buf: Buffer,
    read_buf: Buffer,
}

fn vattr(offset: u64, shader_location: u32, format: wgpu::VertexFormat) -> wgpu::VertexAttribute {
    wgpu::VertexAttribute {
        offset,
        shader_location,
        format,
    }
}
fn bgl(binding: u32, visibility: wgpu::ShaderStages, ty: BindingType) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    }
}

/// Policy describing how a host runner responds to GPU surface/device errors (`P53`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FallbackPolicy {
    /// Retry transient surface errors up to a threshold, then switch to CPU rendering.
    #[default]
    AutoFallbackToCpu,
    /// Keep retrying surface reconfiguration indefinitely.
    Retry,
    /// Surface the error immediately instead of falling back.
    Fail,
}

/// Action recommended by [`decide_gpu_recovery`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryDecision {
    /// Keep using the GPU renderer normally.
    Continue,
    /// Reconfigure the surface and retry the frame.
    Reconfigure,
    /// Switch presentation to the CPU (`softbuffer`) backend.
    FallbackToCpu,
    /// Abort presentation and report the error.
    Abort,
}

/// Decide how to recover from a GPU frame error or device loss (`P53`).
pub const fn decide_gpu_recovery(
    device_lost: bool,
    consecutive_failures: u32,
    policy: FallbackPolicy,
) -> RecoveryDecision {
    if device_lost {
        return match policy {
            FallbackPolicy::AutoFallbackToCpu => RecoveryDecision::FallbackToCpu,
            FallbackPolicy::Retry | FallbackPolicy::Fail => RecoveryDecision::Abort,
        };
    }
    if consecutive_failures == 0 {
        return RecoveryDecision::Continue;
    }
    match policy {
        FallbackPolicy::AutoFallbackToCpu if consecutive_failures >= 3 => {
            RecoveryDecision::FallbackToCpu
        }
        FallbackPolicy::Fail => RecoveryDecision::Abort,
        _ => RecoveryDecision::Reconfigure,
    }
}

/// Intersect two pixel scissor rects `[x, y, w, h]`. Returns `None` if empty.
fn clip_scissor(a: [u32; 4], b: [u32; 4]) -> Option<[u32; 4]> {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = a[0].saturating_add(a[2]).min(b[0].saturating_add(b[2]));
    let y1 = a[1].saturating_add(a[3]).min(b[1].saturating_add(b[3]));
    if x1 > x0 && y1 > y0 {
        Some([x0, y0, x1 - x0, y1 - y0])
    } else {
        None
    }
}

/// Convert a logical damage `Rect` into a clamped pixel scissor `[x, y, w, h]`.
fn damage_to_scissor(r: Rect, target_size: [u32; 2]) -> Option<[u32; 4]> {
    let (x, y, w, h) = r.pixel_bounds(target_size[0], target_size[1])?;
    (w > 0 && h > 0).then_some([x, y, w, h])
}

/// Per-frame GPU upload and atlas metrics recorded by [`WgpuRenderer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuFrameStats {
    /// Total instances built for the frame.
    pub instance_count: usize,
    /// Number of instances written to the GPU buffer this frame.
    pub instances_uploaded: usize,
    /// Bytes written to the GPU instance buffer this frame.
    pub upload_bytes: usize,
    /// Total byte size of the frame's instance array.
    pub total_bytes: usize,
    /// Number of distinct contiguous byte ranges uploaded.
    pub upload_ranges: usize,
}

impl GpuFrameStats {
    /// Fraction of instance bytes saved by range diffing, in `[0.0, 1.0]`.
    pub fn saved_ratio(&self) -> f32 {
        if self.total_bytes == 0 {
            1.0
        } else {
            1.0 - (self.upload_bytes as f32 / self.total_bytes as f32).clamp(0.0, 1.0)
        }
    }
}

/// Find contiguous changed instance ranges (`start..end` in instance indices),
/// coalescing runs separated by at most `gap_tolerance` unchanged instances to
/// avoid tiny back-to-back queue uploads.
fn diff_instance_ranges<const STRIDE: usize>(
    prev: &[[u8; STRIDE]],
    cur: &[[u8; STRIDE]],
    gap_tolerance: usize,
) -> Vec<std::ops::Range<usize>> {
    debug_assert_eq!(prev.len(), cur.len());
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut i = 0;
    while i < cur.len() {
        if prev[i] != cur[i] {
            let start = i;
            i += 1;
            while i < cur.len() && prev[i] != cur[i] {
                i += 1;
            }
            if let Some(last) = ranges.last_mut() {
                if start.saturating_sub(last.end) <= gap_tolerance {
                    last.end = i;
                    continue;
                }
            }
            ranges.push(start..i);
        } else {
            i += 1;
        }
    }
    ranges
}

/// wgpu renderer for the batched scene: rounded rectangles as instanced quads, text from a glyph atlas. Draws to a window surface or an offscreen texture.
pub struct WgpuRenderer {
    device: Device,
    queue: Queue,
    device_lost: Arc<AtomicBool>,
    pipeline: wgpu::RenderPipeline,
    img_pipeline: wgpu::RenderPipeline,
    bind_group: BindGroup,
    uniform: Buffer,
    quad_buf: Buffer,
    vbuf: Option<Buffer>,
    vbuf_cap: u64,
    instances: Vec<InstanceData>,
    draw_cmds: Vec<DrawCmd>,
    prev_instance_bytes: Vec<u8>,
    last_frame_stats: GpuFrameStats,
    surface: Option<SurfaceTarget>,
    offscreen: Option<(Texture, TextureView)>,
    viewport: Size,
    target_size: [u32; 2],
    clear_color: Color,
    /// Name of the GPU adapter in use.
    pub adapter_name: String,
    linearize: bool,
    /// Frames submitted so far.
    pub frames_presented: u64,
    /// The last frame was dropped to reconfigure the surface.
    pub(crate) surface_lost: bool,
    /// Count of surface reconfigurations triggered by lost/outdated/suboptimal frames.
    pub surface_reconfigures: u64,
    profiler: Option<TimestampProfiler>,
    last_gpu_us: Option<f64>,
    bind_layout: BindGroupLayout,
    sampler: wgpu::Sampler,
    shaped: Option<FastMap<char, AtlasGlyph>>,
    atlas_size: [u32; 2],
    image_textures: FastMap<u64, GpuImage>,
    #[cfg(feature = "shaped-text")]
    dynamic: Option<glyph_atlas::DynamicAtlas>,
}

impl WgpuRenderer {
    fn make_bind_group(
        dev: &Device,
        layout: &BindGroupLayout,
        uniform: &Buffer,
        atlas: &Texture,
        sampler: &wgpu::Sampler,
    ) -> BindGroup {
        let view = tex_view(atlas);
        dev.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("irui-bg"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    fn finish(
        device: Device,
        queue: Queue,
        format: TextureFormat,
        viewport: Size,
        adapter_name: String,
    ) -> Self {
        let atlas = create_mask_texture(&device, [ATLAS_W, ATLAS_H]);
        upload_mask(
            &queue,
            &atlas,
            [0, 0],
            [ATLAS_W, ATLAS_H],
            ATLAS_W,
            &bitmap_mask(ATLAS_W, ATLAS_H),
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = buf(
            &device,
            "irui-uniforms",
            8,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        );
        queue.write_buffer(&uniform, 0, &size_bytes(viewport));
        let quad_buf = buf(
            &device,
            "irui-quad",
            48,
            BufferUsages::VERTEX | BufferUsages::COPY_DST,
        );
        let qbytes: Vec<u8> = QUAD_CORNERS
            .into_iter()
            .flat_map(|c| [c[0].to_le_bytes(), c[1].to_le_bytes()].concat())
            .collect();
        queue.write_buffer(&quad_buf, 0, &qbytes);
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("irui-bgl"),
            entries: &[
                bgl(
                    0,
                    wgpu::ShaderStages::VERTEX,
                    BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                bgl(
                    1,
                    wgpu::ShaderStages::FRAGMENT,
                    BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                bgl(
                    2,
                    wgpu::ShaderStages::FRAGMENT,
                    BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
        });
        let bind_group = Self::make_bind_group(&device, &bind_layout, &uniform, &atlas, &sampler);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("irui-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("irui-layout"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        use wgpu::VertexFormat::{Float32x2, Float32x4};
        let vbs = [
            Some(wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[vattr(0, 0, Float32x2)],
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: InstanceData::STRIDE as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &[
                    vattr(0, 1, Float32x4),
                    vattr(16, 2, Float32x4),
                    vattr(32, 3, Float32x4),
                    vattr(48, 4, Float32x2),
                ],
            }),
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("irui-pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &vbs,
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let img_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("irui-img-pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &vbs,
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_img"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            device,
            queue,
            device_lost: Arc::new(AtomicBool::new(false)),
            pipeline,
            img_pipeline,
            bind_group,
            uniform,
            quad_buf,
            vbuf: None,
            vbuf_cap: 0,
            instances: Vec::new(),
            draw_cmds: Vec::new(),
            prev_instance_bytes: Vec::new(),
            last_frame_stats: GpuFrameStats::default(),
            surface: None,
            offscreen: None,
            viewport,
            target_size: [viewport.w.max(1.0) as u32, viewport.h.max(1.0) as u32],
            clear_color: DEFAULT_CLEAR,
            adapter_name,
            linearize: format.has_srgb_suffix(),
            frames_presented: 0,
            surface_lost: false,
            surface_reconfigures: 0,
            profiler: None,
            last_gpu_us: None,
            bind_layout,
            sampler,
            shaped: None,
            atlas_size: [ATLAS_W, ATLAS_H],
            image_textures: FastMap::default(),
            #[cfg(feature = "shaped-text")]
            dynamic: None,
        }
    }

    /// Rasterize visible characters on demand at their draw size, keeping a
    /// bounded coverage atlas. Missing glyphs, oversized masks, and glyphs
    /// that don't fit in a single frame use the built-in fallback.
    /// Share the app's text system to match its per-character font metrics.
    #[cfg(feature = "shaped-text")]
    pub fn set_dynamic_text_system(&mut self, sys: std::rc::Rc<dyn TextSystem>) {
        let atlas = glyph_atlas::DynamicAtlas::new(&self.device, &self.queue, sys);
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        self.bind_group = Self::make_bind_group(
            &self.device,
            &self.bind_layout,
            &self.uniform,
            &atlas.texture,
            &sampler,
        );
        self.shaped = None;
        self.dynamic = Some(atlas);
    }

    /// Replace the bitmap atlas with glyphs rasterized by a shaping backend
    /// (ASCII printable, 32px raster scaled per draw). Returns glyphs installed.
    pub fn set_text_system(&mut self, sys: &dyn TextSystem) -> usize {
        const CELL: [u32; 2] = [40, 48];
        const COLS: u32 = 16;
        const SZ: [u32; 2] = [COLS * CELL[0], ATLAS_H + 7 * CELL[1]];
        let (mut data, mut map) = (bitmap_mask(SZ[0], SZ[1]), FastMap::default());
        for (i, ch) in (' '..='~').enumerate() {
            let Some(g) = sys.glyph(ch, 32.0) else {
                continue;
            };
            let (ox, oy) = (
                g.left.max(0) as u32,
                36i32.saturating_sub(g.top).max(0) as u32,
            );
            if ox.saturating_add(g.width) > CELL[0]
                || oy.saturating_add(g.height) > CELL[1]
                || !valid_mask(&g)
            {
                continue;
            }
            let (x, y) = (
                i as u32 % COLS * CELL[0] + ox,
                ATLAS_H + i as u32 / COLS * CELL[1] + oy,
            );
            write_mask(&mut data, SZ[0], x, y, &g);
            map.insert(ch, glyph_placement(SZ, x, y, &g));
        }
        let tex = create_mask_texture(&self.device, SZ);
        upload_mask(&self.queue, &tex, [0, 0], SZ, SZ[0], &data);
        self.bind_group = Self::make_bind_group(
            &self.device,
            &self.bind_layout,
            &self.uniform,
            &tex,
            &self.sampler,
        );
        self.atlas_size = SZ;
        let count = map.len();
        self.shaped = Some(map);
        #[cfg(feature = "shaped-text")]
        {
            self.dynamic = None;
        }
        count
    }

    /// Checks whether the offscreen adapter can open a device, without
    /// creating a renderer, pipeline, or textures.
    pub fn probe_offscreen_device() -> Result<(), GpuError> {
        request_offscreen("irui-gpu-probe", true).map(|_| ())
    }

    /// Offscreen renderer (no surface): draws into a texture you can read back.
    pub fn new_offscreen(w: u32, h: u32) -> Result<Self, GpuError> {
        let (dev, q, name) = request_offscreen("irui-gpu", true)?;
        let fmt = TextureFormat::Rgba8UnormSrgb;
        let mut r = Self::finish(dev.clone(), q, fmt, Size::new(w as f32, h as f32), name);
        let tex = tex2d(
            &dev,
            Some("irui-offscreen"),
            [w, h],
            fmt,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        );
        let view = tex_view(&tex);
        r.offscreen = Some((tex, view));
        Ok(r)
    }

    /// Surface renderer for a winit window using typed [`SurfaceOptions`].
    pub fn for_surface_with_options(
        inst: &wgpu::Instance,
        surface: Surface<'static>,
        w: u32,
        h: u32,
        options: SurfaceOptions,
    ) -> Result<Self, GpuError> {
        let (dev, q, cfg, name, lost) =
            request_surface_with_options(inst, &surface, "irui-gpu", true, w, h, options, |fs| {
                fs.iter()
                    .copied()
                    .find(|f| {
                        matches!(
                            f,
                            TextureFormat::Bgra8UnormSrgb | TextureFormat::Rgba8UnormSrgb
                        )
                    })
                    .or_else(|| fs.first().copied())
            })?;
        let mut r = Self::finish(dev, q, cfg.format, Size::new(w as f32, h as f32), name);
        r.device_lost = lost;
        r.surface = Some(SurfaceTarget {
            surface,
            config: cfg,
        });
        Ok(r)
    }

    /// Surface renderer for a winit window.
    /// Set `IRUI_PRESENT_MODE=mailbox` before creation to prefer the newest
    /// pending frame. Defaults to FIFO and uses FIFO if Mailbox is unavailable.
    /// Prefer [`Self::for_surface_with_options`] for typed configuration.
    pub fn for_surface(
        inst: &wgpu::Instance,
        surface: Surface<'static>,
        w: u32,
        h: u32,
    ) -> Result<Self, GpuError> {
        let pref = std::env::var("IRUI_PRESENT_MODE")
            .map(|s| PresentPreference::from_env_str(&s))
            .unwrap_or_default();
        Self::for_surface_with_options(
            inst,
            surface,
            w,
            h,
            SurfaceOptions {
                present_mode: pref,
                ..SurfaceOptions::default()
            },
        )
    }

    /// Active wgpu present mode for a windowed renderer, or `None` when offscreen.
    pub fn present_mode(&self) -> Option<wgpu::PresentMode> {
        self.surface.as_ref().map(|s| s.config.present_mode)
    }

    /// Wake a sleeping host when its device reports loss. Also retains the
    /// loss flag used by `is_device_lost` and the recovery policy.
    pub fn set_device_lost_waker(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        let lost = self.device_lost.clone();
        self.device
            .set_device_lost_callback(move |_reason, _message| {
                lost.store(true, Ordering::Release);
                wake();
            });
    }

    /// Returns `true` if the underlying GPU device has reported loss.
    pub fn is_device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Acquire)
    }

    /// Instance upload metrics from the most recent frame.
    pub fn last_frame_stats(&self) -> GpuFrameStats {
        self.last_frame_stats
    }

    /// Snapshot of the dynamic glyph atlas usage and eviction count, if active.
    #[cfg(feature = "shaped-text")]
    pub fn atlas_stats(&self) -> Option<AtlasStats> {
        self.dynamic.as_ref().map(glyph_atlas::DynamicAtlas::stats)
    }

    /// Shared wgpu 31 device.
    pub fn device(&self) -> &Device {
        &self.device
    }
    /// Shared wgpu queue (pair with `device()`).
    pub fn queue(&self) -> &Queue {
        &self.queue
    }
    /// GPU time of the last frame in microseconds, where the adapter supports timestamp queries.
    pub fn last_gpu_us(&self) -> Option<f64> {
        self.last_gpu_us
    }

    /// Sets the clear color used at the start of every render pass.
    pub fn set_clear_color(&mut self, color: Color) {
        self.clear_color = color;
    }

    /// Upload an RGBA8 image under `path` so `DisplayItem::Image` renders its
    /// pixels on the GPU.
    pub fn register_image(&mut self, path: &str, image: &ImageData) {
        self.upload_image_key(image_key(path), image, ImageOrigin::Registered);
    }

    /// Upload new or replaced images from an [`ImageStore`] to GPU textures,
    /// and free the textures of images it no longer holds. Images given to
    /// [`register_image`](Self::register_image) stay.
    pub fn sync_images(&mut self, images: &ImageStore) {
        let mut restore = Vec::new();
        self.image_textures.retain(|&key, image| {
            if let ImageOrigin::Store { registered } = &mut image.origin {
                if !images.contains_key(&key) {
                    if let Some(source) = registered.take() {
                        restore.push((key, source));
                    }
                    return false;
                }
            }
            true
        });
        for (key, img) in restore {
            self.upload_image_key(key, &img, ImageOrigin::Registered);
        }
        for (&key, img) in images {
            if let Some(texture) = self.image_textures.get_mut(&key) {
                if texture.source.shares_pixels(img) {
                    if matches!(texture.origin, ImageOrigin::Registered) {
                        texture.origin = ImageOrigin::Store {
                            registered: Some(texture.source.clone()),
                        };
                    }
                    continue;
                }
            }
            let registered =
                self.image_textures
                    .remove(&key)
                    .and_then(|texture| match texture.origin {
                        ImageOrigin::Registered => Some(texture.source),
                        ImageOrigin::Store { registered } => registered,
                    });
            self.upload_image_key(key, img, ImageOrigin::Store { registered });
        }
    }

    fn upload_image_key(&mut self, key: u64, img: &ImageData, origin: ImageOrigin) {
        let (width, height) = (img.width(), img.height());
        let limit = self.device.limits().max_texture_dimension_2d;
        if width > limit || height > limit {
            eprintln!("irui: image {width}x{height} exceeds the GPU's {limit}px texture limit");
            self.image_textures.insert(
                key,
                GpuImage {
                    source: img.clone(),
                    bind_group: None,
                    origin,
                },
            );
            return;
        }
        let fmt = if self.linearize {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba8Unorm
        };
        let texture = tex2d(
            &self.device,
            Some("irui-image"),
            [width, height],
            fmt,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        );
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            img.rgba(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let bind_group = Self::make_bind_group(
            &self.device,
            &self.bind_layout,
            &self.uniform,
            &texture,
            &self.sampler,
        );
        self.image_textures.insert(
            key,
            GpuImage {
                source: img.clone(),
                bind_group: Some(bind_group),
                origin,
            },
        );
    }

    /// Sets the logical viewport size, reconfiguring the surface if its dimensions changed.
    pub fn resize(&mut self, size: Size) {
        self.viewport = size;
        self.queue.write_buffer(&self.uniform, 0, &size_bytes(size));
        if let Some(st) = &mut self.surface {
            let (w, h) = (size.w.max(1.0) as u32, size.h.max(1.0) as u32);
            self.target_size = [w, h];
            if (st.config.width, st.config.height) != (w, h) {
                (st.config.width, st.config.height) = (w, h);
                st.surface.configure(&self.device, &st.config);
            }
        }
    }

    fn ensure_vbuf(&mut self, bytes: u64) -> bool {
        if self.vbuf.is_none() || bytes > self.vbuf_cap {
            let cap = bytes.max(64 * 1024).next_power_of_two();
            self.vbuf = Some(buf(
                &self.device,
                "irui-verts",
                cap,
                BufferUsages::VERTEX | BufferUsages::COPY_DST,
            ));
            self.vbuf_cap = cap;
            return true;
        }
        false
    }

    fn glyph_instances(&mut self, items: &[DisplayItem], inr: &Interner) {
        self.instances.clear();
        self.instances.reserve(items.len());
        let has_image = |k: u64| {
            self.image_textures
                .get(&k)
                .is_some_and(|image| image.bind_group.is_some())
        };
        #[cfg(feature = "shaped-text")]
        if let Some(atlas) = &mut self.dynamic {
            atlas.build(
                &self.device,
                &self.queue,
                &self.bind_layout,
                &self.uniform,
                &self.sampler,
                &mut self.instances,
                &mut self.draw_cmds,
                items,
                inr,
                self.linearize,
                self.viewport,
                self.target_size,
                has_image,
            );
            if atlas.take_needs_rebind() {
                self.bind_group = Self::make_bind_group(
                    &self.device,
                    &self.bind_layout,
                    &self.uniform,
                    &atlas.texture,
                    &self.sampler,
                );
            }
            return;
        }
        build_instances(
            &mut self.instances,
            &mut self.draw_cmds,
            items,
            inr,
            self.linearize,
            self.atlas_size,
            false,
            self.viewport,
            self.target_size,
            has_image,
            |ch, sz| {
                let mut g = *self.shaped.as_ref()?.get(&ch)?;
                let s = sz / 32.0;
                (g.left, g.top, g.w, g.h, g.advance) =
                    (g.left * s, g.top * s, g.w * s, g.h * s, g.advance * s);
                Some(g)
            },
        );
    }

    fn draw_into(&mut self, view: &TextureView) {
        #[cfg(feature = "shaped-text")]
        if let Some(atlas) = &mut self.dynamic {
            atlas.upload(&self.queue);
        }
        if !self.instances.is_empty() {
            const STRIDE: usize = InstanceData::STRIDE;
            const GAP_TOLERANCE: usize = 8;
            let reallocated = self.ensure_vbuf((self.instances.len() * STRIDE) as u64);
            let bytes = InstanceData::upload_bytes(&self.instances);
            let vbuf = self.vbuf.as_ref().unwrap();
            let mut uploaded = 0usize;
            let mut upload_ranges = 0usize;
            if reallocated || self.prev_instance_bytes.len() != bytes.len() {
                self.queue.write_buffer(vbuf, 0, &bytes);
                uploaded = bytes.len();
                upload_ranges = 1;
                self.prev_instance_bytes.clear();
                self.prev_instance_bytes.extend_from_slice(&bytes);
            } else {
                let (cur, _) = bytes.as_chunks::<STRIDE>();
                let (prev, _) = self.prev_instance_bytes.as_chunks::<STRIDE>();
                for range in diff_instance_ranges(prev, cur, GAP_TOLERANCE) {
                    let start = range.start * STRIDE;
                    let end = range.end * STRIDE;
                    self.queue
                        .write_buffer(vbuf, start as u64, &bytes[start..end]);
                    self.prev_instance_bytes[start..end].copy_from_slice(&bytes[start..end]);
                    uploaded += end - start;
                    upload_ranges += 1;
                }
            }
            self.last_frame_stats = GpuFrameStats {
                instance_count: self.instances.len(),
                instances_uploaded: uploaded / STRIDE,
                upload_bytes: uploaded,
                total_bytes: bytes.len(),
                upload_ranges,
            };
        } else {
            self.prev_instance_bytes.clear();
            self.last_frame_stats = GpuFrameStats::default();
        }
        let [r, g, b, _] = c4_lin(self.clear_color, self.linearize);
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("irui-enc"),
            });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("irui-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: r as f64,
                            g: g as f64,
                            b: b as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: self
                    .profiler
                    .as_ref()
                    .map(|p| wgpu::RenderPassTimestampWrites {
                        query_set: &p.query_set,
                        beginning_of_pass_write_index: Some(0),
                        end_of_pass_write_index: Some(1),
                    }),
                multiview_mask: None,
                occlusion_query_set: None,
            });
            if !self.draw_cmds.is_empty() {
                let vbuf = self.vbuf.as_ref().unwrap();
                pass.set_vertex_buffer(0, self.quad_buf.slice(..));
                pass.set_vertex_buffer(1, vbuf.slice(..));
                let mut active_main = false;
                let mut active_scissor: Option<[u32; 4]> = None;
                for &cmd in &self.draw_cmds {
                    match cmd {
                        DrawCmd::Instanced {
                            start,
                            end,
                            scissor,
                        } => {
                            if !active_main {
                                pass.set_pipeline(&self.pipeline);
                                pass.set_bind_group(0, &self.bind_group, &[]);
                                active_main = true;
                            }
                            if active_scissor != Some(scissor) {
                                pass.set_scissor_rect(
                                    scissor[0], scissor[1], scissor[2], scissor[3],
                                );
                                active_scissor = Some(scissor);
                            }
                            pass.draw(0..6, start..end);
                        }
                        DrawCmd::Image {
                            key,
                            instance,
                            scissor,
                        } => {
                            if let Some(bind_group) = self
                                .image_textures
                                .get(&key)
                                .and_then(|image| image.bind_group.as_ref())
                            {
                                pass.set_pipeline(&self.img_pipeline);
                                pass.set_bind_group(0, bind_group, &[]);
                                active_main = false;
                                if active_scissor != Some(scissor) {
                                    pass.set_scissor_rect(
                                        scissor[0], scissor[1], scissor[2], scissor[3],
                                    );
                                    active_scissor = Some(scissor);
                                }
                                pass.draw(0..6, instance..instance + 1);
                            }
                        }
                        #[cfg(feature = "shaped-text")]
                        DrawCmd::ColorGlyph {
                            start,
                            end,
                            scissor,
                        } => {
                            if let Some(ca) = self.dynamic.as_ref().and_then(|a| a.color.as_ref()) {
                                pass.set_pipeline(&self.img_pipeline);
                                pass.set_bind_group(0, &ca.bind_group, &[]);
                                active_main = false;
                                if active_scissor != Some(scissor) {
                                    pass.set_scissor_rect(
                                        scissor[0], scissor[1], scissor[2], scissor[3],
                                    );
                                    active_scissor = Some(scissor);
                                }
                                pass.draw(0..6, start..end);
                            }
                        }
                    }
                }
            }
        }
        if let Some(p) = &self.profiler {
            enc.resolve_query_set(&p.query_set, 0..2, &p.query_buf, 0);
            enc.copy_buffer_to_buffer(&p.query_buf, 0, &p.read_buf, 0, 16);
        }
        self.queue.submit(Some(enc.finish()));
        self.frames_presented += 1;
        if self.profiler.is_some() {
            self.read_timestamps();
        }
    }

    /// Enable GPU timestamp profiling for subsequent draws (requires
    /// `TIMESTAMP_QUERY` support, probed at device creation). The next
    /// draw's GPU time (µs) is available via `last_gpu_us` after it completes.
    pub fn enable_profiling(&mut self) -> bool {
        if !self
            .device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            return false;
        }
        self.profiler.get_or_insert_with(|| TimestampProfiler {
            query_set: self.device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("irui-ts"),
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            }),
            query_buf: buf(
                &self.device,
                "irui-ts-resolve",
                16,
                BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
            ),
            read_buf: buf(
                &self.device,
                "irui-ts-readback",
                16,
                BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            ),
        });
        true
    }

    fn read_timestamps(&mut self) {
        let Some(p) = &self.profiler else { return };
        let period = self.queue.get_timestamp_period() as f64;
        if let Ok(Some(us)) = map_read(&self.device, &p.read_buf, 5, |m| {
            (m.len() >= 16).then(|| {
                let t0 = u64::from_le_bytes(m[0..8].try_into().unwrap());
                let t1 = u64::from_le_bytes(m[8..16].try_into().unwrap());
                t1.wrapping_sub(t0) as f64 * period / 1000.0
            })
        }) {
            self.last_gpu_us = Some(us);
        }
    }

    /// Render only the damaged pixel regions into the retained offscreen target (`P50`).
    ///
    /// Uses `LoadOp::Load` and hardware scissor rects clipped to each damage
    /// rectangle, clearing each damaged region to `clear_color` before drawing
    /// intersecting commands so untouched pixels are preserved on the GPU.
    /// Returns `Ok(true)` if any damaged region was rendered, or `Ok(false)` if
    /// `damage` contained no non-empty on-screen rects.
    pub fn draw_offscreen_damage(
        &mut self,
        items: &[DisplayItem],
        inr: &Interner,
        damage: &[Rect],
    ) -> Result<bool, GpuError> {
        let Some((_, view)) = self.offscreen.as_ref().map(|(t, v)| (t, v.clone())) else {
            return Err(GpuError::NotOffscreen);
        };
        let scissors: Vec<[u32; 4]> = damage
            .iter()
            .filter_map(|&r| damage_to_scissor(r, self.target_size))
            .collect();
        if scissors.is_empty() {
            return Ok(false);
        }
        // Build scene with one background-clear quad prepended per damage rect.
        let mut expanded = Vec::with_capacity(scissors.len() + items.len());
        for s in &scissors {
            expanded.push(DisplayItem::Rect {
                rect: Rect::new(s[0] as f32, s[1] as f32, s[2] as f32, s[3] as f32),
                color: self.clear_color,
                radius: 0.0,
                border: None,
            });
        }
        expanded.extend_from_slice(items);
        self.glyph_instances(&expanded, inr);

        #[cfg(feature = "shaped-text")]
        if let Some(atlas) = &mut self.dynamic {
            atlas.upload(&self.queue);
        }
        if !self.instances.is_empty() {
            const STRIDE: usize = InstanceData::STRIDE;
            self.ensure_vbuf((self.instances.len() * STRIDE) as u64);
            let bytes = InstanceData::upload_bytes(&self.instances);
            let vbuf = self.vbuf.as_ref().unwrap();
            self.queue.write_buffer(vbuf, 0, &bytes);
            self.prev_instance_bytes.clear();
            self.prev_instance_bytes.extend_from_slice(&bytes);
        }

        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("irui-damage-enc"),
            });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("irui-damage-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                multiview_mask: None,
                occlusion_query_set: None,
            });
            if !self.draw_cmds.is_empty() {
                let vbuf = self.vbuf.as_ref().unwrap();
                pass.set_vertex_buffer(0, self.quad_buf.slice(..));
                pass.set_vertex_buffer(1, vbuf.slice(..));
                let mut active_main = false;
                for &dmg in &scissors {
                    for &cmd in &self.draw_cmds {
                        match cmd {
                            DrawCmd::Instanced {
                                start,
                                end,
                                scissor,
                            } => {
                                let Some(clipped) = clip_scissor(scissor, dmg) else {
                                    continue;
                                };
                                if !active_main {
                                    pass.set_pipeline(&self.pipeline);
                                    pass.set_bind_group(0, &self.bind_group, &[]);
                                    active_main = true;
                                }
                                pass.set_scissor_rect(
                                    clipped[0], clipped[1], clipped[2], clipped[3],
                                );
                                pass.draw(0..6, start..end);
                            }
                            DrawCmd::Image {
                                key,
                                instance,
                                scissor,
                            } => {
                                let Some(clipped) = clip_scissor(scissor, dmg) else {
                                    continue;
                                };
                                if let Some(bind_group) = self
                                    .image_textures
                                    .get(&key)
                                    .and_then(|image| image.bind_group.as_ref())
                                {
                                    pass.set_pipeline(&self.img_pipeline);
                                    pass.set_bind_group(0, bind_group, &[]);
                                    active_main = false;
                                    pass.set_scissor_rect(
                                        clipped[0], clipped[1], clipped[2], clipped[3],
                                    );
                                    pass.draw(0..6, instance..instance + 1);
                                }
                            }
                            #[cfg(feature = "shaped-text")]
                            DrawCmd::ColorGlyph {
                                start,
                                end,
                                scissor,
                            } => {
                                let Some(clipped) = clip_scissor(scissor, dmg) else {
                                    continue;
                                };
                                if let Some(ca) =
                                    self.dynamic.as_ref().and_then(|a| a.color.as_ref())
                                {
                                    pass.set_pipeline(&self.img_pipeline);
                                    pass.set_bind_group(0, &ca.bind_group, &[]);
                                    active_main = false;
                                    pass.set_scissor_rect(
                                        clipped[0], clipped[1], clipped[2], clipped[3],
                                    );
                                    pass.draw(0..6, start..end);
                                }
                            }
                        }
                    }
                }
            }
        }
        self.queue.submit(Some(enc.finish()));
        self.frames_presented += 1;
        Ok(true)
    }

    /// Read back the offscreen target as RGBA8 rows (tightly packed).
    pub fn read_offscreen(&self) -> Result<(u32, u32, Vec<u8>), GpuError> {
        let (tex, _) = self.offscreen.as_ref().ok_or(GpuError::NotOffscreen)?;
        let (w, h) = (tex.width(), tex.height());
        Ok((
            w,
            h,
            rgba8(
                &self.device,
                &self.queue,
                tex,
                (w, h),
                "irui-readback",
                "irui-copy",
            )?,
        ))
    }
}

impl GpuDevice for WgpuRenderer {
    fn set_clear(&mut self, color: Color) {
        self.set_clear_color(color);
    }
    fn sync_images(&mut self, images: &ImageStore) {
        WgpuRenderer::sync_images(self, images);
    }
    fn draw(&mut self, _: &[Batch], items: &[DisplayItem], inr: &Interner) {
        self.glyph_instances(items, inr);
        if let Some((_, view)) = &self.offscreen {
            let view = view.clone();
            self.draw_into(&view);
            return;
        }
        let Some(st) = self.surface.take() else {
            return;
        };
        let outcome = present_surface_checked(
            &st.surface,
            &self.device.clone(),
            &self.queue.clone(),
            Some(&st.config),
            |v| self.draw_into(v),
        );
        self.surface_lost = matches!(outcome, PresentOutcome::Reconfigured);
        if matches!(
            outcome,
            PresentOutcome::Reconfigured | PresentOutcome::PresentedAndReconfigured
        ) {
            self.surface_reconfigures += 1;
        }
        self.surface = Some(st);
    }
}

irui_core::impl_gpu_backend!(WgpuRenderer, GpuError, irui_frontends::ui::FrameInput);

#[cfg(test)]
pub(crate) fn test_offscreen(w: u32, h: u32) -> Option<WgpuRenderer> {
    match WgpuRenderer::new_offscreen(w, h) {
        Ok(g) => Some(g),
        Err(e) if std::env::var_os("IRUI_REQUIRE_GPU").is_none() => {
            eprintln!("Skipping GPU test: {e}");
            None
        }
        Err(e) => panic!("GPU test requires an adapter: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_upload_preserves_little_endian_float_bits() {
        let instance = InstanceData {
            rect: [-0.0, 1.0, 2.0, 3.0],
            color: [4.0, 5.0, 6.0, 7.0],
            uv_rect: [8.0, 9.0, 10.0, 11.0],
            radius_kind: [12.0, f32::from_bits(0x7fc0_1234)],
        };
        let instances = [instance; 2];
        let bytes = InstanceData::upload_bytes(&instances);
        let expected: Vec<_> = instance
            .rect
            .into_iter()
            .chain(instance.color)
            .chain(instance.uv_rect)
            .chain(instance.radius_kind)
            .flat_map(f32::to_le_bytes)
            .collect();
        assert_eq!(*bytes, expected.repeat(2));
        if cfg!(target_endian = "little") {
            assert_eq!(bytes.as_ptr(), instances.as_ptr().cast());
        }
    }

    #[test]
    fn gpu_recovery_policy_decisions() {
        assert_eq!(
            decide_gpu_recovery(false, 0, FallbackPolicy::AutoFallbackToCpu),
            RecoveryDecision::Continue
        );
        assert_eq!(
            decide_gpu_recovery(false, 1, FallbackPolicy::AutoFallbackToCpu),
            RecoveryDecision::Reconfigure
        );
        assert_eq!(
            decide_gpu_recovery(false, 3, FallbackPolicy::AutoFallbackToCpu),
            RecoveryDecision::FallbackToCpu
        );
        assert_eq!(
            decide_gpu_recovery(true, 0, FallbackPolicy::AutoFallbackToCpu),
            RecoveryDecision::FallbackToCpu
        );
        assert_eq!(
            decide_gpu_recovery(true, 0, FallbackPolicy::Fail),
            RecoveryDecision::Abort
        );
        assert_eq!(
            decide_gpu_recovery(false, 5, FallbackPolicy::Retry),
            RecoveryDecision::Reconfigure
        );
    }

    #[cfg(feature = "shaped-text")]
    #[test]
    fn bold_covers_the_gap_between_narrow_glyph_samples() {
        struct Narrow;
        impl TextSystem for Narrow {
            fn measure(&self, _: &str, _: f32) -> Size {
                Size::new(3.0, 50.0)
            }
            fn glyph(&self, _: char, _: f32) -> Option<GlyphImage> {
                Some(GlyphImage {
                    width: 1,
                    height: 5,
                    left: 0,
                    top: 45,
                    advance: 3.0,
                    alpha: vec![255; 5],
                })
            }
        }
        let Some(mut gpu) = test_offscreen(32, 32) else {
            return;
        };
        gpu.set_clear_color(Color::BLACK);
        gpu.set_dynamic_text_system(std::rc::Rc::new(Narrow));
        let mut inr = Interner::new();
        let t = TextItem {
            origin: Point::new(4.0, 4.0),
            text: inr.get_or_intern("I"),
            size: 50.0,
            color: Color::WHITE.with_alpha(128),
            bold: true,
            italic: false,
        };
        gpu.draw(&[], &[DisplayItem::Text(t)], &inr);
        let rgba = gpu.read_offscreen().unwrap().2;
        let red = |x: usize| rgba[(5 * 32 + x) * 4];
        assert!(red(4) > 0);
        assert_eq!(red(5), red(4));
        assert_eq!(red(6), red(4));
        assert_eq!(red(7), 0);
    }

    #[test]
    fn bold_glyph_does_not_blend_text_opacity_twice() {
        let Some(mut gpu) = test_offscreen(64, 64) else {
            return;
        };
        gpu.set_clear_color(Color::BLACK);
        let mut inr = Interner::new();
        let mut t = TextItem {
            origin: Point::new(4.0, 4.0),
            text: inr.get_or_intern("T"),
            size: 36.0,
            color: Color::WHITE.with_alpha(128),
            bold: false,
            italic: false,
        };
        let mut render = |text| {
            gpu.draw(&[], &[DisplayItem::Text(text)], &inr);
            gpu.read_offscreen().unwrap().2
        };
        let plain = render(t);
        t.bold = true;
        let bold = render(t);
        let max_red = |rgba: &[u8]| rgba.as_chunks::<4>().0.iter().map(|p| p[0]).max().unwrap();
        assert_eq!(max_red(&bold), max_red(&plain));
        // A pixel in the top bar, just past the original quad's right edge.
        let overhang = (6 * 64 + 23) * 4;
        assert_eq!(plain[overhang], 0);
        assert!(bold[overhang] > 0);
    }

    #[test]
    fn offscreen_damage_scissor_matches_full_redraw() {
        let Some(mut gpu) = test_offscreen(64, 48) else {
            return;
        };
        let mut ref_gpu = test_offscreen(64, 48).unwrap();
        let bg = Color::rgb(20, 22, 28);
        gpu.set_clear_color(bg);
        ref_gpu.set_clear_color(bg);
        let inr = Interner::new();

        let initial = [
            DisplayItem::Rect {
                rect: Rect::new(4.0, 4.0, 20.0, 16.0),
                color: Color::rgb(200, 50, 50),
                radius: 0.0,
                border: None,
            },
            DisplayItem::Rect {
                rect: Rect::new(36.0, 20.0, 20.0, 16.0),
                color: Color::rgb(50, 180, 90),
                radius: 0.0,
                border: None,
            },
        ];
        gpu.draw(&[], &initial, &inr);

        let updated = [
            initial[0].clone(),
            DisplayItem::Rect {
                rect: Rect::new(36.0, 20.0, 20.0, 16.0),
                color: Color::rgb(40, 120, 250),
                radius: 0.0,
                border: None,
            },
        ];
        assert!(gpu
            .draw_offscreen_damage(&updated, &inr, &[Rect::new(36.0, 20.0, 20.0, 16.0)])
            .unwrap());
        ref_gpu.draw(&[], &updated, &inr);

        let got = gpu.read_offscreen().unwrap().2;
        let expected = ref_gpu.read_offscreen().unwrap().2;
        assert_eq!(got, expected);

        assert!(!gpu
            .draw_offscreen_damage(&updated, &inr, &[Rect::new(200.0, 200.0, 10.0, 10.0)])
            .unwrap());
    }

    #[test]
    fn diff_instance_ranges_coalesces_nearby_and_splits_distant() {
        let a = [[0u8; 4]; 20];
        let mut b = a;
        assert!(diff_instance_ranges(&a, &b, 2).is_empty());

        b[1] = [1; 4];
        assert_eq!(diff_instance_ranges(&a, &b, 2), vec![1..2]);

        // Gap of 2 (indices 2, 3) is within tolerance 2 -> coalesced.
        b[4] = [2; 4];
        assert_eq!(diff_instance_ranges(&a, &b, 2), vec![1..5]);

        // Distant edit at 18 -> separate range instead of uploading 5..18.
        b[18] = [3; 4];
        assert_eq!(diff_instance_ranges(&a, &b, 2), vec![1..5, 18..19]);

        let stats = GpuFrameStats {
            instance_count: 100,
            instances_uploaded: 10,
            upload_bytes: 560,
            total_bytes: 5600,
            upload_ranges: 2,
        };
        assert!((stats.saved_ratio() - 0.9).abs() < 1e-5);
        assert_eq!(GpuFrameStats::default().saved_ratio(), 1.0);
    }

    #[test]
    fn present_preference_resolves_with_fifo_fallback() {
        use wgpu::PresentMode::{AutoNoVsync, AutoVsync, Fifo, Mailbox};
        assert_eq!(
            PresentPreference::from_env_str("MAILBOX"),
            PresentPreference::Mailbox
        );
        assert_eq!(
            PresentPreference::from_env_str("immediate"),
            PresentPreference::Immediate
        );
        assert_eq!(
            PresentPreference::from_env_str("auto_vsync"),
            PresentPreference::AutoVsync
        );
        assert_eq!(
            PresentPreference::from_env_str("auto_no_vsync"),
            PresentPreference::AutoNoVsync
        );
        assert_eq!(
            PresentPreference::from_env_str("bogus"),
            PresentPreference::Fifo
        );
        assert_eq!(PresentPreference::Immediate.resolve(&[Fifo]), Fifo);
        assert_eq!(
            PresentPreference::AutoVsync.resolve(&[AutoVsync, Fifo]),
            AutoVsync
        );
        assert_eq!(
            PresentPreference::AutoNoVsync.resolve(&[AutoNoVsync, Fifo]),
            AutoNoVsync
        );
        assert_eq!(
            PresentPreference::Mailbox.resolve(&[Mailbox, Fifo]),
            Mailbox
        );
        assert_eq!(PresentPreference::Mailbox.resolve(&[Fifo]), Fifo);
    }

    #[test]
    fn mailbox_requires_opt_in_and_surface_support() {
        use wgpu::PresentMode::{Fifo, Immediate, Mailbox};
        let mut caps = wgpu::SurfaceCapabilities {
            present_modes: vec![Mailbox, Fifo],
            ..Default::default()
        };
        let mode = |caps: &wgpu::SurfaceCapabilities, request| {
            surface_config(caps, TextureFormat::Bgra8UnormSrgb, 900, 700, request).present_mode
        };
        assert_eq!(mode(&caps, None), Fifo);
        assert_eq!(mode(&caps, Some("immediate")), Fifo);
        assert_eq!(mode(&caps, Some("mailbox")), Mailbox);
        caps.present_modes = vec![Immediate, Fifo];
        assert_eq!(mode(&caps, Some("mailbox")), Fifo);
    }

    #[test]
    fn config_instances_wgsl_and_batches() {
        use wgpu::{CompositeAlphaMode as A, PresentMode as P, TextureFormat as F};
        let mut caps = wgpu::SurfaceCapabilities::default();
        caps.alpha_modes.clear();
        let fb = surface_config(&caps, F::Bgra8Unorm, 0, 0, None);
        assert_eq!(
            (
                fb.format,
                fb.width,
                fb.height,
                fb.present_mode,
                fb.alpha_mode
            ),
            (F::Bgra8Unorm, 1, 1, P::Fifo, A::Auto)
        );
        caps.present_modes = vec![P::Mailbox, P::Fifo];
        caps.alpha_modes = vec![A::PreMultiplied, A::Opaque];
        let pr = surface_config(&caps, F::Bgra8UnormSrgb, 31, 22, None);
        assert_eq!(
            (
                pr.format,
                pr.width,
                pr.height,
                pr.present_mode,
                pr.alpha_mode
            ),
            (F::Bgra8UnormSrgb, 31, 22, P::Fifo, A::PreMultiplied)
        );

        let mut inr = Interner::new();
        let items = [
            DisplayItem::Rect {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
                color: Color::rgb(200, 30, 30),
                radius: 4.0,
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
        let mut insts = Vec::new();
        let mut cmds = Vec::new();
        build_instances(
            &mut insts,
            &mut cmds,
            &items,
            &inr,
            false,
            [ATLAS_W, ATLAS_H],
            false,
            Size::new(100.0, 100.0),
            [100, 100],
            |_| false,
            |_, _| None,
        );
        assert_eq!(
            (
                insts.len(),
                insts[0].rect,
                insts[0].radius_kind,
                insts[1].radius_kind[1]
            ),
            (3, [0.0, 0.0, 20.0, 20.0], [4.0, 0.0], 1.0)
        );

        let m = wgpu::naga::front::wgsl::parse_str(SHADER).expect("WGSL parses");
        wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        )
        .validate(&m)
        .expect("WGSL validates");
        assert_eq!(core::mem::size_of::<InstanceData>(), 56);
        let mk = |c| DisplayItem::Rect {
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            color: c,
            radius: 0.0,
            border: None,
        };
        let uni: Vec<_> = (0..10_000).map(|_| mk(Color::WHITE)).collect();
        let alt: Vec<_> = (0..1_000)
            .map(|i| {
                mk(if i % 2 == 0 {
                    Color::WHITE
                } else {
                    Color::BLACK
                })
            })
            .collect();
        assert_eq!((batch(&uni).len(), batch(&alt).len()), (1, 1_000));
    }

    #[test]
    fn upload_reuse_and_xr_stereo() {
        let Some(mut gpu) = test_offscreen(64, 32) else {
            return;
        };
        let mut inr = Interner::new();
        let mk = |x, s| {
            DisplayItem::Text(TextItem {
                origin: Point::new(x, 4.0),
                text: s,
                size: 12.0,
                color: Color::WHITE,
                bold: false,
                italic: false,
            })
        };
        let (small, large) = (
            [mk(32.0, inr.get_or_intern("Z"))],
            [mk(0.0, inr.get_or_intern("abcdefghij"))],
        );
        gpu.draw(&[], &[], &inr);
        let clear = gpu.read_offscreen().unwrap().2;
        gpu.draw(&[], &small, &inr);
        let exp = gpu.read_offscreen().unwrap().2;
        assert_ne!(exp, clear);
        gpu.draw(&[], &large, &inr);
        gpu.draw(&[], &large, &inr);
        assert_eq!(
            (gpu.instances.len(), gpu.prev_instance_bytes.len()),
            (10, 560)
        );

        let original = gpu.read_offscreen().unwrap().2;
        let changed = [mk(0.0, inr.get_or_intern("abcdZfghij"))];
        gpu.draw(&[], &changed, &inr);
        let incremental = gpu.read_offscreen().unwrap().2;
        assert_ne!(incremental, original);
        gpu.draw(&[], &changed, &inr);
        assert_eq!(gpu.read_offscreen().unwrap().2, incremental);
        gpu.prev_instance_bytes.clear();
        gpu.draw(&[], &changed, &inr);
        assert_eq!(gpu.read_offscreen().unwrap().2, incremental);

        let instance_ptr = gpu.instances.as_ptr();
        let upload_ptr = gpu.prev_instance_bytes.as_ptr();
        for items in [&[][..], &small, &[][..], &small] {
            gpu.draw(&[], items, &inr);
            assert_eq!(gpu.instances.as_ptr(), instance_ptr);
            assert_eq!(gpu.prev_instance_bytes.as_ptr(), upload_ptr);
            assert_eq!(
                &gpu.read_offscreen().unwrap().2,
                if items.is_empty() { &clear } else { &exp }
            );
        }

        let Some(mut xr) = test_offscreen(200, 100) else {
            return;
        };
        let scene = [DisplayItem::Rect {
            rect: Rect::new(90.0, 40.0, 20.0, 20.0),
            color: Color::rgb(255, 0, 0),
            radius: 0.0,
            border: None,
        }];
        let mut span = |dx| {
            xr.draw(&[], &translate_items(&scene, dx, 0.0), &inr);
            let px = xr.read_offscreen().unwrap().2;
            (0..200)
                .filter(|&x| {
                    let i = (50 * 200 + x) * 4;
                    px[i] > 250 && px[i + 1] < 6 && px[i + 2] < 6
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(span(-50.0), (40..60).collect::<Vec<_>>());
        assert_eq!(span(50.0), (140..160).collect::<Vec<_>>());
    }

    #[test]
    fn textures_of_removed_images_are_freed() {
        let Some(mut gpu) = test_offscreen(8, 8) else {
            return;
        };
        let img = ImageData::new(1, 1, vec![255; 4]).unwrap();
        gpu.register_image("mine.png", &img);
        let mut store = ImageStore::default();
        store.insert(image_key("app.png"), img);
        gpu.sync_images(&store);
        assert_eq!(gpu.image_textures.len(), 2);
        store.clear();
        gpu.sync_images(&store);
        assert_eq!(gpu.image_textures.len(), 1);
        assert!(gpu.image_textures.contains_key(&image_key("mine.png")));
    }

    #[test]
    fn removing_store_images_restores_manual_registrations_at_the_same_key() {
        let Some(mut gpu) = test_offscreen(8, 8) else {
            return;
        };
        let original = ImageData::new(1, 1, vec![255, 0, 0, 255]).unwrap();
        let replacement = ImageData::new(1, 1, vec![0, 255, 0, 255]).unwrap();
        let key = image_key("shared.png");
        let mut store = ImageStore::default();
        gpu.register_image("shared.png", &original);
        store.insert(key, original.clone());
        gpu.sync_images(&store);
        store.insert(key, replacement.clone());
        gpu.sync_images(&store);
        assert!(gpu.image_textures[&key].source.shares_pixels(&replacement));
        store.clear();
        gpu.sync_images(&store);
        assert!(gpu.image_textures[&key].source.shares_pixels(&original));
    }

    #[test]
    fn gpu_clip_vector_primitives_clear_and_image_textures() {
        let Some(mut gpu) = test_offscreen(64, 48) else {
            return;
        };
        let mut inr = Interner::new();
        let bg = Color::rgb(245, 245, 248);
        gpu.set_clear_color(bg);
        let mut rgba = Vec::with_capacity(4 * 4 * 4);
        for _ in 0..16 {
            rgba.extend_from_slice(&[20, 200, 90, 255]);
        }
        let img = ImageData::new(4, 4, rgba).unwrap();
        gpu.register_image("badge.png", &img);
        let items = [
            DisplayItem::Shadow {
                rect: Rect::new(8.0, 8.0, 18.0, 18.0),
                radius: 4.0,
                blur: 4.0,
                color: Color::rgba(0, 0, 0, 140),
            },
            DisplayItem::Border {
                rect: Rect::new(8.0, 8.0, 18.0, 18.0),
                color: Color::rgb(230, 30, 30),
                radius: 6.0,
                width: 2.0,
            },
            DisplayItem::Line {
                a: Point::new(4.0, 4.0),
                b: Point::new(4.0, 20.0),
                width: 2.0,
                color: Color::rgb(20, 40, 230),
            },
            DisplayItem::PushClip {
                rect: Rect::new(34.0, 8.0, 8.0, 12.0),
            },
            DisplayItem::Rect {
                rect: Rect::new(34.0, 8.0, 24.0, 12.0),
                color: Color::rgb(250, 210, 0),
                radius: 0.0,
                border: None,
            },
            DisplayItem::PopClip,
            DisplayItem::Image {
                rect: Rect::new(8.0, 30.0, 10.0, 10.0),
                path: inr.get_or_intern("badge.png"),
                radius: 0.0,
                opacity: 255,
            },
        ];
        gpu.draw(&[], &items, &inr);
        let (w, _, px) = gpu.read_offscreen().unwrap();
        let at = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [px[i], px[i + 1], px[i + 2]]
        };
        // Custom light clear color takes effect.
        assert_eq!(at(60, 44), [bg.r, bg.g, bg.b]);
        // Scissor clips the yellow rect to x in [34, 42).
        assert!(at(37, 14)[0] > 230 && at(37, 14)[1] > 190 && at(37, 14)[2] < 30);
        assert_eq!(at(50, 14), [bg.r, bg.g, bg.b]);
        // Line renders blue.
        assert!(at(4, 12)[2] > 180 && at(4, 12)[0] < 80);
        // Image texture renders green.
        assert!(at(13, 35)[1] > 180 && at(13, 35)[0] < 40);

        let mut replacements = ImageStore::default();
        let red = ImageData::new(4, 4, [240, 20, 40, 255].repeat(16)).unwrap();
        replacements.insert(image_key("badge.png"), red);
        gpu.sync_images(&replacements);
        gpu.draw(&[], &items, &inr);
        let (_, _, pixels) = gpu.read_offscreen().unwrap();
        let i = ((35 * w + 13) * 4) as usize;
        assert_eq!(&pixels[i..i + 3], &[240, 20, 40]);

        let mut faded = items;
        if let Some(DisplayItem::Image { opacity, .. }) = faded.last_mut() {
            *opacity = 128;
        }
        gpu.draw(&[], &faded, &inr);
        let (_, _, pixels) = gpu.read_offscreen().unwrap();
        assert!(pixels[i + 1] > 20 && pixels[i + 1] < bg.g);
    }
    #[test]
    fn emphasis_reaches_the_gpu_shader_and_changes_readback() {
        let Some(mut gpu) = test_offscreen(160, 50) else {
            return;
        };
        let mut interner = Interner::new();
        let text = interner.get_or_intern("Emphasis");
        let render = |gpu: &mut WgpuRenderer, bold, italic| {
            gpu.draw(
                &[],
                &[DisplayItem::Text(TextItem {
                    origin: Point::new(4.0, 4.0),
                    text,
                    size: 20.0,
                    color: Color::WHITE,
                    bold,
                    italic,
                })],
                &interner,
            );
            gpu.read_offscreen().unwrap().2
        };
        let plain = render(&mut gpu, false, false);
        assert_ne!(plain, render(&mut gpu, true, false));
        assert_ne!(plain, render(&mut gpu, false, true));
        assert_ne!(plain, render(&mut gpu, true, true));
    }
}
