//! Coordinated OS windows, with one App, input stream and presenter per window.

use crate::softbuffer_runner::CpuPresenter;
use irui_core::core::{register_wakeup_guard, Size};
use irui_core::window::{CloseDecision, WindowConfig, WindowId, WindowManager};
use irui_frontends::ui::{App, FrameInput, Program};
use irui_frontends::winit_input::{logical_size, InputResponse, WindowOptions, WinitInput};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId as NativeWindowId};

irui_frontends::define_winit_runner_extras!();

type OpenCompletion = Box<dyn FnOnce(Result<(), String>)>;
/// Rendering contract for one coordinated window. Presenters keep recovery local
/// to that window and must report fatal errors instead of losing input/model state.
pub trait WindowPresenter<P: Program> {
    /// Process exactly one effective input frame and record successful presentation.
    fn frame(
        &mut self,
        app: &mut App<P>,
        input: &FrameInput,
    ) -> Result<(), Box<dyn std::error::Error>>;
    /// Invalidate presentation after a surface resize.
    fn invalidate(&mut self);
    /// Whether the host should wait for window events rather than schedule redraws.
    /// Explicit input frames can still be processed without presenting.
    fn redraw_suspended(&self) -> bool {
        false
    }
    /// Earliest retry deadline, combined with application and devtools deadlines.
    fn wake_deadline(&self) -> Option<Instant> {
        None
    }
}
impl<P: Program> WindowPresenter<P> for CpuPresenter {
    fn frame(
        &mut self,
        app: &mut App<P>,
        input: &FrameInput,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut error = None;
        app.frame_and_present(input, |app, stats| {
            if stats.skipped && !self.needs_present() {
                return false;
            }
            match self.present(app) {
                Ok(presented) => presented,
                Err(failure) => {
                    error = Some(failure);
                    false
                }
            }
        });
        error.map_or(Ok(()), Err)
    }
    fn invalidate(&mut self) {
        CpuPresenter::invalidate(self);
    }
}

type PresenterFactory<P> = Box<
    dyn FnMut(
        &ActiveEventLoop,
        Arc<Window>,
        &mut App<P>,
        Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn WindowPresenter<P>>, Box<dyn std::error::Error>>,
>;

enum Command<M> {
    Open(WindowId, WindowConfig, M, Option<OpenCompletion>),
    Close(WindowId),
    Focus(WindowId),
    Resize(WindowId, Size),
}

struct Shared<M> {
    manager: WindowManager,
    commands: VecDeque<Command<M>>,
}

/// UI-thread handle for opening, focusing and closing coordinated windows.
/// Commands are bounded to 64 and an application has at most 16 windows.
pub struct WindowCommands<M>(Weak<RefCell<Shared<M>>>);

impl<M> Clone for WindowCommands<M> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<M> WindowCommands<M> {
    /// Queue a real OS window and reserve its stable application identity.
    pub fn open(&self, config: WindowConfig, model: M) -> Result<WindowId, &'static str> {
        self.queue_open(config, model, None)
    }

    /// Queue a window and report its creation result on the UI thread, after
    /// the native window and presenter are ready or their setup has failed.
    /// Rejected requests return immediately without calling the completion.
    /// A creation failure leaves any existing windows running.
    pub fn open_with_result(
        &self,
        config: WindowConfig,
        model: M,
        complete: impl FnOnce(Result<(), String>) + 'static,
    ) -> Result<WindowId, &'static str> {
        self.queue_open(config, model, Some(Box::new(complete)))
    }

    fn queue_open(
        &self,
        config: WindowConfig,
        model: M,
        complete: Option<OpenCompletion>,
    ) -> Result<WindowId, &'static str> {
        if !config.size.w.is_finite()
            || !config.size.h.is_finite()
            || config.size.w <= 0.0
            || config.size.h <= 0.0
        {
            return Err("window size must be finite and positive");
        }
        let valid =
            |size: Size| size.w.is_finite() && size.h.is_finite() && size.w >= 0.0 && size.h >= 0.0;
        if config.min_size.is_some_and(|size| !valid(size))
            || config.max_size.is_some_and(|size| !valid(size))
            || config
                .position
                .is_some_and(|point| !point.x.is_finite() || !point.y.is_finite())
            || config
                .min_size
                .zip(config.max_size)
                .is_some_and(|(minimum, maximum)| minimum.w > maximum.w || minimum.h > maximum.h)
        {
            return Err("window constraints must be finite and ordered");
        }
        let shared = self.0.upgrade().ok_or("application has stopped")?;
        let mut shared = shared.borrow_mut();
        if shared.commands.len() >= 64 || shared.manager.len() >= 16 {
            return Err("window or command capacity reached");
        }
        let id = shared.manager.open(config.clone());
        shared
            .commands
            .push_back(Command::Open(id, config, model, complete));
        Ok(id)
    }

    /// Queue a close request. The application's close interceptor still runs.
    pub fn close(&self, id: WindowId) -> Result<(), &'static str> {
        self.queue(id, Command::Close(id))
    }

    /// Ask the OS to focus a window without changing another window's input.
    pub fn focus(&self, id: WindowId) -> Result<(), &'static str> {
        self.queue(id, Command::Focus(id))
    }

    /// Request a logical inner size; the registry updates on the OS resize event.
    pub fn resize(&self, id: WindowId, size: Size) -> Result<(), &'static str> {
        if !size.w.is_finite() || !size.h.is_finite() || size.w <= 0.0 || size.h <= 0.0 {
            return Err("window size must be finite and positive");
        }
        self.queue(id, Command::Resize(id, size))
    }

    fn queue(&self, id: WindowId, command: Command<M>) -> Result<(), &'static str> {
        let shared = self.0.upgrade().ok_or("application has stopped")?;
        let mut shared = shared.borrow_mut();
        if shared.manager.get(id).is_none() {
            return Err("unknown window");
        }
        if shared.commands.len() >= 64 {
            return Err("window command capacity reached");
        }
        shared.commands.push_back(command);
        Ok(())
    }

    /// Snapshot of live and queued windows, including the latest OS focus state.
    pub fn windows(&self) -> WindowManager {
        self.0
            .upgrade()
            .map_or_else(WindowManager::new, |shared| shared.borrow().manager.clone())
    }
}

/// Builds and runs a coordinated set of windows for one Program type.
/// Models can share signals and hold cloned WindowCommands to create tool windows.
pub struct MultiWindowApp<P: Program> {
    commands: WindowCommands<P::Model>,
    shared: Rc<RefCell<Shared<P::Model>>>,
}

impl<P: Program> Default for MultiWindowApp<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: Program> MultiWindowApp<P> {
    /// Create an application with no windows. Queue at least one before run.
    pub fn new() -> Self {
        let shared = Rc::new(RefCell::new(Shared {
            manager: WindowManager::new(),
            commands: VecDeque::new(),
        }));
        Self {
            commands: WindowCommands(Rc::downgrade(&shared)),
            shared,
        }
    }

    /// Clone the UI-thread command handle.
    pub fn commands(&self) -> WindowCommands<P::Model> {
        self.commands.clone()
    }

    /// Run the native event loop until the final window closes. Close requests
    /// from both the OS and commands pass through on_close; Prevent keeps it open.
    pub fn run(
        self,
        on_close: impl FnMut(WindowId, &mut App<P>) -> CloseDecision,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.run_with_presenter(on_close, |_, window, _, _| {
            Ok(Box::new(CpuPresenter::new(window)?))
        })
    }

    /// Run coordinated windows with a renderer factory. The GPU backend supplies
    /// `run_multi_window_gpu`; custom presenters can use the same input/lifecycle host.
    pub fn run_with_presenter(
        self,
        on_close: impl FnMut(WindowId, &mut App<P>) -> CloseDecision,
        factory: impl FnMut(
                &ActiveEventLoop,
                Arc<Window>,
                &mut App<P>,
                Arc<dyn Fn() + Send + Sync>,
            ) -> Result<Box<dyn WindowPresenter<P>>, Box<dyn std::error::Error>>
            + 'static,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if self.commands.windows().is_empty() {
            return Err(std::io::Error::other("queue an initial window before run").into());
        }
        let event_loop = EventLoop::<RunnerEvent>::with_user_event().build()?;
        let proxy = event_loop.create_proxy();
        let wake = proxy.clone();
        let _wakeup_guard = register_wakeup_guard(move || {
            let _ = wake.send_event(RunnerEvent::Wake);
        });
        let mut host = Host::<P, _> {
            shared: self.shared,
            windows: HashMap::new(),
            proxy,
            on_close,
            factory: Box::new(factory),
            error: None,
        };
        event_loop.run_app(&mut host)?;
        if let Some(error) = host.error {
            return Err(error);
        }
        Ok(())
    }
}

struct Hosted<P: Program> {
    id: WindowId,
    window: Arc<Window>,
    app: App<P>,
    input: WinitInput,
    presenter: Box<dyn WindowPresenter<P>>,
    extras: RunnerExtras,
    #[cfg(feature = "automation")]
    automation: Option<irui_frontends::automation::Automation>,
}

impl<P: Program> Hosted<P> {
    fn render(
        &mut self,
        input: &irui_frontends::ui::FrameInput,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let result = self.presenter.frame(&mut self.app, input);
        self.extras.after_frame(&self.app);
        result
    }
}

struct Host<P: Program, F> {
    shared: Rc<RefCell<Shared<P::Model>>>,
    windows: HashMap<NativeWindowId, Hosted<P>>,
    proxy: EventLoopProxy<RunnerEvent>,
    on_close: F,
    factory: PresenterFactory<P>,
    error: Option<Box<dyn std::error::Error>>,
}

impl<P: Program, F: FnMut(WindowId, &mut App<P>) -> CloseDecision> Host<P, F> {
    fn close(&mut self, id: WindowId) {
        let native = self
            .windows
            .iter()
            .find(|(_, host)| host.id == id)
            .map(|(&id, _)| id);
        if let Some(native) = native {
            let host = self.windows.get_mut(&native).expect("live window");
            if (self.on_close)(id, &mut host.app) == CloseDecision::Allow {
                self.windows.remove(&native);
                self.shared
                    .borrow_mut()
                    .manager
                    .request_close(id, CloseDecision::Allow);
                for remaining in self.windows.values() {
                    remaining.window.request_redraw();
                }
            } else {
                host.app.cancel_exit_request();
                host.window.request_redraw();
            }
        }
    }

    fn open(
        &mut self,
        el: &ActiveEventLoop,
        id: WindowId,
        config: WindowConfig,
        model: P::Model,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let options = WindowOptions {
            min_size: config.min_size,
            max_size: config.max_size,
            position: config.position,
            resizable: config.resizable,
            decorations: config.decorations,
            maximized: config.maximized,
            always_on_top: config.always_on_top,
            fullscreen: config.fullscreen,
        };
        let attributes = options.apply_to(
            Window::default_attributes()
                .with_title(&config.title)
                .with_visible(false)
                .with_inner_size(winit::dpi::LogicalSize::new(config.size.w, config.size.h)),
        );
        let window = Arc::new(el.create_window(attributes)?);
        let size = window.inner_size();
        let scale = window.scale_factor();
        let mut app = App::<P>::new(model, logical_size(size.width, size.height, scale));
        app.set_title(config.title);
        app.set_scale_factor(scale as f32);
        #[cfg(feature = "shaped-text")]
        app.set_text_system(Rc::new(irui_layout::shaping::CosmicTextSystem::new()));
        let wake = self.proxy.clone();
        app.set_waker(move || {
            let _ = wake.send_event(RunnerEvent::Wake);
        });
        let mut input = WinitInput::default();
        input.set_scale_factor(scale);
        #[allow(unused_mut)]
        let mut extras = RunnerExtras::default();
        #[cfg(feature = "accesskit-winit")]
        {
            app.set_hidden_init(true);
            app.frame(&Default::default());
            app.set_hidden_init(false);
            extras.install_a11y(el, &window, &self.proxy, &app, "multi-window");
            app.resize(app.viewport);
        }

        let proxy = self.proxy.clone();
        let wake = Arc::new(move || {
            let _ = proxy.send_event(RunnerEvent::Wake);
        });
        let presenter = (self.factory)(el, window.clone(), &mut app, wake)?;
        #[cfg(feature = "automation")]
        let automation = if let Some(directory) = std::env::var_os("IRUI_MULTI_AUTOMATION_DIR") {
            use std::io::Write;
            let directory = std::path::PathBuf::from(directory);
            let proxy = self.proxy.clone();
            let wake = move || {
                let _ = proxy.send_event(RunnerEvent::Wake);
            };
            let automation = match std::env::var("IRUI_AUTOMATION_TOKEN") {
                Ok(token) => irui_frontends::automation::Automation::bind_with_token(
                    "127.0.0.1:0",
                    token,
                    wake,
                )?,
                Err(std::env::VarError::NotPresent) => {
                    irui_frontends::automation::Automation::bind("127.0.0.1:0", wake)?
                }
                Err(error) => return Err(error.into()),
            };
            let mut address =
                std::fs::File::create_new(directory.join(format!("window-{}.addr", id.0)))?;
            writeln!(address, "{}", automation.local_addr())?;
            Some(automation)
        } else {
            None
        };
        window.set_visible(true);
        window.request_redraw();
        self.windows.insert(
            window.id(),
            Hosted {
                id,
                window,
                app,
                input,
                presenter,
                extras,
                #[cfg(feature = "automation")]
                automation,
            },
        );
        Ok(())
    }

    fn fail(&mut self, el: &ActiveEventLoop, error: Box<dyn std::error::Error>) {
        self.error = Some(error);
        el.exit();
    }
}

impl<P: Program, F: FnMut(WindowId, &mut App<P>) -> CloseDecision> ApplicationHandler<RunnerEvent>
    for Host<P, F>
{
    fn resumed(&mut self, _: &ActiveEventLoop) {
        for host in self.windows.values() {
            host.window.request_redraw();
        }
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, event: RunnerEvent) {
        match event {
            RunnerEvent::Wake => {
                #[cfg(feature = "automation")]
                {
                    let mut handled = 0;
                    let mut failed = None;
                    for host in self.windows.values_mut() {
                        if let Some(automation) = host.automation.take() {
                            let mut error = None;
                            let presenter = &mut host.presenter;
                            handled += automation.poll_with(&mut host.app, |app, input| {
                                if let Err(failure) = presenter.frame(app, input) {
                                    error = Some(failure);
                                }
                            });
                            host.automation = Some(automation);
                            host.extras.after_frame(&host.app);
                            if error.is_some() {
                                failed = error;
                            }
                        }
                    }
                    if let Some(error) = failed {
                        self.fail(_el, error);
                        return;
                    }
                    if handled > 0 {
                        return;
                    }
                }
                for host in self.windows.values() {
                    host.window.request_redraw();
                }
            }
            #[cfg(feature = "accesskit-winit")]
            RunnerEvent::A11y(event) => {
                if let Some(host) = self.windows.get_mut(&event.window_id) {
                    if host
                        .extras
                        .on_user_event(RunnerEvent::A11y(event), Some(&mut host.app))
                    {
                        host.window.request_redraw();
                    }
                }
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        // Limit work per event-loop turn even when a view opens more windows.
        for _ in 0..64 {
            let command = self.shared.borrow_mut().commands.pop_front();
            match command {
                Some(Command::Open(id, config, model, complete)) => {
                    let result = self.open(el, id, config, model);
                    if result.is_err() {
                        self.shared
                            .borrow_mut()
                            .manager
                            .request_close(id, CloseDecision::Allow);
                    }
                    let recoverable = complete.is_some() && !self.windows.is_empty();
                    if let Some(complete) = complete {
                        complete(result.as_ref().map(|_| ()).map_err(ToString::to_string));
                    }
                    if let Err(error) = result {
                        if !recoverable {
                            self.fail(el, error);
                            return;
                        }
                    }
                    for host in self.windows.values() {
                        host.window.request_redraw();
                    }
                }
                Some(Command::Close(id)) => self.close(id),
                Some(Command::Resize(id, size)) => {
                    if let Some(host) = self.windows.values().find(|host| host.id == id) {
                        let _ = host
                            .window
                            .request_inner_size(winit::dpi::LogicalSize::new(size.w, size.h));
                    }
                }
                Some(Command::Focus(id)) => {
                    if let Some(host) = self.windows.values().find(|host| host.id == id) {
                        host.window.focus_window();
                    }
                }
                None => break,
            }
        }
        let exits: Vec<_> = self
            .windows
            .values()
            .filter(|host| host.app.exit_requested())
            .map(|host| host.id)
            .collect();
        for id in exits {
            self.close(id);
        }
        if self.windows.is_empty() {
            el.exit();
            return;
        }
        let mut deadline = None;
        for host in self.windows.values() {
            if host.presenter.redraw_suspended() {
                continue;
            }
            if let Some(next) = host.extras.wake_deadline(
                host.app
                    .wake_deadline()
                    .into_iter()
                    .chain(host.presenter.wake_deadline())
                    .min(),
            ) {
                deadline = Some(deadline.map_or(next, |old: Instant| old.min(next)));
                if next <= Instant::now() {
                    host.window.request_redraw();
                }
            }
        }
        el.set_control_flow(deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn window_event(&mut self, el: &ActiveEventLoop, native: NativeWindowId, event: WindowEvent) {
        let Some(host) = self.windows.get_mut(&native) else {
            return;
        };
        host.extras.on_window_event(&host.window, &event);
        match event {
            WindowEvent::Destroyed => {
                let id = host.id;
                self.windows.remove(&native);
                self.shared
                    .borrow_mut()
                    .manager
                    .request_close(id, CloseDecision::Allow);
                for remaining in self.windows.values() {
                    remaining.window.request_redraw();
                }
            }
            WindowEvent::CloseRequested => {
                let id = host.id;
                self.close(id);
            }
            WindowEvent::Focused(false) => {
                self.shared.borrow_mut().manager.clear_focused(host.id);
                if host.input.on_event(WindowEvent::Focused(false), || None)
                    == InputResponse::Redraw
                {
                    host.window.request_redraw();
                }
            }
            WindowEvent::Focused(true) => {
                self.shared.borrow_mut().manager.set_focused(host.id);
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                host.input.set_scale_factor(scale_factor);
                host.app.set_scale_factor(scale_factor as f32);
            }
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                host.app.resize(logical_size(
                    size.width,
                    size.height,
                    host.window.scale_factor(),
                ));
                self.shared
                    .borrow_mut()
                    .manager
                    .set_size(host.id, host.app.viewport);
                host.presenter.invalidate();
                host.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                let size = host.window.inner_size();
                if size.width == 0 || size.height == 0 {
                    return;
                }
                let input = host.extras.take_frame(&mut host.input, &host.app);
                let error = host.render(&input).err();
                if let Some(text) = host.app.take_copied_text() {
                    host.extras.copy(&text);
                }
                if let Some(area) = host.app.ime_cursor_area() {
                    host.window.set_ime_allowed(true);
                    host.window.set_ime_cursor_area(
                        winit::dpi::LogicalPosition::new(area.x, area.y),
                        winit::dpi::LogicalSize::new(area.w, area.h),
                    );
                } else {
                    host.window.set_ime_allowed(false);
                }
                if let Some(error) = error {
                    self.fail(el, error);
                }
            }
            other => match host.input.on_event(other, || host.extras.paste()) {
                InputResponse::Redraw => host.window.request_redraw(),
                InputResponse::Exit => {
                    let id = host.id;
                    self.close(id);
                }
                InputResponse::NoRedraw => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Demo;
    impl Program for Demo {
        type Model = ();
        type Msg = ();
        fn update(_: &mut (), _: ()) -> irui_frontends::effect::Task<()> {
            irui_frontends::effect::Task::none()
        }
        fn view(_: &mut (), _: &mut irui_frontends::ui::Ui<'_, ()>) {}
    }
    #[test]
    fn commands_are_bounded_validate_constraints_and_do_not_retain_stopped_apps() {
        let app = MultiWindowApp::<Demo>::new();
        let commands = app.commands();
        assert!(commands
            .open(WindowConfig::new("invalid", Size::new(f32::NAN, 200.0)), ())
            .is_err());
        assert!(commands
            .open(
                WindowConfig::new("invalid bounds", Size::new(200.0, 200.0))
                    .min_size(Size::new(400.0, 400.0))
                    .max_size(Size::new(200.0, 200.0)),
                ()
            )
            .is_err());
        for index in 0..16 {
            let id = commands
                .open(
                    WindowConfig::new(index.to_string(), Size::new(200.0, 200.0)),
                    (),
                )
                .unwrap();
            assert_eq!(id, WindowId(index + 1));
        }
        assert!(commands
            .open(
                WindowConfig::new("over capacity", Size::new(200.0, 200.0)),
                ()
            )
            .is_err());
        assert_eq!(commands.windows().len(), 16);
        assert!(commands.close(WindowId(999)).is_err());
        drop(app);
        assert!(commands.windows().is_empty());
        assert!(commands.close(WindowId(1)).is_err());
    }
}
