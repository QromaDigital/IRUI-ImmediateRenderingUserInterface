//! The accessibility tree reports ticked boxes and slider positions.

mod common;
use irui::*;

view_app!(Controls, (bool, usize), |m, ui| {
    ui.checkbox(&mut m.0, "agree");
    ui.radio_value(&mut m.1, 0, "one");
    ui.radio_value(&mut m.1, 1, "two");
    ui.slider(0.25, Style::default());
    ui.label("plain");
});

#[test]
fn checkboxes_and_sliders_report_their_state() {
    let mut h = TestHarness::<Controls>::new((false, 1), Size::new(320.0, 240.0));
    h.frame(&FrameInput::default());
    let state = |h: &TestHarness<Controls>| {
        h.app
            .accessibility_tree()
            .into_iter()
            .map(|n| (n.label, n.checked, n.value))
            .collect::<Vec<_>>()
    };
    let node = |label: &str, checked, value| (label.to_owned(), checked, value);
    let before = state(&h);
    for expected in [
        node("agree", Some(false), None),
        node("one", Some(false), None),
        node("two", Some(true), None),
        node("", None, Some(0.25)),
        node("plain", None, None),
    ] {
        assert!(before.contains(&expected), "{expected:?} in {before:?}");
    }
    assert!(h.click_text("agree"));
    assert!(state(&h).contains(&node("agree", Some(true), None)));
}
