#![cfg(all(windows, feature = "windows"))]
use irui_backend_os::windows_host::Win32App;
use irui_core::{
    core::{Size, Style},
    tree::Kind,
};
use irui_frontends::{
    effect::Task,
    ui::{Program, Ui},
};
use windows::{
    core::PCWSTR,
    Win32::UI::WindowsAndMessaging::{GetWindowTextW, SetWindowTextW},
};

struct Password;
impl Program for Password {
    type Model = String;
    type Msg = ();
    fn update(_: &mut String, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut String, ui: &mut Ui<'_, ()>) {
        ui.password_input(model, "Password", Style::default());
    }
}
#[test]
fn native_password_preserves_raw_value_during_edits() {
    let mut app = Win32App::<Password>::new(
        "fixture".into(),
        "IRUI audit fixture",
        Size::new(320.0, 200.0),
    )
    .unwrap();
    let field = app
        .app
        .arena_snapshot()
        .into_iter()
        .find(|n| n.kind == Kind::TextInput)
        .unwrap()
        .id;
    let hwnd = app.host().hwnd_of(field).unwrap();
    let mut buffer = [0u16; 64];
    // SAFETY: the app owns a live EDIT and the buffer has the advertised capacity.
    let length = unsafe { GetWindowTextW(hwnd, &mut buffer) } as usize;
    let native = String::from_utf16(&buffer[..length]).unwrap();
    assert_eq!(native, "fixture");
    let changed: Vec<u16> = format!("{native}x\0").encode_utf16().collect();
    // SAFETY: the live EDIT and NUL-terminated UTF-16 input outlive the call.
    unsafe {
        SetWindowTextW(hwnd, PCWSTR(changed.as_ptr())).unwrap();
    }
    app.pump(false);
    assert_eq!(app.app.model, "fixturex");
    let snapshot = app
        .app
        .arena_snapshot()
        .into_iter()
        .find(|n| n.id == field)
        .unwrap();
    assert_eq!(snapshot.text, "••••••••");
}

struct FocusForm;
impl Program for FocusForm {
    type Model = (String, String);
    type Msg = ();
    fn update(_: &mut Self::Model, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
        ui.text_input(&mut model.0, "First", Style::default());
        ui.text_input(&mut model.1, "Second", Style::default());
    }
}
#[test]
fn win32_native_focus_updates_app_accessibility_focus() {
    let mut app = Win32App::<FocusForm>::new(
        Default::default(),
        "IRUI focus fixture",
        Size::new(320.0, 200.0),
    )
    .unwrap();
    let second = app
        .app
        .arena_snapshot()
        .into_iter()
        .filter(|n| n.kind == Kind::TextInput)
        .nth(1)
        .unwrap()
        .id;
    let hwnd = app.host().hwnd_of(second).unwrap();
    // SAFETY: this thread owns the live native editor.
    unsafe {
        windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd)).unwrap();
    }
    app.pump(false);
    assert_eq!(app.host().focused_node(), Some(second));
    assert_eq!(
        app.app
            .accessibility_tree()
            .into_iter()
            .find(|node| node.focused)
            .map(|node| node.id),
        Some(second)
    );
}
