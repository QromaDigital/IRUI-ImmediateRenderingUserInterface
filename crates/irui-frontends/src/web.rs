//! One app shared by bounded browser sessions. A transport feeds binary IRUE
//! events, IRUW wheel input, IRUK shortcuts, or IRUR resync requests into `handle`, then drains `take_pending` for
//! each connection. Full snapshots prefix the normal frame with `IRUS`.
//! The frame is IRUF (semantics wrapping an IRUI patch) or IRUG (graphics
//! wrapping IRUF). Hosts pump on wake notifications and actual
//! app deadlines, so effects do not depend on further browser input.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Instant;

use crate::ui::{AccessValue, App, FrameInput, Program};
use irui_backend_web::controls::{
    BrowserFrame, ControlState, COLLAPSED, DISABLED, EXPANDED, FOCUSABLE, INVALID, LIVE_ASSERTIVE,
    LIVE_POLITE, MAX_CONTROL_STRING_BYTES, MIXED, MODAL, MULTILINE, PASSWORD, PASSWORD_EMPTY,
    RADIO_GROUP, REQUIRED, SELECTED, UNSELECTED,
};
use irui_backend_web::{
    diff,
    graphics::{CanvasImage, GraphicsFrame},
    liveview::*,
    session::SessionStore,
};
use irui_core::{
    core::*,
    tree::{AccessRole, NodeSnapshot},
};

/// Rejected connection, input or scene operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebError {
    /// The session is unknown, unauthorized, duplicated, or capacity is reached.
    Session,
    /// Invalid, oversized or unsupported input. No unchecked event is delivered.
    Input(String),
}
impl fmt::Display for WebError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session => f.write_str("session unavailable or unauthorized"),
            Self::Input(message) => write!(f, "invalid browser input: {message}"),
        }
    }
}
impl std::error::Error for WebError {}

#[derive(Default)]
struct WakeState {
    pending: AtomicBool,
    hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}
impl WakeState {
    fn notify(&self) {
        if !self.pending.swap(true, Ordering::AcqRel) {
            let hook = self
                .hook
                .lock()
                .expect("browser wake hook poisoned")
                .clone();
            if let Some(hook) = hook {
                hook();
            }
        }
    }
}

/// App driver for WebSocket or another binary transport. The transport owns
/// origin validation, connection limits/timeouts, and its credential storage.
pub struct WebApp<P: Program> {
    _wake_guard: WakeupGuard,
    app: App<P>,
    wake: Arc<WakeState>,
    sessions: SessionStore,
    resync: BTreeSet<String>,
    password_acks: BTreeMap<String, u64>,
    previous: Vec<NodeSnapshot>,
    viewport: (f32, f32),
    controls: Vec<ControlState>,
    images: Result<Vec<CanvasImage>, &'static str>,
    has_graphics: bool,
    pointer_owner: Option<(String, Option<NodeId>)>,
    scene_pointer_enabled: bool,
    pointer_position: Option<Point>,
}
impl<P: Program> WebApp<P> {
    /// Build the initial scene, with no redundant CPU framebuffer.
    pub fn new(model: P::Model, viewport: Size, max_sessions: usize) -> Self {
        let mut app = App::<P>::new(model, viewport);
        let wake = Arc::new(WakeState::default());
        let signal_wake = wake.clone();
        let wake_guard = register_wakeup_guard(move || signal_wake.notify());
        let effect_wake = wake.clone();
        app.set_waker(move || effect_wake.notify());
        app.set_cpu_render(false);
        app.collect_native_text_bindings();
        app.frame(&FrameInput::default());
        let previous = app.arena_snapshot();
        let mut driver = Self {
            _wake_guard: wake_guard,
            app,
            wake,
            sessions: SessionStore::new(max_sessions),
            resync: BTreeSet::new(),
            password_acks: BTreeMap::new(),
            previous,
            viewport: (viewport.w, viewport.h),
            controls: Vec::new(),
            images: Ok(Vec::new()),
            has_graphics: false,
            pointer_owner: None,
            scene_pointer_enabled: false,
            pointer_position: None,
        };
        driver.controls = driver.collect_controls();
        driver.images = driver.collect_images();
        driver.has_graphics = driver
            .images
            .as_ref()
            .is_ok_and(|images| !images.is_empty());
        driver
    }

    /// Read app state for diagnostics. Mutations should go through `update`.
    pub fn app(&self) -> &App<P> {
        &self.app
    }

    /// Allow authorized clients to send pointer gestures in scene coordinates.
    /// Enable only when the sessions may interact with the full application scene.
    pub fn enable_scene_pointer(&mut self) {
        self.scene_pointer_enabled = true;
    }

    /// Install the host's thread-safe wake notification. The host should run
    /// `pump` when notified or when `wake_deadline` is due, then drain clients.
    pub fn set_waker(&mut self, callback: impl Fn() + Send + Sync + 'static) {
        let callback: Arc<dyn Fn() + Send + Sync> = Arc::new(callback);
        *self.wake.hook.lock().expect("browser wake hook poisoned") = Some(callback.clone());
        if self.wake.pending.load(Ordering::Acquire) {
            callback();
        }
    }

    /// Next actual timer/animation deadline, or now when background work is ready.
    /// None means the host can sleep until input or its wake callback.
    pub fn wake_deadline(&self) -> Option<Instant> {
        if self.wake.pending.load(Ordering::Acquire) {
            Some(Instant::now())
        } else {
            self.app.wake_deadline()
        }
    }

    /// Advance ready effects, signals and timers without requiring client input.
    /// Idle calls do not run views. Work is bounded to a frame and one settle frame.
    pub fn pump(&mut self) -> bool {
        let ready = self.wake.pending.swap(false, Ordering::AcqRel);
        let due = self
            .app
            .wake_deadline()
            .is_some_and(|deadline| deadline <= Instant::now());
        if !ready && !due {
            return false;
        }
        self.app.frame(&self.idle_input());
        if self.app.needs_message_settle() {
            self.app.frame(&self.idle_input());
        }
        self.publish();
        true
    }

    /// Run an application mutation, settle its view, and publish the difference.
    pub fn update(&mut self, update: impl FnOnce(&mut App<P>)) {
        self.wake.pending.store(false, Ordering::Release);
        update(&mut self.app);
        self.app.frame(&self.idle_input());
        self.app.frame(&self.idle_input());
        self.publish();
    }

    /// Register one authorized client. Its first delivery is a full snapshot.
    pub fn connect(&mut self, id: &str, token: &str) -> Result<(), WebError> {
        if self.previous.len() > 4096 {
            return Err(WebError::Input(
                "scene exceeds 4096-node browser budget".into(),
            ));
        }
        if id.len() > 256 || token.len() > 1024 || !self.sessions.create(id, token) {
            return Err(WebError::Session);
        }
        self.resync.insert(id.into());
        Ok(())
    }

    /// Remove a session and its pending queue.
    pub fn disconnect(&mut self, id: &str, token: &str) -> Result<(), WebError> {
        self.authorize(id, token)?;
        self.sessions.remove(id);
        self.resync.remove(id);
        self.password_acks.remove(id);
        if self
            .pointer_owner
            .as_ref()
            .is_some_and(|(owner, _)| owner == id)
        {
            self.pointer_owner = None;
            self.pointer_position = None;
            self.app.frame(&self.idle_input());
            self.publish();
        }
        Ok(())
    }

    fn authorize(&mut self, id: &str, token: &str) -> Result<(), WebError> {
        self.sessions
            .get_authorized(id, token)
            .map(|_| ())
            .ok_or(WebError::Session)
    }

    /// Handle a resync request or up to 64 input events. Invalid node IDs, roles,
    /// disabled controls, non-finite slider values and oversized input are errors.
    pub fn handle(&mut self, id: &str, token: &str, bytes: &[u8]) -> Result<(), WebError> {
        self.authorize(id, token)?;
        if bytes.len() > 1024 * 1024 {
            return Err(WebError::Input("message exceeds 1 MiB".into()));
        }
        if bytes.starts_with(b"IRUR") {
            decode_resync_request(bytes).map_err(|error| WebError::Input(error.to_string()))?;
            if self
                .pointer_owner
                .as_ref()
                .is_some_and(|(owner, _)| owner == id)
            {
                self.pointer_owner = None;
                self.app.frame(&self.idle_input());
                self.publish();
            }
            self.resync.insert(id.into());
            return Ok(());
        }
        if bytes.starts_with(b"IRUW") || bytes.starts_with(b"IRUK") {
            return self.handle_extended_input(bytes);
        }
        if bytes.starts_with(b"IRUV") {
            if !self.scene_pointer_enabled {
                return Err(WebError::Input("scene pointer is disabled".into()));
            }
            let [b'I', b'R', b'U', b'V', 1, x0, x1, x2, x3, y0, y1, y2, y3, flags] = bytes else {
                return Err(WebError::Input("invalid scene pointer frame".into()));
            };
            let x = f32::from_le_bytes([*x0, *x1, *x2, *x3]);
            let y = f32::from_le_bytes([*y0, *y1, *y2, *y3]);
            if !matches!(flags, 0 | 1 | 3)
                || !x.is_finite()
                || !y.is_finite()
                || (*flags != 0
                    && (!(0.0..=self.viewport.0).contains(&x)
                        || !(0.0..=self.viewport.1).contains(&y)))
            {
                return Err(WebError::Input(
                    "invalid scene pointer position or flags".into(),
                ));
            }
            self.apply_pointer(
                id,
                None,
                Point::new(x.clamp(0.0, self.viewport.0), y.clamp(0.0, self.viewport.1)),
                *flags,
            )?;
            return Ok(());
        }
        if bytes.starts_with(b"IRUP") {
            if bytes.len() != 22 || bytes[4] != 1 || bytes[21] & !3 != 0 || bytes[21] == 2 {
                return Err(WebError::Input("invalid custom pointer frame".into()));
            }
            let target = u64::from_le_bytes(bytes[5..13].try_into().unwrap());
            let released = bytes[21] == 0;
            let x = f32::from_le_bytes(bytes[13..17].try_into().unwrap());
            let y = f32::from_le_bytes(bytes[17..21].try_into().unwrap());
            let node = self
                .previous
                .iter()
                .find(|node| node.id == target && node.kind == irui_core::tree::Kind::Custom)
                .ok_or_else(|| WebError::Input("custom canvas is absent".into()))?;
            if !x.is_finite()
                || !y.is_finite()
                || (!released && (x < 0.0 || y < 0.0 || x > node.rect.w || y > node.rect.h))
                || self
                    .controls
                    .iter()
                    .any(|node| node.id == target && node.flags & DISABLED != 0)
            {
                return Err(WebError::Input(
                    "custom pointer is outside an enabled canvas".into(),
                ));
            }
            let position = Point::new(
                node.rect.x + x.clamp(0.0, node.rect.w),
                node.rect.y + y.clamp(0.0, node.rect.h),
            );
            self.apply_pointer(id, Some(target), position, bytes[21])?;
            return Ok(());
        }
        let events = if bytes.starts_with(b"IRUE\x02") {
            let (edit, event) =
                decode_password_edit(bytes).map_err(|error| WebError::Input(error.to_string()))?;
            if self.password_acks.get(id).is_some_and(|ack| edit <= *ack) {
                return Err(WebError::Input("invalid numbered password edit".into()));
            }
            // A valid edit number is consumed even if the control no longer
            // accepts the edit. The transport can drain the ack after the error.
            self.password_acks.insert(id.into(), edit);
            self.queue_current(id, token)?;
            if !event
                .node_id()
                .and_then(|node| self.app.native_text_binding(node))
                .is_some_and(|(_, masked)| masked)
            {
                return Err(WebError::Input("invalid numbered password edit".into()));
            }
            vec![event]
        } else {
            decode_events(bytes).map_err(|error| WebError::Input(error.to_string()))?
        };
        if events.len() > 64 {
            return Err(WebError::Input("event batch exceeds 64 steps".into()));
        }
        // Validate the whole batch against the current tree before delivering input.
        for event in &events {
            self.frame_input(event)?;
        }
        let numeric_commit = events
            .iter()
            .any(|event| matches!(event, ClientEvent::Slider { .. }));
        for event in events {
            let input = self.frame_input(&event)?;
            if let ClientEvent::Key {
                node: Some(node), ..
            } = event
            {
                self.app.set_focus_by_id(Some(node));
            }
            self.app.frame(&input);
            self.app.frame(&self.idle_input());
        }
        self.publish();
        if numeric_commit {
            // An edit can snap back to the current value without changing the
            // scene. Still reply so the originating editor displays that value.
            self.queue_current(id, token)?;
        }
        Ok(())
    }

    fn apply_pointer(
        &mut self,
        id: &str,
        target: Option<NodeId>,
        position: Point,
        flags: u8,
    ) -> Result<(), WebError> {
        let start = flags == 3;
        if start {
            if self.pointer_owner.is_some() {
                return Err(WebError::Input(
                    "a pointer gesture is already active".into(),
                ));
            }
            self.pointer_owner = Some((id.into(), target));
        } else if !self
            .pointer_owner
            .as_ref()
            .is_some_and(|(owner, current)| owner == id && *current == target)
        {
            return Err(WebError::Input("pointer gesture has not started".into()));
        }
        if flags == 0 {
            self.pointer_owner = None;
        }
        self.pointer_position = Some(position);
        self.app.frame(&FrameInput {
            mouse: Some(position),
            mouse_down: flags != 0,
            click_edge: start,
            ..Default::default()
        });
        if flags == 0 && target.is_none() {
            // The drop can change model state after earlier widgets rendered.
            self.app.frame(&self.idle_input());
        }
        self.publish();
        Ok(())
    }

    fn handle_extended_input(&mut self, bytes: &[u8]) -> Result<(), WebError> {
        let invalid = || WebError::Input("invalid browser wheel or shortcut frame".into());
        let mut input = self.idle_input();
        match bytes {
            [b'I', b'R', b'U', b'W', 1, values @ ..] if values.len() == 16 => {
                let read =
                    |offset| f32::from_le_bytes(values[offset..offset + 4].try_into().unwrap());
                let (x, y, dx, dy) = (read(0), read(4), read(8), read(12));
                if ![x, y, dx, dy].into_iter().all(f32::is_finite)
                    || !(0.0..=self.viewport.0).contains(&x)
                    || !(0.0..=self.viewport.1).contains(&y)
                    || self.pointer_owner.is_some()
                {
                    return Err(invalid());
                }
                input.mouse = Some(Point::new(x, y));
                // Bound a single wheel step to one logical viewport.
                input.scroll_x = dx.clamp(-self.viewport.0, self.viewport.0);
                input.scroll_y = dy.clamp(-self.viewport.1, self.viewport.1);
            }
            [b'I', b'R', b'U', b'K', 1, kind, flags, a, b, c, d] if flags & !31 == 0 => {
                let code = u32::from_le_bytes([*a, *b, *c, *d]);
                input.shortcut_mods = KeyModifiers {
                    ctrl: flags & 1 != 0,
                    alt: flags & 2 != 0,
                    shift: flags & 4 != 0,
                    meta: flags & 8 != 0,
                };
                input.key_repeat = flags & 16 != 0;
                match kind {
                    0 if flags & 11 != 0 => {
                        input.shortcut_key = Some(
                            char::from_u32(code)
                                .ok_or_else(invalid)?
                                .to_ascii_lowercase(),
                        );
                    }
                    1 if (1..=12).contains(&code) => input.function_key = Some(code as u8),
                    _ => return Err(invalid()),
                }
            }
            _ => return Err(invalid()),
        }
        self.app.frame(&input);
        self.app.frame(&self.idle_input());
        self.publish();
        Ok(())
    }

    fn queue_current(&mut self, id: &str, token: &str) -> Result<(), WebError> {
        let session = self
            .sessions
            .get_authorized(id, token)
            .ok_or(WebError::Session)?;
        if session
            .enqueue_patch(diff(&[], &[], self.viewport))
            .is_err()
        {
            self.resync.insert(id.into());
        }
        Ok(())
    }

    fn idle_input(&self) -> FrameInput {
        FrameInput {
            mouse: self.pointer_position,
            mouse_down: self.pointer_owner.is_some(),
            ..Default::default()
        }
    }

    fn frame_input(&self, event: &ClientEvent) -> Result<FrameInput, WebError> {
        let nodes = self.app.accessibility_tree();
        let target = event
            .node_id()
            .and_then(|id| nodes.iter().find(|node| node.id == id && !node.disabled));
        if event.node_id().is_some() && target.is_none() {
            return Err(WebError::Input("control is absent or disabled".into()));
        }
        let mut input = self.idle_input();
        match event {
            ClientEvent::Click { id } if target.is_some_and(|node| node.role.is_clickable()) => {
                input.access_click = Some(*id)
            }
            ClientEvent::Input { id, value }
                if target.is_some_and(|node| node.role == AccessRole::TextInput) =>
            {
                input.access_value = Some((*id, AccessValue::Text(value.clone())))
            }
            ClientEvent::Toggle { id, checked }
                if target.is_some_and(|node| node.role == AccessRole::RadioButton) =>
            {
                if *checked && target.and_then(|node| node.checked) != Some(true) {
                    input.access_click = Some(*id);
                }
            }
            ClientEvent::Toggle { id, checked }
                if target.is_some_and(|node| {
                    matches!(node.role, AccessRole::CheckBox | AccessRole::Switch)
                }) =>
            {
                if target.and_then(|node| node.checked) != Some(*checked) {
                    input.access_click = Some(*id);
                }
            }
            ClientEvent::Slider { id, value }
                if value.is_finite()
                    && target.is_some_and(|node| {
                        node.role == AccessRole::Slider && node.value.is_some()
                    }) =>
            {
                let (minimum, maximum, _) = target
                    .and_then(|node| node.value_range)
                    .unwrap_or((0.0, 1.0, 0.01));
                input.access_value = Some((*id, AccessValue::Number(value.clamp(minimum, maximum))))
            }
            ClientEvent::Key { key, .. } if target.is_none_or(|node| node.focusable) => {
                input.key = Some(match key {
                    ClientKey::Left => KeyAction::Left,
                    ClientKey::Right => KeyAction::Right,
                    ClientKey::Home => KeyAction::Home,
                    ClientKey::End => KeyAction::End,
                    ClientKey::Delete => KeyAction::Delete,
                    ClientKey::Backspace => {
                        input.backspace = true;
                        return Ok(input);
                    }
                    ClientKey::Enter => KeyAction::Enter,
                    ClientKey::Tab => KeyAction::Tab,
                    ClientKey::BackTab => KeyAction::BackTab,
                    ClientKey::Space => KeyAction::Space,
                    ClientKey::PageUp => KeyAction::PageUp,
                    ClientKey::PageDown => KeyAction::PageDown,
                    ClientKey::Up => KeyAction::Up,
                    ClientKey::Down => KeyAction::Down,
                    ClientKey::Escape => KeyAction::Escape,
                });
            }
            _ => {
                return Err(WebError::Input(
                    "event is unsupported by this control".into(),
                ))
            }
        }
        Ok(input)
    }

    fn publish(&mut self) {
        let mut next = self.app.arena_snapshot();
        let mut controls = self.collect_controls();
        let mut images = self.collect_images();
        if self.pointer_owner.as_ref().is_some_and(|(_, target)| {
            let Some(target) = target else { return false };
            !images
                .as_ref()
                .is_ok_and(|images| images.iter().any(|image| image.id == *target))
                || controls
                    .iter()
                    .any(|control| control.id == *target && control.flags & DISABLED != 0)
        }) {
            self.pointer_owner = None;
            self.pointer_position = None;
            self.app.frame(&self.idle_input());
            next = self.app.arena_snapshot();
            controls = self.collect_controls();
            images = self.collect_images();
        }
        self.has_graphics |= images.as_ref().is_ok_and(|images| !images.is_empty());
        let patch = diff(
            &self.previous,
            &next,
            (self.app.viewport.w, self.app.viewport.h),
        );
        if !patch.is_empty()
            || controls != self.controls
            || images != self.images
            || self.viewport != (self.app.viewport.w, self.app.viewport.h)
        {
            for (id, _) in self.sessions.broadcast(&patch) {
                self.resync.insert(id);
            }
        }
        self.previous = next;
        self.controls = controls;
        self.images = images;
        self.viewport = (self.app.viewport.w, self.app.viewport.h);
    }

    fn collect_images(&self) -> Result<Vec<CanvasImage>, &'static str> {
        self.app.browser_projected_images().map(|images| {
            images
                .into_iter()
                .map(|(id, image)| CanvasImage {
                    id,
                    width: image.width(),
                    height: image.height(),
                    rgba: image.rgba().to_vec(),
                })
                .collect()
        })
    }

    fn collect_controls(&self) -> Vec<ControlState> {
        self.app
            .accessibility_tree()
            .into_iter()
            .map(|node| {
                let mut flags = (u16::from(self.app.access_modal(node.id)) * MODAL)
                    | (u16::from(node.disabled) * DISABLED)
                    | (u16::from(node.focusable) * FOCUSABLE)
                    | (u16::from(node.checked_mixed) * MIXED)
                    | (u16::from(node.invalid) * INVALID)
                    | (u16::from(node.required) * REQUIRED)
                    | node
                        .expanded
                        .map_or(0, |expanded| if expanded { EXPANDED } else { COLLAPSED })
                    | node
                        .selected
                        .map_or(0, |selected| if selected { SELECTED } else { UNSELECTED })
                    | (u16::from(self.app.access_radio_group(node.id)) * RADIO_GROUP)
                    | (u16::from(self.app.native_text_is_multiline(node.id)) * MULTILINE)
                    | match node.live {
                        irui_core::tree::AccessLive::Off => 0,
                        irui_core::tree::AccessLive::Polite => LIVE_POLITE,
                        irui_core::tree::AccessLive::Assertive => LIVE_ASSERTIVE,
                    };
                let text = self
                    .app
                    .native_text_binding(node.id)
                    .and_then(|(text, masked)| {
                        if masked {
                            flags |= PASSWORD;
                            if text.is_empty() {
                                flags |= PASSWORD_EMPTY;
                            }
                            None
                        } else {
                            Some(text.to_owned())
                        }
                    });
                ControlState {
                    id: node.id,
                    role: node.role,
                    label: node.label,
                    flags,
                    modal_owner: None,
                    checked: node.checked,
                    value: node.value.filter(|value| value.is_finite()),
                    range: node.value_range.and_then(|(min, max, step)| {
                        // Browser numbers are finite. Saturate infinite endpoints
                        // without dropping the opposite bound or the increment.
                        let min = min.clamp(-f64::MAX, f64::MAX);
                        let max = max.clamp(-f64::MAX, f64::MAX);
                        // A constant domain admits only one value, so any
                        // positive step represents it with the same bounds.
                        let step = if min == max && step == 0.0 { 1.0 } else { step };
                        (min <= max && step.is_finite() && step > 0.0).then_some((min, max, step))
                    }),
                    text,
                }
            })
            .chain(
                self.app
                    .modal_popup_layers()
                    .map(|(id, owner)| ControlState {
                        id,
                        role: irui_core::tree::AccessRole::Generic,
                        label: String::new(),
                        flags: 0,
                        modal_owner: Some(owner),
                        checked: None,
                        value: None,
                        range: None,
                        text: None,
                    }),
            )
            .collect()
    }

    /// Drain one client's coalesced update. A slow client's budget overflow
    /// becomes a full snapshot rather than dropping required removals.
    pub fn take_pending(&mut self, id: &str, token: &str) -> Result<Option<Vec<u8>>, WebError> {
        self.authorize(id, token)?;
        self.pump();
        self.drain_pending(id, token)
    }

    /// Drain queued frames without advancing timers or effects. Transports that
    /// broadcast on wake should call `pump` separately and notify all clients.
    pub fn drain_pending(&mut self, id: &str, token: &str) -> Result<Option<Vec<u8>>, WebError> {
        self.authorize(id, token)?;
        if self.previous.len() > 4096
            || self
                .previous
                .iter()
                .any(|node| node.text.len() > 1024 * 1024)
            || self.controls.iter().any(|control| {
                control.label.len() > MAX_CONTROL_STRING_BYTES
                    || control
                        .text
                        .as_ref()
                        .is_some_and(|text| text.len() > MAX_CONTROL_STRING_BYTES)
            })
        {
            return Err(WebError::Input(
                "scene exceeds the browser decoding budget".into(),
            ));
        }
        let images = self
            .images
            .as_ref()
            .map_err(|error| WebError::Input((*error).into()))?;
        let encode = |frame: BrowserFrame, ack| {
            if self.has_graphics {
                GraphicsFrame {
                    frame,
                    images: images.clone(),
                }
                .encode(ack)
            } else {
                frame.encode_with_password_ack(ack)
            }
        };
        let session = self
            .sessions
            .get_authorized(id, token)
            .ok_or(WebError::Session)?;
        let ack = self.password_acks.get(id).copied();
        if self.resync.remove(id) {
            session.take_pending();
            let seq = session.next_seq;
            session.next_seq = seq.wrapping_add(1);
            let patch = diff(
                &[],
                &self.previous,
                (self.app.viewport.w, self.app.viewport.h),
            )
            .with_seq(seq);
            let mut bytes = b"IRUS".to_vec();
            bytes.extend(encode(
                BrowserFrame {
                    patch,
                    controls: self.controls.clone(),
                },
                ack,
            ));
            if bytes.len() > 4 * 1024 * 1024 {
                return Err(WebError::Input("snapshot exceeds 4 MiB".into()));
            }
            Ok(Some(bytes))
        } else {
            let bytes = session.take_pending().map(|patch| {
                encode(
                    BrowserFrame {
                        patch,
                        controls: self.controls.clone(),
                    },
                    ack,
                )
            });
            if bytes
                .as_ref()
                .is_some_and(|bytes| bytes.len() > 4 * 1024 * 1024)
            {
                return Err(WebError::Input("browser frame exceeds 4 MiB".into()));
            }
            Ok(bytes)
        }
    }
}
