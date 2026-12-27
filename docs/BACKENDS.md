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
| Terminal | `tui` | | ANSI text through crossterm | Experimental |
| Other CPU renderers | `tiny-skia`, `vello-cpu` | | Those libraries, offscreen | Experimental |

## Which graphics API, and which OpenGL version?

wgpu chooses at run time. This is
[wgpu 31's own support table](https://github.com/gfx-rs/wgpu#supported-platforms),
which IRUI inherits by using its default features:

| System | First choice | OpenGL in wgpu |
| --- | --- | --- |
| Windows | Vulkan or Direct3D 12 | Best effort, OpenGL 3.3 or newer |
| Linux | Vulkan | Best effort, OpenGL ES 3.0 or newer |
| macOS | Metal | Only through ANGLE, which IRUI does not enable |

Do not count on the OpenGL column for an IRUI window. IRUI has not tested it,
and it creates wgpu without the display handle that wgpu's OpenGL path can
need, on Wayland in particular. For a machine without Vulkan, Direct3D 12 or
Metal, use the CPU window.

## When there is no usable GPU

Build with `softbuffer` and `irui::run` tries to create a GPU device before it
opens the window. If that fails it uses the CPU window. If the device works but
the window surface then fails, `run` returns an error instead of switching.
Without `softbuffer` there is no fallback.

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
