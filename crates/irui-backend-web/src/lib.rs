//! # irui-backend-web — **Experimental** IRUI Layer 4 web arena-patch codec & LiveView prototype
//!
//! In the binary arena-patch protocol, a remote shell
//! (DOM, canvas, or a test double) receives `Patch`es instead of the
//! retained tree and replays them onto its own node map. Producer
//! side is `App::arena_snapshot()` (front-ends) over core-owned
//! `NodeSnapshot`s; this crate diffs snapshots, encodes patches to a
//! versioned binary wire format, and applies them. The consumer side
//! ([`liveview::LiveView`]) decodes patches and projects the tree to
//! HTML; real transport (WebSocket/event handling) belongs to the
//! embedding app. The `no_std` build stays pure (`irui-core` with
//! default features off).
//!
//! [`controls::BrowserFrame`] adds the bounded IRUF semantic envelope used by
//! WebApp and the browser client. Layout patches use IRUI v4 when an upsert
//! clips its contents, and v3 otherwise. The envelope
//! carries current control states without changing core snapshots or exposing
//! raw password values. [`Patch::decode`] accepts both enveloped and plain patches.
//!
//! Wire format v4 (all integers little-endian, IEEE floats in little-endian order):
//! ```text
//! magic "IRUI" | version u8 = 4 | flags u8 (bit0: viewport present, bit1: sequence present)
//! [sequence: u64 LE]
//! [viewport: w f32, h f32]
//! damage:  uvarint count, then count × (x, y, w, h) f32
//! removes: uvarint count, then count × u64 id
//! upserts: uvarint count, then per node:
//!   id u64 | parent u64 (u64::MAX = none) | sibling index uvarint | kind u8 (stable map below)
//!   text: uvarint byte len + utf8 bytes
//!   rect: 4 × f32 | value f64 | checked u8
//!   style: direction u8 | align u8 | justify u8
//!          font_size f32 | gap f32 | grow f32 | radius f32
//!          padding 4×f32 (t,r,b,l) | margin 4×f32
//!          width: tag u8 + f32? | height: tag u8 + f32?
//!          fg: 4×u8 | bg: tag + 4×u8 | border: tag + 4×u8
//!          grid_cols: tag u8 + uvarint?
//!          text: flags u8 (align bits0-1, underline2, strike3, ellipsis4, nowrap5, bold6, italic7)
//!                max_lines u16 | line_height_pct u16
//!          clip u8 (0 or 1)
//! Readers also accept v3 without the clip byte, and v1/v2 without text styles.
//! ```
//! Kind map: 0 Container, 1 Label, 2 Button, 3 TextInput, 4 Checkbox,
//! 5 Slider, 6 Progress, 7 Image, 8 Custom. Unknown bytes are a
//! decode error, never a guess.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]
#![no_std]
extern crate alloc;

pub mod controls;
pub mod graphics;
pub mod liveview;
pub mod session;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use irui_core::core::{Align, Color, Direction, Edges, Justify, Rect, Style};
use irui_core::tree::{Kind, NodeSnapshot};

/// One frame's worth of arena changes plus repaint damage.
#[derive(Debug, Clone, PartialEq)]
pub struct Patch {
    /// Monotonic sequence number for gap/replay detection (wire v2);
    /// `None` on unsequenced (v1) patches.
    pub seq: Option<u64>,
    /// Viewport size, when it changed.
    pub viewport: Option<(f32, f32)>,
    /// Regions to repaint.
    pub damage: Vec<Rect>,
    /// IDs of nodes removed since the last patch.
    pub removes: Vec<u64>,
    /// Nodes added or changed since the last patch.
    pub upserts: Vec<NodeSnapshot>,
}

fn opacity(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

impl Patch {
    /// Whether the patch changes no nodes.
    pub fn is_empty(&self) -> bool {
        self.removes.is_empty() && self.upserts.is_empty()
    }
    /// Attach a sequence number (see `liveview::LiveView` gap detection).
    pub fn with_seq(mut self, seq: u64) -> Self {
        self.seq = Some(seq);
        self
    }
}

/// Diff two snapshots (DFS order from `App::arena_snapshot`).
/// Damage is the uncoalesced old∪new rects of touched nodes;
/// consumers clip/coalesce as their surface requires.
pub fn diff(old: &[NodeSnapshot], new: &[NodeSnapshot], viewport: (f32, f32)) -> Patch {
    let old_by_id: BTreeMap<u64, &NodeSnapshot> = old.iter().map(|n| (n.id, n)).collect();
    let new_ids: BTreeSet<u64> = new.iter().map(|n| n.id).collect();
    let (mut damage, mut upserts, mut removes) = (Vec::new(), Vec::new(), Vec::new());
    let mut push_rect = |r: Rect| {
        if !r.is_empty() {
            damage.push(r);
        }
    };
    for n in new {
        match old_by_id.get(&n.id) {
            Some(o) if *o == n => {}
            Some(o) => {
                push_rect(o.rect);
                push_rect(n.rect);
                upserts.push(n.clone());
            }
            None => {
                push_rect(n.rect);
                upserts.push(n.clone());
            }
        }
    }
    for o in old {
        if !new_ids.contains(&o.id) {
            push_rect(o.rect);
            removes.push(o.id);
        }
    }
    Patch {
        seq: None,
        viewport: Some(viewport),
        damage,
        removes,
        upserts,
    }
}

/// Apply a patch onto a consumer-side node map.
pub fn apply(state: &mut BTreeMap<u64, NodeSnapshot>, patch: &Patch) {
    for id in &patch.removes {
        state.remove(id);
    }
    for n in &patch.upserts {
        state.insert(n.id, n.clone());
    }
}

/// Snapshot list → node map (the state a consumer starts from).
pub fn to_state(snapshot: &[NodeSnapshot]) -> BTreeMap<u64, NodeSnapshot> {
    snapshot.iter().map(|n| (n.id, n.clone())).collect()
}

/// Latest patch wire version. [`Patch::encode`] uses v3 for patches with no clipped upserts.
pub const WIRE_VERSION: u8 = 5;
const MAGIC: &[u8; 4] = b"IRUI";
const FLAG_VIEWPORT: u8 = 1 << 0;
const FLAG_SEQUENCE: u8 = 1 << 1;

const KINDS: [Kind; 9] = [
    Kind::Container,
    Kind::Label,
    Kind::Button,
    Kind::TextInput,
    Kind::Checkbox,
    Kind::Slider,
    Kind::Progress,
    Kind::Image,
    Kind::Custom,
];
const DIRS: [Direction; 2] = [Direction::Row, Direction::Column];
const ALIGNS: [Align; 4] = [Align::Start, Align::Center, Align::End, Align::Stretch];
const JUSTIFIES: [Justify; 4] = [
    Justify::Start,
    Justify::Center,
    Justify::End,
    Justify::SpaceBetween,
];

/// Why a wire patch or event batch could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// The bytes do not start with the expected magic.
    BadMagic,
    /// The wire version is not one this build reads.
    UnsupportedVersion(u8),
    /// The input ended mid-record.
    Truncated,
    /// A text field is not valid UTF-8.
    InvalidUtf8,
    /// A field holds an impossible value; the text says which.
    InvalidData(&'static str),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => write!(f, "bad patch magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported patch version {v}"),
            Self::Truncated => write!(f, "patch truncated"),
            Self::InvalidUtf8 => write!(f, "patch text is not utf8"),
            Self::InvalidData(what) => write!(f, "invalid patch data: {what}"),
        }
    }
}

impl Patch {
    /// Encodes opacity with v5, clipping with v4, and uses v3 otherwise.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        let version = if self
            .upserts
            .iter()
            .any(|node| opacity(node.style.opacity) != 1.0)
        {
            WIRE_VERSION
        } else if self.upserts.iter().any(|node| node.style.clip) {
            4
        } else {
            3
        };
        out.push(version);
        let flags = (u8::from(self.viewport.is_some()) * FLAG_VIEWPORT)
            | (u8::from(self.seq.is_some()) * FLAG_SEQUENCE);
        out.push(flags);
        if let Some(seq) = self.seq {
            out.extend_from_slice(&seq.to_le_bytes());
        }
        if let Some((w, h)) = self.viewport {
            put_f32s(&mut out, &[w, h]);
        }
        put_uvarint(&mut out, self.damage.len() as u64);
        for r in &self.damage {
            put_f32s(&mut out, &[r.x, r.y, r.w, r.h]);
        }
        put_uvarint(&mut out, self.removes.len() as u64);
        for id in &self.removes {
            out.extend_from_slice(&id.to_le_bytes());
        }
        put_uvarint(&mut out, self.upserts.len() as u64);
        for n in &self.upserts {
            put_node(&mut out, n);
            if version >= 4 {
                out.push(u8::from(n.style.clip));
            }
            if version >= 5 {
                put_f32s(&mut out, &[opacity(n.style.opacity)]);
            }
        }
        out
    }

    /// Decodes wire formats v1 through v5.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.starts_with(b"IRUG") {
            return Ok(graphics::GraphicsFrame::decode(bytes)?.frame.patch);
        }
        if bytes.starts_with(b"IRUF") {
            return Ok(controls::BrowserFrame::decode(bytes)?.patch);
        }
        let mut c = Cursor { bytes, pos: 0 };
        let version = c.header(MAGIC, &[1, 2, 3, 4, WIRE_VERSION])?;
        let flags = c.byte()?;
        let allowed = if version == 1 {
            FLAG_VIEWPORT
        } else {
            FLAG_VIEWPORT | FLAG_SEQUENCE
        };
        if flags & !allowed != 0 {
            return Err(DecodeError::InvalidData("unknown patch header flags"));
        }
        let seq = (flags & FLAG_SEQUENCE != 0).then(|| c.u64()).transpose()?;
        let viewport = (flags & FLAG_VIEWPORT != 0)
            .then(|| Ok((c.f32()?, c.f32()?)))
            .transpose()?;
        let damage = c.list(Cursor::rect)?;
        let removes = c.list(Cursor::u64)?;
        let upserts = c.list(|cursor| cursor.node(version))?;
        c.eof()?;
        Ok(Self {
            seq,
            viewport,
            damage,
            removes,
            upserts,
        })
    }
}

pub(crate) fn tag_of<T: PartialEq>(table: &[T], val: T) -> u8 {
    table.iter().position(|x| *x == val).unwrap() as u8
}

pub(crate) fn put_uvarint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        out.push(if v != 0 { b | 0x80 } else { b });
        if v == 0 {
            break;
        }
    }
}

pub(crate) fn put_str(out: &mut Vec<u8>, s: &str) {
    put_uvarint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

fn put_f32s(out: &mut Vec<u8>, vals: &[f32]) {
    for v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

pub(crate) fn put_opt<T>(out: &mut Vec<u8>, v: Option<T>, f: impl FnOnce(&mut Vec<u8>, T)) {
    match v {
        Some(x) => {
            out.push(1);
            f(out, x);
        }
        None => out.push(0),
    }
}

fn put_node(out: &mut Vec<u8>, n: &NodeSnapshot) {
    out.extend_from_slice(&n.id.to_le_bytes());
    out.extend_from_slice(&n.parent.unwrap_or(u64::MAX).to_le_bytes());
    put_uvarint(out, n.sibling_index as u64);
    out.push(tag_of(&KINDS, n.kind));
    put_str(out, &n.text);
    put_f32s(out, &[n.rect.x, n.rect.y, n.rect.w, n.rect.h]);
    out.extend_from_slice(&n.value.to_le_bytes());
    out.push(u8::from(n.checked));
    let s = &n.style;
    out.extend_from_slice(&[
        tag_of(&DIRS, s.direction),
        tag_of(&ALIGNS, s.align),
        tag_of(&JUSTIFIES, s.justify),
    ]);
    put_f32s(
        out,
        &[
            s.font_size,
            s.gap,
            s.grow,
            s.radius,
            s.padding.top,
            s.padding.right,
            s.padding.bottom,
            s.padding.left,
            s.margin.top,
            s.margin.right,
            s.margin.bottom,
            s.margin.left,
        ],
    );
    put_opt(out, s.width, |o, v| put_f32s(o, &[v]));
    put_opt(out, s.height, |o, v| put_f32s(o, &[v]));
    out.extend_from_slice(&[s.fg.r, s.fg.g, s.fg.b, s.fg.a]);
    put_opt(out, s.bg, |o, c| o.extend_from_slice(&[c.r, c.g, c.b, c.a]));
    put_opt(out, s.border, |o, c| {
        o.extend_from_slice(&[c.r, c.g, c.b, c.a])
    });
    put_opt(out, s.grid_cols, |o, cols| put_uvarint(o, cols as u64));
    let text = s.text;
    let align = match text.align {
        irui_core::core::TextAlign::Start => 0,
        irui_core::core::TextAlign::Center => 1,
        irui_core::core::TextAlign::End => 2,
    };
    out.push(
        align
            | (u8::from(text.underline) << 2)
            | (u8::from(text.strikethrough) << 3)
            | (u8::from(text.ellipsis) << 4)
            | (u8::from(text.no_wrap) << 5)
            | (u8::from(text.bold) << 6)
            | (u8::from(text.italic) << 7),
    );
    out.extend_from_slice(&text.max_lines.to_le_bytes());
    out.extend_from_slice(&text.line_height_pct.to_le_bytes());
}

pub(crate) struct Cursor<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) pos: usize,
}

impl Cursor<'_> {
    pub(crate) fn eof(&self) -> Result<(), DecodeError> {
        (self.pos == self.bytes.len())
            .then_some(())
            .ok_or(DecodeError::InvalidData("trailing bytes"))
    }
    pub(crate) fn byte(&mut self) -> Result<u8, DecodeError> {
        let b = *self.bytes.get(self.pos).ok_or(DecodeError::Truncated)?;
        self.pos += 1;
        Ok(b)
    }
    pub(crate) fn bytes(&mut self, n: usize) -> Result<&[u8], DecodeError> {
        let end = self.pos.checked_add(n).ok_or(DecodeError::Truncated)?;
        let s = self
            .bytes
            .get(self.pos..end)
            .ok_or(DecodeError::Truncated)?;
        self.pos = end;
        Ok(s)
    }
    pub(crate) fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> Result<f32, DecodeError> {
        Ok(f32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    pub(crate) fn uvarint(&mut self) -> Result<u64, DecodeError> {
        let (mut v, mut shift) = (0u64, 0u32);
        loop {
            let b = self.byte()?;
            if shift == 63 && b > 1 {
                return Err(DecodeError::InvalidData("varint overflow"));
            }
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
            shift += 7;
            if shift >= 64 {
                return Err(DecodeError::InvalidData("varint overflow"));
            }
        }
    }
    pub(crate) fn bool(&mut self, err: &'static str) -> Result<bool, DecodeError> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError::InvalidData(err)),
        }
    }
    pub(crate) fn string(&mut self) -> Result<String, DecodeError> {
        let len = usize::try_from(self.uvarint()?).map_err(|_| DecodeError::Truncated)?;
        String::from_utf8(self.bytes(len)?.to_vec()).map_err(|_| DecodeError::InvalidUtf8)
    }

    pub(crate) fn bounded_string(&mut self, limit: usize) -> Result<String, DecodeError> {
        let len = usize::try_from(self.uvarint()?).map_err(|_| DecodeError::Truncated)?;
        if len > limit {
            return Err(DecodeError::InvalidData("control string budget exceeded"));
        }
        String::from_utf8(self.bytes(len)?.to_vec()).map_err(|_| DecodeError::InvalidUtf8)
    }
    pub(crate) fn opt<T>(
        &mut self,
        err: &'static str,
        f: impl FnOnce(&mut Self) -> Result<T, DecodeError>,
    ) -> Result<Option<T>, DecodeError> {
        if self.bool(err)? {
            Ok(Some(f(self)?))
        } else {
            Ok(None)
        }
    }
    pub(crate) fn header(&mut self, magic: &[u8; 4], versions: &[u8]) -> Result<u8, DecodeError> {
        if self.bytes(4)? != magic.as_slice() {
            return Err(DecodeError::BadMagic);
        }
        let version = self.byte()?;
        versions
            .contains(&version)
            .then_some(version)
            .ok_or(DecodeError::UnsupportedVersion(version))
    }
    pub(crate) fn list<T>(
        &mut self,
        mut f: impl FnMut(&mut Self) -> Result<T, DecodeError>,
    ) -> Result<Vec<T>, DecodeError> {
        (0..self.uvarint()?).map(|_| f(self)).collect()
    }
    pub(crate) fn tag<T: Copy>(
        &mut self,
        table: &[T],
        err: &'static str,
    ) -> Result<T, DecodeError> {
        table
            .get(self.byte()? as usize)
            .copied()
            .ok_or(DecodeError::InvalidData(err))
    }
    fn color(&mut self) -> Result<Color, DecodeError> {
        let b = self.bytes(4)?;
        Ok(Color {
            r: b[0],
            g: b[1],
            b: b[2],
            a: b[3],
        })
    }
    fn rect(&mut self) -> Result<Rect, DecodeError> {
        Ok(Rect::new(
            self.f32()?,
            self.f32()?,
            self.f32()?,
            self.f32()?,
        ))
    }
    fn edges(&mut self) -> Result<Edges, DecodeError> {
        Ok(Edges {
            top: self.f32()?,
            right: self.f32()?,
            bottom: self.f32()?,
            left: self.f32()?,
        })
    }
    fn node(&mut self, version: u8) -> Result<NodeSnapshot, DecodeError> {
        let id = self.u64()?;
        let parent_raw = self.u64()?;
        let parent = (parent_raw != u64::MAX).then_some(parent_raw);
        let sibling_index = usize::try_from(self.uvarint()?)
            .map_err(|_| DecodeError::InvalidData("sibling index out of range"))?;
        let kind = self.tag(&KINDS, "unknown kind")?;
        let text = self.string()?;
        let rect = self.rect()?;
        let value = f64::from_bits(self.u64()?);
        let checked = self.bool("bad checked tag")?;
        let (direction, align, justify) = (
            self.tag(&DIRS, "bad direction")?,
            self.tag(&ALIGNS, "bad align")?,
            self.tag(&JUSTIFIES, "bad justify")?,
        );
        let mut style = Style {
            font_size: self.f32()?,
            gap: self.f32()?,
            grow: self.f32()?,
            radius: self.f32()?,
            padding: self.edges()?,
            margin: self.edges()?,
            width: self.opt("bad option tag", Self::f32)?,
            height: self.opt("bad option tag", Self::f32)?,
            fg: self.color()?,
            bg: self.opt("bad option tag", Self::color)?,
            border: self.opt("bad option tag", Self::color)?,
            grid_cols: self.opt("bad option tag", |c| {
                usize::try_from(c.uvarint()?)
                    .map_err(|_| DecodeError::InvalidData("grid column count out of range"))
            })?,
            direction,
            align,
            justify,
            ..Style::default()
        };
        if version >= 3 {
            let flags = self.byte()?;
            style.text.align = match flags & 3 {
                0 => irui_core::core::TextAlign::Start,
                1 => irui_core::core::TextAlign::Center,
                2 => irui_core::core::TextAlign::End,
                _ => return Err(DecodeError::InvalidData("bad text align")),
            };
            style.text.underline = flags & 4 != 0;
            style.text.strikethrough = flags & 8 != 0;
            style.text.ellipsis = flags & 16 != 0;
            style.text.no_wrap = flags & 32 != 0;
            style.text.bold = flags & 64 != 0;
            style.text.italic = flags & 128 != 0;
            style.text.max_lines = u16::from_le_bytes(self.bytes(2)?.try_into().unwrap());
            style.text.line_height_pct = u16::from_le_bytes(self.bytes(2)?.try_into().unwrap());
        }
        if version >= 4 {
            style.clip = self.bool("bad clip tag")?;
        }
        if version >= 5 {
            style.opacity = self.f32()?;
            if !(0.0..=1.0).contains(&style.opacity) {
                return Err(DecodeError::InvalidData("opacity outside 0..1"));
            }
        }
        Ok(NodeSnapshot {
            id,
            parent,
            sibling_index,
            kind,
            text,
            rect,
            style,
            value,
            checked,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alloc::{borrow::ToOwned, vec};

    pub(crate) fn snap(
        id: u64,
        parent: Option<u64>,
        kind: Kind,
        text: &str,
        r: (f32, f32, f32, f32),
    ) -> NodeSnapshot {
        NodeSnapshot {
            id,
            parent,
            sibling_index: 0,
            kind,
            text: text.to_owned(),
            rect: Rect::new(r.0, r.1, r.2, r.3),
            style: Style::default(),
            value: 0.0,
            checked: false,
        }
    }

    fn sample() -> (Vec<NodeSnapshot>, Vec<NodeSnapshot>) {
        let mut styled = snap(3, Some(1), Kind::Label, "hello", (8.0, 8.0, 50.0, 16.0));
        (styled.value, styled.sibling_index) = (0.1, 1);
        styled.style = Style::default().width(120.0).gap(4.0).padding_all(6.0);
        styled.style.bg = Some(Color::rgb(10, 20, 30));
        styled.style.grid_cols = Some(2);
        let old = vec![
            snap(1, None, Kind::Container, "", (0.0, 0.0, 300.0, 100.0)),
            snap(2, Some(1), Kind::Button, "old", (8.0, 8.0, 60.0, 24.0)),
            snap(9, Some(1), Kind::Label, "gone", (8.0, 40.0, 60.0, 16.0)),
        ];
        let new = vec![
            old[0].clone(),
            snap(2, Some(1), Kind::Button, "new", (8.0, 8.0, 60.0, 24.0)),
            styled,
        ];
        (old, new)
    }

    #[test]
    fn diff_apply_reorder_and_empty_transitions() {
        let (old, new) = sample();
        let mut state = to_state(&old);
        let p = diff(&old, &new, (300.0, 100.0));
        assert_eq!(p.removes, vec![9]);
        assert_eq!(p.upserts.len(), 2);
        apply(&mut state, &p);
        assert_eq!(state, to_state(&new));

        let mut reordered = new.clone();
        (reordered[1].sibling_index, reordered[2].sibling_index) = (1, 0);
        reordered.swap(1, 2);
        apply(
            &mut state,
            &Patch::decode(&diff(&new, &reordered, (300.0, 100.0)).encode()).unwrap(),
        );
        let mut kids: Vec<_> = state.values().filter(|n| n.parent == Some(1)).collect();
        kids.sort_by_key(|n| n.sibling_index);
        assert_eq!(
            kids.into_iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![3, 2]
        );

        let mut s = to_state(&[]);
        apply(&mut s, &diff(&[], &old, (300.0, 100.0)));
        assert_eq!(s, to_state(&old));
        apply(&mut s, &diff(&old, &[], (300.0, 100.0)));
        assert!(s.is_empty());
    }

    #[test]
    fn wire_v1_v2_round_trip_and_rejection() {
        let (old, new) = sample();
        let p = diff(&old, &new, (300.0, 100.0)).with_seq(42);
        let back = Patch::decode(&p.encode()).unwrap();
        assert_eq!(back, p);
        let styled = back.upserts.iter().find(|n| n.id == 3).unwrap();
        assert_eq!(
            (
                styled.style.bg,
                styled.style.width,
                styled.style.grid_cols,
                styled.style.padding.top
            ),
            (Some(Color::rgb(10, 20, 30)), Some(120.0), Some(2), 6.0)
        );

        let v1 = Patch::decode(b"IRUI\x01\x00\0\0\0").unwrap();
        assert_eq!(v1.seq, None);
        assert!(v1.is_empty());

        assert!(Patch::decode(b"nope").is_err());
        assert!(Patch::decode(b"IRUI\x63\x00").is_err());
        let mut bytes = p.encode();
        bytes.truncate(bytes.len() - 3);
        assert!(Patch::decode(&bytes).is_err());
        assert!(matches!(
            Patch::decode(b"IRUI\x01\x02\0\0\0"),
            Err(DecodeError::InvalidData(_))
        ));
        assert!(matches!(
            Patch::decode(b"IRUI\x02\x04\0\0\0"),
            Err(DecodeError::InvalidData(_))
        ));
    }
}
