#![cfg(all(windows, feature = "windows"))]
use irui_backend_os::windows_host::Win32App;
use irui_core::{core::*, tree::AccessRole};
use irui_frontends::{effect::Task, ui::*, widget::Button};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{IsWindowEnabled, VK_LEFT, VK_RIGHT},
        WindowsAndMessaging::{
            GetAncestor, GetClassNameW, GetWindowLongPtrW, GetWindowTextW, SendMessageW, GA_ROOT,
            GWL_STYLE, WM_KEYDOWN, WM_KEYUP,
        },
    },
};
struct Controls;
impl Program for Controls {
    type Model = (CheckState, bool, f64, f64);
    type Msg = ();
    fn update(_: &mut Self::Model, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
        ui.tri_checkbox(&mut model.0, "Mixed");
        if ui.add(Button::new("Optional").enabled(model.1)).clicked() {
            model.3 = 200.0;
        }
        ui.drag_value(&mut model.2, 10.0, model.3, 5.0, " units", Style::default());
        ui.collapsing("More", true, |_| {});
    }
}
#[test]
fn native_semantic_controls_preserve_mixed_disabled_and_numeric_domains() {
    let mut app = Win32App::<Controls>::new(
        (CheckState::Indeterminate, false, 55.0, 100.0),
        "Semantic controls",
        Size::new(360.0, 240.0),
    )
    .unwrap();
    let tree = app.app.accessibility_tree();
    let mixed = tree
        .iter()
        .find(|node| node.label == "Mixed" && node.role == AccessRole::CheckBox)
        .unwrap();
    let checkbox = app.host().hwnd_of(mixed.id).unwrap();
    let optional = tree.iter().find(|node| node.label == "Optional").unwrap();
    let disabled = app.host().hwnd_of(optional.id).unwrap();
    let slider = tree
        .iter()
        .find(|node| {
            node.value_range
                .is_some_and(|(min, max, _)| min == 10.0 && max == 100.0)
        })
        .unwrap();
    let numeric = app.host().hwnd_of(slider.id).unwrap();
    let readout_id = app
        .app
        .arena_snapshot()
        .iter()
        .find(|node| node.parent == Some(slider.id) && node.text.ends_with(" units"))
        .unwrap()
        .id;
    let readout = app.host().hwnd_of(readout_id).unwrap();
    let header = tree
        .iter()
        .find(|node| node.label == "More (expanded)")
        .unwrap();
    let header = app.host().hwnd_of(header.id).unwrap();
    let caption = |hwnd| {
        let mut text = [0u16; 64];
        // SAFETY: each tested HWND belongs to the live native app and text is writable.
        let count = unsafe { GetWindowTextW(hwnd, &mut text) } as usize;
        String::from_utf16_lossy(&text[..count])
    };
    assert_eq!(caption(header), "More (expanded)");
    assert_eq!(caption(readout), "55 units");

    // SAFETY: the live app owns these controls on this test's UI thread.
    unsafe {
        assert!(!IsWindowEnabled(disabled).as_bool());
        assert_eq!(SendMessageW(checkbox, 0x00F0, None, None).0, 2);
        let mut name = [0u16; 32];
        let count = GetClassNameW(checkbox, &mut name) as usize;
        assert_eq!(String::from_utf16_lossy(&name[..count]), "Button");
        SendMessageW(checkbox, 0x00F5, None, None);
    }
    app.pump(false);
    assert_eq!(app.app.model.0, CheckState::Checked);
    // SAFETY: integer-only trackbar messages sent to controls owned by the app.
    unsafe {
        SendMessageW(numeric, 0x0405, Some(WPARAM(1)), Some(LPARAM(18)));
        let root = GetAncestor(numeric, GA_ROOT);
        SendMessageW(
            root,
            0x0114,
            Some(WPARAM(0)),
            Some(LPARAM(numeric.0 as isize)),
        );
    }
    app.pump(false);
    assert_eq!(app.app.model.2, 100.0);
    assert_eq!(caption(readout), "100 units");
    app.app.model.1 = true;
    app.app.wake_in(std::time::Duration::ZERO);
    app.pump(false);
    // SAFETY: this button remains installed with its stable application identity.
    assert!(unsafe { IsWindowEnabled(disabled) }.as_bool());
    // SAFETY: queue a click and a trackbar event from the still-installed 10..100 track.
    unsafe {
        SendMessageW(disabled, 0x00F5, None, None);
        SendMessageW(numeric, 0x0405, Some(WPARAM(1)), Some(LPARAM(9)));
        SendMessageW(
            GetAncestor(numeric, GA_ROOT),
            0x0114,
            Some(WPARAM(0)),
            Some(LPARAM(numeric.0 as isize)),
        );
    }
    app.pump(false);
    assert_eq!(app.app.model.3, 200.0);
    assert_eq!(app.app.model.2, 55.0);
}

#[test]
fn native_radios_announce_the_role_and_follow_model_selection() {
    struct Choices;
    impl Program for Choices {
        type Model = bool;
        type Msg = bool;
        fn update(selected: &mut bool, choice: bool) -> Task<bool> {
            *selected = choice;
            Task::none()
        }
        fn view(selected: &mut bool, ui: &mut Ui<'_, bool>) {
            if ui.radio("First", !*selected) {
                ui.pending.push(false);
            }
            if ui.radio("Second", *selected) {
                ui.pending.push(true);
            }
        }
    }

    let mut app =
        Win32App::<Choices>::new(false, "Radio choices", Size::new(240.0, 160.0)).unwrap();
    let tree = app.app.accessibility_tree();
    let [first, second] = ["First", "Second"].map(|label| {
        let node = tree
            .iter()
            .find(|node| node.label == label && node.role == AccessRole::RadioButton)
            .unwrap();
        app.host().hwnd_of(node.id).unwrap()
    });
    // SAFETY: the HWNDs are live on this test thread and the messages have no pointers.
    unsafe {
        assert_eq!(GetWindowLongPtrW(second, GWL_STYLE) & 0xF, 4);
        assert_eq!(SendMessageW(first, 0x00F0, None, None).0, 1);
        SendMessageW(second, 0x00F5, None, None);
    }
    app.pump(false);
    assert!(app.app.model);
    // The runner settles message-driven changes on the next loop turn.
    assert!(app.pump(false));
    // SAFETY: both controls remain live across the model-driven update.
    unsafe {
        assert_eq!(SendMessageW(first, 0x00F0, None, None).0, 0);
        assert_eq!(SendMessageW(second, 0x00F0, None, None).0, 1);
    }
}

#[test]
fn registered_images_paint_pixels_on_native_hosts() {
    struct Picture;
    impl Program for Picture {
        type Model = ();
        type Msg = ();
        fn update(_: &mut (), _: ()) -> Task<()> {
            Task::none()
        }
        fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
            ui.image("logo", Style::default().size(16.0, 16.0));
        }
    }
    let mut native = Win32App::<Picture>::new((), "Native image", Size::new(80.0, 80.0)).unwrap();
    native.app.register_image(
        "logo",
        irui_core::render::ImageData::new(1, 1, vec![20, 180, 40, 255]).unwrap(),
    );
    native.app.wake_in(std::time::Duration::ZERO);
    native.pump(false);
    let id = native
        .app
        .arena_snapshot()
        .iter()
        .find(|node| node.kind == irui_core::tree::Kind::Image)
        .unwrap()
        .id;
    let hwnd = native.host().hwnd_of(id).unwrap();
    // SAFETY: the host owns the live HWND and the DC is released on this thread.
    unsafe {
        SendMessageW(hwnd, 0x000F, None, None);
        let dc = windows::Win32::Graphics::Gdi::GetDC(Some(hwnd));
        let pixel = windows::Win32::Graphics::Gdi::GetPixel(dc, 4, 4).0;
        windows::Win32::Graphics::Gdi::ReleaseDC(Some(hwnd), dc);
        assert_eq!(pixel, 20 | (180 << 8) | (40 << 16));
    }
}

#[test]
fn win32_trackbar_can_reach_fine_steps_in_a_wide_range() {
    struct Fine;
    impl Program for Fine {
        type Model = f64;
        type Msg = ();
        fn update(_: &mut f64, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(value: &mut f64, ui: &mut Ui<'_, ()>) {
            ui.drag_value(value, 0.0, 1000.0, 0.125, "", Style::default());
        }
    }
    let mut app = Win32App::<Fine>::new(500.0, "Fine adjustment", Size::new(240.0, 100.0)).unwrap();
    let id = app
        .app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.role == AccessRole::Slider)
        .unwrap()
        .id;
    let slider = app.host().hwnd_of(id).unwrap();
    // SAFETY: the test owns the live Win32 trackbar and sends integer-only messages.
    unsafe {
        assert_eq!(SendMessageW(slider, 0x0402, None, None).0, 8000);
        SendMessageW(slider, 0x0405, Some(WPARAM(1)), Some(LPARAM(4001)));
        SendMessageW(
            GetAncestor(slider, GA_ROOT),
            0x0114,
            Some(WPARAM(0)),
            Some(LPARAM(slider.0 as isize)),
        );
    }
    assert!(app.pump(false));
    assert_eq!(app.app.model, 500.125);
}

#[test]
fn win32_trackbar_arrows_advance_one_numeric_step() {
    struct Stepped;
    impl Program for Stepped {
        type Model = (f64, f64, f64, f64);
        type Msg = ();
        fn update(_: &mut Self::Model, _: ()) -> Task<()> {
            Task::none()
        }
        fn view((value, min, max, step): &mut Self::Model, ui: &mut Ui<'_, ()>) {
            ui.drag_value(value, *min, *max, *step, "", Style::default());
        }
    }
    for (start, min, max, step, position, next, delta) in [
        (8.0, 0.0, 64.0, 1.0, 8, 9.0, 1),
        (
            1_073_741_824.0,
            0.0,
            2_147_483_648.0,
            1.0,
            536_870_912,
            1_073_741_822.0,
            -1,
        ),
        (1.0, 0.0, 70.0, 1.0, 1, 2.0, 1),
        (50.49, 0.0, 100.0, 0.99, 51, 51.48, 1),
        (99.99, 0.0, 100.0, 0.99, 101, 100.0, 1),
        (-0.731, -0.93, -0.73, 0.001, 199, -0.73, 1),
        (-13.61, -13.71, -13.61, 0.01, 10, -13.62, -1),
        (1e15, 1e15, 1e15 + 10.0, 0.01, 0, 1e15 + 0.125, 1),
        (1e15 + 10.0, 1e15, 1e15 + 10.0, 0.01, 80, 1e15 + 9.875, -1),
    ] {
        let mut app =
            Win32App::<Stepped>::new((start, min, max, step), "Stepped", Size::new(240.0, 100.0))
                .unwrap();
        let id = app
            .app
            .accessibility_tree()
            .into_iter()
            .find(|node| node.role == AccessRole::Slider)
            .unwrap()
            .id;
        let slider = app.host().hwnd_of(id).unwrap();
        let send_key = |key| {
            // SAFETY: the app owns the live trackbar; key messages carry only integers.
            unsafe {
                SendMessageW(slider, WM_KEYDOWN, Some(WPARAM(key)), None);
                SendMessageW(slider, WM_KEYUP, Some(WPARAM(key)), None);
            }
        };
        // SAFETY: the app owns the live trackbar throughout the test.
        let thumb = || unsafe { SendMessageW(slider, 0x0400, None, None).0 };
        assert_eq!(thumb(), position);
        let (first, back) = if delta > 0 {
            (VK_RIGHT, VK_LEFT)
        } else {
            (VK_LEFT, VK_RIGHT)
        };
        send_key(usize::from(first.0));
        assert!(app.pump(false));
        assert!(
            (app.app.model.0 - next).abs() < 1e-12,
            "{:?}",
            app.app.model
        );
        assert_eq!(thumb(), position + delta);
        send_key(usize::from(back.0));
        assert!(app.pump(false));
        assert!(
            (app.app.model.0 - start).abs() < 1e-12,
            "{:?}",
            app.app.model
        );
        assert_eq!(thumb(), position);
    }
}
