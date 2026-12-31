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

fn click<P: Program>(h: &mut TestHarness<P>, at: Point) {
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
    let (left, right) = (a.x.max(b.x), a.right().min(b.right()));
    let (top, bottom) = (a.y.max(b.y), a.bottom().min(b.bottom()));
    assert!(left < right && top < bottom, "{a:?} and {b:?} must overlap");
    Point::new((left + right) / 2.0, (top + bottom) / 2.0)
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

#[test]
fn overlapping_controls_in_same_layer_activate_only_the_topmost() {
    #[derive(Default)]
    struct Overlap {
        bottom: u32,
        top: u32,
        field: String,
        other: String,
    }
    view_app!(SameLayer, Overlap, |m, ui| {
        ui.column(Style::default(), |ui| {
            // Pull the second button up so it overlaps the first in the same layer.
            if ui
                .add(Button::new("Bottom").style(Style::default().size(140.0, 40.0)))
                .clicked()
            {
                m.bottom += 1;
            }
            if ui
                .add(
                    Button::new("Top").style(Style::default().size(140.0, 40.0).margin(Edges {
                        top: -28.0,
                        right: 0.0,
                        bottom: 0.0,
                        left: 0.0,
                    })),
                )
                .clicked()
            {
                m.top += 1;
            }
            ui.text_input(&mut m.other, "other", Style::default());
            ui.text_input(&mut m.field, "under", Style::default());
            if ui
                .add(
                    Button::new("Cover").style(Style::default().size(140.0, 40.0).margin(Edges {
                        top: -32.0,
                        right: 0.0,
                        bottom: 0.0,
                        left: 0.0,
                    })),
                )
                .clicked()
            {
                m.top += 10;
            }
        });
    });

    let mut h = TestHarness::<SameLayer>::new(Overlap::default(), Size::new(400.0, 300.0));
    h.frame(&FrameInput::default());
    let bottom = h.app.find_rect("Bottom").expect("bottom button");
    let top = h.app.find_rect("Top").expect("top button");
    let both = shared(bottom, top);
    click(&mut h, both);
    assert_eq!(h.app.model.top, 1, "topmost button received the click");
    assert_eq!(h.app.model.bottom, 0, "covered button stayed unpressed");

    let field = h.app.find_rect("under").expect("covered field");
    let cover = h.app.find_rect("Cover").expect("covering button");
    let over_field = shared(field, cover);
    click(&mut h, over_field);
    assert_eq!(h.app.model.top, 11, "covering button received the click");
    h.type_text("z");
    assert_eq!(
        (h.app.model.other.as_str(), h.app.model.field.as_str()),
        ("z", ""),
        "covered text field did not steal keyboard focus"
    );
}
