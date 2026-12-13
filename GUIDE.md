# GUIDE.md — IRUI tutorial

## 1. Open a window with `irui::app`

Create a project with stable Rust (use [MSVC on Windows](CONTRIBUTING.md)):

```sh
cargo new counter
cd counter
cargo add irui
```

Replace `src/main.rs` with this counter:

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    irui::app(0_i32, |count, ui| {
        ui.label(format!("Clicked {count} times"));
        if ui.button("Click me") {
            *count += 1;
        }
    })
    .title("Counter")
    .run()
}
```

Run `cargo run` and click **Click me**. `irui::app` keeps the count between
calls to the closure. `ui.button` returns `true` when activated, so you can
update the count right there. Checkboxes and text inputs can edit fields
of a state struct directly:

```rust
ui.checkbox(&mut state.enabled, "Enabled");
ui.text_input(&mut state.name, "Name", irui::Style::default());
```

If you prefer methods, implement `ImmediateApp` on your struct and pass it
to `irui::immediate`. The remaining sections use the runnable [examples](examples)
from the IRUI checkout.

## 2. Messages and update — `examples/counter.rs`

To handle actions in one place instead, have widgets emit messages and
implement `Program::update`. This version runs headlessly and writes a
screenshot instead of opening a window.

```rust
use irui::*;

struct Model { count: i32 }
#[derive(Clone)]
enum Msg { Inc, Dec }
struct CounterApp;

impl Program for CounterApp {
    type Model = Model;
    type Msg = Msg;
    fn update(m: &mut Model, msg: Msg) -> Task<Msg> {
        match msg { Msg::Inc => m.count += 1, Msg::Dec => m.count -= 1 }
        Task::none() // no side effects
    }
    fn view(m: &mut Model, ui: &mut Ui<'_, Msg>) {
        ui.column(Style::default().padding_all(16.0).gap(8.0).grow(1.0), |ui| {
            ui.label(&format!("count: {}", m.count));
            ui.row(Style::default().gap(8.0), |ui| {
                ui.add(Button::new("-").on_press(Msg::Dec));
                ui.add(Button::new("+").on_press(Msg::Inc));
            });
        });
    }
}

let mut app = App::<CounterApp>::new(Model { count: 0 }, Size::new(400.0, 300.0));
app.frame(&FrameInput::default());          // headless: no window needed
app.write_ppm("frame.ppm").unwrap();        // CPU-rendered screenshot
```

`on_press` messages are queued during the view and drained into `update`
**after the whole view completes** (see the ordering contract in
`ARCHITECTURE.md`). Hit-testing uses last frame's rects — `app.find_rect("+")`
in tests finds a button's laid-out rect for simulating clicks.

## 3. Side effects and async work — `examples/effects.rs`

`update` returns a `Task`: work to run after the model changed, whose
result comes back as another message. Return `Task::none()` when there is
nothing to do.

```rust
use std::time::Duration;

fn update(m: &mut Model, msg: Msg) -> Task<Msg> {
    match msg {
        // Blocking I/O runs on a background thread.
        Msg::Open => Task::spawn_blocking(
            || std::fs::read_to_string("notes.txt").map_err(|e| e.to_string()),
            Msg::Opened,
        ),
        Msg::Opened(text) => { m.text = Some(text); Task::none() }
        // Any future: an HTTP client, a channel, a database driver.
        Msg::Refresh => Task::perform(fetch_items(), Msg::Items),
        Msg::Items(items) => { m.items = items; Task::none() }
        // A message to yourself later; no thread involved.
        Msg::Saved => Task::after(Duration::from_secs(2), Msg::HideToast),
        Msg::HideToast => { m.toast = None; Task::none() }
    }
}

// Recurring messages, active only while the model asks for them.
fn subscription(m: &Model) -> Subscription<Msg> {
    if m.playing {
        Subscription::every(Duration::from_millis(100), Msg::Tick)
    } else {
        Subscription::none()
    }
}
```

| Want | Use |
|------|-----|
| several effects at once | `Task::batch([a, b])` |
| cancel in-flight work | `let (task, handle) = task.abortable();` then `handle.abort()` |
| embed a child's tasks | `child_task.map(Msg::Child)` |
| a subscription per list item | `Subscription::every(..).with_key(item.id)` |

Futures are polled on the UI thread by a built-in executor with no runtime
dependency, so they must not block; anything blocking belongs in
`spawn_blocking`. Futures that need a specific runtime, such as Tokio's I/O
types, can run inside `spawn_blocking` with that runtime's `block_on`.

Run `cargo run --locked --example saved_note -- note.txt` for a
complete save flow. It saves a snapshot in the background, keeps edits made
while saving, and finishes a requested save when the window closes. Use one
editor per file. The example reports changes it finds on disk before saving.

`App` folds effect results into the model before the next `view`, so a result
is on screen in the frame that receives it. The windowed and terminal runners
wake for finished work and timers on their own; with nothing in flight
`app.wake_deadline()` is `None` and the app sleeps. Custom hosts call
`app.set_waker(..)` and run a frame when it fires. In tests,
`app.settle(timeout)` runs frames until every task has delivered.

## 4. Reactive signals

```rust
struct Model { tick: Signal<u64>, volume: Signal<f64> }

// in view:
let t = model.tick.get();                    // tracked dependency
ui.label(&format!("tick {t}"));

// elsewhere (timer, worker, another widget):
model.tick.set(42);                          // equal-value set = no-op, no wakeup
model.volume.update(|v| *v = (*v + 0.1).min(1.0));
```

Signals are the *wakeup* trigger (registered wakers request a redraw; the
winit runner sleeps when idle). Whether a frame repaints is decided by the
structural hash of the view output — never by signal deps alone.

## 5. Widgets & virtual lists — `examples/dashboard.rs`

Labels, buttons, checkboxes, sliders (`ui.slider(v, style) -> (changed,
value)`), text inputs, registered images, spacers, progress bars
(`ui.progress(fraction, style)`), custom
widgets (§5), and `ui.virtual_list(total, row_h, scroll, viewport_h,
render_row)` for 100k-row lists that only build a viewport of nodes.

The 12 core widgets: label, button, checkbox, slider, text_input,
text_area, text_editor, progress, image, spacer, virtual_list, custom —
plus column/row/grid containers.

For a fixed-height list with its own viewport, keep a
`ScrollController::new(row_height)` in the model. Wheel over the viewport,
or press Page Up/Down while the list or a row control has focus. Call
`scroll.scroll_to_row(index)` before drawing to reveal an item. For example:

```rust
ui.virtual_scroll(&mut scroll, rows.len(), 240.0,
    |i| rows[i].id,
    |id| index_by_id.get(&id).copied(),
    |ui, i, _| ui.label(&rows[i].name),
);
```

The viewport builds only whole visible rows. Unique item IDs keep keyboard
focus on the same row after sorting, even if that row moved out of view.
The index callback is only used when the focused item's old index no longer
matches. Each row's contents must fit the controller's row height.

### CPU raster images

For already-decoded images, `irui::render::CpuRenderer::blit_rgba8` composites
tightly packed RGBA8 pixels directly into a CPU framebuffer. It validates the
source and clips writes to the visible bounds without an intermediate buffer.
Use the registered image API and `ui.image()` to include an image in the
scene shared by CPU and GPU renderers.

## 6. Custom widgets

```rust
struct Dial { on: bool }
impl CustomWidget for Dial {
    fn measure(&self, _avail: Size) -> Size { Size::new(48.0, 48.0) }
    fn paint(&self, rect: Rect, out: &mut Vec<DisplayItem>) {
        let color = if self.on { Color::from_hex(0x22cc66) } else { Color::from_hex(0xcc3344) };
        out.push(DisplayItem::Rect { rect, color, radius: 8.0, border: None });
    }
    fn damage_key(&self) -> u64 { self.on as u64 }   // repaint when this changes
    fn accessibility(&self) -> Option<AccessInfo> {
        Some(AccessInfo { role: AccessRole::Button, label: "dial".into() })
    }
}
// in view:
if ui.custom(Box::new(Dial { on: m.on }), Style::default()) { m.on = !m.on; }
```

Pressing the widget captures the pointer: drag events (`ev.dragging`)
arrive even outside its rect until `ev.released`.

## 7. Window runners and GPU fallback — `examples/windowed.rs`

`window` is a default feature, so these need no extra flags unless you
built with `default-features = false`. Sizes are logical pixels: the window
follows the display's scale factor. The counter's `.run()` calls
`irui::run` (see `examples/happy_path.rs`): with `softbuffer` also enabled it probes
for a GPU at startup and falls back to the CPU runner automatically;
with only `window`, it runs the wgpu runner directly.

```sh
cargo run --release --features window,softbuffer --example happy_path
cargo run --release --features window --example windowed
IRUI_SMOKE_SECONDS=8 cargo run --release --features window --example windowed  # self-terminating smoke run
```

`run_windowed::<P>(model, title, size)` drives `App::frame_with` from winit
events and presents the wgpu scene. Headless equivalent:
`--features window --example gpu_smoke` renders offscreen and asserts GPU
pixels match the CPU renderer.

## 8. Real fonts — `shaped-text` feature

```rust
#[cfg(feature = "shaped-text")]
app.set_text_system(std::rc::Rc::new(CosmicTextSystem::new()));
```

The windowed runners install `CosmicTextSystem` when the default
`shaped-text` feature is enabled. It measures text with cosmic-text and
rasterizes shaped runs with swash for the CPU and GPU renderers. Shaping
handles kerning, ligatures, bidirectional text, and font fallback. Emoji
use monochrome coverage tinted by the text color.

Headless apps can install the text system with the code above. Without
a text system, IRUI uses its built-in ASCII bitmap font.

## 9. Identity in dynamic layouts

Ids exclude dynamic text by design. When siblings insert/remove around a
widget whose identity must survive (focus, capture):

```rust
ui.scope("form", |ui| { ui.text_input(&mut m.name, "name", Style::default()); });
ui.key(42); ui.button("target");   // next widget only
```

## 10. More features

- **Signal-bound widgets**: `label_signal` / `checkbox_signal` /
  `slider_signal` — retained nodes mutated in place from signals without
  `get()` reads in the view (fine-grained path).
- **Fine-grained regions**: `ui.reactive(key, |ui| ..)` records the
  signals the closure reads with `get()`. On later frames the closure
  runs only if one of those signals changed or input reaches a widget
  inside it (click, drag, wheel, accessibility action, keys while it has
  focus); otherwise the previous nodes are reused. Read model fields
  that change through `ui.memo(key, inputs, |ui| ..)` instead, which adds
  an explicit `inputs` hash to the same rules. Regions nest, and an
  unchanged outer region skips its inner ones. The built-in layout can
  reuse a region's nodes and local rectangles without copying its children
  into the frame tree. Pointer hover still follows each button's bounds,
  including visible overflow. Use `.clip()` to limit painting to a container.
  `Stats::memo_hits` and `memo_misses` count reuses and rebuilds; see
  `examples/bench_reactive.rs`.
- **Focus**: text widgets auto-focus the first focusable, click-to-focus,
  Tab/BackTab cycles; editing only applies to the focused widget.
- **Text editing**: `text_editor` (cursor, arrows/Home/End/Delete, IME
  composition preview + commit), `text_rope_editor` (feature `rope`),
  wrapped labels, clipboard paste via `FrameInput::paste`.
- **CPU-only window**: `run_windowed_cpu` (feature `softbuffer`) —
  `examples/windowed_cpu.rs`; terminal output via `TerminalDevice`.
- **Real editor app**: `examples/editor.rs` (gutter, wrapping, paste,
  saved document + PPM screenshot output).
- **Animations**: `Spring`/`Easing`/`Keyframes` in [irui-core](crates/irui-core/src/anim.rs), driven by
  `App::wake_in` — `examples/animation.rs`.
- **Debugging**: `App::debug_tree()` inspector dump, `TestHarness`
  headless driver, `App::accessibility_tree()` (+ AccessKit conversion).

## Next steps

- [Testing](TESTING.md) covers simulated input and pixel assertions.
- [Architecture](ARCHITECTURE.md) describes the extension seams and invariants.
- The optional `mcp` feature builds the `irui` CLI and its stdio MCP server. Use `irui inspect --json` for demo diagnostics or `irui render PATH` for a local PPM. Build an app with the `automation` feature and run it with `IRUI_AUTOMATION=1` to let `irui mcp --attach ADDR` drive it (see [docs/cli.md](docs/cli.md#drive-a-running-app)).
