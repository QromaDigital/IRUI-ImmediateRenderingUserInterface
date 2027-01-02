# Rendering backends and power use

One scene, several ways to draw it. IRUI has no hand-written OpenGL, Vulkan,
Metal or Direct3D code: the GPU path is [wgpu](https://github.com/gfx-rs/wgpu),
and wgpu talks to the graphics API.

| Backend | Cargo feature | Entry point | Draws with | Status |
| --- | --- | --- | --- | --- |
| GPU window | `window` (default) | `irui::run`, `run_windowed` | wgpu 31, window by winit 0.30 | Primary |
| CPU window | `softbuffer` | `run_windowed_cpu` | IRUI's own CPU renderer, shown through softbuffer | Primary |
| Bare metal | `no_std` core, no feature | [`embedded/`](../embedded/README.md) | Strips of pixels sent to the display | Primary; checked in a simulator and QEMU, not yet on a physical board |
| Native Win32 controls | `win32` | `irui::run_native` | Windows' own controls | Experimental |
| Native GTK / AppKit / UIKit | `gtk` / `appkit` / `uikit` | `irui::run_native` on the matching target | Platform controls and bounded custom canvases | Experimental; Apple runtime verification is manual |
| Browser LiveView | `web` | `WebApp`, `examples/liveview_counter` | Binary scene/control/graphics patches, browser DOM and canvas | Experimental; requires a Rust server |
| Terminal | `tui` | | ANSI text through crossterm | Experimental |
| Other CPU renderers | `tiny-skia`, `vello-cpu` | `TinySkiaDevice`, `VelloCpuDevice` | Native simple shapes; reference fallback for complete scenes | Offscreen devices |

The terminal app waits for input, effects, and deadlines. Its input reader
uses a bounded wait so it releases the terminal on programmatic exit,
before raw mode is restored. The runner enables bracketed paste for terminal
emulators that support it and restores the mode on exit.

The alternative CPU devices render clipping, rounded geometry, shadows, lines,
registered RGBA images and text through the reference rasterizer when the native
path cannot represent the scene. They no longer silently drop these operations.
Call `sync_images` for registered images and `set_text_system(Some(system))` to
use the same shaping system as the app; otherwise text uses the bitmap font.
Tiny-skia retains damage-scoped output updates. Complex fallback scenes currently
rasterize a complete reference frame before copying damaged regions; this is a
correctness path, not a performance claim for those engines.

Terminal scenes retain real Unicode text and ANSI bold/italic attributes, with
attribute reset when subsequent cells use normal text. Nested scene clips apply
to text and geometry. Lines, borders, shadows and registered images are rasterized
to terminal-cell colors. When rendering through the app, register assets with
`App::register_image`; the app syncs them to the device each frame. For direct
device use, pass the image store to `GpuDevice::sync_images`. Cell quantization
cannot match pixel surfaces or font shaping, and physical terminal support for
italic/true-color attributes depends on the emulator. This is a terminal mapping,
not a claim of pixel-identical output.

Coordinated windows use `irui::MultiWindowApp::run` (CPU) or
`irui::run_multi_window_gpu` (GPU with an explicit fallback policy). Each window
owns its presentation surface and input; one window's GPU recovery does not
replace the others. The `multi_window` and `docking_windows` examples exercise
lifecycle and pane tear-off. See [testing](../TESTING.md) for the real-window
smoke checks.

## Which graphics API, and which OpenGL version?

wgpu chooses at run time. This is
[wgpu 31's own support table](https://github.com/gfx-rs/wgpu#supported-platforms),
which IRUI inherits by using its default features:

| System | First choice | OpenGL in wgpu |
| --- | --- | --- |
| Windows | Vulkan or Direct3D 12 | Best effort, OpenGL 3.3 or newer |
| Linux | Vulkan | Best effort, OpenGL ES 3.0 or newer |
| macOS | Metal | Only through ANGLE, which IRUI does not enable |

What IRUI has tested of the OpenGL column:

- **Linux: tested.** CI opens a window on X11 and on Wayland with Mesa's OpenGL
  driver and no Vulkan driver, and checks the pixels on screen
  ([window check](../scripts/linux_window_smoke.sh)). The driver is Mesa's
  software renderer; OpenGL on a physical graphics card has not been tested.
  Versions 0.2.3 and older cannot open an OpenGL window on Linux.
- **Windows and macOS: not tested.** Use Vulkan, Direct3D 12 or Metal there, or
  the CPU window.

## When there is no usable GPU

Build with `softbuffer` and `irui::run` tries to create a GPU device before it
opens the window. If that fails it uses the CPU window. Supported unrecoverable
surface/device failures can also replace the presenter with CPU in the same
window. Recovery preserves application state; ordinary transient surface errors
are retried according to the recovery policy.
Without `softbuffer` there is no fallback: with no graphics driver at all, the
window fails to open with `GpuError::NoGraphicsDriver`, which says what to install.

Minimal Linux systems and containers often have no driver. On Debian and Ubuntu,
`mesa-vulkan-drivers` adds Vulkan, and `libegl1` with `libegl-mesa0` adds OpenGL.
Both include a software renderer for machines without a graphics card.

IRUI asks wgpu for the low-power adapter, so a laptop with two GPUs should use
the integrated one.

## Power and battery

**Battery life has not been measured**, for IRUI or against Slint or anyone else.
What has been measured is how much work a window does when nothing happens:

- CI opens a real window on Linux on every change and fails unless an untouched
  window draws 0 frames and uses about 0 CPU, and unless pointer motion over empty
  space repaints nothing ([idle check](../scripts/idle_e2e.py)).
- On Windows, the same 60-row window in IRUI 0.2.3 and Slint 1.19.1, in
  milliseconds of one CPU core per second (10 is 1%):

| Window | Untouched | One label changing 10×/s | Pointer moving |
| --- | ---: | ---: | ---: |
| IRUI, CPU | 0.00 | 3.9 | 18.7 |
| Slint, CPU | 0.00 | 7.8 | 22.1 |
| IRUI, GPU | 3.2 | 23.1 | 19.2 |
| Slint, GPU | 0.00 | 23.9 | 20.5 |

The 3.2 ms in IRUI's idle GPU window is NVIDIA driver threads that wgpu's Vulkan
and Direct3D 12 devices start; IRUI's own thread uses none. The CPU window does
not have that cost. [Method, raw runs and limits](https://github.com/QromaDigital/IRUI-compare-bench/tree/main/idle-windows)

So the fair claim is "an idle window does no work of its own", not "uses less
battery than Slint".

### Coordinated GPU windows

With `softbuffer`, `run_multi_window_gpu(application, on_close, policy)` runs the
same `MultiWindowApp` and `WindowCommands` on independent GPU surfaces. Each
window retains its App, effects, accessibility, automation and input state.
`AutoFallbackToCpu` recovers only the affected surface into software presentation;
other windows keep their own renderer. Retry deadlines join the host's earliest
application deadline and idle windows sleep. `MultiWindowApp::run` remains the
explicit CPU path; `run_with_presenter` allows other presentation implementations.

Set `IRUI_MULTI_GPU=1` when running the `multi_window` example. In debug builds,
`IRUI_TEST_GPU_LOSS_AFTER=1` exercises recovery after successful presentation.
The smoke script requires two GPU-initialization diagnostics in GPU mode and
two software-recovery diagnostics when fault injection is requested, so silently
starting on CPU cannot count as a GPU pass.
