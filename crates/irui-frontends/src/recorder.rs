//! Session recorder and test codegen (`D20`, Maestro-style YAML flows).
//!
//! Records user or agent interactions as [`RecordedStep`]s and exports them
//! to:
//! - JSON steps (the built-in CLI replay supports a subset),
//! - Rust `TestHarness` test source code, or
//! - a concise YAML interaction flow.

use crate::ui::{AccessValue, FrameInput};
use irui_core::core::NodeId;
use std::fmt::Write as _;
mod frame;
#[cfg(feature = "automation")]
pub use frame::decode_frame;
use frame::{rust_frame, write_frame_json};

pub(crate) const MAX_FRAME_STRING_BYTES: usize = 1024 * 1024;

/// Replay an exact developer-tools recording against an already initialized app.
///
/// Uses the caller's model and viewport. The entire trace is validated before
/// applying any input. The caller owns timing and effect fixtures.
#[cfg(feature = "automation")]
pub fn replay_input_trace<P: crate::ui::Program>(
    app: &mut crate::ui::App<P>,
    json: &str,
) -> Result<usize, String> {
    const MAX_TRACE_BYTES: usize = 16 * 1024 * 1024;
    const MAX_FRAMES: usize = 4096;
    if json.len() > MAX_TRACE_BYTES {
        return Err("input trace exceeds 16 MiB".into());
    }
    let events: Vec<serde_json::Value> =
        serde_json::from_str(json).map_err(|error| format!("invalid input trace: {error}"))?;
    if events.len() > MAX_FRAMES {
        return Err("input trace exceeds 4096 frames".into());
    }
    let inputs = events
        .iter()
        .enumerate()
        .map(|(index, event)| {
            let frame = event
                .as_object()
                .filter(|event| event.len() == 1)
                .and_then(|event| event.get("frame"))
                .ok_or_else(|| format!("event {} is not an exact input frame", index + 1))?;
            decode_frame(frame).map_err(|error| format!("event {}: {error}", index + 1))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for input in &inputs {
        app.frame(input);
    }
    Ok(inputs.len())
}

/// One recorded user or automation step.
#[derive(Clone, Debug, PartialEq)]
pub enum RecordedStep {
    /// Exact effective application input, retaining simultaneous actions.
    Frame {
        /// One frame, including pointer state, modifiers, IME and shortcuts.
        input: Box<FrameInput>,
    },
    /// Primary click at logical coordinates, with optional target label comment.
    Click {
        /// Horizontal logical coordinate.
        x: f32,
        /// Vertical logical coordinate.
        y: f32,
        /// Optional accessible label for readability in generated code.
        label: Option<String>,
    },
    /// Click a native or accessible widget by its stable node ID.
    AccessClick {
        /// Target node.
        id: NodeId,
    },
    /// Change a native or accessible widget by its stable node ID.
    AccessValue {
        /// Target node.
        id: NodeId,
        /// Requested value.
        value: AccessValue,
    },
    /// Typed text input.
    Type {
        /// Text typed into the focused field.
        text: String,
    },
    /// Named key press (`"Tab"`, `"Enter"`, `"Escape"`, `"Up"`, `"Down"`, etc.).
    Key {
        /// Key name.
        key: String,
    },
    /// Wheel scroll delta.
    Scroll {
        /// Horizontal delta.
        dx: f32,
        /// Vertical delta.
        dy: f32,
    },
    /// Focus move to a labelled widget.
    Focus {
        /// Target widget label.
        label: String,
    },
    /// Pointer hover at logical coordinates.
    Hover {
        /// Horizontal logical coordinate.
        x: f32,
        /// Vertical logical coordinate.
        y: f32,
    },
    /// Clipboard paste payload.
    Paste {
        /// Pasted text.
        text: String,
    },
    /// Explicit wait between steps, in milliseconds.
    WaitMs {
        /// Delay duration in milliseconds.
        ms: u64,
    },
}

impl RecordedStep {
    /// Rebuild a native action for replay against the same application and node IDs.
    pub fn native_input(&self) -> Option<FrameInput> {
        let mut input = FrameInput::default();
        match self {
            Self::Frame { input } => return Some((**input).clone()),
            Self::AccessClick { id } => input.access_click = Some(*id),
            Self::AccessValue { id, value } => input.access_value = Some((*id, value.clone())),
            _ => return None,
        }
        Some(input)
    }

    fn write_native_json(&self, out: &mut String) {
        match self {
            Self::AccessClick { id } => {
                let _ = write!(out, r#"{{"access_click":"{id}"}}"#);
            }
            Self::AccessValue { id, value } => {
                let _ = write!(out, r#"{{"access_value":{{"id":"{id}","#);
                match value {
                    AccessValue::Text(text) => {
                        out.push_str(r#""text":""#);
                        write_json_escaped(out, text);
                        out.push('"');
                    }
                    AccessValue::Number(v) if v.is_finite() => {
                        let _ = write!(out, r#""number":{v}"#);
                    }
                    AccessValue::Number(_) => out.push_str(r#""number":null"#),
                    AccessValue::Expanded(v) => {
                        let _ = write!(out, r#""expanded":{v}"#);
                    }
                    AccessValue::Scroll { forward, page } => {
                        let _ = write!(out, r#""scroll":{{"forward":{forward},"page":{page}}}"#);
                    }
                }
                out.push_str("}}");
            }
            _ => {}
        }
    }
}

/// Accumulates [`RecordedStep`]s and exports replay traces and tests.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionRecorder {
    steps: Vec<RecordedStep>,
}

impl SessionRecorder {
    /// Create an empty recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a recorded step.
    pub fn record(&mut self, step: RecordedStep) {
        self.steps.push(step);
    }

    /// All recorded steps in chronological order.
    pub fn steps(&self) -> &[RecordedStep] {
        &self.steps
    }

    /// Number of recorded steps.
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// True when no steps have been recorded.
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Discard all recorded steps.
    pub fn clear(&mut self) {
        self.steps.clear();
    }

    /// Export as a JSON array. The built-in CLI replay accepts only a subset of steps.
    pub fn to_trace_json(&self) -> String {
        let mut out = String::from("[");
        for (i, step) in self.steps.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            match step {
                RecordedStep::Frame { input } => write_frame_json(&mut out, input),
                RecordedStep::AccessClick { .. } | RecordedStep::AccessValue { .. } => {
                    step.write_native_json(&mut out);
                }
                RecordedStep::Click { x, y, .. } => {
                    let (x, y) = (fin(*x), fin(*y));
                    let _ = write!(out, r#"{{"click":[{x},{y}]}}"#);
                }
                RecordedStep::Type { text } => {
                    out.push_str(r#"{"type":""#);
                    write_json_escaped(&mut out, text);
                    out.push_str(r#""}"#);
                }
                RecordedStep::Key { key } => {
                    out.push_str(r#"{"key":""#);
                    write_json_escaped(&mut out, key);
                    out.push_str(r#""}"#);
                }
                RecordedStep::Scroll { dx, dy } => {
                    let (dx, dy) = (fin(*dx), fin(*dy));
                    let _ = write!(out, r#"{{"scroll":[{dx},{dy}]}}"#);
                }
                RecordedStep::Focus { label } => {
                    out.push_str(r#"{"focus":""#);
                    write_json_escaped(&mut out, label);
                    out.push_str(r#""}"#);
                }
                RecordedStep::Hover { x, y } => {
                    let (x, y) = (fin(*x), fin(*y));
                    let _ = write!(out, r#"{{"hover":[{x},{y}]}}"#);
                }
                RecordedStep::Paste { text } => {
                    out.push_str(r#"{"paste":""#);
                    write_json_escaped(&mut out, text);
                    out.push_str(r#""}"#);
                }
                RecordedStep::WaitMs { ms } => {
                    let _ = write!(out, r#"{{"wait_ms":{ms}}}"#);
                }
            }
        }
        out.push(']');
        out
    }

    /// Export as a Rust `#[test]` skeleton driving `TestHarness`.
    pub fn to_rust_test(&self, fn_name: &str) -> String {
        let sanitized: String = fn_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let name = if sanitized.is_empty() {
            String::from("recorded_flow")
        } else if sanitized.as_bytes()[0].is_ascii_digit() {
            format!("flow_{sanitized}")
        } else {
            sanitized
        };
        let mut out = String::new();
        let _ = writeln!(out, "#[test]");
        let _ = writeln!(out, "fn {name}() {{");
        let _ = writeln!(out, "    // Replace with your app's TestHarness setup.");
        let mut pointer = (0.0, 0.0);
        for step in &self.steps {
            match step {
                RecordedStep::Frame { input } => {
                    if let Some(mouse) = input.mouse {
                        pointer = (fin(mouse.x), fin(mouse.y));
                    }
                    let _ = writeln!(out, "    harness.frame(&{});", rust_frame(input));
                }
                RecordedStep::AccessClick { id } => {
                    let _ = writeln!(out, "    harness.frame(&irui::FrameInput {{ access_click: Some({id}), ..Default::default() }});");
                }
                RecordedStep::AccessValue { id, value } => {
                    let value = match value {
                        AccessValue::Text(text) => format!("Text({text:?}.into())"),
                        AccessValue::Number(v) if !v.is_finite() => continue,
                        _ => format!("{value:?}"),
                    };
                    let _ = writeln!(out, "    harness.frame(&irui::FrameInput {{ access_value: Some(({id}, irui::ui::AccessValue::{value})), ..Default::default() }});");
                }
                RecordedStep::Click { x, y, label } => {
                    let (x, y) = (fin(*x), fin(*y));
                    if let Some(l) = label {
                        let _ = writeln!(out, "    // click {l:?}");
                    }
                    pointer = (x, y);
                    let _ = writeln!(out, "    harness.click_at(irui::Point::new({x:?}, {y:?}));");
                }
                RecordedStep::Type { text } => {
                    let _ = writeln!(out, "    harness.type_text({text:?});");
                }
                RecordedStep::Key { key } => match key.as_str() {
                    "Backspace" => {
                        let _ = writeln!(out, "    harness.backspace();");
                    }
                    "Left" | "Right" | "Home" | "End" | "Delete" | "Tab" | "BackTab" | "Enter"
                    | "Space" | "PageUp" | "PageDown" | "Up" | "Down" | "Escape" => {
                        let _ = writeln!(out, "    harness.press(irui::KeyAction::{key});");
                    }
                    _ => {
                        let _ = writeln!(out, "    // unsupported key: {key:?}");
                    }
                },
                RecordedStep::Scroll { dx, dy } => {
                    let (dx, dy) = (fin(*dx), fin(*dy));
                    let (x, y) = pointer;
                    let _ = writeln!(
                        out,
                        "    harness.scroll(irui::Point::new({x:?}, {y:?}), {dx:?}, {dy:?});"
                    );
                }
                RecordedStep::Focus { label } => {
                    let _ = writeln!(out, "    harness.focus_label({label:?});");
                }
                RecordedStep::Hover { x, y } => {
                    let (x, y) = (fin(*x), fin(*y));
                    pointer = (x, y);
                    let _ = writeln!(out, "    harness.hover(irui::Point::new({x:?}, {y:?}));");
                }
                RecordedStep::Paste { text } => {
                    let _ = writeln!(out, "    harness.paste({text:?});");
                }
                RecordedStep::WaitMs { ms } => {
                    let _ = writeln!(out, "    // wait {ms} ms");
                }
            }
        }
        out.push('}');
        out
    }

    /// Export as a concise Maestro-style YAML interaction flow.
    pub fn to_yaml_flow(&self) -> String {
        let mut out = String::from("steps:\n");
        for step in &self.steps {
            match step {
                RecordedStep::Frame { input } => {
                    let mut json = String::new();
                    write_frame_json(&mut json, input);
                    let _ = writeln!(out, "  - input_frame: '{}'", json.replace('\'', "''"));
                }
                RecordedStep::AccessClick { .. } | RecordedStep::AccessValue { .. } => {
                    out.push_str("  - ");
                    step.write_native_json(&mut out);
                    out.push('\n');
                }
                RecordedStep::Click { x, y, label } => {
                    if let Some(l) = label {
                        let _ = writeln!(out, "  - click: {l:?} # ({x}, {y})");
                    } else {
                        let _ = writeln!(out, "  - click: [{x}, {y}]");
                    }
                }
                RecordedStep::Type { text } => {
                    let _ = writeln!(out, "  - type: {text:?}");
                }
                RecordedStep::Key { key } => {
                    let _ = writeln!(out, "  - key: {key:?}");
                }
                RecordedStep::Scroll { dx, dy } => {
                    let _ = writeln!(out, "  - scroll: [{dx}, {dy}]");
                }
                RecordedStep::Focus { label } => {
                    let _ = writeln!(out, "  - focus: {label:?}");
                }
                RecordedStep::Hover { x, y } => {
                    let _ = writeln!(out, "  - hover: [{x}, {y}]");
                }
                RecordedStep::Paste { text } => {
                    let _ = writeln!(out, "  - paste: {text:?}");
                }
                RecordedStep::WaitMs { ms } => {
                    let _ = writeln!(out, "  - wait_ms: {ms}");
                }
            }
        }
        out
    }
}

#[inline]
fn fin(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn write_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Keep JSON safe inside YAML scalars as well, including line separators.
            c @ ('\u{0}'..='\u{1f}'
            | '\u{7f}'..='\u{9f}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{fffe}'
            | '\u{ffff}') => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_scroll_uses_the_latest_click_position() {
        let mut rec = SessionRecorder::new();
        rec.record(RecordedStep::Hover { x: 10.0, y: 10.0 });
        rec.record(RecordedStep::Click {
            x: 100.0,
            y: 100.0,
            label: None,
        });
        rec.record(RecordedStep::Scroll { dx: 0.0, dy: 20.0 });
        rec.record(RecordedStep::Key {
            key: "Backspace".into(),
        });
        let rust = rec.to_rust_test("flow");
        assert!(rust.contains("harness.scroll(irui::Point::new(100.0, 100.0), 0.0, 20.0);"));
        assert!(rust.contains("harness.backspace();"));
    }

    #[test]
    fn rust_scroll_uses_the_latest_exact_frame_position() {
        let mut rec = SessionRecorder::new();
        rec.record(RecordedStep::Frame {
            input: Box::new(FrameInput {
                mouse: Some(irui_core::core::Point::new(40.0, 50.0)),
                ..Default::default()
            }),
        });
        rec.record(RecordedStep::Frame {
            input: Box::default(),
        });
        rec.record(RecordedStep::Scroll { dx: 0.0, dy: 12.0 });
        assert!(rec
            .to_rust_test("flow")
            .contains("harness.scroll(irui::Point::new(40.0, 50.0), 0.0, 12.0);"));
    }

    #[test]
    fn yaml_exact_frame_escapes_controls_and_quotes() {
        let mut rec = SessionRecorder::new();
        rec.record(RecordedStep::Frame {
            input: Box::new(FrameInput {
                paste: Some("a'b\u{7f}\u{9f}\u{2028}\u{ffff}".into()),
                ..Default::default()
            }),
        });
        assert!(rec
            .to_yaml_flow()
            .contains(r#""paste":"a''b\u007f\u009f\u2028\uffff""#));
    }

    #[test]
    fn yaml_native_text_escapes_next_line() {
        let mut rec = SessionRecorder::new();
        rec.record(RecordedStep::AccessValue {
            id: 12,
            value: AccessValue::Text("a\u{85}b".into()),
        });
        assert_eq!(
            rec.to_yaml_flow(),
            concat!(
                "steps:\n  - ",
                r#"{"access_value":{"id":"12","text":"a\u0085b"}}"#,
                "\n"
            )
        );
    }

    #[test]
    fn recorder_exports_trace_json_rust_test_and_yaml() {
        let mut rec = SessionRecorder::new();
        assert!(rec.is_empty());

        rec.record(RecordedStep::Key { key: "Tab".into() });
        rec.record(RecordedStep::Type {
            text: "a\"b\\c\n".into(),
        });
        rec.record(RecordedStep::Click {
            x: 12.5,
            y: 24.0,
            label: Some("Save".into()),
        });
        rec.record(RecordedStep::WaitMs { ms: 250 });
        assert_eq!(rec.len(), 4);

        let json = rec.to_trace_json();
        assert_eq!(
            json,
            r#"[{"key":"Tab"},{"type":"a\"b\\c\n"},{"click":[12.5,24]},{"wait_ms":250}]"#
        );

        let rust = rec.to_rust_test("save-flow");
        assert!(rust.contains("fn save_flow()"));
        assert!(rust.contains("// click \"Save\""));
        assert!(rust.contains("harness.click_at(irui::Point::new(12.5, 24.0));"));
        assert!(rust.contains("harness.press(irui::KeyAction::Tab);"));

        let yaml = rec.to_yaml_flow();
        assert!(yaml.starts_with("steps:\n"));
        assert!(yaml.contains("- click: \"Save\""));
        assert!(yaml.contains("- wait_ms: 250"));

        rec.clear();
        assert!(rec.is_empty());
        assert_eq!(rec.to_trace_json(), "[]");

        rec.record(RecordedStep::Click {
            x: f32::NAN,
            y: f32::INFINITY,
            label: None,
        });
        assert_eq!(rec.to_trace_json(), r#"[{"click":[0,0]}]"#);
        assert!(rec.to_rust_test("123flow").contains("fn flow_123flow()"));
    }
}
