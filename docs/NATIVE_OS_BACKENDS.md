# Native OS Host Backends (`irui-backend-os`)

Overview of IRUI's native control projection hosts:

| Platform | Feature / Module | Status | CI Coverage |
|---|---|---|---|
| **Windows** | `win32` (`irui::run_native`) | Real Win32 controls, message loop, per-monitor DPI, UI Automation | Windows Server 2022 |
| **macOS** | `appkit` | AppKit run loop, native controls and app deadlines | Manual testing; macOS CI disabled |
| **Linux** | `gtk` | GTK4 event-loop runner (`libgtk-4` required) | Ubuntu GTK host tests |
| **iOS** | `uikit` | UIApplication delegate and run-loop integration | Cross-compilation; device runtime unverified |

## Notes

- **Cross-platform dispatch (`A4`):** `irui::run_native` and application-builder
  `.run_native()` select Win32, GTK, AppKit or UIKit when their platform feature
  is enabled. GTK/AppKit run on the owning UI thread; UIKit starts from process
  main through UIApplicationMain in a bundle without a separate scene delegate.
  Scene-based Apple applications can embed `native_app::NativeApp<_, UIKitHost>`
  and call its pump from their existing lifecycle instead. UIKit owns process
  termination: the standalone runner logs and cancels desktop-style request_exit
  rather than leaving an active app with its only window hidden. Fatal launch
  or native-loop errors are logged and terminate with status 1.
- **GTK bindings (`P28`):** replacing hand-written GTK FFI with maintained
  `gtk4-rs` bindings is planned as an optional follow-up once the open PR
  stack lands.
- **Event loops (`P15`–`P17`):** GTK uses blocking GLib iterations with one app
  deadline timeout; AppKit/UIKit use a Core Foundation before-waiting observer
  and one rescheduled deadline timer. Signal and effect callbacks wake the OS
  loop. Each pump drains a bounded input batch in delivery order; queued edits
  survive projection and wake the next pump. Raw text and password masking are
  synchronized separately from display snapshots. Resize and focus changes reach
  the app. No periodic idle timer is installed.
  Nested Apple run-loop callbacks defer until the active pump finishes, so modal
  dialogs cannot re-enter a mutable application update. Signal wake callbacks
  unregister when the native application is dropped.
- **Validation boundary:** the shared native app lifecycle and Win32 tests run
  on Windows. GTK's live app/pump and deadline-loop regression runs in the Linux
  host CI job. AppKit and UIKit type-check and pass cross-target Clippy here;
  their OS/device behavior is not claimed as runtime verified. macOS CI stays disabled.
- **Projection scope:** native widgets use platform appearances. Custom drawn
  widgets, paint-flash/inspector overlays and pixel-exact styling need the regular
  GPU/CPU window runner; native-control canvas fallback remains outside this API.
- **Win32 editing:** editable controls bind raw model values, including passwords.
  Passwords use the EDIT control's password character; masked snapshot text is
  never installed as the editable value. Native focus changes run a frame and
  synchronize App/accessibility focus. Signal callbacks unregister on app drop.
