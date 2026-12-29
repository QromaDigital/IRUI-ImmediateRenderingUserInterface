# Migrating to IRUI

Concise mental-model and API mappings from popular desktop/UI toolkits to IRUI.

## From `egui` / `egui_kittest`

| Concept | `egui` / `egui_kittest` | IRUI |
| --- | --- | --- |
| Immediate frame loop | `fn update(&mut self, ctx: &egui::Context)` | `Program::view(model, ui)` or `ImmediateApp::ui(&mut self, ui)` |
| Idle cost | Repaints on input or `request_repaint()` | 0 frames when idle; structural hash skips unchanged subtrees |
| Buttons / inputs | `ui.button("OK").clicked()` | `ui.button("OK")`, `ui.add(Button::new("OK").style(s)).clicked()` |
| Headless test harness | `Harness::new(...)` | `TestHarness::<App>::new(model, Size::new(w, h))` |
| Accessibility lookup | `get_by_role_and_label(...)` | `h.find_access(AccessRole::Button, "OK")` |
| Pixel snapshots | `harness.snapshot("name")` | `h.assert_pixel_snapshot("name", Tolerance::default())` |

## From Slint

- Slint compiles `.slint` DSL files into Rust structs with callbacks and properties.
- IRUI is pure Rust: layout, styling, and widgets live in your `view` function, and state lives in your `Model` (Elm/MVU) or `Signal` values (`irui_core::Signal`).
- Use `Theme::dark()` / `Theme::light()` (or `Theme::from_seed`) for design tokens instead of global `.slint` palettes.

## From Floem

- Floem builds a retained reactive view tree using `RwSignal` and `dyn View`.
- IRUI keeps a lightweight arena tree rebuilt only when inputs/signals change, with `irui_core::Signal` + `Effect` for fine-grained reactive tracking.
- Layout uses flex containers (`ui.row`, `ui.column`) with optional Taffy grid/flex solver behind the `taffy-layout` feature.

## From GPUI

- GPUI provides entities, contexts, and actions with GPU-first rendering.
- IRUI targets **both** GPU (`wgpu` / OpenGL) and dependency-free CPU / bare-metal (`no_std`) targets from the same `irui-core` scene graph.
- Use `ShortcutRegistry` (`irui_core::keymap`) for keybindings and conflict detection.

## From Tauri (WebView apps)

- Tauri ships a system WebView + JS/TS frontend with IPC commands.
- IRUI renders native pixels directly in Rust — no WebView binary overhead, deterministic headless testing via `TestHarness`, and optional MCP/CLI automation for AI agents (`--features mcp`).
- Packaging and signed auto-updates are available via `irui-bundle` and `irui-autoupdate` (see `docs/AUTOUPDATE.md`).
