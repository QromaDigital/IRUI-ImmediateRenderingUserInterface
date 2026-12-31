//! Session recorder and test codegen (`D20`, Maestro-style YAML flows).
//!
//! Records user or agent interactions as [`RecordedStep`]s and exports them
//! to:
//! - replay JSON (`[{"key":"Tab"},...]`) compatible with `irui inspect --trace`,
//! - Rust `TestHarness` test source code, or
//! - a concise YAML interaction flow.

use std::fmt::Write as _;

/// One recorded user or automation step.
#[derive(Clone, Debug, PartialEq)]
pub enum RecordedStep {
    /// Primary click at logical coordinates, with optional target label comment.
    Click {
        /// Horizontal logical coordinate.
        x: f32,
        /// Vertical logical coordinate.
        y: f32,
        /// Optional accessible label for readability in generated code.
        label: Option<String>,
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

    /// Export as a JSON array compatible with `irui inspect --trace`.
    pub fn to_trace_json(&self) -> String {
        let mut out = String::from("[");
        for (i, step) in self.steps.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            match step {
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
        for step in &self.steps {
            match step {
                RecordedStep::Click { x, y, label } => {
                    let (x, y) = (fin(*x), fin(*y));
                    if let Some(l) = label {
                        let _ = writeln!(out, "    // click {l:?}");
                    }
                    let _ = writeln!(out, "    harness.click({x:?}, {y:?});");
                }
                RecordedStep::Type { text } => {
                    let _ = writeln!(out, "    harness.type_text({text:?});");
                }
                RecordedStep::Key { key } => {
                    let _ = writeln!(out, "    harness.press_key({key:?});");
                }
                RecordedStep::Scroll { dx, dy } => {
                    let (dx, dy) = (fin(*dx), fin(*dy));
                    let _ = writeln!(out, "    harness.scroll({dx:?}, {dy:?});");
                }
                RecordedStep::Focus { label } => {
                    let _ = writeln!(out, "    harness.focus_label({label:?});");
                }
                RecordedStep::Hover { x, y } => {
                    let (x, y) = (fin(*x), fin(*y));
                    let _ = writeln!(out, "    harness.hover({x:?}, {y:?});");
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
            c if (c as u32) < 0x20 => {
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
        assert!(rust.contains("harness.click(12.5, 24.0);"));
        assert!(rust.contains("harness.press_key(\"Tab\");"));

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
