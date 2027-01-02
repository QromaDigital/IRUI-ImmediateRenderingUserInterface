use irui_core::{
    core::*, creative_models::*, data_view::*, dnd_schema::*, kit_models::*, schedule_models::*,
    table_tree::*, tile_layout::*,
};
use irui_frontends::{effect::Task, ui::*};

struct Lists;
struct ListModel {
    heights: VariableHeightIndex,
    scroll: VariableScrollState,
    built: Vec<usize>,
}
impl Program for Lists {
    type Model = ListModel;
    type Msg = ();
    fn update(_: &mut ListModel, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut ListModel, ui: &mut Ui<'_, ()>) {
        model.built.clear();
        ui.variable_scroll(
            &mut model.scroll,
            &model.heights,
            100.0,
            |row| row as u64,
            |ui, row| {
                model.built.push(row);
                ui.label(format!("Row {row}"));
            },
        );
    }
}
#[test]
fn variable_list_builds_the_viewport_and_reveals_rows_after_height_changes() {
    let mut model = ListModel {
        heights: VariableHeightIndex::new(100_000, 20.0),
        scroll: Default::default(),
        built: vec![],
    };
    model.heights.set_height(0, 60.0);
    let mut app = App::<Lists>::new(model, Size::new(400.0, 200.0));
    app.frame(&FrameInput::default());
    assert_eq!(app.model.built, vec![0, 1, 2]);
    app.model.scroll.scroll_to_row(50_000);
    app.frame(&FrameInput::default());
    assert!(app.model.built.contains(&50_000));
    assert!(app.model.built.len() <= 6);
    assert!(app.stats.nodes_total < 40);
    assert!(app.frame(&FrameInput::default()).skipped);
}
#[test]
fn variable_index_skips_zero_height_prefixes_and_handles_large_empty_lists() {
    let mut index = VariableHeightIndex::new(100_000, 0.0);
    assert_eq!(index.visible_range(0.0, 100.0), 0..0);
    index.set_height(99_999, 50.0);
    assert_eq!(index.visible_range(0.0, 25.0), 99_999..100_000);
}

struct Creative;
struct CreativeModel {
    knob: KnobState,
    pad: XyPadState,
    graph: NodeGraph,
    graph_state: NodeGraphState,
}
impl Program for Creative {
    type Model = CreativeModel;
    type Msg = ();
    fn update(_: &mut CreativeModel, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut CreativeModel, ui: &mut Ui<'_, ()>) {
        ui.knob("Gain", &mut model.knob, Style::default().size(64.0, 64.0));
        ui.xy_pad(
            "Position",
            &mut model.pad,
            Style::default().size(100.0, 100.0),
        );
        ui.node_graph(
            &mut model.graph,
            &mut model.graph_state,
            Style::default().size(300.0, 200.0),
        );
    }
}
#[test]
fn creative_controls_accept_native_values_and_graph_connections() {
    let model = CreativeModel {
        knob: KnobState::new(-20.0, 20.0, 0.0),
        pad: Default::default(),
        graph: NodeGraph {
            nodes: vec![
                GraphNode {
                    id: 1,
                    title: "Source".into(),
                    pos: Point::new(10.0, 10.0),
                },
                GraphNode {
                    id: 2,
                    title: "Target".into(),
                    pos: Point::new(150.0, 10.0),
                },
            ],
            edges: vec![],
        },
        graph_state: Default::default(),
    };
    let mut app = App::<Creative>::new(model, Size::new(700.0, 900.0));
    app.frame(&Default::default());
    let node = |app: &App<Creative>, label: &str| {
        app.accessibility_tree()
            .into_iter()
            .find(|node| node.label == label)
            .unwrap()
            .id
    };
    app.frame(&FrameInput {
        access_value: Some((node(&app, "Gain"), AccessValue::Number(10.0))),
        ..Default::default()
    });
    assert_eq!(app.model.knob.scaled(), 10.0);
    app.frame(&FrameInput {
        access_value: Some((node(&app, "Position X"), AccessValue::Number(0.7))),
        ..Default::default()
    });
    assert!((app.model.pad.x - 0.7).abs() < 0.001);
    app.frame(&FrameInput {
        access_click: Some(node(&app, "Output Source")),
        ..Default::default()
    });
    app.frame(&FrameInput {
        access_click: Some(node(&app, "Input Target")),
        ..Default::default()
    });
    assert_eq!(app.model.graph.edges.len(), 1);
    assert_eq!(app.model.graph.edges[0].from_node, 1);
}

struct Dock;
impl Program for Dock {
    type Model = TileTree;
    type Msg = ();
    fn update(_: &mut TileTree, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(tree: &mut TileTree, ui: &mut Ui<'_, ()>) {
        ui.dock_tree(tree, Style::default().size(600.0, 400.0), |ui, _, title| {
            ui.label(format!("Content {title}"))
        });
    }
}
#[test]
fn dock_tabs_select_real_pane_content() {
    let mut tree = TileTree::new();
    let first = tree.insert(TileNode::Pane {
        title: "First".into(),
    });
    let second = tree.insert(TileNode::Pane {
        title: "Second".into(),
    });
    let root = tree.insert(TileNode::Tabs {
        children: vec![first, second],
        active: 0,
    });
    tree.set_root(root);
    let mut harness = TestHarness::<Dock>::new(tree, Size::new(600.0, 400.0));
    assert!(harness.texts().contains(&"Content First".to_owned()));
    assert!(harness.click_text("Second"));
    harness.frame(&Default::default());
    assert!(harness.texts().contains(&"Content Second".to_owned()));
    assert!(!harness.texts().contains(&"Content First".to_owned()));
}

struct Typed;

enum DropCover {
    Floating(Point),
    Modal,
}

#[derive(Default)]
struct DragModel {
    session: DragSession,
    delivered: Option<TypedDrop>,
    cover: Option<DropCover>,
}
impl Program for Typed {
    type Model = DragModel;
    type Msg = ();
    fn update(_: &mut DragModel, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut DragModel, ui: &mut Ui<'_, ()>) {
        ui.typed_drag_source(
            &mut model.session,
            DragPayload::new("example/item", "17").with_label("Item"),
            Style::default().size(100.0, 44.0),
            |ui| ui.label("Item"),
        );
        if let Some(drop) = ui.typed_drop_target(
            &mut model.session,
            &["example/item"],
            "Folder",
            Style::default().size(100.0, 44.0),
            |ui| ui.label("Folder"),
        ) {
            model.delivered = Some(drop);
        }
        match model.cover {
            Some(DropCover::Floating(point)) => {
                ui.floating(point, Style::default().size(40.0, 40.0), |ui| {
                    ui.label("Overlay");
                });
            }
            Some(DropCover::Modal) => ui.modal("Dialog", |ui| ui.label("Overlay")),
            None => {}
        }
    }
}
#[test]
fn typed_drop_connects_keyboard_activation_to_validated_payload_delivery() {
    let mut harness = TestHarness::<Typed>::new(Default::default(), Size::new(600.0, 400.0));
    assert!(harness.click_text("Pick up Item"));
    harness.frame(&Default::default());
    assert!(harness.app.model.session.is_active());
    assert!(harness.click_text("Drop on Folder"));
    assert_eq!(
        harness.app.model.delivered.as_ref().unwrap().payload.data,
        "17"
    );
    assert!(!harness.app.model.session.is_active());
}

#[test]
fn typed_pointer_drop_rejects_buttons_covered_by_floating_layers() {
    for modal in [false, true] {
        let mut app = App::<Typed>::new(DragModel::default(), Size::new(600.0, 400.0));
        app.frame(&FrameInput::default());
        let center = |rect: Rect| Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        let source = center(app.find_rect("Item").unwrap());
        let destination = center(app.find_rect("Drop on Folder").unwrap());
        app.frame(&FrameInput {
            mouse: Some(source),
            mouse_down: true,
            click_edge: true,
            ..Default::default()
        });
        app.frame(&FrameInput {
            mouse: Some(destination),
            mouse_down: true,
            ..Default::default()
        });
        assert!(app.model.session.is_active());
        app.model.cover = Some(if modal {
            DropCover::Modal
        } else {
            DropCover::Floating(Point::new(destination.x - 20.0, destination.y - 20.0))
        });
        app.frame(&FrameInput {
            mouse: Some(destination),
            mouse_down: true,
            ..Default::default()
        });
        app.frame(&FrameInput {
            mouse: Some(destination),
            ..Default::default()
        });
        assert!(app.model.delivered.is_none(), "modal: {modal}");
    }
}

#[test]
fn typed_pointer_drop_skips_clipped_button_over_visible_target() {
    #[derive(Default)]
    struct Model {
        drag: DragSession,
        scroll: ScrollAreaState,
        delivered: Option<&'static str>,
    }
    struct OverlappingTargets;
    impl Program for OverlappingTargets {
        type Model = Model;
        type Msg = ();

        fn update(_: &mut Model, _: ()) -> Task<()> {
            Task::none()
        }

        fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
            ui.typed_drag_source(
                &mut model.drag,
                DragPayload::new("example/item", "17"),
                Style::default().height(44.0),
                |ui| ui.label("Drag item"),
            );
            let mut target = |ui: &mut Ui<'_, ()>, label: &'static str| {
                if ui
                    .typed_drop_target(
                        &mut model.drag,
                        &["example/item"],
                        label,
                        Style::default(),
                        |_| {},
                    )
                    .is_some()
                {
                    model.delivered = Some(label);
                }
            };
            ui.scroll_area(&mut model.scroll, Style::default().height(24.0), |ui| {
                ui.spacer(Style::default().height(24.0));
                target(ui, "Clipped");
            });
            target(ui, "Visible");
        }
    }

    let mut app = App::<OverlappingTargets>::new(Model::default(), Size::new(300.0, 200.0));
    app.frame(&FrameInput::default());
    app.frame(&FrameInput::default());
    let center = |rect: Rect| Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    let source = center(app.find_rect("Drag item").unwrap());
    let destination = center(app.find_rect("Drop on Visible").unwrap());
    assert!(app
        .find_rect("Drop on Clipped")
        .unwrap()
        .contains(destination));

    app.frame(&FrameInput {
        mouse: Some(source),
        mouse_down: true,
        click_edge: true,
        ..Default::default()
    });
    app.frame(&FrameInput {
        mouse: Some(destination),
        mouse_down: true,
        ..Default::default()
    });
    assert!(app.model.delivered.is_none());
    app.frame(&FrameInput {
        mouse: Some(destination),
        ..Default::default()
    });
    assert_eq!(app.model.delivered, Some("Visible"));
}

struct Columns;
struct ColumnsModel {
    layout: ColumnLayout,
    state: ColumnTableState,
    cells: Vec<String>,
}
impl Program for Columns {
    type Model = ColumnsModel;
    type Msg = ();
    fn update(_: &mut ColumnsModel, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut ColumnsModel, ui: &mut Ui<'_, ()>) {
        model.cells.clear();
        ui.column_table(
            &mut model.layout,
            &mut model.state,
            100_000,
            Size::new(300.0, 200.0),
            |row| row as u64,
            |ui, row, column| {
                model.cells.push(column.to_owned());
                ui.label(format!("{column} {row}"));
            },
        );
    }
}
#[test]
fn column_models_control_live_cell_order_visibility_and_frozen_geometry() {
    let layout = ColumnLayout::new(vec![
        ColumnConfig {
            id: "Frozen".into(),
            width: 80.0,
            frozen: true,
            hidden: false,
        },
        ColumnConfig {
            id: "Name".into(),
            width: 180.0,
            frozen: false,
            hidden: false,
        },
        ColumnConfig {
            id: "Extra".into(),
            width: 180.0,
            frozen: false,
            hidden: false,
        },
    ]);
    let mut app = App::<Columns>::new(
        ColumnsModel {
            layout,
            state: Default::default(),
            cells: vec![],
        },
        Size::new(600.0, 400.0),
    );
    app.frame(&Default::default());
    assert!(app.model.cells.len() < 20);
    app.model.state.horizontal_offset = 180.0;
    app.model.layout.set_hidden("Name", true);
    app.frame(&Default::default());
    assert!(!app.model.cells.iter().any(|id| id == "Name"));
    assert!(app.model.cells.iter().any(|id| id == "Frozen"));
    assert!(app.model.cells.iter().any(|id| id == "Extra"));
    let frozen = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label == "Frozen 0")
        .unwrap()
        .rect;
    app.model.state.horizontal_offset = 0.0;
    app.frame(&Default::default());
    let after = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label == "Frozen 0")
        .unwrap()
        .rect;
    assert_eq!(frozen.x, after.x);
}

#[test]
fn variable_table_skips_empty_rows_and_pages_from_a_focused_cell() {
    struct Table {
        columns: ColumnLayout,
        state: ColumnTableState,
        heights: VariableHeightIndex,
        built: Vec<usize>,
        slider: f64,
    }
    impl Program for Table {
        type Model = Self;
        type Msg = ();
        fn update(_: &mut Self, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(model: &mut Self, ui: &mut Ui<'_, ()>) {
            model.built.clear();
            ui.column_table_variable(
                &mut model.columns,
                &mut model.state,
                &model.heights,
                Size::new(240.0, 140.0),
                |row| row as u64,
                |ui, row, _| {
                    model.built.push(row);
                    ui.add(irui_frontends::widget::Button::new(format!("Cell {row}")));
                    if row == 0 {
                        model.slider = ui.slider(model.slider, Style::default()).1;
                    }
                },
            );
        }
    }

    let mut heights = VariableHeightIndex::new(5002, 0.0);
    heights.set_height(0, 1.0);
    heights.set_height(5001, 44.0);
    let mut app = App::<Table>::new(
        Table {
            columns: ColumnLayout::new(vec![ColumnConfig {
                id: "Name".into(),
                width: 150.0,
                frozen: true,
                hidden: false,
            }]),
            state: ColumnTableState::default(),
            heights,
            built: vec![],
            slider: 0.5,
        },
        Size::new(240.0, 140.0),
    );
    app.frame(&FrameInput::default());
    assert_eq!(app.model.built, [0, 5001]);

    app.model.heights = VariableHeightIndex::new(20, 48.0);
    app.frame(&FrameInput::default());
    assert_eq!(app.model.built, [0, 1]);
    let slider = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.role == irui_core::tree::AccessRole::Slider)
        .unwrap();
    app.set_focus_by_id(Some(slider.id));
    for (key, want) in [(KeyAction::PageDown, 0.25), (KeyAction::PageUp, 0.5)] {
        app.frame(&FrameInput {
            key: Some(key),
            ..Default::default()
        });
        assert_eq!(app.model.built, [0, 1]);
        assert!((app.model.slider - want).abs() < f64::EPSILON);
        assert!(app
            .accessibility_tree()
            .iter()
            .any(|node| node.id == slider.id && node.focused));
    }
    let cell = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label == "Cell 0")
        .unwrap();
    app.set_focus_by_id(Some(cell.id));
    app.frame(&FrameInput {
        key: Some(KeyAction::PageDown),
        ..Default::default()
    });
    assert_eq!(app.model.built, [2, 3]);
    app.frame(&FrameInput {
        key: Some(KeyAction::PageUp),
        ..Default::default()
    });
    assert_eq!(app.model.built, [0, 1]);

    app.set_focus_by_id(Some(cell.id));
    app.frame(&FrameInput {
        mouse: Some(Point::new(40.0, 80.0)),
        scroll_y: 96.0,
        ..Default::default()
    });
    assert_eq!(app.model.built, [2, 3]);
    assert!(app
        .accessibility_tree()
        .iter()
        .any(|node| { node.label == "Variable height list" && node.focused }));
    app.frame(&FrameInput {
        key: Some(KeyAction::PageUp),
        ..Default::default()
    });
    assert_eq!(app.model.built, [0, 1]);
}

struct Calendar;
struct Schedule {
    week: CalendarWeek,
    state: CalendarState,
}
impl Program for Calendar {
    type Model = Schedule;
    type Msg = ();
    fn update(_: &mut Schedule, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut Schedule, ui: &mut Ui<'_, ()>) {
        ui.calendar_week(
            &mut model.week,
            &mut model.state,
            Style::default().width(1000.0),
        );
    }
}
#[test]
fn calendar_moves_a_selected_event_between_days_without_losing_duration() {
    let mut week = CalendarWeek::new();
    assert!(week.add(CalendarEvent {
        day: 0,
        start_min: 60,
        duration_min: 30,
        title: "Meeting".into()
    }));
    let mut harness = TestHarness::<Calendar>::new(
        Schedule {
            week,
            state: Default::default(),
        },
        Size::new(1200.0, 700.0),
    );
    assert!(harness.click_text("Pick up Meeting"));
    assert!(harness.click_text("Drop on day 2"));
    assert_eq!(harness.app.model.week.events()[0].day, 1);
    assert_eq!(harness.app.model.week.events()[0].duration_min, 30);
}

#[test]
fn dock_split_renders_both_live_panes_and_has_bounded_cycles() {
    let mut tree = TileTree::new();
    let first = tree.insert(TileNode::Pane {
        title: "Left".into(),
    });
    let second = tree.insert(TileNode::Pane {
        title: "Right".into(),
    });
    let root = tree.insert(TileNode::Linear {
        direction: Direction::Row,
        children: vec![first, second],
        shares: vec![1.0, 1.0],
    });
    tree.set_root(root);
    let harness = TestHarness::<Dock>::new(tree, Size::new(600.0, 400.0));
    assert!(harness.texts().contains(&"Content Left".to_owned()));
    assert!(harness.texts().contains(&"Content Right".to_owned()));
    let mut tree = TileTree::new();
    let root = tree.insert(TileNode::Tabs {
        children: vec![],
        active: 0,
    });
    *tree.get_mut(root).unwrap() = TileNode::Tabs {
        children: vec![root],
        active: 0,
    };
    let cyclic = TestHarness::<Dock>::new(tree, Size::new(600.0, 400.0));
    assert!(cyclic.app.stats.nodes_total < 1000);
}
struct Gantt;
impl Program for Gantt {
    type Model = Vec<GanttTask>;
    type Msg = ();
    fn update(_: &mut Self::Model, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(tasks: &mut Self::Model, ui: &mut Ui<'_, ()>) {
        ui.gantt(tasks, 0.0, 30.0, Style::default().width(600.0));
    }
}
#[test]
fn gantt_progress_uses_live_numeric_input_and_task_identity() {
    let task = GanttTask {
        id: 44,
        label: "Build".into(),
        start: 3.0,
        duration: 10.0,
        progress: 0.25,
    };
    let mut app = App::<Gantt>::new(vec![task], Size::new(700.0, 500.0));
    app.frame(&Default::default());
    let slider = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label == "Build progress")
        .unwrap()
        .id;
    app.frame(&FrameInput {
        access_value: Some((slider, AccessValue::Number(0.75))),
        ..Default::default()
    });
    assert_eq!(app.model[0].progress, 0.75);
    assert_eq!(app.model[0].id, 44);
    assert_eq!(app.model[0].start, 3.0);
}

#[test]
fn resizing_a_nested_dock_split_preserves_preceding_sibling_proportions() {
    let mut tree = TileTree::new();
    let a = tree.insert(TileNode::Pane { title: "A".into() });
    let b = tree.insert(TileNode::Pane { title: "B".into() });
    let c = tree.insert(TileNode::Pane { title: "C".into() });
    let root = tree.insert(TileNode::Linear {
        direction: Direction::Row,
        children: vec![a, b, c],
        shares: vec![1.0, 1.0, 1.0],
    });
    tree.set_root(root);
    let mut app = App::<Dock>::new(tree, Size::new(600.0, 400.0));
    app.frame(&Default::default());
    let label = format!("Dock split {} {}", root.0, b.0);
    let split = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label == label)
        .unwrap()
        .id;
    app.frame(&FrameInput {
        access_value: Some((split, AccessValue::Number(0.75))),
        ..Default::default()
    });
    let TileNode::Linear { shares, .. } = app.model.get(root).unwrap() else {
        panic!("expected split")
    };
    let total: f32 = shares.iter().sum();
    assert!((shares[0] / total - 1.0 / 3.0).abs() < 0.001);
    assert!((shares[1] / (shares[1] + shares[2]) - 0.75).abs() < 0.001);
}

#[test]
fn typed_drop_release_respects_sibling_paint_order_and_floating_clip_escape() {
    #[derive(Default)]
    struct Model {
        drag: DragSession,
        scroll: ScrollAreaState,
        floating: bool,
        memoized: bool,
        delivered: Option<&'static str>,
    }
    struct Targets;
    impl Program for Targets {
        type Model = Model;
        type Msg = ();
        fn update(_: &mut Model, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
            ui.typed_drag_source(
                &mut model.drag,
                DragPayload::new("item", "1"),
                Style::default().height(44.0),
                |ui| ui.label("Source"),
            );
            let active = u64::from(model.drag.is_active());
            let mut target = |ui: &mut Ui<'_, ()>, label: &'static str| {
                if ui
                    .typed_drop_target(&mut model.drag, &["item"], label, Style::default(), |_| {})
                    .is_some()
                {
                    model.delivered = Some(label);
                }
            };
            if model.floating {
                ui.scroll_area(&mut model.scroll, Style::default().height(24.0), |ui| {
                    ui.floating(
                        Point::new(160.0, 140.0),
                        Style::default().size(140.0, 70.0),
                        |ui| target(ui, "Front"),
                    );
                });
            } else if model.memoized {
                ui.memo(1, active, |ui| target(ui, "Front"));
            } else {
                for label in ["Back", "Front"] {
                    ui.column(Style::default().height(0.0), |ui| target(ui, label));
                }
            }
        }
    }
    for (floating, memoized) in [(false, false), (true, false), (false, true)] {
        let mut app = App::<Targets>::new(
            Model {
                floating,
                memoized,
                ..Default::default()
            },
            Size::new(400.0, 300.0),
        );
        app.frame(&Default::default());
        app.frame(&Default::default());
        let center = |r: Rect| Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0);
        let source = center(app.find_rect("Source").unwrap());
        let destination = center(app.find_rect("Drop on Front").unwrap());
        if !floating && !memoized {
            assert!(app.find_rect("Drop on Back").unwrap().contains(destination));
        }
        app.frame(&FrameInput {
            mouse: Some(source),
            mouse_down: true,
            click_edge: true,
            ..Default::default()
        });
        app.frame(&FrameInput {
            mouse: Some(destination),
            mouse_down: true,
            ..Default::default()
        });
        app.frame(&FrameInput {
            mouse: Some(destination),
            ..Default::default()
        });
        assert_eq!(
            app.model.delivered,
            Some("Front"),
            "floating={floating}, memoized={memoized}"
        );
    }
}
