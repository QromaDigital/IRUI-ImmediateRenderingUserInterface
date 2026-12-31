//! Radios, tabs and drop-downs driven from the keyboard alone.

mod common;
use irui::*;

#[derive(Default)]
struct Picks {
    radio: usize,
    tab: usize,
    combo: usize,
}

view_app!(Controls, Picks, |m, ui| {
    ui.radio_value(&mut m.radio, 0, "one");
    ui.radio_value(&mut m.radio, 1, "two");
    ui.tabs(&mut m.tab, &["first", "second", "third"]);
    ui.combo_box(&mut m.combo, &["red", "green", "blue"]);
});

fn start() -> TestHarness<Controls> {
    let mut h = TestHarness::<Controls>::new(Picks::default(), Size::new(320.0, 240.0));
    h.frame(&FrameInput::default());
    h
}

/// The box colour of the radio labelled by the `n`th circle.
fn radio_box(h: &TestHarness<Controls>, n: usize) -> Color {
    h.app
        .scene()
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Rect { rect, color, .. } if rect.w == 18.0 && rect.h == 18.0 => {
                Some(*color)
            }
            _ => None,
        })
        .nth(n)
        .expect("a radio box")
}

#[test]
fn radios_tabs_and_drop_downs_work_without_a_pointer() {
    let mut h = start();
    let plain = radio_box(&h, 1);
    h.press(KeyAction::Tab);
    h.press(KeyAction::Tab);
    assert_ne!(radio_box(&h, 1), plain, "the focused radio is highlighted");
    h.press(KeyAction::Space);
    assert_eq!(h.app.model.radio, 1);

    h.press(KeyAction::Tab); // the first tab
    h.press(KeyAction::Right);
    h.press(KeyAction::Right);
    assert_eq!(h.app.model.tab, 2);
    h.press(KeyAction::Right);
    assert_eq!(h.app.model.tab, 0, "wraps round");
    h.press(KeyAction::End);
    assert_eq!(h.app.model.tab, 2);

    h.press(KeyAction::Tab); // the drop-down: focus followed the last tab
    h.press(KeyAction::Down);
    h.press(KeyAction::Down);
    h.press(KeyAction::Down);
    assert_eq!(h.app.model.combo, 2, "stops at the end");
    h.press(KeyAction::Up);
    assert_eq!(h.app.model.combo, 1);
    assert_eq!(h.app.model.tab, 2);

    // Typeahead jumps to the matching option (wrapping around).
    h.type_text("b");
    assert_eq!(h.app.model.combo, 2);
    h.type_text("r");
    assert_eq!(h.app.model.combo, 0);
}

#[test]
fn menu_button_supports_arrow_navigation_and_enter() {
    #[derive(Default)]
    struct MenuState {
        picked: &'static str,
    }
    view_app!(MenuApp, MenuState, |m, ui| {
        ui.menu_button("File", |ui| {
            if ui.menu_item("New") {
                m.picked = "New";
            }
            if ui.menu_item("Open") {
                m.picked = "Open";
            }
            if ui.menu_item("Save") {
                m.picked = "Save";
            }
        });
    });

    let mut h = TestHarness::<MenuApp>::new(MenuState::default(), Size::new(320.0, 240.0));
    h.frame(&FrameInput::default());
    assert!(h.click_text("File"));
    h.frame(&FrameInput::default());
    h.press(KeyAction::Down); // Open (first item gets focus on open, or Down moves to first/next)
    h.press(KeyAction::End);
    h.press(KeyAction::Enter);
    assert_eq!(h.app.model.picked, "Save");
}
