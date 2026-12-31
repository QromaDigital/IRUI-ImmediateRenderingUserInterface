//! Shared app lifecycle used by native-control event-loop hosts.
use crate::{HostError, NativeHost, Projector, MAX_PENDING};
use irui_core::core::{Color, NodeId, Size};
use irui_core::tree::Kind;
use irui_frontends::ui::{AccessValue, App, FrameInput, Program, PLACEHOLDER_FG};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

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
    /// Synchronize the model's raw value after projection, preserving placeholders.
    fn bind_text(&mut self, id: NodeId, value: &str) -> Result<(), HostError>;
}

/// A Program connected to a live native-control projector. Platform loops call
/// pump after native events, signal/effect wakeups and scheduled deadlines.
pub struct NativeApp<P: Program, H: ControlHost> {
    /// Independent application model, effects and accessibility tree.
    pub app: App<P>,
    projector: Projector<H>,
    woke: Arc<AtomicBool>,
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
        irui_core::core::register_wakeup(post.clone());
        let mut app = App::new(model, size);
        app.set_title(title);
        app.set_cpu_render(false);
        app.set_waker(post.clone());
        let mut native = Self {
            app,
            projector: Projector::new(host, (size.w, size.h)),
            woke,
            #[cfg(feature = "automation")]
            automation: match irui_frontends::automation::Automation::from_env(post) {
                Some(result) => {
                    Some(result.map_err(|error| HostError::Runtime(error.to_string()))?)
                }
                None => None,
            },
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
        self.app.set_focus_by_id(focus);
        let due = self
            .app
            .wake_deadline()
            .is_some_and(|deadline| deadline <= std::time::Instant::now());
        let mut changed = resized || self.woke.swap(false, Ordering::AcqRel) || due;
        let mut frames = 0;
        for _ in 0..MAX_PENDING {
            let host = self.projector.host();
            let mut input = FrameInput::default();
            if let Some(id) = host.next_click() {
                input.access_click = Some(id);
            } else if let Some((id, value)) = host.next_edit() {
                input.access_value = Some((id, AccessValue::Text(value)));
            } else if let Some((id, value)) = host.next_value() {
                input.access_value = Some((id, AccessValue::Number(value)));
            } else {
                break;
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
            self.app.frame(&FrameInput::default());
        }
        if changed {
            self.project()?;
        }
        Ok(!self.app.exit_requested())
    }

    fn project(&mut self) -> Result<(), HostError> {
        let snapshot = self.app.arena_snapshot();
        self.projector.apply_snapshot(&snapshot);
        for node in snapshot.iter().filter(|node| node.kind == Kind::TextInput) {
            let value = if node.style.fg == Color::from_hex(PLACEHOLDER_FG) {
                ""
            } else {
                &node.text
            };
            self.projector.host().bind_text(node.id, value)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use irui_frontends::{effect::Task, ui::Ui};
    use std::collections::VecDeque;

    struct Demo;
    struct Model {
        count: u32,
        text: String,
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
            ui.label(format!("Count {}", model.count));
            ui.text_input(&mut model.text, "Placeholder", Default::default());
        }
    }
    struct Host {
        size: Size,
        clicks: VecDeque<NodeId>,
        edits: VecDeque<(NodeId, String)>,
        values: std::collections::BTreeMap<NodeId, String>,
        is_open: bool,
    }
    impl NativeHost for Host {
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
            None
        }
        fn next_click(&mut self) -> Option<NodeId> {
            self.clicks.pop_front()
        }
        fn next_edit(&mut self) -> Option<(NodeId, String)> {
            self.edits.pop_front()
        }
        fn next_value(&mut self) -> Option<(NodeId, f64)> {
            None
        }
        fn bind_text(&mut self, id: NodeId, value: &str) -> Result<(), HostError> {
            self.values.insert(id, value.into());
            Ok(())
        }
    }
    #[test]
    fn native_app_drains_controls_preserves_raw_text_resizes_and_sleeps() {
        let size = Size::new(400.0, 240.0);
        let host = Host {
            size,
            clicks: VecDeque::new(),
            edits: VecDeque::new(),
            values: Default::default(),
            is_open: true,
        };
        let mut native = NativeApp::<Demo, _>::new(
            Model {
                count: 0,
                text: String::new(),
            },
            "Fixture",
            size,
            host,
            || {},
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
        assert_eq!(native.host().values[&field], "");
        native.host().clicks.extend([button, button]);
        native.host().edits.push_back((field, "日本語".into()));
        native.pump().unwrap();
        native.pump().unwrap();
        assert_eq!(native.app.model.count, 2);
        assert_eq!(native.app.model.text, "日本語");
        assert_eq!(native.host().values[&field], "日本語");
        native.host().size = Size::new(600.0, 300.0);
        native.pump().unwrap();
        assert_eq!(native.app.viewport, Size::new(600.0, 300.0));
        native.host().is_open = false;
        assert!(!native.pump().unwrap());
    }
}
