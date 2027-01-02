//! Adapter seams so applications written for other Rust UI toolkits — and
//! future ones — run on IRUI without forking the core.
//!
//! Three shapes are supported natively because they are the shapes every
//! Rust GUI framework converges to:
//!
//! | Source shape | Adapter |
//! |--------------|---------|
//! | Elm (Iced): `update(model, msg)` + `view(model, ui)` | `Program` (core, `ui.rs`) |
//! | Immediate (egui/CPUI): `fn ui(&mut self, ui)` returning widget responses | `ImmediateApp` + `Immediate<T>` below |
//! | Declarative view tree (Xilem): `fn view(state) -> tree`, events handled separately | `ViewProgram` + `ViewProgramApp<T>` below |
//!
//! Floem's reactive model maps onto the core types directly: its signals are
//! IRUI `Signal<T>`s, its custom views are `CustomWidget`s hosted via
//! `Ui::custom`, and its event handlers are widget-response checks in the view.
//!
//! New backends plug into the remaining seams: text shaping via `TextSystem`,
//! rendering via `GpuDevice`, windowing via `run_windowed` (or any loop that
//! produces `FrameInput` and calls `App::frame_with`).

use crate::effect::Task;
use crate::ui::{Program, Ui};

/// Convert a custom widget's accessibility description to an AccessKit node
#[cfg(feature = "accesskit")]
fn accesskit_role(role: irui_core::tree::AccessRole) -> accesskit::Role {
    use irui_core::tree::AccessRole as R;
    match role {
        R::Button => accesskit::Role::Button,
        R::CheckBox => accesskit::Role::CheckBox,
        R::RadioButton => accesskit::Role::RadioButton,
        R::Switch => accesskit::Role::Switch,
        R::ComboBox => accesskit::Role::ComboBox,
        R::Tab => accesskit::Role::Tab,
        R::TabList => accesskit::Role::TabList,
        R::TabPanel => accesskit::Role::TabPanel,
        R::Menu => accesskit::Role::Menu,
        R::MenuItem => accesskit::Role::MenuItem,
        R::Dialog => accesskit::Role::Dialog,
        R::Heading => accesskit::Role::Heading,
        R::Link => accesskit::Role::Link,
        R::List => accesskit::Role::List,
        R::Tree => accesskit::Role::Tree,
        R::Table => accesskit::Role::Table,
        R::Slider => accesskit::Role::Slider,
        R::ProgressBar => accesskit::Role::ProgressIndicator,
        R::TextInput => accesskit::Role::TextInput,
        R::Text => accesskit::Role::Label,
        R::Generic => accesskit::Role::GenericContainer,
    }
}

/// (feature `accesskit`). The winit runner can build its platform tree from
/// `App::accessibility()` + this mapping.
#[cfg(feature = "accesskit")]
pub fn to_accesskit_node(info: &irui_core::tree::AccessInfo) -> accesskit::Node {
    let mut node = accesskit::Node::default();
    node.set_role(accesskit_role(info.role));
    node.set_label(info.label.clone());
    node
}

#[cfg(feature = "accesskit")]
fn live_accesskit_node(
    n: &irui_core::tree::AccessNode,
    scrollable: bool,
    modal: bool,
) -> accesskit::Node {
    use irui_core::tree::AccessLive as L;
    let mut node = accesskit::Node::default();
    node.set_role(accesskit_role(n.role));
    node.set_label(n.label.clone());
    if modal {
        node.set_modal();
    }
    if n.checked_mixed {
        node.set_toggled(accesskit::Toggled::Mixed);
    } else if let Some(checked) = n.checked {
        node.set_toggled(if checked {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        });
    }
    if let Some(value) = n.value {
        node.set_numeric_value(value);
        let (min, max, step) = n.value_range.unwrap_or((0.0, 1.0, 0.05));
        if min.is_finite() {
            node.set_min_numeric_value(min);
        }
        if max.is_finite() {
            node.set_max_numeric_value(max);
        }
        node.set_numeric_value_step(step);
    }
    if let Some(expanded) = n.expanded {
        node.set_expanded(expanded);
    }
    if let Some(selected) = n.selected {
        node.set_selected(selected);
    }
    if n.invalid {
        node.set_invalid(accesskit::Invalid::True);
    }
    if n.required {
        node.set_required();
    }
    match n.live {
        L::Off => {}
        L::Polite => node.set_live(accesskit::Live::Polite),
        L::Assertive => node.set_live(accesskit::Live::Assertive),
    }
    node.set_bounds(accesskit::Rect {
        x0: n.rect.x as f64,
        y0: n.rect.y as f64,
        x1: n.rect.right() as f64,
        y1: n.rect.bottom() as f64,
    });
    if n.disabled {
        node.set_disabled();
    } else {
        if n.role.is_clickable() {
            node.add_action(accesskit::Action::Click);
        }
        if n.role == irui_core::tree::AccessRole::Slider && n.value.is_some() {
            node.add_action(accesskit::Action::Increment);
            node.add_action(accesskit::Action::Decrement);
            node.add_action(accesskit::Action::SetValue);
        }
        if n.role == irui_core::tree::AccessRole::TextInput {
            node.add_action(accesskit::Action::SetValue);
        }
        if let Some(expanded) = n.expanded.filter(|_| supports_expansion(n.role)) {
            node.add_action(if expanded {
                accesskit::Action::Collapse
            } else {
                accesskit::Action::Expand
            });
        }
        if scrollable {
            node.add_action(accesskit::Action::ScrollUp);
            node.add_action(accesskit::Action::ScrollDown);
        }
        if n.focusable {
            node.add_action(accesskit::Action::Focus);
        }
    }
    node
}

#[cfg(feature = "accesskit")]
fn supports_expansion(role: irui_core::tree::AccessRole) -> bool {
    use irui_core::tree::AccessRole;
    matches!(
        role,
        AccessRole::Button | AccessRole::ComboBox | AccessRole::Menu
    )
}

/// Convert a native action into input for the addressed widget.
#[doc(hidden)]
#[cfg(feature = "accesskit")]
pub fn accesskit_widget_action<P: Program>(
    app: &crate::ui::App<P>,
    request: accesskit::ActionRequest,
) -> Option<(irui_core::core::NodeId, crate::ui::AccessValue)> {
    use crate::ui::AccessValue;
    use accesskit::{Action, ActionData};
    use irui_core::tree::AccessRole;

    if request.target_tree != accesskit::TreeId::ROOT {
        return None;
    }
    let id = request.target_node.0;
    let node = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.id == id && !node.disabled)?;
    let value = match (node.role, request.action, request.data) {
        (AccessRole::Slider, action @ (Action::Increment | Action::Decrement), _) => {
            let (lo, hi, step) = node.value_range.unwrap_or((0.0, 1.0, 0.05));
            let delta = if action == Action::Increment {
                step
            } else {
                -step
            };
            // A derived step can overflow even when the endpoint is finite.
            AccessValue::Number((node.value? + delta).max(lo).min(hi))
        }
        (AccessRole::Slider, Action::SetValue, Some(ActionData::NumericValue(value)))
            if node.value.is_some() && value.is_finite() =>
        {
            AccessValue::Number(value)
        }
        (AccessRole::TextInput, Action::SetValue, Some(ActionData::Value(value))) => {
            AccessValue::Text(value.into())
        }
        (role, action @ (Action::Expand | Action::Collapse), _)
            if supports_expansion(role) && node.expanded.is_some() =>
        {
            AccessValue::Expanded(action == Action::Expand)
        }
        (AccessRole::List, action @ (Action::ScrollUp | Action::ScrollDown), data)
            if app.access_scrollable(id) =>
        {
            AccessValue::Scroll {
                forward: action == Action::ScrollDown,
                page: matches!(
                    data,
                    Some(ActionData::ScrollUnit(accesskit::ScrollUnit::Page))
                ),
            }
        }
        _ => return None,
    };
    Some((id, value))
}

/// Build a complete AccessKit `TreeUpdate` from an app's live accessibility
/// tree (feature `accesskit`): synthetic window root (id 0) + converted
/// nodes with parent/child links + focus. This is the exact value platform
/// adapters (`accesskit_winit`, tao, baseview) consume per frame.
#[cfg(feature = "accesskit")]
pub fn build_accesskit_tree_update<P: Program>(app: &crate::ui::App<P>) -> accesskit::TreeUpdate {
    let (nodes, root_id) = (app.accessibility_tree(), accesskit::NodeId(0));
    let mut pairs = Vec::with_capacity(nodes.len() + 1);
    pairs.push((root_id, accesskit::Node::default()));
    let mut kids: irui_core::core::FastMap<Option<u64>, Vec<accesskit::NodeId>> =
        irui_core::core::FastMap::default();
    let mut focus = root_id;
    for n in &nodes {
        let id = accesskit::NodeId(n.id);
        if n.focused {
            focus = id;
        }
        pairs.push((
            id,
            live_accesskit_node(n, app.access_scrollable(n.id), app.access_modal(n.id)),
        ));
        kids.entry(n.parent).or_default().push(id);
    }
    for (id, node) in &mut pairs[1..] {
        if let Some(ch) = kids.remove(&Some(id.0)) {
            node.set_children(ch);
        }
    }
    let mut root = accesskit::Node::default();
    root.set_role(accesskit::Role::Window);
    root.set_label(app.title().to_owned());
    root.set_bounds(accesskit::Rect {
        x0: 0.0,
        y0: 0.0,
        x1: app.viewport.w as f64,
        y1: app.viewport.h as f64,
    });
    // Node bounds are logical pixels; screen readers expect physical ones.
    let scale = app.scale_factor() as f64;
    if scale != 1.0 {
        root.set_transform(accesskit::Affine::scale(scale));
    }
    if let Some(ch) = kids.remove(&None) {
        root.set_children(ch);
    }
    pairs[0] = (root_id, root);
    accesskit::TreeUpdate {
        nodes: pairs,
        focus,
        tree_id: accesskit::TreeId::ROOT,
        tree: Some(accesskit::TreeInfo {
            root: root_id,
            toolkit_name: Some("irui".into()),
            toolkit_version: Some(crate::VERSION.into()),
        }),
    }
}

/// Build an AccessKit node list (+ focused id) from an app's live
/// accessibility tree (feature `accesskit`). Platform adapters consume
/// this Vec; a full `accesskit::Tree` can be built from it by the runner.
#[cfg(feature = "accesskit")]
pub fn build_accesskit_tree<P: Program>(
    app: &crate::ui::App<P>,
) -> (
    Vec<(accesskit::NodeId, accesskit::Node)>,
    Option<accesskit::NodeId>,
) {
    let mut focus = None;
    let pairs = app
        .accessibility_tree()
        .iter()
        .map(|n| {
            let id = accesskit::NodeId(n.id);
            if n.focused {
                focus = Some(id);
            }
            (
                id,
                live_accesskit_node(n, app.access_scrollable(n.id), app.access_modal(n.id)),
            )
        })
        .collect();
    (pairs, focus)
}

/// Message type for apps that never queue messages (pure immediate mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoMsg {}

/// egui/CPUI-style application: one `ui(&mut self, ui)` method, widget
/// responses handled inline. CPUI's `App::ui(&mut self, ui: &mut Ui)` and
/// egui's per-frame closure both reduce to this shape.
pub trait ImmediateApp {
    /// Builds this frame's UI, acting on widget responses inline.
    fn ui(&mut self, ui: &mut Ui<'_, NoMsg>);
}
/// Wrap an `ImmediateApp` as a IRUI `Program` (state = the app itself).
pub struct Immediate<T>(pub T);
impl<T: ImmediateApp> Program for Immediate<T> {
    type Model = T;
    type Msg = NoMsg;
    fn update(_: &mut T, _: NoMsg) -> Task<Self::Msg> {
        Task::none()
    }
    fn view(m: &mut T, ui: &mut Ui<'_, NoMsg>) {
        T::ui(m, ui);
    }
}

/// Xilem-style declarative application: the view is a pure function of state
/// returning a widget tree description; events arrive as messages handled by
/// `event`. IRUI's retained diff plays the role of Xilem's view-tree
/// reconciliation (unchanged subtrees keep their layout via the hash cache).
pub trait ViewProgram {
    /// Application state.
    type State;
    /// Messages emitted by widgets.
    type Msg: Clone;
    /// Builds the UI from `state`. Must not change it.
    fn view(state: &Self::State, ui: &mut Ui<'_, Self::Msg>);
    /// Applies one message to `state`.
    fn event(state: &mut Self::State, msg: Self::Msg);
}
/// Wrap a `ViewProgram` as a IRUI `Program` (state = the app state).
pub struct ViewProgramApp<T: ViewProgram>(pub std::marker::PhantomData<T>);
impl<T: ViewProgram> Program for ViewProgramApp<T> {
    type Model = T::State;
    type Msg = T::Msg;
    fn update(m: &mut T::State, msg: T::Msg) -> Task<Self::Msg> {
        T::event(m, msg);
        Task::none()
    }
    fn view(m: &mut T::State, ui: &mut Ui<'_, T::Msg>) {
        T::view(m, ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::TestHarness;
    use crate::widget::Button;
    use irui_core::core::*;

    struct Counter {
        n: i32,
    }
    impl ImmediateApp for Counter {
        fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
            ui.label(format!("n={}", self.n));
            if ui.button("+") {
                self.n += 1;
            }
        }
    }

    #[test]
    fn immediate_and_view_program_adapters() {
        let mut h =
            TestHarness::<Immediate<Counter>>::new(Counter { n: 41 }, Size::new(200.0, 120.0));
        assert!(h.click_text("+") && h.app.model.n == 42 && h.texts().iter().any(|t| t == "n=42"));

        struct XC;
        #[derive(Clone)]
        enum XM {
            Inc,
        }
        struct XS {
            n: i32,
            label: Signal<String>,
        }
        impl ViewProgram for XC {
            type State = XS;
            type Msg = XM;
            fn view(s: &XS, ui: &mut Ui<'_, XM>) {
                let l = s.label.get();
                ui.column(Style::default().gap(4.0), |ui| {
                    ui.label(&l);
                    ui.add(Button::new("inc").on_press(XM::Inc));
                });
            }
            fn event(s: &mut XS, _: XM) {
                s.n += 1;
                s.label.set(format!("n={}", s.n));
            }
        }
        let mut xh = TestHarness::<ViewProgramApp<XC>>::new(
            XS {
                n: 0,
                label: Signal::new("n=0".into()),
            },
            Size::new(200.0, 120.0),
        );
        assert!(xh.texts().iter().any(|t| t == "n=0"));
        assert!(
            xh.click_text("inc") && xh.app.model.n == 1 && xh.texts().iter().any(|t| t == "n=1")
        );
    }

    #[cfg(feature = "accesskit")]
    #[test]
    fn accesskit_requests_reach_the_addressed_controls() {
        use crate::ui::{App, FrameInput, ScrollController};
        use accesskit::{Action, ActionData};
        use irui_core::tree::AccessRole;

        struct Controls(f64, String, ScrollController);
        impl ImmediateApp for Controls {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                let (_, value) = ui.slider(self.0, Style::default());
                self.0 = value;
                ui.text_input(&mut self.1, "edit", Style::default());
                ui.collapsing("section", false, |ui| ui.label("expanded text"));
                ui.virtual_scroll(
                    &mut self.2,
                    10,
                    50.0,
                    |i| i as u64,
                    |_| None,
                    |ui, i, _| ui.label(format!("row {i}")),
                );
            }
        }

        let mut app = App::<Immediate<Controls>>::new(
            Controls(0.5, String::new(), ScrollController::new(25.0)),
            Size::new(240.0, 240.0),
        );
        app.frame(&FrameInput::default());
        let deliver = |app: &mut App<Immediate<Controls>>, role, action, data| {
            let id = app
                .accessibility_tree()
                .into_iter()
                .find(|n| n.role == role)
                .unwrap()
                .id;
            let access_value = accesskit_widget_action(
                app,
                accesskit::ActionRequest {
                    action,
                    target_tree: accesskit::TreeId::ROOT,
                    target_node: accesskit::NodeId(id),
                    data,
                },
            );
            assert!(access_value.is_some());
            app.frame(&FrameInput {
                access_value,
                ..FrameInput::default()
            });
        };
        deliver(&mut app, AccessRole::Slider, Action::Increment, None);
        assert!((app.model.0 - 0.55).abs() < f64::EPSILON);
        deliver(
            &mut app,
            AccessRole::TextInput,
            Action::SetValue,
            Some(ActionData::Value("edited".into())),
        );
        assert_eq!(app.model.1, "edited");
        deliver(&mut app, AccessRole::Button, Action::Expand, None);
        assert!(app
            .accessibility_tree()
            .iter()
            .any(|n| n.label == "expanded text"));
        deliver(&mut app, AccessRole::Button, Action::Collapse, None);
        assert!(!app
            .accessibility_tree()
            .iter()
            .any(|n| n.label == "expanded text"));
        deliver(
            &mut app,
            AccessRole::List,
            Action::ScrollDown,
            Some(ActionData::ScrollUnit(accesskit::ScrollUnit::Page)),
        );
        assert_eq!(app.model.2.first_visible_row(), 2);
        deliver(&mut app, AccessRole::List, Action::ScrollUp, None);
        assert_eq!(app.model.2.first_visible_row(), 1);
    }

    #[cfg(feature = "accesskit")]
    #[test]
    fn accesskit_exports_only_supported_widget_actions() {
        use irui_core::tree::{AccessLive, AccessNode, AccessRole};
        let node = |role, expanded| AccessNode {
            id: 1,
            parent: None,
            role,
            label: "x".into(),
            rect: Rect::new(0.0, 0.0, 40.0, 20.0),
            focused: false,
            disabled: false,
            focusable: true,
            checked: None,
            checked_mixed: false,
            value: (role == AccessRole::Slider).then_some(0.5),
            value_range: None,
            expanded,
            selected: None,
            invalid: false,
            required: false,
            live: AccessLive::Off,
        };
        let dialog = node(AccessRole::Dialog, None);
        assert!(!live_accesskit_node(&dialog, false, false).is_modal());
        assert!(live_accesskit_node(&dialog, false, true).is_modal());
        let s = live_accesskit_node(&node(AccessRole::Slider, None), false, false);
        assert!(s.supports_action(accesskit::Action::Increment));
        assert!(s.supports_action(accesskit::Action::Decrement));
        assert!(s.supports_action(accesskit::Action::SetValue));

        let mut slider_without_value = node(AccessRole::Slider, None);
        slider_without_value.value = None;
        let drag_value = live_accesskit_node(&slider_without_value, false, false);
        assert!(!drag_value.supports_action(accesskit::Action::SetValue));
        assert!(!drag_value.supports_action(accesskit::Action::Increment));
        assert!(!drag_value.supports_action(accesskit::Action::Decrement));

        let t = live_accesskit_node(&node(AccessRole::TextInput, None), false, false);
        assert!(t.supports_action(accesskit::Action::SetValue));

        let closed = live_accesskit_node(&node(AccessRole::ComboBox, Some(false)), false, false);
        assert!(closed.supports_action(accesskit::Action::Expand));
        let open = live_accesskit_node(&node(AccessRole::ComboBox, Some(true)), false, false);
        assert!(open.supports_action(accesskit::Action::Collapse));

        let list = live_accesskit_node(&node(AccessRole::List, None), false, false);
        assert!(!list.supports_action(accesskit::Action::ScrollUp));
        assert!(!list.supports_action(accesskit::Action::ScrollDown));
        let scrollable = live_accesskit_node(&node(AccessRole::List, None), true, false);
        assert!(scrollable.supports_action(accesskit::Action::ScrollUp));
        assert!(scrollable.supports_action(accesskit::Action::ScrollDown));
    }
}
