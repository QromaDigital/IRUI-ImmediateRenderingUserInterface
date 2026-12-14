# IRUI LiveView counter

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
