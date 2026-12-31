# Native OS Host Backends (`irui-backend-os`)

Overview of IRUI's native control projection hosts:

| Platform | Feature / Module | Status | CI Coverage |
|---|---|---|---|
| **Windows** | `win32` (`irui::run_native`) | Real Win32 controls, message loop, per-monitor DPI, UI Automation | Windows Server 2022 |
| **macOS** | `appkit` | Projection prototype (NSView/NSControl mapping) | Manual testing; macOS CI disabled |
| **Linux** | `gtk` | GTK4 projection prototype (`libgtk-4` required) | Ubuntu GTK host tests |
| **iOS** | `uikit` | Projection prototype | Compilation & unit checks |

## Notes

- **Cross-platform dispatch (`A4`):** `irui::run_native` currently dispatches
  only on Windows.
- **GTK bindings (`P28`):** replacing hand-written GTK FFI with maintained
  `gtk4-rs` bindings is planned as an optional follow-up once the open PR
  stack lands.
- **Event loops (`P15`–`P17`):** full AppKit/GTK4/UIKit event-loop runners and
  custom-widget canvas fallbacks require device/OS testing on macOS, Linux, and
  iOS.
