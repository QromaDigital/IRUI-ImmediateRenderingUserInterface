//! Length-framed bridge for serve.py: command u8, session u64 LE, payload
//! length u32 LE and payload. Replies are u32 length + binary payload.
use irui_core::core::{KeyModifiers, Size, Style};
use irui_frontends::{
    effect::Task,
    ui::{CheckState, Program, ScrollAreaState, Ui},
    web::WebApp,
    widget::Button,
};
use std::io::{self, Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};

enum Event {
    Command(u8, u64, Vec<u8>),
    Wake,
    Closed(io::Result<()>),
}

fn read_commands(sender: &SyncSender<Event>) -> io::Result<()> {
    let mut input = io::stdin().lock();
    loop {
        let mut header = [0; 13];
        if input.read(&mut header[..1])? == 0 {
            return Ok(());
        }
        input.read_exact(&mut header[1..])?;
        let session = u64::from_le_bytes(header[1..9].try_into().unwrap());
        let length = u32::from_le_bytes(header[9..13].try_into().unwrap()) as usize;
        if length > 1024 * 1024 {
            return Err(io::Error::other("bridge message exceeds 1 MiB"));
        }
        let mut bytes = vec![0; length];
        input.read_exact(&mut bytes)?;
        if sender
            .send(Event::Command(header[0], session, bytes))
            .is_err()
        {
            return Ok(());
        }
    }
}

#[derive(Default)]
struct Model {
    count: i64,
    shortcuts: u32,
    scroll: ScrollAreaState,
    note: String,
    details: String,
    enabled: bool,
    level: f64,
    password: String,
    mixed: CheckState,
    alternate: bool,
    number: f64,
    knob: Option<irui_core::creative_models::KnobState>,
    code: Option<irui_frontends::qr::QrCode>,
}
struct Counter;
#[derive(Clone, Copy)]
enum Message {
    Change(i64),
    Later,
}
impl Program for Counter {
    type Model = Model;
    type Msg = Message;
    fn update(model: &mut Model, message: Message) -> Task<Message> {
        match message {
            Message::Change(delta) => {
                model.count = model.count.saturating_add(delta);
                Task::none()
            }
            Message::Later => {
                Task::after(std::time::Duration::from_millis(150), Message::Change(1))
            }
        }
    }
    fn view(model: &mut Model, ui: &mut Ui<'_, Message>) {
        if ui.shortcut(KeyModifiers::CTRL, 's') || ui.shortcut(KeyModifiers::META, 's') {
            model.shortcuts = model.shortcuts.saturating_add(1);
        }
        ui.column(Style::default().padding_all(12.0).gap(8.0), |ui| {
            ui.label_styled(
                format!("Count: {}", model.count),
                Style::default().bold().underline(),
            );
            ui.row(Style::default().gap(8.0), |ui| {
                ui.add(
                    Button::new("Decrease")
                        .style(Style::default().height(44.0).font_size(16.0))
                        .focusable(true)
                        .on_press(Message::Change(-1)),
                );
                ui.add(
                    Button::new("Increase")
                        .style(Style::default().height(44.0).font_size(16.0))
                        .focusable(true)
                        .on_press(Message::Change(1)),
                );
            });
            ui.text_input(
                &mut model.note,
                "Note",
                Style::default().width(220.0).height(44.0).font_size(16.0),
            );
            ui.checkbox_styled(
                &mut model.enabled,
                "Enabled",
                Style::default().height(44.0).font_size(16.0),
            );
            let (_, level) = ui.slider(
                model.level,
                Style::default().width(220.0).height(44.0).font_size(16.0),
            );
            model.level = level;
            ui.label(format!(
                "Note: {} | enabled: {} | level: {:.2}",
                model.note, model.enabled, model.level
            ));
            ui.tri_checkbox(&mut model.mixed, "Mixed checkbox");
            ui.row(Style::default().gap(8.0), |ui| {
                ui.radio_group("Mode", Style::default().row().gap(8.0), |ui| {
                    ui.radio_value(&mut model.alternate, false, "Primary");
                    ui.radio_value(&mut model.alternate, true, "Alternate");
                });
                ui.radio_group("Preview", Style::default().row(), |ui| {
                    ui.radio("Preview enabled", true);
                });
            });
            ui.drag_value(
                &mut model.number,
                10.0,
                100.0,
                5.0,
                "",
                Style::default().height(44.0),
            );
            ui.password_input(
                &mut model.password,
                "Password",
                Style::default().height(44.0),
            );
            ui.label(format!(
                "Password length: {}",
                model.password.chars().count()
            ));
            ui.add(
                Button::new("Disabled action")
                    .enabled(false)
                    .on_press(Message::Change(1000)),
            );
            ui.add(Button::new("Increase later").on_press(Message::Later));
            ui.row(Style::default().gap(12.0), |ui| {
                let knob = model.knob.get_or_insert_with(|| {
                    irui_core::creative_models::KnobState::new(0.0, 1.0, 0.5)
                });
                ui.knob(
                    "Gain",
                    knob,
                    Style::default().opacity(0.75).size(64.0, 64.0),
                );
                ui.image_with_alt(
                    "registered-badge",
                    "Registered badge",
                    Style::default().size(24.0, 24.0),
                );
                if let Some(code) = &model.code {
                    ui.qr_code(code, Style::default().size(116.0, 116.0));
                }
            });
            ui.label(format!(
                "Gain: {:.2}",
                model.knob.as_ref().map_or(0.5, |knob| knob.value)
            ));
            ui.label(format!("Shortcuts: {}", model.shortcuts));
            ui.scroll_area(
                &mut model.scroll,
                Style::default().size(200.0, 48.0),
                |ui| {
                    for row in 1..=10 {
                        ui.label_styled(format!("Wheel row {row}"), Style::default().height(24.0));
                    }
                },
            );
            ui.label(format!("Wheel offset: {:.0}", model.scroll.offset_y));
            ui.menu_button("Actions", |ui| {
                ui.menu_item("Example action");
            });
            ui.text_area(
                &mut model.details,
                "Details",
                Style::default().width(220.0).height(64.0).font_size(16.0),
            );
        });
    }
}

fn pump_and_notify<P: Program>(app: &mut WebApp<P>, output: &mut impl Write) -> io::Result<()> {
    if app.pump() {
        // Reserved length: notify the server to drain all client queues.
        output.write_all(&u32::MAX.to_le_bytes())?;
        output.flush()?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let mut app = WebApp::<Counter>::new(
        Model {
            password: "preset-password".into(),
            mixed: CheckState::Indeterminate,
            number: 45.0,
            code: Some(
                irui_frontends::qr::QrCode::encode_text("https://irui.dev", "IRUI QR code")
                    .map_err(io::Error::other)?,
            ),
            ..Model::default()
        },
        Size::new(480.0, 930.0),
        16,
    );
    app.enable_scene_pointer();
    app.update(|app| {
        app.register_image(
            "registered-badge",
            irui_core::render::ImageData::new(1, 1, vec![20, 180, 40, 255])
                .expect("one RGBA pixel"),
        );
    });
    let (sender, events) = mpsc::sync_channel(64);
    let reader = sender.clone();
    std::thread::spawn(move || {
        let result = read_commands(&reader);
        // A stopped UI loop no longer needs a reader completion message.
        let _ = reader.send(Event::Closed(result));
    });
    app.set_waker(move || match sender.try_send(Event::Wake) {
        Ok(()) | Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
            // Work remains marked ready inside WebApp if the bounded channel
            // is full. A disconnected receiver means the application stopped.
        }
    });
    let mut output = io::stdout().lock();
    loop {
        pump_and_notify(&mut app, &mut output)?;
        let event = match app.wake_deadline() {
            Some(deadline) => match events
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            },
            None => match events.recv() {
                Ok(event) => event,
                Err(_) => return Ok(()),
            },
        };
        let (command, id, bytes) = match event {
            Event::Wake => continue,
            Event::Closed(result) => return result,
            Event::Command(command, id, bytes) => (command, id.to_string(), bytes),
        };
        // Time can advance while waiting for a command. Drains never pump;
        // any work published here must also reach already connected clients.
        if command != 2 {
            pump_and_notify(&mut app, &mut output)?;
        }
        let response = match command {
            0 => app
                .connect(&id, "")
                .and_then(|()| app.drain_pending(&id, "")),
            1 => app
                .handle(&id, "", &bytes)
                .and_then(|()| app.drain_pending(&id, "")),
            2 => app.drain_pending(&id, ""),
            3 => app.disconnect(&id, "").map(|()| None),
            _ => return Err(io::Error::other("unknown bridge command")),
        };
        let response = match response {
            Ok(bytes) => bytes.unwrap_or_default(),
            Err(error) => {
                let mut bytes = b"IRUX".to_vec();
                bytes.extend(error.to_string().bytes());
                bytes
            }
        };
        output.write_all(&(response.len() as u32).to_le_bytes())?;
        output.write_all(&response)?;
        output.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct Timer;
    impl Program for Timer {
        type Model = u8;
        type Msg = bool;
        fn update(model: &mut u8, done: bool) -> Task<bool> {
            if done {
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
            ui.label(format!("Timer: {model}"));
        }
    }

    #[test]
    fn scene_pointer_release_publishes_drop_without_another_input() {
        struct DragDemo;
        impl Program for DragDemo {
            type Model = u64;
            type Msg = ();
            fn update(_: &mut u64, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(dropped: &mut u64, ui: &mut Ui<'_, ()>) {
                ui.label(format!("Dropped: {dropped}"));
                ui.drag_source(7, Style::default().size(100.0, 32.0), |ui| ui.label("Card"));
                if let Some(key) =
                    ui.drop_target(Style::default().size(100.0, 32.0), |ui| ui.label("Bin"))
                {
                    *dropped = key;
                }
            }
        }

        let mut app = WebApp::<DragDemo>::new(0, Size::new(200.0, 160.0), 1);
        app.enable_scene_pointer();
        app.connect("one", "").unwrap();
        app.drain_pending("one", "").unwrap().unwrap();
        let scene = app.app().arena_snapshot();
        let point = |label| {
            let child = scene.iter().find(|node| node.text == label).unwrap();
            let bounds = scene
                .iter()
                .find(|node| Some(node.id) == child.parent)
                .unwrap()
                .rect;
            (bounds.x + bounds.w / 2.0, bounds.y + bounds.h / 2.0)
        };
        let frame = |(x, y): (f32, f32), flags| {
            let mut bytes = b"IRUV\x01".to_vec();
            bytes.extend(x.to_le_bytes());
            bytes.extend(y.to_le_bytes());
            bytes.push(flags);
            bytes
        };
        for (label, flags) in [("Card", 3), ("Bin", 1), ("Bin", 0)] {
            app.handle("one", "", &frame(point(label), flags)).unwrap();
        }
        let patch = app.drain_pending("one", "").unwrap().unwrap();
        assert!(irui_backend_web::Patch::decode(&patch)
            .unwrap()
            .upserts
            .iter()
            .any(|node| node.text == "Dropped: 7"));
    }

    #[test]
    fn scene_pointer_requires_opt_in_and_one_owner() {
        let mut app = WebApp::<Timer>::new(0, Size::new(200.0, 100.0), 2);
        app.connect("first", "").unwrap();
        app.connect("second", "").unwrap();

        let mut frame = *b"IRUV\x01\0\0\0\0\0\0\0\0\x03";
        assert!(app.handle("first", "", &frame).is_err());
        app.enable_scene_pointer();
        app.handle("first", "", &frame).unwrap();
        assert!(app.handle("second", "", &frame).is_err());
        frame[13] = 0;
        assert!(app.handle("second", "", &frame).is_err());
        app.handle("first", "", &frame).unwrap();
        frame[13] = 3;
        app.handle("second", "", &frame).unwrap();
        app.disconnect("second", "").unwrap();
        app.handle("first", "", &frame).unwrap();
    }

    #[test]
    fn newcomer_pump_notifies_publisher_for_idle_peer() {
        let mut app = WebApp::<Timer>::new(0, Size::new(200.0, 100.0), 2);
        app.connect("1", "").unwrap();
        app.drain_pending("1", "").unwrap().unwrap();
        assert!(app.app().wake_deadline().is_some());
        // Cross the 30 ms effect deadline even if an immediate settle is also due.
        std::thread::sleep(Duration::from_millis(100));
        // An idle publisher poll cannot consume the timer.
        assert!(app.drain_pending("1", "").unwrap().is_none());
        let mut notice = Vec::new();
        pump_and_notify(&mut app, &mut notice).unwrap();
        app.connect("2", "").unwrap();
        assert!(app
            .drain_pending("2", "")
            .unwrap()
            .unwrap()
            .starts_with(b"IRUS"));
        assert_eq!(notice, u32::MAX.to_le_bytes());
        let patch = app.drain_pending("1", "").unwrap().unwrap();
        let frame = irui_backend_web::controls::BrowserFrame::decode(&patch).unwrap();
        assert!(frame
            .patch
            .upserts
            .iter()
            .any(|node| node.text == "Timer: 2"));
    }
}
