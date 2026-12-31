# IRUI Cookbook

Practical patterns for common desktop, embedded, and headless-tested apps.

To preserve a text field's undo history across tab switches, give it a stable
`ui.key(...)` before rendering it and configure the built app with
`app.set_edit_history_retention(irui::EditHistoryRetention::KeepFrames(60))`.
`KeepAlways` retains hidden state until the app is dropped; `DropImmediately`
is the default. The frame budget counts built frames, not elapsed time.
App code remains responsible for preserving the field's text value.

## 1. Validated Form

Combine `FieldState<T>` (or `Ui::validated_text_input`) with an inline error label:

```rust
fn view(model: &mut Model, ui: &mut Ui<'_, Msg>) {
    let valid = !model.email.trim().is_empty() && model.email.contains('@');
    ui.text_input(&mut model.email, "Email", Style::default());
    if !valid && model.submitted {
        ui.label_styled("Enter a valid email address", Style::default().fg(ui.theme().danger));
    }
    if ui.button("Submit") {
        model.submitted = true;
    }
}
```

## 2. Typed Multi-Screen Routing

Keep a `NavStack<Route>` in your model (`irui_core::router`):

```rust
#[derive(Clone, PartialEq, Eq)]
enum Route { Home, Settings, Detail(u64) }

// Navigate forward:
model.nav.push(Route::Detail(id));
// Navigate back (never pops root):
model.nav.pop();
// Render active route:
match model.nav.current() {
    Route::Home => view_home(model, ui),
    Route::Settings => view_settings(model, ui),
    Route::Detail(id) => view_detail(model, *id, ui),
}
```

## 3. Stale-While-Revalidate Async Queries

Use `Resource<T, E>` (`irui_core::resource`) to preserve prior data while refetching:

```rust
match &model.profile {
    Resource::Idle => ui.label("Not loaded"),
    Resource::Loading(Some(prev)) => ui.label(format!("Refreshing {}...", prev.name)),
    Resource::Loading(None) => ui.label("Loading..."),
    Resource::Ready(profile) => ui.label(&profile.name),
    Resource::Error(err) => ui.label_styled(err, Style::default().fg(ui.theme().danger)),
}
```

## 4. Settings & Theme Toggle

Toggle between light and dark themes while keeping a custom brand accent:

```rust
if ui.button("Toggle theme") {
    let next = ui.theme().toggled();
    ui.set_theme(next);
}
```

## 5. Master-Detail Layout

Render a sidebar list next to a detail pane with `ui.row`:

```rust
ui.row(Style::default().direction(Direction::Row).gap(12.0), |ui| {
    ui.column(Style::default().width(200.0).gap(4.0), |ui| {
        for (i, item) in model.items.iter().enumerate() {
            if ui.button(&item.title) {
                model.selected = i;
            }
        }
    });
    if let Some(active) = model.items.get(model.selected) {
        ui.column(Style::default().gap(6.0), |ui| {
            ui.label(&active.title);
            ui.label(&active.body);
        });
    }
});
```

## 6. Deterministic Headless Testing

Use `TestHarness` with `FakeClock`, `FakeClipboard` / `FakeHttpClient`, and pixel snapshots:

```rust
let mut h = TestHarness::<MyApp>::new(Model::default(), Size::new(640.0, 480.0));
let rect = h.find_access(AccessRole::Button, "Submit").unwrap().rect;
h.click_at(Point::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5));
h.assert_a11y_snapshot("after_submit");
```

## Model-backed widgets

The frontend now consumes the existing core models directly:

- `Ui::variable_scroll` uses `VariableHeightIndex` and `VariableScrollState`,
  building only intersecting rows with stable row keys. Update index heights when
  your measurements/data change; wheel, Home/End, Page Up/Down and native scroll
  actions use pixel offsets. Zero-height rows do not force a linear scan.
- `Ui::dock_tree` renders `TileTree` panes, selectable tabs and live proportional
  split handles. Pane closures receive stable `TileId`s. Recursive input is
  bounded to 64 levels. Edit the tree to move panes between containers.
- `Ui::column_table` renders `ColumnLayout` with aligned headers, hidden/reordered
  columns, pinned leading columns and virtualized rows. The Columns controls
  expose visibility, freeze and ordering to keyboard users. Cell callbacks receive
  stable column IDs, never a display index. State owns horizontal scroll and selection.
- `typed_drag_source` / `typed_drop_target` connect `DragSession` to the existing
  pointer drag/ghost path and labelled pickup/drop buttons for keyboard use.
  Accepted type tags are checked before delivery. A returned `TypedDrop` asks the
  caller to apply the domain mutation; rejected payloads never mutate app data.
- `knob` consumes `KnobState` with rotary pointer, arrow/Home/End and native
  numeric actions. `xy_pad` consumes `XyPadState` with a pointer surface plus
  labelled X/Y numeric controls for keyboard and accessibility.
- `calendar_week` renders `CalendarWeek`, selects events, moves typed events
  between days and edits start times while preserving duration. `gantt` renders
  task bars and edits start, duration and progress in the supplied `GanttTask`s.
- `node_graph` renders `NodeGraph` positions/connections, drags nodes, and exposes
  selection, position and output/input connection controls. Default connection
  controls use port zero; the graph's normal validation prevents duplicate edges
  and self-loops. `NodeGraphState` holds pending selection/connection state.

Keep widget state in the app model and scope repeated widget instances with
stable `Ui::key`/`scope` identities. These APIs update only the model passed into
that widget in response to input; they do not persist or migrate application data.
