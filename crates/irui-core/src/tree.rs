//! Retained element tree (arena + sibling linked lists, no per-node allocation),
//! single-pass flex layout with a structural-hash cache, frame diffing into
//! damage rects, and scene building (GPUI's "elements -> scene" step).

use crate::core::*;
use crate::geom::floorf;
use crate::render::{DisplayItem, TextItem};
use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// What a node is: a layout container or one of the built-in widgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A layout box with children and no content of its own.
    Container,
    /// Static text.
    Label,
    /// A clickable button with a text label.
    Button,
    /// A single-line editable text field.
    TextInput,
    /// A checkbox with a label.
    Checkbox,
    /// A horizontal slider; `Node::value` holds its position.
    Slider,
    /// A progress bar; `Node::value` holds the fraction done.
    Progress,
    /// An image loaded from the path in `Node::text`.
    Image,
    /// User widget supplied through the `CustomWidget` trait (see `extend`).
    Custom,
}

/// Width a label may exceed its box by before it wraps. Covers float error
/// from adding and then removing padding, which otherwise wraps a label that
/// was measured to fit exactly.
const WRAP_SLACK: f32 = 0.01;

/// Thickness of an underline or strike-through.
fn decoration_width(font_size: f32) -> f32 {
    (font_size / 14.0).max(1.0)
}

#[doc(hidden)]
pub fn measure_label(
    cache: &mut TextCache,
    interner: &Interner,
    text: InternId,
    font_size: f32,
    width: f32,
) -> Size {
    let size = cache.measure_size(interner, text, font_size);
    if width > 0.0 && size.w > width + WRAP_SLACK {
        cache.measure_wrapped_str(interner, text, font_size, width)
    } else {
        size
    }
}

/// A widget from another toolkit (Floem/Xilem-style custom view) hosted inside
/// IRUI's tree: it measures itself, paints into the shared scene, and
/// receives pointer events. Implementations are recreated by the view each
/// frame (immediate mode) and registered by node id for layout/paint.
pub trait CustomWidget: 'static {
    /// Natural size given the space available.
    fn measure(&self, avail: Size) -> Size;
    /// Appends the scene items that draw this widget inside `rect`.
    fn paint(&self, rect: Rect, out: &mut Vec<DisplayItem>);
    /// Return true if consumed. `clicked` is a press edge inside `rect`
    /// (from last frame's layout, like every other widget). Once pressed,
    /// the widget captures the pointer: subsequent `dragging` events are
    /// delivered even outside `rect`, ending with `released`.
    fn on_event(&self, _rect: Rect, _ev: &WidgetEvent) -> bool {
        false
    }
    /// Repaint-request protocol: change this value when internal state that
    /// affects painting changes. It is mixed into the node's own-hash, so
    /// diffing damages the widget exactly when the key changes.
    fn damage_key(&self) -> u64 {
        0
    }
    /// Optional accessibility description; without it screen readers see a
    /// blank custom control.
    fn accessibility(&self) -> Option<AccessInfo> {
        None
    }
    /// Whether this widget participates in keyboard focus (Tab cycling,
    /// click-to-focus, gated editing like the built-in text widgets).
    fn focusable(&self) -> bool {
        false
    }
}

/// What assistive technology should hear about a custom widget.
#[derive(Debug, Clone, PartialEq)]
pub struct AccessInfo {
    /// The kind of control.
    pub role: AccessRole,
    /// Accessible name read by screen readers.
    pub label: String,
}
/// Accessibility role of a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessRole {
    /// A pressable button.
    Button,
    /// A checkable box.
    CheckBox,
    /// One option in a mutually exclusive group.
    RadioButton,
    /// An on/off toggle switch.
    Switch,
    /// A drop-down selector.
    ComboBox,
    /// A tab in a tab strip.
    Tab,
    /// A menu button or menu container.
    Menu,
    /// An actionable item inside a menu.
    MenuItem,
    /// A modal or non-modal dialog.
    Dialog,
    /// A section heading.
    Heading,
    /// A hyperlink.
    Link,
    /// A list container.
    List,
    /// A hierarchical tree container.
    Tree,
    /// A data table container.
    Table,
    /// A slider.
    Slider,
    /// An editable text field.
    TextInput,
    /// A progress bar.
    ProgressBar,
    /// Static text.
    Text,
    /// A container or custom control with no more specific role.
    Generic,
    /// A group of related tabs.
    TabList,
    /// Content associated with a tab.
    TabPanel,
}

impl AccessRole {
    /// Whether this role can be activated like a button by assistive tech.
    pub const fn is_clickable(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::CheckBox
                | Self::RadioButton
                | Self::Switch
                | Self::ComboBox
                | Self::Tab
                | Self::Menu
                | Self::MenuItem
                | Self::Link
        )
    }
}

/// Politeness level for live-region screen-reader announcements.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AccessLive {
    /// Not a live region.
    #[default]
    Off,
    /// Announce updates when the user is idle.
    Polite,
    /// Interrupt the user to announce urgent updates.
    Assertive,
}

/// Pointer state passed to [`CustomWidget::on_event`].
#[derive(Debug, Clone, Copy)]
pub struct WidgetEvent {
    /// Pointer position, if the pointer is over the window.
    pub mouse: Option<Point>,
    /// The primary button was pressed this frame inside the widget.
    pub clicked: bool,
    /// The button is held after a press that started inside the widget.
    pub dragging: bool,
    /// The button was released this frame, ending a press.
    pub released: bool,
}

/// Custom widgets for the current frame, keyed by node.
pub type WidgetRegistry = FastMap<NodeId, Box<dyn CustomWidget>>;

/// Caret, selection and IME preedit of a focused text field, as byte
/// offsets into the node's text. The scene builder draws them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextCaret {
    /// Caret byte offset.
    pub cursor: u32,
    /// Selection anchor byte offset (equal to `cursor` when nothing is selected).
    pub anchor: u32,
    /// Start of the IME preedit (underlined).
    pub preedit_start: u32,
    /// End of the IME preedit.
    pub preedit_end: u32,
    /// Draw the selection but no caret (a line of a multi-line selection
    /// that the caret is not on).
    pub hide_caret: bool,
    /// The selection continues past the end of this line.
    pub select_eol: bool,
}
impl TextCaret {
    fn hash(&self) -> u64 {
        mix_u64(
            mix_u64(
                ((self.cursor as u64) << 32) | self.anchor as u64,
                ((self.preedit_start as u64) << 32) | self.preedit_end as u64,
            ),
            (self.hide_caret as u64) | ((self.select_eol as u64) << 1),
        )
    }
}

/// Sparse table of active text carets, keyed by [`NodeId`].
/// Only focused text fields carry entries, keeping [`Node`] compact.
pub type CaretTable = FastMap<NodeId, TextCaret>;

/// Sparse table of container scroll offsets in logical pixels, keyed by [`NodeId`].
pub type ScrollOffsetTable = FastMap<NodeId, Point>;

/// Sentinel arena index meaning "no node" (`u32::MAX`).
pub const NO_NODE: u32 = u32::MAX;

const FLAG_DISABLED: u8 = 1 << 0;
const FLAG_KEYBOARD_BUTTON: u8 = 1 << 1;
const FLAG_HAS_GROW_CHILD: u8 = 1 << 2;
const FLAG_ORDERED_LABELS: u8 = 1 << 3;
const FLAG_INLINE_LINK: u8 = 1 << 4;

#[inline(always)]
fn opt_idx(raw: u32) -> Option<usize> {
    (raw != NO_NODE).then_some(raw as usize)
}

#[inline(always)]
fn raw_idx(idx: Option<usize>) -> u32 {
    idx.map_or(NO_NODE, |i| i as u32)
}

/// One node of the retained tree. Children form a singly linked list through
/// compact `u32` arena indices, and styles are interned into a [`StyleTable`].
#[derive(Debug, Clone)]
pub struct Node {
    /// Stable identity, used to match nodes across frames.
    pub id: NodeId,
    /// Slider position 0..1; otherwise unused.
    pub value: f64,
    /// Structural hash of this subtree, filled by `hash_subtree` each frame.
    pub hash: u64,
    /// Hash of this node's own fields only (no children). This is what frame
    /// diffing compares: a changed leaf damages itself, not every ancestor.
    pub own_hash: u64,
    /// `CustomWidget::damage_key` snapshot (0 for built-in widgets), mixed
    /// into `own_hash`.
    pub custom_hash: u64,
    /// Motion key for frame-to-frame rect interpolation (0 = static).
    /// See `Ui::motion`.
    pub motion_key: u64,
    /// Label, field text or image path, interned.
    pub text: InternId,
    /// Interned layout and paint style (resolve via [`StyleTable`]).
    pub style: StyleId,
    first_child_raw: u32,
    last_child_raw: u32,
    next_sibling_raw: u32,
    /// Number of direct children.
    pub child_count: u32,
    /// Number of nodes in this subtree (including self), filled by `hash_subtree`.
    pub subtree_size: u32,
    /// Container or widget kind.
    pub kind: Kind,
    /// Checkbox state.
    pub checked: bool,
    flags: u8,
}

const _: () = assert!(core::mem::size_of::<Node>() <= 88);

/// Compact retained snapshot of a [`Node`] used for previous-frame diffing,
/// layout reuse, and hit testing when no full `Node` slice is needed.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct PrevNode {
    pub id: NodeId,
    pub hash: u64,
    pub own_hash: u64,
    pub subtree_size: u32,
    first_child_raw: u32,
    next_sibling_raw: u32,
    /// Packed: bits 0..23 = StyleId.0, bits 23..27 = Kind as u8, bits 27..32 = flags
    meta: u32,
}

const _: () = assert!(core::mem::size_of::<PrevNode>() == 40);

impl PrevNode {
    #[inline(always)]
    pub fn from_node(n: &Node) -> Self {
        debug_assert!(n.style.0 < (1 << 23));
        debug_assert!((n.kind as u32) < 16);
        debug_assert!((n.flags as u32) < 32);
        Self {
            id: n.id,
            hash: n.hash,
            own_hash: n.own_hash,
            subtree_size: n.subtree_size,
            first_child_raw: n.first_child_raw,
            next_sibling_raw: n.next_sibling_raw,
            meta: (n.style.0 & 0x007f_ffff) | ((n.kind as u32) << 23) | ((n.flags as u32) << 27),
        }
    }

    #[inline(always)]
    pub fn style(&self) -> StyleId {
        StyleId(self.meta & 0x007f_ffff)
    }

    #[inline(always)]
    pub fn kind(&self) -> Kind {
        match (self.meta >> 23) & 0x0f {
            0 => Kind::Container,
            1 => Kind::Label,
            2 => Kind::Button,
            3 => Kind::TextInput,
            4 => Kind::Checkbox,
            5 => Kind::Slider,
            6 => Kind::Progress,
            7 => Kind::Image,
            _ => Kind::Custom,
        }
    }

    #[inline(always)]
    pub fn is_disabled(&self) -> bool {
        ((self.meta >> 27) as u8) & FLAG_DISABLED != 0
    }

    #[inline(always)]
    pub fn is_inline_link(&self) -> bool {
        ((self.meta >> 27) as u8) & FLAG_INLINE_LINK != 0
    }

    #[inline(always)]
    pub fn first_child(&self) -> Option<usize> {
        opt_idx(self.first_child_raw)
    }

    #[inline(always)]
    pub fn next_sibling(&self) -> Option<usize> {
        opt_idx(self.next_sibling_raw)
    }
}

/// Read-only view over either a full [`Node`] or a compact [`PrevNode`].
#[doc(hidden)]
pub trait PrevNodeView {
    fn prev_id(&self) -> NodeId;
    fn prev_hash(&self) -> u64;
    fn prev_own_hash(&self) -> u64;
    fn prev_subtree_size(&self) -> u32;
    fn prev_first_child(&self) -> Option<usize>;
    fn prev_next_sibling(&self) -> Option<usize>;
    fn prev_child_count(&self) -> Option<u32>;
}

impl PrevNodeView for Node {
    #[inline(always)]
    fn prev_id(&self) -> NodeId {
        self.id
    }
    #[inline(always)]
    fn prev_hash(&self) -> u64 {
        self.hash
    }
    #[inline(always)]
    fn prev_own_hash(&self) -> u64 {
        self.own_hash
    }
    #[inline(always)]
    fn prev_subtree_size(&self) -> u32 {
        self.subtree_size
    }
    #[inline(always)]
    fn prev_first_child(&self) -> Option<usize> {
        self.first_child()
    }
    #[inline(always)]
    fn prev_next_sibling(&self) -> Option<usize> {
        self.next_sibling()
    }
    #[inline(always)]
    fn prev_child_count(&self) -> Option<u32> {
        Some(self.child_count)
    }
}

impl PrevNodeView for PrevNode {
    #[inline(always)]
    fn prev_id(&self) -> NodeId {
        self.id
    }
    #[inline(always)]
    fn prev_hash(&self) -> u64 {
        self.hash
    }
    #[inline(always)]
    fn prev_own_hash(&self) -> u64 {
        self.own_hash
    }
    #[inline(always)]
    fn prev_subtree_size(&self) -> u32 {
        self.subtree_size
    }
    #[inline(always)]
    fn prev_first_child(&self) -> Option<usize> {
        self.first_child()
    }
    #[inline(always)]
    fn prev_next_sibling(&self) -> Option<usize> {
        self.next_sibling()
    }
    #[inline(always)]
    fn prev_child_count(&self) -> Option<u32> {
        None
    }
}

impl Node {
    #[doc(hidden)]
    pub fn mark_ordered_labels(&mut self) {
        self.flags |= FLAG_ORDERED_LABELS;
    }

    #[doc(hidden)]
    pub fn mark_inline_link(&mut self) {
        self.flags |= FLAG_INLINE_LINK;
    }

    #[doc(hidden)]
    pub fn is_inline_link(&self) -> bool {
        self.flags & FLAG_INLINE_LINK != 0
    }

    #[doc(hidden)]
    pub fn refresh_leaf_hash(&mut self, styles: &StyleTable, interner: &Interner) -> u64 {
        self.own_hash = node_own_hash_content(self, styles, interner, None);
        self.hash = self.own_hash;
        self.hash
    }

    /// A childless node with default style and no content.
    #[inline]
    pub fn new(id: NodeId, kind: Kind) -> Self {
        Self {
            id,
            value: 0.0,
            hash: 0,
            own_hash: 0,
            custom_hash: 0,
            motion_key: 0,
            text: InternId(0),
            style: StyleId::DEFAULT,
            first_child_raw: NO_NODE,
            last_child_raw: NO_NODE,
            next_sibling_raw: NO_NODE,
            child_count: 0,
            subtree_size: 1,
            kind,
            checked: false,
            flags: 0,
        }
    }

    /// Arena index of the first child.
    #[inline(always)]
    pub fn first_child(&self) -> Option<usize> {
        opt_idx(self.first_child_raw)
    }
    /// Arena index of the last child.
    #[inline(always)]
    pub fn last_child(&self) -> Option<usize> {
        opt_idx(self.last_child_raw)
    }
    /// Arena index of the next sibling.
    #[inline(always)]
    pub fn next_sibling(&self) -> Option<usize> {
        opt_idx(self.next_sibling_raw)
    }
    /// Sets the arena index of the first child.
    #[inline(always)]
    pub fn set_first_child(&mut self, idx: Option<usize>) {
        self.first_child_raw = raw_idx(idx);
    }
    /// Sets the arena index of the last child.
    #[inline(always)]
    pub fn set_last_child(&mut self, idx: Option<usize>) {
        self.last_child_raw = raw_idx(idx);
    }
    /// Sets the arena index of the next sibling.
    #[inline(always)]
    pub fn set_next_sibling(&mut self, idx: Option<usize>) {
        self.next_sibling_raw = raw_idx(idx);
    }
    #[doc(hidden)]
    #[inline(always)]
    pub fn is_disabled(&self) -> bool {
        (self.flags & FLAG_DISABLED) != 0
    }
    #[doc(hidden)]
    #[inline(always)]
    pub fn set_disabled(&mut self, v: bool) {
        if v {
            self.flags |= FLAG_DISABLED;
        } else {
            self.flags &= !FLAG_DISABLED;
        }
    }
    #[doc(hidden)]
    #[inline(always)]
    pub fn is_keyboard_button(&self) -> bool {
        (self.flags & FLAG_KEYBOARD_BUTTON) != 0
    }
    #[doc(hidden)]
    #[inline(always)]
    pub fn set_keyboard_button(&mut self, v: bool) {
        if v {
            self.flags |= FLAG_KEYBOARD_BUTTON;
        } else {
            self.flags &= !FLAG_KEYBOARD_BUTTON;
        }
    }
    #[doc(hidden)]
    #[inline(always)]
    pub fn has_grow_child(&self) -> bool {
        (self.flags & FLAG_HAS_GROW_CHILD) != 0
    }
    #[doc(hidden)]
    #[inline(always)]
    pub fn set_has_grow_child(&mut self, v: bool) {
        if v {
            self.flags |= FLAG_HAS_GROW_CHILD;
        } else {
            self.flags &= !FLAG_HAS_GROW_CHILD;
        }
    }
}

/// One node of the live accessibility tree (`App::accessibility_tree`).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessNode {
    /// Node identity.
    pub id: NodeId,
    /// Parent in the accessibility tree; `None` for the root.
    pub parent: Option<NodeId>,
    /// Accessibility role.
    pub role: AccessRole,
    /// Accessible name.
    pub label: String,
    /// Bounds in window coordinates.
    pub rect: Rect,
    /// Whether this node has keyboard focus.
    pub focused: bool,
    /// Whether the control ignores input.
    pub disabled: bool,
    /// Whether the control can take keyboard focus.
    pub focusable: bool,
    /// Whether a checkbox, radio button or switch is on; `None` for anything else.
    pub checked: Option<bool>,
    /// Whether the checkbox represents a mixture of checked and unchecked items.
    pub checked_mixed: bool,
    /// Current numeric value. Built-in sliders and progress bars use 0 to 1.
    pub value: Option<f64>,
    /// Numeric minimum, maximum, and increment. Absent for non-numeric controls.
    pub value_range: Option<(f64, f64, f64)>,
    /// Whether a collapsible section, combo box, menu or tree item is open.
    pub expanded: Option<bool>,
    /// Whether a tab, radio button or selectable row is currently selected.
    pub selected: Option<bool>,
    /// Whether a form field currently fails validation.
    pub invalid: bool,
    /// Whether a form field requires a value.
    pub required: bool,
    /// Live-region politeness for screen-reader announcements.
    pub live: AccessLive,
}

/// Return every accessibility node whose bounds contain `point`, from smallest
/// area to largest. Equal-area nodes use reverse input order, so a child listed
/// after its parent takes precedence when their bounds are identical.
pub fn inspect_access_at(nodes: &[AccessNode], point: Point) -> Vec<&AccessNode> {
    let mut hits: Vec<&AccessNode> = nodes
        .iter()
        .rev()
        .filter(|n| n.rect.contains(point))
        .collect();
    hits.sort_by(|a, b| (a.rect.w * a.rect.h).total_cmp(&(b.rect.w * b.rect.h)));
    hits
}

/// Incremental delta between two accessibility tree snapshots.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccessDiff {
    /// Nodes present in `next` that were not in `prev`.
    pub added: Vec<AccessNode>,
    /// Ids present in `prev` that are no longer in `next`.
    pub removed: Vec<NodeId>,
    /// Nodes present in both snapshots whose role, label, rect, parent, or
    /// state flags changed.
    pub updated: Vec<AccessNode>,
}

impl AccessDiff {
    /// True when the accessibility tree is unchanged between snapshots.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.updated.is_empty()
    }
}

/// Compute an O(n) incremental diff from `prev` to `next`.
pub fn diff_access_trees(prev: &[AccessNode], next: &[AccessNode]) -> AccessDiff {
    let mut old_by_id: FastMap<NodeId, &AccessNode> = FastMap::default();
    for n in prev {
        old_by_id.insert(n.id, n);
    }
    let mut added = Vec::new();
    let mut updated = Vec::new();
    for n in next {
        match old_by_id.remove(&n.id) {
            None => added.push(n.clone()),
            Some(old) => {
                if old != n {
                    updated.push(n.clone());
                }
            }
        }
    }
    let removed = prev
        .iter()
        .filter(|n| old_by_id.contains_key(&n.id))
        .map(|n| n.id)
        .collect();
    AccessDiff {
        added,
        removed,
        updated,
    }
}

/// Appends `child` to `parent`'s intrusive child list in `arena`.
#[inline(always)]
pub fn link_child(arena: &mut Arena<Node>, styles: &StyleTable, parent: usize, child: usize) {
    let grow = (styles.flags_of(arena.get(child).style) & style_flags::HAS_GROW) != 0;
    let prev = arena.get(parent).last_child();
    if let Some(last) = prev {
        arena.get_mut(last).set_next_sibling(Some(child));
    } else {
        arena.get_mut(parent).set_first_child(Some(child));
    }
    let p = arena.get_mut(parent);
    p.set_last_child(Some(child));
    p.child_count += 1;
    if grow {
        p.set_has_grow_child(true);
    }
}

#[derive(Clone, Copy)]
struct NodeSlice<'a>(&'a [Node]);

impl<'a> NodeSlice<'a> {
    #[inline(always)]
    fn get(self, idx: usize) -> &'a Node {
        &self.0[idx]
    }
}

fn child_iter(arena: &Arena<Node>, idx: usize) -> impl Iterator<Item = usize> + '_ {
    core::iter::successors(arena.get(idx).first_child(), |&c| {
        arena.get(c).next_sibling()
    })
}

fn child_iter_slice(nodes: NodeSlice<'_>, idx: usize) -> impl Iterator<Item = usize> + '_ {
    core::iter::successors(nodes.get(idx).first_child(), move |&c| {
        nodes.get(c).next_sibling()
    })
}

fn children_slice(nodes: NodeSlice<'_>, idx: usize) -> Vec<usize> {
    child_iter_slice(nodes, idx).collect()
}

#[derive(Clone, Copy)]
struct Axis(bool);
impl Axis {
    fn main(self, s: Size) -> f32 {
        if self.0 {
            s.w
        } else {
            s.h
        }
    }
    fn cross(self, s: Size) -> f32 {
        if self.0 {
            s.h
        } else {
            s.w
        }
    }
    fn size(self, main: f32, cross: f32) -> Size {
        if self.0 {
            Size::new(main, cross)
        } else {
            Size::new(cross, main)
        }
    }
    fn margin(self, m: crate::geom::Edges) -> (f32, f32, f32, f32) {
        if self.0 {
            (m.left, m.top, m.horizontal(), m.vertical())
        } else {
            (m.top, m.left, m.vertical(), m.horizontal())
        }
    }
    fn rect(self, ct: Rect, mp: f32, cp: f32, s: Size) -> Rect {
        if self.0 {
            Rect::new(ct.x + mp, ct.y + cp, s.w, s.h)
        } else {
            Rect::new(ct.x + cp, ct.y + mp, s.w, s.h)
        }
    }
}

/// Snapshot a subtree as a standalone template (links remapped to template
/// indices, root's `next_sibling` cleared) for `Ui::memo` cloning.
pub fn capture_subtree(arena: &Arena<Node>, root: usize) -> Vec<Node> {
    let mut template = Arena::default();
    capture_subtree_into(arena, root, &mut template);
    template.into_vec()
}

/// Reuse a memo region's arena even when its children precede the wrapper.
#[doc(hidden)]
pub fn capture_subtree_into(arena: &Arena<Node>, root: usize, template: &mut Arena<Node>) {
    fn visit(source: &Arena<Node>, idx: usize, out: &mut Arena<Node>) -> usize {
        let mut node = source.get(idx).clone();
        node.set_next_sibling(None);
        let parent = out.alloc(node);
        let mut last = None;
        for child in child_iter(source, idx) {
            let new = visit(source, child, out);
            if let Some(previous) = last {
                out.get_mut(previous).set_next_sibling(Some(new));
            } else {
                out.get_mut(parent).set_first_child(Some(new));
            }
            last = Some(new);
        }
        out.get_mut(parent).set_last_child(last);
        parent
    }
    template.reset();
    visit(arena, root, template);
}

/// Append a standalone remapped copy of the subtree at `root` into `out`,
/// returning the number of nodes appended.
#[doc(hidden)]
pub fn capture_subtree_into_vec(arena: &Arena<Node>, root: usize, out: &mut Vec<Node>) -> usize {
    fn visit(source: &Arena<Node>, idx: usize, base: usize, out: &mut Vec<Node>) -> usize {
        let mut node = source.get(idx).clone();
        node.set_next_sibling(None);
        let parent = out.len() - base;
        out.push(node);
        let mut last: Option<usize> = None;
        for child in child_iter(source, idx) {
            let new = visit(source, child, base, out);
            if let Some(previous) = last {
                out[base + previous].set_next_sibling(Some(new));
            } else {
                out[base + parent].set_first_child(Some(new));
            }
            last = Some(new);
        }
        out[base + parent].set_last_child(last);
        parent
    }
    let base = out.len();
    visit(arena, root, base, out);
    out.len() - base
}

/// Children of `idx` in order, without mutating the arena.
pub fn children(arena: &Arena<Node>, idx: usize) -> Vec<usize> {
    child_iter(arena, idx).collect()
}

#[inline(always)]
fn node_own_hash(n: &Node, styles: &StyleTable, carets: Option<&CaretTable>) -> u64 {
    let flags = (n.kind as u64)
        | ((n.text.0 as u64) << 8)
        | ((n.checked as u64) << 40)
        | ((n.is_disabled() as u64) << 41)
        | ((n.child_count as u64) << 42);
    let mut h = mix_u64(mix_u64(0x2545_f491_4f6c_dd1d, n.id), flags);
    if n.value != 0.0 {
        h = mix_u64(h, n.value.to_bits());
    }
    if n.custom_hash != 0 {
        h = mix_u64(h, n.custom_hash);
    }
    if let Some(c) = carets.and_then(|m| (!m.is_empty()).then(|| m.get(&n.id)).flatten()) {
        h = mix_u64(h, c.hash() | 1);
    }
    mix_u64(h, styles.hash_of(n.style))
}

#[inline(always)]
fn node_own_hash_content(
    n: &Node,
    styles: &StyleTable,
    interner: &Interner,
    carets: Option<&CaretTable>,
) -> u64 {
    let flags = (n.kind as u64)
        | ((n.checked as u64) << 40)
        | ((n.is_disabled() as u64) << 41)
        | ((n.child_count as u64) << 42);
    let mut h = mix_u64(mix_u64(0x2545_f491_4f6c_dd1d, n.id), flags);
    h = mix_u64(h, interner.hash_of(n.text));
    if n.value != 0.0 {
        h = mix_u64(h, n.value.to_bits());
    }
    if n.custom_hash != 0 {
        h = mix_u64(h, n.custom_hash);
    }
    if let Some(c) = carets.and_then(|m| (!m.is_empty()).then(|| m.get(&n.id)).flatten()) {
        h = mix_u64(h, c.hash() | 1);
    }
    mix_u64(h, styles.hash_of(n.style))
}

/// Fills `hash`, `own_hash` and `subtree_size` for the subtree at `idx` and returns its structural hash.
pub fn hash_subtree(arena: &mut Arena<Node>, styles: &StyleTable, idx: usize) -> u64 {
    fn rec(nodes: &mut [Node], styles: &StyleTable, idx: usize) -> (u64, u32) {
        let (own, first) = {
            let n = &mut nodes[idx];
            let own = node_own_hash(n, styles, None);
            if n.first_child().is_none() {
                (n.hash, n.own_hash, n.subtree_size) = (own, own, 1);
                return (own, 1);
            }
            (own, n.first_child())
        };
        let (mut h, mut size, mut cur) = (own, 1u32, first);
        while let Some(c) = cur {
            let next = nodes[c].next_sibling();
            if nodes[c].first_child().is_none() {
                let cn = &mut nodes[c];
                let ch = node_own_hash(cn, styles, None);
                (cn.hash, cn.own_hash, cn.subtree_size) = (ch, ch, 1);
                size += 1;
                h = mix_u64(h, ch);
            } else {
                let (ch, cs) = rec(nodes, styles, c);
                size += cs;
                h = mix_u64(h, ch);
            }
            cur = next;
        }
        let n = &mut nodes[idx];
        (n.hash, n.own_hash, n.subtree_size) = (h, own, size);
        (h, size)
    }
    rec(arena.as_mut_slice(), styles, idx).0
}

/// Like [`hash_subtree`], also recording for each arena slot whether its
/// subtree occupies the exact contiguous range `idx..idx + subtree_size`
/// in DFS pre-order. Uses content hashes for text so `own_hash`/`hash` remain
/// invariant across [`Interner`] and [`StyleTable`] compaction.
#[doc(hidden)]
pub fn hash_subtree_tracked(
    arena: &mut Arena<Node>,
    styles: &StyleTable,
    interner: &Interner,
    carets: &CaretTable,
    idx: usize,
    contiguous: &mut Vec<u8>,
) -> u64 {
    fn rec(
        nodes: &mut [Node],
        styles: &StyleTable,
        interner: &Interner,
        carets: Option<&CaretTable>,
        contiguous: &mut [u8],
        idx: usize,
    ) -> (u64, u32, bool) {
        let (own, first) = {
            let n = &mut nodes[idx];
            if n.first_child().is_none() {
                if n.hash != 0 {
                    // Pre-hashed lazy region placeholder: keep its exact subtree hash and logical size.
                    contiguous[idx] = u8::from(n.subtree_size == 1);
                    return (n.hash, n.subtree_size, n.subtree_size == 1);
                }
                let own = node_own_hash_content(n, styles, interner, carets);
                (n.hash, n.own_hash, n.subtree_size) = (own, own, 1);
                contiguous[idx] = 1;
                return (own, 1, true);
            }
            (
                node_own_hash_content(n, styles, interner, carets),
                n.first_child(),
            )
        };
        let (mut h, mut size, mut cur, mut contig) = (own, 1u32, first, true);
        while let Some(c) = cur {
            let next = nodes[c].next_sibling();
            let expected = idx + size as usize;
            if nodes[c].first_child().is_none() {
                let cn = &mut nodes[c];
                if cn.hash != 0 && cn.subtree_size > 1 {
                    // The placeholder occupies one slot. Its logical descendants
                    // are in a separate arena, so layout must not copy adjacent rows.
                    contiguous[c] = 0;
                    contig = false;
                    size += cn.subtree_size;
                    h = mix_u64(h, cn.hash);
                } else {
                    let ch = if cn.own_hash != 0 {
                        cn.own_hash
                    } else {
                        node_own_hash_content(cn, styles, interner, carets)
                    };
                    (cn.hash, cn.own_hash, cn.subtree_size) = (ch, ch, 1);
                    contiguous[c] = 1;
                    if c != expected {
                        contig = false;
                    }
                    size += 1;
                    h = mix_u64(h, ch);
                }
            } else {
                let (ch, cs, cc) = rec(nodes, styles, interner, carets, contiguous, c);
                if c != expected || !cc {
                    contig = false;
                }
                size += cs;
                h = mix_u64(h, ch);
            }
            cur = next;
        }
        let n = &mut nodes[idx];
        (n.hash, n.own_hash, n.subtree_size) = (h, own, size);
        contiguous[idx] = u8::from(contig);
        (h, size, contig)
    }
    let carets_opt = (!carets.is_empty()).then_some(carets);
    contiguous.clear();
    contiguous.resize(arena.alive(), 0);
    rec(
        arena.as_mut_slice(),
        styles,
        interner,
        carets_opt,
        contiguous.as_mut_slice(),
        idx,
    )
    .0
}

/// Soft cap on `LayoutCache` slots so long-running apps with changing labels or
/// animations never grow layout cache memory without bound.
const MAX_LAYOUT_CACHE_ENTRIES: usize = 16_384;

#[derive(Clone, Copy)]
struct LayoutEntry {
    key: u64,
    size: Size,
}

impl LayoutEntry {
    const EMPTY: Self = Self {
        key: 0,
        size: Size {
            w: f32::NAN,
            h: 0.0,
        },
    };

    #[inline(always)]
    fn is_valid(self) -> bool {
        !self.size.w.is_nan()
    }
}

const _: () = assert!(core::mem::size_of::<LayoutEntry>() == 16);

#[inline(always)]
fn layout_key(hash: u64, kw: u32, kh: u32) -> u64 {
    mix_u64(hash, ((kw as u64) << 32) | kh as u64)
}

/// Measured sizes keyed by subtree hash and available size, stored in a compact
/// 2-way set-associative flat table so unchanged subtrees skip measuring.
pub struct LayoutCache {
    entries: Vec<LayoutEntry>,
    count: usize,
    target_slots: usize,
    evict_toggle: usize,
    /// Lookups answered from the cache.
    pub hits: u64,
    /// Lookups that had to measure.
    pub misses: u64,
}
impl Default for LayoutCache {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            count: 0,
            target_slots: 128,
            evict_toggle: 0,
            hits: 0,
            misses: 0,
        }
    }
}
impl LayoutCache {
    /// Adapt cache capacity to the live container count.
    #[doc(hidden)]
    pub fn set_working_set_hint(&mut self, live_containers: usize) {
        let target = live_containers
            .next_power_of_two()
            .clamp(64, MAX_LAYOUT_CACHE_ENTRIES);
        self.target_slots = target;
        if !self.entries.is_empty() && self.entries.len() != target {
            let old = core::mem::replace(&mut self.entries, vec![LayoutEntry::EMPTY; target]);
            self.count = 0;
            let mask = target - 2;
            for entry in old {
                if !entry.is_valid() {
                    continue;
                }
                let bucket = (entry.key as usize) & mask;
                if self.entries[bucket].is_valid() {
                    if self.entries[bucket | 1].is_valid() {
                        continue;
                    }
                    self.entries[bucket | 1] = entry;
                } else {
                    self.entries[bucket] = entry;
                }
                self.count += 1;
            }
        }
    }
    #[inline]
    fn get(&self, (hash, kw, kh): (u64, u32, u32)) -> Option<Size> {
        if self.entries.is_empty() {
            return None;
        }
        let k = layout_key(hash, kw, kh);
        let bucket = (k as usize) & (self.entries.len() - 2);
        let e0 = self.entries[bucket];
        if e0.is_valid() && e0.key == k {
            return Some(e0.size);
        }
        let e1 = self.entries[bucket | 1];
        if e1.is_valid() && e1.key == k {
            return Some(e1.size);
        }
        None
    }
    #[inline]
    fn insert(&mut self, (hash, kw, kh): (u64, u32, u32), size: Size) {
        if size.w.is_nan() {
            return;
        }
        if self.entries.is_empty() {
            self.entries = vec![LayoutEntry::EMPTY; self.target_slots];
        }
        let k = layout_key(hash, kw, kh);
        let bucket = (k as usize) & (self.entries.len() - 2);
        if self.entries[bucket].is_valid() && self.entries[bucket].key == k {
            self.entries[bucket].size = size;
            return;
        }
        if self.entries[bucket | 1].is_valid() && self.entries[bucket | 1].key == k {
            self.entries[bucket | 1].size = size;
            return;
        }
        if !self.entries[bucket].is_valid() {
            self.entries[bucket] = LayoutEntry { key: k, size };
            self.count += 1;
            return;
        }
        if !self.entries[bucket | 1].is_valid() {
            self.entries[bucket | 1] = LayoutEntry { key: k, size };
            self.count += 1;
            return;
        }
        let slot = bucket | (self.evict_toggle & 1);
        self.evict_toggle = self.evict_toggle.wrapping_add(1);
        self.entries[slot] = LayoutEntry { key: k, size };
    }
    /// Forgets every measurement.
    pub fn clear(&mut self) {
        self.entries = Vec::new();
        self.count = 0;
    }
    /// Number of cached measurements.
    pub fn len(&self) -> usize {
        self.count
    }
    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

struct LayoutCtx<'a> {
    arena: NodeSlice<'a>,
    styles: &'a StyleTable,
    interner: &'a Interner,
    text: &'a mut TextCache,
    cache: &'a mut LayoutCache,
    customs: Option<&'a WidgetRegistry>,
    scroll_offsets: Option<&'a ScrollOffsetTable>,
}

impl LayoutCtx<'_> {
    #[inline]
    fn leaf(&mut self, n: &Node, avail: Size) -> Size {
        let st = self.styles.get(n.style);
        let pad = st.padding;
        let sz = Size::new;
        let s = match n.kind {
            Kind::Label => {
                let aw = avail.w - pad.horizontal();
                let lh = st.text.line_height();
                let ts = if st.text.ellipsis && st.text.max_lines <= 1 {
                    // One line, never wider than the space it has.
                    let full = self.text.measure_styled_size(self.interner, n.text, st);
                    let w = if aw > 0.0 { full.w.min(aw) } else { full.w };
                    sz(w, st.font_size * lh)
                } else if st.text.no_wrap {
                    let full = self.text.measure_styled_size(self.interner, n.text, st);
                    sz(full.w, st.font_size * lh)
                } else {
                    let full = self.text.measure_styled_size(self.interner, n.text, st);
                    let raw = if aw > 0.0 && full.w > aw + WRAP_SLACK {
                        self.text
                            .measure_styled_wrapped(self.interner, n.text, st, aw)
                    } else {
                        full
                    };
                    let denom = st.font_size * 1.25;
                    let lines_est = if denom > 0.0 {
                        (raw.h / denom).max(1.0)
                    } else {
                        1.0
                    };
                    let capped = if st.text.max_lines > 0 {
                        lines_est.min(st.text.max_lines as f32)
                    } else {
                        lines_est
                    };
                    sz(raw.w, capped * st.font_size * lh)
                };
                // Room for the underline, which sits below the line box.
                let under = if st.text.underline {
                    2.0 * decoration_width(st.font_size)
                } else {
                    0.0
                };
                sz(ts.w + pad.horizontal(), ts.h + under + pad.vertical())
            }
            Kind::Button | Kind::TextInput => {
                let ts = self.text.measure_styled_size(self.interner, n.text, st);
                let min_w = if n.kind == Kind::Button { 64.0 } else { 140.0 };
                sz(
                    (ts.w + pad.horizontal()).max(min_w),
                    (ts.h + pad.vertical()).max(30.0),
                )
            }
            Kind::Checkbox => {
                let ts = self.text.measure_styled_size(self.interner, n.text, st);
                sz(
                    24.0 + ts.w + pad.horizontal(),
                    18.0f32.max(ts.h) + pad.vertical(),
                )
            }
            Kind::Slider => sz(st.width.unwrap_or(160.0), 24.0),
            Kind::Progress => sz(st.width.unwrap_or(200.0), st.height.unwrap_or(12.0)),
            Kind::Image => sz(st.width.unwrap_or(48.0), st.height.unwrap_or(48.0)),
            Kind::Custom => self
                .customs
                .and_then(|r| r.get(&n.id))
                .map_or(sz(48.0, 48.0), |w| w.measure(avail)),
            Kind::Container => Size::ZERO,
        };
        st.clamp_size(sz(st.width.unwrap_or(s.w), st.height.unwrap_or(s.h)))
    }

    fn measure(&mut self, idx: usize, avail: Size) -> Size {
        let node = self.arena.get(idx);
        let nst = self.styles.get(node.style);
        if !matches!(node.kind, Kind::Container | Kind::Custom) {
            if let (Some(w), Some(h)) = (nst.width, nst.height) {
                return nst.clamp_size(Size::new(w, h));
            }
        }
        let key = match node.kind {
            Kind::Container | Kind::Custom => (node.hash, avail.w.to_bits(), avail.h.to_bits()),
            Kind::Label => (node.hash, avail.w.to_bits(), 0),
            _ => (node.hash, 0, 0),
        };
        if let Some(s) = self.cache.get(key) {
            self.cache.hits += 1;
            return s;
        }
        self.cache.misses += 1;
        let size = if node.kind != Kind::Container {
            self.leaf(node, avail)
        } else if let Some(cols) = nst.grid_cols.filter(|&c| c > 0) {
            let (pad, rows) = (nst.padding, (node.child_count as usize).div_ceil(cols));
            let gap = nst.gap;
            let outer_w = nst.width.unwrap_or(avail.w);
            let inner_w = (outer_w - pad.horizontal()).max(0.0);
            let col_w = ((inner_w - cols.saturating_sub(1) as f32 * gap) / cols as f32).max(0.0);
            let inner_h = (nst.height.unwrap_or(avail.h) - pad.vertical()).max(0.0);
            let (mut cw, mut rh) = (0.0f32, vec![0.0f32; rows]);
            for (i, c) in child_iter_slice(self.arena, idx).enumerate() {
                let m = self.styles.get(self.arena.get(c).style).margin;
                let ca = Size::new(
                    (col_w - m.horizontal()).max(0.0),
                    (inner_h - m.vertical()).max(0.0),
                );
                let cs = self.measure(c, ca);
                cw = cw.max(cs.w + m.horizontal());
                rh[i / cols] = rh[i / cols].max(cs.h + m.vertical());
            }
            let w = cols as f32 * cw + cols.saturating_sub(1) as f32 * gap + pad.horizontal();
            let h = rh.iter().sum::<f32>() + rows.saturating_sub(1) as f32 * gap + pad.vertical();
            nst.clamp_size(Size::new(nst.width.unwrap_or(w), nst.height.unwrap_or(h)))
        } else {
            let (pad, n) = (nst.padding, node.child_count as usize);
            let gap = n.saturating_sub(1) as f32 * nst.gap;
            let ax = Axis(nst.direction == Direction::Row);
            let inner_w = (nst.width.unwrap_or(avail.w) - pad.horizontal()).max(0.0);
            let inner_h = (nst.height.unwrap_or(avail.h) - pad.vertical()).max(0.0);
            let (mut main, mut cross) = (0.0f32, 0.0f32);
            for c in child_iter_slice(self.arena, idx) {
                let ch = self.arena.get(c);
                let cst = self.styles.get(ch.style);
                let known = (!ax.0 && nst.width.is_some())
                    .then(|| fixed_text_input_height(ch, cst))
                    .flatten();
                let m = cst.margin;
                let ca = Size::new(
                    (inner_w - m.horizontal()).max(0.0),
                    (inner_h - m.vertical()).max(0.0),
                );
                let cs = known.unwrap_or_else(|| self.measure(c, ca));
                let (_, _, mm, mc) = ax.margin(m);
                main += ax.main(cs) + mm;
                cross = cross.max(ax.cross(cs) + mc);
            }
            let inner = ax.size(main + gap, cross);
            nst.clamp_size(Size::new(
                nst.width.unwrap_or(inner.w + pad.horizontal()),
                nst.height.unwrap_or(inner.h + pad.vertical()),
            ))
        };
        self.cache.insert(key, size);
        size
    }

    fn arrange(
        &mut self,
        idx: usize,
        rect: Rect,
        rects: &mut FastMap<NodeId, Rect>,
        order: &mut Vec<NodeId>,
        sc: &mut Vec<Size>,
    ) {
        let node = self.arena.get(idx);
        let nst = self.styles.get(node.style);
        rects.insert(node.id, rect);
        order.push(node.id);
        if node.kind != Kind::Container || node.child_count == 0 {
            return;
        }
        let pad = nst.padding;
        let scroll = self.scroll_offsets.and_then(|m| m.get(&node.id).copied());
        let scroll = scroll.unwrap_or(Point::ZERO);
        let ct = Rect::new(
            rect.x + pad.left - scroll.x,
            rect.y + pad.top - scroll.y,
            (rect.w - pad.horizontal()).max(0.0),
            (rect.h - pad.vertical()).max(0.0),
        );
        let (n_kids, base) = (node.child_count as usize, sc.len());
        sc.reserve(n_kids);

        if let Some(cols) = nst.grid_cols.filter(|&c| c > 0) {
            let gap = nst.gap;
            let cw = ((ct.w - (cols - 1) as f32 * gap) / cols as f32).max(0.0);
            let kids = children_slice(self.arena, idx);
            for &c in &kids {
                let m = self.styles.get(self.arena.get(c).style).margin;
                sc.push(self.measure(c, Size::new((cw - m.horizontal()).max(0.0), ct.h)));
            }
            let (mut y, mut row) = (ct.y, 0usize);
            while row * cols < kids.len() {
                let end = ((row + 1) * cols).min(kids.len());
                let rh = (row * cols..end).fold(0.0f32, |m, k| m.max(sc[base + k].h));
                for col in 0..(end - row * cols) {
                    let (k, cc) = (row * cols + col, kids[row * cols + col]);
                    let (cs, m) = (
                        sc[base + k],
                        self.styles.get(self.arena.get(cc).style).margin,
                    );
                    let w = if nst.align == Align::Stretch {
                        (cw - m.horizontal()).max(0.0)
                    } else {
                        cs.w.min(cw)
                    };
                    let cr = Rect::new(ct.x + col as f32 * (cw + gap) + m.left, y + m.top, w, cs.h);
                    self.arrange(cc, cr, rects, order, sc);
                }
                y += rh + gap;
                row += 1;
            }
            sc.truncate(base);
            return;
        }

        let ax = Axis(nst.direction == Direction::Row);
        let avail = Size::new(ct.w, ct.h);
        let (cm, cc) = (ax.main(avail), ax.cross(avail));
        let gap_t = n_kids.saturating_sub(1) as f32 * nst.gap;
        let (mut fixed, mut grow) = (0.0f32, 0.0f32);
        for c in child_iter_slice(self.arena, idx) {
            let ch = self.arena.get(c);
            let cst = self.styles.get(ch.style);
            let known = (!ax.0 && nst.align == Align::Stretch)
                .then(|| fixed_text_input_height(ch, cst))
                .flatten();
            let cs = known.unwrap_or_else(|| self.measure(c, avail));
            sc.push(cs);
            fixed += ax.main(cs) + ax.margin(cst.margin).2;
            grow += cst.grow.max(0.0);
        }
        let leftover = (cm - fixed - gap_t).max(0.0);
        let mut used = fixed + gap_t;
        if grow > 0.0 {
            for (i, c) in child_iter_slice(self.arena, idx).enumerate() {
                let cst = self.styles.get(self.arena.get(c).style);
                let g = cst.grow.max(0.0);
                if g > 0.0 {
                    let ex = leftover * g / grow;
                    if ax.0 {
                        sc[base + i].w += ex;
                    } else {
                        sc[base + i].h += ex;
                    }
                    sc[base + i] = cst.clamp_size(sc[base + i]);
                }
            }
            used = cm;
        }
        let free = (cm - used).max(0.0);
        let (mut cursor, spread) = match nst.justify {
            Justify::Start => (0.0, 0.0),
            Justify::Center => (free / 2.0, 0.0),
            Justify::End => (free, 0.0),
            Justify::SpaceBetween => (
                0.0,
                if n_kids > 1 {
                    free / (n_kids as f32 - 1.0)
                } else {
                    0.0
                },
            ),
        };
        for (i, c) in child_iter_slice(self.arena, idx).enumerate() {
            let ch = self.arena.get(c);
            let cst = self.styles.get(ch.style);
            let (ms, mcs, mm, mc) = ax.margin(cst.margin);
            let cs_raw = sc[base + i];
            let ca = (cc - mc).max(0.0);
            let exp = if ax.0 { cst.height } else { cst.width };
            let cx = if nst.align == Align::Stretch {
                exp.map_or(ca, |v| v.min(ca))
            } else {
                ax.cross(cs_raw).min(ca)
            };
            let cs = cst.clamp_size(ax.size(ax.main(cs_raw), cx));
            let off = match nst.align {
                Align::Start | Align::Stretch => 0.0,
                Align::Center => (ca - ax.cross(cs)) / 2.0,
                Align::End => ca - ax.cross(cs),
            };
            let cr = ax.rect(ct, cursor + ms, mcs + off, cs);
            self.arrange(c, cr, rects, order, sc);
            cursor += ax.main(cs) + mm + nst.gap + spread;
        }
        sc.truncate(base);
    }
}

fn fixed_text_input_height(node: &Node, st: &Style) -> Option<Size> {
    (node.kind == Kind::TextInput)
        .then_some(st.height)
        .flatten()
        .map(|h| st.clamp_size(Size::new(0.0, h)))
}

/// intrinsic (border-box, excl. own margin) size. Cached by structural hash.
pub fn measure(
    arena: &Arena<Node>,
    styles: &StyleTable,
    interner: &Interner,
    text: &mut TextCache,
    cache: &mut LayoutCache,
    idx: usize,
    avail: Size,
) -> Size {
    measure_ex(arena, styles, interner, text, cache, idx, avail, None)
}
/// `measure` over a contiguous slice of nodes (used by pooled memo regions).
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn measure_slice(
    nodes: &[Node],
    styles: &StyleTable,
    interner: &Interner,
    text: &mut TextCache,
    cache: &mut LayoutCache,
    idx: usize,
    avail: Size,
) -> Size {
    LayoutCtx {
        arena: NodeSlice(nodes),
        styles,
        interner,
        text,
        cache,
        customs: None,
        scroll_offsets: None,
    }
    .measure(idx, avail)
}
/// `measure` with a custom-widget registry (for `Kind::Custom` subtrees).
#[allow(clippy::too_many_arguments)]
pub fn measure_ex(
    arena: &Arena<Node>,
    styles: &StyleTable,
    interner: &Interner,
    text: &mut TextCache,
    cache: &mut LayoutCache,
    idx: usize,
    avail: Size,
    customs: Option<&WidgetRegistry>,
) -> Size {
    LayoutCtx {
        arena: NodeSlice(arena.as_slice()),
        styles,
        interner,
        text,
        cache,
        customs,
        scroll_offsets: None,
    }
    .measure(idx, avail)
}
/// Top-down arrangement. `rects`/`order` (DFS paint order) are rebuilt each
/// non-skipped frame; measuring is what the cache saves.
#[allow(clippy::too_many_arguments)]
pub fn arrange(
    arena: &Arena<Node>,
    styles: &StyleTable,
    interner: &Interner,
    text: &mut TextCache,
    cache: &mut LayoutCache,
    idx: usize,
    rect: Rect,
    rects: &mut FastMap<NodeId, Rect>,
    order: &mut Vec<NodeId>,
) {
    arrange_ex(
        arena, styles, interner, text, cache, idx, rect, rects, order, None,
    );
}
/// Cached previous-frame measurement entry indexed by arena slot.
/// Uses `size.w.is_nan()` as the invalid sentinel (24 bytes per slot).
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct MeasuredSlot {
    pub key: u64,
    pub size: Size,
}

impl MeasuredSlot {
    /// Invalid/empty sentinel slot.
    pub const EMPTY: Self = Self {
        key: 0,
        size: Size {
            w: f32::NAN,
            h: 0.0,
        },
    };

    #[inline(always)]
    pub fn make_key(hash: u64, kw: u32, kh: u32) -> u64 {
        mix_u64(hash, ((kw as u64) << 32) | kh as u64)
    }

    #[inline(always)]
    pub fn is_valid(&self) -> bool {
        !self.size.w.is_nan()
    }

    #[inline(always)]
    pub fn matches(&self, hash: u64, kw: u32, kh: u32) -> bool {
        self.is_valid() && self.key == Self::make_key(hash, kw, kh)
    }

    #[inline(always)]
    pub fn new(hash: u64, kw: u32, kh: u32, size: Size) -> Self {
        Self {
            key: Self::make_key(hash, kw, kh),
            size,
        }
    }
}

impl Default for MeasuredSlot {
    #[inline(always)]
    fn default() -> Self {
        Self::EMPTY
    }
}

const _: () = assert!(core::mem::size_of::<MeasuredSlot>() == 16);

struct FlatLayoutCtx<'a, F, P> {
    arena: NodeSlice<'a>,
    styles: &'a StyleTable,
    interner: &'a Interner,
    text: &'a mut TextCache,
    cache: &'a mut LayoutCache,
    customs: Option<&'a WidgetRegistry>,
    scroll_offsets: Option<&'a ScrollOffsetTable>,
    measured: &'a mut [MeasuredSlot],
    prev_nodes: &'a [P],
    prev_rects: &'a [Rect],
    prev_contiguous: &'a [u8],
    cur_contiguous: &'a [u8],
    can_skip_subtrees: bool,
    lazy_measure: F,
}

impl<
        F: FnMut(usize, Size, &Interner, &mut TextCache, &mut LayoutCache) -> Option<Size>,
        P: PrevNodeView,
    > FlatLayoutCtx<'_, F, P>
{
    #[inline]
    fn measured(
        &mut self,
        index: usize,
        previous: Option<usize>,
        hash: u64,
        width: u32,
        height: u32,
    ) -> Option<Size> {
        let key = MeasuredSlot::make_key(hash, width, height);
        if index >= self.measured.len() {
            return None;
        }
        let current = self.measured[index];
        if current.is_valid() && current.key == key {
            self.cache.hits += 1;
            return Some(current.size);
        }
        let pi = previous?;
        let prev = *self.measured.get(pi)?;
        if prev.is_valid() && prev.key == key {
            self.measured[index] = prev;
            self.cache.hits += 1;
            return Some(prev.size);
        }
        None
    }

    #[inline]
    fn store_measured(&mut self, index: usize, hash: u64, kw: u32, kh: u32, size: Size) {
        if index < self.measured.len() {
            self.measured[index] = MeasuredSlot::new(hash, kw, kh, size);
        }
    }

    #[inline]
    fn measure_child(&mut self, index: usize, previous: Option<usize>, avail: Size) -> Size {
        let node = self.arena.get(index);
        if node.kind == Kind::Container
            && node.child_count == 0
            && node.subtree_size > 1
            && self.customs.is_none_or(|registry| registry.is_empty())
        {
            if let Some(size) = self.measured(index, previous, node.hash, avail.w.to_bits(), 0) {
                return size;
            }
        }
        if node.kind != Kind::Label || node.style != StyleId::DEFAULT {
            return self.measure(index, previous, avail);
        }
        let width = avail.w.to_bits();
        if let Some(size) = self.measured(index, previous, node.hash, width, 0) {
            return size;
        }
        self.cache.misses += 1;
        let font_size = self.styles.get(node.style).font_size;
        let size = measure_label(self.text, self.interner, node.text, font_size, avail.w);
        self.store_measured(index, node.hash, width, 0, size);
        size
    }

    #[inline]
    fn measure(&mut self, idx: usize, prev_idx: Option<usize>, avail: Size) -> Size {
        let node = self.arena.get(idx);
        let sflags = self.styles.flags_of(node.style);
        let nst = self.styles.get(node.style);
        match node.kind {
            Kind::Container => {
                if node.child_count == 0 && node.subtree_size <= 1 {
                    let s = Size::new(
                        nst.width.unwrap_or(nst.padding.horizontal()),
                        nst.height.unwrap_or(nst.padding.vertical()),
                    );
                    return if (sflags & style_flags::HAS_CLAMP) != 0 {
                        nst.clamp_size(s)
                    } else {
                        s
                    };
                }
            }
            Kind::Progress => {
                let s = Size::new(nst.width.unwrap_or(200.0), nst.height.unwrap_or(12.0));
                return if (sflags & style_flags::HAS_CLAMP) != 0 {
                    nst.clamp_size(s)
                } else {
                    s
                };
            }
            Kind::Slider => {
                let s = Size::new(nst.width.unwrap_or(160.0), nst.height.unwrap_or(24.0));
                return if (sflags & style_flags::HAS_CLAMP) != 0 {
                    nst.clamp_size(s)
                } else {
                    s
                };
            }
            Kind::Image => {
                let s = Size::new(nst.width.unwrap_or(48.0), nst.height.unwrap_or(48.0));
                return if (sflags & style_flags::HAS_CLAMP) != 0 {
                    nst.clamp_size(s)
                } else {
                    s
                };
            }
            Kind::Custom => {}
            Kind::Label | Kind::Button | Kind::TextInput | Kind::Checkbox => {
                if (sflags & style_flags::HAS_FIXED_SIZE) != 0 {
                    let s = Size::new(nst.width.unwrap(), nst.height.unwrap());
                    return if (sflags & style_flags::HAS_CLAMP) != 0 {
                        nst.clamp_size(s)
                    } else {
                        s
                    };
                }
            }
        }
        let no_customs = self.customs.is_none_or(|c| c.is_empty());
        let (kw, kh) = match node.kind {
            Kind::Container => (
                avail.w.to_bits(),
                if no_customs { 0 } else { avail.h.to_bits() },
            ),
            Kind::Custom => (avail.w.to_bits(), avail.h.to_bits()),
            Kind::Label => (avail.w.to_bits(), 0),
            _ => (0, 0),
        };
        if let Some(size) = self.measured(idx, prev_idx, node.hash, kw, kh) {
            return size;
        }
        // Text-bearing built-in leaves are already O(1) cached in `TextCache`;
        // skipping `LayoutCache::map` avoids 65k-entry HashMap churn on dynamic text.
        if matches!(
            node.kind,
            Kind::Label | Kind::Button | Kind::TextInput | Kind::Checkbox
        ) {
            self.cache.misses += 1;
            let size = LayoutCtx {
                arena: self.arena,
                styles: self.styles,
                interner: self.interner,
                text: self.text,
                cache: self.cache,
                customs: self.customs,
                scroll_offsets: self.scroll_offsets,
            }
            .leaf(node, avail);
            self.store_measured(idx, node.hash, kw, kh, size);
            return size;
        }
        let key = (node.hash, kw, kh);
        if let Some(s) = self.cache.get(key) {
            self.cache.hits += 1;
            self.store_measured(idx, node.hash, kw, kh, s);
            return s;
        }
        if node.kind == Kind::Container && node.child_count == 0 && node.subtree_size > 1 {
            if let Some(size) =
                (self.lazy_measure)(idx, avail, self.interner, self.text, self.cache)
            {
                self.store_measured(idx, node.hash, kw, kh, size);
                return size;
            }
        }
        self.cache.misses += 1;
        let prev_first = prev_idx.and_then(|pi| {
            let pn = self.prev_nodes.get(pi)?;
            (pn.prev_id() == node.id && pn.prev_child_count().is_none_or(|c| c == node.child_count))
                .then_some(pn.prev_first_child())
                .flatten()
        });
        let size = if node.kind != Kind::Container {
            LayoutCtx {
                arena: self.arena,
                styles: self.styles,
                interner: self.interner,
                text: self.text,
                cache: self.cache,
                customs: self.customs,
                scroll_offsets: self.scroll_offsets,
            }
            .leaf(node, avail)
        } else if let Some(cols) = nst.grid_cols.filter(|&c| c > 0) {
            let (pad, rows) = (nst.padding, (node.child_count as usize).div_ceil(cols));
            let gap = nst.gap;
            let outer_w = nst.width.unwrap_or(avail.w);
            let inner_w = (outer_w - pad.horizontal()).max(0.0);
            let col_w = ((inner_w - cols.saturating_sub(1) as f32 * gap) / cols as f32).max(0.0);
            let inner_h = (nst.height.unwrap_or(avail.h) - pad.vertical()).max(0.0);
            let (mut cw, mut rh) = (0.0f32, vec![0.0f32; rows]);
            let mut pc = prev_first;
            for (i, c) in child_iter_slice(self.arena, idx).enumerate() {
                let m = self.styles.get(self.arena.get(c).style).margin;
                let ca = Size::new(
                    (col_w - m.horizontal()).max(0.0),
                    (inner_h - m.vertical()).max(0.0),
                );
                let cs = self.measure(c, pc, ca);
                cw = cw.max(cs.w + m.horizontal());
                rh[i / cols] = rh[i / cols].max(cs.h + m.vertical());
                pc = pc.and_then(|p| self.prev_nodes[p].prev_next_sibling());
            }
            let w = cols as f32 * cw + cols.saturating_sub(1) as f32 * gap + pad.horizontal();
            let h = rh.iter().sum::<f32>() + rows.saturating_sub(1) as f32 * gap + pad.vertical();
            nst.clamp_size(Size::new(nst.width.unwrap_or(w), nst.height.unwrap_or(h)))
        } else {
            let (pad, n) = (nst.padding, node.child_count as usize);
            let gap = n.saturating_sub(1) as f32 * nst.gap;
            let ax = Axis(nst.direction == Direction::Row);
            let inner_w = (nst.width.unwrap_or(avail.w) - pad.horizontal()).max(0.0);
            let inner_h = (nst.height.unwrap_or(avail.h) - pad.vertical()).max(0.0);
            let (mut main, mut cross) = (0.0f32, 0.0f32);
            let mut pc = prev_first;
            for c in child_iter_slice(self.arena, idx) {
                let ch = self.arena.get(c);
                let cflags = self.styles.flags_of(ch.style);
                let cst = self.styles.get(ch.style);
                let known = (!ax.0 && nst.width.is_some())
                    .then(|| fixed_text_input_height(ch, cst))
                    .flatten();
                if (cflags & style_flags::HAS_MARGIN) == 0 {
                    let ca = Size::new(inner_w, inner_h);
                    let cs = known.unwrap_or_else(|| self.measure_child(c, pc, ca));
                    main += ax.main(cs);
                    cross = cross.max(ax.cross(cs));
                } else {
                    let m = cst.margin;
                    let ca = Size::new(
                        (inner_w - m.horizontal()).max(0.0),
                        (inner_h - m.vertical()).max(0.0),
                    );
                    let cs = known.unwrap_or_else(|| self.measure(c, pc, ca));
                    let (_, _, mm, mc) = ax.margin(m);
                    main += ax.main(cs) + mm;
                    cross = cross.max(ax.cross(cs) + mc);
                }
                pc = pc.and_then(|p| self.prev_nodes[p].prev_next_sibling());
            }
            let inner = ax.size(main + gap, cross);
            let raw = Size::new(
                nst.width.unwrap_or(inner.w + pad.horizontal()),
                nst.height.unwrap_or(inner.h + pad.vertical()),
            );
            if (sflags & style_flags::HAS_CLAMP) != 0 {
                nst.clamp_size(raw)
            } else {
                raw
            }
        };
        self.cache.insert(key, size);
        self.store_measured(idx, node.hash, kw, kh, size);
        size
    }

    fn arrange(
        &mut self,
        idx: usize,
        prev_idx: Option<usize>,
        rect: Rect,
        rects: &mut [Rect],
        order: &mut Vec<u32>,
        sc: &mut Vec<Size>,
    ) {
        let node = self.arena.get(idx);
        let nst = self.styles.get(node.style);
        rects[idx] = rect;
        order.push(idx as u32);
        if node.kind != Kind::Container || node.child_count == 0 {
            return;
        }
        // Unchanged contiguous subtree skip: copy previous rects & order in bulk!
        if self.can_skip_subtrees && self.cur_contiguous[idx] != 0 {
            if let Some(pi) = prev_idx {
                if pi < self.prev_nodes.len()
                    && self.prev_contiguous.get(pi).copied().unwrap_or(0) != 0
                {
                    let pn = &self.prev_nodes[pi];
                    let sz = node.subtree_size as usize;
                    if sz > 1
                        && pn.prev_id() == node.id
                        && pn.prev_hash() == node.hash
                        && pn.prev_subtree_size() == node.subtree_size
                        && self.prev_rects[pi] == rect
                        && pi + sz <= self.prev_rects.len()
                        && idx + sz <= rects.len()
                    {
                        rects[idx + 1..idx + sz].copy_from_slice(&self.prev_rects[pi + 1..pi + sz]);
                        if pi != idx
                            && pi + sz <= self.measured.len()
                            && idx + sz <= self.measured.len()
                        {
                            self.measured.copy_within(pi + 1..pi + sz, idx + 1);
                        }
                        order.extend((idx as u32 + 1)..(idx + sz) as u32);
                        return;
                    }
                }
            }
        }
        let prev_first = prev_idx.and_then(|pi| {
            let pn = self.prev_nodes.get(pi)?;
            (pn.prev_id() == node.id && pn.prev_child_count().is_none_or(|c| c == node.child_count))
                .then_some(pn.prev_first_child())
                .flatten()
        });
        let pad = nst.padding;
        let scroll = self.scroll_offsets.and_then(|m| m.get(&node.id).copied());
        let is_scroll_viewport = scroll.is_some();
        let scroll = scroll.unwrap_or(Point::ZERO);
        let ct = Rect::new(
            rect.x + pad.left - scroll.x,
            rect.y + pad.top - scroll.y,
            (rect.w - pad.horizontal()).max(0.0),
            (rect.h - pad.vertical()).max(0.0),
        );
        let n_kids = node.child_count as usize;

        if let Some(cols) = nst.grid_cols.filter(|&c| c > 0) {
            let base = sc.len();
            sc.reserve(n_kids);
            let gap = nst.gap;
            let cw = ((ct.w - (cols - 1) as f32 * gap) / cols as f32).max(0.0);
            let kids = children_slice(self.arena, idx);
            let mut pc = prev_first;
            for &c in &kids {
                let m = self.styles.get(self.arena.get(c).style).margin;
                sc.push(self.measure(c, pc, Size::new((cw - m.horizontal()).max(0.0), ct.h)));
                pc = pc.and_then(|p| self.prev_nodes[p].prev_next_sibling());
            }
            let (mut y, mut row) = (ct.y, 0usize);
            let mut pc = prev_first;
            while row * cols < kids.len() {
                let end = ((row + 1) * cols).min(kids.len());
                let rh = (row * cols..end).fold(0.0f32, |m, k| m.max(sc[base + k].h));
                for col in 0..(end - row * cols) {
                    let (k, cc) = (row * cols + col, kids[row * cols + col]);
                    let (cs, m) = (
                        sc[base + k],
                        self.styles.get(self.arena.get(cc).style).margin,
                    );
                    let w = if nst.align == Align::Stretch {
                        (cw - m.horizontal()).max(0.0)
                    } else {
                        cs.w.min(cw)
                    };
                    let cr = Rect::new(ct.x + col as f32 * (cw + gap) + m.left, y + m.top, w, cs.h);
                    self.arrange(cc, pc, cr, rects, order, sc);
                    pc = pc.and_then(|p| self.prev_nodes[p].prev_next_sibling());
                }
                y += rh + gap;
                row += 1;
            }
            sc.truncate(base);
            return;
        }

        let ax = Axis(nst.direction == Direction::Row);
        let avail = Size::new(ct.w, ct.h);
        let (cm, cc) = (ax.main(avail), ax.cross(avail));
        let stretch = nst.align == Align::Stretch;
        let gap = nst.gap;

        // Single-pass fast path: Justify::Start with no growing children needs
        // no scratch buffer and only one linked-list traversal.
        if nst.justify == Justify::Start && !node.has_grow_child() {
            let mut cursor = 0.0f32;
            let mut pc = prev_first;
            let mut cur = node.first_child();
            if !ax.0 && stretch {
                let kw = avail.w.to_bits();
                let kh = if self.customs.is_none_or(|c| c.is_empty()) {
                    0
                } else {
                    avail.h.to_bits()
                };
                while let Some(c) = cur {
                    let ch = self.arena.get(c);
                    let cst = self.styles.get(ch.style);
                    cur = ch.next_sibling();
                    let measured = self.measured.get(c).copied().unwrap_or(MeasuredSlot::EMPTY);
                    // The parent may have just measured this child at the same width.
                    let cs_raw = if ch.kind == Kind::Container && measured.matches(ch.hash, kw, kh)
                    {
                        self.cache.hits += 1;
                        if ch.child_count == 0
                            && cst.width.is_none()
                            && !is_scroll_viewport
                            && self.styles.flags_of(ch.style)
                                & (style_flags::HAS_MARGIN | style_flags::HAS_CLAMP)
                                == 0
                        {
                            rects[c] =
                                Rect::new(ct.x, ct.y + cursor, ct.w.max(0.0), measured.size.h);
                            order.push(c as u32);
                            cursor += measured.size.h + gap;
                            pc = pc
                                .and_then(|previous| self.prev_nodes[previous].prev_next_sibling());
                            continue;
                        }
                        measured.size
                    } else {
                        fixed_text_input_height(ch, cst)
                            .unwrap_or_else(|| self.measure_child(c, pc, avail))
                    };
                    let m = cst.margin;
                    let ca = (ct.w - m.horizontal()).max(0.0);
                    let w = if is_scroll_viewport {
                        ca.max(cs_raw.w)
                    } else {
                        cst.width.map_or(ca, |v| v.min(ca))
                    };
                    let cs = cst.clamp_size(Size::new(w, cs_raw.h));
                    let cr = Rect::new(ct.x + m.left, ct.y + cursor + m.top, cs.w, cs.h);
                    if ch.kind != Kind::Container || ch.child_count == 0 {
                        rects[c] = cr;
                        order.push(c as u32);
                    } else {
                        self.arrange(c, pc, cr, rects, order, sc);
                    }
                    cursor += cs.h + m.vertical() + gap;
                    pc = pc.and_then(|p| self.prev_nodes[p].prev_next_sibling());
                }
                return;
            }
            while let Some(c) = cur {
                let ch = self.arena.get(c);
                let cst = self.styles.get(ch.style);
                cur = ch.next_sibling();
                let cs_raw = self.measure(c, pc, avail);
                let (ms, mcs, mm, mc) = ax.margin(cst.margin);
                let ca = (cc - mc).max(0.0);
                let exp = if ax.0 { cst.height } else { cst.width };
                let cx = if stretch {
                    exp.map_or(ca, |v| v.min(ca))
                } else {
                    ax.cross(cs_raw).min(ca)
                };
                let cs = cst.clamp_size(ax.size(ax.main(cs_raw), cx));
                let off = match nst.align {
                    Align::Start | Align::Stretch => 0.0,
                    Align::Center => (ca - ax.cross(cs)) / 2.0,
                    Align::End => ca - ax.cross(cs),
                };
                let cr = ax.rect(ct, cursor + ms, mcs + off, cs);
                if ch.kind != Kind::Container || ch.child_count == 0 {
                    rects[c] = cr;
                    order.push(c as u32);
                } else {
                    self.arrange(c, pc, cr, rects, order, sc);
                }
                cursor += ax.main(cs) + mm + gap;
                pc = pc.and_then(|p| self.prev_nodes[p].prev_next_sibling());
            }
            return;
        }

        let base = sc.len();
        sc.reserve(n_kids);
        let gap_t = n_kids.saturating_sub(1) as f32 * gap;
        let (mut fixed, mut grow) = (0.0f32, 0.0f32);
        let mut pc = prev_first;
        for c in child_iter_slice(self.arena, idx) {
            let ch = self.arena.get(c);
            let cst = self.styles.get(ch.style);
            let known = (!ax.0 && stretch)
                .then(|| fixed_text_input_height(ch, cst))
                .flatten();
            let cs = known.unwrap_or_else(|| self.measure(c, pc, avail));
            sc.push(cs);
            fixed += ax.main(cs) + ax.margin(cst.margin).2;
            grow += cst.grow.max(0.0);
            pc = pc.and_then(|p| self.prev_nodes[p].prev_next_sibling());
        }
        let leftover = (cm - fixed - gap_t).max(0.0);
        let mut used = fixed + gap_t;
        if grow > 0.0 {
            for (i, c) in child_iter_slice(self.arena, idx).enumerate() {
                let cst = self.styles.get(self.arena.get(c).style);
                let g = cst.grow.max(0.0);
                if g > 0.0 {
                    let ex = leftover * g / grow;
                    if ax.0 {
                        sc[base + i].w += ex;
                    } else {
                        sc[base + i].h += ex;
                    }
                    sc[base + i] = cst.clamp_size(sc[base + i]);
                }
            }
            used = cm;
        }
        let free = (cm - used).max(0.0);
        let (mut cursor, spread) = match nst.justify {
            Justify::Start => (0.0, 0.0),
            Justify::Center => (free / 2.0, 0.0),
            Justify::End => (free, 0.0),
            Justify::SpaceBetween => (
                0.0,
                if n_kids > 1 {
                    free / (n_kids as f32 - 1.0)
                } else {
                    0.0
                },
            ),
        };
        let mut pc = prev_first;
        for (i, c) in child_iter_slice(self.arena, idx).enumerate() {
            let ch = self.arena.get(c);
            let cst = self.styles.get(ch.style);
            let (ms, mcs, mm, mc) = ax.margin(cst.margin);
            let cs_raw = sc[base + i];
            let ca = (cc - mc).max(0.0);
            let exp = if ax.0 { cst.height } else { cst.width };
            let cx = if stretch {
                exp.map_or(ca, |v| v.min(ca))
            } else {
                ax.cross(cs_raw).min(ca)
            };
            let cs = cst.clamp_size(ax.size(ax.main(cs_raw), cx));
            let off = match nst.align {
                Align::Start | Align::Stretch => 0.0,
                Align::Center => (ca - ax.cross(cs)) / 2.0,
                Align::End => ca - ax.cross(cs),
            };
            let cr = ax.rect(ct, cursor + ms, mcs + off, cs);
            if ch.kind != Kind::Container || ch.child_count == 0 {
                rects[c] = cr;
                order.push(c as u32);
            } else {
                self.arrange(c, pc, cr, rects, order, sc);
            }
            cursor += ax.main(cs) + mm + gap + spread;
            pc = pc.and_then(|p| self.prev_nodes[p].prev_next_sibling());
        }
        sc.truncate(base);
    }
}

/// Zero-HashMap flat arrangement into arena-indexed slices.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn arrange_flat<F, P: PrevNodeView>(
    arena: &Arena<Node>,
    styles: &StyleTable,
    interner: &Interner,
    text: &mut TextCache,
    cache: &mut LayoutCache,
    idx: usize,
    rect: Rect,
    rects: &mut [Rect],
    order: &mut Vec<u32>,
    sc: &mut Vec<Size>,
    customs: Option<&WidgetRegistry>,
    scroll_offsets: Option<&ScrollOffsetTable>,
    measured: &mut [MeasuredSlot],
    prev_nodes: &[P],
    prev_rects: &[Rect],
    prev_contiguous: &[u8],
    cur_contiguous: &[u8],
    can_skip_subtrees: bool,
    lazy_measure: F,
) where
    F: FnMut(usize, Size, &Interner, &mut TextCache, &mut LayoutCache) -> Option<Size>,
{
    arrange_flat_slice(
        arena.as_slice(),
        styles,
        interner,
        text,
        cache,
        idx,
        rect,
        rects,
        order,
        sc,
        customs,
        scroll_offsets,
        measured,
        prev_nodes,
        prev_rects,
        prev_contiguous,
        cur_contiguous,
        can_skip_subtrees,
        lazy_measure,
    );
}

/// Zero-HashMap flat arrangement over a raw node slice (used by pooled memo regions).
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn arrange_flat_slice<F, P: PrevNodeView>(
    arena: &[Node],
    styles: &StyleTable,
    interner: &Interner,
    text: &mut TextCache,
    cache: &mut LayoutCache,
    idx: usize,
    rect: Rect,
    rects: &mut [Rect],
    order: &mut Vec<u32>,
    sc: &mut Vec<Size>,
    customs: Option<&WidgetRegistry>,
    scroll_offsets: Option<&ScrollOffsetTable>,
    measured: &mut [MeasuredSlot],
    prev_nodes: &[P],
    prev_rects: &[Rect],
    prev_contiguous: &[u8],
    cur_contiguous: &[u8],
    can_skip_subtrees: bool,
    lazy_measure: F,
) where
    F: FnMut(usize, Size, &Interner, &mut TextCache, &mut LayoutCache) -> Option<Size>,
{
    let prev_root = (idx < prev_nodes.len()).then_some(idx);
    FlatLayoutCtx {
        arena: NodeSlice(arena),
        styles,
        interner,
        text,
        cache,
        customs,
        scroll_offsets,
        measured,
        prev_nodes,
        prev_rects,
        prev_contiguous,
        cur_contiguous,
        can_skip_subtrees,
        lazy_measure,
    }
    .arrange(idx, prev_root, rect, rects, order, sc);
}

/// Zero-HashMap flat frame diff with O(1) contiguous & lazy-region subtree
/// skipping and exact HashMap fallback when tree structure changes.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn diff_flat<P: PrevNodeView>(
    prev_rects: &[Rect],
    prev_nodes: &[P],
    cur_nodes: &[Node],
    cur_rects: &[Rect],
    prev_contiguous: &[u8],
    cur_contiguous: &[u8],
    prev_lazy: &[u32],
    cur_lazy: &[u32],
    can_skip_subtrees: bool,
) -> Damage {
    let mut d = Damage::default();
    if prev_rects.is_empty() {
        for &r in cur_rects {
            d.add(r);
        }
        return d;
    }
    let (plen, clen) = (prev_rects.len(), cur_nodes.len());
    let (mut pi, mut ci) = (0usize, 0usize);
    let mut diverged = false;
    while ci < clen && pi < plen {
        let pn = &prev_nodes[pi];
        let cn = &cur_nodes[ci];
        if pn.prev_id() != cn.id {
            diverged = true;
            break;
        }
        let pr = prev_rects[pi];
        let nr = cur_rects[ci];
        if !can_skip_subtrees {
            if pn.prev_own_hash() != cn.own_hash || pr != nr {
                d.add(pr.union(nr));
            }
            pi += 1;
            ci += 1;
            continue;
        }
        let p_is_lazy = prev_lazy.get(pi).copied().unwrap_or(u32::MAX) != u32::MAX;
        let c_is_lazy = cur_lazy.get(ci).copied().unwrap_or(u32::MAX) != u32::MAX;
        if p_is_lazy && c_is_lazy {
            if pn.prev_hash() != cn.hash || pn.prev_subtree_size() != cn.subtree_size || pr != nr {
                d.add(pr.union(nr));
            }
            pi += 1;
            ci += 1;
            continue;
        }
        let p_span = if p_is_lazy {
            Some(1usize)
        } else if prev_contiguous.get(pi).copied().unwrap_or(0) != 0 {
            Some(pn.prev_subtree_size() as usize)
        } else {
            None
        };
        let c_span = if c_is_lazy {
            Some(1usize)
        } else if cur_contiguous.get(ci).copied().unwrap_or(0) != 0 {
            Some(cn.subtree_size as usize)
        } else {
            None
        };
        if let (Some(ps), Some(cs)) = (p_span, c_span) {
            if (ps > 1 || cs > 1 || p_is_lazy || c_is_lazy)
                && pn.prev_hash() == cn.hash
                && pn.prev_subtree_size() == cn.subtree_size
                && pr == nr
            {
                pi += ps;
                ci += cs;
                continue;
            }
            // Changed region transitioning between lazy and expanded (or moved lazy region).
            if p_is_lazy || c_is_lazy {
                let mut u = pr.union(nr);
                if !c_is_lazy {
                    for &r in &cur_rects[ci..ci + cs] {
                        u = u.union(r);
                    }
                }
                if !p_is_lazy {
                    for &r in &prev_rects[pi..pi + ps] {
                        u = u.union(r);
                    }
                }
                d.add(u);
                pi += ps;
                ci += cs;
                continue;
            }
        }
        if pn.prev_own_hash() != cn.own_hash || pr != nr {
            d.add(pr.union(nr));
        }
        pi += 1;
        ci += 1;
    }
    if !diverged {
        if ci < clen {
            for &r in &cur_rects[ci..clen] {
                d.add(r);
            }
        }
        if pi < plen {
            for &r in &prev_rects[pi..plen] {
                d.add(r);
            }
        }
        return d;
    }
    // Structural change fallback: exact single-map diff over all nodes.
    d.clear();
    #[cfg(feature = "std")]
    let mut old_map: FastMap<NodeId, (Rect, u64, u64)> =
        FastMap::with_capacity_and_hasher(plen, BuildFastHasher);
    #[cfg(not(feature = "std"))]
    let mut old_map: FastMap<NodeId, (Rect, u64, u64)> = FastMap::default();
    for (pn, &pr) in prev_nodes.iter().zip(prev_rects) {
        old_map.insert(pn.prev_id(), (pr, pn.prev_own_hash(), pn.prev_hash()));
    }
    for (idx, cn) in cur_nodes.iter().enumerate() {
        let nr = cur_rects[idx];
        let c_is_lazy = cur_lazy.get(idx).copied().unwrap_or(u32::MAX) != u32::MAX;
        match old_map.remove(&cn.id) {
            None => d.add(nr),
            Some((or, oh, sh)) => {
                let changed = if c_is_lazy {
                    sh != cn.hash || or != nr
                } else {
                    oh != cn.own_hash || or != nr
                };
                if changed {
                    d.add(or.union(nr));
                }
            }
        }
    }
    for (or, _, _) in old_map.into_values() {
        d.add(or);
    }
    d
}

fn shadow_item(rect: Rect, style: &Style) -> Option<DisplayItem> {
    let shadow = style.shadow?;
    let caster = Rect::new(
        rect.x + shadow.offset.x - shadow.spread,
        rect.y + shadow.offset.y - shadow.spread,
        rect.w + 2.0 * shadow.spread,
        rect.h + 2.0 * shadow.spread,
    );
    (!caster.is_empty() && shadow.color.a != 0).then_some(DisplayItem::Shadow {
        rect: caster,
        radius: (style.radius + shadow.spread).max(0.0),
        blur: shadow.blur,
        color: shadow.color,
    })
}

/// Zero-HashMap flat scene builder using arena-indexed rects, safe viewport
/// culling, and lazy region emission.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn build_scene_flat<F>(
    arena: &Arena<Node>,
    styles: &StyleTable,
    carets: &CaretTable,
    idx: usize,
    rects: &[Rect],
    lazy_slots: &[u32],
    interner: &mut Interner,
    text: &mut TextCache,
    hover: Option<Point>,
    items: &mut Vec<DisplayItem>,
    customs: Option<&WidgetRegistry>,
    viewport: Rect,
    damage_bounds: Rect,
    emit_lazy: F,
) where
    F: FnMut(u32, Rect, &mut Interner, &mut TextCache, &mut Vec<DisplayItem>),
{
    build_scene_flat_slice(
        arena.as_slice(),
        styles,
        carets,
        idx,
        rects,
        lazy_slots,
        interner,
        text,
        hover,
        items,
        customs,
        viewport,
        damage_bounds,
        emit_lazy,
    );
}

/// Zero-HashMap flat scene builder over a raw node slice (used by pooled memo regions).
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn build_scene_flat_slice<F>(
    arena: &[Node],
    styles: &StyleTable,
    carets: &CaretTable,
    idx: usize,
    rects: &[Rect],
    lazy_slots: &[u32],
    interner: &mut Interner,
    text: &mut TextCache,
    hover: Option<Point>,
    items: &mut Vec<DisplayItem>,
    customs: Option<&WidgetRegistry>,
    viewport: Rect,
    damage_bounds: Rect,
    emit_lazy: F,
) where
    F: FnMut(u32, Rect, &mut Interner, &mut TextCache, &mut Vec<DisplayItem>),
{
    let arena = NodeSlice(arena);
    struct FlatSceneCtx<'a, F> {
        arena: NodeSlice<'a>,
        styles: &'a StyleTable,
        carets: Option<&'a CaretTable>,
        rects: &'a [Rect],
        lazy_slots: &'a [u32],
        interner: &'a mut Interner,
        text: &'a mut TextCache,
        hover: Option<Point>,
        items: &'a mut Vec<DisplayItem>,
        customs: Option<&'a WidgetRegistry>,
        viewport: Rect,
        damage_bounds: Rect,
        union_vp: Rect,
        shaped: bool,
        emit_lazy: F,
    }
    impl<F: FnMut(u32, Rect, &mut Interner, &mut TextCache, &mut Vec<DisplayItem>)>
        FlatSceneCtx<'_, F>
    {
        #[inline]
        fn visible_in(&self, node: &Node, rect: Rect, vp: Rect) -> bool {
            let style = self.styles.get(node.style);
            if matches!(node.kind, Kind::Container | Kind::Button | Kind::TextInput)
                && shadow_item(rect, style)
                    .is_some_and(|item| !item.bounds().intersect(vp).is_empty())
            {
                return true;
            }
            match node.kind {
                Kind::Container | Kind::Progress | Kind::Image => !rect.intersect(vp).is_empty(),
                Kind::Custom => true,
                Kind::Label | Kind::Button | Kind::TextInput | Kind::Checkbox | Kind::Slider => {
                    let fs = style.font_size;
                    if !self.shaped {
                        let bot = rect.bottom().max(rect.y + fs * 1.25);
                        rect.x < vp.right() && rect.y < vp.bottom() && bot > vp.y
                    } else {
                        let m = fs * 2.0 + 4.0;
                        rect.x < vp.right() + m
                            && rect.y < vp.bottom() + m
                            && rect.bottom() > vp.y - m
                    }
                }
            }
        }
        #[inline]
        fn visible(&self, node: &Node, rect: Rect) -> bool {
            self.visible_in(node, rect, self.viewport)
                || (!self.damage_bounds.is_empty()
                    && self.visible_in(node, rect, self.damage_bounds))
        }
        #[inline]
        fn lazy_visible_in(&self, rect: Rect, vp: Rect) -> bool {
            let m = if self.shaped { 36.0 } else { 0.0 };
            rect.x < vp.right() + m
                && rect.right() > vp.x - m
                && rect.y < vp.bottom() + m
                && rect.bottom() > vp.y - m
        }
        #[inline]
        fn lazy_visible(&self, rect: Rect) -> bool {
            self.lazy_visible_in(rect, self.viewport)
                || (!self.damage_bounds.is_empty()
                    && self.lazy_visible_in(rect, self.damage_bounds))
        }
        fn emit_memo(&mut self, slot: u32, rect: Rect, parent_alpha: f32) {
            let start = self.items.len();
            (self.emit_lazy)(slot, rect, self.interner, self.text, self.items);
            tint_items(&mut self.items[start..], parent_alpha);
        }
        fn walk(&mut self, idx: usize, parent_alpha: f32) {
            let node = self.arena.get(idx);
            let nflags = self.styles.flags_of(node.style);
            let alpha = if (nflags & style_flags::HAS_OPACITY) != 0 {
                let a = parent_alpha * self.styles.get(node.style).opacity.clamp(0.0, 1.0);
                if a <= 0.001 {
                    return;
                }
                a
            } else {
                parent_alpha
            };
            let rect = self.rects[idx];
            let slot = self.lazy_slots.get(idx).copied().unwrap_or(u32::MAX);
            if slot != u32::MAX {
                if self.lazy_visible(rect) {
                    self.emit_memo(slot, rect, parent_alpha);
                }
                return;
            }
            if (node.kind != Kind::Container || (nflags & style_flags::HAS_VISUAL) != 0)
                && self.visible(node, rect)
            {
                let mut sc = SceneCtx {
                    arena: self.arena,
                    styles: self.styles,
                    carets: self.carets,
                    rects: None,
                    interner: self.interner,
                    text: self.text,
                    hover: self.hover,
                    items: self.items,
                    customs: self.customs,
                    viewport: Some(self.union_vp),
                    alpha_mul: alpha,
                };
                sc.emit_node(node, rect);
            }
            let pushed_clip = (nflags & style_flags::HAS_CLIP) != 0 && node.first_child().is_some();
            if pushed_clip {
                self.items.push(DisplayItem::PushClip { rect });
            }
            let mut cur = node.first_child();
            let ordered = node.flags & FLAG_ORDERED_LABELS != 0 && !self.shaped;
            while let Some(c) = cur {
                if ordered
                    && self.rects[c].y >= self.viewport.bottom().max(self.damage_bounds.bottom())
                {
                    break;
                }
                let cn = self.arena.get(c);
                cur = cn.next_sibling();
                if cn.first_child().is_none() {
                    let cslot = self.lazy_slots.get(c).copied().unwrap_or(u32::MAX);
                    if cslot != u32::MAX {
                        let cr = self.rects[c];
                        if !self.lazy_visible(cr) {
                            continue;
                        }
                        let cflags = self.styles.flags_of(cn.style);
                        if (cflags & style_flags::HAS_OPACITY) != 0
                            && alpha * self.styles.get(cn.style).opacity.clamp(0.0, 1.0) <= 0.001
                        {
                            continue;
                        }
                        self.emit_memo(cslot, cr, alpha);
                        continue;
                    }
                    let cflags = self.styles.flags_of(cn.style);
                    if cn.kind == Kind::Container && (cflags & style_flags::HAS_VISUAL) == 0 {
                        continue;
                    }
                    let calpha = if (cflags & style_flags::HAS_OPACITY) != 0 {
                        let a = alpha * self.styles.get(cn.style).opacity.clamp(0.0, 1.0);
                        if a <= 0.001 {
                            continue;
                        }
                        a
                    } else {
                        alpha
                    };
                    let cr = self.rects[c];
                    if self.visible(cn, cr) {
                        if cn.kind == Kind::Label && self.carets.is_none() && calpha >= 0.999 {
                            let st = self.styles.get(cn.style);
                            let max_w = (cr.w - st.padding.horizontal()).max(0.0);
                            let sw = self
                                .text
                                .measure_size(self.interner, cn.text, st.font_size)
                                .w;
                            if st.text == TextStyle::default()
                                && (max_w <= 0.0 || sw <= max_w + WRAP_SLACK)
                            {
                                self.items.push(DisplayItem::Text(TextItem {
                                    origin: Point::new(
                                        cr.x + st.padding.left,
                                        cr.y + st.padding.top,
                                    ),
                                    text: cn.text,
                                    size: st.font_size,
                                    color: st.fg,
                                    bold: false,
                                    italic: false,
                                }));
                                continue;
                            }
                        }
                        let mut sc = SceneCtx {
                            arena: self.arena,
                            styles: self.styles,
                            carets: self.carets,
                            rects: None,
                            interner: self.interner,
                            text: self.text,
                            hover: self.hover,
                            items: self.items,
                            customs: self.customs,
                            viewport: Some(self.union_vp),
                            alpha_mul: calpha,
                        };
                        sc.emit_node(cn, cr);
                    }
                } else {
                    self.walk(c, alpha);
                }
            }
            if pushed_clip {
                self.items.push(DisplayItem::PopClip);
            }
        }
    }
    let shaped = text.system().is_some();
    // Damage inside the viewport cannot make any additional item visible.
    let damage_bounds = if damage_bounds.x >= viewport.x
        && damage_bounds.y >= viewport.y
        && damage_bounds.right() <= viewport.right()
        && damage_bounds.bottom() <= viewport.bottom()
    {
        Rect::EMPTY
    } else {
        damage_bounds
    };
    let union_vp = if damage_bounds.is_empty() {
        viewport
    } else {
        viewport.union(damage_bounds)
    };
    FlatSceneCtx {
        arena,
        styles,
        carets: (!carets.is_empty()).then_some(carets),
        rects,
        lazy_slots,
        interner,
        text,
        hover,
        items,
        customs,
        viewport,
        damage_bounds,
        union_vp,
        shaped,
        emit_lazy,
    }
    .walk(idx, 1.0);
}

/// `arrange` with a custom-widget registry (for `Kind::Custom` subtrees).
#[allow(clippy::too_many_arguments)]
pub fn arrange_ex(
    arena: &Arena<Node>,
    styles: &StyleTable,
    interner: &Interner,
    text: &mut TextCache,
    cache: &mut LayoutCache,
    idx: usize,
    rect: Rect,
    rects: &mut FastMap<NodeId, Rect>,
    order: &mut Vec<NodeId>,
    customs: Option<&WidgetRegistry>,
) {
    LayoutCtx {
        arena: NodeSlice(arena.as_slice()),
        styles,
        interner,
        text,
        cache,
        customs,
        scroll_offsets: None,
    }
    .arrange(idx, rect, rects, order, &mut Vec::new());
}

/// Regions to repaint this frame. With [`Damage::add`], nearby rectangles are
/// merged and past eight they collapse into one bounding box;
/// [`Damage::add_with_slack`] sets how near is near enough.
#[derive(Default, Clone)]
pub struct Damage {
    /// Rectangles to repaint.
    pub rects: Vec<Rect>,
}
/// Unchanged pixels [`Damage::add`] will repaint to save drawing a separate
/// region: about one draw call's worth on a GPU or CPU framebuffer.
pub const DAMAGE_MERGE_SLACK: f32 = 4096.0;
/// Most regions a [`Damage`] keeps before merging them.
const MAX_DAMAGE_RECTS: usize = 8;

impl Damage {
    /// Adds a region, merging it into an existing one when that is cheaper than drawing both.
    pub fn add(&mut self, r: Rect) {
        self.merge_in(r, DAMAGE_MERGE_SLACK);
        if self.rects.len() > MAX_DAMAGE_RECTS {
            let all = self.bounds();
            self.rects.clear();
            self.rects.push(all);
        }
    }
    /// Adds a region, merging it into an existing one only when they touch or
    /// their union repaints at most `slack` unchanged pixels. Past eight
    /// regions, the pair whose union repaints the fewest unchanged pixels is
    /// merged, rather than everything collapsing into one bounding box.
    ///
    /// Use a small `slack` where each extra pixel costs bus time, such as an
    /// SPI panel, where a new address window is only a few command bytes.
    pub fn add_with_slack(&mut self, r: Rect, slack: f32) {
        self.merge_in(r, slack);
        while self.rects.len() > MAX_DAMAGE_RECTS {
            let mut best = (0, 1, f32::INFINITY);
            for i in 0..self.rects.len() {
                for j in i + 1..self.rects.len() {
                    let (a, b) = (self.rects[i], self.rects[j]);
                    let waste = a.union(b).area() - a.area() - b.area();
                    if waste < best.2 {
                        best = (i, j, waste);
                    }
                }
            }
            let (i, j, _) = best;
            let u = self.rects[i].union(self.rects[j]);
            self.rects.swap_remove(j);
            self.rects.swap_remove(i);
            // The union may now touch another region.
            self.merge_in(u, slack);
        }
    }
    fn merge_in(&mut self, mut r: Rect, slack: f32) {
        if r.is_empty() {
            return;
        }
        if let [bounds] = self.rects.as_slice() {
            if bounds.union(r) == *bounds {
                return;
            }
        }
        loop {
            let mut merged = None;
            let r_inf = r.inflate(1.0);
            let r_area = r.area();
            for (i, ex) in self.rects.iter().enumerate() {
                let u = ex.union(r);
                if ex.intersect(r_inf).area() > 0.0 || u.area() <= ex.area() + r_area + slack {
                    r = u;
                    merged = Some(i);
                    break;
                }
            }
            match merged {
                Some(i) => {
                    self.rects.swap_remove(i);
                }
                None => break,
            }
        }
        self.rects.push(r);
    }
    /// Whether there is nothing to repaint.
    pub fn is_empty(&self) -> bool {
        self.rects.iter().all(Rect::is_empty)
    }
    /// The smallest rectangle covering every damaged region.
    pub fn bounds(&self) -> Rect {
        self.rects.iter().fold(Rect::EMPTY, |a, r| a.union(*r))
    }
    /// Removes every region.
    pub fn clear(&mut self) {
        self.rects.clear();
    }
}

/// Last frame's laid-out state, kept to diff against the next frame.
#[derive(Default)]
pub struct Retained {
    /// Rectangle of each node.
    pub rects: FastMap<NodeId, Rect>,
    /// Own-hash of each node.
    pub hashes: FastMap<NodeId, u64>,
    /// Kind and text of each node, for the accessibility tree.
    pub info: FastMap<NodeId, (Kind, InternId)>,
    /// Node IDs in paint order.
    pub order: Vec<NodeId>,
}

/// Wire-ready snapshot of one arena node for the patch protocol: its
/// identity, parent link, kind, resolved text, laid-out rect and the
/// node's own style. Produced by `App::arena_snapshot()` in the
/// front-ends; diffed/encoded by `irui-backend-web`.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeSnapshot {
    /// Zero-based paint order among children of the same parent.
    pub sibling_index: usize,
    /// Node identity.
    pub id: NodeId,
    /// Parent node; `None` for the root.
    pub parent: Option<NodeId>,
    /// Container or widget kind.
    pub kind: Kind,
    /// Resolved label or field text.
    pub text: String,
    /// Laid-out rectangle in window coordinates.
    pub rect: Rect,
    /// The node's own style.
    pub style: Style,
    /// Slider/progress fraction 0..1 (0.0 for other kinds).
    pub value: f64,
    /// Checkbox state (false for other kinds).
    pub checked: bool,
}

/// Uniform-grid spatial index over retained rects (rstar-style hit testing
/// without the dependency): point queries touch one cell plus the
/// always-checked `large` list (rects spanning many cells).
pub struct SpatialIndex {
    cell: f32,
    map: FastMap<(i32, i32), Vec<(usize, NodeId)>>,
    large: Vec<(usize, NodeId)>,
}
impl Default for SpatialIndex {
    fn default() -> Self {
        Self {
            cell: 128.0,
            map: FastMap::default(),
            large: Vec::new(),
        }
    }
}
impl SpatialIndex {
    fn cells(
        &self,
        rect: Rect,
    ) -> (
        core::ops::RangeInclusive<i32>,
        core::ops::RangeInclusive<i32>,
    ) {
        let cell = |coordinate| floorf(coordinate / self.cell) as i32;
        (
            cell(rect.x)..=cell(rect.right()),
            cell(rect.y)..=cell(rect.bottom()),
        )
    }

    fn cell_count(x: &core::ops::RangeInclusive<i32>, y: &core::ops::RangeInclusive<i32>) -> u64 {
        let span = |range: &core::ops::RangeInclusive<i32>| {
            (i64::from(*range.end()) - i64::from(*range.start()) + 1).max(0) as u64
        };
        span(x).saturating_mul(span(y))
    }

    fn index_rect(&mut self, rect: Rect, pos: usize, id: NodeId) {
        let (x, y) = self.cells(rect);
        if Self::cell_count(&x, &y) > 64 {
            self.large.push((pos, id));
            return;
        }
        for cx in x {
            for cy in y.clone() {
                self.map.entry((cx, cy)).or_default().push((pos, id));
            }
        }
    }

    /// Indexes `rects` for hit testing; `order` is paint order, so later entries are on top.
    pub fn build(rects: &FastMap<NodeId, Rect>, order: &[NodeId]) -> Self {
        let mut ix = Self::default();
        for (pos, &id) in order.iter().enumerate() {
            let Some(r) = rects.get(&id).filter(|r| !r.is_empty()) else {
                continue;
            };
            ix.index_rect(*r, pos, id);
        }
        ix
    }
    /// Indexes flat arena rects for hit testing; `order` is arena indices in paint order.
    #[doc(hidden)]
    pub fn build_flat(nodes: &[Node], rects: &[Rect], order: &[u32]) -> Self {
        let mut ix = Self::default();
        for (pos, &idx) in order.iter().enumerate() {
            let idx = idx as usize;
            let r = rects[idx];
            if r.is_empty() {
                continue;
            }
            ix.index_rect(r, pos, nodes[idx].id);
        }
        ix
    }
    /// Candidate node ids containing `p`, topmost (latest paint order) first.
    pub fn query(&self, p: Point, rects: &FastMap<NodeId, Rect>) -> Vec<NodeId> {
        let key = (
            floorf(p.x / self.cell) as i32,
            floorf(p.y / self.cell) as i32,
        );
        let mut cand: Vec<_> = self
            .map
            .get(&key)
            .into_iter()
            .flatten()
            .chain(&self.large)
            .copied()
            .collect();
        cand.sort_by_key(|e| core::cmp::Reverse(e.0));
        cand.into_iter()
            .map(|(_, id)| id)
            .filter(|id| rects.get(id).is_some_and(|r| r.contains(p)))
            .collect()
    }

    /// Deduplicated node ids whose rects intersect `area`, topmost (latest
    /// paint order) first. Useful for damage intersection and viewport culling.
    pub fn query_rect(&self, area: Rect, rects: &FastMap<NodeId, Rect>) -> Vec<NodeId> {
        if area.is_empty() {
            return Vec::new();
        }
        let (x, y) = self.cells(area);
        let mut cand = self.large.clone();
        if Self::cell_count(&x, &y) > self.map.len() as u64 {
            for (&(cx, cy), bucket) in &self.map {
                if x.contains(&cx) && y.contains(&cy) {
                    cand.extend_from_slice(bucket);
                }
            }
        } else {
            for cx in x {
                for cy in y.clone() {
                    if let Some(bucket) = self.map.get(&(cx, cy)) {
                        cand.extend_from_slice(bucket);
                    }
                }
            }
        }
        cand.sort_unstable_by_key(|e| core::cmp::Reverse(e.0));
        let mut seen = FastMap::default();
        cand.into_iter()
            .map(|(_, id)| id)
            .filter(|id| seen.insert(*id, ()).is_none())
            .filter(|id| rects.get(id).is_some_and(|r| !r.intersect(area).is_empty()))
            .collect()
    }
}

/// Reusable, zero-allocation-query uniform-grid spatial index over flat arena
/// indices `(paint_order_pos, arena_idx)`. Avoids reallocating cell `Vec`s
/// across frames and eliminates `retained_map()` construction on pointer moves.
#[doc(hidden)]
pub struct FlatSpatialIndex {
    cell: f32,
    map: FastMap<(i32, i32), Vec<(u32, u32)>>,
    large: Vec<(u32, u32)>,
}
impl Default for FlatSpatialIndex {
    fn default() -> Self {
        Self {
            cell: 128.0,
            map: FastMap::default(),
            large: Vec::new(),
        }
    }
}
impl FlatSpatialIndex {
    /// Rebuilds the index in place, reusing existing cell `Vec` capacities.
    pub fn rebuild(&mut self, rects: &[Rect], order: &[u32]) {
        self.large.clear();
        for v in self.map.values_mut() {
            v.clear();
        }
        let cell = self.cell;
        for (pos, &idx) in order.iter().enumerate() {
            let r = rects[idx as usize];
            if r.is_empty() {
                continue;
            }
            let pos = pos as u32;
            let (x0, x1) = (
                floorf(r.x / cell) as i32,
                floorf((r.right() - 0.01) / cell) as i32,
            );
            let (y0, y1) = (
                floorf(r.y / cell) as i32,
                floorf((r.bottom() - 0.01) / cell) as i32,
            );
            if ((x1 - x0 + 1) * (y1 - y0 + 1)).max(0) > 64 {
                self.large.push((pos, idx));
            } else {
                for cx in x0..=x1 {
                    for cy in y0..=y1 {
                        self.map.entry((cx, cy)).or_default().push((pos, idx));
                    }
                }
            }
        }
        // Prevent unbounded empty-cell accumulation after extreme scrolls/resizes.
        if self.map.len() > 2048 {
            self.map.retain(|_, v| !v.is_empty());
        }
    }

    /// Topmost node matching `pred` whose rect contains `p`, with zero heap allocations.
    #[inline]
    pub fn topmost_matching(
        &self,
        p: Point,
        nodes: &[Node],
        rects: &[Rect],
        mut pred: impl FnMut(&Node) -> bool,
    ) -> Option<NodeId> {
        let key = (
            floorf(p.x / self.cell) as i32,
            floorf(p.y / self.cell) as i32,
        );
        let mut best: Option<(u32, NodeId)> = None;
        let mut consider = |slice: &[(u32, u32)]| {
            // Entries within each bucket are inserted in ascending paint order,
            // so scanning in reverse finds the highest-pos match first and exits early.
            for &(pos, idx) in slice.iter().rev() {
                if best.is_some_and(|(bp, _)| pos <= bp) {
                    break;
                }
                let i = idx as usize;
                if let (Some(n), Some(&r)) = (nodes.get(i), rects.get(i)) {
                    if pred(n) && r.contains(p) {
                        best = Some((pos, n.id));
                        break;
                    }
                }
            }
        };
        if let Some(cell_list) = self.map.get(&key) {
            consider(cell_list);
        }
        consider(&self.large);
        best.map(|(_, id)| id)
    }

    /// All node ids containing `p`, topmost (latest paint order) first,
    /// without building a retained `NodeId -> Rect` map.
    pub fn query(&self, p: Point, nodes: &[Node], rects: &[Rect]) -> Vec<NodeId> {
        let key = (
            floorf(p.x / self.cell) as i32,
            floorf(p.y / self.cell) as i32,
        );
        let cell = self.map.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        let mut cand: Vec<(u32, NodeId)> = Vec::new();
        for &(pos, idx) in cell.iter().chain(&self.large) {
            let i = idx as usize;
            if let (Some(n), Some(&r)) = (nodes.get(i), rects.get(i)) {
                if r.contains(p) {
                    cand.push((pos, n.id));
                }
            }
        }
        cand.sort_unstable_by_key(|&(pos, _)| core::cmp::Reverse(pos));
        cand.into_iter().map(|(_, id)| id).collect()
    }
}

/// Diff new layout against the retained frame -> damaged screen rects.
pub fn diff(
    old: &Retained,
    new_rects: &FastMap<NodeId, Rect>,
    new_hashes: &FastMap<NodeId, u64>,
) -> Damage {
    let mut d = Damage::default();
    diff_each(old, new_rects, new_hashes, |r| d.add(r));
    d
}

/// [`diff`], merging regions with [`Damage::add_with_slack`].
pub fn diff_with_slack(
    old: &Retained,
    new_rects: &FastMap<NodeId, Rect>,
    new_hashes: &FastMap<NodeId, u64>,
    slack: f32,
) -> Damage {
    let mut d = Damage::default();
    diff_each(old, new_rects, new_hashes, |r| d.add_with_slack(r, slack));
    d
}

fn diff_each(
    old: &Retained,
    new_rects: &FastMap<NodeId, Rect>,
    new_hashes: &FastMap<NodeId, u64>,
    mut add: impl FnMut(Rect),
) {
    for (id, &nr) in new_rects {
        match old.rects.get(id) {
            None => add(nr),
            Some(&or) if old.hashes.get(id) != new_hashes.get(id) || or != nr => add(or.union(nr)),
            _ => {}
        }
    }
    for (id, &or) in &old.rects {
        if !new_rects.contains_key(id) {
            add(or);
        }
    }
}

struct SceneCtx<'a> {
    arena: NodeSlice<'a>,
    styles: &'a StyleTable,
    carets: Option<&'a CaretTable>,
    rects: Option<&'a FastMap<NodeId, Rect>>,
    interner: &'a mut Interner,
    text: &'a mut TextCache,
    hover: Option<Point>,
    items: &'a mut Vec<DisplayItem>,
    customs: Option<&'a WidgetRegistry>,
    viewport: Option<Rect>,
    alpha_mul: f32,
}

fn scale_alpha(alpha: u8, opacity: f32) -> u8 {
    (f32::from(alpha) * opacity + 0.5) as u8
}

fn tint_items(items: &mut [DisplayItem], opacity: f32) {
    if opacity >= 0.999 {
        return;
    }
    let tint = |c: &mut Color| c.a = scale_alpha(c.a, opacity);
    for item in items {
        match item {
            DisplayItem::Rect { color, border, .. } => {
                tint(color);
                if let Some(border) = border {
                    tint(border);
                }
            }
            DisplayItem::Text(text) => tint(&mut text.color),
            DisplayItem::Border { color, .. }
            | DisplayItem::Shadow { color, .. }
            | DisplayItem::Line { color, .. } => tint(color),
            DisplayItem::Image {
                opacity: image_alpha,
                ..
            } => {
                *image_alpha = scale_alpha(*image_alpha, opacity);
            }
            DisplayItem::PushClip { .. } | DisplayItem::PopClip => {}
        }
    }
}

impl SceneCtx<'_> {
    #[inline(always)]
    fn tint(&self, mut c: Color) -> Color {
        c.a = scale_alpha(c.a, self.alpha_mul);
        c
    }

    fn push_rect(&mut self, rect: Rect, color: Color, radius: f32, border: Option<Color>) {
        self.items.push(DisplayItem::Rect {
            rect,
            color: self.tint(color),
            radius,
            border: border.map(|b| self.tint(b)),
        });
    }

    fn push_text(&mut self, x: f32, y: f32, text: InternId, st: &Style) {
        self.items.push(DisplayItem::Text(TextItem {
            origin: Point::new(x, y),
            text,
            size: st.font_size,
            color: self.tint(st.fg),
            bold: st.text.bold,
            italic: st.text.italic,
        }));
    }

    /// One line of a label, aligned within `max_w` and decorated.
    fn push_label_line(&mut self, x: f32, y: f32, text: InternId, st: &Style, max_w: f32) {
        let t = st.text;
        if t.align == TextAlign::Start && !t.underline && !t.strikethrough {
            self.push_text(x, y, text, st);
            return;
        }
        let w = self.text.measure_styled_size(self.interner, text, st).w;
        let slack = (max_w - w).max(0.0);
        let x = x + match t.align {
            TextAlign::Start => 0.0,
            TextAlign::Center => slack / 2.0,
            TextAlign::End => slack,
        };
        self.push_text(x, y, text, st);
        let (fs, width) = (st.font_size, decoration_width(st.font_size));
        // The built-in font fills its whole line box, so the underline goes
        // just below it and the strike through its middle.
        let under = (t.underline, fs * 1.25 + width / 2.0);
        for (on, at) in [under, (t.strikethrough, fs * 0.625)] {
            if on && w > 0.0 {
                // On a pixel centre, so a one-pixel line stays solid.
                let y = floorf(y + at) + 0.5;
                self.items.push(DisplayItem::Line {
                    a: Point::new(x, y),
                    b: Point::new(x + w, y),
                    width,
                    color: self.tint(st.fg),
                });
            }
        }
    }

    fn emit_bar(&mut self, track: Rect, st: &Style, value: f64) -> f32 {
        self.push_rect(
            track,
            st.border.unwrap_or(Color::from_hex(0x3c3c48)),
            2.0,
            None,
        );
        let fw = track.w * value.clamp(0.0, 1.0) as f32;
        if fw > 0.0 {
            self.push_rect(
                Rect::new(track.x, track.y, fw, track.h),
                st.bg.unwrap_or(Color::from_hex(0x2e8bff)),
                2.0,
                None,
            );
        }
        fw
    }

    fn walk(&mut self, idx: usize) {
        let node = self.arena.get(idx);
        let st = self.styles.get(node.style);
        let saved_alpha = self.alpha_mul;
        self.alpha_mul = saved_alpha * st.opacity.clamp(0.0, 1.0);
        if self.alpha_mul <= 0.001 {
            self.alpha_mul = saved_alpha;
            return;
        }
        let rect = self.rects.unwrap()[&node.id];
        let vis = !matches!(node.kind, Kind::Container | Kind::Progress | Kind::Image)
            || self
                .viewport
                .is_none_or(|vp| !rect.intersect(vp).is_empty());
        if vis {
            self.emit_node(node, rect);
        }
        let pushed_clip = st.clip && node.first_child().is_some();
        if pushed_clip {
            self.items.push(DisplayItem::PushClip { rect });
        }
        for c in child_iter_slice(self.arena, idx) {
            self.walk(c);
        }
        if pushed_clip {
            self.items.push(DisplayItem::PopClip);
        }
        self.alpha_mul = saved_alpha;
    }

    #[inline(always)]
    fn caret_of(&self, id: NodeId) -> Option<TextCaret> {
        self.carets.and_then(|m| m.get(&id).copied())
    }

    /// Text, selection, IME underline and caret of a `TextInput`. Long
    /// single-line text is windowed to the box (no clip primitive needed).
    fn emit_field_text(&mut self, node: &Node, rect: Rect) {
        use crate::text_edit::{nearest_boundary, FieldGeom};
        let st = self.styles.get(node.style);
        let fs = st.font_size;
        let sys = self.text.active_system();
        let measure = |s: &str| {
            if sys.has_styled_shaping() {
                sys.measure_styled(s, fs, st.text.bold, st.text.italic)
            } else {
                sys.measure(s, fs)
            }
        };
        let full = self.interner.resolve(node.text);
        let caret = self.caret_of(node.id);
        let g = FieldGeom::new(rect, st, full, caret.map(|c| c.cursor as usize), &measure);
        let w = |s: &str| measure(s).w;
        let mut overlays: Vec<(Rect, Color)> = Vec::new();
        let mut text_items: Vec<(f32, f32, &str)> = Vec::new();
        let (sel_color, pre_color) = (Color::rgba(46, 139, 255, 110), st.fg);
        let (lo, hi) = caret.map_or((0, 0), |c| {
            (
                c.cursor.min(c.anchor) as usize,
                c.cursor.max(c.anchor) as usize,
            )
        });
        let (ps, pe) = caret.map_or((0, 0), |c| {
            (c.preedit_start as usize, c.preedit_end as usize)
        });
        let (left, right) = (g.x, g.x + g.inner_w);
        let mut ls = 0usize;
        for (i, line) in full.split('\n').enumerate() {
            let le = ls + line.len();
            let y = g.y + i as f32 * g.line_h;
            // Visible window of this line.
            let (b0, b1) = if g.multiline || (g.scroll == 0.0 && w(line) <= g.inner_w) {
                (0, line.len())
            } else {
                let b0 = nearest_boundary(line, g.scroll, &measure);
                let b0 = if w(&line[..b0]) < g.scroll {
                    line[b0..].chars().next().map_or(b0, |c| b0 + c.len_utf8())
                } else {
                    b0
                };
                let b1 = nearest_boundary(line, g.scroll + g.inner_w, &measure);
                let b1 = if w(&line[..b1]) > g.scroll + g.inner_w {
                    line[..b1].char_indices().next_back().map_or(b0, |(i, _)| i)
                } else {
                    b1
                };
                (b0, b1.max(b0))
            };
            let xat = |b: usize| (g.x + w(&line[..b]) - g.scroll).clamp(left, right);
            let span = |s: usize, e: usize| {
                let (s, e) = (s.max(ls).min(le) - ls, e.max(ls).min(le) - ls);
                (s < e).then(|| (xat(s), xat(e)))
            };
            if hi > lo && lo <= le && hi > ls {
                let (x0, mut x1) =
                    span(lo, hi).unwrap_or((xat(lo.max(ls) - ls), xat(lo.max(ls) - ls)));
                if hi > le {
                    x1 += fs * 0.3; // the selected newline
                }
                overlays.push((Rect::new(x0, y, x1 - x0, g.line_h), sel_color));
            }
            if let Some((x0, x1)) = span(ps, pe) {
                overlays.push((Rect::new(x0, y + g.line_h - 2.0, x1 - x0, 1.0), pre_color));
            }
            if b1 > b0 {
                text_items.push((g.x + w(&line[..b0]) - g.scroll, y, &line[b0..b1]));
            }
            ls = le + 1;
        }
        let single_whole =
            !g.multiline && text_items.len() == 1 && text_items[0].2.len() == full.len();
        let caret_rect = caret.map(|c| g.caret_rect(full, c.cursor as usize, &measure));
        let items: Vec<(f32, f32, String)> = text_items
            .into_iter()
            .map(|(x, y, t)| (x, y, t.to_owned()))
            .collect();
        for (rect, color) in overlays {
            self.push_rect(rect, color, 0.0, None);
        }
        for (x, y, t) in items {
            let id = if single_whole {
                node.text
            } else {
                self.interner.get_or_intern(&t)
            };
            self.push_text(x, y, id, st);
        }
        if let Some(r) = caret_rect {
            self.push_rect(r, st.fg, 0.0, None);
        }
    }

    fn emit_shadow(&mut self, rect: Rect, style: &Style) {
        if let Some(mut item) = shadow_item(rect, style) {
            if let DisplayItem::Shadow { color, .. } = &mut item {
                *color = self.tint(*color);
            }
            self.items.push(item);
        }
    }

    fn emit_node(&mut self, node: &Node, rect: Rect) {
        let (st, r, hex) = (self.styles.get(node.style), Rect::new, Color::from_hex);
        match node.kind {
            Kind::Container => {
                self.emit_shadow(rect, st);
                if let Some(bg) = st.bg {
                    let inline_border = (st.border_width == 1.0).then_some(st.border).flatten();
                    self.push_rect(rect, bg, st.radius, inline_border);
                    if st.border_width != 1.0 {
                        if let Some(bc) = st.border {
                            self.items.push(DisplayItem::Border {
                                rect,
                                color: self.tint(bc),
                                radius: st.radius,
                                width: st.border_width,
                            });
                        }
                    }
                } else if let Some(bc) = st.border {
                    self.items.push(DisplayItem::Border {
                        rect,
                        color: self.tint(bc),
                        radius: st.radius,
                        width: st.border_width.max(1.0),
                    });
                }
            }
            Kind::Label => {
                if let Some(c) = self.caret_of(node.id) {
                    // A one-line label of `Ui::text_view`: selection behind,
                    // caret in front of the text.
                    let (fs, x0, y0) = (
                        st.font_size,
                        rect.x + st.padding.left,
                        rect.y + st.padding.top,
                    );
                    if c.cursor == 0 && c.anchor == 0 && c.hide_caret && !c.select_eol {
                        self.push_label_line(x0, y0, node.text, st, 0.0);
                        return;
                    }
                    let line = self.interner.resolve(node.text);
                    let w = |b: usize| {
                        let b = line.floor_char_boundary(b);
                        self.text
                            .measure_editor_styled(&line[..b], fs, st.text.bold, st.text.italic)
                            .w
                    };
                    let (lo, hi) = (
                        c.cursor.min(c.anchor) as usize,
                        c.cursor.max(c.anchor) as usize,
                    );
                    let (xl, xc) = (x0 + w(lo), x0 + w(c.cursor as usize));
                    let xh = x0 + w(hi) + if c.select_eol { fs * 0.4 } else { 0.0 };
                    let caret_rect = (!c.hide_caret).then(|| r(xc, y0, 1.5, fs * 1.25));
                    if xh > xl {
                        self.push_rect(
                            r(xl, y0, xh - xl, fs * 1.25),
                            Color::rgba(46, 139, 255, 110),
                            0.0,
                            None,
                        );
                    }
                    self.push_label_line(x0, y0, node.text, st, 0.0);
                    if let Some(cr) = caret_rect {
                        self.push_rect(cr, st.fg, 0.0, None);
                    }
                    return;
                }
                let max_w = (rect.w - st.padding.horizontal()).max(0.0);
                let sw = self
                    .text
                    .measure_styled_size(self.interner, node.text, st)
                    .w;
                let (x, y0) = (rect.x + st.padding.left, rect.y + st.padding.top);
                let fits = max_w <= 0.0 || sw <= max_w + WRAP_SLACK;
                let fs = st.font_size;
                let lh = st.text.line_height();
                if st.text.ellipsis && st.text.max_lines <= 1 {
                    let multiline = self.interner.resolve(node.text).contains('\n');
                    let id = if max_w <= 0.0 || (fits && !multiline) {
                        node.text
                    } else {
                        self.text
                            .ellipsize_cached(self.interner, node.text, st, max_w)
                    };
                    self.push_label_line(x, y0, id, st, max_w);
                } else if st.text.no_wrap
                    || (fits
                        && !(st.text.max_lines > 0
                            && self.interner.resolve(node.text).contains('\n')))
                {
                    self.push_label_line(x, y0, node.text, st, max_w);
                } else {
                    let lines = self
                        .text
                        .wrap_lines_styled(self.interner, node.text, st, max_w)
                        .to_vec();
                    let limit = if st.text.max_lines > 0 {
                        (st.text.max_lines as usize).min(lines.len())
                    } else {
                        lines.len()
                    };
                    let truncated = st.text.max_lines > 0 && lines.len() > limit;
                    for (i, mut id) in lines.into_iter().take(limit).enumerate() {
                        if truncated && st.text.ellipsis && i + 1 == limit {
                            id = self.text.ellipsize_cached(self.interner, id, st, max_w);
                        }
                        self.push_label_line(x, y0 + i as f32 * fs * lh, id, st, max_w);
                    }
                }
            }
            Kind::Button => {
                self.emit_shadow(rect, st);
                let mut bg = st.bg.unwrap_or(hex(0x2e8bff));
                if !node.is_disabled() && self.hover.is_some_and(|p| rect.contains(p)) {
                    let luma = (bg.r as u32 * 299 + bg.g as u32 * 587 + bg.b as u32 * 114) / 1000;
                    bg = if luma > 165 {
                        bg.lerp(Color::BLACK, 0.10)
                    } else {
                        bg.lerp(Color::WHITE, 0.16)
                    };
                }
                let rad = st.radius.max(6.0);
                let inline_border = (st.border_width == 1.0).then_some(st.border).flatten();
                self.push_rect(rect, bg, rad, inline_border);
                if st.border_width != 1.0 {
                    if let Some(bc) = st.border {
                        self.items.push(DisplayItem::Border {
                            rect,
                            color: self.tint(bc),
                            radius: rad,
                            width: st.border_width,
                        });
                    }
                }
                let ts = self.text.measure_styled_size(self.interner, node.text, st);
                self.push_text(
                    rect.x + (rect.w - ts.w) / 2.0,
                    rect.y + (rect.h - ts.h) / 2.0,
                    node.text,
                    st,
                );
            }
            Kind::TextInput => {
                self.emit_shadow(rect, st);
                let has_caret = self.caret_of(node.id).is_some();
                let border = if has_caret {
                    hex(0x2e8bff)
                } else {
                    st.border.unwrap_or(hex(0x55555f))
                };
                let rad = st.radius.max(4.0);
                let bw = if has_caret {
                    st.border_width.max(1.5)
                } else {
                    st.border_width
                };
                if bw == 1.0 {
                    self.push_rect(rect, st.bg.unwrap_or(hex(0x1b1b22)), rad, Some(border));
                } else {
                    self.push_rect(rect, st.bg.unwrap_or(hex(0x1b1b22)), rad, None);
                    self.items.push(DisplayItem::Border {
                        rect,
                        color: self.tint(border),
                        radius: rad,
                        width: bw,
                    });
                }
                self.emit_field_text(node, rect);
            }
            Kind::Checkbox => {
                let b = r(rect.x, rect.y + (rect.h - 18.0) / 2.0, 18.0, 18.0);
                let accent = st.border.unwrap_or(st.fg);
                let round = st.radius >= 9.0;
                let rad = st.radius.max(4.0);
                if node.checked {
                    self.push_rect(b, accent, rad, None);
                    let mark =
                        if (accent.r as u32 * 299 + accent.g as u32 * 587 + accent.b as u32 * 114)
                            / 1000
                            > 165
                        {
                            hex(0x111116)
                        } else {
                            Color::WHITE
                        };
                    if round {
                        self.push_rect(r(b.x + 5.0, b.y + 5.0, 8.0, 8.0), mark, 4.0, None);
                    } else {
                        let p0 = Point::new(b.x + 4.5, b.y + 9.2);
                        let p1 = Point::new(b.x + 7.6, b.y + 12.5);
                        let p2 = Point::new(b.x + 13.6, b.y + 5.6);
                        self.items.push(DisplayItem::Line {
                            a: p0,
                            b: p1,
                            width: 2.0,
                            color: self.tint(mark),
                        });
                        self.items.push(DisplayItem::Line {
                            a: p1,
                            b: p2,
                            width: 2.0,
                            color: self.tint(mark),
                        });
                    }
                } else {
                    let outline = st.fg.with_alpha(150);
                    self.push_rect(b, st.bg.unwrap_or(hex(0x2a2a33)), rad, Some(outline));
                }
                let ts = self.text.measure_styled_size(self.interner, node.text, st);
                self.push_text(rect.x + 24.0, rect.y + (rect.h - ts.h) / 2.0, node.text, st);
            }
            Kind::Progress => {
                self.emit_bar(rect, st, node.value);
            }
            Kind::Slider => {
                let tr = r(rect.x, rect.y + (rect.h - 4.0) / 2.0, rect.w, 4.0);
                let fw = self.emit_bar(tr, st, node.value);
                self.push_rect(
                    r(
                        rect.x + fw - 8.0,
                        rect.y + (rect.h - 16.0) / 2.0,
                        16.0,
                        16.0,
                    ),
                    Color::WHITE,
                    8.0,
                    Some(hex(0x888893)),
                );
            }
            Kind::Image => {
                let (dw, dh) = (
                    st.width.map_or(rect.w, |w| w.min(rect.w)),
                    st.height.map_or(rect.h, |h| h.min(rect.h)),
                );
                self.items.push(DisplayItem::Image {
                    rect: r(
                        rect.x + (rect.w - dw) / 2.0,
                        rect.y + (rect.h - dh) / 2.0,
                        dw,
                        dh,
                    ),
                    path: node.text,
                    radius: st.radius,
                    opacity: scale_alpha(255, self.alpha_mul),
                });
            }
            Kind::Custom => match self.customs.and_then(|reg| reg.get(&node.id)) {
                Some(w) => {
                    let start = self.items.len();
                    w.paint(rect, self.items);
                    tint_items(&mut self.items[start..], self.alpha_mul);
                }
                None => self.push_rect(rect, hex(0x55555f), st.radius, st.border),
            },
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_scene(
    arena: &Arena<Node>,
    styles: &StyleTable,
    idx: usize,
    rects: &FastMap<NodeId, Rect>,
    interner: &mut Interner,
    text: &mut TextCache,
    hover: Option<Point>,
    items: &mut Vec<DisplayItem>,
    customs: Option<&WidgetRegistry>,
    viewport: Option<Rect>,
) {
    SceneCtx {
        arena: NodeSlice(arena.as_slice()),
        styles,
        carets: None,
        rects: Some(rects),
        interner,
        text,
        hover,
        items,
        customs,
        viewport,
        alpha_mul: 1.0,
    }
    .walk(idx);
}

/// Walk the laid-out tree into the pooled scene buffer. `ui_state` carries the
/// pointer position so buttons can paint their hover variant.
#[allow(clippy::too_many_arguments)]
pub fn build_scene(
    arena: &Arena<Node>,
    styles: &StyleTable,
    idx: usize,
    rects: &FastMap<NodeId, Rect>,
    interner: &mut Interner,
    text: &mut TextCache,
    hover: Option<Point>,
    items: &mut Vec<DisplayItem>,
) {
    run_scene(
        arena, styles, idx, rects, interner, text, hover, items, None, None,
    );
}
/// `build_scene` with a custom-widget registry (for `Kind::Custom` subtrees).
#[allow(clippy::too_many_arguments)]
pub fn build_scene_ex(
    arena: &Arena<Node>,
    styles: &StyleTable,
    idx: usize,
    rects: &FastMap<NodeId, Rect>,
    interner: &mut Interner,
    text: &mut TextCache,
    hover: Option<Point>,
    items: &mut Vec<DisplayItem>,
    customs: Option<&WidgetRegistry>,
) {
    run_scene(
        arena, styles, idx, rects, interner, text, hover, items, customs, None,
    );
}
/// `build_scene_ex` with viewport culling for nodes confined to their
/// layout rect. Children still recurse so overflowing descendants paint.
#[allow(clippy::too_many_arguments)]
pub fn build_scene_ex_vp(
    arena: &Arena<Node>,
    styles: &StyleTable,
    idx: usize,
    rects: &FastMap<NodeId, Rect>,
    interner: &mut Interner,
    text: &mut TextCache,
    hover: Option<Point>,
    items: &mut Vec<DisplayItem>,
    customs: Option<&WidgetRegistry>,
    viewport: Rect,
) {
    run_scene(
        arena,
        styles,
        idx,
        rects,
        interner,
        text,
        hover,
        items,
        customs,
        Some(viewport),
    );
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_access_trees_reports_added_removed_updated() {
        let mk = |id, label: &str, focused| AccessNode {
            id,
            parent: None,
            role: AccessRole::Button,
            label: String::from(label),
            rect: Rect::new(0.0, 0.0, 40.0, 20.0),
            focused,
            disabled: false,
            focusable: true,
            checked: None,
            checked_mixed: false,
            value: None,
            value_range: None,
            expanded: None,
            selected: None,
            invalid: false,
            required: false,
            live: AccessLive::Off,
        };
        let prev = vec![
            mk(1, "Keep", false),
            mk(2, "Old", false),
            mk(3, "Gone", false),
        ];
        let next = vec![
            mk(1, "Keep", false),
            mk(2, "New", true),
            mk(4, "Added", false),
        ];
        let d = diff_access_trees(&prev, &next);
        assert!(!d.is_empty());
        assert_eq!(d.added.iter().map(|n| n.id).collect::<Vec<_>>(), [4]);
        assert_eq!(d.removed, [3]);
        assert_eq!(d.updated.iter().map(|n| n.id).collect::<Vec<_>>(), [2]);
        assert!(diff_access_trees(&next, &next).is_empty());
    }

    #[test]
    fn inspect_access_at_orders_innermost_first() {
        let outer = AccessNode {
            id: 1,
            parent: None,
            role: AccessRole::Generic,
            label: String::from("Outer"),
            rect: Rect::new(0.0, 0.0, 200.0, 200.0),
            focused: false,
            disabled: false,
            focusable: false,
            checked: None,
            checked_mixed: false,
            value: None,
            value_range: None,
            expanded: None,
            selected: None,
            invalid: false,
            required: false,
            live: AccessLive::Off,
        };
        let inner = AccessNode {
            id: 2,
            parent: Some(1),
            role: AccessRole::Button,
            label: String::from("Inner"),
            rect: Rect::new(20.0, 20.0, 60.0, 30.0),
            focused: false,
            disabled: false,
            focusable: true,
            checked: None,
            checked_mixed: false,
            value: None,
            value_range: None,
            expanded: None,
            selected: None,
            invalid: false,
            required: false,
            live: AccessLive::Off,
        };
        let mut equal_bounds = inner.clone();
        equal_bounds.rect = outer.rect;
        let equal = [outer.clone(), equal_bounds];
        let hits = inspect_access_at(&equal, Point::new(40.0, 30.0));
        assert_eq!(hits.iter().map(|n| n.id).collect::<Vec<_>>(), [2, 1]);

        let nodes = [outer, inner];
        let hits = inspect_access_at(&nodes, Point::new(40.0, 30.0));
        assert_eq!(hits.iter().map(|n| n.id).collect::<Vec<_>>(), [2, 1]);
    }

    #[test]
    fn spatial_index_query_rect_intersects_and_dedups() {
        let mut rects = FastMap::default();
        rects.insert(1, Rect::new(0.0, 0.0, 200.0, 200.0)); // spans multiple cells
        rects.insert(2, Rect::new(100.0, 100.0, 80.0, 80.0));
        rects.insert(3, Rect::new(500.0, 500.0, 40.0, 40.0));
        let ix = SpatialIndex::build(&rects, &[1, 2, 3]);
        let hits = ix.query_rect(Rect::new(50.0, 50.0, 100.0, 100.0), &rects);
        assert_eq!(hits, [2, 1]);
        assert!(ix
            .query_rect(Rect::new(0.0, 0.0, 0.0, 10.0), &rects)
            .is_empty());
    }

    #[test]
    fn spatial_index_handles_thin_and_large_rectangles() {
        let mut rects = FastMap::default();
        let boundary = SpatialIndex::default().cell;
        let thin = Rect::new(boundary, boundary, 0.005, 0.005);
        let area = Rect::new(-1.0e12, -1.0e12, 2.0e12, 2.0e12);
        rects.insert(1, thin);
        rects.insert(2, area);

        let index = SpatialIndex::build(&rects, &[2, 1, 1]);
        assert_eq!(index.query_rect(thin, &rects), [1, 2]);
        assert_eq!(index.query_rect(area, &rects), [1, 2]);
    }

    #[test]
    fn flat_diff_detects_moved_and_changed_lazy_regions() {
        let mut old = Node::new(1, Kind::Container);
        old.hash = 10;
        old.subtree_size = 3;
        let mut new = old.clone();
        let old_rect = Rect::new(6.0, 5.0, 20.0, 10.0);
        let new_rect = Rect::new(8.0, 5.0, 20.0, 10.0);
        let diff = |new_node: &Node, rect| {
            diff_flat(
                &[old_rect],
                core::slice::from_ref(&old),
                core::slice::from_ref(new_node),
                &[rect],
                &[1],
                &[1],
                &[0],
                &[0],
                true,
            )
        };
        assert!(diff(&new, old_rect).is_empty());
        assert_eq!(diff(&new, new_rect).bounds(), old_rect.union(new_rect));

        new.hash = 11;
        assert_eq!(diff(&new, old_rect).bounds(), old_rect);
    }

    struct Cx {
        a: Arena<Node>,
        s: StyleTable,
        i: Interner,
        t: TextCache,
        c: LayoutCache,
    }
    impl Cx {
        fn new() -> Self {
            Self {
                a: Arena::default(),
                s: StyleTable::new(),
                i: Interner::new(),
                t: TextCache::default(),
                c: LayoutCache::default(),
            }
        }
        fn add(&mut self, id: u64, kind: Kind, txt: &str, style: Style) -> usize {
            let mut n = Node::new(id, kind);
            (n.text, n.style) = (self.i.get_or_intern(txt), self.s.intern(style));
            self.a.alloc(n)
        }
        fn push(&mut self, p: usize, c: usize) {
            link_child(&mut self.a, &self.s, p, c);
        }
        fn arr(&mut self, root: usize, rect: Rect) -> FastMap<NodeId, Rect> {
            let (mut r, mut o) = (FastMap::default(), Vec::new());
            arrange(
                &self.a,
                &self.s,
                &self.i,
                &mut self.t,
                &mut self.c,
                root,
                rect,
                &mut r,
                &mut o,
            );
            r
        }
    }

    #[test]
    fn damage_slack_keeps_nearby_regions_apart_and_overflow_merges_the_cheapest_pair() {
        // Two 60x20 value labels 50 px apart: the default merges them into a
        // 60x90 box that resends 3000 unchanged pixels.
        let (top, bottom) = (
            Rect::new(0.0, 0.0, 60.0, 20.0),
            Rect::new(0.0, 70.0, 60.0, 20.0),
        );
        let mut merged = Damage::default();
        merged.add(top);
        merged.add(bottom);
        assert_eq!(merged.rects, [top.union(bottom)]);
        let mut apart = Damage::default();
        apart.add_with_slack(top, 0.0);
        apart.add_with_slack(bottom, 0.0);
        assert_eq!(apart.rects.len(), 2);
        // Touching regions still merge.
        apart.add_with_slack(Rect::new(60.0, 0.0, 10.0, 20.0), 0.0);
        assert_eq!(apart.rects.len(), 2);

        // Nine scattered cells: the two adjacent-column ones on the left merge,
        // the rest stay apart instead of collapsing into the screen's bounds.
        let mut many = Damage::default();
        let mut cells: Vec<Rect> = (0..8)
            .map(|i| Rect::new(100.0 * i as f32, 0.0, 10.0, 10.0))
            .collect();
        cells.push(Rect::new(0.0, 12.0, 10.0, 10.0));
        for &c in &cells {
            many.add_with_slack(c, 0.0);
        }
        assert_eq!(many.rects.len(), 8);
        assert!(
            many.rects.contains(&Rect::new(0.0, 0.0, 10.0, 22.0)),
            "{:?}",
            many.rects
        );
        let painted: f32 = many.rects.iter().map(Rect::area).sum();
        assert_eq!(painted, 9.0 * 100.0 + 20.0);
    }

    #[test]
    fn capture_remaps_out_of_order_children_and_excludes_the_roots_sibling() {
        let mut cx = Cx::new();
        let leaf = cx.add(1, Kind::Label, "leaf", Style::default());
        let last = cx.add(2, Kind::Label, "last", Style::default());
        let first = cx.add(3, Kind::Container, "", Style::default());
        let root = cx.add(4, Kind::Container, "", Style::default());
        let sibling = cx.add(5, Kind::Label, "outside", Style::default());
        cx.push(first, leaf);
        cx.push(root, first);
        cx.push(root, last);
        cx.a.get_mut(root).set_next_sibling(Some(sibling));

        let nodes = capture_subtree(&cx.a, root);
        assert_eq!(nodes.iter().map(|n| n.id).collect::<Vec<_>>(), [4, 3, 1, 2]);
        assert_eq!(nodes[0].next_sibling(), None);
        assert_eq!(nodes[0].first_child(), Some(1));
        assert_eq!(nodes[0].last_child(), Some(3));
        assert_eq!(nodes[1].first_child(), Some(2));
        assert_eq!(nodes[1].last_child(), Some(2));
        assert_eq!(nodes[1].next_sibling(), Some(3));
        assert_eq!(nodes[3].next_sibling(), None);
    }

    #[test]
    fn layout_cache_counts_only_reusable_measurements() {
        let mut cache = LayoutCache::default();
        let key = (1, 2, 3);
        for _ in 0..3 {
            cache.insert(key, Size::new(f32::NAN, 10.0));
        }
        assert!(cache.is_empty());
        assert_eq!(cache.get(key), None);

        let size = Size::new(20.0, 10.0);
        cache.insert(key, size);
        cache.insert(key, Size::new(f32::NAN, 10.0));
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(key), Some(size));
    }

    #[test]
    fn text_size_cache_does_not_count_nan_width_as_a_hit() {
        struct InvalidWidth;
        impl TextSystem for InvalidWidth {
            fn measure(&self, _: &str, _: f32) -> Size {
                Size::new(f32::NAN, 10.0)
            }
        }
        let mut interner = Interner::new();
        let id = interner.get_or_intern("label");
        let mut cache = TextCache::default();
        cache.set_system(alloc::rc::Rc::new(InvalidWidth));
        for _ in 0..3 {
            assert!(cache.measure_size(&interner, id, 14.0).w.is_nan());
        }
        assert!(cache.is_empty());
        assert_eq!(cache.hits, 0);
    }

    #[test]
    fn layout_cache_damage_and_spatial_index() {
        assert!(core::mem::size_of::<Node>() <= 88);
        let (mut cx, r) = (Cx::new(), Rect::new);
        let root = cx.add(
            1,
            Kind::Container,
            "",
            Style::default().row().gap(10.0).size(300.0, 50.0),
        );
        let a = cx.add(2, Kind::Container, "", Style::default().width(50.0));
        let b = cx.add(3, Kind::Container, "", Style::default().grow(1.0));
        cx.push(root, a);
        cx.push(root, b);
        hash_subtree(&mut cx.a, &cx.s, root);
        let rects = cx.arr(root, r(0.0, 0.0, 300.0, 50.0));
        assert_eq!(
            (rects[&2], rects[&3]),
            (r(0.0, 0.0, 50.0, 50.0), r(60.0, 0.0, 240.0, 50.0))
        );
        let hashes: FastMap<_, _> = rects.keys().map(|&id| (id, cx.a.get(root).hash)).collect();
        let old = Retained {
            rects: rects.clone(),
            hashes: hashes.clone(),
            ..Retained::default()
        };
        assert!(diff(&old, &rects, &hashes).is_empty());
        let hb = cx.c.hits;
        let _ = measure(
            &cx.a,
            &cx.s,
            &cx.i,
            &mut cx.t,
            &mut cx.c,
            root,
            Size::new(300.0, 50.0),
        );
        assert!(cx.c.hits > hb);

        let sr: FastMap<_, _> = [
            (1, r(0.0, 0.0, 100.0, 100.0)),
            (2, r(10.0, 10.0, 100.0, 100.0)),
            (3, r(500.0, 500.0, 20.0, 20.0)),
        ]
        .into_iter()
        .collect();
        let ix = SpatialIndex::build(&sr, &[1, 2, 3]);
        assert_eq!(
            (
                ix.query(Point::new(50.0, 50.0), &sr),
                ix.query(Point::new(505.0, 505.0), &sr)
            ),
            (vec![2, 1], vec![3])
        );
        assert!(ix.query(Point::new(300.0, 50.0), &sr).is_empty());
    }

    #[test]
    fn min_max_constraints_and_opacity() {
        let mut cx = Cx::new();
        let root = cx.add(
            1,
            Kind::Container,
            "",
            Style::default().opacity(0.5).size(200.0, 100.0),
        );
        let child = cx.add(
            2,
            Kind::Container,
            "",
            Style::default()
                .bg(Color::rgba(200, 100, 50, 200))
                .min_width(80.0)
                .max_width(120.0)
                .min_height(30.0)
                .max_height(40.0),
        );
        cx.push(root, child);
        hash_subtree(&mut cx.a, &cx.s, root);
        let rects = cx.arr(root, Rect::new(0.0, 0.0, 200.0, 100.0));
        assert_eq!(rects[&2].w, 120.0);
        assert_eq!(rects[&2].h, 30.0);
        let mut items = Vec::new();
        build_scene(
            &cx.a, &cx.s, root, &rects, &mut cx.i, &mut cx.t, None, &mut items,
        );
        let alpha = items.iter().find_map(|it| match it {
            DisplayItem::Rect { color, .. } => Some(color.a),
            _ => None,
        });
        assert_eq!(alpha, Some(100));
    }

    #[test]
    fn fixed_leaf_skips_text_not_custom() {
        use alloc::rc::Rc;
        use core::cell::Cell;
        struct W(Rc<Cell<u32>>);
        impl CustomWidget for W {
            fn measure(&self, _: Size) -> Size {
                self.0.set(self.0.get() + 1);
                Size::ZERO
            }
            fn paint(&self, _: Rect, _: &mut Vec<DisplayItem>) {}
        }
        let mut cx = Cx::new();
        let w = f32::from_bits(0x7fc0_0123);
        let lab = cx.add(1, Kind::Label, "", Style::default().size(w, -0.0));
        let cus = cx.add(2, Kind::Custom, "", Style::default().size(30.0, 40.0));
        hash_subtree(&mut cx.a, &cx.s, lab);
        hash_subtree(&mut cx.a, &cx.s, cus);
        let m = measure(
            &cx.a,
            &cx.s,
            &cx.i,
            &mut cx.t,
            &mut cx.c,
            lab,
            Size::new(100.0, 100.0),
        );
        assert_eq!(
            (m.w.to_bits(), m.h.to_bits(), cx.t.misses, cx.c.is_empty()),
            (w.to_bits(), (-0.0f32).to_bits(), 0, true)
        );
        let (calls, mut regs) = (Rc::new(Cell::new(0)), WidgetRegistry::default());
        regs.insert(2, Box::new(W(calls.clone())));
        assert_eq!(
            measure_ex(
                &cx.a,
                &cx.s,
                &cx.i,
                &mut cx.t,
                &mut cx.c,
                cus,
                Size::new(100.0, 100.0),
                Some(&regs)
            ),
            Size::new(30.0, 40.0)
        );
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn scene_viewport_pruning() {
        let r = Rect::new;
        let mut c2 = Cx::new();
        let bg = |c| Style::default().bg(Color::from_hex(c));
        let (rt, off, on) = (
            c2.add(1, Kind::Container, "", bg(0x111111)),
            c2.add(2, Kind::Container, "", bg(0x222222)),
            c2.add(3, Kind::Container, "", bg(0x333333)),
        );
        let lab = c2.add(4, Kind::Label, "overflow", Style::default());
        c2.push(rt, off);
        c2.push(rt, on);
        c2.push(off, lab);
        let rects: FastMap<_, _> = [
            (1, r(0.0, 0.0, 320.0, 200.0)),
            (2, r(500.0, 0.0, 50.0, 50.0)),
            (3, r(10.0, 10.0, 50.0, 50.0)),
            (4, r(-8.0, 0.0, 0.0, 20.0)),
        ]
        .into_iter()
        .collect();
        let mut out = Vec::new();
        build_scene_ex_vp(
            &c2.a,
            &c2.s,
            rt,
            &rects,
            &mut c2.i,
            &mut c2.t,
            None,
            &mut out,
            None,
            r(0.0, 0.0, 320.0, 200.0),
        );
        assert!(!out.iter().any(
            |i| matches!(i, DisplayItem::Rect { rect, .. } if *rect == r(500.0, 0.0, 50.0, 50.0))
        ));
        assert!(out.iter().any(|i| matches!(i, DisplayItem::Text(_))));
    }
}
