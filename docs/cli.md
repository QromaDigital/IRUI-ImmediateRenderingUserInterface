# CLI and MCP server

The optional `mcp` feature builds the `irui` command-line tool, which
scaffolds new projects (`irui new`), checks your local Rust/GPU setup
(`irui doctor`), inspects and screenshots running apps (`--attach`), renders
and replays input against a built-in counter demo, and serves an MCP server
that can drive any running IRUI app built with the `automation` feature
(see [Drive a running app](#drive-a-running-app)).

Install the CLI and MCP server from crates.io without the desktop window
and GPU dependencies:

```sh
cargo install irui --locked --no-default-features --features mcp
irui --help
```

## Scaffold and diagnose projects

Create a new project with a ready-to-run app and headless `TestHarness` test:

```sh
irui new my-app                           # immediate-mode app (default)
irui new my-app --updatable               # include irui-bundle metadata and autoupdate features
irui new my-elm --template elm            # Elm/Iced-style application
irui new my-dash --template dashboard     # panels, SplitPane, virtualized Table
irui new my-tui --template tui            # terminal runner over the same scene
irui doctor                               # verify rustc MSRV, features, and GPU adapter
```

Pass `--irui-path /path/to/IRUI` during local development to point the
generated `Cargo.toml` at a local checkout (resolving any `[patch.crates-io]`
entries automatically).

## Inspect, screenshot, and replay

`irui inspect --json` returns the built-in counter's viewport, text, and
frame counters without writing a file. Use `irui render preview.ppm` to
export an image locally. To build from source, run
`cargo build --locked --release --no-default-features --features mcp --bin irui` in a checkout.

Run `irui replay trace.json new.ppm` to replay input on the built-in counter
and write a PPM image to a new path. The command prints a stable accessibility
snapshot as JSON. Use `irui inspect --trace trace.json` for the same JSON
without rendering pixels or writing an image. The trace is a JSON array of up to 256 events and 64 KiB,
such as `[{"key":"Tab"},{"key":"Enter"}]`. Supported keys are `Tab`,
`BackTab`, `Enter`, `Space`, and `Escape`. A pointer event uses `{"click":[x,y]}`
with coordinates inside the 400 × 300 viewport.

For PNG output, add `png-output` to the install command:

```sh
cargo install irui --locked --no-default-features --features mcp,png-output
```

Pass a `.png` output path to either `render` or `replay`; PPM remains the default.

For MCP, point your client's stdio command at the built `irui` executable
and pass `["mcp"]` as its arguments.

To verify the MCP connection without a client, run this read-only session
with the installed CLI in Bash or another POSIX shell.

```sh
irui mcp <<'JSONL'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"irui-smoke","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"irui_inspect"}}
JSONL
```

Expect three JSON responses: the negotiated protocol version, the tool list,
and the built-in counter's 400 × 300 viewport with `count: 0`. No file is
created. This smoke test inspects the demo, not another running IRUI app.

Use the `irui_replay` tool to replay inline events instead of creating a trace
file. For example, call it with `{"events":[{"key":"Tab"},{"key":"Enter"}]}`.
It returns the same accessibility snapshot as `irui inspect --trace`. Each call
starts a fresh built-in counter, never reads or writes files, and never sends
input to the host. Invalid events report their position so clients can fix the
trace.

## Drive a running app

Build your app with the `automation` feature and start it with
`IRUI_AUTOMATION=1`. It prints the loopback address it listens on:

```sh
IRUI_AUTOMATION=1 cargo run --example windowed_cpu --features window,softbuffer,automation
# irui automation: listening on 127.0.0.1:41873
```

Then inspect or screenshot it directly from the CLI—or point the MCP server at it:

```sh
irui inspect --attach 127.0.0.1:41873 --json
irui tree --attach 127.0.0.1:41873
irui tree --attach 127.0.0.1:41873 --label Save --role button --json
irui screenshot --attach 127.0.0.1:41873 live.ppm   # or live.png with --features png-output
irui mcp --attach 127.0.0.1:41873
```

or call the `irui_attach` tool with `{"address": "127.0.0.1:41873"}`.

Live screenshots require a new output file with a `.ppm` or `.png` extension.

| Tool | Does |
| --- | --- |
| `irui_find` | Exact accessible label and optional role; all matching nodes with ancestry |
| `irui_wait_for` | Waits until a `label` (optional `role`) is `present`, `absent`, `focused` or `enabled`, or until frame counts stop changing (`state: "idle"`, no label needed). `timeout_ms` up to 30000, default 5000, bounds attached-app requests for every state. `timeout_ms: 0` asks for one snapshot, with up to 100 ms for an attached app to reply |
| `irui_tree` | Accessibility tree: node ids, roles, labels, rects, focus and disabled state |
| `irui_click` | Clicks a node (`node` id or `label`, optional `role`) or a point (`x`, `y`) |
| `irui_focus` | Moves keyboard focus to a node |
| `irui_type` | Types text into the focused input |
| `irui_key` | Presses `Tab`, `BackTab`, `Enter`, `Space`, arrows, `Home`, `End`, `Delete`, `Backspace`, `PageUp`, `PageDown`, `Escape` |
| `irui_scroll` | Scrolls by `dy` pixels at a node or point |
| `irui_screenshot` | Returns a PNG of the current scene |
| `irui_stats` | Frame counters: frames, skipped frames, paint-skipped frames |
| `irui_verify_feed` | (Feature `autoupdate`) Read-only validation of an update JSON feed in memory |

When labels repeat, call `irui_find` with `{"label":"Save","role":"button"}`
or filter the CLI tree as shown above. The returned `ancestors` run from
root to parent and include accessibility nodes only. Each node's `row` lists
the labels of its siblings on the same line, which tells identical buttons
apart (the `Delete` beside `Invoice 123`). Choose the intended enabled
widget, then pass its string `id` as the action's `node` argument.
No match returns an empty list. Lookup uses the existing tree request,
so it also works with earlier versions of the attached app.

Widgets without a `ui.key(...)` get ids from their position. If a list
reorders or refreshes between the lookup and the action, the same id can
name a different row. So node actions check that the node still has the
label and row from the last tree the agent saw, and fail with
`node ... changed since it was read` instead of acting on the wrong row;
read the tree again and retry. Keyed rows keep their id when they move,
and an id whose row was removed fails with `no node ... in the current tree`.
Key dynamic lists by their item id so that agents can act on them reliably.

Action tools return the updated tree, so the agent sees the effect at once.
Until you attach, the same tools drive the built-in counter, which makes them
easy to try. `irui_detach` goes back to it.

The endpoint speaks one JSON object per line over TCP, so tests can use it
without MCP: send `{"cmd":"click","label":"Save"}` and read `{"ok":true,...}`.
The commands are documented on the
[`automation`](../crates/irui-frontends/src/automation.rs) module. The winit
runners (`run_windowed`, `run_windowed_cpu`) start the endpoint on their own;
another host creates an `Automation` and calls `poll_with` from its event loop
with a closure that renders one frame. Reading the tree, stats or a screenshot
never renders a frame, so an attached agent does not wake an idle window.

The endpoint binds only loopback addresses, but any local process can drive
the app while it is on. Enable it for tests and agent sessions, not in
production builds. Screenshots are the app's scene painted by the CPU
rasterizer, so on GPU hosts they can differ from the window in antialiasing
and text rendering.

## In-app developer tools

Debug applications can set `IRUI_DEVTOOLS=1` before startup. The winit and TUI
runners present diagnostic overlays: F12 toggles inspector selection (selection
clicks do not activate controls), and F11 toggles fading damage highlights. The
Win32 runner projects native controls and does not offer these visual shortcuts.
Release apps
can opt in explicitly with `App::enable_devtools()`; release builds ignore this
environment variable. `disable_devtools()` cancels developer tool deadlines
and schedules one frame to erase any visible overlays.

`app.devtools()` exposes frame history and the observed signal dependency graph.
Recording is explicitly enabled through `enable_devtools().is_recording = true`
because it captures typed input. The recorder exports JSON traces and test
source; it stops at 4096 steps and reports the limit instead of growing forever.
Inspector selection actions and the F11/F12 tool toggles are excluded. Native
actions retain node IDs for replay in the same application. Exact `frame`
events preserve pointer press/move/release, secondary and multi-clicks, wheel
input, modifiers, repeats, editing commands, shortcuts, IME and simultaneous
actions. JSON exports use decimal strings for node IDs to avoid precision loss.
The CLI accepts these frames within its existing event/byte/viewport bounds;
it runs the built-in counter. With the `automation` feature,
`irui::recorder::replay_input_trace(&mut app, &trace)` plays an exact JSON
recording against an initialized instance of the original application and
viewport. It validates the whole trace before applying input. Export a Rust
harness test if the replay needs custom timing or fixtures. YAML's
`input_frame` is an IRUI extension for consumers that implement this schema.
Invalid or oversized frames are rejected instead of partially applied. Recording
captures effective input, not wall-clock timing, network responses or model
snapshots; replay asynchronous work with an application-specific deterministic
clock/task fixture. Nothing is written or uploaded automatically.

Register asset loaders with `enable_devtools().watch_reload(path, loader)`.
Watched files are checked every 250 ms and loaders run before the next view;
update captured application signals in the loader. Errors remain available in
`devtools().errors`. Removing the last watch removes the polling deadline.
An app with tools disabled has no recording, file polling or overlay deadlines.
