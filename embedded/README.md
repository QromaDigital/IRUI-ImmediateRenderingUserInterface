# IRUI on a microcontroller

A thermostat UI for an STM32F411 "Black Pill" with a 240x320 ST7789
SPI display. It uses the `no_std` IRUI core and the bare-metal backend, with
no framebuffer: each frame renders only the changed pixels, a 16-row strip at
a time, and streams them straight to the panel.

<p>
<img src="screenshots/thermostat.png" width="240" alt="The thermostat UI: room temperature card, target with minus and plus buttons, fan checkbox and backlight slider">
<img src="screenshots/damage-tick.png" width="240" alt="The same screen with the temperature label and progress bar highlighted in magenta">
</p>

*Left: the simulator after five temperature ticks (19.4 to 19.9 °C). Right:
the same frame with the pixels sent in that single repaint highlighted in
magenta. An idle frame sends nothing.*

## Numbers

From the STM32F411 release build and the scripted QEMU Cortex-M4 run
(`check.sh`, Rust 1.99.0), not measurements on a physical board:

| | |
|---|---|
| Flash (whole firmware: UI, layout, renderer, font, display driver) | 120,776 B (117.9 KiB) |
| Static RAM reserved by the firmware, including heap and scratch | 65,064 B |
| UI heap high-water mark (QEMU) | 16,948 B (16.6 KiB of a 48 KiB heap) |
| Render scratch (240 x 16 rows x 4 bytes) | 15 KiB |
| A full 240x320 ARGB framebuffer, for comparison | 300 KiB (more than the chip's 128 KiB of RAM) |
| Pixels sent by the first frame | 76,800 (the whole screen) |
| Pixels sent by the pictured temperature update (`warm-up-5s`) | 8,232 (11% of the screen) |
| Pixels sent by `activate-minus` / `tap-plus` | 1,242 / 3,114 |
| Pixels sent while idle | 0 |

## What is here

| Directory | What it is |
|---|---|
| `demo/` | The app: model, view and a scripted test session. `no_std`, shared by everything below. |
| `sim/` | Desktop simulator. Headless, it plays the script and writes PNGs; with `--features window` it opens an SDL window you can click. |
| `qemu/` | The same script on an emulated Cortex-M4 (QEMU's `netduinoplus2`, an STM32F405), printing what each step sent over semihosting. |
| `stm32f4/` | Firmware for a real board. |
| `check.sh` | Everything CI runs: tests, clippy, the simulator, QEMU, and the firmware build. |

The QEMU run prints each step's pixel count, strip count and CRC of the strip
coordinates and ARGB pixels before panel conversion. CI compares all 12
reports with the desktop simulator. The host test also compares the panel
after each partial redraw with a full repaint, pixel for pixel.

## Try it without hardware

```sh
cd embedded
cargo run -p irui-embedded-sim -- --out shots        # writes shots/*.png
cargo run -p irui-embedded-sim --features window -- --window
```

The screenshot pair above comes from `shots/tick.png` and `shots/damage-tick.png`.
`shots/thermostat.png` shows the final idle state.

The window build needs SDL2 (`apt install libsdl2-dev`, `brew install sdl2`,
or on Windows the SDL2 development libraries; see the
[`sdl2` crate's instructions](https://github.com/Rust-SDL2/rust-sdl2#windows-msvc)).
Click the widgets, or use Tab / Shift+Tab to move focus, Enter to press, and
Left / Right to move the slider.

To run it on an emulated Cortex-M4, install `qemu-system-arm` and the target:

```sh
rustup target add thumbv7em-none-eabihf
cd embedded/qemu
cargo run --release
```

## Run it on a board

### Parts

- STM32F411CEU6 "Black Pill" (WeAct v3.x). The F401 Black Pill works too; see
  below.
- 2.0" 240x320 ST7789 SPI display module (pins usually labelled GND, VCC,
  SCL, SDA, RES, DC, CS, BLK).
- An ST-Link v2 or any CMSIS-DAP probe (for example a second Pico running
  debugprobe). You can also flash over USB without a probe; see below.
- Optional: three push buttons.

### Wiring

| Display | Black Pill |
|---|---|
| GND | GND |
| VCC | 3V3 |
| SCL (SCK) | PA5 |
| SDA (MOSI) | PA7 |
| RES | PB1 |
| DC | PB0 |
| CS | PA4 |
| BLK | PB10 |

| Control | Pin | Action |
|---|---|---|
| KEY button on the board | PA0 | Move focus to the next widget |
| Button to GND | PB12 | Press the focused button or toggle the checkbox |
| Button to GND | PB13 | Move the focused slider down |
| Button to GND | PB14 | Move the focused slider up |

The on-board KEY button alone is enough to look around. The blue LED (PC13)
toggles every time pixels go to the display, so you can see the board send
nothing while the screen is idle.

### Flash with a probe (recommended)

1. Install the target and [probe-rs](https://probe.rs/docs/getting-started/installation/):

   ```sh
   rustup target add thumbv7em-none-eabihf
   cargo install probe-rs-tools --locked
   ```

   On Windows, an ST-Link needs its USB driver: install
   [ST's ST-LINK driver](https://www.st.com/en/development-tools/stsw-link009.html)
   or switch it to WinUSB with [Zadig](https://zadig.akeo.ie/).

2. Connect the probe's SWDIO, SWCLK, GND and 3V3 to the Black Pill's SWD
   header, and plug the board in.

3. Build and flash:

   ```sh
   cd embedded/stm32f4
   cargo run --release
   ```

   `cargo run` calls `probe-rs run --chip STM32F411CEUx`, which flashes the
   board and resets it. The thermostat appears within a second.

### Flash over USB (no probe)

The STM32F411 has a USB DFU bootloader in ROM.

```sh
rustup component add llvm-tools
cargo install cargo-binutils
cd embedded/stm32f4
cargo objcopy --release -- -O binary irui-thermostat.bin
```

Hold the BOOT0 button, tap NRST, release BOOT0, then:

```sh
dfu-util -a 0 -s 0x08000000:leave -D irui-thermostat.bin
```

(On Windows you can use STM32CubeProgrammer in USB mode instead of
`dfu-util`.)

### Verify the panel and controls

`cargo build --locked --release` from `embedded/stm32f4` builds the firmware
without flashing. With the wired board running, perform these checks:

1. Reset the board and check that the thermostat appears without clipped
   rows or garbled colors.
2. Press KEY to move focus. With the optional buttons connected, activate
   the target controls and fan checkbox. Each press should act once.
3. Focus the backlight slider and use PB13 and PB14 to adjust it. The
   firmware drives a PWM-capable active-high BLK input on PB10. If the
   backlight goes fully dark, press PB14 to raise it again.
4. Leave the app untouched after the temperature settles. The LED should
   stop changing as the panel stops receiving redraws.

Record the board, panel, and pins used with the result. The simulator and
QEMU check pixels before the SPI transfer. They cannot verify panel wiring
or the backlight signal.

### If the screen looks wrong

- **Colours inverted (white background):** your module does not need
  inversion. In `stm32f4/src/main.rs`, change `ColorInversion::Inverted` to
  `ColorInversion::Normal`.
- **Red and blue swapped:** add `.color_order(mipidsi::options::ColorOrder::Bgr)`
  to the display builder.
- **Shifted picture or a stripe of noise:** 240x240 and 135x240 modules use a
  window offset. Set `WIDTH` and `HEIGHT` in `demo/src/lib.rs` to your panel
  size and add `.display_offset(x, y)` (the mipidsi docs list the offsets per
  module).
- **Nothing at all:** check BLK is high (PB10) and try a lower SPI clock
  (`50.MHz()` to `20.MHz()` in `main.rs`) with long jumper wires.
- **STM32F401 Black Pill:** change the HAL feature to `stm32f401`, the
  crystal stays 25 MHz but set `sysclk(84.MHz())`, and use
  `--chip STM32F401CCUx` in `.cargo/config.toml` (256 KB flash, 64 KB RAM;
  shrink `HEAP_BYTES` to 32 KB).

## Using the bare-metal backend in your own firmware

```rust
use irui_backend_baremetal::screen::{Input, Screen};
use irui_backend_baremetal::stream::{DrawTargetSink, StreamSurface};

let mut screen = Screen::new(240, 320);
let mut surface = StreamSurface::new(240, 320, screen.clear_color(), scratch).unwrap();

loop {
    // Feed each input (touch, buttons) through its own update.
    if let Some(input) = poll_buttons() {
        screen.update(Some(input), |ui| app.view(ui));
    }
    // Paint sends only what changed, and nothing at all when idle.
    if screen.needs_paint() {
        screen.paint(&mut surface, &mut DrawTargetSink(&mut display))?;
    }
    sleep_until_next_event();
}
```

`DrawTargetSink` (feature `embedded-graphics`) works with any
`embedded-graphics` display driver: mipidsi (ST7789, ILI9341, GC9A01, ...),
the simulator, or your own. For other transports, implement `StripSink`,
which receives each painted rectangle as rows of `0xAARRGGBB` pixels;
`argb_to_rgb565` converts them for 16-bit panels. Two changed regions are sent
as two windows unless they touch: on an SPI panel a new address window costs a
few command bytes, less than resending the unchanged pixels between them.

`Screen::new` uses IRUI's built-in 5x7 bitmap font. The thermostat uses
`Screen::with_text_system` to read antialiased Cantarell glyphs directly
from flash. The 7,249-byte subset contains only the characters and sizes
the demo needs. Missing glyphs fall back to the built-in font. To regenerate
it, run `python demo/bake_font.py` from `embedded/` with Pillow 12.1.1
(FreeType 2.14.1). Neither Python nor the full font is needed at build time.
[Cantarell license (SIL OFL 1.1)](../vendor/sctk-adwaita/src/title/Cantarell-OFL.txt)

Widgets available on bare metal: `column`, `row`, `container`, `spacer`,
`label`, `label_fmt`, `button`, `checkbox`, `slider` and `progress`.
