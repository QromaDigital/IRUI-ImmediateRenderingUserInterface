//! Idle costs nothing: when nothing changed, a frame does no layout, paints
//! no pixels and submits no draw, and the app asks the event loop to sleep.
//!
//! These are the guarantees behind "zero idle cost". `scripts/idle_e2e.py`
//! checks the same thing end to end on a real window.
mod common;
use common::center;
use irui::*;
use std::time::Duration;

/// A GPU device that counts what reaches it.
#[derive(Default)]
struct CountingGpu {
    draws: u64,
    batches: u64,
    items: u64,
}
impl GpuDevice for CountingGpu {
    fn draw(&mut self, batches: &[Batch], items: &[DisplayItem], _: &Interner) {
        self.draws += 1;
        self.batches += batches.len() as u64;
        self.items += items.len() as u64;
    }
}

struct Model {
    count: i32,
    name: String,
    on: bool,
    level: f64,
    status: Signal<String>,
    rows: Vec<String>,
}
#[derive(Clone)]
enum Msg {
    Inc,
}
/// A realistic screen: a form, a signal-bound label and 200 list rows.
struct Screen;
impl Program for Screen {
    type Model = Model;
    type Msg = Msg;
    fn update(m: &mut Model, msg: Msg) -> irui::Task<Msg> {
        match msg {
            Msg::Inc => m.count += 1,
        }
        irui::Task::none()
    }
    fn view(m: &mut Model, ui: &mut Ui<'_, Msg>) {
        ui.row(Style::default().padding_all(12.0).gap(12.0), |ui| {
            ui.column(Style::default().width(300.0).gap(8.0), |ui| {
                ui.label(format!("count: {}", m.count));
                ui.add(Button::new("Add one").on_press(Msg::Inc));
                ui.text_input(&mut m.name, "Your name", Style::default());
                ui.checkbox(&mut m.on, "Enabled");
                let (_, v) = ui.slider(m.level, Style::default().width(200.0));
                m.level = v;
                ui.progress(0.4, Style::default().width(200.0));
                ui.label_signal(&m.status);
            });
            ui.column(Style::default().gap(2.0), |ui| {
                for r in &m.rows {
                    ui.label(r);
                }
            });
        });
    }
}

fn screen() -> (App<Screen>, CountingGpu) {
    let model = Model {
        count: 0,
        name: String::new(),
        on: false,
        level: 0.25,
        status: Signal::new("ready".to_owned()),
        rows: (0..200)
            .map(|i| format!("row {i}: nothing to see"))
            .collect(),
    };
    let mut app = App::<Screen>::new(model, Size::new(900.0, 700.0));
    let mut gpu = CountingGpu::default();
    let first = app.frame_with(&FrameInput::default(), &mut gpu);
    assert!(!first.skipped && first.layout_misses > 0 && gpu.draws == 1);
    (app, gpu)
}

/// Snapshot of every counter that would move if a frame did real work.
fn work(app: &App<Screen>, gpu: &CountingGpu) -> [u64; 6] {
    [
        gpu.draws,
        gpu.batches,
        gpu.items,
        app.layout_cache().hits + app.layout_cache().misses,
        app.renderer.pixels_written,
        app.renderer.items_painted,
    ]
}

/// Run `n` frames with `input`, assert each did no layout, paint or draw.
fn assert_idle(app: &mut App<Screen>, gpu: &mut CountingGpu, n: usize, input: &FrameInput) {
    let before = work(app, gpu);
    for i in 0..n {
        let s = app.frame_with(input, gpu);
        assert!(s.skipped, "frame {i} was not skipped: {s:?}");
        assert_eq!(
            (s.layout_hits, s.layout_misses, s.batches, s.damage_rects),
            (0, 0, 0, 0),
            "frame {i}"
        );
    }
    assert_eq!(work(app, gpu), before, "idle frames did work");
    assert!(app.last_damage_rects().is_empty());
    assert_eq!(app.wake_deadline(), None, "idle app asked to be woken");
}

#[test]
fn idle_frames_do_no_layout_paint_or_draw() {
    let (mut app, mut gpu) = screen();
    assert_idle(&mut app, &mut gpu, 1000, &FrameInput::default());
    assert_eq!(app.stats.skipped_frames, 1000);
}

#[test]
fn pointer_moves_that_change_nothing_cost_nothing() {
    let (mut app, mut gpu) = screen();
    // Park the pointer over plain text: no hover target, so no repaint.
    let row = app.find_rect("row 50: nothing to see").unwrap();
    for dx in 0..50 {
        let input = FrameInput {
            mouse: Some(Point::new(row.x + 2.0 + dx as f32, row.y + row.h / 2.0)),
            ..Default::default()
        };
        assert_idle(&mut app, &mut gpu, 1, &input);
    }
    let left_window = FrameInput {
        mouse: None,
        ..Default::default()
    };
    assert_idle(&mut app, &mut gpu, 10, &left_window);
}

#[test]
fn a_change_repaints_only_what_changed_then_idles_again() {
    let (mut app, mut gpu) = screen();
    let full = 900.0 * 700.0;

    // Hovering a button repaints that button, not the screen.
    let b = app.find_rect("Add one").unwrap();
    let over = FrameInput {
        mouse: Some(center(b)),
        ..Default::default()
    };
    let s = app.frame_with(&over, &mut gpu);
    assert!(
        !s.skipped && s.damage_area > 0.0 && s.damage_area <= b.w * b.h * 2.0,
        "{s:?}"
    );
    assert_idle(&mut app, &mut gpu, 100, &over);

    // A model change repaints the changed label.
    app.dispatch(Msg::Inc);
    let s = app.frame_with(&FrameInput::default(), &mut gpu);
    assert!(!s.skipped && s.damage_area < full * 0.05, "{s:?}");
    assert!(app.scene_texts().iter().any(|t| t == "count: 1"));
    assert_idle(&mut app, &mut gpu, 100, &FrameInput::default());

    // So does a signal; setting the same value again is free.
    app.model.status.set("saved".to_owned());
    let s = app.frame_with(&FrameInput::default(), &mut gpu);
    assert!(!s.skipped && s.damage_area < full * 0.05, "{s:?}");
    app.model.status.set("saved".to_owned());
    assert_idle(&mut app, &mut gpu, 100, &FrameInput::default());

    // A resize lays out once, then idles.
    app.resize(Size::new(1000.0, 720.0));
    let s = app.frame_with(&FrameInput::default(), &mut gpu);
    assert!(!s.skipped && s.layout_misses > 0);
    assert_idle(&mut app, &mut gpu, 100, &FrameInput::default());
}

#[test]
fn timers_wake_once_then_the_app_sleeps() {
    let (mut app, mut gpu) = screen();
    app.wake_in(Duration::from_millis(5));
    assert!(app.wake_deadline().is_some());
    std::thread::sleep(Duration::from_millis(10));
    let s = app.frame_with(&FrameInput::default(), &mut gpu);
    assert!(s.skipped, "a timer with no model change paints nothing");
    assert_eq!(app.wake_deadline(), None);
    assert_idle(&mut app, &mut gpu, 100, &FrameInput::default());
}

#[test]
fn springs_follow_keys_and_forget_removed_rows() {
    view_app!(MotionRows, Vec<u64>, |keys, ui| {
        for &key in keys.iter() {
            ui.key(key);
            ui.motion(key, Spring::critically_damped(0.0, 0.0, key as f64 * 8.0));
            ui.label(format!("row {key}"));
        }
    });
    let mut app = App::<MotionRows>::new(vec![1, 2], Size::new(400.0, 200.0));
    let input = FrameInput::default();
    app.frame(&input);
    let first = app.find_rect("row 1").unwrap().y;
    let second = app.find_rect("row 2").unwrap().y;
    app.model.reverse();
    app.frame(&input);
    for (key, from, to) in [(1, first, second), (2, second, first)] {
        let mut spring = Spring::critically_damped(from.into(), to.into(), key as f64 * 8.0);
        spring.step_exact(1.0 / 60.0);
        assert_eq!(
            app.find_rect(&format!("row {key}")).unwrap().y,
            spring.x as f32
        );
    }
    assert!(app.wake_deadline().is_some());
    app.model.clear();
    app.frame(&input);
    assert_eq!(app.wake_deadline(), None);
    app.model.push(2);
    app.frame(&input);
    assert_eq!(app.find_rect("row 2").unwrap().y, first);
}

#[test]
fn finished_animations_stop_waking_the_app() {
    view_app!(Slide, f32, |x, ui| {
        ui.row(Style::default().padding_all(*x), |ui| {
            ui.motion(7, Spring::new(0.0, 0.0));
            ui.label("moving");
        });
    });
    let mut app = App::<Slide>::new(0.0, Size::new(400.0, 200.0));
    let mut gpu = CountingGpu::default();
    app.frame_with(&FrameInput::default(), &mut gpu);
    app.model = 150.0;
    let mut frames = 0;
    while app.wake_deadline().is_some() || frames == 0 {
        app.frame_with(&FrameInput::default(), &mut gpu);
        frames += 1;
        assert!(frames < 2000, "animation never settled");
    }
    assert!(frames > 5 && gpu.draws > 5, "the slide should animate");
    let before = gpu.draws;
    for _ in 0..100 {
        assert!(app.frame_with(&FrameInput::default(), &mut gpu).skipped);
    }
    assert_eq!((gpu.draws, app.wake_deadline()), (before, None));
}

#[test]
fn cpu_renderer_paints_no_pixels_while_idle() {
    let (mut app, _) = screen();
    app.frame(&FrameInput::default());
    let painted = |a: &App<Screen>| (a.renderer.pixels_written, a.renderer.items_painted);
    let before = painted(&app);
    for _ in 0..1000 {
        assert!(app.frame(&FrameInput::default()).skipped);
    }
    assert_eq!(painted(&app), before);
    // Sanity: the counters do move when something changes.
    app.dispatch(Msg::Inc);
    app.frame(&FrameInput::default());
    assert!(painted(&app).0 > before.0 && painted(&app).1 > before.1);
}
