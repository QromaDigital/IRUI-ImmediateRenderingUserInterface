//! Large-tree ceiling measurement (10,000 flat labels). Run: cargo run --release --example bench_large
use irui::*;
mod bench_support;
use bench_support::{configure_text, measure};

struct LargeApp;
impl Program for LargeApp {
    type Model = Signal<u64>;
    type Msg = ();
    fn update(_: &mut Signal<u64>, _: ()) -> Task<Self::Msg> {
        Task::none()
    }
    fn view(tick: &mut Signal<u64>, ui: &mut Ui<'_, ()>) {
        let t = tick.get();
        ui.column(Style::default().grow(1.0), |ui| {
            ui.label(format!("tick {t}"));
            for i in 0..10_000 {
                ui.label(format!("row {i}"));
            }
        });
    }
}

struct FrameUpdates {
    labels: Vec<Signal<String>>,
    padding: f32,
}

impl ImmediateApp for FrameUpdates {
    fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
        ui.column(Style::default().padding_all(self.padding), |ui| {
            if self.labels.is_empty() {
                for key in 1..=2_000 {
                    ui.motion(key, Spring::critically_damped(0.0, 0.0, 16.0));
                    ui.label("moving");
                }
            } else {
                for label in &self.labels {
                    ui.label_signal(label);
                }
            }
        });
    }
}

fn frame_updates() {
    let model = FrameUpdates {
        labels: (0..2_000)
            .map(|row| Signal::new(format!("row {row}")))
            .collect(),
        padding: 0.0,
    };
    let mut app = App::<Immediate<FrameUpdates>>::new(model, Size::new(600.0, 400.0));
    app.set_cpu_render(false);
    configure_text(&mut app);
    let input = FrameInput::default();
    app.frame(&input);
    measure("2,000 bound labels, unchanged", 10, 150, || {
        assert!(app.frame(&input).skipped);
    });
    let mut tick = 0;
    measure("2,000 bound labels, one change", 10, 150, || {
        tick += 1;
        app.model.labels[0].set(format!("tick {tick}"));
        assert!(!app.frame(&input).skipped);
    });
    app.model.labels.clear();
    measure("2,000 moving labels", 10, 100, || {
        app.model.padding = 10.0 - app.model.padding;
        assert!(!app.frame(&input).skipped);
    });
}

fn main() {
    let mut app = App::<LargeApp>::new(Signal::new(0), Size::new(600.0, 4000.0));
    configure_text(&mut app);
    let s = app.frame(&FrameInput::default());
    println!("tree: {} nodes, damage_area={:.0}", s.nodes, s.damage_area);
    measure("idle (skipped view+hash)", 3, 200, || {
        app.frame(&FrameInput::default());
    });
    let mut tick = 0u64;
    measure("tick (full layout+paint)", 3, 50, || {
        tick += 1;
        app.model.set(tick);
        app.frame(&FrameInput::default());
    });
    println!(
        "layout cache hits={} misses={}",
        app.layout_cache().hits,
        app.layout_cache().misses
    );
    frame_updates();
}
