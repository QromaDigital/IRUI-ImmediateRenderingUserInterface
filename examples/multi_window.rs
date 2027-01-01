//! Two-window app with shared signals, independent models and close interception.
use irui::prelude::*;
use irui::window::{CloseDecision, WindowConfig};
use irui::{MultiWindowApp, WindowCommands};

struct Demo;
struct Model {
    local: u32,
    shared: Signal<u32>,
    commands: WindowCommands<Model>,
    title: String,
    can_close: bool,
    close_attempts: u32,
}
impl Program for Demo {
    type Model = Model;
    type Msg = ();
    fn update(model: &mut Model, _: ()) -> Task<()> {
        model.local += 1;
        Task::none()
    }
    fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
        ui.heading(&model.title);
        if ui.button("Increment local") {
            ui.pending.push(());
        }
        ui.label(format!("Local: {}", model.local));
        if ui.button("Increment shared") {
            model.shared.set(model.shared.get() + 1);
        }
        ui.label(format!("Shared: {}", model.shared.get()));
        if ui.button("Open tool") {
            let result = model.commands.open(
                WindowConfig::new("IRUI tool", Size::new(360.0, 420.0)),
                Model {
                    local: 0,
                    shared: model.shared.clone(),
                    commands: model.commands.clone(),
                    title: "IRUI tool".into(),
                    can_close: false,
                    close_attempts: 0,
                },
            );
            if let Err(error) = result {
                eprintln!("open tool: {error}");
            }
        }
        if ui.button("Allow close") {
            model.can_close = true;
        }
        let own = model
            .commands
            .windows()
            .all()
            .iter()
            .find(|window| window.config.title == model.title)
            .map(|window| window.id);
        if let Some(id) = own {
            if ui.button("Close window") {
                if let Err(error) = model.commands.close(id) {
                    eprintln!("close window: {error}");
                }
            }
            if ui.button("Resize window") {
                if let Err(error) = model.commands.resize(id, Size::new(480.0, 480.0)) {
                    eprintln!("resize window: {error}");
                }
            }
        }
        ui.label(format!("Close attempts: {}", model.close_attempts));
        ui.label(format!("Windows: {}", model.commands.windows().len()));
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = MultiWindowApp::<Demo>::new();
    let commands = app.commands();
    commands.open(
        WindowConfig::new("IRUI main", Size::new(400.0, 460.0)),
        Model {
            local: 0,
            shared: Signal::new(0),
            commands: commands.clone(),
            title: "IRUI main".into(),
            can_close: true,
            close_attempts: 0,
        },
    )?;
    let on_close = |_: irui::window::WindowId, app: &mut irui::App<Demo>| {
        app.model.close_attempts += 1;
        if app.model.can_close {
            CloseDecision::Allow
        } else {
            CloseDecision::Prevent
        }
    };
    if std::env::var_os("IRUI_MULTI_GPU").is_some() {
        irui::run_multi_window_gpu(app, on_close, irui::gpu::FallbackPolicy::AutoFallbackToCpu)
    } else {
        app.run(on_close)
    }
}
