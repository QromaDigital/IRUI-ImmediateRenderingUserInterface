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

The optional frontend `web` feature exposes `WebApp`; `irui` reexports it as
`irui::web::WebApp`. An embedding transport calls `connect`, `handle`, and
`take_pending` for each client, then `disconnect` on close. App-side mutations
go through `update`. Drain every client's queue after an event. Normal replies
are IRUI patches; full snapshots start with `IRUS` followed by a complete IRUI
patch. The browser treats snapshots as a new sequence baseline. Slow-client
queue overflow requests a snapshot instead of silently dropping removals.
Scenes are limited to 4096 nodes, 1 MiB per text/input and 4 MiB per reply.
Applications supply authentication tokens and transport origin checks outside
the loopback example. Wire v3 adds text styles and retains v1/v2 decoding.

Run JavaScript and real-browser regressions (Playwright/Chromium required only
for the second command):

```sh
node --test crates/irui-backend-web/js/irui_wire.test.mjs
python3 -m unittest discover -s examples/liveview_counter -p test_socket.py -v
```

The original HTTP counter remains available below.

The WebSocket driver wraps arena patches in bounded IRUF v1 frames containing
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
