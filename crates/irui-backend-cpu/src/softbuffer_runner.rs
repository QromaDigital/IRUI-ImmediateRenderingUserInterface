//! CPU window runner (feature `softbuffer`): winit event loop over
//! softbuffer presentation from the CPU renderer.

use irui_core::core::*;
use irui_frontends::ui::{App, Program};
use irui_frontends::winit_input::{run_winit_loop, PresentRetry, WinitBackend, WinitInput};
use std::num::NonZeroU32;
use std::sync::Arc;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::window::Window;

irui_frontends::define_winit_runner_extras!();

fn collect_damage_rects(
    (w, h): (u32, u32),
    force_full: bool,
    damage: &[Rect],
    rects: &mut Vec<softbuffer::Rect>,
) {
    rects.clear();
    if force_full {
        return;
    }
    for r in damage {
        if ![r.x, r.y, r.right(), r.bottom()]
            .iter()
            .all(|v| v.is_finite())
        {
            rects.clear();
            break;
        }
        if let Some((x, y, cw, ch)) = r.pixel_bounds(w, h) {
            if let (Some(width), Some(height)) = (NonZeroU32::new(cw), NonZeroU32::new(ch)) {
                rects.push(softbuffer::Rect {
                    x,
                    y,
                    width,
                    height,
                });
            }
        }
    }
    let total_pixels = u64::from(w) * u64::from(h);
    let area = rects.iter().fold(0u64, |s, r| {
        s.saturating_add(u64::from(r.width.get()) * u64::from(r.height.get()))
    });
    if !rects.is_empty() && area >= total_pixels / 2 {
        // Large redraws copy/present the full buffer; clear damage rects so
        // softbuffer uses a single full-window `present()`.
        rects.clear();
    }
}

fn mask_rgb_in_place(dst: &mut [u32]) {
    let (dc, dr) = dst.as_chunks_mut::<8>();
    for o in dc {
        for p in o {
            *p &= 0x00ff_ffff;
        }
    }
    for o in dr {
        *o &= 0x00ff_ffff;
    }
}

fn prepare_cpu_direct(
    target: &mut [u32],
    (w, h): (u32, u32),
    age: u8,
    force_full: bool,
    damage: &[Rect],
    rects: &mut Vec<softbuffer::Rect>,
) {
    // The direct renderer repaints the entire buffer when damage is empty.
    let full = force_full || age != 1 || damage.is_empty();
    collect_damage_rects((w, h), full, damage, rects);
    if !full && !rects.is_empty() {
        let stride = w as usize;
        for r in rects.iter() {
            let rw = r.width.get() as usize;
            if r.x == 0 && rw == stride {
                let s = r.y as usize * stride;
                let e = (r.y + r.height.get()) as usize * stride;
                mask_rgb_in_place(&mut target[s..e]);
            } else {
                for y in r.y..r.y + r.height.get() {
                    let s = y as usize * stride + r.x as usize;
                    let e = s + rw;
                    mask_rgb_in_place(&mut target[s..e]);
                }
            }
        }
    } else {
        mask_rgb_in_place(target);
    }
}

fn prepare_cpu_present(
    target: &mut [u32],
    source: &[u32],
    (w, h): (u32, u32),
    age: u8,
    force_full: bool,
    damage: &[Rect],
    rects: &mut Vec<softbuffer::Rect>,
) {
    rects.clear();
    if age == 1 && !force_full && damage.is_empty() {
        return;
    }
    collect_damage_rects((w, h), force_full, damage, rects);
    let copy = |dst: &mut [u32], src: &[u32]| {
        let n = dst.len().min(src.len());
        let (dc, dr) = dst[..n].as_chunks_mut::<8>();
        let (sc, sr) = src[..n].as_chunks::<8>();
        for (o, p) in dc.iter_mut().zip(sc) {
            for k in 0..8 {
                o[k] = p[k] & 0x00ff_ffff;
            }
        }
        for (o, p) in dr.iter_mut().zip(sr) {
            *o = p & 0x00ff_ffff;
        }
    };
    if age == 1 && !rects.is_empty() {
        let stride = w as usize;
        for r in rects.iter() {
            let rw = r.width.get() as usize;
            if r.x == 0 && rw == stride {
                let s = r.y as usize * stride;
                let e = (r.y + r.height.get()) as usize * stride;
                copy(&mut target[s..e], &source[s..e]);
            } else {
                for y in r.y..r.y + r.height.get() {
                    let s = y as usize * stride + r.x as usize;
                    let e = s + rw;
                    copy(&mut target[s..e], &source[s..e]);
                }
            }
        }
    } else {
        copy(target, source);
    }
}

/// Reusable software presentation for an existing window and App. GPU hosts
/// can switch to this surface without recreating the window, model or effects.
pub struct CpuPresenter {
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    surface_size: (u32, u32),
    force_full: bool,
    damage_rects: Vec<softbuffer::Rect>,
}
impl CpuPresenter {
    /// Open software presentation on the supplied window.
    pub fn new(window: Arc<Window>) -> Result<Self, Box<dyn std::error::Error>> {
        let context = softbuffer::Context::new(window.clone())?;
        let surface = softbuffer::Surface::new(&context, window)?;
        Ok(Self {
            surface,
            surface_size: (0, 0),
            force_full: true,
            damage_rects: Vec::new(),
        })
    }
    /// Force a full copy after resize or a failed presentation.
    pub fn invalidate(&mut self) {
        self.force_full = true;
    }
    /// Whether presentation must run even when the app scene was skipped.
    pub fn needs_present(&self) -> bool {
        self.force_full
    }
    /// Present the App's CPU framebuffer, preserving damage optimizations.
    pub fn present<P: Program>(
        &mut self,
        app: &App<P>,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let was_forced = self.force_full;
        self.force_full = true;
        let surface = &mut self.surface;
        let (Some(w), Some(h)) = (
            NonZeroU32::new(app.renderer.w),
            NonZeroU32::new(app.renderer.h),
        ) else {
            return Ok(false);
        };
        let dims = (w.get(), h.get());
        if self.surface_size != dims {
            surface.resize(w, h)?;
            self.surface_size = dims;
        }
        let mut buf = surface.buffer_mut()?;
        let sz = (buf.width().get(), buf.height().get());
        if sz != (app.renderer.w, app.renderer.h) {
            return Ok(false);
        }
        let age = buf.age();
        prepare_cpu_present(
            &mut buf,
            &app.renderer.fb,
            sz,
            age,
            was_forced,
            app.last_damage_rects(),
            &mut self.damage_rects,
        );
        if self.damage_rects.is_empty() {
            buf.present()
        } else {
            buf.present_with_damage(&self.damage_rects)
        }?;
        self.force_full = false;
        Ok(true)
    }

    /// Render the App's current scene straight into the softbuffer surface,
    /// avoiding a duplicate `app.renderer.fb` allocation.
    pub fn present_direct<P: Program>(
        &mut self,
        app: &App<P>,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let was_forced = self.force_full;
        self.force_full = true;
        let surface = &mut self.surface;
        let (Some(w), Some(h)) = (
            NonZeroU32::new(app.renderer.w),
            NonZeroU32::new(app.renderer.h),
        ) else {
            return Ok(false);
        };
        let dims = (w.get(), h.get());
        if self.surface_size != dims {
            surface.resize(w, h)?;
            self.surface_size = dims;
        }
        let mut buf = surface.buffer_mut()?;
        let sz = (buf.width().get(), buf.height().get());
        if sz != dims {
            return Ok(false);
        }
        let age = buf.age();
        let full = was_forced || age != 1;
        if !app.render_into_pixels(&mut buf, sz.0, sz.1, full) {
            return Ok(false);
        }
        prepare_cpu_direct(
            &mut buf,
            sz,
            age,
            was_forced,
            app.last_damage_rects(),
            &mut self.damage_rects,
        );
        if self.damage_rects.is_empty() {
            buf.present()
        } else {
            buf.present_with_damage(&self.damage_rects)
        }?;
        self.force_full = false;
        Ok(true)
    }
}

/// Zero-GPU windowed path (feature `softbuffer`): winit events in, the
/// software CPU framebuffer blitted straight to the window. Same
/// `FrameInput` pipeline as the wgpu runner — no GPU required. Under
/// feature `accesskit-winit` it also feeds the live platform accessibility
/// tree (initial tree, per-frame updates, Click/Focus actions), like the
/// wgpu runner.
pub fn run_windowed_cpu<P: Program>(
    model: P::Model,
    title: &str,
    size: Size,
) -> Result<(), Box<dyn std::error::Error>> {
    struct CpuBackend {
        presenter: Option<CpuPresenter>,
        retry: PresentRetry,
        extras: RunnerExtras,
    }

    impl<P: Program> WinitBackend<P, RunnerEvent> for CpuBackend {
        fn wake_event() -> RunnerEvent {
            RunnerEvent::Wake
        }
        fn hide_until_ready(&self) -> bool {
            cfg!(feature = "accesskit-winit")
        }
        fn on_init(
            &mut self,
            _el: &ActiveEventLoop,
            _proxy: &EventLoopProxy<RunnerEvent>,
            window: &Arc<Window>,
            _app: &mut App<P>,
            _: bool,
        ) -> Result<(), Box<dyn std::error::Error>> {
            self.presenter = Some(CpuPresenter::new(window.clone())?);
            _app.enable_direct_cpu_present();
            #[cfg(feature = "shaped-text")]
            _app.set_text_system(std::rc::Rc::new(
                irui_layout::shaping::CosmicTextSystem::new(),
            ));
            #[cfg(feature = "accesskit-winit")]
            {
                _app.set_hidden_init(true);
                _app.frame(&irui_frontends::ui::FrameInput::default());
                _app.set_hidden_init(false);
                self.extras
                    .install_a11y(_el, window, _proxy, _app, "windowed-cpu");
                // That frame ran only to build the accessibility tree while
                // the window is hidden; forget it so the first visible frame paints.
                _app.resize(_app.viewport);
            }
            Ok(())
        }
        fn on_user_event(&mut self, ev: RunnerEvent, app: Option<&mut App<P>>) -> bool {
            self.extras.on_user_event(ev, app)
        }
        fn on_window_event(&mut self, w: &Window, ev: &WindowEvent) {
            self.extras.on_window_event(w, ev);
        }
        fn on_resize(&mut self, _: Size) {
            if let Some(presenter) = &mut self.presenter {
                presenter.invalidate();
            }
        }
        fn on_redraw(&mut self, app: &mut App<P>, input: &mut WinitInput) {
            let input = self.extras.take_frame(input, app);
            app.frame_and_present(&input, |app, stats| {
                if stats.skipped
                    && !self
                        .presenter
                        .as_ref()
                        .is_some_and(CpuPresenter::needs_present)
                {
                    return false;
                }
                let succeeded = self.presenter.as_mut().is_some_and(|presenter| {
                    match presenter.present_direct(app) {
                        Ok(presented) => presented,
                        Err(error) => {
                            eprintln!("irui: software presentation failed: {error}");
                            false
                        }
                    }
                });
                self.retry.after_present(succeeded);
                succeeded
            });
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

    run_winit_loop::<P, RunnerEvent, _>(
        model,
        title,
        size,
        false,
        CpuBackend {
            presenter: None,
            retry: PresentRetry::default(),
            extras: RunnerExtras::default(),
        },
    )
}

#[cfg(test)]
mod cpu_present_tests {
    use super::*;

    #[test]
    fn direct_present_masks_full_repaint_on_a_reused_buffer_without_damage() {
        let mut target = [0xff12_3456, 0xff65_4321];
        let mut rects = Vec::new();
        prepare_cpu_direct(&mut target, (2, 1), 1, false, &[], &mut rects);
        assert_eq!(target, [0x0012_3456, 0x0065_4321]);
        assert!(rects.is_empty());
    }

    #[cfg(feature = "accesskit-winit")]
    #[test]
    fn queued_accesskit_actions_apply_in_order() {
        use accesskit::{Action, ActionData, ActionRequest, NodeId, TreeId};
        use irui_frontends::effect::Task;
        use irui_frontends::ui::{FrameInput, Ui};

        #[derive(Clone)]
        enum Msg {
            Reset,
        }
        struct Controls;
        impl Program for Controls {
            type Model = (f64, Option<f64>);
            type Msg = Msg;

            fn update(model: &mut Self::Model, msg: Msg) -> Task<Msg> {
                match msg {
                    Msg::Reset => model.0 = 50.0,
                }
                Task::none()
            }

            fn view((value, submitted): &mut Self::Model, ui: &mut Ui<'_, Msg>) {
                if ui.button("Submit") {
                    *submitted = Some(*value);
                }
                ui.add(irui_frontends::widget::Button::new("Reset").on_press(Msg::Reset));
                ui.drag_value(value, 10.0, 100.0, 5.0, "", Style::default());
            }
        }

        let mut app = App::<Controls>::new((25.0, None), Size::new(200.0, 120.0));
        app.frame(&FrameInput::default());
        let nodes = app.accessibility_tree();
        let slider = nodes
            .iter()
            .find(|node| node.role == irui_core::tree::AccessRole::Slider)
            .unwrap()
            .id;
        let id_for = |label| nodes.iter().find(|node| node.label == label).unwrap().id;
        let submit = id_for("Submit");
        let reset = id_for("Reset");
        let event = |id, action, data| {
            RunnerEvent::A11y(accesskit_winit::Event {
                window_id: winit::window::WindowId::dummy(),
                window_event: accesskit_winit::WindowEvent::ActionRequested(ActionRequest {
                    action,
                    data,
                    target_tree: TreeId::ROOT,
                    target_node: NodeId(id),
                }),
            })
        };
        let mut extras = RunnerExtras::default();
        let mut input = WinitInput::default();
        for (requests, expected_values) in [
            (
                [(Action::Increment, None), (Action::Increment, None)],
                [30.0, 35.0],
            ),
            (
                [
                    (Action::SetValue, Some(ActionData::NumericValue(43.0))),
                    (Action::Increment, None),
                ],
                [45.0, 50.0],
            ),
        ] {
            for (action, data) in requests {
                assert!(extras.on_user_event(event(slider, action, data), Some(&mut app)));
            }
            for expected in expected_values {
                assert!(extras.wake_deadline(None).is_some());
                app.frame(&extras.take_frame(&mut input, &app));
                assert_eq!(app.model, (expected, None));
            }
            assert!(extras.wake_deadline(None).is_none());
        }

        let edit = event(
            slider,
            Action::SetValue,
            Some(ActionData::NumericValue(63.0)),
        );
        assert!(extras.on_user_event(edit, Some(&mut app)));
        assert!(extras.on_user_event(event(submit, Action::Click, None), Some(&mut app)));
        app.frame(&extras.take_frame(&mut input, &app));
        assert_eq!(app.model, (65.0, None));
        assert!(extras.wake_deadline(None).is_some());
        app.frame(&extras.take_frame(&mut input, &app));
        assert_eq!(app.model, (65.0, Some(65.0)));
        assert!(extras.wake_deadline(None).is_none());

        app.model = (25.0, None);
        app.frame(&FrameInput::default());
        assert!(extras.on_user_event(event(reset, Action::Click, None), Some(&mut app)));
        assert!(extras.on_user_event(event(slider, Action::Increment, None), Some(&mut app)));
        app.frame(&extras.take_frame(&mut input, &app));
        assert_eq!(app.model, (50.0, None));
        assert!(app.wake_deadline().is_some());
        app.frame(&extras.take_frame(&mut input, &app));
        assert_eq!(app.model, (50.0, None), "settle before applying Increment");
        assert!(extras.wake_deadline(app.wake_deadline()).is_some());
        app.frame(&extras.take_frame(&mut input, &app));
        assert_eq!(app.model, (55.0, None));
        assert!(extras.wake_deadline(None).is_none());
    }

    #[test]
    fn present_retry_and_damage_copy() {
        let (mut retry, now) = (PresentRetry::default(), std::time::Instant::now());
        retry.after_present(false);
        assert!(retry.wake_deadline(None).unwrap() > now);
        assert_eq!(retry.wake_deadline(Some(now)), Some(now));
        retry.after_present(true);
        assert_eq!(retry.wake_deadline(None), None);

        let (mut target, source) = ([0x0000_00ff; 48], [0x9aff_0012; 48]);
        let mut exp = target;
        for y in 1..3 {
            exp[y * 8..y * 8 + 3].fill(0x00ff_0012);
        }
        let dmg = [
            Rect::new(-0.3, 1.5, 2.5, 1.1),
            Rect::new(12.0, 1.0, 5.0, 5.0),
        ];
        let mut rects = Vec::new();
        prepare_cpu_present(&mut target, &source, (8, 6), 1, false, &dmg, &mut rects);
        assert_eq!(rects.len(), 1);
        let r = rects[0];
        assert_eq!((r.x, r.y, r.width.get(), r.height.get()), (0, 1, 3, 2));
        assert_eq!(target, exp);

        let (src2, exp2) = ([0xff00_0012, 0x5500_ff00], [0x0000_0012, 0x0000_ff00]);
        for (age, forced) in [(1, false), (0, false), (2, false), (1, true)] {
            let mut t = if age == 1 && !forced { exp2 } else { [0; 2] };
            prepare_cpu_present(&mut t, &src2, (2, 1), age, forced, &[], &mut rects);
            assert!(rects.is_empty());
            assert_eq!(t, exp2);
        }
        for (age, retry) in [(0, false), (2, false), (1, true)] {
            let mut t = [0xffff_ffff; 16];
            prepare_cpu_present(
                &mut t,
                &[0xe211_2233; 16],
                (4, 4),
                age,
                retry,
                &[Rect::new(0.0, 0.0, 1.0, 1.0)],
                &mut rects,
            );
            assert_eq!((t, rects.is_empty()), ([0x0011_2233; 16], retry));
        }

        // Large redraw (>= 50% area) falls back to full copy and clears damage
        // rects so softbuffer calls `present()` directly.
        let mut t = [0xffff_ffff; 16];
        prepare_cpu_present(
            &mut t,
            &[0xff22_3344; 16],
            (4, 4),
            1,
            false,
            &[Rect::new(0.0, 0.0, 4.0, 3.0)],
            &mut rects,
        );
        assert_eq!((t, rects.is_empty()), ([0x0022_3344; 16], true));
    }
}
