use irui_core::{core::*, tree::AccessRole, EditHistoryRetention};
use irui_frontends::{effect::Task, ui::*};

struct Controls;
struct Model {
    check: CheckState,
    number: f64,
    number_range: (f64, f64),
    number_step: f64,
    text: String,
    visible: bool,
}
impl Program for Controls {
    type Model = Model;
    type Msg = ();
    fn update(_: &mut Model, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
        ui.tri_checkbox(&mut model.check, "Select all");
        let (min, max) = model.number_range;
        ui.drag_value(
            &mut model.number,
            min,
            max,
            model.number_step,
            " kg",
            Style::default(),
        );
        if model.visible {
            ui.key(42);
            ui.text_input(&mut model.text, "Name", Style::default());
        }
    }
}
fn harness() -> TestHarness<Controls> {
    let mut harness = TestHarness::new(
        Model {
            check: CheckState::Indeterminate,
            number: 25.0,
            number_range: (10.0, 100.0),
            number_step: 5.0,
            text: String::new(),
            visible: true,
        },
        Size::new(400.0, 240.0),
    );
    harness.frame(&FrameInput::default());
    harness
}

#[test]
fn mixed_checkbox_is_keyboard_operable_and_exports_its_state() {
    let mut h = harness();
    let node = h.get_by_role(AccessRole::CheckBox, "Select all");
    assert!(node.checked_mixed && node.focusable);
    h.app.set_focus_by_id(Some(node.id));
    h.press(KeyAction::Space);
    assert_eq!(h.app.model.check, CheckState::Checked);
    let node = h.get_by_role(AccessRole::CheckBox, "Select all");
    assert_eq!(node.checked, Some(true));
    assert!(!node.checked_mixed);
    h.press(KeyAction::Space);
    assert_eq!(h.app.model.check, CheckState::Unchecked);
}

#[test]
fn numeric_access_requests_snap_and_clamp_in_the_real_range() {
    let mut h = harness();
    let node = h.get_by_role(AccessRole::Slider, "25 kg");
    assert_eq!(node.value, Some(25.0));
    assert_eq!(node.value_range, Some((10.0, 100.0, 5.0)));
    for (request, expected) in [(43.0, 45.0), (999.0, 100.0), (-5.0, 10.0)] {
        h.frame(&FrameInput {
            access_value: Some((node.id, AccessValue::Number(request))),
            ..Default::default()
        });
        assert_eq!(h.app.model.number, expected);
    }
    #[cfg(feature = "accesskit")]
    {
        let request = accesskit::ActionRequest {
            action: accesskit::Action::Increment,
            target_tree: accesskit::TreeId::ROOT,
            target_node: accesskit::NodeId(node.id),
            data: None,
        };
        let access_value = irui_frontends::extend::accesskit_widget_action(&h.app, request);
        h.frame(&FrameInput {
            access_value,
            ..Default::default()
        });
        assert_eq!(h.app.model.number, 15.0);
        let update = irui_frontends::extend::build_accesskit_tree_update(&h.app);
        let node = &update
            .nodes
            .iter()
            .find(|(id, _)| id.0 == node.id)
            .unwrap()
            .1;
        assert_eq!(node.min_numeric_value(), Some(10.0));
        assert_eq!(node.max_numeric_value(), Some(100.0));
    }
}

#[test]
fn numeric_access_requests_snap_with_no_lower_bound() {
    let mut h = harness();
    let id = h.get_by_role(AccessRole::Slider, "25 kg").id;
    h.app.model.number_range = (f64::NEG_INFINITY, f64::INFINITY);
    h.frame(&FrameInput {
        access_value: Some((id, AccessValue::Number(43.0))),
        ..Default::default()
    });
    assert_eq!(h.app.model.number, 45.0);
}

#[test]
fn numeric_access_value_matches_the_normalized_readout() {
    let mut h = harness();
    for (raw, label, expected) in [(43.0, "45 kg", 45.0), (f64::NAN, "10 kg", 10.0)] {
        h.app.model.number = raw;
        h.frame(&FrameInput::default());
        let node = h.get_by_role(AccessRole::Slider, label);
        assert_eq!(node.value, Some(expected));
        assert_eq!(h.app.model.number.to_bits(), raw.to_bits());
    }
}

#[test]
fn undo_survives_hiding_only_with_an_explicit_retention_policy() {
    for (policy, expected) in [
        (EditHistoryRetention::DropImmediately, "typed"),
        (EditHistoryRetention::KeepFrames(3), ""),
        (EditHistoryRetention::KeepAlways, ""),
    ] {
        let mut h = harness();
        h.app.set_edit_history_retention(policy);
        h.type_text("typed");
        assert_eq!(h.app.model.text, "typed");
        h.app.model.visible = false;
        h.frame(&FrameInput::default());
        h.app.model.visible = true;
        h.frame(&FrameInput::default());
        let field = h
            .app
            .accessibility_tree()
            .into_iter()
            .find(|n| n.role == AccessRole::TextInput)
            .unwrap();
        h.app.set_focus_by_id(Some(field.id));
        h.command(irui_core::text_edit::EditCommand::Undo);
        assert_eq!(h.app.model.text, expected, "{policy:?}");
    }
}

#[test]
fn numeric_accessibility_matches_the_display_and_recovers_nonfinite_models() {
    let mut h = harness();
    for (raw, expected, label) in [(43.0, 45.0, "45 kg"), (f64::NAN, 10.0, "10 kg")] {
        h.app.model.number = raw;
        h.frame(&FrameInput::default());
        let node = h.get_by_role(AccessRole::Slider, label);
        assert_eq!(node.value, Some(expected));
        #[cfg(feature = "accesskit")]
        {
            let access_value = irui_frontends::extend::accesskit_widget_action(
                &h.app,
                accesskit::ActionRequest {
                    action: accesskit::Action::Increment,
                    target_tree: accesskit::TreeId::ROOT,
                    target_node: accesskit::NodeId(node.id),
                    data: None,
                },
            );
            h.frame(&FrameInput {
                access_value,
                ..Default::default()
            });
            assert_eq!(h.app.model.number, expected + 5.0);
        }
    }
}

#[cfg(feature = "accesskit")]
#[test]
fn overflowing_accesskit_steps_reach_finite_bounds() {
    use accesskit::{Action, ActionData, ActionRequest, NodeId, TreeId};
    use irui_frontends::extend::accesskit_widget_action;

    for (lo, hi, start, action, expected) in [
        (0.0, 1.5e308, 1e308, Action::Increment, 1.5e308),
        (-1.5e308, -1e308, -1e308, Action::Decrement, -1.5e308),
    ] {
        let mut h = harness();
        let id = h.get_by_role(AccessRole::Slider, "25 kg").id;
        h.app.model.number = start;
        h.app.model.number_range = (lo, hi);
        h.app.model.number_step = 1e308;
        h.frame(&FrameInput::default());
        let request = |action, data| ActionRequest {
            action,
            data,
            target_tree: TreeId::ROOT,
            target_node: NodeId(id),
        };
        assert!(accesskit_widget_action(
            &h.app,
            request(
                Action::SetValue,
                Some(ActionData::NumericValue(f64::INFINITY))
            ),
        )
        .is_none());
        let access_value = accesskit_widget_action(&h.app, request(action, None));
        h.frame(&FrameInput {
            access_value,
            ..Default::default()
        });
        assert_eq!(h.app.model.number, expected);
    }
}
