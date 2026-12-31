//! A click lands only on the topmost layer under the pointer.

mod common;
use irui::*;

#[derive(Default)]
struct Form {
    choice: usize,
    saved: u32,
    first: String,
    name: String,
}

view_app!(Dialog, Form, |m, ui| {
    ui.modal("Settings", |ui| {
        // Takes the keyboard when the dialog opens.
        ui.text_input(&mut m.first, "first", Style::default());
        ui.combo_box(&mut m.choice, &["red", "green", "blue"]);
        if ui.add(Button::new("Save")).clicked() {
            m.saved += 1;
        }
        ui.text_input(&mut m.name, "name", Style::default());
    });
});

fn start() -> TestHarness<Dialog> {
    let form = Form {
        choice: 2,
        ..Form::default()
    };
    let mut h = TestHarness::<Dialog>::new(form, Size::new(480.0, 360.0));
    h.frame(&FrameInput::default());
    h.frame(&FrameInput::default());
    h
}

fn click(h: &mut TestHarness<Dialog>, at: Point) {
    h.frame(&FrameInput {
        mouse: Some(at),
        click_edge: true,
        mouse_down: true,
        ..Default::default()
    });
    h.frame(&FrameInput {
        mouse: Some(at),
        ..Default::default()
    });
    h.frame(&FrameInput::default());
}

/// The middle of the area two widgets share.
fn shared(a: Rect, b: Rect) -> Point {
    let (top, bottom) = (a.y.max(b.y), a.bottom().min(b.bottom()));
    assert!(top < bottom, "{a:?} and {b:?} must overlap");
    Point::new(a.x + a.w / 2.0, (top + bottom) / 2.0)
}

#[test]
fn picking_from_a_drop_down_does_not_press_what_is_under_it() {
    let mut h = start();
    let save = h.app.find_rect("Save").expect("button");
    let field = h.app.find_rect("name").expect("field");

    assert!(h.click_text("blue"));
    h.frame(&FrameInput::default());
    let over_button = shared(h.app.find_rect("red").expect("option"), save);
    click(&mut h, over_button);
    assert_eq!(h.app.model.choice, 0, "the option was picked");
    assert_eq!(h.app.model.saved, 0, "the button under the list stayed put");

    // The list is gone, so the button works again.
    click(&mut h, over_button);
    assert_eq!(h.app.model.saved, 1);

    // A field covered by the list does not take the keyboard either.
    assert!(h.click_text("red"));
    h.frame(&FrameInput::default());
    let over_field = shared(h.app.find_rect("green").expect("option"), field);
    click(&mut h, over_field);
    assert_eq!(h.app.model.choice, 1);
    h.type_text("x");
    assert_eq!(
        (h.app.model.first.as_str(), h.app.model.name.as_str()),
        ("x", ""),
        "the keyboard stayed with the first field"
    );
}
