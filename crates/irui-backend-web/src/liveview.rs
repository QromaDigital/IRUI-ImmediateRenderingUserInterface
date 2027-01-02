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

/// Outcome of applying a patch when automatic resync signalling is desired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// Patch applied cleanly; holds the change count, including any change
    /// to the semantic snapshot for a browser frame.
    Applied(usize),
    /// Sequence gap or replay detected; state was left untouched and the caller
    /// should send a [`ResyncRequest`] to obtain a fresh snapshot.
    NeedsResync {
        /// Sequence number the session expected next.
        expected: u64,
        /// Sequence number carried by the rejected patch.
        got: u64,
    },
}

/// Client → server reconnect/resync handshake message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResyncRequest {
    /// The last sequence number applied cleanly before disconnect or gap, if any.
    pub last_seq: Option<u64>,
    /// Sequence number that triggered the gap, if known.
    pub observed_seq: Option<u64>,
}

const RESYNC_MAGIC: &[u8; 4] = b"IRUR";
/// Version byte written by [`encode_resync_request`].
pub const RESYNC_WIRE_VERSION: u8 = 1;

/// Encode a [`ResyncRequest`] for transport to the server.
pub fn encode_resync_request(req: ResyncRequest) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(RESYNC_MAGIC);
    out.push(RESYNC_WIRE_VERSION);
    crate::put_opt(&mut out, req.last_seq, |o, seq| {
        o.extend_from_slice(&seq.to_le_bytes());
    });
    crate::put_opt(&mut out, req.observed_seq, |o, seq| {
        o.extend_from_slice(&seq.to_le_bytes());
    });
    out
}

/// Decode a [`ResyncRequest`]; rejects bad magic, versions, tags, and trailing bytes.
pub fn decode_resync_request(bytes: &[u8]) -> Result<ResyncRequest, DecodeError> {
    let mut c = crate::Cursor { bytes, pos: 0 };
    c.header(RESYNC_MAGIC, &[RESYNC_WIRE_VERSION])?;
    let last_seq = c.opt("bad last_seq tag", crate::Cursor::u64)?;
    let observed_seq = c.opt("bad observed_seq tag", crate::Cursor::u64)?;
    c.eof()?;
    Ok(ResyncRequest {
        last_seq,
        observed_seq,
    })
}

/// Stateful LiveView session: owns the consumer-side node map and the
/// next expected patch sequence number.
#[derive(Clone, Debug, Default)]
pub struct LiveView {
    state: BTreeMap<u64, NodeSnapshot>,
    controls: BTreeMap<u64, crate::controls::ControlState>,
    images: BTreeMap<u64, crate::graphics::CanvasImage>,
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
    /// (removes + upserts, plus one when the semantic snapshot changes).
    /// Decode and sequence failures leave the
    /// state untouched.
    pub fn apply_wire(&mut self, bytes: &[u8]) -> Result<usize, LiveViewError> {
        if bytes.starts_with(b"IRUG") {
            let graphics = crate::graphics::GraphicsFrame::decode(bytes)?;
            let mut next = self.clone();
            let changes = next.apply_wire(&graphics.frame.encode())?;
            for image in &graphics.images {
                if !next
                    .state
                    .get(&image.id)
                    .is_some_and(|node| matches!(node.kind, Kind::Custom | Kind::Image))
                {
                    return Err(crate::DecodeError::InvalidData(
                        "image node is absent or not drawable",
                    )
                    .into());
                }
            }
            let images = graphics
                .images
                .into_iter()
                .map(|image| (image.id, image))
                .collect();
            let changed = next.images != images;
            next.images = images;
            *self = next;
            return Ok(changes + usize::from(changed));
        }
        if bytes.starts_with(b"IRUF") {
            let frame = crate::controls::BrowserFrame::decode(bytes)?;
            self.check_sequence(&frame.patch)?;
            for control in &frame.controls {
                let exists = frame.patch.upserts.iter().any(|node| node.id == control.id)
                    || self.state.contains_key(&control.id)
                        && !frame.patch.removes.contains(&control.id);
                if !exists {
                    return Err(crate::DecodeError::InvalidData("control node is absent").into());
                }
            }
            let changes = self.apply_patch(&frame.patch)?;
            let controls = frame
                .controls
                .into_iter()
                .map(|control| (control.id, control))
                .collect();
            let semantics_changed = self.controls != controls;
            self.controls = controls;
            Ok(changes + usize::from(semantics_changed))
        } else {
            self.apply_patch(&Patch::decode(bytes)?)
        }
    }
    fn check_sequence(&self, patch: &Patch) -> Result<(), LiveViewError> {
        if let (Some(got), Some(expected)) = (patch.seq, self.expected_seq) {
            if got != expected {
                return Err(LiveViewError::SequenceMismatch { expected, got });
            }
        }
        Ok(())
    }

    /// Apply a decoded patch. Sequenced patches must arrive in order
    /// (first one sets the baseline); unsequenced (v1) patches always
    /// apply and do not affect sequencing. A patch whose nodes would form
    /// a parent cycle, or a tree deeper than 256, is refused.
    pub fn apply_patch(&mut self, patch: &Patch) -> Result<usize, LiveViewError> {
        self.check_sequence(patch)?;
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
        for id in &patch.removes {
            self.controls.remove(id);
            self.images.remove(id);
        }
        if let Some(seq) = patch.seq {
            self.expected_seq = Some(seq.wrapping_add(1));
        }
        Ok(patch.removes.len() + patch.upserts.len())
    }
    /// Decode and apply one wire patch, returning [`ApplyOutcome::NeedsResync`]
    /// on sequence gaps instead of failing.
    pub fn apply_wire_resync(&mut self, bytes: &[u8]) -> Result<ApplyOutcome, DecodeError> {
        match self.apply_wire(bytes) {
            Ok(changes) => Ok(ApplyOutcome::Applied(changes)),
            Err(LiveViewError::SequenceMismatch { expected, got }) => {
                Ok(ApplyOutcome::NeedsResync { expected, got })
            }
            Err(LiveViewError::Decode(error)) => Err(error),
        }
    }
    /// Apply a decoded patch, returning [`ApplyOutcome::NeedsResync`] on
    /// sequence mismatch without mutating state.
    pub fn apply_patch_resync(&mut self, patch: &Patch) -> Result<ApplyOutcome, LiveViewError> {
        match self.apply_patch(patch) {
            Ok(n) => Ok(ApplyOutcome::Applied(n)),
            Err(LiveViewError::SequenceMismatch { expected, got }) => {
                Ok(ApplyOutcome::NeedsResync { expected, got })
            }
            Err(e) => Err(e),
        }
    }
    /// Replace the full session state from a server snapshot and reset the
    /// expected sequence baseline after a reconnect or gap.
    pub fn replace_snapshot(&mut self, snapshot: &[NodeSnapshot], seq: Option<u64>) {
        self.state = crate::to_state(snapshot);
        self.controls.clear();
        self.images.clear();
        self.expected_seq = seq.map(|s| s.wrapping_add(1));
    }
    /// Build a [`ResyncRequest`] describing the session's last cleanly applied sequence.
    pub fn resync_request(&self, observed_seq: Option<u64>) -> ResyncRequest {
        ResyncRequest {
            last_seq: self.expected_seq.map(|s| s.wrapping_sub(1)),
            observed_seq,
        }
    }
    /// Current nodes, by ID.
    pub fn state(&self) -> &BTreeMap<u64, NodeSnapshot> {
        &self.state
    }
    /// Project the current tree to an HTML string.
    pub fn html(&self) -> String {
        project_with_controls(&self.state, &self.controls, &self.images)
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

fn write_semantic_attrs(s: &mut String, tag: &str, control: &crate::controls::ControlState) {
    use crate::controls::{
        role_name, COLLAPSED, DISABLED, EXPANDED, FOCUSABLE, INVALID, LIVE_ASSERTIVE, LIVE_POLITE,
        MIXED, MODAL, REQUIRED, SELECTED, UNSELECTED,
    };
    if control.flags & MODAL != 0 {
        s.push_str(" aria-modal=\"true\"");
    }
    if let Some(owner) = control.modal_owner {
        let _ = write!(s, " data-irui-modal-owner=\"{owner}\"");
    }
    if let Some(role) = role_name(control.role) {
        let _ = write!(s, " role=\"{role}\"");
    }
    if control.modal_owner.is_none() || !control.label.is_empty() {
        s.push_str(" aria-label=\"");
        write_escaped(s, &control.label);
        s.push('"');
    }
    if control.flags & DISABLED != 0 {
        s.push_str(" aria-disabled=\"true\"");
        if matches!(tag, "input" | "button" | "textarea") {
            s.push_str(" disabled");
        }
    }
    if control.flags & FOCUSABLE != 0 && !matches!(tag, "input" | "button" | "textarea") {
        let _ = write!(
            s,
            " tabindex=\"{}\"",
            if control.flags & DISABLED != 0 { -1 } else { 0 }
        );
    }
    for (positive, negative, attribute) in [
        (EXPANDED, COLLAPSED, "aria-expanded"),
        (SELECTED, UNSELECTED, "aria-selected"),
        (INVALID, 0, "aria-invalid"),
        (REQUIRED, 0, "aria-required"),
    ] {
        if control.flags & (positive | negative) != 0 {
            let _ = write!(s, " {attribute}=\"{}\"", control.flags & positive != 0);
        }
    }
    if control.flags & LIVE_POLITE != 0 {
        s.push_str(" aria-live=\"polite\"");
    } else if control.flags & LIVE_ASSERTIVE != 0 {
        s.push_str(" aria-live=\"assertive\"");
    }
    use irui_core::tree::AccessRole;
    if matches!(
        control.role,
        AccessRole::CheckBox | AccessRole::RadioButton | AccessRole::Switch
    ) {
        let _ = write!(
            s,
            " aria-checked=\"{}\"",
            if control.flags & MIXED != 0 {
                "mixed"
            } else if control.checked == Some(true) {
                "true"
            } else {
                "false"
            }
        );
    }
}

fn write_attrs(
    s: &mut String,
    node: &NodeSnapshot,
    origin: Point,
    control: Option<&crate::controls::ControlState>,
) {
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
    if node.style.radius > 0.0 && node.style.radius.is_finite() {
        let _ = write!(s, ";border-radius:{}px", node.style.radius);
    }
    if let Some(border) = node.style.border {
        let _ = write!(
            s,
            ";border:1px solid #{:02x}{:02x}{:02x}",
            border.r, border.g, border.b
        );
    }
    let p = &node.style.padding;
    let pad = |v: f32| if v.is_finite() && v > 0.0 { v } else { 0.0 };
    let (pt, pr, pb, pl) = (pad(p.top), pad(p.right), pad(p.bottom), pad(p.left));
    if pt > 0.0 || pr > 0.0 || pb > 0.0 || pl > 0.0 {
        let _ = write!(s, ";padding:{pt}px {pr}px {pb}px {pl}px");
    }
    if node.style.font_size > 0.0
        && node.style.font_size.is_finite()
        && (node.style.font_size - Style::default().font_size).abs() > f32::EPSILON
    {
        let _ = write!(s, ";font-size:{}px", node.style.font_size);
    }
    let text = node.style.text;
    let align = match text.align {
        irui_core::core::TextAlign::Start => "start",
        irui_core::core::TextAlign::Center => "center",
        irui_core::core::TextAlign::End => "end",
    };
    let _ = write!(
        s,
        ";box-sizing:border-box;text-align:{align};line-height:{}",
        text.line_height()
    );
    if text.bold {
        s.push_str(";font-weight:700");
    }
    if text.italic {
        s.push_str(";font-style:italic");
    }
    if text.underline || text.strikethrough {
        s.push_str(";text-decoration:");
        if text.underline {
            s.push_str("underline ");
        }
        if text.strikethrough {
            s.push_str("line-through");
        }
    }
    if text.no_wrap || (text.ellipsis && text.max_lines <= 1) {
        s.push_str(";white-space:pre;overflow:hidden");
    } else {
        s.push_str(";white-space:pre-wrap;overflow-wrap:anywhere");
    }
    if text.ellipsis {
        s.push_str(";text-overflow:ellipsis;overflow:hidden");
    }
    if text.max_lines > 1 {
        let _ = write!(s, ";display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:{};overflow:hidden", text.max_lines);
    }
    let opacity = crate::opacity(node.style.opacity);
    if opacity != 1.0 {
        let _ = write!(s, ";opacity:{opacity}");
    }
    if node.style.clip {
        s.push_str(";overflow:clip");
    }
    s.push('"');
    let placeholder = node.style.fg == irui_core::core::Color::from_hex(0x8a8a95);
    if let Some(control) = control {
        use crate::controls::{PASSWORD, PASSWORD_EMPTY};
        use irui_core::tree::AccessRole;
        let tag = semantic_tag(node, Some(control));
        write_semantic_attrs(s, tag, control);
        if tag == "button" {
            s.push_str(" type=\"button\"");
        }
        match control.role {
            AccessRole::TextInput => {
                if tag == "textarea" {
                    s.push_str(" aria-multiline=\"true\"");
                    if placeholder {
                        s.push_str(" placeholder=\"");
                        write_escaped(s, &node.text);
                        s.push('"');
                    }
                    return;
                }
                let password = control.flags & PASSWORD != 0;
                let _ = write!(
                    s,
                    " type=\"{}\" value=\"",
                    if password { "password" } else { "text" }
                );
                if !password {
                    write_escaped(s, control.text.as_deref().unwrap_or(""));
                }
                s.push('"');
                if placeholder {
                    s.push_str(" placeholder=\"");
                    write_escaped(s, &node.text);
                    s.push('"');
                }
                if password {
                    let _ = write!(
                        s,
                        " data-irui-password-empty=\"{}\"",
                        control.flags & PASSWORD_EMPTY != 0
                    );
                }
                return;
            }
            AccessRole::CheckBox | AccessRole::RadioButton | AccessRole::Switch => {
                if tag == "input" {
                    s.push_str(if control.role == AccessRole::RadioButton {
                        " type=\"radio\""
                    } else {
                        " type=\"checkbox\""
                    });
                    if control.checked == Some(true) {
                        s.push_str(" checked");
                    }
                }
                return;
            }
            AccessRole::Slider => {
                let _ = write!(
                    s,
                    " type=\"{}\" value=\"{}\"",
                    if node.kind == Kind::Slider {
                        "range"
                    } else {
                        "number"
                    },
                    control.value.unwrap_or(node.value)
                );
                if let Some((min, max, step)) = control.range {
                    let _ = write!(s, " min=\"{min}\" max=\"{max}\" step=\"{step}\"");
                } else if node.kind == Kind::Slider {
                    s.push_str(" min=\"0\" max=\"1\" step=\"any\"");
                } else {
                    s.push_str(" step=\"any\"");
                }
                return;
            }
            _ => {}
        }
    }
    let pct = (node.value.clamp(0.0, 1.0) * 100.0) as i32;
    match node.kind {
        Kind::TextInput => {
            // Same placeholder-colour snapshot contract used by native hosts.
            s.push_str(" type=\"text\" value=\"");
            if !placeholder {
                write_escaped(s, &node.text);
            }
            s.push('"');
            if placeholder {
                s.push_str(" placeholder=\"");
                write_escaped(s, &node.text);
                s.push('"');
            }
        }
        Kind::Checkbox => {
            let checked_str = if node.checked { "true" } else { "false" };
            let _ = write!(s, " type=\"checkbox\" aria-checked=\"{checked_str}\"");
            if node.checked {
                s.push_str(" checked");
            }
        }
        Kind::Slider => {
            let _ = write!(
                s,
                " type=\"range\" min=\"0\" max=\"100\" value=\"{pct}\" aria-valuemin=\"0\" aria-valuemax=\"100\" aria-valuenow=\"{pct}\""
            );
        }
        Kind::Progress => {
            let _ = write!(
                s,
                " role=\"progressbar\" max=\"100\" value=\"{pct}\" aria-valuemin=\"0\" aria-valuemax=\"100\" aria-valuenow=\"{pct}\""
            );
        }
        Kind::Image => {
            s.push_str(" src=\"");
            write_escaped(s, &node.text);
            s.push_str("\" alt=\"\"");
        }
        _ => {}
    }
}

/// Project a node map to HTML: siblings ordered by `sibling_index`,
/// orphans (parent missing from the map) render as roots. Nested offsets
/// are relative to each parent's arena origin. The decimal `data-irui-id`
/// attribute carries the node's full 64-bit ID for client events.
pub fn project(state: &BTreeMap<u64, NodeSnapshot>) -> String {
    project_with_controls(state, &BTreeMap::new(), &BTreeMap::new())
}

fn project_with_controls(
    state: &BTreeMap<u64, NodeSnapshot>,
    controls: &BTreeMap<u64, crate::controls::ControlState>,
    images: &BTreeMap<u64, crate::graphics::CanvasImage>,
) -> String {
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
    if images.keys().any(|id| {
        controls
            .get(id)
            .is_some_and(|control| control.role == irui_core::tree::AccessRole::Slider)
    }) {
        html.push_str("<style>input[data-irui-raster-slider]:focus + img[data-irui-canvas-id]{outline:2px solid currentColor;outline-offset:-2px}</style>");
    }
    if let Some(roots) = children.get(&None) {
        for root in roots {
            render_node(
                root,
                &children,
                controls,
                images,
                Point::new(0.0, 0.0),
                (0, None),
                &mut html,
            );
        }
    }
    html
}

fn semantic_tag(
    node: &NodeSnapshot,
    control: Option<&crate::controls::ControlState>,
) -> &'static str {
    use irui_core::tree::AccessRole;
    if control.is_some_and(|control| control.flags & crate::controls::MULTILINE != 0) {
        return "textarea";
    }
    match control.map(|control| control.role) {
        Some(AccessRole::Slider) => "input",
        Some(
            AccessRole::CheckBox
            | AccessRole::RadioButton
            | AccessRole::Switch
            | AccessRole::Button
            | AccessRole::Link
            | AccessRole::Tab
            | AccessRole::Menu
            | AccessRole::MenuItem
            | AccessRole::ComboBox,
        ) if node.kind != Kind::Checkbox => "button",
        _ => tag_for(node.kind),
    }
}

fn render_node(
    node: &NodeSnapshot,
    children: &BTreeMap<Option<u64>, Vec<&NodeSnapshot>>,
    controls: &BTreeMap<u64, crate::controls::ControlState>,
    images: &BTreeMap<u64, crate::graphics::CanvasImage>,
    origin: Point,
    ancestry: (usize, Option<u64>),
    html: &mut String,
) {
    let (depth, group) = ancestry;
    if depth > MAX_DEPTH {
        return;
    }
    let control = controls.get(&node.id);
    if let Some(image) = images.get(&node.id) {
        let slider =
            control.is_some_and(|control| control.role == irui_core::tree::AccessRole::Slider);
        let raster_control = control.filter(|_| !slider);
        html.push_str("<div");
        if let Some(control) = raster_control {
            write_attrs(html, node, origin, None);
            if crate::controls::role_name(control.role).is_none() {
                html.push_str(" role=\"img\"");
            }
            write_semantic_attrs(html, "div", control);
        } else {
            let mut attributes = String::new();
            write_attrs(&mut attributes, node, origin, None);
            html.push_str(
                &attributes.replace(&alloc::format!(" data-irui-id=\"{}\"", node.id), ""),
            );
        }
        html.push('>');
        if slider {
            let mut local = node.clone();
            local.rect.x = 0.0;
            local.rect.y = 0.0;
            local.style.opacity = 0.0;
            html.push_str("<input data-irui-raster-slider");
            write_attrs(html, &local, Point::new(0.0, 0.0), control);
            html.push('>');
        }
        let _ = write!(html, "<img data-irui-canvas-id=\"{}\" src=\"{}\" style=\"position:absolute;inset:0;width:100%;height:100%;image-rendering:pixelated\"", node.id, image.bmp_data_url());
        if raster_control.is_some() {
            html.push_str(" alt=\"\" aria-hidden=\"true\"");
        } else {
            html.push_str(" alt=\"");
            write_escaped(
                html,
                control.map_or("Custom graphic", |control| control.label.as_str()),
            );
            html.push('"');
        }
        html.push_str("></div>");
        return;
    }
    let tag = semantic_tag(node, control);
    html.push('<');
    html.push_str(tag);
    write_attrs(html, node, origin, control);
    let is_group = control.is_some_and(|c| c.flags & crate::controls::RADIO_GROUP != 0);
    if is_group {
        html.push_str(" role=\"radiogroup\"");
    } else if tag == "input"
        && control.is_some_and(|c| c.role == irui_core::tree::AccessRole::RadioButton)
    {
        if let Some(id) = group {
            let _ = write!(html, " name=\"irui-radio-{id}\"");
        }
    }
    html.push('>');
    if matches!(tag, "input" | "img") {
        return;
    }
    if tag == "textarea" {
        // HTML strips the first newline in a textarea's source.
        html.push('\n');
        write_escaped(html, control.and_then(|c| c.text.as_deref()).unwrap_or(""));
        html.push_str("</textarea>");
        return;
    }
    write_escaped(html, &node.text);
    if let Some(kids) = children.get(&Some(node.id)) {
        let origin = Point::new(node.rect.x, node.rect.y);
        for kid in kids {
            let group = if is_group { Some(node.id) } else { group };
            render_node(
                kid,
                children,
                controls,
                images,
                origin,
                (depth + 1, group),
                html,
            );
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

/// Decode IRUE v2: a password edit number followed by one text event.
pub fn decode_password_edit(bytes: &[u8]) -> Result<(u64, ClientEvent), DecodeError> {
    let mut c = crate::Cursor { bytes, pos: 0 };
    c.header(EVENT_MAGIC, &[2])?;
    let edit = c.u64()?;
    if edit == 0 || c.uvarint()? != 1 || c.byte()? != 1 {
        return Err(DecodeError::InvalidData(
            "expected one numbered password edit",
        ));
    }
    let event = ClientEvent::Input {
        id: c.u64()?,
        value: c.string()?,
    };
    c.eof()?;
    Ok((edit, event))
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
    fn rasterized_custom_control_preserves_semantics() {
        use crate::controls::{
            ControlState, COLLAPSED, INVALID, LIVE_ASSERTIVE, REQUIRED, UNSELECTED,
        };
        use crate::graphics::CanvasImage;
        use irui_core::tree::AccessRole;

        let state = to_state(&[snap(1, None, Kind::Custom, "", (0.0, 0.0, 20.0, 20.0))]);
        let mut controls = BTreeMap::from([(
            1,
            ControlState {
                modal_owner: None,
                id: 1,
                role: AccessRole::ComboBox,
                label: "A & B".into(),
                flags: COLLAPSED | UNSELECTED | INVALID | REQUIRED | LIVE_ASSERTIVE,
                checked: None,
                value: None,
                range: None,
                text: None,
            },
        )]);
        let images = BTreeMap::from([(
            1,
            CanvasImage {
                id: 1,
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
            },
        )]);
        let html = project_with_controls(&state, &controls, &images);
        let control = html.split('>').next().unwrap();
        for attr in [
            "data-irui-id=\"1\"",
            "role=\"combobox\"",
            "aria-label=\"A &amp; B\"",
            "aria-expanded=\"false\"",
            "aria-selected=\"false\"",
            "aria-invalid=\"true\"",
            "aria-required=\"true\"",
            "aria-live=\"assertive\"",
        ] {
            assert!(control.contains(attr), "{html}");
        }
        assert!(html.contains("<img data-irui-canvas-id=\"1\""));
        assert!(html.contains("alt=\"\" aria-hidden=\"true\""));

        for (role, checked, flags, expected) in [
            (AccessRole::CheckBox, Some(true), 0, "true"),
            (AccessRole::RadioButton, Some(false), 0, "false"),
            (
                AccessRole::Switch,
                Some(false),
                crate::controls::MIXED,
                "mixed",
            ),
        ] {
            let control = controls.get_mut(&1).unwrap();
            control.role = role;
            control.checked = checked;
            control.flags = flags;
            let html = project_with_controls(&state, &controls, &images);
            let wrapper = html.split('>').next().unwrap();
            assert!(
                wrapper.contains(&alloc::format!(" aria-checked=\"{expected}\"")),
                "{html}"
            );
            assert!(!html.contains("type=\"checkbox\""), "{html}");
        }
    }

    #[test]
    fn transparent_slider_raster_keeps_a_focusable_hidden_editor() {
        use crate::controls::{ControlState, FOCUSABLE};
        use crate::graphics::CanvasImage;
        use irui_core::tree::AccessRole;

        let state = to_state(&[snap(1, None, Kind::Custom, "", (0.0, 0.0, 20.0, 20.0))]);
        let controls = BTreeMap::from([(
            1,
            ControlState {
                modal_owner: None,
                id: 1,
                role: AccessRole::Slider,
                label: "Gain".into(),
                flags: FOCUSABLE,
                checked: None,
                value: Some(2.0),
                range: Some((0.0, 5.0, 1.0)),
                text: None,
            },
        )]);
        let images = BTreeMap::from([(
            1,
            CanvasImage {
                id: 1,
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 0],
            },
        )]);

        let html = project_with_controls(&state, &controls, &images);
        let (editor, image) = html
            .split_once("<input")
            .unwrap()
            .1
            .split_once('>')
            .unwrap();
        assert!(editor.contains(";opacity:0"), "{editor}");
        assert!(editor.contains("type=\"number\" value=\"2\""), "{editor}");
        assert!(editor.contains("aria-label=\"Gain\""), "{editor}");
        assert!(!editor.contains("tabindex=\"-1\""), "{editor}");
        assert!(
            image.starts_with("<img data-irui-canvas-id=\"1\""),
            "{image}"
        );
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
    fn resync_handshake_snapshot_reset_and_styles_a11y() {
        let mut view = LiveView::new();
        let seed = vec![snap(1, None, Kind::Label, "v0", (0.0, 0.0, 100.0, 20.0))];
        let mut s1 = seed.clone();
        s1[0].text = "v1".into();
        let mut s3 = seed.clone();
        s3[0].text = "v3".into();

        assert_eq!(
            view.apply_patch_resync(&diff(&[], &seed, (100.0, 20.0)).with_seq(1))
                .unwrap(),
            ApplyOutcome::Applied(1)
        );
        // Skipping seq 2 yields NeedsResync without mutating state.
        let gap = diff(&s1, &s3, (100.0, 20.0)).with_seq(3);
        assert_eq!(
            view.apply_patch_resync(&gap).unwrap(),
            ApplyOutcome::NeedsResync {
                expected: 2,
                got: 3
            }
        );
        assert!(view.html().contains(">v0</span>"));

        let req = view.resync_request(Some(3));
        assert_eq!(
            req,
            ResyncRequest {
                last_seq: Some(1),
                observed_seq: Some(3)
            }
        );
        let wire = encode_resync_request(req);
        assert_eq!(decode_resync_request(&wire).unwrap(), req);
        assert!(decode_resync_request(b"BAD!").is_err());

        // Reset from server snapshot at seq 3 -> next expected is 4.
        view.replace_snapshot(&s3, Some(3));
        assert_eq!(view.expected_sequence(), Some(4));
        assert!(view.html().contains(">v3</span>"));

        // Styles and ARIA attributes emitted faithfully.
        let mut styled = snap(2, None, Kind::Progress, "", (0.0, 0.0, 80.0, 12.0));
        styled.value = 0.75;
        styled.style.radius = 6.0;
        styled.style.border = Some(irui_core::core::Color::rgb(0x11, 0x22, 0x33));
        styled.style = styled.style.padding_all(4.0);
        styled.style.font_size = 18.0;
        let html = project(&to_state(&[styled]));
        for expected in [
            "border-radius:6px",
            "border:1px solid #112233",
            "padding:4px 4px 4px 4px",
            "font-size:18px",
            "role=\"progressbar\"",
            "aria-valuenow=\"75\"",
        ] {
            assert!(html.contains(expected), "missing {expected} in {html}");
        }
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
