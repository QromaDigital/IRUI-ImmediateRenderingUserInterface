//! Crossterm runner (feature `crossterm`): terminal event loop feeding
//! `FrameInput` into `App`, rendering through `TerminalDevice`. Keyboard
//! navigation (Tab/arrows/editing) is core `KeyAction` handling in `App`.
//! The loop sleeps until a terminal event, the app's next timer, or a
//! finished effect; the layout tree, damage and cell-diff present are the
//! same as every backend.

use crate::terminal::TerminalDevice;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use irui_core::core::{KeyAction, KeyModifiers as ShortcutMods, Point, Size};
use irui_core::text_edit::{EditCommand, KeyMods};
use irui_frontends::ui::{App, FrameInput, Program};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Instant;

/// Map one crossterm event to a frame input. `Resize` maps to `None`
/// (the runner resizes `App` + device itself), as does Ctrl-C (the runner
/// quits on it).
pub fn event_to_frame(ev: &Event, cell_w: f32, cell_h: f32) -> Option<FrameInput> {
    match ev {
        Event::Key(k) if k.kind != KeyEventKind::Release => {
            let (mods, shortcut_mods) = modifiers(k.modifiers);
            let mut f = FrameInput {
                mods,
                ..Default::default()
            };
            let ShortcutMods {
                ctrl, alt, shift, ..
            } = shortcut_mods;
            match k.code {
                // Ctrl+Alt is AltGr on Windows layouts, which types characters.
                KeyCode::Char(c) if ctrl != alt => {
                    let c = c.to_ascii_lowercase();
                    if ctrl && c == 'c' {
                        return None;
                    }
                    (f.shortcut_key, f.shortcut_mods) = (Some(c), shortcut_mods);
                    // No cut: there is no clipboard here to keep the text.
                    if ctrl {
                        f.command = match c {
                            'a' => Some(EditCommand::SelectAll),
                            'z' if shift => Some(EditCommand::Redo),
                            'z' => Some(EditCommand::Undo),
                            'y' => Some(EditCommand::Redo),
                            _ => None,
                        };
                    }
                }
                KeyCode::F(n @ 1..=12) => f.function_key = Some(n),
                KeyCode::Up => f.key = Some(KeyAction::Up),
                KeyCode::Down => f.key = Some(KeyAction::Down),
                KeyCode::Char(c) => {
                    if c == ' ' {
                        f.key = Some(KeyAction::Space);
                    }
                    f.text = c.to_string();
                }
                KeyCode::Enter => (f.key, f.text) = (Some(KeyAction::Enter), "\n".into()),
                KeyCode::Backspace => f.backspace = true,
                KeyCode::Left => f.key = Some(KeyAction::Left),
                KeyCode::Right => f.key = Some(KeyAction::Right),
                KeyCode::Home => f.key = Some(KeyAction::Home),
                KeyCode::End => f.key = Some(KeyAction::End),
                KeyCode::PageUp => f.key = Some(KeyAction::PageUp),
                KeyCode::PageDown => f.key = Some(KeyAction::PageDown),
                KeyCode::Delete => f.key = Some(KeyAction::Delete),
                KeyCode::Tab => f.key = Some(KeyAction::Tab),
                KeyCode::BackTab => f.key = Some(KeyAction::BackTab),
                KeyCode::Esc => f.key = Some(KeyAction::Escape),
                _ => return None,
            }
            Some(f)
        }
        Event::Mouse(m) => {
            let mut f = FrameInput {
                mouse: Some(Point::new(m.column as f32 * cell_w, m.row as f32 * cell_h)),
                mods: modifiers(m.modifiers).0,
                ..Default::default()
            };
            // One wheel notch scrolls as far as it does in a window.
            const NOTCH: f32 = 28.0;
            match m.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    (f.click_edge, f.mouse_down) = (true, true)
                }
                MouseEventKind::Down(MouseButton::Right) => f.right_click = true,
                MouseEventKind::Down(MouseButton::Middle) => f.middle_click = true,
                MouseEventKind::ScrollUp => f.scroll_y = -NOTCH,
                MouseEventKind::ScrollDown => f.scroll_y = NOTCH,
                MouseEventKind::ScrollLeft => f.scroll_x = -NOTCH,
                MouseEventKind::ScrollRight => f.scroll_x = NOTCH,
                MouseEventKind::Drag(MouseButton::Left) => f.mouse_down = true,
                MouseEventKind::Up(MouseButton::Left) | MouseEventKind::Moved => {}
                _ => return None,
            }
            Some(f)
        }
        Event::Paste(s) => Some(FrameInput {
            paste: Some(s.clone()),
            ..Default::default()
        }),
        _ => None,
    }
}

fn modifiers(m: KeyModifiers) -> (KeyMods, ShortcutMods) {
    let (ctrl, alt, shift) = (
        m.contains(KeyModifiers::CONTROL),
        m.contains(KeyModifiers::ALT),
        m.contains(KeyModifiers::SHIFT),
    );
    (
        KeyMods { shift, word: ctrl },
        ShortcutMods {
            ctrl,
            alt,
            shift,
            meta: m.contains(KeyModifiers::SUPER),
        },
    )
}

fn is_quit(ev: &Event) -> bool {
    matches!(ev, Event::Key(k) if k.kind != KeyEventKind::Release
        && k.code == KeyCode::Char('c')
        && k.modifiers.contains(KeyModifiers::CONTROL)
        && !k.modifiers.contains(KeyModifiers::ALT))
}

#[derive(Default)]
struct PointerState {
    position: Option<Point>,
    is_down: bool,
}

impl PointerState {
    fn frame(&mut self, event: &Event, w: f32, h: f32) -> Option<FrameInput> {
        let mut frame = if matches!(event, Event::Resize(..)) {
            FrameInput::default()
        } else {
            event_to_frame(event, w, h)?
        };
        if let Event::Mouse(m) = event {
            self.position = frame.mouse;
            if let MouseEventKind::Down(MouseButton::Left)
            | MouseEventKind::Drag(MouseButton::Left)
            | MouseEventKind::Up(MouseButton::Left) = m.kind
            {
                self.is_down = frame.mouse_down;
            }
        }
        (frame.mouse, frame.mouse_down) = (self.position, self.is_down);
        Some(frame)
    }
}

struct RawModeGuard;
impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableBracketedPaste);
        let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableMouseCapture);
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

// Crossterm does not expose cancellation for a blocking read. Poll only
// on the reader thread so joining it cannot wait indefinitely for a key.
const TERMINAL_SHUTDOWN_LATENCY: std::time::Duration = std::time::Duration::from_millis(100);
type TerminalInput = Option<std::io::Result<Event>>;

struct TerminalReader {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl TerminalReader {
    fn start(
        sender: std::sync::mpsc::Sender<TerminalInput>,
        mut next: impl FnMut() -> std::io::Result<Option<Event>> + Send + 'static,
    ) -> std::io::Result<Self> {
        use std::sync::atomic::Ordering;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let signal = stop.clone();
        let worker = std::thread::Builder::new()
            .name("irui-terminal-input".into())
            .spawn(move || {
                while !signal.load(Ordering::Acquire) {
                    match next() {
                        Ok(Some(event)) => {
                            if sender.send(Some(Ok(event))).is_err() {
                                break;
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            let _ = sender.send(Some(Err(error)));
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for TerminalReader {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if self
            .worker
            .take()
            .is_some_and(|worker| worker.join().is_err())
        {
            eprintln!("irui terminal input worker panicked");
        }
    }
}

/// Run the Elm loop in the terminal until Ctrl-C. Errors when stdin/stdout
/// is not a terminal (raw mode setup).
pub fn run_tui<P: Program>(model: P::Model) -> Result<(), Box<dyn std::error::Error>> {
    crossterm::terminal::enable_raw_mode()?;
    let _guard = RawModeGuard;
    crossterm::execute!(std::io::stdout(), crossterm::event::EnableMouseCapture)?;
    if let Err(err) = crossterm::execute!(std::io::stdout(), crossterm::event::EnableBracketedPaste)
    {
        if err.kind() != std::io::ErrorKind::Unsupported {
            return Err(err.into());
        }
    }
    let (cols, rows) = crossterm::terminal::size()?;
    let mut dev = TerminalDevice::new(std::io::stdout(), cols, rows);
    let mut app = App::<P>::new(
        model,
        Size::new(cols as f32 * dev.cell_w, rows as f32 * dev.cell_h),
    );
    app.set_cpu_render(false);
    // Terminal input, deadlines and effect notifications all wake the app.
    let (tx, rx) = std::sync::mpsc::channel::<TerminalInput>();
    let waker = std::sync::Mutex::new(tx.clone());
    app.set_waker(move || {
        let _ = waker.lock().map(|tx| tx.send(None));
    });
    app.frame_with(&FrameInput::default(), &mut dev);
    if app.exit_requested() {
        return Ok(());
    }
    let _reader = TerminalReader::start(tx, || {
        if crossterm::event::poll(TERMINAL_SHUTDOWN_LATENCY)? {
            crossterm::event::read().map(Some)
        } else {
            Ok(None)
        }
    })?;
    let mut pointer = PointerState::default();
    loop {
        let next = match app.wake_deadline() {
            Some(t) => rx.recv_timeout(t.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let ev = match next {
            Ok(Some(ev)) => ev?,
            Ok(None) | Err(RecvTimeoutError::Timeout) => {
                app.frame_with(&FrameInput::default(), &mut dev);
                if app.exit_requested() {
                    break;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if is_quit(&ev) {
            break;
        }
        if let Event::Resize(c, r) = ev {
            dev.resize(c, r);
            app.resize(Size::new(c as f32 * dev.cell_w, r as f32 * dev.cell_h));
        }
        if let Some(f) = pointer.frame(&ev, dev.cell_w, dev.cell_h) {
            app.frame_with(&f, &mut dev);
            if app.exit_requested() {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn idle_reader_joins_and_releases_the_input_source() {
        use std::sync::mpsc;
        use std::time::Duration;

        struct InputLease(mpsc::Sender<()>);
        impl Drop for InputLease {
            fn drop(&mut self) {
                self.0.send(()).unwrap();
            }
        }

        let (tx, _rx) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        let (closed, released) = mpsc::channel();
        let lease = InputLease(closed);
        let mut ready = Some(ready);
        let reader = super::TerminalReader::start(tx, move || {
            let _keep_lease = &lease;
            if let Some(ready) = ready.take() {
                ready.send(()).unwrap();
            }
            std::thread::sleep(Duration::from_millis(1));
            Ok(None)
        })
        .unwrap();
        started.recv_timeout(Duration::from_secs(1)).unwrap();
        drop(reader);
        released.try_recv().unwrap();
    }

    use super::*;
    use crossterm::event::{KeyEvent, MouseEvent};

    #[test]
    fn keys_mouse_paste_and_pointer_state() {
        let key = |c| Event::Key(KeyEvent::new(c, KeyModifiers::NONE));
        let ev = |e: &Event| event_to_frame(e, 8.0, 16.0);
        assert_eq!(ev(&key(KeyCode::Char('a'))).unwrap().text, "a");
        assert!(ev(&key(KeyCode::Backspace)).unwrap().backspace);
        for (c, act) in [
            (KeyCode::Tab, KeyAction::Tab),
            (KeyCode::Left, KeyAction::Left),
        ] {
            assert_eq!(ev(&key(c)).unwrap().key, Some(act));
        }
        let ctrl_c = Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(ev(&ctrl_c).is_none() && is_quit(&ctrl_c));
        assert_eq!(ev(&key(KeyCode::Esc)).unwrap().key, Some(KeyAction::Escape));
        assert!(!is_quit(&key(KeyCode::Esc)));
        for (c, act, txt) in [
            (KeyCode::Enter, KeyAction::Enter, "\n"),
            (KeyCode::Char(' '), KeyAction::Space, " "),
        ] {
            let f = ev(&key(c)).unwrap();
            assert_eq!((f.key, f.text.as_str()), (Some(act), txt));
        }
        let mouse = |kind| {
            Event::Mouse(MouseEvent {
                kind,
                column: 3,
                row: 2,
                modifiers: KeyModifiers::NONE,
            })
        };
        let f = ev(&mouse(MouseEventKind::Down(MouseButton::Left))).unwrap();
        assert!(f.mouse == Some(Point::new(24.0, 32.0)) && f.click_edge && f.mouse_down);
        assert_eq!(
            ev(&Event::Paste("hi".into())).unwrap().paste.as_deref(),
            Some("hi")
        );
        assert!(ev(&Event::Resize(80, 24)).is_none());

        for (c, act) in [
            (KeyCode::Up, KeyAction::Up),
            (KeyCode::Down, KeyAction::Down),
        ] {
            assert_eq!(ev(&key(c)).unwrap().key, Some(act));
        }
        assert_eq!(ev(&key(KeyCode::F(5))).unwrap().function_key, Some(5));
        let altgr = Event::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert!(!is_quit(&altgr));
        assert_eq!(ev(&altgr).unwrap().text, "c");
        let undo = ev(&Event::Key(KeyEvent::new(
            KeyCode::Char('z'),
            KeyModifiers::CONTROL,
        )))
        .unwrap();
        assert_eq!(
            (undo.command, undo.shortcut_key, undo.text.as_str()),
            (Some(EditCommand::Undo), Some('z'), "")
        );
        let wheel = ev(&mouse(MouseEventKind::ScrollDown)).unwrap();
        assert!(wheel.scroll_y > 0.0 && !wheel.click_edge);
        assert!(
            ev(&mouse(MouseEventKind::Down(MouseButton::Right)))
                .unwrap()
                .right_click
        );

        let mut ptr = PointerState::default();
        let down = ptr
            .frame(&mouse(MouseEventKind::Down(MouseButton::Left)), 8.0, 16.0)
            .unwrap();
        assert!(down.click_edge && down.mouse_down);
        for e in [
            key(KeyCode::Char('x')),
            Event::Resize(80, 24),
            mouse(MouseEventKind::ScrollDown),
        ] {
            let f = ptr.frame(&e, 8.0, 16.0).unwrap();
            assert!(f.mouse == down.mouse && f.mouse_down && !f.click_edge);
        }
        assert!(
            !ptr.frame(&mouse(MouseEventKind::Up(MouseButton::Left)), 8.0, 16.0)
                .unwrap()
                .mouse_down
        );
    }
}
