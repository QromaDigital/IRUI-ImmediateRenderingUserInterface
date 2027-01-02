//! UIKit native host (feature `uikit`, iOS/tvOS targets only): maps arena
//! snapshots onto live UIKit controls — changed properties only (the
//! projector diffs; this host just applies), mirroring
//! the AppKit host's contract. After a runloop turn,
//! drain button/switch activations for `FrameInput::access_click`, text
//! edits, and slider values to the app model, and mirror
//! [`UIKitHost::focused_node`] into app focus. UIKit coordinates are
//! top-left origin, so no y-flip is needed (unlike AppKit).
//!
//! Differences from the desktop hosts: Checkbox projects to `UISwitch`,
//! text edits drain per keystroke (`editingChanged`) rather than on
//! commit, and there is no menu-bar surface to project menus onto.
//! CI type-checks this module for iOS (`cargo check --target aarch64-apple-ios`).

use crate::apple_common::{
    as_ctrl, attributed_title, focus_control, key_of, ns, set_focus_eligible, CanvasState,
    EventSink,
};
use crate::{relative_rect, ControlEvents, HostError, NativeHost};
use irui_core::core::{FastMap, NodeId};
use irui_core::tree::{Kind, NodeSnapshot};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize};
use objc2_ui_kit::UIApplicationDelegate;
use objc2_ui_kit::{
    UIButton, UIColor, UIControlEvents, UIControlState, UIFont, UIFontDescriptorSymbolicTraits,
    UILabel, UIProgressView, UIScreen, UISlider, UISwitch, UITextField, UITextInputTraits, UIView,
    UIViewController, UIWindow,
};

focus_control!(FocusButton, UIButton, canBecomeFocused);
focus_control!(FocusSwitch, UISwitch, canBecomeFocused);
focus_control!(FocusTextField, UITextField, canBecomeFocused);
focus_control!(FocusSlider, UISlider, canBecomeFocused);

objc2::define_class!(
    // SAFETY: UIImageView retains UIKit's main-thread contract and an owning event sink.
    #[unsafe(super(objc2_ui_kit::UIImageView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CanvasState]
    #[derive(Debug)]
    struct CanvasView;
    impl CanvasView {
        #[unsafe(method(accessibilityIncrement))]
        fn increase(&self) {
            self.ivars().adjust(self as *const Self as usize, true);
        }
        #[unsafe(method(accessibilityDecrement))]
        fn decrease(&self) {
            self.ivars().adjust(self as *const Self as usize, false);
        }
        #[unsafe(method_id(accessibilityValue))]
        fn numeric_value(&self) -> Option<Retained<objc2_foundation::NSString>> {
            self.ivars().range.get().map(|range| ns(&range.value.to_string()))
        }
        #[unsafe(method(touchesBegan:withEvent:))]
        fn pressed(&self, touches: &objc2_foundation::NSSet<objc2_ui_kit::UITouch>, _: Option<&objc2_ui_kit::UIEvent>) { self.pointer(touches,true,true); }
        #[unsafe(method(touchesMoved:withEvent:))]
        fn moved(&self, touches: &objc2_foundation::NSSet<objc2_ui_kit::UITouch>, _: Option<&objc2_ui_kit::UIEvent>) { self.pointer(touches,false,true); }
        #[unsafe(method(touchesEnded:withEvent:))]
        fn released(&self, touches: &objc2_foundation::NSSet<objc2_ui_kit::UITouch>, _: Option<&objc2_ui_kit::UIEvent>) { self.pointer(touches,false,false); }
        #[unsafe(method(touchesCancelled:withEvent:))]
        fn cancelled(&self, touches: &objc2_foundation::NSSet<objc2_ui_kit::UITouch>, _: Option<&objc2_ui_kit::UIEvent>) { self.pointer(touches,false,false); }
    }
);
impl CanvasView {
    fn new_canvas(mtm: MainThreadMarker, sink: &Retained<EventSink>) -> Retained<Self> {
        let allocated = Self::alloc(mtm).set_ivars(CanvasState::new(sink));
        // SAFETY: designated superclass initializer receives initialized retained Rust ivars.
        let view: Retained<Self> = unsafe {
            msg_send![super(allocated), initWithFrame: NSRect::new(NSPoint::new(0.0,0.0),NSSize::new(0.0,0.0))]
        };
        view.setUserInteractionEnabled(true);
        view.setMultipleTouchEnabled(false);
        view
    }
    fn pointer(
        &self,
        touches: &objc2_foundation::NSSet<objc2_ui_kit::UITouch>,
        pressed: bool,
        down: bool,
    ) {
        if let Some(touch) = touches.anyObject() {
            let point = touch.locationInView(Some(self));
            self.ivars().sink.ivars().borrow_mut().pointer(
                self as *const Self as usize,
                irui_core::core::Point::new(point.x as f32, point.y as f32),
                pressed,
                down,
            );
        }
    }
}

fn field_text(f: &UITextField) -> String {
    f.text().map(|t| t.to_string()).unwrap_or_default()
}

/// Live UIKit widget tree owned by one top-level window.
pub struct UIKitHost {
    mtm: MainThreadMarker,
    _window: Retained<UIWindow>,
    _root_controller: Retained<UIViewController>,
    sink: Retained<EventSink>,
    root: Retained<UIView>,
    map: FastMap<NodeId, Retained<UIView>>,
    origins: FastMap<NodeId, (f32, f32)>,
}

impl UIKitHost {
    /// Creates a key window with a root view of `width` × `height` (the title is unused on iOS). Call on the main thread.
    pub fn new(_title: &str, width: u32, height: u32) -> Self {
        let mtm = MainThreadMarker::new().expect("UIKit host must be created on the main thread");
        let frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(f64::from(width), f64::from(height)),
        );
        Self::with_frame(mtm, frame)
    }

    fn with_frame(mtm: MainThreadMarker, frame: NSRect) -> Self {
        // SAFETY: main-thread designated UIWindow initializer taking CGRect.
        let window: Retained<UIWindow> =
            unsafe { msg_send![UIWindow::alloc(mtm), initWithFrame: frame] };
        let (rc, root) = (UIViewController::new(mtm), UIView::new(mtm));
        rc.setView(Some(&root));
        window.setRootViewController(Some(&rc));
        window.makeKeyAndVisible();
        Self {
            mtm,
            _window: window,
            _root_controller: rc,
            sink: EventSink::new_sink(mtm),
            root,
            map: FastMap::default(),
            origins: FastMap::default(),
        }
    }

    /// The native view projected for `id`, if any.
    pub fn view_of(&self, id: NodeId) -> Option<&Retained<UIView>> {
        self.map.get(&id)
    }
    /// Report this host's first-responder control. Call after a native
    /// focus change and pass the result to the app's `set_focus_by_id`.
    pub fn focused_node(&self) -> Option<NodeId> {
        self.map
            .iter()
            .find_map(|(&id, v)| v.isFirstResponder().then_some(id))
    }
    /// Take the oldest pending button/switch activation after a runloop turn.
    pub fn next_button_click(&mut self) -> Option<NodeId> {
        self.state(|s| s.next_click())
    }
    /// Drain the latest text for one bound UITextField. Consecutive changes coalesce
    /// per control until drained, like the desktop hosts.
    pub fn next_text_edit(&mut self) -> Option<(NodeId, String)> {
        self.state(|s| s.next_edit())
    }
    /// Drain the latest native value (0..1) for one changed UISlider.
    pub fn next_slider_value(&mut self) -> Option<(NodeId, f64)> {
        self.state(|s| s.next_slider())
    }

    /// Bind a UITextField to its raw app value, not its snapshot display
    /// text. Call after the first snapshot and again when the app changes
    /// the value. Echoing the current value leaves caret and selection
    /// alone; a different value replaces the contents.
    pub fn set_text_input_value(&mut self, id: NodeId, value: &str) -> Result<(), HostError> {
        let view = self.map.get(&id).ok_or(HostError::UnknownNode(id))?;
        let key = key_of(view);
        if !self.state(|s| s.edits.contains_key(&key)) {
            return Err(HostError::NotTextInput(id));
        }
        let f = as_ctrl::<UITextField>(view);
        if field_text(&f) != value {
            f.setText(Some(&ns(value)));
        }
        self.state(|s| s.bind_edit(key, id));
        Ok(())
    }

    fn state<T>(&self, f: impl FnOnce(&mut ControlEvents) -> T) -> T {
        f(&mut self.sink.ivars().borrow_mut())
    }

    fn frame_for(&self, node: &NodeSnapshot) -> NSRect {
        let r = relative_rect(&self.origins, node);
        NSRect::new(
            NSPoint::new(f64::from(r.x), f64::from(r.y)),
            NSSize::new(f64::from(r.w.max(0.0)), f64::from(r.h.max(0.0))),
        )
    }

    fn font(node: &NodeSnapshot) -> Retained<UIFont> {
        let size = f64::from(crate::native_font_size(&node.style));
        let text = node.style.text;
        let font = if text.bold {
            UIFont::boldSystemFontOfSize(size)
        } else {
            UIFont::systemFontOfSize(size)
        };
        if !text.italic {
            return font;
        }
        let mut traits = UIFontDescriptorSymbolicTraits::TraitItalic;
        if text.bold {
            traits |= UIFontDescriptorSymbolicTraits::TraitBold;
        }
        // SAFETY: system fonts always have a descriptor.
        let descriptor = unsafe { font.fontDescriptor() };
        descriptor
            .fontDescriptorWithSymbolicTraits(traits)
            .map_or(font, |descriptor| {
                UIFont::fontWithDescriptor_size(&descriptor, size)
            })
    }

    fn label_color() -> Retained<UIColor> {
        // SAFETY: UIKit exposes +labelColor from iOS and tvOS 13; the binding
        // omits it. Check for the selector before calling it on older systems.
        unsafe {
            let class = UIColor::class();
            let available: bool = msg_send![class, respondsToSelector: sel!(labelColor)];
            if available {
                msg_send![class, labelColor]
            } else {
                UIColor::blackColor()
            }
        }
    }

    fn apply_state(&self, view: &Retained<UIView>, node: &NodeSnapshot) {
        view.setFrame(self.frame_for(node));
        let bound = node.kind == Kind::TextInput && self.state(|s| s.is_bound_edit(key_of(view)));
        match node.kind {
            Kind::Label | Kind::Image => as_ctrl::<UILabel>(view).setAttributedText(Some(
                &attributed_title(node, &Self::font(node), &Self::label_color()),
            )),
            Kind::Button => {
                let button = as_ctrl::<UIButton>(view);
                // A frame-initialized UIButton subclass defaults to custom styling.
                let font = Self::font(node);
                let tint = button.tintColor().unwrap_or_else(Self::label_color);
                let normal = attributed_title(node, &font, &tint);
                let disabled = attributed_title(node, &font, &UIColor::grayColor());
                button.setAttributedTitle_forState(Some(&normal), UIControlState::Normal);
                button.setAttributedTitle_forState(Some(&disabled), UIControlState::Disabled);
                if let Some(label) = button.titleLabel() {
                    label.setNumberOfLines(if node.text.contains('\n') { 0 } else { 1 });
                }
            }
            Kind::Checkbox => as_ctrl::<UISwitch>(view).setOn(node.checked),
            Kind::TextInput => {
                let field = as_ctrl::<UITextField>(view);
                let font = Self::font(node);
                if field.font().as_deref() != Some(font.as_ref()) {
                    field.setFont(Some(&font));
                }
                if !bound {
                    field.setText(Some(&ns(&node.text)));
                }
            }
            Kind::Slider => {
                as_ctrl::<UISlider>(view).setValue((node.value.clamp(0.0, 1.0) * 100.0) as f32)
            }
            Kind::Progress => {
                as_ctrl::<UIProgressView>(view).setProgress(node.value.clamp(0.0, 1.0) as f32)
            }
            _ => {}
        }
    }

    fn create_view(&self, node: &NodeSnapshot) -> Retained<UIView> {
        let (mtm, sink): (MainThreadMarker, &AnyObject) = (self.mtm, &self.sink);
        macro_rules! wire {
            ($c:expr, $sel:ident, $ev:ident) => {{
                let c = $c;
                // SAFETY: host owns `sink` strongly for control lifetime; selector matches EventSink.
                unsafe { c.addTarget_action_forControlEvents(Some(sink), sel!($sel:), UIControlEvents::$ev) };
                c.into_super().into_super()
            }};
        }
        match node.kind {
            Kind::Container => UIView::new(mtm),
            Kind::Custom => CanvasView::new_canvas(mtm, &self.sink)
                .into_super()
                .into_super(),
            Kind::Label | Kind::Image => UILabel::new(mtm).into_super(),
            Kind::Button => wire!(
                FocusButton::new_control(mtm).into_super(),
                clicked,
                TouchUpInside
            ),
            Kind::Checkbox => wire!(
                FocusSwitch::new_control(mtm).into_super(),
                clicked,
                ValueChanged
            ),
            Kind::TextInput => wire!(
                FocusTextField::new_control(mtm).into_super(),
                textEdited,
                EditingChanged
            ),
            Kind::Slider => {
                let s = FocusSlider::new_control(mtm).into_super();
                s.setMinimumValue(0.0);
                s.setMaximumValue(100.0);
                wire!(s, sliderMoved, ValueChanged)
            }
            Kind::Progress => UIProgressView::new(mtm).into_super(),
        }
    }
}

impl NativeHost for UIKitHost {
    fn reconcile_value(&mut self, node: &NodeSnapshot) {
        let Some(view) = self.map.get(&node.id) else {
            return;
        };
        match node.kind {
            Kind::Slider => {
                let slider = as_ctrl::<UISlider>(view);
                let expected = (node.value.clamp(0.0, 1.0) * 100.0) as f32;
                if slider.value() != expected {
                    slider.setValue(expected);
                }
            }
            Kind::Checkbox => {
                let switch = as_ctrl::<UISwitch>(view);
                if switch.isOn() != node.checked {
                    switch.setOn(node.checked);
                }
            }
            _ => {}
        }
    }

    fn set_control_state(&mut self, node: &irui_core::tree::AccessNode) {
        let Some(view) = self.map.get(&node.id) else {
            return;
        };
        if let Some(canvas) = view.downcast_ref::<CanvasView>() {
            use objc2_ui_kit::{UIAccessibilityTraitAdjustable, UIAccessibilityTraitNotEnabled};
            let had_range = canvas.ivars().range.get().is_some();
            if let Some(range) = canvas.ivars().sync(key_of(view), node) {
                // SAFETY: these are UIKit's declared accessibility traits and UIView selectors.
                unsafe {
                    let traits = UIAccessibilityTraitAdjustable
                        | if range.enabled {
                            0
                        } else {
                            UIAccessibilityTraitNotEnabled
                        };
                    let _: () = msg_send![canvas, setAccessibilityTraits: traits];
                    let _: () = msg_send![canvas, setIsAccessibilityElement: true];
                }
            } else if had_range {
                // SAFETY: this CanvasView inherits UIView's accessibility setter.
                unsafe {
                    let _: () = msg_send![canvas, setIsAccessibilityElement: false];
                }
            }
        }
        set_focus_eligible(&**view, node.focusable && !node.disabled);
        // SAFETY: live main-thread NSObject; check the optional native setter before sending it.
        unsafe {
            let supports: bool =
                objc2::msg_send![view, respondsToSelector: objc2::sel!(setEnabled:)];
            if supports {
                let _: () = objc2::msg_send![view, setEnabled: !node.disabled];
            }
        }
        view.setUserInteractionEnabled(!node.disabled);
        // SAFETY: UIView implements UIAccessibility; NSString lives through each setter call.
        unsafe {
            let _: () = objc2::msg_send![view, setAccessibilityLabel: &*ns(&node.label)];
            if node.checked.is_some() {
                let value = if node.checked_mixed {
                    "Mixed"
                } else if node.checked == Some(true) {
                    "On"
                } else {
                    "Off"
                };
                let _: () = objc2::msg_send![view, setAccessibilityValue: &*ns(value)];
            }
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
        let image = objc2_ui_kit::UIImage::imageWithData(&data)
            .ok_or_else(|| HostError::Runtime("UIKit could not decode custom graphic".into()))?;
        as_ctrl::<objc2_ui_kit::UIImageView>(view).setImage(Some(&image));
        Ok(())
    }
    fn upsert(&mut self, node: &NodeSnapshot) {
        self.origins.insert(node.id, (node.rect.x, node.rect.y));
        if let Some(view) = self.map.get(&node.id).cloned() {
            self.apply_state(&view, node);
            return;
        }
        let view = self.create_view(node);
        let parent = node
            .parent
            .and_then(|p| self.map.get(&p).cloned())
            .unwrap_or_else(|| self.root.clone());
        parent.addSubview(&view);
        self.state(|s| s.register(key_of(&view), node.kind, node.id));
        self.map.insert(node.id, view.clone());
        self.apply_state(&view, node);
    }

    fn remove(&mut self, id: NodeId) {
        self.origins.remove(&id);
        if let Some(view) = self.map.remove(&id) {
            self.state(|s| s.remove(key_of(&view), id));
            view.removeFromSuperview();
        }
    }
}

impl crate::native_app::ControlHost for UIKitHost {
    fn client_size(&mut self) -> irui_core::core::Size {
        let size = self.root.bounds().size;
        irui_core::core::Size::new(size.width as f32, size.height as f32)
    }
    fn is_open(&self) -> bool {
        !self._window.isHidden()
    }
    fn focused_node(&self) -> Option<NodeId> {
        UIKitHost::focused_node(self)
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
            let field = as_ctrl::<UITextField>(view);
            if field.isSecureTextEntry() != masked {
                field.setSecureTextEntry(masked);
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

type LaunchFactory = Box<dyn FnOnce() -> Result<crate::apple_loop::AppleLoop, HostError>>;
thread_local! {
    static LAUNCH: std::cell::RefCell<Option<LaunchFactory>> = const { std::cell::RefCell::new(None) };
    static APPLICATION_LOOP: std::cell::RefCell<Option<crate::apple_loop::AppleLoop>> = const { std::cell::RefCell::new(None) };
}

objc2::define_class!(
    // SAFETY: NSObject has no subclassing requirements; the delegate stores its
    // main-thread Rust lifecycle state in thread-local owners, with no ivars.
    #[unsafe(super(objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[derive(Debug)]
    struct IruiApplicationDelegate;

    // SAFETY: the delegate inherits NSObject's implementation.
    unsafe impl NSObjectProtocol for IruiApplicationDelegate {}
    // SAFETY: all UIKit callbacks run on the main thread; selector signatures
    // match UIApplicationDelegate and never allow Rust panics across Objective-C.
    unsafe impl UIApplicationDelegate for IruiApplicationDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _: &objc2_ui_kit::UIApplication) {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let factory = LAUNCH
                    .with(|slot| slot.borrow_mut().take())
                    .ok_or_else(|| {
                        HostError::Runtime("UIKit launch callback has no application".into())
                    })?;
                factory()
            }))
            .unwrap_or_else(|_| {
                Err(HostError::Runtime(
                    "UIKit application initialization panicked".into(),
                ))
            });
            match result {
                Ok(observer) => APPLICATION_LOOP.with(|slot| *slot.borrow_mut() = Some(observer)),
                Err(error) => {
                    eprintln!("irui UIKit launch: {error}");
                    std::process::exit(1);
                }
            }
        }
        #[unsafe(method(applicationWillTerminate:))]
        fn terminate(&self, _: &objc2_ui_kit::UIApplication) {
            APPLICATION_LOOP.with(|slot| {
                slot.borrow_mut().take();
            });
        }
    }
);

/// Start a native UIKit application from its process main function. UIKit owns
/// lifecycle and suspension; call once on the process main thread, in an app
/// bundle without a separate UIScene delegate. Existing scene-based apps can
/// embed UIKitHost through native_app::NativeApp instead. A failure inside the
/// UIKit launch callback or native loop is logged and exits with status 1.
/// The standalone window uses the device screen bounds instead of the requested size.
pub fn run<P: irui_frontends::ui::Program + 'static>(
    model: P::Model,
    title: &str,
    _size: irui_core::core::Size,
) -> Result<(), HostError> {
    use objc2::ClassType;
    if MainThreadMarker::new().is_none() {
        return Err(HostError::Runtime(
            "UIKit requires the process main thread".into(),
        ));
    }
    let title = title.to_owned();
    let occupied = LAUNCH.with(|slot| slot.borrow().is_some())
        || APPLICATION_LOOP.with(|slot| slot.borrow().is_some());
    if occupied {
        return Err(HostError::Runtime(
            "UIKit application already started".into(),
        ));
    }
    LAUNCH.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            let mtm = MainThreadMarker::new().ok_or_else(|| {
                HostError::Runtime("UIKit launch must run on the main thread".into())
            })?;
            // This runner has no scene delegate. Scene-based embedders supply their own size.
            #[allow(deprecated)]
            let bounds = UIScreen::mainScreen(mtm).bounds();
            let host = UIKitHost::with_frame(mtm, bounds);
            let size = host._window.bounds().size;
            let size = irui_core::core::Size::new(size.width as f32, size.height as f32);
            let mut native = crate::native_app::NativeApp::<P, _>::new(
                model,
                &title,
                size,
                host,
                crate::apple_loop::wake,
            )?;
            crate::apple_loop::AppleLoop::install(
                move || {
                    let mut running = native.pump()?;
                    if !running && native.app.exit_requested() {
                        // UIKit owns process lifetime. Keep its only window
                        // visible after a desktop-style exit request.
                        native.app.cancel_exit_request();
                        eprintln!("irui: UIKit owns app termination; keeping the window open after request_exit");
                        running = true;
                    }
                    Ok(crate::apple_loop::LoopStep {
                        running,
                        deadline: if native.has_pending_input() {
                            Some(std::time::Instant::now())
                        } else {
                            native.app.wake_deadline()
                        },
                    })
                },
                |_| {
                    // Normal request_exit is cancelled above. A stopped native
                    // loop cannot serve an otherwise running UIKit application.
                    eprintln!("irui: UIKit native loop stopped; exiting with status 1");
                    std::process::exit(1);
                },
            )
        }))
    });
    let delegate = ns(&IruiApplicationDelegate::class().name().to_string_lossy());
    let arguments: Result<Vec<_>, _> = std::env::args().map(std::ffi::CString::new).collect();
    let arguments =
        arguments.map_err(|_| HostError::Runtime("process arguments contain NUL".into()))?;
    let mut pointers: Vec<_> = arguments
        .iter()
        .map(|argument| argument.as_ptr().cast_mut())
        .collect();
    pointers.push(std::ptr::null_mut());
    unsafe extern "C-unwind" {
        fn UIApplicationMain(
            argc: i32,
            argv: *mut *mut std::ffi::c_char,
            principal: *const objc2_foundation::NSString,
            delegate: *const objc2_foundation::NSString,
        ) -> i32;
    }
    // SAFETY: process main thread, valid NUL-terminated argv for the duration of
    // UIKit's loop, and a registered main-thread Objective-C delegate class.
    let result = unsafe {
        UIApplicationMain(
            arguments.len() as i32,
            pointers.as_mut_ptr(),
            std::ptr::null(),
            &*delegate,
        )
    };
    LAUNCH.with(|slot| {
        slot.borrow_mut().take();
    });
    let error = APPLICATION_LOOP.with(|slot| {
        slot.borrow_mut()
            .take()
            .and_then(|mut observer| observer.take_error())
    });
    if let Some(error) = error {
        return Err(error);
    }
    if result != 0 {
        return Err(HostError::Runtime(format!(
            "UIApplicationMain returned {result}"
        )));
    }
    Ok(())
}
