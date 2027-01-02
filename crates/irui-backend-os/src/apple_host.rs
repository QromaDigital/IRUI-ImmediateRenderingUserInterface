//! AppKit native host (feature `appkit`, macOS targets only):
//! maps arena snapshots onto live AppKit controls — changed properties
//! only (the projector diffs; this host just applies), mirroring
//! the Win32 host's contract. After a runloop turn,
//! drain button and checkbox activations for `FrameInput::access_click`,
//! live text edits, and slider values to the app model, and mirror
//! [`AppKitHost::focused_node`] into app focus.
//!
//! Text changes are delivered while editing.
//! Runtime behaviour is exercised on macOS; everywhere else this module
//! is only type-checked (`cargo check --target x86_64-apple-darwin`).

use crate::apple_common::{
    as_ctrl, attributed_title, focus_control, key_of, ns, set_focus_eligible, CanvasState,
    EventSink,
};
use crate::{validate_menu, ControlEvents, HostError, NativeHost};
use irui_core::core::{FastMap, NodeId, Rect};
use irui_core::tree::{Kind, NodeSnapshot};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSButton, NSButtonType,
    NSColor, NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventModifierFlags,
    NSEventType, NSFont, NSFontManager, NSFontTraitMask, NSMenu, NSMenuItem, NSProgressIndicator,
    NSResponder, NSSecureTextField, NSSecureTextFieldCell, NSSlider, NSTextField, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{NSMutableAttributedString, NSPoint, NSRange, NSRect, NSSize};

focus_control!(FocusButton, NSButton, acceptsFirstResponder);
focus_control!(FocusTextField, NSTextField, acceptsFirstResponder);
focus_control!(FocusSlider, NSSlider, acceptsFirstResponder);

objc2::define_class!(
    // SAFETY: NSImageView's main-thread view contract is preserved; the sink is retained.
    #[unsafe(super(objc2_app_kit::NSImageView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CanvasState]
    #[derive(Debug)]
    struct CanvasView;
    impl CanvasView {
        #[unsafe(method(accessibilityPerformIncrement))]
        fn increase(&self) -> bool {
            self.ivars().adjust(self as *const Self as usize, true)
        }
        #[unsafe(method(accessibilityPerformDecrement))]
        fn decrease(&self) -> bool {
            self.ivars().adjust(self as *const Self as usize, false)
        }
        #[unsafe(method_id(accessibilityValue))]
        fn numeric_value(&self) -> Option<Retained<objc2_foundation::NSNumber>> {
            self.ivars().range.get().map(|range| objc2_foundation::NSNumber::new_f64(range.value))
        }
        #[unsafe(method(setAccessibilityValue:))]
        fn set_numeric_value(&self, value: Option<&objc2::runtime::AnyObject>) {
            if let Some(value) = value.and_then(|value| value.downcast_ref::<objc2_foundation::NSNumber>()) {
                self.ivars().set_value(self as *const Self as usize, value.as_f64());
            }
        }
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_focus(&self) -> bool {
            self.ivars().focusable.get()
        }
        #[unsafe(method(keyDown:))]
        fn handle_key(&self, event: &NSEvent) {
            use objc2_app_kit::{NSDownArrowFunctionKey, NSEndFunctionKey, NSHomeFunctionKey,
                NSLeftArrowFunctionKey, NSRightArrowFunctionKey, NSUpArrowFunctionKey};
            let code = event.charactersIgnoringModifiers().and_then(|text| text.to_string().chars().next()).map(u32::from);
            let key = self as *const Self as usize;
            let state = self.ivars();
            let handled = match code {
                Some(code) if code == NSUpArrowFunctionKey || code == NSRightArrowFunctionKey => state.adjust(key, true),
                Some(code) if code == NSDownArrowFunctionKey || code == NSLeftArrowFunctionKey => state.adjust(key, false),
                Some(code) if code == NSHomeFunctionKey => state.range.get().is_some_and(|range| state.set_value(key, range.minimum)),
                Some(code) if code == NSEndFunctionKey => state.range.get().is_some_and(|range| state.set_value(key, range.maximum)),
                _ => false,
            };
            if !handled {
                // SAFETY: forwards the same NSEvent to this view's superclass.
                unsafe { let _: () = msg_send![super(self), keyDown: event]; }
            }
        }
        #[unsafe(method(mouseDown:))]
        fn pressed(&self, event: &NSEvent) { self.pointer(event,true,true); }
        #[unsafe(method(mouseDragged:))]
        fn moved(&self, event: &NSEvent) { self.pointer(event,false,true); }
        #[unsafe(method(mouseUp:))]
        fn released(&self, event: &NSEvent) { self.pointer(event,false,false); }
    }
);
impl CanvasView {
    fn new_canvas(mtm: MainThreadMarker, sink: &Retained<EventSink>) -> Retained<Self> {
        let allocated = Self::alloc(mtm).set_ivars(CanvasState::new(sink));
        // SAFETY: designated superclass initializer receives an initialized retained sink.
        unsafe {
            msg_send![super(allocated), initWithFrame: NSRect::new(NSPoint::new(0.0,0.0),NSSize::new(0.0,0.0))]
        }
    }
    fn pointer(&self, event: &NSEvent, pressed: bool, down: bool) {
        if pressed && self.ivars().focusable.get() {
            if let Some(window) = self.window() {
                let _ = window.makeFirstResponder(Some(self));
            }
        }
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let position = irui_core::core::Point::new(
            point.x as f32,
            (self.bounds().size.height - point.y) as f32,
        );
        self.ivars().sink.ivars().borrow_mut().pointer(
            self as *const Self as usize,
            position,
            pressed,
            down,
        );
    }
}

pub(crate) fn field_text(field: &NSTextField) -> String {
    field
        .currentEditor()
        .map_or_else(|| field.stringValue(), |editor| editor.string())
        .to_string()
}

/// Live AppKit widget tree owned by one top-level window.
pub struct AppKitHost {
    mtm: MainThreadMarker,
    window: Retained<NSWindow>,
    sink: Retained<EventSink>,
    menu: Option<(Retained<NSMenu>, Retained<NSMenuItem>)>,
    height: f64,
    map: FastMap<NodeId, Retained<NSView>>,
    radio_wrappers: FastMap<NodeId, Retained<NSView>>,
    rects: FastMap<NodeId, Rect>,
}

impl AppKitHost {
    /// Creates and shows an `NSWindow` of `width` × `height`. Call on the main thread.
    pub fn new(title: &str, width: u32, height: u32) -> Self {
        let mtm = MainThreadMarker::new().expect("AppKit host must be created on the main thread");
        let _ = NSApplication::sharedApplication(mtm);
        let rect = NSRect::new(
            NSPoint::new(100.0, 100.0),
            NSSize::new(width as f64, height as f64),
        );
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        // SAFETY: main-thread designated NSWindow initializer with matching argument types.
        let window: Retained<NSWindow> = unsafe {
            msg_send![NSWindow::alloc(mtm), initWithContentRect: rect, styleMask: style, backing: NSBackingStoreType::Buffered, defer: false]
        };
        // SAFETY: `Retained` owns the window lifetime, so disable release-on-close.
        unsafe { window.setReleasedWhenClosed(false) };
        let sink = EventSink::new_sink(mtm);
        window.setDelegate(Some(ProtocolObject::from_ref(&*sink)));
        window.setTitle(&ns(title));
        window.makeKeyAndOrderFront(None);
        Self {
            mtm,
            window,
            sink,
            menu: None,
            height: height as f64,
            map: FastMap::default(),
            radio_wrappers: FastMap::default(),
            rects: FastMap::default(),
        }
    }

    /// The native view projected for `id`, if any.
    pub fn view_of(&self, id: NodeId) -> Option<&Retained<NSView>> {
        self.map.get(&id)
    }
    /// Take the oldest pending button-class activation after a runloop turn.
    pub fn next_button_click(&mut self) -> Option<NodeId> {
        self.state(|s| s.next_click())
    }
    /// Take the oldest menu command after a runloop turn. Only this host's
    /// registered menu IDs are returned.
    pub fn next_menu_command(&mut self) -> Option<u16> {
        self.state(|s| s.next_menu())
    }

    /// Report this host's first-responder control. Call after a native
    /// focus change and pass the result to the app's `set_focus_by_id`.
    pub fn focused_node(&self) -> Option<NodeId> {
        let resp = self.window.firstResponder()?;
        let key = resp.as_ref() as *const NSResponder as usize;
        self.map
            .iter()
            .find_map(|(&id, v)| (key_of(v) == key).then_some(id))
            .or_else(|| {
                self.state(|s| {
                    s.edits.values().find_map(|e| {
                        let field = as_ctrl::<NSTextField>(self.map.get(&e.id)?);
                        let editor = field.currentEditor()?;
                        let editor: &NSResponder = &editor;
                        std::ptr::eq(editor, &*resp).then_some(e.id)
                    })
                })
            })
    }

    /// Drain the latest edited text for one bound NSTextField. Consecutive changes
    /// coalesce per control until drained, like the Win32 host.
    pub fn next_text_edit(&mut self) -> Option<(NodeId, String)> {
        self.state(|s| s.next_edit())
    }
    /// Drain the latest native value (0..1) for one changed NSSlider.
    pub fn next_slider_value(&mut self) -> Option<(NodeId, f64)> {
        self.state(|s| s.next_slider())
    }

    /// Install one menu, mirroring the Win32 host: labels must be nonempty
    /// and NUL-free, and the 1–64 command IDs distinct and nonzero.
    /// Commands arrive as menu item tags.
    pub fn install_menu(&mut self, title: &str, commands: &[(u16, &str)]) -> Result<(), HostError> {
        if self.menu.is_some() {
            return Err(HostError::MenuAlreadyInstalled);
        }
        self.update_menu(title, commands)
    }

    /// Replace the installed menu group in place, leaving other application
    /// menus in the menu bar. Queued commands from the old group are discarded
    /// on success. Returns an error if the group is no longer installed.
    pub fn replace_menu(&mut self, title: &str, commands: &[(u16, &str)]) -> Result<(), HostError> {
        let app = NSApplication::sharedApplication(self.mtm);
        if !self.menu.as_ref().is_some_and(|(bar, item)| {
            app.mainMenu()
                .is_some_and(|current| Retained::as_ptr(&current) == Retained::as_ptr(bar))
                && bar.indexOfItem(item) >= 0
        }) {
            return Err(HostError::Runtime("no host-owned menu to replace".into()));
        }
        self.update_menu(title, commands)
    }

    fn update_menu(&mut self, title: &str, commands: &[(u16, &str)]) -> Result<(), HostError> {
        validate_menu(title, commands)?;
        let app = NSApplication::sharedApplication(self.mtm);
        let mk_menu = |t: &str| -> Retained<NSMenu> {
            // SAFETY: main-thread NSMenu allocation with valid NSString title.
            unsafe { msg_send![NSMenu::alloc(self.mtm), initWithTitle: &*ns(t)] }
        };
        let bar = app.mainMenu().unwrap_or_else(|| {
            let m = mk_menu("");
            app.setMainMenu(Some(&m));
            m
        });
        let sub = mk_menu(title);
        let sink: &NSObject = &self.sink;
        for &(id, label) in commands {
            // SAFETY: main-thread allocation; selector implemented by EventSink owned by host.
            let it = unsafe {
                let it = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(self.mtm),
                    &ns(label),
                    Some(sel!(menuClicked:)),
                    &ns(""),
                );
                it.setTag(id as isize);
                it.setTarget(Some(sink));
                it
            };
            sub.addItem(&it);
        }
        if let Some((_, top)) = &self.menu {
            top.setTitle(&ns(title));
            top.setSubmenu(Some(&sub));
        } else {
            // SAFETY: main-thread allocation with valid title and no action.
            let top = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(self.mtm),
                    &ns(title),
                    None,
                    &ns(""),
                )
            };
            top.setSubmenu(Some(&sub));
            bar.addItem(&top);
            self.menu = Some((bar, top));
        }
        self.state(|s| {
            s.menu_pending.clear();
            s.menu_ids = commands.iter().map(|&(id, _)| id).collect();
        });
        Ok(())
    }

    /// Bind an NSTextField to its raw app value, not its snapshot display
    /// text. Call after the first snapshot and again when the app changes
    /// the value. Echoing the current value leaves caret and selection
    /// alone; a different value replaces the contents.
    pub fn set_text_input_value(&mut self, id: NodeId, value: &str) -> Result<(), HostError> {
        let view = self.map.get(&id).ok_or(HostError::UnknownNode(id))?;
        let key = key_of(view);
        self.state(|s| {
            s.edits.get_mut(&key)?.bound = false;
            Some(())
        })
        .ok_or(HostError::NotTextInput(id))?;
        let field = as_ctrl::<NSTextField>(view);
        if field_text(&field) != value {
            field.setStringValue(&ns(value));
        }
        self.state(|s| s.bind_edit(key, id));
        Ok(())
    }

    fn state<T>(&self, f: impl FnOnce(&mut ControlEvents) -> T) -> T {
        f(&mut self.sink.ivars().borrow_mut())
    }

    /// Frame in the superview's coordinate space: snapshot rects are
    /// top-left-origin absolute; mirror the Win32 parent-relative layout
    /// and flip y into AppKit's bottom-left origin.
    fn frame_for(&self, node: &NodeSnapshot) -> NSRect {
        let (px, py, ph) = node
            .parent
            .and_then(|p| self.rects.get(&p))
            .map_or((0.0, 0.0, self.height), |p| (p.x, p.y, p.h as f64));
        let h = node.rect.h.max(0.0) as f64;
        NSRect::new(
            NSPoint::new(
                (node.rect.x - px) as f64,
                (ph - (node.rect.y - py) as f64 - h).max(0.0),
            ),
            NSSize::new(node.rect.w.max(0.0) as f64, h),
        )
    }

    fn font(&self, node: &NodeSnapshot) -> Retained<NSFont> {
        let size = f64::from(crate::native_font_size(&node.style));
        let font = if node.style.text.bold {
            NSFont::boldSystemFontOfSize(size)
        } else {
            NSFont::systemFontOfSize(size)
        };
        if node.style.text.italic {
            NSFontManager::sharedFontManager(self.mtm)
                .convertFont_toHaveTrait(&font, NSFontTraitMask::ItalicFontMask)
        } else {
            font
        }
    }

    fn button_title_color(button: &NSButton) -> Retained<NSColor> {
        if button.isEnabled() {
            NSColor::controlTextColor()
        } else {
            NSColor::disabledControlTextColor()
        }
    }

    fn isolate_radio(&mut self, id: NodeId, button: &NSButton) {
        if self.radio_wrappers.contains_key(&id) {
            return;
        }
        // SAFETY: the button is in this host's live main-thread view hierarchy.
        let Some(parent) = (unsafe { button.superview() }) else {
            return;
        };
        // AppKit groups radios that share a superview and action. Give each
        // radio its own superview so only the model owns selection.
        let focused = self.focused_node() == Some(id);
        let wrapper = NSView::new(self.mtm);
        wrapper.setFrame(button.frame());
        parent.replaceSubview_with(button, &wrapper);
        wrapper.addSubview(button);
        button.setFrame(wrapper.bounds());
        if focused {
            let _ = self.window.makeFirstResponder(Some(button));
        }
        self.radio_wrappers.insert(id, wrapper);
    }

    fn apply_state(&self, view: &Retained<NSView>, node: &NodeSnapshot) {
        let frame = self.frame_for(node);
        if let Some(wrapper) = self.radio_wrappers.get(&node.id) {
            wrapper.setFrame(frame);
            view.setFrame(wrapper.bounds());
        } else {
            view.setFrame(frame);
        }
        let bound = node.kind == Kind::TextInput && self.state(|s| s.is_bound_edit(key_of(view)));
        match node.kind {
            Kind::Label | Kind::Image => as_ctrl::<NSTextField>(view).setAttributedStringValue(
                &attributed_title(node, &self.font(node), &NSColor::labelColor()),
            ),
            Kind::Button => {
                let button = as_ctrl::<NSButton>(view);
                if let Some(cell) = button.cell() {
                    cell.setWraps(node.text.contains('\n'));
                }
                button.setAttributedTitle(&attributed_title(
                    node,
                    &self.font(node),
                    &Self::button_title_color(&button),
                ));
            }
            Kind::Checkbox => {
                let b = as_ctrl::<NSButton>(view);
                b.setAttributedTitle(&attributed_title(
                    node,
                    &self.font(node),
                    &Self::button_title_color(&b),
                ));
                b.setState(if node.checked {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
            Kind::TextInput => {
                let field = as_ctrl::<NSTextField>(view);
                let font = self.font(node);
                if field.font().as_deref() != Some(font.as_ref()) {
                    field.setFont(Some(&font));
                }
                if !bound {
                    field.setStringValue(&ns(&node.text));
                }
            }
            Kind::Slider => {
                as_ctrl::<NSSlider>(view).setDoubleValue(node.value.clamp(0.0, 1.0) * 100.0)
            }
            Kind::Progress => {
                as_ctrl::<NSProgressIndicator>(view)
                    .setDoubleValue(node.value.clamp(0.0, 1.0) * 100.0);
            }
            _ => {}
        }
    }

    fn create_view(&self, node: &NodeSnapshot) -> Retained<NSView> {
        let (mtm, sink): (MainThreadMarker, &NSObject) = (self.mtm, &self.sink);
        match node.kind {
            Kind::Container => NSView::new(mtm),
            Kind::Custom => CanvasView::new_canvas(mtm, &self.sink)
                .into_super()
                .into_super()
                .into_super(),
            Kind::Label | Kind::Image => {
                let f = NSTextField::new(mtm);
                f.setEditable(false);
                f.setBordered(false);
                f.setDrawsBackground(false);
                f.into_super().into_super()
            }
            Kind::Button | Kind::Checkbox => {
                let b = FocusButton::new_control(mtm).into_super();
                if node.kind == Kind::Checkbox {
                    b.setButtonType(NSButtonType::Switch);
                }
                // SAFETY: host owns `sink` for as long as controls live.
                unsafe {
                    b.setTarget(Some(sink));
                    b.setAction(Some(sel!(clicked:)));
                }
                b.into_super().into_super()
            }
            Kind::TextInput => {
                let f = FocusTextField::new_control(mtm).into_super();
                f.setEditable(true);
                // SAFETY: the host owns the delegate for the field's lifetime.
                unsafe { f.setDelegate(Some(ProtocolObject::from_ref(&*self.sink))) };
                f.into_super().into_super()
            }
            Kind::Slider => {
                let s = FocusSlider::new_control(mtm).into_super();
                s.setMinValue(0.0);
                s.setMaxValue(100.0);
                // SAFETY: host owns `sink` for as long as controls live.
                unsafe {
                    s.setTarget(Some(sink));
                    s.setAction(Some(sel!(sliderMoved:)));
                }
                s.into_super().into_super()
            }
            Kind::Progress => {
                let p = NSProgressIndicator::new(mtm);
                p.setIndeterminate(false);
                p.setMinValue(0.0);
                p.setMaxValue(100.0);
                p.into_super()
            }
        }
    }
}

impl NativeHost for AppKitHost {
    fn reconcile_value(&mut self, node: &NodeSnapshot) {
        let Some(view) = self.map.get(&node.id) else {
            return;
        };
        if node.kind == Kind::Slider {
            let slider = as_ctrl::<NSSlider>(view);
            let expected = node.value.clamp(0.0, 1.0) * 100.0;
            if slider.doubleValue() != expected {
                slider.setDoubleValue(expected);
            }
        }
    }

    fn set_control_state(&mut self, node: &irui_core::tree::AccessNode) {
        let Some(view) = self.map.get(&node.id) else {
            return;
        };
        if let Some(canvas) = view.downcast_ref::<CanvasView>() {
            use objc2_app_kit::{NSAccessibility, NSAccessibilitySliderRole};
            let had_range = canvas.ivars().range.get().is_some();
            if let Some(range) = canvas.ivars().sync(key_of(view), node) {
                // SAFETY: the linked AppKit accessibility role is a static NSString.
                let role = unsafe { NSAccessibilitySliderRole };
                canvas.setAccessibilityElement(true);
                canvas.setAccessibilityRole(Some(role));
                canvas.setAccessibilityLabel(Some(&ns(&node.label)));
                canvas.setAccessibilityEnabled(range.enabled);
                // SAFETY: NSNumber is the required accessible value type for an NSSlider range.
                unsafe {
                    canvas.setAccessibilityMinValue(Some(&objc2_foundation::NSNumber::new_f64(
                        range.minimum,
                    )));
                    canvas.setAccessibilityMaxValue(Some(&objc2_foundation::NSNumber::new_f64(
                        range.maximum,
                    )));
                }
            } else if had_range {
                canvas.setAccessibilityElement(false);
            }
        }
        set_focus_eligible(&**view, node.focusable && !node.disabled);
        if let Some(button) = view.downcast_ref::<NSButton>() {
            let enabled = !node.disabled;
            if button.isEnabled() != enabled {
                button.setEnabled(enabled);
                // Enabled state can change independently of the projected title.
                let title = button.attributedTitle();
                let title = NSMutableAttributedString::initWithAttributedString(
                    NSMutableAttributedString::alloc(),
                    &title,
                );
                // SAFETY: The foreground attribute takes an NSColor, over the full UTF-16 range.
                unsafe {
                    title.addAttribute_value_range(
                        objc2_app_kit::NSForegroundColorAttributeName,
                        &Self::button_title_color(button),
                        NSRange::new(0, title.length()),
                    );
                }
                button.setAttributedTitle(&title);
            }
        } else {
            // SAFETY: live main-thread NSObject; check the optional native setter before sending it.
            unsafe {
                let supports: bool =
                    objc2::msg_send![view, respondsToSelector: objc2::sel!(setEnabled:)];
                if supports {
                    let _: () = objc2::msg_send![view, setEnabled: !node.disabled];
                }
            }
        }
        if matches!(
            node.role,
            irui_core::tree::AccessRole::CheckBox
                | irui_core::tree::AccessRole::Switch
                | irui_core::tree::AccessRole::RadioButton
        ) {
            let Ok(button) = view.clone().downcast::<NSButton>() else {
                return;
            };
            let is_radio = node.role == irui_core::tree::AccessRole::RadioButton;
            if is_radio {
                self.isolate_radio(node.id, &button);
            }
            button.setButtonType(if is_radio {
                NSButtonType::Radio
            } else {
                NSButtonType::Switch
            });
            button.setAllowsMixedState(!is_radio);
            button.setState(if node.checked_mixed && !is_radio {
                -1
            } else {
                isize::from(node.checked.unwrap_or(false))
            });
        }
    }

    fn set_custom_image(
        &mut self,
        id: NodeId,
        image: &irui_core::render::ImageData,
    ) -> Result<(), HostError> {
        let view = self
            .map
            .get(&id)
            .ok_or(HostError::Runtime("custom view is absent".into()))?;
        let bytes = crate::custom_png(image)?;
        let data = objc2_foundation::NSData::with_bytes(&bytes);
        {
            let image =
                objc2_app_kit::NSImage::initWithData(objc2_app_kit::NSImage::alloc(), &data)
                    .ok_or_else(|| {
                        HostError::Runtime("AppKit could not decode custom graphic".into())
                    })?;
            let view = as_ctrl::<objc2_app_kit::NSImageView>(view);
            view.setImage(Some(&image));
            view.setImageScaling(objc2_app_kit::NSImageScaling::ScaleAxesIndependently);
        }
        Ok(())
    }
    fn upsert(&mut self, node: &NodeSnapshot) {
        self.rects.insert(node.id, node.rect);
        if let Some(view) = self.map.get(&node.id).cloned() {
            self.apply_state(&view, node);
            return;
        }
        let view = self.create_view(node);
        let parent = node
            .parent
            .and_then(|p| self.map.get(&p).cloned())
            .or_else(|| self.window.contentView())
            .expect("content view");
        parent.addSubview(&view);
        self.state(|s| s.register(key_of(&view), node.kind, node.id));
        self.map.insert(node.id, view.clone());
        self.apply_state(&view, node);
    }

    fn remove(&mut self, id: NodeId) {
        self.rects.remove(&id);
        if let Some(view) = self.map.remove(&id) {
            self.state(|s| s.remove(key_of(&view), id));
            view.removeFromSuperview();
        }
        if let Some(wrapper) = self.radio_wrappers.remove(&id) {
            wrapper.removeFromSuperview();
        }
    }
}

impl Drop for AppKitHost {
    fn drop(&mut self) {
        if let Some((bar, item)) = &self.menu {
            if bar.indexOfItem(item) >= 0 {
                bar.removeItem(item);
            }
        }
        self.window.close();
    }
}

impl crate::native_app::ControlHost for AppKitHost {
    fn client_size(&mut self) -> irui_core::core::Size {
        let content = self.window.contentView();
        let size = content
            .map(|view| view.bounds().size)
            .unwrap_or(NSSize::new(0.0, 0.0));
        self.height = size.height;
        irui_core::core::Size::new(size.width as f32, size.height as f32)
    }
    fn is_open(&self) -> bool {
        !self.state(|s| s.close_requested)
    }
    fn focused_node(&self) -> Option<NodeId> {
        AppKitHost::focused_node(self)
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
        self.state(|s| s.next_input())
    }
    fn has_pending_input(&self) -> bool {
        self.state(|s| s.has_pending_input())
    }
    fn has_pending_edit(&self, id: NodeId) -> bool {
        self.state(|s| s.has_pending_edit(id))
    }
    fn set_text_masked(&mut self, id: NodeId, masked: bool) -> bool {
        if let Some(view) = self
            .map
            .get(&id)
            .filter(|view| self.state(|s| s.edits.contains_key(&key_of(view))))
        {
            let field = as_ctrl::<NSTextField>(view);
            let secure = field
                .cell()
                .is_some_and(|cell| cell.downcast::<NSSecureTextFieldCell>().is_ok());
            if secure != masked {
                let key = key_of(view);
                self.state(|s| {
                    if let Some(edit) = s.edits.get_mut(&key) {
                        edit.bound = false;
                    }
                });
                // End the old editor before replacing its cell.
                field.abortEditing();
                let cell = if masked {
                    NSSecureTextField::new(self.mtm).cell()
                } else {
                    NSTextField::new(self.mtm).cell()
                };
                field.setCell(cell.as_deref());
                field.setEditable(true);
            }
            true
        } else {
            false
        }
    }
    fn bind_text(&mut self, id: NodeId, value: &str) -> Result<(), HostError> {
        self.set_text_input_value(id, value)
    }
}

/// Run a Program with AppKit native controls on the process main thread.
/// Core Foundation observes native event turns and app deadlines; idle apps sleep.
pub fn run<P: irui_frontends::ui::Program + 'static>(
    model: P::Model,
    title: &str,
    size: irui_core::core::Size,
) -> Result<(), HostError> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| HostError::Runtime("AppKit requires the process main thread".into()))?;
    let application = NSApplication::sharedApplication(mtm);
    if !application.setActivationPolicy(NSApplicationActivationPolicy::Regular) {
        return Err(HostError::Runtime(
            "could not set AppKit activation policy".into(),
        ));
    }
    application.finishLaunching();
    let host = AppKitHost::new(title, size.w.max(1.0) as u32, size.h.max(1.0) as u32);
    if objc2::available!(macos = 14.0) {
        application.activate();
    } else {
        // Older macOS versions only provide this activation method.
        #[allow(deprecated)]
        application.activateIgnoringOtherApps(true);
    }
    let mut native = crate::native_app::NativeApp::<P, _>::new(
        model,
        title,
        size,
        host,
        crate::apple_loop::wake,
    )?;
    let stop = application.clone();
    let mut observer = crate::apple_loop::AppleLoop::install(
        move || {
            let running = native.pump()?;
            Ok(crate::apple_loop::LoopStep {
                running,
                deadline: if native.has_pending_input() {
                    Some(std::time::Instant::now())
                } else {
                    native.app.wake_deadline()
                },
            })
        },
        move |_| {
            stop.stop(None);
            // AppKit checks its stop flag after dispatching an event.
            if let Some(event) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::ApplicationDefined,
                NSPoint::new(0.0, 0.0),
                NSEventModifierFlags::empty(),
                0.0, 0, None, 0, 0, 0,
            ) {
                stop.postEvent_atStart(&event, true);
            }
        },
    )?;
    application.run();
    observer.take_error().map_or(Ok(()), Err)
}
