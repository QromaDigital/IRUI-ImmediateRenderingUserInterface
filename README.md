<h1><img src="docs/images/banner.png" alt="IRUI, immediate-mode UI for Rust"></h1>

[![Rust checks](https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/actions/workflows/check.yml/badge.svg)](https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/actions/workflows/check.yml)
[![crates.io](https://img.shields.io/crates/v/irui.svg)](https://crates.io/crates/irui)
[![docs.rs](https://docs.rs/irui/badge.svg)](https://docs.rs/irui)
[![MSRV 1.96](https://img.shields.io/badge/MSRV-1.96-orange.svg)](#minimum-supported-rust-version)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

IRUI is an immediate-mode Rust UI library with retained layout and damage
tracking. Write a plain `view` function. The desktop runner sleeps between
wakeups, and an unchanged tree skips layout and paint. When pixels change,
the CPU renderer repaints the damaged rectangles.

<p>
<img src="embedded/screenshots/thermostat.png" width="240" alt="Thermostat in the simulator, with room temperature, target, fan and backlight controls">
<img src="embedded/screenshots/damage-tick.png" width="240" alt="The same thermostat with only the temperature label and progress bar highlighted in magenta">
</p>

The [embedded thermostat](embedded/README.md#numbers) sends **0 pixels while
idle**. The temperature update shown in magenta sends **8,232 of 76,800
pixels (11%)**. The simulator and emulated Cortex-M4 agree on every frame.

- **One scene.** Draw with `wgpu`, CPU rendering through `softbuffer`, or a
  bare-metal strip renderer on top of a dependency-free `no_std` core. The
  STM32F411 firmware uses 117.9 KiB of flash, including the antialiased font.
  The demo uses a 15 KiB strip buffer and peaked at 16.6 KiB of heap in
  QEMU. [Embedded demo](embedded/README.md)
- **Headless tests and live automation.** Exercise clicks and keys through
  `TestHarness` and assert pixel or accessibility snapshots. Start an app
  built with `automation` using `IRUI_AUTOMATION=1` to drive it with
  `irui mcp --attach`. [Testing](TESTING.md) · [CLI and MCP](docs/cli.md#drive-a-running-app)

## See it

![IRUI Studio showing a sorted 10,000-service table, a row context menu and a split inspector](docs/images/studio-dark.png)

Run `cargo run --locked --example studio` to sort and filter 10,000 services,
resize the panes, right-click a row or switch themes. [Studio source](examples/studio.rs) · [Light theme](docs/images/studio-light.png)

See the [to-do demo](docs/images/todo-demo.gif) for drag and drop and the
[widget gallery](docs/WIDGETS.md) for the built-in controls in both themes.

## Quickstart

Use Rust 1.96 or newer. Add `irui` to a new project and put this in `src/main.rs`:

```sh
cargo new counter
cd counter
cargo add irui
```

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

Run `cargo run` to open the window. To scaffold an app with a headless test
and no pasted code, install the CLI:

```sh
cargo install irui --locked --no-default-features --features mcp
irui new demo
cd demo
cargo run
```

The CLI also offers Elm, dashboard and TUI templates. [CLI guide](docs/cli.md)

## Coming from egui or Iced?

- **egui style.** Mutate state inside a view closure with `irui::app`, or
  implement `ImmediateApp` on a struct. [egui migration guide](docs/migrating/from-egui.md)
- **Iced style.** Pass state, update and view functions to `irui::application`.
  The builder accepts subscriptions and the update function can return
  effects. [Iced migration guide](docs/migrating/from-iced.md)

## Performance

[Download the comparison workbook](docs/benchmarks/irui-0.2.0-benchmarks.xlsx) · [Method and raw runs](docs/benchmarks/README.md)

| Windows 60-row fixture | Median per frame | Timed work |
| --- | ---: | --- |
| IRUI with shaped text | **81.7 µs** | CPU paint of damaged pixels |
| IRUI with shaped text | **237.6 µs** | Forced full CPU repaint |
| Slint 1.19.1 | **262.2 µs** | Software paint to a reused buffer |
| egui 0.38 | **304.3 µs** | Layout through tessellation |
| Iced 0.14 with tiny-skia | **2,458.3 µs** | Forced full CPU repaint with shaped text |

Iced's forced full CPU repaint took **10.3×** as long as IRUI's in the
[Windows shaped-text run](docs/benchmarks/README.md#windows-shaped-text-framework-rerun)
on a Ryzen 5 2600. The [corrected Debian rerun](https://github.com/QromaDigital/IRUI-compare-bench/blob/7f77450fd75a8a1d9a6391711d5cb197a4a1e0e4/README.md#iced-forced-full-repaint-corrected-rerun)
on an EPYC 9V74 measured **2.3×** (707.2 vs 303.1 µs). Both reset Iced's
draw list every frame and exclude window presentation. The machines and
sampling schedules differ, so each ratio applies only to its own run.

On a GTX 1070, IRUI, eframe, and Iced had similar native wgpu frame cadence.
GPUI's Direct3D 11 path recorded shorter callback intervals and the lowest
working set. IRUI had the smallest stripped executable in this fixture.
[Native GPU results](docs/benchmarks/README.md#windows-native-gpu-framework-comparison)

The headless virtual table built at most 13 rows at a time, from 1,000 to
100,000 logical rows. Its median p50 was 188–189 µs across those dataset
sizes. [Table scale measurements](docs/benchmarks/README.md#virtual-table-scale)

In a separate 60-row Linux Xvfb run, IRUI, egui and Iced all measured 0.00%
CPU during 10 seconds of untouched idle. Moving the pointer across empty
space at 60 Hz used 0.5%, 151% and 0.7% of one core, respectively. egui's
OpenGL rendering ran through Mesa in software on this host. Treat its CPU
figure as specific to that setup. [Linux window measurements](docs/benchmarks/README.md#linux-xvfb-idle-and-pointer-input)

## Cargo features

The default features are `window`, `accesskit-winit`, `shaped-text`,
`clipboard`, and `grapheme`. For a headless, terminal, or embedded build,
depend on
`irui = { version = "1.0", default-features = false }` and add back what you
need. Commonly used features:

| Feature | Adds |
| --- | --- |
| `window` (default) | Native windows (winit), the wgpu GPU renderer and HiDPI scaling |
| `shaped-text` (default) | Unicode shaping and glyph rasterization from system fonts (cosmic-text) |
| `softbuffer` | A CPU-rendered window for machines without a usable GPU |
| `accesskit`, `accesskit-winit` (default) | Accessibility tree conversion and live platform accessibility |
| `clipboard` (default), `file-dialog` | OS clipboard and native file dialogs |
| `grapheme` (default) | Moves and deletes whole grapheme clusters in text fields |
| `svg-icons`, `png-output` | Small rasterized SVG icons; PNG screenshots for the CLI |
| `automation` | A loopback endpoint (`IRUI_AUTOMATION=1`) that tests and AI agents use to drive a running app |
| `mcp` | The `irui` CLI and its [MCP server](docs/cli.md), which can attach to any app built with `automation` |
| `persist` | Save app state as JSON in the platform config folder ([app kit](docs/APP_KIT.md)) |
| `autoupdate`, `autoupdate-http`, `autoupdate-delta` | Opt-in signed auto-updates (channels, staged rollouts, revocation, delta patching, offline & multi-file packages, crash rollback; [packaging & auto-updates](docs/AUTOUPDATE.md)) |

Experimental backends and optional plugins documented in [Cargo.toml](Cargo.toml):
`win32` (native Win32 controls via `irui::run_native`), `tui` (terminal runner),
`taffy-layout` (alternative flex/grid solver), `ui-events`, `tiny-skia`, and
`vello-cpu`.

## Platform maturity

Desktop GPU and CPU rendering, the core, the headless test harness, and the
embedded simulator and QEMU demo are the primary targets. Physical STM32
verification remains pending. Date and color pickers are available through
`ui.date_picker` and `ui.color_picker`.

- **Coordinated desktop windows**: CPU and GPU runners manage independent
  window state, shared signals, resize and close requests. GPU recovery can
  switch an affected window to CPU when `softbuffer` is enabled. See
  [backend entry points](docs/BACKENDS.md) and the `multi_window` example.
- **Native OS controls**: Win32, GTK, AppKit and UIKit have platform event-loop
  runners. Native controls retain platform behavior; custom widgets use bounded
  raster canvases and pointer input. Numeric canvases expose platform-specific keyboard or accessibility actions.
  Other custom canvases can use companion controls. Apple runtime validation is manual and has not yet been
  performed. See [native backends](docs/NATIVE_OS_BACKENDS.md).
- **Browser LiveView (`web`)**: a Rust application sends bounded binary patches,
  control semantics and custom graphics to a JavaScript client over WebSockets.
  Input, reconnect/resync and background effects are wired in the
  [counter application](examples/liveview_counter/README.md). This is a
  server-driven application, not a standalone browser/Wasm runner.
- **Terminal (`tui`)** supports emphasis, clipping and cell-quantized graphics;
  a terminal cannot reproduce desktop pixels. Alternative CPU devices
  (`tiny-skia`, `vello-cpu`) use the reference CPU renderer for unsupported
  scene content. These backends and the HTML subset remain experimental.

These descriptions refer to the repository source; check the version of any
published crate before depending on newer APIs.

## Graphics APIs and power use

The GPU path is wgpu, which picks Vulkan, Direct3D 12 or Metal; IRUI has no
OpenGL code of its own. Idle CPU use is measured, including against Slint.
Battery life is not. [Backends, OpenGL versions and idle results](docs/BACKENDS.md)

## Platform and text behavior

Windowed apps use system fonts by default. The CPU and GPU renderers
shape text runs for kerning, ligatures, and font fallback. Glyphs use
single-channel coverage, including emoji. The GPU atlas has a fixed
budget and falls back to bitmap glyphs when it fills.

An `App` owns one window's scene. Layout, input and the accessibility tree
use logical pixels. The runner draws at the display's physical resolution and
follows scale-factor changes as the window moves between monitors.

GPU windows use FIFO presentation by default. Set `IRUI_PRESENT_MODE=mailbox`
before launch to let a newer frame replace one waiting for the next refresh
without tearing. This can reduce waits during rapid updates but may use more
GPU power. Unsupported surfaces and unrecognized settings use FIFO. CPU and
offscreen rendering are unaffected.

## Minimum supported Rust version

IRUI builds on Rust 1.96 and newer, with every Cargo feature enabled. CI
checks the whole workspace on 1.96 so the floor stays accurate. Raising it
is a minor-version change and is noted in the [changelog](CHANGELOG.md).

## Stability

IRUI follows Semantic Versioning. Patch and minor releases do not break your
build, except when a minor release raises the minimum supported Rust version;
builds using the previous minimum may then fail. Major releases may break your
build, and the changelog says how to upgrade. Every crate in the workspace
shares one version. [Stability and versioning](docs/STABILITY.md) lists what
counts as public API and how CI checks each release with cargo-semver-checks.

## Documentation

- [Backends and power use](docs/BACKENDS.md): graphics APIs, OpenGL versions, CPU fallback and idle measurements
- [Guide](GUIDE.md): state, signals, virtual lists and custom widgets
- [Roadmap](ROADMAP.md)
- [Examples](examples/README.md): Studio, to-do, layouts and workbench walkthroughs
- [App kit](docs/APP_KIT.md): undo/redo, toasts, command palettes and saved state
- [Packaging and auto-updates](docs/AUTOUPDATE.md): `irui-bundle`, signed channels, staged rollouts, delta updates, and crash rollback
- [Switching to IRUI](docs/migrating/README.md): guides for egui, Iced and other frameworks' users
- [Architecture](ARCHITECTURE.md) and [design records](docs/adr): why IRUI works the way it does
- [Testing](TESTING.md): headless input, pixel checks and GPU smoke runs
- [Stability and versioning](docs/STABILITY.md): semver policy and what counts as public API
- [CLI and MCP server](docs/cli.md): render, inspect and replay from the command line, or let an agent click, type, read the accessibility tree and screenshot a running app
- [Prior art](PROJECT_INDEX.md): the projects that informed IRUI's design
- [Comparison benchmarks](https://github.com/QromaDigital/IRUI-compare-bench): IRUI against egui, Iced, Slint, GPUI and Fastframe

## Contributing

See [Contributing](CONTRIBUTING.md) for local checks and the release process,
and [Discussions](https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/discussions)
for questions.

## License

IRUI is available under either the [MIT License](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE), at your option.
