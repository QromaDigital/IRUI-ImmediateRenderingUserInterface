//! The date and colour pickers, driven as a user would.

mod common;
use irui::*;

struct Picked {
    date: Date,
    color: Color,
}

view_app!(Pickers, Picked, |m, ui| {
    ui.date_picker(&mut m.date);
    ui.color_picker(&mut m.color);
});

fn start() -> TestHarness<Pickers> {
    let model = Picked {
        date: Date::new(2026, 12, 29).unwrap(),
        color: Color::rgba(0x12, 0x34, 0x56, 0xff),
    };
    let mut h = TestHarness::<Pickers>::new(model, Size::new(480.0, 640.0));
    h.frame(&FrameInput::default());
    h
}

fn settle(h: &mut TestHarness<Pickers>) {
    h.frame(&FrameInput::default());
    h.frame(&FrameInput::default());
}

#[test]
fn a_day_is_picked_from_the_calendar() {
    let mut h = start();
    assert!(h.click_text("2026-12-29"));
    settle(&mut h);
    assert!(
        h.texts().contains(&"December 2026".to_owned()),
        "{:?}",
        h.texts()
    );
    assert!(h.click_text("15"));
    settle(&mut h);
    assert_eq!(h.app.model.date, Date::new(2026, 12, 15).unwrap());
    assert!(!h.texts().contains(&"December 2026".to_owned()), "closed");

    assert!(h.click_text("2026-12-15"));
    settle(&mut h);
    assert!(h.click_text(">"));
    settle(&mut h);
    assert!(h.texts().contains(&"January 2027".to_owned()));
    assert_eq!(h.app.model.date.month(), 12, "browsing picks nothing");
    assert!(h.click_text("1"));
    assert_eq!(h.app.model.date, Date::new(2027, 1, 1).unwrap());
}

#[test]
fn the_date_field_moves_with_the_keyboard() {
    let mut h = start();
    h.press(KeyAction::Tab);
    h.press(KeyAction::Down);
    h.press(KeyAction::Right);
    assert_eq!(h.app.model.date, Date::new(2027, 1, 6).unwrap());
    h.press(KeyAction::PageUp);
    assert_eq!(h.app.model.date, Date::new(2026, 12, 6).unwrap());
}

#[test]
fn a_colour_is_picked_from_a_swatch_or_typed() {
    let mut h = start();
    assert!(h.click_text("#123456"));
    settle(&mut h);
    let swatch = h
        .app
        .accessibility_tree()
        .into_iter()
        .find(|n| n.label == "#30A46C")
        .expect("preset swatch");
    let at = Point::new(
        swatch.rect.x + swatch.rect.w / 2.0,
        swatch.rect.y + swatch.rect.h / 2.0,
    );
    h.frame(&FrameInput {
        mouse: Some(at),
        click_edge: true,
        ..Default::default()
    });
    settle(&mut h);
    assert_eq!(h.app.model.color, Color::from_hex(0x30a46c));

    // The hex entry is the last thing in the popup.
    let entry = h
        .app
        .accessibility_tree()
        .into_iter()
        .filter(|n| n.role == AccessRole::TextInput)
        .last()
        .expect("hex entry");
    assert_eq!(entry.label, "#30A46C");
    let at = Point::new(
        entry.rect.x + entry.rect.w / 2.0,
        entry.rect.y + entry.rect.h / 2.0,
    );
    h.frame(&FrameInput {
        mouse: Some(at),
        click_edge: true,
        ..Default::default()
    });
    h.command(EditCommand::SelectAll);
    h.type_text("#ff000080");
    assert_eq!(h.app.model.color, Color::rgba(255, 0, 0, 128));
}
