//! Length-framed bridge for serve.py: command u8, session u64 LE, payload
//! length u32 LE and payload. Replies are u32 length + binary payload.
use irui_core::core::{Size, Style};
use irui_frontends::{
    effect::Task,
    ui::{CheckState, Program, Ui},
    web::WebApp,
    widget::Button,
};
use std::io::{self, Read, Write};

#[derive(Default)]
struct Model {
    count: i64,
    note: String,
    enabled: bool,
    level: f64,
    password: String,
    mixed: CheckState,
    number: f64,
}
struct Counter;
impl Program for Counter {
    type Model = Model;
    type Msg = i64;
    fn update(model: &mut Model, delta: i64) -> Task<i64> {
        model.count = model.count.saturating_add(delta);
        Task::none()
    }
    fn view(model: &mut Model, ui: &mut Ui<'_, i64>) {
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
                        .on_press(-1),
                );
                ui.add(
                    Button::new("Increase")
                        .style(Style::default().height(44.0).font_size(16.0))
                        .focusable(true)
                        .on_press(1),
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
            ui.add(Button::new("Disabled action").enabled(false).on_press(1000));
            ui.menu_button("Actions", |ui| {
                ui.menu_item("Example action");
            });
        });
    }
}

fn main() -> io::Result<()> {
    let mut app = WebApp::<Counter>::new(
        Model {
            password: "preset-password".into(),
            mixed: CheckState::Indeterminate,
            number: 45.0,
            ..Model::default()
        },
        Size::new(480.0, 640.0),
        16,
    );
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut header = [0; 13];
        match input.read_exact(&mut header) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            result => result?,
        }
        let id = u64::from_le_bytes(header[1..9].try_into().unwrap()).to_string();
        let length = u32::from_le_bytes(header[9..13].try_into().unwrap()) as usize;
        if length > 1024 * 1024 {
            return Err(io::Error::other("bridge message exceeds 1 MiB"));
        }
        let mut bytes = vec![0; length];
        input.read_exact(&mut bytes)?;
        let response = match header[0] {
            0 => app
                .connect(&id, "")
                .and_then(|()| app.take_pending(&id, "")),
            1 => app
                .handle(&id, "", &bytes)
                .and_then(|()| app.take_pending(&id, "")),
            2 => app.take_pending(&id, ""),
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
