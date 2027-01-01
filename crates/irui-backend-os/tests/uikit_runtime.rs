#[cfg(any(target_os = "ios", target_os = "tvos"))]
fn main() {
    objc2::rc::autoreleasepool(|_| tests::run());
}
#[cfg(not(any(target_os = "ios", target_os = "tvos")))]
fn main() {}

#[cfg(any(target_os = "ios", target_os = "tvos"))]
mod tests {
    use irui_backend_os::{uikit_host::UIKitHost, NativeHost};
    use irui_core::core::{Rect, Style};
    use irui_core::tree::{Kind, NodeSnapshot};
    use objc2_ui_kit::{UIButton, UIControlEvents, UILabel, UISlider};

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

    pub fn run() {
        let mut h = UIKitHost::new("IRUI projector test", 320, 200);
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
            .downcast::<objc2_ui_kit::UIImageView>()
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
        // SAFETY: CanvasView implements UIAccessibility's increment selector.
        unsafe {
            let _: () = objc2::msg_send![&*canvas, accessibilityIncrement];
        }
        assert_eq!(h.next_slider_value(), Some((99, 0.75)));
        assert!(canvas.isUserInteractionEnabled());
        let mut lbl = snap(
            2,
            Some(1),
            Kind::Label,
            "hello",
            Rect::new(8.0, 8.0, 100.0, 20.0),
        );
        h.upsert(&lbl);
        assert!(h.set_text_input_value(1, "nope").is_err());
        let v = h.view_of(2).unwrap().clone().downcast::<UILabel>().unwrap();
        assert_eq!(v.text().unwrap().to_string(), "hello");
        lbl.text = "bye".into();
        lbl.rect.w = 120.0;
        h.upsert(&lbl);
        assert_eq!(v.text().unwrap().to_string(), "bye");
        h.remove(2);
        assert!(h.view_of(2).is_none());

        let mut ah = UIKitHost::new("Actions", 320, 200);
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
            .downcast::<UIButton>()
            .unwrap();
        btn.sendActionsForControlEvents(UIControlEvents::TouchUpInside);
        assert_eq!(
            (ah.next_button_click(), ah.next_button_click()),
            (Some(1), None)
        );
        let s = ah
            .view_of(2)
            .unwrap()
            .clone()
            .downcast::<UISlider>()
            .unwrap();
        s.setValue(80.0);
        s.sendActionsForControlEvents(UIControlEvents::ValueChanged);
        assert_eq!(
            (ah.next_slider_value(), ah.next_slider_value()),
            (Some((2, 0.8)), None)
        );
    }
}
