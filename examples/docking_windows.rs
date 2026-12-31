//! Dock tab movement and tear-off into actual OS windows.
use irui::{core::*, tile_layout::*, ui::*, window::*, MultiWindowApp, WindowCommands};
struct Model {
    tree: TileTree,
    state: DockState,
    commands: WindowCommands<Model>,
}
struct Workspace;
impl Program for Workspace {
    type Model = Model;
    type Msg = ();
    fn update(_: &mut Model, _: ()) -> irui::Task<()> {
        irui::Task::none()
    }
    fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
        let commands = model.commands.clone();
        ui.dock_workspace(
            &mut model.tree,
            &mut model.state,
            Style::default().size(600.0, 300.0),
            |tree| {
                commands
                    .open(
                        WindowConfig::new("Detached dock", Size::new(700.0, 700.0)),
                        Model {
                            tree,
                            state: Default::default(),
                            commands: commands.clone(),
                        },
                    )
                    .map(|_| ())
                    .map_err(str::to_owned)
            },
            |ui, _, title| {
                ui.heading(title);
                ui.label("Move this pane between tab groups or undock it.");
            },
        );
        if ui.button("Close workspace") {
            ui.request_exit();
        }
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = MultiWindowApp::<Workspace>::new();
    let commands = app.commands();
    let mut tree = TileTree::new();
    let a = tree.insert(TileNode::Pane {
        title: "Editor".into(),
    });
    let b = tree.insert(TileNode::Pane {
        title: "Console".into(),
    });
    let c = tree.insert(TileNode::Pane {
        title: "Inspector".into(),
    });
    let left = tree.insert(TileNode::Tabs {
        children: vec![a, b],
        active: 0,
    });
    let right = tree.insert(TileNode::Tabs {
        children: vec![c],
        active: 0,
    });
    let root = tree.insert(TileNode::Linear {
        direction: Direction::Row,
        children: vec![left, right],
        shares: vec![1.0, 1.0],
    });
    tree.set_root(root);
    commands.open(
        WindowConfig::new("Dock workspace", Size::new(900.0, 900.0)),
        Model {
            tree,
            state: Default::default(),
            commands: commands.clone(),
        },
    )?;
    app.run(|_, _| CloseDecision::Allow)
}
