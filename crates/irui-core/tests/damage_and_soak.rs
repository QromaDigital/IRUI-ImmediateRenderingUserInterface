//! Damage-superset oracle, determinism, and bounded-growth soak proofs
//! (List 2 Section C & List 3 Section F).

use irui_core::core::{Color, Interner, Point, Rect};
use irui_core::render::{CpuRenderer, DisplayItem, TextItem};
use irui_core::tree::Damage;

struct Lcg(u64);
impl Lcg {
    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        (self.0 >> 32) as u32
    }
    fn range(&mut self, lo: u32, hi: u32) -> f32 {
        (lo + (self.next_u32() % (hi - lo))) as f32
    }
}

fn make_scene(rng: &mut Lcg, inr: &mut Interner, step: usize) -> Vec<DisplayItem> {
    let mut items = Vec::with_capacity(6);
    for _ in 0..4 {
        let x = rng.range(0, 80);
        let y = rng.range(0, 60);
        let w = rng.range(10, 40);
        let h = rng.range(8, 30);
        let color = Color::rgba(
            rng.range(0, 255) as u8,
            rng.range(0, 255) as u8,
            rng.range(0, 255) as u8,
            if step % 3 == 0 { 200 } else { 255 },
        );
        items.push(DisplayItem::Rect {
            rect: Rect::new(x, y, w, h),
            color,
            radius: rng.range(0, 8),
            border: (rng.next_u32() % 2 == 0).then_some(Color::WHITE),
        });
    }
    items.push(DisplayItem::Text(TextItem {
        origin: Point::new(rng.range(2, 60), rng.range(2, 70)),
        text: inr.get_or_intern(&format!("s{step}")),
        size: 12.0,
        color: Color::WHITE,
        bold: false,
        italic: false,
    }));
    items
}

fn item_bounds(item: &DisplayItem) -> Rect {
    match item {
        DisplayItem::Rect { rect, border, .. } => {
            if border.is_some() {
                rect.inflate(2.0)
            } else {
                *rect
            }
        }
        DisplayItem::Text(t) => Rect::new(t.origin.x - 2.0, t.origin.y - 2.0, 80.0, 24.0),
        _ => Rect::new(0.0, 0.0, 128.0, 96.0),
    }
}

#[test]
fn damage_superset_oracle_matches_full_redraw_across_overlapping_edits() {
    let (w, h) = (128u32, 96u32);
    let bg = Color::rgb(18, 20, 28);
    let mut partial = CpuRenderer::new(w, h, bg);
    let mut reference = CpuRenderer::new(w, h, bg);
    let mut rng = Lcg(0xdead_beef_cafe_babe);
    let mut inr = Interner::new();

    let mut full_damage = Damage::default();
    full_damage.add(Rect::new(0.0, 0.0, w as f32, h as f32));

    let mut prev_items = make_scene(&mut rng, &mut inr, 0);
    partial.render(&prev_items, &inr, &full_damage);
    reference.render(&prev_items, &inr, &full_damage);
    assert_eq!(partial.fb, reference.fb);

    for step in 1..60 {
        let next_items = make_scene(&mut rng, &mut inr, step);
        let mut dmg = Damage::default();
        // Union of old and new bounds for changed slots.
        for (old, new) in prev_items.iter().zip(&next_items) {
            if old != new {
                dmg.add(item_bounds(old));
                dmg.add(item_bounds(new));
            }
        }
        partial.render(&next_items, &inr, &dmg);
        reference.render(&next_items, &inr, &full_damage);
        assert_eq!(
            partial.fb, reference.fb,
            "stale pixel mismatch at step {step}"
        );
        prev_items = next_items;
    }
}

#[test]
fn identical_scenes_render_deterministically_and_idle_stays_zero() {
    let (w, h) = (96u32, 64u32);
    let bg = Color::rgb(24, 24, 30);
    let mut inr = Interner::new();
    let items = [
        DisplayItem::Rect {
            rect: Rect::new(8.0, 8.0, 60.0, 24.0),
            color: Color::rgb(46, 139, 255),
            radius: 6.0,
            border: Some(Color::WHITE),
        },
        DisplayItem::Text(TextItem {
            origin: Point::new(14.0, 14.0),
            text: inr.get_or_intern("IRUI"),
            size: 14.0,
            color: Color::WHITE,
            bold: false,
            italic: false,
        }),
    ];
    let mut full = Damage::default();
    full.add(Rect::new(0.0, 0.0, w as f32, h as f32));

    let mut r1 = CpuRenderer::new(w, h, bg);
    let mut r2 = CpuRenderer::new(w, h, bg);
    r1.render(&items, &inr, &full);
    r2.render(&items, &inr, &full);
    assert_eq!(r1.fb, r2.fb);

    // Idle empty damage leaves framebuffer untouched across 500 frames.
    let snapshot = r1.fb.clone();
    let empty = Damage::default();
    for _ in 0..500 {
        r1.render(&items, &inr, &empty);
    }
    assert_eq!(r1.fb, snapshot);
}
