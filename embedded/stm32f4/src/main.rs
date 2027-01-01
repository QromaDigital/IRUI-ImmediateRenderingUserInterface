//! IRUI thermostat on an STM32F411 "Black Pill" with a 240x320 ST7789 panel.
//!
//! Wiring (see embedded/README.md for the full table):
//!
//! | Panel | Black Pill | | Button            | Pin  |
//! |-------|------------|-|-------------------|------|
//! | SCL   | PA5        | | KEY (on board)    | PA0  |
//! | SDA   | PA7        | | Press / toggle    | PB12 |
//! | CS    | PA4        | | Slider down       | PB13 |
//! | DC    | PB0        | | Slider up         | PB14 |
//! | RES   | PB1        | |                   |      |
//! | BLK   | PB10       | |                   |      |
//!
//! Buttons connect the pin to GND (internal pull-ups are on). The on-board
//! KEY moves focus; the on-board LED (PC13) toggles each time pixels are sent,
//! so you can see the board stay dark while nothing changes.

#![no_std]
#![no_main]

use core::mem::MaybeUninit;
use cortex_m_rt::entry;
use embedded_alloc::LlffHeap;
use embedded_hal::delay::DelayNs;
use embedded_hal_bus::spi::ExclusiveDevice;
use irui_backend_baremetal::screen::Input;
use irui_backend_baremetal::stream::{DrawTargetSink, StreamSurface};
use irui_embedded_demo::{PeakAlloc, Thermostat, HEIGHT, SCRATCH_PIXELS, WIDTH};
use mipidsi::interface::SpiInterface;
use mipidsi::models::ST7789;
use mipidsi::options::ColorInversion;
use mipidsi::Builder;
use panic_halt as _;
use stm32f4xx_hal::pac;
use stm32f4xx_hal::prelude::*;
use stm32f4xx_hal::rcc::Config;
use stm32f4xx_hal::spi::{Mode, Phase, Polarity};

const HEAP_BYTES: usize = 48 * 1024;
/// Main loop period: buttons are polled at 50 Hz.
const POLL_MS: u32 = 20;
/// Above visible flicker, with a period that fits the HAL duty register type.
const BACKLIGHT_PWM_KHZ: u32 = 4;
const TICKS_PER_SECOND: u32 = 1000 / POLL_MS;

#[global_allocator]
static HEAP: PeakAlloc<LlffHeap> = PeakAlloc::new(LlffHeap::empty());

/// A push button on an active-low input, reporting presses (not holds).
struct Button<P> {
    pin: P,
    was_down: bool,
}

impl<P: embedded_hal::digital::InputPin> Button<P> {
    fn new(pin: P) -> Self {
        Self {
            pin,
            was_down: false,
        }
    }
    fn pressed(&mut self) -> bool {
        let down = self.pin.is_low().unwrap_or(false);
        let edge = down && !self.was_down;
        self.was_down = down;
        edge
    }
}

#[entry]
fn main() -> ! {
    static mut HEAP_MEM: [MaybeUninit<u8>; HEAP_BYTES] = [MaybeUninit::uninit(); HEAP_BYTES];
    static mut SCRATCH: [u32; SCRATCH_PIXELS] = [0; SCRATCH_PIXELS];
    static mut SPI_BUF: [u8; 512] = [0; 512];
    // SAFETY: called once, before any allocation, with a region that
    // cortex-m-rt's `#[entry]` hands us as an exclusive `&'static mut`.
    unsafe {
        HEAP.inner()
            .init(HEAP_MEM.as_mut_ptr() as usize, HEAP_BYTES)
    };

    let dp = pac::Peripherals::take().unwrap();
    let cp = cortex_m::Peripherals::take().unwrap();
    // Black Pill: 25 MHz crystal, 100 MHz core, SPI1 on APB2 at 100 MHz.
    let mut rcc = dp.RCC.freeze(Config::hse(25.MHz()).sysclk(100.MHz()));
    let mut delay = cp.SYST.delay(&rcc.clocks);

    let gpioa = dp.GPIOA.split(&mut rcc);
    let gpiob = dp.GPIOB.split(&mut rcc);
    let gpioc = dp.GPIOC.split(&mut rcc);

    let mut led = gpioc.pc13.into_push_pull_output();
    let mut app = Thermostat::default();
    let (_, (_, _, backlight_channel, _)) = dp.TIM2.pwm_hz(BACKLIGHT_PWM_KHZ.kHz(), &mut rcc);
    let mut backlight = backlight_channel.with(gpiob.pb10);
    let maximum_duty = f32::from(backlight.get_max_duty());
    let mut brightness = app.backlight;
    backlight.set_duty((brightness * maximum_duty) as u16);
    backlight.enable();

    let spi = dp.SPI1.spi(
        (
            Some(gpioa.pa5),
            None::<stm32f4xx_hal::gpio::PA6>,
            Some(gpioa.pa7),
        ),
        Mode {
            polarity: Polarity::IdleHigh,
            phase: Phase::CaptureOnSecondTransition,
        },
        50.MHz(),
        &mut rcc,
    );
    let cs = gpioa.pa4.into_push_pull_output();
    let dc = gpiob.pb0.into_push_pull_output();
    let rst = gpiob.pb1.into_push_pull_output();
    let spi = ExclusiveDevice::new_no_delay(spi, cs).unwrap();
    let mut display = Builder::new(ST7789, SpiInterface::new(spi, dc, SPI_BUF))
        .display_size(WIDTH as u16, HEIGHT as u16)
        .invert_colors(ColorInversion::Inverted)
        .reset_pin(rst)
        .init(&mut delay)
        .unwrap();

    let mut next = Button::new(gpioa.pa0.into_pull_up_input());
    let mut press = Button::new(gpiob.pb12.into_pull_up_input());
    let mut down = Button::new(gpiob.pb13.into_pull_up_input());
    let mut up = Button::new(gpiob.pb14.into_pull_up_input());

    let mut screen = Thermostat::screen();
    let mut surface = StreamSurface::new(WIDTH, HEIGHT, screen.clear_color(), SCRATCH).unwrap();
    screen.update(None, |ui| app.view(ui));

    let mut ticks = 0u32;
    loop {
        if screen.needs_paint() {
            led.toggle();
            // A bus error leaves the damage in place; the next loop retries.
            let _ = screen.paint(&mut surface, &mut DrawTargetSink(&mut display));
        }
        delay.delay_ms(POLL_MS);

        let inputs = [
            next.pressed().then_some(Input::FocusNext),
            press.pressed().then_some(Input::Activate),
            down.pressed().then_some(Input::Adjust(-0.1)),
            up.pressed().then_some(Input::Adjust(0.1)),
        ];
        for input in inputs.into_iter().flatten() {
            screen.update(Some(input), |ui| app.view(ui));
        }
        if brightness != app.backlight {
            brightness = app.backlight;
            backlight.set_duty((brightness.clamp(0.0, 1.0) * maximum_duty) as u16);
        }
        ticks += 1;
        if ticks == TICKS_PER_SECOND {
            ticks = 0;
            if app.tick() {
                screen.update(None, |ui| app.view(ui));
            }
        }
    }
}
