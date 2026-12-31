# Troubleshooting and Feature Decision Tree

## Feature decision tree

| Goal | Features to enable | Notes |
|---|---|---|
| Pure `no_std` / bare-metal core | `irui-core --no-default-features` | Zero dependencies, `alloc` only |
| Headless tests & PPM snapshots | `--no-default-features` | Fast compile, no windowing/GPU deps |
| Desktop GPU window | `window` | `winit` + `wgpu` (Vulkan, Metal, DX12, OpenGL fallback on Linux) |
| Desktop CPU-only window | `window,softbuffer` | No GPU driver required |
| Screen-reader support | `accesskit-winit` (with `window`) | Wires `AccessKit` to UIA / NSAccessibility / AT-SPI |
| Terminal UI | `tui` | `crossterm` + ANSI cell diffing |
| Shaped Unicode / RTL text | `shaped-text` | Pulls `cosmic-text` (larger compile) |
| Signed auto-updates | `autoupdate` (+ `autoupdate-http`, `autoupdate-delta`) | Ed25519 verification, staged rollout, rollback |
| JSON config persistence | `persist` | Atomic writes under platform config dir |
| CLI & MCP server | `--no-default-features --features mcp --bin irui` | Lightweight stdio MCP server |

## Common issues

### Linux: `no suitable GPU adapter` or missing graphics driver
- Install Mesa Vulkan/OpenGL drivers (`libvulkan1`, `mesa-vulkan-drivers`, `libgl1-mesa-dri`) or run with `softbuffer` (`cargo run --features window,softbuffer`).
- When building with `--all-features` on Linux, install GTK 4 development headers (`libgtk-4-dev`).

### Windows: slow or huge debug builds
Set:
```powershell
$env:CARGO_PROFILE_DEV_DEBUG = 0
$env:CARGO_PROFILE_TEST_DEBUG = 0
$env:CARGO_INCREMENTAL = 0
```
and run one Cargo build at a time.

### Worktree builds reusing stale artifacts
When multiple git worktrees share a single `CARGO_TARGET_DIR`, touch Rust source files after switching branches so Cargo recompiles cleanly.

### Automation port refuses connection
- `IRUI_AUTOMATION` only binds to loopback addresses (`127.0.0.1` / `::1`).
- Connections whose first line is not a JSON object are closed immediately to block browser/HTTP cross-origin posts.
- When `IRUI_AUTOMATION_TOKEN` is set, every request must include a matching `"token"` field.

### PNG output returns `Unsupported`
Enable the `png-output` Cargo feature when writing `.png` screenshots from the CLI; otherwise use `.ppm`.

### Persistent file changes not picked up
`persist::Store::save` checks both content bytes and the file stamp (size + mtime), so files deleted or modified externally are restored on the next save. Use `IRUI_CONFIG_DIR` to isolate tests.

### Running diagnostics
Run `cargo run --no-default-features --features mcp --bin irui -- doctor` to inspect your Rust toolchain, compiled features, and GPU readiness.
