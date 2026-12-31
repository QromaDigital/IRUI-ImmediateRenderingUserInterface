use irui_core::{core::*, tile_layout::*};
use irui_frontends::{effect::Task, ui::*};
struct Model {
    tree: TileTree,
    state: DockState,
    windows: Vec<TileTree>,
    reject: bool,
}
struct Workspace;
impl Program for Workspace {
    type Model = Model;
    type Msg = ();
    fn update(_: &mut Model, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
        ui.dock_workspace(
            &mut model.tree,
            &mut model.state,
            Style::default().size(600.0, 300.0),
            |tree| {
                if model.reject {
                    Err("Window capacity reached".into())
                } else {
                    model.windows.push(tree);
                    Ok(())
                }
            },
            |ui, _, title| {
                ui.label(format!("Content {title}"));
            },
        );
    }
}
fn model() -> Model {
    let mut tree = TileTree::new();
    let a = tree.insert(TileNode::Pane { title: "A".into() });
    let b = tree.insert(TileNode::Pane { title: "B".into() });
    let c = tree.insert(TileNode::Pane { title: "C".into() });
    let tabs = tree.insert(TileNode::Tabs {
        children: vec![a, b],
        active: 0,
    });
    let other = tree.insert(TileNode::Tabs {
        children: vec![c],
        active: 0,
    });
    let root = tree.insert(TileNode::Linear {
        direction: Direction::Row,
        children: vec![tabs, other],
        shares: vec![1.0, 1.0],
    });
    tree.set_root(root);
    Model {
        tree,
        state: Default::default(),
        windows: vec![],
        reject: false,
    }
}
fn click(app: &mut App<Workspace>, label: &str) {
    let id = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label == label)
        .unwrap()
        .id;
    app.frame(&FrameInput {
        access_click: Some(id),
        ..Default::default()
    });
}
#[test]
fn moves_tabs_between_groups_reorders_and_detaches_without_losing_panes() {
    let mut app = App::<Workspace>::new(model(), Size::new(900.0, 1400.0));
    app.frame(&Default::default());
    click(&mut app, "Pick up pane A");
    click(&mut app, "Drop on After C");
    assert!(
        matches!(app.model.tree.get(TileId(4)),Some(TileNode::Tabs{children,active:1}) if children==&vec![TileId(2),TileId(0)])
    );
    click(&mut app, "Pick up pane A");
    click(&mut app, "Drop on Before C");
    assert!(
        matches!(app.model.tree.get(TileId(4)),Some(TileNode::Tabs{children,..}) if children==&vec![TileId(0),TileId(2)])
    );
    app.model.reject = true;
    click(&mut app, "Undock A");
    assert!(app.model.tree.get(TileId(0)).is_some());
    assert!(app.model.state.error.is_some());
    app.model.reject = false;
    click(&mut app, "Undock A");
    assert!(app.model.tree.get(TileId(0)).is_none());
    assert_eq!(app.model.windows[0].root(), Some(TileId(0)));
}
#[test]
fn invalid_model_moves_do_not_mutate_and_detach_cleans_empty_groups() {
    let mut state = model();
    let before = state.tree.clone();
    assert!(!state.tree.move_pane(TileId(3), TileId(4), true));
    assert_eq!(state.tree, before);
    state.tree.detach_pane(TileId(2)).unwrap();
    assert!(state.tree.get(TileId(4)).is_none());
    assert!(
        matches!(state.tree.get(TileId(5)),Some(TileNode::Linear{children,shares,..}) if children.len()==1 && shares.len()==1)
    );
}
