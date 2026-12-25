//! Desktop simulator for the IRUI embedded demo.
//!
//! Headless (default): plays the demo script through the same no_std code
//! the firmware runs, prints one report line per step (identical to the QEMU
//! output) and writes PNG screenshots:
//!
//! ```text
//! cargo run -p irui-embedded-sim -- --out shots
//! ```
//!
//! Interactive (needs SDL2): click with the mouse, or use Tab / Shift+Tab to
//! move focus, Enter to press, Left / Right to move the slider.
//!
//! ```text
//! cargo run -p irui-embedded-sim --features window -- --window
//! ```

use embedded_graphics::pixelcolor::{Rgb565, Rgb888};
use embedded_graphics::prelude::*;
use embedded_graphics_simulator::{OutputSettingsBuilder, SimulatorDisplay};
use irui_backend_baremetal::stream::{DrawTargetSink, Strip, StripSink};
use irui_embedded_demo::{run_script, write_report, HEIGHT, SCRATCH_PIXELS, WIDTH};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// Draws to the simulated panel and remembers which pixels each step sent.
struct Panel {
    display: SimulatorDisplay<Rgb565>,
    touched: Vec<(u32, u32, u32, u32)>,
}

/// Shared handle so the report callback can read the panel between steps.
#[derive(Clone)]
struct PanelSink(Rc<RefCell<Panel>>);

impl StripSink for PanelSink {
    type Error = core::convert::Infallible;
    fn write_strip(&mut self, s: &Strip<'_>) -> Result<(), Self::Error> {
        let mut p = self.0.borrow_mut();
        p.touched.push(s.area());
        DrawTargetSink(&mut p.display).write_strip(s)
    }
}

fn save(display: &SimulatorDisplay<Rgb565>, path: &std::path::Path) {
    let settings = OutputSettingsBuilder::new().scale(2).build();
    display
        .to_rgb_output_image(&settings)
        .save_png(path)
        .unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
    println!("wrote {}", path.display());
}

/// The panel with every pixel a step sent tinted magenta.
fn damage_overlay(panel: &Panel) -> SimulatorDisplay<Rgb565> {
    let mut out = SimulatorDisplay::<Rgb565>::new(Size::new(WIDTH, HEIGHT));
    for y in 0..HEIGHT as i32 {
        for x in 0..WIDTH as i32 {
            let p = Point::new(x, y);
            let c: Rgb888 = panel.display.get_pixel(p).into();
            let hit = panel.touched.iter().any(|&(tx, ty, tw, th)| {
                (tx as i32..(tx + tw) as i32).contains(&x)
                    && (ty as i32..(ty + th) as i32).contains(&y)
            });
            let c = if hit {
                Rgb888::new(
                    (c.r() / 2).saturating_add(120),
                    c.g() / 2,
                    (c.b() / 2).saturating_add(120),
                )
            } else {
                Rgb888::new(c.r() / 3, c.g() / 3, c.b() / 3)
            };
            Pixel(p, Rgb565::from(c)).draw(&mut out).unwrap();
        }
    }
    out
}

fn headless(out: Option<PathBuf>) {
    let sink = PanelSink(Rc::new(RefCell::new(Panel {
        display: SimulatorDisplay::new(Size::new(WIDTH, HEIGHT)),
        touched: Vec::new(),
    })));
    let mut scratch = vec![0u32; SCRATCH_PIXELS];
    let mut text = String::new();
    let mut shots = Vec::new();
    run_script(sink.clone(), &mut scratch, |r, _screen| {
        write_report(&mut text, r).unwrap();
        let mut panel = sink.0.borrow_mut();
        if matches!(r.name, "first-frame" | "warm-up-5s" | "idle-again") {
            shots.push((r.name, panel.display.clone(), damage_overlay(&panel)));
        }
        panel.touched.clear();
    })
    .unwrap();
    print!("{text}");
    if let Some(dir) = out {
        std::fs::create_dir_all(&dir).expect("create output dir");
        for (name, shot, overlay) in &shots {
            match *name {
                "idle-again" => save(shot, &dir.join("thermostat.png")),
                "warm-up-5s" => {
                    save(shot, &dir.join("tick.png"));
                    save(overlay, &dir.join("damage-tick.png"));
                }
                _ => save(shot, &dir.join("first-frame.png")),
            }
        }
    }
}

#[cfg(feature = "window")]
fn interactive() {
    use embedded_graphics_simulator::sdl2::{Keycode, Mod};
    use embedded_graphics_simulator::{SimulatorEvent, Window};
    use irui_backend_baremetal::screen::Input;
    use irui_backend_baremetal::stream::StreamSurface;
    use irui_core::core::Point as UiPoint;
    use irui_embedded_demo::Thermostat;
    use std::time::{Duration, Instant};

    let mut display = SimulatorDisplay::<Rgb565>::new(Size::new(WIDTH, HEIGHT));
    let mut window = Window::new(
        "IRUI thermostat (240x320 ST7789)",
        &OutputSettingsBuilder::new().scale(2).build(),
    );
    let mut app = Thermostat::default();
    let mut screen = Thermostat::screen();
    let mut scratch = vec![0u32; SCRATCH_PIXELS];
    let mut surface = StreamSurface::new(WIDTH, HEIGHT, screen.clear_color(), &mut scratch)
        .expect("scratch rows");
    let mut next_tick = Instant::now() + Duration::from_secs(1);
    let pt = |p: Point| UiPoint::new(p.x as f32, p.y as f32);
    let mut down = false;
    screen.update(None, |ui| app.view(ui));
    loop {
        screen
            .paint(&mut surface, &mut DrawTargetSink(&mut display))
            .unwrap();
        window.update(&display);
        let mut inputs = Vec::new();
        for event in window.events() {
            match event {
                SimulatorEvent::Quit => return,
                SimulatorEvent::MouseButtonDown { point, .. } => {
                    down = true;
                    inputs.push(Input::PointerDown(pt(point)));
                }
                SimulatorEvent::MouseMove { point } if down => {
                    inputs.push(Input::PointerMove(pt(point)))
                }
                SimulatorEvent::MouseButtonUp { point, .. } => {
                    down = false;
                    inputs.push(Input::PointerUp(pt(point)));
                }
                SimulatorEvent::KeyDown {
                    keycode, keymod, ..
                } => inputs.push(match keycode {
                    Keycode::Tab if keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD) => {
                        Input::FocusPrev
                    }
                    Keycode::Tab | Keycode::Down => Input::FocusNext,
                    Keycode::Up => Input::FocusPrev,
                    Keycode::Return | Keycode::Space => Input::Activate,
                    Keycode::Left => Input::Adjust(-0.05),
                    Keycode::Right => Input::Adjust(0.05),
                    _ => continue,
                }),
                _ => {}
            }
        }
        for i in inputs {
            screen.update(Some(i), |ui| app.view(ui));
        }
        if Instant::now() >= next_tick {
            next_tick += Duration::from_secs(1);
            if app.tick() {
                screen.update(None, |ui| app.view(ui));
            }
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut out, mut window) = (None, false);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(args.next().expect("--out <dir>"))),
            "--window" => window = true,
            other => panic!("unknown argument {other}; use --out <dir> or --window"),
        }
    }
    if window {
        #[cfg(feature = "window")]
        return interactive();
        #[cfg(not(feature = "window"))]
        panic!("--window needs `--features window` (and libsdl2-dev)");
    }
    headless(out);
}
