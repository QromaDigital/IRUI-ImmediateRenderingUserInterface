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

#[test]
fn real_roles_and_states_are_exported() {
    #[derive(Default)]
    struct State {
        on: bool,
        tab: usize,
        choice: usize,
        text: String,
    }
    view_app!(Rich, State, |m, ui| {
        ui.toggle(&mut m.on, "Sync");
        ui.tabs(&mut m.tab, &["Home", "About"]);
        ui.collapsing("Details", true, |ui| {
            ui.combo_box(&mut m.choice, &["One", "Two"]);
        });
        ui.menu_button("File", |ui| {
            ui.menu_item("Open");
        });
        ui.text_input(&mut m.text, "Email", Style::default());
        ui.set_invalid_last(true);
        ui.set_required_last(true);
        ui.label("Saved");
        ui.announce_last(irui_core::tree::AccessLive::Polite);
    });

    let mut h = TestHarness::<Rich>::new(State::default(), Size::new(400.0, 320.0));
    h.frame(&FrameInput::default());
    let tree = h.app.accessibility_tree();

    let find = |role, label: &str| {
        tree.iter()
            .find(|n| n.role == role && n.label.starts_with(label))
            .unwrap_or_else(|| panic!("missing {role:?} {label:?} in {tree:?}"))
    };

    assert_eq!(find(AccessRole::Switch, "Sync").role, AccessRole::Switch);
    assert_eq!(find(AccessRole::Tab, "Home").selected, Some(true));
    assert_eq!(find(AccessRole::Tab, "About").selected, Some(false));
    assert_eq!(find(AccessRole::Button, "Details").expanded, Some(true));
    assert_eq!(find(AccessRole::ComboBox, "One").expanded, Some(false));
    assert_eq!(find(AccessRole::Menu, "File").expanded, Some(false));

    let email = find(AccessRole::TextInput, "Email");
    assert!(email.invalid && email.required);

    let live = find(AccessRole::Text, "Saved");
    assert_eq!(live.live, irui_core::tree::AccessLive::Polite);
}
