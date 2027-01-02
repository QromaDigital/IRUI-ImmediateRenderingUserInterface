use irui::*;
use std::rc::Rc;

struct StyledMetrics;

impl core::TextSystem for StyledMetrics {
    fn measure(&self, text: &str, size: f32) -> Size {
        self.measure_styled(text, size, false, false)
    }

    fn has_styled_shaping(&self) -> bool {
        true
    }

    fn measure_styled(&self, text: &str, size: f32, bold: bool, _: bool) -> Size {
        let advance = if bold { 20.0 } else { 10.0 };
        Size::new(text.chars().count() as f32 * advance, size * 1.25)
    }
}

#[test]
fn rich_label_wraps_with_styled_widths() {
    let mut app = app((), |_, ui| {
        ui.rich_label_wrapped(
            &RichText::new().styled(
                "AB",
                SpanStyle {
                    bold: true,
                    ..SpanStyle::default()
                },
            ),
            20.0,
        );
    })
    .window_size(Size::new(100.0, 80.0))
    .into_app();
    app.set_text_system(Rc::new(StyledMetrics));
    app.frame(&FrameInput::default());
    assert_eq!(app.scene_texts(), ["A", "B"]);
}

#[test]
fn virtual_editor_uses_styled_glyphs_and_caret_advances() {
    let mut harness = app(TextView::editor(Lines::from_text("AB")), |editor, ui| {
        ui.text_view(editor, Style::default().height(60.0).bold());
    })
    .window_size(Size::new(180.0, 100.0))
    .into_harness();
    harness.app.set_text_system(Rc::new(StyledMetrics));
    harness.frame(&FrameInput::default());
    let editor = harness
        .find_access(AccessRole::TextInput, "1 lines")
        .unwrap();
    harness.app.set_focus_by_id(Some(editor.id));
    harness.press(KeyAction::Home);
    let start = harness.app.ime_cursor_area().unwrap().x;
    harness.press(KeyAction::End);
    assert_eq!(harness.app.ime_cursor_area().unwrap().x - start, 40.0);
    assert!(harness.app.scene().iter().any(|item| {
        matches!(item, DisplayItem::Text(text)
            if text.bold && harness.app.interner().resolve(text.text) == "AB")
    }));
}

#[test]
fn deferred_framebuffer_reads_clear_before_paint() {
    let app = app((), |_, _| {}).into_app();
    let renderer = &app.renderer;
    assert!(renderer.fb.is_empty());
    assert_eq!(renderer.pixel(0, 0), renderer.clear);
}

#[test]
fn tabs_and_selected_panel_have_accessible_roles() {
    let mut app = app(1, |selected, ui| {
        ui.tabs_with_panel(selected, &["General", "Display"], |ui, _| {
            ui.label("Brightness");
        });
    })
    .into_app();
    app.frame(&FrameInput::default());
    let nodes = app.accessibility_tree();
    let list = nodes
        .iter()
        .find(|node| node.role == AccessRole::TabList)
        .unwrap();
    assert!(nodes.iter().any(|node| {
        node.role == AccessRole::Tab && node.parent == Some(list.id) && node.selected == Some(true)
    }));
    assert!(nodes
        .iter()
        .any(|node| { node.role == AccessRole::TabPanel && node.label == "Display" }));
}

#[test]
fn variable_column_table_preserves_row_offsets_and_frozen_column() {
    let columns = table_tree::ColumnLayout::new(vec![table_tree::ColumnConfig {
        id: "Pinned".into(),
        width: 120.0,
        frozen: true,
        hidden: false,
    }]);
    let mut heights = data_view::VariableHeightIndex::new(1_000, 24.0);
    heights.set_height(0, 43.0);
    let mut app = app(
        (columns, ui::ColumnTableState::default()),
        move |(columns, state), ui| {
            ui.column_table_variable(
                columns,
                state,
                &heights,
                Size::new(160.0, 140.0),
                |row| row as u64,
                |ui, row, column| ui.label(format!("{column} {row}")),
            );
        },
    )
    .window_size(Size::new(250.0, 220.0))
    .into_app();
    app.frame(&FrameInput::default());
    let first = app.find_rect("Pinned 0").unwrap();
    let second = app.find_rect("Pinned 1").unwrap();
    assert_eq!(first.x, second.x);
    assert_eq!(second.y - first.y, 43.0);
    assert!(app.find_rect("Pinned 999").is_none());
}

#[cfg(feature = "automation")]
#[test]
fn replay_uses_the_callers_app_and_rejects_invalid_traces_without_mutating_it() {
    let mut app = app(0, |count, ui| {
        if ui.button("Add") {
            *count += 1;
        }
    })
    .into_app();
    app.frame(&FrameInput::default());
    let button = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label == "Add")
        .unwrap();
    let mut recorder = recorder::SessionRecorder::new();
    recorder.record(recorder::RecordedStep::Frame {
        input: Box::new(FrameInput {
            access_click: Some(button.id),
            ..FrameInput::default()
        }),
    });
    let trace = recorder.to_trace_json();
    let invalid = format!("{},{{\"invalid\":true}}]", trace.trim_end_matches(']'));
    assert!(recorder::replay_input_trace(&mut app, &invalid).is_err());
    assert_eq!(*app.model.state(), 0);
    assert_eq!(recorder::replay_input_trace(&mut app, &trace).unwrap(), 1);
    assert_eq!(*app.model.state(), 1);
}
