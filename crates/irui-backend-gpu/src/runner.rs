//! winit runner for the wgpu renderer (feature `window`): event loop
//! feeding `FrameInput` with IME and optional AccessKit and clipboard support.

use crate::gpu::WgpuRenderer;
use crate::GpuError;
use irui_core::core::*;
use irui_frontends::ui::{App, Program};
use irui_frontends::winit_input::{run_winit_loop, PresentRetry, WinitBackend, WinitInput};
use std::sync::Arc;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::window::Window;

/// User event posted by the signal waker (see `register_wakeup`): a
/// `Signal::set` from any thread wakes the loop to request a redraw, so idle
/// apps sleep in `ControlFlow::Wait` instead of spinning view+hash.
#[derive(Debug)]
pub struct IruiWake;

irui_frontends::define_winit_runner_extras!();

#[derive(Default)]
struct GpuBackend {
    renderer: Option<WgpuRenderer>,
    extras: RunnerExtras,
    retry: PresentRetry,
}

impl<P: Program> WinitBackend<P, RunnerEvent> for GpuBackend {
    fn wake_event() -> RunnerEvent {
        RunnerEvent::Wake
    }
    fn hide_until_ready(&self) -> bool {
        cfg!(feature = "accesskit-winit")
    }
    fn on_init(
        &mut self,
        el: &ActiveEventLoop,
        _proxy: &EventLoopProxy<RunnerEvent>,
        window: &Arc<Window>,
        _app: &mut App<P>,
        smoke: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let phys = window.inner_size();
        // Without the display handle, EGL opens a display that cannot present
        // to X11 or Wayland windows, so OpenGL finds no compatible adapter.
        let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(el.owned_display_handle()),
        ));
        let surf = inst.create_surface(window.clone()).map_err(|error| {
            let adapters = pollster::block_on(inst.enumerate_adapters(wgpu::Backends::all()));
            if adapters.is_empty() {
                GpuError::no_graphics_driver()
            } else {
                GpuError::CreateSurface(error)
            }
        })?;
        let mut r = WgpuRenderer::for_surface(&inst, surf, phys.width, phys.height)?;
        _app.set_cpu_render(false);
        #[cfg(feature = "shaped-text")]
        {
            let sys = std::rc::Rc::new(irui_layout::shaping::CosmicTextSystem::new());
            _app.set_text_system(sys.clone());
            r.set_dynamic_text_system(sys);
        }
        let _ = smoke;
        #[cfg(feature = "accesskit-winit")]
        {
            _app.set_hidden_init(true);
            let _ = _app.frame_with(&irui_frontends::ui::FrameInput::default(), &mut r);
            _app.set_hidden_init(false);
            self.extras
                .install_a11y(el, window, _proxy, _app, "windowed");
            // That frame ran only to build the accessibility tree while the
            // window is hidden; forget it so the first visible frame paints.
            _app.resize(_app.viewport);
        }
        self.renderer = Some(r);
        Ok(())
    }
    fn on_user_event(&mut self, ev: RunnerEvent, app: Option<&mut App<P>>) -> bool {
        self.extras.on_user_event(ev, app)
    }
    fn on_window_event(&mut self, w: &Window, ev: &WindowEvent) {
        self.extras.on_window_event(w, ev);
    }
    fn on_resize(&mut self, size: Size) {
        if let Some(r) = &mut self.renderer {
            r.resize(size);
        }
    }
    fn on_redraw(&mut self, app: &mut App<P>, input: &mut WinitInput) {
        let Some(r) = &mut self.renderer else { return };
        // On a window surface the renderer submits a frame only after acquiring
        // a surface texture, then presents it before returning from draw.
        let before = r.frames_presented;
        let stats = app.frame_with_present(&self.extras.take_frame(input, app), r, |r| {
            r.frames_presented != before
        });
        if !stats.skipped {
            let redraw = !app.has_presented() || std::mem::take(&mut r.surface_lost);
            self.retry.after_present(!redraw);
            if redraw {
                // The scene itself may be unchanged when the surface is available again.
                app.resize(app.viewport);
            }
        }
        self.extras.after_frame(app);
    }
    fn wake_deadline(&self, app: Option<std::time::Instant>) -> Option<std::time::Instant> {
        self.extras.wake_deadline(self.retry.wake_deadline(app))
    }
    fn paste(&self) -> Option<String> {
        self.extras.paste()
    }
    fn copy(&self, text: &str) {
        self.extras.copy(text);
    }
}

/// Open a real window and run the Elm loop until closed. Coordinates are
/// logical pixels; the runner tracks window scale-factor changes and updates
/// the viewport automatically.
pub fn run_windowed<P: Program>(
    model: P::Model,
    title: &str,
    size: Size,
) -> Result<(), Box<dyn std::error::Error>> {
    run_winit_loop::<P, RunnerEvent, _>(model, title, size, true, GpuBackend::default())
}
