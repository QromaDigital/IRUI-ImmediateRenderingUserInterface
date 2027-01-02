#![cfg(feature = "web")]
use irui_backend_web::{controls::*, liveview::*, Patch};
use irui_core::{
    core::{Size, Style},
    creative_models::KnobState,
    tree::AccessRole,
};
use irui_frontends::{
    effect::Task,
    ui::{CheckState, Program, Ui},
    web::WebApp,
    widget::Button,
};

struct Form;
struct Model {
    password: String,
    mixed: CheckState,
    number: f64,
    maximum: f64,
    minimum: f64,
    text: String,
    knob: KnobState,
}
impl Program for Form {
    type Model = Model;
    type Msg = ();
    fn update(_: &mut Model, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
        ui.password_input(&mut model.password, "Password", Style::default());
        ui.text_input(&mut model.text, "Email <address>", Style::default());
        ui.knob("Constant", &mut model.knob, Style::default());
        ui.tri_checkbox(&mut model.mixed, "Mixed checkbox");
        ui.drag_value(
            &mut model.number,
            model.minimum,
            model.maximum,
            5.0,
            "",
            Style::default(),
        );
        ui.add(Button::new("Disabled").enabled(false));
        ui.radio_group("Options", Style::default(), |ui| {
            ui.radio("Selected option", true);
            ui.radio("Other option", false);
        });
    }
}
fn app() -> WebApp<Form> {
    WebApp::new(
        Model {
            password: "fixture-secret".into(),
            mixed: CheckState::Indeterminate,
            number: 45.0,
            maximum: 100.0,
            minimum: 10.0,
            text: String::new(),
            knob: KnobState::new(10.0, 15.0, 10.0),
        },
        Size::new(400.0, 300.0),
        1,
    )
}
fn connect(app: &mut WebApp<Form>) -> BrowserFrame {
    app.connect("one", "token").unwrap();
    let bytes = app.take_pending("one", "token").unwrap().unwrap();
    assert!(bytes.starts_with(b"IRUS"));
    assert!(!bytes
        .windows(b"fixture-secret".len())
        .any(|bytes| bytes == b"fixture-secret"));
    assert_eq!(
        Patch::decode(&bytes[4..]).unwrap(),
        BrowserFrame::decode(&bytes[4..]).unwrap().patch
    );
    BrowserFrame::decode(&bytes[4..]).unwrap()
}
#[test]
fn browser_frame_carries_real_roles_ranges_mixed_disabled_and_safe_password_metadata() {
    let mut app = app();
    let frame = connect(&mut app);
    let mut html = LiveView::new();
    html.apply_wire(&frame.encode()).unwrap();
    let html = html.html();
    assert!(html.contains("type=\"password\" value=\"\""));
    assert!(html.contains("placeholder=\"Email &lt;address&gt;\""));
    let group = frame
        .controls
        .iter()
        .find(|c| c.flags & RADIO_GROUP != 0)
        .unwrap();
    assert!(html.contains("aria-label=\"Options\" role=\"radiogroup\""));
    assert!(html.contains(&format!(
        "aria-label=\"Selected option\" aria-checked=\"true\" type=\"radio\" checked name=\"irui-radio-{}\"",
        group.id
    )));
    assert!(html.contains(&format!(
        "aria-label=\"Other option\" aria-checked=\"false\" type=\"radio\" name=\"irui-radio-{}\"",
        group.id
    )));
    assert!(html.contains("aria-checked=\"mixed\""));
    assert!(html.contains("min=\"10\" max=\"100\" step=\"5\""));
    assert!(html.contains(" disabled"));
    assert!(!html.contains("fixture-secret"));
    let password = frame
        .controls
        .iter()
        .find(|control| control.flags & PASSWORD != 0)
        .unwrap();
    assert_eq!(password.role, AccessRole::TextInput);
    assert!(password.text.is_none());
    let mixed = frame
        .controls
        .iter()
        .find(|control| control.flags & MIXED != 0)
        .unwrap();
    assert_eq!(mixed.role, AccessRole::CheckBox);
    let numeric = frame
        .controls
        .iter()
        .find(|control| control.range == Some((10.0, 100.0, 5.0)))
        .unwrap();
    assert_eq!(numeric.value, Some(45.0));
    assert!(frame
        .controls
        .iter()
        .any(|control| control.label == "Disabled" && control.flags & DISABLED != 0));
    app.handle(
        "one",
        "token",
        &encode_events(&[ClientEvent::Input {
            id: password.id,
            value: "replacement".into(),
        }]),
    )
    .unwrap();
    assert_eq!(app.app().model.password, "replacement");
    app.update(|app| app.model.password.clear());
    let bytes = app.take_pending("one", "token").unwrap().unwrap();
    let frame = BrowserFrame::decode(&bytes).unwrap();
    assert!(frame
        .controls
        .iter()
        .any(|control| control.id == password.id && control.flags & PASSWORD_EMPTY != 0));
}
#[test]
fn range_only_changes_are_published_even_when_arena_nodes_do_not_change() {
    let mut app = app();
    let initial = connect(&mut app);
    let mut view = LiveView::new();
    view.apply_wire(&initial.encode()).unwrap();
    app.update(|app| app.model.maximum = 200.0);
    let bytes = app.take_pending("one", "token").unwrap().unwrap();
    let frame = BrowserFrame::decode(&bytes).unwrap();
    assert!(frame.patch.upserts.is_empty());
    let gap = BrowserFrame {
        patch: frame.patch.clone().with_seq(3),
        controls: frame.controls.clone(),
    };
    assert_eq!(
        view.apply_wire_resync(&gap.encode()).unwrap(),
        ApplyOutcome::NeedsResync {
            expected: 2,
            got: 3
        }
    );
    assert!(view.html().contains("max=\"100\""));
    assert!(matches!(view.apply_wire_resync(&bytes).unwrap(), ApplyOutcome::Applied(n) if n >= 1));
    assert!(view.html().contains("max=\"200\""));
    assert!(frame
        .controls
        .iter()
        .any(|control| control.range == Some((10.0, 200.0, 5.0))));
    for length in 4..bytes.len() {
        assert!(BrowserFrame::decode(&bytes[..length]).is_err());
    }
}

#[test]
fn unbounded_drag_and_constant_knob_decode_as_valid_numeric_domains() {
    let mut app = app();
    app.update(|app| {
        app.model.minimum = f64::NEG_INFINITY;
        app.model.maximum = f64::INFINITY;
        app.model.knob = KnobState::new(10.0, 10.0, 10.0);
    });
    let frame = connect(&mut app);
    assert!(frame
        .controls
        .iter()
        .any(|control| control.range == Some((-f64::MAX, f64::MAX, 5.0))));
    assert!(frame
        .controls
        .iter()
        .any(|control| control.value == Some(10.0) && control.range == Some((10.0, 10.0, 1.0))));
}

#[test]
fn sequence_gap_precedes_control_identity_validation() {
    let mut app = app();
    let initial = connect(&mut app);
    let mut view = LiveView::new();
    view.apply_wire(&initial.encode()).unwrap();
    let mut missing = initial.controls[0].clone();
    missing.id = (0..)
        .find(|id| initial.patch.upserts.iter().all(|node| node.id != *id))
        .unwrap();
    let frame = BrowserFrame {
        patch: irui_backend_web::diff(&[], &[], (400.0, 300.0)).with_seq(3),
        controls: vec![missing],
    };
    assert!(matches!(
        view.apply_wire(&frame.encode()),
        Err(LiveViewError::SequenceMismatch {
            expected: 2,
            got: 3
        })
    ));
    assert!(matches!(
        view.apply_wire(
            &BrowserFrame {
                patch: frame.patch.with_seq(2),
                controls: frame.controls
            }
            .encode()
        ),
        Err(LiveViewError::Decode(_))
    ));
    assert_eq!(view.expected_sequence(), Some(2));
}

#[test]
fn wide_knob_exports_a_finite_midpoint() {
    let mut app = app();
    app.update(|app| app.model.knob = KnobState::new(-f32::MAX, f32::MAX, 0.0));
    let frame = connect(&mut app);
    let knob = frame
        .controls
        .iter()
        .find(|control| control.label == "Constant")
        .unwrap();
    assert_eq!(knob.value, Some(0.0));
}

#[test]
fn rejected_numbered_password_edit_still_queues_its_acknowledgement() {
    let mut app = app();
    let initial = connect(&mut app);
    let ordinary_text = initial
        .controls
        .iter()
        .find(|control| control.role == AccessRole::TextInput && control.flags & PASSWORD == 0)
        .unwrap();
    let mut bytes = encode_events(&[ClientEvent::Input {
        id: ordinary_text.id,
        value: "rejected".into(),
    }]);
    bytes[4] = 2;
    bytes.splice(5..5, 7_u64.to_le_bytes());
    assert!(app.handle("one", "token", &bytes).is_err());
    assert!(app.app().model.text.is_empty());
    let reply = app.take_pending("one", "token").unwrap().unwrap();
    let semantic = if reply.starts_with(b"IRUG") {
        let mut offset = 5;
        while reply[offset] & 128 != 0 {
            offset += 1;
        }
        &reply[offset + 1..]
    } else {
        &reply[..]
    };
    assert_eq!(&semantic[..6], b"IRUF\x03\x01");
    assert_eq!(&semantic[6..14], &7_u64.to_le_bytes());
    assert!(BrowserFrame::decode(&reply).unwrap().patch.is_empty());
}

#[test]
fn radio_clicks_activate_and_toggle_events_only_select() {
    struct Choices;
    impl Program for Choices {
        type Model = (bool, u32);
        type Msg = ();
        fn update(_: &mut Self::Model, _: ()) -> Task<()> {
            Task::none()
        }
        fn view((selected, activations): &mut Self::Model, ui: &mut Ui<'_, ()>) {
            if ui.radio("Select", *selected) {
                *selected = true;
                *activations += 1;
            }
        }
    }

    let mut app = WebApp::<Choices>::new((false, 0), Size::new(160.0, 80.0), 1);
    app.connect("one", "token").unwrap();
    let snapshot = app.take_pending("one", "token").unwrap().unwrap();
    let mut html = LiveView::new();
    html.apply_wire_resync(&snapshot[4..]).unwrap();
    assert!(html.html().contains("type=\"radio\""));
    let id = app
        .app()
        .accessibility_tree()
        .into_iter()
        .find(|node| node.role == AccessRole::RadioButton)
        .unwrap()
        .id;
    for checked in [true, true, false] {
        app.handle(
            "one",
            "token",
            &encode_events(&[ClientEvent::Toggle { id, checked }]),
        )
        .unwrap();
        assert_eq!(app.app().model, (true, 1));
    }
    app.handle("one", "token", &encode_events(&[ClientEvent::Click { id }]))
        .unwrap();
    assert_eq!(app.app().model, (true, 2));
}

#[test]
fn web_app_projects_explicit_modal_and_owns_only_its_floating_layer() {
    struct Dialogs;
    impl Program for Dialogs {
        type Model = ();
        type Msg = ();
        fn update(_: &mut (), _: ()) -> Task<()> {
            Task::none()
        }
        fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
            use irui_core::core::Point;
            ui.floating(Point::ZERO, Style::default(), |ui| {
                ui.button("Background");
            });
            ui.modal("Confirmation", |ui| {
                ui.floating(Point::ZERO, Style::default(), |ui| {
                    ui.button("Option");
                });
            });
        }
    }

    let mut app = WebApp::<Dialogs>::new((), Size::new(320.0, 240.0), 1);
    app.connect("one", "token").unwrap();
    let bytes = app.take_pending("one", "token").unwrap().unwrap();
    let frame = BrowserFrame::decode(&bytes[4..]).unwrap();
    let modal = frame
        .controls
        .iter()
        .find(|c| c.role == AccessRole::Dialog)
        .unwrap();
    assert_ne!(modal.flags & MODAL, 0);
    let layers: Vec<_> = frame
        .controls
        .iter()
        .filter_map(|c| c.modal_owner)
        .collect();
    assert_eq!(layers, [modal.id]);
    let mut view = LiveView::new();
    view.apply_wire(&frame.encode()).unwrap();
    assert!(view.html().contains("aria-modal=\"true\""));
    assert!(view
        .html()
        .contains(&format!("data-irui-modal-owner=\"{}\"", modal.id)));
}
