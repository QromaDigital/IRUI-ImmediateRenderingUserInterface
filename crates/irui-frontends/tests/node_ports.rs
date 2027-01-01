use irui_core::{core::*, kit_models::*, tree::Kind};
use irui_frontends::{effect::Task, ui::*};
struct Editor;
impl Program for Editor {
    type Model = (NodeGraph, NodeGraphState);
    type Msg = ();
    fn update(_: &mut Self::Model, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
        ui.node_graph(
            &mut model.0,
            &mut model.1,
            Style::default().size(360.0, 180.0),
        );
    }
}
fn editor() -> App<Editor> {
    let graph = NodeGraph {
        nodes: vec![
            GraphNode {
                id: 1,
                title: "Source".into(),
                pos: Point::new(10.0, 10.0),
            },
            GraphNode {
                id: 2,
                title: "Target".into(),
                pos: Point::new(180.0, 10.0),
            },
        ],
        edges: vec![],
    };
    let mut state = NodeGraphState::default();
    state.ports.insert(
        1,
        NodePorts {
            inputs: vec![],
            outputs: vec!["A".into(), "B".into()],
        },
    );
    state.ports.insert(
        2,
        NodePorts {
            inputs: vec!["Dry".into(), "Wet".into()],
            outputs: vec![],
        },
    );
    let mut app = App::<Editor>::new((graph, state), Size::new(600.0, 700.0));
    app.frame(&Default::default());
    app
}
fn click(app: &mut App<Editor>, label: &str) {
    let node = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label == label)
        .unwrap();
    assert!(node.focusable);
    app.frame(&FrameInput {
        access_click: Some(node.id),
        ..Default::default()
    });
}
#[test]
fn named_ports_connect_disconnect_validate_and_cancel() {
    let mut app = editor();
    click(&mut app, "Output Source / B");
    click(&mut app, "Input Target / Wet");
    assert_eq!(
        app.model.0.edges,
        vec![GraphEdge {
            from_node: 1,
            from_port: 1,
            to_node: 2,
            to_port: 1
        }]
    );
    click(&mut app, "Disconnect 1:1 to 2:1");
    assert!(app.model.0.edges.is_empty());
    app.model.1.connecting = Some(1);
    app.model.1.connecting_port = 5;
    app.frame(&Default::default());
    click(&mut app, "Input Target / Dry");
    assert!(app.model.1.error.is_some());
    assert!(app.model.0.edges.is_empty());
    click(&mut app, "Output Source / A");
    app.frame(&FrameInput {
        key: Some(KeyAction::Escape),
        ..Default::default()
    });
    assert!(app.model.1.connecting.is_none());
}
#[test]
fn pointer_sockets_connect_nonzero_ports() {
    let mut app = editor();
    let rect = app
        .arena_snapshot()
        .into_iter()
        .find(|node| node.kind == Kind::Custom)
        .unwrap()
        .rect;
    for x in [90.0, 180.0] {
        app.frame(&FrameInput {
            mouse: Some(Point::new(rect.x + x, rect.y + 46.0)),
            click_edge: true,
            mouse_down: true,
            ..Default::default()
        });
        app.frame(&FrameInput::default());
    }
    assert_eq!(
        app.model.0.edges,
        vec![GraphEdge {
            from_node: 1,
            from_port: 1,
            to_node: 2,
            to_port: 1
        }]
    );
}
