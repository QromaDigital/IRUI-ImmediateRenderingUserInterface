//! Ergonomic app builders for immediate-mode and Elm/Iced-style apps.
//!
//! - [`app`] runs an immediate-mode closure (`|state, ui| { ... }`) with zero
//!   trait boilerplate.
//! - [`immediate`] wraps any [`ImmediateApp`] struct without needing
//!   `irui::run::<Immediate<MyApp>>(...)`.
//! - [`application`] takes the same three pieces as `iced::application`: a
//!   `boot` function, an `update` function, and a `view` function.
//!
//! All three builders share `.title(...)`, `.window_size(...)`, `.theme(...)`,
//! `.theme_fn(...)`, `.run()`, `.run_tui()`, `.run_native()`, `.into_app()`,
//! and `.into_harness()`.
//!
//! ```no_run
//! use irui::prelude::*;
//!
//! # #[cfg(feature = "window")]
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     irui::app(0_i32, |count, ui| {
//!         ui.column(Style::default().padding_all(16.0).gap(8.0), |ui| {
//!             ui.label(format!("count: {count}"));
//!             if ui.button("+") {
//!                 *count += 1;
//!             }
//!         });
//!     })
//!     .title("Counter")
//!     .window_size((320.0, 160.0))
//!     .run()
//! }
//! # #[cfg(not(feature = "window"))] fn main() {}
//! ```

use std::marker::PhantomData;
use std::panic::{RefUnwindSafe, UnwindSafe};

use crate::core::Size;
use crate::effect::{Subscription, Task};
use crate::extend::{ImmediateApp, NoMsg};
use crate::theme::Theme;
use crate::ui::{App, FrameInput, Program, TestHarness, Ui};

type ThemeFn<S> = dyn Fn(&S) -> Theme + Send + Sync + RefUnwindSafe + UnwindSafe;
type SubscriptionFn<S, M> =
    dyn Fn(&S) -> Subscription<M> + Send + Sync + RefUnwindSafe + UnwindSafe;
type FirstFrameFn<S> = dyn FnMut(&mut S) + Send + Sync + RefUnwindSafe + UnwindSafe;
type AfterFrameFn<S> = dyn FnMut(&mut S) + Send + Sync + RefUnwindSafe + UnwindSafe;
type ImmediateView<S> = fn(&mut S, &mut Ui<'_, NoMsg>);

enum ThemeSource<S> {
    Default,
    Initial(Option<Theme>),
    Dynamic(Box<ThemeFn<S>>),
}

impl<S> ThemeSource<S> {
    fn preview(&self, state: &S) -> Option<Theme> {
        match self {
            Self::Default => None,
            Self::Initial(t) => *t,
            Self::Dynamic(f) => Some(f(state)),
        }
    }

    fn apply<M>(&mut self, state: &S, ui: &mut Ui<'_, M>) {
        match self {
            Self::Default => {}
            Self::Initial(slot) => {
                if let Some(theme) = slot.take() {
                    ui.set_theme(theme);
                }
            }
            Self::Dynamic(f) => ui.set_theme(f(state)),
        }
    }
}

/// An Elm/Iced-style app made of a state value and `update`/`view` functions.
/// Created by [`application`]; it is its own [`Program`] and model.
pub struct Application<S, M, U, V, R = ()> {
    state: S,
    update: U,
    view: V,
    subscription: Option<Box<SubscriptionFn<S, M>>>,
    on_first_frame: Option<Box<FirstFrameFn<S>>>,
    after_frame: Option<Box<AfterFrameFn<S>>>,
    theme: ThemeSource<S>,
    title: String,
    size: Size,
    _msg: PhantomData<fn(M) -> R>,
}

/// Creates an [`Application`] from a function that builds the initial state,
/// an `update` function and a `view` function, like `iced::application`.
///
/// `update` may return `()` or a [`Task`] for follow-up work, as in Iced.
pub fn application<S, M, U, V, R>(
    boot: impl FnOnce() -> S,
    update: U,
    view: V,
) -> Application<S, M, U, V, R>
where
    M: Clone,
    U: Fn(&mut S, M) -> R,
    R: Into<Task<M>>,
    V: Fn(&S, &mut Ui<'_, M>),
{
    Application {
        state: boot(),
        update,
        view,
        subscription: None,
        on_first_frame: None,
        after_frame: None,
        theme: ThemeSource::Default,
        title: "IRUI".to_owned(),
        size: Size::new(800.0, 600.0),
        _msg: PhantomData,
    }
}

impl<S, M, U, V, R> Application<S, M, U, V, R>
where
    M: Clone,
    U: Fn(&mut S, M) -> R,
    R: Into<Task<M>>,
    V: Fn(&S, &mut Ui<'_, M>),
{
    /// Sets the window title.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Sets the initial window size in logical pixels; accepts a [`Size`],
    /// `(w, h)` or `[w, h]`.
    pub fn window_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }

    /// Sets the initial [`Theme`] applied before the first frame.
    pub fn theme(mut self, theme: Theme) -> Self {
        self.theme = ThemeSource::Initial(Some(theme));
        self
    }

    /// Derives the [`Theme`] dynamically from the current state on each frame.
    pub fn theme_fn(
        mut self,
        f: impl Fn(&S) -> Theme + Send + Sync + RefUnwindSafe + UnwindSafe + 'static,
    ) -> Self {
        self.theme = ThemeSource::Dynamic(Box::new(f));
        self
    }

    /// Registers a subscription builder (such as [`Subscription::every`]),
    /// matching Iced's `application(...).subscription(...)`.
    pub fn subscription(
        mut self,
        f: impl Fn(&S) -> Subscription<M> + Send + Sync + RefUnwindSafe + UnwindSafe + 'static,
    ) -> Self {
        self.subscription = Some(Box::new(f));
        self
    }

    /// Runs `f` once after the first successful presentation on the winit
    /// window runners, or after the first non-hidden frame on a headless app.
    ///
    /// Useful for post-launch health confirmation (such as auto-update
    /// rollback protection) or one-shot startup work that depends on a live
    /// surface.
    pub fn on_first_frame(
        mut self,
        f: impl FnMut(&mut S) + Send + Sync + RefUnwindSafe + UnwindSafe + 'static,
    ) -> Self {
        self.on_first_frame = Some(Box::new(f));
        self
    }

    /// Runs `f` after every frame.
    pub fn after_frame(
        mut self,
        f: impl FnMut(&mut S) + Send + Sync + RefUnwindSafe + UnwindSafe + 'static,
    ) -> Self {
        self.after_frame = Some(Box::new(f));
        self
    }

    /// The current state.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// The current state, mutably.
    pub fn state_mut(&mut self) -> &mut S {
        &mut self.state
    }

    /// A headless [`App`] at the configured size, title, and initial theme.
    pub fn into_app(self) -> App<Self> {
        let size = self.size;
        let title = self.title.clone();
        let initial_theme = self.theme.preview(&self.state);
        let mut app = App::new(self, size);
        app.set_title(title);
        if let Some(theme) = initial_theme {
            app.set_theme(theme);
        }
        app
    }

    /// A headless [`TestHarness`] at the configured size, title, and initial theme.
    pub fn into_harness(self) -> TestHarness<Self> {
        let mut app = self.into_app();
        app.frame(&FrameInput::default());
        TestHarness { app }
    }

    /// Opens a window and runs the app until it is closed.
    #[cfg(feature = "window")]
    pub fn run(self) -> Result<(), Box<dyn std::error::Error>>
    where
        Self: 'static,
    {
        let (title, size) = (self.title.clone(), self.size);
        crate::run::<Self>(self, &title, size)
    }

    /// Runs the same app in the terminal using the crossterm TUI runner.
    #[cfg(feature = "tui")]
    pub fn run_tui(self) -> Result<(), Box<dyn std::error::Error>>
    where
        Self: 'static,
    {
        crate::run_tui::<Self>(self)
    }

    /// Runs the same app with native Win32 controls (Windows only).
    #[cfg(any(
        all(feature = "win32", target_os = "windows"),
        all(feature = "gtk", target_os = "linux"),
        all(feature = "appkit", target_os = "macos"),
        all(feature = "uikit", any(target_os = "ios", target_os = "tvos"))
    ))]
    pub fn run_native(self) -> Result<(), crate::HostError>
    where
        Self: 'static,
    {
        let (title, size) = (self.title.clone(), self.size);
        crate::run_native::<Self>(self, &title, size)
    }
}

impl<S, M, U, V, R> Program for Application<S, M, U, V, R>
where
    M: Clone,
    U: Fn(&mut S, M) -> R,
    R: Into<Task<M>>,
    V: Fn(&S, &mut Ui<'_, M>),
{
    type Model = Self;
    type Msg = M;
    fn update(app: &mut Self, msg: M) -> Task<M> {
        (app.update)(&mut app.state, msg).into()
    }
    fn view(app: &mut Self, ui: &mut Ui<'_, M>) {
        app.theme.apply(&app.state, ui);
        (app.view)(&app.state, ui);
    }
    fn subscription(app: &Self) -> Subscription<M> {
        match &app.subscription {
            Some(f) => f(&app.state),
            None => Subscription::none(),
        }
    }
    fn after_frame(app: &mut App<Self>, _: &FrameInput) {
        if app.has_presented() {
            if let Some(mut first) = app.model.on_first_frame.take() {
                first(&mut app.model.state);
            }
        }
        if let Some(mut cb) = app.model.after_frame.take() {
            cb(&mut app.model.state);
            app.model.after_frame = Some(cb);
        }
    }
}

/// An immediate-mode app driven by a state value and a closure (or
/// [`ImmediateApp`] impl). Created by [`app`] or [`immediate`].
pub struct ImmediateApplication<S, V> {
    state: S,
    view: V,
    on_first_frame: Option<Box<FirstFrameFn<S>>>,
    after_frame: Option<Box<AfterFrameFn<S>>>,
    theme: ThemeSource<S>,
    title: String,
    size: Size,
}

/// Creates an immediate-mode [`ImmediateApplication`] from an initial state
/// and a view closure (`|state, ui| { ... }`) with zero trait boilerplate.
pub fn app<S, V>(initial: S, view: V) -> ImmediateApplication<S, V>
where
    V: FnMut(&mut S, &mut Ui<'_, NoMsg>),
{
    ImmediateApplication {
        state: initial,
        view,
        on_first_frame: None,
        after_frame: None,
        theme: ThemeSource::Default,
        title: "IRUI".to_owned(),
        size: Size::new(800.0, 600.0),
    }
}

/// Wraps an [`ImmediateApp`] value in an [`ImmediateApplication`] builder so
/// it can be configured and launched with `.title(..).window_size(..).run()`
/// without turbofish wrapper types.
pub fn immediate<T: ImmediateApp>(initial: T) -> ImmediateApplication<T, ImmediateView<T>> {
    app(initial, T::ui)
}

impl<S, V> ImmediateApplication<S, V>
where
    V: FnMut(&mut S, &mut Ui<'_, NoMsg>),
{
    /// Sets the window title.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Sets the initial window size in logical pixels; accepts a [`Size`],
    /// `(w, h)` or `[w, h]`.
    pub fn window_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }

    /// Sets the initial [`Theme`] applied before the first frame.
    pub fn theme(mut self, theme: Theme) -> Self {
        self.theme = ThemeSource::Initial(Some(theme));
        self
    }

    /// Derives the [`Theme`] dynamically from the current state on each frame.
    pub fn theme_fn(
        mut self,
        f: impl Fn(&S) -> Theme + Send + Sync + RefUnwindSafe + UnwindSafe + 'static,
    ) -> Self {
        self.theme = ThemeSource::Dynamic(Box::new(f));
        self
    }

    /// Runs `f` once after the first successful presentation on the winit
    /// window runners, or after the first non-hidden frame on a headless app.
    pub fn on_first_frame(
        mut self,
        f: impl FnMut(&mut S) + Send + Sync + RefUnwindSafe + UnwindSafe + 'static,
    ) -> Self {
        self.on_first_frame = Some(Box::new(f));
        self
    }

    /// Runs `f` after every frame.
    pub fn after_frame(
        mut self,
        f: impl FnMut(&mut S) + Send + Sync + RefUnwindSafe + UnwindSafe + 'static,
    ) -> Self {
        self.after_frame = Some(Box::new(f));
        self
    }

    /// The current state.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// The current state, mutably.
    pub fn state_mut(&mut self) -> &mut S {
        &mut self.state
    }

    /// A headless [`App`] at the configured size, title, and initial theme.
    pub fn into_app(self) -> App<Self> {
        let size = self.size;
        let title = self.title.clone();
        let initial_theme = self.theme.preview(&self.state);
        let mut app = App::new(self, size);
        app.set_title(title);
        if let Some(theme) = initial_theme {
            app.set_theme(theme);
        }
        app
    }

    /// A headless [`TestHarness`] at the configured size, title, and initial theme.
    pub fn into_harness(self) -> TestHarness<Self> {
        let mut app = self.into_app();
        app.frame(&FrameInput::default());
        TestHarness { app }
    }

    /// Opens a window and runs the app until it is closed.
    #[cfg(feature = "window")]
    pub fn run(self) -> Result<(), Box<dyn std::error::Error>>
    where
        Self: 'static,
    {
        let (title, size) = (self.title.clone(), self.size);
        crate::run::<Self>(self, &title, size)
    }

    /// Runs the same app in the terminal using the crossterm TUI runner.
    #[cfg(feature = "tui")]
    pub fn run_tui(self) -> Result<(), Box<dyn std::error::Error>>
    where
        Self: 'static,
    {
        crate::run_tui::<Self>(self)
    }

    /// Runs the same app with native Win32 controls (Windows only).
    #[cfg(any(
        all(feature = "win32", target_os = "windows"),
        all(feature = "gtk", target_os = "linux"),
        all(feature = "appkit", target_os = "macos"),
        all(feature = "uikit", any(target_os = "ios", target_os = "tvos"))
    ))]
    pub fn run_native(self) -> Result<(), crate::HostError>
    where
        Self: 'static,
    {
        let (title, size) = (self.title.clone(), self.size);
        crate::run_native::<Self>(self, &title, size)
    }
}

impl<S, V> Program for ImmediateApplication<S, V>
where
    V: FnMut(&mut S, &mut Ui<'_, NoMsg>),
{
    type Model = Self;
    type Msg = NoMsg;
    fn update(_: &mut Self, _: NoMsg) -> Task<NoMsg> {
        Task::none()
    }
    fn view(app: &mut Self, ui: &mut Ui<'_, NoMsg>) {
        app.theme.apply(&app.state, ui);
        (app.view)(&mut app.state, ui);
    }
    fn after_frame(app: &mut App<Self>, _: &FrameInput) {
        if app.has_presented() {
            if let Some(mut first) = app.model.on_first_frame.take() {
                first(&mut app.model.state);
            }
        }
        if let Some(mut cb) = app.model.after_frame.take() {
            cb(&mut app.model.state);
            app.model.after_frame = Some(cb);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::FrameInput;
    use crate::widget::{button, text};
    use std::time::Duration;

    #[derive(Debug, Clone)]
    enum Message {
        Increment,
        ToggleTheme,
    }
    fn update(value: &mut u64, m: Message) {
        match m {
            Message::Increment => *value += 1,
            Message::ToggleTheme => {}
        }
    }
    fn view(value: &u64, ui: &mut Ui<'_, Message>) {
        ui.add(text(value));
        ui.add(button("+").on_press(Message::Increment));
    }

    #[test]
    fn application_preserves_auto_traits() {
        fn assert_traits(_: impl Send + Sync + RefUnwindSafe + UnwindSafe) {}

        assert_traits(
            application(u64::default, update, view)
                .theme_fn(|_| Theme::light())
                .subscription(|_| Subscription::none()),
        );
    }

    #[test]
    fn update_can_return_a_task() {
        let mut h = application(
            u64::default,
            |value: &mut u64, msg: Message| {
                if matches!(msg, Message::Increment) {
                    *value += 1;
                    if *value == 1 {
                        return Task::done(Message::Increment);
                    }
                }
                Task::none()
            },
            view,
        )
        .into_harness();
        assert!(h.click_text("+"));
        h.app.run_effects();
        assert_eq!(*h.app.model.state(), 2);
    }

    #[test]
    fn counter_from_functions() {
        let mut h = application(u64::default, update, view)
            .title("My Counter")
            .window_size((200.0, 100.0))
            .theme(Theme::light())
            .into_harness();
        assert_eq!(h.app.title(), "My Counter");
        assert!(h.click_text("+"));
        assert!(h.click_text("+"));
        assert_eq!(*h.app.model.state(), 2);
        assert!(h.texts().iter().any(|t| t == "2"));
        // Idle frame after settling hits the skip gate even with `.theme(..)`.
        let stats = h.app.frame(&FrameInput::default());
        assert!(stats.skipped);
    }

    #[test]
    fn application_supports_dynamic_theme_and_subscription() {
        #[derive(Default)]
        struct State {
            ticks: u32,
            light: bool,
        }
        let mut h = application(
            State::default,
            |s: &mut State, msg: Message| match msg {
                Message::Increment => s.ticks += 1,
                Message::ToggleTheme => s.light = !s.light,
            },
            |s: &State, ui: &mut Ui<'_, Message>| {
                ui.add(text(s.ticks));
                ui.add(button("Theme").on_press(Message::ToggleTheme));
            },
        )
        .theme_fn(|s| {
            if s.light {
                Theme::light()
            } else {
                Theme::dark()
            }
        })
        .subscription(|s| {
            if s.light {
                Subscription::every(Duration::from_millis(50), Message::Increment)
            } else {
                Subscription::none()
            }
        })
        .into_harness();

        assert_eq!(h.app.renderer.clear, Theme::dark().background);
        let idle = h.app.frame(&FrameInput::default());
        assert!(idle.skipped, "steady theme_fn frame must hit skip gate");

        assert!(h.click_text("Theme"));
        assert!(h.app.model.state().light);
        assert_eq!(h.app.renderer.clear, Theme::light().background);

        let sub = <Application<_, _, _, _, _> as Program>::subscription(&h.app.model);
        assert!(!sub.is_none());
    }

    #[test]
    fn immediate_closure_app_works_and_skips_when_idle() {
        let mut h = app(0_i32, |count, ui| {
            ui.label(format!("count: {count}"));
            if ui.button("+") {
                *count += 1;
            }
        })
        .title("Closure Counter")
        .window_size((240.0, 120.0))
        .theme(Theme::light())
        .into_harness();

        assert_eq!(h.app.title(), "Closure Counter");
        assert!(h.click_text("+"));
        h.frame(&FrameInput::default());
        assert_eq!(*h.app.model.state(), 1);
        assert!(h.texts().iter().any(|t| t == "count: 1"));
        assert_eq!(h.app.renderer.clear, Theme::light().background);

        let idle = h.app.frame(&FrameInput::default());
        assert!(idle.skipped);
    }

    #[test]
    fn immediate_struct_wrapper_works() {
        #[derive(Default)]
        struct Counter {
            n: i32,
        }
        impl ImmediateApp for Counter {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.label(format!("n={}", self.n));
                if ui.button("Inc") {
                    self.n += 1;
                }
            }
        }
        let mut h = immediate(Counter::default())
            .title("Struct Counter")
            .window_size((240.0, 120.0))
            .into_harness();
        assert_eq!(h.app.title(), "Struct Counter");
        assert!(h.click_text("Inc"));
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.state().n, 1);
    }

    #[test]
    fn on_first_frame_requires_successful_visible_presentation() {
        let mut a = app((0u32, false), |state, ui| {
            if ui.button("Quit") {
                state.1 = true;
                ui.request_exit();
            }
        })
        .on_first_frame(|state| {
            state.0 += 1;
        })
        .into_app();

        // Hidden initialization frame must not count as presented.
        let input = FrameInput::default();
        a.set_hidden_init(true);
        a.frame_and_present(&input, |_, _| true);
        a.set_hidden_init(false);
        assert!(!a.has_presented());
        assert_eq!(a.model.state().0, 0);

        a.frame_and_present(&input, |_, _| false);
        assert!(!a.has_presented());
        assert_eq!(a.model.state().0, 0);

        // A retry can present an already-rendered framebuffer without repainting.
        let stats = a.frame_and_present(&input, |app, _| {
            assert_eq!(app.model.state().0, 0);
            true
        });
        assert!(stats.skipped);
        assert!(a.has_presented());
        assert_eq!(a.presented_frames(), 1);
        assert_eq!(a.model.state().0, 1);

        a.frame_and_present(&input, |_, _| false);
        assert_eq!(a.presented_frames(), 1);
        a.frame_and_present(&input, |_, _| true);
        assert_eq!(a.presented_frames(), 2);
        assert_eq!(a.model.state().0, 1);

        // Clicking Quit triggers `Ui::request_exit()` -> `App::exit_requested()`.
        let mut h = TestHarness { app: a };
        assert!(!h.app.exit_requested());
        assert!(h.click_text("Quit"));
        assert!(h.app.exit_requested());
    }
}
