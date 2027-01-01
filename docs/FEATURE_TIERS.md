# IRUI Cargo Feature Tiers (`P30`)

Choose the smallest feature set matching your target. `irui-core` itself has
zero dependencies and supports `#![no_std]` + `alloc`.

| Tier | Cargo configuration | Use case |
|---|---|---|
| **Bare-metal / MCU** | `irui-core` + `irui-backend-baremetal` (`--no-default-features`) | STM32/ESP32/RP2040, strip rendering, no OS |
| **Headless / tests / CI** | `irui` with `default-features = false` | Fast unit/snapshot tests, CPU offscreen PPM |
| **Automation / MCP CLI** | `irui` with `--no-default-features --features mcp` | `irui` CLI + MCP stdio server |
| **Desktop (default)** | `irui` (default: `window`, `accesskit-winit`, `shaped-text`, `clipboard`, `grapheme`) | Native HiDPI wgpu window + accessibility + shaped text |
| **Desktop + CPU fallback** | default + `softbuffer` | CPU startup fallback and in-place recovery after supported GPU failures |
| **Coordinated windows** | `softbuffer` for CPU; `window,softbuffer` for GPU with recovery | Independent windows, shared signals and lifecycle requests |
| **Browser LiveView (experimental)** | `web` | Rust server + JavaScript WebSocket client; not a standalone Wasm runner |
| **QR widgets** | `qr` | Encode content into a rendered QR grid |
| **Full editing** | default + `rope`, `taffy-layout`, `file-dialog`, `persist` | Editors, large docs, JSON state store |
| **Updater** | `autoupdate` (+ optional `autoupdate-http`, `autoupdate-delta`) | Signed updates, channels, delta patches, rollback |
| **Terminal (experimental)** | `--no-default-features --features tui` | ANSI/crossterm terminal UI |
| **Native controls (experimental)** | `win32` / `gtk` / `appkit` / `uikit` on their platform | Native widget projection and platform event loop; Apple runtime verification is manual |
