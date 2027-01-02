//! GTK4 native host (feature `gtk`, Linux targets only): maps arena
//! snapshots onto live GTK widgets — changed properties only (the
//! projector diffs; this host just applies), mirroring
//! the Win32 host's contract. After a main-loop turn,
//! drain button and checkbox activations for `FrameInput::access_click`,
//! text edits, and slider values to the app model, and mirror
//! [`GtkHost::focused_node`] into app focus.
//!
//! shortcut: this binds a hand-written FFI subset of libgtk-4 instead of
//! gtk4-rs, so it type-checks anywhere (`cargo check --target
//! x86_64-unknown-linux-gnu`) without system GTK headers; swap in gtk4-rs
//! bindings when a Linux host can verify them. Runtime behaviour is
//! exercised on Linux; everywhere else this module is only type-checked.
//! Menus use the model-based `GtkPopoverMenuBar` + `GSimpleActionGroup`
//! (the `GtkMenuBar` widget family was removed from current libgtk-4).

use crate::{relative_rect, validate_menu, ControlEvents, HostError, NativeHost, MAX_PENDING};
use irui_core::core::{FastMap, NodeId};
use irui_core::tree::{Kind, NodeSnapshot};
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_int, c_ulong, c_void};

/// Opaque GTK widget, as handed out by [`GtkHost::widget_of`].
#[repr(C)]
pub struct GtkWidget {
    _opaque: [u8; 0],
}

type Widget = *mut GtkWidget;

#[allow(non_camel_case_types)]
mod ffi {
    use super::{c_char, c_double, c_int, c_ulong, c_void, Widget};
    #[link(name = "gtk-4")]
    unsafe extern "C" {
        pub fn gtk_init();
        pub fn gtk_window_new() -> Widget;
        pub fn gtk_window_set_title(w: Widget, t: *const c_char);
        pub fn gtk_window_set_default_size(w: Widget, wd: c_int, ht: c_int);
        pub fn gtk_window_set_hide_on_close(w: Widget, s: c_int);
        pub fn gtk_window_set_child(w: Widget, c: Widget);
        pub fn gtk_window_get_focus(w: Widget) -> Widget;
        pub fn gtk_window_present(w: Widget);
        pub fn gtk_window_destroy(w: Widget);
        #[cfg(test)]
        pub fn gtk_window_close(w: Widget);
        pub fn gtk_overlay_new() -> Widget;
        pub fn gtk_overlay_add_overlay(o: Widget, child: Widget);
        pub fn gtk_overlay_set_child(o: Widget, child: Widget);
        pub fn gtk_overlay_get_child(o: Widget) -> Widget;
        pub fn gtk_overlay_remove_overlay(o: Widget, child: Widget);
        pub fn gtk_overlay_set_measure_overlay(o: Widget, child: Widget, measure: c_int);
        pub fn gtk_overlay_set_clip_overlay(o: Widget, child: Widget, clip: c_int);
        pub fn gtk_fixed_new() -> Widget;
        pub fn gtk_picture_new() -> Widget;
        pub fn gtk_gesture_drag_new() -> *mut c_void;
        pub fn gtk_gesture_single_set_button(gesture: *mut c_void, button: u32);
        pub fn gtk_event_controller_get_widget(controller: *mut c_void) -> Widget;
        pub fn gtk_widget_add_controller(widget: Widget, controller: *mut c_void);
        pub fn gtk_picture_set_paintable(widget: Widget, texture: *mut c_void);
        #[cfg(test)]
        pub fn gtk_picture_get_paintable(widget: Widget) -> *mut c_void;
        #[cfg(test)]
        pub fn gdk_texture_get_width(texture: *mut c_void) -> c_int;
        #[cfg(test)]
        pub fn gdk_texture_get_height(texture: *mut c_void) -> c_int;
        pub fn gdk_texture_new_from_bytes(
            bytes: *mut c_void,
            error: *mut *mut c_void,
        ) -> *mut c_void;
        pub fn gtk_fixed_put(f: Widget, w: Widget, x: c_double, y: c_double);
        pub fn gtk_fixed_move(f: Widget, w: Widget, x: c_double, y: c_double);
        pub fn gtk_fixed_remove(f: Widget, w: Widget);
        pub fn gtk_label_new(t: *const c_char) -> Widget;
        pub fn gtk_widget_get_first_child(widget: Widget) -> Widget;
        pub fn gtk_widget_get_next_sibling(widget: Widget) -> Widget;
        pub fn gtk_label_get_type() -> usize;
        pub fn gtk_label_set_attributes(widget: Widget, attrs: *mut c_void);
        pub fn gtk_entry_set_attributes(widget: Widget, attrs: *mut c_void);
        pub fn gtk_label_set_text(l: Widget, t: *const c_char);
        pub fn gtk_button_new_with_label(t: *const c_char) -> Widget;
        #[cfg(test)]
        pub fn gtk_button_get_label(b: Widget) -> *const c_char;
        pub fn gtk_button_set_label(b: Widget, t: *const c_char);
        pub fn gtk_check_button_new_with_label(t: *const c_char) -> Widget;
        pub fn gtk_check_button_set_label(b: Widget, t: *const c_char);
        pub fn gtk_check_button_set_active(b: Widget, a: c_int);
        pub fn gtk_entry_new() -> Widget;
        pub fn gtk_entry_set_visibility(e: Widget, visible: c_int);
        pub fn gtk_editable_set_text(e: Widget, t: *const c_char);
        pub fn gtk_editable_get_text(e: Widget) -> *const c_char;
        pub fn gtk_scale_new(o: c_int, adj: *mut c_void) -> Widget;
        pub fn gtk_scale_set_draw_value(s: Widget, d: c_int);
        pub fn gtk_scale_set_digits(s: Widget, digits: c_int);
        pub fn gtk_adjustment_new(
            v: c_double,
            lo: c_double,
            hi: c_double,
            s: c_double,
            p: c_double,
            ps: c_double,
        ) -> *mut c_void;
        pub fn gtk_range_set_value(r: Widget, v: c_double);
        pub fn gtk_range_get_value(r: Widget) -> c_double;
        pub fn gtk_range_get_adjustment(r: Widget) -> *mut c_void;
        pub fn gtk_adjustment_get_lower(adj: *mut c_void) -> c_double;
        pub fn gtk_adjustment_get_upper(adj: *mut c_void) -> c_double;
        pub fn gtk_adjustment_configure(
            adj: *mut c_void,
            value: c_double,
            lower: c_double,
            upper: c_double,
            step: c_double,
            page: c_double,
            page_size: c_double,
        );
        pub fn gtk_widget_set_can_target(w: Widget, can_target: c_int);
        pub fn gtk_widget_set_opacity(w: Widget, opacity: c_double);
        pub fn gtk_accessible_update_property(w: Widget, first: c_int, ...);
        pub fn gtk_progress_bar_new() -> Widget;
        pub fn gtk_progress_bar_set_fraction(b: Widget, f: c_double);
        pub fn gtk_progress_bar_set_show_text(b: Widget, s: c_int);
        pub fn gtk_widget_set_sensitive(widget: Widget, sensitive: c_int);
        pub fn gtk_widget_set_focusable(widget: Widget, focusable: c_int);
        pub fn gtk_check_button_get_type() -> usize;
        pub fn gtk_check_button_get_active(widget: Widget) -> c_int;
        pub fn gtk_check_button_set_inconsistent(widget: Widget, inconsistent: c_int);
        pub fn gtk_widget_set_size_request(w: Widget, wd: c_int, ht: c_int);
        pub fn gtk_widget_set_vexpand(w: Widget, e: c_int);
        pub fn gtk_widget_get_visible(w: Widget) -> c_int;
        pub fn gtk_widget_get_width(w: Widget) -> c_int;
        pub fn gtk_widget_get_height(w: Widget) -> c_int;
        pub fn gtk_box_new(o: c_int, s: c_int) -> Widget;
        pub fn gtk_box_append(b: Widget, c: Widget);
        pub fn gtk_box_prepend(b: Widget, c: Widget);
        pub fn gtk_popover_menu_bar_new_from_model(m: *mut c_void) -> Widget;
        pub fn gtk_popover_menu_bar_set_menu_model(bar: Widget, model: *mut c_void);
        pub fn gtk_widget_insert_action_group(w: Widget, p: *const c_char, g: *mut c_void);
        pub fn gtk_widget_get_parent(w: Widget) -> Widget;
        pub fn gtk_widget_get_root(w: Widget) -> Widget;
        #[cfg(test)]
        pub fn gtk_widget_grab_focus(w: Widget) -> c_int;
        #[cfg(test)]
        pub fn gtk_editable_insert_text(e: Widget, t: *const c_char, l: c_int, p: *mut c_int);
        #[cfg(test)]
        pub fn gtk_editable_select_region(e: Widget, s: c_int, end: c_int);
        #[cfg(test)]
        pub fn gtk_editable_get_selection_bounds(
            e: Widget,
            s: *mut c_int,
            end: *mut c_int,
        ) -> c_int;
        #[cfg(test)]
        pub fn gtk_widget_activate_action_variant(
            w: Widget,
            n: *const c_char,
            a: *mut c_void,
        ) -> c_int;
    }
    #[link(name = "pango-1.0")]
    unsafe extern "C" {
        pub fn pango_attr_list_new() -> *mut c_void;
        pub fn pango_attr_list_insert(attrs: *mut c_void, attr: *mut c_void);
        pub fn pango_attr_list_unref(attrs: *mut c_void);
        pub fn pango_attr_size_new_absolute(size: c_int) -> *mut c_void;
        pub fn pango_attr_weight_new(weight: c_int) -> *mut c_void;
        pub fn pango_attr_style_new(style: c_int) -> *mut c_void;
        pub fn pango_attr_underline_new(underline: c_int) -> *mut c_void;
        pub fn pango_attr_strikethrough_new(strike: c_int) -> *mut c_void;
    }
    #[link(name = "glib-2.0")]
    unsafe extern "C" {
        pub fn g_bytes_new(data: *const c_void, size: usize) -> *mut c_void;
        pub fn g_bytes_unref(bytes: *mut c_void);
        pub fn g_error_free(error: *mut c_void);
    }
    #[link(name = "gobject-2.0")]
    unsafe extern "C" {
        pub fn g_type_check_instance_is_a(instance: *mut c_void, ty: usize) -> c_int;
        pub fn g_object_ref_sink(o: *mut c_void) -> *mut c_void;
        pub fn g_object_unref(o: *mut c_void);
        pub fn g_signal_connect_data(
            i: *mut c_void,
            s: *const c_char,
            cb: *mut c_void,
            d: *mut c_void,
            dn: *const c_void,
            f: c_int,
        ) -> c_ulong;
        #[cfg(test)]
        pub fn g_signal_emit_by_name(i: *mut c_void, s: *const c_char, ...);
    }
    #[link(name = "gio-2.0")]
    unsafe extern "C" {
        pub fn g_menu_new() -> *mut c_void;
        pub fn g_menu_append(m: *mut c_void, l: *const c_char, a: *const c_char);
        pub fn g_menu_append_submenu(m: *mut c_void, l: *const c_char, s: *mut c_void);
        pub fn g_simple_action_new(n: *const c_char, p: *const c_void) -> *mut c_void;
        pub fn g_simple_action_group_new() -> *mut c_void;
        pub fn g_action_map_add_action(m: *mut c_void, a: *mut c_void);
    }
}

thread_local! {
    static INPUT: RefCell<FastMap<usize, ControlEvents>> = RefCell::default();
    static SUPPRESS: Cell<u32> = const { Cell::new(0) };
}

/// Setting entry text or range values from the host emits the same signals
/// a user drag would; hold this guard around those calls so they never
/// echo back into the drain queues.
struct SuppressGuard;
impl SuppressGuard {
    fn new() -> Self {
        SUPPRESS.with(|s| s.set(s.get() + 1));
        Self
    }
}
impl Drop for SuppressGuard {
    fn drop(&mut self) {
        SUPPRESS.with(|s| s.set(s.get() - 1));
    }
}

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap_or_default()
}
fn with_input<T>(w: Widget, f: impl FnOnce(&mut ControlEvents) -> Option<T>) -> Option<T> {
    // SAFETY: `w` is a live GtkWidget delivered by a GTK signal or owned by a host.
    let root = unsafe { ffi::gtk_widget_get_root(w) };
    (!root.is_null()).then(|| INPUT.with(|m| f(m.borrow_mut().get_mut(&(root as usize))?)))?
}

unsafe extern "C" fn on_clicked(w: Widget, _: *mut c_void) {
    if SUPPRESS.with(|s| s.get() == 0) {
        with_input(w, |i| {
            i.click(w as usize);
            Some(())
        });
    }
}

unsafe extern "C" fn on_entry_changed(w: Widget, _: *mut c_void) {
    if SUPPRESS.with(|s| s.get() == 0) {
        if let Some(value) = read_entry(w) {
            with_input(w, |i| {
                i.text_edited(w as usize, value);
                Some(())
            });
        }
    }
}

unsafe extern "C" fn on_value_changed(w: Widget, _: *mut c_void) {
    if SUPPRESS.with(|s| s.get() == 0) {
        // SAFETY: this callback is connected to the value-changed signal on a GtkScale.
        let value = unsafe {
            let adjustment = ffi::gtk_range_get_adjustment(w);
            let minimum = ffi::gtk_adjustment_get_lower(adjustment);
            let span = ffi::gtk_adjustment_get_upper(adjustment) - minimum;
            if !span.is_finite() || span <= 0.0 {
                return;
            }
            ((ffi::gtk_range_get_value(w) - minimum) / span).clamp(0.0, 1.0)
        };
        with_input(w, |i| {
            i.slider_moved(w as usize, value);
            Some(())
        });
    }
}

unsafe extern "C" fn on_action_activate(act: *mut c_void, _: *mut c_void, _: *mut c_void) {
    INPUT.with(|m| {
        for input in m.borrow_mut().values_mut() {
            if let Some(&cmd) = input.menu_actions.get(&(act as usize)) {
                if input.menu_pending.len() < MAX_PENDING {
                    input.menu_pending.push_back(cmd);
                }
                return;
            }
        }
    });
}

fn connect(w: Widget, sig: &str, cb: *mut c_void) {
    let s = cstr(sig);
    // SAFETY: `w` is a live GObject, `s` is NUL-terminated, `cb` matches signal ABI.
    unsafe {
        ffi::g_signal_connect_data(
            w.cast(),
            s.as_ptr(),
            cb,
            std::ptr::null_mut(),
            std::ptr::null(),
            0,
        );
    }
}

unsafe extern "C" fn on_canvas_begin(
    gesture: *mut c_void,
    x: c_double,
    y: c_double,
    _: *mut c_void,
) {
    // SAFETY: drag-begin supplies a live controller and local widget coordinates.
    let widget = unsafe { ffi::gtk_event_controller_get_widget(gesture) };
    with_input(widget, |input| {
        input.drag_origins.insert(widget as usize, (x, y));
        input.pointer(
            widget as usize,
            irui_core::core::Point::new(x as f32, y as f32),
            true,
            true,
        );
        Some(())
    });
}
unsafe fn canvas_offset(gesture: *mut c_void, x: c_double, y: c_double, down: bool) {
    // SAFETY: GTK supplies a live gesture controller to its signal callbacks.
    let widget = unsafe { ffi::gtk_event_controller_get_widget(gesture) };
    with_input(widget, |input| {
        let key = widget as usize;
        let (start_x, start_y) = if down {
            input.drag_origins.get(&key).copied()
        } else {
            input.drag_origins.remove(&key)
        }?;
        input.pointer(
            key,
            irui_core::core::Point::new((start_x + x) as f32, (start_y + y) as f32),
            false,
            down,
        );
        Some(())
    });
}
unsafe extern "C" fn on_canvas_update(
    gesture: *mut c_void,
    x: c_double,
    y: c_double,
    _: *mut c_void,
) {
    // SAFETY: GTK signal signature matches GtkGestureDrag::drag-update.
    unsafe {
        canvas_offset(gesture, x, y, true);
    }
}
unsafe extern "C" fn on_canvas_end(gesture: *mut c_void, x: c_double, y: c_double, _: *mut c_void) {
    // SAFETY: GTK signal signature matches GtkGestureDrag::drag-end.
    unsafe {
        canvas_offset(gesture, x, y, false);
    }
}

fn read_entry(e: Widget) -> Option<String> {
    // SAFETY: `e` is a live GtkEditable; GTK returns a NUL-terminated string valid until mutated.
    let p = unsafe { ffi::gtk_editable_get_text(e) };
    // SAFETY: `p` is non-null and points at that NUL-terminated string.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

/// Live GTK widget tree owned by one top-level window.
pub struct GtkHost {
    window: Widget,
    root_fixed: Widget,
    viewport: Widget,
    menu_box: Widget,
    menu_bar: Option<Widget>,
    map: FastMap<NodeId, Widget>,
    origins: FastMap<NodeId, (f32, f32)>,
    canvas_ranges: FastMap<NodeId, Option<Widget>>,
}

impl GtkHost {
    /// Opens a GTK window. Call on the thread that runs the GTK main loop, and only from one thread per process.
    pub fn new(title: &str, width: u32, height: u32) -> Self {
        static THREAD: std::sync::OnceLock<std::thread::ThreadId> = std::sync::OnceLock::new();
        let tid = std::thread::current().id();
        let owner = THREAD.get_or_init(|| {
            // SAFETY: runs once on the GTK owning thread.
            unsafe { ffi::gtk_init() };
            tid
        });
        assert_eq!(tid, *owner, "GTK hosts must use the GTK owning thread");
        // SAFETY: called on the GTK owning thread; all created widgets are non-null and live.
        let (window, root_fixed, viewport, menu_box) = unsafe {
            let w = ffi::gtk_window_new();
            assert!(!w.is_null(), "gtk_window_new returned null");
            ffi::gtk_window_set_title(w, cstr(title).as_ptr());
            ffi::gtk_window_set_default_size(w, width as c_int, height as c_int);
            ffi::gtk_window_set_hide_on_close(w, 1);
            let (rf, mb) = (ffi::gtk_fixed_new(), ffi::gtk_box_new(1, 0));
            // Size requests describe the projected layout inside the viewport.
            // Keep the whole fixed tree out of the window's minimum measurement.
            let viewport = ffi::gtk_overlay_new();
            ffi::gtk_overlay_add_overlay(viewport, rf);
            ffi::gtk_overlay_set_measure_overlay(viewport, rf, 0);
            ffi::gtk_overlay_set_clip_overlay(viewport, rf, 1);
            ffi::gtk_widget_set_vexpand(viewport, 1);
            ffi::gtk_box_append(mb, viewport);
            ffi::gtk_window_set_child(w, mb);
            (w, rf, viewport, mb)
        };
        INPUT.with(|m| {
            m.borrow_mut()
                .insert(window as usize, ControlEvents::default())
        });
        // SAFETY: `window` is live and owned by this host.
        unsafe { ffi::gtk_window_present(window) };
        Self {
            window,
            root_fixed,
            viewport,
            menu_box,
            menu_bar: None,
            map: FastMap::default(),
            origins: FastMap::default(),
            canvas_ranges: FastMap::default(),
        }
    }

    /// The native widget projected for `id`, if any. Canvases expose their GtkPicture.
    pub fn widget_of(&self, id: NodeId) -> Option<Widget> {
        let widget = *self.map.get(&id)?;
        if self.canvas_ranges.contains_key(&id) {
            // SAFETY: the overlay owns the picture for the lifetime of this canvas.
            Some(unsafe { ffi::gtk_overlay_get_child(widget) })
        } else {
            Some(widget)
        }
    }
    /// Take the oldest menu command after a main-loop turn. Only this
    /// host's registered menu item IDs are returned.
    pub fn next_menu_command(&mut self) -> Option<u16> {
        self.with_root(|i| i.next_menu())
    }
    /// Take the oldest pending button-class activation (push button or
    /// check button) after a main-loop turn. Feed the ID into `access_click`.
    pub fn next_button_click(&mut self) -> Option<NodeId> {
        self.with_root(|i| i.next_click())
    }

    /// Report this host's focused projected widget. Call after a native
    /// focus change and pass the result to the app's `set_focus_by_id`.
    pub fn focused_node(&self) -> Option<NodeId> {
        // SAFETY: `window` is live; parent pointers stay inside this window hierarchy.
        let mut f = unsafe { ffi::gtk_window_get_focus(self.window) };
        while !f.is_null() {
            if let Some((&id, _)) = self.map.iter().find(|&(_, &w)| w == f) {
                return Some(id);
            }
            // SAFETY: `f` is a non-null widget in this window's hierarchy.
            f = unsafe { ffi::gtk_widget_get_parent(f) };
        }
        None
    }

    /// Install one menu, mirroring the Win32 host: labels must be nonempty
    /// and NUL-free, and the 1–64 command IDs distinct and nonzero.
    pub fn install_menu(&mut self, title: &str, commands: &[(u16, &str)]) -> Result<(), HostError> {
        if self.with_root(|i| Some(i.menu_installed)) == Some(true) {
            return Err(HostError::MenuAlreadyInstalled);
        }
        self.update_menu(title, commands)
    }

    /// Replace the host's menu group and discard queued commands from the old group.
    pub fn replace_menu(&mut self, title: &str, commands: &[(u16, &str)]) -> Result<(), HostError> {
        if self.menu_bar.is_none() {
            return Err(HostError::Runtime("no host-owned menu to replace".into()));
        }
        self.update_menu(title, commands)
    }

    fn update_menu(&mut self, title: &str, commands: &[(u16, &str)]) -> Result<(), HostError> {
        validate_menu(title, commands)?;
        self.with_root_mut(|input| {
            input.menu_actions.clear();
            input.menu_pending.clear();
        });
        // SAFETY: GLib/GTK constructors on the GTK owning thread; references transferred before unref.
        unsafe {
            let (group, sub) = (ffi::g_simple_action_group_new(), ffi::g_menu_new());
            for &(id, label) in commands {
                let act =
                    ffi::g_simple_action_new(cstr(&format!("cmd{id}")).as_ptr(), std::ptr::null());
                connect(act as Widget, "activate", on_action_activate as *mut c_void);
                self.with_root_mut(|i| {
                    i.menu_actions.insert(act as usize, id);
                });
                ffi::g_action_map_add_action(group, act);
                ffi::g_object_unref(act);
                ffi::g_menu_append(
                    sub,
                    cstr(label).as_ptr(),
                    cstr(&format!("app.cmd{id}")).as_ptr(),
                );
            }
            let bar_model = ffi::g_menu_new();
            ffi::g_menu_append_submenu(bar_model, cstr(title).as_ptr(), sub);
            ffi::g_object_unref(sub);
            ffi::gtk_widget_insert_action_group(self.window, cstr("app").as_ptr(), group);
            ffi::g_object_unref(group);
            if let Some(bar) = self.menu_bar {
                ffi::gtk_popover_menu_bar_set_menu_model(bar, bar_model);
            } else {
                let bar = ffi::gtk_popover_menu_bar_new_from_model(bar_model);
                ffi::gtk_box_prepend(self.menu_box, bar);
                self.menu_bar = Some(bar);
            }
            ffi::g_object_unref(bar_model);
        }
        self.with_root_mut(|i| i.menu_installed = true);
        Ok(())
    }

    /// Drain the latest native value (0..1) for one changed GtkScale.
    /// Consecutive changes coalesce per control until drained after a main-loop turn.
    pub fn next_slider_value(&mut self) -> Option<(NodeId, f64)> {
        self.with_root(|s| s.next_slider())
    }

    /// Bind a GtkEntry to its raw app value, not its snapshot display text.
    /// Call after the first snapshot and again when the app changes the
    /// value. Echoing the current value leaves the entry untouched; a
    /// different value replaces the contents and any pending edit.
    pub fn set_text_input_value(&mut self, id: NodeId, value: &str) -> Result<(), HostError> {
        let e = self.widget_of(id).ok_or(HostError::UnknownNode(id))?;
        let key = e as usize;
        if self.with_root(|i| Some(i.edits.contains_key(&key))) != Some(true) {
            return Err(HostError::NotTextInput(id));
        }
        let native = CString::new(value).map_err(|_| HostError::NulInText)?;
        if read_entry(e).as_deref() != Some(value) {
            let _g = SuppressGuard::new();
            // SAFETY: `e` is a live GtkEditable and `native` is NUL-terminated.
            unsafe { ffi::gtk_editable_set_text(e, native.as_ptr()) };
        }
        self.with_root_mut(|i| i.bind_edit(key, id));
        Ok(())
    }

    /// Drain the latest text for one changed bound GtkEntry. Forward the
    /// value to the app model by node ID before syncing it back. Consecutive changes
    /// coalesce per control until drained after a main-loop turn.
    pub fn next_text_edit(&mut self) -> Option<(NodeId, String)> {
        self.with_root(|s| s.next_edit())
    }

    fn with_root<T>(&self, f: impl FnOnce(&mut ControlEvents) -> Option<T>) -> Option<T> {
        INPUT.with(|m| f(m.borrow_mut().get_mut(&(self.window as usize))?))
    }
    fn with_root_mut(&self, f: impl FnOnce(&mut ControlEvents)) {
        self.with_root(|i| {
            f(i);
            Some(())
        });
    }
    fn parent(&self, node: &NodeSnapshot) -> Widget {
        node.parent
            .and_then(|p| self.map.get(&p).copied())
            .unwrap_or(self.root_fixed)
    }

    fn apply_typography(widget: Widget, node: &NodeSnapshot) {
        // SAFETY: the caller supplies a live widget created for node.kind. GTK
        // retains the attribute list and Pango owns the inserted attributes.
        unsafe {
            let mut label = match node.kind {
                Kind::Label | Kind::Image | Kind::TextInput => widget,
                Kind::Button | Kind::Checkbox => ffi::gtk_widget_get_first_child(widget),
                _ => return,
            };
            if matches!(node.kind, Kind::Button | Kind::Checkbox) {
                let label_type = ffi::gtk_label_get_type();
                while !label.is_null()
                    && ffi::g_type_check_instance_is_a(label.cast(), label_type) == 0
                {
                    label = ffi::gtk_widget_get_next_sibling(label);
                }
            }
            if label.is_null() {
                return;
            }
            const PANGO_SCALE: f32 = 1024.0;
            const PANGO_WEIGHT_BOLD: c_int = 700;
            const PANGO_STYLE_ITALIC: c_int = 2;
            const PANGO_UNDERLINE_SINGLE: c_int = 1;

            let list = ffi::pango_attr_list_new();
            let text = node.style.text;
            let size = crate::native_font_size(&node.style);
            ffi::pango_attr_list_insert(
                list,
                ffi::pango_attr_size_new_absolute((size * PANGO_SCALE).round() as c_int),
            );
            if text.bold {
                ffi::pango_attr_list_insert(list, ffi::pango_attr_weight_new(PANGO_WEIGHT_BOLD));
            }
            if text.italic {
                ffi::pango_attr_list_insert(list, ffi::pango_attr_style_new(PANGO_STYLE_ITALIC));
            }
            if text.underline {
                ffi::pango_attr_list_insert(
                    list,
                    ffi::pango_attr_underline_new(PANGO_UNDERLINE_SINGLE),
                );
            }
            if text.strikethrough {
                ffi::pango_attr_list_insert(list, ffi::pango_attr_strikethrough_new(1));
            }
            if node.kind == Kind::TextInput {
                ffi::gtk_entry_set_attributes(widget, list);
            } else {
                ffi::gtk_label_set_attributes(label, list);
            }
            ffi::pango_attr_list_unref(list);
        }
    }

    fn apply_state(&self, w: Widget, node: &NodeSnapshot, is_new: bool) {
        let bound = node.kind == Kind::TextInput
            && self.with_root(|i| Some(i.is_bound_edit(w as usize))) == Some(true);
        // SAFETY: `w` and its parent are live widgets matching `node.kind`.
        unsafe {
            if !is_new {
                let r = relative_rect(&self.origins, node);
                ffi::gtk_widget_set_size_request(w, r.w.max(0.0) as c_int, r.h.max(0.0) as c_int);
                ffi::gtk_fixed_move(self.parent(node), w, r.x as c_double, r.y as c_double);
            }
            match node.kind {
                Kind::Label | Kind::Image if !is_new => {
                    ffi::gtk_label_set_text(w, cstr(&node.text).as_ptr());
                }
                Kind::Button if !is_new => {
                    ffi::gtk_button_set_label(w, cstr(&node.text).as_ptr());
                }
                Kind::Checkbox => {
                    let _g = SuppressGuard::new();
                    if !is_new {
                        ffi::gtk_check_button_set_label(w, cstr(&node.text).as_ptr());
                    }
                    ffi::gtk_check_button_set_active(w, node.checked as c_int);
                }
                Kind::TextInput if !bound => {
                    let _g = SuppressGuard::new();
                    ffi::gtk_editable_set_text(w, cstr(&node.text).as_ptr());
                }
                Kind::Slider => {
                    let _g = SuppressGuard::new();
                    ffi::gtk_range_set_value(w, node.value.clamp(0.0, 1.0) * 100.0);
                }
                Kind::Progress => ffi::gtk_progress_bar_set_fraction(w, node.value.clamp(0.0, 1.0)),
                _ => {}
            }
        }
        Self::apply_typography(w, node);
    }

    fn sync_canvas_range(&mut self, overlay: Widget, node: &irui_core::tree::AccessNode) -> bool {
        use irui_core::tree::AccessRole;
        let Some(existing) = self.canvas_ranges.get(&node.id).copied() else {
            return false;
        };
        let range = node
            .value
            .zip(node.value_range)
            .filter(|(value, (minimum, maximum, step))| {
                node.role == AccessRole::Slider
                    && value.is_finite()
                    && minimum.is_finite()
                    && (maximum - minimum).is_finite()
                    && minimum <= maximum
                    && step.is_finite()
            });
        let Some((value, (minimum, maximum, step))) = range else {
            if let Some(scale) = existing {
                self.with_root_mut(|input| {
                    input.sliders.remove(&(scale as usize));
                });
                // SAFETY: scale is the live child of this overlay, which owns it.
                unsafe { ffi::gtk_overlay_remove_overlay(overlay, scale) };
                self.canvas_ranges.insert(node.id, None);
            }
            return false;
        };
        let scale = existing.unwrap_or_else(|| {
            // SAFETY: this is the GTK owner thread; the overlay owns the new scale.
            let scale = unsafe {
                let scale = ffi::gtk_scale_new(0, std::ptr::null_mut());
                // The picture continues to own the appearance and pointer surface.
                // GTK's real range supplies the keyboard and assistive actions.
                ffi::gtk_scale_set_draw_value(scale, 0);
                ffi::gtk_scale_set_digits(scale, -1);
                ffi::gtk_widget_set_opacity(scale, 0.0);
                ffi::gtk_widget_set_can_target(scale, 0);
                ffi::gtk_overlay_add_overlay(overlay, scale);
                ffi::gtk_overlay_set_measure_overlay(overlay, scale, 0);
                ffi::gtk_overlay_set_clip_overlay(overlay, scale, 1);
                scale
            };
            connect(scale, "value-changed", on_value_changed as *mut c_void);
            self.with_root_mut(|input| input.register(scale as usize, Kind::Slider, node.id));
            self.canvas_ranges.insert(node.id, Some(scale));
            scale
        });
        let label = cstr(&node.label);
        let _guard = SuppressGuard::new();
        // SAFETY: the arguments follow GTK's label-property and GtkAdjustment ABIs.
        // The varargs are a string pointer followed by the -1 sentinel.
        unsafe {
            const GTK_ACCESSIBLE_PROPERTY_LABEL: c_int = 4;
            ffi::gtk_accessible_update_property(
                scale,
                GTK_ACCESSIBLE_PROPERTY_LABEL,
                label.as_ptr(),
                -1i32,
            );
            ffi::gtk_widget_set_sensitive(scale, (!node.disabled && minimum < maximum) as c_int);
            ffi::gtk_widget_set_focusable(
                scale,
                (node.focusable && !node.disabled && minimum < maximum) as c_int,
            );
            let step = step.max(0.0);
            ffi::gtk_adjustment_configure(
                ffi::gtk_range_get_adjustment(scale),
                value.clamp(minimum, maximum),
                minimum,
                maximum,
                step,
                (step * 10.0).min(maximum - minimum),
                0.0,
            );
        }
        true
    }

    fn create_widget(&self, node: &NodeSnapshot) -> Widget {
        let t = cstr(&node.text);
        // SAFETY: called on GTK owning thread; `t` is NUL-terminated and outlives calls.
        let w = unsafe {
            match node.kind {
                Kind::Container => ffi::gtk_fixed_new(),
                Kind::Custom => {
                    let picture = ffi::gtk_picture_new();
                    let gesture = ffi::gtk_gesture_drag_new();
                    ffi::gtk_gesture_single_set_button(gesture, 1);
                    connect(gesture.cast(), "drag-begin", on_canvas_begin as *mut c_void);
                    connect(
                        gesture.cast(),
                        "drag-update",
                        on_canvas_update as *mut c_void,
                    );
                    connect(gesture.cast(), "drag-end", on_canvas_end as *mut c_void);
                    let overlay = ffi::gtk_overlay_new();
                    ffi::gtk_overlay_set_child(overlay, picture);
                    ffi::gtk_widget_add_controller(overlay, gesture);
                    overlay
                }
                Kind::Label | Kind::Image => ffi::gtk_label_new(t.as_ptr()),
                Kind::Button => {
                    let b = ffi::gtk_button_new_with_label(t.as_ptr());
                    connect(b, "clicked", on_clicked as *mut c_void);
                    b
                }
                Kind::Checkbox => {
                    let c = ffi::gtk_check_button_new_with_label(t.as_ptr());
                    connect(c, "toggled", on_clicked as *mut c_void);
                    c
                }
                Kind::TextInput => {
                    let e = ffi::gtk_entry_new();
                    connect(e, "changed", on_entry_changed as *mut c_void);
                    e
                }
                Kind::Slider => {
                    let s = ffi::gtk_scale_new(
                        0,
                        ffi::gtk_adjustment_new(0.0, 0.0, 100.0, 1.0, 10.0, 0.0),
                    );
                    ffi::gtk_scale_set_draw_value(s, 0);
                    connect(s, "value-changed", on_value_changed as *mut c_void);
                    s
                }
                Kind::Progress => {
                    let p = ffi::gtk_progress_bar_new();
                    ffi::gtk_progress_bar_set_show_text(p, 0);
                    p
                }
            }
        };
        assert!(!w.is_null(), "gtk widget creation returned null");
        w
    }
}

impl NativeHost for GtkHost {
    fn reconcile_value(&mut self, node: &NodeSnapshot) {
        let Some(widget) = self.widget_of(node.id) else {
            return;
        };
        let _guard = SuppressGuard::new();
        // SAFETY: widget is live and was created for the projected kind.
        unsafe {
            match node.kind {
                Kind::Slider => {
                    let expected = node.value.clamp(0.0, 1.0) * 100.0;
                    if ffi::gtk_range_get_value(widget) != expected {
                        ffi::gtk_range_set_value(widget, expected);
                    }
                }
                Kind::Checkbox => {
                    let expected = node.checked as c_int;
                    if ffi::gtk_check_button_get_active(widget) != expected {
                        ffi::gtk_check_button_set_active(widget, expected);
                    }
                }
                _ => {}
            }
        }
    }

    fn set_control_state(&mut self, node: &irui_core::tree::AccessNode) {
        let Some(&widget) = self.map.get(&node.id) else {
            return;
        };
        let has_range = self.sync_canvas_range(widget, node);
        // SAFETY: the projector has installed this live widget with the matching semantic kind.
        unsafe {
            ffi::gtk_widget_set_sensitive(widget, (!node.disabled) as c_int);
            ffi::gtk_widget_set_focusable(
                widget,
                (node.focusable && !node.disabled && !has_range) as c_int,
            );
            if ffi::g_type_check_instance_is_a(widget.cast(), ffi::gtk_check_button_get_type()) != 0
            {
                ffi::gtk_check_button_set_inconsistent(widget, node.checked_mixed as c_int);
            }
        }
    }

    fn set_custom_image(
        &mut self,
        id: NodeId,
        image: &irui_core::render::ImageData,
    ) -> Result<(), HostError> {
        if !self.canvas_ranges.contains_key(&id) {
            return Err(HostError::Runtime("custom view is absent".into()));
        }
        let widget = *self
            .map
            .get(&id)
            .ok_or(HostError::Runtime("custom view is absent".into()))?;
        let png = crate::custom_png(image)?;
        // SAFETY: GLib copies PNG bytes; GTK retains the paintable before local references are released.
        unsafe {
            let bytes = ffi::g_bytes_new(png.as_ptr().cast(), png.len());
            let mut error = std::ptr::null_mut();
            let texture = ffi::gdk_texture_new_from_bytes(bytes, &mut error);
            ffi::g_bytes_unref(bytes);
            if texture.is_null() {
                if !error.is_null() {
                    ffi::g_error_free(error);
                }
                return Err(HostError::Runtime(
                    "GTK could not decode custom graphic".into(),
                ));
            }
            ffi::gtk_picture_set_paintable(ffi::gtk_overlay_get_child(widget), texture);
            ffi::g_object_unref(texture);
        }
        Ok(())
    }
    fn upsert(&mut self, node: &NodeSnapshot) {
        self.origins.insert(node.id, (node.rect.x, node.rect.y));
        if let Some(w) = self.map.get(&node.id).copied() {
            self.apply_state(w, node, false);
            return;
        }
        let (w, r) = (self.create_widget(node), relative_rect(&self.origins, node));
        // SAFETY: `w` and its parent are live; host sinks a reference so `w` survives parent removal.
        unsafe {
            ffi::g_object_ref_sink(w.cast());
            ffi::gtk_widget_set_size_request(w, r.w.max(0.0) as c_int, r.h.max(0.0) as c_int);
            ffi::gtk_fixed_put(self.parent(node), w, r.x as c_double, r.y as c_double);
        }
        self.with_root_mut(|i| i.register(w as usize, node.kind, node.id));
        self.map.insert(node.id, w);
        if node.kind == Kind::Custom {
            self.canvas_ranges.insert(node.id, None);
        }
        self.apply_state(w, node, true);
    }

    fn remove(&mut self, id: NodeId) {
        self.origins.remove(&id);
        if let Some(Some(scale)) = self.canvas_ranges.remove(&id) {
            self.with_root_mut(|input| input.remove(scale as usize, id));
        }
        if let Some(w) = self.map.remove(&id) {
            self.with_root_mut(|i| i.remove(w as usize, id));
            // SAFETY: `w` is owned by this host; detach from live parent before unreffing once.
            unsafe {
                let p = ffi::gtk_widget_get_parent(w);
                if !p.is_null() {
                    ffi::gtk_fixed_remove(p, w);
                }
                ffi::g_object_unref(w.cast());
            }
        }
    }
}

impl Drop for GtkHost {
    fn drop(&mut self) {
        INPUT.with(|m| m.borrow_mut().remove(&(self.window as usize)));
        // SAFETY: host owns `window` and one reference to each mapped widget.
        unsafe {
            ffi::gtk_window_destroy(self.window);
            for w in self.map.values() {
                ffi::g_object_unref(w.cast());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_snap as s;

    fn test_viewport_shrinks() {
        use crate::native_app::ControlHost;
        use irui_core::core::Size;
        use std::time::{Duration, Instant};

        let mut host = GtkHost::new("resize fixture", 320, 200);
        let wait_for_size = |host: &mut GtkHost, w, h| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                // SAFETY: GTK's default context belongs to this test thread.
                unsafe { main_loop::g_main_context_iteration(std::ptr::null_mut(), 0) };
                if host.client_size() == Size::new(w as f32, h as f32) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "expected {w}×{h}, got {:?}",
                    host.client_size()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait_for_size(&mut host, 320, 200);
        // SAFETY: the window is live and owned by this test thread.
        unsafe { ffi::gtk_window_set_default_size(host.window, 640, 400) };
        wait_for_size(&mut host, 640, 400);
        host.upsert(&s(1, None, Kind::Container, "", [0.0, 0.0, 640.0, 400.0]));
        host.upsert(&s(
            2,
            Some(1),
            Kind::Button,
            "Large child",
            [0.0, 0.0, 640.0, 400.0],
        ));
        // SAFETY: the window is live and owned by this test thread.
        unsafe { ffi::gtk_window_set_default_size(host.window, 320, 200) };
        wait_for_size(&mut host, 320, 200);
    }

    #[test]
    fn gtk_native_runtime() {
        test_app_pump_and_loop();
        test_promoted_controls();
        test_viewport_shrinks();
        let mut h = GtkHost::new("irui projector test", 320, 200);
        h.upsert(&s(1, None, Kind::Container, "", [0.0, 0.0, 300.0, 150.0]));
        h.upsert(&s(
            99,
            Some(1),
            Kind::Custom,
            "Canvas",
            [180.0, 8.0, 32.0, 32.0],
        ));
        h.set_custom_image(
            99,
            &irui_core::render::ImageData::new(1, 1, vec![20, 180, 40, 255]).unwrap(),
        )
        .unwrap();
        // SAFETY: this live GtkPicture retains the decoded GdkTexture installed above.
        unsafe {
            let texture = ffi::gtk_picture_get_paintable(h.widget_of(99).unwrap());
            assert!(!texture.is_null());
            assert_eq!(
                (
                    ffi::gdk_texture_get_width(texture),
                    ffi::gdk_texture_get_height(texture)
                ),
                (1, 1)
            );
        }
        // SAFETY: the host owns the canvas wrapper and GTK takes ownership of this
        // controller. Direct callbacks simulate cancellation without an active sequence.
        unsafe {
            let gesture = ffi::gtk_gesture_drag_new();
            ffi::gtk_widget_add_controller(h.map[&99], gesture);
            on_canvas_begin(gesture, 3.0, 4.0, std::ptr::null_mut());
            on_canvas_end(gesture, 10.0, 20.0, std::ptr::null_mut());
        }
        assert!(matches!(
            crate::native_app::ControlHost::next_input(&mut h),
            Some(crate::ControlInput::Pointer {
                pressed: true,
                down: true,
                ..
            })
        ));
        assert!(
            matches!(crate::native_app::ControlHost::next_input(&mut h), Some(crate::ControlInput::Pointer { position, down: false, .. }) if position == irui_core::core::Point::new(13.0, 24.0))
        );
        h.set_control_state(&irui_core::tree::AccessNode {
            id: 99,
            parent: Some(1),
            role: irui_core::tree::AccessRole::Slider,
            label: "Canvas gain".into(),
            rect: irui_core::core::Rect::new(180.0, 8.0, 32.0, 32.0),
            focused: false,
            disabled: false,
            focusable: true,
            checked: None,
            checked_mixed: false,
            value: Some(50.0),
            value_range: Some((0.0, 100.0, 25.0)),
            expanded: None,
            selected: None,
            invalid: false,
            required: false,
            live: irui_core::tree::AccessLive::Off,
        });
        let range = h.canvas_ranges[&99].unwrap();
        assert!(h.next_slider_value().is_none());
        // SAFETY: the overlay holds this GtkScale, which represents the canvas's domain.
        unsafe {
            assert_ne!(ffi::gtk_widget_grab_focus(range), 0);
            ffi::gtk_range_set_value(range, 75.0);
        }
        assert_eq!(h.focused_node(), Some(99));
        assert_eq!(h.next_slider_value(), Some((99, 0.75)));
        h.upsert(&s(2, Some(1), Kind::TextInput, "", [8.0, 8.0, 100.0, 20.0]));
        let w = h.widget_of(2).unwrap();
        assert!(h.set_text_input_value(1, "nope").is_err());
        assert_ne!(unsafe { ffi::gtk_widget_grab_focus(w) }, 0);
        assert_eq!(h.focused_node(), Some(2));
        h.set_text_input_value(2, "hello").unwrap();
        assert!(h.set_text_input_value(2, "a\0b").is_err());
        assert_eq!(
            (read_entry(w).as_deref(), h.next_text_edit()),
            (Some("hello"), None)
        );
        let mut pos = 5;
        unsafe {
            ffi::gtk_editable_insert_text(w, c" é".as_ptr(), -1, &mut pos);
            ffi::gtk_editable_insert_text(w, c"日".as_ptr(), -1, &mut pos);
        }
        assert_eq!(
            (h.next_text_edit(), h.next_text_edit()),
            (Some((2, "hello é日".into())), None)
        );
        unsafe { ffi::gtk_editable_select_region(w, 6, 8) };
        h.set_text_input_value(2, "hello é日").unwrap();
        let (mut a, mut b) = (0, 0);
        assert_ne!(
            unsafe { ffi::gtk_editable_get_selection_bounds(w, &mut a, &mut b) },
            0
        );
        assert_eq!((a, b), (6, 8));
        h.upsert(&s(
            2,
            Some(1),
            Kind::TextInput,
            "ph",
            [8.0, 8.0, 120.0, 20.0],
        ));
        assert_eq!(
            (h.widget_of(2), read_entry(w).as_deref()),
            (Some(w), Some("hello é日"))
        );
        unsafe { ffi::gtk_window_close(h.window) };
        h.remove(1);
        h.remove(2);
        assert_eq!(h.widget_of(2), None);

        let mut mh = GtkHost::new("menu", 320, 200);
        assert!(mh.install_menu("F", &[(7, "A"), (7, "B")]).is_err());
        mh.install_menu("File", &[(7, "Open"), (9, "Exit")])
            .unwrap();
        assert!(mh.install_menu("Dup", &[(1, "X")]).is_err());
        assert_ne!(
            unsafe {
                ffi::gtk_widget_activate_action_variant(
                    mh.window,
                    c"app.cmd9".as_ptr(),
                    std::ptr::null_mut(),
                )
            },
            0
        );
        assert_eq!(
            [mh.next_menu_command(), mh.next_menu_command()],
            [Some(9), None]
        );

        let mut ah = GtkHost::new("actions", 320, 200);
        ah.upsert(&s(1, None, Kind::Button, "Click", [8.0, 8.0, 100.0, 20.0]));
        let mut sl = s(2, None, Kind::Slider, "", [8.0, 40.0, 100.0, 20.0]);
        sl.value = 0.5;
        ah.upsert(&sl);
        let mut cb = s(3, None, Kind::Checkbox, "Check", [8.0, 70.0, 100.0, 20.0]);
        ah.upsert(&cb);
        cb.checked = true;
        ah.upsert(&cb);
        assert_eq!(
            (ah.next_slider_value(), ah.next_button_click()),
            (None, None)
        );
        unsafe {
            ffi::g_signal_emit_by_name(ah.widget_of(1).unwrap().cast(), c"clicked".as_ptr());
            ffi::gtk_range_set_value(ah.widget_of(2).unwrap(), 80.0);
            ffi::g_signal_emit_by_name(ah.widget_of(2).unwrap().cast(), c"value-changed".as_ptr());
            ffi::gtk_check_button_set_active(ah.widget_of(3).unwrap(), 0);
        }
        assert_eq!(
            [
                ah.next_button_click(),
                ah.next_button_click(),
                ah.next_button_click()
            ],
            [Some(1), Some(3), None]
        );
        assert_eq!(
            [ah.next_slider_value(), ah.next_slider_value()],
            [Some((2, 0.8)), None]
        );
    }
}

impl crate::native_app::ControlHost for GtkHost {
    fn client_size(&mut self) -> irui_core::core::Size {
        // SAFETY: viewport remains a live widget owned by this GTK-thread host.
        unsafe {
            irui_core::core::Size::new(
                ffi::gtk_widget_get_width(self.viewport).max(0) as f32,
                ffi::gtk_widget_get_height(self.viewport).max(0) as f32,
            )
        }
    }
    fn is_open(&self) -> bool {
        // SAFETY: hide-on-close preserves this host-owned window until Drop.
        unsafe { ffi::gtk_widget_get_visible(self.window) != 0 }
    }
    fn focused_node(&self) -> Option<NodeId> {
        GtkHost::focused_node(self)
    }
    fn next_click(&mut self) -> Option<NodeId> {
        self.next_button_click()
    }
    fn next_edit(&mut self) -> Option<(NodeId, String)> {
        self.next_text_edit()
    }
    fn next_value(&mut self) -> Option<(NodeId, f64)> {
        self.next_slider_value()
    }
    fn next_input(&mut self) -> Option<crate::ControlInput> {
        self.with_root(|s| s.next_input())
    }
    fn has_pending_input(&self) -> bool {
        self.with_root(|s| Some(s.has_pending_input()))
            .unwrap_or(false)
    }
    fn has_pending_edit(&self, id: NodeId) -> bool {
        self.with_root(|s| Some(s.has_pending_edit(id)))
            .unwrap_or(false)
    }
    fn set_text_masked(&mut self, id: NodeId, masked: bool) -> bool {
        if let Some(entry) = self.widget_of(id).filter(|w| {
            self.with_root(|s| Some(s.edits.contains_key(&(*w as usize)))) == Some(true)
        }) {
            // SAFETY: the registered widget is a live GtkEntry on the owning thread.
            unsafe { ffi::gtk_entry_set_visibility(entry, i32::from(!masked)) };
            true
        } else {
            false
        }
    }
    fn bind_text(&mut self, id: NodeId, value: &str) -> Result<(), HostError> {
        self.set_text_input_value(id, value)
    }
}

mod main_loop {
    use super::c_void;
    #[link(name = "glib-2.0")]
    unsafe extern "C" {
        pub fn g_main_context_default() -> *mut c_void;
        pub fn g_main_context_iteration(context: *mut c_void, may_block: i32) -> i32;
        pub fn g_main_context_wakeup(context: *mut c_void);
        pub fn g_timeout_add_full(
            priority: i32,
            interval: u32,
            function: unsafe extern "C" fn(*mut c_void) -> i32,
            data: *mut c_void,
            notify: unsafe extern "C" fn(*mut c_void),
        ) -> u32;
        pub fn g_source_remove(id: u32) -> i32;
    }
}

/// Run a Program on GTK's owning thread with native controls, input, effects,
/// resize and signal wakeups. The GLib context blocks while the app is idle.
pub fn run<P: irui_frontends::ui::Program>(
    model: P::Model,
    title: &str,
    size: irui_core::core::Size,
) -> Result<(), HostError> {
    use crate::native_app::NativeApp;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    let host = GtkHost::new(title, size.w.max(1.0) as u32, size.h.max(1.0) as u32);
    // SAFETY: GLib's default context exists for process lifetime. Its wakeup API
    // is thread-safe; all iterations and GTK calls stay on this owning thread.
    let context = unsafe { main_loop::g_main_context_default() } as usize;
    let mut native = NativeApp::<P, _>::new(model, title, size, host, move || {
        // SAFETY: default context has process lifetime and wakeup is thread-safe.
        unsafe { main_loop::g_main_context_wakeup(context as *mut c_void) };
    })?;
    unsafe extern "C" fn timeout(data: *mut c_void) -> i32 {
        // SAFETY: data is the Box<Arc<AtomicBool>> installed below, live until notify.
        unsafe { &*data.cast::<Arc<AtomicBool>>() }.store(true, Ordering::Release);
        0
    }
    unsafe extern "C" fn release(data: *mut c_void) {
        // SAFETY: GLib calls notify exactly once after removing our source.
        drop(unsafe { Box::from_raw(data.cast::<Arc<AtomicBool>>()) });
    }
    loop {
        if !native.pump()? {
            break;
        }
        let pending = native.has_pending_input();
        let timer = native
            .app
            .wake_deadline()
            .filter(|_| !pending)
            .map(|deadline| {
                let elapsed = deadline.saturating_duration_since(std::time::Instant::now());
                let millis = elapsed.as_millis().max(1).min(u128::from(u32::MAX)) as u32;
                let fired = Arc::new(AtomicBool::new(false));
                let data = Box::into_raw(Box::new(fired.clone())).cast();
                // SAFETY: callbacks own data until GLib runs release; context is on
                // the owning thread. Timeout removal is checked with the fired flag.
                let id =
                    unsafe { main_loop::g_timeout_add_full(0, millis, timeout, data, release) };
                (id, fired)
            });
        // SAFETY: iterate only the owning context; it blocks for native events,
        // explicit wakeups or the next app deadline, never a periodic idle tick.
        unsafe { main_loop::g_main_context_iteration(context as *mut c_void, i32::from(!pending)) };
        if let Some((id, fired)) = timer {
            if !fired.load(Ordering::Acquire) {
                // SAFETY: an unfired source from this iteration still owns data.
                unsafe { main_loop::g_source_remove(id) };
            }
        }
    }
    Ok(())
}

#[cfg(test)]
fn test_app_pump_and_loop() {
    use irui_core::core::Size;
    use irui_frontends::{
        effect::Task,
        ui::{Program, Ui},
    };
    struct Demo;
    #[derive(Default)]
    struct Model {
        count: u32,
        started: bool,
        finished: bool,
    }
    #[derive(Clone)]
    enum Message {
        Increment,
        Start,
        Finished,
    }
    impl Program for Demo {
        type Model = Model;
        type Msg = Message;
        fn update(model: &mut Model, message: Message) -> Task<Message> {
            match message {
                Message::Increment => model.count += 1,
                Message::Finished => model.finished = true,
                Message::Start => {
                    return Task::after(std::time::Duration::from_millis(30), Message::Finished);
                }
            }
            Task::none()
        }
        fn view(model: &mut Model, ui: &mut Ui<'_, Message>) {
            if !model.started {
                model.started = true;
                ui.pending.push(Message::Start);
            }
            if ui.button("Increment") {
                ui.pending.push(Message::Increment);
            }
            if model.finished {
                ui.request_exit();
            }
        }
    }
    let size = Size::new(320.0, 200.0);
    let host = GtkHost::new("native app pump fixture", 320, 200);
    let mut native = crate::native_app::NativeApp::<Demo, _>::new(
        Model::default(),
        "Fixture",
        size,
        host,
        || {},
    )
    .unwrap();
    let button = native
        .app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label == "Increment")
        .unwrap()
        .id;
    let widget = native.host().widget_of(button).unwrap();
    // SAFETY: widget is a live GTK button on its owning thread; signal has no arguments.
    unsafe {
        ffi::g_signal_emit_by_name(widget.cast(), c"clicked".as_ptr());
    }
    native.pump().unwrap();
    assert_eq!(native.app.model.count, 1);
    drop(native);
    let started = std::time::Instant::now();
    run::<Demo>(Model::default(), "deadline loop fixture", size).unwrap();
    assert!(started.elapsed() >= std::time::Duration::from_millis(25));
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[cfg(test)]
fn test_promoted_controls() {
    use irui_core::{
        core::{Rect, Size, Style},
        render::DisplayItem,
        tree::{AccessInfo, AccessRole, CustomWidget},
    };
    use irui_frontends::{
        effect::Task,
        ui::{Program, Ui},
    };

    struct CheckCanvas;
    impl CustomWidget for CheckCanvas {
        fn measure(&self, _: Size) -> Size {
            Size::new(16.0, 16.0)
        }
        fn paint(&self, _: Rect, _: &mut Vec<DisplayItem>) {}
        fn accessibility(&self) -> Option<AccessInfo> {
            Some(AccessInfo {
                role: AccessRole::CheckBox,
                label: "Canvas".into(),
            })
        }
    }
    struct Demo;
    impl Program for Demo {
        type Model = (bool, f64, bool, bool);
        type Msg = ();
        fn update(_: &mut Self::Model, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
            ui.key(1);
            if model.0 {
                ui.toggle(&mut model.2, "Enabled");
            } else {
                ui.drag_value(&mut model.1, 10.0, 100.0, 5.0, "", Style::default());
            }
            if ui.list_tile("Title", "Subtitle", model.3) {
                model.3 = true;
            }
            ui.combo_box(&mut 0, &["Option"]);
            ui.custom(Box::new(CheckCanvas), Style::default());
        }
    }

    let size = Size::new(320.0, 240.0);
    let host = GtkHost::new("semantic controls", 320, 240);
    let mut app = crate::native_app::NativeApp::<Demo, _>::new(
        (false, 55.0, true, false),
        "Fixture",
        size,
        host,
        || {},
    )
    .unwrap();
    let access = app.app.accessibility_tree();
    let slider = access
        .iter()
        .find(|node| node.role == AccessRole::Slider)
        .unwrap()
        .id;
    let combo = access
        .iter()
        .find(|node| node.role == AccessRole::ComboBox)
        .unwrap()
        .id;
    let canvas = access
        .iter()
        .find(|node| node.label == "Canvas")
        .unwrap()
        .id;
    let original = app.app.arena_snapshot();
    let chevron = original
        .iter()
        .find(|node| node.parent == Some(combo) && node.kind == Kind::Custom)
        .unwrap()
        .id;
    let tile = access.iter().find(|node| node.label == "Title").unwrap().id;
    assert!(app.host().widget_of(chevron).is_none());
    let tile_button = app.host().widget_of(tile).unwrap();
    // SAFETY: the promoted tile is a live GtkButton; GTK owns the returned caption.
    unsafe {
        let caption = ffi::gtk_button_get_label(tile_button);
        assert!(!caption.is_null());
        assert_eq!(std::ffi::CStr::from_ptr(caption), c"Title\nSubtitle");
        ffi::g_signal_emit_by_name(tile_button.cast(), c"clicked".as_ptr());
    }
    assert!(app.pump().unwrap());
    assert!(app.app.model.3);
    // SAFETY: the retained custom checkable widget must still be a GtkPicture.
    assert!(
        !unsafe { ffi::gtk_picture_get_paintable(app.host().widget_of(canvas).unwrap()) }.is_null()
    );

    let range = app.host().widget_of(slider).unwrap();
    // SAFETY: the active numeric editor is projected as GtkScale.
    unsafe { ffi::gtk_range_set_value(range, 51.0) };
    assert!(app.pump().unwrap());
    assert_eq!(app.app.model.1, 55.0);
    // SAFETY: the unchanged numeric editor is still the same live GtkScale.
    assert_eq!(unsafe { ffi::gtk_range_get_value(range) }, 50.0);

    app.app.model.0 = true;
    // Schedule a frame through the regular native input path.
    unsafe { ffi::gtk_range_set_value(range, 52.0) };
    assert!(app.pump().unwrap());
    let switch = app
        .app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.role == AccessRole::Switch)
        .unwrap();
    assert_eq!(switch.id, slider);
    assert_eq!(switch.checked, Some(true));
    let button = app.host().widget_of(switch.id).unwrap();
    // SAFETY: confirm the replacement is a check button before its type-specific calls.
    unsafe {
        assert_ne!(
            ffi::g_type_check_instance_is_a(button.cast(), ffi::gtk_check_button_get_type()),
            0
        );
        assert_eq!(ffi::gtk_check_button_get_active(button), 1);
        ffi::gtk_check_button_set_active(button, 0);
    }
    assert!(app.pump().unwrap());
    assert!(!app.app.model.2);
}
