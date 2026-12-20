//! The IRUI embedded demo: a thermostat for a 240x320 SPI panel.
//!
//! Everything here is `no_std` and shared by the desktop simulator, the QEMU
//! build and the STM32 firmware, so the pixels you see in the simulator are
//! the pixels the board sends over SPI.
//!
//! [`run_script`] drives the app through a fixed list of taps, button presses
//! and clock ticks and reports how many pixels each step sent to the display.
//! The QEMU build prints the same report from a Cortex-M4, and CI checks that
//! both match.

#![no_std]

extern crate alloc;

mod font;

use alloc::rc::Rc;
use irui_backend_baremetal::screen::{Input, Screen, Ui};
use irui_backend_baremetal::stream::{StreamSurface, Strip, StripSink};
use irui_core::core::{Align, Color, Edges, Justify, Point, Style};

/// Panel width in pixels (ST7789 240x320, portrait).
pub const WIDTH: u32 = 240;
/// Panel height in pixels.
pub const HEIGHT: u32 = 320;
/// Rows painted per strip. 240 x 16 x 4 bytes = 15 KiB of scratch RAM.
pub const STRIP_ROWS: usize = 16;
/// Scratch strip size in pixels.
pub const SCRATCH_PIXELS: usize = WIDTH as usize * STRIP_ROWS;

const TEXT_DIM: Color = Color::rgb(0x9a, 0x9a, 0xa8);
const HEAT: Color = Color::rgb(0xff, 0x7a, 0x45);
const COOL: Color = Color::rgb(0x45, 0xb0, 0xff);
const CARD: Color = Color::rgb(0x1e, 0x1e, 0x28);
const CARD_EDGE: Color = Color::rgb(0x3c, 0x3c, 0x48);

/// The thermostat's state. Temperatures are in tenths of a degree so the
/// app never formats floats.
#[derive(Debug, Clone, PartialEq)]
pub struct Thermostat {
    /// Measured room temperature, in 0.1 °C.
    pub room: i32,
    /// Target temperature, in whole °C.
    pub target: i32,
    /// Fan switch.
    pub fan: bool,
    /// Backlight level, `0.0..=1.0`.
    pub backlight: f32,
}

impl Default for Thermostat {
    fn default() -> Self {
        Self {
            room: 194,
            target: 21,
            fan: false,
            backlight: 0.6,
        }
    }
}

impl Thermostat {
    /// Create the panel with the thermostat's flash-resident font.
    pub fn screen() -> Screen {
        Screen::with_text_system(WIDTH, HEIGHT, Rc::new(font::Cantarell))
    }

    /// One second passes: the room drifts 0.1 °C toward the target (0.2 with
    /// the fan on). Returns `true` if the temperature changed.
    pub fn tick(&mut self) -> bool {
        let goal = self.target * 10;
        let step = if self.fan { 2 } else { 1 };
        let next = if self.room < goal {
            (self.room + step).min(goal)
        } else {
            (self.room - step).max(goal)
        };
        core::mem::replace(&mut self.room, next) != next
    }

    /// Build the UI.
    pub fn view(&mut self, ui: &mut Ui<'_>) {
        ui.root_style(Style::default().padding_all(10.0).gap(8.0));
        ui.label_styled(
            "IRUI thermostat",
            Style::default().fg(TEXT_DIM).font_size(12.0),
        );
        let heating = self.room < self.target * 10;
        let card = Style::default()
            .bg(CARD)
            .border(CARD_EDGE)
            .radius(8.0)
            .padding(Edges::symmetric(12.0, 8.0))
            .gap(6.0);
        ui.column(card.clone(), |ui| {
            ui.label_styled("Room", Style::default().fg(TEXT_DIM).font_size(12.0));
            ui.label_fmt(
                Style::default().font_size(26.0),
                format_args!("{}.{} C", self.room / 10, self.room.rem_euclid(10)),
            );
            let (from, to) = (150.0, 300.0);
            let frac = (self.room as f32 - from) / (to - from);
            ui.progress(
                frac,
                Style::default()
                    .height(8.0)
                    .bg(if heating { HEAT } else { COOL }),
            );
            let status = match self.room.cmp(&(self.target * 10)) {
                core::cmp::Ordering::Less => "Heating",
                core::cmp::Ordering::Greater => "Cooling",
                core::cmp::Ordering::Equal => "Holding",
            };
            ui.label_styled(status, Style::default().fg(TEXT_DIM).font_size(12.0));
        });
        ui.column(card.clone(), |ui| {
            ui.label_styled("Target", Style::default().fg(TEXT_DIM).font_size(12.0));
            ui.row(
                Style::default()
                    .gap(10.0)
                    .align(Align::Center)
                    .justify(Justify::SpaceBetween),
                |ui| {
                    let wide = Style::default()
                        .width(48.0)
                        .padding(Edges::symmetric(0.0, 8.0))
                        .font_size(18.0);
                    if ui.button_styled("-", wide.clone().bg(COOL)) {
                        self.target = (self.target - 1).max(15);
                    }
                    ui.label_fmt(
                        Style::default().font_size(21.0),
                        format_args!("{} C", self.target),
                    );
                    if ui.button_styled("+", wide.bg(HEAT)) {
                        self.target = (self.target + 1).min(30);
                    }
                },
            );
        });
        ui.column(card, |ui| {
            ui.checkbox("Fan", &mut self.fan);
            ui.label_styled("Backlight", Style::default().fg(TEXT_DIM).font_size(12.0));
            ui.slider(&mut self.backlight, Style::default().width(192.0));
        });
    }
}

/// One step of the scripted session.
#[derive(Debug, Clone, Copy)]
pub enum Step {
    /// Feed an input event.
    Input(Input),
    /// Tap (press and release) the widget with this text.
    Tap(&'static str),
    /// Let `n` seconds pass.
    Tick(u32),
    /// Run a frame with no input.
    Idle,
}

/// The scripted session that the simulator, QEMU and tests all run.
pub const SCRIPT: &[(&str, Step)] = &[
    ("first-frame", Step::Idle),
    ("idle", Step::Idle),
    ("tap-plus", Step::Tap("+")),
    ("warm-up-5s", Step::Tick(5)),
    ("fan-on", Step::Tap("Fan")),
    ("warm-up-10s", Step::Tick(10)),
    ("focus-next", Step::Input(Input::FocusNext)),
    ("activate-minus", Step::Input(Input::Activate)),
    ("focus-slider", Step::Input(Input::FocusPrev)),
    ("backlight-down", Step::Input(Input::Adjust(-0.25))),
    ("settle-30s", Step::Tick(30)),
    ("idle-again", Step::Idle),
];

/// What one script step sent to the display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepReport {
    /// Step name from [`SCRIPT`].
    pub name: &'static str,
    /// Pixels sent over the bus.
    pub pixels: u64,
    /// Strips (bus transactions) sent.
    pub strips: u32,
    /// CRC-32 of everything sent: position and pixel data.
    pub crc: u32,
}

/// CRC-32 (IEEE) over everything a sink receives, so two runs can be
/// compared without a framebuffer.
pub struct CrcSink<S> {
    /// The sink that receives the strips after hashing.
    pub inner: S,
    crc: u32,
}

impl<S> CrcSink<S> {
    /// Wrap `inner`.
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            crc: 0xffff_ffff,
        }
    }
    /// Take the CRC of what was sent since the last call, and restart.
    pub fn take_crc(&mut self) -> u32 {
        core::mem::replace(&mut self.crc, 0xffff_ffff) ^ 0xffff_ffff
    }
    fn feed(&mut self, word: u32) {
        for b in word.to_le_bytes() {
            self.crc ^= u32::from(b);
            for _ in 0..8 {
                self.crc = (self.crc >> 1) ^ (0xedb8_8320 & (self.crc & 1).wrapping_neg());
            }
        }
    }
}

impl<S: StripSink> StripSink for CrcSink<S> {
    type Error = S::Error;
    fn write_strip(&mut self, s: &Strip<'_>) -> Result<(), S::Error> {
        for v in [s.x, s.y, s.width, s.height] {
            self.feed(v);
        }
        for p in s.pixels() {
            self.feed(p);
        }
        self.inner.write_strip(s)
    }
}

/// A sink that drops every strip.
pub struct NullSink;
impl StripSink for NullSink {
    type Error = core::convert::Infallible;
    fn write_strip(&mut self, _: &Strip<'_>) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Run one [`Step`]: feed its inputs to the app, then paint once.
pub fn run_step<S: StripSink>(
    app: &mut Thermostat,
    screen: &mut Screen,
    surface: &mut StreamSurface<'_>,
    sink: &mut CrcSink<S>,
    name: &'static str,
    step: Step,
) -> Result<StepReport, S::Error> {
    match step {
        Step::Idle => {
            screen.update(None, |ui| app.view(ui));
        }
        Step::Input(i) => {
            screen.update(Some(i), |ui| app.view(ui));
        }
        Step::Tap(text) => {
            if let Some(r) = screen.rect_of_text(text) {
                let p = Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0);
                screen.update(Some(Input::PointerDown(p)), |ui| app.view(ui));
                screen.update(Some(Input::PointerUp(p)), |ui| app.view(ui));
            }
        }
        Step::Tick(n) => {
            for _ in 0..n {
                app.tick();
                screen.update(None, |ui| app.view(ui));
            }
        }
    }
    let stats = screen.paint(surface, sink)?.unwrap_or_default();
    Ok(StepReport {
        name,
        pixels: stats.stream.pixels,
        strips: stats.stream.strips,
        crc: sink.take_crc(),
    })
}

/// Run all of [`SCRIPT`], calling `report` after each step.
pub fn run_script<S: StripSink>(
    sink: S,
    scratch: &mut [u32],
    mut report: impl FnMut(&StepReport, &Screen),
) -> Result<Thermostat, S::Error> {
    let mut app = Thermostat::default();
    let mut screen = Thermostat::screen();
    let mut surface =
        StreamSurface::new(WIDTH, HEIGHT, screen.clear_color(), scratch).expect("scratch rows");
    let mut sink = CrcSink::new(sink);
    for &(name, step) in SCRIPT {
        let r = run_step(&mut app, &mut screen, &mut surface, &mut sink, name, step)?;
        report(&r, &screen);
    }
    Ok(app)
}

/// Format a report line exactly as the QEMU build prints it.
pub fn write_report(out: &mut impl core::fmt::Write, r: &StepReport) -> core::fmt::Result {
    writeln!(
        out,
        "step {:<15} pixels {:>6} strips {:>3} crc {:08x}",
        r.name, r.pixels, r.strips, r.crc
    )
}

/// Wraps a global allocator and records peak heap use, so firmware can
/// report its real RAM high-water mark.
pub struct PeakAlloc<A> {
    inner: A,
    used: core::sync::atomic::AtomicUsize,
    peak: core::sync::atomic::AtomicUsize,
}

impl<A> PeakAlloc<A> {
    /// Wrap `inner`.
    pub const fn new(inner: A) -> Self {
        Self {
            inner,
            used: core::sync::atomic::AtomicUsize::new(0),
            peak: core::sync::atomic::AtomicUsize::new(0),
        }
    }
    /// The wrapped allocator, for example to initialise its memory.
    pub fn inner(&self) -> &A {
        &self.inner
    }
    /// Bytes allocated right now.
    pub fn used(&self) -> usize {
        self.used.load(core::sync::atomic::Ordering::Relaxed)
    }
    /// Most bytes ever allocated at once.
    pub fn peak(&self) -> usize {
        self.peak.load(core::sync::atomic::Ordering::Relaxed)
    }
}

// SAFETY: every call is forwarded unchanged to `inner`, which upholds the
// `GlobalAlloc` contract; the counters are only bookkeeping.
unsafe impl<A: core::alloc::GlobalAlloc> core::alloc::GlobalAlloc for PeakAlloc<A> {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        use core::sync::atomic::Ordering::Relaxed;
        // SAFETY: forwarded with the caller's layout.
        let p = unsafe { self.inner.alloc(layout) };
        if !p.is_null() {
            let now = self.used.fetch_add(layout.size(), Relaxed) + layout.size();
            self.peak.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: core::alloc::Layout) {
        self.used
            .fetch_sub(layout.size(), core::sync::atomic::Ordering::Relaxed);
        // SAFETY: `ptr` came from `alloc` with this layout.
        unsafe { self.inner.dealloc(ptr, layout) }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn streamed_frames_match_full_repaints_with_font_masks() {
        use irui_core::core::{Rect, TextSystem};
        use irui_core::render::{CpuRenderer, DisplayItem};
        use irui_core::tree::Damage;

        let mut app = Thermostat::default();
        let mut screen = Thermostat::screen();
        let mut scratch = vec![0; WIDTH as usize];
        let mut surface =
            StreamSurface::new(WIDTH, HEIGHT, screen.clear_color(), &mut scratch).unwrap();
        let mut panel = vec![0; (WIDTH * HEIGHT) as usize];
        let mut reference = CpuRenderer::new(WIDTH, HEIGHT, screen.clear_color());
        let mut full = Damage::default();
        full.add(Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32));
        for &(name, step) in SCRIPT {
            let mut sink = CrcSink::new(|strip: &Strip<'_>| {
                let start = (strip.y * WIDTH + strip.x) as usize;
                panel[start..start + strip.width as usize]
                    .copy_from_slice(strip.rows().next().unwrap());
            });
            run_step(&mut app, &mut screen, &mut surface, &mut sink, name, step).unwrap();
            for item in screen.scene() {
                if let DisplayItem::Text(item) = item {
                    let text = screen.interner().resolve(item.text);
                    let mut has_coverage = false;
                    font::Cantarell.for_each_glyph(text, item.size, &mut |ch, mask| {
                        let mask =
                            mask.unwrap_or_else(|| panic!("missing {ch:?} at {}px", item.size));
                        has_coverage |= mask.alpha.iter().any(|alpha| (1..255).contains(alpha));
                    });
                    assert!(has_coverage, "no antialiasing in {text:?}");
                }
            }
            reference.render_with_sys(
                screen.scene(),
                screen.interner(),
                &full,
                Some(&font::Cantarell),
            );
            assert!(panel == reference.fb, "{name} differs from a full repaint");
        }
    }

    #[test]
    fn script_repaints_only_what_changed() {
        let mut scratch = vec![0u32; SCRATCH_PIXELS];
        let mut reports = Vec::new();
        let app = run_script(NullSink, &mut scratch, |r, _| reports.push(*r)).unwrap();
        let px = |name: &str| reports.iter().find(|r| r.name == name).unwrap().pixels;
        let full = u64::from(WIDTH * HEIGHT);
        assert_eq!(px("first-frame"), full);
        assert_eq!(px("idle"), 0);
        assert_eq!(px("idle-again"), 0);
        for step in [
            "tap-plus",
            "warm-up-5s",
            "fan-on",
            "activate-minus",
            "backlight-down",
        ] {
            assert!(px(step) > 0 && px(step) < full / 3, "{step}: {}", px(step));
        }
        // Script outcome: + then - leaves the target at 21; room reaches it.
        assert_eq!((app.target, app.room, app.fan), (21, 210, true));
        assert!((app.backlight - 0.35).abs() < 1e-6);
    }

    #[test]
    fn script_is_deterministic() {
        let run = || {
            let mut scratch = vec![0u32; SCRATCH_PIXELS];
            let mut out = String::new();
            run_script(NullSink, &mut scratch, |r, _| {
                write_report(&mut out, r).unwrap()
            })
            .unwrap();
            out
        };
        let a = run();
        assert_eq!(a, run());
        std::print!("{a}");
    }
}
