use irui_core::core::*;
use irui_core::tree::AccessRole;
use irui_frontends::ui::*;
use std::cell::Cell;
use std::rc::Rc;

struct Demo;
impl Program for Demo {
    type Model = u32;
    type Msg = ();
    fn update(model: &mut u32, _: ()) -> irui_frontends::effect::Task<()> {
        *model += 1;
        irui_frontends::effect::Task::none()
    }
    fn view(model: &mut u32, ui: &mut Ui<'_, ()>) {
        if *model == 1 {
            ui.label("Spacer");
        }
        if *model < 2 && ui.button("Increment") {
            ui.pending.push(());
        }
        ui.label(format!("Count {model}"));
    }
}

#[test]
fn inspector_consumes_selection_clicks_and_recording_is_opt_in() {
    let mut app = App::<Demo>::new(0, Size::new(320.0, 200.0));
    app.frame(&FrameInput::default());
    assert!(app.devtools().is_none());
    app.enable_devtools().is_recording = true;
    app.frame(&FrameInput {
        function_key: Some(12),
        ..Default::default()
    });
    let button = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label == "Increment")
        .unwrap();
    app.frame(&FrameInput {
        mouse: Some(Point::new(button.rect.x + 4.0, button.rect.y + 4.0)),
        click_edge: true,
        ..Default::default()
    });
    assert_eq!(app.model, 0);
    assert_eq!(app.devtools().unwrap().inspector.selected, Some(button.id));
    assert_eq!(app.devtools().unwrap().recorder.len(), 1);
    assert!(app.devtools().unwrap().overlay.history.len() >= 2);
    app.disable_devtools();
    app.frame(&FrameInput::default());
    app.frame(&FrameInput::default());
    assert!(app.devtools().is_none());
    assert!(app.wake_deadline().is_none());
}

#[test]
fn native_click_selects_the_button_and_tracks_its_box() {
    let mut app = App::<Demo>::new(0, Size::new(320.0, 200.0));
    app.enable_devtools();
    app.frame(&FrameInput {
        function_key: Some(12),
        ..Default::default()
    });
    let button = app
        .accessibility_tree()
        .into_iter()
        .find(|n| n.label == "Increment")
        .unwrap();
    app.frame(&FrameInput {
        access_click: Some(button.id),
        ..Default::default()
    });
    assert_eq!(app.model, 0);
    let inspector = &app.devtools().unwrap().inspector;
    assert_eq!(inspector.selected, Some(button.id));
    assert_eq!(inspector.selected_rect, Some(button.rect));
    assert_eq!(
        inspector.selected_padding,
        Edges {
            top: 7.0,
            right: 14.0,
            bottom: 7.0,
            left: 14.0
        }
    );
    assert!(app.wake_deadline().is_none());

    app.model = 1;
    app.frame(&FrameInput::default());
    let moved = app
        .accessibility_tree()
        .into_iter()
        .find(|n| n.id == button.id)
        .unwrap();
    assert_ne!(moved.rect, button.rect);
    assert_eq!(
        app.devtools().unwrap().inspector.selected_rect,
        Some(moved.rect)
    );

    app.model = 2;
    app.frame(&FrameInput::default());
    let inspector = &app.devtools().unwrap().inspector;
    assert_eq!(inspector.selected, None);
    assert_eq!(inspector.selected_rect, None);
}

#[test]
fn inspector_press_does_not_move_slider() {
    struct Slider;
    impl Program for Slider {
        type Model = f64;
        type Msg = ();
        fn update(_: &mut f64, _: ()) -> irui_frontends::effect::Task<()> {
            irui_frontends::effect::Task::none()
        }
        fn view(model: &mut f64, ui: &mut Ui<'_, ()>) {
            let (_, value) = ui.slider(*model, Style::default().size(120.0, 24.0));
            *model = value;
        }
    }
    let mut app = App::<Slider>::new(0.0, Size::new(320.0, 200.0));
    app.enable_devtools();
    app.frame(&FrameInput {
        function_key: Some(12),
        ..Default::default()
    });
    let slider = app
        .accessibility_tree()
        .into_iter()
        .find(|n| n.role == AccessRole::Slider)
        .unwrap();
    app.frame(&FrameInput {
        mouse: Some(Point::new(
            slider.rect.x + slider.rect.w * 0.75,
            slider.rect.y + 2.0,
        )),
        click_edge: true,
        mouse_down: true,
        ..Default::default()
    });
    assert_eq!(app.devtools().unwrap().inspector.selected, Some(slider.id));
    assert_eq!(app.model, 0.0);
}

#[test]
fn paint_flash_expires_and_returns_to_idle_without_reflashing_its_own_overlay() {
    let mut app = App::<Demo>::new(0, Size::new(320.0, 200.0));
    app.enable_devtools().overlay.toggle_paint_flash();
    app.frame(&FrameInput::default());
    let wake = app.wake_deadline().expect("flash should request a frame");
    assert_eq!(app.wake_deadline(), Some(wake));
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert!(wake <= std::time::Instant::now());
    assert_eq!(app.wake_deadline(), Some(wake));
    assert!(app.frame(&FrameInput::default()).damage_area > 0.0);
    assert!(app.wake_deadline().is_none());
}

#[test]
fn watched_asset_loaders_run_before_view_and_report_failures() {
    let path = std::env::temp_dir().join(format!(
        "irui-devtools-{}-{}.fixture",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            std::fs::remove_file(&self.0).unwrap();
        }
    }
    let _cleanup = Cleanup(path.clone());
    let loaded = Rc::new(Cell::new(0));
    let observed = loaded.clone();
    let mut app = App::<Demo>::new(0, Size::new(320.0, 200.0));
    app.enable_devtools().watch_reload(&path, move |_| {
        observed.set(observed.get() + 1);
        Err("invalid fixture asset".into())
    });
    std::fs::write(&path, b"new").unwrap();
    app.frame(&FrameInput::default());
    assert_eq!(loaded.get(), 1);
    assert!(app.devtools().unwrap().errors[0].contains("invalid fixture asset"));
    assert!(app.wake_deadline().is_some());
    app.enable_devtools().unwatch_reload(&path);
    app.frame(&FrameInput::default());
    app.frame(&FrameInput::default());
    assert!(app.wake_deadline().is_none());
}

#[test]
fn signal_graph_observes_real_memo_dependencies_without_counting_idle_reads() {
    struct Reactive;
    impl Program for Reactive {
        type Model = Signal<u32>;
        type Msg = ();
        fn update(_: &mut Self::Model, _: ()) -> irui_frontends::effect::Task<()> {
            irui_frontends::effect::Task::none()
        }
        fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
            ui.memo(42, 0, |ui| ui.label(format!("{}", model.get())));
        }
    }
    let signal = Signal::new(1);
    let mut app = App::<Reactive>::new(signal.clone(), Size::new(320.0, 200.0));
    app.enable_devtools();
    app.frame(&FrameInput::default());
    let first = app.devtools().unwrap().signals.to_dot();
    assert_eq!(app.devtools().unwrap().signals.edge_count(), 1);
    app.frame(&FrameInput::default());
    assert_eq!(app.devtools().unwrap().signals.to_dot(), first);
    signal.set(2);
    app.frame(&FrameInput::default());
    assert!(app.devtools().unwrap().signals.to_dot().contains("2x"));
}
