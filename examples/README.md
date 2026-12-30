# IRUI examples

Run the commands below from the repository root. Start with
`cargo run --locked --example quickstart` for a counter window or
`cargo run --locked --example counter` to write `target/counter.ppm`
headlessly.

## Studio

Run `cargo run --locked --example studio` to explore a 10,000-service table,
sortable headers, resizable panes, row context menus and an inspector.
Add `-- --headless` to check sorting, the row menu and the idle skip gate.
Add `-- --screenshots` to render `target/studio-dark.ppm` and
`target/studio-light.ppm` with shaped text.

## To-do app

Run `cargo run --locked --example todo` to add tasks, reorder them, filter the
list and switch themes. The app saves each change to a Markdown task list
on a background thread. Open a given task list in one instance at a time.

## Desktop panels

Run the [two-pane layout demo](panels.rs) with
`cargo run --locked --features window --example panels -- --layout panels.layout`.
Drag the divider, choose which panels are open, and click **Save layout**.
Reopen with the same file to restore the layout.
Click **Reload layout** to apply edits to the file. An invalid or unreadable
file leaves the current layout intact. To validate the file without opening a
window, run `cargo run --locked --example panels -- --check-layout panels.layout`.

## Widgets and themes

`cargo run --locked --example widgets` opens the gallery. Add `-- --screenshots` to render both themes to PPM. See [docs/WIDGETS.md](../docs/WIDGETS.md) for each widget's status.

## Component workbench

Run `cargo run --locked --features window,clipboard --example gallery` for a
native preview with **Copy Rust snippets**. If the clipboard is unavailable,
copy the snippets from the [example source](gallery.rs). For a headless
preview, run `cargo run --locked --no-default-features --example gallery` to write `target/gallery.ppm`.
Add `accesskit-winit` to the windowed features to try native assistive technology.

The workbench previews a 100,000-row list that builds four editors at a time.
Try **Wide**, **Narrow**, and **Large text**. Edit a row and swap row pairs to
see the edit and keyboard focus follow the row. Wheel over the list or focus
a row and press Page Up/Down. **Reset scenario** restores the starting state.

**Move marker** runs a spring. **Reduce motion** makes it snap to the same
position. The **Last interaction** panel reports focus, CPU frame time,
layout cache hits, and repaint area after input or a window resize.
See the [virtual list guide](../GUIDE.md#5-widgets--virtual-lists--examplesdashboardrs).

## Read-only data grid

Run `cargo run --locked --features window,clipboard --example data_grid` to
explore 100,000 synthetic inventory records. Activate a header to sort by one
column. Shift+click or Shift+Enter adds a sort key or reverses it in place.
Use the sliders or width buttons to resize columns. Use Tab and Enter to
operate the width buttons, select a cell, or page through the grid.
**Copy row as TSV** copies the selected record in column order.
The example keeps selection by record ID across sorts and builds only 10 rows
at a time. For a headless preview, run it with `--no-default-features` to write
`target/data-grid.ppm`.

## Complete examples index

| Example | Features | Description |
|---|---|---|
| [`animation.rs`](animation.rs) | default | Spring animation driven headlessly. |
| [`app_kit.rs`](app_kit.rs) | default | File tree, command palette, toasts, undo/redo, and translated text working together. |
| [`autoupdate_demo.rs`](autoupdate_demo.rs) | `autoupdate` | Headless-testable auto-update demo (`UpdateController`, `update_banner`). |
| [`bench.rs`](bench.rs) | default | Headless frame-cost benchmark (~250-node tree). |
| [`bench_document.rs`](bench_document.rs) | default | Input latency in a virtualized 100,000-line document. |
| [`bench_files.rs`](bench_files.rs) | default | Replay a newline-delimited file inventory (see `PERF.md`). |
| [`bench_large.rs`](bench_large.rs) | default | Large-tree ceiling measurement (10,000 flat labels). |
| [`bench_native.rs`](bench_native.rs) | `window` (+ `softbuffer`) | Unpaced start-to-start frame cadence through the native winit runner. |
| [`bench_reactive.rs`](bench_reactive.rs) | default | Fine-grained signals benchmark (`Ui::reactive` savings on large lists). |
| [`bench_table.rs`](bench_table.rs) | `--no-default-features` | Headless `Table` scrolling at three dataset sizes. |
| [`bench_text_view.rs`](bench_text_view.rs) | default + `rope` | Shaped editor replay benchmark. |
| [`bench_workloads.rs`](bench_workloads.rs) | default | Headless dashboard, input, resize, animation, and churn workloads. |
| [`counter.rs`](counter.rs) | default | Elm counter rendered headlessly to `target/counter.ppm`. |
| [`dashboard.rs`](dashboard.rs) | default | Flex rows/columns, sidebar, cards, slider, checkboxes, text input. |
| [`data_grid.rs`](data_grid.rs) | `window,clipboard` | Read-only 100k-row inventory grid with multi-sort and TSV copy. |
| [`editor.rs`](editor.rs) | default (+ `shaped-text`) | Text-editor app. |
| [`effects.rs`](effects.rs) | default | Side effects from `update`: background file load, async task, toast, stopwatch. |
| [`from_egui.rs`](from_egui.rs) | default | egui's `hello_world` ported line for line (see `docs/migrating/from-egui.md`). |
| [`from_iced.rs`](from_iced.rs) | default | Iced's counter in both `irui::application` and `Program` styles. |
| [`gallery.rs`](gallery.rs) | `window,clipboard` | Native component workbench with copyable Rust snippets. |
| [`gpu_smoke.rs`](gpu_smoke.rs) | `window` | Offscreen wgpu proof comparing GPU readback against CPU renderer. |
| [`happy_path.rs`](happy_path.rs) | `window` | Minimal windowed app via `irui::run`. |
| [`liveview_counter/`](liveview_counter/) | see subfolder | Browser LiveView counter demo. |
| [`panels.rs`](panels.rs) | `window` | Two-pane layout demo with persistent layout save/reload. |
| [`quickstart.rs`](quickstart.rs) | `window` | Minimal README quickstart window with a clickable button. |
| [`saved_note.rs`](saved_note.rs) | `window` (optional) | Edit and save a local UTF-8 note without blocking the UI. |
| [`studio.rs`](studio.rs) | default | Desktop developer tool with 10k-row table, panes, context menus, inspector. |
| [`todo.rs`](todo.rs) | default | To-do app persisting to a Markdown task list on a background thread. |
| [`tui_counter.rs`](tui_counter.rs) | `tui` | Terminal counter over crossterm + ANSI cells. |
| [`widgets.rs`](widgets.rs) | default | Widget gallery in light and dark themes. |
| [`win32_native.rs`](win32_native.rs) | `win32` | Quickstart counter on real Win32 controls (Windows only). |
| [`windowed.rs`](windowed.rs) | `window` | Real GPU window (winit + wgpu). |
| [`windowed_cpu.rs`](windowed_cpu.rs) | `window,softbuffer` | Zero-GPU window via softbuffer. |
