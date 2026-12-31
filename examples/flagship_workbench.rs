//! Flagship IRUI workbench example (`D51`): runs headlessly without opening a
//! window, renders dark and light theme snapshots to `target/`, and checks that
//! idle frames are skipped.

use irui::{App, Button, Checkbox, FrameInput, Program, Size, Style, Task, Theme, ThemeMode, Ui};

struct TaskItem {
    title: &'static str,
    done: bool,
    progress: f64,
}

struct Workbench {
    tab: usize,
    dark: bool,
    search: String,
    tasks: Vec<TaskItem>,
}

impl Default for Workbench {
    fn default() -> Self {
        Self {
            tab: 0,
            dark: true,
            search: String::new(),
            tasks: vec![
                TaskItem {
                    title: "Verify zero-frame idle sleep",
                    done: true,
                    progress: 1.0,
                },
                TaskItem {
                    title: "Audit GPU damage scissor rects",
                    done: false,
                    progress: 0.75,
                },
                TaskItem {
                    title: "Package release feed & deltas",
                    done: false,
                    progress: 0.4,
                },
            ],
        }
    }
}

struct FlagshipApp;

impl Program for FlagshipApp {
    type Model = Workbench;
    type Msg = ();

    fn update(_: &mut Workbench, _: ()) -> Task<Self::Msg> {
        Task::none()
    }

    fn view(m: &mut Workbench, ui: &mut Ui<'_, ()>) {
        let done = m.tasks.iter().filter(|t| t.done).count();
        let total = m.tasks.len().max(1);

        ui.column(Style::default().padding_all(16.0).gap(12.0), |ui| {
            // Header bar
            ui.row(Style::default().gap(10.0), |ui| {
                ui.label("IRUI Workbench");
                ui.spacer(Style::default().grow(1.0));
                ui.label_fmt(format_args!("{done}/{total} done"));
                if ui
                    .add(Button::new(if m.dark { "Light" } else { "Dark" }).focusable(true))
                    .clicked()
                {
                    m.dark = !m.dark;
                }
            });

            // Tabs
            ui.tabs(&mut m.tab, &["Overview", "Tasks", "Settings"]);

            match m.tab {
                0 => {
                    ui.label("Dashboard Summary");
                    ui.progress(done as f64 / total as f64, Style::default());
                    ui.row(Style::default().gap(12.0), |ui| {
                        ui.label_fmt(format_args!("Open tasks: {}", total - done));
                        ui.label_fmt(format_args!("Completed: {done}"));
                    });
                }
                1 => {
                    ui.text_input(&mut m.search, "Filter tasks...", Style::default());
                    let query = m.search.to_ascii_lowercase();
                    for task in &mut m.tasks {
                        if !query.is_empty() && !task.title.to_ascii_lowercase().contains(&query) {
                            continue;
                        }
                        ui.row(Style::default().gap(8.0), |ui| {
                            ui.add(Checkbox::new(&mut task.done, task.title));
                            ui.progress(task.progress, Style::default().width(120.0));
                        });
                    }
                }
                _ => {
                    ui.label("Appearance & Preferences");
                    ui.add(Checkbox::new(&mut m.dark, "Dark theme"));
                }
            }
        });
    }
}

fn main() {
    let vp = Size::new(640.0, 360.0);
    let mut app = App::<FlagshipApp>::new(Workbench::default(), vp);
    app.set_theme(Theme::for_mode(ThemeMode::Dark));
    app.frame(&FrameInput::default());
    app.renderer
        .write_ppm("target/flagship_workbench_dark.ppm")
        .expect("write dark PPM");

    // Idle frame must skip work.
    let before = app.stats.skipped_frames;
    app.frame(&FrameInput::default());
    assert!(
        app.stats.skipped_frames > before,
        "expected idle frame to be skipped"
    );

    // Switch to light theme and render again.
    app.model.dark = false;
    app.model.tab = 1;
    app.set_theme(Theme::for_mode(ThemeMode::Light));
    app.frame(&FrameInput::default());
    app.renderer
        .write_ppm("target/flagship_workbench_light.ppm")
        .expect("write light PPM");

    println!(
        "flagship_workbench: rendered dark/light PPMs (frames={}, skipped={})",
        app.stats.frames, app.stats.skipped_frames
    );
}
