# Testing IRUI

Run the [CI checks](CONTRIBUTING.md) with `python scripts/check.py`.

Hosted jobs run on Windows and Linux. macOS runners and AppKit cross-checks
are disabled; run AppKit tests manually on a Mac when needed.

## Test a widget headlessly

Use [`TestHarness`](crates/irui-frontends/src/ui.rs) to drive clicks,
keyboard input, and accessibility queries through an app. When driving
`App::frame` directly, build a frame before clicking so the widget has a
laid-out rectangle. [Integration tests](tests/integration.rs) show where to
assert model state, scene output, and rendered pixels.

Run `cargo test --locked --example gallery` to replay the workbench scenario.
The tests use the same starting state as the native gallery and check focus
and row edits across resize and reorder, rendered text size, the last
interaction snapshot, and both spring and reduced-motion behavior.

The [text damage fixtures](tests/text_damage.rs) compare incremental
painting against an independent full redraw. Use `--features shaped-text`
to include installed fonts. The ignored timing test measures scene
preparation and CPU rasterization.

## Snapshot tests

`irui::snapshot` compares UI output with golden files in `tests/snapshots`:

```rust
use irui::snapshot::{SnapshotExt, Tolerance};

let h = TestHarness::<Immediate<MyApp>>::new(MyApp::default(), Size::new(400.0, 300.0));
h.assert_a11y_snapshot("settings_a11y");     // roles, labels, focus
h.assert_layout_snapshot("settings_layout"); // node kinds, rects, text
h.assert_text_snapshot("settings_texts");    // visible strings
h.assert_pixel_snapshot("settings", Tolerance::default()); // PNG
```

A missing or changed snapshot fails the test and writes the new output
next to the old one (`.snap.new`, or `.new.png` plus a `.diff.png` with
changed pixels in red). Review it, then accept with
`IRUI_UPDATE_SNAPSHOTS=1 cargo test`. Text snapshots ignore CRLF, and pixel
snapshots of the default bitmap text are identical on every OS; with system
fonts, snapshot the accessibility tree and layout instead of pixels.
[tests/snapshots.rs](tests/snapshots.rs) runs on every CI platform.

## LiveView browser integration

`node --test crates/irui-backend-web/js/irui_wire.test.mjs` checks the browser
codec, u64 precision, bounded decoding, sequence/cycle rejection and reconnect
handling. `cargo test --locked -p irui-frontends --features web` covers session
authorization, shared input, slow-client resync and viewport changes.

For the real WebSocket flow, install Playwright and Chromium, then run
`python -m unittest discover -s examples/liveview_counter -p test_socket.py -v`.
It builds the example and checks two browser clients, text/checkbox/slider
input, IME composition, reconnect, keyboard actions and style projection.
The Linux LiveView job runs this separately from headless Rust tests.

The browser integration also checks password acknowledgements, mixed/disabled
controls, delayed effects, QR pixels and custom pointer drags. Headless codec
checks do not establish browser behavior.

The `multi_window` example can be driven with
`python scripts/multi_window_smoke.py <example-executable>`. Set
`IRUI_MULTI_GPU=1` for the GPU presenter; the smoke checks verify that two GPU
presenters actually initialize. Recovery tests additionally inject device loss
using `IRUI_TEST_GPU_LOSS_AFTER`; see the Linux window CI job for
the exact invocation. Run
`python scripts/docking_smoke.py <docking_windows-executable>` for OS pane
tear-off, including failed secondary-window creation. These are real window
tests; cross-compilation and headless model tests are separate evidence.

The Win32 suite checks native custom canvas pixels and pointer input. The GTK
host suite checks texture installation and dimensions. AppKit and UIKit runtime suites must run on their respective Apple
platforms. Cross-target Clippy establishes compilation/lint coverage only.

## GPU and window smoke runs

Run `cargo run --locked --release --features window,shaped-text --example gpu_smoke`
on a machine with a GPU adapter. It checks offscreen readback against
sampled CPU pixels.

For native presentation, set `IRUI_SMOKE_SECONDS` to `8` and run
`cargo run --locked --features window,shaped-text --example windowed`.
In PowerShell, use `$env:IRUI_SMOKE_SECONDS = '8'`. Inspect the window
before the runner exits.

On Linux, [scripts/linux_window_smoke.sh](scripts/linux_window_smoke.sh) checks
OpenGL windows on X11 and Wayland, and what happens without a graphics driver.
CI runs it on every change; it needs a machine with no Vulkan driver installed.
Screenshots poll for more than 50,000 background-colored pixels for up to ten
seconds, so driver/compositor startup cannot race a single fixed-time capture.
A blank window, failed capture, or early app exit still fails the check. Run
`python -m unittest discover -s scripts -p test_wait_for_window.py` to check
the bounded capture logic without a Linux display.

## Inspect a frame in Perfetto

Set `IRUI_TRACE_FILE=irui-trace.json` before running the `windowed` example.
Interact with the window, then close it normally to write the trace. Use a new
file name: an existing file is never overwritten. Open the result in
[Perfetto](https://ui.perfetto.dev/) to see layout and damage, scene and batching,
and the device draw call on the CPU timeline. These timings do not measure GPU
completion or display presentation, and separate CPU raster time is not split out.

Select a `Frame` span to see its `wake` source and which phases ran.
The window runner records the first coalesced redraw request (`initial`,
`input`, `resize`, `user_event`, `deadline`, or `smoke`), an unsolicited
`window` redraw, an `init` frame or an `automation` frame. Direct calls from
custom hosts report `host`. A key can trigger `layout_ran: true` with
`paint_ran: false` when nothing needs drawing. The paint flag means the
device draw path ran, not that pixels changed or reached the display.

Custom hosts can call `App::enable_perfetto_trace()` and then write to any
`std::io::Write` with `App::write_perfetto_trace()`. The capture keeps the
latest 256 frames and records timings, counts and source categories, not
text or input payloads. Tracing is off by default.

## Native control runners

`cargo test --locked -p irui-backend-os --features windows` checks the shared
native app lifecycle and live Win32 controls on Windows. On Linux, run
`xvfb-run -a cargo test --locked -p irui-backend-os --features gtk`: the GTK
runtime test now drives a real button through NativeApp, then runs the actual
blocking GLib host until an app effect deadline requests exit. The existing
Linux GTK CI job executes it. This Windows checkout cannot run GTK locally.

AppKit and UIKit runner code can be checked with `cargo check` / `cargo clippy`
for `x86_64-apple-darwin --features appkit` and
`aarch64-apple-ios --features uikit`. These checks do not establish native
behavior on an Apple device, and no macOS jobs are enabled by this change.
On a macOS desktop, `cargo test --locked -p irui-backend-os --features appkit`
also checks live text edits, hidden-versus-closed window state, and a real
AppKit runner exiting from a delayed task without keyboard or mouse input.
The exit regression has a ten-second watchdog to bound a stalled native loop.

## Runtime GPU recovery

Build `happy_path` with `softbuffer,automation`, then run
`python scripts/runtime_fallback_smoke.py target/debug/examples/happy_path`
(on Windows append `.exe`; on headless Linux use `xvfb-run -a`). The test
opens a real window, injects a debug-only device-loss signal after three
presentations, verifies that model and input survive CPU recovery on the same
window, and checks that the runner returns to idle. The signal does not alter
the graphics driver. Release builds do not read `IRUI_TEST_GPU_LOSS_AFTER`.

`run_windowed_auto` uses in-place software presentation on initialization
failure, device loss or repeated presentation failures when `softbuffer` is
enabled. Direct GPU runners retain retry behavior unless explicitly passed
`FallbackPolicy::AutoFallbackToCpu`. Minimized windows do not trigger recovery.
Actual hardware device loss remains distinct from the injected recovery test.

## Multiple native windows

Build `cargo build --locked --example multi_window --features softbuffer,automation`,
then run `python scripts/multi_window_smoke.py target/debug/examples/multi_window`
(append `.exe` on Windows; prefix `xvfb-run -a` on headless Linux).
The smoke opens two actual OS windows with separate automation ports and verifies
independent input, shared signals, resizing, close interception, continued
operation of the remaining window, and return to idle. Ports are opt-in through
`IRUI_MULTI_AUTOMATION_DIR`; each address file is created once and never overwritten.
