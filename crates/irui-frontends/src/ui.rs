//! Immediate-mode `Ui` (egui) on top of a retained arena tree (GPUI), Elm
//! `Program` loop (Iced), reactive-signal dependency tracking (Slint), and the
//! frame pipeline: view -> hash -> cached layout -> diff -> damage -> pooled
//! scene -> batched GPU calls + CPU rasterizer.

use crate::effect::{Runtime, Subscription, Task};
use crate::widget::ButtonFocus;
use irui_core::anim::Spring;
use irui_core::core::*;
use irui_core::executor::{Executor, TaskId};
use irui_core::render::*;
use irui_core::text_edit::{
    EditCommand, EditState, FieldGeom, KeyMods, Motion, Segmenter, TextBuffer,
};
use irui_core::tree::*;
use std::any::Any;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

mod inspect;
mod memo;
pub use memo::MemoCache;
use memo::{RegionEntry, RegionFocus};
mod memory;
mod pickers;
mod signal_column;
use signal_column::SignalColumn;
mod updates;
use updates::FrameMotion;
mod text_view;
pub use text_view::TextView;

/// Node ID of the root container every view builds into.
pub const ROOT_ID: NodeId = 0xffff_ffff_ffff_fffe;

mod models;
mod widgets;
pub use inspect::{AuditIssue, AuditKind, AuditSeverity};
use irui_core::theme::Theme;
pub use models::{
    CalendarState, ColumnTableState, DockState, NodeGraphState, NodePorts, TypedDrop,
    VariableScrollState,
};
pub use pickers::{Date, Time};
pub use widgets::{required_error, ButtonVariant, CheckState};
pub use widgets::{InputFilter, ScrollAreaState};

/// Persistent position and focus for one fixed-height [virtual scroll list](Ui::virtual_scroll).
#[derive(Debug)]
pub struct ScrollController {
    row_height: f32,
    offset: f64,
    pending_delta: f64,
    pending_row: Option<usize>,
    focused_row: Option<(NodeId, u64, usize)>,
}

impl ScrollController {
    /// Creates a controller for rows of a fixed height in pixels.
    ///
    /// Panics if the row height is not finite and positive.
    pub fn new(row_height: f32) -> Self {
        assert!(row_height.is_finite() && row_height > 0.0);
        Self {
            row_height,
            offset: 0.0,
            pending_delta: 0.0,
            pending_row: None,
            focused_row: None,
        }
    }
    /// Requests that the next view reveal a row by index.
    pub fn scroll_to_row(&mut self, index: usize) {
        self.pending_row = Some(index);
    }
    /// Scrolls by a pixel delta on the next view. Positive moves down.
    pub fn scroll_by(&mut self, px: f32) {
        if px.is_finite() {
            self.pending_delta += f64::from(px) / f64::from(self.row_height);
        }
    }
    /// Height of each row in logical pixels.
    pub fn row_height(&self) -> f32 {
        self.row_height
    }
    /// Updates the row height in logical pixels (must be finite and positive).
    pub fn set_row_height(&mut self, row_height: f32) {
        if row_height.is_finite() && row_height > 0.0 {
            self.row_height = row_height;
        }
    }
    /// Current scroll position as a `0.0..=1.0` fraction of scrollable range.
    pub fn scroll_fraction(&self, total: usize, visible: usize) -> f32 {
        let max_off = total.saturating_sub(visible);
        if max_off == 0 {
            0.0
        } else {
            (self.offset / max_off as f64).clamp(0.0, 1.0) as f32
        }
    }
    /// Sets the scroll position directly from a `0.0..=1.0` fraction.
    pub fn set_scroll_fraction(&mut self, frac: f32, total: usize, visible: usize) {
        let max_off = total.saturating_sub(visible) as f64;
        self.offset = if frac.is_finite() {
            f64::from(frac.clamp(0.0, 1.0)) * max_off
        } else {
            0.0
        };
        self.pending_delta = 0.0;
        self.pending_row = None;
    }
    /// Index of the first row on the last view, or zero when empty.
    pub fn first_visible_row(&self) -> usize {
        self.offset as usize
    }
    /// Advances `offset` by wheel/pending deltas and reveals any pending row,
    /// returning the clamped visible row range for `page` rows.
    pub(crate) fn resolve_visible_range(
        &mut self,
        total: usize,
        page: usize,
        wheel_px: f32,
    ) -> std::ops::Range<usize> {
        if total == 0 || page == 0 {
            self.offset = 0.0;
            self.pending_delta = 0.0;
            self.pending_row = None;
            return 0..0;
        }
        let page = page.min(total);
        if wheel_px != 0.0 && wheel_px.is_finite() {
            self.pending_delta += f64::from(wheel_px) / f64::from(self.row_height);
        }
        let delta = std::mem::take(&mut self.pending_delta);
        let max_off = (total - page) as f64;
        self.offset = (self.offset + delta).clamp(0.0, max_off);
        if let Some(row) = self.pending_row.take() {
            self.reveal(row.min(total - 1), page);
            self.offset = self.offset.clamp(0.0, max_off);
        }
        let first = self.first_visible_row().min(total - page);
        first..(first + page)
    }
    fn reveal(&mut self, index: usize, page: usize) {
        let first = self.first_visible_row();
        if index < first {
            self.offset = index as f64;
        } else if index - first >= page {
            self.offset = (index + 1 - page) as f64;
        }
    }
}

fn visible_rows(total: usize, start: f64, end: f64) -> std::ops::Range<usize> {
    (start.floor() as usize)..((end.ceil() as usize).min(total))
}

/// Everything the platform reports for one frame: pointer, keys, text and assistive-technology actions. `Default` is an idle frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameInput {
    /// Pointer position, or `None` when the pointer is outside the window.
    pub mouse: Option<Point>,
    /// Primary mouse button pressed this frame (edge, not held). Hit-testing uses last
    /// frame's laid-out rects, available before the view runs.
    pub click_edge: bool,
    /// Secondary (right) mouse button pressed this frame.
    pub right_click: bool,
    /// Middle mouse button pressed this frame.
    pub middle_click: bool,
    /// Multi-click count for `click_edge` (`1` single, `2` double, `3` triple; `0` when unspecified).
    pub click_count: u8,
    /// Pointer currently held down (slider drags, etc.).
    pub mouse_down: bool,
    /// Horizontal wheel movement in logical pixels; positive scrolls right.
    pub scroll_x: f32,
    /// Vertical wheel movement in logical pixels; positive scrolls down.
    pub scroll_y: f32,
    /// Text typed this frame, inserted at the cursor of the focused field.
    pub text: String,
    /// Backspace was pressed this frame.
    pub backspace: bool,
    /// Clipboard paste payload for this frame (platform-filled, e.g. Ctrl+V).
    pub paste: Option<String>,
    /// IME pre-edit composition string (display only until commit).
    pub ime_composition: Option<String>,
    /// The IME's caret inside `ime_composition`, as a byte offset.
    pub ime_cursor: Option<usize>,
    /// IME committed string to insert at the cursor.
    pub ime_commit: Option<String>,
    /// Discrete key for this frame.
    pub key: Option<KeyAction>,
    /// True when `key` came from an OS auto-repeat event (held key).
    pub key_repeat: bool,
    /// Shift and word modifiers held with `key`, `backspace` or a click.
    pub mods: KeyMods,
    /// Full modifier state for application keyboard shortcuts.
    pub shortcut_mods: KeyModifiers,
    /// Lowercased character key pressed while a command or Alt modifier is held (e.g. `'s'` for Ctrl+S).
    pub shortcut_key: Option<char>,
    /// Function key pressed this frame (`1..=12` for `F1`..`F12`).
    pub function_key: Option<u8>,
    /// Select all, copy, cut, undo or redo shortcut.
    pub command: Option<EditCommand>,
    /// An assistive-technology Click action directed to a node by identity.
    pub access_click: Option<NodeId>,
    /// Set a widget's value from outside the pointer and keyboard path: a
    /// native control a host projects the widget onto, or an assistive
    /// technology's "set value" action. `text_input` takes `Text` and
    /// `slider` takes `Number` in `0.0..=1.0`; expandable controls take `Expanded`.
    pub access_value: Option<(NodeId, AccessValue)>,
}

/// Text colour (`0xRRGGBB`) of an empty text field's placeholder. Native
/// hosts use it to tell a placeholder from typed text in a snapshot.
pub const PLACEHOLDER_FG: u32 = 0x8a8a95;

/// A value for [`FrameInput::access_value`].
#[derive(Debug, Clone, PartialEq)]
pub enum AccessValue {
    /// New contents of a text field.
    Text(String),
    /// New position of a slider, `0.0..=1.0`.
    Number(f64),
    /// Requested open state for an expandable control.
    Expanded(bool),
    /// Scroll a virtual list by an item or a page.
    Scroll {
        /// True to move towards later rows.
        forward: bool,
        /// True to move by the number of rows in the viewport.
        page: bool,
    },
}

impl FrameInput {
    fn has_pointer_edge(&self) -> bool {
        self.click_edge
            || self.right_click
            || self.middle_click
            || self.scroll_x != 0.0
            || self.scroll_y != 0.0
    }
    fn has_access_action(&self) -> bool {
        self.access_click.is_some() || self.access_value.is_some()
    }
    fn needs_region_hit_test(&self) -> bool {
        self.has_pointer_edge() || self.mouse_down || self.has_access_action()
    }
    fn has_text_or_key(&self) -> bool {
        !self.text.is_empty()
            || self.backspace
            || self.paste.is_some()
            || self.ime_commit.is_some()
            || self.key.is_some()
            || self.command.is_some()
            || self.shortcut_key.is_some()
            || self.function_key.is_some()
    }
    /// One-shot input (clicks, keys, text, scroll, accessibility actions),
    /// as opposed to state that persists across frames (pointer position,
    /// held button, IME preedit).
    fn has_edge_events(&self) -> bool {
        self.has_pointer_edge() || self.has_text_or_key() || self.has_access_action()
    }
    /// Whether this frame carries any input beyond pointer position.
    pub fn has_events(&self) -> bool {
        self.has_edge_events() || self.mouse_down || self.ime_composition.is_some()
    }
}

pub(crate) fn rect_center(r: Rect) -> Point {
    Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0)
}

pub(crate) trait TextEditable {
    const MULTILINE_TYPED: bool;
    const MULTILINE_PASTE: bool;
    fn editable(&self) -> bool {
        true
    }
    fn select_all(&mut self);
    fn copy(&self) -> Option<String>;
    fn cut(&mut self) -> Option<String>;
    fn undo(&mut self) -> bool;
    fn redo(&mut self) -> bool;
    fn handle_key(&mut self, k: KeyAction, mods: KeyMods) -> bool;
    fn backspace(&mut self, word: bool) -> bool;
    fn insert(&mut self, s: &str) -> bool;
    fn paste(&mut self, s: &str) -> bool;
}

/// Elm architecture (from Iced). `view` may both return widget responses for
/// direct mutation (egui style) and queue messages via `*_msg` widgets which
/// the app drains into `update` after the view (Iced style).
///
/// Ordering contract (important when mixing both styles in one view):
/// all queued `Msg`s execute **after the entire view closure completes**, in
/// queue order. Inline mutations made during the view (e.g.
/// `ui.text_input(&mut model.name, ...)`) are therefore already visible to
/// `update` in the same frame. Don't queue a message expecting state from
/// *before* an inline mutation that precedes it in the same view — or record
/// the value you need inside the message itself.
///
/// Widget responses (`button().clicked()` etc.) hit-test against **last
/// frame's laid-out rects**, which are known before the view runs: a click
/// on a widget that first appears this frame registers next frame
/// (one-frame latency for newly-created widgets only).
///
/// `update` returns a [`Task`] for side effects (file or network I/O,
/// timers, background work); their results come back to `update` as more
/// messages. Return [`Task::none()`] when there is nothing to do. Each
/// frame, messages from finished effects, timers and subscriptions go through
/// `update` first, before the view; after each batch of updates,
/// [`subscription`](Self::subscription) is asked again.
pub trait Program {
    /// Application state.
    type Model;
    /// Messages emitted by `*_msg` widgets and handled in [`update`](Program::update).
    type Msg: Clone;
    /// Applies one message to the model and returns the side effects to run.
    fn update(model: &mut Self::Model, msg: Self::Msg) -> Task<Self::Msg>;
    /// Builds the UI for the current model.
    fn view(model: &mut Self::Model, ui: &mut Ui<'_, Self::Msg>);
    /// Long-lived message sources, such as a clock tick, that should run
    /// while the model is in its current state. Called after every `update`;
    /// see [`Subscription`].
    fn subscription(_model: &Self::Model) -> Subscription<Self::Msg> {
        Subscription::none()
    }
    /// Observe the completed frame, including skipped frames. Model changes
    /// made here can be shown on the next frame with `App::wake_in`.
    fn after_frame(_app: &mut App<Self>, _input: &FrameInput)
    where
        Self: Sized,
    {
    }
}

/// A signal bound to a retained node: the fine-grained reactivity path.
/// Unlike `signal.get()` reads in the view, bindings mutate the node in
/// place after the view (before hashing), so a signal change alone —
/// with an otherwise identical view — still produces correct damage.
#[derive(Clone)]
pub enum BoundValue {
    /// Text of a label.
    Text(Signal<String>),
    /// Value of a slider.
    Number(Signal<f64>),
    /// State of a checkbox.
    Bool(Signal<bool>),
    /// Derived text recomputed each frame from captured state (Teksilo
    /// `Signal::map`-style): applied pre-hash like other bindings.
    DerivedText(Rc<dyn Fn() -> String>),
}

#[derive(Clone, Copy)]
struct LocSlot {
    ptr: usize,
    lh: u64,
    kind: u8,
    ord: u32,
    base_lh: u64,
}
impl LocSlot {
    const EMPTY: Self = Self {
        ptr: 0,
        lh: 0,
        kind: 0,
        ord: 0,
        base_lh: 0,
    };
}

/// One open container frame on `Ui`'s stack. Stores an inline small-table of
/// call-site location slots for the first 8 distinct call sites inside this
/// container so normal containers never touch the overflow HashMap or recompute
/// `location_hash` on repeated iterations.
#[derive(Clone, Copy)]
pub(crate) struct UiFrame {
    arena_idx: usize,
    parent_id: NodeId,
    inline: [LocSlot; 4],
    inline_len: u8,
}
impl UiFrame {
    #[inline(always)]
    fn new(arena_idx: usize, parent_id: NodeId) -> Self {
        Self {
            arena_idx,
            parent_id,
            inline: [LocSlot::EMPTY; 4],
            inline_len: 0,
        }
    }
}

/// Containers nested deeper than this are laid out flat.
const MAX_NESTING: usize = 100;

/// Reusable frame stack that avoids zeroing the 256-byte `inline` slot array on
/// every container push once capacity is warm.
#[derive(Default)]
pub(crate) struct UiFrameStack {
    frames: Vec<UiFrame>,
    len: usize,
}
impl UiFrameStack {
    fn with_capacity(cap: usize) -> Self {
        Self {
            frames: Vec::with_capacity(cap),
            len: 0,
        }
    }
    #[inline(always)]
    fn clear(&mut self) {
        self.len = 0;
    }
    #[inline(always)]
    fn push_frame(&mut self, arena_idx: usize, parent_id: NodeId) {
        if self.len < self.frames.len() {
            let f = &mut self.frames[self.len];
            f.arena_idx = arena_idx;
            f.parent_id = parent_id;
            f.inline_len = 0;
        } else {
            self.frames.push(UiFrame::new(arena_idx, parent_id));
        }
        self.len += 1;
    }
    #[inline(always)]
    pub(crate) fn pop(&mut self) {
        debug_assert!(self.len > 0);
        self.len -= 1;
    }
    #[inline(always)]
    pub(crate) fn last(&self) -> Option<&UiFrame> {
        self.len.checked_sub(1).and_then(|i| self.frames.get(i))
    }
    #[inline(always)]
    pub(crate) fn last_mut(&mut self) -> Option<&mut UiFrame> {
        self.len.checked_sub(1).and_then(|i| self.frames.get_mut(i))
    }
    #[inline(always)]
    pub(crate) fn iter(&self) -> std::slice::Iter<'_, UiFrame> {
        self.frames[..self.len].iter()
    }
}
impl std::ops::Index<usize> for UiFrameStack {
    type Output = UiFrame;
    #[inline(always)]
    fn index(&self, index: usize) -> &UiFrame {
        &self.frames[..self.len][index]
    }
}

type NativeTextBinding = (String, bool, bool);

#[derive(Clone, Copy)]
enum PrevNodesRef<'a> {
    Full(&'a [Node]),
    Compact(&'a [PrevNode]),
}

impl<'a> PrevNodesRef<'a> {
    #[inline(always)]
    fn len(&self) -> usize {
        match self {
            Self::Full(s) => s.len(),
            Self::Compact(s) => s.len(),
        }
    }
    #[inline(always)]
    fn id_at(&self, i: usize) -> NodeId {
        match self {
            Self::Full(s) => s[i].id,
            Self::Compact(s) => s[i].id,
        }
    }
    #[inline(always)]
    fn kind_at(&self, i: usize) -> Kind {
        match self {
            Self::Full(s) => s[i].kind,
            Self::Compact(s) => s[i].kind(),
        }
    }
    #[inline(always)]
    fn style_at(&self, i: usize) -> StyleId {
        match self {
            Self::Full(s) => s[i].style,
            Self::Compact(s) => s[i].style(),
        }
    }
    #[inline(always)]
    fn is_inline_link_at(&self, i: usize) -> bool {
        match self {
            Self::Full(s) => s[i].is_inline_link(),
            Self::Compact(s) => s[i].is_inline_link(),
        }
    }
    #[inline(always)]
    fn first_child_at(&self, i: usize) -> Option<usize> {
        match self {
            Self::Full(s) => s[i].first_child(),
            Self::Compact(s) => s[i].first_child(),
        }
    }
    #[inline(always)]
    fn next_sibling_at(&self, i: usize) -> Option<usize> {
        match self {
            Self::Full(s) => s[i].next_sibling(),
            Self::Compact(s) => s[i].next_sibling(),
        }
    }
}

enum PrevRects<'a> {
    Map(&'a FastMap<NodeId, Rect>),
    Lazy {
        cell: &'a std::cell::OnceCell<FastMap<NodeId, Rect>>,
        nodes: PrevNodesRef<'a>,
        rects: &'a [Rect],
        extra: &'a [(NodeId, Rect)],
        linear_probes: std::cell::Cell<u8>,
    },
}

impl PrevRects<'_> {
    #[inline]
    fn prev_nodes_ref(&self) -> Option<PrevNodesRef<'_>> {
        match self {
            Self::Lazy { nodes, .. } => Some(*nodes),
            Self::Map(_) => None,
        }
    }
    #[inline]
    fn get(&self, id: NodeId) -> Option<Rect> {
        match self {
            Self::Map(m) => m.get(&id).copied(),
            Self::Lazy {
                cell,
                nodes,
                rects,
                extra,
                linear_probes,
            } => {
                let found = if rects.is_empty() {
                    None
                } else if let Some(map) = cell.get() {
                    map.get(&id).copied()
                } else if rects.len() <= 24 || (rects.len() <= 1024 && linear_probes.get() < 4) {
                    linear_probes.set(linear_probes.get().saturating_add(1));
                    let n = nodes.len().min(rects.len());
                    (0..n)
                        .rev()
                        .find_map(|i| (nodes.id_at(i) == id).then_some(rects[i]))
                } else {
                    cell.get_or_init(|| {
                        let n = nodes.len().min(rects.len());
                        let mut m = FastMap::with_capacity_and_hasher(n, BuildFastHasher);
                        for i in 0..n {
                            m.insert(nodes.id_at(i), rects[i]);
                        }
                        m
                    })
                    .get(&id)
                    .copied()
                };
                if found.is_some() || extra.is_empty() {
                    return found;
                }
                extra
                    .iter()
                    .rev()
                    .find(|&&(nid, _)| nid == id)
                    .map(|&(_, r)| r)
            }
        }
    }
}

/// User accessibility and display preferences (OS dark/contrast/motion/text scale).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct A11yPrefs {
    /// Prefer instant snaps over springs/transitions.
    pub reduced_motion: bool,
    /// Prefer higher-contrast borders and foreground colors.
    pub high_contrast: bool,
    /// User text scaling multiplier (`1.0` = default).
    pub text_scale: f32,
}

impl Default for A11yPrefs {
    fn default() -> Self {
        Self {
            reduced_motion: false,
            high_contrast: false,
            text_scale: 1.0,
        }
    }
}

impl A11yPrefs {
    /// Scales `base` font size by `text_scale` (clamped to finite `0.5..=4.0`).
    #[inline]
    pub fn scaled_font_size(self, base: f32) -> f32 {
        let scale = if self.text_scale.is_finite() {
            self.text_scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        base * scale
    }
}

/// How an image fits inside its destination box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageFit {
    /// Stretch to fill the box.
    #[default]
    Fill,
    /// Scale uniformly to fit inside the box without cropping.
    Contain,
    /// Scale uniformly to cover the entire box (cropping overflow).
    Cover,
}

impl ImageFit {
    /// Computes the drawn rectangle for an image of natural size `(src_w, src_h)`
    /// inside `dst`. Returns `dst` if dimensions are zero or non-finite.
    pub fn compute_rect(self, src_w: f32, src_h: f32, dst: Rect) -> Rect {
        if !(src_w.is_finite()
            && src_h.is_finite()
            && src_w > 0.0
            && src_h > 0.0
            && dst.w.is_finite()
            && dst.h.is_finite())
            || dst.w <= 0.0
            || dst.h <= 0.0
        {
            return dst;
        }
        match self {
            Self::Fill => dst,
            Self::Contain => {
                let s = (dst.w / src_w).min(dst.h / src_h);
                let (w, h) = (src_w * s, src_h * s);
                Rect::new(dst.x + (dst.w - w) * 0.5, dst.y + (dst.h - h) * 0.5, w, h)
            }
            Self::Cover => {
                let s = (dst.w / src_w).max(dst.h / src_h);
                let (w, h) = (src_w * s, src_h * s);
                Rect::new(dst.x + (dst.w - w) * 0.5, dst.y + (dst.h - h) * 0.5, w, h)
            }
        }
    }
}

/// Compact accessibility state bitflags + politeness (2 bytes total).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct AccessState {
    bits: u16,
}

impl AccessState {
    const CHECKED_SHIFT: u16 = 0;
    const CHECKED_MIXED: u16 = 1 << 2;
    const SCROLLABLE: u16 = 1 << 3;
    const RADIO_GROUP: u16 = 1 << 4;
    const EXPANDED_SHIFT: u16 = 5;
    const SELECTED_SHIFT: u16 = 7;
    const INVALID: u16 = 1 << 9;
    const REQUIRED: u16 = 1 << 10;
    const LIVE_SHIFT: u16 = 11;
    const HANDLES_PAGE_KEYS: u16 = 1 << 13;

    fn handles_page_keys(self) -> bool {
        self.bits & Self::HANDLES_PAGE_KEYS != 0
    }

    #[inline(always)]
    fn get_opt_bool(self, shift: u16) -> Option<bool> {
        match (self.bits >> shift) & 0b11 {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }

    #[inline(always)]
    fn set_opt_bool(&mut self, shift: u16, v: bool) {
        self.bits = (self.bits & !(0b11 << shift)) | ((1 + u16::from(v)) << shift);
    }

    #[inline(always)]
    fn checked(self) -> Option<bool> {
        self.get_opt_bool(Self::CHECKED_SHIFT)
    }
    #[inline(always)]
    fn set_checked(&mut self, v: bool) {
        self.set_opt_bool(Self::CHECKED_SHIFT, v);
    }
    #[inline(always)]
    fn checked_mixed(self) -> bool {
        self.bits & Self::CHECKED_MIXED != 0
    }
    #[inline(always)]
    fn set_checked_mixed(&mut self, v: bool) {
        if v {
            self.bits |= Self::CHECKED_MIXED;
        } else {
            self.bits &= !Self::CHECKED_MIXED;
        }
    }
    #[cfg(feature = "accesskit")]
    #[inline(always)]
    fn scrollable(self) -> bool {
        self.bits & Self::SCROLLABLE != 0
    }
    #[inline(always)]
    fn set_scrollable(&mut self, v: bool) {
        if v {
            self.bits |= Self::SCROLLABLE;
        } else {
            self.bits &= !Self::SCROLLABLE;
        }
    }
    #[cfg(feature = "web")]
    #[inline(always)]
    fn radio_group(self) -> bool {
        self.bits & Self::RADIO_GROUP != 0
    }
    #[inline(always)]
    fn set_radio_group(&mut self, v: bool) {
        if v {
            self.bits |= Self::RADIO_GROUP;
        } else {
            self.bits &= !Self::RADIO_GROUP;
        }
    }
    #[inline(always)]
    fn expanded(self) -> Option<bool> {
        self.get_opt_bool(Self::EXPANDED_SHIFT)
    }
    #[inline(always)]
    fn set_expanded(&mut self, v: bool) {
        self.set_opt_bool(Self::EXPANDED_SHIFT, v);
    }
    #[inline(always)]
    fn selected(self) -> Option<bool> {
        self.get_opt_bool(Self::SELECTED_SHIFT)
    }
    #[inline(always)]
    fn set_selected(&mut self, v: bool) {
        self.set_opt_bool(Self::SELECTED_SHIFT, v);
    }
    #[inline(always)]
    fn invalid(self) -> bool {
        self.bits & Self::INVALID != 0
    }
    #[inline(always)]
    fn set_invalid(&mut self, v: bool) {
        if v {
            self.bits |= Self::INVALID;
        } else {
            self.bits &= !Self::INVALID;
        }
    }
    #[inline(always)]
    fn required(self) -> bool {
        self.bits & Self::REQUIRED != 0
    }
    #[inline(always)]
    fn set_required(&mut self, v: bool) {
        if v {
            self.bits |= Self::REQUIRED;
        } else {
            self.bits &= !Self::REQUIRED;
        }
    }
    #[inline(always)]
    fn live(self) -> irui_core::tree::AccessLive {
        match (self.bits >> Self::LIVE_SHIFT) & 0b11 {
            1 => irui_core::tree::AccessLive::Polite,
            2 => irui_core::tree::AccessLive::Assertive,
            _ => irui_core::tree::AccessLive::Off,
        }
    }
    #[inline(always)]
    fn set_live(&mut self, live: irui_core::tree::AccessLive) {
        let code = match live {
            irui_core::tree::AccessLive::Off => 0u16,
            irui_core::tree::AccessLive::Polite => 1u16,
            irui_core::tree::AccessLive::Assertive => 2u16,
        };
        self.bits = (self.bits & !(0b11 << Self::LIVE_SHIFT)) | (code << Self::LIVE_SHIFT);
    }
}

const _: () = assert!(std::mem::size_of::<AccessState>() == 2);

/// The view builder passed to [`Program::view`]: call widget methods in order to build this frame's tree.
pub struct Ui<'a, M> {
    arena: &'a mut Arena<Node>,
    styles: &'a mut StyleTable,
    carets: &'a mut CaretTable,
    scroll_offsets: &'a mut ScrollOffsetTable,
    interner: &'a mut Interner,
    prev_rects: PrevRects<'a>,
    input: &'a FrameInput,
    needs_region_hit_test: bool,
    viewport: Option<Size>,
    pub(crate) scale_factor: f32,
    customs: &'a mut WidgetRegistry,
    access: &'a mut FastMap<NodeId, AccessInfo>,
    access_state: FastMap<NodeId, AccessState>,
    access_numeric: FastMap<NodeId, (f64, f64, f64, f64)>,
    native_text: Option<FastMap<NodeId, NativeTextBinding>>,
    pub(crate) capture: &'a mut Option<NodeId>,
    bindings: &'a mut Vec<(NodeId, BoundValue)>,
    signal_column: SignalColumn,
    motions: &'a mut Vec<(u64, Spring)>,
    pub(crate) focus: &'a mut Option<NodeId>,
    prev_focus: Option<NodeId>,
    pub(crate) focus_target: Option<NodeId>,
    requested_focus: Option<NodeId>,
    pub(crate) focusables: &'a mut Vec<NodeId>,
    focused_button: Option<usize>,
    /// A focused checkbox, radio or slider, to be highlighted.
    focused_control: Option<usize>,
    memo: &'a mut MemoCache,
    lazy_slots: Vec<u32>,
    built_regions: Vec<u32>,
    lazy_node_delta: usize,
    allow_lazy_memo: bool,
    prev_arena_nodes: &'a [Node],
    prev_arena_rects: &'a [Rect],
    prev_arena_epoch: u64,
    cur_arena_epoch: u64,
    /// Topmost interactive control under the pointer on a `click_edge` frame,
    /// respecting paint order, container clips, and an active modal.
    click_winner: Option<NodeId>,
    label_theme_text: Color,
    label_style_id: StyleId,
    label_style_hash: u64,
    button_theme_key: (Color, Color, u32),
    button_style_id: StyleId,
    button_style_hash: u64,
    loc_counts: FastMap<(NodeId, u64, u8), u32>,
    fmt_buf: String,
    stack: UiFrameStack,
    region_depth: usize,
    region_nested_buf: Vec<NodeId>,
    next_key: Option<u64>,
    next_motion: Option<(u64, Spring)>,
    context: &'a Option<Box<dyn Any + Send>>,
    /// Messages queued by widgets this frame, drained into [`Program::update`] after the view.
    pub pending: Vec<M>,
    /// Node ids whose paint must be damaged this frame even if their
    /// structural hash is unchanged (custom-widget internal state changes).
    pub force_damage: Vec<NodeId>,
    pub(crate) ext: widgets::WidgetState,
    edit_states: irui_core::HiddenEditCache<EditState>,
    clipboard_out: Option<String>,
    ime_area: Option<Rect>,
    text_cache: Option<&'a TextCache>,
    exit_requested: bool,
}

#[inline(always)]
fn location_hash(loc: &'static std::panic::Location<'static>) -> u64 {
    mix_u64(
        loc.file().as_ptr() as usize as u64,
        ((loc.line() as u64) << 32) | loc.column() as u64,
    )
}

/// A buffer a text widget edits, plus how it behaves.
trait EditTarget: TextBuffer {
    /// Enter inserts a newline, Up/Down move between lines.
    const MULTILINE: bool;
    /// The buffer's own caret, for types that carry one.
    fn caret(&self) -> Option<usize> {
        None
    }
    fn set_caret(&mut self, _at: usize) {}
}

impl EditTarget for String {
    const MULTILINE: bool = false;
}

/// `text_area`'s view of a `String`: same buffer, multi-line behaviour.
struct Area<'s>(&'s mut String);
impl TextBuffer for Area<'_> {
    fn text(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed(self.0)
    }
    fn replace(&mut self, range: std::ops::Range<usize>, with: &str) {
        self.0.replace_range(range, with);
    }
}
impl EditTarget for Area<'_> {
    const MULTILINE: bool = true;
}

impl EditTarget for TextEditor {
    const MULTILINE: bool = true;
    fn caret(&self) -> Option<usize> {
        Some(self.cursor)
    }
    fn set_caret(&mut self, at: usize) {
        self.cursor = at;
    }
}

#[cfg(feature = "rope")]
impl EditTarget for irui_layout::rope_editor::RopeEditor {
    const MULTILINE: bool = true;
    fn caret(&self) -> Option<usize> {
        Some(self.cursor)
    }
    fn set_caret(&mut self, at: usize) {
        self.cursor = at;
    }
}

/// Caret stops: grapheme clusters with the `grapheme` feature, else chars.
struct Seg;
impl Segmenter for Seg {
    fn prev(&self, text: &str, at: usize) -> usize {
        #[cfg(feature = "grapheme")]
        return irui_layout::grapheme::prev_grapheme_boundary(text, at);
        #[cfg(not(feature = "grapheme"))]
        irui_core::text_edit::CharSegmenter.prev(text, at)
    }
    fn next(&self, text: &str, at: usize) -> usize {
        #[cfg(feature = "grapheme")]
        return irui_layout::grapheme::next_grapheme_boundary(text, at);
        #[cfg(not(feature = "grapheme"))]
        irui_core::text_edit::CharSegmenter.next(text, at)
    }
}

/// One `•` per character, for password fields (3 bytes each in UTF-8).
fn mask_chars(s: &str) -> String {
    "•".repeat(s.chars().count())
}

/// Byte offset of `byte` in `real` expressed in its masked drawing.
fn mask_byte(real: &str, byte: usize) -> usize {
    real[..byte.min(real.len())].chars().count() * "•".len()
}

/// Char index of `drawn` (a masked drawing of `real`) as a byte offset in
/// `real`.
fn unmask_byte(real: &str, drawn: &str) -> usize {
    let n = drawn.chars().count();
    real.char_indices()
        .nth(n)
        .map_or(real.len(), |(byte, _)| byte)
}

/// Measures field text exactly like the scene builder does.
fn field_measure<'a>(cache: Option<&'a TextCache>, style: &Style) -> impl Fn(&str) -> Size + 'a {
    let sys = cache.and_then(|c| c.system());
    let fs = style.font_size;
    let (bold, italic) = (style.text.bold, style.text.italic);
    move |s: &str| {
        sys.map_or_else(
            || measure_text_size(s, fs),
            |system| {
                if system.has_styled_shaping() {
                    system.measure_styled(s, fs, bold, italic)
                } else {
                    system.measure(s, fs)
                }
            },
        )
    }
}

/// Keep what a field can hold: single-line fields turn line breaks into
/// spaces; every field drops other control characters except tabs.
fn sanitize(s: &str, multiline: bool) -> std::borrow::Cow<'_, str> {
    let keep = |c: char| c == '\t' || (c == '\n' && multiline) || !c.is_control();
    if s.chars().all(keep) {
        return std::borrow::Cow::Borrowed(s);
    }
    let s = s.replace("\r\n", "\n");
    std::borrow::Cow::Owned(
        s.chars()
            .filter_map(|c| match c {
                '\n' | '\r' if !multiline => Some(' '),
                '\r' => Some('\n'),
                c if keep(c) => Some(c),
                _ => None,
            })
            .collect(),
    )
}

impl<'a, M> Ui<'a, M> {
    /// Builds one view. Pass the last view's focusable IDs in `focusables`
    /// alongside its rectangles. The constructor resolves focus from them and
    /// clears the list for this view to repopulate.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        arena: &'a mut Arena<Node>,
        styles: &'a mut StyleTable,
        carets: &'a mut CaretTable,
        scroll_offsets: &'a mut ScrollOffsetTable,
        interner: &'a mut Interner,
        prev_rects: &'a FastMap<NodeId, Rect>,
        input: &'a FrameInput,
        customs: &'a mut WidgetRegistry,
        access: &'a mut FastMap<NodeId, AccessInfo>,
        capture: &'a mut Option<NodeId>,
        bindings: &'a mut Vec<(NodeId, BoundValue)>,
        motions: &'a mut Vec<(u64, Spring)>,
        context: &'a Option<Box<dyn Any + Send>>,
        focus: &'a mut Option<NodeId>,
        focusables: &'a mut Vec<NodeId>,
        memo: &'a mut MemoCache,
        root: usize,
    ) -> Self {
        Self::new_inner(
            arena,
            styles,
            carets,
            scroll_offsets,
            interner,
            PrevRects::Map(prev_rects),
            input,
            customs,
            access,
            capture,
            bindings,
            motions,
            context,
            focus,
            focusables,
            &[],
            memo,
            root,
            UiFrameStack::default(),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_inner(
        arena: &'a mut Arena<Node>,
        styles: &'a mut StyleTable,
        carets: &'a mut CaretTable,
        scroll_offsets: &'a mut ScrollOffsetTable,
        interner: &'a mut Interner,
        prev_rects: PrevRects<'a>,
        input: &'a FrameInput,
        customs: &'a mut WidgetRegistry,
        access: &'a mut FastMap<NodeId, AccessInfo>,
        capture: &'a mut Option<NodeId>,
        bindings: &'a mut Vec<(NodeId, BoundValue)>,
        motions: &'a mut Vec<(u64, Spring)>,
        context: &'a Option<Box<dyn Any + Send>>,
        focus: &'a mut Option<NodeId>,
        focusables: &'a mut Vec<NodeId>,
        passive_focusables: &[NodeId],
        memo: &'a mut MemoCache,
        root: usize,
        mut stack: UiFrameStack,
        click_winner: Option<Option<NodeId>>,
    ) -> Self {
        let prev_focus = *focus;
        let clicked = input.mouse.filter(|_| input.click_edge).and_then(|pt| {
            if let Some(winner) = click_winner {
                winner.filter(|w| focusables.contains(w) && !passive_focusables.contains(w))
            } else {
                focusables.iter().rev().copied().find(|&id| {
                    !passive_focusables.contains(&id)
                        && prev_rects.get(id).is_some_and(|r| r.contains(pt))
                })
            }
        });
        let focus_target = if let Some(id) = clicked {
            Some(id)
        } else if matches!(input.key, Some(KeyAction::Tab | KeyAction::BackTab))
            && !focusables.is_empty()
        {
            let n = focusables.len();
            let cur = focus.and_then(|id| focusables.iter().position(|&e| e == id));
            let next = match (input.key, cur) {
                (Some(KeyAction::Tab), Some(i)) => (i + 1) % n,
                (Some(KeyAction::Tab), None) => 0,
                (Some(KeyAction::BackTab), Some(i)) => (i + n - 1) % n,
                _ => n - 1,
            };
            Some(focusables[next])
        } else {
            *focus
        };
        focusables.clear();
        let root_id = arena.get(root).id;
        stack.clear();
        stack.push_frame(root, root_id);
        let label_style_id = StyleId::DEFAULT;
        let label_theme_text = Style::DEFAULT_FG;
        let label_style_hash = styles.hash_of(label_style_id);
        Self {
            arena,
            styles,
            carets,
            scroll_offsets,
            interner,
            prev_rects,
            input,
            needs_region_hit_test: input.needs_region_hit_test(),
            viewport: None,
            scale_factor: 1.0,
            customs,
            access,
            access_state: FastMap::default(),
            access_numeric: FastMap::default(),
            native_text: None,
            capture,
            bindings,
            signal_column: SignalColumn::default(),
            motions,
            focus,
            prev_focus,
            focus_target,
            requested_focus: None,
            focusables,
            focused_button: None,
            focused_control: None,
            memo,
            lazy_slots: Vec::new(),
            built_regions: Vec::new(),
            lazy_node_delta: 0,
            allow_lazy_memo: false,
            prev_arena_nodes: &[],
            prev_arena_rects: &[],
            prev_arena_epoch: 0,
            cur_arena_epoch: 0,
            click_winner: click_winner.flatten(),
            label_theme_text,
            label_style_id,
            label_style_hash,
            button_theme_key: (Color::TRANSPARENT, Color::TRANSPARENT, u32::MAX),
            button_style_id: StyleId::DEFAULT,
            button_style_hash: 0,
            loc_counts: FastMap::default(),
            fmt_buf: String::new(),
            stack,
            region_depth: 0,
            region_nested_buf: Vec::new(),
            next_key: None,
            next_motion: None,
            context,
            pending: Vec::new(),
            force_damage: Vec::new(),
            ext: Default::default(),
            edit_states: irui_core::HiddenEditCache::default(),
            clipboard_out: None,
            ime_area: None,
            text_cache: None,
            exit_requested: false,
        }
    }

    /// Ask the host runner to close the window and exit cleanly after this frame.
    ///
    /// Supported by the windowed GPU/CPU runners (`winit`), the terminal runner
    /// (`run_tui`), and the native Win32 host (`run_native`).
    pub fn request_exit(&mut self) {
        self.exit_requested = true;
    }

    #[inline(always)]
    fn push_frame(&mut self, idx: usize) {
        let id = self.arena.get(idx).id;
        self.stack.push_frame(idx, id);
    }
    /// Give the *next* widget created an explicit identity key: its node id
    /// is derived from the key instead of sibling position, so it stays
    /// stable when siblings are inserted/removed around it (dynamic lists).
    pub fn key(&mut self, key: u64) {
        self.next_key = Some(key);
    }
    /// Animate the *next* widget's rect toward its layout target with a
    /// spring (blit-style motion): layout still solves the target rect each
    /// frame; the springs (fixed 1/60 step per frame) interpolate the
    /// rendered rect from last frame's. The app schedules frames while a
    /// spring is moving. A new or reintroduced key snaps to its target.
    pub fn motion(&mut self, key: u64, spring: Spring) {
        self.next_motion = Some((key, spring));
    }
    pub(crate) fn inline_width(&self) -> f32 {
        let parent = self
            .arena
            .get(self.stack.last().expect("UI root").arena_idx);
        let style = self.styles.get(parent.style);
        let viewport = self.viewport.map_or(640.0, |size| size.w);
        let width = style.width.unwrap_or(viewport);
        let width = style.max_width.map_or(width, |max| width.min(max));
        (width - style.padding.horizontal()).max(1.0)
    }

    pub(crate) fn inline_measure(&self, text: &str, style: &Style) -> f32 {
        let size = style.font_size;
        self.text_cache.map_or_else(
            || measure_text_size(text, size).w,
            |cache| {
                if let Some(system) = cache.system().filter(|system| {
                    (style.text.bold || style.text.italic) && system.has_styled_shaping()
                }) {
                    system
                        .measure_styled(text, size, style.text.bold, style.text.italic)
                        .w
                } else {
                    cache.measure_any(text, size)
                }
            },
        )
    }

    pub(crate) fn inline_link_id(&self, span: usize) -> NodeId {
        let root = self.stack.last().expect("rich label root").parent_id;
        mix_u64(mix_u64(root, 0x7269_6368_6c69_6e6b), span as u64)
    }

    pub(crate) fn inline_link_fragment(
        &mut self,
        link: NodeId,
        name: Option<&str>,
        text: &str,
        mut style: Style,
    ) -> bool {
        if self.focus_state_for(link).0 {
            style.fg = self.theme().focus;
            style.text.underline = true;
        }
        let idx = self.push_node(Kind::Label, text, style, 0.0, false);
        let node = self.arena.get_mut(idx);
        node.mark_inline_link();
        if name.is_some() {
            node.id = link;
        }
        let id = node.id;
        if let Some(name) = name {
            self.set_access(id, AccessRole::Link, name);
        }
        self.activated(id)
    }

    pub(crate) fn inline_link_key(&mut self, id: NodeId) -> bool {
        self.key_activated(id)
    }

    /// Current viewport when the view is driven by an `App`.
    pub fn viewport(&self) -> Option<Size> {
        self.viewport
    }
    /// Typed ambient context set via `App::set_context` (blit-style `C`
    /// context, without the generic threading): theme/services lookup.
    pub fn context<T: Any>(&self) -> Option<&T> {
        self.context.as_deref().and_then(|b| b.downcast_ref())
    }
    #[inline]
    pub(crate) fn prev_rect(&self, id: NodeId) -> Option<Rect> {
        self.prev_rects.get(id)
    }
    #[inline]
    fn pointer_in(&self, id: NodeId) -> bool {
        self.input
            .mouse
            .is_some_and(|m| self.prev_rect(id).is_some_and(|r| r.contains(m)))
    }
    #[inline]
    fn clicked_rect(&self, r: Rect) -> bool {
        self.input.click_edge && self.hovered_rect(r)
    }
    #[inline]
    pub(crate) fn activated(&self, id: NodeId) -> bool {
        (self.input.click_edge || self.input.access_click.is_some())
            && !self.blocked_by_modal()
            && (self.input.access_click == Some(id)
                || (self.input.click_edge
                    && self.input.mouse.is_some()
                    && self.prev_rect(id).is_some_and(|r| self.hovered_rect(r))
                    && self.click_winner.is_none_or(|w| {
                        w == id
                            || self
                                .prev_rects
                                .prev_nodes_ref()
                                .is_some_and(|nodes| is_ancestor(nodes, w, id))
                    })))
    }
    /// True if the application shortcut `mods + key` (case-insensitive ASCII
    /// character) was pressed this frame.
    pub fn shortcut(&self, mods: KeyModifiers, key: char) -> bool {
        self.input.shortcut_key == Some(key.to_ascii_lowercase())
            && self.input.shortcut_mods == mods
    }
    /// True if the platform command shortcut (`Cmd+key` on macOS, `Ctrl+key`
    /// elsewhere, without Shift or Alt) was pressed this frame.
    pub fn cmd_shortcut(&self, key: char) -> bool {
        self.shortcut(KeyModifiers::COMMAND, key)
    }
    /// True if function key `F1..=F12` was pressed this frame.
    pub fn function_key(&self, n: u8) -> bool {
        self.input.function_key == Some(n)
    }
    /// True if Escape was pressed this frame.
    pub fn escape_pressed(&self) -> bool {
        self.input.key == Some(KeyAction::Escape)
    }
    /// True if the widget made just before this call was right-clicked this frame.
    pub fn right_clicked_last(&self) -> bool {
        !self.blocked_by_modal()
            && self.input.right_click
            && self
                .last_node_id()
                .and_then(|id| self.prev_rect(id))
                .is_some_and(|r| self.hovered_rect(r))
    }
    /// True if the widget made just before this call was middle-clicked this frame.
    pub fn middle_clicked_last(&self) -> bool {
        !self.blocked_by_modal()
            && self.input.middle_click
            && self
                .last_node_id()
                .and_then(|id| self.prev_rect(id))
                .is_some_and(|r| self.hovered_rect(r))
    }
    /// True if the widget made just before this call was double-clicked this frame.
    pub fn double_clicked_last(&self) -> bool {
        !self.blocked_by_modal()
            && self.input.click_edge
            && self.input.click_count >= 2
            && self
                .last_node_id()
                .and_then(|id| self.prev_rect(id))
                .is_some_and(|r| self.hovered_rect(r))
    }
    /// True if the widget made just before this call is hovered by the pointer
    /// this frame (and not blocked by a modal or floating popup).
    pub fn hover_last(&self) -> bool {
        !self.blocked_by_modal()
            && self
                .last_node_id()
                .and_then(|id| self.prev_rect(id))
                .is_some_and(|r| self.hovered_rect(r))
    }
    /// Last frame's laid-out rectangle for `id`, if it existed.
    pub fn rect_of(&self, id: NodeId) -> Option<Rect> {
        self.prev_rect(id)
    }
    pub(crate) fn focus_state_for(&self, id: NodeId) -> (bool, bool, bool) {
        let has_focus = !self.blocked_by_modal() && self.focus_target == Some(id);
        let had_focus = self.prev_focus == Some(id);
        (has_focus, has_focus && !had_focus, !has_focus && had_focus)
    }
    /// Requests keyboard focus for the last widget if it accepts keyboard focus.
    /// The frame applies the last request after building the view.
    pub fn request_focus_last(&mut self) {
        if let Some(id) = self
            .last_node_id()
            .filter(|id| self.focusables.contains(id))
        {
            if self.blocked_by_modal() {
                return;
            }
            self.requested_focus = Some(id);
        }
    }
    /// Clears keyboard focus until the user or application moves it again.
    pub fn focus_clear(&mut self) {
        if let Some(id) = self.focus.take() {
            self.set_caret(id, None);
        }
        self.focus_target = None;
        self.requested_focus = None;
        self.focused_button = None;
        self.focused_control = None;
        self.ime_area = None;
        self.ext.suppress_autofocus = true;
    }
    /// True if the widget made just before this call has keyboard focus and
    /// Enter was pressed this frame.
    pub fn last_submitted(&self) -> bool {
        self.last_focused() && !self.input.key_repeat && self.input.key == Some(KeyAction::Enter)
    }
    pub(crate) fn register_page_key_consumer(&mut self, id: NodeId) {
        self.access_state.entry(id).or_default().bits |= AccessState::HANDLES_PAGE_KEYS;
    }

    pub(crate) fn set_access(&mut self, id: NodeId, role: AccessRole, label: impl Into<String>) {
        self.access.insert(
            id,
            AccessInfo {
                role,
                label: label.into(),
            },
        );
    }
    /// Export the expanded/collapsed state of a node to assistive tech and agents.
    pub fn set_access_expanded(&mut self, id: NodeId, expanded: bool) {
        self.access_state
            .entry(id)
            .or_default()
            .set_expanded(expanded);
    }
    /// Export the selected state of a tab, radio button or row to assistive tech and agents.
    pub fn set_access_selected(&mut self, id: NodeId, selected: bool) {
        self.access_state
            .entry(id)
            .or_default()
            .set_selected(selected);
    }
    /// Export the validation error state of a form control.
    pub fn set_access_invalid(&mut self, id: NodeId, invalid: bool) {
        self.access_state
            .entry(id)
            .or_default()
            .set_invalid(invalid);
    }
    /// Export whether a form control requires a value.
    pub fn set_access_required(&mut self, id: NodeId, required: bool) {
        self.access_state
            .entry(id)
            .or_default()
            .set_required(required);
    }
    /// Mark a node as a live region for screen-reader announcements.
    pub fn set_access_live(&mut self, id: NodeId, live: irui_core::tree::AccessLive) {
        self.access_state.entry(id).or_default().set_live(live);
    }
    /// Mark the node built just before this call as invalid (validation error).
    pub fn set_invalid_last(&mut self, invalid: bool) {
        if let Some(id) = self.last_node_id() {
            self.set_access_invalid(id, invalid);
        }
    }
    /// Mark the node built just before this call as required.
    pub fn set_required_last(&mut self, required: bool) {
        if let Some(id) = self.last_node_id() {
            self.set_access_required(id, required);
        }
    }
    /// Mark the node built just before this call as a live region.
    pub fn announce_last(&mut self, live: irui_core::tree::AccessLive) {
        if let Some(id) = self.last_node_id() {
            self.set_access_live(id, live);
        }
    }
    #[inline]
    fn set_caret(&mut self, id: NodeId, caret: Option<TextCaret>) {
        if let Some(c) = caret {
            self.carets.insert(id, c);
        } else {
            self.carets.remove(&id);
        }
    }
    #[inline]
    pub(crate) fn set_scroll_offset(&mut self, id: NodeId, offset: Point) {
        self.scroll_offsets.insert(id, offset);
    }
    #[inline]
    fn scroll_y_over(&self, id: NodeId) -> f32 {
        if !self.input.click_edge
            && self.input.scroll_y != 0.0
            && self.input.scroll_y.is_finite()
            && self.pointer_in(id)
        {
            self.input.scroll_y
        } else {
            0.0
        }
    }
    #[inline]
    fn scroll_x_over(&self, id: NodeId) -> f32 {
        if !self.input.click_edge
            && self.input.scroll_x != 0.0
            && self.input.scroll_x.is_finite()
            && self.pointer_in(id)
        {
            self.input.scroll_x
        } else {
            0.0
        }
    }
    /// This frame's raw input (pointer, keys, text). Lets widgets built
    /// outside this module, such as [`crate::kit`], react to keys.
    pub fn input(&self) -> &FrameInput {
        self.input
    }
    /// Set the root container's style (call first in view).
    pub fn root_style(&mut self, style: Style) {
        let r = self.stack[0].arena_idx;
        let sid = self.styles.intern(style);
        self.arena.get_mut(r).style = sid;
    }
    /// A container laid out by `style`; `f` adds its children.
    #[track_caller]
    #[inline]
    pub fn container(&mut self, style: Style, f: impl FnOnce(&mut Self)) {
        let idx = self.push_node(Kind::Container, "", style, 0.0, false);
        if self.stack.len < MAX_NESTING {
            self.push_frame(idx);
        } else {
            // Layout, painting and hit testing recurse once per level, so
            // anything deeper joins the deepest container instead of
            // overflowing the stack. Its own id still keys its children.
            let parent = self.stack.last().expect("ui has a root").arena_idx;
            let id = self.arena.get(idx).id;
            self.stack.push_frame(parent, id);
        }
        f(self);
        self.stack.pop();
    }
    /// A labeled group of radio options bound to the same model selection.
    ///
    /// LiveView enables native arrow key navigation within this group. Put
    /// options for independent selections in separate groups. The model remains
    /// responsible for ensuring exactly one option is checked. Use matching
    /// LiveView server and client versions when projecting groups.
    #[track_caller]
    pub fn radio_group(
        &mut self,
        label: impl Into<String>,
        style: Style,
        f: impl FnOnce(&mut Self),
    ) {
        let id = self.node_id_peek(Kind::Container);
        self.container(style, |ui| {
            ui.set_access(id, AccessRole::Generic, label);
            ui.access_state.entry(id).or_default().set_radio_group(true);
            f(ui);
        });
    }

    /// A container laying out its children top to bottom.
    #[track_caller]
    pub fn column(&mut self, s: Style, f: impl FnOnce(&mut Self)) {
        self.container(s.direction(Direction::Column), f)
    }
    /// A container laying out its children left to right.
    #[track_caller]
    pub fn row(&mut self, s: Style, f: impl FnOnce(&mut Self)) {
        self.container(s.direction(Direction::Row), f)
    }
    pub(crate) fn parent_direction(&self) -> Direction {
        let parent = self.stack.last().expect("ui has a root").arena_idx;
        self.styles.get(self.arena.get(parent).style).direction
    }
    pub(crate) fn fill_style(&self, mut s: Style) -> Style {
        if s.grow <= 0.0 {
            s.grow = 1.0;
        }
        match self.parent_direction() {
            Direction::Row => {
                if s.width.is_none() {
                    s.width = Some(0.0);
                }
            }
            Direction::Column => {
                if s.height.is_none() {
                    s.height = Some(0.0);
                }
            }
        }
        s.clip = true;
        s
    }
    /// A row that fills remaining space along its parent's main axis and clips
    /// overflow, without pushing sibling bars or panels off-screen.
    #[track_caller]
    pub fn fill_row(&mut self, f: impl FnOnce(&mut Self)) {
        let s = self.fill_style(Style::default());
        self.row(s, f);
    }
    /// A column that fills remaining space along its parent's main axis and
    /// clips overflow, without pushing sibling bars or panels off-screen.
    #[track_caller]
    pub fn fill_column(&mut self, f: impl FnOnce(&mut Self)) {
        let s = self.fill_style(Style::default());
        self.column(s, f);
    }
    /// A container laying out its children in `cols` equal columns, row by row.
    #[track_caller]
    pub fn grid(&mut self, cols: usize, s: Style, f: impl FnOnce(&mut Self)) {
        self.container(s.grid_cols(cols), f)
    }
    /// A plain container whose identity comes from `name` rather than its position, so its children keep their state when siblings change.
    #[track_caller]
    pub fn scope(&mut self, name: &str, f: impl FnOnce(&mut Self)) {
        self.next_key = Some(fnv1a(0x2545_f491_4f6c_dd1d, name.as_bytes()) ^ 0x5c09_e700);
        self.container(Style::default(), f);
    }
    /// Renders a child view using a sub-message type `N`, mapping every message
    /// it queues into `M` with `f` (Elm's `Element::map`).
    ///
    /// Nested calls work, and widget state, focus, layout, and `scope` keys
    /// are shared seamlessly with the parent `Ui`.
    #[track_caller]
    pub fn map<N>(&mut self, f: impl FnMut(N) -> M, view: impl FnOnce(&mut Ui<'_, N>)) {
        let stack_depth = self.stack.len;
        let region_depth = self.region_depth;
        let nested_depth = self.region_nested_buf.len();
        let input_scope_depths = self.ext.input_scope_depths();
        let mut child: Ui<'_, N> = Ui {
            arena: self.arena,
            styles: self.styles,
            carets: self.carets,
            scroll_offsets: self.scroll_offsets,
            interner: self.interner,
            prev_rects: match &self.prev_rects {
                PrevRects::Map(m) => PrevRects::Map(m),
                PrevRects::Lazy {
                    cell,
                    nodes,
                    rects,
                    extra,
                    linear_probes,
                } => PrevRects::Lazy {
                    cell,
                    nodes: *nodes,
                    rects,
                    extra,
                    linear_probes: std::cell::Cell::new(linear_probes.get()),
                },
            },
            input: self.input,
            needs_region_hit_test: self.needs_region_hit_test,
            viewport: self.viewport,
            scale_factor: self.scale_factor,
            customs: self.customs,
            access: self.access,
            access_state: std::mem::take(&mut self.access_state),
            access_numeric: std::mem::take(&mut self.access_numeric),
            native_text: self.native_text.take(),
            capture: self.capture,
            bindings: self.bindings,
            signal_column: std::mem::take(&mut self.signal_column),
            motions: self.motions,
            focus: self.focus,
            prev_focus: self.prev_focus,
            focus_target: self.focus_target,
            requested_focus: self.requested_focus,
            focusables: self.focusables,
            focused_button: self.focused_button,
            focused_control: self.focused_control,
            memo: self.memo,
            lazy_slots: std::mem::take(&mut self.lazy_slots),
            built_regions: std::mem::take(&mut self.built_regions),
            lazy_node_delta: self.lazy_node_delta,
            allow_lazy_memo: self.allow_lazy_memo,
            prev_arena_nodes: self.prev_arena_nodes,
            prev_arena_rects: self.prev_arena_rects,
            prev_arena_epoch: self.prev_arena_epoch,
            cur_arena_epoch: self.cur_arena_epoch,
            click_winner: self.click_winner,
            label_theme_text: self.label_theme_text,
            label_style_id: self.label_style_id,
            label_style_hash: self.label_style_hash,
            button_theme_key: self.button_theme_key,
            button_style_id: self.button_style_id,
            button_style_hash: self.button_style_hash,
            loc_counts: std::mem::take(&mut self.loc_counts),
            fmt_buf: std::mem::take(&mut self.fmt_buf),
            stack: std::mem::take(&mut self.stack),
            region_depth: self.region_depth,
            region_nested_buf: std::mem::take(&mut self.region_nested_buf),
            next_key: self.next_key.take(),
            next_motion: self.next_motion.take(),
            context: self.context,
            pending: Vec::new(),
            force_damage: std::mem::take(&mut self.force_damage),
            ext: std::mem::take(&mut self.ext),
            edit_states: std::mem::take(&mut self.edit_states),
            clipboard_out: self.clipboard_out.take(),
            ime_area: self.ime_area.take(),
            text_cache: self.text_cache,
            exit_requested: self.exit_requested,
        };
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| view(&mut child)));
        if let (
            PrevRects::Lazy {
                linear_probes: dst, ..
            },
            PrevRects::Lazy {
                linear_probes: src, ..
            },
        ) = (&self.prev_rects, &child.prev_rects)
        {
            dst.set(src.get());
        }
        self.needs_region_hit_test = child.needs_region_hit_test;
        self.signal_column = child.signal_column;
        self.prev_focus = child.prev_focus;
        self.focus_target = child.focus_target;
        self.requested_focus = child.requested_focus;
        self.focused_button = child.focused_button;
        self.focused_control = child.focused_control;
        self.click_winner = child.click_winner;
        self.access_state = child.access_state;
        self.access_numeric = child.access_numeric;
        self.native_text = child.native_text;
        self.lazy_slots = child.lazy_slots;
        self.built_regions = child.built_regions;
        self.lazy_node_delta = child.lazy_node_delta;
        self.allow_lazy_memo = child.allow_lazy_memo;
        self.label_theme_text = child.label_theme_text;
        self.label_style_id = child.label_style_id;
        self.label_style_hash = child.label_style_hash;
        self.button_theme_key = child.button_theme_key;
        self.button_style_id = child.button_style_id;
        self.button_style_hash = child.button_style_hash;
        self.loc_counts = child.loc_counts;
        self.fmt_buf = child.fmt_buf;
        self.stack = child.stack;
        if res.is_err() {
            self.stack.len = stack_depth;
        }
        self.region_depth = child.region_depth;
        self.region_nested_buf = child.region_nested_buf;
        if res.is_err() {
            self.region_depth = region_depth;
            self.region_nested_buf.truncate(nested_depth);
        }
        self.next_key = child.next_key;
        self.next_motion = child.next_motion;
        self.force_damage = child.force_damage;
        self.ext = child.ext;
        if res.is_err() {
            self.ext.restore_input_scopes(input_scope_depths);
        }
        self.edit_states = child.edit_states;
        self.clipboard_out = child.clipboard_out;
        self.ime_area = child.ime_area;
        self.exit_requested = child.exit_requested;
        if let Err(payload) = res {
            std::panic::resume_unwind(payload);
        }
        self.pending.extend(child.pending.into_iter().map(f));
    }
    /// A text label.
    #[track_caller]
    #[inline]
    pub fn label(&mut self, text: impl AsRef<str>) {
        self.label_str(text.as_ref());
    }
    #[inline]
    fn refresh_label_style(&mut self) {
        if self.ext.theme.text != self.label_theme_text {
            self.label_theme_text = self.ext.theme.text;
            self.label_style_id = self
                .styles
                .intern(Style::default().fg(self.label_theme_text));
            self.label_style_hash = self.styles.hash_of(self.label_style_id);
        }
    }

    #[track_caller]
    #[inline]
    fn label_str(&mut self, text: &str) -> NodeId {
        self.refresh_label_style();
        let text = self.interner.get_or_intern(text);
        let (parent, id) = self.resolve_id(Kind::Label, std::panic::Location::caller(), true);
        let mut node = Node::new(id, Kind::Label);
        node.text = text;
        node.style = self.label_style_id;
        node.motion_key = self.take_motion_key();
        let h = mix_u64(mix_u64(0x2545_f491_4f6c_dd1d, id), Kind::Label as u64);
        node.own_hash = mix_u64(
            mix_u64(h, self.interner.hash_of(text)),
            self.label_style_hash,
        );
        let index = self.arena.alloc(node);
        self.link_child(parent, index);
        id
    }
    /// A text label with a style.
    #[track_caller]
    pub fn label_styled(&mut self, text: impl AsRef<str>, style: Style) {
        self.push_node(Kind::Label, text.as_ref(), style, 0.0, false);
    }
    /// A label from `format_args!`, formatted without allocating a new `String`.
    #[track_caller]
    #[inline]
    pub fn label_fmt(&mut self, args: std::fmt::Arguments<'_>) {
        self.label_fmt_styled(args, Style::default());
    }
    /// A styled label from `format_args!`.
    #[track_caller]
    #[inline]
    pub fn label_fmt_styled(&mut self, args: std::fmt::Arguments<'_>, style: Style) {
        self.fmt_buf.clear();
        std::fmt::write(&mut self.fmt_buf, args).expect("formatting a label into a String failed");
        let id = self.interner.get_or_intern(&self.fmt_buf);
        self.push_node_interned(Kind::Label, id, style, 0.0, false);
    }
    /// An empty box, for fixed gaps or flexible space (`grow`).
    #[track_caller]
    pub fn spacer(&mut self, style: Style) {
        self.push_node(Kind::Container, "", style, 0.0, false);
    }
    /// An image loaded from `path`, sized by `style`.
    #[track_caller]
    pub fn image(&mut self, path: &str, style: Style) {
        self.push_node(Kind::Image, path, style, 0.0, false);
    }
    /// An image loaded from `path` with an accessible `alt` description for
    /// screen readers and automation agents.
    #[track_caller]
    pub fn image_with_alt(&mut self, path: &str, alt: impl AsRef<str>, style: Style) {
        let idx = self.push_node(Kind::Image, path, style, 0.0, false);
        let id = self.arena.get(idx).id;
        self.set_access(id, AccessRole::Generic, alt.as_ref());
    }
    /// A button. Returns `true` on the frame it is clicked.
    ///
    /// For styling, disabling, keyboard focus or a message, use the
    /// builder: `ui.add(Button::new("Save").style(s).enabled(ok).on_press(Msg::Save))`.
    #[track_caller]
    #[inline]
    pub fn button(&mut self, text: impl AsRef<str>) -> bool {
        self.button_default_str(text.as_ref())
    }
    #[track_caller]
    #[inline]
    fn button_default_str(&mut self, text: &str) -> bool {
        self.flush_signal_column();
        if self.next_key.is_none() && self.next_motion.is_none() {
            let t = self.ext.theme;
            let key = (t.accent, t.on_accent, t.radius_md.to_bits());
            if self.button_theme_key != key {
                self.button_theme_key = key;
                let s = Style::default()
                    .padding(Edges::symmetric(14.0, 7.0))
                    .bg(t.accent)
                    .fg(t.on_accent)
                    .radius(t.radius_md);
                self.button_style_id = self.styles.intern(s);
                self.button_style_hash = self.styles.hash_of(self.button_style_id);
            }
            let tid = self.interner.get_or_intern(text);
            let (parent, id) =
                self.resolve_id_unkeyed(Kind::Button, std::panic::Location::caller());
            let h = mix_u64(mix_u64(0x2545_f491_4f6c_dd1d, id), Kind::Button as u64);
            let own_hash = mix_u64(
                mix_u64(h, self.interner.hash_of(tid)),
                self.button_style_hash,
            );
            let mut node = Node::new(id, Kind::Button);
            node.text = tid;
            node.style = self.button_style_id;
            node.own_hash = own_hash;
            let idx = self.arena.alloc(node);
            irui_core::tree::link_child(self.arena, self.styles, parent, idx);
            return self.activated(id);
        }
        self.button_impl(text, true, ButtonFocus::None, Style::default())
    }
    /// A styled button. Returns `true` on the frame it is clicked.
    #[deprecated(
        since = "0.2.0",
        note = "use `ui.add(Button::new(text).style(s)).clicked()`"
    )]
    #[track_caller]
    #[inline]
    pub fn button_styled(&mut self, text: impl AsRef<str>, s: Style) -> bool {
        self.button_impl(text.as_ref(), true, ButtonFocus::None, s)
    }
    /// A button that can be disabled and takes keyboard focus. Returns `true` when activated while enabled.
    #[deprecated(
        since = "0.2.0",
        note = "use `ui.add(Button::new(text).enabled(en).focusable(true)).clicked()`"
    )]
    #[track_caller]
    pub fn button_enabled(&mut self, text: impl AsRef<str>, en: bool) -> bool {
        self.button_impl(text.as_ref(), en, ButtonFocus::Active, Style::default())
    }
    /// A styled button that can be disabled and takes keyboard focus.
    #[deprecated(
        since = "0.2.0",
        note = "use `ui.add(Button::new(text).enabled(en).focusable(true).style(s)).clicked()`"
    )]
    #[track_caller]
    pub fn button_enabled_styled(&mut self, text: impl AsRef<str>, en: bool, s: Style) -> bool {
        self.button_impl(text.as_ref(), en, ButtonFocus::Active, s)
    }
    /// A button that queues `msg` when clicked. Also returns whether it was clicked.
    #[deprecated(
        since = "0.2.0",
        note = "use `ui.add(Button::new(text).on_press(msg))`"
    )]
    #[allow(deprecated)]
    #[track_caller]
    pub fn button_msg(&mut self, text: impl AsRef<str>, msg: M) -> bool
    where
        M: Clone,
    {
        self.button_msg_styled(text.as_ref(), Style::default(), msg)
    }
    /// A styled button that queues `msg` when clicked.
    #[deprecated(
        since = "0.2.0",
        note = "use `ui.add(Button::new(text).style(s).on_press(msg))`"
    )]
    #[track_caller]
    pub fn button_msg_styled(&mut self, text: impl AsRef<str>, s: Style, msg: M) -> bool
    where
        M: Clone,
    {
        let hit = self.button_impl(text.as_ref(), true, ButtonFocus::None, s);
        if hit {
            self.pending.push(msg);
        }
        hit
    }
    /// A checkbox that flips `v` when clicked. Returns `true` on the frame it changes.
    ///
    /// The value comes first and the label second, as in egui (changed in 0.2).
    /// It takes keyboard focus (Tab) and flips on Space/Enter.
    #[track_caller]
    pub fn checkbox(&mut self, v: &mut bool, text: impl AsRef<str>) -> bool {
        self.checkbox_styled(v, text.as_ref(), Style::default())
    }
    /// A styled checkbox that flips `v` when clicked.
    #[track_caller]
    pub fn checkbox_styled(&mut self, v: &mut bool, text: impl AsRef<str>, s: Style) -> bool {
        self.checkbox_impl(v, text.as_ref(), s, true)
    }
    /// A checkbox that cannot be changed while `enabled` is false: it is
    /// greyed out, left out of the Tab ring, and exported as disabled to
    /// assistive technology. Returns `true` on the frame it changes.
    #[track_caller]
    pub fn checkbox_enabled(&mut self, v: &mut bool, text: impl AsRef<str>, enabled: bool) -> bool {
        self.checkbox_impl(v, text.as_ref(), Style::default(), enabled)
    }
    #[track_caller]
    fn checkbox_impl(&mut self, v: &mut bool, text: &str, s: Style, enabled: bool) -> bool {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Checkbox);
        // `key_activated` registers the widget in the Tab ring, so it must
        // only run while enabled.
        let hit = enabled && (self.activated(id) | self.key_activated(id));
        if hit {
            *v = !*v;
        }
        let s = if enabled {
            s
        } else {
            let bg = t.disabled_fill(s.bg.unwrap_or(t.control));
            let border = t.disabled_fill(s.border.unwrap_or(t.accent));
            let fg = t.disabled_fill(if s.fg == Style::DEFAULT_FG {
                t.text
            } else {
                s.fg
            });
            s.bg(bg).border(border).fg(fg)
        };
        let idx = self.push_node(Kind::Checkbox, text, s, 0.0, *v);
        self.arena.get_mut(idx).set_disabled(!enabled);
        if enabled && *self.focus == Some(id) {
            self.focused_control = Some(idx);
        }
        hit
    }
    /// A label bound to `sig`: when the signal changes, only this label repaints.
    #[track_caller]
    #[inline(always)]
    pub fn label_signal(&mut self, sig: &Signal<String>) {
        if self.match_signal_label(sig) {
            return;
        }
        self.push_signal_label(sig);
    }
    #[track_caller]
    fn push_signal_label(&mut self, sig: &Signal<String>) {
        let id = self.label_str(&sig.peek_ref());
        self.bindings.push((id, BoundValue::Text(sig.clone())));
    }
    /// A styled label bound to `sig`.
    #[track_caller]
    pub fn label_signal_styled(&mut self, sig: &Signal<String>, s: Style) {
        let idx = self.push_node(Kind::Label, &sig.peek_ref(), s, 0.0, false);
        self.bindings
            .push((self.arena.get(idx).id, BoundValue::Text(sig.clone())));
    }
    /// Derived label: `compute` runs once per frame during binding
    /// application (pre-hash); the node is mutated in place like other
    /// bindings. Capture signals/state by reference or clone as needed.
    #[track_caller]
    pub fn label_derived(&mut self, f: impl Fn() -> String + 'static) {
        self.label_derived_styled(f, Style::default());
    }
    /// A styled [`label_derived`](Self::label_derived).
    #[track_caller]
    pub fn label_derived_styled(&mut self, f: impl Fn() -> String + 'static, s: Style) {
        let idx = self.push_node(Kind::Label, &f(), s, 0.0, false);
        self.bindings
            .push((self.arena.get(idx).id, BoundValue::DerivedText(Rc::new(f))));
    }
    /// A checkbox bound to `sig`. Returns `true` on the frame it is clicked.
    #[track_caller]
    pub fn checkbox_signal(&mut self, text: impl AsRef<str>, sig: &Signal<bool>) -> bool {
        self.checkbox_signal_enabled(text.as_ref(), sig, true)
    }
    /// A checkbox bound to `sig` that cannot change while `enabled` is false.
    #[track_caller]
    pub fn checkbox_signal_enabled(
        &mut self,
        text: impl AsRef<str>,
        sig: &Signal<bool>,
        enabled: bool,
    ) -> bool {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Checkbox);
        let hit = enabled && (self.activated(id) | self.key_activated(id));
        if hit {
            sig.set(!sig.peek());
        }
        let mut s = Style::default();
        if !enabled {
            s = s
                .bg(t.disabled_fill(t.control))
                .border(t.disabled_fill(t.accent))
                .fg(t.disabled_fill(t.text));
        }
        let idx = self.push_node(Kind::Checkbox, text.as_ref(), s, 0.0, sig.peek());
        self.arena.get_mut(idx).set_disabled(!enabled);
        self.bindings.push((id, BoundValue::Bool(sig.clone())));
        hit
    }
    /// A slider bound to `sig`, with value 0..=1. Returns `true` when the user moves it.
    #[track_caller]
    pub fn slider_signal(&mut self, sig: &Signal<f64>, s: Style) -> bool {
        let (changed, v) = self.slider(sig.peek(), s);
        if changed {
            sig.set(v);
        }
        self.bindings.push((
            self.last_node_id().unwrap(),
            BoundValue::Number(sig.clone()),
        ));
        changed
    }
    /// Determinate progress bar: `fraction` is clamped to 0..1 and fed
    /// through the node value, so changes damage exactly the bar.
    pub fn progress(&mut self, frac: f64, s: Style) {
        // NaN never equals itself, so it would damage the bar every frame.
        let frac = if frac.is_nan() { 0.0 } else { frac };
        self.push_node(Kind::Progress, "", s, frac.clamp(0.0, 1.0), false);
    }
    /// A multi-line text editor over `ed`, showing `ph` when empty. Returns `true` when the text or cursor changes.
    #[track_caller]
    pub fn text_editor(&mut self, ed: &mut TextEditor, ph: &str, s: Style) -> bool {
        self.edit_widget(ed, ph, s)
    }
    /// A [`text_editor`](Self::text_editor) that cannot be edited while
    /// `enabled` is false.
    #[track_caller]
    pub fn text_editor_enabled(
        &mut self,
        ed: &mut TextEditor,
        ph: &str,
        s: Style,
        enabled: bool,
    ) -> bool {
        let (changed, moved) = self.edit_field(ed, ph, s, false, enabled);
        changed || moved
    }
    /// A multi-line editor over a rope buffer, for large documents.
    #[cfg(feature = "rope")]
    #[track_caller]
    pub fn text_rope_editor(
        &mut self,
        ed: &mut irui_layout::rope_editor::RopeEditor,
        ph: &str,
        s: Style,
    ) -> bool {
        self.edit_widget(ed, ph, s)
    }
    /// A multi-line text field over `buf`. Returns `true` when it changes.
    #[track_caller]
    pub fn text_area(&mut self, buf: &mut String, ph: &str, s: Style) -> bool {
        self.edit_field(&mut Area(buf), ph, s, false, true).0
    }
    /// A multi-line text field that cannot be edited while `enabled` is
    /// false: greyed out, out of the Tab ring, exported as disabled.
    #[track_caller]
    pub fn text_area_enabled(
        &mut self,
        buf: &mut String,
        ph: &str,
        s: Style,
        enabled: bool,
    ) -> bool {
        self.edit_field(&mut Area(buf), ph, s, false, enabled).0
    }

    /// Register a widget in the Tab focus ring without stealing initial focus
    /// on launch (used by buttons, toggles, and headers so opening an app does
    /// not show an unsolicited focus ring before the user presses Tab).
    pub(crate) fn focus_register_passive(&mut self, id: NodeId) -> bool {
        self.ext.passive_focusables.push(id);
        if self.blocked_by_modal() {
            self.focusables.push(id);
            return false;
        }
        let focused = self.focus_target == Some(id);
        if focused {
            *self.focus = Some(id);
            self.ext.suppress_autofocus = false;
        }
        self.focusables.push(id);
        focused
    }

    /// The first text-input focusable takes focus when there is no previous owner.
    fn focus_register(&mut self, id: NodeId) -> bool {
        if self.blocked_by_modal() {
            self.focusables.push(id);
            return false;
        }
        if self.input.click_edge
            && self.focus_target == Some(id)
            && self
                .input
                .mouse
                .is_some_and(|point| !self.inside_clip(point) || self.occluded(point))
        {
            self.focus_target = *self.focus;
            self.focusables.push(id);
            return *self.focus == Some(id);
        }
        if !self.ext.suppress_autofocus {
            self.focus_target.get_or_insert(id);
        }
        let focused = self.focus_target == Some(id);
        if focused {
            *self.focus = Some(id);
            self.ext.suppress_autofocus = false;
        }
        self.focusables.push(id);
        focused
    }

    /// Builds a cached subtree that reruns `f` only when it has to.
    ///
    /// `f` runs again when `inputs` differs from the last build, when a
    /// [`Signal`] that `f` read with [`Signal::get`] has changed since, when
    /// the viewport size changes, or when this frame's input could reach a
    /// widget inside it (a click, drag, wheel or accessibility action on
    /// one of its nodes, a key or text event while it holds focus, or focus
    /// moving into or out of it). Otherwise the previous nodes are reused
    /// and `f` is not called, along with everything `f` registered:
    /// focus order, signal bindings, motions and accessibility labels.
    ///
    /// `key` must be unique among the siblings of this region. State that
    /// `f` reads other than through signals, such as model fields or
    /// [`Ui::context`], belongs in `inputs`. Regions that hold custom
    /// widgets always rerun. Regions nest: an outer region that is reused
    /// skips its inner regions too.
    #[track_caller]
    pub fn memo(&mut self, key: u64, inputs: u64, f: impl FnOnce(&mut Self)) {
        self.flush_signal_column();
        let (parent_idx, pid) = {
            let top = self.stack.last().unwrap();
            (top.arena_idx, top.parent_id)
        };
        let base_id = mix_u64(
            mix_u64(pid, Kind::Container as u64 + 1),
            (key ^ 0x4d45_4d4f) ^ 0x4b45_795f,
        );
        // A key used twice under one parent must still give two node ids.
        let (mut id, mut repeat) = (base_id, 0);
        let mut existing_slot = self.memo.lookup_slot(id);
        while existing_slot.is_some_and(|s| self.memo.entries[s].last_frame == self.memo.frame) {
            repeat += 1;
            id = mix_u64(base_id, repeat);
            existing_slot = self.memo.lookup_slot(id);
        }
        let cur_epoch = if let Some(slot) = existing_slot {
            let (reusable, cur_epoch) = self.region_reusable_slot(slot, inputs);
            if reusable {
                if self.memo.entries[slot].capture_epoch != 0 {
                    self.memo
                        .materialize(slot, self.prev_arena_nodes, self.prev_arena_rects);
                }
                let entry = &mut self.memo.entries[slot];
                if entry.last_frame != self.memo.frame {
                    entry.last_frame = self.memo.frame;
                    self.memo.touched += 1;
                }
                entry.checked_epoch = cur_epoch;
                self.memo.cursor = slot + 1;
                self.memo.hits += 1;
                report_deps(entry.deps.as_slice());
                self.replay_region(slot);
                return;
            }
            cur_epoch
        } else {
            signal_epoch()
        };
        self.memo.misses += 1;
        let (focus_start, passive_start, binding_start, motion_start) = (
            self.focusables.len(),
            self.ext.passive_focusables.len(),
            self.bindings.len(),
            self.motions.len(),
        );
        let customs_before = self.customs.len();
        let floating_before = self.ext.floating.len();
        let theme_hash = self.ext.theme.hash();
        let is_top_level = self.allow_lazy_memo && self.region_depth == 0;
        let try_unwrap = self.next_key.is_none()
            && self.next_motion.is_none()
            && existing_slot.is_none_or(|s| self.memo.entries[s].unwrapped)
            && {
                let ps = self.styles.get(self.arena.get(parent_idx).style);
                ps.direction == Direction::Column
                    && ps.align == Align::Stretch
                    && ps.grid_cols.is_none()
            };
        let nested_start = self.region_nested_buf.len();
        self.region_depth += 1;
        struct TrackGuard(Option<usize>);
        impl Drop for TrackGuard {
            fn drop(&mut self) {
                if let Some(token) = self.0.take() {
                    exit_track(token, |_| ());
                }
            }
        }
        let mut tracking = TrackGuard(Some(enter_track()));
        let (idx, unwrapped, contiguous) = self.build_region(parent_idx, id, key, try_unwrap, f);
        self.region_depth -= 1;
        // Floating subtrees and custom widgets are not replayed.
        let cacheable =
            self.customs.len() == customs_before && self.ext.floating.len() == floating_before;
        let frame = self.memo.frame;
        let node_len = self.arena.alive() - idx;
        // Top-level contiguous regions defer node/rect cloning until their first
        // cache hit, avoiding double-hashing and wasted clones when every row churns.
        let defer_capture = is_top_level && contiguous && irui_layout::USES_BUILT_IN_LAYOUT;
        let slot = existing_slot.unwrap_or_else(|| {
            let slot = self.memo.entries.len();
            self.memo.index.insert(id, slot);
            self.memo.entries.push(RegionEntry {
                id,
                ..Default::default()
            });
            slot
        });
        let entry = &mut self.memo.entries[slot];
        if entry.last_frame != frame {
            self.memo.touched += 1;
        }
        entry.last_frame = frame;
        entry.root_node_id = self.arena.get(idx).id;
        entry.inputs = inputs;
        entry.checked_epoch = cur_epoch;
        entry.viewport = self.viewport;
        entry.theme_hash = theme_hash;
        entry.cacheable = cacheable;
        entry.unwrapped = unwrapped;
        entry.lazy_ready = false;
        exit_track(tracking.0.take().unwrap(), |deps| entry.deps.set_from(deps));

        let region_nodes = if defer_capture {
            entry.capture_epoch = self.cur_arena_epoch;
            entry.capture_idx = idx as u32;
            entry.capture_len = node_len as u32;
            self.built_regions.push(slot as u32);
            &self.arena.as_slice()[idx..]
        } else {
            entry.capture_epoch = 0;
            if contiguous {
                self.memo
                    .store_contiguous(slot, &self.arena.as_slice()[idx..], idx);
            } else {
                self.memo.store_subtree(slot, self.arena, idx);
            }
            let e = &self.memo.entries[slot];
            let s = e.node_start as usize;
            &self.memo.node_pool[s..s + e.node_len as usize]
        };

        let focusables = &self.focusables[focus_start..];
        let passive = &self.ext.passive_focusables[passive_start..];
        let bindings = &self.bindings[binding_start..];
        let motions = &self.motions[motion_start..];
        let nested = &self.region_nested_buf[nested_start..];
        let no_extra_maps = bindings.is_empty()
            && motions.is_empty()
            && nested.is_empty()
            && self.access.is_empty()
            && self.access_state.is_empty()
            && self.access_numeric.is_empty()
            && self
                .native_text
                .as_ref()
                .is_none_or(|fields| fields.is_empty());
        let entry = &mut self.memo.entries[slot];
        if focusables.is_empty() && passive.is_empty() && no_extra_maps {
            entry.focus = RegionFocus::None;
            entry.extras = None;
        } else if focusables.len() == 1
            && self.requested_focus.is_none_or(|r| r != focusables[0])
            && no_extra_maps
            && (passive.is_empty() || (passive.len() == 1 && passive[0] == focusables[0]))
        {
            let fid = focusables[0];
            let focused = self.focus_target == Some(fid);
            entry.focus = if passive.is_empty() {
                RegionFocus::Active { id: fid, focused }
            } else {
                RegionFocus::Passive { id: fid, focused }
            };
            entry.extras = None;
        } else {
            entry.focus = RegionFocus::None;
            let extras = entry.extras.get_or_insert_with(Default::default);
            extras.focus = self.focus_target.filter(|f| focusables.contains(f));
            extras.requested_focus = self.requested_focus.filter(|f| focusables.contains(f));
            extras.has_active_focusable = focusables.len() > passive.len();
            focusables.clone_into(&mut extras.focusables);
            passive.clone_into(&mut extras.passive_focusables);
            bindings.clone_into(&mut extras.bindings);
            motions.clone_into(&mut extras.motions);
            nested.clone_into(&mut extras.nested);
            extras.native_text.clear();
            if let Some(fields) = &self.native_text {
                extras.native_text.extend(
                    region_nodes
                        .iter()
                        .filter_map(|n| fields.get(&n.id).map(|binding| (n.id, binding.clone()))),
                );
            }
            extras.access_state.clear();
            if !self.access_state.is_empty() {
                extras.access_state.extend(
                    region_nodes
                        .iter()
                        .filter_map(|n| self.access_state.get(&n.id).map(|state| (n.id, *state))),
                );
            }
            extras.access_numeric.clear();
            if !self.access_numeric.is_empty() {
                extras.access_numeric.extend(
                    region_nodes
                        .iter()
                        .filter_map(|n| self.access_numeric.get(&n.id).map(|num| (n.id, *num))),
                );
            }
            extras.access.clear();
            if !self.access.is_empty() {
                extras.access.extend(
                    region_nodes
                        .iter()
                        .filter_map(|n| self.access.get(&n.id).map(|a| (n.id, a.clone()))),
                );
            }
        }
        if self.region_depth == 0 {
            self.region_nested_buf.truncate(nested_start);
        } else {
            self.region_nested_buf.push(id);
        }
        self.memo.cursor = slot + 1;
    }

    /// [`Ui::memo`] without explicit inputs: the subtree reruns only when a
    /// signal it read changed or input reaches it. Read all changing state
    /// through [`Signal::get`] inside `f`.
    #[track_caller]
    pub fn reactive(&mut self, key: u64, f: impl FnOnce(&mut Self)) {
        self.memo(key, 0, f);
    }

    // Reuse a single stretch container as the region root when possible.
    // A wrapper added after the closure puts its children before it in the arena.
    #[track_caller]
    fn build_region(
        &mut self,
        parent_idx: usize,
        id: NodeId,
        key: u64,
        try_unwrap: bool,
        f: impl FnOnce(&mut Self),
    ) -> (usize, bool, bool) {
        if try_unwrap {
            let nested_start = self.region_nested_buf.len();
            let start_arena = self.arena.alive();
            let floating_before = self.ext.floating.len();
            let (prev_last, prev_count, prev_has_grow) = {
                let p = self.arena.get(parent_idx);
                (p.last_child(), p.child_count, p.has_grow_child())
            };
            self.stack.push_frame(parent_idx, id);
            f(self);
            self.stack.pop();
            let added_children = self.arena.get(parent_idx).child_count - prev_count;
            let has_nested = self.region_nested_buf.len() > nested_start;
            let first_new = match prev_last {
                Some(l) => self.arena.get(l).next_sibling(),
                None => self.arena.get(parent_idx).first_child(),
            };
            let unwrap_ok = added_children == 1
                && !has_nested
                && self.ext.floating.len() == floating_before
                && first_new == Some(start_arena)
                && {
                    let ch = self.arena.get(start_arena);
                    let cf = self.styles.flags_of(ch.style);
                    ch.kind == Kind::Container
                        && ch.child_count > 0
                        && ch.motion_key == 0
                        && (cf
                            & (style_flags::HAS_GROW
                                | style_flags::HAS_MARGIN
                                | style_flags::HAS_CLAMP))
                            == 0
                        && self.styles.get(ch.style).width.is_none()
                };
            if unwrap_ok {
                (start_arena, true, true)
            } else {
                // Detach newly added children from parent and wrap them in a
                // container with id `id`.
                let last_new = first_new.and_then(|_| self.arena.get(parent_idx).last_child());
                if let Some(l) = prev_last {
                    self.arena.get_mut(l).set_next_sibling(None);
                } else {
                    self.arena.get_mut(parent_idx).set_first_child(None);
                }
                {
                    let p = self.arena.get_mut(parent_idx);
                    p.set_last_child(prev_last);
                    p.child_count = prev_count;
                    p.set_has_grow_child(prev_has_grow);
                }
                self.refresh_label_style();
                let mut wrap_has_grow = false;
                let mut c = first_new;
                while let Some(ci) = c {
                    let n = self.arena.get(ci);
                    if (self.styles.flags_of(n.style) & style_flags::HAS_GROW) != 0 {
                        wrap_has_grow = true;
                    }
                    c = n.next_sibling();
                }
                let mut wrap = Node::new(id, Kind::Container);
                wrap.style = self.label_style_id;
                wrap.set_first_child(first_new);
                wrap.set_last_child(last_new);
                wrap.child_count = added_children;
                wrap.set_has_grow_child(wrap_has_grow);
                let w_idx = self.arena.alloc(wrap);
                irui_core::tree::link_child(self.arena, self.styles, parent_idx, w_idx);
                (w_idx, false, added_children == 0)
            }
        } else {
            let idx = if self.next_motion.is_none() {
                self.next_key = None;
                self.refresh_label_style();
                let mut node = Node::new(id, Kind::Container);
                node.style = self.label_style_id;
                let idx = self.arena.alloc(node);
                irui_core::tree::link_child(self.arena, self.styles, parent_idx, idx);
                idx
            } else {
                self.next_key = Some(key ^ 0x4d45_4d4f);
                self.push_node(Kind::Container, "", Style::default(), 0.0, false)
            };
            debug_assert_eq!(self.arena.get(idx).id, id);
            self.stack.push_frame(idx, id);
            f(self);
            self.stack.pop();
            (idx, false, true)
        }
    }

    #[inline]
    fn region_reusable_slot(&self, slot: usize, inputs: u64) -> (bool, u64) {
        let e = &self.memo.entries[slot];
        let (cur_epoch, deps_dirty) = check_memo_deps(e.checked_epoch, e.deps.as_slice());
        if deps_dirty
            || !e.cacheable
            || e.inputs != inputs
            || e.viewport != self.viewport
            || e.theme_hash != self.ext.theme.hash()
        {
            return (false, cur_epoch);
        }
        let has_prev_capture = e.capture_epoch != 0;
        let (c_idx, c_len) = (e.capture_idx as usize, e.capture_len as usize);
        if has_prev_capture
            && (e.capture_epoch != self.prev_arena_epoch
                || c_idx + c_len > self.prev_arena_nodes.len())
        {
            return (false, cur_epoch);
        }
        match e.focus {
            RegionFocus::None => {}
            RegionFocus::Active { id, focused } => {
                match self.focus_target {
                    Some(target) => {
                        if (target == id) != focused {
                            return (false, cur_epoch);
                        }
                    }
                    None => return (false, cur_epoch),
                }
                if (self.input.has_text_or_key() || self.input.ime_composition.is_some()) && focused
                {
                    return (false, cur_epoch);
                }
            }
            RegionFocus::Passive { id, focused } => {
                match self.focus_target {
                    Some(target) => {
                        if (target == id) != focused {
                            return (false, cur_epoch);
                        }
                    }
                    None => {
                        if focused {
                            return (false, cur_epoch);
                        }
                    }
                }
                if (self.input.has_text_or_key() || self.input.ime_composition.is_some()) && focused
                {
                    return (false, cur_epoch);
                }
            }
        }
        if let Some(ex) = e.extras.as_deref() {
            if !ex.focusables.is_empty() {
                match self.focus_target {
                    Some(target) => {
                        if ex.focusables.contains(&target) != ex.focus.is_some()
                            || ex.focus.is_some_and(|f| f != target)
                        {
                            return (false, cur_epoch);
                        }
                    }
                    None => {
                        if ex.focus.is_some() || ex.has_active_focusable {
                            return (false, cur_epoch);
                        }
                    }
                }
            }
            if (self.input.has_text_or_key() || self.input.ime_composition.is_some())
                && ex.focus.is_some()
            {
                return (false, cur_epoch);
            }
        }
        if !self.needs_region_hit_test && self.capture.is_none() {
            return (true, cur_epoch);
        }
        let inp = self.input;
        if inp.has_access_action() || self.capture.is_some() {
            let region_nodes = if has_prev_capture {
                &self.prev_arena_nodes[c_idx..c_idx + c_len]
            } else {
                e.cached_nodes(&self.memo.node_pool)
            };
            let owns = |id: NodeId| region_nodes.iter().any(|n| n.id == id);
            if inp.access_click.is_some_and(owns)
                || inp.access_value.as_ref().is_some_and(|(id, _)| owns(*id))
                || self.capture.is_some_and(owns)
            {
                return (false, cur_epoch);
            }
        }
        if inp.has_pointer_edge() || inp.mouse_down || self.ext.prev_mouse_down {
            if let Some(m) = inp.mouse {
                if has_prev_capture {
                    if c_idx + c_len > self.prev_arena_rects.len() {
                        return (false, cur_epoch);
                    }
                    let hit = self.prev_arena_rects[c_idx..c_idx + c_len]
                        .iter()
                        .any(|r| r.inflate(8.0).contains(m));
                    if hit {
                        return (false, cur_epoch);
                    }
                } else {
                    let Some(root_rect) = self.prev_rect(e.root_node_id) else {
                        return (false, cur_epoch);
                    };
                    if e.has_local_rects && !e.local_bounds.is_empty() {
                        let b = Rect::new(
                            root_rect.x + e.local_bounds.x,
                            root_rect.y + e.local_bounds.y,
                            e.local_bounds.w,
                            e.local_bounds.h,
                        );
                        if b.inflate(8.0).contains(m) {
                            return (false, cur_epoch);
                        }
                    } else {
                        let hit = e.cached_nodes(&self.memo.node_pool).iter().any(|n| {
                            self.prev_rect(n.id)
                                .is_some_and(|r| r.inflate(8.0).contains(m))
                        });
                        if hit {
                            return (false, cur_epoch);
                        }
                    }
                }
            }
        }
        (true, cur_epoch)
    }

    #[inline]
    fn replay_region(&mut self, slot: usize) {
        let entry = &self.memo.entries[slot];
        let base = self.arena.alive();
        let lazy_placeholder = if self.allow_lazy_memo && self.region_depth == 0 {
            entry.lazy_placeholder(&self.memo.node_pool)
        } else {
            None
        };
        if let Some(root) = lazy_placeholder {
            self.arena.alloc(root);
            self.lazy_slots.resize(base, u32::MAX);
            self.lazy_slots.push(slot as u32);
            self.lazy_node_delta += entry.capture_len as usize - 1;
        } else {
            for node in entry.cached_nodes(&self.memo.node_pool) {
                let mut copy = node.clone();
                copy.hash = 0;
                copy.own_hash = 0;
                copy.set_first_child(copy.first_child().map(|i| i + base));
                copy.set_last_child(copy.last_child().map(|i| i + base));
                copy.set_next_sibling(copy.next_sibling().map(|i| i + base));
                self.arena.alloc(copy);
            }
        }
        irui_core::tree::link_child(
            self.arena,
            self.styles,
            self.stack.last().unwrap().arena_idx,
            base,
        );

        let entry = &self.memo.entries[slot];
        match entry.focus {
            RegionFocus::Active { id, focused } => {
                self.focusables.push(id);
                if focused {
                    *self.focus = Some(id);
                    if let Some(i) = entry
                        .cached_nodes(&self.memo.node_pool)
                        .iter()
                        .position(|n| n.id == id && n.is_keyboard_button() && !n.is_disabled())
                    {
                        self.focused_button = Some(base + i);
                    }
                }
            }
            RegionFocus::Passive { id, focused } => {
                self.focusables.push(id);
                self.ext.passive_focusables.push(id);
                if focused {
                    *self.focus = Some(id);
                    if let Some(i) = entry
                        .cached_nodes(&self.memo.node_pool)
                        .iter()
                        .position(|n| n.id == id && n.is_keyboard_button() && !n.is_disabled())
                    {
                        self.focused_button = Some(base + i);
                    }
                }
            }
            RegionFocus::None => {}
        }

        if entry.extras.is_some() {
            self.replay_registrations(slot, base);
        } else if self.region_depth > 0 {
            self.region_nested_buf.push(entry.id);
        }
    }

    fn replay_registrations(&mut self, slot: usize, base: usize) {
        let entry = &self.memo.entries[slot];
        let id = entry.id;
        let extras = entry.extras.as_deref().unwrap();
        self.focusables.extend_from_slice(&extras.focusables);
        self.ext
            .passive_focusables
            .extend_from_slice(&extras.passive_focusables);
        if let Some(id) = extras.requested_focus {
            self.requested_focus = Some(id);
        }
        if let Some(focus) = extras.focus {
            *self.focus = Some(focus);
            if let Some(i) = entry
                .cached_nodes(&self.memo.node_pool)
                .iter()
                .position(|n| n.id == focus && n.is_keyboard_button() && !n.is_disabled())
            {
                self.focused_button = Some(base + i);
            }
        }
        self.bindings.extend_from_slice(&extras.bindings);
        self.motions.extend_from_slice(&extras.motions);
        for (id, info) in &extras.access {
            self.access.insert(*id, info.clone());
        }
        self.access_state
            .extend(extras.access_state.iter().copied());
        self.access_numeric
            .extend(extras.access_numeric.iter().copied());
        if let Some(fields) = &mut self.native_text {
            fields.extend(extras.native_text.iter().cloned());
        }
        // Reuse the nesting buffer while marking descendants of a skipped region.
        let start = self.region_nested_buf.len();
        self.region_nested_buf.extend_from_slice(&extras.nested);
        for nested_id in &self.region_nested_buf[start..] {
            if let Some(&nested_slot) = self.memo.index.get(nested_id) {
                let nested = &mut self.memo.entries[nested_slot];
                if nested.last_frame != self.memo.frame {
                    nested.last_frame = self.memo.frame;
                    self.memo.touched += 1;
                }
            }
        }
        if self.region_depth == 0 {
            self.region_nested_buf.truncate(start);
        } else {
            self.region_nested_buf.push(id);
        }
    }

    fn link_child(&mut self, parent: usize, child: usize) {
        irui_core::tree::link_child(self.arena, self.styles, parent, child);
    }

    #[inline(always)]
    fn resolve_id_unkeyed(
        &mut self,
        kind: Kind,
        loc: &'static std::panic::Location<'static>,
    ) -> (usize, NodeId) {
        let top = self.stack.last_mut().unwrap();
        let (parent, pid) = (top.arena_idx, top.parent_id);
        let (lp, ku, len) = (
            loc as *const std::panic::Location<'static> as usize,
            kind as u8,
            top.inline_len as usize,
        );
        for slot in &mut top.inline[..len] {
            if slot.ptr == lp && slot.kind == ku {
                let ord = slot.ord;
                slot.ord = ord + 1;
                return (parent, mix_u64(slot.base_lh, ord as u64));
            }
        }
        let lh = location_hash(loc);
        for slot in &mut top.inline[..len] {
            if slot.lh == lh && slot.kind == ku {
                let ord = slot.ord;
                slot.ord = ord + 1;
                return (parent, mix_u64(slot.base_lh, ord as u64));
            }
        }
        let base_lh = mix_u64(mix_u64(pid, kind as u64 + 1), lh);
        if len < 4 {
            top.inline[len] = LocSlot {
                ptr: lp,
                lh,
                kind: ku,
                ord: 1,
                base_lh,
            };
            top.inline_len = (len + 1) as u8;
            return (parent, mix_u64(base_lh, 0));
        }
        let e = self.loc_counts.entry((pid, lh, ku)).or_insert(0);
        let ord = *e;
        *e = ord + 1;
        (parent, mix_u64(base_lh, ord as u64))
    }

    #[inline(always)]
    fn resolve_id(
        &mut self,
        kind: Kind,
        loc: &'static std::panic::Location<'static>,
        commit: bool,
    ) -> (usize, NodeId) {
        self.flush_signal_column();
        let key = if commit {
            self.next_key.take()
        } else {
            self.next_key
        };
        if let Some(k) = key {
            let top = self.stack.last().unwrap();
            let base = mix_u64(top.parent_id, kind as u64 + 1);
            return (top.arena_idx, mix_u64(base, k ^ 0x4b45_795f));
        }
        if commit {
            return self.resolve_id_unkeyed(kind, loc);
        }
        let top = self.stack.last().unwrap();
        let (parent, pid) = (top.arena_idx, top.parent_id);
        let (lp, ku, len) = (
            loc as *const std::panic::Location<'static> as usize,
            kind as u8,
            top.inline_len as usize,
        );
        for slot in &top.inline[..len] {
            if slot.ptr == lp && slot.kind == ku {
                return (parent, mix_u64(slot.base_lh, slot.ord as u64));
            }
        }
        let lh = location_hash(loc);
        for slot in &top.inline[..len] {
            if slot.lh == lh && slot.kind == ku {
                return (parent, mix_u64(slot.base_lh, slot.ord as u64));
            }
        }
        let base_lh = mix_u64(mix_u64(pid, kind as u64 + 1), lh);
        let ord = if len < 4 {
            0
        } else {
            self.loc_counts.get(&(pid, lh, ku)).copied().unwrap_or(0)
        };
        (parent, mix_u64(base_lh, ord as u64))
    }

    #[track_caller]
    #[inline]
    fn push_node(
        &mut self,
        kind: Kind,
        text: &str,
        style: Style,
        value: f64,
        checked: bool,
    ) -> usize {
        let tid = self.interner.get_or_intern(text);
        self.push_node_interned(kind, tid, style, value, checked)
    }

    fn take_motion_key(&mut self) -> u64 {
        let Some(motion) = self.next_motion.take() else {
            return 0;
        };
        self.motions.push(motion);
        motion.0
    }

    #[track_caller]
    #[inline]
    fn push_node_interned(
        &mut self,
        kind: Kind,
        text_id: InternId,
        mut style: Style,
        value: f64,
        checked: bool,
    ) -> usize {
        let (parent, id) = self.resolve_id(kind, std::panic::Location::caller(), true);
        style = self.ext.theme.resolve(kind, style);
        if style.width.is_none() && kind == Kind::Slider {
            style.width = Some(160.0);
        }
        let style_id = self.styles.intern(style);
        let mut node = Node::new(id, kind);
        node.text = text_id;
        node.value = value;
        node.checked = checked;
        node.style = style_id;
        node.motion_key = self.take_motion_key();
        let idx = self.arena.alloc(node);
        self.link_child(parent, idx);
        idx
    }

    #[track_caller]
    #[inline]
    pub(crate) fn node_id_peek(&mut self, kind: Kind) -> NodeId {
        self.resolve_id(kind, std::panic::Location::caller(), false)
            .1
    }

    /// Titled window panel (microui `begin_window` analogue): a bordered
    /// container with a title label; body widgets go inside `f`.
    #[track_caller]
    pub fn window(&mut self, title: impl AsRef<str>, mut s: Style, f: impl FnOnce(&mut Self)) {
        if s.padding == Edges::ZERO {
            s.padding = Edges::all(12.0);
        }
        if s.gap == 0.0 {
            s.gap = 8.0;
        }
        let t = self.ext.theme;
        s.radius = s.radius.max(t.radius_lg);
        s.direction = Direction::Column;
        s.bg.get_or_insert(t.surface);
        s.border.get_or_insert(t.border);
        let title = title.as_ref();
        self.container(s, |ui| {
            ui.label_styled(title, Style::default().font_size(t.font_size_lg));
            f(ui);
        });
    }

    #[track_caller]
    pub(crate) fn button_impl(
        &mut self,
        text: &str,
        enabled: bool,
        focus: ButtonFocus,
        mut s: Style,
    ) -> bool {
        if s.padding == Edges::ZERO {
            s.padding = Edges::symmetric(14.0, 7.0);
        }
        let t = self.ext.theme;
        let bg = s.bg.unwrap_or(t.accent);
        if s.fg == Style::DEFAULT_FG {
            s.fg = t.on_accent;
        }
        let radius = s.radius.max(t.radius_md);
        s = s
            .radius(radius)
            .bg(if enabled { bg } else { t.disabled_fill(bg) });
        let idx = self.push_node(Kind::Button, text, s, 0.0, false);
        let n = self.arena.get_mut(idx);
        n.set_disabled(!enabled);
        n.set_keyboard_button(enabled && !matches!(focus, ButtonFocus::None));
        let id = n.id;
        if !enabled {
            return false;
        }
        let key_hit = match focus {
            ButtonFocus::None => false,
            ButtonFocus::Passive => self.key_activated(id),
            ButtonFocus::Active => {
                let target = self.focus_target == Some(id);
                let focused = self.focus_register(id);
                target
                    && focused
                    && !self.input.key_repeat
                    && matches!(self.input.key, Some(KeyAction::Enter | KeyAction::Space))
            }
        };
        if !matches!(focus, ButtonFocus::None) && *self.focus == Some(id) {
            self.focused_button = Some(idx);
        }
        self.activated(id) || key_hit
    }

    /// Returns (changed, new_value 0..1).
    ///
    /// The slider joins the Tab ring without stealing initial focus; while
    /// focused, Left/Down and Right/Up step by 0.05, PageUp/PageDown by
    /// 0.25, and Home/End jump to the ends.
    #[track_caller]
    pub fn slider(&mut self, value: f64, style: Style) -> (bool, f64) {
        self.slider_impl(value, style, true)
    }
    /// A slider that cannot move while `enabled` is false: its fill is
    /// greyed out, it leaves the Tab ring, and it is exported as disabled.
    #[track_caller]
    pub fn slider_enabled(&mut self, value: f64, style: Style, enabled: bool) -> (bool, f64) {
        self.slider_impl(value, style, enabled)
    }
    #[track_caller]
    fn slider_impl(&mut self, value: f64, style: Style, enabled: bool) -> (bool, f64) {
        let t = self.ext.theme;
        // NaN never equals itself, so a bound signal would change every frame.
        let value = if value.is_nan() { 0.0 } else { value };
        let (mut v, mut changed) = (value.clamp(0.0, 1.0), false);
        let id = self.node_id_peek(Kind::Slider);
        if enabled {
            self.register_page_key_consumer(id);
        }
        let focused = enabled && self.focus_register_passive(id);
        if enabled {
            if self.focus_target == Some(id) && focused {
                let target = match self.input.key {
                    Some(KeyAction::Right | KeyAction::Up) => Some(v + 0.05),
                    Some(KeyAction::Left | KeyAction::Down) => Some(v - 0.05),
                    Some(KeyAction::PageUp) => Some(v + 0.25),
                    Some(KeyAction::PageDown) => Some(v - 0.25),
                    Some(KeyAction::Home) => Some(0.0),
                    Some(KeyAction::End) => Some(1.0),
                    _ => None,
                };
                if let Some(nv) = target {
                    let nv = nv.clamp(0.0, 1.0);
                    changed = (nv - v).abs() > f64::EPSILON;
                    v = nv;
                }
            }
            if !changed {
                if let Some((target, AccessValue::Number(nv))) = &self.input.access_value {
                    if *target == id && nv.is_finite() && !self.blocked_by_modal() {
                        let nv = nv.clamp(0.0, 1.0);
                        changed = (nv - v).abs() > f64::EPSILON;
                        v = nv;
                    }
                } else if self.input.mouse_down {
                    if let (Some(r), Some(m)) = (self.prev_rect(id), self.input.mouse) {
                        if r.inflate(6.0).contains(m) && !self.occluded(m) {
                            let nv = ((m.x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0) as f64;
                            if (nv - v).abs() > f64::EPSILON {
                                (v, changed) = (nv, true);
                            }
                        }
                    }
                }
            }
        }
        let style = if enabled {
            style
        } else {
            let bg = t.disabled_fill(style.bg.unwrap_or(t.accent));
            style.bg(bg)
        };
        let idx = self.push_node(Kind::Slider, "", style, v, false);
        self.arena.get_mut(idx).set_disabled(!enabled);
        if enabled && *self.focus == Some(id) {
            self.focused_control = Some(idx);
        }
        (changed, v)
    }

    /// Single-line text field over a `String`. Caret, selection and undo
    /// history live in the `App`, keyed by the field's id. Returns `true`
    /// when the text changed.
    #[track_caller]
    pub fn text_input(&mut self, buf: &mut String, placeholder: &str, style: Style) -> bool {
        self.edit_field(buf, placeholder, style, false, true).0
    }

    /// A [`text_input`](Self::text_input) that cannot be edited while
    /// `enabled` is false: greyed out, out of the Tab ring, exported as
    /// disabled to assistive technology.
    #[track_caller]
    pub fn text_input_enabled(
        &mut self,
        buf: &mut String,
        placeholder: &str,
        style: Style,
        enabled: bool,
    ) -> bool {
        self.edit_field(buf, placeholder, style, false, enabled).0
    }

    /// A single-line password field over a `String`: the text is drawn as
    /// one bullet per character (including IME composition), so neither the
    /// scene nor the accessibility tree ever contains the real text. Editing
    /// (caret, selection, paste, undo) works on the real buffer. Returns
    /// `true` when the text changed.
    #[track_caller]
    pub fn password_input(&mut self, buf: &mut String, placeholder: &str, style: Style) -> bool {
        self.edit_field(buf, placeholder, style, true, true).0
    }

    /// A password field whose masking can be toggled, e.g. by your own
    /// "show password" checkbox: `shown` draws the real text like
    /// [`text_input`](Self::text_input). While `enabled` is false the field
    /// cannot be edited.
    #[track_caller]
    pub fn password_input_shown(
        &mut self,
        buf: &mut String,
        placeholder: &str,
        style: Style,
        shown: bool,
        enabled: bool,
    ) -> bool {
        self.edit_field(buf, placeholder, style, !shown, enabled).0
    }

    #[track_caller]
    fn edit_widget<B: EditTarget>(&mut self, buf: &mut B, placeholder: &str, style: Style) -> bool {
        let (changed, moved) = self.edit_field(buf, placeholder, style, false, true);
        changed || moved
    }

    pub(crate) fn pointer_drag(&mut self, id: NodeId, prev: Option<Rect>) -> Option<(Point, bool)> {
        let inp = self.input;
        let pressed = inp.click_edge && prev.is_some_and(|r| self.hovered_rect(r));
        let dragging = !inp.click_edge && inp.mouse_down && *self.capture == Some(id);
        if pressed {
            *self.capture = Some(id);
        }
        (pressed || dragging)
            .then_some(inp.mouse)
            .flatten()
            .map(|m| (m, dragging))
    }

    pub(crate) fn release_capture(&mut self, id: NodeId) {
        if *self.capture == Some(id) && !self.input.mouse_down {
            *self.capture = None;
        }
    }

    pub(crate) fn handle_text_input<T: TextEditable>(&mut self, target: &mut T) -> bool {
        let inp = self.input;
        let comp = inp
            .ime_composition
            .as_deref()
            .is_some_and(|s| !s.is_empty());
        let ed = target.editable();
        let mut changed = false;
        if !comp {
            if let Some(cmd) = inp.command {
                match cmd {
                    EditCommand::SelectAll => target.select_all(),
                    EditCommand::Copy => {
                        if let Some(t) = target.copy() {
                            self.clipboard_out = Some(t);
                        }
                    }
                    EditCommand::Cut if ed => {
                        if let Some(t) = target.cut() {
                            (self.clipboard_out, changed) = (Some(t), true);
                        }
                    }
                    EditCommand::Undo if ed => changed |= target.undo(),
                    EditCommand::Redo if ed => changed |= target.redo(),
                    _ => {}
                }
            }
            if let Some(k) = inp.key {
                changed |= target.handle_key(k, inp.mods);
            }
            if inp.backspace && ed {
                changed |= target.backspace(inp.mods.word);
            }
            if ed && !inp.text.is_empty() {
                changed |= target.insert(&sanitize(&inp.text, T::MULTILINE_TYPED));
            }
        }
        if ed {
            if let Some(p) = &inp.paste {
                changed |= target.paste(&sanitize(p, T::MULTILINE_PASTE));
            }
            if let Some(c) = &inp.ime_commit {
                changed |= target.paste(&sanitize(c, T::MULTILINE_PASTE));
            }
        }
        changed
    }

    /// The shared text-field engine: pointer, keys, shortcuts, typed text,
    /// paste and IME go through one [`EditState`]. Returns (text changed,
    /// caret or selection moved). `masked` draws one bullet per character
    /// without touching the real buffer; `enabled == false` leaves the
    /// field out of the Tab ring and ignores all editing input.
    #[track_caller]
    fn edit_field<B: EditTarget>(
        &mut self,
        buf: &mut B,
        placeholder: &str,
        style: Style,
        masked: bool,
        enabled: bool,
    ) -> (bool, bool) {
        /// The last field is true for a masked password, which never reaches the
        /// clipboard.
        struct FieldAdapter<'a, B>(&'a mut EditState, &'a mut B, bool);
        impl<B: EditTarget> TextEditable for FieldAdapter<'_, B> {
            const MULTILINE_TYPED: bool = B::MULTILINE;
            const MULTILINE_PASTE: bool = B::MULTILINE;
            fn select_all(&mut self) {
                self.0.select_all(&self.1.text());
            }
            fn copy(&self) -> Option<String> {
                if self.2 {
                    return None;
                }
                self.0.selected_text(&self.1.text()).map(Into::into)
            }
            fn cut(&mut self) -> Option<String> {
                if self.2 {
                    return None;
                }
                self.0.cut(self.1)
            }
            fn undo(&mut self) -> bool {
                self.0.undo(self.1)
            }
            fn redo(&mut self) -> bool {
                self.0.redo(self.1)
            }
            fn backspace(&mut self, word: bool) -> bool {
                self.0.backspace(self.1, word, &Seg)
            }
            fn insert(&mut self, s: &str) -> bool {
                self.0.insert(self.1, s)
            }
            fn paste(&mut self, s: &str) -> bool {
                self.0.paste(self.1, s)
            }
            fn handle_key(&mut self, k: KeyAction, mods: KeyMods) -> bool {
                let motion = match k {
                    KeyAction::Left => Some(Motion::Left),
                    KeyAction::Right => Some(Motion::Right),
                    KeyAction::Home if mods.word || !B::MULTILINE => Some(Motion::Start),
                    KeyAction::End if mods.word || !B::MULTILINE => Some(Motion::EndOfText),
                    KeyAction::Home => Some(Motion::Home),
                    KeyAction::End => Some(Motion::End),
                    KeyAction::Up if B::MULTILINE => Some(Motion::Up),
                    KeyAction::Down if B::MULTILINE => Some(Motion::Down),
                    KeyAction::Up | KeyAction::PageUp => Some(Motion::Start),
                    KeyAction::Down | KeyAction::PageDown => Some(Motion::EndOfText),
                    _ => None,
                };
                if let Some(m) = motion {
                    self.0.move_caret(&self.1.text(), m, mods, &Seg);
                }
                match k {
                    KeyAction::Delete => self.0.delete(self.1, mods.word, &Seg),
                    KeyAction::Enter if B::MULTILINE => self.0.insert(self.1, "\n"),
                    _ => false,
                }
            }
        }
        let id = self.node_id_peek(Kind::TextInput);
        if enabled {
            self.register_page_key_consumer(id);
        }
        let focused = enabled && self.focus_register(id);
        let inp = self.input;
        let mut st = self.edit_states.remove(&id).unwrap_or_else(|| {
            let mut st = EditState::new(buf.caret().unwrap_or(usize::MAX));
            st.clamp(&buf.text());
            st
        });
        if let Some(c) = buf.caret().filter(|&c| c != st.cursor()) {
            st.set_cursor(&buf.text(), c, false); // moved by the app
        }
        st.clamp(&buf.text());
        let before = (st.cursor(), st.anchor());
        let comp = inp.ime_composition.as_deref().filter(|s| !s.is_empty());
        let mut changed = false;
        if let Some((target, AccessValue::Text(value))) = &inp.access_value {
            if enabled && *target == id && !self.blocked_by_modal() {
                let value = sanitize(value, B::MULTILINE);
                if buf.text() != value {
                    st.select_all(&buf.text());
                    changed = st.paste(buf, &value);
                    buf.set_caret(st.cursor());
                }
            }
        }
        let prev = self.prev_rect(id);
        if focused {
            if let (Some((m, dragging)), Some(r)) = (self.pointer_drag(id, prev), prev) {
                let text = buf.text();
                let measure = field_measure(self.text_cache, &style);
                // Hit-test against what is drawn: bullets when masked. The
                // hit is a char index in the drawing, mapped back to a byte
                // offset in the real buffer for the EditState.
                let drawn;
                let (drawn_text, cursor_in_drawn) = if masked {
                    drawn = mask_chars(&text);
                    (drawn.as_str(), mask_byte(&text, st.cursor()))
                } else {
                    (text.as_ref(), st.cursor())
                };
                let g = FieldGeom::new(r, &style, drawn_text, Some(cursor_in_drawn), &measure);
                let hit = g.hit(drawn_text, m.x, m.y, &measure);
                let at = if masked {
                    unmask_byte(&text, &drawn_text[..hit.min(drawn_text.len())])
                } else {
                    hit
                };
                if !dragging && inp.click_edge && inp.click_count >= 3 {
                    let range = if B::MULTILINE {
                        line_range(&text, at)
                    } else {
                        0..text.len()
                    };
                    st.select(&text, range);
                } else if !dragging && inp.click_edge && inp.click_count == 2 {
                    let range = word_range(&text, at);
                    st.select(&text, range);
                } else {
                    st.set_cursor(&text, at, dragging || inp.mods.shift);
                }
            }
            changed |= self.handle_text_input(&mut FieldAdapter(&mut st, buf, masked));
            buf.set_caret(st.cursor());
        }
        self.release_capture(id);
        let moved = (st.cursor(), st.anchor()) != before;
        let text = buf.text();
        if let Some(fields) = &mut self.native_text {
            fields.insert(id, (text.to_string(), masked, B::MULTILINE));
        }
        let (shown, caret) = match (focused, comp) {
            (true, Some(c)) => {
                let (p, at, r) = st.preedit_preview(&text, c, inp.ime_cursor);
                let caret = TextCaret {
                    cursor: at as u32,
                    anchor: at as u32,
                    preedit_start: r.start as u32,
                    preedit_end: r.end as u32,
                    ..Default::default()
                };
                (std::borrow::Cow::Owned(p), Some(caret))
            }
            (true, None) => {
                let caret = TextCaret {
                    cursor: st.cursor() as u32,
                    anchor: st.anchor().unwrap_or(st.cursor()) as u32,
                    ..Default::default()
                };
                (text, Some(caret))
            }
            (false, _) => (text, None),
        };
        // The scene builder positions the caret in the drawn text, so a
        // masked field's caret (and preedit range) must be converted into
        // bullet coordinates; the real buffer keeps real offsets.
        let (shown, caret) = if masked {
            let drawn = mask_chars(&shown);
            let caret = caret.map(|c| {
                let conv = |byte: u32| mask_byte(&shown, byte as usize) as u32;
                TextCaret {
                    cursor: conv(c.cursor),
                    anchor: conv(c.anchor),
                    preedit_start: conv(c.preedit_start),
                    preedit_end: conv(c.preedit_end),
                    ..c
                }
            });
            (std::borrow::Cow::Owned(drawn), caret)
        } else {
            (shown, caret)
        };
        if let (Some(c), Some(r)) = (caret, prev) {
            let measure = field_measure(self.text_cache, &style);
            let g = FieldGeom::new(r, &style, &shown, Some(c.cursor as usize), &measure);
            self.ime_area = Some(g.caret_rect(&shown, c.cursor as usize, &measure));
        }
        let style = if enabled {
            style
        } else {
            let t = self.ext.theme;
            let bg = t.disabled_fill(style.bg.unwrap_or(t.field));
            let border = t.disabled_fill(style.border.unwrap_or(t.border_strong));
            let fg = t.disabled_fill(if style.fg == Style::DEFAULT_FG {
                t.text_muted
            } else {
                style.fg
            });
            style.bg(bg).border(border).fg(fg)
        };
        let empty = shown.is_empty();
        let idx = if empty {
            let ph_fg = if enabled {
                Color::from_hex(PLACEHOLDER_FG)
            } else {
                style.fg
            };
            self.push_node(Kind::TextInput, placeholder, style.fg(ph_fg), 0.0, false)
        } else {
            self.push_node(Kind::TextInput, &shown, style, 0.0, false)
        };
        self.arena.get_mut(idx).set_disabled(!enabled);
        self.set_caret(
            id,
            caret.map(|c| if empty { TextCaret::default() } else { c }),
        );
        self.edit_states.insert(id, st);
        (changed, moved)
    }

    /// Host a foreign/custom widget (measured, painted, evented through the
    /// `CustomWidget` trait). Returns true if it consumed an event this frame.
    /// Pressing the widget captures the pointer: drag events keep arriving
    /// (with `dragging=true`) even outside its rect, until release.
    /// Repaints are driven by the widget's `damage_key()` (mixed into its
    /// node hash) plus forced damage when an event is handled.
    #[track_caller]
    pub fn custom(&mut self, widget: Box<dyn CustomWidget>, style: Style) -> bool {
        let id = self.node_id_peek(Kind::Custom);
        let prev = self.prev_rect(id);
        let (clicked, was_cap) = (
            prev.is_some_and(|r| self.clicked_rect(r)),
            *self.capture == Some(id),
        );
        if clicked {
            *self.capture = Some(id);
        }
        let released = was_cap && !self.input.mouse_down;
        let ev = WidgetEvent {
            mouse: self.input.mouse,
            clicked,
            dragging: self.input.mouse_down && (clicked || was_cap),
            released,
        };
        let handled = if self.input.access_click == Some(id)
            && !self.blocked_by_modal()
            && widget
                .accessibility()
                .is_some_and(|i| i.role == AccessRole::Button)
        {
            prev.is_some_and(|r| {
                widget.on_event(
                    r,
                    &WidgetEvent {
                        mouse: Some(rect_center(r)),
                        clicked: true,
                        dragging: false,
                        released: false,
                    },
                )
            })
        } else if clicked || was_cap {
            prev.is_some_and(|r| widget.on_event(r, &ev))
        } else {
            false
        };
        if released {
            *self.capture = None;
        }
        if widget.focusable() {
            self.focus_register(id);
        }
        let dkey = widget.damage_key();
        let idx = self.push_node(Kind::Custom, "", style, 0.0, false);
        debug_assert_eq!(self.arena.get(idx).id, id);
        self.arena.get_mut(idx).custom_hash = dkey;
        if handled {
            self.force_damage.push(id);
        }
        if let Some(info) = widget.accessibility() {
            self.access.insert(id, info);
        }
        self.customs.insert(id, widget);
        handled
    }

    /// Wheel movement over the current container's previous bounds.
    /// Pointer presses take precedence because hit tests use those same bounds.
    pub fn scroll_y(&self) -> f32 {
        self.scroll_y_over(self.stack.last().expect("ui has a root").parent_id)
    }

    /// Virtualised list (CPUI's headline case): renders only the rows inside
    /// `[scroll, scroll + viewport_h)`, with spacer heights standing in for
    /// the skipped ranges, so a 100,000-row list costs one viewport of nodes.
    /// `render_row` must produce rows of exactly `row_h` height.
    #[track_caller]
    pub fn virtual_list(
        &mut self,
        total: usize,
        row_h: f32,
        scroll: f32,
        vp_h: f32,
        mut render_row: impl FnMut(&mut Self, usize),
    ) {
        if row_h <= 0.0 || total == 0 {
            return;
        }
        let scroll = scroll.clamp(0.0, (total as f32 * row_h - vp_h).max(0.0));
        let rows = visible_rows(
            total,
            f64::from(scroll / row_h),
            f64::from((scroll + vp_h) / row_h),
        );
        if rows.start > 0 {
            self.spacer(Style::default().height(rows.start as f32 * row_h));
        }
        let rem = total - rows.end;
        for i in rows {
            render_row(self, i);
        }
        if rem > 0 {
            self.spacer(Style::default().height(rem as f32 * row_h));
        }
    }

    /// Renders complete rows in a fixed-height viewport. Wheel steps accumulate
    /// in pixels and snap to row boundaries; Page Up/Down works while the list
    /// or a row control has keyboard focus. Rows must fit the controller's height.
    ///
    /// `row_key` returns a unique, stable item ID. `index_of` resolves a focused
    /// item after a reorder or deletion, and is called only when its old index
    /// no longer holds that ID. Render each row's controls in stable positions
    /// within the row to preserve their focus when the item moves.
    #[track_caller]
    pub fn virtual_scroll(
        &mut self,
        state: &mut ScrollController,
        total: usize,
        vp_h: f32,
        row_key: impl Fn(usize) -> u64,
        index_of: impl Fn(u64) -> Option<usize>,
        mut render_row: impl FnMut(&mut Self, usize, u64),
    ) {
        let auto_fill = !vp_h.is_finite() || vp_h <= 0.0;
        let peek_id = self.node_id_peek(Kind::Container);
        let eff_h = if auto_fill {
            self.prev_rect(peek_id)
                .map(|r| r.h)
                .filter(|&h| h > 0.0)
                .unwrap_or_else(|| self.viewport.map_or(0.0, |v| v.h))
        } else {
            vp_h.max(0.0)
        };
        let page = ((f64::from(eff_h) / f64::from(state.row_height)) as usize).min(total);
        let box_style = if auto_fill {
            Style::default().grow(1.0).clip()
        } else {
            Style::default().height(eff_h).clip()
        };
        let idx = self.push_node(Kind::Container, "", box_style, 0.0, false);
        let list_id = self.arena.get(idx).id;
        self.register_page_key_consumer(list_id);
        let focused_row = state
            .focused_row
            .take()
            .filter(|&(id, _, _)| self.focus_target == Some(id));
        let (delta, requested) = (
            std::mem::take(&mut state.pending_delta),
            state.pending_row.take(),
        );
        if page == 0 {
            state.offset = 0.0;
            return;
        }
        self.push_frame(idx);
        state.scroll_by(self.scroll_y());
        let (delta, max_off) = (
            delta + std::mem::take(&mut state.pending_delta),
            (total - page) as f64,
        );
        state.offset = (state.offset + delta).clamp(0.0, max_off);
        let access_scroll = match self.input.access_value {
            Some((
                target,
                AccessValue::Scroll {
                    forward,
                    page: by_page,
                },
            )) if target == list_id && !self.blocked_by_modal() => {
                let amount = if by_page { page as f64 } else { 1.0 };
                Some(if forward { amount } else { -amount })
            }
            _ => None,
        };
        let page_delta = if let Some(delta) = access_scroll {
            delta
        } else if self.focus_target == Some(list_id) || focused_row.is_some() {
            match self.input.key {
                Some(KeyAction::PageUp) => -(page as f64),
                Some(KeyAction::PageDown) => page as f64,
                _ => 0.0,
            }
        } else {
            0.0
        };
        if let Some(i) = requested {
            state.reveal(i.min(total - 1), page);
        } else if page_delta != 0.0 {
            state.offset = (state.offset + page_delta).clamp(0.0, max_off).floor();
        } else if delta == 0.0 {
            if let Some((_, key, old)) = focused_row {
                let i = if old < total && row_key(old) == key {
                    Some(old)
                } else {
                    index_of(key).filter(|&i| i < total && row_key(i) == key)
                };
                if let Some(i) = i {
                    state.reveal(i, page);
                }
            }
        }
        self.focus_register(list_id);
        self.set_access(list_id, AccessRole::List, "Scrollable list");
        if total > page {
            self.access_state
                .entry(list_id)
                .or_default()
                .set_scrollable(true);
        }
        let first = state.offset.floor();
        for i in visible_rows(total, first, first + page as f64) {
            let (key, fs) = (row_key(i), self.focusables.len());
            self.key(key);
            self.column(Style::default().height(state.row_height), |ui| {
                render_row(ui, i, key)
            });
            if let Some(id) = self.focus.filter(|id| self.focusables[fs..].contains(id)) {
                state.focused_row = Some((id, key, i));
            }
        }
        if focused_row.is_some() && state.focused_row.is_none() {
            *self.focus = Some(list_id);
        }
        if *self.focus == Some(list_id) {
            let sid = self.arena.get(idx).style;
            let mut st = self.styles.get(sid).clone();
            (st.bg, st.border) = (Some(Color::TRANSPARENT), Some(Color::from_hex(0xffe080)));
            let new_sid = self.styles.intern(st);
            self.arena.get_mut(idx).style = new_sid;
        }
        self.stack.pop();
    }
}

// ---------------------------------------------------------------- App

/// Aggregated frame-profiler snapshot combining lifetime counters and ratios.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameProfile {
    /// Total frames run.
    pub frames: u64,
    /// Frames skipped entirely (unchanged tree hash).
    pub skipped_frames: u64,
    /// Frames where paint was skipped.
    pub paint_skipped_frames: u64,
    /// Cumulative node count.
    pub nodes: u64,
    /// Cumulative display-item count.
    pub items: u64,
    /// Cumulative draw-batch count.
    pub batches: u64,
    /// Lifetime layout-cache hits.
    pub layout_hits: u64,
    /// Lifetime layout-cache misses.
    pub layout_misses: u64,
}

impl FrameProfile {
    /// Fraction of frames skipped while idle (`0.0..=1.0`).
    pub fn skip_rate(&self) -> f32 {
        if self.frames == 0 {
            0.0
        } else {
            self.skipped_frames as f32 / self.frames as f32
        }
    }
    /// Layout-cache hit ratio (`0.0..=1.0`).
    pub fn layout_hit_rate(&self) -> f32 {
        let total = self.layout_hits.saturating_add(self.layout_misses);
        if total == 0 {
            0.0
        } else {
            self.layout_hits as f32 / total as f32
        }
    }
}

/// What one frame did, returned by [`App::frame`].
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameStats {
    /// The view's tree hash was unchanged, so layout and paint were skipped.
    pub skipped: bool,
    /// Nodes in the tree.
    pub nodes: usize,
    /// Scene items built.
    pub items: usize,
    /// Draw batches.
    pub batches: usize,
    /// Damaged regions repainted.
    pub damage_rects: usize,
    /// Total damaged area in square pixels.
    pub damage_area: f32,
    /// Layout-cache hits.
    pub layout_hits: u64,
    /// Layout-cache misses.
    pub layout_misses: u64,
}

/// One entry in the flight recorder: a frame's stats plus its wall-clock
/// duration. The recorder keeps the last eight frames (oldest evicted), so a
/// bug report can attach `App::flight_recorder()` and show exactly what
/// the frame pipeline did frame by frame.
#[derive(Debug, Clone, Copy)]
pub struct FlightRecord {
    /// Frame number.
    pub frame: u64,
    /// Layout and paint were skipped.
    pub skipped: bool,
    /// Nodes in the tree.
    pub nodes: usize,
    /// Scene items built.
    pub items: usize,
    /// Draw batches.
    pub batches: usize,
    /// Damaged regions repainted.
    pub damage_rects: usize,
    /// Total damaged area in square pixels.
    pub damage_area: f32,
    /// Layout-cache hits.
    pub layout_hits: u64,
    /// Layout-cache misses.
    pub layout_misses: u64,
    /// Wall-clock time spent in the frame, in microseconds.
    pub duration_us: u64,
}

const FLIGHT_CAPACITY: usize = 8;
const PERFETTO_CAPACITY: usize = 256;

struct ViewFrameOutput<M> {
    root: usize,
    flow_children: (Option<usize>, u32),
    pending: Vec<M>,
    forced: Vec<NodeId>,
    lazy_node_delta: usize,
    focus_changed: bool,
    has_unused_regions: bool,
    theme_changed: bool,
}

/// Running totals since the app started.
#[derive(Debug, Default)]
pub struct Stats {
    /// Frames run.
    pub frames: u64,
    /// Frames skipped before layout because nothing changed.
    pub skipped_frames: u64,
    /// Frames laid out that had nothing to repaint.
    pub paint_skipped_frames: u64,
    /// Nodes built, summed over frames.
    pub nodes_total: u64,
    /// Scene items built, summed over frames.
    pub items_total: u64,
    /// Draw batches, summed over frames.
    pub batches_total: u64,
    /// Damaged regions, summed over frames.
    pub damage_rects_total: u64,
    /// Memoized subtrees reused without running their closure.
    pub memo_hits: u64,
    /// Memoized subtrees that had to be rebuilt.
    pub memo_misses: u64,
    /// Times the string interner was rebuilt after passing
    /// `INTERNER_COMPACT_BYTES`.
    pub interner_compactions: u64,
}

/// Interned text above which `App` rebuilds its interner (see
/// `Stats::interner_compactions`).
pub const INTERNER_COMPACT_BYTES: usize = 32 << 20;

#[derive(Default)]
struct AppInner {
    arena: Arena<Node>,
    prev_arena: Arena<Node>,
    prev_compact: Vec<PrevNode>,
    arena_holds_prev: bool,
    prev_arena_epoch: u64,
    region_nested_buf: Vec<NodeId>,
    styles: StyleTable,
    carets: CaretTable,
    scroll_offsets: ScrollOffsetTable,
    interner: Interner,
    text_cache: TextCache,
    layout_cache: LayoutCache,
    #[cfg(feature = "taffy-layout")]
    taffy: Option<irui_layout::taffy_layout::RetainedTaffy>,
    prev_rects: Vec<Rect>,
    prev_order: Vec<u32>,
    prev_contiguous: Vec<u8>,
    measured: Vec<MeasuredSlot>,
    prev_lazy: Vec<u32>,
    cur_rects: Vec<Rect>,
    cur_order: Vec<u32>,
    cur_contiguous: Vec<u8>,
    cur_lazy: Vec<u32>,
    built_regions: Vec<u32>,
    lazy_prev_rects: Vec<(NodeId, Rect)>,
    hovered_scene: Vec<DisplayItem>,
    region_order: Vec<u32>,
    region_measured: Vec<MeasuredSlot>,
    region_scratch: Vec<Size>,
    scene_gen: u64,
    arrange_scratch: Vec<Size>,
    retained_cell: std::cell::OnceCell<Retained>,
    prev_rects_cell: std::cell::OnceCell<FastMap<NodeId, Rect>>,
    last_had_motion: bool,
    scene: Vec<DisplayItem>,
    previous_scene: Vec<DisplayItem>,
    scene_has_clips: bool,
    customs: WidgetRegistry,
    access_info: FastMap<NodeId, AccessInfo>,
    access_state: FastMap<NodeId, AccessState>,
    access_numeric: FastMap<NodeId, (f64, f64, f64, f64)>,
    last_live_strings: usize,
    last_live_bytes: usize,
    last_live_styles: usize,
    native_text: Option<FastMap<NodeId, NativeTextBinding>>,
    hit_index: FlatSpatialIndex,
    hit_index_valid: bool,
    cpu_render: bool,
    cpu_present_direct: bool,
    clipboard: Option<Box<dyn Clipboard>>,
    edit_states: irui_core::HiddenEditCache<EditState>,
    copied: Option<String>,
    ime_area: Option<Rect>,
    file_dialog: Option<Box<dyn FileDialog>>,
    perfetto: Option<crate::perfetto::Trace>,
    devtools: Option<crate::devtools::DevTools>,
    flight: VecDeque<FlightRecord>,
    bindings: Vec<(NodeId, BoundValue)>,
    motion: FrameMotion,
    signal_column: SignalColumn,
    executor: Executor,
    pending_force: Vec<NodeId>,
    last_damage: Vec<Rect>,
    ink_damage: InkDamage,
    previous_shadows: Vec<DisplayItem>,
    next_shadows: Vec<DisplayItem>,
    context: Option<Box<dyn Any + Send>>,
    focus: Option<NodeId>,
    pending_native_focus: Option<Option<NodeId>>,
    focusables: Vec<NodeId>,
    memo: MemoCache,
    loc_counts: FastMap<(NodeId, u64, u8), u32>,
    fmt_buf: String,
    ui_stack: UiFrameStack,
    capture: Option<NodeId>,
    last_root_hash: Option<u64>,
    wake_at: Option<Instant>,
    motion_wake_at: Option<Instant>,
    /// Input or focus changes may need one more frame to show their result.
    settle: bool,
    /// Messages ran after building the view, so its snapshot may be stale.
    settle_after_messages: bool,
    last_root: usize,
    last_hover: Option<NodeId>,
    last_mouse: Option<Point>,
    batches: Vec<Batch>,
    pub(crate) ext: widgets::WidgetState,
    /// Physical pixels per logical pixel (HiDPI). 1.0 draws the scene as laid out.
    scale: f32,
    scaled_scene: Vec<DisplayItem>,
    scaled_batches: Vec<Batch>,
    images: ImageStore,
    title: String,
    exit_requested: bool,
    hidden_init: bool,
    presented_frames: u64,
}

impl AppInner {
    fn settle_at(&self) -> Option<Instant> {
        (self.settle || self.settle_after_messages).then(Instant::now)
    }
    #[inline]
    fn prev_nodes(&self) -> &[Node] {
        if self.arena_holds_prev {
            self.arena.as_slice()
        } else {
            self.prev_arena.as_slice()
        }
    }
    #[inline]
    fn prev_nodes_ref(&self) -> PrevNodesRef<'_> {
        if !self.prev_compact.is_empty() {
            PrevNodesRef::Compact(&self.prev_compact)
        } else {
            PrevNodesRef::Full(self.prev_nodes())
        }
    }
    #[inline]
    fn arena_lazy_slot(&self, idx: usize) -> Option<usize> {
        let slots = if self.arena_holds_prev {
            &self.prev_lazy
        } else {
            &self.cur_lazy
        };
        let s = slots.get(idx).copied().unwrap_or(u32::MAX);
        (s != u32::MAX).then_some(s as usize)
    }
    fn rect_of_id(&self, id: NodeId) -> Option<Rect> {
        if let Some(r) = (PrevRects::Lazy {
            cell: &self.prev_rects_cell,
            nodes: self.prev_nodes_ref(),
            rects: &self.prev_rects,
            extra: &[],
            linear_probes: std::cell::Cell::new(0),
        })
        .get(id)
        {
            return Some(r);
        }
        if !self.prev_lazy.is_empty() {
            for (i, &slot) in self.prev_lazy.iter().enumerate() {
                if slot == u32::MAX {
                    continue;
                }
                let e = &self.memo.entries[slot as usize];
                let nodes = e.cached_nodes(&self.memo.node_pool);
                let lrects = e.cached_local_rects(&self.memo.rect_pool);
                if let Some(k) = nodes.iter().position(|n| n.id == id) {
                    if let (Some(&origin), Some(&lr)) = (self.prev_rects.get(i), lrects.get(k)) {
                        return Some(Rect::new(origin.x + lr.x, origin.y + lr.y, lr.w, lr.h));
                    }
                }
            }
        }
        None
    }
    fn retained_map(&self) -> &Retained {
        self.retained_cell.get_or_init(|| {
            let nodes = self.prev_nodes();
            let n = nodes.len();
            let mut rects = FastMap::with_capacity_and_hasher(n, BuildFastHasher);
            let mut hashes = FastMap::with_capacity_and_hasher(n, BuildFastHasher);
            let mut info = FastMap::with_capacity_and_hasher(n, BuildFastHasher);
            let mut order = Vec::with_capacity(self.prev_order.len());
            for &idx in &self.prev_order {
                let i = idx as usize;
                let Some(node) = nodes.get(i) else {
                    continue;
                };
                let origin = self.prev_rects.get(i).copied().unwrap_or(Rect::EMPTY);
                let slot = self.prev_lazy.get(i).copied().unwrap_or(u32::MAX);
                if slot != u32::MAX {
                    let e = &self.memo.entries[slot as usize];
                    let rnodes = e.cached_nodes(&self.memo.node_pool);
                    let lrects = e.cached_local_rects(&self.memo.rect_pool);
                    for (k, rn) in rnodes.iter().enumerate() {
                        let lr = lrects.get(k).copied().unwrap_or(Rect::EMPTY);
                        rects.insert(
                            rn.id,
                            Rect::new(origin.x + lr.x, origin.y + lr.y, lr.w, lr.h),
                        );
                        hashes.insert(rn.id, rn.own_hash);
                        info.insert(rn.id, (rn.kind, rn.text));
                        order.push(rn.id);
                    }
                } else {
                    rects.insert(node.id, origin);
                    hashes.insert(node.id, node.own_hash);
                    info.insert(node.id, (node.kind, node.text));
                    order.push(node.id);
                }
            }
            Retained {
                rects,
                hashes,
                info,
                order,
            }
        })
    }
    fn swap_layout_buffers(&mut self) {
        std::mem::swap(&mut self.prev_rects, &mut self.cur_rects);
        std::mem::swap(&mut self.prev_order, &mut self.cur_order);
        std::mem::swap(&mut self.prev_contiguous, &mut self.cur_contiguous);
    }
    fn invalidate_layout(&mut self) {
        #[cfg(feature = "taffy-layout")]
        {
            self.taffy = None;
        }
        self.invalidate_frame_geometry();
    }
    fn invalidate_frame_geometry(&mut self) {
        self.signal_column = SignalColumn::default();
        self.layout_cache.clear();
        self.prev_arena.reset();
        self.prev_compact = Vec::new();
        self.arena_holds_prev = false;
        self.prev_arena_epoch = self.prev_arena_epoch.wrapping_add(1).max(1);
        self.prev_rects.clear();
        self.prev_order.clear();
        self.prev_contiguous.clear();
        self.measured.clear();
        self.prev_lazy.clear();
        self.cur_lazy.clear();
        self.scene_gen = self.scene_gen.wrapping_add(1);
        self.retained_cell.take();
        self.prev_rects_cell.take();
        self.last_root_hash = None;
        self.hit_index_valid = false;
    }
}

/// Messages handled per frame before the rest wait for the next one, so a
/// command that keeps sending itself messages cannot freeze the UI.
const EFFECT_BUDGET: usize = 1024;

/// A running [`Program`]: owns the model and the retained tree, and turns input into frames.
pub struct App<P: Program> {
    /// The application state.
    pub model: P::Model,
    /// Window size in logical pixels.
    pub viewport: Size,
    /// Built-in CPU renderer used by [`frame`](Self::frame).
    pub renderer: CpuRenderer,
    /// Placeholder device; [`frame`](Self::frame) uses the CPU renderer.
    pub gpu: NullGpu,
    /// Running totals.
    pub stats: Stats,
    inner: AppInner,
    effects: Runtime<P::Msg>,
    subscribed: bool,
    _program: std::marker::PhantomData<P>,
}

fn clip_commands(scene: &[DisplayItem]) -> impl Iterator<Item = (usize, Option<Rect>)> + '_ {
    scene
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            DisplayItem::PushClip { rect } => Some((index, Some(*rect))),
            DisplayItem::PopClip => Some((index, None)),
            _ => None,
        })
}

fn add_clip_damage(
    previous: &[DisplayItem],
    current: &[DisplayItem],
    viewport: Rect,
    damage: &mut Damage,
) {
    let mut previous_clips = clip_commands(previous);
    let mut depth = 0usize;
    let mut outer_clip = None;
    for (index, clip) in clip_commands(current) {
        if previous_clips.next() != Some((index, clip)) {
            damage.add(viewport);
            return;
        }
        if let Some(rect) = clip {
            if depth == 0 {
                outer_clip = Some((index + 1, rect));
            }
            depth += 1;
        } else {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                if let Some((start, rect)) = outer_clip.take() {
                    // Matching clip positions alone say nothing about overflow from changed items.
                    if previous[start..index] != current[start..index] {
                        damage.add(rect.intersect(viewport));
                    }
                }
            }
        }
    }
    if previous_clips.next().is_some() || outer_clip.is_some() {
        damage.add(viewport);
    }
}

impl<P: Program> App<P> {
    /// An app over `model` with a `viewport`-sized CPU framebuffer. No frame is run yet.
    pub fn new(model: P::Model, viewport: Size) -> Self {
        let inner = AppInner {
            styles: StyleTable::new(),
            interner: Interner::new(),
            fmt_buf: String::with_capacity(64),
            ui_stack: UiFrameStack::with_capacity(4),
            scale: 1.0,
            cpu_render: true,
            cpu_present_direct: false,
            title: String::from("IRUI"),
            #[cfg(debug_assertions)]
            devtools: (std::env::var("IRUI_DEVTOOLS").as_deref() == Ok("1")).then(Default::default),
            ..Default::default()
        };
        Self {
            model,
            viewport,
            renderer: CpuRenderer::new_deferred(
                viewport.w as u32,
                viewport.h as u32,
                Theme::dark().background,
            ),
            gpu: NullGpu::default(),
            stats: Stats::default(),
            inner,
            effects: Runtime::default(),
            subscribed: false,
            _program: std::marker::PhantomData,
        }
    }

    /// Install a shaping backend (e.g. cosmic-text); forces a full relayout.
    pub fn set_text_system(&mut self, sys: Rc<dyn TextSystem>) {
        let d = &mut self.inner;
        d.text_cache.set_system(sys);
        d.ink_damage = InkDamage::default();
        d.invalidate_layout();
    }

    /// Choose how long temporarily hidden fields preserve cursor and undo history.
    /// The default drops state immediately; stable widget keys are required on reappearance.
    pub fn set_edit_history_retention(&mut self, policy: irui_core::EditHistoryRetention) {
        self.inner.edit_states.set_policy(policy);
    }

    /// Current policy for hidden field editing state.
    pub fn edit_history_retention(&self) -> irui_core::EditHistoryRetention {
        self.inner.edit_states.policy()
    }

    /// Register an RGBA8 image under `path` so `ui.image(path, ...)` renders its
    /// actual pixels on both CPU and GPU backends.
    pub fn register_image(&mut self, path: &str, image: ImageData) {
        self.inner.images.insert(image_key(path), image);
        self.inner.invalidate_layout();
    }

    /// Forget the image registered under `path`, freeing its pixels here and
    /// its texture on a GPU backend. Returns whether there was one.
    pub fn remove_image(&mut self, path: &str) -> bool {
        let removed = self.inner.images.remove(&image_key(path)).is_some();
        if removed {
            self.inner.invalidate_layout();
        }
        removed
    }

    /// Registered RGBA8 images keyed by [`image_key`].
    pub fn images(&self) -> &ImageStore {
        &self.inner.images
    }

    /// Set the window/accessibility title (used as the root AccessKit window label).
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.inner.title = title.into();
    }

    /// Current window/accessibility title.
    pub fn title(&self) -> &str {
        &self.inner.title
    }

    /// Forget capture for a native control that disappeared before release.
    #[doc(hidden)]
    pub fn cancel_pointer_capture(&mut self, id: NodeId) {
        if self.inner.capture == Some(id) {
            self.inner.capture = None;
        }
    }

    /// Schedule a wakeup after `dur` (animation/timer): the platform loop
    /// sleeps until then (`WaitUntil`) instead of spinning. The frame at or
    /// after the deadline clears it.
    pub fn wake_in(&mut self, dur: Duration) {
        self.inner.wake_at = Some(Instant::now() + dur);
    }
    /// Cancel the wake scheduled by [`Self::wake_in`], if any.
    /// Other sources of redraws are unaffected.
    pub fn cancel_wake(&mut self) {
        self.inner.wake_at = None;
    }
    /// When the host should run the next frame even without input: for a
    /// [`wake_in`](Self::wake_in) timer, an animation, or effects that
    /// are ready or due. `None` means sleep until input or the waker.
    pub fn wake_deadline(&self) -> Option<Instant> {
        self.inner
            .wake_at
            .into_iter()
            .chain(self.inner.motion_wake_at)
            .chain(self.inner.settle_at())
            .chain(self.effects.deadline())
            .chain(
                self.inner
                    .devtools
                    .as_ref()
                    .and_then(|tools| tools.deadline()),
            )
            .min()
    }
    /// Enable app-integrated inspector, paint flashing, dependency tracing,
    /// asset reload and optional input recording. F12 selects, F11 flashes.
    pub fn enable_devtools(&mut self) -> &mut crate::devtools::DevTools {
        self.inner.devtools.get_or_insert_with(Default::default)
    }
    /// Read the enabled developer tools without creating them.
    pub fn devtools(&self) -> Option<&crate::devtools::DevTools> {
        self.inner.devtools.as_ref()
    }
    /// Stop developer tools and schedule one frame to erase visible overlays.
    pub fn disable_devtools(&mut self) {
        if let Some(tools) = self.inner.devtools.take() {
            self.inner.settle |= tools.overlay_was_visible;
            self.inner.last_root_hash = None;
            self.inner.pending_force.push(ROOT_ID);
        }
    }
    /// Whether hosts should refresh the view before using the tree for another action.
    #[doc(hidden)]
    pub fn needs_message_settle(&self) -> bool {
        self.inner.settle_after_messages
    }
    /// Spawn a cooperative task stepped once per frame (before the view).
    pub fn spawn_task(
        &mut self,
        name: impl Into<String>,
        f: impl FnMut() -> bool + 'static,
    ) -> TaskId {
        self.inner.executor.spawn(name, f)
    }
    /// The cooperative task executor.
    pub fn executor(&self) -> &Executor {
        &self.inner.executor
    }
    /// Set keyboard focus by node id (platform adapters / assistive tech).
    pub fn set_focus_by_id(&mut self, id: Option<NodeId>) {
        if id.is_none_or(|id| self.inner.focusables.contains(&id)) {
            self.inner.focus = id;
        }
    }
    /// Clear keyboard focus after platform focus loss, suppressing automatic
    /// text field focus until focus moves again.
    pub fn clear_keyboard_focus(&mut self) {
        self.inner.focus = None;
        self.inner.ext.suppress_autofocus = true;
    }
    /// Apply native keyboard focus in the next frame so widgets can observe
    /// the transition from the previous focus. A missing or non-focusable
    /// target clears focus and suppresses automatic text field focus.
    #[doc(hidden)]
    pub fn queue_native_focus(&mut self, target: Option<NodeId>) {
        self.inner.pending_native_focus = Some(target);
    }
    /// Store a typed ambient context readable via `Ui::context::<T>()`.
    pub fn set_context<T: Any + Send + 'static>(&mut self, ctx: T) {
        self.inner.context = Some(Box::new(ctx));
    }
    /// Request a repaint of a node next frame (external invalidation).
    pub fn request_repaint(&mut self, id: NodeId) {
        self.inner.pending_force.push(id);
    }
    /// Damage rects from the most recent non-skipped frame (empty if the
    /// last frame was skipped). Used by present-with-damage backends.
    pub fn last_damage_rects(&self) -> &[Rect] {
        &self.inner.last_damage
    }
    /// Recent frame records, oldest first. Attach these to bug reports to
    /// show frame skipping, layout, and repaint activity.
    pub fn flight_recorder(&self) -> &VecDeque<FlightRecord> {
        &self.inner.flight
    }
    /// Snapshot the app's lifetime frame and layout-cache counters.
    pub fn frame_profile(&self) -> FrameProfile {
        FrameProfile {
            frames: self.stats.frames,
            skipped_frames: self.stats.skipped_frames,
            paint_skipped_frames: self.stats.paint_skipped_frames,
            nodes: self.stats.nodes_total,
            items: self.stats.items_total,
            batches: self.stats.batches_total,
            layout_hits: self.inner.layout_cache.hits,
            layout_misses: self.inner.layout_cache.misses,
        }
    }
    /// Start a fresh capture of up to 256 CPU frame records. Disabled by default.
    pub fn enable_perfetto_trace(&mut self) {
        self.inner.perfetto = Some(crate::perfetto::Trace::new(PERFETTO_CAPACITY));
    }
    #[cfg(feature = "winit-input")]
    pub(crate) fn trace_wake(&mut self, source: &'static str) {
        if let Some(trace) = &mut self.inner.perfetto {
            trace.next_wake = Some(source);
        }
    }
    /// Write the latest captured frames in Perfetto/Chrome Trace JSON format.
    /// Device spans time the caller, not GPU completion or display presentation.
    pub fn write_perfetto_trace(&self, out: impl std::io::Write) -> std::io::Result<()> {
        self.inner
            .perfetto
            .as_ref()
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Perfetto tracing was not enabled",
                )
            })?
            .write(out)
    }
    /// Installs the clipboard used for paste and copy.
    pub fn set_clipboard(&mut self, cb: Box<dyn Clipboard>) {
        self.inner.clipboard = Some(cb);
    }
    /// Text from the installed clipboard, if any.
    pub fn paste_from_clipboard(&mut self) -> Option<String> {
        self.inner.clipboard.as_mut().and_then(|c| c.get_text())
    }
    /// Copies `text` to the installed clipboard. Returns whether it worked.
    pub fn copy_to_clipboard(&mut self, text: &str) -> bool {
        self.inner
            .clipboard
            .as_mut()
            .is_some_and(|c| c.set_text(text))
    }
    /// Text a field copied or cut this frame, for hosts that own the OS
    /// clipboard. Empty when a [`Clipboard`] was installed with `set_clipboard`.
    pub fn take_copied_text(&mut self) -> Option<String> {
        self.inner.copied.take()
    }
    /// Ask the host runner to close the window and exit cleanly.
    pub fn request_exit(&mut self) {
        self.inner.exit_requested = true;
    }
    /// Cancel an intercepted close request so a host can continue sleeping.
    pub fn cancel_exit_request(&mut self) {
        self.inner.exit_requested = false;
    }
    /// Whether the app has requested a clean exit via [`App::request_exit`] or
    /// [`Ui::request_exit`].
    pub fn exit_requested(&self) -> bool {
        self.inner.exit_requested
    }
    /// Mark whether the current frame is a hidden host initialization frame
    /// (for example building the initial accessibility tree before showing a
    /// window). Hidden frames do not increment [`App::presented_frames`].
    pub fn set_hidden_init(&mut self, hidden: bool) {
        self.inner.hidden_init = hidden;
    }
    /// True while running a hidden initialization frame.
    pub fn is_hidden_init(&self) -> bool {
        self.inner.hidden_init
    }
    /// Number of non-hidden frames presented so far. For headless rendering,
    /// completing a frame counts as presentation.
    pub fn presented_frames(&self) -> u64 {
        self.inner.presented_frames
    }
    /// True once at least one non-hidden frame has been presented.
    pub fn has_presented(&self) -> bool {
        self.inner.presented_frames > 0
    }
    /// Caret rectangle of the focused text field, for the IME candidate
    /// window. `None` when no text field has focus: hosts turn IME off.
    pub fn ime_cursor_area(&self) -> Option<Rect> {
        self.inner.ime_area
    }
    /// Caret and selection of the focused text field, as last drawn.
    pub fn text_caret(&self) -> Option<TextCaret> {
        self.inner.carets.values().next().copied()
    }
    /// Cursor shape requested by the widget currently under the pointer.
    ///
    /// Window hosts call this after each frame and sync the OS cursor when it
    /// changes.
    pub fn cursor_icon(&self) -> CursorIcon {
        let Some(m) = self.inner.last_mouse else {
            return CursorIcon::Default;
        };
        let d = &self.inner;
        let nodes = d.prev_nodes();
        let node_cursor = |n: &Node| -> Option<CursorIcon> {
            if let Some(c) = d.styles.get(n.style).cursor {
                return Some(c);
            }
            if n.is_disabled() {
                return None;
            }
            match n.kind {
                Kind::TextInput => Some(CursorIcon::Text),
                Kind::Button | Kind::Checkbox | Kind::Slider => Some(CursorIcon::Pointer),
                _ => None,
            }
        };
        for &idx in d.prev_order.iter().rev() {
            let i = idx as usize;
            let Some(n) = nodes.get(i) else {
                continue;
            };
            let Some(&r) = d.prev_rects.get(i) else {
                continue;
            };
            let slot = d.prev_lazy.get(i).copied().unwrap_or(u32::MAX);
            if slot != u32::MAX {
                let e = &d.memo.entries[slot as usize];
                if e.has_local_rects {
                    let b = Rect::new(
                        r.x + e.local_bounds.x,
                        r.y + e.local_bounds.y,
                        e.local_bounds.w,
                        e.local_bounds.h,
                    );
                    if !b.contains(m) {
                        continue;
                    }
                    let rnodes = e.cached_nodes(&d.memo.node_pool);
                    let lrects = e.cached_local_rects(&d.memo.rect_pool);
                    for (k, rn) in rnodes.iter().enumerate().rev() {
                        let lr = lrects[k];
                        let rr = Rect::new(r.x + lr.x, r.y + lr.y, lr.w, lr.h);
                        if rr.contains(m) {
                            if let Some(c) = node_cursor(rn) {
                                return c;
                            }
                        }
                    }
                }
            } else if r.contains(m) {
                if let Some(c) = node_cursor(n) {
                    return c;
                }
            }
        }
        CursorIcon::Default
    }
    /// Installs the native file-dialog implementation.
    pub fn set_file_dialog(&mut self, fd: Box<dyn FileDialog>) {
        self.inner.file_dialog = Some(fd);
    }
    /// Blocking platform open-file dialog; `None` if unset or cancelled.
    pub fn pick_open_file(&self, title: &str) -> Option<PathBuf> {
        self.inner
            .file_dialog
            .as_ref()
            .and_then(|d| d.open_file(title))
    }
    /// Blocking platform save-file dialog; `None` if unset or cancelled.
    pub fn pick_save_file(&self, title: &str) -> Option<PathBuf> {
        self.inner
            .file_dialog
            .as_ref()
            .and_then(|d| d.save_file(title))
    }
    /// Blocking platform open-folder dialog; `None` if unset or cancelled.
    pub fn pick_folder(&self, title: &str) -> Option<PathBuf> {
        self.inner
            .file_dialog
            .as_ref()
            .and_then(|d| d.open_folder(title))
    }
    /// Laid-out rectangle of a node from the last frame.
    pub fn rect_of(&self, id: NodeId) -> Option<Rect> {
        self.inner.rect_of_id(id)
    }
    /// Scene items of the last frame.
    pub fn scene(&self) -> &[DisplayItem] {
        &self.inner.scene
    }
    /// Interner resolving the scene's text.
    pub fn interner(&self) -> &Interner {
        &self.inner.interner
    }
    /// Rasterize custom widgets for projection hosts that cannot execute Rust paint.
    /// Images are opaque RGBA. Oversized scenes are downsampled to the projection budget.
    pub fn custom_images(&self) -> Result<Vec<(NodeId, ImageData)>, &'static str> {
        self.custom_images_where(|_| true)
    }

    /// Rasterize only the custom widgets retained by a projection host.
    pub fn custom_images_where(
        &self,
        retain: impl FnMut(NodeId) -> bool,
    ) -> Result<Vec<(NodeId, ImageData)>, &'static str> {
        self.projection_images(false, false, false, retain)
    }

    /// Rasterized custom widgets and registered image widgets for native/browser hosts.
    /// Unregistered paths are left to the browser's image projection.
    pub fn projected_images(&self) -> Result<Vec<(NodeId, ImageData)>, &'static str> {
        self.projection_images(true, true, false, |_| true)
    }

    /// Rasterize retained custom and image nodes after the host projects the tree.
    pub fn projected_images_where(
        &self,
        retain: impl FnMut(NodeId) -> bool,
    ) -> Result<Vec<(NodeId, ImageData)>, &'static str> {
        self.projection_images(true, false, false, retain)
    }

    #[cfg(feature = "web")]
    pub(crate) fn browser_projected_images(
        &self,
    ) -> Result<Vec<(NodeId, ImageData)>, &'static str> {
        self.projection_images(true, true, true, |_| true)
    }

    fn projection_images(
        &self,
        include_images: bool,
        registered_only: bool,
        transparent: bool,
        mut retain: impl FnMut(NodeId) -> bool,
    ) -> Result<Vec<(NodeId, ImageData)>, &'static str> {
        let mut sources = Vec::new();
        let mut opacity_by_id = FastMap::default();
        for node in self.arena_snapshot() {
            let parent_opacity = node
                .parent
                .and_then(|id| opacity_by_id.get(&id).copied())
                .unwrap_or(1.0);
            // The browser composes opacity on the corresponding DOM subtree.
            let opacity = if transparent {
                1.0
            } else {
                parent_opacity * node.style.opacity.clamp(0.0, 1.0)
            };
            opacity_by_id.insert(node.id, opacity);
            let image = include_images
                && node.kind == Kind::Image
                && (!registered_only || self.images().contains_key(&image_key(&node.text)));
            if !(image || node.kind == Kind::Custom && self.inner.customs.contains_key(&node.id))
                || !retain(node.id)
            {
                continue;
            }
            let (width, height) = (f64::from(node.rect.w), f64::from(node.rect.h));
            if !width.is_finite() || !height.is_finite() {
                return Err("non-finite projected image extent");
            }
            if width <= 0.0 || height <= 0.0 {
                continue;
            }
            if sources.len() == MAX_PROJECTED_IMAGES {
                return Err("too many projected images");
            }
            let scale = (f64::from(MAX_PROJECTED_SIDE) / width.max(height)).min(1.0);
            sources.push((node, width, height, scale, opacity));
        }
        let extent = |width: f64, height: f64, scale: f64| {
            (
                (width * scale)
                    .ceil()
                    .clamp(1.0, f64::from(MAX_PROJECTED_SIDE)) as u32,
                (height * scale)
                    .ceil()
                    .clamp(1.0, f64::from(MAX_PROJECTED_SIDE)) as u32,
            )
        };
        let fits = |resolution: f64| {
            let mut remaining = MAX_PROJECTED_PIXELS;
            sources.iter().all(|(_, width, height, scale, _)| {
                let (w, h) = extent(*width, *height, scale * resolution);
                let Some(left) = remaining.checked_sub(w as usize * h as usize) else {
                    return false;
                };
                remaining = left;
                true
            })
        };
        // Maximize a shared resolution while keeping every image in the frame.
        let resolution = if fits(1.0) {
            1.0
        } else {
            let (mut low, mut high) = (0.0, 1.0);
            for _ in 0..20 {
                let middle = (low + high) * 0.5;
                if fits(middle) {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            low
        };
        let mut images = Vec::with_capacity(sources.len());
        let mut scaled_items = Vec::new();
        for (node, logical_width, logical_height, scale, opacity) in sources {
            let scale = scale * resolution;
            let (width, height) = extent(logical_width, logical_height, scale);
            let rect = Rect::new(0.0, 0.0, node.rect.w, node.rect.h);
            let mut items = vec![DisplayItem::PushClip { rect }];
            if node.kind == Kind::Custom {
                let Some(widget) = self.inner.customs.get(&node.id) else {
                    continue;
                };
                widget.paint(rect, &mut items);
            } else {
                let path = self
                    .inner
                    .interner
                    .lookup(&node.text)
                    .ok_or("image key is absent from the interner")?;
                let width = node.style.width.map_or(rect.w, |width| width.min(rect.w));
                let height = node
                    .style
                    .height
                    .map_or(rect.h, |height| height.min(rect.h));
                if opacity > 0.001 {
                    items.push(DisplayItem::Image {
                        rect: Rect::new(
                            (rect.w - width) * 0.5,
                            (rect.h - height) * 0.5,
                            width,
                            height,
                        ),
                        path,
                        radius: node.style.radius,
                        opacity: (255.0 * opacity + 0.5) as u8,
                    });
                }
            }
            items.push(DisplayItem::PopClip);
            let items = if scale == 1.0 {
                &items
            } else {
                scale_items_into(&items, scale as f32, &mut scaled_items);
                &scaled_items
            };
            let rgba = if transparent {
                let black = self.rasterize_with_clear(width, height, items, Color::BLACK);
                let white = self.rasterize_with_clear(width, height, items, Color::WHITE);
                black
                    .fb
                    .iter()
                    .zip(&white.fb)
                    .flat_map(|(&black, &white)| {
                        let channels =
                            |pixel: u32| [(pixel >> 16) & 255, (pixel >> 8) & 255, pixel & 255];
                        let [r, g, b] = channels(black);
                        let [wr, wg, wb] = channels(white);
                        // The difference in background contribution is the remaining transparency.
                        let alpha = 255
                            - ((wr.saturating_sub(r)
                                + wg.saturating_sub(g)
                                + wb.saturating_sub(b)
                                + 1)
                                / 3);
                        if alpha == 0 {
                            [0, 0, 0, 0]
                        } else {
                            let straight = |c: u32| ((c * 255 + alpha / 2) / alpha).min(255) as u8;
                            [straight(r), straight(g), straight(b), alpha as u8]
                        }
                    })
                    .collect()
            } else {
                self.rasterize_snapshot(width, height, items)
                    .fb
                    .iter()
                    .flat_map(|pixel| {
                        [(*pixel >> 16) as u8, (*pixel >> 8) as u8, *pixel as u8, 255]
                    })
                    .collect()
            };
            images.push((
                node.id,
                ImageData::new(width, height, rgba).ok_or("invalid custom canvas image")?,
            ));
        }
        Ok(images)
    }
    /// Text measurement cache.
    pub fn text_cache(&self) -> &TextCache {
        &self.inner.text_cache
    }
    /// Layout cache.
    pub fn layout_cache(&self) -> &LayoutCache {
        &self.inner.layout_cache
    }
    /// Accessibility descriptions collected from custom widgets this frame,
    /// keyed by node id (see `CustomWidget::accessibility`).
    pub fn accessibility(&self) -> &FastMap<NodeId, AccessInfo> {
        &self.inner.access_info
    }
    /// Last frame's retained layout state.
    pub fn retained(&self) -> &Retained {
        self.inner.retained_map()
    }
    /// Subtrees cached by `Ui::memo` and `Ui::reactive`.
    pub fn memo_cache(&self) -> &MemoCache {
        &self.inner.memo
    }
    /// Run `msg` through [`Program::update`] now and start the task it
    /// returns. Its messages arrive on later frames.
    pub fn dispatch(&mut self, msg: P::Msg) {
        self.update(msg);
    }
    /// The current theme.
    pub fn theme(&self) -> &Theme {
        &self.inner.ext.theme
    }
    /// Switch theme; the next frame repaints the whole window with it.
    /// A view can also switch with [`Ui::set_theme`].
    pub fn set_theme(&mut self, theme: Theme) {
        self.inner.ext.theme = theme;
    }
    #[cfg(feature = "automation")]
    pub(crate) fn is_custom_widget(&self, id: NodeId) -> bool {
        self.inner.customs.contains_key(&id)
    }
    fn update(&mut self, msg: P::Msg) {
        let cmd = P::update(&mut self.model, msg);
        self.effects.spawn(cmd);
        self.subscribed = false;
    }

    /// Fold effect results into the model: run due timers and subscriptions,
    /// poll woken futures, and pass their messages to `update`, until nothing
    /// is ready or the per-frame budget is spent. Returns how many messages
    /// were handled. [`frame`](Self::frame) calls this before `view`; tests
    /// and custom hosts can call it directly.
    pub fn run_effects(&mut self) -> usize {
        let mut handled = 0;
        while handled < EFFECT_BUDGET {
            self.effects.poll(Instant::now());
            let Some(msg) = self.effects.pop() else { break };
            self.update(msg);
            handled += 1;
        }
        self.resubscribe();
        handled
    }

    fn resubscribe(&mut self) {
        if !self.subscribed {
            self.subscribed = true;
            self.effects.subscribe(P::subscription(&self.model));
        }
    }

    /// Futures, timers and queued messages from tasks that have not
    /// delivered their result yet. Zero means only input, subscriptions or a
    /// [`wake_in`](Self::wake_in) timer can wake the app.
    pub fn effects_in_flight(&self) -> usize {
        self.effects.in_flight()
    }

    /// Subscriptions currently running, from the last
    /// [`Program::subscription`] call.
    pub fn subscriptions_running(&self) -> usize {
        self.effects.subscriptions()
    }

    /// Run frames until every task has delivered its result, sleeping
    /// until the next timer or wake-up in between. Returns `false` if effects
    /// are still in flight after `timeout`. Running subscriptions do not keep
    /// this waiting. Meant for tests and headless tools.
    pub fn settle(&mut self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        loop {
            self.frame(&FrameInput::default());
            if self.effects.in_flight() == 0 {
                return true;
            }
            let now = Instant::now();
            if now >= end {
                return false;
            }
            // Background work signals through the waker, which a headless
            // caller has no loop for, so check back at least every millisecond.
            let next = self
                .effects
                .deadline()
                .unwrap_or(end)
                .min(now + Duration::from_millis(1));
            std::thread::sleep(next.min(end).saturating_duration_since(now));
        }
    }

    /// Set the callback that wakes the host's event loop when a background
    /// effect finishes. It may be called from any thread; it should make the
    /// host run a frame soon (for winit, send an event through an
    /// `EventLoopProxy`). The built-in runners set this for you.
    pub fn set_waker(&mut self, waker: impl Fn() + Send + Sync + 'static) {
        self.effects.set_waker(std::sync::Arc::new(waker));
    }

    /// Set the HiDPI scale factor: physical pixels per logical pixel.
    ///
    /// `viewport`, layout, hit testing, input positions and the
    /// accessibility tree stay in logical pixels. The CPU framebuffer, the
    /// scene handed to the `GpuDevice` and [`App::last_damage_rects`] are in
    /// physical pixels (`logical * scale`). Window hosts call this with the
    /// platform scale factor, so a 2x display draws crisp text at the same
    /// apparent size as a 1x display. Non-finite or non-positive values
    /// reset the scale to 1.0.
    pub fn set_scale_factor(&mut self, scale: f32) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        if scale != self.inner.scale {
            self.inner.scale = scale;
            self.resize(self.viewport);
        }
    }

    /// The HiDPI scale factor set by [`App::set_scale_factor`] (1.0 by default).
    pub fn scale_factor(&self) -> f32 {
        self.inner.scale
    }

    /// Enable or disable the built-in CPU software framebuffer (`self.renderer`).
    ///
    /// Hosts that render exclusively through an external [`GpuDevice`] or native
    /// OS/terminal backend (such as `run_windowed`, `run_native`, or `run_tui`)
    /// call `set_cpu_render(false)` to free the CPU framebuffer memory and skip
    /// redundant CPU software rasterization on every frame.
    pub fn set_cpu_render(&mut self, enabled: bool) {
        if self.inner.cpu_render == enabled {
            return;
        }
        self.inner.cpu_render = enabled;
        if enabled {
            let s = self.inner.scale;
            let (pw, ph) = (
                (self.viewport.w * s).round() as u32,
                (self.viewport.h * s).round() as u32,
            );
            (self.renderer.w, self.renderer.h) = (pw, ph);
            self.renderer.fb.clear();
            // Repaint lazily allocated framebuffer on the next frame while keeping hit targets.
            self.request_repaint(ROOT_ID);
        } else {
            self.renderer.fb = Vec::new();
            self.inner.ink_damage = InkDamage::default();
        }
    }

    /// Collect editable text bindings on subsequent frames for native hosts.
    /// Raw text (including passwords) is kept out of snapshots and accessibility.
    /// Enable before the first frame.
    #[doc(hidden)]
    pub fn collect_native_text_bindings(&mut self) {
        self.inner.native_text.get_or_insert_with(FastMap::default);
    }

    /// Raw model text and whether a native field should obscure it.
    #[doc(hidden)]
    pub fn native_text_binding(&self, id: NodeId) -> Option<(&str, bool)> {
        let (text, masked, _) = self.inner.native_text.as_ref()?.get(&id)?;
        Some((text.as_str(), *masked))
    }

    #[cfg(feature = "web")]
    pub(crate) fn native_text_is_multiline(&self, id: NodeId) -> bool {
        self.inner
            .native_text
            .as_ref()
            .and_then(|fields| fields.get(&id))
            .is_some_and(|(_, _, multiline)| *multiline)
    }

    /// Whether the built-in CPU software framebuffer is active (true by default).
    pub fn cpu_render(&self) -> bool {
        self.inner.cpu_render
    }

    /// Use CPU damage tracking with a framebuffer supplied by the window host.
    #[doc(hidden)]
    pub fn enable_direct_cpu_present(&mut self) {
        self.set_cpu_render(false);
        self.inner.cpu_present_direct = true;
        self.request_repaint(ROOT_ID);
    }

    /// Writes the current scene as a binary PPM image. With CPU rendering
    /// disabled (or before the CPU framebuffer is allocated), streams strips
    /// directly to disk with minimal RAM instead of allocating a full buffer.
    pub fn write_ppm(&self, path: &str) -> std::io::Result<()> {
        if self.inner.cpu_render && !self.renderer.fb.is_empty() {
            return self.renderer.write_ppm(path);
        }
        use std::io::Write;
        let (width, height) = (self.renderer.w, self.renderer.h);
        if width == 0 || height == 0 || width.checked_mul(height).is_none() {
            return Err(std::io::Error::other(
                "viewport is too large to write a PPM",
            ));
        }
        let items = if self.inner.scale == 1.0 {
            &self.inner.scene
        } else {
            &self.inner.scaled_scene
        };
        let mut out = std::io::BufWriter::with_capacity(4096, std::fs::File::create(path)?);
        write!(out, "P6\n{} {}\n255\n", width, height)?;
        let strip_rows = 2u32.min(height);
        let mut scratch = vec![0u32; width as usize * strip_rows as usize];
        let mut row_rgb = Vec::with_capacity(width as usize * 3);
        let mut io_err: Option<std::io::Error> = None;
        let imgs = (!self.inner.images.is_empty()).then_some(&self.inner.images);
        let ok = CpuRenderer::render_strips_in_with_assets(
            width,
            height,
            (0, 0, width, height),
            self.renderer.clear,
            items,
            self.interner(),
            self.text_cache().system(),
            imgs,
            &mut scratch,
            |_first, strip| {
                if io_err.is_some() {
                    return;
                }
                for row in strip.chunks_exact(width as usize) {
                    row_rgb.clear();
                    for &px in row {
                        row_rgb.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
                    }
                    if let Err(e) = out.write_all(&row_rgb) {
                        io_err = Some(e);
                        return;
                    }
                }
            },
        );
        if let Some(e) = io_err {
            return Err(e);
        }
        if !ok {
            return Err(std::io::Error::other("failed to rasterize PPM strips"));
        }
        out.flush()
    }

    pub(crate) fn rasterize_snapshot(
        &self,
        width: u32,
        height: u32,
        items: &[DisplayItem],
    ) -> CpuRenderer {
        self.rasterize_with_clear(width, height, items, self.renderer.clear)
    }

    fn rasterize_with_clear(
        &self,
        width: u32,
        height: u32,
        items: &[DisplayItem],
        clear: Color,
    ) -> CpuRenderer {
        let mut renderer = CpuRenderer::new(width, height, clear);
        let damage = Damage {
            rects: vec![Rect::new(0.0, 0.0, width as f32, height as f32)],
        };
        renderer.render_with_assets(
            items,
            self.interner(),
            &damage,
            self.text_cache().system(),
            Some(&self.inner.images),
        );
        renderer
    }

    /// Resize the logical viewport. The CPU framebuffer becomes
    /// `viewport * scale_factor()` physical pixels (when CPU rendering is enabled).
    pub fn resize(&mut self, viewport: Size) {
        if viewport == self.viewport {
            self.inner.invalidate_frame_geometry();
        } else {
            self.inner.invalidate_layout();
        }
        self.viewport = viewport;
        let s = self.inner.scale;
        let (pw, ph) = (
            (viewport.w * s).round() as u32,
            (viewport.h * s).round() as u32,
        );
        if self.inner.cpu_render && !self.renderer.fb.is_empty() {
            self.renderer.resize(pw, ph);
        } else {
            (self.renderer.w, self.renderer.h) = (pw, ph);
        }
    }

    /// Runs one frame with the built-in CPU renderer: view, layout, diff and damage-scoped paint.
    pub fn frame(&mut self, input: &FrameInput) -> FrameStats {
        self.frame_and_present(input, |_, _| true)
    }

    /// Runs a CPU frame and lets a window host present the framebuffer.
    /// `present` returns true only when the host successfully presents it.
    pub fn frame_and_present(
        &mut self,
        input: &FrameInput,
        present: impl FnOnce(&Self, &FrameStats) -> bool,
    ) -> FrameStats {
        let mut dev = std::mem::take(&mut self.gpu);
        let stats = self.render_frame(input, &mut dev);
        self.gpu = dev;
        self.finish_frame(input, present(self, &stats));
        stats
    }

    /// Frame with an explicit GPU device (e.g. the wgpu backend). The device
    /// receives the batched scene exactly when damage exists.
    pub fn frame_with(&mut self, input: &FrameInput, device: &mut dyn GpuDevice) -> FrameStats {
        let stats = self.render_frame(input, device);
        self.finish_frame(input, true);
        stats
    }

    /// Runs a device frame and checks whether the device presented this frame
    /// before dispatching [`Program::after_frame`].
    pub fn frame_with_present<D: GpuDevice>(
        &mut self,
        input: &FrameInput,
        device: &mut D,
        did_present: impl FnOnce(&D) -> bool,
    ) -> FrameStats {
        let stats = self.render_frame(input, device);
        self.finish_frame(input, did_present(device));
        stats
    }

    fn finish_frame(&mut self, input: &FrameInput, presented: bool) {
        let mouse_down =
            input.mouse_down && !self.devtools().is_some_and(|tools| tools.inspector.enabled);
        let ext = &mut self.inner.ext;
        if !mouse_down {
            ext.graph_drags.clear();
            ext.drag = None;
        }
        ext.prev_mouse_down = mouse_down;
        if let Some(cb) = &mut self.inner.clipboard {
            if let Some(t) = self.inner.copied.take() {
                cb.set_text(&t);
            }
        }
        self.inner.motion_wake_at = self
            .inner
            .motion
            .is_active()
            .then(|| Instant::now() + Duration::from_millis(16));
        if presented && !self.inner.hidden_init {
            self.inner.presented_frames = self.inner.presented_frames.saturating_add(1);
        }
        P::after_frame(self, input);
    }

    fn record_flight(&mut self, s: &FrameStats, started: Instant, marks: crate::perfetto::Marks) {
        let d = &mut self.inner;
        if d.flight.len() >= FLIGHT_CAPACITY {
            d.flight.pop_front();
        }
        let rec = FlightRecord {
            frame: self.stats.frames,
            skipped: s.skipped,
            nodes: s.nodes,
            items: s.items,
            batches: s.batches,
            damage_rects: s.damage_rects,
            damage_area: s.damage_area,
            layout_hits: s.layout_hits,
            layout_misses: s.layout_misses,
            duration_us: started.elapsed().as_micros() as u64,
        };
        if let Some(tools) = &mut d.devtools {
            tools
                .overlay
                .history
                .push(irui_core::debug_overlay::FrameSample {
                    frame_ms: rec.duration_us as f32 / 1000.0,
                    layout_ms: 0.0,
                    paint_ms: 0.0,
                    damage_px: s.damage_area.max(0.0) as u64,
                    total_px: (self.viewport.w * self.viewport.h).max(0.0) as u64,
                    skipped: s.skipped,
                });
            tools.record_dependencies(d.memo.entries.iter().flat_map(|entry| {
                entry
                    .deps
                    .as_slice()
                    .iter()
                    .map(|&(signal, version)| ((signal, entry.id), version))
            }));
        }
        d.flight.push_back(rec);
        if let Some(t) = &mut d.perfetto {
            t.push(started, rec, marks, PERFETTO_CAPACITY);
        }
    }

    /// Renders the current scene directly into a caller-owned ARGB pixel buffer
    /// (such as a `softbuffer` surface), avoiding a duplicate `renderer.fb`.
    #[doc(hidden)]
    pub fn render_into_pixels(&self, pixels: &mut [u32], w: u32, h: u32, force_full: bool) -> bool {
        let Some(mut renderer) = CpuRenderer::from_pixels(w, h, self.renderer.clear, pixels) else {
            return false;
        };
        let d = &self.inner;
        let items = if d.scale == 1.0 {
            &d.scene
        } else {
            &d.scaled_scene
        };
        let mut dmg = Damage::default();
        if force_full || d.last_damage.is_empty() {
            dmg.add(Rect::new(0.0, 0.0, w as f32, h as f32));
        } else {
            dmg.rects.extend_from_slice(&d.last_damage);
        }
        let imgs = (!d.images.is_empty()).then_some(&d.images);
        renderer.render_with_assets(items, &d.interner, &dmg, d.text_cache.system(), imgs);
        true
    }

    fn prepare_devtools_input(&mut self, input: &FrameInput) -> Option<FrameInput> {
        let mut tools = self.inner.devtools.take()?;
        let changed = tools.begin_frame(input);
        if tools.inspector.enabled {
            let target = input
                .access_click
                .or_else(|| input.access_value.as_ref().map(|(id, _)| *id));
            let hit = if let Some(id) = target {
                self.accessibility_tree()
                    .into_iter()
                    .find(|node| node.id == id)
                    .map(|node| node.id)
            } else {
                input
                    .mouse
                    .filter(|_| input.click_edge)
                    .and_then(|p| self.inner.inspector_hit(p))
            };
            if let Some(id) = hit {
                tools.inspector.selected = Some(id);
            }
        }
        let overlays = tools.inspector.enabled
            || tools
                .overlay
                .needs_redraw(tools.started.elapsed().as_millis() as u64)
            || tools.overlay_was_visible;
        if changed || overlays {
            self.inner.last_root_hash = None;
        }
        let mut inspected_input = None;
        if tools.inspector.enabled {
            // Cancel active gestures before filtering the press or release.
            self.inner.capture = None;
            self.inner.ext.drag = None;
            self.inner.ext.prev_mouse_down = false;
            let mut selected = input.clone();
            selected.click_edge = false;
            selected.mouse_down = false;
            selected.right_click = false;
            selected.middle_click = false;
            selected.access_click = None;
            selected.access_value = None;
            inspected_input = Some(selected);
        }
        tools.record_input(
            inspected_input.as_ref().unwrap_or(input),
            inspected_input.is_some()
                && (input.click_edge
                    || input.mouse_down
                    || input.right_click
                    || input.middle_click
                    || input.access_click.is_some()
                    || input.access_value.is_some()),
        );
        self.inner.devtools = Some(tools);
        inspected_input
    }

    fn build_view_frame(&mut self, input: &FrameInput) -> ViewFrameOutput<P::Msg> {
        let d = &mut self.inner;
        if d.arena_holds_prev {
            if !d.memo.is_empty()
                || !d.built_regions.is_empty()
                || d.signal_column.is_active()
                || d.hit_index_valid
            {
                std::mem::swap(&mut d.prev_arena, &mut d.arena);
                d.prev_compact = Vec::new();
            } else {
                let prev_len = d.arena.alive();
                d.prev_compact = Vec::with_capacity(prev_len);
                d.prev_compact
                    .extend(d.arena.as_slice().iter().map(PrevNode::from_node));
                d.prev_arena = Arena::default();
            }
            d.arena_holds_prev = false;
        }
        d.arena.reset();
        if !d.signal_column.begin(d.prev_arena.as_slice()) {
            d.arena.reserve(d.prev_arena.alive());
        }
        let root = d.arena.alloc(Node::new(ROOT_ID, Kind::Container));
        d.last_root = root;
        d.last_mouse = input.mouse;
        d.carets.clear();
        d.scroll_offsets.clear();
        d.customs.clear();
        d.access_info.clear();
        d.access_state.clear();
        d.access_numeric.clear();
        d.bindings.clear();
        d.motion.pending.clear();
        d.last_damage.clear();

        d.memo.begin_frame();
        d.lazy_prev_rects.clear();
        let pointer_released = d.ext.prev_mouse_down && !input.mouse_down;
        if !d.prev_lazy.is_empty()
            && (input.needs_region_hit_test() || pointer_released || d.capture.is_some())
        {
            let m = input.mouse;
            let cap = d.capture;
            let ac = input.access_click;
            let av = input.access_value.as_ref().map(|(id, _)| *id);
            for (i, &slot) in d.prev_lazy.iter().enumerate() {
                if slot == u32::MAX {
                    continue;
                }
                let origin = d.prev_rects.get(i).copied().unwrap_or(Rect::EMPTY);
                let e = &d.memo.entries[slot as usize];
                if !e.has_local_rects {
                    continue;
                }
                let rnodes = e.cached_nodes(&d.memo.node_pool);
                let lrects = e.cached_local_rects(&d.memo.rect_pool);
                let hit_mouse = m.is_some_and(|pt| {
                    Rect::new(
                        origin.x + e.local_bounds.x,
                        origin.y + e.local_bounds.y,
                        e.local_bounds.w,
                        e.local_bounds.h,
                    )
                    .inflate(8.0)
                    .contains(pt)
                });
                let hit_id = (cap.is_some() || ac.is_some() || av.is_some())
                    && rnodes
                        .iter()
                        .any(|n| cap == Some(n.id) || ac == Some(n.id) || av == Some(n.id));
                if hit_mouse || hit_id {
                    for (rn, &lr) in rnodes.iter().zip(lrects) {
                        d.lazy_prev_rects.push((
                            rn.id,
                            Rect::new(origin.x + lr.x, origin.y + lr.y, lr.w, lr.h),
                        ));
                    }
                }
            }
        }
        let click_winner = input
            .mouse
            .filter(|_| input.click_edge || pointer_released)
            .and_then(|pt| {
                (!d.prev_arena.as_slice().is_empty() || !d.prev_compact.is_empty())
                    .then(|| topmost_click_target(d, pt))
            });
        let native_focus = d
            .pending_native_focus
            .take()
            .map(|target| target.filter(|id| d.focusables.contains(id)));
        let native_focus_changed = native_focus.is_some_and(|target| target != d.focus);
        let (pending, forced, lazy_node_delta, focus_requested_rebuild) = {
            let prev_nodes_ref = if !d.prev_compact.is_empty() {
                PrevNodesRef::Compact(&d.prev_compact)
            } else {
                PrevNodesRef::Full(d.prev_arena.as_slice())
            };
            let mut ui = Ui::new_inner(
                &mut d.arena,
                &mut d.styles,
                &mut d.carets,
                &mut d.scroll_offsets,
                &mut d.interner,
                PrevRects::Lazy {
                    cell: &d.prev_rects_cell,
                    nodes: prev_nodes_ref,
                    rects: &d.prev_rects,
                    extra: &d.lazy_prev_rects,
                    linear_probes: std::cell::Cell::new(0),
                },
                input,
                &mut d.customs,
                &mut d.access_info,
                &mut d.capture,
                &mut d.bindings,
                &mut d.motion.pending,
                &d.context,
                &mut d.focus,
                &mut d.focusables,
                &d.ext.passive_focusables,
                &mut d.memo,
                root,
                std::mem::take(&mut d.ui_stack),
                click_winner,
            );
            ui.lazy_slots = std::mem::take(&mut d.cur_lazy);
            ui.lazy_slots.clear();
            ui.built_regions = std::mem::take(&mut d.built_regions);
            ui.built_regions.clear();
            ui.allow_lazy_memo = true;
            ui.prev_arena_nodes = d.prev_arena.as_slice();
            ui.prev_arena_rects = &d.prev_rects;
            ui.prev_arena_epoch = d.prev_arena_epoch;
            ui.cur_arena_epoch = d.prev_arena_epoch.wrapping_add(1).max(1);
            ui.region_nested_buf = std::mem::take(&mut d.region_nested_buf);
            ui.region_nested_buf.clear();
            ui.loc_counts = std::mem::take(&mut d.loc_counts);
            ui.loc_counts.clear();
            ui.fmt_buf = std::mem::take(&mut d.fmt_buf);
            ui.viewport = Some(self.viewport);
            ui.scale_factor = d.scale;
            ui.ext = std::mem::take(&mut d.ext);
            ui.needs_region_hit_test |= pointer_released;
            if let Some(target) = native_focus {
                // Ui has already captured the previous focus for widget responses.
                *ui.focus = target;
                ui.focus_target = target;
                // A widget that accepts the target can re-enable autofocus.
                ui.ext.suppress_autofocus = true;
            }
            ui.ext.floating.clear();
            ui.ext.passive_focusables.clear();
            ui.ext.previous_modal = ui.ext.modal.take();
            ui.ext.modal_focus = None;
            ui.edit_states = std::mem::take(&mut d.edit_states);
            ui.text_cache = Some(&d.text_cache);
            ui.signal_column = std::mem::take(&mut d.signal_column);
            ui.native_text = d.native_text.take();
            if let Some(fields) = &mut ui.native_text {
                fields.clear();
            }
            P::view(&mut self.model, &mut ui);
            d.native_text = ui.native_text.take();
            d.access_state = std::mem::take(&mut ui.access_state);
            d.access_numeric = std::mem::take(&mut ui.access_numeric);
            if ui.focus.is_some_and(|id| !ui.focusables.contains(&id)) {
                *ui.focus = None;
            }
            if !ui.edit_states.is_empty() {
                let live = &ui.focusables;
                ui.edit_states.sweep(live);
            }
            if let Some(range) = ui.ext.modal_focus.take() {
                ui.focusables.truncate(range.end);
                ui.focusables.drain(..range.start);
                if ui.focus.is_none_or(|id| !ui.focusables.contains(&id)) {
                    *ui.focus = ui.focusables.first().copied();
                }
            }
            let mut focus_requested_rebuild = false;
            if let Some(id) = ui.requested_focus.filter(|id| ui.focusables.contains(id)) {
                if *ui.focus != Some(id) {
                    if let Some(previous) = *ui.focus {
                        ui.set_caret(previous, None);
                    }
                    ui.ime_area = None;
                    // The new owner was built using the previous focus target.
                    *ui.focus = Some(id);
                    focus_requested_rebuild = true;
                }
                ui.ext.suppress_autofocus = false;
            }
            if let Some(idx) = ui.focused_button {
                let (id, sid) = {
                    let n = ui.arena.get(idx);
                    (n.id, n.style)
                };
                if *ui.focus == Some(id) {
                    let mut st = ui.styles.get(sid).clone();
                    st.border = Some(ui.ext.theme.focus);
                    let new_sid = ui.styles.intern(st);
                    let n = ui.arena.get_mut(idx);
                    n.style = new_sid;
                    n.own_hash = 0;
                }
            }
            // Keyboard focus only: clicks do not focus these controls. The
            // box, or the filled part of a slider, takes the focus colour.
            if let Some(idx) = ui
                .focused_control
                .filter(|&idx| *ui.focus == Some(ui.arena.get(idx).id))
            {
                let (kind, checked, sid) = {
                    let n = ui.arena.get(idx);
                    (n.kind, n.checked, n.style)
                };
                let t = ui.ext.theme;
                let mut st = ui.styles.get(sid).clone();
                if kind == Kind::Slider {
                    // A slider's `bg` is its fill and `border` its track.
                    st.bg = Some(t.focus);
                } else {
                    st.border = Some(t.focus);
                    if !checked {
                        st.bg = Some(st.bg.unwrap_or(t.control).lerp(t.focus, 0.45));
                    }
                }
                let new_sid = ui.styles.intern(st);
                let n = ui.arena.get_mut(idx);
                n.style = new_sid;
                n.own_hash = 0;
            }
            d.signal_column = ui.signal_column;
            d.edit_states = std::mem::take(&mut ui.edit_states);
            d.ime_area = ui.ime_area;
            if let Some(t) = ui.clipboard_out.take() {
                d.copied = Some(t);
            }
            if ui.exit_requested {
                d.exit_requested = true;
            }
            (
                d.loc_counts,
                d.fmt_buf,
                d.ui_stack,
                d.cur_lazy,
                d.built_regions,
                d.region_nested_buf,
            ) = (
                ui.loc_counts,
                ui.fmt_buf,
                ui.stack,
                ui.lazy_slots,
                ui.built_regions,
                ui.region_nested_buf,
            );
            d.ext = std::mem::take(&mut ui.ext);
            (
                std::mem::take(&mut ui.pending),
                std::mem::take(&mut ui.force_damage),
                ui.lazy_node_delta,
                focus_requested_rebuild,
            )
        };
        let has_unused_regions = d.memo.touched != d.memo.entries.len();
        let theme_changed = self.renderer.clear != d.ext.theme.background;
        if theme_changed {
            d.scene_gen = d.scene_gen.wrapping_add(1);
        }
        let flow_children = attach_floating(d, root);
        ViewFrameOutput {
            root,
            flow_children,
            pending,
            forced,
            lazy_node_delta,
            focus_changed: focus_requested_rebuild || native_focus_changed,
            has_unused_regions,
            theme_changed,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_and_diff_frame(
        &mut self,
        input: &FrameInput,
        root: usize,
        flow_children: (Option<usize>, u32),
        vp_rect: Rect,
        theme_changed: bool,
        forced: Vec<NodeId>,
        hover_changed: bool,
        label_damage: Option<Damage>,
        n_nodes: usize,
        lazy_node_delta: usize,
        h0: u64,
        m0: u64,
    ) -> (Damage, FrameStats, bool, bool) {
        let d = &mut self.inner;
        let has_motion = !d.motion.pending.is_empty();
        let is_incremental = label_damage.is_some();
        let mut damage = if let Some(damage) = label_damage {
            damage
        } else {
            d.cur_rects.clear();
            d.cur_rects.resize(n_nodes, Rect::EMPTY);
            d.cur_order.clear();
            d.cur_order.reserve(n_nodes);
            let has_nested_containers = d
                .arena
                .as_slice()
                .iter()
                .filter(|n| n.kind == Kind::Container)
                .take(2)
                .count()
                > 1;
            let keep_measured = (has_nested_containers && n_nodes > 512)
                || (!has_nested_containers && n_nodes <= 4_096);
            if keep_measured {
                d.measured.resize(n_nodes, MeasuredSlot::EMPTY);
            } else {
                d.measured.clear();
            }
            let can_skip = !has_motion && !d.last_had_motion && d.customs.is_empty();
            arrange_with_floating_flat(d, root, vp_rect, flow_children, can_skip);

            if has_motion {
                d.motion.advance(d.arena.as_slice(), &mut d.cur_rects);
            }

            if !d.prev_compact.is_empty() {
                diff_flat(
                    &d.prev_rects,
                    &d.prev_compact,
                    d.arena.as_slice(),
                    &d.cur_rects,
                    &d.prev_contiguous,
                    &d.cur_contiguous,
                    &d.prev_lazy,
                    &d.cur_lazy,
                    can_skip,
                )
            } else {
                diff_flat(
                    &d.prev_rects,
                    d.prev_arena.as_slice(),
                    d.arena.as_slice(),
                    &d.cur_rects,
                    &d.prev_contiguous,
                    &d.cur_contiguous,
                    &d.prev_lazy,
                    &d.cur_lazy,
                    can_skip,
                )
            }
        };
        if theme_changed {
            self.renderer.clear = d.ext.theme.background;
            damage.add(vp_rect);
        }
        d.add_requested_damage(forced, &mut damage);
        // This frame highlights from its own layout, which can put another
        // button under a still pointer than the last layout had there.
        let painted = Self::hover_in_flat(
            input.mouse,
            &d.cur_order,
            d.arena.as_slice(),
            &d.cur_rects,
            &d.cur_lazy,
            &d.memo,
        );
        let painted_id = painted.map(|(id, _)| id);
        if hover_changed || painted_id != d.last_hover {
            if let Some(r) = d.last_hover.and_then(|id| d.rect_of_id(id)) {
                damage.add(r);
            }
            if let Some((_, r)) = painted {
                damage.add(r);
            }
        }
        d.last_hover = painted_id;

        let stats = FrameStats {
            nodes: n_nodes + lazy_node_delta,
            layout_hits: d.layout_cache.hits - h0,
            layout_misses: d.layout_cache.misses - m0,
            ..Default::default()
        };
        (damage, stats, has_motion, is_incremental)
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_scene_frame(
        &mut self,
        input: &FrameInput,
        root: usize,
        vp_rect: Rect,
        identical: bool,
        track_ink: bool,
        has_shaped_text: bool,
        debug_paint: bool,
        damage: &mut Damage,
        stats: &mut FrameStats,
        device: &mut dyn GpuDevice,
        marks: &mut crate::perfetto::Marks,
        ts: &impl Fn() -> Option<u64>,
    ) -> usize {
        let d = &mut self.inner;
        let scene_damage = if debug_paint {
            damage.bounds().union(vp_rect)
        } else {
            damage.bounds()
        };
        let dmg_bounds = if track_ink {
            // Ink damage is clipped to the CPU surface below. Limit scene
            // construction first so offscreen changes do not trigger shaping.
            scene_damage.intersect(vp_rect)
        } else {
            scene_damage
        };
        let cpu_damage = d.cpu_render || d.cpu_present_direct;
        if cpu_damage && !identical && d.scene_has_clips {
            std::mem::swap(&mut d.scene, &mut d.previous_scene);
        }
        d.scene.clear();
        let scene_gen = d.scene_gen;
        let hover = input.mouse;
        let memo = &mut d.memo;
        let layout_cache = &mut d.layout_cache;
        let hovered_scene = &mut d.hovered_scene;
        let region_order = &mut d.region_order;
        let region_measured = &mut d.region_measured;
        let region_scratch = &mut d.region_scratch;
        let styles = &d.styles;
        let carets = &d.carets;
        build_scene_flat(
            &d.arena,
            styles,
            carets,
            root,
            &d.cur_rects,
            &d.cur_lazy,
            &mut d.interner,
            &mut d.text_cache,
            hover,
            &mut d.scene,
            Some(&d.customs),
            vp_rect,
            dmg_bounds,
            |slot, rect, interner, text, items| {
                let sidx = slot as usize;
                let size = (rect.w.to_bits(), rect.h.to_bits());
                let (ns, nl, old_size) = {
                    let e = &memo.entries[sidx];
                    (
                        e.node_start as usize,
                        e.node_len as usize,
                        e.cached_layout_size,
                    )
                };
                if old_size != size {
                    region_order.clear();
                    region_measured.clear();
                    region_measured.resize(nl, MeasuredSlot::EMPTY);
                    memo.rect_pool[ns..ns + nl].fill(Rect::EMPTY);
                    arrange_flat_slice::<_, Node>(
                        &memo.node_pool[ns..ns + nl],
                        styles,
                        interner,
                        text,
                        layout_cache,
                        0,
                        Rect::new(0.0, 0.0, rect.w, rect.h),
                        &mut memo.rect_pool[ns..ns + nl],
                        region_order,
                        region_scratch,
                        None,
                        None,
                        region_measured,
                        &[],
                        &[],
                        &[],
                        &[],
                        false,
                        |_, _, _, _, _| None,
                    );
                    memo.entries[sidx].has_local_rects = true;
                    memo.entries[sidx].record_layout(&memo.rect_pool, rect);
                }
                let local_hover = hover
                    .map(|p| Point::new(p.x - rect.x, p.y - rect.y))
                    .filter(|p| memo.entries[sidx].local_bounds.contains(*p));
                if local_hover.is_some() {
                    hovered_scene.clear();
                    build_scene_flat_slice(
                        &memo.node_pool[ns..ns + nl],
                        styles,
                        carets,
                        0,
                        &memo.rect_pool[ns..ns + nl],
                        &[],
                        interner,
                        text,
                        local_hover,
                        hovered_scene,
                        None,
                        Rect::new(-1e6, -1e6, 2e6, 2e6),
                        Rect::EMPTY,
                        |_, _, _, _, _| {},
                    );
                    translate_items_into(hovered_scene, rect.x, rect.y, items);
                } else {
                    if memo.entries[sidx].cached_scene_gen != Some(scene_gen) {
                        hovered_scene.clear();
                        build_scene_flat_slice(
                            &memo.node_pool[ns..ns + nl],
                            styles,
                            carets,
                            0,
                            &memo.rect_pool[ns..ns + nl],
                            &[],
                            interner,
                            text,
                            None,
                            hovered_scene,
                            None,
                            Rect::new(-1e6, -1e6, 2e6, 2e6),
                            Rect::EMPTY,
                            |_, _, _, _, _| {},
                        );
                        memo.store_scene(sidx, hovered_scene, scene_gen);
                    }
                    let scene = memo.entries[sidx].cached_scene(&memo.scene_pool);
                    translate_items_into(scene, rect.x, rect.y, items);
                }
            },
        );
        if cpu_damage {
            if !identical {
                let previous = if d.scene_has_clips {
                    &d.previous_scene[..]
                } else {
                    &[]
                };
                add_clip_damage(previous, &d.scene, vp_rect, damage);
            }
            d.next_shadows.extend(
                d.scene
                    .iter()
                    .filter(|item| matches!(item, DisplayItem::Shadow { .. }))
                    .cloned(),
            );
            for (index, item) in d.previous_shadows.iter().enumerate() {
                if Some(item) != d.next_shadows.get(index) {
                    damage.add(item.bounds());
                }
            }
            for (index, item) in d.next_shadows.iter().enumerate() {
                if Some(item) != d.previous_shadows.get(index) {
                    damage.add(item.bounds());
                }
            }
            std::mem::swap(&mut d.previous_shadows, &mut d.next_shadows);
            d.next_shadows.clear();
        }
        let snap = |rects: &mut [Rect], s: f32, bounds: Rect| {
            for r in rects {
                let (x, y) = ((r.x * s).floor(), (r.y * s).floor());
                *r = Rect::new(
                    x,
                    y,
                    (r.right() * s).ceil() - x,
                    (r.bottom() * s).ceil() - y,
                )
                .intersect(bounds);
            }
        };
        if let Some(sys) = d.text_cache.system().filter(|_| track_ink) {
            d.ink_damage.update(&d.scene, &d.interner, sys, damage);
            snap(&mut damage.rects, 1.0, vp_rect);
        } else if cpu_damage && !has_shaped_text {
            d.ink_damage.update_bitmap(&d.scene, &d.interner, damage);
        }
        let selection = d.devtools.as_ref().and_then(|tools| {
            let id = tools
                .inspector
                .selected
                .filter(|_| tools.inspector.enabled)?;
            d.inspector_box(id)
                .map(|(rect, padding)| (id, rect, padding))
        });
        if let Some(tools) = &mut d.devtools {
            let now = tools.started.elapsed().as_millis() as u64;
            tools.overlay.paint_flash.push_damage(&damage.rects, now);
            let before = d.scene.len();
            if let Some((id, rect, padding)) = selection {
                tools.inspector.select(id, rect, padding);
            } else {
                tools.inspector.clear_selection();
            }
            tools.inspector.emit_overlay(&mut d.scene);
            let before_flash = d.scene.len();
            tools.overlay.emit_overlay(now, &mut d.scene);
            // A drawn flash needs another frame even if it expires before the host wakes.
            tools.flash_wake_at =
                (d.scene.len() != before_flash).then(|| Instant::now() + Duration::from_millis(16));
            tools.overlay_was_visible = d.scene.len() != before;
        }
        // Repainting diagnostic overlays must not create its own paint flashes.
        if debug_paint {
            damage.add(vp_rect);
        }
        (stats.damage_rects, stats.damage_area) = (damage.rects.len(), damage.bounds().area());
        let sys = d.text_cache.system();
        let (batches, items) = if d.scale == 1.0 {
            batch_into(&d.scene, &mut d.batches);
            (&d.batches[..], &d.scene[..])
        } else {
            let phys = Rect::new(0.0, 0.0, self.renderer.w as f32, self.renderer.h as f32);
            snap(&mut damage.rects, d.scale, phys);
            damage.rects.retain(|r| !r.is_empty());
            scale_items_into(&d.scene, d.scale, &mut d.scaled_scene);
            batch_into(&d.scaled_scene, &mut d.scaled_batches);
            (&d.scaled_batches[..], &d.scaled_scene[..])
        };
        let batch_count = batches.len();
        d.scene_has_clips = batches.iter().any(|batch| batch.kind == BatchKind::Clip);
        d.last_damage.extend_from_slice(&damage.rects);
        marks[2] = ts();
        device.set_clear(self.renderer.clear);
        device.sync_images(&d.images);
        device.draw(batches, items, &d.interner);
        marks[3] = ts();
        if d.cpu_render {
            if self.renderer.ensure_fb() {
                let full = Rect::new(0.0, 0.0, self.renderer.w as f32, self.renderer.h as f32);
                damage.add(full);
            }
            let imgs = (!d.images.is_empty()).then_some(&d.images);
            if d.scale == 1.0 && track_ink {
                if let Some(sys) = sys {
                    self.renderer.render_with_ink_and_images(
                        items,
                        &d.interner,
                        damage,
                        sys,
                        &d.ink_damage,
                        imgs,
                    );
                }
            } else {
                self.renderer
                    .render_with_assets(items, &d.interner, damage, sys, imgs);
            }
        }
        batch_count
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_frame(
        &mut self,
        input: &FrameInput,
        n_nodes: usize,
        has_motion: bool,
        is_incremental: bool,
        batch_count: usize,
        damage_rect_count: usize,
        stats: FrameStats,
        started: Instant,
        marks: crate::perfetto::Marks,
    ) -> FrameStats {
        let d = &mut self.inner;
        // Commit deferred capture ranges in O(1): `Ui::memo` already stamped
        // `e.capture_epoch = next_arena_epoch`, so advancing `prev_arena_epoch`
        // publishes every built region without revisiting `memo.entries`.
        d.prev_arena_epoch = d.prev_arena_epoch.wrapping_add(1).max(1);
        // Previous-frame hit testing and damage still refer to the old slots.
        // Compact only when the new frame is ready to become the retained one.
        d.memo.end_frame(&mut d.cur_lazy);

        d.swap_layout_buffers();
        std::mem::swap(&mut d.prev_lazy, &mut d.cur_lazy);
        d.arena_holds_prev = true;
        if !is_incremental {
            d.signal_column.commit(d.arena.as_slice());
        }
        let n_containers = d
            .arena
            .as_slice()
            .iter()
            .filter(|n| n.kind == Kind::Container)
            .count();
        d.trim_frame_buffers(n_nodes, n_containers);
        d.last_had_motion = has_motion;
        d.retained_cell.take();
        d.prev_rects_cell.take();
        d.hit_index_valid =
            input.mouse.is_some() && d.prev_order.len() > 1024 && d.prev_lazy.is_empty();
        if d.hit_index_valid {
            d.hit_index.rebuild(&d.prev_rects, &d.prev_order);
        } else {
            d.hit_index = FlatSpatialIndex::default();
        }

        self.stats.nodes_total += stats.nodes as u64;
        self.stats.items_total += d.scene.len() as u64;
        self.stats.batches_total += batch_count as u64;
        self.stats.damage_rects_total += damage_rect_count as u64;

        let out = FrameStats {
            items: d.scene.len(),
            batches: batch_count,
            ..stats
        };
        self.record_flight(&out, started, marks);
        out
    }

    fn render_frame(&mut self, input: &FrameInput, device: &mut dyn GpuDevice) -> FrameStats {
        let started = Instant::now();
        let inspected_input = self.prepare_devtools_input(input);
        let input = inspected_input.as_ref().unwrap_or(input);
        let (mut marks, traced) = (
            [None; 4],
            self.inner.perfetto.is_some() || self.inner.devtools.is_some(),
        );
        let ts = || traced.then(|| started.elapsed().as_micros() as u64);
        self.stats.frames += 1;
        self.run_effects();
        let d = &mut self.inner;
        if d.wake_at.is_some_and(|t| Instant::now() >= t) {
            d.wake_at = None;
        }
        d.executor.step_all();
        if d.maybe_compact_live() {
            self.stats.interner_compactions += 1;
        }

        let ViewFrameOutput {
            root,
            flow_children,
            pending,
            forced,
            lazy_node_delta,
            focus_changed,
            has_unused_regions,
            theme_changed,
        } = self.build_view_frame(input);

        let had_msgs = !pending.is_empty();
        self.inner.settle = input.has_edge_events() || focus_changed;
        self.inner.settle_after_messages = had_msgs;
        for m in pending {
            self.update(m);
        }
        self.resubscribe();

        let d = &mut self.inner;
        let vp_rect = Rect::new(0.0, 0.0, self.viewport.w, self.viewport.h);
        let (h0, m0) = (d.layout_cache.hits, d.layout_cache.misses);
        let label_damage = d.update_signal_column(
            vp_rect,
            !theme_changed
                && !had_msgs
                && !input.has_events()
                && input.mouse.is_none()
                && d.last_hover.is_none()
                && forced.is_empty()
                && d.pending_force.is_empty(),
        );
        if label_damage.is_none() {
            d.apply_bindings();
            d.capture_signal_column();
        }
        (self.stats.memo_hits, self.stats.memo_misses) = (d.memo.hits, d.memo.misses);

        let root_hash = if label_damage.is_some() {
            d.arena.get(root).hash
        } else {
            hash_subtree_tracked(
                &mut d.arena,
                &d.styles,
                &d.interner,
                &d.carets,
                root,
                &mut d.cur_contiguous,
            )
        };
        let n_nodes = d.arena.alive();
        if !d.cur_lazy.is_empty() {
            d.cur_lazy.resize(n_nodes, u32::MAX);
        }
        let hover_now = self.hover_at(input.mouse);
        let d = &mut self.inner;
        let hover_changed = hover_now != d.last_hover;
        let identical = d.last_root_hash == Some(root_hash);
        let removed_motion = d.motion.index_and_prune();
        if !had_msgs
            && !input.has_events()
            && !hover_changed
            && identical
            && !has_unused_regions
            && !removed_motion
            && !d.motion.is_active()
            && d.pending_force.is_empty()
            && forced.is_empty()
        {
            if !self.inner.built_regions.is_empty() {
                materialize_built_regions(&mut self.inner, false);
            }
            if !self.inner.prev_compact.is_empty() {
                self.inner.arena_holds_prev = true;
                self.inner.prev_compact = Vec::new();
            }
            self.stats.skipped_frames += 1;
            let out = FrameStats {
                skipped: true,
                nodes: self.inner.arena.alive() + lazy_node_delta,
                items: self.inner.scene.len(),
                ..Default::default()
            };
            self.record_flight(&out, started, marks);
            return out;
        }
        self.inner.last_root_hash = Some(root_hash);
        marks[0] = ts();

        let (mut damage, mut stats, has_motion, is_incremental) = self.layout_and_diff_frame(
            input,
            root,
            flow_children,
            vp_rect,
            theme_changed,
            forced,
            hover_changed,
            label_damage,
            n_nodes,
            lazy_node_delta,
            h0,
            m0,
        );

        let d = &mut self.inner;
        let has_shaped_text = d.text_cache.system().is_some();
        let track_ink = (d.cpu_render || d.cpu_present_direct) && has_shaped_text;
        // Shaped ink can extend outside an empty layout rectangle. An external
        // renderer still needs the changed scene even when CPU ink tracking is off.
        let debug_paint = d.devtools.as_ref().is_some_and(|tools| {
            tools.inspector.enabled
                || tools
                    .overlay
                    .needs_redraw(tools.started.elapsed().as_millis() as u64)
                || tools.overlay_was_visible
        });
        let refresh_shaped_scene = !identical && (track_ink || (!d.cpu_render && has_shaped_text));
        let refresh_effects_scene = !identical
            && !debug_paint
            && damage.is_empty()
            && (!d.previous_shadows.is_empty()
                || d.scene.iter().any(|item| match item {
                    DisplayItem::PushClip { .. } => true,
                    DisplayItem::Text(t) => t.bold || t.italic,
                    _ => false,
                })
                || d.arena.as_slice().iter().any(|node| {
                    let style = d.styles.get(node.style);
                    style.clip || style.shadow.is_some() || style.text.bold || style.text.italic
                }));
        if damage.is_empty()
            && !debug_paint
            && !refresh_shaped_scene
            && !refresh_effects_scene
            && !has_unused_regions
        {
            if !d.built_regions.is_empty() {
                materialize_built_regions(d, true);
            }
            if !d.prev_compact.is_empty() {
                d.swap_layout_buffers();
                d.arena_holds_prev = true;
                d.prev_compact = Vec::new();
            }
            self.stats.paint_skipped_frames += 1;
            let out = FrameStats {
                items: d.scene.len(),
                ..stats
            };
            self.record_flight(&out, started, marks);
            return out;
        }

        marks[1] = ts();
        let batch_count = self.paint_scene_frame(
            input,
            root,
            vp_rect,
            identical,
            track_ink,
            has_shaped_text,
            debug_paint,
            &mut damage,
            &mut stats,
            device,
            &mut marks,
            &ts,
        );
        let damage_rect_count = damage.rects.len();
        self.commit_frame(
            input,
            n_nodes,
            has_motion,
            is_incremental,
            batch_count,
            damage_rect_count,
            stats,
            started,
            marks,
        )
    }

    fn hover_at(&self, mouse: Option<Point>) -> Option<NodeId> {
        let m = mouse?;
        let d = &self.inner;
        if d.hit_index_valid && d.prev_order.len() > 1024 {
            return d
                .hit_index
                .topmost_matching(m, d.prev_nodes(), &d.prev_rects, |n| n.kind == Kind::Button);
        }
        Self::hover_in_flat_ref(
            Some(m),
            &d.prev_order,
            d.prev_nodes_ref(),
            &d.prev_rects,
            &d.prev_lazy,
            &d.memo,
        )
        .map(|(id, _)| id)
    }

    fn hover_in_flat(
        mouse: Option<Point>,
        order: &[u32],
        nodes: &[Node],
        rects: &[Rect],
        lazy: &[u32],
        memo: &MemoCache,
    ) -> Option<(NodeId, Rect)> {
        Self::hover_in_flat_ref(mouse, order, PrevNodesRef::Full(nodes), rects, lazy, memo)
    }

    fn hover_in_flat_ref(
        mouse: Option<Point>,
        order: &[u32],
        nodes: PrevNodesRef<'_>,
        rects: &[Rect],
        lazy: &[u32],
        memo: &MemoCache,
    ) -> Option<(NodeId, Rect)> {
        let m = mouse?;
        for &idx in order.iter().rev() {
            let i = idx as usize;
            if i >= nodes.len() {
                return None;
            }
            let r = *rects.get(i)?;
            let slot = lazy.get(i).copied().unwrap_or(u32::MAX);
            if slot != u32::MAX {
                let e = &memo.entries[slot as usize];
                if e.has_local_rects {
                    let b = Rect::new(
                        r.x + e.local_bounds.x,
                        r.y + e.local_bounds.y,
                        e.local_bounds.w,
                        e.local_bounds.h,
                    );
                    if !b.contains(m) {
                        continue;
                    }
                    let rnodes = e.cached_nodes(&memo.node_pool);
                    let lrects = e.cached_local_rects(&memo.rect_pool);
                    for (k, rn) in rnodes.iter().enumerate().rev() {
                        if rn.kind == Kind::Button {
                            let lr = lrects[k];
                            let rr = Rect::new(r.x + lr.x, r.y + lr.y, lr.w, lr.h);
                            if rr.contains(m) {
                                return Some((rn.id, rr));
                            }
                        }
                    }
                }
            } else if nodes.kind_at(i) == Kind::Button && r.contains(m) {
                return Some((nodes.id_at(i), r));
            }
        }
        None
    }

    /// All retained nodes containing `p`, topmost (latest paint order) first.
    pub fn hit_test(&self, p: Point) -> Vec<NodeId> {
        let d = &self.inner;
        if d.hit_index_valid {
            return d.hit_index.query(p, d.prev_nodes(), &d.prev_rects);
        }
        let nodes = d.prev_nodes();
        let mut out = Vec::new();
        for &idx in d.prev_order.iter().rev() {
            let i = idx as usize;
            let Some(&r) = d.prev_rects.get(i) else {
                continue;
            };
            let slot = d.prev_lazy.get(i).copied().unwrap_or(u32::MAX);
            if slot != u32::MAX {
                let e = &d.memo.entries[slot as usize];
                if e.has_local_rects {
                    let b = Rect::new(
                        r.x + e.local_bounds.x,
                        r.y + e.local_bounds.y,
                        e.local_bounds.w,
                        e.local_bounds.h,
                    );
                    if b.contains(p) {
                        let rnodes = e.cached_nodes(&d.memo.node_pool);
                        let lrects = e.cached_local_rects(&d.memo.rect_pool);
                        for (k, rn) in rnodes.iter().enumerate().rev() {
                            let lr = lrects[k];
                            let rr = Rect::new(r.x + lr.x, r.y + lr.y, lr.w, lr.h);
                            if rr.contains(p) {
                                out.push(rn.id);
                            }
                        }
                    }
                }
            } else if r.contains(p) {
                out.push(nodes[i].id);
            }
        }
        out
    }
    /// Rectangle of the topmost node whose text is exactly `text`.
    pub fn find_rect(&self, text: &str) -> Option<Rect> {
        let d = &self.inner;
        let nodes = d.prev_nodes();
        for &idx in d.prev_order.iter().rev() {
            let i = idx as usize;
            let n = nodes.get(i)?;
            let r = *d.prev_rects.get(i)?;
            let slot = d.prev_lazy.get(i).copied().unwrap_or(u32::MAX);
            if slot != u32::MAX {
                let e = &d.memo.entries[slot as usize];
                if e.has_local_rects {
                    let rnodes = e.cached_nodes(&d.memo.node_pool);
                    let lrects = e.cached_local_rects(&d.memo.rect_pool);
                    for (k, rn) in rnodes.iter().enumerate().rev() {
                        if d.interner.resolve(rn.text) == text {
                            let lr = lrects[k];
                            return Some(Rect::new(r.x + lr.x, r.y + lr.y, lr.w, lr.h));
                        }
                    }
                }
            } else if d.interner.resolve(n.text) == text {
                return Some(r);
            }
        }
        None
    }
    /// Text of every text item in the last scene, in paint order.
    pub fn scene_texts(&self) -> Vec<String> {
        self.inner
            .scene
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Text(t) => Some(self.inner.interner.resolve(t.text).to_owned()),
                _ => None,
            })
            .collect()
    }
}

/// Headless test harness (Masonry `TestHarness` pattern): drive a `Program`
/// with simulated input and assert on model, scene texts, accessibility
/// tree and pixels — no window involved.
pub struct TestHarness<P: Program> {
    /// The app under test.
    pub app: App<P>,
}

/// One configuration in a [`TestHarness::snapshot_matrix`] sweep.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotCase {
    /// Human-readable label for this matrix cell (e.g. `"desktop-dark-2x"`).
    pub name: String,
    /// Logical viewport size.
    pub viewport: Size,
    /// Light or dark theme mode.
    pub theme: irui_core::theme::ThemeMode,
    /// HiDPI scale factor (`> 0.0`).
    pub scale: f32,
}

impl SnapshotCase {
    /// Create a snapshot matrix case.
    pub fn new(
        name: impl Into<String>,
        viewport: Size,
        theme: irui_core::theme::ThemeMode,
        scale: f32,
    ) -> Self {
        Self {
            name: name.into(),
            viewport,
            theme,
            scale,
        }
    }
}

/// Summary recorded for one cell of [`TestHarness::snapshot_matrix`].
#[derive(Debug, Clone)]
pub struct SnapshotMatrixResult {
    /// Case label.
    pub name: String,
    /// Frame stats returned when rendering this cell.
    pub stats: FrameStats,
    /// Number of nodes in the accessibility tree for this cell.
    pub nodes: usize,
}

impl<P: Program> TestHarness<P> {
    /// Render the app across every `case` (viewport × theme × scale), invoke
    /// `check` for each rendered state, and restore the harness's original
    /// viewport, theme, and scale factor afterward.
    pub fn snapshot_matrix(
        &mut self,
        cases: &[SnapshotCase],
        mut check: impl FnMut(&SnapshotCase, &TestHarness<P>),
    ) -> Vec<SnapshotMatrixResult> {
        let orig_vp = self.app.viewport;
        let orig_theme = *self.app.theme();
        let orig_scale = self.app.scale_factor();
        let mut results = Vec::with_capacity(cases.len());
        for case in cases {
            self.app.set_theme(Theme::for_mode(case.theme));
            self.app.set_scale_factor(case.scale);
            self.app.resize(case.viewport);
            let stats = self.app.frame(&FrameInput::default());
            let nodes = self.app.accessibility_tree().len();
            check(case, self);
            results.push(SnapshotMatrixResult {
                name: case.name.clone(),
                stats,
                nodes,
            });
        }
        self.app.set_theme(orig_theme);
        self.app.set_scale_factor(orig_scale);
        self.app.resize(orig_vp);
        self.app.frame(&FrameInput::default());
        results
    }

    /// A harness over a new app, with one idle frame already run.
    pub fn new(model: P::Model, viewport: Size) -> Self {
        let mut h = Self {
            app: App::new(model, viewport),
        };
        h.frame(&FrameInput::default());
        h
    }
    /// Runs one frame with `input`.
    pub fn frame(&mut self, input: &FrameInput) -> FrameStats {
        self.app.frame(input)
    }
    /// Clicks the centre of the topmost node showing `text`. Returns `false` if there is none.
    pub fn click_text(&mut self, text: &str) -> bool {
        let Some(r) = self.app.find_rect(text) else {
            return false;
        };
        self.click_at(rect_center(r));
        self.app.frame(&FrameInput::default());
        true
    }
    /// Presses at `p` (one frame with the click edge).
    pub fn click_at(&mut self, p: Point) {
        self.app.frame(&FrameInput {
            mouse: Some(p),
            click_edge: true,
            mouse_down: true,
            ..Default::default()
        });
    }
    /// Right-clicks at `p` (one frame with `right_click`).
    pub fn right_click_at(&mut self, p: Point) {
        self.app.frame(&FrameInput {
            mouse: Some(p),
            right_click: true,
            ..Default::default()
        });
    }
    /// Finds the first widget showing `text` and right-clicks its center.
    pub fn right_click_text(&mut self, text: &str) -> bool {
        let Some(r) = self.app.find_rect(text) else {
            return false;
        };
        self.right_click_at(rect_center(r));
        true
    }
    /// Press at `from`, move to `to` while held, then release — the
    /// gesture slider-style drags consume (kittest-style). Frame
    /// sequence mirrors the real runners: press carries the click
    /// edge, move frames carry `mouse_down` only.
    pub fn drag(&mut self, from: Point, to: Point) {
        self.click_at(from);
        self.app.frame(&FrameInput {
            mouse: Some(to),
            mouse_down: true,
            ..Default::default()
        });
        self.hover(to);
    }
    /// Move the pointer without pressing (hover state).
    pub fn hover(&mut self, p: Point) {
        self.app.frame(&FrameInput {
            mouse: Some(p),
            ..Default::default()
        });
    }
    /// Double-clicks at `p`.
    pub fn double_click(&mut self, p: Point) {
        self.app.frame(&FrameInput {
            mouse: Some(p),
            click_edge: true,
            click_count: 2,
            mouse_down: true,
            ..Default::default()
        });
        self.app.frame(&FrameInput {
            mouse: Some(p),
            ..Default::default()
        });
    }
    /// Right-clicks at `p`.
    pub fn right_click(&mut self, p: Point) {
        self.app.frame(&FrameInput {
            mouse: Some(p),
            right_click: true,
            ..Default::default()
        });
        self.app.frame(&FrameInput {
            mouse: Some(p),
            ..Default::default()
        });
    }
    /// Middle-clicks at `p`.
    pub fn middle_click(&mut self, p: Point) {
        self.app.frame(&FrameInput {
            mouse: Some(p),
            middle_click: true,
            ..Default::default()
        });
        self.app.frame(&FrameInput {
            mouse: Some(p),
            ..Default::default()
        });
    }
    /// Scrolls by `(dx, dy)` logical pixels at `p`.
    pub fn scroll(&mut self, p: Point, dx: f32, dy: f32) {
        self.app.frame(&FrameInput {
            mouse: Some(p),
            scroll_x: dx,
            scroll_y: dy,
            ..Default::default()
        });
    }
    /// Resizes the viewport to `(width, height)` logical pixels and runs one frame.
    pub fn resize(&mut self, width: f32, height: f32) {
        self.app.resize(Size::new(width.max(0.0), height.max(0.0)));
        self.app.frame(&FrameInput::default());
    }
    /// Switches the active theme and runs one frame.
    pub fn set_theme(&mut self, theme: Theme) {
        self.app.set_theme(theme);
        self.app.frame(&FrameInput::default());
    }
    /// Asserts that [`TestHarness::audit_ui`] reports no `AuditSeverity::Error` issues.
    #[track_caller]
    pub fn assert_a11y_clean(&self) {
        let errors: Vec<_> = self
            .audit_ui()
            .into_iter()
            .filter(|i| i.severity == AuditSeverity::Error)
            .collect();
        assert!(
            errors.is_empty(),
            "accessibility audit reported errors: {errors:?}"
        );
    }
    /// Types `s` into the focused field.
    pub fn type_text(&mut self, s: &str) {
        self.app.frame(&FrameInput {
            text: s.to_owned(),
            ..Default::default()
        });
    }
    /// Presses one key.
    pub fn press(&mut self, key: KeyAction) {
        self.app.frame(&FrameInput {
            key: Some(key),
            ..Default::default()
        });
    }
    /// Press `key` with Shift and/or the word modifier held.
    pub fn press_with(&mut self, key: KeyAction, mods: KeyMods) {
        self.app.frame(&FrameInput {
            key: Some(key),
            mods,
            ..Default::default()
        });
    }
    /// Presses Backspace.
    pub fn backspace(&mut self) {
        self.app.frame(&FrameInput {
            backspace: true,
            ..Default::default()
        });
    }
    /// Select all, copy, cut, undo or redo, as the platform shortcut would.
    pub fn command(&mut self, cmd: EditCommand) {
        self.app.frame(&FrameInput {
            command: Some(cmd),
            ..Default::default()
        });
    }
    /// Pastes `s` into the focused field.
    pub fn paste(&mut self, s: &str) {
        self.app.frame(&FrameInput {
            paste: Some(s.to_owned()),
            ..Default::default()
        });
    }
    /// Show an IME composition (empty string closes it).
    pub fn ime_preedit(&mut self, s: &str) {
        self.app.frame(&FrameInput {
            ime_composition: (!s.is_empty()).then(|| s.to_owned()),
            ..Default::default()
        });
    }
    /// Commits IME text `s`.
    pub fn ime_commit(&mut self, s: &str) {
        self.app.frame(&FrameInput {
            ime_commit: Some(s.to_owned()),
            ..Default::default()
        });
    }
    /// Text of every text item in the scene.
    pub fn texts(&self) -> Vec<String> {
        self.app.scene_texts()
    }
    /// kittest-style access to the live accessibility tree: find a node by
    /// role+label, click it by id, and snapshot the tree as text for
    /// assertions. (The external `kittest` crate targets wgpu/winit apps;
    /// this harness is the same ergonomics over IRUI's own tree.)
    pub fn access_nodes(&self) -> Vec<AccessNode> {
        self.app.accessibility_tree()
    }
    /// The access node with `role` and `label`, if any.
    pub fn find_access(&self, role: AccessRole, label: &str) -> Option<AccessNode> {
        self.access_nodes()
            .into_iter()
            .find(|n| n.role == role && n.label == label)
    }
    /// Every access node with `role` (count assertions, role queries
    /// without a known label).
    pub fn find_all_access(&self, role: AccessRole) -> Vec<AccessNode> {
        self.access_nodes()
            .into_iter()
            .filter(|n| n.role == role)
            .collect()
    }
    /// Finds exactly one access node matching `role` and `label`, returning a
    /// descriptive error if none or more than one match.
    pub fn try_get_by_role(&self, role: AccessRole, label: &str) -> Result<AccessNode, String> {
        let mut matches: Vec<AccessNode> = self
            .access_nodes()
            .into_iter()
            .filter(|n| n.role == role && n.label == label)
            .collect();
        match matches.len() {
            1 => Ok(matches.pop().unwrap()),
            0 => Err(format!(
                "no {role:?} node with label {label:?} found ({} nodes in tree)",
                self.access_nodes().len()
            )),
            n => Err(format!(
                "ambiguous query: found {n} {role:?} nodes with label {label:?}: {:?}",
                matches.iter().map(|m| (m.id, m.rect)).collect::<Vec<_>>()
            )),
        }
    }
    /// Like [`try_get_by_role`](Self::try_get_by_role), panicking with the
    /// ambiguity or missing-node message on failure.
    #[track_caller]
    pub fn get_by_role(&self, role: AccessRole, label: &str) -> AccessNode {
        self.try_get_by_role(role, label)
            .unwrap_or_else(|e| panic!("{e}"))
    }
    /// Finds exactly one access node matching `label` across all roles,
    /// returning a descriptive error if none or more than one match.
    pub fn try_get_by_label(&self, label: &str) -> Result<AccessNode, String> {
        let mut matches: Vec<AccessNode> = self
            .access_nodes()
            .into_iter()
            .filter(|n| n.label == label)
            .collect();
        match matches.len() {
            1 => Ok(matches.pop().unwrap()),
            0 => Err(format!(
                "no node with label {label:?} found ({} nodes in tree)",
                self.access_nodes().len()
            )),
            n => Err(format!(
                "ambiguous query: found {n} nodes with label {label:?}: {:?}",
                matches
                    .iter()
                    .map(|m| (m.role, m.id, m.rect))
                    .collect::<Vec<_>>()
            )),
        }
    }
    /// Like [`try_get_by_label`](Self::try_get_by_label), panicking with the
    /// ambiguity or missing-node message on failure.
    #[track_caller]
    pub fn get_by_label(&self, label: &str) -> AccessNode {
        self.try_get_by_label(label)
            .unwrap_or_else(|e| panic!("{e}"))
    }
    /// Asserts that `text` is drawn in the current scene.
    #[track_caller]
    pub fn expect_text(&self, text: &str) {
        let drawn = self.texts();
        assert!(
            drawn.iter().any(|t| t == text),
            "expected text {text:?} in scene; found {drawn:?}"
        );
    }
    /// Asserts that `text` is not drawn in the current scene.
    #[track_caller]
    pub fn expect_absent(&self, text: &str) {
        assert!(
            !self.texts().iter().any(|t| t == text),
            "expected text {text:?} to be absent from scene"
        );
    }
    /// The access node currently holding focus, if any.
    pub fn focused_access(&self) -> Option<AccessNode> {
        self.access_nodes().into_iter().find(|n| n.focused)
    }
    /// Layout debug tree (same rendering as `App::debug_tree`), for
    /// snapshot assertions over structure + rects.
    pub fn layout_snapshot(&self) -> String {
        self.app.debug_tree()
    }
    /// Clicks the access node with `role` and `label`. Returns `false` if not found or disabled.
    pub fn click_role(&mut self, role: AccessRole, label: &str) -> bool {
        self.find_access(role, label)
            .is_some_and(|n| self.click_access(n.id))
    }
    /// Activates node `id` as assistive technology would. Returns `false` if not found or disabled.
    pub fn click_access(&mut self, id: NodeId) -> bool {
        match self.access_nodes().into_iter().find(|n| n.id == id) {
            Some(n) if n.disabled => return false,
            Some(n) if n.role.is_clickable() && !self.app.inner.customs.contains_key(&id) => {
                self.app.frame(&FrameInput {
                    access_click: Some(id),
                    ..Default::default()
                });
            }
            node => {
                let Some(r) = node.map(|n| n.rect).or_else(|| self.app.rect_of(id)) else {
                    return false;
                };
                self.click_at(rect_center(r));
            }
        }
        self.app.frame(&FrameInput::default());
        true
    }
}

fn word_range(text: &str, at: usize) -> std::ops::Range<usize> {
    let at = text.floor_char_boundary(at);
    if text.is_empty() {
        return 0..0;
    }
    let class = |c: char| -> u8 {
        if c.is_alphanumeric() || c == '_' {
            0
        } else if c.is_whitespace() {
            1
        } else {
            2
        }
    };
    let anchor = if at < text.len() {
        at
    } else {
        text[..at].char_indices().next_back().map_or(0, |(i, _)| i)
    };
    let Some(ch) = text[anchor..].chars().next() else {
        return at..at;
    };
    let target = class(ch);
    let mut start = anchor;
    for (i, c) in text[..anchor].char_indices().rev() {
        if class(c) != target {
            break;
        }
        start = i;
    }
    let base = anchor + ch.len_utf8();
    let mut end = base;
    for (rel, c) in text[base..].char_indices() {
        if class(c) != target {
            break;
        }
        end = base + rel + c.len_utf8();
    }
    start..end
}

fn line_range(text: &str, at: usize) -> std::ops::Range<usize> {
    let at = text.floor_char_boundary(at);
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    start..end
}

fn materialize_built_regions(d: &mut AppInner, has_rects: bool) {
    let rects = if has_rects {
        d.cur_rects.as_slice()
    } else {
        &[]
    };
    for &slot in &d.built_regions {
        d.memo.materialize(slot as usize, d.arena.as_slice(), rects);
    }
}

/// Give the root the theme background (unless the view set one), then hang
/// this frame's floating subtrees off the root, after its other children, so
/// every tree walk (hashing, painting, accessibility) sees them on top.
/// Returns the root's last in-flow child and in-flow child count, which
/// layout needs to lay the floating part out separately.
fn is_ancestor(nodes: PrevNodesRef<'_>, ancestor: NodeId, target: NodeId) -> bool {
    let len = nodes.len();
    let Some(start) = (0..len).find(|&i| nodes.id_at(i) == ancestor) else {
        return false;
    };
    let mut stack = Vec::new();
    let mut child = nodes.first_child_at(start);
    while let Some(ci) = child {
        stack.push(ci);
        child = (ci < len).then(|| nodes.next_sibling_at(ci)).flatten();
    }
    while let Some(idx) = stack.pop() {
        if idx >= len {
            continue;
        }
        if nodes.id_at(idx) == target {
            return true;
        }
        let mut c = nodes.first_child_at(idx);
        while let Some(ci) = c {
            stack.push(ci);
            c = (ci < len).then(|| nodes.next_sibling_at(ci)).flatten();
        }
    }
    false
}

/// Finds the topmost interactive control containing `pt` in reverse paint
/// order, respecting container clips, floating layers, and an active modal.
fn topmost_click_target(d: &AppInner, pt: Point) -> Option<NodeId> {
    type HitEntry = (usize, Option<(u32, Point)>, bool, Option<Rect>, bool);
    let modal = d.ext.modal;
    let mut stack: Vec<HitEntry> = vec![(0, None, modal.is_none(), None::<Rect>, false)];
    while let Some((idx, region, in_modal, clip, post)) = stack.pop() {
        let (nodes, rects, origin) = match region {
            Some((slot, origin)) => {
                let e = &d.memo.entries[slot as usize];
                (
                    PrevNodesRef::Full(e.cached_nodes(&d.memo.node_pool)),
                    e.cached_local_rects(&d.memo.rect_pool),
                    origin,
                )
            }
            None => (
                if !d.prev_compact.is_empty() {
                    PrevNodesRef::Compact(&d.prev_compact)
                } else {
                    PrevNodesRef::Full(d.prev_arena.as_slice())
                },
                d.prev_rects.as_slice(),
                Point::ZERO,
            ),
        };
        if idx >= nodes.len() {
            return None;
        }
        let local = rects.get(idx)?;
        let r = Rect::new(origin.x + local.x, origin.y + local.y, local.w, local.h);
        if region.is_none() {
            if let Some(&slot) = d
                .prev_lazy
                .get(idx)
                .filter(|&&slot| slot != u32::MAX && d.memo.entries[slot as usize].has_local_rects)
            {
                stack.push((0, Some((slot, Point::new(r.x, r.y))), in_modal, clip, false));
                continue;
            }
        }
        let node_id = nodes.id_at(idx);
        let node_kind = nodes.kind_at(idx);
        if post {
            if in_modal
                && clip.is_none_or(|c| c.contains(pt))
                && r.contains(pt)
                && (matches!(
                    node_kind,
                    Kind::Button | Kind::TextInput | Kind::Checkbox | Kind::Slider
                ) || nodes.is_inline_link_at(idx)
                    || d.focusables.contains(&node_id))
            {
                return Some(node_id);
            }
            continue;
        }
        let style = d.styles.get(nodes.style_at(idx));
        let next_clip = if style.clip {
            Some(match clip {
                Some(c) => c.intersect(r),
                None => r,
            })
        } else {
            clip
        };
        if style.clip && next_clip.is_none_or(|c| !c.contains(pt)) {
            continue;
        }
        // Floating layers (e.g. a combo-box popup opened from inside a dialog)
        // are attached directly to the root rather than inside the modal node.
        let is_floating = d.ext.prev_floating.iter().any(|&(fid, _)| fid == node_id);
        let next_in_modal = in_modal || is_floating || modal == Some(node_id);
        stack.push((idx, region, next_in_modal, next_clip, true));
        let mut child = nodes.first_child_at(idx);
        while let Some(ci) = child {
            stack.push((ci, region, next_in_modal, next_clip, false));
            child = (ci < nodes.len())
                .then(|| nodes.next_sibling_at(ci))
                .flatten();
        }
    }
    None
}

fn attach_floating(d: &mut AppInner, root: usize) -> (Option<usize>, u32) {
    let bg = d.ext.theme.background;
    let sid = d.arena.get(root).style;
    if d.styles.get(sid).bg.is_none() && bg != Theme::dark().background {
        let mut st = d.styles.get(sid).clone();
        st.bg = Some(bg);
        let new_sid = d.styles.intern(st);
        d.arena.get_mut(root).style = new_sid;
    }
    let r = d.arena.get(root);
    let flow = (r.last_child(), r.child_count);
    for layer in &d.ext.floating {
        let idx = layer.index;
        irui_core::tree::link_child(&mut d.arena, &d.styles, root, idx);
    }
    flow
}

/// Lay out the in-flow tree, then each floating subtree at its requested
/// position, sized to its content and shifted to stay inside the viewport.
fn arrange_with_floating_flat(
    d: &mut AppInner,
    root: usize,
    vp: Rect,
    (flow_last, flow_count): (Option<usize>, u32),
    can_skip: bool,
) {
    let full = {
        let r = d.arena.get(root);
        (r.first_child(), r.last_child(), r.child_count)
    };
    let has_floating = !d.ext.floating.is_empty();
    if has_floating {
        // Detach the floating tail so the layout solver only sees flow.
        let r = d.arena.get_mut(root);
        r.set_last_child(flow_last);
        r.child_count = flow_count;
        match flow_last {
            Some(l) => d.arena.get_mut(l).set_next_sibling(None),
            None => d.arena.get_mut(root).set_first_child(None),
        }
    }
    let arrange_builtin = |d: &mut AppInner, idx, rect, allow_skip| {
        let styles = &d.styles;
        let cur_lazy = &d.cur_lazy;
        let memo = &d.memo;
        let scroll_offsets = (!d.scroll_offsets.is_empty()).then_some(&d.scroll_offsets);
        let lazy_measure = |node_idx,
                            avail,
                            interner: &Interner,
                            text: &mut TextCache,
                            cache: &mut LayoutCache| {
            let slot = cur_lazy.get(node_idx).copied().unwrap_or(u32::MAX);
            if slot == u32::MAX {
                return None;
            }
            let rnodes = memo.cached_nodes(slot as usize);
            Some(irui_core::tree::measure_slice(
                rnodes, styles, interner, text, cache, 0, avail,
            ))
        };
        if !d.prev_compact.is_empty() {
            arrange_flat(
                &d.arena,
                styles,
                &d.interner,
                &mut d.text_cache,
                &mut d.layout_cache,
                idx,
                rect,
                &mut d.cur_rects,
                &mut d.cur_order,
                &mut d.arrange_scratch,
                Some(&d.customs),
                scroll_offsets,
                &mut d.measured,
                &d.prev_compact,
                &d.prev_rects,
                &d.prev_contiguous,
                &d.cur_contiguous,
                allow_skip,
                lazy_measure,
            );
        } else {
            arrange_flat(
                &d.arena,
                styles,
                &d.interner,
                &mut d.text_cache,
                &mut d.layout_cache,
                idx,
                rect,
                &mut d.cur_rects,
                &mut d.cur_order,
                &mut d.arrange_scratch,
                Some(&d.customs),
                scroll_offsets,
                &mut d.measured,
                d.prev_arena.as_slice(),
                &d.prev_rects,
                &d.prev_contiguous,
                &d.cur_contiguous,
                allow_skip,
                lazy_measure,
            );
        }
    };
    let arrange_sub = |d: &mut AppInner, idx, rect, allow_skip| {
        if irui_layout::USES_BUILT_IN_LAYOUT {
            arrange_builtin(d, idx, rect, allow_skip);
            return;
        }
        #[cfg(feature = "taffy-layout")]
        if !has_floating && d.scroll_offsets.is_empty() && d.customs.is_empty() {
            irui_layout::taffy_layout::arrange_taffy_with(
                &d.arena,
                &d.styles,
                &d.interner,
                &mut d.text_cache,
                &mut d.layout_cache,
                idx,
                rect,
                None,
                Some(&mut d.taffy),
                |index, bounds| {
                    d.cur_rects[index] = bounds;
                    d.cur_order.push(index as u32);
                },
            );
            return;
        }
        // Scrolled subtrees still use the built-in layout for intrinsic content sizing.
        if d.scroll_offsets.is_empty()
            && irui_layout::try_arrange_taffy_flat(
                &d.arena,
                &d.styles,
                &d.interner,
                &mut d.text_cache,
                &mut d.layout_cache,
                idx,
                rect,
                &mut d.cur_rects,
                &mut d.cur_order,
                Some(&d.customs),
            )
        {
            return;
        }
        let mut rects = FastMap::default();
        let mut order = Vec::new();
        irui_layout::arrange(
            &d.arena,
            &d.styles,
            &d.interner,
            &mut d.text_cache,
            &mut d.layout_cache,
            idx,
            rect,
            &mut rects,
            &mut order,
            Some(&d.customs),
        );
        let mut by_id: FastMap<NodeId, usize> =
            FastMap::with_capacity_and_hasher(d.arena.alive(), BuildFastHasher);
        for (i, n) in d.arena.as_slice().iter().enumerate() {
            by_id.insert(n.id, i);
            if let Some(&r) = rects.get(&n.id) {
                d.cur_rects[i] = r;
            }
        }
        let mut order = order.into_iter();
        while let Some(id) = order.next() {
            let Some(&i) = by_id.get(&id) else { continue };
            if d.scroll_offsets.contains_key(&id) {
                // Keep the viewport size from Taffy and lay out its
                // scrollable content at its intrinsic width.
                let subtree_size = d.arena.get(i).subtree_size;
                let viewport = d.cur_rects[i];
                arrange_builtin(d, i, viewport, false);
                for _ in 1..subtree_size {
                    order.next();
                }
            } else {
                d.cur_order.push(i as u32);
            }
        }
    };
    arrange_sub(d, root, vp, can_skip && !has_floating);
    if !has_floating {
        d.ext.prev_floating.clear();
        return;
    }
    let mut placed = Vec::with_capacity(d.ext.floating.len());
    for i in 0..d.ext.floating.len() {
        let layer = &d.ext.floating[i];
        let (idx, at, passthrough) = (layer.index, layer.origin, layer.passthrough);
        let size = measure_ex(
            &d.arena,
            &d.styles,
            &d.interner,
            &mut d.text_cache,
            &mut d.layout_cache,
            idx,
            Size::new(vp.w, vp.h),
            Some(&d.customs),
        );
        let (w, h) = (size.w.min(vp.w), size.h.min(vp.h));
        let rect = Rect::new(
            at.x.min(vp.right() - w).max(vp.x),
            at.y.min(vp.bottom() - h).max(vp.y),
            w,
            h,
        );
        arrange_sub(d, idx, rect, false);
        if !passthrough {
            placed.push((d.arena.get(idx).id, rect));
        }
    }
    d.ext.prev_floating = placed;
    // Re-attach for painting, hit testing and accessibility.
    let r = d.arena.get_mut(root);
    r.set_first_child(full.0);
    r.set_last_child(full.1);
    r.child_count = full.2;
    if let (Some(l), Some(first)) = (flow_last, d.ext.floating.first()) {
        d.arena.get_mut(l).set_next_sibling(Some(first.index));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extend::{Immediate, ImmediateApp, NoMsg};

    #[test]
    fn scene_rebuilds_after_damage_viewport_shrinks() {
        struct Swatches([Color; 2]);
        impl ImmediateApp for Swatches {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                let s = Style::default().size(20.0, 16.0);
                ui.column(s.clone().bg(self.0[0]), |_| {});
                ui.spacer(Style::default().height(120.0));
                ui.column(s.bg(self.0[1]), |_| {});
            }
        }
        let ov = Color::from_hex(0x293af1);
        let has = |a: &App<Immediate<Swatches>>| {
            a.scene()
                .iter()
                .any(|i| matches!(i, DisplayItem::Rect { color, .. } if *color == ov))
        };
        let (inp, mut app) = (
            FrameInput::default(),
            App::<Immediate<Swatches>>::new(
                Swatches([Color::WHITE, Color::WHITE]),
                Size::new(100.0, 80.0),
            ),
        );
        app.frame(&inp);
        app.model.0[1] = ov;
        app.frame(&inp);
        assert!(has(&app));
        app.model.0[0] = Color::BLACK;
        app.frame(&inp);
        assert!(!has(&app));
    }

    #[test]
    fn app_wake_deadline_can_be_cancelled() {
        struct Empty;
        impl ImmediateApp for Empty {
            fn ui(&mut self, _: &mut Ui<'_, NoMsg>) {}
        }
        let (mut app, inp) = (
            App::<Immediate<Empty>>::new(Empty, Size::new(4.0, 4.0)),
            FrameInput::default(),
        );
        assert_eq!(app.wake_deadline(), None);
        app.wake_in(Duration::from_secs(3600));
        let dl = app.wake_deadline().unwrap();
        app.frame(&inp);
        assert_eq!(app.wake_deadline(), Some(dl));
        app.cancel_wake();
        assert_eq!(app.wake_deadline(), None);
        app.wake_in(Duration::ZERO);
        assert!(app.wake_deadline().is_some());
        app.frame(&inp);
        assert_eq!(app.wake_deadline(), None);
    }

    #[test]
    fn hidpi_scale_draws_physical_pixels_but_lays_out_logical() {
        struct Swatch(u32);
        impl ImmediateApp for Swatch {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                let s = Style::default()
                    .size(20.0, 10.0)
                    .bg(Color::from_hex(0xff0000));
                ui.column(s, |_| {});
                if ui.button("Tap") {
                    self.0 += 1;
                }
            }
        }
        let mut app = App::<Immediate<Swatch>>::new(Swatch(0), Size::new(100.0, 60.0));
        assert_eq!(app.scale_factor(), 1.0);
        app.set_scale_factor(2.0);
        assert_eq!(app.scale_factor(), 2.0);
        assert_eq!((app.renderer.w, app.renderer.h), (200, 120));
        app.frame(&FrameInput::default());
        // Layout, scene and hit testing stay logical.
        assert_eq!(app.viewport, Size::new(100.0, 60.0));
        let swatch = app.scene().iter().find_map(|i| match i {
            DisplayItem::Rect { rect, color, .. } if *color == Color::from_hex(0xff0000) => {
                Some(*rect)
            }
            _ => None,
        });
        assert_eq!(swatch.map(|r| (r.w, r.h)), Some((20.0, 10.0)));
        // The framebuffer is painted at 2x: the 20x10 swatch covers 40x20 pixels.
        let red = Color::from_hex(0xff0000);
        let r = swatch.unwrap();
        let (px, py) = ((r.x * 2.0) as u32, (r.y * 2.0) as u32);
        assert_eq!(app.renderer.pixel(px + 39, py + 19), red);
        assert_ne!(app.renderer.pixel(px + 41, py + 19), red);
        assert!(app
            .last_damage_rects()
            .iter()
            .all(|d| d.right() <= 200.0 && d.bottom() <= 120.0));
        assert!(app.last_damage_rects().iter().any(|d| d.w > 100.0));
        // Clicks arrive in logical pixels.
        let at = rect_center(app.find_rect("Tap").unwrap());
        for f in [
            FrameInput {
                mouse: Some(at),
                click_edge: true,
                mouse_down: true,
                ..Default::default()
            },
            FrameInput {
                mouse: Some(at),
                ..Default::default()
            },
        ] {
            app.frame(&f);
        }
        assert_eq!(app.model.0, 1);
        // Invalid scales fall back to 1.0.
        for bad in [0.0, -1.0, f32::NAN] {
            app.set_scale_factor(bad);
            assert_eq!((app.scale_factor(), app.renderer.w), (1.0, 100));
        }
    }

    #[test]
    fn snapshot_matrix_sweeps_and_restores_state() {
        struct MatrixApp;
        impl Program for MatrixApp {
            type Model = ();
            type Msg = ();
            fn update(_: &mut (), _: ()) -> Task<()> {
                Task::none()
            }
            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.label("Matrix");
            }
        }
        let mut h = TestHarness::<MatrixApp>::new((), Size::new(400.0, 300.0));
        let cases = vec![
            SnapshotCase::new(
                "narrow-light-1x",
                Size::new(320.0, 240.0),
                irui_core::theme::ThemeMode::Light,
                1.0,
            ),
            SnapshotCase::new(
                "wide-dark-2x",
                Size::new(640.0, 480.0),
                irui_core::theme::ThemeMode::Dark,
                2.0,
            ),
        ];
        let mut seen = Vec::new();
        let results = h.snapshot_matrix(&cases, |case, harness| {
            seen.push((
                case.name.clone(),
                harness.app.viewport,
                harness.app.theme().mode,
                harness.app.scale_factor(),
            ));
        });
        assert_eq!(results.len(), 2);
        assert_eq!(seen[0].1, Size::new(320.0, 240.0));
        assert_eq!(seen[0].2, irui_core::theme::ThemeMode::Light);
        assert_eq!(seen[1].3, 2.0);
        // Original state restored.
        assert_eq!(h.app.viewport, Size::new(400.0, 300.0));
        assert_eq!(h.app.theme().mode, irui_core::theme::ThemeMode::Dark);
        assert_eq!(h.app.scale_factor(), 1.0);
    }

    #[cfg(feature = "taffy-layout")]
    #[test]
    fn retained_taffy_matches_fresh_solves_across_edits() {
        #[derive(Clone)]
        struct Form(&'static str, bool, f32);
        impl ImmediateApp for Form {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.column(Style::default().width(self.2), |ui| {
                    ui.label(self.0);
                    if self.1 {
                        ui.button("Save");
                    }
                });
                if !self.1 {
                    ui.button("Save");
                }
            }
        }
        let make = || App::<Immediate<Form>>::new(Form("one", true, 90.0), Size::new(200.0, 160.0));
        let (mut retained, mut fresh) = (make(), make());
        for form in [
            Form("one", true, 90.0),
            Form("two", true, 90.0),
            Form("several words that need to wrap", true, 90.0),
            Form("short", true, 90.0),
            Form("short", false, 90.0),
            Form("short", false, 160.0),
            Form("one", true, 90.0),
        ] {
            retained.model = form.clone();
            fresh.model = form;
            fresh.inner.taffy = None;
            retained.frame(&FrameInput::default());
            fresh.frame(&FrameInput::default());
            assert!(retained.inner.taffy.is_some());
            assert_eq!(retained.arena_snapshot(), fresh.arena_snapshot());
            assert_eq!(retained.last_damage_rects(), fresh.last_damage_rects());
            assert_eq!(retained.scene(), fresh.scene());
            assert_eq!(retained.renderer.fb, fresh.renderer.fb);
            for viewport in [retained.viewport, Size::new(220.0, 160.0)] {
                let same_size = viewport == retained.viewport;
                retained.resize(viewport);
                assert_eq!(retained.inner.taffy.is_some(), same_size);
                fresh.resize(viewport);
                fresh.inner.taffy = None;
                retained.frame(&FrameInput::default());
                fresh.frame(&FrameInput::default());
                assert_eq!(retained.arena_snapshot(), fresh.arena_snapshot());
                assert_eq!(retained.last_damage_rects(), fresh.last_damage_rects());
                assert_eq!(retained.scene(), fresh.scene());
                assert_eq!(retained.renderer.fb, fresh.renderer.fb);
            }
        }
    }

    #[test]
    fn click_schedules_one_settle_frame_so_the_window_shows_the_result() {
        struct Counter(i32);
        impl ImmediateApp for Counter {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.label(format!("Clicked {} times", self.0));
                if ui.button("Click me") {
                    self.0 += 1;
                }
            }
        }
        let mut app = App::<Immediate<Counter>>::new(Counter(0), Size::new(200.0, 80.0));
        app.frame(&FrameInput::default());
        assert_eq!(app.wake_deadline(), None);
        let b = app.find_rect("Click me").unwrap();
        let at = Some(Point::new(b.x + 4.0, b.y + 4.0));
        // A press and release in one frame, as a fast click arrives.
        app.frame(&FrameInput {
            mouse: at,
            click_edge: true,
            ..Default::default()
        });
        // The label was built before the click handler ran...
        assert!(app.scene_texts().iter().any(|t| t == "Clicked 0 times"));
        // ...so the app asks the host for one more frame right away.
        assert!(app.wake_deadline().is_some_and(|t| t <= Instant::now()));
        app.frame(&FrameInput {
            mouse: at,
            ..Default::default()
        });
        assert!(app.scene_texts().iter().any(|t| t == "Clicked 1 times"));
        // Then it goes idle: holding the pointer still asks for nothing.
        assert_eq!(app.wake_deadline(), None);
        app.frame(&FrameInput {
            mouse: at,
            mouse_down: true,
            ..Default::default()
        });
        assert_eq!(app.wake_deadline(), None);
    }

    #[test]
    fn memo_reruns_for_a_new_theme_and_a_repeated_key_or_floating_child() {
        struct Regions(bool, u32);
        impl ImmediateApp for Regions {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.set_theme(if self.0 {
                    Theme::light()
                } else {
                    Theme::dark()
                });
                let runs = &mut self.1;
                ui.memo(1, 0, |ui| {
                    *runs += 1;
                    ui.label("first");
                });
                ui.memo(1, 0, |ui| ui.label("second"));
                ui.memo(2, 0, |ui| {
                    ui.floating(Point::new(5.0, 80.0), Style::default(), |ui| {
                        ui.label("floating");
                    });
                });
            }
        }
        let mut h =
            TestHarness::<Immediate<Regions>>::new(Regions(false, 0), Size::new(200.0, 160.0));
        h.frame(&FrameInput::default());
        let runs = h.app.model.1;
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.1, runs, "unchanged regions are reused");

        let ids: Vec<_> = h.app.arena_snapshot().iter().map(|n| n.id).collect();
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), ids.len(), "node ids repeat");
        for text in ["first", "second", "floating"] {
            assert!(h.app.find_rect(text).is_some(), "{text} is missing");
        }

        h.app.model.0 = true;
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.1, runs + 1, "the theme changed");
    }

    #[test]
    fn a_nan_slider_or_progress_value_lets_the_app_idle() {
        struct Meters(f64);
        impl ImmediateApp for Meters {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                let (changed, value) = ui.slider(f64::NAN, Style::default());
                assert!(!changed);
                self.0 = value;
                ui.progress(f64::NAN, Style::default());
            }
        }
        let mut h = TestHarness::<Immediate<Meters>>::new(Meters(1.0), Size::new(200.0, 60.0));
        h.frame(&FrameInput::default());
        assert!(h.frame(&FrameInput::default()).skipped);
        assert_eq!(h.app.model.0, 0.0);
    }

    #[cfg(feature = "grapheme")]
    #[test]
    fn single_line_backspace_uses_the_enabled_segmenter() {
        struct Field(String);
        impl ImmediateApp for Field {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.text_input(&mut self.0, "placeholder", Style::default());
            }
        }
        let bs = FrameInput {
            backspace: true,
            ..Default::default()
        };
        let mut h =
            TestHarness::<Immediate<Field>>::new(Field("e\u{301}x".into()), Size::new(200.0, 40.0));
        let expected = if cfg!(feature = "grapheme") {
            ["e\u{301}", "", ""]
        } else {
            ["e\u{301}", "e", ""]
        };
        for exp in expected {
            h.frame(&bs);
            assert_eq!(h.app.model.0, exp);
        }
    }

    #[test]
    fn removing_shadow_repaints_outside_its_layout() {
        struct ShadowedBox(bool);
        impl ImmediateApp for ShadowedBox {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                let mut style = Style::default()
                    .width(20.0)
                    .height(20.0)
                    .margin(Edges::all(20.0))
                    .bg(Color::WHITE);
                if self.0 {
                    style =
                        style.shadow(Shadow::new(Point::new(12.0, 0.0), 6.0, 0.0, Color::WHITE));
                }
                ui.column(style, |_| {});
            }
        }

        let mut app = App::<Immediate<ShadowedBox>>::new(ShadowedBox(true), Size::new(100.0, 75.0));
        app.frame(&FrameInput::default());
        let with_shadow = app.renderer.fb.clone();
        app.model.0 = false;
        app.frame(&FrameInput::default());
        let expected = app.rasterize_snapshot(100, 75, app.scene());
        assert_ne!(with_shadow, expected.fb);
        assert_eq!(app.renderer.fb, expected.fb);

        let mut direct =
            App::<Immediate<ShadowedBox>>::new(ShadowedBox(true), Size::new(100.0, 75.0));
        direct.enable_direct_cpu_present();
        let mut pixels = vec![0; 100 * 75];
        direct.frame(&FrameInput::default());
        assert!(direct.render_into_pixels(&mut pixels, 100, 75, true));
        assert_eq!(pixels, with_shadow);
        direct.model.0 = false;
        direct.frame(&FrameInput::default());
        assert!(!direct.last_damage_rects().is_empty());
        assert!(direct.render_into_pixels(&mut pixels, 100, 75, false));
        assert_eq!(pixels, expected.fb);
        assert!(direct.renderer.fb.is_empty());
    }

    #[test]
    fn offscreen_button_shadow_can_reach_the_viewport() {
        struct ShadowedButton;
        impl ImmediateApp for ShadowedButton {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.add(
                    crate::widget::Button::new("Below viewport").style(
                        Style::default()
                            .size(40.0, 20.0)
                            .margin(Edges {
                                top: 120.0,
                                ..Edges::ZERO
                            })
                            .shadow(Shadow::new(Point::new(0.0, -100.0), 2.0, 0.0, Color::WHITE)),
                    ),
                );
            }
        }

        let mut app =
            App::<Immediate<ShadowedButton>>::new(ShadowedButton, Size::new(100.0, 100.0));
        app.frame(&FrameInput::default());
        assert_ne!(app.renderer.pixel(25, 25), app.renderer.clear);
    }

    #[test]
    fn caught_mapped_view_panic_restores_scroll_clip_and_floating_depth() {
        #[derive(Default)]
        struct View {
            scroll: ScrollAreaState,
            panic_inside: bool,
        }
        impl ImmediateApp for View {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.floating(Point::new(0.0, 0.0), Style::default(), |ui| {
                    let enclosing = ui.ext.input_scope_depths();
                    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        ui.map(
                            |msg: NoMsg| msg,
                            |child| {
                                child.scroll_area(
                                    &mut self.scroll,
                                    Style::default().size(100.0, 50.0),
                                    |child| {
                                        child.floating(
                                            Point::new(10.0, 10.0),
                                            Style::default(),
                                            |child| {
                                                if self.panic_inside {
                                                    let (clips, layers) =
                                                        child.ext.input_scope_depths();
                                                    assert_eq!(
                                                        (clips, layers),
                                                        (enclosing.0 + 1, enclosing.1 + 1)
                                                    );
                                                    std::panic::panic_any(42_u32);
                                                }
                                                child.label("popup");
                                            },
                                        );
                                    },
                                );
                            },
                        );
                    }));
                    if self.panic_inside {
                        assert_eq!(caught.unwrap_err().downcast_ref::<u32>(), Some(&42));
                    } else {
                        assert!(caught.is_ok());
                    }
                    assert_eq!(ui.ext.input_scope_depths(), enclosing);
                });
                assert_eq!(ui.ext.input_scope_depths(), (0, 0));
            }
        }
        let mut app = App::<Immediate<View>>::new(View::default(), Size::new(240.0, 180.0));
        app.frame(&FrameInput::default());
        app.model.panic_inside = true;
        app.frame(&FrameInput::default());
    }

    #[test]
    fn caret_survives_click_on_nonfocusable_button_and_settles_after_focus_request() {
        #[derive(Default)]
        struct Fields {
            first: String,
            second: String,
            transfer: bool,
        }
        impl ImmediateApp for Fields {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.text_input(&mut self.first, "First", Style::default());
                ui.text_input(&mut self.second, "Second", Style::default());
                if self.transfer {
                    ui.request_focus_last();
                }
                ui.button("Save");
            }
        }
        let mut app = App::<Immediate<Fields>>::new(Fields::default(), Size::new(240.0, 180.0));
        app.frame(&FrameInput::default());
        app.frame(&FrameInput::default());
        let first_area = app.ime_cursor_area().unwrap();
        let button = app
            .accessibility_tree()
            .into_iter()
            .find(|n| n.label == "Save")
            .unwrap();
        app.frame(&FrameInput {
            mouse: Some(Point::new(
                button.rect.x + button.rect.w / 2.0,
                button.rect.y + button.rect.h / 2.0,
            )),
            click_edge: true,
            ..FrameInput::default()
        });
        assert_eq!(app.ime_cursor_area(), Some(first_area));
        assert!(app.text_caret().is_some());

        app.frame(&FrameInput::default());
        assert!(app.wake_deadline().is_none());
        app.model.transfer = true;
        app.frame(&FrameInput::default());
        assert!(app.text_caret().is_none());
        assert!(app.ime_cursor_area().is_none());
        assert!(app.wake_deadline().is_some());
        app.frame(&FrameInput::default());
        assert!(app.text_caret().is_some());
        assert!(app.ime_cursor_area().unwrap().y > first_area.y);
        assert!(app.wake_deadline().is_none());
    }

    #[test]
    fn repeated_focus_requests_settle_at_the_last_text_field() {
        #[derive(Default)]
        struct Both(String, String);
        impl ImmediateApp for Both {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.text_input(&mut self.0, "First", Style::default());
                ui.request_focus_last();
                ui.text_input(&mut self.1, "Second", Style::default());
                ui.request_focus_last();
            }
        }
        let mut app = App::<Immediate<Both>>::new(Both::default(), Size::new(240.0, 180.0));
        app.frame(&FrameInput::default());
        assert!(app.wake_deadline().is_some());
        app.frame(&FrameInput::default());
        let second = app
            .accessibility_tree()
            .into_iter()
            .find(|n| n.label == "Second")
            .unwrap();
        assert!(second.focused);
        let ime = app.ime_cursor_area().unwrap();
        assert!(ime.y >= second.rect.y);
        assert!(app.text_caret().is_some());
        assert!(app.wake_deadline().is_none());
        app.frame(&FrameInput::default());
        assert_eq!(app.ime_cursor_area(), Some(ime));
        assert!(app.wake_deadline().is_none());
    }

    #[test]
    fn caught_mapped_memo_panic_restores_region_and_signal_scopes() {
        struct View(Signal<u32>);
        impl ImmediateApp for View {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.memo(10, 0, |ui| {
                    ui.memo(11, 0, |ui| ui.label("enclosing memo"));
                    let nested_before = ui.region_nested_buf.clone();
                    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        ui.map(
                            |msg: NoMsg| msg,
                            |child| {
                                child.memo(12, 0, |child| {
                                    self.0.get();
                                    child.memo(13, 0, |child| child.label("inner memo"));
                                    panic!("fixture");
                                })
                            },
                        );
                    }));
                    assert!(caught.is_err());
                    assert_eq!(ui.region_depth, 1);
                    assert_eq!(ui.region_nested_buf, nested_before);
                    ui.label("fallback");
                });
            }
        }

        let before = Signal::new(0);
        let inside = Signal::new(1);
        let after = Signal::new(2);
        let (_, expected) = track(|| (before.get(), inside.get(), after.get()));
        let mut app = App::<Immediate<View>>::new(View(inside), Size::new(240.0, 180.0));
        let (_, actual) = track(|| {
            before.get();
            app.frame(&FrameInput::default());
            after.get();
        });
        assert_eq!(actual, expected);
    }

    #[test]
    fn caught_mapped_view_panic_restores_parent_for_fallback() {
        struct Fallback;
        impl ImmediateApp for Fallback {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.label("before");
                let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ui.map(
                        |msg: NoMsg| msg,
                        |child| {
                            child.column(Style::default(), |_| panic!("fixture"));
                        },
                    );
                }));
                assert!(caught.is_err());
                ui.label("fallback");
            }
        }
        let mut app = App::<Immediate<Fallback>>::new(Fallback, Size::new(200.0, 120.0));
        app.frame(&FrameInput::default());
        let nodes = app.arena_snapshot();
        let before = nodes.iter().find(|node| node.text == "before").unwrap();
        let fallback = nodes.iter().find(|node| node.text == "fallback").unwrap();
        assert_eq!(fallback.parent, before.parent);
    }

    #[test]
    fn focus_transfer_does_not_highlight_the_old_checkbox() {
        #[derive(Default)]
        struct Controls(bool, bool);
        impl ImmediateApp for Controls {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.checkbox(&mut self.0, "checkbox");
                ui.add(crate::widget::Button::new("target"));
                if self.1 {
                    ui.request_focus_last();
                }
            }
        }
        let mut app = App::<Immediate<Controls>>::new(Controls::default(), Size::new(200.0, 120.0));
        app.frame(&FrameInput::default());
        let checkbox = |app: &App<Immediate<Controls>>| {
            app.arena_snapshot()
                .into_iter()
                .find(|node| node.kind == Kind::Checkbox)
                .unwrap()
        };
        let normal = checkbox(&app);
        app.set_focus_by_id(Some(normal.id));
        app.frame(&FrameInput::default());
        assert_ne!(checkbox(&app).style.border, normal.style.border);

        app.model.1 = true;
        app.frame(&FrameInput::default());
        assert!(app
            .accessibility_tree()
            .iter()
            .any(|node| node.label == "target" && node.focused));
        assert_eq!(checkbox(&app).style.border, normal.style.border);
    }

    #[test]
    fn lazy_region_replays_accessibility_and_resolves_a_translated_click() {
        struct Cached(u32);
        impl ImmediateApp for Cached {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.label(format!("outside {}", self.0));
                ui.memo(1, 0, |ui| {
                    ui.column(Style::default(), |ui| {
                        ui.label("notice");
                        ui.set_required_last(true);
                        ui.announce_last(irui_core::tree::AccessLive::Polite);
                        ui.button("cached control");
                    });
                });
            }
        }
        let mut app = App::<Immediate<Cached>>::new(Cached(0), Size::new(240.0, 160.0));
        app.frame(&FrameInput::default());
        app.model.0 = 1;
        app.frame(&FrameInput::default());

        let tree = app.accessibility_tree();
        let notice = tree.iter().find(|node| node.label == "notice").unwrap();
        assert!(notice.required);
        assert_eq!(notice.live, irui_core::tree::AccessLive::Polite);
        let button = tree
            .iter()
            .find(|node| node.label == "cached control")
            .unwrap();
        let center = Point::new(
            button.rect.x + button.rect.w / 2.0,
            button.rect.y + button.rect.h / 2.0,
        );

        let d = &mut app.inner;
        if irui_layout::USES_BUILT_IN_LAYOUT {
            assert!(d.prev_lazy.iter().any(|&slot| slot != u32::MAX));
        }
        // Mirror the arena swap at the start of a frame, before hit testing.
        assert!(d.arena_holds_prev);
        std::mem::swap(&mut d.prev_arena, &mut d.arena);
        assert_eq!(topmost_click_target(d, center), Some(button.id));
    }

    #[test]
    fn removing_the_last_registered_image_syncs_an_empty_store() {
        struct Images;
        impl ImmediateApp for Images {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.image("icon", Style::default().size(10.0, 10.0));
            }
        }
        #[derive(Default)]
        struct Device(Vec<usize>);
        impl GpuDevice for Device {
            fn draw(&mut self, _: &[irui_core::render::Batch], _: &[DisplayItem], _: &Interner) {}
            fn sync_images(&mut self, images: &ImageStore) {
                self.0.push(images.len());
            }
        }
        let mut app = App::<Immediate<Images>>::new(Images, Size::new(40.0, 40.0));
        let mut device = Device::default();
        app.register_image("icon", ImageData::new(1, 1, vec![0, 0, 0, 255]).unwrap());
        app.frame_with(&FrameInput::default(), &mut device);
        assert!(app.remove_image("icon"));
        app.frame_with(&FrameInput::default(), &mut device);
        assert_eq!(device.0, [1, 0]);
    }

    #[test]
    fn cached_images_keep_ancestor_opacity() {
        struct Badge(f32);
        impl ImmediateApp for Badge {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.column(Style::default().opacity(self.0), |ui| {
                    ui.memo(1, 0, |ui| {
                        ui.image("badge", Style::default().size(10.0, 10.0));
                    });
                });
            }
        }

        let mut app = App::<Immediate<Badge>>::new(Badge(1.0), Size::new(40.0, 40.0));
        let green = Color::rgb(20, 200, 90);
        app.register_image(
            "badge",
            ImageData::new(1, 1, vec![green.r, green.g, green.b, 255]).unwrap(),
        );
        app.frame(&FrameInput::default());
        assert_eq!(app.renderer.pixel(5, 5), green);

        app.model.0 = 0.5;
        app.frame(&FrameInput::default());
        assert!(app
            .scene()
            .iter()
            .any(|item| matches!(item, DisplayItem::Image { opacity: 128, .. })));
        let faded = app.renderer.pixel(5, 5).g;
        assert!(faded > app.renderer.clear.g && faded < green.g);
    }

    #[test]
    fn on_demand_snapshot_renders_registered_images() {
        struct Badge;
        impl ImmediateApp for Badge {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.image("badge", Style::default().width(10.0).height(10.0));
            }
        }

        let mut app = App::<Immediate<Badge>>::new(Badge, Size::new(40.0, 40.0));
        app.set_cpu_render(false);
        let green = Color::rgb(20, 200, 90);
        app.register_image(
            "badge",
            ImageData::new(1, 1, vec![green.r, green.g, green.b, 255]).unwrap(),
        );
        app.frame(&FrameInput::default());
        let image = app.rasterize_snapshot(40, 40, app.scene());
        assert_eq!(image.pixel(5, 5), green);
    }

    #[test]
    fn shaped_scene_updates_without_cpu_framebuffer() {
        struct OverhangingLabel(bool);
        impl ImmediateApp for OverhangingLabel {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                let label = if self.0 { "second" } else { "first" };
                ui.label_styled(label, Style::default().height(0.0));
            }
        }

        let mut app = App::<Immediate<OverhangingLabel>>::new(
            OverhangingLabel(false),
            Size::new(200.0, 60.0),
        );
        app.set_cpu_render(false);
        app.set_text_system(Rc::new(DefaultTextSystem));
        let mut gpu = NullGpu::default();
        app.frame_with(&FrameInput::default(), &mut gpu);
        assert_eq!(app.scene_texts(), ["first"]);

        app.model.0 = true;
        app.frame_with(&FrameInput::default(), &mut gpu);
        assert_eq!(app.scene_texts(), ["second"]);
        assert_eq!(gpu.draw_calls, 2);
        assert!(app.renderer.fb.is_empty());
    }

    #[test]
    fn skipped_paint_can_change_the_accessibility_tree() {
        struct AccessibleLabel(bool);
        impl ImmediateApp for AccessibleLabel {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.label("static appearance");
                ui.set_access(
                    ui.last_node_id().unwrap(),
                    AccessRole::Text,
                    if self.0 { "updated" } else { "initial" },
                );
            }
        }

        let mut app =
            App::<Immediate<AccessibleLabel>>::new(AccessibleLabel(false), Size::new(200.0, 60.0));
        app.frame(&FrameInput::default());
        assert_eq!(app.accessibility_tree()[0].label, "initial");

        app.model.0 = true;
        assert!(app.frame(&FrameInput::default()).skipped);
        assert_eq!(app.accessibility_tree()[0].label, "updated");
    }

    #[test]
    fn disabling_cpu_render_frees_framebuffer_and_skips_cpu_raster() {
        struct ManyButtons(usize);
        impl ImmediateApp for ManyButtons {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.column(Style::default(), |ui| {
                    for i in 0..300 {
                        if ui.button(format!("btn-{i}")) {
                            self.0 = i;
                        }
                    }
                });
            }
        }
        let mut app = App::<Immediate<ManyButtons>>::new(ManyButtons(0), Size::new(400.0, 9000.0));
        assert!(app.cpu_render());
        // Framebuffer is allocated lazily on the first CPU paint.
        assert!(app.renderer.fb.is_empty());

        app.set_cpu_render(false);
        assert!(!app.cpu_render());
        assert!(app.renderer.fb.is_empty());
        app.resize(Size::new(320.0, 9000.0));
        assert!(app.renderer.fb.is_empty());
        assert_eq!((app.renderer.w, app.renderer.h), (320, 9000));

        let mut gpu = NullGpu::default();
        let stats = app.frame_with(
            &FrameInput {
                mouse: Some(Point::new(10.0, 10.0)),
                ..Default::default()
            },
            &mut gpu,
        );
        assert!(!stats.skipped);
        assert_eq!(gpu.draw_calls, 1);
        assert_eq!(app.renderer.pixels_written, 0);
        assert_eq!(app.renderer.items_painted, 0);
        // FlatSpatialIndex handles >256-node hit_test and hover without retained_map().
        let hits = app.hit_test(Point::new(10.0, 10.0));
        assert!(!hits.is_empty());
        assert!(app.hover_at(Some(Point::new(10.0, 10.0))).is_some());

        // Re-enabling allocates the CPU framebuffer on the next paint and renders normally.
        app.set_cpu_render(true);
        assert!(app.renderer.fb.is_empty());
        app.frame(&FrameInput::default());
        assert_eq!(app.renderer.fb.len(), 320 * 9000);
        assert!(app.renderer.pixels_written > 0);
    }

    #[test]
    fn enabling_cpu_render_preserves_the_next_coordinate_click() {
        struct Counter(u32);
        impl ImmediateApp for Counter {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                if ui.button("Increment") {
                    self.0 += 1;
                }
            }
        }
        let mut app = App::<Immediate<Counter>>::new(Counter(0), Size::new(200.0, 120.0));
        app.set_cpu_render(false);
        app.frame_with(&FrameInput::default(), &mut NullGpu::default());
        let button = app
            .accessibility_tree()
            .into_iter()
            .find(|node| node.label == "Increment")
            .unwrap();

        app.set_cpu_render(true);
        app.frame(&FrameInput {
            click_edge: true,
            mouse: Some(rect_center(button.rect)),
            ..Default::default()
        });
        assert_eq!(app.model.0, 1);
        assert!(app.renderer.pixels_written > 0);
    }

    #[test]
    fn default_and_explicit_button_focus_handle_clicks_differently() {
        use crate::widget::Button;
        struct Buttons(String);
        impl ImmediateApp for Buttons {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.text_input(&mut self.0, "Name", Style::default());
                ui.add(Button::new("Passive"));
                ui.add(Button::new("Explicit").focusable(true));
            }
        }

        let mut h =
            TestHarness::<Immediate<Buttons>>::new(Buttons(String::new()), Size::new(180.0, 160.0));
        assert!(h.click_text("Passive"));
        assert!(
            h.find_access(AccessRole::TextInput, "Name")
                .unwrap()
                .focused
        );
        assert!(h.click_text("Explicit"));
        assert!(
            h.find_access(AccessRole::Button, "Explicit")
                .unwrap()
                .focused
        );
    }

    #[test]
    fn shortcuts_double_click_word_selection_on_submit_and_cursor_icon() {
        use crate::widget::{Button, TextEdit};

        #[derive(Clone, Debug, PartialEq)]
        enum Msg {
            Submitted,
        }
        #[derive(Default)]
        struct ErgoModel {
            text: String,
            submits: u32,
            cmd_k: bool,
            cmd_shift_p: bool,
            f5: bool,
            escaped: bool,
            right_clicks: u32,
            middle_clicks: u32,
            double_clicks: u32,
        }
        struct ErgoApp;
        impl Program for ErgoApp {
            type Model = ErgoModel;
            type Msg = Msg;
            fn update(m: &mut ErgoModel, msg: Msg) -> Task<Msg> {
                match msg {
                    Msg::Submitted => m.submits += 1,
                }
                Task::none()
            }
            fn view(m: &mut ErgoModel, ui: &mut Ui<'_, Msg>) {
                if ui.cmd_shortcut('k') {
                    m.cmd_k = true;
                }
                if ui.shortcut(KeyModifiers::COMMAND.with_shift(), 'p') {
                    m.cmd_shift_p = true;
                }
                if ui.function_key(5) {
                    m.f5 = true;
                }
                if ui.escape_pressed() {
                    m.escaped = true;
                }
                ui.add(
                    TextEdit::singleline(&mut m.text)
                        .hint_text("Type here")
                        .on_submit(Msg::Submitted),
                );
                let btn = ui.add(Button::new("Action"));
                if btn.right_clicked() {
                    m.right_clicks += 1;
                }
                if btn.middle_clicked() {
                    m.middle_clicks += 1;
                }
                if btn.double_clicked() {
                    m.double_clicks += 1;
                }
            }
        }

        let mut h = TestHarness::<ErgoApp>::new(
            ErgoModel {
                text: "hello world".into(),
                ..Default::default()
            },
            Size::new(300.0, 200.0),
        );
        // Shortcuts & function keys & Escape.
        h.frame(&FrameInput {
            shortcut_mods: KeyModifiers::COMMAND,
            shortcut_key: Some('k'),
            ..Default::default()
        });
        h.frame(&FrameInput {
            shortcut_mods: KeyModifiers::COMMAND.with_shift(),
            shortcut_key: Some('p'),
            ..Default::default()
        });
        h.frame(&FrameInput {
            function_key: Some(5),
            ..Default::default()
        });
        h.press(KeyAction::Escape);
        assert!(
            h.app.model.cmd_k && h.app.model.cmd_shift_p && h.app.model.f5 && h.app.model.escaped
        );

        // TextEdit::on_submit triggers Msg::Submitted on Enter while focused.
        h.press(KeyAction::Enter);
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.submits, 1);

        // Double-clicking a word in TextInput selects that word.
        let field_r = h.app.find_rect("hello world").unwrap();
        h.frame(&FrameInput {
            mouse: Some(Point::new(field_r.x + 12.0, field_r.y + field_r.h * 0.5)),
            click_edge: true,
            mouse_down: true,
            click_count: 2,
            ..Default::default()
        });
        let caret = h.app.text_caret().expect("focused text field has caret");
        assert_ne!(caret.cursor, caret.anchor, "double-click selected word");
        assert_eq!(
            (
                caret.anchor.min(caret.cursor),
                caret.anchor.max(caret.cursor)
            ),
            (0, 5)
        );

        // Right-click, middle-click, double-click on Button + cursor_icon checks.
        let btn_r = h.app.find_rect("Action").unwrap();
        let btn_c = rect_center(btn_r);
        h.frame(&FrameInput {
            mouse: Some(btn_c),
            right_click: true,
            middle_click: true,
            click_edge: true,
            click_count: 2,
            ..Default::default()
        });
        assert_eq!(
            (
                h.app.model.right_clicks,
                h.app.model.middle_clicks,
                h.app.model.double_clicks
            ),
            (1, 1, 1)
        );
        assert_eq!(h.app.cursor_icon(), CursorIcon::Pointer);

        // Cursor over TextInput is Text; cursor outside/empty is Default.
        h.hover(rect_center(field_r));
        assert_eq!(h.app.cursor_icon(), CursorIcon::Text);
        h.frame(&FrameInput::default()); // mouse: None (CursorLeft)
        assert_eq!(h.app.cursor_icon(), CursorIcon::Default);
    }

    #[test]
    fn a11y_prefs_and_focus_helpers() {
        let prefs = A11yPrefs {
            reduced_motion: true,
            high_contrast: true,
            text_scale: 1.5,
        };
        assert_eq!(prefs.scaled_font_size(14.0), 21.0);
        let bad = A11yPrefs {
            text_scale: f32::NAN,
            ..A11yPrefs::default()
        };
        assert_eq!(bad.scaled_font_size(14.0), 14.0);

        struct FocusApp;
        impl Program for FocusApp {
            type Model = (bool, bool, String, String);
            type Msg = ();
            fn update(_: &mut Self::Model, (): ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                ui.text_input(&mut m.2, "First", Style::default());
                if m.1 {
                    ui.focus_clear();
                }
                ui.text_input(&mut m.3, "Second", Style::default());
                if m.0 {
                    ui.request_focus_last();
                }
            }
        }
        let mut h = TestHarness::<FocusApp>::new(
            (true, false, String::new(), String::new()),
            Size::new(320.0, 200.0),
        );
        h.frame(&FrameInput::default());
        assert_eq!(
            h.focused_access().map(|n| n.label),
            Some("Second".to_owned())
        );
        h.app.model.0 = false;
        h.app.model.1 = true;
        h.frame(&FrameInput::default());
        assert!(h.focused_access().is_none());

        h.app.model.1 = false;
        h.frame(&FrameInput::default());
        assert!(h.focused_access().is_none());
        h.press(KeyAction::Tab);
        assert_eq!(
            h.focused_access().map(|n| n.label),
            Some("First".to_owned())
        );

        let second = h
            .access_nodes()
            .into_iter()
            .find(|n| n.label == "Second")
            .unwrap()
            .id;
        h.app.set_focus_by_id(Some(second));
        h.frame(&FrameInput::default());
        assert_eq!(h.focused_access().map(|n| n.id), Some(second));
        h.app.clear_keyboard_focus();
        h.frame(&FrameInput::default());
        assert!(h.focused_access().is_none());
        h.app.set_focus_by_id(Some(second));
        h.frame(&FrameInput::default());
        assert_eq!(h.focused_access().map(|n| n.id), Some(second));
    }

    #[test]
    fn native_focus_reports_text_edit_transitions() {
        use crate::widget::TextEdit;

        #[derive(Default)]
        struct Model {
            text: [String; 2],
            gained: [u32; 2],
            lost: [u32; 2],
        }

        struct Fields;
        impl Program for Fields {
            type Model = Model;
            type Msg = ();

            fn update(_: &mut Model, _: ()) -> Task<()> {
                Task::none()
            }

            fn view(model: &mut Model, ui: &mut Ui<'_, ()>) {
                ui.label(format!("Second field gains: {}", model.gained[1]));
                for (i, label) in ["First", "Second"].into_iter().enumerate() {
                    let response =
                        ui.add(TextEdit::singleline(&mut model.text[i]).hint_text(label));
                    model.gained[i] += u32::from(response.gained_focus());
                    model.lost[i] += u32::from(response.lost_focus());
                }
                ui.button("Done");
            }
        }

        let mut h = TestHarness::<Fields>::new(Model::default(), Size::new(240.0, 120.0));
        assert_eq!(h.focused_access().unwrap().label, "First");
        let nodes = h.access_nodes();
        let id = |label| nodes.iter().find(|n| n.label == label).unwrap().id;
        h.app.model.gained = [0, 0];

        // Moving between editors reports both edges in the same frame.
        h.app.queue_native_focus(Some(id("Second")));
        h.frame(&FrameInput::default());
        assert_eq!(h.focused_access().unwrap().id, id("Second"));
        assert_eq!(h.app.model.gained, [0, 1]);
        assert_eq!(h.app.model.lost, [1, 0]);
        assert!(h
            .app
            .scene_texts()
            .iter()
            .any(|t| t == "Second field gains: 0"));
        assert!(h.app.wake_deadline().is_some_and(|t| t <= Instant::now()));
        h.frame(&FrameInput::default());
        assert!(h
            .app
            .scene_texts()
            .iter()
            .any(|t| t == "Second field gains: 1"));
        assert_eq!(h.app.wake_deadline(), None);

        // A native button outside the app focus ring clears the editor's focus.
        h.app.queue_native_focus(Some(id("Done")));
        h.frame(&FrameInput::default());
        assert!(h.focused_access().is_none());
        assert_eq!(h.app.model.lost, [1, 1]);

        h.app.queue_native_focus(Some(id("First")));
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.gained, [1, 1]);
        h.app.queue_native_focus(None);
        h.frame(&FrameInput::default());
        assert!(h.app.wake_deadline().is_some_and(|t| t <= Instant::now()));
        h.frame(&FrameInput::default());
        assert_eq!(h.app.wake_deadline(), None);
        assert!(h.focused_access().is_none());
        assert_eq!(h.app.model.gained, [1, 1]);
        assert_eq!(h.app.model.lost, [2, 1]);
    }

    #[test]
    fn image_fit_and_alt_text() {
        let dst = Rect::new(0.0, 0.0, 100.0, 100.0);
        assert_eq!(ImageFit::Fill.compute_rect(200.0, 100.0, dst), dst);
        assert_eq!(
            ImageFit::Contain.compute_rect(200.0, 100.0, dst),
            Rect::new(0.0, 25.0, 100.0, 50.0)
        );
        assert_eq!(
            ImageFit::Cover.compute_rect(200.0, 100.0, dst),
            Rect::new(-50.0, 0.0, 200.0, 100.0)
        );
        assert_eq!(ImageFit::Contain.compute_rect(f32::NAN, 10.0, dst), dst);

        struct ImgApp;
        impl Program for ImgApp {
            type Model = ();
            type Msg = ();
            fn update(_: &mut (), (): ()) -> Task<()> {
                Task::none()
            }
            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.image_with_alt(
                    "logo.png",
                    "Company logo",
                    Style::default().size(48.0, 48.0),
                );
            }
        }
        let h = TestHarness::<ImgApp>::new((), Size::new(200.0, 200.0));
        assert!(h.find_access(AccessRole::Generic, "Company logo").is_some());
    }

    #[test]
    fn subview_map_translates_child_messages() {
        #[derive(Clone, Debug, PartialEq)]
        enum ChildMsg {
            Inc,
            Nested(bool),
        }
        #[derive(Clone, Debug, PartialEq)]
        enum ParentMsg {
            Child(ChildMsg),
        }
        struct MappedModel {
            count: i32,
            toggled: bool,
            test_unwind: bool,
        }
        struct MappedApp;
        impl Program for MappedApp {
            type Model = MappedModel;
            type Msg = ParentMsg;
            fn update(model: &mut Self::Model, msg: Self::Msg) -> Task<Self::Msg> {
                match msg {
                    ParentMsg::Child(ChildMsg::Inc) => model.count += 1,
                    ParentMsg::Child(ChildMsg::Nested(v)) => model.toggled = v,
                }
                Task::none()
            }
            fn view(model: &mut Self::Model, ui: &mut Ui<'_, Self::Msg>) {
                if std::mem::take(&mut model.test_unwind) {
                    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        ui.map(ParentMsg::Child, |sub| {
                            sub.pending.push(ChildMsg::Inc);
                            panic!("child view failed");
                        });
                    }));
                    assert!(failure.is_err());
                }
                ui.map(ParentMsg::Child, |sub| {
                    sub.add(crate::widget::Button::new("Plus").on_press(ChildMsg::Inc));
                    sub.map(ChildMsg::Nested, |leaf| {
                        let mut flag = model.toggled;
                        if leaf.checkbox(&mut flag, "Flag") {
                            leaf.pending.push(flag);
                        }
                        let id = leaf.last_node_id().expect("mapped checkbox");
                        leaf.set_access_required(id, true);
                    });
                });
            }
        }
        let mut h = TestHarness::<MappedApp>::new(
            MappedModel {
                count: 0,
                toggled: false,
                test_unwind: true,
            },
            Size::new(300.0, 200.0),
        );
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.count, 0, "discard messages from a failed child");
        assert!(
            h.find_access(AccessRole::CheckBox, "Flag")
                .unwrap()
                .required
        );
        let plus = rect_center(h.app.find_rect("Plus").unwrap());
        h.click_at(plus);
        assert_eq!(h.app.model.count, 1);
        let flag = rect_center(h.app.find_rect("Flag").unwrap());
        h.click_at(flag);
        assert!(h.app.model.toggled);
    }

    #[test]
    fn held_enter_repeat_inserts_newline_but_does_not_activate_button() {
        struct M {
            clicks: usize,
            submitted: usize,
            text: String,
        }
        struct P;
        impl Program for P {
            type Model = M;
            type Msg = ();
            fn update(_: &mut M, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut M, ui: &mut Ui<'_, ()>) {
                ui.column(Style::default(), |ui| {
                    if ui
                        .add(crate::widget::Button::new("Go").focusable(true))
                        .clicked()
                    {
                        m.clicks += 1;
                    }
                    ui.text_area(&mut m.text, "", Style::default());
                    if ui.last_submitted() {
                        m.submitted += 1;
                    }
                });
            }
        }
        let mut h = TestHarness::<P>::new(
            M {
                clicks: 0,
                submitted: 0,
                text: "a".into(),
            },
            Size::new(320.0, 200.0),
        );
        // The button starts focused: initial Enter activates, repeated Enter is ignored.
        h.press(KeyAction::Enter);
        assert_eq!(h.app.model.clicks, 1);
        h.frame(&FrameInput {
            key: Some(KeyAction::Enter),
            key_repeat: true,
            ..Default::default()
        });
        assert_eq!(
            h.app.model.clicks, 1,
            "repeated Enter must not re-click button"
        );

        // Focus the text area and send initial + repeated Enter.
        h.press(KeyAction::Tab);
        h.press(KeyAction::Enter);
        assert_eq!(h.app.model.submitted, 1);
        let len_after_first = h.app.model.text.len();
        h.frame(&FrameInput {
            key: Some(KeyAction::Enter),
            key_repeat: true,
            ..Default::default()
        });
        assert_eq!(
            h.app.model.submitted, 1,
            "repeated Enter must not re-fire last_submitted"
        );
        assert_eq!(
            h.app.model.text.len(),
            len_after_first + 1,
            "repeated Enter inserts a newline in text_area"
        );
    }

    #[test]
    fn frame_profile_ratios() {
        let empty = FrameProfile::default();
        assert_eq!(empty.skip_rate(), 0.0);
        assert_eq!(empty.layout_hit_rate(), 0.0);

        let p = FrameProfile {
            frames: 10,
            skipped_frames: 8,
            layout_hits: 3,
            layout_misses: 1,
            ..FrameProfile::default()
        };
        assert!((p.skip_rate() - 0.8).abs() < 1e-6);
        assert!((p.layout_hit_rate() - 0.75).abs() < 1e-6);
    }

    #[test]
    fn frame_profile_reads_the_app_counters() {
        struct StaticView;
        impl Program for StaticView {
            type Model = ();
            type Msg = ();

            fn update(_: &mut (), _: ()) -> Task<()> {
                Task::none()
            }

            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.label("Counter snapshot");
            }
        }

        let mut app = App::<StaticView>::new((), Size::new(200.0, 100.0));
        assert_eq!(app.frame_profile(), FrameProfile::default());
        let first = app.frame(&FrameInput::default());
        assert!(app.frame(&FrameInput::default()).skipped);

        let profile = app.frame_profile();
        assert_eq!(profile.frames, 2);
        assert_eq!(profile.skipped_frames, 1);
        assert_eq!(profile.nodes, first.nodes as u64);
        assert_eq!(profile.items, first.items as u64);
        assert_eq!(profile.batches, first.batches as u64);
        assert_eq!(profile.layout_hits, first.layout_hits);
        assert_eq!(profile.layout_misses, first.layout_misses);
    }
}
