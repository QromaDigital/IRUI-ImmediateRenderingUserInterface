//! Shared app lifecycle used by native-control event-loop hosts.
use crate::{ControlInput, HostError, NativeHost, Projector, MAX_PENDING};
use irui_core::core::{register_wakeup_guard, NodeId, Size, WakeupGuard};
use irui_core::tree::Kind;
use irui_frontends::ui::{AccessValue, App, FrameInput, Program};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub(crate) fn numeric_value<H: NativeHost>(
    projector: &Projector<H>,
    id: NodeId,
    normalized: f64,
) -> f64 {
    projector
        .numeric_ranges
        .get(&id)
        .map_or(normalized, |range| range.interpolate(normalized))
}

/// Operations a native-control event loop needs in addition to projection.
pub trait ControlHost: NativeHost {
    /// Current logical client size.
    fn client_size(&mut self) -> Size;
    /// False after the user closes the host window.
    fn is_open(&self) -> bool;
    /// Focused native control, if any.
    fn focused_node(&self) -> Option<NodeId>;
    /// Next native activation.
    fn next_click(&mut self) -> Option<NodeId>;
    /// Next committed text edit.
    fn next_edit(&mut self) -> Option<(NodeId, String)>;
    /// Next normalized slider position.
    fn next_value(&mut self) -> Option<(NodeId, f64)>;
    /// Next native event in delivery order. The default supports legacy hosts
    /// with separate drains; hosts with an ordered queue should override it.
    fn next_input(&mut self) -> Option<ControlInput> {
        self.next_click()
            .map(ControlInput::Click)
            .or_else(|| {
                self.next_edit()
                    .map(|(id, value)| ControlInput::Edit(id, value))
            })
            .or_else(|| {
                self.next_value()
                    .map(|(id, value)| ControlInput::Slider(id, value))
            })
    }
    /// Whether a further pump is needed to drain native events.
    fn has_pending_input(&self) -> bool {
        false
    }
    /// Whether model synchronization should wait for a queued edit.
    fn has_pending_edit(&self, _id: NodeId) -> bool {
        false
    }
    /// Configure whether the native editor obscures its text. Return false
    /// when a field cannot safely accept the raw value in that mode.
    fn set_text_masked(&mut self, _id: NodeId, masked: bool) -> bool {
        !masked
    }
    /// Synchronize the model's raw value after projection, preserving placeholders.
    fn bind_text(&mut self, id: NodeId, value: &str) -> Result<(), HostError>;
}

/// A Program connected to a live native-control projector. Platform loops call
/// pump after native events, signal/effect wakeups and scheduled deadlines.
pub struct NativeApp<P: Program, H: ControlHost> {
    _wakeup_guard: WakeupGuard,
    /// Independent application model, effects and accessibility tree.
    pub app: App<P>,
    projector: Projector<H>,
    native_focus: Option<NodeId>,
    pointer_input: FrameInput,
    pointer_owner: Option<NodeId>,
    woke: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
    #[cfg(feature = "automation")]
    automation: Option<irui_frontends::automation::Automation>,
}

impl<P: Program, H: ControlHost> NativeApp<P, H> {
    /// Connect a host and a thread-safe callback that wakes its sleeping OS loop.
    pub fn new(
        model: P::Model,
        title: &str,
        size: Size,
        host: H,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, HostError> {
        let woke = Arc::new(AtomicBool::new(true));
        let callback = Arc::new(wake);
        let post = {
            let (woke, callback) = (woke.clone(), callback.clone());
            move || {
                woke.store(true, Ordering::Release);
                callback();
            }
        };
        let wakeup_guard = register_wakeup_guard(post.clone());
        let mut app = App::new(model, size);
        app.set_title(title);
        app.set_cpu_render(false);
        app.collect_native_text_bindings();
        app.set_waker(post.clone());
        let mut native = Self {
            app,
            projector: Projector::new(host, (size.w, size.h)),
            native_focus: None,
            pointer_input: FrameInput::default(),
            pointer_owner: None,
            woke,
            wake: callback,
            #[cfg(feature = "automation")]
            automation: match irui_frontends::automation::Automation::from_env(post) {
                Some(result) => {
                    Some(result.map_err(|error| HostError::Runtime(error.to_string()))?)
                }
                None => None,
            },
            _wakeup_guard: wakeup_guard,
        };
        native.app.frame(&FrameInput::default());
        native.project()?;
        Ok(native)
    }

    /// Access the native host, for menus and embedding into an existing app.
    pub fn host(&mut self) -> &mut H {
        self.projector.host()
    }

    /// Drain bounded native input, synchronize size/focus, and project model
    /// changes. Returns false when the window or app requests a clean exit.
    pub fn pump(&mut self) -> Result<bool, HostError> {
        if !self.projector.host().is_open() || self.app.exit_requested() {
            return Ok(false);
        }
        let host = self.projector.host();
        let size = host.client_size();
        let resized = size.w > 0.0 && size.h > 0.0 && size != self.app.viewport;
        if resized {
            self.app.resize(size);
        }
        let focus = host.focused_node();
        let focus_changed = std::mem::replace(&mut self.native_focus, focus) != focus;
        if focus_changed {
            self.app.queue_native_focus(focus);
        }
        let due = self
            .app
            .wake_deadline()
            .is_some_and(|deadline| deadline <= std::time::Instant::now());
        let woke = self.woke.swap(false, Ordering::AcqRel);
        let mut changed = resized || focus_changed || woke || due;
        let mut frames = 0;
        for _ in 0..MAX_PENDING {
            let host = self.projector.host();
            let mut input = self.pointer_input.clone();
            match host.next_input() {
                Some(ControlInput::Click(id)) => input.access_click = Some(id),
                Some(ControlInput::Edit(id, value)) => {
                    input.access_value = Some((id, AccessValue::Text(value)))
                }
                Some(ControlInput::Slider(id, value)) => {
                    input.access_value = Some((
                        id,
                        AccessValue::Number(numeric_value(&self.projector, id, value)),
                    ))
                }
                Some(ControlInput::Pointer {
                    id,
                    position,
                    pressed,
                    down,
                }) => {
                    // Input was queued against the geometry still installed in the host.
                    let Some(node) = self.projector.state().get(&id) else {
                        continue;
                    };
                    if !pressed && self.pointer_owner != Some(id) {
                        continue;
                    }
                    self.pointer_owner = down.then_some(id);
                    input.mouse = Some(irui_core::core::Point::new(
                        node.rect.x + position.x,
                        node.rect.y + position.y,
                    ));
                    input.click_edge = pressed;
                    input.mouse_down = down;
                    self.pointer_input = FrameInput {
                        mouse: input.mouse,
                        mouse_down: down,
                        ..Default::default()
                    };
                }
                None => break,
            }
            self.app.frame(&input);
            changed = true;
            frames += 1;
        }
        #[cfg(feature = "automation")]
        if let Some(automation) = &self.automation {
            automation.poll_with(&mut self.app, |app, input| {
                changed |= !app.frame(input).skipped;
                frames += 1;
            });
        }
        if changed && frames == 0 {
            self.app.frame(&self.pointer_input);
        }
        if changed {
            self.project()?;
        }
        if self.has_pending_input() {
            (self.wake)();
        }
        Ok(!self.app.exit_requested())
    }

    pub(crate) fn has_pending_input(&mut self) -> bool {
        self.projector.host().has_pending_input()
    }

    fn project(&mut self) -> Result<(), HostError> {
        let snapshot = self.app.arena_snapshot();
        self.projector
            .apply_accessible_snapshot(&snapshot, &self.app.accessibility_tree());
        if let Some(id) = self.pointer_owner.filter(|id| {
            !self
                .projector
                .state()
                .get(id)
                .is_some_and(|node| node.kind == Kind::Custom)
        }) {
            self.pointer_owner = None;
            self.pointer_input = FrameInput::default();
            self.app.cancel_pointer_capture(id);
        }
        for node in &snapshot {
            if let Some((value, masked)) = self.app.native_text_binding(node.id) {
                let host = self.projector.host();
                if !host.has_pending_edit(node.id) && host.set_text_masked(node.id, masked) {
                    host.bind_text(node.id, value)?;
                }
            }
        }
        for (id, image) in self
            .app
            .projected_images_where(|id| {
                self.projector
                    .state()
                    .get(&id)
                    .is_some_and(|node| node.kind == Kind::Custom)
            })
            .map_err(|error| HostError::Runtime(error.into()))?
        {
            self.projector.install_image(id, image)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ControlEvents;
    use irui_core::tree::Kind;
    use irui_frontends::{effect::Task, ui::Ui};

    #[test]
    fn native_image_installation_tracks_pixels_and_widget_lifetime() {
        use irui_core::render::ImageData;

        #[derive(Default)]
        struct CountingHost(usize);
        impl NativeHost for CountingHost {
            fn upsert(&mut self, _: &irui_core::tree::NodeSnapshot) {}
            fn remove(&mut self, _: NodeId) {}
            fn set_custom_image(&mut self, _: NodeId, _: &ImageData) -> Result<(), HostError> {
                self.0 += 1;
                Ok(())
            }
        }

        let mut projector = Projector::new(CountingHost::default(), (1.0, 1.0));
        let canvas = irui_core::tree::NodeSnapshot {
            id: 1,
            parent: None,
            sibling_index: 0,
            kind: Kind::Custom,
            text: String::new(),
            rect: irui_core::core::Rect::new(0.0, 0.0, 1.0, 1.0),
            style: Default::default(),
            value: 0.0,
            checked: false,
        };
        let pixel = |value| ImageData::new(1, 1, vec![value, 0, 0, 255]).unwrap();
        projector.apply_snapshot(std::slice::from_ref(&canvas));
        projector.install_image(1, pixel(1)).unwrap();
        projector.install_image(1, pixel(1)).unwrap();
        assert_eq!(projector.host().0, 1);
        projector.install_image(1, pixel(2)).unwrap();
        assert_eq!(projector.host().0, 2);

        projector.apply_snapshot(&[]);
        projector.apply_snapshot(&[canvas]);
        projector.install_image(1, pixel(2)).unwrap();
        assert_eq!(projector.host().0, 3);
    }

    struct Demo;
    struct Model {
        count: u32,
        text: String,
        submitted: String,
    }
    impl Program for Demo {
        type Model = Model;
        type Msg = ();
        fn update(model: &mut Model, _: ()) -> Task<()> {
            model.count += 1;
            model.submitted.clone_from(&model.text);
            Task::none()
        }
        fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
            if ui.button("Increment") {
                ui.pending.push(());
            }
            ui.label(format!("Count {}", model.count));
            ui.memo(1, 0, |ui| {
                ui.password_input(&mut model.text, "Placeholder", Default::default());
                if ui.last_focused() {
                    ui.label("Native focus is active");
                }
            });
            ui.text_input(&mut String::new(), "Second field", Default::default());
        }
    }
    struct Host {
        size: Size,
        events: ControlEvents,
        masked: std::collections::BTreeMap<NodeId, bool>,
        values: std::collections::BTreeMap<NodeId, String>,
        is_open: bool,
        focus: Option<NodeId>,
    }
    impl NativeHost for Host {
        fn set_custom_image(
            &mut self,
            _: NodeId,
            _: &irui_core::render::ImageData,
        ) -> Result<(), HostError> {
            Ok(())
        }
        fn upsert(&mut self, _: &irui_core::tree::NodeSnapshot) {}
        fn remove(&mut self, _: NodeId) {}
    }
    impl ControlHost for Host {
        fn client_size(&mut self) -> Size {
            self.size
        }
        fn is_open(&self) -> bool {
            self.is_open
        }
        fn focused_node(&self) -> Option<NodeId> {
            self.focus
        }
        fn next_click(&mut self) -> Option<NodeId> {
            self.events.next_click()
        }
        fn next_edit(&mut self) -> Option<(NodeId, String)> {
            self.events.next_edit()
        }
        fn next_value(&mut self) -> Option<(NodeId, f64)> {
            None
        }
        fn next_input(&mut self) -> Option<ControlInput> {
            self.events.next_input()
        }
        fn has_pending_input(&self) -> bool {
            self.events.has_pending_input()
        }
        fn has_pending_edit(&self, id: NodeId) -> bool {
            self.events.has_pending_edit(id)
        }
        fn set_text_masked(&mut self, id: NodeId, masked: bool) -> bool {
            self.masked.insert(id, masked);
            true
        }
        fn bind_text(&mut self, id: NodeId, value: &str) -> Result<(), HostError> {
            self.values.insert(id, value.into());
            self.events.bind_edit(2, id);
            Ok(())
        }
    }
    #[test]
    fn normalized_canvas_input_uses_the_installed_numeric_domain() {
        use irui_core::creative_models::KnobState;
        struct Knob;
        impl Program for Knob {
            type Model = KnobState;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                ui.knob("Level", model, Default::default());
            }
        }

        let size = Size::new(100.0, 100.0);
        let host = Host {
            size,
            events: Default::default(),
            masked: Default::default(),
            values: Default::default(),
            is_open: true,
            focus: None,
        };
        let mut native =
            NativeApp::<Knob, _>::new(KnobState::new(10.0, 100.0, 0.5), "knob", size, host, || {})
                .unwrap();
        let id = native.app.projected_images().unwrap()[0].0;
        native.host().events.register(7, Kind::Slider, id);
        native.host().events.slider_moved(7, 0.75);
        native.pump().unwrap();
        assert_eq!(native.app.model.value, 0.75);
    }

    #[test]
    fn native_canvas_capture_survives_background_frames_and_releases_in_order() {
        use irui_core::{
            core::{Point, Rect},
            render::DisplayItem,
            tree::{CustomWidget, WidgetEvent},
        };
        use std::{cell::RefCell, rc::Rc};
        type Events = Rc<RefCell<Vec<WidgetEvent>>>;
        struct Canvas(Events);
        impl CustomWidget for Canvas {
            fn measure(&self, _: Size) -> Size {
                Size::new(64.0, 64.0)
            }
            fn paint(&self, _: Rect, _: &mut Vec<DisplayItem>) {}
            fn on_event(&self, _: Rect, event: &WidgetEvent) -> bool {
                self.0.borrow_mut().push(*event);
                true
            }
        }
        struct Capture;
        impl Program for Capture {
            type Model = (Events, bool, f32);
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view((events, visible, offset): &mut Self::Model, ui: &mut Ui<'_, ()>) {
                ui.row(Default::default(), |ui| {
                    ui.spacer(irui_core::core::Style::default().size(*offset, 1.0));
                    if *visible {
                        ui.custom(Box::new(Canvas(events.clone())), Default::default());
                    }
                });
            }
        }
        let events = Rc::new(RefCell::new(Vec::new()));
        let host = Host {
            size: Size::new(100.0, 100.0),
            events: Default::default(),
            masked: Default::default(),
            values: Default::default(),
            is_open: true,
            focus: None,
        };
        let mut native = NativeApp::<Capture, _>::new(
            (events.clone(), true, 0.0),
            "capture",
            Size::new(100.0, 100.0),
            host,
            || {},
        )
        .unwrap();
        let id = native.app.projected_images().unwrap()[0].0;
        native.host().events.register(7, Kind::Custom, id);
        native
            .host()
            .events
            .pointer(7, Point::new(10.0, 10.0), true, true);
        native.pump().unwrap();
        native.woke.store(true, Ordering::Release);
        native.pump().unwrap();
        assert!(!events.borrow().iter().any(|event| event.released));
        let rect = native
            .app
            .arena_snapshot()
            .into_iter()
            .find(|node| node.id == id)
            .unwrap()
            .rect;
        native
            .host()
            .events
            .pointer(7, Point::new(100.0, -20.0), false, true);
        native.pump().unwrap();
        assert!(events
            .borrow()
            .iter()
            .any(|event| event.mouse == Some(Point::new(rect.x + 100.0, rect.y - 20.0))));
        for x in 11..100 {
            native
                .host()
                .events
                .pointer(7, Point::new(x as f32, 20.0), false, true);
        }
        native
            .host()
            .events
            .pointer(7, Point::new(30.0, 20.0), false, false);
        native.pump().unwrap();
        assert!(events.borrow().iter().any(|event| event.dragging));
        assert!(events.borrow().iter().any(|event| event.released));

        native
            .host()
            .events
            .pointer(7, Point::new(10.0, 10.0), true, true);
        native.pump().unwrap();
        native.app.model.1 = false;
        native.woke.store(true, Ordering::Release);
        native.pump().unwrap();
        assert!(native.pointer_owner.is_none());
        assert!(!native.pointer_input.mouse_down);

        events.borrow_mut().clear();
        native.app.model.1 = true;
        native.woke.store(true, Ordering::Release);
        native.pump().unwrap();
        assert_eq!(native.app.projected_images().unwrap()[0].0, id);
        native
            .host()
            .events
            .pointer(7, Point::new(20.0, 20.0), false, true);
        native.pump().unwrap();
        assert!(events.borrow().is_empty());
        assert!(!native.pointer_input.mouse_down);

        native
            .host()
            .events
            .pointer(7, Point::new(10.0, 10.0), true, true);
        native.pump().unwrap();
        let origin = native.projector.state()[&id].rect;
        native.app.model.2 = 20.0;
        native
            .host()
            .events
            .pointer(7, Point::new(20.0, 20.0), false, true);
        native
            .host()
            .events
            .pointer(7, Point::new(30.0, 20.0), false, false);
        native.pump().unwrap();
        assert!(
            events
                .borrow()
                .iter()
                .rev()
                .find(|event| event.released)
                .is_some_and(
                    |event| event.mouse == Some(Point::new(origin.x + 30.0, origin.y + 20.0))
                )
        );
    }

    #[test]
    fn native_app_drains_controls_preserves_raw_text_resizes_and_sleeps() {
        let size = Size::new(400.0, 240.0);
        let host = Host {
            size,
            events: ControlEvents::default(),
            masked: Default::default(),
            values: Default::default(),
            is_open: true,
            focus: None,
        };
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let wake_count = wakes.clone();
        let mut native = NativeApp::<Demo, _>::new(
            Model {
                count: 0,
                text: "secret".into(),
                submitted: String::new(),
            },
            "Fixture",
            size,
            host,
            move || {
                wake_count.fetch_add(1, Ordering::Relaxed);
            },
        )
        .unwrap();
        native.pump().unwrap();
        native.pump().unwrap();
        let frames = native.app.stats.frames;
        native.pump().unwrap();
        assert_eq!(native.app.stats.frames, frames);
        let nodes = native.app.accessibility_tree();
        let button = nodes
            .iter()
            .find(|node| node.label == "Increment")
            .unwrap()
            .id;
        let field = nodes
            .iter()
            .find(|node| node.role == irui_core::tree::AccessRole::TextInput)
            .unwrap()
            .id;
        native.host().focus = Some(field);
        native.pump().unwrap();
        assert!(native
            .app
            .arena_snapshot()
            .iter()
            .any(|node| node.text == "Native focus is active"));
        let frames = native.app.stats.frames;
        native.pump().unwrap();
        assert_eq!(native.app.stats.frames, frames);
        let second = nodes
            .iter()
            .find(|node| node.label == "Second field")
            .unwrap()
            .id;
        native.host().focus = Some(second);
        native.pump().unwrap();
        assert!(!native
            .app
            .arena_snapshot()
            .iter()
            .any(|node| node.text == "Native focus is active"));
        assert!(native.host().masked[&field]);
        assert_eq!(native.host().values[&field], "secret");
        assert_eq!(
            native
                .app
                .arena_snapshot()
                .into_iter()
                .find(|node| node.id == field)
                .unwrap()
                .text,
            "••••••"
        );
        let host = native.host();
        host.events.register(1, Kind::Button, button);
        host.events.register(2, Kind::TextInput, field);
        host.events.bind_edit(2, field);
        for _ in 0..MAX_PENDING {
            host.events.click(1);
        }
        host.events.text_edited(2, "secret日".into());
        native.pump().unwrap();
        assert_eq!(native.app.model.count, MAX_PENDING as u32);
        assert_eq!(native.app.model.text, "secret");
        assert!(native.has_pending_input());
        assert!(wakes.load(Ordering::Relaxed) > 0);

        native.host().events.click(1);
        native.host().events.text_edited(2, "secret日本".into());
        native.pump().unwrap();
        assert_eq!(native.app.model.count, MAX_PENDING as u32 + 1);
        assert_eq!(native.app.model.submitted, "secret日");
        assert_eq!(native.app.model.text, "secret日本");
        assert_eq!(native.host().values[&field], "secret日本");
        native.host().size = Size::new(600.0, 300.0);
        native.pump().unwrap();
        assert_eq!(native.app.viewport, Size::new(600.0, 300.0));
        native.host().is_open = false;
        assert!(!native.pump().unwrap());

        let signal = irui_core::core::Signal::new(0);
        let before = wakes.load(Ordering::Relaxed);
        signal.set(1);
        assert_eq!(wakes.load(Ordering::Relaxed), before + 1);
        drop(native);
        signal.set(2);
        assert_eq!(wakes.load(Ordering::Relaxed), before + 1);
    }
}
