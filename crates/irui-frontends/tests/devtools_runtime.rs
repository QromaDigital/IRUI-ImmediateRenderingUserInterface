use irui_core::core::*;
use irui_core::text_edit::EditCommand;
use irui_core::tree::AccessRole;
use irui_frontends::recorder::RecordedStep;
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
    assert!(app.devtools().unwrap().recorder.is_empty());
    app.frame(&FrameInput {
        mouse: Some(Point::new(button.rect.x + 4.0, button.rect.y + 4.0)),
        click_edge: true,
        mouse_down: true,
        click_count: 2,
        text: "typed while inspecting".into(),
        ..Default::default()
    });
    let steps = app.devtools().unwrap().recorder.steps();
    assert_eq!(steps.len(), 1);
    let frame = steps[0].native_input().unwrap();
    assert_eq!(frame.text, "typed while inspecting");
    assert!(!frame.click_edge && !frame.mouse_down);
    assert_eq!(frame.click_count, 0);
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
    let native = FrameInput {
        access_value: Some((slider.id, AccessValue::Number(0.6))),
        ..Default::default()
    };
    app.enable_devtools().is_recording = true;
    app.frame(&native);
    assert_eq!(app.devtools().unwrap().inspector.selected, Some(slider.id));
    assert_eq!(app.model, 0.0);
    assert!(app.devtools().unwrap().recorder.is_empty());
    app.frame(&FrameInput {
        function_key: Some(12),
        ..Default::default()
    });
    app.frame(&native);
    assert_eq!(app.model, 0.6);
    let recording = &app.devtools().unwrap().recorder;
    assert_eq!(
        recording.steps()[0].native_input().unwrap().access_value,
        native.access_value
    );
    assert!(recording
        .to_trace_json()
        .contains(&format!(r#""id":"{}","number":0.6"#, slider.id)));
}

#[test]
fn inspector_ignores_a_clipped_label_over_a_visible_label() {
    struct Layers;
    impl Program for Layers {
        type Model = ();
        type Msg = ();
        fn update(_: &mut (), _: ()) -> irui_frontends::effect::Task<()> {
            irui_frontends::effect::Task::none()
        }
        fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
            ui.label_styled("Visible", Style::default().size(80.0, 24.0));
            ui.floating(
                Point::new(0.0, 0.0),
                Style::default().size(5.0, 24.0).clip(),
                |ui| {
                    ui.label_styled("Hidden", Style::default().size(80.0, 24.0).min_width(80.0));
                },
            );
        }
    }
    let mut app = App::<Layers>::new((), Size::new(100.0, 100.0));
    app.enable_devtools();
    app.frame(&FrameInput {
        function_key: Some(12),
        ..Default::default()
    });
    let nodes = app.accessibility_tree();
    let visible = nodes.iter().find(|n| n.label == "Visible").unwrap();
    let hidden = nodes.iter().find(|n| n.label == "Hidden").unwrap();
    let point = Point::new(20.0, 8.0);
    assert!(visible.rect.contains(point) && hidden.rect.contains(point));
    app.frame(&FrameInput {
        mouse: Some(point),
        click_edge: true,
        ..Default::default()
    });
    assert_eq!(app.devtools().unwrap().inspector.selected, Some(visible.id));
}

#[test]
fn recording_preserves_native_clicks_scroll_and_modified_commands() {
    let mut app = App::<Demo>::new(0, Size::new(320.0, 200.0));
    app.enable_devtools().is_recording = true;
    app.frame(&FrameInput::default());
    let id = app
        .accessibility_tree()
        .into_iter()
        .find(|n| n.label == "Increment")
        .unwrap()
        .id;
    app.frame(&FrameInput {
        access_click: Some(id),
        ..Default::default()
    });
    assert_eq!(app.model, 1);
    app.frame(&FrameInput {
        command: Some(EditCommand::SelectAll),
        ..Default::default()
    });
    app.frame(&FrameInput {
        key: Some(KeyAction::Left),
        mods: irui_core::text_edit::KeyMods {
            shift: true,
            word: false,
        },
        ..Default::default()
    });
    app.frame(&FrameInput {
        mouse: Some(Point::new(10.0, 12.0)),
        scroll_y: 20.0,
        ..Default::default()
    });
    let tools = app.devtools().unwrap();
    assert_eq!(tools.recorder.len(), 4);
    let frames: Vec<_> = tools.recorder.steps()[1..]
        .iter()
        .map(|step| step.native_input().unwrap())
        .collect();
    assert_eq!(frames[0].command, Some(EditCommand::SelectAll));
    assert!(frames[1].mods.shift);
    assert_eq!(frames[2].scroll_y, 20.0);
    assert_eq!(
        tools.recorder.steps()[0]
            .native_input()
            .unwrap()
            .access_click,
        Some(id)
    );
    assert!(tools.errors.is_empty());
}

#[test]
fn recording_preserves_pointer_gestures_and_repeated_keys() {
    let mut app = App::<Demo>::new(0, Size::new(320.0, 200.0));
    app.enable_devtools().is_recording = true;
    for (x, click_edge, mouse_down) in [
        (10., true, true),
        (90., false, true),
        (100., false, true),
        (110., false, false),
    ] {
        app.frame(&FrameInput {
            mouse: Some(Point::new(x, 90.0)),
            click_edge,
            mouse_down,
            ..Default::default()
        });
    }
    assert!(app.devtools().unwrap().errors.is_empty());
    app.frame(&FrameInput {
        right_click: true,
        middle_click: true,
        ..Default::default()
    });
    app.frame(&FrameInput {
        mouse: Some(Point::new(10.0, 90.0)),
        click_edge: true,
        mouse_down: true,
        click_count: 2,
        ..Default::default()
    });
    app.frame(&FrameInput {
        key: Some(KeyAction::Enter),
        key_repeat: true,
        ..Default::default()
    });
    let tools = app.devtools().unwrap();
    assert!(tools.errors.is_empty());
    assert_eq!(tools.recorder.steps().len(), 7);
    assert!(tools
        .recorder
        .steps()
        .iter()
        .all(|step| matches!(step, RecordedStep::Frame { .. })));
}

#[test]
fn recording_preserves_function_keys_released_clicks_and_combined_frames() {
    let mut app = App::<Demo>::new(0, Size::new(320.0, 200.0));
    app.enable_devtools().is_recording = true;
    app.frame(&FrameInput::default());
    let id = app
        .accessibility_tree()
        .into_iter()
        .find(|n| n.label == "Increment")
        .unwrap()
        .id;
    app.frame(&FrameInput {
        function_key: Some(11),
        ..Default::default()
    });
    app.frame(&FrameInput {
        function_key: Some(12),
        ..Default::default()
    });
    app.frame(&FrameInput {
        function_key: Some(12),
        ..Default::default()
    });
    assert!(app.devtools().unwrap().errors.is_empty());
    app.frame(&FrameInput {
        function_key: Some(5),
        ..Default::default()
    });
    app.frame(&FrameInput {
        mouse: Some(Point::new(12.0, 90.0)),
        click_edge: true,
        ..Default::default()
    });
    app.frame(&FrameInput {
        access_click: Some(id),
        text: "mixed".into(),
        ..Default::default()
    });
    assert_eq!(app.model, 1);
    let tools = app.devtools().unwrap();
    assert_eq!(tools.recorder.len(), 3);
    assert!(tools.errors.is_empty());
    let frames: Vec<_> = tools
        .recorder
        .steps()
        .iter()
        .map(|step| step.native_input().unwrap())
        .collect();
    assert_eq!(frames[0].function_key, Some(5));
    assert!(frames[1].click_edge && !frames[1].mouse_down);
    assert_eq!(frames[2].access_click, Some(id));
    assert_eq!(frames[2].text, "mixed");
}

#[cfg(feature = "automation")]
fn decoded_recording(app: &App<Demo>) -> Vec<FrameInput> {
    let trace = app.devtools().unwrap().recorder.to_trace_json();
    let events: Vec<serde_json::Value> = serde_json::from_str(&trace).unwrap();
    events
        .iter()
        .map(|event| irui_frontends::recorder::decode_frame(&event["frame"]).unwrap())
        .collect()
}

#[cfg(feature = "automation")]
#[test]
fn recording_round_trips_single_actions_without_a_pointer() {
    let mut app = App::<Demo>::new(0, Size::new(320.0, 200.0));
    app.enable_devtools().is_recording = true;
    let frames = [
        FrameInput {
            text: "typed".into(),
            ..Default::default()
        },
        FrameInput {
            key: Some(KeyAction::Left),
            ..Default::default()
        },
        FrameInput {
            ime_commit: Some("確定".into()),
            ..Default::default()
        },
    ];
    for frame in &frames {
        app.frame(frame);
    }
    assert_eq!(decoded_recording(&app), frames);
}

#[cfg(feature = "automation")]
#[test]
fn recording_round_trips_pointer_and_ime_clearing_frames() {
    let mut app = App::<Demo>::new(0, Size::new(320.0, 200.0));
    app.enable_devtools().is_recording = true;
    let frames = [
        FrameInput {
            mouse: Some(Point::new(5.0, 6.0)),
            ..Default::default()
        },
        FrameInput::default(),
        FrameInput {
            ime_composition: Some("編".into()),
            ime_cursor: Some(3),
            ..Default::default()
        },
        FrameInput::default(),
    ];
    for frame in &frames {
        app.frame(frame);
    }
    app.frame(&FrameInput::default());
    assert_eq!(decoded_recording(&app), frames);
}

#[cfg(feature = "automation")]
#[test]
fn recording_rejects_strings_above_the_decoder_limit() {
    let mut app = App::<Demo>::new(0, Size::new(320.0, 200.0));
    app.enable_devtools().is_recording = true;
    let boundary = "é".repeat(512 * 1024);
    let frame = FrameInput {
        paste: Some(boundary.clone()),
        ..Default::default()
    };
    app.frame(&frame);
    app.frame(&FrameInput {
        paste: Some(boundary + "a"),
        ..Default::default()
    });
    assert_eq!(decoded_recording(&app), [frame]);
    let errors = &app.devtools().unwrap().errors;
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("oversized"));
}

#[test]
fn paint_flash_includes_ink_only_damage() {
    struct Ink;
    impl Program for Ink {
        type Model = &'static str;
        type Msg = ();
        fn update(_: &mut Self::Model, _: ()) -> irui_frontends::effect::Task<()> {
            irui_frontends::effect::Task::none()
        }
        fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
            ui.root_style(Style::default().padding_all(20.0));
            ui.label_styled(*model, Style::default().height(0.0));
        }
    }
    let mut app = App::<Ink>::new("before", Size::new(320.0, 200.0));
    app.set_text_system(Rc::new(DefaultTextSystem));
    app.frame(&FrameInput::default());
    assert_eq!(app.find_rect("before").unwrap().h, 0.0);
    app.enable_devtools().overlay.toggle_paint_flash();
    app.model = "after";
    let frame = app.frame(&FrameInput::default());
    assert!(frame.damage_area > 0.0 && frame.damage_area < 320.0 * 200.0);
    assert!(app.devtools().unwrap().overlay.paint_flash.active_count() > 0);
    assert!(app.wake_deadline().is_some());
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
fn disabling_devtools_after_a_flash_only_frame_wakes_once_to_erase_it() {
    struct DisableAfterFlash;
    impl Program for DisableAfterFlash {
        type Model = bool;
        type Msg = ();
        fn update(_: &mut bool, _: ()) -> irui_frontends::effect::Task<()> {
            irui_frontends::effect::Task::none()
        }
        fn view(_: &mut bool, ui: &mut Ui<'_, ()>) {
            ui.label("Content");
        }
        fn after_frame(app: &mut App<Self>, _: &FrameInput) {
            if app.model {
                app.disable_devtools();
            }
        }
    }

    let size = Size::new(320.0, 200.0);
    let input = FrameInput::default();
    let mut app = App::<DisableAfterFlash>::new(false, size);
    let mut clean = App::<DisableAfterFlash>::new(false, size);
    clean.frame(&input);
    let flash = &mut app.enable_devtools().overlay.paint_flash;
    *flash = irui_core::debug_overlay::PaintFlashOverlay::new(60_000);
    flash.set_enabled(true);
    app.frame(&input);

    // This frame has no application input or layout changes to schedule a wake.
    app.model = true;
    app.frame(&input);
    assert!(app.devtools().is_none());
    assert!(app.renderer.fb != clean.renderer.fb);
    assert!(app
        .wake_deadline()
        .is_some_and(|wake| wake <= std::time::Instant::now()));

    let cleanup = app.frame(&input);
    assert!(cleanup.damage_area > 0.0);
    assert!(app.renderer.fb == clean.renderer.fb);
    assert!(app.wake_deadline().is_none());
    assert!(app.frame(&input).skipped);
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
        std::thread::sleep(std::time::Duration::from_millis(20));
        observed.set(observed.get() + 1);
        Err("invalid fixture asset".into())
    });
    std::fs::write(&path, b"new").unwrap();
    app.frame(&FrameInput::default());
    assert_eq!(loaded.get(), 1);
    assert!(app.flight_recorder().back().unwrap().duration_us >= 20_000);
    assert!(
        app.devtools()
            .unwrap()
            .overlay
            .history
            .iter()
            .last()
            .unwrap()
            .frame_ms
            >= 20.0
    );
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
