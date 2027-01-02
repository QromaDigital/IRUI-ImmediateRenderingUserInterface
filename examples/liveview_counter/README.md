# IRUI LiveView counter

The WebSocket version connects the binary browser client and session driver:

```sh
python3 examples/liveview_counter/serve_socket.py
```

Open the printed URL in two tabs. Buttons, text, checkboxes and sliders update
one shared Rust model. Reconnecting requests a current snapshot and keeps the
model. `WebApp` validates input roles and authorizes sessions; the loopback demo
uses empty tokens and validates Host/Origin. Its Python standard-library
transport caps clients at 16, bounds frames, and times out stalled connections
and Rust replies. It is a local example rather than a production deployment.

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:820443206ab59040a8e176df8e5bb681d0b2f639373016466d8458f3f48d22f6 -->

The optional frontend `web` feature exposes `WebApp`; `irui` reexports it as
`irui::web::WebApp`. An embedding transport calls `connect`, `handle`, and
`take_pending` for each client, then `disconnect` on close. App-side mutations
go through `update`. Drain every client's queue after an event. Normal replies
are IRUF semantic frames, or IRUG graphics frames that wrap an IRUF frame. Full
snapshots start with `IRUS` followed by either form. This example uses IRUG for
its canvases. Each IRUF frame contains an IRUI patch. The browser treats snapshots as a new
sequence baseline. Slow-client queue overflow requests a snapshot instead of
silently dropping removals.
Scenes are limited to 4096 nodes, 1 MiB per text/input and 4 MiB per reply.
Applications supply authentication tokens and transport origin checks outside
the loopback example. IRUI scene frames retain legacy decoding. IRUF semantic v3 adds expanded,
selected, invalid, required, and live-region metadata, and retains v1/v2 decoding.
Serve the matching browser client when enabling the new metadata.

<!-- /coderabbit-ai-generated:v1 -->

Run JavaScript and real-browser regressions (Playwright/Chromium required only
for the second command):

```sh
node --test crates/irui-backend-web/js/irui_wire.test.mjs
python3 -m unittest discover -s examples/liveview_counter -p test_socket.py -v
```

The original HTTP counter remains available below.

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:0befc2042734076a0eb1175c3d5716115c25df63e07f9166eeae527d9fecffc5 -->

The WebSocket driver wraps arena patches in bounded IRUF frames containing
the current control semantics. Mixed checkboxes, numeric domains and disabled
states survive projection even when their layout nodes are containers. Raw
password values are never included: server-filled password inputs start empty,
and typing replaces the password rather than editing snapshot bullets. Local
password edits survive subsequent patches; clearing the model clears editors.
The Chromium test covers these controls as well as shared input and reconnects.

The Rust driver sleeps on native input, signal/effect wakeups and the next real
application deadline. A reserved bridge notification wakes Python's publisher,
which drains the bounded client queues without a periodic polling timer.
The **Increase later** button demonstrates a delayed result reaching both
browsers without further input. Reader, worker and publisher shutdown is bounded.

A client can send a numbered password edit using IRUE v2, with a little endian
u64 edit number before the event list. Subsequent replies to that client use
IRUF v2, with its last processed edit number before the embedded patch length.
This lets the editor distinguish stale empty snapshots from model clears.

<!-- /coderabbit-ai-generated:v1 -->

Run from the repository root with Rust (1.96 or newer) and Python 3:

```sh
python3 examples/liveview_counter/serve.py
```

Open the printed loopback URL. **Increase** takes the count from 0 to 1;
**Decrease** takes it back to 0. Press Ctrl+C to stop the demo.

This example is for one local session, not a production server.
The page encodes a binary IRUI click. The Rust app updates its model, diffs
the scene, and applies the binary patch through `LiveView`. The example
returns LiveView's HTML over HTTP; Python only serves the page and relays
messages to the Rust process. This is not a browser Wasm build, and it
requires no account, database, npm packages, or new Rust dependencies.

The two buttons deliberately have consecutive IDs above JavaScript's maximum
safe integer. The browser encodes them as little-endian `u64` using
`BigInt`, not `Number`, so they route to different actions.

Run the Rust routing tests:

```sh
cargo test --locked --manifest-path examples/liveview_counter/Cargo.toml
```

The WebSocket example also renders a QR symbol and a rotary knob through bounded
IRUG custom-canvas frames. Use the Gain slider with arrow keys or drag its painted
knob; both browser sessions receive the result. The Chromium regression reads QR
canvas pixels and exercises keyboard and pointer paths. Custom images are opaque
local logical-pixel rasters; they add bandwidth, not a new dependency on a server
image asset service.

The WebSocket fixture also registers a local image-store asset and checks its
browser pixel data. Ordinary image canvases render without custom pointer input.

Binary scene updates preserve compatible DOM elements at the same scene location.
This retains focus and accessibility element identity across unrelated updates
and avoids repainting unchanged canvas pixel buffers.

Call `WebApp::enable_scene_pointer()` on the server and set
`captureScenePointer: true` on the client to route primary drags on scene
surfaces to Rust. Native HTML controls and custom canvases keep their own
input paths. Limit this opt-in to sessions authorized for the whole scene.
For touch drags, set a suitable CSS `touch-action` on the drag surface.

The optional `shortcutScope` event target defaults to the LiveView root.
To bind application shortcuts outside the root, use an enclosing element or
the document. Set `captureShortcutsInEditors: true` only when the
`captureShortcut` predicate selects combinations that should override
native editing. The protocol supports modified characters and F1 through F12.

Scene opacity uses the browser CSS opacity of each projected subtree.
Binary node patches use IRUI v5 when opacity differs from one. Graphics
carry straight RGBA pixels, allowing canvas corners and translucent image
pixels to show the content behind them. Raster size budgets still apply.

The Linux CI browser matrix runs the WebSocket fixture with Chromium, Firefox,
and WebKit. For a local run, install the selected Playwright engine and set
`IRUI_BROWSER` to `chromium`, `firefox`, or `webkit`. Playwright checks the
desktop browser engines. Safari on Apple devices, touch hardware, and screen
readers have separate runtime checks.

Wrap related choices in `ui.radio_group` to give the browser a named radio
group with native arrow-key navigation. Ungrouped choices stay independent.
IRUF v3 carries the group marker alongside the accessibility state flags.
