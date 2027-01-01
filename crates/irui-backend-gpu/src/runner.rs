//! GPU window runner with optional in-place software recovery.
use crate::gpu::{decide_gpu_recovery, FallbackPolicy, RecoveryDecision, WgpuRenderer};
use crate::GpuError;
use irui_core::core::*;
#[cfg(feature = "accesskit-winit")]
use irui_frontends::ui::FrameInput;
use irui_frontends::ui::{App, Program};
use irui_frontends::winit_input::{run_winit_loop, PresentRetry, WinitBackend, WinitInput};
use std::sync::Arc;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::window::Window;

/// User event posted by signal/effect wakers.
#[derive(Debug)]
pub struct IruiWake;
irui_frontends::define_winit_runner_extras!();

#[derive(Default)]
struct GpuBackend {
    renderer: Option<WgpuRenderer>,
    window: Option<Arc<Window>>,
    #[cfg(feature = "cpu-fallback")]
    cpu: Option<irui_backend_cpu::softbuffer_runner::CpuPresenter>,
    extras: RunnerExtras,
    retry: PresentRetry,
    policy: FallbackPolicy,
    failures: u32,
    error: Option<Box<dyn std::error::Error>>,
    #[cfg(debug_assertions)]
    test_loss_after: Option<u64>,
}
impl GpuBackend {
    fn open_gpu(
        el: &ActiveEventLoop,
        window: &Arc<Window>,
    ) -> Result<WgpuRenderer, Box<dyn std::error::Error>> {
        let phys = window.inner_size();
        let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(el.owned_display_handle()),
        ));
        let surface = inst.create_surface(window.clone()).map_err(|error| {
            let adapters = pollster::block_on(inst.enumerate_adapters(wgpu::Backends::all()));
            if adapters.is_empty() {
                GpuError::no_graphics_driver()
            } else {
                GpuError::CreateSurface(error)
            }
        })?;
        Ok(WgpuRenderer::for_surface(
            &inst,
            surface,
            phys.width.max(1),
            phys.height.max(1),
        )?)
    }
    fn activate_cpu<P: Program>(
        &mut self,
        _app: &mut App<P>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        #[cfg(feature = "cpu-fallback")]
        {
            // Release the GPU surface before software presentation claims the window.
            self.renderer = None;
            let window = self
                .window
                .clone()
                .ok_or_else(|| std::io::Error::other("window unavailable during GPU recovery"))?;
            self.cpu = Some(irui_backend_cpu::softbuffer_runner::CpuPresenter::new(
                window,
            )?);
            _app.set_cpu_render(true);
            self.failures = 0;
            self.retry.after_present(true);
            eprintln!("irui: using CPU presentation on the existing window");
            Ok(())
        }
        #[cfg(not(feature = "cpu-fallback"))]
        Err(std::io::Error::other(
            "GPU recovery requires the cpu-fallback feature (irui: softbuffer)",
        )
        .into())
    }
    fn is_minimized(&self) -> bool {
        self.window.as_ref().is_some_and(|window| {
            let size = window.inner_size();
            size.width == 0 || size.height == 0 || window.is_minimized() == Some(true)
        })
    }
}
impl GpuBackend {
    fn render_effective_frame<P: Program>(
        &mut self,
        app: &mut App<P>,
        frame: &irui_frontends::ui::FrameInput,
    ) {
        if self.error.is_some() {
            return;
        }
        if let Some(renderer) = &self.renderer {
            let lost = renderer.is_device_lost();
            #[cfg(debug_assertions)]
            let lost = lost
                || (app.has_presented()
                    && self
                        .test_loss_after
                        .is_some_and(|limit| renderer.frames_presented >= limit));
            #[cfg(debug_assertions)]
            if lost && !renderer.is_device_lost() {
                eprintln!(
                    "irui: test GPU-loss signal after {} presentations",
                    renderer.frames_presented
                );
            }
            match decide_gpu_recovery(lost, self.failures, self.policy) {
                RecoveryDecision::FallbackToCpu => {
                    if let Err(error) = self.activate_cpu(app) {
                        self.error = Some(error);
                        return;
                    }
                }
                RecoveryDecision::Abort => {
                    self.error = Some(std::io::Error::other("GPU presentation failed; update the graphics driver or enable software fallback").into());
                    return;
                }
                RecoveryDecision::Continue | RecoveryDecision::Reconfigure => {}
            }
        }
        #[cfg(feature = "cpu-fallback")]
        if let Some(cpu) = &mut self.cpu {
            let mut error = None;
            app.frame_and_present(frame, |app, stats| {
                if stats.skipped && !cpu.needs_present() {
                    return false;
                }
                match cpu.present(app) {
                    Ok(presented) => presented,
                    Err(failure) => {
                        error = Some(failure);
                        false
                    }
                }
            });
            self.error = error;
            return;
        }
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let before = renderer.frames_presented;
        let stats = app.frame_with_present(frame, renderer, |renderer| {
            renderer.frames_presented != before
        });
        if !stats.skipped {
            let presented = renderer.frames_presented != before;
            self.failures = if presented {
                0
            } else {
                self.failures.saturating_add(1)
            };
            let redraw = !presented || std::mem::take(&mut renderer.surface_lost);
            self.retry.after_present(!redraw);
            if redraw {
                app.request_repaint(irui_frontends::ui::ROOT_ID);
            }
            #[cfg(debug_assertions)]
            if presented
                && self
                    .test_loss_after
                    .is_some_and(|limit| renderer.frames_presented >= limit)
            {
                app.wake_in(std::time::Duration::ZERO);
            }
        }
    }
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
        proxy: &EventLoopProxy<RunnerEvent>,
        window: &Arc<Window>,
        app: &mut App<P>,
        _: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.window = Some(window.clone());
        #[cfg(debug_assertions)]
        if let Some(value) = std::env::var_os("IRUI_TEST_GPU_LOSS_AFTER") {
            self.test_loss_after = Some(
                value
                    .to_str()
                    .ok_or_else(|| {
                        std::io::Error::other("IRUI_TEST_GPU_LOSS_AFTER must be an integer")
                    })?
                    .parse()?,
            );
        }
        match Self::open_gpu(el, window) {
            Ok(mut renderer) => {
                let proxy = proxy.clone();
                renderer.set_device_lost_waker(move || {
                    // The event loop may already be closed when the device drops.
                    let _ = proxy.send_event(RunnerEvent::Wake);
                });
                self.renderer = Some(renderer);
                app.set_cpu_render(false);
            }
            Err(error) if self.policy == FallbackPolicy::AutoFallbackToCpu => {
                self.activate_cpu(app).map_err(|cpu_error| std::io::Error::other(format!("GPU initialization failed ({error}); software fallback failed: {cpu_error}")))?;
            }
            Err(error) => return Err(error),
        }
        #[cfg(feature = "shaped-text")]
        {
            let system = std::rc::Rc::new(irui_layout::shaping::CosmicTextSystem::new());
            app.set_text_system(system.clone());
            if let Some(renderer) = &mut self.renderer {
                renderer.set_dynamic_text_system(system);
            }
        }
        #[cfg(feature = "accesskit-winit")]
        {
            app.set_hidden_init(true);
            if let Some(renderer) = &mut self.renderer {
                app.frame_with(&FrameInput::default(), renderer);
            } else {
                app.frame(&FrameInput::default());
            }
            app.set_hidden_init(false);
            self.extras.install_a11y(el, window, proxy, app, "windowed");
            app.resize(app.viewport);
        }
        Ok(())
    }
    fn on_user_event(&mut self, event: RunnerEvent, app: Option<&mut App<P>>) -> bool {
        self.extras.on_user_event(event, app)
    }
    fn on_window_event(&mut self, window: &Window, event: &WindowEvent) {
        self.extras.on_window_event(window, event);
    }
    fn on_resize(&mut self, size: Size) {
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(size);
        }
        #[cfg(feature = "cpu-fallback")]
        if let Some(cpu) = &mut self.cpu {
            cpu.invalidate();
        }
    }
    fn on_redraw(&mut self, app: &mut App<P>, input: &mut WinitInput) {
        if self.is_minimized() || self.error.is_some() {
            return;
        }
        let frame = self.extras.take_frame(input, app);
        self.render_effective_frame(app, &frame);
        self.extras.after_frame(app);
    }
    fn take_error(&mut self) -> Option<Box<dyn std::error::Error>> {
        self.error.take()
    }
    fn wake_deadline(&self, app: Option<std::time::Instant>) -> Option<std::time::Instant> {
        if self.is_minimized() {
            None
        } else {
            self.extras.wake_deadline(self.retry.wake_deadline(app))
        }
    }
    fn paste(&self) -> Option<String> {
        self.extras.paste()
    }
    fn copy(&self, text: &str) {
        self.extras.copy(text);
    }
}

/// Run a GPU window with an explicit recovery policy. `AutoFallbackToCpu`
/// requires `cpu-fallback`; the irui `softbuffer` feature enables it.
pub fn run_windowed_with_policy<P: Program>(
    model: P::Model,
    title: &str,
    size: Size,
    policy: FallbackPolicy,
) -> Result<(), Box<dyn std::error::Error>> {
    run_winit_loop::<P, RunnerEvent, _>(
        model,
        title,
        size,
        true,
        GpuBackend {
            policy,
            ..Default::default()
        },
    )
}
/// Run a GPU window, retrying transient surface failures and reporting device loss.
pub fn run_windowed<P: Program>(
    model: P::Model,
    title: &str,
    size: Size,
) -> Result<(), Box<dyn std::error::Error>> {
    run_windowed_with_policy::<P>(model, title, size, FallbackPolicy::Retry)
}

/// Run coordinated GPU windows with independent surfaces, input and recovery.
/// `AutoFallbackToCpu` preserves each failed window's App and model in place.
#[cfg(feature = "cpu-fallback")]
pub fn run_multi_window_gpu<P: Program>(
    application: irui_backend_cpu::multi_window::MultiWindowApp<P>,
    on_close: impl FnMut(irui_core::window::WindowId, &mut App<P>) -> irui_core::window::CloseDecision,
    policy: FallbackPolicy,
) -> Result<(), Box<dyn std::error::Error>> {
    struct Presenter {
        backend: GpuBackend,
        needs_repaint: bool,
    }
    impl<P: Program> irui_backend_cpu::multi_window::WindowPresenter<P> for Presenter {
        fn frame(
            &mut self,
            app: &mut App<P>,
            input: &irui_frontends::ui::FrameInput,
        ) -> Result<(), Box<dyn std::error::Error>> {
            if self.backend.is_minimized() && self.backend.error.is_none() {
                // Process automation and other input without acquiring a surface.
                app.frame_and_present(input, |_, _| false);
                self.needs_repaint = true;
                return Ok(());
            }
            if std::mem::take(&mut self.needs_repaint) {
                // Repaint the retained scene without discarding input geometry.
                app.request_repaint(irui_frontends::ui::ROOT_ID);
            }
            self.backend.render_effective_frame(app, input);
            self.backend.error.take().map_or(Ok(()), Err)
        }
        fn invalidate(&mut self) {
            if let (Some(renderer), Some(window)) =
                (&mut self.backend.renderer, &self.backend.window)
            {
                let size = window.inner_size();
                renderer.resize(Size::new(size.width as f32, size.height as f32));
            }
            if let Some(cpu) = &mut self.backend.cpu {
                cpu.invalidate();
            }
        }
        fn redraw_suspended(&self) -> bool {
            self.backend.is_minimized()
        }
        fn wake_deadline(&self) -> Option<std::time::Instant> {
            self.backend.retry.wake_deadline(None)
        }
    }
    application.run_with_presenter(on_close, move |el, window, app, wake| {
        let mut backend = GpuBackend {
            window: Some(window.clone()),
            policy,
            ..Default::default()
        };
        #[cfg(debug_assertions)]
        if let Some(value) = std::env::var_os("IRUI_TEST_GPU_LOSS_AFTER") {
            backend.test_loss_after = Some(
                value
                    .to_str()
                    .ok_or_else(|| {
                        std::io::Error::other("IRUI_TEST_GPU_LOSS_AFTER must be an integer")
                    })?
                    .parse()?,
            );
        }
        match GpuBackend::open_gpu(el, &window) {
            Ok(mut renderer) => {
                renderer.set_device_lost_waker(move || wake());
                #[cfg(feature = "shaped-text")]
                {
                    let system = std::rc::Rc::new(irui_layout::shaping::CosmicTextSystem::new());
                    app.set_text_system(system.clone());
                    renderer.set_dynamic_text_system(system);
                }
                backend.renderer = Some(renderer);
                app.set_cpu_render(false);
                eprintln!("irui: coordinated window uses GPU presentation");
            }
            Err(error) if policy == FallbackPolicy::AutoFallbackToCpu => {
                backend.activate_cpu(app).map_err(|failure| {
                    std::io::Error::other(format!(
                        "GPU initialization failed ({error}); CPU recovery failed: {failure}"
                    ))
                })?;
            }
            Err(error) => return Err(error),
        }
        Ok(Box::new(Presenter {
            backend,
            needs_repaint: false,
        }))
    })
}
