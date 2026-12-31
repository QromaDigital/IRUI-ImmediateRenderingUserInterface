# IRUI Cookbook

Practical patterns for common desktop, embedded, and headless-tested apps.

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
GPU/CPU runners remain available; this multi-window API uses CPU presentation.
See `examples/multi_window.rs` for dynamic tool windows and close confirmation.
