#[cfg(target_os = "macos")]
fn main() {
    objc2::rc::autoreleasepool(|_| tests::run());
}
#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod tests {
    use irui_backend_os::{apple_host::AppKitHost, native_app::ControlHost, HostError, NativeHost};
    use irui_core::core::{Rect, Style};
    use irui_core::tree::{Kind, NodeSnapshot};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSButton, NSMenu, NSSlider, NSTextField, NSTextView};
    use objc2_foundation::NSString;

    fn snap(id: u64, parent: Option<u64>, kind: Kind, text: &str, rect: Rect) -> NodeSnapshot {
        NodeSnapshot {
            id,
            parent,
            sibling_index: 0,
            kind,
            text: text.into(),
            rect,
            style: Style::default(),
            value: 0.0,
            checked: false,
        }
    }

    fn independent_radios_remain_selected() {
        use irui_backend_os::Projector;
        use irui_core::{core::Size, tree::AccessRole};
        use irui_frontends::effect::Task;
        use irui_frontends::ui::{App, FrameInput, Program, Ui};

        struct Choices;
        impl Program for Choices {
            type Model = (bool, bool);
            type Msg = ();

            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }

            fn view((first, second): &mut Self::Model, ui: &mut Ui<'_, ()>) {
                ui.column(Style::default(), |ui| {
                    ui.radio_value(first, true, "First selection");
                    ui.radio_value(second, true, "Second selection");
                });
            }
        }

        let mut app = App::<Choices>::new((true, true), Size::new(320.0, 200.0));
        app.frame(&FrameInput::default());
        let snapshot = app.arena_snapshot();
        let controls = app.accessibility_tree();
        let radios: Vec<_> = controls
            .iter()
            .filter(|node| node.role == AccessRole::RadioButton)
            .collect();
        assert_eq!(radios.len(), 2);
        let native_parent = |id| snapshot.iter().find(|node| node.id == id).unwrap().parent;
        assert_eq!(native_parent(radios[0].id), native_parent(radios[1].id));

        let mut projector = Projector::new(
            AppKitHost::new("Independent radios", 320, 200),
            (320.0, 200.0),
        );
        projector.apply_accessible_snapshot(&snapshot, &controls);
        let [first, second] = std::array::from_fn(|i| {
            projector
                .host()
                .view_of(radios[i].id)
                .unwrap()
                .clone()
                .downcast::<NSButton>()
                .unwrap()
        });
        assert_eq!((first.state(), second.state()), (1, 1));
        // SAFETY: the button and its action target are live on the AppKit main thread.
        unsafe { first.performClick(None) };
        assert_eq!(projector.host().next_button_click(), Some(radios[0].id));
        assert_eq!(projector.host().next_button_click(), None);
        assert_eq!((first.state(), second.state()), (1, 1));

        // SAFETY: the projector owns both buttons' attached views on the main thread.
        let (wrapper, other_wrapper) =
            unsafe { (first.superview().unwrap(), second.superview().unwrap()) };
        assert!(!std::ptr::eq(&*wrapper, &*other_wrapper));
        let mut moved = snapshot
            .iter()
            .find(|n| n.id == radios[0].id)
            .unwrap()
            .clone();
        let old_x = wrapper.frame().origin.x;
        moved.rect.x += 4.0;
        projector.host().upsert(&moved);
        assert_eq!(wrapper.frame().origin.x, old_x + 4.0);
        assert_eq!(first.frame(), wrapper.bounds());
        projector.host().remove(radios[0].id);
        assert!(first.window().is_none());
        assert!(wrapper.window().is_none());
        assert_eq!(second.state(), 1);
    }

    pub fn run() {
        independent_radios_remain_selected();
        let mut h = AppKitHost::new("IRUI projector test", 320, 200);
        h.upsert(&snap(
            1,
            None,
            Kind::Container,
            "",
            Rect::new(0.0, 0.0, 300.0, 150.0),
        ));
        h.upsert(&snap(
            99,
            Some(1),
            Kind::Custom,
            "Canvas",
            Rect::new(180.0, 8.0, 32.0, 32.0),
        ));
        let image = irui_core::render::ImageData::new(1, 1, vec![20, 180, 40, 255]).unwrap();
        h.set_custom_image(99, &image).unwrap();
        let canvas = h
            .view_of(99)
            .unwrap()
            .clone()
            .downcast::<objc2_app_kit::NSImageView>()
            .unwrap();
        assert!(canvas.image().is_some());
        h.set_control_state(&irui_core::tree::AccessNode {
            id: 99,
            parent: Some(1),
            role: irui_core::tree::AccessRole::Slider,
            label: "Canvas gain".into(),
            rect: Rect::new(180.0, 8.0, 32.0, 32.0),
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
        // SAFETY: the canvas is a live main-thread native view with the projected slider selector.
        unsafe {
            let accepted: bool = objc2::msg_send![&*canvas, accessibilityPerformIncrement];
            assert!(accepted);
        }
        assert_eq!(h.next_slider_value(), Some((99, 0.75)));
        let mut lbl = snap(
            2,
            Some(1),
            Kind::Label,
            "hello",
            Rect::new(8.0, 8.0, 100.0, 20.0),
        );
        h.upsert(&lbl);
        assert!(h.set_text_input_value(1, "nope").is_err());
        let v = h
            .view_of(2)
            .unwrap()
            .clone()
            .downcast::<NSTextField>()
            .unwrap();
        assert_eq!(v.stringValue().to_string(), "hello");
        lbl.text = "bye".into();
        lbl.rect.w = 120.0;
        h.upsert(&lbl);
        assert_eq!(v.stringValue().to_string(), "bye");
        h.remove(2);
        assert!(h.view_of(2).is_none());

        h.upsert(&snap(
            3,
            Some(1),
            Kind::TextInput,
            "",
            Rect::new(8.0, 40.0, 100.0, 24.0),
        ));
        let ed = h
            .view_of(3)
            .unwrap()
            .clone()
            .downcast::<NSTextField>()
            .unwrap();
        let win = ed.window().unwrap();
        assert!(!win.isReleasedWhenClosed());
        h.set_text_input_value(3, "initial").unwrap();
        unsafe { ed.selectText(None) };
        assert_eq!(h.focused_node(), Some(3));
        let editor = ed
            .currentEditor()
            .unwrap()
            .downcast::<NSTextView>()
            .unwrap();
        editor.setString(&NSString::from_str("updated"));
        editor.didChangeText();
        assert_eq!(h.next_text_edit(), Some((3, "updated".into())));
        // An edit the app rejects should restore the model's value.
        h.set_text_input_value(3, "initial").unwrap();
        assert_eq!(ed.stringValue().to_string(), "initial");
        assert_eq!(h.next_text_edit(), None);

        win.orderOut(None);
        assert!(h.is_open());
        win.close();
        assert!(!h.is_open());

        let mut ah = AppKitHost::new("Actions", 320, 200);
        ah.upsert(&snap(
            1,
            None,
            Kind::Button,
            "Click",
            Rect::new(8.0, 8.0, 100.0, 20.0),
        ));
        let mut sl = snap(2, None, Kind::Slider, "", Rect::new(8.0, 40.0, 100.0, 20.0));
        sl.value = 0.5;
        ah.upsert(&sl);
        assert_eq!(ah.next_slider_value(), None);
        let btn = ah
            .view_of(1)
            .unwrap()
            .clone()
            .downcast::<NSButton>()
            .unwrap();
        unsafe { btn.performClick(None) };
        assert_eq!(
            (ah.next_button_click(), ah.next_button_click()),
            (Some(1), None)
        );
        let s = ah
            .view_of(2)
            .unwrap()
            .clone()
            .downcast::<NSSlider>()
            .unwrap();
        s.setDoubleValue(80.0);
        unsafe { s.sendAction_to(s.action(), s.target().as_deref()) };
        assert_eq!(
            (ah.next_slider_value(), ah.next_slider_value()),
            (Some((2, 0.8)), None)
        );

        let mtm = MainThreadMarker::new().unwrap();
        let app = NSApplication::sharedApplication(mtm);
        let mut mh = AppKitHost::new("Menu", 320, 200);
        assert!(mh.install_menu("F", &[(7, "A"), (7, "B")]).is_err());
        mh.install_menu("IRUI Test", &[(7, "Open"), (9, "Exit")])
            .unwrap();
        assert!(mh.install_menu("Dup", &[(1, "X")]).is_err());
        let bar = app.mainMenu().unwrap();
        let title = NSString::from_str("IRUI Test");
        let item = bar.itemWithTitle(&title).unwrap();
        let menu = item.submenu().unwrap();
        menu.performActionForItemAtIndex(menu.indexOfItemWithTag(9));
        assert_eq!(
            (mh.next_menu_command(), mh.next_menu_command()),
            (Some(9), None)
        );

        let other_bar = NSMenu::new(mtm);
        menu.performActionForItemAtIndex(menu.indexOfItemWithTag(9));
        app.setMainMenu(Some(&other_bar));
        assert!(matches!(
            mh.replace_menu("Replacement", &[(12, "Save")]),
            Err(HostError::Runtime(message)) if message == "no host-owned menu to replace"
        ));
        assert_eq!(mh.next_menu_command(), Some(9));
        app.setMainMenu(Some(&bar));

        menu.performActionForItemAtIndex(menu.indexOfItemWithTag(7));
        bar.removeItem(&item);
        assert!(matches!(
            mh.replace_menu("Replacement", &[(12, "Save")]),
            Err(HostError::Runtime(message)) if message == "no host-owned menu to replace"
        ));
        assert_eq!(mh.next_menu_command(), Some(7));
        assert_eq!(item.title(), title);
        bar.addItem(&item);
        drop(mh);
        assert!(bar.itemWithTitle(&title).is_none());
        drop(ah);
        delayed_exit_returns_without_native_input();
    }

    fn delayed_exit_returns_without_native_input() {
        use irui_core::core::Size;
        use irui_frontends::{effect::Task, ui::Program, ui::Ui};
        use std::sync::{atomic::AtomicBool, atomic::Ordering, Arc};
        use std::time::Duration;

        struct Demo;
        impl Program for Demo {
            type Model = u8;
            type Msg = bool;
            fn update(model: &mut u8, finished: bool) -> Task<bool> {
                if finished {
                    *model = 2;
                    Task::none()
                } else {
                    Task::after(Duration::from_millis(30), true)
                }
            }
            fn view(model: &mut u8, ui: &mut Ui<'_, bool>) {
                if *model == 0 {
                    *model = 1;
                    ui.pending.push(false);
                }
                ui.label("Exit from an app deadline, without a native event");
                if *model == 2 {
                    ui.request_exit();
                }
            }
        }
        let returned = Arc::new(AtomicBool::new(false));
        let watched = returned.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(10));
            if !watched.load(Ordering::Acquire) {
                eprintln!("AppKit run did not return after its delayed exit request");
                std::process::exit(1);
            }
        });
        irui_backend_os::apple_host::run::<Demo>(
            0,
            "AppKit deadline exit regression",
            Size::new(320.0, 200.0),
        )
        .unwrap();
        returned.store(true, Ordering::Release);
    }
}
