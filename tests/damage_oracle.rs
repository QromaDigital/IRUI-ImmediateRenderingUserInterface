//! Damage oracle: repainting only what changed must leave the same pixels as
//! repainting the whole window, for any sequence of UI changes.

#[macro_use]
mod common;
use irui::*;

/// One bit per thing that can change.
const BITS: u32 = 16;

view_app!(Kitchen, u32, |model, ui| {
    let on = |bit: u32| *model & (1 << bit) != 0;
    let white = Color::WHITE;
    ui.label(if on(0) { "a short one" } else { "x" });
    if on(1) {
        ui.label("appears and disappears, pushing the rest down");
    }
    let mut card = Style::default().padding_all(if on(2) { 9.0 } else { 3.0 });
    card.bg = Some(Color::rgb(40, 40, 60));
    card.radius = if on(3) { 12.0 } else { 0.0 };
    if on(4) {
        card.shadow = Some(Shadow::new(
            Point::new(6.0, 6.0),
            8.0,
            2.0,
            Color::rgba(0, 0, 0, 180),
        ));
    }
    if on(5) {
        card.border = Some(white);
        card.border_width = 4.0;
    }
    if on(6) {
        card.opacity = 0.5;
    }
    ui.column(card, |ui| {
        ui.label_styled(
            "inside the card",
            Style::default().font_size(if on(7) { 22.0 } else { 14.0 }),
        );
        ui.progress(if on(8) { 0.9 } else { 0.1 }, Style::default());
    });
    ui.row(Style::default().gap(4.0), |ui| {
        if on(9) {
            ui.button("left");
        }
        ui.button("middle");
        ui.button(if on(10) { "a much wider button" } else { "ok" });
    });
    let mut checked = on(11);
    ui.checkbox(&mut checked, "checkbox");
    ui.slider(if on(12) { 0.8 } else { 0.2 }, Style::default());
    let mut clipped = Style::default().size(120.0, 24.0);
    clipped.clip = on(13);
    ui.column(clipped, |ui| {
        ui.column(
            Style::default()
                .size(200.0, 40.0)
                .bg(if on(14) { white } else { Color::BLACK }),
            |_| {},
        );
    });
    if on(15) {
        ui.floating(
            Point::new(60.0, 30.0),
            Style::default().bg(Color::rgb(90, 20, 20)),
            |ui| {
                ui.label("floating over everything");
            },
        );
    }
});

#[test]
fn damaged_repaints_match_full_repaints() {
    let viewport = Size::new(260.0, 320.0);
    let mut seed = 0x2545_f491_u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut state = 0u32;
    let mut partial = App::<Kitchen>::new(state, viewport);
    let mut full = App::<Kitchen>::new(state, viewport);
    let mut history = Vec::new();
    let mut partial_area = 0.0;
    const STEPS: u32 = 1500;
    for step in 0..STEPS {
        // Mostly one change at a time: big changes hide small mistakes.
        let changes = if random() % 8 == 0 { 4 } else { 1 };
        for _ in 0..changes {
            state ^= 1 << (random() % u64::from(BITS));
        }
        history.push(state);
        let pointer = Point::new((random() % 260) as f32, (random() % 320) as f32);
        let input = FrameInput {
            mouse: (random() % 4 == 0).then_some(pointer),
            ..Default::default()
        };
        partial.model = state;
        full.model = state;
        partial_area += partial.frame(&input).damage_area;
        full.request_repaint(ROOT_ID);
        full.frame(&input);
        if partial.renderer.fb != full.renderer.fb {
            let wrong: Vec<(u32, u32)> = (0..viewport.h as u32)
                .flat_map(|y| (0..viewport.w as u32).map(move |x| (x, y)))
                .filter(|&(x, y)| partial.renderer.pixel(x, y) != full.renderer.pixel(x, y))
                .collect();
            let last = &history[history.len().saturating_sub(3)..];
            panic!(
                "step {step}: {} stale pixels from {:?} to {:?}; last states {last:x?}",
                wrong.len(),
                wrong.first(),
                wrong.last(),
            );
        }
    }
    assert!(
        partial_area < 0.8 * viewport.w * viewport.h * STEPS as f32,
        "the oracle is only meaningful if most frames repaint a part"
    );
}
