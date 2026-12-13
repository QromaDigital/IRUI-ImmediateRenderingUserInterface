use irui_backend_web::diff;
use irui_backend_web::liveview::{decode_events, ClientEvent, LiveView, LiveViewError};
use irui_core::core::{Size, Style};
use irui_core::tree::{Kind, NodeSnapshot};
use irui_frontends::effect::Task;
use irui_frontends::ui::{App, FrameInput, Program, Ui};
use irui_frontends::widget::Button;
use std::io::{self, Read, Write};

const VIEWPORT: (f32, f32) = (260.0, 116.0);
const DEC: u64 = 1 << 53;
const INC: u64 = DEC + 1;

struct Counter;

impl Program for Counter {
    type Model = i64;
    type Msg = i64;

    fn update(count: &mut i64, delta: i64) -> Task<i64> {
        *count = count.saturating_add(delta);
        Task::none()
    }

    fn view(count: &mut i64, ui: &mut Ui<'_, i64>) {
        ui.column(Style::default().padding_all(12.0).gap(8.0), |ui| {
            ui.label(format!("Count: {count}"));
            ui.row(Style::default().gap(8.0), |ui| {
                ui.add(Button::new("Decrease").on_press(-1));
                ui.add(Button::new("Increase").on_press(1));
            });
        });
    }
}

struct Demo {
    app: App<Counter>,
    previous: Vec<NodeSnapshot>,
    view: LiveView,
}

impl Demo {
    fn new() -> Result<Self, LiveViewError> {
        let mut demo = Self {
            app: App::new(0, Size::new(VIEWPORT.0, VIEWPORT.1)),
            previous: Vec::new(),
            view: LiveView::new(),
        };
        demo.render()?;
        Ok(demo)
    }

    fn render(&mut self) -> Result<(), LiveViewError> {
        self.app.frame(&FrameInput::default());
        let mut next = self.app.arena_snapshot();
        // Only the two leaf buttons get fixture IDs: consecutive values that
        // would collide in JavaScript Number. Keep native node IDs untouched.
        debug_assert!(next.iter().all(|node| ![DEC, INC].contains(&node.id)));
        for node in next.iter_mut().filter(|node| node.kind == Kind::Button) {
            node.id = match node.text.as_str() {
                "Decrease" => DEC,
                "Increase" => INC,
                _ => unreachable!(),
            };
        }
        let seq = self.view.expected_sequence().unwrap_or(1);
        let wire = diff(&self.previous, &next, VIEWPORT).with_seq(seq).encode();
        self.view.apply_wire(&wire)?;
        self.previous = next;
        Ok(())
    }

    fn click(&mut self, wire: &[u8]) -> Result<(), &'static str> {
        let events = decode_events(wire).map_err(|_| "invalid event")?;
        let delta = match events.as_slice() {
            [ClientEvent::Click { id: DEC }] => -1,
            [ClientEvent::Click { id: INC }] => 1,
            _ => return Err("unknown button"),
        };
        self.app.dispatch(delta);
        self.render().map_err(|_| "could not apply patch")
    }
}

fn main() -> io::Result<()> {
    let mut demo = Demo::new().map_err(|e| io::Error::other(e.to_string()))?;
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{}", demo.view.html())?;
    stdout.flush()?;
    let mut event = [0; 15];
    loop {
        match stdin.read_exact(&mut event) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        }
        if demo.click(&event).is_ok() {
            writeln!(stdout, "{}", demo.view.html())?;
        } else {
            writeln!(stdout)?;
        }
        stdout.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use irui_backend_web::liveview::encode_events;

    #[test]
    fn adjacent_ids_above_js_safe_integer_update_the_correct_button() {
        let mut demo = Demo::new().unwrap();
        assert!(demo.view.html().contains("Count: 0"));
        for (id, count) in [(INC, 1), (DEC, 0), (DEC, -1)] {
            assert_eq!(
                demo.click(&encode_events(&[ClientEvent::Click { id }])),
                Ok(())
            );
            assert!(demo.view.html().contains(&format!("Count: {count}")));
        }
        assert_eq!(demo.view.expected_sequence(), Some(5));
    }

    #[test]
    fn unsupported_events_do_not_change_state_or_sequence() {
        let mut demo = Demo::new().unwrap();
        let before = demo.view.html();
        for event in [
            ClientEvent::Click { id: INC + 1 },
            ClientEvent::Input {
                id: INC,
                value: "test".into(),
            },
        ] {
            assert!(demo.click(&encode_events(&[event])).is_err());
        }
        assert_eq!(demo.view.html(), before);
        assert_eq!(demo.view.expected_sequence(), Some(2));
    }
}
