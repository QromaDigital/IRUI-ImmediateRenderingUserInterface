//! Metamorphic A -> B -> A round-trip tests (List 2 C).
//!
//! Changing theme, viewport size, or widget state and returning to the original
//! value must reproduce the exact original pixels and accessibility tree, and
//! idle frames afterward must skip cleanly.

mod common;
use irui::*;

#[derive(Default)]
struct State {
    count: i32,
    checked: bool,
    on: bool,
    text: String,
}

view_app!(RoundTripApp, State, |m, ui| {
    ui.column(Style::default().padding_all(12.0).gap(8.0), |ui| {
        ui.label_fmt(format_args!("count={}", m.count));
        ui.button("Action");
        ui.checkbox(&mut m.checked, "Agree");
        ui.toggle(&mut m.on, "Sync");
        ui.text_input(&mut m.text, "Name", Style::default());
    });
});

fn start() -> TestHarness<RoundTripApp> {
    let mut h = TestHarness::<RoundTripApp>::new(State::default(), Size::new(320.0, 240.0));
    h.frame(&FrameInput::default());
    h
}

#[test]
fn theme_resize_and_state_round_trips_are_pixel_identical() {
    let mut h = start();
    let baseline_pixels = h.app.renderer.fb.clone();
    let baseline_a11y = h.a11y_snapshot();

    // 1. Theme round-trip: dark -> light -> dark.
    h.app.set_theme(Theme::light());
    h.frame(&FrameInput::default());
    assert_ne!(h.app.renderer.fb, baseline_pixels);
    h.app.set_theme(Theme::dark());
    h.frame(&FrameInput::default());
    assert_eq!(
        h.app.renderer.fb, baseline_pixels,
        "theme A->B->A pixels"
    );
    assert_eq!(h.a11y_snapshot(), baseline_a11y, "theme A->B->A a11y");
    assert!(
        h.frame(&FrameInput::default()).skipped,
        "idle skips after theme round-trip"
    );

    // 2. Viewport resize round-trip: 320x240 -> 480x320 -> 320x240.
    h.app.viewport = Size::new(480.0, 320.0);
    h.frame(&FrameInput::default());
    h.app.viewport = Size::new(320.0, 240.0);
    h.frame(&FrameInput::default());
    assert_eq!(
        h.app.renderer.fb, baseline_pixels,
        "resize A->B->A pixels"
    );
    assert_eq!(h.a11y_snapshot(), baseline_a11y, "resize A->B->A a11y");
    assert!(
        h.frame(&FrameInput::default()).skipped,
        "idle skips after resize round-trip"
    );

    // 3. Model state round-trip: count & checkbox flip -> flip back.
    h.app.model.count = 42;
    h.app.model.checked = true;
    h.app.model.on = true;
    h.frame(&FrameInput::default());
    assert_ne!(h.app.renderer.fb, baseline_pixels);
    h.app.model.count = 0;
    h.app.model.checked = false;
    h.app.model.on = false;
    h.frame(&FrameInput::default());
    assert_eq!(
        h.app.renderer.fb, baseline_pixels,
        "state A->B->A pixels"
    );
    assert_eq!(h.a11y_snapshot(), baseline_a11y, "state A->B->A a11y");
    assert!(
        h.frame(&FrameInput::default()).skipped,
        "idle skips after state round-trip"
    );
}
