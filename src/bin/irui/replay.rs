//! Replay only the built-in, headless demo, with no host input.

use super::cli::{demo_app, write_image, CounterApp, VIEWPORT};
use irui::{AccessRole, App, FrameInput, KeyAction, Point};
use serde_json::{json, Value};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::Read,
    path::Path,
};

const MAX_BYTES: u64 = 64 * 1024;
const MAX_EVENTS: usize = 256;

fn event(input: &Value, w: u32, h: u32) -> Option<FrameInput> {
    let obj = input.as_object().filter(|o| o.len() == 1)?;
    if let Some(frame) = obj.get("frame") {
        let frame = irui_frontends::recorder::decode_frame(frame).ok()?;
        if frame.mouse.is_some_and(|point| {
            point.x < 0.0 || point.y < 0.0 || point.x >= w as f32 || point.y >= h as f32
        }) {
            return None;
        }
        return Some(frame);
    }
    if let Some(click) = obj.get("click") {
        let [x, y] = click.as_array()?.as_slice() else {
            return None;
        };
        let (x, y) = (x.as_f64()?, y.as_f64()?);
        let p = Point::new(x as f32, y as f32);
        if x < 0.0 || y < 0.0 || f64::from(p.x) >= f64::from(w) || f64::from(p.y) >= f64::from(h) {
            return None;
        }
        return Some(FrameInput {
            mouse: Some(p),
            click_edge: true,
            mouse_down: true,
            ..Default::default()
        });
    }
    let key = match obj.get("key")?.as_str()? {
        "Tab" => KeyAction::Tab,
        "BackTab" => KeyAction::BackTab,
        "Enter" => KeyAction::Enter,
        "Space" => KeyAction::Space,
        "Escape" => KeyAction::Escape,
        _ => return None,
    };
    Some(FrameInput {
        key: Some(key),
        ..Default::default()
    })
}

fn tree(app: &App<CounterApp>) -> Vec<Value> {
    let nodes = app.accessibility_tree();
    nodes
        .iter()
        .enumerate()
        .map(|(id, n)| {
            let role = match n.role {
                AccessRole::Button => "button",
                AccessRole::CheckBox => "checkBox",
                AccessRole::RadioButton => "radioButton",
                AccessRole::Switch => "switch",
                AccessRole::ComboBox => "comboBox",
                AccessRole::Tab => "tab",
                AccessRole::TabList => "tablist",
                AccessRole::TabPanel => "tabpanel",
                AccessRole::Menu => "menu",
                AccessRole::MenuItem => "menuItem",
                AccessRole::Dialog => "dialog",
                AccessRole::Heading => "heading",
                AccessRole::Link => "link",
                AccessRole::List => "list",
                AccessRole::Tree => "tree",
                AccessRole::Table => "table",
                AccessRole::Slider => "slider",
                AccessRole::TextInput => "textInput",
                AccessRole::ProgressBar => "progressBar",
                AccessRole::Text => "text",
                AccessRole::Generic => "generic",
            };
            let parent = n
                .parent
                .and_then(|p| nodes[..id].iter().position(|x| x.id == p));
            json!({
                "id": id, "parent": parent, "role": role, "label": n.label,
                "rect": [n.rect.x, n.rect.y, n.rect.w, n.rect.h],
                "focused": n.focused, "disabled": n.disabled, "focusable": n.focusable,
            })
        })
        .collect()
}

fn read_events(input: &OsStr) -> Result<Vec<Value>, (u8, String)> {
    let err = |e| (1, format!("reading trace {input:?}: {e}"));
    let mut bytes = Vec::new();
    File::open(input)
        .map_err(err)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err((2, "replay trace exceeds 64 KiB".into()));
    }
    serde_json::from_slice(&bytes).map_err(|e| (2, format!("invalid replay trace: {e}")))
}

fn replay(events: &[Value], render: bool) -> Result<App<CounterApp>, (u8, String)> {
    if events.len() > MAX_EVENTS {
        return Err((2, format!("replay trace exceeds {MAX_EVENTS} events")));
    }
    let mut app = demo_app(render);
    for (i, input) in events.iter().enumerate() {
        let fi = event(input, VIEWPORT.w as u32, VIEWPORT.h as u32).ok_or_else(|| (
            2,
            format!("invalid replay event {}: expected one click [x,y] inside the 400×300 viewport one key (Tab, BackTab, Enter, Space, Escape), or one complete recorder frame", i + 1),
        ))?;
        app.frame(&fi);
    }
    if !events.is_empty() {
        app.frame(&FrameInput::default());
    }
    Ok(app)
}

fn report(app: &App<CounterApp>, events: usize) -> Value {
    json!({"scene": "counter", "width": app.viewport.w as u32, "height": app.viewport.h as u32, "events": events, "nodes": tree(app)})
}

pub(super) fn run(args: &[OsString]) -> Result<Value, (u8, String)> {
    let [input, image] = args else {
        return Err((2, "expected replay <trace.json> <new-image>".into()));
    };
    let events = read_events(input)?;
    let app = replay(&events, true)?;
    write_image(&app, Path::new(image), true)
        .map_err(|e| (1, format!("writing replay image {image:?}: {e}")))?;
    Ok(report(&app, events.len()))
}

pub(super) fn inspect_file(input: &OsStr) -> Result<Value, (u8, String)> {
    let events = read_events(input)?;
    Ok(report(&replay(&events, false)?, events.len()))
}

/// Inspect inline events from a request already bounded by MCP's byte limit.
pub(super) fn inspect_events(events: &Value) -> Result<Value, (u8, String)> {
    let events = events
        .as_array()
        .ok_or_else(|| (2, "expected replay events as a JSON array".into()))?;
    Ok(report(&replay(events, false)?, events.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_frames_replay_and_validate_bounds() {
        use irui_frontends::recorder::{RecordedStep, SessionRecorder};
        let mut recorder = SessionRecorder::new();
        for (key, repeat) in [
            (KeyAction::Tab, false),
            (KeyAction::Enter, true),
            (KeyAction::Enter, false),
        ] {
            recorder.record(RecordedStep::Frame {
                input: Box::new(FrameInput {
                    key: Some(key),
                    key_repeat: repeat,
                    ..Default::default()
                }),
            });
        }
        let events: Vec<Value> = serde_json::from_str(&recorder.to_trace_json()).unwrap();
        let recorded = replay(&events, false).unwrap();
        let reference = replay(&[json!({"key":"Tab"}), json!({"key":"Enter"})], false).unwrap();
        assert_eq!(report(&recorded, 0), report(&reference, 0));
        let mut invalid = events[0].clone();
        invalid["frame"]["mouse"] = json!([400, 10]);
        assert!(event(&invalid, 400, 300).is_none());
        invalid["frame"]["mouse"] = json!([10, 10]);
        invalid["frame"]["key"] = json!("unknown");
        assert!(event(&invalid, 400, 300).is_none());
    }

    #[test]
    fn trace_inspection_never_allocates_or_writes_pixels() {
        let evs = [json!({"key": "Tab"}), json!({"key": "Enter"})];
        let (insp, rend) = (replay(&evs, false).unwrap(), replay(&evs, true).unwrap());
        assert_eq!(
            (insp.renderer.fb.capacity(), insp.renderer.pixels_written),
            (0, 0)
        );
        assert!(
            !rend.renderer.fb.is_empty() && report(&insp, evs.len()) == report(&rend, evs.len())
        );
    }
}
