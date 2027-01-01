#![cfg(feature = "web")]
use irui_backend_web::controls::BrowserFrame;
use irui_core::{
    core::{Signal, Size},
    tree::Kind,
};
use irui_frontends::{
    effect::Task,
    ui::{Program, Ui},
    web::WebApp,
};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

struct Timer;
impl Program for Timer {
    type Model = u8;
    type Msg = bool;
    fn update(model: &mut u8, finished: bool) -> Task<bool> {
        if finished {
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
        ui.label(format!("Timer state: {model}"));
    }
}
#[test]
fn outgoing_poll_and_deadline_pump_advance_delayed_effects_without_input() {
    let mut app = WebApp::<Timer>::new(0, Size::new(200.0, 100.0), 1);
    app.connect("one", "token").unwrap();
    app.take_pending("one", "token").unwrap();
    assert!(app.wake_deadline().is_some());
    std::thread::sleep(Duration::from_millis(100));
    let bytes = app.take_pending("one", "token").unwrap().unwrap();
    assert_eq!(app.app().model, 2);
    assert!(BrowserFrame::decode(&bytes)
        .unwrap()
        .patch
        .upserts
        .iter()
        .any(|node| node.text == "Timer state: 2"));
    for _ in 0..4 {
        if !app.pump() {
            break;
        }
    }
    let frames = app.app().stats.frames;
    assert!(!app.pump());
    assert_eq!(app.app().stats.frames, frames);
    assert!(app.wake_deadline().is_none());
}

struct Reactive;
impl Program for Reactive {
    type Model = Signal<i32>;
    type Msg = ();
    fn update(_: &mut Self::Model, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
        ui.label(format!("Signal: {}", model.get()));
    }
}
#[test]
fn signals_wake_the_host_coalesce_and_unregister_on_drop() {
    let signal = Signal::new(0);
    let wakes = Arc::new(AtomicUsize::new(0));
    let mut app = WebApp::<Reactive>::new(signal.clone(), Size::new(200.0, 100.0), 1);
    let count = wakes.clone();
    app.set_waker(move || {
        count.fetch_add(1, Ordering::Relaxed);
    });
    signal.set(1);
    signal.set(2);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert!(app.pump());
    assert!(app
        .app()
        .arena_snapshot()
        .iter()
        .any(|node| node.kind == Kind::Label && node.text == "Signal: 2"));
    drop(app);
    signal.set(3);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
}

#[test]
fn draining_a_new_connection_does_not_silently_pump_existing_peers() {
    let mut app = WebApp::<Timer>::new(0, Size::new(200.0, 100.0), 2);
    app.connect("one", "token").unwrap();
    app.drain_pending("one", "token").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    app.connect("two", "token").unwrap();
    app.drain_pending("two", "token").unwrap();
    assert_eq!(app.app().model, 1);
    assert!(app.pump());
    assert_eq!(app.app().model, 2);
    assert!(app.drain_pending("one", "token").unwrap().is_some());
}
