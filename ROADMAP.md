# IRUI Roadmap

## Shipped in 0.2

- Dependency-free `no_std` core (`irui-core`) with structural-hash skip gate, subtree layout caching, damage-tracked CPU renderer, signals, and history/i18n/fuzzy utilities.
- Cross-platform `wgpu` + `winit` desktop runner, HiDPI scaling, `softbuffer` zero-GPU fallback, and `AccessKit` accessibility.
- Bare-metal `no_std` strip-streaming backend (`irui-backend-baremetal`) with STM32F411/QEMU demo.
- Headless `TestHarness`, golden pixel/layout/a11y/text snapshots, and loopback automation + MCP CLI.
- Shaped text, clipboard and grapheme editing by default on desktop. Clipping, rounded borders, shadows and registered images via `ui.image()`.
- Escape delivered as app input, multi-click input, min/max layout sizing and two-axis `ScrollArea`.
- Compact `Node` with `u32` links and interned styles.
- App builders, desktop panels and split panes, a virtualized sortable `Table`, context menus, and `irui new` and `irui doctor`.

## Available in current source

- Coordinated CPU/GPU windows with lifecycle hooks and per-window CPU recovery.
- Date and color pickers; docking workspace interactions and OS-window tear-off.
- LiveView WebSocket input, semantic controls, background updates and custom canvases.
- Native-control platform loops and bounded custom canvases. Apple runtime
  validation remains manual. Numeric canvases have platform-specific actions.
  Other custom canvases can use companion controls.
- Exact input-frame recording, named node ports and persisted updater schedules.

These additions are source-level capabilities, not a claim of a registry release.
See [backend limits](docs/BACKENDS.md) and [verification](TESTING.md).

## Next priorities

- Execute the AppKit and UIKit runtime suites on Apple hardware.
- Real-hardware STM32/ESP32 verification for `irui-backend-baremetal`.

## Future

- Simpler Cargo feature tiers.
- Flagship open-source desktop application built with IRUI.
