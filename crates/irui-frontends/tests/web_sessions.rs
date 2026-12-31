#![cfg(feature = "web")]
use irui_backend_web::{liveview::*, Patch};
use irui_core::{core::*, tree::AccessRole};
use irui_frontends::{effect::Task, ui::*, web::*};

struct Demo;
#[derive(Default)]
struct Model {
    count: i32,
    text: String,
    checked: bool,
    value: f64,
    revision: u64,
    number: f64,
}
impl Program for Demo {
    type Model = Model;
    type Msg = ();
    fn update(model: &mut Model, _: ()) -> Task<()> {
        model.count += 1;
        Task::none()
    }
    fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
        if ui.button("Increment") {
            ui.pending.push(());
        }
        ui.label(format!("Count: {}", model.count));
        ui.text_input(&mut model.text, "Text", Style::default());
        ui.checkbox(&mut model.checked, "Enabled");
        let (_, value) = ui.slider(model.value, Style::default());
        model.value = value;
        ui.drag_value(&mut model.number, 10.0, 100.0, 5.0, "", Style::default());
        ui.key(model.revision);
        ui.label(format!("Revision: {}", model.revision));
    }
}
fn id(app: &WebApp<Demo>, role: AccessRole) -> u64 {
    app.app()
        .accessibility_tree()
        .into_iter()
        .find(|node| node.role == role)
        .unwrap()
        .id
}
fn connect(app: &mut WebApp<Demo>, session: &str) -> Patch {
    app.connect(session, "fixture").unwrap();
    let bytes = app.take_pending(session, "fixture").unwrap().unwrap();
    assert!(bytes.starts_with(b"IRUS"));
    Patch::decode(&bytes[4..]).unwrap()
}

#[test]
fn browser_events_update_shared_state_and_each_client_gets_contiguous_patches() {
    let mut app = WebApp::<Demo>::new(Model::default(), Size::new(400.0, 300.0), 2);
    let first = connect(&mut app, "one");
    connect(&mut app, "two");
    let events = [
        ClientEvent::Click {
            id: id(&app, AccessRole::Button),
        },
        ClientEvent::Input {
            id: id(&app, AccessRole::TextInput),
            value: "日本語".into(),
        },
        ClientEvent::Toggle {
            id: id(&app, AccessRole::CheckBox),
            checked: true,
        },
        ClientEvent::Slider {
            id: id(&app, AccessRole::Slider),
            value: 0.75,
        },
    ];
    for event in events {
        app.handle("one", "fixture", &encode_events(&[event]))
            .unwrap();
    }
    assert_eq!(app.app().model.count, 1);
    assert_eq!(app.app().model.text, "日本語");
    assert!(app.app().model.checked);
    assert_eq!(app.app().model.value, 0.75);
    for session in ["one", "two"] {
        let bytes = app.take_pending(session, "fixture").unwrap().unwrap();
        let patch = Patch::decode(&bytes).unwrap();
        assert_eq!(patch.seq, first.seq.map(|seq| seq + 1));
        assert!(patch.upserts.iter().any(|node| node.text == "Count: 1"));
    }
    assert!(app.take_pending("one", "wrong token").is_err());
    assert!(app.connect("three", "fixture").is_err());
    app.disconnect("one", "fixture").unwrap();
    let restored = connect(&mut app, "three");
    assert!(restored.upserts.iter().any(|node| node.text == "Count: 1"));
}

#[test]
fn malformed_and_wrong_role_events_do_not_mutate_the_app() {
    let mut app = WebApp::<Demo>::new(Model::default(), Size::new(400.0, 300.0), 1);
    connect(&mut app, "one");
    let events = [
        ClientEvent::Input {
            id: id(&app, AccessRole::Button),
            value: "wrong role".into(),
        },
        ClientEvent::Click { id: u64::MAX },
        ClientEvent::Slider {
            id: id(&app, AccessRole::Slider),
            value: f64::NAN,
        },
    ];
    for event in events {
        assert!(app
            .handle("one", "fixture", &encode_events(&[event]))
            .is_err());
    }
    assert!(app.handle("one", "fixture", b"IRUE").is_err());
    assert_eq!(app.app().model.count, 0);
    assert!(app.app().model.text.is_empty());
    assert_eq!(app.app().model.value, 0.0);
    assert!(app.take_pending("one", "fixture").unwrap().is_none());
}

#[test]
fn slow_clients_resynchronize_instead_of_losing_removals_and_resize_is_published() {
    let mut app = WebApp::<Demo>::new(Model::default(), Size::new(400.0, 300.0), 1);
    connect(&mut app, "one");
    for revision in 1..1100 {
        app.update(|app| app.model.revision = revision);
    }
    let bytes = app.take_pending("one", "fixture").unwrap().unwrap();
    assert!(bytes.starts_with(b"IRUS"));
    let snapshot = Patch::decode(&bytes[4..]).unwrap();
    assert!(snapshot
        .upserts
        .iter()
        .any(|node| node.text == "Revision: 1099"));
    app.update(|app| app.resize(Size::new(500.0, 320.0)));
    let bytes = app.take_pending("one", "fixture").unwrap().unwrap();
    assert_eq!(
        Patch::decode(&bytes).unwrap().viewport,
        Some((500.0, 320.0))
    );
    app.handle(
        "one",
        "fixture",
        &encode_resync_request(ResyncRequest {
            last_seq: Some(0),
            observed_seq: None,
        }),
    )
    .unwrap();
    assert!(app
        .take_pending("one", "fixture")
        .unwrap()
        .unwrap()
        .starts_with(b"IRUS"));
}

#[test]
fn numeric_browser_events_use_the_controls_actual_range() {
    let mut app = WebApp::<Demo>::new(Model::default(), Size::new(400.0, 300.0), 1);
    connect(&mut app, "one");
    let number = app
        .app()
        .accessibility_tree()
        .into_iter()
        .find(|node| node.value_range == Some((10.0, 100.0, 5.0)))
        .unwrap()
        .id;
    app.handle(
        "one",
        "fixture",
        &encode_events(&[ClientEvent::Slider {
            id: number,
            value: 43.0,
        }]),
    )
    .unwrap();
    assert_eq!(app.app().model.number, 45.0);
}
