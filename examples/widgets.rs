//! Widget gallery: every built-in widget, live, in the light or dark theme,
//! next to a table of how finished each one is.
//!
//! `cargo run --example widgets` opens a window. With
//! `--no-default-features` it writes `target/widgets-dark.ppm` and
//! `target/widgets-light.ppm` instead.
use irui::*;

const SIZE: Size = Size {
    w: 1040.0,
    h: 880.0,
};

/// How finished a widget is. Kept in step with docs/WIDGETS.md.
const STATUS: &[(&str, &str, &str)] = &[
    ("Button, checkbox", "Stable", "Focus, disabled"),
    ("Text input", "Stable", "IME preview"),
    ("Password field", "New", "Masked, optional reveal"),
    ("Form field", "New", "Label, help, error, required"),
    ("Number, drag value", "New", "Stepper + scrub, snapped"),
    ("Slider, progress", "Stable", "Signal-bound, keyboard"),
    (
        "Spinner, busy bar",
        "New",
        "Indeterminate, caller-driven phase",
    ),
    ("Virtual list", "Stable", "100k+ keyed rows"),
    ("Window panel", "Stable", "Titled surface"),
    ("Tooltip", "New", "On hover"),
    ("Combo box", "New", "Floating list"),
    ("Menu button", "New", "Floating menu"),
    ("Tabs", "New", "Segmented bar"),
    ("Radio button", "New", "radio_value"),
    ("Toggle switch", "New", "Mouse + keyboard"),
    ("Separator", "New", "Row or column"),
    ("Collapsing", "New", "Remembers state"),
    ("Modal dialog", "New", "Blocks behind"),
    ("Drag and drop", "New", "Ghost + targets"),
    ("Tree view", "New", "kit::tree_view"),
    ("Table sorting", "New", "Virtualized rows"),
    ("Date picker", "Planned", ""),
    ("Color picker", "Planned", ""),
    ("Toasts", "New", "kit::Toasts"),
];

struct Gallery {
    light: bool,
    name: String,
    password: String,
    show_password: bool,
    amount: f64,
    agree: bool,
    size: u8,
    wifi: bool,
    volume: f64,
    tab: usize,
    fruit: usize,
    last_action: &'static str,
    confirm: bool,
    todo: Vec<&'static str>,
    done: Vec<&'static str>,
}

impl Default for Gallery {
    fn default() -> Self {
        Self {
            light: false,
            name: String::new(),
            password: String::new(),
            show_password: false,
            amount: 1.0,
            agree: true,
            size: 1,
            wifi: true,
            volume: 0.6,
            tab: 0,
            fruit: 0,
            last_action: "none yet",
            confirm: false,
            todo: vec!["Write docs", "Fix bug"],
            done: vec!["Ship theme"],
        }
    }
}

struct Demo;

fn card(ui: &mut Ui<'_, ()>, title: &str, f: impl FnOnce(&mut Ui<'_, ()>)) {
    let t = *ui.theme();
    let s = Style::default()
        .bg(t.surface)
        .border(t.border)
        .radius(t.radius_lg)
        .shadow(Shadow::soft())
        .padding_all(t.space_lg - 4.0)
        .gap(t.space_md);
    ui.column(s, |ui| {
        ui.label_styled(title, Style::default().font_size(t.font_size_lg));
        f(ui);
    });
}

fn pill(ui: &mut Ui<'_, ()>, status: &str) {
    let t = *ui.theme();
    let color = match status {
        "Stable" => t.success,
        "New" => t.accent,
        _ => t.text_muted,
    };
    let box_style = Style::default()
        .bg(color.with_alpha(28))
        .border(color)
        .radius(9.0)
        .padding(Edges::symmetric(8.0, 2.0));
    ui.row(Style::default().width(82.0), |ui| {
        ui.row(box_style, |ui| {
            ui.label_styled(status, Style::default().fg(color).font_size(t.font_size_sm));
        });
    });
}

fn bucket(ui: &mut Ui<'_, ()>, title: &str, items: &[&'static str], base: u64) -> Option<u64> {
    let t = *ui.theme();
    let s = Style::default()
        .grow(1.0)
        .gap(t.space_sm)
        .padding_all(t.space_md)
        .radius(t.radius_md)
        .border(t.border);
    ui.drop_target(s, |ui| {
        ui.label_styled(title, Style::default().fg(t.text_muted));
        for (i, item) in items.iter().enumerate() {
            let key = base + i as u64;
            ui.key(key);
            let card = Style::default()
                .bg(t.surface_raised)
                .border(t.border)
                .radius(t.radius_sm)
                .padding(Edges::symmetric(8.0, 5.0));
            ui.drag_source(key, card, |ui| ui.label(item));
        }
    })
}

impl Program for Demo {
    type Model = Gallery;
    type Msg = ();
    fn update(_: &mut Gallery, _: ()) -> irui::Task<()> {
        irui::Task::none()
    }
    fn view(m: &mut Gallery, ui: &mut Ui<'_, ()>) {
        ui.set_theme(if m.light {
            Theme::light()
        } else {
            Theme::dark()
        });
        let t = *ui.theme();
        ui.root_style(Style::default().padding_all(t.space_lg).gap(t.space_lg));
        ui.row(
            Style::default().align(Align::Center).gap(t.space_lg),
            |ui| {
                ui.label_styled("IRUI widgets", Style::default().font_size(22.0).grow(1.0));
                ui.toggle(&mut m.light, "Light theme");
                ui.tooltip("Switch between Theme::dark() and Theme::light()");
            },
        );
        ui.row(Style::default().gap(t.space_lg).grow(1.0), |ui| {
            ui.column(Style::default().gap(t.space_lg).grow(1.0), |ui| {
                card(ui, "Inputs", |ui| {
                    ui.form_field(
                        "Name",
                        Some("Shown in the greeting"),
                        required_error(&m.name),
                        true,
                        |ui| {
                            ui.text_input(&mut m.name, "Your name", Style::default());
                        },
                    );
                    ui.password_input_shown(
                        &mut m.password,
                        "Password",
                        Style::default(),
                        m.show_password,
                        true,
                    );
                    ui.checkbox(&mut m.show_password, "Show password");
                    ui.checkbox(&mut m.agree, "I agree to the terms");
                    ui.row(Style::default().gap(t.space_lg), |ui| {
                        ui.radio_value(&mut m.size, 0, "Small");
                        ui.radio_value(&mut m.size, 1, "Medium");
                        ui.radio_value(&mut m.size, 2, "Large");
                    });
                    ui.toggle(&mut m.wifi, "Wi-Fi");
                    let (_, v) = ui.slider(m.volume, Style::default().width(240.0));
                    m.volume = v;
                    ui.progress(m.volume, Style::default().width(240.0));
                    ui.row(
                        Style::default().gap(t.space_md).align(Align::Center),
                        |ui| {
                            ui.spinner(0.25, Style::default());
                            ui.progress_indeterminate(
                                0.5,
                                Style::default().width(160.0),
                            );
                            ui.label("Working");
                        },
                    );
                    ui.row(
                        Style::default().gap(t.space_md).align(Align::Center),
                        |ui| {
                            ui.label("Amount");
                            ui.number_input(
                                &mut m.amount,
                                0.0,
                                100.0,
                                0.5,
                                "kg",
                                Style::default(),
                            );
                        },
                    );
                    ui.row(Style::default().gap(t.space_md), |ui| {
                        ui.button("Primary");
                        ui.tooltip("Buttons take the theme's accent color");
                        ui.add(Button::new("Disabled").enabled(false).focusable(true));
                        let danger = Style::default().bg(t.danger);
                        ui.add(Button::new("Delete").style(danger));
                    });
                });
                card(ui, "Choosers and menus", |ui| {
                    ui.tabs(&mut m.tab, &["Overview", "Details", "History"]);
                    ui.row(Style::default().gap(t.space_md).align(Align::Center), |ui| {
                        ui.label("Fruit");
                        ui.column(Style::default().width(160.0), |ui| {
                            ui.combo_box(&mut m.fruit, &["Apple", "Banana", "Cherry"]);
                        });
                        ui.separator();
                        ui.menu_button("Edit", |ui| {
                            for item in ["Cut", "Copy", "Paste"] {
                                if ui.menu_item(item) {
                                    m.last_action = item;
                                }
                            }
                        });
                        if ui.button("Delete all...") {
                            m.confirm = true;
                        }
                    });
                    ui.label_fmt_styled(
                        format_args!("Last menu action: {}", m.last_action),
                        Style::default().fg(t.text_muted),
                    );
                });
                card(ui, "Drag and drop", |ui| {
                    ui.row(Style::default().gap(t.space_md), |ui| {
                        let from_todo = bucket(ui, "To do", &m.todo, 100);
                        let from_done = bucket(ui, "Done", &m.done, 200);
                        if let Some(k) = from_done.filter(|&k| (100..200).contains(&k)) {
                            let item = m.todo.remove((k - 100) as usize);
                            m.done.push(item);
                        }
                        if let Some(k) = from_todo.filter(|&k| k >= 200) {
                            let item = m.done.remove((k - 200) as usize);
                            m.todo.push(item);
                        }
                    });
                });
            });
            ui.column(Style::default().gap(t.space_lg).width(430.0), |ui| {
                card(ui, "Status", |ui| {
                    for (name, status, note) in STATUS {
                        ui.row(Style::default().gap(t.space_md).align(Align::Center), |ui| {
                            pill(ui, status);
                            ui.label_styled(name, Style::default().width(150.0));
                            ui.label_styled(
                                note,
                                Style::default().fg(t.text_muted).font_size(t.font_size_sm),
                            );
                        });
                    }
                });
                ui.collapsing("About themes", false, |ui| {
                    ui.label_styled(
                        "Widgets read design tokens from Theme. Styles you set yourself always win.",
                        Style::default().fg(t.text_muted),
                    );
                });
            });
        });
        if m.confirm {
            ui.modal("Delete everything?", |ui| {
                ui.label("This cannot be undone.");
                ui.row(
                    Style::default().gap(t.space_md).justify(Justify::End),
                    |ui| {
                        if ui
                            .add(
                                Button::new("Cancel")
                                    .style(Style::default().bg(t.surface_raised).fg(t.text)),
                            )
                            .clicked()
                        {
                            m.confirm = false;
                        }
                        if ui
                            .add(Button::new("Delete").style(Style::default().bg(t.danger)))
                            .clicked()
                        {
                            m.todo.clear();
                            m.done.clear();
                            m.confirm = false;
                        }
                    },
                );
            });
        }
    }
}

fn screenshots() -> std::io::Result<()> {
    std::fs::create_dir_all("target")?;
    #[cfg(feature = "shaped-text")]
    let text_sys = std::rc::Rc::new(CosmicTextSystem::new());
    for light in [false, true] {
        let mut app = App::<Demo>::new(
            Gallery {
                light,
                ..Gallery::default()
            },
            SIZE,
        );
        #[cfg(feature = "shaped-text")]
        app.set_text_system(text_sys.clone());
        app.set_scale_factor(2.0);
        app.frame(&FrameInput::default());
        app.frame(&FrameInput::default());
        let path = format!(
            "target/widgets-{}.ppm",
            if light { "light" } else { "dark" }
        );
        app.write_ppm(&path)?;
        println!("Wrote {path}");
    }
    Ok(())
}

#[cfg(feature = "window")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().skip(1).any(|a| a == "--screenshots") {
        screenshots()?;
        return Ok(());
    }
    run_windowed::<Demo>(Gallery::default(), "IRUI widgets", SIZE)?;
    Ok(())
}

#[cfg(not(feature = "window"))]
fn main() -> std::io::Result<()> {
    screenshots()?;
    println!("Add --features window to interact.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_widget_renders_in_both_themes() {
        for light in [false, true] {
            let mut g = TestHarness::<Demo>::new(
                Gallery {
                    light,
                    ..Gallery::default()
                },
                SIZE,
            );
            g.frame(&FrameInput::default());
            let texts = g.texts();
            for needle in [
                "Inputs", "Overview", "Apple", "Edit", "To do", "Status", "Wi-Fi",
            ] {
                assert!(texts.iter().any(|t| t == needle), "{needle} missing");
            }
            assert_eq!(g.app.theme().is_dark(), !light);
        }
    }

    #[test]
    fn theme_toggle_and_modal() {
        let mut g = TestHarness::<Demo>::new(Gallery::default(), SIZE);
        assert!(g.click_text("Light theme"));
        assert!(g.app.model.light && !g.app.theme().is_dark());
        assert!(g.click_text("Delete all..."));
        assert!(g.texts().iter().any(|t| t == "This cannot be undone."));
        assert!(g.click_text("Cancel"));
        assert!(!g.app.model.confirm && !g.app.model.todo.is_empty());
    }
}
