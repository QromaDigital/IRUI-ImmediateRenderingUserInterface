#![cfg(feature = "web")]
use irui_backend_web::{controls::*, liveview::*, Patch};
use irui_core::{
    core::{Size, Style},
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
}
impl Program for Form {
    type Model = Model;
    type Msg = ();
    fn update(_: &mut Model, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
        ui.password_input(&mut model.password, "Password", Style::default());
        ui.tri_checkbox(&mut model.mixed, "Mixed checkbox");
        ui.drag_value(
            &mut model.number,
            10.0,
            model.maximum,
            5.0,
            "",
            Style::default(),
        );
        ui.add(Button::new("Disabled").enabled(false));
    }
}
fn app() -> WebApp<Form> {
    WebApp::new(
        Model {
            password: "fixture-secret".into(),
            mixed: CheckState::Indeterminate,
            number: 45.0,
            maximum: 100.0,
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
    assert_eq!(view.apply_wire(&bytes).unwrap(), 1);
    assert!(view.html().contains("max=\"200\""));
    assert!(frame
        .controls
        .iter()
        .any(|control| control.range == Some((10.0, 200.0, 5.0))));
    for length in 4..bytes.len() {
        assert!(BrowserFrame::decode(&bytes[..length]).is_err());
    }
}
