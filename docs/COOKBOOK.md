# IRUI Cookbook

Practical patterns for common desktop, embedded, and headless-tested apps.

Use `ui.dock_workspace` with `DockState` for pointer and keyboard pane movement.
Pick up a pane and drop before/after another tab or into a tab group. Undock calls
the host callback with an independent pane tree and removes the pane when the
callback returns `Ok`. `WindowCommands::open` only queues creation. For queued
creation, use the deferred API: the `docking_windows` example uses
`dock_workspace_deferred` with `WindowCommands::open_with_result` to wait for
the native window and presenter. If creation fails, the source keeps the pane
and shows the error.
Stable TileId values remain application content keys; share pane data explicitly
between windows using signals or your existing model store.

`NodeGraphState::ports` maps node IDs to `NodePorts { inputs, outputs }` labels.
Missing entries retain one input/output for compatibility; explicit empty lists
create source-only or sink-only nodes. Up to 256 sockets per direction are drawn
and interactive. Click an output socket then an input, or use the corresponding
focusable named buttons. Escape cancels; Disconnect buttons remove edges.
Connections validate live port indexes and reject missing nodes/self-links with
a visible error. Edges retain their actual port indexes and socket positions.

LiveView transports use the `IRUF` semantic envelope around the existing `IRUI`
arena patch. `BrowserFrame` carries real control roles, checked/mixed states,
disabled flags, numeric domains and ordinary editor values independently of
layout kinds. IRUF v5 adds explicit modality for the active `Ui::modal`
and ownership for its floating layers. Frames without modal metadata retain
the older encoding. Password values remain server-side: browser password editors
start empty and replace the stored value when edited. See the WebSocket counter
example and its Chromium regression for a complete transport integration.
For background work, register `WebApp::set_waker` with the transport event loop,
wait until that callback or `WebApp::wake_deadline`, then call `pump` and drain
clients. `take_pending` also pumps due work; idle pumps do not run views. The
WebSocket example includes the full sleeping driver and outbound publisher.

Rich paragraphs use `ui.rich_label(&rich)` to wrap at the parent's declared
width or the viewport. In a computed-width pane, pass its available content
width to `ui.rich_label_wrapped(&rich, width)`. Span colours, sizes, emphasis,
underlines and strikethroughs are preserved across line breaks. Links return
`Some(url)` when clicked or activated by keyboard; the app decides how to open
it. Bold and italic are portable synthetic emphasis, with unchanged advances,
rather than automatic selection of another font face.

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

Use `column_table_variable` with a `VariableHeightIndex` when a table needs
both per-row heights and frozen or reorderable columns.

## QR content

Enable the optional `qr` feature. Encode content once with
`irui::qr::QrCode::encode_text(content, accessible_description)?`, store the result
in the model, and render `ui.qr_code(&code, Style::default().size(240.0, 240.0))`.
The encoder uses QR Model 2 with medium error correction; the widget supplies a
four-module white quiet zone and black modules. Re-encode when content changes,
handle capacity errors, and provide at least `code.modules().size() + 8` logical
pixels in each dimension. Keep the description useful without repeating secrets
encoded in the payload. `examples/qr_code.rs` writes a complete CPU frame.
The optional qrcodegen dependency is MIT licensed; core QrBuffer stays dependency free.

## Coordinated native windows

With `softbuffer`, construct `MultiWindowApp::<Program>::new()` and clone its
`commands()` handle into models. `commands.open(WindowConfig, model)` reserves a
stable `window::WindowId`; `run(on_close)` creates the queued OS windows and
processes later open, close, focus and resize requests on the UI thread. Return
`CloseDecision::Prevent` from the close callback to keep a window open.

Each window owns an independent `App`, focus, clipboard/IME bridge, accessibility
adapter and software surface. Models can share `Signal`s for coordinated views.
Closing one window keeps its siblings running; the final close ends the event
loop. Commands are capped at 64 and windows at 16. Handles are weak references
and stop accepting commands after the host exits. The existing single-window
GPU/CPU runners remain available. For coordinated GPU windows, pass the same
application and close callback to `run_multi_window_gpu` with a fallback
policy.
See `examples/multi_window.rs` for dynamic tool windows and close confirmation.

### Wheel input and shortcuts in LiveView

`text_area` and the multiline field editors use a browser `textarea`, including
when empty. The IRUF v4 semantic frame carries the multiline flag and tab
roles. The decoder also accepts v1–v3 frames.

Pass `captureWheel: true` to `IruiLiveViewClient` for a WebSocket surface
whose scrolling is managed by Rust. The browser sends logical wheel
coordinates and deltas in an `IRUW` v1 frame. The browser keeps default
behavior for its form controls and zoom gestures.

Set `captureShortcut: event => ...` to select the app shortcuts that
should suppress browser defaults. The `IRUK` v1 frame carries modified
characters or F1–F12, the modifier bits, and the repeat bit. Match these
in Rust with `ui.shortcut` or `ui.function_key`. Browser editors keep
their local keyboard behavior. Both options default to browser behavior
and require a server that handles the corresponding messages.

### Custom graphics in LiveView

The WebApp driver sends custom Rust widget paint as bounded RGBA canvases
inside an IRUG v1 envelope around the existing IRUF semantic frame. QR modules,
knobs, XY pads and graph geometry therefore use the same CPU paint operations in
the browser. Up to 4,096 images share 262,144 raster pixels per frame.
The driver lowers raster resolution when an image exceeds 1,024 pixels per
side or the frame exceeds the pixel budget. Layout and pointer coordinates
stay in logical pixels. For frames with more than 64 images, use a client
that supports the expanded image count. Raster transport favors
compatibility over bandwidth, so large/rapid canvases belong in the local GPU
runner. Images and removals accompany metadata-only updates as well as layout
changes. Plain IRUI/IRUF frames remain readable. Rust LiveView renders the same
images as generated BMP data URLs without scripts.

The browser draws canvases, forwards bounded widget-local pointer press/move/
release frames (IRUP v1), and retains pointer capture on the stable root while
patches replace canvas elements. One authenticated client owns a pointer gesture;
disconnecting releases it. Custom numeric controls retain native range inputs for
keyboard/accessibility and show a focus outline over the visual. Companion graph
port/coordinate controls remain available. Pixel rendering does not download or
execute widget code. The WebSocket counter includes real QR/knob graphics and a
Chromium regression covering pixels, keyboard, dragging and shared updates.

Registered `ui.image` assets are projected to native and LiveView hosts
alongside custom graphics. Hosts receive bounded RGBA
pixels from the application image store; asset keys are not interpreted as browser
URLs. The browser also renders unregistered HTTP(S) URLs and explicit
relative paths as images, using the widget's alt text. It uses native
progress elements, and places the activator for a composite control
beside its nested controls so browsers preserve their DOM parents.
Image rasters respect the original painted size. For native hosts,
`App::projected_images` and `App::projected_images_where` apply inherited opacity
and blend against the raster clear color. Embedding native hosts should use
the accessible projector and install the rasters through
`NativeHost::set_custom_image`. The opaque raster budget applies to both
image and custom-widget projection.

WebApp sends straight-alpha RGBA pixels without node opacity baked in.
The browser composites the pixels over the scene and applies each node's
opacity through CSS. A parent's opacity also affects its descendants.
