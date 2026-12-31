//! Shared input translation and winit event loop for native winit hosts.

use crate::ui::{App, FrameInput, Program};
use irui_core::core::{KeyAction, KeyModifiers, NodeId, Point, Size};
use irui_core::geom::CursorIcon;
use irui_core::text_edit::{EditCommand, KeyMods};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

/// Configuration options for a native desktop window (min/max size,
/// position, decorations, always-on-top, maximized, fullscreen).
#[derive(Debug, Clone, PartialEq)]
pub struct WindowOptions {
    /// Minimum logical inner size, if any.
    pub min_size: Option<Size>,
    /// Maximum logical inner size, if any.
    pub max_size: Option<Size>,
    /// Initial outer position in logical pixels, if any.
    pub position: Option<Point>,
    /// Whether the user can resize the window (default `true`).
    pub resizable: bool,
    /// Whether the window has OS titlebar and borders (default `true`).
    pub decorations: bool,
    /// Start maximized (default `false`).
    pub maximized: bool,
    /// Keep the window above normal windows (default `false`).
    pub always_on_top: bool,
    /// Start in borderless fullscreen on the current monitor (default `false`).
    pub fullscreen: bool,
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            min_size: None,
            max_size: None,
            position: None,
            resizable: true,
            decorations: true,
            maximized: false,
            always_on_top: false,
            fullscreen: false,
        }
    }
}

impl WindowOptions {
    /// Sets the minimum logical inner size.
    pub fn min_size(mut self, w: f32, h: f32) -> Self {
        self.min_size = Some(Size::new(w, h));
        self
    }
    /// Sets the maximum logical inner size.
    pub fn max_size(mut self, w: f32, h: f32) -> Self {
        self.max_size = Some(Size::new(w, h));
        self
    }
    /// Sets the initial logical window position.
    pub fn position(mut self, x: f32, y: f32) -> Self {
        self.position = Some(Point::new(x, y));
        self
    }
    /// Sets whether the window is resizable.
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }
    /// Sets whether the window has OS decorations.
    pub fn decorations(mut self, decorations: bool) -> Self {
        self.decorations = decorations;
        self
    }
    /// Sets whether the window starts maximized.
    pub fn maximized(mut self, maximized: bool) -> Self {
        self.maximized = maximized;
        self
    }
    /// Sets whether the window stays above normal windows.
    pub fn always_on_top(mut self, always_on_top: bool) -> Self {
        self.always_on_top = always_on_top;
        self
    }
    /// Sets whether the window starts in borderless fullscreen.
    pub fn fullscreen(mut self, fullscreen: bool) -> Self {
        self.fullscreen = fullscreen;
        self
    }
    /// Applies these options to a winit [`WindowAttributes`] builder.
    pub fn apply_to(
        &self,
        mut attrs: winit::window::WindowAttributes,
    ) -> winit::window::WindowAttributes {
        if let Some(s) = self.min_size {
            if s.w.is_finite() && s.h.is_finite() && s.w > 0.0 && s.h > 0.0 {
                attrs =
                    attrs.with_min_inner_size(winit::dpi::LogicalSize::new(s.w as f64, s.h as f64));
            }
        }
        if let Some(s) = self.max_size {
            if s.w.is_finite() && s.h.is_finite() && s.w > 0.0 && s.h > 0.0 {
                attrs =
                    attrs.with_max_inner_size(winit::dpi::LogicalSize::new(s.w as f64, s.h as f64));
            }
        }
        if let Some(p) = self.position {
            if p.x.is_finite() && p.y.is_finite() {
                attrs =
                    attrs.with_position(winit::dpi::LogicalPosition::new(p.x as f64, p.y as f64));
            }
        }
        attrs = attrs
            .with_resizable(self.resizable)
            .with_decorations(self.decorations)
            .with_maximized(self.maximized);
        if self.always_on_top {
            attrs = attrs.with_window_level(winit::window::WindowLevel::AlwaysOnTop);
        }
        if self.fullscreen {
            attrs = attrs.with_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        }
        attrs
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum InputResponse {
    NoRedraw,
    Redraw,
    Exit,
}

const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(400);
const DOUBLE_CLICK_DISTANCE: f32 = 5.0;

#[derive(Default)]
pub struct WinitInput {
    frame: FrameInput,
    modifiers: ModifiersState,
    synthetic: bool,
    /// Physical pixels per logical pixel; 0.0 (the default) means 1.0.
    scale: f64,
    last_click_at: Option<Instant>,
    last_click_pos: Option<Point>,
    click_streak: u8,
}

fn valid_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

impl WinitInput {
    /// Set the window's HiDPI scale factor. Pointer positions and pixel
    /// scroll deltas, which winit reports in physical pixels, are divided by
    /// it so the app sees logical pixels.
    pub fn set_scale_factor(&mut self, scale: f64) {
        self.scale = scale;
    }

    /// Input holding one prepared frame, e.g. from the automation endpoint.
    /// Live pointer state from the window does not override it.
    pub fn synthetic(frame: FrameInput) -> Self {
        Self {
            frame,
            modifiers: ModifiersState::default(),
            synthetic: true,
            scale: 1.0,
            last_click_at: None,
            last_click_pos: None,
            click_streak: 0,
        }
    }

    pub fn on_event(
        &mut self,
        event: WindowEvent,
        read_clipboard: impl FnOnce() -> Option<String>,
    ) -> InputResponse {
        let scale = valid_scale(self.scale);
        let f = &mut self.frame;
        match event {
            // The release of a held button or modifier goes to whichever
            // window has focus, so forget both when this one loses it.
            WindowEvent::Focused(false) => {
                let had_state =
                    f.mouse_down || f.ime_composition.is_some() || f.mods != KeyMods::default();
                self.modifiers = ModifiersState::default();
                f.mods = KeyMods::default();
                (f.ime_composition, f.ime_cursor) = (None, None);
                f.mouse_down = false;
                if had_state {
                    return InputResponse::Redraw;
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if f.mouse.take().is_some() {
                    return InputResponse::Redraw;
                }
                return InputResponse::NoRedraw;
            }
            WindowEvent::MouseWheel { delta, .. } if f.mouse.is_some() => match delta {
                MouseScrollDelta::LineDelta(x, y) => {
                    f.scroll_x += -x * 28.0;
                    f.scroll_y += -y * 28.0;
                }
                MouseScrollDelta::PixelDelta(p) => {
                    f.scroll_x += -((p.x / scale) as f32);
                    f.scroll_y += -((p.y / scale) as f32);
                }
            },
            WindowEvent::CursorMoved { position, .. } => {
                let next = Point::new((position.x / scale) as f32, (position.y / scale) as f32);
                if f.mouse == Some(next) {
                    return InputResponse::NoRedraw;
                }
                f.mouse = Some(next);
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                f.mouse_down = state == ElementState::Pressed;
                if f.mouse_down {
                    f.click_edge = true;
                    f.mods = Self::key_modifiers(self.modifiers);
                    let now = Instant::now();
                    let pos = f.mouse.unwrap_or(Point::ZERO);
                    let within = self
                        .last_click_at
                        .is_some_and(|t| now.saturating_duration_since(t) <= DOUBLE_CLICK_WINDOW)
                        && self.last_click_pos.is_some_and(|p| {
                            (p.x - pos.x).abs() <= DOUBLE_CLICK_DISTANCE
                                && (p.y - pos.y).abs() <= DOUBLE_CLICK_DISTANCE
                        });
                    self.click_streak = if within {
                        (self.click_streak % 3) + 1
                    } else {
                        1
                    };
                    self.last_click_at = Some(now);
                    self.last_click_pos = Some(pos);
                    f.click_count = f.click_count.max(self.click_streak);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                f.right_click = true;
                f.mods = Self::key_modifiers(self.modifiers);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Middle,
                ..
            } => {
                f.middle_click = true;
                f.mods = Self::key_modifiers(self.modifiers);
            }
            WindowEvent::ModifiersChanged(m) => {
                self.modifiers = m.state();
                return InputResponse::NoRedraw;
            }
            WindowEvent::Ime(Ime::Commit(s)) => {
                f.ime_commit = Some(s);
                f.ime_composition = None;
            }
            WindowEvent::Ime(Ime::Preedit(s, cursor)) => {
                f.ime_cursor = cursor.map(|(start, _)| start);
                f.ime_composition = (!s.is_empty()).then_some(s)
            }
            WindowEvent::Ime(Ime::Disabled) => {
                (f.ime_composition, f.ime_cursor) = (None, None);
            }
            WindowEvent::Ime(_) => {}
            WindowEvent::KeyboardInput { event: key, .. } if key.state == ElementState::Pressed => {
                self.press(
                    key.physical_key,
                    &key.logical_key,
                    key.repeat,
                    key.text.as_deref(),
                    read_clipboard,
                );
            }
            _ => return InputResponse::NoRedraw,
        }
        InputResponse::Redraw
    }

    /// Shortcut modifier: Cmd on macOS, Ctrl elsewhere. Ctrl+Alt is AltGr
    /// on Windows layouts, which types characters, so it is not a shortcut.
    fn command_held(&self) -> bool {
        let m = self.modifiers;
        if cfg!(target_os = "macos") {
            m.super_key()
        } else {
            m.control_key() && !m.alt_key()
        }
    }

    fn key_modifiers(modifiers: ModifiersState) -> KeyMods {
        KeyMods {
            shift: modifiers.shift_key(),
            word: if cfg!(target_os = "macos") {
                modifiers.alt_key()
            } else {
                modifiers.control_key()
            },
        }
    }

    fn full_modifiers(m: ModifiersState) -> KeyModifiers {
        KeyModifiers {
            ctrl: m.control_key(),
            alt: m.alt_key(),
            shift: m.shift_key(),
            meta: m.super_key(),
        }
    }

    fn press(
        &mut self,
        key: PhysicalKey,
        logical: &Key,
        repeat: bool,
        text: Option<&str>,
        read_cb: impl FnOnce() -> Option<String>,
    ) {
        self.frame.mods = Self::key_modifiers(self.modifiers);
        self.frame.backspace |= key == PhysicalKey::Code(KeyCode::Backspace);
        self.frame.key_repeat = repeat;
        self.frame.key = match key {
            PhysicalKey::Code(KeyCode::Tab) => Some(if self.modifiers.shift_key() {
                KeyAction::BackTab
            } else {
                KeyAction::Tab
            }),
            PhysicalKey::Code(KeyCode::ArrowLeft) => Some(KeyAction::Left),
            PhysicalKey::Code(KeyCode::ArrowRight) => Some(KeyAction::Right),
            PhysicalKey::Code(KeyCode::ArrowUp) => Some(KeyAction::Up),
            PhysicalKey::Code(KeyCode::ArrowDown) => Some(KeyAction::Down),
            PhysicalKey::Code(KeyCode::Home) => Some(KeyAction::Home),
            PhysicalKey::Code(KeyCode::End) => Some(KeyAction::End),
            PhysicalKey::Code(KeyCode::PageUp) => Some(KeyAction::PageUp),
            PhysicalKey::Code(KeyCode::PageDown) => Some(KeyAction::PageDown),
            PhysicalKey::Code(KeyCode::Delete) => Some(KeyAction::Delete),
            PhysicalKey::Code(KeyCode::Escape) if !repeat => Some(KeyAction::Escape),
            PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => Some(KeyAction::Enter),
            PhysicalKey::Code(KeyCode::Space) if !repeat => Some(KeyAction::Space),
            _ if !repeat && *logical == Key::Named(NamedKey::Escape) => Some(KeyAction::Escape),
            _ => None,
        };
        if !repeat {
            if let Some(fn_num) = match key {
                PhysicalKey::Code(KeyCode::F1) => Some(1),
                PhysicalKey::Code(KeyCode::F2) => Some(2),
                PhysicalKey::Code(KeyCode::F3) => Some(3),
                PhysicalKey::Code(KeyCode::F4) => Some(4),
                PhysicalKey::Code(KeyCode::F5) => Some(5),
                PhysicalKey::Code(KeyCode::F6) => Some(6),
                PhysicalKey::Code(KeyCode::F7) => Some(7),
                PhysicalKey::Code(KeyCode::F8) => Some(8),
                PhysicalKey::Code(KeyCode::F9) => Some(9),
                PhysicalKey::Code(KeyCode::F10) => Some(10),
                PhysicalKey::Code(KeyCode::F11) => Some(11),
                PhysicalKey::Code(KeyCode::F12) => Some(12),
                _ => None,
            } {
                self.frame.function_key = Some(fn_num);
            }
        }
        let alt_chord = self.modifiers.alt_key() && !self.modifiers.control_key();
        if self.command_held() || alt_chord {
            let letter = match logical {
                Key::Character(c) => c.to_lowercase(),
                _ => String::new(),
            };
            if !repeat {
                if let Some(ch) = letter.chars().next().filter(|c| c.is_ascii()) {
                    if letter.chars().count() == 1 {
                        self.frame.shortcut_mods = Self::full_modifiers(self.modifiers);
                        self.frame.shortcut_key = Some(ch);
                    }
                }
            }
            if self.command_held() {
                let shift = self.frame.mods.shift;
                self.frame.command = match letter.as_str() {
                    "a" => Some(EditCommand::SelectAll),
                    "c" => Some(EditCommand::Copy),
                    "x" => Some(EditCommand::Cut),
                    "z" if shift => Some(EditCommand::Redo),
                    "z" => Some(EditCommand::Undo),
                    "y" => Some(EditCommand::Redo),
                    _ => self.frame.command,
                };
                if letter == "v" {
                    if let Some(t) = read_cb() {
                        self.frame.paste = Some(t);
                    }
                }
                return; // command chords never type text
            }
            if !cfg!(target_os = "macos") {
                return; // Alt chords on Windows/Linux do not insert text
            }
        }
        if let Some(t) = text {
            self.frame
                .text
                .extend(t.chars().filter(|&c| c == '\n' || !c.is_control()));
        }
    }

    pub fn take_frame(
        &mut self,
        pointer: Option<FrameInput>,
        access_click: Option<NodeId>,
    ) -> FrameInput {
        let pointer = pointer.filter(|_| !self.synthetic);
        let mut out = std::mem::take(&mut self.frame);
        self.frame.mouse = out.mouse;
        self.frame.mouse_down = out.mouse_down;
        self.frame.ime_composition = out.ime_composition.clone();
        self.frame.ime_cursor = out.ime_cursor;
        self.frame.mods = out.mods;
        out.access_click = access_click.or(out.access_click);
        if let Some(p) = pointer {
            if out.scroll_y == 0.0 {
                out.mouse = p.mouse.or(out.mouse);
            }
            out.click_edge |= p.click_edge;
            out.mouse_down = p.mouse_down;
        }
        out
    }
}

/// Schedules another redraw after a failed surface presentation.
#[derive(Default)]
pub struct PresentRetry(Option<Instant>);

impl PresentRetry {
    /// Retry a failed presentation after a short delay, or clear a pending retry.
    pub fn after_present(&mut self, succeeded: bool) {
        self.0 = (!succeeded).then(|| Instant::now() + Duration::from_millis(100));
    }

    /// Return the earliest deadline requested by the app or the surface.
    pub fn wake_deadline(&self, app: Option<Instant>) -> Option<Instant> {
        self.0.into_iter().chain(app).min()
    }
}

/// Backend hooks for the shared winit event loop (`run_winit_loop`).
pub trait WinitBackend<P: Program, E: 'static> {
    fn wake_event() -> E;
    fn hide_until_ready(&self) -> bool {
        false
    }
    fn on_init(
        &mut self,
        el: &winit::event_loop::ActiveEventLoop,
        proxy: &winit::event_loop::EventLoopProxy<E>,
        window: &Arc<winit::window::Window>,
        app: &mut App<P>,
        smoke: bool,
    ) -> Result<(), Box<dyn std::error::Error>>;
    fn on_user_event(&mut self, event: E, app: Option<&mut App<P>>) -> bool;
    fn on_window_event(&mut self, _w: &winit::window::Window, _ev: &WindowEvent) {}
    /// The window surface was resized; `size` is in physical pixels.
    fn on_resize(&mut self, _size: Size) {}
    fn on_redraw(&mut self, app: &mut App<P>, input: &mut WinitInput);
    /// Fatal presentation errors are returned to the caller after the loop exits.
    fn take_error(&mut self) -> Option<Box<dyn std::error::Error>> {
        None
    }
    fn wake_deadline(&self, app: Option<Instant>) -> Option<Instant> {
        app
    }
    fn paste(&self) -> Option<String> {
        None
    }
    /// Write text a field copied or cut (Ctrl/Cmd+C, X) to the OS clipboard.
    fn copy(&self, _text: &str) {}
}

/// Define `RunnerEvent` and `RunnerExtras` for winit runners (AccessKit, ui-events, clipboard).
#[macro_export]
macro_rules! define_winit_runner_extras {
    () => {
        /// Events the runner posts to its own winit event loop.
        #[derive(Debug)]
        pub enum RunnerEvent {
            /// A signal changed or a timer fired: redraw.
            Wake,
            /// An event from the AccessKit platform adapter.
            #[cfg(feature = "accesskit-winit")]
            A11y(accesskit_winit::Event),
        }

        #[cfg(feature = "accesskit-winit")]
        impl From<accesskit_winit::Event> for RunnerEvent {
            fn from(ev: accesskit_winit::Event) -> Self {
                Self::A11y(ev)
            }
        }

        #[derive(Default)]
        struct RunnerExtras {
            #[cfg(feature = "accesskit-winit")]
            adapter: Option<accesskit_winit::Adapter>,
            #[cfg(feature = "accesskit-winit")]
            pending_actions: std::collections::VecDeque<accesskit::ActionRequest>,
            #[cfg(feature = "ui-events-winit")]
            reducer: ui_events_winit::WindowEventReducer,
            #[cfg(feature = "ui-events-winit")]
            ui_input: $crate::input::UiEventsInput,
            #[cfg(feature = "clipboard")]
            clipboard: std::cell::RefCell<Option<arboard::Clipboard>>,
        }

        impl RunnerExtras {
            #[cfg(feature = "accesskit-winit")]
            fn install_a11y<P: $crate::ui::Program>(
                &mut self,
                el: &winit::event_loop::ActiveEventLoop,
                window: &winit::window::Window,
                proxy: &winit::event_loop::EventLoopProxy<RunnerEvent>,
                app: &$crate::ui::App<P>,
                _tag: &str,
            ) {
                let mut ad =
                    accesskit_winit::Adapter::with_event_loop_proxy(el, window, proxy.clone());
                ad.update_if_active(|| $crate::extend::build_accesskit_tree_update(app));
                self.adapter = Some(ad);
            }
            fn on_user_event<P: $crate::ui::Program>(
                &mut self,
                ev: RunnerEvent,
                _app: Option<&mut $crate::ui::App<P>>,
            ) -> bool {
                match ev {
                    RunnerEvent::Wake => true,
                    #[cfg(feature = "accesskit-winit")]
                    RunnerEvent::A11y(e) => match e.window_event {
                        accesskit_winit::WindowEvent::InitialTreeRequested => {
                            if let (Some(a), Some(ad)) = (_app, &mut self.adapter) {
                                ad.update_if_active(|| {
                                    $crate::extend::build_accesskit_tree_update(a)
                                });
                            }
                            false
                        }
                        accesskit_winit::WindowEvent::ActionRequested(req) => match req.action {
                            accesskit::Action::Focus => {
                                if let Some(a) = _app {
                                    a.set_focus_by_id(Some(req.target_node.0));
                                }
                                true
                            }
                            _ if _app.is_some() => {
                                self.pending_actions.push_back(req);
                                true
                            }
                            _ => false,
                        },
                        accesskit_winit::WindowEvent::AccessibilityDeactivated => false,
                    },
                }
            }
            fn on_window_event(
                &mut self,
                _w: &winit::window::Window,
                _ev: &winit::event::WindowEvent,
            ) {
                #[cfg(feature = "accesskit-winit")]
                if let Some(ad) = &mut self.adapter {
                    ad.process_event(_w, _ev);
                }
                #[cfg(feature = "ui-events-winit")]
                if let Some(ui_events_winit::WindowEventTranslation::Pointer(p)) =
                    self.reducer.reduce(_w.scale_factor(), _ev)
                {
                    self.ui_input.on_pointer_event(&p);
                }
            }
            fn take_frame<P: $crate::ui::Program>(
                &mut self,
                input: &mut $crate::winit_input::WinitInput,
                _app: &$crate::ui::App<P>,
            ) -> $crate::ui::FrameInput {
                #[cfg(feature = "ui-events-winit")]
                let ptr = Some(self.ui_input.take());
                #[cfg(not(feature = "ui-events-winit"))]
                let ptr = None;
                let frame = input.take_frame(ptr, None);
                #[cfg(feature = "accesskit-winit")]
                let frame = {
                    let mut frame = frame;
                    // Let message updates reach the tree before consuming another action.
                    // A prepared input (e.g. automation) may already carry an action.
                    if !_app.needs_message_settle()
                        && frame.access_click.is_none()
                        && frame.access_value.is_none()
                    {
                        while let Some(req) = self.pending_actions.pop_front() {
                            if req.action == accesskit::Action::Click {
                                frame.access_click = Some(req.target_node.0);
                                break;
                            }
                            // Resolve relative actions against the tree from the previous frame.
                            if let Some(value) = $crate::extend::accesskit_widget_action(_app, req)
                            {
                                frame.access_value = Some(value);
                                break;
                            }
                        }
                    }
                    frame
                };
                frame
            }
            fn wake_deadline(
                &self,
                deadline: Option<std::time::Instant>,
            ) -> Option<std::time::Instant> {
                #[cfg(feature = "accesskit-winit")]
                if !self.pending_actions.is_empty() {
                    let now = std::time::Instant::now();
                    return Some(deadline.map_or(now, |t| t.min(now)));
                }
                deadline
            }
            // Focus and accessibility labels can change on a skipped paint.
            fn after_frame<P: $crate::ui::Program>(&mut self, _app: &$crate::ui::App<P>) {
                #[cfg(feature = "accesskit-winit")]
                if let Some(ad) = &mut self.adapter {
                    ad.update_if_active(|| $crate::extend::build_accesskit_tree_update(_app));
                }
            }
            fn paste(&self) -> Option<String> {
                #[cfg(feature = "clipboard")]
                {
                    let mut guard = self.clipboard.borrow_mut();
                    if guard.is_none() {
                        *guard = arboard::Clipboard::new().ok();
                    }
                    return guard.as_mut()?.get_text().ok();
                }
                #[cfg(not(feature = "clipboard"))]
                None
            }
            fn copy(&self, _text: &str) {
                #[cfg(feature = "clipboard")]
                {
                    let mut guard = self.clipboard.borrow_mut();
                    if guard.is_none() {
                        *guard = arboard::Clipboard::new().ok();
                    }
                    if let Some(cb) = guard.as_mut() {
                        let _ = cb.set_text(_text);
                    }
                }
            }
        }
    };
}

/// Logical size of a `width` x `height` physical-pixel surface at `scale`.
pub fn logical_size(width: u32, height: u32, scale: f64) -> Size {
    let s = valid_scale(scale);
    Size::new((width as f64 / s) as f32, (height as f64 / s) as f32)
}

/// Allow IME only while a text field has focus (so games and buttons get
/// raw keys), and keep the candidate window next to the caret.
fn sync_ime(
    w: &winit::window::Window,
    state: &mut (bool, Option<irui_core::core::Rect>),
    area: Option<irui_core::core::Rect>,
) {
    use winit::dpi::{LogicalPosition, LogicalSize};
    if state.0 != area.is_some() {
        w.set_ime_allowed(area.is_some());
        state.0 = area.is_some();
    }
    if let Some(r) = area.filter(|&r| Some(r) != state.1) {
        w.set_ime_cursor_area(
            LogicalPosition::new(r.x as f64, r.y as f64),
            LogicalSize::new(r.w.max(1.0) as f64, r.h.max(1.0) as f64),
        );
    }
    state.1 = area;
}

fn to_winit_cursor(c: CursorIcon) -> winit::window::CursorIcon {
    match c {
        CursorIcon::Default => winit::window::CursorIcon::Default,
        CursorIcon::Pointer => winit::window::CursorIcon::Pointer,
        CursorIcon::Text => winit::window::CursorIcon::Text,
        CursorIcon::Grab => winit::window::CursorIcon::Grab,
        CursorIcon::Grabbing => winit::window::CursorIcon::Grabbing,
        CursorIcon::EwResize => winit::window::CursorIcon::EwResize,
        CursorIcon::NsResize => winit::window::CursorIcon::NsResize,
    }
}

/// Shared winit event loop used by both GPU and CPU windowed runners.
///
/// `size` is the initial inner size in logical pixels. The app lays out in
/// logical pixels and draws at the window's physical resolution, following
/// the platform scale factor (HiDPI) as the window moves between monitors.
/// `WinitBackend::on_resize` receives the physical surface size.
pub fn run_winit_loop<P: Program, E: std::fmt::Debug + Send + 'static, B: WinitBackend<P, E>>(
    model: P::Model,
    title: &str,
    size: Size,
    trace: bool,
    backend: B,
) -> Result<(), Box<dyn std::error::Error>> {
    use winit::application::ApplicationHandler;
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
    use winit::window::{Window, WindowAttributes, WindowId};

    struct Loop<P: Program, E: 'static, B> {
        model: Option<P::Model>,
        title: String,
        size: Size,
        app: Option<App<P>>,
        window: Option<Arc<Window>>,
        input: WinitInput,
        /// IME state pushed to the window: allowed, and the caret area.
        ime: (bool, Option<irui_core::core::Rect>),
        cursor: CursorIcon,
        trace_path: Option<std::path::PathBuf>,
        deadline: Option<Instant>,
        waker_registered: bool,
        proxy: Option<EventLoopProxy<E>>,
        backend: B,
        init_error: Option<Box<dyn std::error::Error>>,
        // Keep the first request when winit coalesces redraws.
        redraw_pending: Option<&'static str>,
        #[cfg(feature = "automation")]
        automation: Option<crate::automation::Automation>,
        /// Wake events sent by the automation thread and not yet received.
        #[cfg(feature = "automation")]
        automation_wakes: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[cfg(feature = "automation")]
    impl<P: Program, E: Send + 'static, B: WinitBackend<P, E>> Loop<P, E, B> {
        fn poll_automation(&mut self) {
            let (Some(auto), Some(app)) = (&self.automation, &mut self.app) else {
                return;
            };
            let backend = &mut self.backend;
            auto.poll_with(app, |app, input| {
                app.trace_wake("automation");
                backend.on_redraw(app, &mut WinitInput::synthetic(input.clone()));
            });
        }
    }
    impl<P: Program, E: Send + 'static, B: WinitBackend<P, E>> Loop<P, E, B> {
        fn request_redraw(&mut self, source: &'static str) {
            if self.redraw_pending.is_none() {
                if let Some(w) = &self.window {
                    self.redraw_pending = Some(source);
                    w.request_redraw();
                }
            }
        }
    }

    impl<P: Program, E: Send + 'static, B: WinitBackend<P, E>> ApplicationHandler<E> for Loop<P, E, B> {
        fn user_event(&mut self, _: &ActiveEventLoop, ev: E) {
            // An automation request only renders the frames it asks for, so
            // reading the tree or stats never repaints an idle window.
            #[cfg(feature = "automation")]
            {
                use std::sync::atomic::Ordering;
                // Claim one pending automation wake, if any. A plain CAS loop
                // keeps this warning-free on both the MSRV and newer toolchains.
                let wakes = &self.automation_wakes;
                let mut n = wakes.load(Ordering::Acquire);
                let ours = loop {
                    if n == 0 {
                        break false;
                    }
                    match wakes.compare_exchange_weak(n, n - 1, Ordering::AcqRel, Ordering::Acquire)
                    {
                        Ok(_) => break true,
                        Err(current) => n = current,
                    }
                };
                self.poll_automation();
                if ours {
                    return;
                }
            }
            if self.backend.on_user_event(ev, self.app.as_mut()) {
                self.request_redraw("user_event");
            }
        }
        fn about_to_wait(&mut self, el: &ActiveEventLoop) {
            if let Some(error) = self.backend.take_error() {
                self.init_error = Some(error);
                el.exit();
                return;
            }
            if self.app.as_ref().is_some_and(App::exit_requested) {
                el.exit();
                return;
            }
            if let Some(d) = self.deadline {
                if Instant::now() >= d {
                    el.exit();
                } else {
                    self.request_redraw("smoke");
                }
                return;
            }
            match self
                .backend
                .wake_deadline(self.app.as_ref().and_then(|a| a.wake_deadline()))
            {
                Some(t) => {
                    el.set_control_flow(ControlFlow::WaitUntil(t));
                    if Instant::now() >= t {
                        self.request_redraw("deadline");
                    }
                }
                None => el.set_control_flow(ControlFlow::Wait),
            }
        }
        fn resumed(&mut self, el: &ActiveEventLoop) {
            // Mobile platforms resume again after every suspend.
            if self.window.is_some() {
                self.request_redraw("resume");
                return;
            }
            if !self.waker_registered {
                self.waker_registered = true;
                if let Some(p) = self.proxy.clone() {
                    irui_core::core::register_wakeup(move || {
                        let _ = p.send_event(B::wake_event());
                    });
                }
                #[cfg(feature = "automation")]
                if let Some(p) = self.proxy.clone() {
                    let (p, wakes) = (std::sync::Mutex::new(p), self.automation_wakes.clone());
                    self.automation = match crate::automation::Automation::from_env(move || {
                        if let Ok(p) = p.lock() {
                            wakes.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                            let _ = p.send_event(B::wake_event());
                        }
                    }) {
                        Some(Ok(a)) => Some(a),
                        Some(Err(e)) => {
                            eprintln!("irui automation: {e}");
                            None
                        }
                        None => None,
                    };
                }
            }
            let mut attrs = WindowAttributes::default()
                .with_title(self.title.clone())
                .with_inner_size(winit::dpi::LogicalSize::new(
                    self.size.w as f64,
                    self.size.h as f64,
                ));
            if self.deadline.is_some() {
                attrs = attrs.with_window_level(winit::window::WindowLevel::AlwaysOnTop);
            }
            if self.backend.hide_until_ready() {
                attrs = attrs.with_visible(false);
            }
            let window = match el.create_window(attrs) {
                Ok(w) => Arc::new(w),
                Err(e) => {
                    eprintln!("irui: failed to create window: {e}");
                    el.exit();
                    return;
                }
            };
            let (phys, scale) = (window.inner_size(), window.scale_factor());
            self.input.set_scale_factor(scale);
            let mut app = App::new(
                self.model.take().expect("model set once"),
                logical_size(phys.width, phys.height, scale),
            );
            app.set_title(self.title.clone());
            app.set_scale_factor(scale as f32);
            if let Some(p) = self.proxy.clone() {
                // Effects finishing on other threads wake the loop to run a frame.
                app.set_waker(move || {
                    let _ = p.send_event(B::wake_event());
                });
            }
            if self.trace_path.is_some() {
                app.enable_perfetto_trace();
                app.trace_wake("init");
            }
            if let Err(e) = self.backend.on_init(
                el,
                self.proxy.as_ref().expect("proxy set"),
                &window,
                &mut app,
                self.deadline.is_some(),
            ) {
                self.init_error = Some(e);
                el.exit();
                return;
            }
            if self.backend.hide_until_ready() {
                window.set_visible(true);
            }
            window.request_redraw();
            self.redraw_pending = Some("initial");
            (self.app, self.window) = (Some(app), Some(window));
        }
        fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, ev: WindowEvent) {
            if let Some(w) = &self.window {
                self.backend.on_window_event(w, &ev);
            }
            match ev {
                WindowEvent::CloseRequested => el.exit(),
                WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                    // winit follows up with `Resized` carrying the new physical size.
                    self.input.set_scale_factor(scale_factor);
                    if let Some(a) = &mut self.app {
                        a.set_scale_factor(scale_factor as f32);
                    }
                }
                WindowEvent::Resized(s) if s.width > 0 && s.height > 0 => {
                    let scale = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
                    if let Some(a) = &mut self.app {
                        a.set_scale_factor(scale as f32);
                        a.resize(logical_size(s.width, s.height, scale));
                    }
                    self.backend
                        .on_resize(Size::new(s.width as f32, s.height as f32));
                    self.request_redraw("resize");
                }
                WindowEvent::Resized(_) => {}
                WindowEvent::RedrawRequested => {
                    let wake = self.redraw_pending.take().unwrap_or("window");
                    if let Some(a) = &mut self.app {
                        a.trace_wake(wake);
                        self.backend.on_redraw(a, &mut self.input);
                        if a.exit_requested() {
                            el.exit();
                            return;
                        }
                        if let Some(t) = a.take_copied_text() {
                            self.backend.copy(&t);
                        }
                        if let Some(w) = &self.window {
                            sync_ime(w, &mut self.ime, a.ime_cursor_area());
                            let next_cursor = a.cursor_icon();
                            if next_cursor != self.cursor {
                                self.cursor = next_cursor;
                                w.set_cursor(to_winit_cursor(next_cursor));
                            }
                        }
                    }
                }
                other => match self.input.on_event(other, || self.backend.paste()) {
                    InputResponse::Redraw => self.request_redraw("input"),
                    InputResponse::Exit => el.exit(),
                    InputResponse::NoRedraw => {}
                },
            }
        }
    }

    let mut runner = Loop {
        model: Some(model),
        title: title.to_owned(),
        size,
        app: None,
        window: None,
        input: WinitInput::default(),
        ime: (false, None),
        cursor: CursorIcon::Default,
        trace_path: trace
            .then(|| std::env::var_os("IRUI_TRACE_FILE").map(Into::into))
            .flatten(),
        deadline: std::env::var("IRUI_SMOKE_SECONDS")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .map(|s| Instant::now() + Duration::from_secs_f64(s)),
        waker_registered: false,
        proxy: None,
        backend,
        init_error: None,
        redraw_pending: None,
        #[cfg(feature = "automation")]
        automation: None,
        #[cfg(feature = "automation")]
        automation_wakes: Arc::default(),
    };
    let el = EventLoop::<E>::with_user_event().build()?;
    runner.proxy = Some(el.create_proxy());
    if runner.deadline.is_some() {
        el.set_control_flow(ControlFlow::Poll);
    }
    el.run_app(&mut runner)?;
    if let Some(e) = runner.init_error {
        return Err(e);
    }
    if let (Some(path), Some(app)) = (runner.trace_path, runner.app) {
        use std::io::{BufWriter, Write};
        let mut f = BufWriter::new(std::fs::File::create_new(path)?);
        app.write_perfetto_trace(&mut f)?;
        f.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::dpi::PhysicalPosition;
    use winit::event::{DeviceId, TouchPhase};

    #[test]
    fn pointer_key_paste_and_ime() {
        let (mut inp, did, no_cb) = (WinitInput::default(), DeviceId::dummy(), || panic!());
        let wh = |delta| WindowEvent::MouseWheel {
            device_id: did,
            delta,
            phase: TouchPhase::Moved,
        };
        let (line, pad) = (
            MouseScrollDelta::LineDelta(7.0, 1.0),
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(10.0, -2.25)),
        );
        assert_eq!(inp.on_event(wh(line), no_cb), InputResponse::NoRedraw);
        let btn = |state| WindowEvent::MouseInput {
            device_id: did,
            state,
            button: MouseButton::Left,
        };
        for e in [
            WindowEvent::CursorMoved {
                device_id: did,
                position: PhysicalPosition::new(12.25, 8.5),
            },
            wh(line),
            wh(pad),
            btn(ElementState::Pressed),
            btn(ElementState::Released),
        ] {
            assert_eq!(inp.on_event(e, no_cb), InputResponse::Redraw);
        }
        let norm = || FrameInput {
            mouse: Some(Point::new(4.0, 2.0)),
            mouse_down: true,
            ..Default::default()
        };
        let f = inp.take_frame(Some(norm()), Some(19));
        assert_eq!(
            (f.mouse, f.scroll_y, f.access_click),
            (Some(Point::new(12.25, 8.5)), -25.75, Some(19))
        );
        assert!(f.click_edge && f.mouse_down);
        let n = inp.take_frame(Some(norm()), None);
        assert_eq!(
            (n.mouse, n.scroll_y, n.click_edge),
            (Some(Point::new(4.0, 2.0)), 0.0, false)
        );
        assert!(!inp.take_frame(None, None).mouse_down);
        assert_eq!(
            inp.on_event(WindowEvent::CursorLeft { device_id: did }, || None),
            InputResponse::Redraw
        );
        assert_eq!(
            inp.on_event(WindowEvent::CursorLeft { device_id: did }, || None),
            InputResponse::NoRedraw
        );
        assert!(inp.take_frame(None, None).mouse.is_none());

        inp.on_event(btn(ElementState::Pressed), || None);
        assert!(inp.take_frame(None, None).mouse_down);
        inp.on_event(WindowEvent::Focused(false), || None);
        assert!(!inp.take_frame(None, None).mouse_down, "no stuck drag");

        // HiDPI: physical cursor positions and pixel deltas become logical.
        inp.set_scale_factor(2.0);
        inp.on_event(
            WindowEvent::CursorMoved {
                device_id: did,
                position: PhysicalPosition::new(24.5, 17.0),
            },
            no_cb,
        );
        inp.on_event(
            wh(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
                0.0, 8.0,
            ))),
            no_cb,
        );
        let f = inp.take_frame(None, None);
        assert_eq!((f.mouse, f.scroll_y), (Some(Point::new(12.25, 8.5)), -4.0));
        assert_eq!(logical_size(300, 150, 1.5), Size::new(200.0, 100.0));
        assert_eq!(logical_size(300, 150, 0.0), Size::new(300.0, 150.0));
        inp.set_scale_factor(1.0);

        let code = PhysicalKey::Code;
        let (none, v) = (Key::Named(NamedKey::Tab), Key::Character("v".into()));
        assert_eq!(
            inp.on_event(
                WindowEvent::ModifiersChanged(ModifiersState::SHIFT.into()),
                no_cb
            ),
            InputResponse::NoRedraw
        );
        inp.press(code(KeyCode::Tab), &none, true, Some("\t"), no_cb);
        let f = inp.take_frame(None, None);
        assert!(f.key == Some(KeyAction::BackTab) && f.text.is_empty());
        for rep in [false, true] {
            inp.press(code(KeyCode::NumpadEnter), &none, rep, Some("\r"), no_cb);
            let f = inp.take_frame(None, None);
            assert_eq!(f.key, Some(KeyAction::Enter));
            assert_eq!(f.key_repeat, rep);
        }
        inp.press(code(KeyCode::Backspace), &none, true, Some("\u{8}"), no_cb);
        inp.press(code(KeyCode::Space), &none, true, Some(" "), no_cb);
        inp.press(code(KeyCode::KeyV), &v, false, Some("é\n\r\u{7}"), no_cb);
        inp.on_event(
            WindowEvent::ModifiersChanged(ModifiersState::CONTROL.into()),
            no_cb,
        );
        inp.press(code(KeyCode::KeyV), &v, false, None, || {
            Some("paste".into())
        });
        inp.press(code(KeyCode::KeyV), &v, true, None, || None);
        let f = inp.take_frame(None, None);
        assert_eq!(
            (f.backspace, f.key, f.text.as_str(), f.paste.as_deref()),
            (true, None, " é\n", Some("paste"))
        );
        assert!(!inp.take_frame(None, None).has_events());

        let pre = |s: &str| WindowEvent::Ime(Ime::Preedit(s.into(), None));
        assert_eq!(inp.on_event(pre("日"), || None), InputResponse::Redraw);
        assert_eq!(
            inp.take_frame(None, None).ime_composition.as_deref(),
            Some("日")
        );
        assert_eq!(
            inp.take_frame(None, None).ime_composition.as_deref(),
            Some("日")
        );
        assert_eq!(inp.on_event(pre(""), || None), InputResponse::Redraw);
        assert!(inp.take_frame(None, None).ime_composition.is_none());
        inp.on_event(pre("に"), || None);
        inp.on_event(WindowEvent::Ime(Ime::Commit("日本".into())), || None);
        let c = inp.take_frame(None, None);
        assert_eq!(
            (c.ime_composition, c.ime_commit.as_deref()),
            (None, Some("日本"))
        );
        assert!(inp.take_frame(None, None).ime_commit.is_none());
    }
    #[test]
    fn mouse_press_keeps_its_own_modifiers_until_the_next_frame() {
        let mut input = WinitInput::default();
        let no_clipboard = || None;
        for shift_held in [true, false] {
            let before = if shift_held {
                ModifiersState::SHIFT
            } else {
                ModifiersState::empty()
            };
            input.on_event(WindowEvent::ModifiersChanged(before.into()), no_clipboard);
            input.on_event(
                WindowEvent::MouseInput {
                    device_id: DeviceId::dummy(),
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                },
                no_clipboard,
            );
            let after = before ^ ModifiersState::SHIFT;
            input.on_event(WindowEvent::ModifiersChanged(after.into()), no_clipboard);
            let frame = input.take_frame(None, None);
            assert!(frame.click_edge);
            assert_eq!(frame.mods.shift, shift_held);
            input.on_event(
                WindowEvent::MouseInput {
                    device_id: DeviceId::dummy(),
                    state: ElementState::Released,
                    button: MouseButton::Left,
                },
                no_clipboard,
            );
        }
    }

    #[test]
    fn shortcuts_modifiers_and_arrows() {
        let (mut inp, no_cb) = (WinitInput::default(), || None);
        let code = PhysicalKey::Code;
        let ch = |c: &str| Key::Character(c.into());
        let mods = |inp: &mut WinitInput, m: ModifiersState| {
            inp.on_event(WindowEvent::ModifiersChanged(m.into()), || None);
        };
        let cmd = if cfg!(target_os = "macos") {
            ModifiersState::SUPER
        } else {
            ModifiersState::CONTROL
        };
        mods(&mut inp, cmd);
        for (k, want) in [
            ("a", EditCommand::SelectAll),
            ("C", EditCommand::Copy),
            ("x", EditCommand::Cut),
            ("z", EditCommand::Undo),
            ("y", EditCommand::Redo),
        ] {
            inp.press(code(KeyCode::KeyQ), &ch(k), false, Some(k), no_cb);
            let f = inp.take_frame(None, None);
            assert_eq!((f.command, f.text.as_str()), (Some(want), ""), "{k}");
        }
        mods(&mut inp, cmd | ModifiersState::SHIFT);
        inp.press(code(KeyCode::KeyZ), &ch("z"), false, Some("Z"), no_cb);
        assert_eq!(inp.take_frame(None, None).command, Some(EditCommand::Redo));
        // AltGr (Ctrl+Alt on Windows layouts) types text, not shortcuts.
        if !cfg!(target_os = "macos") {
            mods(&mut inp, ModifiersState::CONTROL | ModifiersState::ALT);
            inp.press(code(KeyCode::KeyQ), &ch("@"), false, Some("@"), no_cb);
            let f = inp.take_frame(None, None);
            assert_eq!((f.command, f.text.as_str()), (None, "@"));
        }
        let word = if cfg!(target_os = "macos") {
            ModifiersState::ALT
        } else {
            ModifiersState::CONTROL
        };
        mods(&mut inp, word | ModifiersState::SHIFT);
        let named = Key::Named(NamedKey::ArrowLeft);
        inp.press(code(KeyCode::ArrowLeft), &named, false, None, no_cb);
        let f = inp.take_frame(None, None);
        assert_eq!(
            (f.key, f.mods),
            (
                Some(KeyAction::Left),
                KeyMods {
                    shift: true,
                    word: true
                }
            )
        );
        mods(&mut inp, ModifiersState::empty());
        for (c, k) in [
            (KeyCode::ArrowUp, KeyAction::Up),
            (KeyCode::ArrowDown, KeyAction::Down),
        ] {
            inp.press(code(c), &named, false, None, no_cb);
            let f = inp.take_frame(None, None);
            assert_eq!((f.key, f.mods), (Some(k), KeyMods::default()));
        }
        inp.on_event(
            WindowEvent::Ime(Ime::Preedit("にほ".into(), Some((3, 3)))),
            || None,
        );
        let f = inp.take_frame(None, None);
        assert_eq!(
            (f.ime_composition.as_deref(), f.ime_cursor),
            (Some("にほ"), Some(3))
        );
        inp.on_event(WindowEvent::Ime(Ime::Disabled), || None);
        assert!(inp.take_frame(None, None).ime_composition.is_none());
    }

    #[test]
    fn escape_shortcuts_function_keys_and_multi_button_mouse() {
        let (mut inp, did, no_cb) = (WinitInput::default(), DeviceId::dummy(), || None);
        let code = PhysicalKey::Code;
        // Escape maps to KeyAction::Escape and does not exit the window.
        inp.press(
            code(KeyCode::Escape),
            &Key::Named(NamedKey::Escape),
            false,
            None,
            no_cb,
        );
        let f = inp.take_frame(None, None);
        assert_eq!(f.key, Some(KeyAction::Escape));

        // Function key F5.
        inp.press(
            code(KeyCode::F5),
            &Key::Named(NamedKey::F5),
            false,
            None,
            no_cb,
        );
        assert_eq!(inp.take_frame(None, None).function_key, Some(5));

        // Cmd/Ctrl+Shift+P shortcut chord.
        let cmd = if cfg!(target_os = "macos") {
            ModifiersState::SUPER
        } else {
            ModifiersState::CONTROL
        };
        inp.on_event(
            WindowEvent::ModifiersChanged((cmd | ModifiersState::SHIFT).into()),
            no_cb,
        );
        inp.press(
            code(KeyCode::KeyP),
            &Key::Character("P".into()),
            false,
            Some("P"),
            no_cb,
        );
        inp.on_event(
            WindowEvent::ModifiersChanged(ModifiersState::empty().into()),
            no_cb,
        );
        inp.press(
            code(KeyCode::F6),
            &Key::Named(NamedKey::F6),
            false,
            None,
            no_cb,
        );
        let f = inp.take_frame(None, None);
        assert_eq!(f.function_key, Some(6));
        assert_eq!(f.shortcut_key, Some('p'));
        assert_eq!(f.shortcut_mods, KeyModifiers::COMMAND.with_shift());
        assert!(f.text.is_empty());

        // Right-click, middle-click, horizontal scroll, and double/triple-click.
        inp.on_event(
            WindowEvent::CursorMoved {
                device_id: did,
                position: PhysicalPosition::new(50.0, 40.0),
            },
            no_cb,
        );
        assert_eq!(
            inp.on_event(
                WindowEvent::MouseInput {
                    device_id: did,
                    state: ElementState::Pressed,
                    button: MouseButton::Right,
                },
                no_cb
            ),
            InputResponse::Redraw
        );
        assert_eq!(
            inp.on_event(
                WindowEvent::MouseInput {
                    device_id: did,
                    state: ElementState::Pressed,
                    button: MouseButton::Middle,
                },
                no_cb
            ),
            InputResponse::Redraw
        );
        inp.on_event(
            WindowEvent::MouseWheel {
                device_id: did,
                delta: MouseScrollDelta::LineDelta(2.0, 0.0),
                phase: TouchPhase::Moved,
            },
            no_cb,
        );
        let f = inp.take_frame(None, None);
        assert!(f.right_click && f.middle_click);
        assert_eq!(f.scroll_x, -56.0);

        for expected_count in [1u8, 2, 3] {
            inp.on_event(
                WindowEvent::MouseInput {
                    device_id: did,
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                },
                no_cb,
            );
            inp.on_event(
                WindowEvent::MouseInput {
                    device_id: did,
                    state: ElementState::Released,
                    button: MouseButton::Left,
                },
                no_cb,
            );
            assert_eq!(inp.take_frame(None, None).click_count, expected_count);
        }
    }

    #[test]
    fn window_options_builder_applies_constraints_and_flags() {
        let opts = WindowOptions::default()
            .min_size(320.0, 200.0)
            .max_size(1280.0, 720.0)
            .position(100.0, 50.0)
            .resizable(false)
            .decorations(false)
            .maximized(true)
            .always_on_top(true)
            .fullscreen(true);
        let attrs = opts.apply_to(winit::window::WindowAttributes::default());
        assert!(attrs.min_inner_size.is_some());
        assert!(attrs.max_inner_size.is_some());
        assert!(attrs.position.is_some());
        assert!(!attrs.resizable);
        assert!(!attrs.decorations);
        assert!(attrs.maximized);
        assert_eq!(attrs.window_level, winit::window::WindowLevel::AlwaysOnTop);
        assert!(attrs.fullscreen.is_some());
    }
}
