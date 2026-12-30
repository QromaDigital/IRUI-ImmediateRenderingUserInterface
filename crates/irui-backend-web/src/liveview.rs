//! LiveView consumer side (trigger-based slice): a session that
//! decodes wire patches, applies them to its node map, and projects
//! the arena tree to HTML — the remote-UI loop `diff → encode →
//! apply → DOM`. Transport (WebSocket, real DOM APIs) belongs to the
//! embedding app; this module is the transport-agnostic projection a
//! browser shell or test double drives.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{self, Write as _};
use irui_core::core::{KeyAction, Point, Style};
use irui_core::tree::{Kind, NodeSnapshot};

use crate::{apply, DecodeError, Patch};

/// Sequence/decode failures from applying a patch to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveViewError {
    /// The patch bytes could not be decoded.
    Decode(DecodeError),
    /// Sequenced patch arrived out of order (gap or replay); state
    /// was left untouched.
    SequenceMismatch {
        /// Sequence number the session expected next.
        expected: u64,
        /// Sequence number the patch carried.
        got: u64,
    },
}

impl fmt::Display for LiveViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(e) => write!(f, "decode failed: {e}"),
            Self::SequenceMismatch { expected, got } => {
                write!(f, "patch sequence mismatch: expected {expected}, got {got}")
            }
        }
    }
}

impl From<DecodeError> for LiveViewError {
    fn from(e: DecodeError) -> Self {
        Self::Decode(e)
    }
}

/// Stateful LiveView session: owns the consumer-side node map and the
/// next expected patch sequence number.
#[derive(Debug, Default)]
pub struct LiveView {
    state: BTreeMap<u64, NodeSnapshot>,
    expected_seq: Option<u64>,
}

impl LiveView {
    /// An empty session.
    pub fn new() -> Self {
        Self::default()
    }
    /// The next sequence number this session will accept, once a
    /// sequenced patch has established the baseline.
    pub fn expected_sequence(&self) -> Option<u64> {
        self.expected_seq
    }
    /// Decode one wire patch and apply it; returns the change count
    /// (removes + upserts). Decode and sequence failures leave the
    /// state untouched.
    pub fn apply_wire(&mut self, bytes: &[u8]) -> Result<usize, LiveViewError> {
        self.apply_patch(&Patch::decode(bytes)?)
    }
    /// Apply a decoded patch. Sequenced patches must arrive in order
    /// (first one sets the baseline); unsequenced (v1) patches always
    /// apply and do not affect sequencing. A patch whose nodes would form
    /// a parent cycle, or a tree deeper than 256, is refused.
    pub fn apply_patch(&mut self, patch: &Patch) -> Result<usize, LiveViewError> {
        if let (Some(seq), Some(expected)) = (patch.seq, self.expected_seq) {
            if seq != expected {
                return Err(LiveViewError::SequenceMismatch { expected, got: seq });
            }
        }
        let touched = patch
            .removes
            .iter()
            .copied()
            .chain(patch.upserts.iter().map(|n| n.id));
        let undo: Vec<_> = touched
            .map(|id| (id, self.state.get(&id).cloned()))
            .collect();
        let parent_changed = patch
            .upserts
            .iter()
            .any(|node| self.state.get(&node.id).map(|old| old.parent) != Some(node.parent));
        apply(&mut self.state, patch);
        if parent_changed && !valid_depths(&self.state) {
            for (id, node) in undo.into_iter().rev() {
                match node {
                    Some(node) => self.state.insert(id, node),
                    None => self.state.remove(&id),
                };
            }
            return Err(
                DecodeError::InvalidData("patch makes a cycle or a tree deeper than 256").into(),
            );
        }
        if let Some(seq) = patch.seq {
            self.expected_seq = Some(seq.wrapping_add(1));
        }
        Ok(patch.removes.len() + patch.upserts.len())
    }
    /// Current nodes, by ID.
    pub fn state(&self) -> &BTreeMap<u64, NodeSnapshot> {
        &self.state
    }
    /// Project the current tree to an HTML string.
    pub fn html(&self) -> String {
        project(&self.state)
    }
}

/// Deepest tree [`project`] renders.
const MAX_DEPTH: usize = 256;

/// Check every resulting depth because changing a parent also moves its
/// unchanged descendants. Cache visited depths to avoid rewalking ancestors.
fn valid_depths(state: &BTreeMap<u64, NodeSnapshot>) -> bool {
    let mut depths = BTreeMap::new();
    let mut path = Vec::new();
    for &id in state.keys() {
        let mut node_id = id;
        let mut depth = loop {
            if let Some(&known) = depths.get(&node_id) {
                break known + 1;
            }
            path.push(node_id);
            if path.len() > MAX_DEPTH + 1 {
                return false;
            }
            match state[&node_id].parent {
                Some(parent) if state.contains_key(&parent) => node_id = parent,
                _ => break 0,
            }
        };
        for node_id in path.drain(..).rev() {
            if depth > MAX_DEPTH {
                return false;
            }
            depths.insert(node_id, depth);
            depth += 1;
        }
    }
    true
}

fn tag_for(kind: Kind) -> &'static str {
    match kind {
        Kind::Container | Kind::Custom => "div",
        Kind::Label => "span",
        Kind::Button => "button",
        Kind::TextInput | Kind::Checkbox | Kind::Slider => "input",
        Kind::Progress => "progress",
        Kind::Image => "img",
    }
}

fn write_escaped(out: &mut String, text: &str) {
    let bytes = text.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        if start < i {
            out.push_str(&text[start..i]);
        }
        out.push_str(esc);
        start = i + 1;
    }
    if start < text.len() {
        out.push_str(&text[start..]);
    }
}

fn write_attrs(s: &mut String, node: &NodeSnapshot, origin: Point) {
    let r = &node.rect;
    let _ = write!(
        s,
        " data-irui-id=\"{}\" style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px",
        node.id,
        r.x - origin.x,
        r.y - origin.y,
        r.w,
        r.h
    );
    if let Some(bg) = node.style.bg {
        let _ = write!(s, ";background:#{:02x}{:02x}{:02x}", bg.r, bg.g, bg.b);
    }
    if node.style.fg != Style::default().fg {
        let fg = node.style.fg;
        let _ = write!(s, ";color:#{:02x}{:02x}{:02x}", fg.r, fg.g, fg.b);
    }
    s.push('"');
    let pct = (node.value.clamp(0.0, 1.0) * 100.0) as i32;
    match node.kind {
        Kind::TextInput => {
            s.push_str(" type=\"text\" value=\"");
            write_escaped(s, &node.text);
            s.push('"');
        }
        Kind::Checkbox => {
            s.push_str(" type=\"checkbox\"");
            if node.checked {
                s.push_str(" checked");
            }
        }
        Kind::Slider => {
            let _ = write!(s, " type=\"range\" min=\"0\" max=\"100\" value=\"{pct}\"");
        }
        Kind::Progress => {
            let _ = write!(s, " max=\"100\" value=\"{pct}\"");
        }
        Kind::Image => {
            s.push_str(" src=\"");
            write_escaped(s, &node.text);
            s.push('"');
        }
        _ => {}
    }
}

/// Project a node map to HTML: siblings ordered by `sibling_index`,
/// orphans (parent missing from the map) render as roots. Nested offsets
/// are relative to each parent's arena origin. The decimal `data-irui-id`
/// attribute carries the node's full 64-bit ID for client events.
pub fn project(state: &BTreeMap<u64, NodeSnapshot>) -> String {
    let mut children: BTreeMap<Option<u64>, Vec<&NodeSnapshot>> = BTreeMap::new();
    for node in state.values() {
        children
            .entry(node.parent.filter(|id| state.contains_key(id)))
            .or_default()
            .push(node);
    }
    for kids in children.values_mut() {
        kids.sort_by_key(|n| n.sibling_index);
    }
    let mut html = String::new();
    if let Some(roots) = children.get(&None) {
        for root in roots {
            render_node(root, &children, Point::new(0.0, 0.0), 0, &mut html);
        }
    }
    html
}

fn render_node(
    node: &NodeSnapshot,
    children: &BTreeMap<Option<u64>, Vec<&NodeSnapshot>>,
    origin: Point,
    depth: usize,
    html: &mut String,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let tag = tag_for(node.kind);
    html.push('<');
    html.push_str(tag);
    write_attrs(html, node, origin);
    html.push('>');
    if matches!(tag, "input" | "img") {
        return;
    }
    write_escaped(html, &node.text);
    if let Some(kids) = children.get(&Some(node.id)) {
        let origin = Point::new(node.rect.x, node.rect.y);
        for kid in kids {
            render_node(kid, children, origin, depth + 1, html);
        }
    }
    let _ = write!(html, "</{tag}>");
}

/// Discrete keys a client can send (mirrors core `KeyAction` plus
/// Backspace, which core carries as a separate frame flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientKey {
    /// Cursor left.
    Left,
    /// Cursor right.
    Right,
    /// Cursor to line start.
    Home,
    /// Cursor to line end.
    End,
    /// Delete after the cursor.
    Delete,
    /// Delete before the cursor.
    Backspace,
    /// Enter or Return.
    Enter,
    /// Focus the next control.
    Tab,
    /// Focus the previous control.
    BackTab,
    /// Space bar.
    Space,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Arrow up.
    Up,
    /// Arrow down.
    Down,
    /// Escape.
    Escape,
}

const KEYS: [ClientKey; 15] = [
    ClientKey::Left,
    ClientKey::Right,
    ClientKey::Home,
    ClientKey::End,
    ClientKey::Delete,
    ClientKey::Backspace,
    ClientKey::Enter,
    ClientKey::Tab,
    ClientKey::BackTab,
    ClientKey::Space,
    ClientKey::PageUp,
    ClientKey::PageDown,
    ClientKey::Up,
    ClientKey::Down,
    ClientKey::Escape,
];

impl From<KeyAction> for ClientKey {
    fn from(key: KeyAction) -> Self {
        match key {
            KeyAction::Left => Self::Left,
            KeyAction::Right => Self::Right,
            KeyAction::Home => Self::Home,
            KeyAction::End => Self::End,
            KeyAction::Delete => Self::Delete,
            KeyAction::Tab => Self::Tab,
            KeyAction::BackTab => Self::BackTab,
            KeyAction::Enter => Self::Enter,
            KeyAction::Space => Self::Space,
            KeyAction::PageUp => Self::PageUp,
            KeyAction::PageDown => Self::PageDown,
            KeyAction::Up => Self::Up,
            KeyAction::Down => Self::Down,
            KeyAction::Escape => Self::Escape,
        }
    }
}

/// One client → server LiveView event, addressed by node id where
/// applicable. Text inputs carry the full field value (matching the
/// bound-value model of the native hosts), not per-keystroke deltas.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    /// A button was pressed.
    Click {
        /// The button's node ID.
        id: u64,
    },
    /// A text input now holds `value`.
    Input {
        /// The text input's node ID.
        id: u64,
        /// The field's full new text.
        value: String,
    },
    /// A checkbox was set to `checked`.
    Toggle {
        /// The checkbox's node ID.
        id: u64,
        /// The new state.
        checked: bool,
    },
    /// A slider moved to `value` (0..=1).
    Slider {
        /// The slider's node ID.
        id: u64,
        /// The new position, 0..=1.
        value: f64,
    },
    /// A key was pressed, with the focused node if there is one.
    Key {
        /// The focused node, if any.
        node: Option<u64>,
        /// The key.
        key: ClientKey,
    },
}

impl ClientEvent {
    /// The addressed node id, if any.
    pub fn node_id(&self) -> Option<u64> {
        match self {
            Self::Click { id }
            | Self::Input { id, .. }
            | Self::Toggle { id, .. }
            | Self::Slider { id, .. } => Some(*id),
            Self::Key { node, .. } => *node,
        }
    }
}

const EVENT_MAGIC: &[u8; 4] = b"IRUE";
/// Version byte written by [`encode_events`].
pub const EVENT_WIRE_VERSION: u8 = 1;

/// Encode client events: magic `IRUE` | version u8 | count uvarint |
/// per event: tag u8 + payload (id u64 LE | text uvarint+bytes | bool
/// u8 | value f64 LE | key: node tag u8 + id u64? + key code u8).
pub fn encode_events(events: &[ClientEvent]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(EVENT_MAGIC);
    out.push(EVENT_WIRE_VERSION);
    crate::put_uvarint(&mut out, events.len() as u64);
    for event in events {
        match event {
            ClientEvent::Click { id } => {
                out.push(0);
                out.extend_from_slice(&id.to_le_bytes());
            }
            ClientEvent::Input { id, value } => {
                out.push(1);
                out.extend_from_slice(&id.to_le_bytes());
                crate::put_str(&mut out, value);
            }
            ClientEvent::Toggle { id, checked } => {
                out.push(2);
                out.extend_from_slice(&id.to_le_bytes());
                out.push(u8::from(*checked));
            }
            ClientEvent::Slider { id, value } => {
                out.push(3);
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&value.to_le_bytes());
            }
            ClientEvent::Key { node, key } => {
                out.push(4);
                crate::put_opt(&mut out, *node, |o, id| {
                    o.extend_from_slice(&id.to_le_bytes());
                });
                out.push(crate::tag_of(&KEYS, *key));
            }
        }
    }
    out
}

/// Decode client events; unknown tags/codes and trailing bytes are
/// errors, never guesses.
pub fn decode_events(bytes: &[u8]) -> Result<Vec<ClientEvent>, DecodeError> {
    let mut c = crate::Cursor { bytes, pos: 0 };
    c.header(EVENT_MAGIC, &[EVENT_WIRE_VERSION])?;
    let events = c.list(|c| match c.byte()? {
        0 => Ok(ClientEvent::Click { id: c.u64()? }),
        1 => Ok(ClientEvent::Input {
            id: c.u64()?,
            value: c.string()?,
        }),
        2 => Ok(ClientEvent::Toggle {
            id: c.u64()?,
            checked: c.bool("bad checked tag")?,
        }),
        3 => Ok(ClientEvent::Slider {
            id: c.u64()?,
            value: f64::from_bits(c.u64()?),
        }),
        4 => Ok(ClientEvent::Key {
            node: c.opt("bad node tag", crate::Cursor::u64)?,
            key: c.tag(&KEYS, "unknown key code")?,
        }),
        _ => Err(DecodeError::InvalidData("unknown event tag")),
    })?;
    c.eof()?;
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::snap;
    use crate::{diff, to_state};
    use alloc::vec;

    #[test]
    fn wire_projection_escaping_and_layout() {
        let old = vec![
            snap(1, None, Kind::Container, "", (0.0, 0.0, 300.0, 100.0)),
            snap(2, Some(1), Kind::Button, "old", (8.0, 8.0, 60.0, 24.0)),
        ];
        let mut view = LiveView::new();
        view.apply_patch(&diff(&[], &old, (300.0, 100.0))).unwrap();
        assert!(view.html().contains(">old</button>"));
        let mut new = old.clone();
        new[1].text = "new".into();
        new.push(snap(
            3,
            Some(1),
            Kind::Label,
            "added",
            (8.0, 40.0, 60.0, 16.0),
        ));
        assert_eq!(
            view.apply_wire(&diff(&old, &new, (300.0, 100.0)).encode())
                .unwrap(),
            2
        );
        let html = view.html();
        assert!(
            html.contains(">new</button>")
                && html.contains(">added</span>")
                && !html.contains("old")
        );

        let xss = snap(
            1,
            None,
            Kind::TextInput,
            "\"><script>alert(1)</script>",
            (0.0, 0.0, 100.0, 20.0),
        );
        let h = project(&to_state(&[xss]));
        assert!(!h.contains("<script>") && h.contains("&lt;script&gt;") && h.contains("&quot;"));

        let mut cb = snap(2, Some(1), Kind::Checkbox, "", (0.0, 0.0, 20.0, 20.0));
        (cb.checked, cb.sibling_index) = (true, 1);
        let mut sl = snap(3, Some(1), Kind::Slider, "", (0.0, 30.0, 100.0, 20.0));
        sl.value = 0.42;
        let h = project(&to_state(&[
            snap(1, None, Kind::Container, "", (0.0, 0.0, 300.0, 100.0)),
            cb,
            sl,
        ]));
        assert!(h.find("type=\"range\"").unwrap() < h.find("checked").unwrap());
        assert!(h.contains("value=\"42\"") && h.contains("left:0px"));

        let nested = project(&to_state(&[
            snap(1, None, Kind::Container, "", (20.0, 35.0, 200.0, 120.0)),
            snap(2, Some(1), Kind::Container, "", (30.0, 47.0, 100.0, 60.0)),
            snap(3, Some(2), Kind::Label, "label", (35.0, 51.0, 75.0, 20.0)),
            snap(4, Some(5), Kind::Label, "orphan", (11.0, 23.0, 75.0, 20.0)),
            snap(
                u64::MAX,
                None,
                Kind::Button,
                "click",
                (0.0, 0.0, 10.0, 10.0),
            ),
        ]));
        for pat in [
            "left:20px;top:35px",
            "left:10px;top:12px",
            "left:5px;top:4px",
            "left:11px;top:23px",
            "data-irui-id=\"18446744073709551615\"",
        ] {
            assert!(nested.contains(pat), "{nested}");
        }
    }

    #[test]
    fn sequence_enforcement_and_garbage_rejection() {
        let mut view = LiveView::new();
        let seed = vec![snap(1, None, Kind::Label, "s0", (0.0, 0.0, 10.0, 10.0))];
        let frame = |text: &str, seq: u64| {
            let mut next = seed.clone();
            next[0].text = text.into();
            diff(&seed, &next, (100.0, 100.0)).with_seq(seq)
        };
        view.apply_patch(&frame("s5", 5)).unwrap();
        assert_eq!(view.expected_sequence(), Some(6));
        let before = view.html();
        assert_eq!(
            view.apply_patch(&frame("s7", 7)),
            Err(LiveViewError::SequenceMismatch {
                expected: 6,
                got: 7
            })
        );
        assert_eq!(view.html(), before);
        view.apply_patch(&frame("s6", 6)).unwrap();
        assert_eq!(
            view.apply_patch(&frame("s6", 6)),
            Err(LiveViewError::SequenceMismatch {
                expected: 7,
                got: 6
            })
        );
        let wire = frame("s7", 7).encode();
        view.apply_wire(&wire).unwrap();
        assert!(view.apply_wire(&wire).is_err());
        let snap_html = view.html();
        assert!(view.apply_wire(b"garbage").is_err());
        assert_eq!(view.html(), snap_html);
    }

    #[test]
    fn invalid_patch_text_preserves_live_view_and_sequence() {
        let mut view = LiveView::new();
        let old = vec![snap(1, None, Kind::Label, "before", (0.0, 0.0, 10.0, 10.0))];
        view.apply_wire(&diff(&[], &old, (100.0, 100.0)).with_seq(5).encode())
            .unwrap();

        let text = "café 世界 🙂";
        let mut next = old.clone();
        next[0].text = text.into();
        let wire = diff(&old, &next, (100.0, 100.0)).with_seq(6).encode();
        let mut invalid = wire.clone();
        let offset = invalid
            .windows(text.len())
            .position(|bytes| bytes == text.as_bytes())
            .unwrap();
        invalid[offset + text.len() - 1] = 0xff;
        assert!(matches!(
            view.apply_wire(&invalid),
            Err(LiveViewError::Decode(DecodeError::InvalidUtf8))
        ));
        assert_eq!(view.state(), &to_state(&old));
        assert_eq!(view.expected_sequence(), Some(6));

        assert_eq!(view.apply_wire(&wire).unwrap(), 1);
        assert_eq!(view.state(), &to_state(&next));
        assert_eq!(view.expected_sequence(), Some(7));
    }

    #[test]
    fn a_patch_that_forms_a_cycle_is_refused_and_undone() {
        let node = |id, parent| snap(id, parent, Kind::Container, "", (0.0, 0.0, 1.0, 1.0));
        let patch = |upserts| Patch {
            seq: Some(1),
            viewport: None,
            damage: vec![],
            removes: vec![],
            upserts,
        };
        let mut view = LiveView::new();
        view.apply_patch(&patch(vec![node(1, None), node(2, Some(1))]))
            .unwrap();
        let mut cycle = patch(vec![node(1, Some(2))]);
        cycle.seq = Some(2);
        assert!(view.apply_patch(&cycle).is_err());
        assert_eq!(view.state()[&1].parent, None);
        assert_eq!(view.expected_sequence(), Some(2));
    }

    #[test]
    fn adding_a_parent_checks_the_depth_of_unchanged_descendants() {
        let node = |id, parent| snap(id, parent, Kind::Container, "", (0.0, 0.0, 1.0, 1.0));
        let patch = |seq, upserts| Patch {
            seq: Some(seq),
            viewport: None,
            damage: vec![],
            removes: vec![],
            upserts,
        };
        let mut view = LiveView::new();
        let nodes = (1..=MAX_DEPTH as u64 + 1)
            .map(|id| node(id, (id > 1).then_some(id - 1)))
            .collect();
        view.apply_patch(&patch(1, nodes)).unwrap();

        let parent = MAX_DEPTH as u64 + 2;
        assert!(view
            .apply_patch(&patch(2, vec![node(parent, None), node(1, Some(parent))]))
            .is_err());
        assert_eq!(view.state()[&1].parent, None);
        assert!(!view.state().contains_key(&parent));
        assert_eq!(view.expected_sequence(), Some(2));
    }

    #[test]
    fn invalid_client_event_text_is_rejected() {
        let mut wire = encode_events(&[ClientEvent::Input {
            id: 8,
            value: "🙂".into(),
        }]);
        *wire.last_mut().unwrap() = 0xff;
        assert!(matches!(
            decode_events(&wire),
            Err(DecodeError::InvalidUtf8)
        ));
    }

    #[test]
    fn client_events_round_trip_and_rejection() {
        assert_eq!(
            (
                ClientKey::from(KeyAction::PageUp),
                ClientKey::from(KeyAction::PageDown)
            ),
            (ClientKey::PageUp, ClientKey::PageDown)
        );
        let events = vec![
            ClientEvent::Click { id: 7 },
            ClientEvent::Input {
                id: 8,
                value: "héllo 🌍".into(),
            },
            ClientEvent::Toggle {
                id: 9,
                checked: true,
            },
            ClientEvent::Slider {
                id: 10,
                value: 0.42,
            },
            ClientEvent::Key {
                node: Some(8),
                key: ClientKey::Left,
            },
            ClientEvent::Key {
                node: None,
                key: ClientKey::Backspace,
            },
            ClientEvent::Key {
                node: Some(8),
                key: ClientKey::PageUp,
            },
            ClientEvent::Key {
                node: Some(8),
                key: ClientKey::PageDown,
            },
        ];
        assert_eq!(decode_events(&encode_events(&events)).unwrap(), events);
        assert_eq!((events[0].node_id(), events[5].node_id()), (Some(7), None));
        assert_eq!(decode_events(&encode_events(&[])).unwrap(), Vec::new());

        assert!(decode_events(b"nope").is_err());
        assert!(decode_events(b"IRUE\x02\x00").is_err());
        let mut wire = encode_events(&[ClientEvent::Click { id: 1 }]);
        wire.truncate(wire.len() - 2);
        assert!(decode_events(&wire).is_err());
        let mut bad = encode_events(&[ClientEvent::Click { id: 1 }]);
        bad[6] = 99;
        assert!(decode_events(&bad).is_err());
        let mut bad_key = encode_events(&[ClientEvent::Key {
            node: None,
            key: ClientKey::Enter,
        }]);
        *bad_key.last_mut().unwrap() = 42;
        assert!(decode_events(&bad_key).is_err());
    }
}
