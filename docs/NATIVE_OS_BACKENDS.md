# Native OS Host Backends (`irui-backend-os`)

Overview of IRUI's native control projection hosts:

| Platform | Feature / Module | Status | CI Coverage |
|---|---|---|---|
| **Windows** | `win32` (`irui::run_native`) | Real Win32 controls, message loop, per-monitor DPI, UI Automation | Windows Server 2022 |
| **macOS** | `appkit` | AppKit run loop, native controls and app deadlines | Manual testing; macOS CI disabled |
| **Linux** | `gtk` | GTK4 event-loop runner (`libgtk-4` required) | Ubuntu GTK host tests |
| **iOS** | `uikit` | UIApplication delegate and run-loop integration | Cross-compilation; device runtime unverified |

### Win32 typography

Native labels, buttons, checkboxes, and edit controls use the system
message font family at the IRUI style's logical font size. Bold, italic,
underline, and strikethrough apply to the entire native control. The host
refreshes the selected fonts after style changes and per-monitor DPI
changes. Rich text spans use their projected native label controls.
Direct users of `Projector<Win32Host>` should call `Win32Host::set_dpi`
before projection and after each DPI change to load the system message
font. `Win32App` handles those calls automatically.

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
  `gtk4-rs` bindings remains an optional follow-up.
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
- **Projection scope:** native controls retain platform appearances. Custom
  widgets now project bounded opaque local RGBA images: Win32 paints DIBs, GTK
  uses a texture/picture, and AppKit/UIKit decode PNGs into image views. Pointer
  press/move/release or touch/cancel events return to the original Rust custom
  widget. Native pumps preserve held pointer state across background frames.
  The host shares 262,144 pixels across up to 4,096 images, downsampling
  as needed with a maximum raster side of 1,024 pixels. Logical geometry
  and pointer coordinates stay unchanged. These images add CPU raster work and do not make normal
  native-control styling pixel-exact. Custom graphics do not synthesize an OS
  control's accessibility implementation by default. Win32 numeric canvases
  expose their name, range, and value via UI Automation and support arrow keys,
  Home, and End when focused. Other custom graphics use companion controls
  where available. Paint-flash/inspector overlays belong to the regular runner.
- **Custom graphics validation:** the Win32 regression reads a real canvas DC at
  the window's actual DPI and drives native mouse messages into a knob model.
  AppKit/UIKit runtime suites assert decoded image installation when executed on
  their OS; cross-compiling those suites does not execute them. GTK image and
  gesture bindings are included in Linux CI. Apple runtime testing remains manual
  and macOS CI stays disabled.
- **Win32 editing:** editable controls bind raw model values, including passwords.
  Passwords use the EDIT control's password character; masked snapshot text is
  never installed as the editable value. Native focus changes run a frame and
  synchronize App/accessibility focus. Signal callbacks unregister on app drop.

### Apple numeric canvases

AppKit exposes each numeric canvas as a slider with its label, current
value, minimum, and maximum. Accessibility increment, decrement, and
set-value actions use the same model as drag input. Focused canvases
also accept arrow keys, Home, and End. UIKit exposes numeric canvases
as adjustable VoiceOver elements with increment and decrement actions.

The AppKit and UIKit runtime test binaries exercise an accessibility
increment through each native view. Run those binaries on the relevant
Apple platform to verify native behavior.

## Semantic control projection

Native application runners project the accessibility role alongside arena geometry.
Container-backed checkboxes and numeric editors become real platform controls;
their decorative children are omitted to avoid duplicate native labels. Numeric
editors retain a separate value-and-unit readout beside the slider. Mixed
checkbox state, disabled state and focus eligibility update after each projection,
including changes that do not alter layout. Native slider input is mapped back
into the numeric domain installed on the control before reaching the frontend.
Win32 chooses trackbar resolution and arrow-key increments from the installed
numeric step, bounded by the platform integer range. Win32 delivers canvas keys and accessibility actions in the native input queue.
Direct embedders
can use `Projector::apply_accessible_snapshot` and implement
`NativeHost::set_control_state` for their own hosts. Custom canvas accessibility
and per-control typography are separate projection responsibilities.


### GTK numeric canvases

A numeric canvas uses a GTK range to expose its label and numeric
domain to keyboard and assistive technology. The canvas retains
its picture and pointer gestures. The same widget receives focus and
updates the Rust value through native range signals.

GTK labels, buttons, checkboxes and entries apply size, weight, italic,
underline and strikethrough through Pango. AppKit and UIKit apply these
styles to labels and button titles. Apple text editors apply size, weight
and italic while retaining native selection and input behavior. UIKit
switches have no visible title. Native toolkits lay out and wrap their text.

Unchanged projected image pixels reuse their native image. Recreating a native
view invalidates its installed image.

On Win32, GTK and AppKit, use `install_menu` for the first application
menu group and `replace_menu` when its command list changes. Invalid
replacements leave the installed group and pending commands intact. A
successful replacement discards pending commands from the previous group.

Win32 and AppKit project radio roles as native radio buttons. IRUI owns the
selection state and applies it after native activation. GTK and UIKit use
their existing shared checkable-control paths.
