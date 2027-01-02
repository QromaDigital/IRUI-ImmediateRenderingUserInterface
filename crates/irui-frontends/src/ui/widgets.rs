//! Themed widgets built on the core node kinds, plus the floating layer
//! they need: tooltips, combo boxes, menus, tabs, radio buttons, switches,
//! separators, collapsing sections, modal dialogs and drag and drop.
//!
//! Everything here is plain `Ui` methods. Popups, tooltips, modals and drag
//! ghosts go on a *floating layer*: [`Ui::floating`] places a subtree at an
//! absolute window position, above the rest of the frame, kept inside the
//! viewport. While a floating subtree covers a point, clicks there no longer
//! reach the widgets underneath.
//!
//! Widgets that remember things between frames (whether a combo box is
//! open, whether a section is expanded) keep a small per-widget value keyed
//! by the widget's id, so callers only hold their own data.

use super::*;
use crate::widget::Button;
use irui_core::theme::Theme;

/// Persistent scroll offset and measured extents for [`Ui::scroll_area`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollAreaState {
    /// Horizontal scroll offset in logical pixels (`>= 0.0`).
    pub offset_x: f32,
    /// Vertical scroll offset in logical pixels (`>= 0.0`).
    pub offset_y: f32,
    /// Last measured size of the scrollable content container.
    pub content_size: Size,
    /// Last laid-out size of the scroll viewport.
    pub viewport_size: Size,
}

/// Interaction returned by [`Ui::tree_item`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeItemEvent {
    /// No interaction this frame.
    None,
    /// User toggled the expand/collapse chevron.
    Toggled,
    /// User selected the row label.
    Selected,
}

/// Entry rendered by [`Ui::rich_menu`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RichMenuEntry<'a> {
    /// Clickable command item with optional shortcut hint, checkmark, and disabled flag.
    Item {
        /// Display label.
        label: &'a str,
        /// Optional shortcut hint (e.g. `"Ctrl+S"`).
        shortcut: Option<&'a str>,
        /// Optional check state (`Some(true)` shows `[x]`, `Some(false)` shows `[ ]`).
        checked: Option<bool>,
        /// When true, renders muted and ignores clicks.
        disabled: bool,
    },
    /// Visual divider between menu sections.
    Separator,
}

/// An entry in [`Ui::command_palette_grouped`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandEntry<'a> {
    /// Stable command identifier returned when selected.
    pub id: &'a str,
    /// Optional section heading (e.g. `"File"`, `"View"`).
    pub group: &'a str,
    /// Human-readable command label.
    pub label: &'a str,
    /// Optional shortcut hint (e.g. `"Ctrl+S"`).
    pub shortcut: Option<&'a str>,
    /// Whether this command was recently executed (sorted to the top).
    pub recent: bool,
}

impl<'a> CommandEntry<'a> {
    /// Create a grouped command palette entry.
    pub const fn new(
        id: &'a str,
        group: &'a str,
        label: &'a str,
        shortcut: Option<&'a str>,
        recent: bool,
    ) -> Self {
        Self {
            id,
            group,
            label,
            shortcut,
            recent,
        }
    }
}

/// Preferred placement for [`Ui::tooltip_placed`]. Flips to the opposite side
/// when the tooltip would clip outside the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TooltipPlacement {
    /// Above the anchor widget.
    Top,
    /// Below the anchor widget.
    Bottom,
    /// To the left of the anchor widget.
    Left,
    /// To the right of the anchor widget.
    Right,
}

impl TooltipPlacement {
    /// Compute the top-left position for a tooltip of size `tip` anchored to
    /// `anchor` within `viewport`, flipping to the opposite edge if needed.
    pub fn position_for(self, anchor: Rect, tip: Size, viewport: Size, gap: f32) -> Point {
        let place = match self {
            Self::Top if anchor.y - tip.h - gap < 0.0 => Self::Bottom,
            Self::Bottom if anchor.y + anchor.h + tip.h + gap > viewport.h => Self::Top,
            Self::Left if anchor.x - tip.w - gap < 0.0 => Self::Right,
            Self::Right if anchor.x + anchor.w + tip.w + gap > viewport.w => Self::Left,
            other => other,
        };
        let (x, y) = match place {
            Self::Top => (anchor.x + (anchor.w - tip.w) * 0.5, anchor.y - tip.h - gap),
            Self::Bottom => (
                anchor.x + (anchor.w - tip.w) * 0.5,
                anchor.y + anchor.h + gap,
            ),
            Self::Left => (anchor.x - tip.w - gap, anchor.y + (anchor.h - tip.h) * 0.5),
            Self::Right => (
                anchor.x + anchor.w + gap,
                anchor.y + (anchor.h - tip.h) * 0.5,
            ),
        };
        Point::new(
            x.clamp(0.0, (viewport.w - tip.w).max(0.0)),
            y.clamp(0.0, (viewport.h - tip.h).max(0.0)),
        )
    }
}

/// Character class filter for [`Ui::validated_text_input`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFilter {
    /// Allow all characters.
    Any,
    /// Allow only ASCII digits (`'0'..='9'`).
    Digits,
    /// Allow ASCII letters and digits.
    AsciiAlphanumeric,
    /// Allow ASCII letters, digits, `'_'`, `'-'`, and `'.'`.
    Identifier,
}

impl InputFilter {
    /// Return `true` if `ch` is permitted by this filter.
    pub fn allows(self, ch: char) -> bool {
        match self {
            Self::Any => true,
            Self::Digits => ch.is_ascii_digit(),
            Self::AsciiAlphanumeric => ch.is_ascii_alphanumeric(),
            Self::Identifier => ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'),
        }
    }

    /// Filter `raw` to characters allowed by this filter, truncated to
    /// `max_chars` Unicode scalar values if provided.
    pub fn sanitize(self, raw: &str, max_chars: Option<usize>) -> String {
        let iter = raw.chars().filter(|&c| self.allows(c));
        match max_chars {
            Some(limit) => iter.take(limit).collect(),
            None => iter.collect(),
        }
    }
}

/// Interaction returned by [`Ui::split_button`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitButtonEvent {
    /// No button was clicked this frame.
    None,
    /// Primary action segment was clicked.
    Primary,
    /// Dropdown option at the given index was clicked.
    Option(usize),
}

/// Edge from which [`Ui::drawer`] slides into the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetEdge {
    /// Side sheet anchored to the left edge.
    Left,
    /// Side sheet anchored to the right edge.
    Right,
    /// Bottom sheet anchored to the bottom edge.
    Bottom,
}

/// An entry in [`Ui::navigation_rail`] or [`Ui::bottom_nav`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavItem<'a> {
    /// Short icon or glyph text displayed above or before the label.
    pub icon: &'a str,
    /// Accessible destination label.
    pub label: &'a str,
}

impl<'a> NavItem<'a> {
    /// Create a navigation destination item.
    pub const fn new(icon: &'a str, label: &'a str) -> Self {
        Self { icon, label }
    }
}

/// Corner anchor for [`Ui::fab`] (floating action button).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FabCorner {
    /// Bottom-right corner of the viewport.
    BottomRight,
    /// Bottom-left corner of the viewport.
    BottomLeft,
}

/// Visual severity level for [`Ui::toast_with_progress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    /// Neutral informational notice.
    Info,
    /// Positive completion notice.
    Success,
    /// Caution notice.
    Warning,
    /// Error or failure notice.
    Error,
}

/// Outcome returned by [`Ui::toast_with_progress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastResponse {
    /// User did not interact with the toast this frame.
    None,
    /// User clicked the optional action button (e.g. `"Undo"`).
    Action,
    /// User clicked dismiss.
    Dismissed,
}

impl ScrollAreaState {
    /// Maximum horizontal scroll offset based on last measured sizes.
    pub fn max_offset_x(&self) -> f32 {
        (self.content_size.w - self.viewport_size.w).max(0.0)
    }

    /// Maximum vertical scroll offset based on last measured sizes.
    pub fn max_offset_y(&self) -> f32 {
        (self.content_size.h - self.viewport_size.h).max(0.0)
    }

    /// Reset both scroll offsets to the origin.
    pub fn scroll_to_top(&mut self) {
        self.offset_x = 0.0;
        self.offset_y = 0.0;
    }
}

/// Per-app widget state that lives across frames. The `App` swaps it into
/// each frame's `Ui` and back out again.
pub(crate) struct FloatingLayer {
    pub(super) index: usize,
    pub(super) origin: Point,
    pub(super) passthrough: bool,
    // The build stack still includes the owner before the layer is attached
    // to the scene root for absolute positioning.
    #[cfg(feature = "web")]
    pub(super) modal_owner: Option<NodeId>,
}

#[derive(Default)]
pub(crate) struct WidgetState {
    pub(crate) typed_keyboard: FastMap<NodeId, bool>,
    pub(crate) graph_drags: FastMap<NodeId, (u64, Point)>,
    pub(crate) theme: Theme,
    /// Small per-widget memory (open/closed and similar), keyed by id.
    mem: FastMap<NodeId, u64>,
    /// Auto-persisted scroll area state keyed by widget id.
    pub(crate) scroll_areas: FastMap<NodeId, ScrollAreaState>,
    /// Auto-persisted panel widths and split ratios keyed by widget id.
    pub(crate) panel_sizes: FastMap<NodeId, f32>,
    /// Auto-persisted table states keyed by table id.
    pub(crate) table_states: FastMap<NodeId, crate::table::TableState>,
    /// In-progress text of `number_input` fields, keyed by field id.
    pub(crate) number_buffers: FastMap<NodeId, String>,
    /// Drag start (pointer x, value) for `drag_value`, keyed by widget id.
    pub(crate) drag_values: FastMap<NodeId, (f32, f64)>,
    /// Floating subtrees built this frame, in paint order.
    pub(crate) floating: Vec<FloatingLayer>,
    /// Where last frame's floating subtrees ended up, bottom first; a click
    /// inside one doesn't reach the widgets below it.
    pub(crate) prev_floating: Vec<(NodeId, Rect)>,
    /// Active clip bounds from enclosing `scroll_area` containers so clipped-out
    /// children cannot receive hover or clicks outside their viewport.
    pub(super) clip_stack: Vec<Rect>,
    /// Tab-focusable widgets that do not steal text-input focus when clicked.
    pub(crate) passive_focusables: Vec<NodeId>,
    pub(crate) suppress_autofocus: bool,
    /// The floating subtrees being built, outermost first.
    floating_layers: Vec<(NodeId, usize)>,
    pub(super) previous_modal: Option<NodeId>,
    pub(super) modal: Option<NodeId>,
    pub(super) modal_focus: Option<std::ops::Range<usize>>,
    pub(crate) drag: Option<Drag>,
    pub(crate) prev_mouse_down: bool,
    pub(crate) context_menu: Option<ContextMenuState>,
    close_popup: bool,
}

impl WidgetState {
    pub(super) fn active_clip(&self) -> Option<&Rect> {
        let inherited = self.floating_layers.last().map_or(0, |&(_, depth)| depth);
        self.clip_stack.get(inherited..)?.last()
    }

    pub(super) fn input_scope_depths(&self) -> (usize, usize) {
        (self.clip_stack.len(), self.floating_layers.len())
    }

    pub(super) fn restore_input_scopes(&mut self, (clips, layers): (usize, usize)) {
        self.clip_stack.truncate(clips);
        self.floating_layers.truncate(layers);
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ContextMenuState {
    pub(crate) target: NodeId,
    pub(crate) popup_id: NodeId,
    pub(crate) anchor: Point,
    pub(crate) row: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Drag {
    key: u64,
    pub(super) source: NodeId,
    start: Point,
    grab: Point,
    size: Size,
    active: bool,
}

/// Pixels the pointer must travel with the button held before a press on a
/// drag source turns into a drag.
const DRAG_THRESHOLD: f32 = 4.0;
const POPUP_KEY: u64 = 0x504f_5055_5000;
const BODY_KEY: u64 = 0x424f_4459_0000;
const TIP_KEY: u64 = 0x5449_5000;
const CTX_MENU_KEY: u64 = 0x4354_584d_454e;
const VALUE_KEY: u64 = 0x4e55_4d5f_5641;
const GHOST_KEY: u64 = 0x4748_4f53_5400;

pub(super) struct ChevronIcon {
    pub(super) down: bool,
    pub(super) color: Color,
}

impl CustomWidget for ChevronIcon {
    fn measure(&self, _: Size) -> Size {
        Size::new(12.0, 12.0)
    }
    fn damage_key(&self) -> u64 {
        mix_u64(self.color.to_argb() as u64, self.down as u64)
    }
    fn paint(&self, rect: Rect, out: &mut Vec<DisplayItem>) {
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        let d = (rect.w.min(rect.h) * 0.28).max(2.5);
        let w = 1.6;
        if self.down {
            let l = Point::new(cx - d, cy - d * 0.45);
            let m = Point::new(cx, cy + d * 0.55);
            let r = Point::new(cx + d, cy - d * 0.45);
            out.push(DisplayItem::Line {
                a: l,
                b: m,
                width: w,
                color: self.color,
            });
            out.push(DisplayItem::Line {
                a: m,
                b: r,
                width: w,
                color: self.color,
            });
        } else {
            let t = Point::new(cx - d * 0.45, cy - d);
            let m = Point::new(cx + d * 0.55, cy);
            let b = Point::new(cx - d * 0.45, cy + d);
            out.push(DisplayItem::Line {
                a: t,
                b: m,
                width: w,
                color: self.color,
            });
            out.push(DisplayItem::Line {
                a: m,
                b,
                width: w,
                color: self.color,
            });
        }
    }
}

/// Spinning arc for [`Ui::spinner`]: `phase` 0..1 is one full turn. The
/// phase is in the damage key, so the arc only repaints when it advances.
struct SpinnerIcon {
    phase: f32,
    color: Color,
}

impl CustomWidget for SpinnerIcon {
    fn measure(&self, _: Size) -> Size {
        Size::new(16.0, 16.0)
    }
    fn damage_key(&self) -> u64 {
        mix_u64(
            self.color.to_argb() as u64,
            (self.phase.to_bits() as u64) << 32,
        )
    }
    fn paint(&self, rect: Rect, out: &mut Vec<DisplayItem>) {
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        let r = (rect.w.min(rect.h) * 0.5 - 2.0).max(2.0);
        let start = self.phase * std::f32::consts::TAU;
        let span = std::f32::consts::TAU * 0.75;
        let segments = 12;
        let mut prev: Option<Point> = None;
        for i in 0..=segments {
            let a = start + span * (i as f32 / segments as f32);
            let (sin, cos) = a.sin_cos();
            let p = Point::new(cx + cos * r, cy + sin * r);
            if let Some(prev) = prev {
                out.push(DisplayItem::Line {
                    a: prev,
                    b: p,
                    width: 2.5,
                    color: self.color,
                });
            }
            prev = Some(p);
        }
    }
}

/// Moving segment for [`Ui::progress_indeterminate`].
/// Visual style variant for [`Ui::button_variant`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonVariant {
    /// Filled accent button for the primary action.
    #[default]
    Primary,
    /// Raised surface with border for secondary actions.
    Secondary,
    /// Transparent background until hovered for subtle actions.
    Ghost,
    /// Destructive action button tinted with the theme's danger color.
    Danger,
}

/// Three-state value for [`Ui::tri_checkbox`] (e.g. a "select all" control).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheckState {
    /// Nothing selected.
    #[default]
    Unchecked,
    /// Everything selected.
    Checked,
    /// Some (not all) items selected.
    Indeterminate,
}

struct IndeterminateBar {
    phase: f32,
    fill: Color,
    track: Color,
}

impl CustomWidget for IndeterminateBar {
    fn measure(&self, avail: Size) -> Size {
        Size::new(if avail.w > 0.0 { avail.w } else { 160.0 }, 8.0)
    }
    fn damage_key(&self) -> u64 {
        mix_u64(
            self.fill.to_argb() as u64,
            ((self.phase.to_bits() as u64) << 32) | (self.track.to_argb() as u64).rotate_left(20),
        )
    }
    fn paint(&self, rect: Rect, out: &mut Vec<DisplayItem>) {
        let radius = rect.h * 0.5;
        out.push(DisplayItem::Rect {
            rect,
            color: self.track,
            radius,
            border: None,
        });
        let seg_w = rect.w * 0.35;
        let travel = (rect.w + seg_w).max(1.0);
        let x = rect.x - seg_w + self.phase.rem_euclid(1.0) * travel;
        // Clamp the segment to the track so it is clipped at both ends.
        let x0 = x.max(rect.x);
        let x1 = (x + seg_w).min(rect.right());
        if x1 > x0 {
            out.push(DisplayItem::Rect {
                rect: Rect::new(x0, rect.y, x1 - x0, rect.h),
                color: self.fill,
                radius,
                border: None,
            });
        }
    }
}

/// `Some("This field is required")` when `value` is empty or all whitespace,
/// for use with [`Ui::form_field`]'s `error` argument.
pub fn required_error(value: &str) -> Option<&'static str> {
    if value.trim().is_empty() {
        Some("This field is required")
    } else {
        None
    }
}

/// The next entry after `at` (wrapping around) whose label starts with
/// `typed`, case-insensitively.
fn typeahead_target(typed: &str, labels: &[impl AsRef<str>], at: usize) -> Option<usize> {
    let needle = typed.trim();
    if needle.is_empty() || labels.is_empty() {
        return None;
    }
    let needle = needle.to_lowercase();
    let n = labels.len();
    (1..=n).find_map(|offset| {
        let i = (at + offset) % n;
        labels[i]
            .as_ref()
            .to_lowercase()
            .starts_with(&needle)
            .then_some(i)
    })
}

const MENU_COUNT_KEY: u64 = 0x6d65_6e75_636e_7431;
const MENU_ITEM_KEY: u64 = 0x6d65_6e75_6974_6d31;

/// The entry an arrow, Home or End key moves to from `at` among `count`.
/// `across` uses Left and Right and wraps round; otherwise Up and Down stop
/// at the ends.
fn arrow_target(key: Option<KeyAction>, at: usize, count: usize, across: bool) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let at = at.min(last);
    match (key?, across) {
        (KeyAction::Left, true) => Some(if at == 0 { last } else { at - 1 }),
        (KeyAction::Right, true) => Some(if at == last { 0 } else { at + 1 }),
        (KeyAction::Up, false) => Some(at.saturating_sub(1)),
        (KeyAction::Down, false) => Some((at + 1).min(last)),
        (KeyAction::Home, _) => Some(0),
        (KeyAction::End, _) => Some(last),
        _ => None,
    }
}

fn number_step(step: f64) -> f64 {
    if step.is_finite() && step > 0.0 {
        step
    } else {
        1.0
    }
}

/// Snap `value` to the `step` grid anchored at `lo` (or zero if unbounded),
/// clamped to `lo..=hi`.
fn snap_number(value: f64, lo: f64, hi: f64, step: f64) -> f64 {
    if !value.is_finite() {
        return if lo.is_finite() {
            lo
        } else {
            0.0f64.max(lo).min(hi)
        };
    }
    if value <= lo || value >= hi {
        return value.max(lo).min(hi);
    }
    let origin = if lo.is_finite() { lo } else { 0.0 };
    let step = number_step(step);
    let snapped = origin + ((value - origin) / step).round() * step;
    // Overflow in the grid calculation must not turn finite input infinite.
    // Not `clamp`, which panics on a reversed or NaN range.
    (if snapped.is_finite() { snapped } else { value })
        .max(lo)
        .min(hi)
}

/// Decimal places needed to write a grid component (capped at 10), so values
/// print as `0.25` / `2.5` / `3` rather than `0.30000000000000004`.
fn number_decimals(value: f64) -> u32 {
    let value = value.abs();
    (0..=10u32)
        .find(|&d| {
            let scaled = value * 10f64.powi(d as i32);
            (scaled - scaled.round()).abs() < 1e-9
        })
        .unwrap_or(10)
}

fn format_number(value: f64, lo: f64, hi: f64, step: f64, suffix: &str) -> String {
    let value = snap_number(value, lo, hi, step);
    let anchor = if value == hi && hi.is_finite() {
        hi
    } else if lo.is_finite() {
        lo
    } else {
        0.0
    };
    let decimals = number_decimals(step).max(number_decimals(anchor)) as usize;
    format!("{value:.decimals$}{suffix}")
}

impl<M> Ui<'_, M> {
    /// The theme widgets are drawn with this frame.
    pub fn theme(&self) -> &Theme {
        &self.ext.theme
    }

    /// Switch theme. Takes effect for every widget created after this call
    /// and stays in effect for later frames; the `App` repaints the whole
    /// window when the theme changes. Call it at the top of `view` to drive
    /// the theme from your model.
    pub fn set_theme(&mut self, theme: Theme) {
        self.ext.theme = theme;
    }

    pub(crate) fn blocked_by_modal(&self) -> bool {
        self.ext.previous_modal.is_some_and(|modal| {
            !self
                .stack
                .iter()
                .any(|frame| self.arena.get(frame.arena_idx).id == modal)
        })
    }

    pub(super) fn occluded(&self, p: Point) -> bool {
        // Only layers painted above the one being built can cover it. A layer
        // that is new this frame is on top of everything.
        let above = self.ext.floating_layers.last().map_or(0, |(layer, _)| {
            let at = self
                .ext
                .prev_floating
                .iter()
                .position(|(id, _)| id == layer);
            at.map_or(self.ext.prev_floating.len(), |i| i + 1)
        });
        self.blocked_by_modal()
            || self.ext.prev_floating[above..]
                .iter()
                .any(|(_, r)| r.contains(p))
    }

    pub(super) fn mem(&self, id: NodeId) -> u64 {
        self.ext.mem.get(&id).copied().unwrap_or(0)
    }

    pub(super) fn set_mem(&mut self, id: NodeId, v: u64) {
        self.ext.mem.insert(id, v);
    }

    pub(super) fn inside_clip(&self, point: Point) -> bool {
        self.ext
            .active_clip()
            .is_none_or(|clip| clip.contains(point))
    }

    pub(crate) fn hovered_rect(&self, r: Rect) -> bool {
        self.input
            .mouse
            .is_some_and(|m| r.contains(m) && self.inside_clip(m) && !self.occluded(m))
    }

    pub(super) fn released(&self) -> bool {
        self.ext.prev_mouse_down && !self.input.mouse_down
    }

    pub(super) fn key_activated(&mut self, id: NodeId) -> bool {
        let target = self.focus_target == Some(id);
        let focused = self.focus_register_passive(id);
        target
            && focused
            && !self.input.key_repeat
            && matches!(self.input.key, Some(KeyAction::Enter | KeyAction::Space))
    }

    /// A smooth, pixel-level scrollable container for arbitrary content.
    ///
    /// Handles mouse wheel / trackpad scrolling (vertical and horizontal),
    /// clips children to the viewport bounds, prevents clipped-out children
    /// from intercepting clicks, and shows draggable vertical and horizontal
    /// scrollbars whenever the content exceeds the viewport.
    #[track_caller]
    pub fn scroll_area(
        &mut self,
        state: &mut ScrollAreaState,
        style: Style,
        f: impl FnOnce(&mut Self),
    ) {
        self.scroll_area_impl(state, style, true, true, f);
    }

    #[track_caller]
    pub(crate) fn scroll_area_impl<R>(
        &mut self,
        state: &mut ScrollAreaState,
        style: Style,
        enable_x: bool,
        enable_y: bool,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let t = self.ext.theme;
        let outer_id = self.node_id_peek(Kind::Container);
        let top_row_key = mix_u64(outer_id, 0x5343_524f_4c4c_5450);
        let vp_key = mix_u64(outer_id, 0x5343_524f_4c4c_5650);
        let content_key = mix_u64(outer_id, 0x5343_524f_4c4c_4354);
        let track_key = mix_u64(outer_id, 0x5343_524f_4c4c_5452);
        let hrow_key = mix_u64(outer_id, 0x5343_524f_4c4c_4852);
        let htrack_key = mix_u64(outer_id, 0x5343_524f_4c4c_4854);

        // Compute deterministic child ids so we can read previous-frame rects
        // and apply wheel/scrollbar updates before building children.
        let top_row_id = mix_u64(
            mix_u64(outer_id, Kind::Container as u64 + 1),
            top_row_key ^ 0x4b45_795f,
        );
        let vp_id = mix_u64(
            mix_u64(top_row_id, Kind::Container as u64 + 1),
            vp_key ^ 0x4b45_795f,
        );
        let content_id = mix_u64(
            mix_u64(vp_id, Kind::Container as u64 + 1),
            content_key ^ 0x4b45_795f,
        );
        let track_id = mix_u64(
            mix_u64(top_row_id, Kind::Container as u64 + 1),
            track_key ^ 0x4b45_795f,
        );
        let hrow_id = mix_u64(
            mix_u64(outer_id, Kind::Container as u64 + 1),
            hrow_key ^ 0x4b45_795f,
        );
        let htrack_id = mix_u64(
            mix_u64(hrow_id, Kind::Container as u64 + 1),
            htrack_key ^ 0x4b45_795f,
        );

        let prev_vp = self.prev_rect(vp_id);
        let prev_content = self.prev_rect(content_id);
        if let Some(r) = prev_vp {
            state.viewport_size = Size::new(r.w, r.h);
        }
        if let Some(r) = prev_content {
            state.content_size = Size::new(r.w, r.h);
        }

        if enable_y {
            let wy = self.scroll_y_over(outer_id);
            if wy != 0.0 {
                state.offset_y += wy;
            }
        } else {
            state.offset_y = 0.0;
        }
        if enable_x {
            let wx = self.scroll_x_over(outer_id);
            if wx != 0.0 {
                state.offset_x += wx;
            }
        } else {
            state.offset_x = 0.0;
        }

        let max_y = if enable_y { state.max_offset_y() } else { 0.0 };
        let max_x = if enable_x { state.max_offset_x() } else { 0.0 };

        let prev_track = self.prev_rect(track_id);
        if enable_y && max_y > 0.5 {
            if let (Some((m, _)), Some(tr)) = (self.pointer_drag(track_id, prev_track), prev_track)
            {
                let vp_h = state.viewport_size.h.max(1.0);
                let content_h = state.content_size.h.max(vp_h);
                let thumb_h = (vp_h * (vp_h / content_h)).clamp(24.0_f32.min(vp_h * 0.5), vp_h);
                let travel = (tr.h - thumb_h).max(1.0);
                let frac = ((m.y - tr.y - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
                state.offset_y = frac * max_y;
            }
        }
        self.release_capture(track_id);

        let prev_htrack = self.prev_rect(htrack_id);
        if enable_x && max_x > 0.5 {
            if let (Some((m, _)), Some(tr)) =
                (self.pointer_drag(htrack_id, prev_htrack), prev_htrack)
            {
                let vp_w = state.viewport_size.w.max(1.0);
                let content_w = state.content_size.w.max(vp_w);
                let thumb_w = (vp_w * (vp_w / content_w)).clamp(24.0_f32.min(vp_w * 0.5), vp_w);
                let travel = (tr.w - thumb_w).max(1.0);
                let frac = ((m.x - tr.x - thumb_w * 0.5) / travel).clamp(0.0, 1.0);
                state.offset_x = frac * max_x;
            }
        }
        self.release_capture(htrack_id);

        if prev_vp.is_some() && prev_content.is_some() {
            state.offset_y = if enable_y {
                state.offset_y.clamp(0.0, max_y)
            } else {
                0.0
            };
            state.offset_x = if enable_x {
                state.offset_x.clamp(0.0, max_x)
            } else {
                0.0
            };
        } else {
            state.offset_y = if enable_y {
                state.offset_y.max(0.0)
            } else {
                0.0
            };
            state.offset_x = if enable_x {
                state.offset_x.max(0.0)
            } else {
                0.0
            };
        }

        let content_style = Style::default()
            .direction(style.direction)
            .gap(style.gap)
            .padding(style.padding)
            .align(style.align)
            .justify(style.justify);
        let content_style = if let Some(cols) = style.grid_cols {
            content_style.grid_cols(cols)
        } else {
            content_style
        };

        let mut outer_style = style;
        outer_style.direction = Direction::Column;
        outer_style.padding = Edges::ZERO;
        outer_style.gap = 0.0;
        outer_style.grid_cols = None;
        outer_style.align = Align::Stretch;
        outer_style.justify = Justify::Start;
        outer_style.clip = true;

        let bounded_y = outer_style.height.is_some()
            || outer_style.grow > 0.0
            || (enable_y && self.parent_direction() == Direction::Row);
        let offset = Point::new(state.offset_x, state.offset_y);
        let scroll_hash = mix_u64(offset.x.to_bits() as u64, offset.y.to_bits() as u64);
        let show_vbar = enable_y && max_y > 0.5 && state.viewport_size.h > 8.0;
        let show_hbar = enable_x && max_x > 0.5 && state.viewport_size.w > 8.0;

        let mut out = None;
        self.container(outer_style, |ui| {
            ui.next_key = Some(top_row_key);
            let mut top_style = Style::default()
                .row()
                .grow(1.0)
                .align(Align::Stretch)
                .clip();
            if bounded_y {
                top_style = top_style.height(0.0);
            }
            let top_idx = ui.push_node(Kind::Container, "", top_style, 0.0, false);
            debug_assert_eq!(ui.arena.get(top_idx).id, top_row_id);
            ui.push_frame(top_idx);

            ui.next_key = Some(vp_key);
            let vp_idx = ui.push_node(
                Kind::Container,
                "",
                Style::default().width(0.0).grow(1.0).min_width(0.0).clip(),
                0.0,
                false,
            );
            debug_assert_eq!(ui.arena.get(vp_idx).id, vp_id);
            ui.arena.get_mut(vp_idx).custom_hash = scroll_hash;
            ui.set_scroll_offset(vp_id, offset);
            ui.push_frame(vp_idx);

            let pushed_clip = if let Some(vr) = prev_vp {
                let effective = ui
                    .ext
                    .active_clip()
                    .map_or(vr, |parent| parent.intersect(vr));
                ui.ext.clip_stack.push(effective);
                true
            } else {
                false
            };

            ui.next_key = Some(content_key);
            let ct_idx = ui.push_node(Kind::Container, "", content_style, 0.0, false);
            debug_assert_eq!(ui.arena.get(ct_idx).id, content_id);
            ui.push_frame(ct_idx);
            out = Some(f(ui));
            ui.stack.pop();

            if pushed_clip {
                ui.ext.clip_stack.pop();
            }
            ui.stack.pop();

            if show_vbar {
                let vp_h = state.viewport_size.h;
                let content_h = state.content_size.h.max(vp_h);
                let thumb_h = (vp_h * (vp_h / content_h)).clamp(24.0_f32.min(vp_h * 0.5), vp_h);
                let travel = (vp_h - thumb_h).max(0.0);
                let thumb_top = if max_y > 0.0 {
                    (state.offset_y / max_y).clamp(0.0, 1.0) * travel
                } else {
                    0.0
                };
                ui.next_key = Some(track_key);
                let track_style = Style::default()
                    .width(8.0)
                    .padding(Edges {
                        left: 1.0,
                        right: 1.0,
                        top: thumb_top,
                        bottom: 0.0,
                    })
                    .bg(t.track.with_alpha(90))
                    .cursor(CursorIcon::Pointer);
                let track_idx = ui.push_node(Kind::Container, "", track_style, 0.0, false);
                debug_assert_eq!(ui.arena.get(track_idx).id, track_id);
                ui.push_frame(track_idx);
                let thumb_color = if *ui.capture == Some(track_id) {
                    t.accent
                } else {
                    t.border_strong
                };
                ui.spacer(
                    Style::default()
                        .size(6.0, thumb_h)
                        .radius(3.0)
                        .bg(thumb_color),
                );
                ui.stack.pop();
            }
            ui.stack.pop();

            if show_hbar {
                let vp_w = state.viewport_size.w;
                let content_w = state.content_size.w.max(vp_w);
                let thumb_w = (vp_w * (vp_w / content_w)).clamp(24.0_f32.min(vp_w * 0.5), vp_w);
                let travel = (vp_w - thumb_w).max(0.0);
                let thumb_left = if max_x > 0.0 {
                    (state.offset_x / max_x).clamp(0.0, 1.0) * travel
                } else {
                    0.0
                };
                ui.next_key = Some(hrow_key);
                let hrow_idx = ui.push_node(
                    Kind::Container,
                    "",
                    Style::default().row().height(8.0).align(Align::Stretch),
                    0.0,
                    false,
                );
                debug_assert_eq!(ui.arena.get(hrow_idx).id, hrow_id);
                ui.push_frame(hrow_idx);

                ui.next_key = Some(htrack_key);
                let htrack_style = Style::default()
                    .row()
                    .width(0.0)
                    .grow(1.0)
                    .height(8.0)
                    .padding(Edges {
                        left: thumb_left,
                        right: 0.0,
                        top: 1.0,
                        bottom: 1.0,
                    })
                    .bg(t.track.with_alpha(90))
                    .cursor(CursorIcon::Pointer);
                let htrack_idx = ui.push_node(Kind::Container, "", htrack_style, 0.0, false);
                debug_assert_eq!(ui.arena.get(htrack_idx).id, htrack_id);
                ui.push_frame(htrack_idx);
                let thumb_color = if *ui.capture == Some(htrack_id) {
                    t.accent
                } else {
                    t.border_strong
                };
                ui.spacer(
                    Style::default()
                        .size(thumb_w, 6.0)
                        .radius(3.0)
                        .bg(thumb_color),
                );
                ui.stack.pop();

                if show_vbar {
                    ui.spacer(Style::default().size(8.0, 8.0).bg(t.track.with_alpha(90)));
                }
                ui.stack.pop();
            }
        });
        out.expect("scroll_area container runs its closure")
    }

    /// Build `f` on the floating layer with its top-left corner at `pos`
    /// (window coordinates). The subtree is sized to its content (or to
    /// `style`'s width/height), drawn above everything else in the frame and
    /// shifted as needed to stay inside the viewport. Returns its node id.
    ///
    /// A [`Ui::memo`] block that makes a floating subtree reruns every frame.
    #[track_caller]
    pub fn floating(&mut self, pos: Point, style: Style, f: impl FnOnce(&mut Self)) -> NodeId {
        let (_, id) = self.resolve_id(Kind::Container, std::panic::Location::caller(), true);
        let resolved = self.ext.theme.resolve(Kind::Container, style);
        let mut node = Node::new(id, Kind::Container);
        node.style = self.styles.intern(resolved);
        let idx = self.arena.alloc(node);
        self.ext.floating.push(FloatingLayer {
            index: idx,
            origin: pos,
            passthrough: false,
            #[cfg(feature = "web")]
            modal_owner: self
                .ext
                .modal
                .filter(|modal| self.stack.iter().any(|frame| frame.parent_id == *modal)),
        });
        self.push_frame(idx);
        self.ext
            .floating_layers
            .push((id, self.ext.clip_stack.len()));
        f(self);
        self.ext.floating_layers.pop();
        self.stack.pop();
        id
    }

    #[track_caller]
    fn floating_keyed(
        &mut self,
        key: u64,
        pos: Point,
        style: Style,
        f: impl FnOnce(&mut Self),
    ) -> NodeId {
        self.next_key = Some(key);
        self.floating(pos, style, f)
    }

    pub(crate) fn last_node_id(&self) -> Option<NodeId> {
        self.arena
            .get(self.stack.last()?.arena_idx)
            .last_child()
            .map(|c| self.arena.get(c).id)
            .or_else(|| self.signal_column.last_id(self.prev_arena_nodes))
    }

    pub(crate) fn tooltip_for(&mut self, id: NodeId, text: &str) {
        let Some(r) = self.prev_rect(id) else {
            return;
        };
        if self.input.mouse_down || !self.hovered_rect(r) || self.ext.drag.is_some_and(|d| d.active)
        {
            return;
        }
        let t = self.ext.theme;
        let style = Style::default()
            .bg(t.surface_raised)
            .border(t.border)
            .radius(t.radius_sm)
            .shadow(Shadow::soft())
            .padding(Edges::symmetric(8.0, 4.0));
        let at = Point::new(r.x, r.bottom() + t.space_sm);
        let layer = self.ext.floating.len();
        self.floating_keyed(mix_u64(id, TIP_KEY), at, style, |ui| {
            ui.label_styled(text, Style::default().font_size(t.font_size_sm));
        });
        self.ext.floating[layer].passthrough = true;
    }

    /// Show `text` in a tooltip while the pointer rests on the widget made
    /// just before this call.
    ///
    /// ```ignore
    /// ui.button("Save");
    /// ui.tooltip("Write the file to disk (Ctrl+S)");
    /// ```
    pub fn tooltip(&mut self, text: impl AsRef<str>) {
        if let Some(id) = self.last_node_id() {
            self.tooltip_for(id, text.as_ref());
        }
    }

    pub(crate) fn open_context_menu(&mut self, target: NodeId, anchor: Point, row: Option<usize>) {
        self.ext.context_menu = Some(ContextMenuState {
            target,
            popup_id: 0,
            anchor,
            row,
        });
    }

    pub(crate) fn show_context_menu_for(
        &mut self,
        target: NodeId,
        just_opened: bool,
        f: impl FnOnce(Option<usize>, &mut Self),
    ) {
        let Some(cm) = self.ext.context_menu else {
            return;
        };
        if cm.target != target {
            return;
        }
        if !just_opened
            && (self.input.key == Some(KeyAction::Escape)
                || ((self.input.click_edge || self.input.right_click)
                    && (cm.popup_id == 0 || !self.pointer_in(cm.popup_id))))
        {
            self.ext.context_menu = None;
            return;
        }
        let style = self.popup_style().min_width(160.0);
        let mut closed = false;
        let popup = self.floating_keyed(mix_u64(target, CTX_MENU_KEY), cm.anchor, style, |ui| {
            let outer = ui.ext.close_popup;
            ui.ext.close_popup = false;
            f(cm.row, ui);
            closed = ui.ext.close_popup;
            ui.ext.close_popup = outer;
        });
        if closed {
            self.ext.context_menu = None;
        } else if let Some(slot) = self.ext.context_menu.as_mut() {
            if slot.target == target {
                slot.popup_id = popup;
            }
        }
    }

    pub(crate) fn context_menu_for(&mut self, id: NodeId, f: impl FnOnce(&mut Self)) {
        let mut just_opened = false;
        if !self.blocked_by_modal()
            && self.input.right_click
            && self.prev_rect(id).is_some_and(|r| self.hovered_rect(r))
        {
            let anchor = self
                .input
                .mouse
                .or_else(|| self.prev_rect(id).map(|r| Point::new(r.x, r.bottom())))
                .unwrap_or(Point::ZERO);
            self.open_context_menu(id, anchor, None);
            just_opened = true;
        }
        self.show_context_menu_for(id, just_opened, |_, ui| f(ui));
    }

    /// Attach a right-click context menu to the widget made just before this call.
    ///
    /// Use [`Ui::menu_item`] inside `f`; clicking an item, pressing Escape, or
    /// clicking outside dismisses the menu automatically.
    pub fn context_menu(&mut self, f: impl FnOnce(&mut Self)) {
        if let Some(id) = self.last_node_id() {
            self.context_menu_for(id, f);
        }
    }

    /// A thin line between groups: horizontal in a column, vertical in a row.
    #[track_caller]
    pub fn separator(&mut self) {
        let t = self.ext.theme;
        let parent = self.stack.last().expect("ui has a root").arena_idx;
        let s = if self.styles.get(self.arena.get(parent).style).direction == Direction::Row {
            Style::default().width(1.0)
        } else {
            Style::default().height(1.0)
        };
        self.push_node(Kind::Container, "", s.bg(t.border), 0.0, false);
    }

    /// A radio button. Returns true on the frame it is clicked; the caller
    /// decides what "selected" means.
    #[track_caller]
    pub fn radio(&mut self, text: impl AsRef<str>, selected: bool) -> bool {
        self.radio_enabled(text.as_ref(), selected, true)
    }

    /// A radio button that cannot be clicked while `enabled` is false:
    /// greyed out and exported as disabled.
    #[track_caller]
    pub fn radio_enabled(&mut self, text: impl AsRef<str>, selected: bool, enabled: bool) -> bool {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Checkbox);
        // Registers the Tab stop too, so only while enabled.
        let hit = enabled && (self.activated(id) | self.key_activated(id));
        let mut s = Style::default().radius(9.0);
        if !enabled {
            s = s
                .border(t.disabled_fill(t.accent))
                .fg(t.disabled_fill(t.text));
        }
        let idx = self.push_node(Kind::Checkbox, text.as_ref(), s, 0.0, selected);
        self.arena.get_mut(idx).set_disabled(!enabled);
        self.set_access(id, AccessRole::RadioButton, text.as_ref().to_owned());
        self.access_state
            .entry(id)
            .or_default()
            .set_checked(selected);
        if enabled && *self.focus == Some(id) {
            self.focused_control = Some(idx);
        }
        hit
    }

    /// A radio button bound to `current`: selected when `*current == value`,
    /// and clicking it sets `*current = value`. Returns true when it changed.
    #[track_caller]
    pub fn radio_value<T: PartialEq>(
        &mut self,
        current: &mut T,
        value: T,
        text: impl AsRef<str>,
    ) -> bool {
        self.radio_value_enabled(current, value, text.as_ref(), true)
    }

    /// A bound radio button that cannot change `current` while `enabled`
    /// is false.
    #[track_caller]
    pub fn radio_value_enabled<T: PartialEq>(
        &mut self,
        current: &mut T,
        value: T,
        text: impl AsRef<str>,
        enabled: bool,
    ) -> bool {
        let hit = self.radio_enabled(text.as_ref(), *current == value, enabled);
        if hit && *current != value {
            *current = value;
            return true;
        }
        false
    }

    /// An on/off switch with a label. Click it, or focus it and press Space
    /// or Enter. Returns true when it flipped.
    #[track_caller]
    pub fn toggle(&mut self, on: &mut bool, text: impl AsRef<str>) -> bool {
        self.toggle_enabled(on, text.as_ref(), true)
    }

    /// A switch that cannot flip while `enabled` is false: greyed out, out
    /// of the Tab ring, exported as disabled.
    #[track_caller]
    pub fn toggle_enabled(&mut self, on: &mut bool, text: impl AsRef<str>, enabled: bool) -> bool {
        let text = text.as_ref();
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        let hit = enabled && (self.activated(id) | self.key_activated(id));
        if hit {
            *on = !*on;
        }
        let (state, focused) = (*on, *self.focus == Some(id));
        let row = Style::default().row().gap(t.space_md).align(Align::Center);
        self.container(row, |ui| {
            // The row container is this switch's node: mark it disabled so
            // the accessibility tree reports the state.
            let outer = ui.stack.last().expect("ui has a root").arena_idx;
            ui.arena.get_mut(outer).set_disabled(!enabled);
            let track_fill = if state { t.accent } else { t.track };
            let mut track = Style::default()
                .row()
                .size(36.0, 20.0)
                .radius(10.0)
                .padding_all(2.0)
                .bg(if enabled {
                    track_fill
                } else {
                    t.disabled_fill(track_fill)
                })
                .justify(if state { Justify::End } else { Justify::Start });
            if focused && enabled {
                track = track.border(t.focus).border_width(1.5);
            }
            ui.container(track, |ui| {
                ui.spacer(
                    Style::default()
                        .size(16.0, 16.0)
                        .radius(8.0)
                        .bg(Color::WHITE),
                );
            });
            if enabled {
                ui.label(text);
            } else {
                ui.label_styled(text, Style::default().fg(t.disabled_fill(t.text)));
            }
        });
        self.set_access(
            id,
            AccessRole::Switch,
            format!("{text}: {}", if state { "on" } else { "off" }),
        );
        self.access_state.entry(id).or_default().set_checked(state);
        hit
    }

    /// A row of tabs. `selected` is the index of the active tab; clicking
    /// another tab changes it. Returns true when the selection changed.
    #[track_caller]
    pub fn tabs(&mut self, selected: &mut usize, labels: &[impl AsRef<str>]) -> bool {
        self.tabs_enabled(selected, labels, true)
    }

    /// Tabs that cannot change `selected` while `enabled` is false.
    #[track_caller]
    pub fn tabs_enabled(
        &mut self,
        selected: &mut usize,
        labels: &[impl AsRef<str>],
        enabled: bool,
    ) -> bool {
        let t = self.ext.theme;
        let bar_id = self.node_id_peek(Kind::Container);
        let mut changed = false;
        // With a tab focused, the arrows, Home and End move along the bar.
        // The tabs' node ids come from the last frame.
        let tab_id = |i: usize| mix_u64(bar_id, i as u64);
        let count = labels.len();
        let focused_tab = (enabled && self.focus_target.is_some())
            .then(|| (0..count).find(|&i| self.focus_target == Some(self.mem(tab_id(i)))))
            .flatten();
        if let Some(at) = focused_tab {
            if let Some(to) = arrow_target(self.input.key, at, count, true)
                .or_else(|| typeahead_target(&self.input.text, labels, at))
            {
                changed = *selected != to;
                *selected = to;
                let id = self.mem(tab_id(to));
                if id != 0 {
                    self.focus_target = Some(id);
                    *self.focus = Some(id);
                }
            }
        }
        let bar = Style::default()
            .row()
            .gap(2.0)
            .padding_all(3.0)
            .radius(t.radius_md + 2.0)
            .bg(t.surface)
            .border(t.border);
        self.container(bar, |ui| {
            let id = ui.stack.last().expect("tab list container").parent_id;
            ui.set_access(id, AccessRole::TabList, "Tabs");
            for (i, label) in labels.iter().enumerate() {
                let s = if i == *selected {
                    Style::default().bg(t.accent).fg(t.on_accent)
                } else {
                    Style::default().bg(Color::TRANSPARENT).fg(t.text)
                };
                ui.key(i as u64);
                if ui
                    .add(Button::new(label.as_ref()).style(s).enabled(enabled))
                    .clicked()
                    && *selected != i
                {
                    *selected = i;
                    changed = true;
                }
                if let Some(id) = ui.last_node_id() {
                    ui.set_mem(tab_id(i), id);
                    ui.set_access(id, AccessRole::Tab, label.as_ref());
                    ui.set_access_selected(id, i == *selected);
                }
            }
        });
        changed
    }

    /// A tab list with an accessible panel containing the selected tab's content.
    /// The panel is named after the selected tab.
    #[track_caller]
    pub fn tabs_with_panel(
        &mut self,
        selected: &mut usize,
        labels: &[impl AsRef<str>],
        content: impl FnOnce(&mut Self, usize),
    ) -> bool {
        let mut changed = false;
        self.column(Style::default(), |ui| {
            changed = ui.tabs(selected, labels);
            if let Some(label) = labels.get(*selected) {
                ui.container(Style::default(), |ui| {
                    let id = ui.stack.last().expect("tab panel container").parent_id;
                    ui.set_access(id, AccessRole::TabPanel, label.as_ref());
                    content(ui, *selected);
                });
            }
        });
        changed
    }

    /// A header that shows or hides `f` when clicked. Starts open when
    /// `default_open` is true and remembers its state after that. Returns
    /// whether it is open.
    #[track_caller]
    pub fn collapsing(
        &mut self,
        title: impl AsRef<str>,
        default_open: bool,
        f: impl FnOnce(&mut Self),
    ) -> bool {
        let title = title.as_ref();
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        let mut open = match self.mem(id) {
            0 => default_open,
            v => v == 2,
        };
        if self.activated(id) | self.key_activated(id) {
            open = !open;
        }
        let open = self.requested_expansion(id).unwrap_or(open);
        self.set_mem(id, if open { 2 } else { 1 });
        let header = Style::default()
            .row()
            .gap(t.space_md)
            .align(Align::Center)
            .padding(Edges::symmetric(t.space_sm, t.space_sm));
        let header = if *self.focus == Some(id) {
            header.border(t.focus)
        } else {
            header
        };
        self.container(header, |ui| {
            ui.custom(
                Box::new(ChevronIcon {
                    down: open,
                    color: t.text_muted,
                }),
                Style::default(),
            );
            ui.label_styled(title, Style::default().font_size(t.font_size_lg));
        });
        self.set_access(
            id,
            AccessRole::Button,
            format!("{title} ({})", if open { "expanded" } else { "collapsed" }),
        );
        self.set_access_expanded(id, open);
        if open {
            self.next_key = Some(mix_u64(id, BODY_KEY));
            let body = Style::default().gap(t.space_md).padding(Edges {
                left: t.space_lg,
                ..Edges::ZERO
            });
            self.container(body, f);
        }
        open
    }

    /// Shared logic for widgets that open a popup under a trigger.
    /// Returns whether it is open after handling clicks on the trigger and
    /// clicks outside the popup.
    pub(super) fn popup_state(&mut self, id: NodeId) -> bool {
        // The popup's node id, saved when it was last built.
        let popup = self.mem(mix_u64(id, POPUP_KEY));
        let mut open = self.mem(id) == 1;
        let trigger = self.activated(id) | self.key_activated(id);
        if trigger {
            open = !open;
        } else if open
            && (self.input.key == Some(KeyAction::Escape)
                || (self.input.click_edge && !self.pointer_in(popup)))
        {
            open = false;
        }
        let open = self.requested_expansion(id).unwrap_or(open);
        self.set_mem(id, open as u64);
        open
    }

    fn requested_expansion(&self, id: NodeId) -> Option<bool> {
        match self.input.access_value {
            Some((target, AccessValue::Expanded(open)))
                if target == id && !self.blocked_by_modal() =>
            {
                Some(open)
            }
            _ => None,
        }
    }

    fn popup_style(&self) -> Style {
        let t = self.ext.theme;
        Style::default()
            .bg(t.surface_raised)
            .border(t.border)
            .radius(t.radius_md)
            .shadow(Shadow::elevated())
            .padding_all(t.space_sm)
            .gap(2.0)
    }

    pub(super) fn item_style(&self, highlighted: bool) -> Style {
        let t = self.ext.theme;
        let s = Style::default()
            .padding(Edges::symmetric(10.0, 6.0))
            .radius(t.radius_sm)
            .justify(Justify::Start);
        if highlighted {
            s.bg(t.accent).fg(t.on_accent)
        } else {
            s.bg(Color::TRANSPARENT).fg(t.text)
        }
    }

    pub(super) fn popup_below(
        &mut self,
        id: NodeId,
        open: &mut bool,
        min_w: f32,
        f: impl FnOnce(&mut Self, &mut bool),
    ) {
        if *open {
            if let Some(r) = self.prev_rect(id) {
                let style = self.popup_style().width(r.w.max(min_w));
                let at = Point::new(r.x, r.bottom() + self.ext.theme.space_sm);
                let popup = self.floating_keyed(mix_u64(id, POPUP_KEY), at, style, |ui| {
                    f(ui, open);
                });
                self.set_mem(mix_u64(id, POPUP_KEY), popup);
            }
        }
        self.set_mem(id, *open as u64);
    }

    /// A drop-down list. Shows `options[*selected]`; clicking opens the
    /// list, and picking an entry sets `*selected` and closes it. Clicking
    /// anywhere else also closes it. Returns true when the selection
    /// changed.
    #[track_caller]
    pub fn combo_box(&mut self, selected: &mut usize, options: &[impl AsRef<str>]) -> bool {
        self.combo_box_enabled(selected, options, true)
    }

    /// A drop-down list that cannot open while `enabled` is false.
    #[track_caller]
    pub fn combo_box_enabled(
        &mut self,
        selected: &mut usize,
        options: &[impl AsRef<str>],
        enabled: bool,
    ) -> bool {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        let mut open = enabled && self.popup_state(id);
        if !enabled {
            // Forget any open state so re-enabling starts closed, and do
            // not register the trigger in the Tab ring.
            self.set_mem(id, 0);
            open = false;
        }
        let mut changed = false;
        // As in a native drop-down, the arrows change the choice while the
        // field has focus, open or closed.
        if enabled && self.focus_target == Some(id) && !self.blocked_by_modal() {
            if let Some(to) = arrow_target(self.input.key, *selected, options.len(), false)
                .or_else(|| typeahead_target(&self.input.text, options, *selected))
            {
                changed = *selected != to;
                *selected = to;
            }
        }
        let current = options.get(*selected).map_or("", AsRef::as_ref);
        let trigger = Style::default()
            .row()
            .align(Align::Center)
            .gap(t.space_md)
            .padding(Edges::symmetric(10.0, 6.0))
            .radius(t.radius_md)
            .bg(if enabled {
                t.field
            } else {
                t.disabled_fill(t.field)
            })
            .border(if !enabled {
                t.disabled_fill(t.border_strong)
            } else if open || *self.focus == Some(id) {
                t.focus.lerp(t.accent, 0.5)
            } else {
                t.border_strong
            });
        self.container(trigger, |ui| {
            let outer = ui.stack.last().expect("ui has a root").arena_idx;
            ui.arena.get_mut(outer).set_disabled(!enabled);
            ui.label_styled(
                current,
                Style::default().grow(1.0).fg(if enabled {
                    t.text
                } else {
                    t.disabled_fill(t.text)
                }),
            );
            ui.custom(
                Box::new(ChevronIcon {
                    down: true,
                    color: t.text_muted,
                }),
                Style::default(),
            );
        });
        self.set_access(id, AccessRole::ComboBox, current);
        self.set_access_expanded(id, open);
        self.popup_below(id, &mut open, 0.0, |ui, open| {
            for (i, opt) in options.iter().enumerate() {
                ui.key(i as u64);
                let s = ui.item_style(i == *selected);
                if ui.add(Button::new(opt.as_ref()).style(s)).clicked() {
                    changed |= *selected != i;
                    *selected = i;
                    *open = false;
                }
            }
        });
        changed
    }

    /// A button that opens a menu built by `f`. Use [`Ui::menu_item`] inside
    /// `f`; clicking an item closes the menu. Returns whether it is open.
    #[track_caller]
    pub fn menu_button(&mut self, text: impl AsRef<str>, f: impl FnOnce(&mut Self)) -> bool {
        let text = text.as_ref();
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        let mut open = self.popup_state(id);
        let trigger = Style::default()
            .padding(Edges::symmetric(10.0, 6.0))
            .radius(t.radius_md)
            .bg(if open {
                t.surface_raised
            } else {
                Color::TRANSPARENT
            })
            .border(if *self.focus == Some(id) {
                t.focus
            } else {
                Color::TRANSPARENT
            });
        self.container(trigger, |ui| ui.label(text));
        self.set_access(id, AccessRole::Menu, text);
        self.set_access_expanded(id, open);
        // Arrow/Home/End move focus across the enabled items recorded last frame.
        if open && !self.blocked_by_modal() {
            let count = self.mem(mix_u64(id, MENU_COUNT_KEY)) as usize;
            if count > 0 {
                let cur = (0..count).find(|&i| {
                    self.focus_target == Some(self.mem(mix_u64(id, MENU_ITEM_KEY ^ i as u64)))
                });
                let target_idx = match (cur, self.input.key) {
                    (Some(at), k) => arrow_target(k, at, count, false),
                    (None, Some(KeyAction::Down | KeyAction::Home))
                        if self.focus_target.is_none() || self.focus_target == Some(id) =>
                    {
                        Some(0)
                    }
                    (None, Some(KeyAction::Up | KeyAction::End))
                        if self.focus_target.is_none() || self.focus_target == Some(id) =>
                    {
                        Some(count - 1)
                    }
                    _ => None,
                };
                if let Some(to) = target_idx {
                    let item_id = self.mem(mix_u64(id, MENU_ITEM_KEY ^ to as u64));
                    if item_id != 0 {
                        self.focus_target = Some(item_id);
                        *self.focus = Some(item_id);
                    }
                }
            }
        }
        self.popup_below(id, &mut open, 160.0, |ui, open| {
            let outer = ui.ext.close_popup;
            ui.ext.close_popup = false;
            let focus_start = ui.focusables.len();
            f(ui);
            let count = ui.focusables.len().saturating_sub(focus_start);
            ui.set_mem(mix_u64(id, MENU_COUNT_KEY), count as u64);
            for i in 0..count {
                let item_id = ui.focusables[focus_start + i];
                ui.set_mem(mix_u64(id, MENU_ITEM_KEY ^ i as u64), item_id);
            }
            *open &= !ui.ext.close_popup;
            ui.ext.close_popup = outer;
        });
        open
    }

    /// An entry in a [`Ui::menu_button`] or [`Ui::context_menu`] menu. Returns
    /// true when clicked, and closes the menu.
    #[track_caller]
    pub fn menu_item(&mut self, text: impl AsRef<str>) -> bool {
        self.menu_item_enabled(text.as_ref(), true)
    }

    /// A menu entry that cannot be picked while `enabled` is false (and so
    /// does not close the menu).
    #[track_caller]
    pub fn menu_item_enabled(&mut self, text: impl AsRef<str>, enabled: bool) -> bool {
        let t = self.ext.theme;
        let mut s = self.item_style(false);
        if !enabled {
            s = s.fg(t.disabled_fill(t.text));
        }
        let hit = self
            .add(Button::new(text.as_ref()).style(s).enabled(enabled))
            .clicked();
        if let Some(mid) = self.last_node_id() {
            self.set_access(mid, AccessRole::MenuItem, text.as_ref());
        }
        if hit {
            self.ext.close_popup = true;
        }
        hit
    }

    /// A modal dialog: a window titled `title`, centered over a dimmed
    /// backdrop that blocks clicks to everything else. Show it while your
    /// model says it is open; close it from a button inside `f`.
    #[track_caller]
    pub fn modal(&mut self, title: impl AsRef<str>, f: impl FnOnce(&mut Self)) {
        let title = title.as_ref();
        let t = self.ext.theme;
        let vp = self.viewport.unwrap_or(Size::new(800.0, 600.0));
        let backdrop = Style::default()
            .size(vp.w, vp.h)
            .bg(t.scrim)
            .align(Align::Center)
            .justify(Justify::Center);
        let key = fnv1a(0x6d6f_6461_6c00, title.as_bytes());
        self.floating_keyed(key, Point::ZERO, backdrop, |ui| {
            let modal = ui.stack.last().map(|f| f.parent_id);
            ui.ext.modal = modal;
            if let Some(id) = modal {
                ui.set_access(id, AccessRole::Dialog, title);
            }
            let start = ui.focusables.len();
            let win = Style::default()
                .bg(t.surface)
                .border(t.border)
                .radius(t.radius_lg)
                .shadow(Shadow::elevated())
                .width((vp.w - 2.0 * t.space_lg).min(420.0));
            ui.window(title, win, f);
            if ui.ext.modal == modal {
                ui.ext.modal_focus = Some(start..ui.focusables.len());
            }
        });
    }

    /// Make `f` draggable, carrying `key` as its payload. While a drag is
    /// under way a translucent ghost follows the pointer. Returns true while
    /// this source is being dragged. Pair with [`Ui::drop_target`].
    #[track_caller]
    pub fn drag_source(&mut self, key: u64, style: Style, f: impl FnOnce(&mut Self)) -> bool {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        if let (Some(r), Some(m)) = (self.prev_rect(id), self.input.mouse) {
            if self.clicked_rect(r) {
                self.ext.drag = Some(Drag {
                    key,
                    source: id,
                    start: m,
                    grab: Point::new(m.x - r.x, m.y - r.y),
                    size: Size::new(r.w, r.h),
                    active: false,
                });
            }
        }
        let mut dragging = false;
        if let (Some(d), Some(m)) = (self.ext.drag.as_mut(), self.input.mouse) {
            if d.source == id && self.input.mouse_down {
                let moved = (m.x - d.start.x).abs().max((m.y - d.start.y).abs());
                d.active |= moved >= DRAG_THRESHOLD;
                dragging = d.active;
            }
        }
        let mut style = if dragging {
            style.border(t.accent)
        } else {
            style
        };
        style.cursor.get_or_insert(if dragging {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        });
        self.container(style, f);
        if dragging {
            let d = self.ext.drag.expect("drag is set while dragging");
            let m = self.input.mouse.unwrap_or(d.start);
            let ghost = Style::default()
                .size(d.size.w, d.size.h)
                .radius(t.radius_md)
                .shadow(Shadow::soft())
                .bg(t.accent.with_alpha(70))
                .border(t.accent);
            let at = Point::new(m.x - d.grab.x, m.y - d.grab.y);
            let layer = self.ext.floating.len();
            self.floating_keyed(mix_u64(id, GHOST_KEY), at, ghost, |_| {});
            self.ext.floating[layer].passthrough = true;
        }
        dragging
    }

    pub(super) fn pointer_in_drop_region(&self, id: NodeId) -> bool {
        // The drag ghost is a pass-through layer, so occlusion only counts
        // layers that can block input.
        self.prev_rect(id)
            .is_some_and(|rect| self.hovered_rect(rect))
    }

    /// A place to drop what a [`Ui::drag_source`] carries. Highlights while
    /// a drag hovers over it and returns the payload key on the frame the
    /// button is released over it.
    #[track_caller]
    pub fn drop_target(&mut self, style: Style, f: impl FnOnce(&mut Self)) -> Option<u64> {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        let drag = self.ext.drag.filter(|d| d.active);
        let over = drag.is_some() && self.pointer_in_drop_region(id);
        let style = if over {
            style.border(t.accent).bg(t.accent.with_alpha(40))
        } else {
            style
        };
        self.container(style, f);
        drag.filter(|_| over && self.released()).map(|d| d.key)
    }

    /// The payload key of the drag in progress, if any.
    pub fn dragging(&self) -> Option<u64> {
        self.ext.drag.filter(|d| d.active).map(|d| d.key)
    }

    /// A labelled form field: `label` (with a danger `*` when `required`),
    /// then your control built by `f`, then `error` in the danger color or,
    /// failing that, `help` in muted text. Pass
    /// `Some(required_error(&value).unwrap_or(""))` filtering as needed, or
    /// any `Option<&str>` you computed from your validation. It is read
    /// before `f` runs, so on the frame a value changes it still shows the
    /// previous frame's verdict and clears on the next frame.
    ///
    /// ```ignore
    /// ui.form_field("Email", Some("We never share it"), email_error, true, |ui| {
    ///     ui.text_input(&mut m.email, "you@example.com", Style::default());
    /// });
    /// ```
    #[track_caller]
    pub fn form_field(
        &mut self,
        label: impl AsRef<str>,
        help: Option<&str>,
        error: Option<&str>,
        required: bool,
        f: impl FnOnce(&mut Self),
    ) {
        let t = self.ext.theme;
        let label = label.as_ref();
        let col = Style::default().gap(t.space_sm);
        self.column(col, |ui| {
            ui.row(Style::default().gap(2.0).align(Align::Center), |ui| {
                let fg = if error.is_some() { t.danger } else { t.text };
                ui.label_styled(label, Style::default().fg(fg));
                if required {
                    ui.label_styled("*", Style::default().fg(t.danger));
                }
            });
            f(ui);
            if let Some(error) = error {
                ui.label_styled(
                    error,
                    Style::default().fg(t.danger).font_size(t.font_size_sm),
                );
            } else if let Some(help) = help {
                ui.label_styled(
                    help,
                    Style::default().fg(t.text_muted).font_size(t.font_size_sm),
                );
            }
        });
    }

    /// A numeric text field over `*value` with `[-]`/`[+]` stepper buttons:
    /// typing parses on change (invalid intermediate text like `""` or
    /// `"-"` is kept while focused and never assigned), button clicks and
    /// external changes reformat the field to the `step` grid clamped to
    /// `min..=max`, including bounds that fall between steps. `suffix`
    /// (e.g. `"kg"`) is drawn after the field.
    /// Returns `true` when `*value` changed.
    #[track_caller]
    pub fn number_input(
        &mut self,
        value: &mut f64,
        min: f64,
        max: f64,
        step: f64,
        suffix: &str,
        style: Style,
    ) -> bool {
        let (lo, hi) = (min.min(max), min.max(max));
        let step = number_step(step);
        let id = self.node_id_peek(Kind::TextInput);
        // The stored text holds only while the value is the one it was made
        // for; a value the app has changed since is shown afresh.
        let seen = mix_u64(id, VALUE_KEY);
        let unchanged = self.mem(seen) == value.to_bits();
        let mut buf = self
            .ext
            .number_buffers
            .remove(&id)
            .filter(|_| unchanged)
            .unwrap_or_else(|| format_number(*value, lo, hi, step, ""));
        let mut changed = false;
        let mut text_changed = false;
        let mut stepped = false;
        let mut input = None;
        let t = self.ext.theme;
        self.row(
            Style::default().row().gap(t.space_sm).align(Align::Center),
            |ui| {
                let btn = Style::default().padding(Edges::symmetric(10.0, 4.0));
                if ui.add(Button::new("-").style(btn.clone())).clicked() {
                    let nv = snap_number(*value - step, lo, hi, step);
                    if nv != *value {
                        *value = nv;
                        changed = true;
                        stepped = true;
                    }
                }
                text_changed = ui.text_input(&mut buf, "", style);
                // The field's own id, which is not `id`: it sits in this row.
                input = ui.last_node_id();
                if ui.add(Button::new("+").style(btn)).clicked() {
                    let nv = snap_number(*value + step, lo, hi, step);
                    if nv != *value {
                        *value = nv;
                        changed = true;
                        stepped = true;
                    }
                }
                if !suffix.is_empty() {
                    ui.label(suffix);
                }
            },
        );
        if text_changed {
            if let Ok(parsed) = buf.trim().parse::<f64>() {
                if parsed.is_finite() {
                    let nv = snap_number(parsed, lo, hi, step);
                    if nv != *value {
                        *value = nv;
                        changed = true;
                    }
                }
            }
        }
        // While the field has focus, leave a half-typed "-" or "1." alone.
        let typing = input.is_some() && *self.focus == input;
        if stepped || (!text_changed && !typing) {
            buf = format_number(*value, lo, hi, step, "");
        }
        self.ext.number_buffers.insert(id, buf);
        self.set_mem(seen, value.to_bits());
        changed
    }

    /// A scrub-to-change numeric readout: drag horizontally (4 px per
    /// `step`), or focus it (Tab) and use arrow keys (`Home`/`End` jump to
    /// the ends). Values snap to the `step` grid clamped to `min..=max`.
    /// Returns `true` when `*value` changed.
    #[track_caller]
    pub fn drag_value(
        &mut self,
        value: &mut f64,
        min: f64,
        max: f64,
        step: f64,
        suffix: &str,
        style: Style,
    ) -> bool {
        self.drag_value_enabled(value, min, max, step, suffix, style, true)
    }

    /// A [`drag_value`](Self::drag_value) that cannot change while
    /// `enabled` is false.
    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    pub fn drag_value_enabled(
        &mut self,
        value: &mut f64,
        min: f64,
        max: f64,
        step: f64,
        suffix: &str,
        style: Style,
        enabled: bool,
    ) -> bool {
        let (lo, hi) = (min.min(max), min.max(max));
        let step = number_step(step);
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        let focused = enabled && self.focus_register_passive(id);
        let mut changed = false;
        if enabled {
            if let Some((target, AccessValue::Number(requested))) = self.input.access_value {
                if target == id && requested.is_finite() && !self.blocked_by_modal() {
                    let next = snap_number(requested, lo, hi, step);
                    if next != *value {
                        *value = next;
                        changed = true;
                    }
                }
            }
            if self.focus_target == Some(id) && focused {
                let target = match self.input.key {
                    Some(KeyAction::Right | KeyAction::Up) => Some(*value + step),
                    Some(KeyAction::Left | KeyAction::Down) => Some(*value - step),
                    Some(KeyAction::Home) => Some(lo),
                    Some(KeyAction::End) => Some(hi),
                    _ => None,
                };
                if let Some(nv) = target.map(|v| snap_number(v, lo, hi, step)) {
                    if nv != *value {
                        *value = nv;
                        changed = true;
                    }
                }
            }
            match self.pointer_drag(id, self.prev_rect(id)) {
                Some((m, false)) => {
                    self.ext.drag_values.insert(id, (m.x, *value));
                }
                Some((m, true)) => {
                    if let Some(&(start_x, start_value)) = self.ext.drag_values.get(&id) {
                        let steps = f64::from(((m.x - start_x) / 4.0).round());
                        let nv = snap_number(start_value + steps * step, lo, hi, step);
                        if nv != *value {
                            *value = nv;
                            changed = true;
                        }
                    }
                }
                None => {}
            }
            self.release_capture(id);
        }
        let text = format_number(*value, lo, hi, step, suffix);
        let mut field = Style::default()
            .row()
            .align(Align::Center)
            .padding(Edges::symmetric(10.0, 6.0))
            .radius(t.radius_md)
            .bg(if enabled {
                style.bg.unwrap_or(t.field)
            } else {
                t.disabled_fill(style.bg.unwrap_or(t.field))
            })
            .border(if enabled {
                if focused {
                    t.focus
                } else {
                    style.border.unwrap_or(t.border_strong)
                }
            } else {
                t.disabled_fill(style.border.unwrap_or(t.border_strong))
            });
        if enabled {
            field = field.cursor(CursorIcon::EwResize);
        }
        self.container(field, |ui| {
            let outer = ui.stack.last().expect("ui has a root").arena_idx;
            ui.arena.get_mut(outer).set_disabled(!enabled);
            ui.label_styled(
                text.as_str(),
                Style::default().fg(if enabled {
                    if style.fg == Style::DEFAULT_FG {
                        t.text
                    } else {
                        style.fg
                    }
                } else {
                    t.disabled_fill(t.text)
                }),
            );
        });
        self.set_access(id, AccessRole::Slider, text);
        self.access_numeric
            .insert(id, (snap_number(*value, lo, hi, step), lo, hi, step));
        changed
    }

    /// A spinning arc showing unbounded work. `phase` is 0..1 for one full
    /// turn; advance it from your own timer/signal and wake the app at frame
    /// rate while it runs (a static phase draws a static arc and the app
    /// still sleeps when idle). `style.fg` picks the arc color (theme accent
    /// by default); `style` width/height size it, defaulting to 16x16.
    #[track_caller]
    pub fn spinner(&mut self, phase: f64, style: Style) {
        let t = self.ext.theme;
        let color = if style.fg == Style::DEFAULT_FG {
            t.accent
        } else {
            style.fg
        };
        let phase = if phase.is_finite() {
            phase.rem_euclid(1.0) as f32
        } else {
            0.0
        };
        self.custom(Box::new(SpinnerIcon { phase, color }), style);
        self.set_access(
            self.last_node_id().expect("spinner node"),
            AccessRole::ProgressBar,
            "Working",
        );
    }

    /// An indeterminate progress bar: a segment sweeps the track as `phase`
    /// advances 0..1 (advance it from your own timer/signal; see
    /// [`spinner`](Self::spinner)). Width comes from `style` (default 160),
    /// height is 8.
    #[track_caller]
    pub fn progress_indeterminate(&mut self, phase: f64, style: Style) {
        let t = self.ext.theme;
        let fill = style.bg.unwrap_or(t.accent);
        let track = style.border.unwrap_or(t.track);
        let phase = if phase.is_finite() {
            phase.rem_euclid(1.0) as f32
        } else {
            0.0
        };
        let width = style.width.unwrap_or(160.0);
        let style = style.width(width);
        self.custom(Box::new(IndeterminateBar { phase, fill, track }), style);
        self.set_access(
            self.last_node_id().expect("progress node"),
            AccessRole::ProgressBar,
            "Working",
        );
    }

    /// Render a single indented tree row with an optional disclosure toggle
    /// (`has_children`) and selection highlight.
    #[track_caller]
    pub fn tree_item(
        &mut self,
        depth: usize,
        label: &str,
        expanded: &mut bool,
        selected: bool,
        has_children: bool,
    ) -> TreeItemEvent {
        let t = self.ext.theme;
        let indent = (depth.min(8) as f32) * t.space_lg;
        let mut ev = TreeItemEvent::None;
        self.row(
            Style::default()
                .direction(Direction::Row)
                .gap(t.space_sm)
                .align(Align::Center)
                .padding(Edges {
                    top: 2.0,
                    right: t.space_sm,
                    bottom: 2.0,
                    left: t.space_sm + indent,
                })
                .bg(if selected {
                    t.surface_raised
                } else {
                    Color::rgba(0, 0, 0, 0)
                }),
            |ui| {
                if has_children {
                    let glyph = if *expanded { "v" } else { ">" };
                    if ui
                        .add(
                            Button::new(glyph).style(
                                Style::default()
                                    .bg(Color::rgba(0, 0, 0, 0))
                                    .fg(t.text_muted)
                                    .padding(Edges::symmetric(4.0, 2.0)),
                            ),
                        )
                        .clicked()
                    {
                        *expanded = !*expanded;
                        ev = TreeItemEvent::Toggled;
                    }
                    if let Some(id) = ui.last_node_id() {
                        ui.set_access(id, AccessRole::Button, format!("Toggle {label}"));
                    }
                }
                if ui
                    .add(
                        Button::new(label).style(
                            Style::default()
                                .bg(Color::rgba(0, 0, 0, 0))
                                .fg(if selected { t.accent } else { t.text })
                                .padding(Edges::symmetric(4.0, 2.0)),
                        ),
                    )
                    .clicked()
                {
                    ev = TreeItemEvent::Selected;
                }
            },
        );
        ev
    }

    /// Rounded placeholder box shown while an image is loading or unavailable,
    /// exposing `alt` to accessibility tools.
    #[track_caller]
    pub fn image_placeholder(&mut self, width: f32, height: f32, alt: &str, radius: f32) {
        let t = self.ext.theme;
        self.container(
            Style::default()
                .size(width.max(0.0), height.max(0.0))
                .bg(t.surface_raised)
                .border(t.border)
                .radius(radius.max(0.0))
                .align(Align::Center)
                .justify(Justify::Center),
            |ui| {
                ui.label_styled(alt, Style::default().fg(t.text_muted));
            },
        );
        if let Some(id) = self.last_node_id() {
            self.set_access(id, AccessRole::Generic, alt);
        }
    }

    /// Snap a scroll `offset` to the nearest multiple of `step`, clamped to
    /// `0.0..=max_offset`.
    pub fn snap_scroll_offset(offset: f32, step: f32, max_offset: f32) -> f32 {
        let max_o = if max_offset.is_finite() {
            max_offset.max(0.0)
        } else {
            0.0
        };
        if offset.is_nan() {
            return 0.0;
        }
        if !step.is_finite() || step <= 0.0 || !offset.is_finite() {
            return offset.clamp(0.0, max_o);
        }
        ((offset / step).round() * step).clamp(0.0, max_o)
    }

    /// A lightweight pull-to-refresh / reload status bar. Shows `label` while
    /// `refreshing` is true, or a clickable `"Refresh"` button otherwise.
    /// Returns `true` when the user triggers a refresh.
    #[track_caller]
    pub fn refresh_bar(&mut self, refreshing: bool, label: &str) -> bool {
        let t = self.ext.theme;
        let mut triggered = false;
        self.row(
            Style::default()
                .direction(Direction::Row)
                .gap(t.space_sm)
                .align(Align::Center)
                .justify(Justify::Center)
                .padding(Edges::symmetric(t.space_md, t.space_sm))
                .bg(t.surface),
            |ui| {
                if refreshing {
                    ui.label_styled(label, Style::default().fg(t.text_muted));
                } else if ui
                    .add(
                        Button::new("Refresh").style(
                            Style::default()
                                .bg(t.surface_raised)
                                .fg(t.text)
                                .border(t.border)
                                .radius(t.radius_sm)
                                .padding(Edges::symmetric(t.space_md, t.space_sm)),
                        ),
                    )
                    .clicked()
                {
                    triggered = true;
                }
            },
        );
        triggered
    }

    /// Render a vertical menu supporting checkable items, shortcut hints,
    /// disabled items, and separators. Returns the index of the activated
    /// entry in `entries`, if any.
    #[track_caller]
    pub fn rich_menu(&mut self, entries: &[RichMenuEntry<'_>]) -> Option<usize> {
        let t = self.ext.theme;
        let mut clicked = None;
        self.column(
            Style::default()
                .direction(Direction::Column)
                .gap(2.0)
                .padding(Edges::all(t.space_sm))
                .bg(t.surface_raised)
                .border(t.border_strong)
                .radius(t.radius_md)
                .shadow(Shadow::elevated()),
            |ui| {
                for (i, entry) in entries.iter().enumerate() {
                    match entry {
                        RichMenuEntry::Separator => {
                            ui.separator();
                        }
                        RichMenuEntry::Item {
                            label,
                            shortcut,
                            checked,
                            disabled,
                        } => {
                            let prefix = match checked {
                                Some(true) => "[x] ",
                                Some(false) => "[ ] ",
                                None => "",
                            };
                            let text = match shortcut {
                                Some(sc) => format!("{prefix}{label}  [{sc}]"),
                                None => format!("{prefix}{label}"),
                            };
                            let fg = if *disabled { t.text_muted } else { t.text };
                            if ui
                                .add(
                                    Button::new(text).enabled(!*disabled).style(
                                        Style::default()
                                            .bg(t.surface_raised)
                                            .fg(fg)
                                            .radius(t.radius_sm)
                                            .padding(Edges::symmetric(t.space_md, t.space_sm)),
                                    ),
                                )
                                .clicked()
                                && !*disabled
                            {
                                clicked = Some(i);
                            }
                        }
                    }
                }
            },
        );
        clicked
    }

    /// Arrange `count` items into rows of `columns` cells separated by `gap`.
    #[track_caller]
    pub fn flow_grid(
        &mut self,
        columns: usize,
        count: usize,
        gap: f32,
        mut cell: impl FnMut(&mut Self, usize),
    ) {
        let cols = columns.max(1);
        let mut idx = 0;
        self.column(
            Style::default().direction(Direction::Column).gap(gap),
            |ui| {
                while idx < count {
                    let end = (idx + cols).min(count);
                    ui.row(Style::default().direction(Direction::Row).gap(gap), |ui| {
                        while idx < end {
                            cell(ui, idx);
                            idx += 1;
                        }
                    });
                }
            },
        );
    }

    /// A grouped command palette with case-insensitive filtering, recents
    /// promoted to the top, and right-aligned shortcut hints. Returns the
    /// chosen command `id` when clicked.
    #[track_caller]
    pub fn command_palette_grouped<'b>(
        &mut self,
        query: &mut String,
        entries: &[CommandEntry<'b>],
    ) -> Option<&'b str> {
        let t = self.ext.theme;
        let q = query.trim().to_ascii_lowercase();
        let mut matched: Vec<&CommandEntry<'b>> = entries
            .iter()
            .filter(|e| {
                q.is_empty()
                    || e.label.to_ascii_lowercase().contains(&q)
                    || e.group.to_ascii_lowercase().contains(&q)
            })
            .collect();
        matched.sort_by_key(|e| (!e.recent, e.group));

        let mut picked: Option<&'b str> = None;
        self.column(
            Style::default()
                .direction(Direction::Column)
                .gap(t.space_sm)
                .padding(Edges::all(t.space_md))
                .bg(t.surface_raised)
                .border(t.border_strong)
                .radius(t.radius_md)
                .shadow(Shadow::elevated()),
            |ui| {
                ui.text_input(
                    query,
                    "Type a command...",
                    Style::default()
                        .bg(t.field)
                        .fg(t.text)
                        .border(t.border_strong)
                        .radius(t.radius_sm)
                        .padding(Edges::symmetric(t.space_md, t.space_sm)),
                );
                let mut last_group: Option<&str> = None;
                for entry in matched {
                    let heading = if entry.recent { "Recent" } else { entry.group };
                    if last_group != Some(heading) && !heading.is_empty() {
                        ui.label_styled(heading, Style::default().fg(t.text_muted));
                        last_group = Some(heading);
                    }
                    let text = match entry.shortcut {
                        Some(sc) => format!("{}  [{}]", entry.label, sc),
                        None => entry.label.to_string(),
                    };
                    if ui
                        .add(
                            Button::new(text).style(
                                Style::default()
                                    .bg(t.surface)
                                    .fg(t.text)
                                    .border(t.border)
                                    .radius(t.radius_sm)
                                    .padding(Edges::symmetric(t.space_md, t.space_sm)),
                            ),
                        )
                        .clicked()
                    {
                        picked = Some(entry.id);
                    }
                }
            },
        );
        picked
    }

    /// A clickable hyperlink button styled with the theme's accent color and
    /// pointer cursor. Returns `true` when activated; the caller decides how
    /// to open `url`.
    #[track_caller]
    pub fn hyperlink(&mut self, label: &str, url: &str) -> bool {
        let t = self.ext.theme;
        let style = Style::default()
            .bg(Color::rgba(0, 0, 0, 0))
            .fg(t.accent)
            .padding(Edges::symmetric(2.0, 2.0))
            .cursor(CursorIcon::Pointer);
        let clicked = self.add(Button::new(label).style(style)).clicked();
        if let Some(id) = self.last_node_id() {
            self.set_access(id, AccessRole::Button, format!("{label} ({url})"));
        }
        clicked
    }

    /// A container whose height is derived from `width / ratio` (clamping
    /// invalid or non-positive ratios to `1.0`).
    #[track_caller]
    pub fn aspect_box(&mut self, width: f32, ratio: f32, style: Style, f: impl FnOnce(&mut Self)) {
        let safe_ratio = if ratio.is_finite() && ratio > 0.0 {
            ratio
        } else {
            1.0
        };
        let safe_width = if width.is_finite() && width > 0.0 {
            width
        } else {
            0.0
        };
        self.container(style.size(safe_width, safe_width / safe_ratio), f);
    }

    /// Place an arbitrary overlay subtree at `pos` on the floating layer.
    #[track_caller]
    pub fn positioned_overlay(
        &mut self,
        key: u64,
        pos: Point,
        style: Style,
        f: impl FnOnce(&mut Self),
    ) {
        self.floating_keyed(key, pos, style, f);
    }

    /// An anchored popover triggered by a button labeled `trigger`. When
    /// `*open` is true, renders `f` inside a floating surface below the trigger
    /// and closes on Escape or clicking the trigger again. Returns `true` while
    /// open.
    #[track_caller]
    pub fn popover(&mut self, open: &mut bool, trigger: &str, f: impl FnOnce(&mut Self)) -> bool {
        let t = self.ext.theme;
        if self
            .add(
                Button::new(trigger).style(
                    Style::default()
                        .bg(if *open { t.accent } else { t.surface_raised })
                        .fg(if *open { t.on_accent } else { t.text })
                        .border(if *open { t.accent } else { t.border })
                        .radius(t.radius_sm)
                        .padding(Edges::symmetric(t.space_md, t.space_sm)),
                ),
            )
            .clicked()
        {
            *open = !*open;
        }
        let anchor_id = self.last_node_id();
        if *open && self.input.key == Some(KeyAction::Escape) {
            *open = false;
        }
        if *open {
            let vp = self.viewport.unwrap_or(Size::new(800.0, 600.0));
            let anchor = anchor_id
                .and_then(|id| self.prev_rect(id))
                .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
            let pos = Point::new(
                anchor.x.clamp(0.0, (vp.w - 160.0).max(0.0)),
                (anchor.y + anchor.h + t.space_sm).clamp(0.0, (vp.h - 40.0).max(0.0)),
            );
            let key = fnv1a(0x706f_706f_7665, trigger.as_bytes());
            self.floating_keyed(
                key,
                pos,
                Style::default()
                    .bg(t.surface_raised)
                    .border(t.border_strong)
                    .radius(t.radius_md)
                    .shadow(Shadow::elevated())
                    .padding(Edges::all(t.space_md)),
                f,
            );
        }
        *open
    }

    /// Show a floating tooltip with automatic edge-flipping `placement` when
    /// the widget added immediately before this call is hovered OR has keyboard
    /// focus.
    #[track_caller]
    pub fn tooltip_placed(&mut self, text: &str, placement: TooltipPlacement) {
        let Some(id) = self.last_node_id() else {
            return;
        };
        let Some(anchor) = self.prev_rect(id) else {
            return;
        };
        let hovered = self.input.mouse.is_some_and(|m| anchor.contains(m));
        let focused = *self.focus == Some(id);
        if !hovered && !focused {
            return;
        }
        let t = self.ext.theme;
        let vp = self.viewport.unwrap_or(Size::new(800.0, 600.0));
        let est = Size::new(
            (text.chars().count() as f32 * 8.0 + 2.0 * t.space_md).max(40.0),
            t.font_size + 2.0 * t.space_sm,
        );
        let pos = placement.position_for(anchor, est, vp, t.space_sm);
        let key = fnv1a(0x7469_705f_706c, text.as_bytes()) ^ id;
        self.floating_keyed(
            key,
            pos,
            Style::default()
                .bg(t.surface_raised)
                .border(t.border_strong)
                .radius(t.radius_sm)
                .shadow(Shadow::soft())
                .padding(Edges::symmetric(t.space_md, t.space_sm)),
            |ui| {
                ui.label_styled(text, Style::default().fg(t.text));
            },
        );
    }

    /// A text input enforcing a character-class [`InputFilter`], optional
    /// maximum length (in characters), and an inline validator hook returning
    /// `Err(message)` when invalid. An existing value stays intact until the
    /// user edits the field. Returns `true` if `value` changed.
    #[track_caller]
    pub fn validated_text_input(
        &mut self,
        value: &mut String,
        placeholder: &str,
        filter: InputFilter,
        max_chars: Option<usize>,
        validate: impl FnOnce(&str) -> Result<(), &'static str>,
    ) -> bool {
        let t = self.ext.theme;
        let mut changed = false;
        let conforms = value
            .chars()
            .enumerate()
            .all(|(index, ch)| filter.allows(ch) && max_chars.is_none_or(|limit| index < limit));
        let error = validate(value)
            .err()
            .or((!conforms).then_some("Edit this value to meet the character and length limits"));
        let border = if error.is_some() {
            t.danger
        } else {
            t.border_strong
        };
        let mut next = value.clone();
        self.column(
            Style::default()
                .direction(Direction::Column)
                .gap(t.space_sm),
            |ui| {
                let input_changed = ui.text_input(
                    &mut next,
                    placeholder,
                    Style::default()
                        .bg(t.field)
                        .fg(t.text)
                        .border(border)
                        .radius(t.radius_sm)
                        .padding(Edges::symmetric(t.space_md, t.space_sm)),
                );
                if input_changed {
                    let sanitized = filter.sanitize(&next, max_chars);
                    if sanitized != *value {
                        *value = sanitized;
                        changed = true;
                    }
                }
                if let Some(msg) = error {
                    ui.label_styled(msg, Style::default().fg(t.danger));
                }
            },
        );
        changed
    }

    /// A split button with a primary action and a dropdown toggle showing
    /// `options` when `*open` is true.
    #[track_caller]
    pub fn split_button(
        &mut self,
        open: &mut bool,
        primary: &str,
        options: &[impl AsRef<str>],
    ) -> SplitButtonEvent {
        let t = self.ext.theme;
        let mut ev = SplitButtonEvent::None;
        self.column(
            Style::default().direction(Direction::Column).gap(2.0),
            |ui| {
                ui.row(Style::default().direction(Direction::Row).gap(1.0), |ui| {
                    if ui
                        .add(
                            Button::new(primary).style(
                                Style::default()
                                    .bg(t.accent)
                                    .fg(t.on_accent)
                                    .radius(t.radius_sm)
                                    .padding(Edges::symmetric(t.space_md, t.space_sm)),
                            ),
                        )
                        .clicked()
                    {
                        ev = SplitButtonEvent::Primary;
                        *open = false;
                    }
                    if ui
                        .add(
                            Button::new("v").style(
                                Style::default()
                                    .bg(t.accent)
                                    .fg(t.on_accent)
                                    .radius(t.radius_sm)
                                    .padding(Edges::symmetric(t.space_sm, t.space_sm)),
                            ),
                        )
                        .clicked()
                    {
                        *open = !*open;
                    }
                    if let Some(id) = ui.last_node_id() {
                        ui.set_access(id, AccessRole::Button, format!("{primary} options"));
                    }
                });
                if *open {
                    if ui.input.key == Some(KeyAction::Escape) {
                        *open = false;
                    } else {
                        ui.column(
                            Style::default()
                                .direction(Direction::Column)
                                .gap(2.0)
                                .padding(Edges::all(t.space_sm))
                                .bg(t.surface_raised)
                                .border(t.border)
                                .radius(t.radius_sm)
                                .shadow(Shadow::soft()),
                            |ui| {
                                for (i, opt) in options.iter().enumerate() {
                                    if ui
                                        .add(
                                            Button::new(opt.as_ref()).style(
                                                Style::default()
                                                    .bg(t.surface_raised)
                                                    .fg(t.text)
                                                    .radius(t.radius_sm)
                                                    .padding(Edges::symmetric(
                                                        t.space_md, t.space_sm,
                                                    )),
                                            ),
                                        )
                                        .clicked()
                                    {
                                        ev = SplitButtonEvent::Option(i);
                                        *open = false;
                                    }
                                }
                            },
                        );
                    }
                }
            },
        );
        ev
    }

    /// A compact horizontal group of action buttons. Returns the index of the
    /// button clicked this frame, if any.
    #[track_caller]
    pub fn button_group(&mut self, labels: &[impl AsRef<str>]) -> Option<usize> {
        let t = self.ext.theme;
        let mut clicked = None;
        self.row(
            Style::default()
                .direction(Direction::Row)
                .gap(1.0)
                .padding(Edges::all(1.0))
                .bg(t.border)
                .radius(t.radius_sm),
            |ui| {
                for (i, label) in labels.iter().enumerate() {
                    if ui
                        .add(
                            Button::new(label.as_ref()).style(
                                Style::default()
                                    .bg(t.surface_raised)
                                    .fg(t.text)
                                    .padding(Edges::symmetric(t.space_md, t.space_sm)),
                            ),
                        )
                        .clicked()
                    {
                        clicked = Some(i);
                    }
                }
            },
        );
        clicked
    }

    /// A drawer / side sheet / bottom sheet anchored to `edge` over a dimmed
    /// scrim. Renders while `*open` is true; pressing Escape or clicking its
    /// close button sets `*open = false` and returns `true`.
    #[track_caller]
    pub fn drawer(
        &mut self,
        open: &mut bool,
        edge: SheetEdge,
        title: &str,
        size: f32,
        f: impl FnOnce(&mut Self),
    ) -> bool {
        if !*open {
            return false;
        }
        let t = self.ext.theme;
        let vp = self.viewport.unwrap_or(Size::new(800.0, 600.0));
        let mut closed = self.input.key == Some(KeyAction::Escape);
        let (justify, align, sheet_style) = match edge {
            SheetEdge::Left => (
                Justify::Start,
                Align::Stretch,
                Style::default()
                    .width(size.max(0.0).min(vp.w))
                    .height(vp.h)
                    .bg(t.surface)
                    .border(t.border)
                    .shadow(Shadow::elevated()),
            ),
            SheetEdge::Right => (
                Justify::End,
                Align::Stretch,
                Style::default()
                    .width(size.max(0.0).min(vp.w))
                    .height(vp.h)
                    .bg(t.surface)
                    .border(t.border)
                    .shadow(Shadow::elevated()),
            ),
            SheetEdge::Bottom => (
                Justify::End,
                Align::Stretch,
                Style::default()
                    .width(vp.w)
                    .height(size.max(0.0).min(vp.h))
                    .bg(t.surface)
                    .border(t.border)
                    .shadow(Shadow::elevated()),
            ),
        };
        let backdrop = Style::default()
            .direction(if edge == SheetEdge::Bottom {
                Direction::Column
            } else {
                Direction::Row
            })
            .size(vp.w, vp.h)
            .bg(t.scrim)
            .justify(justify)
            .align(align);
        let key = fnv1a(0x6472_6177_6572, title.as_bytes());
        self.floating_keyed(key, Point::ZERO, backdrop, |ui| {
            let modal = ui.stack.last().map(|fr| fr.parent_id);
            ui.ext.modal = modal;
            let start = ui.focusables.len();
            ui.column(
                sheet_style
                    .direction(Direction::Column)
                    .gap(t.space_sm)
                    .padding(Edges::all(t.space_md)),
                |ui| {
                    ui.row(
                        Style::default()
                            .direction(Direction::Row)
                            .align(Align::Center)
                            .justify(Justify::SpaceBetween),
                        |ui| {
                            ui.label_styled(title, Style::default().fg(t.text));
                            if ui
                                .add(
                                    Button::new("Close").style(
                                        Style::default()
                                            .bg(t.surface_raised)
                                            .fg(t.text_muted)
                                            .border(t.border)
                                            .radius(t.radius_sm)
                                            .padding(Edges::symmetric(t.space_sm, t.space_sm)),
                                    ),
                                )
                                .clicked()
                            {
                                closed = true;
                            }
                        },
                    );
                    f(ui);
                },
            );
            if ui.ext.modal == modal {
                ui.ext.modal_focus = Some(start..ui.focusables.len());
            }
        });
        if closed {
            *open = false;
        }
        closed
    }

    /// A vertical navigation rail for top-level app destinations. Returns
    /// `true` when the user selects a different destination.
    #[track_caller]
    pub fn navigation_rail(&mut self, selected: &mut usize, items: &[NavItem<'_>]) -> bool {
        let t = self.ext.theme;
        let mut changed = false;
        self.column(
            Style::default()
                .direction(Direction::Column)
                .gap(t.space_sm)
                .padding(Edges::all(t.space_sm))
                .bg(t.surface)
                .border(t.border)
                .width(88.0),
            |ui| {
                for (i, item) in items.iter().enumerate() {
                    let active = i == *selected;
                    let text = if item.icon.is_empty() {
                        item.label.to_string()
                    } else {
                        format!("{} {}", item.icon, item.label)
                    };
                    let style = Style::default()
                        .bg(if active { t.accent } else { t.surface })
                        .fg(if active { t.on_accent } else { t.text })
                        .radius(t.radius_md)
                        .padding(Edges::symmetric(t.space_sm, t.space_sm));
                    if ui.add(Button::new(text).style(style)).clicked() && !active {
                        *selected = i;
                        changed = true;
                    }
                    if let Some(id) = ui.last_node_id() {
                        ui.set_access(id, AccessRole::Button, item.label);
                    }
                }
            },
        );
        changed
    }

    /// A horizontal bottom navigation bar for top-level app destinations.
    /// Returns `true` when the user selects a different destination.
    #[track_caller]
    pub fn bottom_nav(&mut self, selected: &mut usize, items: &[NavItem<'_>]) -> bool {
        let t = self.ext.theme;
        let mut changed = false;
        self.row(
            Style::default()
                .direction(Direction::Row)
                .gap(t.space_sm)
                .padding(Edges::all(t.space_sm))
                .bg(t.surface)
                .border(t.border)
                .justify(Justify::SpaceBetween),
            |ui| {
                for (i, item) in items.iter().enumerate() {
                    let active = i == *selected;
                    let text = if item.icon.is_empty() {
                        item.label.to_string()
                    } else {
                        format!("{} {}", item.icon, item.label)
                    };
                    let style = Style::default()
                        .bg(if active { t.accent } else { t.surface })
                        .fg(if active { t.on_accent } else { t.text })
                        .radius(t.radius_md)
                        .padding(Edges::symmetric(t.space_md, t.space_sm));
                    if ui.add(Button::new(text).style(style)).clicked() && !active {
                        *selected = i;
                        changed = true;
                    }
                    if let Some(id) = ui.last_node_id() {
                        ui.set_access(id, AccessRole::Button, item.label);
                    }
                }
            },
        );
        changed
    }

    /// A floating action button anchored to `corner` of the viewport. Returns
    /// `true` when clicked.
    #[track_caller]
    pub fn fab(&mut self, label: &str, corner: FabCorner) -> bool {
        let t = self.ext.theme;
        let vp = self.viewport.unwrap_or(Size::new(800.0, 600.0));
        let size = 48.0;
        let pos = match corner {
            FabCorner::BottomRight => Point::new(
                (vp.w - size - t.space_lg).max(0.0),
                (vp.h - size - t.space_lg).max(0.0),
            ),
            FabCorner::BottomLeft => Point::new(t.space_lg, (vp.h - size - t.space_lg).max(0.0)),
        };
        let mut clicked = false;
        let key = fnv1a(0x6661_6200, label.as_bytes());
        self.floating_keyed(key, pos, Style::default(), |ui| {
            let style = Style::default()
                .size(size, size)
                .bg(t.accent)
                .fg(t.on_accent)
                .radius(size * 0.5)
                .shadow(Shadow::elevated())
                .align(Align::Center)
                .justify(Justify::Center);
            if ui.add(Button::new(label).style(style)).clicked() {
                clicked = true;
            }
        });
        clicked
    }

    /// A single-action alert modal dialog with Escape dismissal.
    ///
    /// Renders only while `*open` is true. Clicking `ok_label` or pressing
    /// Escape sets `*open = false` and returns `true`.
    #[track_caller]
    pub fn alert_dialog(
        &mut self,
        open: &mut bool,
        title: &str,
        message: &str,
        ok_label: &str,
    ) -> bool {
        if !*open {
            return false;
        }
        let t = self.ext.theme;
        let mut acknowledged = false;
        if self.input.key == Some(KeyAction::Escape) {
            acknowledged = true;
        }
        self.modal(title, |ui| {
            ui.column(
                Style::default()
                    .direction(Direction::Column)
                    .gap(t.space_md)
                    .padding(Edges::all(t.space_md)),
                |ui| {
                    ui.label_styled(message, Style::default().fg(t.text));
                    ui.row(
                        Style::default()
                            .direction(Direction::Row)
                            .justify(Justify::End),
                        |ui| {
                            if ui
                                .add(
                                    Button::new(ok_label).style(
                                        Style::default()
                                            .bg(t.accent)
                                            .fg(t.on_accent)
                                            .radius(t.radius_sm)
                                            .padding(Edges::symmetric(t.space_lg, t.space_sm)),
                                    ),
                                )
                                .clicked()
                            {
                                acknowledged = true;
                            }
                        },
                    );
                },
            );
        });
        if acknowledged {
            *open = false;
        }
        acknowledged
    }

    /// A toast notification with a countdown progress bar, optional action
    /// button (e.g. `"Undo"`), and dismiss button.
    #[track_caller]
    pub fn toast_with_progress(
        &mut self,
        message: &str,
        level: ToastLevel,
        remaining_secs: f32,
        total_secs: f32,
        action_label: Option<&str>,
    ) -> ToastResponse {
        let t = self.ext.theme;
        let accent = match level {
            ToastLevel::Info => t.accent,
            ToastLevel::Success => t.success,
            ToastLevel::Warning => t.warning,
            ToastLevel::Error => t.danger,
        };
        let ratio = if total_secs.is_finite() && total_secs > 0.0 && remaining_secs.is_finite() {
            (remaining_secs / total_secs).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut response = ToastResponse::None;
        self.column(
            Style::default()
                .direction(Direction::Column)
                .gap(t.space_sm)
                .padding(Edges::all(t.space_md))
                .bg(t.surface_raised)
                .border(accent)
                .radius(t.radius_md)
                .shadow(Shadow::soft()),
            |ui| {
                ui.row(
                    Style::default()
                        .direction(Direction::Row)
                        .gap(t.space_md)
                        .align(Align::Center)
                        .justify(Justify::SpaceBetween),
                    |ui| {
                        ui.label_styled(message, Style::default().fg(t.text));
                        ui.row(
                            Style::default()
                                .direction(Direction::Row)
                                .gap(t.space_sm)
                                .align(Align::Center),
                            |ui| {
                                if let Some(label) = action_label {
                                    if ui
                                        .add(
                                            Button::new(label).style(
                                                Style::default()
                                                    .bg(accent)
                                                    .fg(t.on_accent)
                                                    .radius(t.radius_sm)
                                                    .padding(Edges::symmetric(
                                                        t.space_md, t.space_sm,
                                                    )),
                                            ),
                                        )
                                        .clicked()
                                    {
                                        response = ToastResponse::Action;
                                    }
                                }
                                if ui
                                    .add(
                                        Button::new("Dismiss").style(
                                            Style::default()
                                                .bg(t.surface)
                                                .fg(t.text_muted)
                                                .border(t.border)
                                                .radius(t.radius_sm)
                                                .padding(Edges::symmetric(t.space_sm, t.space_sm)),
                                        ),
                                    )
                                    .clicked()
                                {
                                    response = ToastResponse::Dismissed;
                                }
                            },
                        );
                    },
                );
                ui.progress(
                    ratio as f64,
                    Style::default()
                        .width(240.0)
                        .height(4.0)
                        .bg(accent)
                        .border(t.track),
                );
                if let Some(id) = ui.last_node_id() {
                    ui.set_access(id, AccessRole::ProgressBar, "Time remaining");
                }
            },
        );
        response
    }

    /// A segmented group of mutually exclusive toggle buttons. Returns `true`
    /// when the user picks a different option.
    #[track_caller]
    pub fn toggle_group(&mut self, selected: &mut usize, labels: &[impl AsRef<str>]) -> bool {
        let t = self.ext.theme;
        let mut changed = false;
        self.row(
            Style::default()
                .direction(Direction::Row)
                .gap(t.space_sm)
                .align(Align::Center),
            |ui| {
                for (i, label) in labels.iter().enumerate() {
                    let active = i == *selected;
                    let bg = if active { t.accent } else { t.surface_raised };
                    let fg = if active { t.on_accent } else { t.text };
                    let style = Style::default()
                        .bg(bg)
                        .fg(fg)
                        .border(if active { t.accent } else { t.border })
                        .radius(t.radius_sm)
                        .padding(Edges::symmetric(t.space_md, t.space_sm));
                    if ui.add(Button::new(label.as_ref()).style(style)).clicked() && !active {
                        *selected = i;
                        changed = true;
                    }
                }
            },
        );
        changed
    }

    /// Dual-list shuttle control ("transfer list"). Clicking an item moves it
    /// to the opposite column; `>>` and `<<` move all items at once. Returns
    /// `true` when either list changed.
    #[track_caller]
    pub fn transfer_list(
        &mut self,
        left: &mut Vec<String>,
        right: &mut Vec<String>,
        left_title: &str,
        right_title: &str,
    ) -> bool {
        let t = self.ext.theme;
        let mut move_from_left: Option<usize> = None;
        let mut move_from_right: Option<usize> = None;
        let mut move_all_right = false;
        let mut move_all_left = false;
        self.row(
            Style::default()
                .direction(Direction::Row)
                .gap(t.space_md)
                .align(Align::Start),
            |ui| {
                ui.column(
                    Style::default()
                        .direction(Direction::Column)
                        .gap(t.space_sm)
                        .padding(Edges::all(t.space_sm))
                        .bg(t.surface)
                        .border(t.border)
                        .radius(t.radius_md),
                    |ui| {
                        ui.label_styled(left_title, Style::default().fg(t.text_muted));
                        for (i, item) in left.iter().enumerate() {
                            if ui
                                .add(
                                    Button::new(item).style(
                                        Style::default()
                                            .bg(t.surface_raised)
                                            .fg(t.text)
                                            .border(t.border)
                                            .padding(Edges::symmetric(t.space_md, t.space_sm)),
                                    ),
                                )
                                .clicked()
                            {
                                move_from_left = Some(i);
                            }
                        }
                    },
                );
                ui.column(
                    Style::default()
                        .direction(Direction::Column)
                        .gap(t.space_sm)
                        .justify(Justify::Center),
                    |ui| {
                        if ui
                            .add(
                                Button::new(">>").style(
                                    Style::default()
                                        .bg(t.surface_raised)
                                        .fg(t.text)
                                        .border(t.border),
                                ),
                            )
                            .clicked()
                        {
                            move_all_right = true;
                        }
                        if ui
                            .add(
                                Button::new("<<").style(
                                    Style::default()
                                        .bg(t.surface_raised)
                                        .fg(t.text)
                                        .border(t.border),
                                ),
                            )
                            .clicked()
                        {
                            move_all_left = true;
                        }
                    },
                );
                ui.column(
                    Style::default()
                        .direction(Direction::Column)
                        .gap(t.space_sm)
                        .padding(Edges::all(t.space_sm))
                        .bg(t.surface)
                        .border(t.border)
                        .radius(t.radius_md),
                    |ui| {
                        ui.label_styled(right_title, Style::default().fg(t.text_muted));
                        for (i, item) in right.iter().enumerate() {
                            if ui
                                .add(
                                    Button::new(item).style(
                                        Style::default()
                                            .bg(t.surface_raised)
                                            .fg(t.text)
                                            .border(t.border)
                                            .padding(Edges::symmetric(t.space_md, t.space_sm)),
                                    ),
                                )
                                .clicked()
                            {
                                move_from_right = Some(i);
                            }
                        }
                    },
                );
            },
        );
        let mut changed = false;
        if move_all_right && !left.is_empty() {
            right.append(left);
            changed = true;
        } else if move_all_left && !right.is_empty() {
            left.append(right);
            changed = true;
        } else if let Some(i) = move_from_left {
            right.push(left.remove(i));
            changed = true;
        } else if let Some(i) = move_from_right {
            left.push(right.remove(i));
            changed = true;
        }
        changed
    }

    /// Before/after comparison slider whose `split` stays in `0.0..=1.0`.
    /// Returns `true` when the user moves the split.
    #[track_caller]
    pub fn before_after_slider(
        &mut self,
        split: &mut f64,
        before_label: &str,
        after_label: &str,
    ) -> bool {
        let t = self.ext.theme;
        let clamped = if split.is_finite() {
            split.clamp(0.0, 1.0)
        } else {
            0.5
        };
        *split = clamped;
        let mut changed = false;
        self.column(
            Style::default()
                .direction(Direction::Column)
                .gap(t.space_sm)
                .padding(Edges::all(t.space_sm))
                .bg(t.surface)
                .border(t.border)
                .radius(t.radius_md),
            |ui| {
                ui.row(
                    Style::default()
                        .direction(Direction::Row)
                        .justify(Justify::SpaceBetween),
                    |ui| {
                        ui.label_styled(
                            format!("{before_label} ({}%)", (clamped * 100.0).round() as i32),
                            Style::default().fg(t.text),
                        );
                        ui.label_styled(
                            format!(
                                "{after_label} ({}%)",
                                ((1.0 - clamped) * 100.0).round() as i32
                            ),
                            Style::default().fg(t.text_muted),
                        );
                    },
                );
                let (moved, next) = ui.slider(*split, Style::default().width(200.0));
                if moved {
                    *split = next.clamp(0.0, 1.0);
                    changed = true;
                }
            },
        );
        changed
    }

    /// Indented table-of-contents outline of `(depth, title)` headings.
    /// Returns `true` when the user clicks a different heading.
    #[track_caller]
    pub fn toc_outline(
        &mut self,
        headings: &[(usize, impl AsRef<str>)],
        active: &mut usize,
    ) -> bool {
        let t = self.ext.theme;
        let mut changed = false;
        self.column(
            Style::default()
                .direction(Direction::Column)
                .gap(t.space_sm),
            |ui| {
                for (i, (depth, title)) in headings.iter().enumerate() {
                    let is_active = i == *active;
                    let indent = (*depth).min(6) as f32 * t.space_lg;
                    let style = Style::default()
                        .bg(if is_active {
                            t.surface_raised
                        } else {
                            Color::rgba(0, 0, 0, 0)
                        })
                        .fg(if is_active { t.accent } else { t.text })
                        .padding(Edges {
                            top: t.space_sm,
                            right: t.space_md,
                            bottom: t.space_sm,
                            left: t.space_md + indent,
                        });
                    if ui.add(Button::new(title.as_ref()).style(style)).clicked() && !is_active {
                        *active = i;
                        changed = true;
                    }
                }
            },
        );
        changed
    }

    /// Lightweight bottom-of-list sentinel that shows a "load more" trigger
    /// while `remaining_items > 0`. Returns `true` when activated.
    #[track_caller]
    pub fn infinite_scroll_sentinel(
        &mut self,
        remaining_items: usize,
        trigger_label: &str,
    ) -> bool {
        if remaining_items == 0 {
            return false;
        }
        let t = self.ext.theme;
        let mut load_more = false;
        self.row(
            Style::default()
                .direction(Direction::Row)
                .gap(t.space_sm)
                .align(Align::Center),
            |ui| {
                if ui
                    .add(
                        Button::new(format!("{trigger_label} ({remaining_items})")).style(
                            Style::default()
                                .bg(t.surface_raised)
                                .fg(t.text)
                                .border(t.border)
                                .radius(t.radius_sm)
                                .padding(Edges::symmetric(t.space_md, t.space_sm)),
                        ),
                    )
                    .clicked()
                {
                    load_more = true;
                }
            },
        );
        load_more
    }

    /// A compact battery level indicator (`level` clamped to `0.0..=1.0`).
    #[track_caller]
    pub fn battery_indicator(&mut self, level: f32, charging: bool) {
        let t = self.ext.theme;
        let lvl = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fill_color = if lvl < 0.2 && !charging {
            t.danger
        } else {
            t.accent
        };
        let row = Style::default().row().gap(2.0).align(Align::Center);
        self.container(row, |ui| {
            let body = Style::default()
                .size(28.0, 14.0)
                .radius(2.0)
                .border(t.border)
                .padding_all(2.0)
                .justify(Justify::Start);
            ui.container(body, |ui| {
                ui.container(
                    Style::default()
                        .size((24.0 * lvl).max(0.0), 10.0)
                        .bg(fill_color)
                        .radius(1.0),
                    |_| {},
                );
            });
            ui.container(
                Style::default().size(3.0, 6.0).bg(t.border).radius(1.0),
                |_| {},
            );
            let pct = (lvl * 100.0).round() as u32;
            let txt = if charging {
                format!("{pct}%+")
            } else {
                format!("{pct}%")
            };
            ui.label_styled(txt, Style::default().fg(t.text_muted).font_size(12.0));
        });
    }

    /// A compact signal-strength bar indicator (`bars` filled out of `max_bars`).
    #[track_caller]
    pub fn signal_strength(&mut self, bars: usize, max_bars: usize) {
        let t = self.ext.theme;
        let max = max_bars.clamp(1, 8);
        let filled = bars.min(max);
        let row = Style::default().row().gap(2.0).align(Align::End);
        self.container(row, |ui| {
            for i in 0..max {
                let h = 4.0 + (i as f32) * 3.0;
                ui.container(
                    Style::default().size(4.0, h).radius(1.0).bg(if i < filled {
                        t.accent
                    } else {
                        t.track
                    }),
                    |_| {},
                );
            }
        });
    }

    /// A compact bar sparkline over `values` (non-finite entries treated as 0).
    #[track_caller]
    pub fn sparkline(&mut self, values: &[f32], height: f32) {
        let t = self.ext.theme;
        let max_h = if height.is_finite() && height > 0.0 {
            height
        } else {
            24.0
        };
        let peak = values
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .fold(0.0f32, f32::max);
        let row = Style::default()
            .row()
            .gap(2.0)
            .height(max_h)
            .align(Align::End);
        self.container(row, |ui| {
            for &raw in values {
                let v = if raw.is_finite() && raw > 0.0 {
                    raw
                } else {
                    0.0
                };
                let bar_h = if peak > 0.0 {
                    (v / peak * max_h).max(1.0)
                } else {
                    1.0
                };
                ui.container(
                    Style::default().size(4.0, bar_h).radius(1.0).bg(t.accent),
                    |_| {},
                );
            }
        });
    }

    /// A search text input with an inline clear button (`×`). Clears on
    /// Escape or clicking `×`. Returns `(changed, submitted)` where `submitted`
    /// is true when Enter is pressed while focused.
    #[track_caller]
    pub fn search_field(
        &mut self,
        query: &mut String,
        placeholder: impl AsRef<str>,
    ) -> (bool, bool) {
        let t = self.ext.theme;
        let mut changed = false;
        let mut submitted = false;
        let row = Style::default().row().gap(t.space_sm).align(Align::Center);
        self.container(row, |ui| {
            let input_style = Style::default().grow(1.0);
            changed |= ui.text_input(query, placeholder.as_ref(), input_style);
            if ui.last_submitted() {
                submitted = true;
            } else if ui.last_focused()
                && ui.input().key == Some(KeyAction::Escape)
                && !query.is_empty()
            {
                query.clear();
                changed = true;
            }
            if !query.is_empty() && ui.icon_button("×", "Clear search") {
                query.clear();
                changed = true;
            }
        });
        (changed, submitted)
    }

    /// A tri-state checkbox (`Unchecked`, `Checked`, `Indeterminate`). Clicking
    /// or pressing Space/Enter while focused transitions `Indeterminate` and
    /// `Unchecked` to `Checked`, and `Checked` to `Unchecked`. Returns `true`
    /// when `state` changed.
    #[track_caller]
    pub fn tri_checkbox(&mut self, state: &mut CheckState, label: impl AsRef<str>) -> bool {
        let t = self.ext.theme;
        let label = label.as_ref();
        let id = self.node_id_peek(Kind::Container);
        let hit = self.activated(id) | self.key_activated(id);
        if hit {
            *state = match *state {
                CheckState::Unchecked | CheckState::Indeterminate => CheckState::Checked,
                CheckState::Checked => CheckState::Unchecked,
            };
        }
        let row = Style::default().row().gap(t.space_sm).align(Align::Center);
        self.container(row, |ui| {
            let filled = !matches!(*state, CheckState::Unchecked);
            let box_style = Style::default()
                .size(18.0, 18.0)
                .radius(4.0)
                .align(Align::Center)
                .justify(Justify::Center)
                .bg(if filled { t.accent } else { t.surface })
                .border(if *ui.focus == Some(id) {
                    t.focus
                } else if filled {
                    t.accent
                } else {
                    t.border
                });
            ui.container(box_style, |ui| {
                let mark = match *state {
                    CheckState::Unchecked => "",
                    CheckState::Checked => "✓",
                    CheckState::Indeterminate => "−",
                };
                if !mark.is_empty() {
                    ui.label_styled(mark, Style::default().fg(t.on_accent).font_size(12.0));
                }
            });
            ui.label(label);
        });
        self.set_access(id, AccessRole::CheckBox, label);
        let access = self.access_state.entry(id).or_default();
        access.set_checked(*state == CheckState::Checked);
        access.set_checked_mixed(*state == CheckState::Indeterminate);
        hit
    }

    /// A button styled with a semantic [`ButtonVariant`]. Returns `true` when clicked.
    #[track_caller]
    pub fn button_variant(&mut self, text: impl AsRef<str>, variant: ButtonVariant) -> bool {
        let t = self.ext.theme;
        let s = match variant {
            ButtonVariant::Primary => Style::default().bg(t.accent).fg(t.on_accent),
            ButtonVariant::Secondary => Style::default()
                .bg(t.surface_raised)
                .fg(t.text)
                .border(t.border),
            ButtonVariant::Ghost => Style::default().bg(Color::TRANSPARENT).fg(t.text),
            ButtonVariant::Danger => Style::default().bg(t.danger).fg(Color::WHITE),
        };
        self.add(Button::new(text.as_ref()).style(s)).clicked()
    }

    /// A compact square icon button with a mandatory accessibility label.
    #[track_caller]
    pub fn icon_button(
        &mut self,
        icon_text: impl AsRef<str>,
        accessibility_label: impl AsRef<str>,
    ) -> bool {
        let t = self.ext.theme;
        let s = Style::default()
            .bg(Color::TRANSPARENT)
            .fg(t.text)
            .padding(Edges::symmetric(6.0, 4.0))
            .radius(t.radius_sm);
        self.add(
            Button::new(icon_text.as_ref())
                .style(s)
                .accessibility_label(accessibility_label.as_ref()),
        )
        .clicked()
    }

    /// A searchable drop-down selector. Opens a popup containing a filter
    /// input and the options matching `filter` (case-insensitive substring).
    /// Returns `true` when `*selected` changed.
    #[track_caller]
    pub fn searchable_combo_box(
        &mut self,
        selected: &mut usize,
        filter: &mut String,
        options: &[impl AsRef<str>],
    ) -> bool {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        let mut open = self.popup_state(id);
        let current = options.get(*selected).map_or("", AsRef::as_ref);
        let trigger = Style::default()
            .row()
            .gap(t.space_sm)
            .align(Align::Center)
            .padding(Edges::symmetric(10.0, 6.0))
            .radius(t.radius_md)
            .bg(t.surface)
            .border(if open || *self.focus == Some(id) {
                t.focus
            } else {
                t.border
            });
        self.container(trigger, |ui| {
            ui.label(current);
            ui.custom(
                Box::new(ChevronIcon {
                    down: true,
                    color: t.text_muted,
                }),
                Style::default(),
            );
        });
        self.set_access(id, AccessRole::Button, current);
        let mut changed = false;
        self.popup_below(id, &mut open, 180.0, |ui, open| {
            ui.text_input(filter, "Filter…", Style::default().width(160.0));
            let needle = filter.trim().to_lowercase();
            for (i, opt) in options.iter().enumerate() {
                let text = opt.as_ref();
                if !needle.is_empty() && !text.to_lowercase().contains(&needle) {
                    continue;
                }
                ui.key(i as u64);
                let s = ui.item_style(i == *selected);
                if ui.add(Button::new(text).style(s)).clicked() {
                    changed |= *selected != i;
                    *selected = i;
                    *open = false;
                }
            }
        });
        changed
    }

    /// A multi-select drop-down using checkboxes. `selected` has one entry per
    /// option; returns `true` when any selection changed.
    #[track_caller]
    pub fn multi_select(
        &mut self,
        selected: &mut [bool],
        options: &[impl AsRef<str>],
        placeholder: impl AsRef<str>,
    ) -> bool {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        let mut open = self.popup_state(id);
        let count = selected.iter().filter(|&&v| v).count();
        let summary = if count == 0 {
            placeholder.as_ref().to_owned()
        } else {
            format!("{count} selected")
        };
        let trigger = Style::default()
            .row()
            .gap(t.space_sm)
            .align(Align::Center)
            .padding(Edges::symmetric(10.0, 6.0))
            .radius(t.radius_md)
            .bg(t.surface)
            .border(if open || *self.focus == Some(id) {
                t.focus
            } else {
                t.border
            });
        self.container(trigger, |ui| {
            ui.label(&summary);
            ui.custom(
                Box::new(ChevronIcon {
                    down: true,
                    color: t.text_muted,
                }),
                Style::default(),
            );
        });
        self.set_access(id, AccessRole::Button, summary);
        let mut changed = false;
        self.popup_below(id, &mut open, 180.0, |ui, _open| {
            for (i, (opt, flag)) in options.iter().zip(selected.iter_mut()).enumerate() {
                ui.key(i as u64);
                let prev = *flag;
                ui.checkbox(flag, opt.as_ref());
                changed |= *flag != prev;
            }
        });
        changed
    }

    /// A slider over `min..=max` snapped to `step` with a live value label.
    /// Returns `true` when `*value` changed.
    #[track_caller]
    pub fn slider_stepped(
        &mut self,
        value: &mut f64,
        min: f64,
        max: f64,
        step: f64,
        label: impl AsRef<str>,
    ) -> bool {
        let t = self.ext.theme;
        let (min, max) = (
            if min.is_finite() { min } else { 0.0 },
            if max.is_finite() { max } else { 1.0 },
        );
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        let span = (hi - lo).max(f64::EPSILON);
        let step = number_step(step);
        let cur = if value.is_finite() {
            value.clamp(lo, hi)
        } else {
            lo
        };
        let norm = ((cur - lo) / span).clamp(0.0, 1.0);
        let mut changed = false;
        let row = Style::default().row().gap(t.space_sm).align(Align::Center);
        self.container(row, |ui| {
            let lbl = label.as_ref();
            if !lbl.is_empty() {
                ui.label(lbl);
            }
            let (moved, next_norm) = ui.slider(norm, Style::default().size(140.0, 20.0));
            if moved {
                let raw = lo + next_norm * span;
                let snapped = (lo + ((raw - lo) / step).round() * step).clamp(lo, hi);
                if (snapped - *value).abs() > 1e-12 {
                    *value = snapped;
                    changed = true;
                }
            }
            ui.label_styled(
                format!("{:.2}", value.clamp(lo, hi)),
                Style::default().fg(t.text_muted),
            );
        });
        changed
    }

    /// A modal confirmation dialog. Returns `Some(true)` on confirm,
    /// `Some(false)` on cancel or Escape, and `None` while still open.
    #[track_caller]
    pub fn confirm_dialog(
        &mut self,
        title: impl AsRef<str>,
        message: impl AsRef<str>,
        confirm_label: impl AsRef<str>,
        destructive: bool,
    ) -> Option<bool> {
        let t = self.ext.theme;
        let mut decision = None;
        if self.escape_pressed() {
            decision = Some(false);
        }
        self.modal(title, |ui| {
            ui.label(message.as_ref());
            let actions = Style::default().row().gap(t.space_sm).justify(Justify::End);
            ui.container(actions, |ui| {
                if ui.add(Button::new("Cancel")).clicked() {
                    decision = Some(false);
                }
                let style = if destructive {
                    Style::default().bg(t.danger).fg(Color::WHITE)
                } else {
                    Style::default().bg(t.accent).fg(t.on_accent)
                };
                if ui
                    .add(Button::new(confirm_label.as_ref()).style(style))
                    .clicked()
                {
                    decision = Some(true);
                }
            });
        });
        decision
    }

    /// A rounded placeholder block for loading states.
    #[track_caller]
    pub fn skeleton(&mut self, width: f32, height: f32, radius: f32) {
        let t = self.ext.theme;
        let s = Style::default()
            .size(width.max(0.0), height.max(0.0))
            .radius(radius.max(0.0))
            .bg(t.track);
        self.container(s, |_| {});
    }

    /// A compact rounded status badge.
    #[track_caller]
    pub fn badge(&mut self, text: impl AsRef<str>) {
        let t = self.ext.theme;
        let s = Style::default()
            .padding(Edges::symmetric(8.0, 2.0))
            .radius(999.0)
            .bg(t.accent)
            .align(Align::Center)
            .justify(Justify::Center);
        self.container(s, |ui| {
            ui.label_styled(
                text.as_ref(),
                Style::default().fg(t.on_accent).font_size(12.0),
            );
        });
    }

    /// A selectable, optionally removable chip/tag. Returns `(clicked, removed)`.
    #[track_caller]
    pub fn chip(&mut self, text: impl AsRef<str>, selected: bool, removable: bool) -> (bool, bool) {
        let t = self.ext.theme;
        let mut clicked = false;
        let mut removed = false;
        let s = Style::default()
            .row()
            .gap(4.0)
            .padding(Edges::symmetric(8.0, 3.0))
            .radius(999.0)
            .align(Align::Center)
            .bg(if selected { t.accent } else { t.surface_raised })
            .border(if selected { t.accent } else { t.border });
        let fg = if selected { t.on_accent } else { t.text };
        self.container(s, |ui| {
            clicked = ui
                .add(
                    Button::new(text.as_ref()).style(
                        Style::default()
                            .bg(Color::TRANSPARENT)
                            .fg(fg)
                            .padding(Edges::symmetric(2.0, 0.0)),
                    ),
                )
                .clicked();
            if removable {
                removed = ui
                    .add(
                        Button::new("×")
                            .accessibility_label(format!("Remove {}", text.as_ref()))
                            .style(
                                Style::default()
                                    .bg(Color::TRANSPARENT)
                                    .fg(fg)
                                    .padding(Edges::symmetric(2.0, 0.0)),
                            ),
                    )
                    .clicked();
            }
        });
        (clicked, removed)
    }

    /// A breadcrumb trail. Returns the index of the clicked segment, if any.
    #[track_caller]
    pub fn breadcrumb(&mut self, items: &[impl AsRef<str>]) -> Option<usize> {
        let t = self.ext.theme;
        let mut clicked = None;
        let row = Style::default().row().gap(4.0).align(Align::Center);
        self.container(row, |ui| {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    ui.label_styled("/", Style::default().fg(t.text_muted));
                }
                ui.key(i as u64);
                let is_last = i + 1 == items.len();
                let s = Style::default()
                    .bg(Color::TRANSPARENT)
                    .fg(if is_last { t.text } else { t.text_muted })
                    .padding(Edges::symmetric(4.0, 2.0));
                if ui.add(Button::new(item.as_ref()).style(s)).clicked() {
                    clicked = Some(i);
                }
            }
        });
        clicked
    }

    /// A pagination bar over `0..total_pages`. Returns `true` when `*page` changed.
    #[track_caller]
    pub fn pagination(&mut self, page: &mut usize, total_pages: usize) -> bool {
        let t = self.ext.theme;
        let total = total_pages.max(1);
        *page = (*page).min(total - 1);
        let mut changed = false;
        let row = Style::default().row().gap(t.space_sm).align(Align::Center);
        self.container(row, |ui| {
            if ui.add(Button::new("Prev").enabled(*page > 0)).clicked() {
                *page = page.saturating_sub(1);
                changed = true;
            }
            ui.label_styled(
                format!("{} / {total}", *page + 1),
                Style::default().fg(t.text_muted),
            );
            if ui
                .add(Button::new("Next").enabled(*page + 1 < total))
                .clicked()
            {
                *page = (*page + 1).min(total - 1);
                changed = true;
            }
        });
        changed
    }

    /// A discrete star rating picker (`0..=max`). Returns `true` when `*value` changed.
    #[track_caller]
    pub fn rating(&mut self, value: &mut usize, max: usize) -> bool {
        let t = self.ext.theme;
        let max = max.max(1);
        *value = (*value).min(max);
        let mut changed = false;
        let row = Style::default().row().gap(2.0).align(Align::Center);
        self.container(row, |ui| {
            for i in 1..=max {
                ui.key(i as u64);
                let filled = i <= *value;
                let s = Style::default()
                    .bg(Color::TRANSPARENT)
                    .fg(if filled { t.accent } else { t.text_muted })
                    .padding(Edges::symmetric(2.0, 2.0));
                if ui
                    .add(
                        Button::new(if filled { "★" } else { "☆" })
                            .accessibility_label(format!("{i} of {max} stars"))
                            .style(s),
                    )
                    .clicked()
                    && *value != i
                {
                    *value = i;
                    changed = true;
                }
            }
        });
        changed
    }

    /// A bordered raised-surface card container.
    #[track_caller]
    pub fn card(&mut self, f: impl FnOnce(&mut Self)) {
        let t = self.ext.theme;
        let s = Style::default()
            .bg(t.surface_raised)
            .border(t.border)
            .radius(t.radius_lg)
            .padding_all(t.space_md)
            .gap(t.space_sm);
        self.container(s, f);
    }

    /// A titled group-box container.
    #[track_caller]
    pub fn labeled_frame(&mut self, title: impl AsRef<str>, f: impl FnOnce(&mut Self)) {
        let t = self.ext.theme;
        let s = Style::default()
            .bg(t.surface)
            .border(t.border)
            .radius(t.radius_md)
            .padding_all(t.space_md)
            .gap(t.space_sm);
        self.container(s, |ui| {
            ui.label_styled(title.as_ref(), Style::default().fg(t.text_muted));
            f(ui);
        });
    }

    /// A slim horizontal status bar container.
    #[track_caller]
    pub fn status_bar(&mut self, f: impl FnOnce(&mut Self)) {
        let t = self.ext.theme;
        let s = Style::default()
            .row()
            .gap(t.space_md)
            .align(Align::Center)
            .padding(Edges::symmetric(t.space_md, 4.0))
            .bg(t.surface)
            .border(t.border);
        self.container(s, f);
    }

    /// A dual-value range slider keeping `*low <= *high` within `min..=max`.
    /// Returns `true` when either bound changed.
    #[track_caller]
    pub fn range_slider(&mut self, low: &mut f64, high: &mut f64, min: f64, max: f64) -> bool {
        let t = self.ext.theme;
        let (min, max) = (
            if min.is_finite() { min } else { 0.0 },
            if max.is_finite() { max } else { 1.0 },
        );
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        let span = (hi - lo).max(f64::EPSILON);
        let mut changed = false;
        let row = Style::default().row().gap(t.space_sm).align(Align::Center);
        self.container(row, |ui| {
            let nl = ((*low).clamp(lo, hi) - lo) / span;
            let (ml, next_l) = ui.slider(nl, Style::default().size(100.0, 20.0));
            if ml {
                let v = (lo + next_l * span).clamp(lo, (*high).clamp(lo, hi));
                if (v - *low).abs() > 1e-12 {
                    *low = v;
                    changed = true;
                }
            }
            ui.label_styled("–", Style::default().fg(t.text_muted));
            let nh = ((*high).clamp(lo, hi) - lo) / span;
            let (mh, next_h) = ui.slider(nh, Style::default().size(100.0, 20.0));
            if mh {
                let v = (lo + next_h * span).clamp((*low).clamp(lo, hi), hi);
                if (v - *high).abs() > 1e-12 {
                    *high = v;
                    changed = true;
                }
            }
        });
        changed
    }

    /// An exclusive accordion group: opening one section closes any other.
    /// `open` holds the currently expanded index, if any.
    #[track_caller]
    pub fn accordion(
        &mut self,
        open: &mut Option<usize>,
        titles: &[impl AsRef<str>],
        mut body: impl FnMut(&mut Self, usize),
    ) {
        let t = self.ext.theme;
        self.container(Style::default().gap(t.space_sm), |ui| {
            for (i, title) in titles.iter().enumerate() {
                ui.key(i as u64);
                let is_open = *open == Some(i);
                let header = Style::default()
                    .row()
                    .gap(t.space_sm)
                    .padding(Edges::symmetric(10.0, 6.0))
                    .radius(t.radius_md)
                    .bg(if is_open { t.surface_raised } else { t.surface })
                    .border(t.border);
                let clicked = ui.add(Button::new(title.as_ref()).style(header)).clicked();
                if clicked {
                    *open = if is_open { None } else { Some(i) };
                }
                if *open == Some(i) {
                    let inner = Style::default()
                        .padding(Edges {
                            left: t.space_lg,
                            top: t.space_sm,
                            bottom: t.space_sm,
                            right: t.space_sm,
                        })
                        .gap(t.space_sm);
                    ui.container(inner, |ui| body(ui, i));
                }
            }
        });
    }

    /// A selectable list tile with a title and muted subtitle. Returns `true` when clicked.
    #[track_caller]
    pub fn list_tile(
        &mut self,
        title: impl AsRef<str>,
        subtitle: impl AsRef<str>,
        selected: bool,
    ) -> bool {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        let hit = self.activated(id) | self.key_activated(id);
        let s = Style::default()
            .padding(Edges::symmetric(t.space_md, t.space_sm))
            .radius(t.radius_md)
            .gap(2.0)
            .bg(if selected {
                t.accent
            } else {
                Color::TRANSPARENT
            });
        let fg = if selected { t.on_accent } else { t.text };
        let sub_fg = if selected { t.on_accent } else { t.text_muted };
        self.container(s, |ui| {
            ui.label_styled(title.as_ref(), Style::default().fg(fg));
            if !subtitle.as_ref().is_empty() {
                ui.label_styled(
                    subtitle.as_ref(),
                    Style::default().fg(sub_fg).font_size(12.0),
                );
            }
        });
        self.set_access(id, AccessRole::Button, title.as_ref());
        hit
    }

    /// An inline banner/callout box with a title and body message.
    #[track_caller]
    pub fn callout(&mut self, title: impl AsRef<str>, body: impl AsRef<str>, is_error: bool) {
        let t = self.ext.theme;
        let accent = if is_error { t.danger } else { t.accent };
        let s = Style::default()
            .padding_all(t.space_md)
            .radius(t.radius_md)
            .gap(4.0)
            .bg(t.surface_raised)
            .border(accent);
        self.container(s, |ui| {
            ui.label_styled(title.as_ref(), Style::default().fg(accent));
            ui.label_styled(body.as_ref(), Style::default().fg(t.text));
        });
    }

    /// A two-column key/value description list.
    #[track_caller]
    pub fn description_list(&mut self, items: &[(&str, &str)]) {
        let t = self.ext.theme;
        self.container(Style::default().gap(4.0), |ui| {
            for (k, v) in items {
                let row = Style::default().row().gap(t.space_md).align(Align::Center);
                ui.container(row, |ui| {
                    ui.label_styled(*k, Style::default().fg(t.text_muted).width(120.0));
                    ui.label(*v);
                });
            }
        });
    }

    /// A horizontal wizard/stepper progress indicator over `steps`.
    #[track_caller]
    pub fn wizard_steps(&mut self, current: usize, steps: &[impl AsRef<str>]) {
        let t = self.ext.theme;
        let row = Style::default().row().gap(t.space_sm).align(Align::Center);
        self.container(row, |ui| {
            for (i, label) in steps.iter().enumerate() {
                if i > 0 {
                    ui.label_styled("→", Style::default().fg(t.text_muted));
                }
                let (prefix, fg) = if i < current {
                    ("✓ ", t.accent)
                } else if i == current {
                    ("● ", t.text)
                } else {
                    ("○ ", t.text_muted)
                };
                ui.label_styled(
                    format!("{prefix}{}", label.as_ref()),
                    Style::default().fg(fg),
                );
            }
        });
    }

    /// A compact muted label showing the word and character count of `text`.
    #[track_caller]
    pub fn text_counter(&mut self, text: &str) {
        let t = self.ext.theme;
        let words = text.split_whitespace().count();
        let chars = text.chars().count();
        self.label_styled(
            format!("{words} words · {chars} chars"),
            Style::default().fg(t.text_muted).font_size(12.0),
        );
    }

    /// A circular avatar displaying short `initials` at `size` logical pixels.
    #[track_caller]
    pub fn avatar(&mut self, initials: impl AsRef<str>, size: f32) {
        let t = self.ext.theme;
        let sz = size.max(16.0);
        let s = Style::default()
            .size(sz, sz)
            .radius(sz / 2.0)
            .bg(t.accent)
            .align(Align::Center)
            .justify(Justify::Center);
        self.container(s, |ui| {
            ui.label_styled(
                initials.as_ref(),
                Style::default()
                    .fg(t.on_accent)
                    .font_size((sz * 0.42).max(10.0)),
            );
        });
    }

    /// A segmented OTP/PIN input accepting up to `digits` ASCII digits.
    /// Returns `true` when `code` changed.
    #[track_caller]
    pub fn otp_input(&mut self, code: &mut String, digits: usize) -> bool {
        let t = self.ext.theme;
        let n = digits.clamp(1, 12);
        let before = code.clone();
        let mut changed = false;
        self.container(Style::default().gap(t.space_sm), |ui| {
            let row = Style::default().row().gap(6.0).align(Align::Center);
            ui.container(row, |ui| {
                let chars: Vec<char> = code.chars().collect();
                for i in 0..n {
                    let ch = chars.get(i).copied().unwrap_or(' ');
                    let cell = Style::default()
                        .size(28.0, 34.0)
                        .radius(t.radius_sm)
                        .bg(t.surface)
                        .border(if i == chars.len() { t.focus } else { t.border })
                        .align(Align::Center)
                        .justify(Justify::Center);
                    ui.container(cell, |ui| {
                        let mut s = [0u8; 4];
                        let txt = ch.encode_utf8(&mut s);
                        ui.label(txt);
                    });
                }
            });
            ui.text_input(code, "Code", Style::default().width((n as f32) * 34.0));
            code.retain(|c| c.is_ascii_digit());
            code.truncate(n);
            changed = *code != before;
        });
        changed
    }

    /// A muted label displaying a human-readable relative time (`just now`,
    /// `5m ago`, `3h ago`, `2d ago`).
    #[track_caller]
    pub fn relative_time_label(&mut self, seconds_ago: u64) {
        let t = self.ext.theme;
        let text = if seconds_ago < 60 {
            "just now".to_owned()
        } else if seconds_ago < 3600 {
            format!("{}m ago", seconds_ago / 60)
        } else if seconds_ago < 86_400 {
            format!("{}h ago", seconds_ago / 3600)
        } else {
            format!("{}d ago", seconds_ago / 86_400)
        };
        self.label_styled(text, Style::default().fg(t.text_muted).font_size(12.0));
    }

    /// A compact autosave status indicator (`Saving…`, `Save failed`, or `Saved`).
    #[track_caller]
    pub fn autosave_status(&mut self, saving: bool, failed: bool) {
        let t = self.ext.theme;
        let (text, color) = if failed {
            ("Save failed", t.danger)
        } else if saving {
            ("Saving…", t.accent)
        } else {
            ("Saved", t.text_muted)
        };
        self.label_styled(text, Style::default().fg(color).font_size(12.0));
    }

    /// A two-step destructive confirmation button: the first click arms it;
    /// the second click confirms and returns `true`.
    #[track_caller]
    pub fn confirm_action_button(&mut self, label: impl AsRef<str>, armed: &mut bool) -> bool {
        let t = self.ext.theme;
        let text = if *armed {
            format!("Confirm {}", label.as_ref())
        } else {
            label.as_ref().to_owned()
        };
        let style = if *armed {
            Style::default().bg(t.danger).fg(Color::WHITE)
        } else {
            Style::default()
                .bg(t.surface_raised)
                .fg(t.danger)
                .border(t.danger)
        };
        if self.add(Button::new(text).style(style)).clicked() {
            if *armed {
                *armed = false;
                return true;
            }
            *armed = true;
        }
        false
    }

    /// True when the widget made just before this call has keyboard focus.
    /// Use it to submit a text field on Enter:
    ///
    /// ```ignore
    /// ui.text_input(&mut draft, "New task", Style::default());
    /// if ui.last_focused() && ui.input().key == Some(KeyAction::Enter) {
    ///     add(&draft);
    /// }
    /// ```
    pub fn last_focused(&self) -> bool {
        self.last_node_id()
            .is_some_and(|id| self.requested_focus.or(*self.focus) == Some(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VP: Size = Size { w: 400.0, h: 300.0 };
    use super::rect_center as center;

    struct Themed;
    impl Program for Themed {
        type Model = bool;
        type Msg = ();
        fn update(_: &mut bool, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(light: &mut bool, ui: &mut Ui<'_, ()>) {
            ui.set_theme(if *light {
                Theme::light()
            } else {
                Theme::dark()
            });
            ui.label("Hello");
            ui.button("Go");
        }
    }

    #[test]
    fn theme_colors_reach_the_scene_and_repaint_everything() {
        let mut h = TestHarness::<Themed>::new(false, VP);
        let text_color = |h: &TestHarness<Themed>| {
            h.app.scene().iter().find_map(|i| match i {
                DisplayItem::Text(t) if h.app.interner().resolve(t.text) == "Hello" => {
                    Some(t.color)
                }
                _ => None,
            })
        };
        assert_eq!(text_color(&h), Some(Theme::dark().text));
        h.app.model = true;
        let stats = h.frame(&FrameInput::default());
        assert_eq!(text_color(&h), Some(Theme::light().text));
        assert_eq!(h.app.theme(), &Theme::light());
        assert_eq!(h.app.renderer.clear, Theme::light().background);
        let full = VP.w * VP.h;
        assert!(
            stats.damage_area >= full,
            "theme switch repaints the window"
        );
        // Nothing changed: the next frame is skipped.
        assert!(h.frame(&FrameInput::default()).skipped);
    }

    #[derive(Default)]
    struct Kit {
        choice: usize,
        radio: u8,
        on: bool,
        tab: usize,
        clicks: u32,
        menu: Vec<&'static str>,
        dropped: Option<u64>,
        show_modal: bool,
    }
    struct KitApp;
    impl Program for KitApp {
        type Model = Kit;
        type Msg = ();
        fn update(_: &mut Kit, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(m: &mut Kit, ui: &mut Ui<'_, ()>) {
            ui.combo_box(&mut m.choice, &["Apple", "Banana", "Cherry"]);
            if ui.button("Behind") {
                m.clicks += 1;
            }
            ui.tooltip("Counts clicks");
            ui.row(Style::default().gap(8.0), |ui| {
                ui.radio_value(&mut m.radio, 0, "Small");
                ui.radio_value(&mut m.radio, 1, "Large");
            });
            ui.toggle(&mut m.on, "Wi-Fi");
            ui.tabs(&mut m.tab, &["One", "Two"]);
            ui.separator();
            ui.collapsing("More", false, |ui| ui.label("Hidden body"));
            ui.menu_button("File", |ui| {
                if ui.menu_item("Open") {
                    m.menu.push("open");
                }
            });
            ui.row(Style::default().gap(8.0), |ui| {
                ui.drag_source(7, Style::default().padding_all(6.0), |ui| ui.label("Card"));
                if let Some(k) =
                    ui.drop_target(Style::default().padding_all(20.0), |ui| ui.label("Bin"))
                {
                    m.dropped = Some(k);
                }
            });
            if m.show_modal {
                ui.modal("Confirm", |ui| {
                    ui.label("Sure?");
                    if ui.add(Button::new("Done").focusable(true)).clicked() {
                        m.show_modal = false;
                    }
                });
            }
        }
    }

    #[test]
    fn combo_box_opens_picks_and_blocks_clicks_below() {
        let mut h = TestHarness::<KitApp>::new(Kit::default(), VP);
        assert!(h.click_text("Apple"));
        assert!(h.texts().contains(&"Cherry".to_owned()), "list is open");
        // The list covers the "Behind" button: clicking there picks the
        // option on top and does not press the button.
        let behind = h.app.find_rect("Behind").unwrap();
        h.click_at(center(behind));
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.clicks, 0, "click went to the popup");
        assert!(!h.texts().contains(&"Cherry".to_owned()), "list closed");
        h.click_text("Apple");
        let banana = h.app.find_rect("Banana").unwrap();
        h.click_at(center(banana));
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.choice, 1);
        assert!(
            h.texts().contains(&"Banana".to_owned()),
            "trigger shows the pick"
        );
        // Now the button is reachable again.
        assert!(h.click_text("Behind"));
        assert_eq!(h.app.model.clicks, 1);
    }

    #[test]
    fn combo_box_closes_on_outside_click() {
        let mut h = TestHarness::<KitApp>::new(Kit::default(), VP);
        h.click_text("Apple");
        assert!(h.texts().contains(&"Cherry".to_owned()));
        h.click_at(Point::new(VP.w - 2.0, VP.h - 2.0));
        h.frame(&FrameInput::default());
        assert!(!h.texts().contains(&"Cherry".to_owned()));
        assert_eq!(h.app.model.choice, 0);
    }

    #[test]
    fn tooltip_shows_on_hover_and_stays_in_viewport() {
        let mut h = TestHarness::<KitApp>::new(Kit::default(), VP);
        assert!(!h.texts().contains(&"Counts clicks".to_owned()));
        let r = h.app.find_rect("Behind").unwrap();
        h.hover(center(r));
        h.frame(&FrameInput {
            mouse: Some(center(r)),
            ..Default::default()
        });
        let tip = h.app.find_rect("Counts clicks").expect("tooltip shown");
        assert!(tip.y >= r.bottom(), "below the widget");
        assert!(tip.right() <= VP.w && tip.bottom() <= VP.h);
        h.hover(Point::new(VP.w - 1.0, VP.h - 1.0));
        assert!(!h.texts().contains(&"Counts clicks".to_owned()));
    }

    #[test]
    fn radio_toggle_tabs_and_collapsing() {
        let mut h = TestHarness::<KitApp>::new(Kit::default(), VP);
        h.click_text("Large");
        assert_eq!(h.app.model.radio, 1);
        h.click_text("Wi-Fi");
        assert!(h.app.model.on);
        assert!(h.find_access(AccessRole::Switch, "Wi-Fi: on").is_some());
        h.click_text("Two");
        assert_eq!(h.app.model.tab, 1);
        assert!(!h.texts().contains(&"Hidden body".to_owned()));
        h.click_text("More");
        assert!(h.texts().contains(&"Hidden body".to_owned()));
        assert!(h
            .find_access(AccessRole::Button, "More (expanded)")
            .is_some());
        h.click_text("More");
        assert!(!h.texts().contains(&"Hidden body".to_owned()));
    }

    #[test]
    fn toggle_works_from_the_keyboard() {
        let mut h = TestHarness::<KitApp>::new(Kit::default(), VP);
        let sw = h.find_access(AccessRole::Switch, "Wi-Fi: off").unwrap();
        // Tab until the switch has focus, then press Space.
        for _ in 0..8 {
            if h.focused_access().is_some_and(|n| n.id == sw.id) {
                break;
            }
            h.press(KeyAction::Tab);
        }
        assert_eq!(h.focused_access().map(|n| n.id), Some(sw.id));
        h.press(KeyAction::Space);
        assert!(h.app.model.on);
    }

    #[test]
    fn menu_item_runs_and_closes_menu() {
        let mut h = TestHarness::<KitApp>::new(Kit::default(), VP);
        h.click_text("File");
        assert!(h.click_text("Open"));
        assert_eq!(h.app.model.menu, ["open"]);
        assert!(!h.texts().contains(&"Open".to_owned()));
    }

    #[test]
    fn drag_and_drop_delivers_payload() {
        let mut h = TestHarness::<KitApp>::new(Kit::default(), VP);
        let (card, bin) = (
            center(h.app.find_rect("Card").unwrap()),
            center(h.app.find_rect("Bin").unwrap()),
        );
        h.click_at(card);
        let mid = Point::new((card.x + bin.x) / 2.0, card.y);
        h.frame(&FrameInput {
            mouse: Some(mid),
            mouse_down: true,
            ..Default::default()
        });
        let ghosts = h.app.scene().len();
        h.frame(&FrameInput {
            mouse: Some(bin),
            mouse_down: true,
            ..Default::default()
        });
        assert!(h.app.scene().len() >= ghosts, "ghost follows the pointer");
        assert_eq!(h.app.model.dropped, None);
        h.hover(bin); // button released over the target
        assert_eq!(h.app.model.dropped, Some(7));
        h.hover(bin);
        assert_eq!(h.app.model.dropped, Some(7));
    }

    #[test]
    fn short_press_is_not_a_drag() {
        let mut h = TestHarness::<KitApp>::new(Kit::default(), VP);
        let card = center(h.app.find_rect("Card").unwrap());
        h.click_at(card);
        h.hover(card);
        assert_eq!(h.app.model.dropped, None);
    }

    #[test]
    fn modal_blocks_everything_behind_it() {
        let mut h = TestHarness::<KitApp>::new(
            Kit {
                show_modal: true,
                ..Kit::default()
            },
            VP,
        );
        h.frame(&FrameInput::default());
        assert!(h.texts().contains(&"Sure?".to_owned()));
        let dialog = h.find_access(AccessRole::Dialog, "Confirm").unwrap();
        let done = h.find_access(AccessRole::Button, "Done").unwrap();
        assert_eq!(done.parent, Some(dialog.id));
        let behind = h.app.find_rect("Behind").unwrap();
        h.click_at(center(behind));
        h.frame(&FrameInput::default());
        let behind = h.find_access(AccessRole::Button, "Behind").unwrap().id;
        h.frame(&FrameInput {
            access_click: Some(behind),
            ..Default::default()
        });
        assert_eq!(h.app.model.clicks, 0);
        let done = h.find_access(AccessRole::Button, "Done").unwrap().id;
        h.frame(&FrameInput {
            access_click: Some(done),
            ..Default::default()
        });
        assert!(!h.app.model.show_modal);
    }

    #[test]
    fn opening_a_popup_does_not_shift_later_widget_ids() {
        let mut h = TestHarness::<KitApp>::new(Kit::default(), VP);
        let before = h.find_access(AccessRole::Switch, "Wi-Fi: off").unwrap().id;
        h.click_text("Apple");
        let after = h.find_access(AccessRole::Switch, "Wi-Fi: off").unwrap().id;
        assert_eq!(before, after);
    }

    #[test]
    fn escape_closes_combo_box_and_menu_button() {
        let mut h = TestHarness::<KitApp>::new(Kit::default(), VP);
        h.click_text("Apple");
        assert!(h.texts().contains(&"Cherry".to_owned()));
        h.press(KeyAction::Escape);
        h.frame(&FrameInput::default());
        assert!(!h.texts().contains(&"Cherry".to_owned()));

        h.click_text("File");
        assert!(h.texts().contains(&"Open".to_owned()));
        h.press(KeyAction::Escape);
        h.frame(&FrameInput::default());
        assert!(!h.texts().contains(&"Open".to_owned()));
    }

    #[test]
    fn clipped_text_field_cannot_steal_focus_with_a_click() {
        struct Fields;
        impl Program for Fields {
            type Model = (String, String, ScrollAreaState);
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view((first, hidden, scroll): &mut Self::Model, ui: &mut Ui<'_, ()>) {
                ui.text_input(first, "Visible", Style::default().size(110.0, 22.0));
                ui.scroll_area(scroll, Style::default().size(110.0, 24.0), |ui| {
                    ui.spacer(Style::default().height(48.0));
                    ui.text_input(hidden, "Hidden", Style::default().size(110.0, 22.0));
                });
            }
        }

        let mut h = TestHarness::<Fields>::new(Default::default(), Size::new(180.0, 140.0));
        h.frame(&FrameInput::default());
        let hidden = h.app.find_rect("Hidden").unwrap();
        h.click_at(center(hidden));
        h.frame(&FrameInput {
            text: "a".into(),
            ..Default::default()
        });
        assert_eq!((h.app.model.0.as_str(), h.app.model.1.as_str()), ("a", ""));
    }

    #[test]
    fn short_scroll_area_keeps_horizontal_content_and_fits_its_thumb() {
        struct ShortScroll;
        impl Program for ShortScroll {
            type Model = ScrollAreaState;
            type Msg = ();
            fn update(_: &mut ScrollAreaState, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(state: &mut ScrollAreaState, ui: &mut Ui<'_, ()>) {
                ui.scroll_area(state, Style::default().size(100.0, 16.0), |ui| {
                    ui.label_styled("Wide", Style::default().size(220.0, 40.0));
                });
            }
        }

        let mut h =
            TestHarness::<ShortScroll>::new(ScrollAreaState::default(), Size::new(180.0, 80.0));
        h.frame(&FrameInput::default());
        let before = h.app.find_rect("Wide").unwrap();
        assert!(h.app.model.max_offset_x() > 100.0);
        assert!(h.app.model.max_offset_y() > 0.0);
        h.frame(&FrameInput {
            mouse: Some(Point::new(15.0, 6.0)),
            scroll_x: 40.0,
            ..Default::default()
        });
        let after = h.app.find_rect("Wide").unwrap();
        assert_eq!(h.app.model.offset_x, 40.0);
        assert_eq!(after.x, before.x - 40.0);
    }

    #[test]
    fn scroll_area_scrolls_clamps_clips_and_hit_tests_children() {
        #[derive(Default)]
        struct ScrollModel {
            scroll: ScrollAreaState,
            clicked: Vec<usize>,
            below_clicks: u32,
        }
        struct ScrollApp;
        impl Program for ScrollApp {
            type Model = ScrollModel;
            type Msg = ();
            fn update(_: &mut ScrollModel, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut ScrollModel, ui: &mut Ui<'_, ()>) {
                ui.scroll_area(&mut m.scroll, Style::default().size(200.0, 100.0), |ui| {
                    for i in 0..20 {
                        ui.key(i as u64);
                        if ui
                            .add(
                                Button::new(format!("Item {i}"))
                                    .style(Style::default().height(30.0)),
                            )
                            .clicked()
                        {
                            m.clicked.push(i);
                        }
                    }
                });
                if ui.button("Below") {
                    m.below_clicks += 1;
                }
            }
        }

        let mut h = TestHarness::<ScrollApp>::new(ScrollModel::default(), Size::new(300.0, 220.0));
        // Second frame populates viewport_size and content_size from prev_rect.
        h.frame(&FrameInput::default());
        assert!(h.app.model.scroll.viewport_size.h > 90.0);
        assert!(h.app.model.scroll.content_size.h >= 600.0);
        assert!(h
            .app
            .scene()
            .iter()
            .any(|i| matches!(i, DisplayItem::PushClip { .. })));

        // Wheel scroll down by 120px over the scroll area.
        h.frame(&FrameInput {
            mouse: Some(Point::new(50.0, 50.0)),
            scroll_y: 120.0,
            ..Default::default()
        });
        h.frame(&FrameInput::default());
        assert!((h.app.model.scroll.offset_y - 120.0).abs() < 1.0);

        // Item 5 is now inside the viewport (5 * 30 - 120 = 30px from top).
        let r5 = h.app.find_rect("Item 5").unwrap();
        assert!(r5.y >= 0.0 && r5.y < 100.0);
        h.click_at(center(r5));
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.clicked, vec![5]);

        // Clicking "Below" (outside the scroll area) must not trigger clipped items.
        assert!(h.click_text("Below"));
        assert_eq!(h.app.model.below_clicks, 1);
        assert_eq!(h.app.model.clicked, vec![5]);

        // Extreme wheel scroll clamps at max_offset_y and 0.0.
        h.frame(&FrameInput {
            mouse: Some(Point::new(50.0, 50.0)),
            scroll_y: 99_999.0,
            ..Default::default()
        });
        assert!((h.app.model.scroll.offset_y - h.app.model.scroll.max_offset_y()).abs() < 0.5);
        h.frame(&FrameInput {
            mouse: Some(Point::new(50.0, 50.0)),
            scroll_y: -99_999.0,
            ..Default::default()
        });
        assert_eq!(h.app.model.scroll.offset_y, 0.0);
    }

    #[derive(Default)]
    struct Forms {
        name: String,
        password: String,
        show_password: bool,
        amount: f64,
        qty: f64,
        agree: bool,
        wifi: bool,
        locked_text: String,
        tab: usize,
        fruit: usize,
        phase: f64,
        slider: f64,
    }
    struct FormsApp;
    impl Program for FormsApp {
        type Model = Forms;
        type Msg = ();
        fn update(_: &mut Forms, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(m: &mut Forms, ui: &mut Ui<'_, ()>) {
            ui.form_field(
                "Email",
                Some("We never share it"),
                required_error(&m.name),
                true,
                |ui| {
                    ui.text_input(&mut m.name, "you@example.com", Style::default());
                },
            );
            ui.password_input_shown(
                &mut m.password,
                "Secret",
                Style::default(),
                m.show_password,
                true,
            );
            ui.checkbox(&mut m.show_password, "Show password");
            ui.checkbox_enabled(&mut m.agree, "Locked agree", false);
            ui.text_input_enabled(&mut m.locked_text, "Locked", Style::default(), false);
            ui.toggle_enabled(&mut m.wifi, "Locked Wi-Fi", false);
            ui.tabs_enabled(&mut m.tab, &["One", "Two"], false);
            ui.combo_box_enabled(&mut m.fruit, &["Apple", "Banana"], false);
            ui.number_input(&mut m.amount, 0.0, 100.0, 0.5, "kg", Style::default());
            ui.drag_value(&mut m.qty, 0.0, 10.25, 1.0, "", Style::default());
            let (_, v) = ui.slider(m.slider, Style::default());
            m.slider = v;
            ui.spinner(m.phase, Style::default());
            ui.progress_indeterminate(m.phase, Style::default());
        }
    }

    #[test]
    fn password_is_masked_in_scene_and_a11y_until_shown() {
        let mut h = TestHarness::<FormsApp>::new(
            Forms {
                password: "s3cret!".into(),
                ..Forms::default()
            },
            VP,
        );
        h.frame(&FrameInput::default());
        assert!(h.texts().contains(&"•••••••".to_owned()), "masked bullets");
        assert!(!h.texts().contains(&"s3cret!".to_owned()));
        let pw = h
            .app
            .accessibility_tree()
            .into_iter()
            .find(|n| n.role == AccessRole::TextInput && n.label == "•••••••")
            .expect("password node in a11y tree");
        assert!(!pw.disabled);
        assert!(h.click_text("Show password"));
        assert!(h.texts().contains(&"s3cret!".to_owned()), "revealed text");
        // Typing into the masked field edits the real buffer at the caret.
        assert!(h.click_text("Show password"));
        h.click_text("•••••••");
        h.type_text("x");
        assert_eq!(h.app.model.password.len(), 8);
        assert!(!h.texts().contains(&"s3cret!x".to_owned()));
    }

    #[test]
    fn a_masked_password_cannot_be_copied_or_cut() {
        let mut h = TestHarness::<FormsApp>::new(
            Forms {
                password: "s3cret!".into(),
                ..Forms::default()
            },
            VP,
        );
        h.frame(&FrameInput::default());
        h.click_text("•••••••");
        h.command(EditCommand::SelectAll);
        for command in [EditCommand::Copy, EditCommand::Cut] {
            h.command(command);
            assert_eq!(h.app.take_copied_text(), None, "{command:?}");
        }
        assert_eq!(h.app.model.password, "s3cret!");

        assert!(h.click_text("Show password"));
        h.click_text("s3cret!");
        h.command(EditCommand::SelectAll);
        h.command(EditCommand::Copy);
        assert_eq!(h.app.take_copied_text().as_deref(), Some("s3cret!"));
    }

    #[test]
    fn a_number_can_be_typed_across_redraws() {
        #[derive(Default)]
        struct Typed(f64);
        struct TypedApp;
        impl Program for TypedApp {
            type Model = Typed;
            type Msg = ();
            fn update(_: &mut Typed, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Typed, ui: &mut Ui<'_, ()>) {
                ui.number_input(&mut m.0, -10.0, 10.0, 0.5, "", Style::default());
            }
        }
        let mut h = TestHarness::<TypedApp>::new(Typed(3.0), VP);
        h.frame(&FrameInput::default());
        assert!(h.click_text("3.0"));
        h.command(EditCommand::SelectAll);
        for part in ["-", "4", ".", "5"] {
            h.type_text(part);
            h.frame(&FrameInput::default());
        }
        assert_eq!(h.app.model.0, -4.5);
        assert!(h.texts().contains(&"-4.5".to_owned()), "{:?}", h.texts());
    }

    #[test]
    fn form_field_shows_required_error_then_help() {
        let mut h = TestHarness::<FormsApp>::new(Forms::default(), VP);
        assert!(h.texts().contains(&"This field is required".to_owned()));
        assert!(h.texts().contains(&"*".to_owned()));
        assert!(!h.texts().contains(&"We never share it".to_owned()));
        h.click_text("you@example.com");
        h.type_text("a@b.c");
        // The error was computed before the field ran this frame; the next
        // frame sees the typed value and clears it.
        h.frame(&FrameInput::default());
        assert!(!h.texts().contains(&"This field is required".to_owned()));
        assert!(h.texts().contains(&"We never share it".to_owned()));
    }

    #[test]
    fn number_input_steppers_snap_and_keep_invalid_text() {
        let mut h = TestHarness::<FormsApp>::new(
            Forms {
                amount: 1.0,
                ..Forms::default()
            },
            VP,
        );
        assert!(h.texts().contains(&"1.0".to_owned()));
        assert!(h.texts().contains(&"kg".to_owned()));
        assert!(h.click_text("+"));
        assert_eq!(h.app.model.amount, 1.5);
        assert!(h.click_text("-"));
        assert_eq!(h.app.model.amount, 1.0);
        // Typing a value snaps it to the 0.5 grid.
        h.click_text("1.0");
        h.command(EditCommand::SelectAll);
        h.type_text("2.25");
        assert_eq!(h.app.model.amount, 2.5);
        // Invalid intermediate text is kept, never assigned.
        h.command(EditCommand::SelectAll);
        h.type_text("-");
        assert_eq!(h.app.model.amount, 2.5);
        // External change reformats the field once unfocused.
        h.app.model.amount = 7.0;
        h.click_text("Show password");
        h.frame(&FrameInput::default());
        assert!(h.texts().contains(&"7.0".to_owned()));
    }

    #[test]
    fn drag_value_drags_and_takes_arrow_keys() {
        let mut h = TestHarness::<FormsApp>::new(
            Forms {
                qty: 2.0,
                ..Forms::default()
            },
            VP,
        );
        let r = h.app.find_rect("2").expect("drag value readout");
        let from = center(r);
        h.drag(from, Point::new(from.x + 12.0, from.y));
        assert_eq!(h.app.model.qty, 5.0, "12px at 4px per step of 1");
        // Keyboard: tab to the slider-role node, then arrows/Home.
        let node = h
            .app
            .accessibility_tree()
            .into_iter()
            .find(|n| n.role == AccessRole::Slider && n.label == "5")
            .expect("drag value in a11y tree");
        for _ in 0..24 {
            if h.focused_access().is_some_and(|n| n.id == node.id) {
                break;
            }
            h.press(KeyAction::Tab);
        }
        assert_eq!(h.focused_access().map(|n| n.id), Some(node.id));
        h.press(KeyAction::Right);
        assert_eq!(h.app.model.qty, 6.0);
        h.press(KeyAction::Home);
        assert_eq!(h.app.model.qty, 0.0);
        h.press(KeyAction::End);
        assert_eq!(h.app.model.qty, 10.25);
        assert!(h.texts().iter().any(|text| text == "10.25"));
    }

    #[test]
    fn disabled_form_widgets_neither_change_nor_enable() {
        let mut h = TestHarness::<FormsApp>::new(
            Forms {
                agree: true,
                wifi: true,
                ..Forms::default()
            },
            VP,
        );
        h.click_text("Locked agree");
        assert!(h.app.model.agree, "disabled checkbox did not flip");
        let node = h.find_access(AccessRole::CheckBox, "Locked agree").unwrap();
        assert!(node.disabled, "checkbox exported as disabled");
        h.click_text("Locked Wi-Fi");
        assert!(h.app.model.wifi, "disabled toggle did not flip");
        h.click_text("Two");
        assert_eq!(h.app.model.tab, 0, "disabled tabs did not change");
        h.click_text("Apple");
        assert_eq!(h.app.model.fruit, 0);
        assert!(
            !h.texts().contains(&"Banana".to_owned()),
            "disabled combo stayed closed"
        );
        h.click_text("Locked");
        h.type_text("z");
        assert_eq!(h.app.model.locked_text, "", "disabled field took no text");
    }

    #[test]
    fn spinner_and_indeterminate_progress_repaint_only_when_phase_moves() {
        let mut h = TestHarness::<FormsApp>::new(
            Forms {
                phase: 0.25,
                ..Forms::default()
            },
            VP,
        );
        assert!(
            h.frame(&FrameInput::default()).skipped,
            "static phase: idle frame is skipped"
        );
        h.app.model.phase = 0.5;
        let stats = h.frame(&FrameInput::default());
        assert!(!stats.skipped, "advanced phase repaints");
        assert!(
            h.app
                .scene()
                .iter()
                .any(|i| matches!(i, DisplayItem::Line { .. })),
            "spinner arc is painted"
        );
    }

    #[test]
    fn slider_and_checkbox_take_keyboard_input() {
        let mut h = TestHarness::<FormsApp>::new(
            Forms {
                slider: 0.5,
                ..Forms::default()
            },
            VP,
        );
        let slider_id = h
            .app
            .accessibility_tree()
            .into_iter()
            .find(|n| n.role == AccessRole::Slider && n.label.is_empty())
            .expect("slider in a11y tree")
            .id;
        let check_id = h
            .find_access(AccessRole::CheckBox, "Show password")
            .unwrap()
            .id;
        for _ in 0..32 {
            if h.focused_access().is_some_and(|n| n.id == slider_id) {
                break;
            }
            h.press(KeyAction::Tab);
        }
        assert_eq!(h.focused_access().map(|n| n.id), Some(slider_id));
        h.press(KeyAction::Right);
        assert!((h.app.model.slider - 0.55).abs() < 1e-9);
        h.press(KeyAction::End);
        assert_eq!(h.app.model.slider, 1.0);
        h.press(KeyAction::Left);
        assert!((h.app.model.slider - 0.95).abs() < 1e-9);
        // Checkbox flips on Space once focused.
        for _ in 0..32 {
            if h.focused_access().is_some_and(|n| n.id == check_id) {
                break;
            }
            h.press(KeyAction::Tab);
        }
        assert_eq!(h.focused_access().map(|n| n.id), Some(check_id));
        h.press(KeyAction::Space);
        assert!(h.app.model.show_password);
    }

    #[test]
    fn tree_item_toggles_and_selects() {
        struct State {
            expanded: bool,
            selected: bool,
        }
        struct TreeApp;
        impl Program for TreeApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                if ui.tree_item(1, "src", &mut m.expanded, m.selected, true)
                    == TreeItemEvent::Selected
                {
                    m.selected = true;
                }
            }
        }
        let mut h = TestHarness::<TreeApp>::new(
            State {
                expanded: false,
                selected: false,
            },
            VP,
        );
        let toggle = h
            .find_access(AccessRole::Button, "Toggle src")
            .unwrap()
            .rect;
        h.click_at(center(toggle));
        assert!(h.app.model.expanded);

        let row = h.find_access(AccessRole::Button, "src").unwrap().rect;
        h.click_at(center(row));
        assert!(h.app.model.selected);
    }

    #[test]
    fn image_placeholder_exposes_alt_text() {
        struct ImgApp;
        impl Program for ImgApp {
            type Model = ();
            type Msg = ();
            fn update(_: &mut (), _: ()) -> Task<()> {
                Task::none()
            }
            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.image_placeholder(120.0, 80.0, "Avatar preview", 8.0);
            }
        }
        let h = TestHarness::<ImgApp>::new((), VP);
        let node = h
            .find_access(AccessRole::Generic, "Avatar preview")
            .expect("placeholder in a11y tree");
        assert!((node.rect.w - 120.0).abs() < 1.0);
        assert!((node.rect.h - 80.0).abs() < 1.0);
    }

    #[test]
    fn snap_scroll_and_refresh_bar() {
        assert_eq!(Ui::<()>::snap_scroll_offset(47.0, 50.0, 200.0), 50.0);
        assert_eq!(Ui::<()>::snap_scroll_offset(22.0, 50.0, 200.0), 0.0);
        assert_eq!(Ui::<()>::snap_scroll_offset(240.0, 50.0, 200.0), 200.0);
        assert_eq!(Ui::<()>::snap_scroll_offset(33.0, 0.0, 100.0), 33.0);

        struct State {
            refreshing: bool,
            count: usize,
        }
        struct RefApp;
        impl Program for RefApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                if ui.refresh_bar(m.refreshing, "Refreshing...") {
                    m.count += 1;
                    m.refreshing = true;
                }
            }
        }
        let mut h = TestHarness::<RefApp>::new(
            State {
                refreshing: false,
                count: 0,
            },
            VP,
        );
        let btn = h.find_access(AccessRole::Button, "Refresh").unwrap().rect;
        h.click_at(center(btn));
        assert_eq!(h.app.model.count, 1);
        assert!(h.app.model.refreshing);
        h.frame(&FrameInput::default());
        assert!(h.find_access(AccessRole::Button, "Refresh").is_none());
    }

    #[test]
    fn rich_menu_handles_checked_shortcut_and_disabled() {
        struct State {
            picked: Option<usize>,
        }
        struct MenuApp;
        impl Program for MenuApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                let entries = [
                    RichMenuEntry::Item {
                        label: "Save",
                        shortcut: Some("Ctrl+S"),
                        checked: None,
                        disabled: false,
                    },
                    RichMenuEntry::Separator,
                    RichMenuEntry::Item {
                        label: "Wrap",
                        shortcut: None,
                        checked: Some(true),
                        disabled: false,
                    },
                    RichMenuEntry::Item {
                        label: "Delete",
                        shortcut: None,
                        checked: None,
                        disabled: true,
                    },
                ];
                if let Some(i) = ui.rich_menu(&entries) {
                    m.picked = Some(i);
                }
            }
        }
        let mut h = TestHarness::<MenuApp>::new(State { picked: None }, VP);
        let del = h.find_access(AccessRole::Button, "Delete").unwrap().rect;
        h.click_at(center(del));
        assert_eq!(h.app.model.picked, None);

        let wrap = h.find_access(AccessRole::Button, "[x] Wrap").unwrap().rect;
        h.click_at(center(wrap));
        assert_eq!(h.app.model.picked, Some(2));
    }

    #[test]
    fn flow_grid_renders_all_cells() {
        struct GridApp;
        impl Program for GridApp {
            type Model = ();
            type Msg = ();
            fn update(_: &mut (), _: ()) -> Task<()> {
                Task::none()
            }
            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.flow_grid(2, 5, 4.0, |ui, i| {
                    ui.label(format!("C{i}"));
                });
            }
        }
        let h = TestHarness::<GridApp>::new((), VP);
        let c0 = h.app.find_rect("C0").unwrap();
        let c1 = h.app.find_rect("C1").unwrap();
        let c2 = h.app.find_rect("C2").unwrap();
        let c4 = h.app.find_rect("C4").unwrap();
        assert!((c0.y - c1.y).abs() < 1.0);
        assert!(c2.y > c0.y);
        assert!(c4.y > c2.y);
    }

    #[test]
    fn command_palette_grouped_filters_and_picks() {
        struct State {
            query: String,
            picked: Option<String>,
        }
        struct CmdApp;
        impl Program for CmdApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                let entries = [
                    CommandEntry::new("file.save", "File", "Save File", Some("Ctrl+S"), false),
                    CommandEntry::new("view.zoom", "View", "Zoom In", Some("Ctrl++"), true),
                ];
                if let Some(id) = ui.command_palette_grouped(&mut m.query, &entries) {
                    m.picked = Some(id.to_owned());
                }
            }
        }
        let mut h = TestHarness::<CmdApp>::new(
            State {
                query: String::new(),
                picked: None,
            },
            VP,
        );
        assert!(h
            .find_access(AccessRole::Button, "Save File  [Ctrl+S]")
            .is_some());
        let zoom = h
            .find_access(AccessRole::Button, "Zoom In  [Ctrl++]")
            .unwrap()
            .rect;
        h.click_at(center(zoom));
        assert_eq!(h.app.model.picked.as_deref(), Some("view.zoom"));
        // Filter excludes Save File.
        h.app.model.query = "zoom".into();
        h.frame(&FrameInput::default());
        assert!(h
            .find_access(AccessRole::Button, "Save File  [Ctrl+S]")
            .is_none());
    }

    #[test]
    fn hyperlink_fires_and_exposes_url() {
        struct State {
            opened: bool,
        }
        struct LinkApp;
        impl Program for LinkApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                if ui.hyperlink("Docs", "https://example.test/docs") {
                    m.opened = true;
                }
            }
        }
        let mut h = TestHarness::<LinkApp>::new(State { opened: false }, VP);
        let rect = h
            .find_access(AccessRole::Button, "Docs (https://example.test/docs)")
            .expect("hyperlink in a11y tree")
            .rect;
        h.click_at(center(rect));
        assert!(h.app.model.opened);
    }

    #[test]
    fn aspect_box_and_positioned_overlay() {
        struct AspectApp;
        impl Program for AspectApp {
            type Model = ();
            type Msg = ();
            fn update(_: &mut (), _: ()) -> Task<()> {
                Task::none()
            }
            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.aspect_box(160.0, 16.0 / 9.0, Style::default(), |ui| {
                    ui.label("16:9");
                });
                ui.positioned_overlay(42, Point::new(20.0, 30.0), Style::default(), |ui| {
                    ui.label("Pinned");
                });
            }
        }
        let h = TestHarness::<AspectApp>::new((), VP);
        let pinned = h.app.find_rect("Pinned").expect("overlay label");
        assert!((pinned.x - 20.0).abs() < 1.0);
        assert!((pinned.y - 30.0).abs() < 1.0);
        let inner = h.app.find_rect("16:9").expect("aspect child");
        assert!(inner.w <= 160.0);
    }

    #[test]
    fn popover_toggles_and_closes_on_escape() {
        struct State {
            open: bool,
            action: usize,
        }
        struct PopApp;
        impl Program for PopApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                ui.popover(&mut m.open, "Info", |ui| {
                    if ui.button("Apply") {
                        m.action += 1;
                    }
                });
            }
        }
        let mut h = TestHarness::<PopApp>::new(
            State {
                open: false,
                action: 0,
            },
            VP,
        );
        assert!(h.find_access(AccessRole::Button, "Apply").is_none());
        let trigger = h.find_access(AccessRole::Button, "Info").unwrap().rect;
        h.click_at(center(trigger));
        assert!(h.app.model.open);
        let apply = h.find_access(AccessRole::Button, "Apply").unwrap().rect;
        h.click_at(center(apply));
        assert_eq!(h.app.model.action, 1);
        h.press(KeyAction::Escape);
        assert!(!h.app.model.open);
    }

    #[test]
    fn tooltip_placement_flips_and_shows_on_focus() {
        let vp = Size::new(200.0, 100.0);
        let tip = Size::new(60.0, 20.0);
        // Near top edge: flips to Bottom.
        let p = TooltipPlacement::Top.position_for(Rect::new(80.0, 2.0, 40.0, 20.0), tip, vp, 4.0);
        assert!(p.y >= 26.0);
        // Near bottom edge: flips to Top.
        let p =
            TooltipPlacement::Bottom.position_for(Rect::new(80.0, 78.0, 40.0, 20.0), tip, vp, 4.0);
        assert!(p.y <= 54.0);
        // Near left edge: flips to Right.
        let p = TooltipPlacement::Left.position_for(Rect::new(2.0, 40.0, 40.0, 20.0), tip, vp, 4.0);
        assert!(p.x >= 46.0);
        // Near right edge: flips to Left.
        let p =
            TooltipPlacement::Right.position_for(Rect::new(158.0, 40.0, 40.0, 20.0), tip, vp, 4.0);
        assert!(p.x <= 94.0);
    }

    #[test]
    fn input_filter_and_validated_text_input() {
        assert_eq!(InputFilter::Digits.sanitize("a1b2c3d4", Some(3)), "123");
        assert_eq!(
            InputFilter::AsciiAlphanumeric.sanitize("hi_there! 42", None),
            "hithere42"
        );
        assert_eq!(
            InputFilter::Identifier.sanitize("my-app_1.0!", None),
            "my-app_1.0"
        );

        struct State {
            code: String,
        }
        struct ValidApp;
        impl Program for ValidApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                let _ = ui.validated_text_input(
                    &mut m.code,
                    "PIN",
                    InputFilter::Digits,
                    Some(4),
                    |s| {
                        if s.len() == 4 {
                            Ok(())
                        } else {
                            Err("Enter 4 digits")
                        }
                    },
                );
            }
        }
        let mut h = TestHarness::<ValidApp>::new(
            State {
                code: "12ab345".into(),
            },
            VP,
        );
        assert_eq!(h.app.model.code, "12ab345");
        assert!(h.click_text("12ab345"));
        h.command(EditCommand::SelectAll);
        h.type_text("12xy345");
        assert_eq!(h.app.model.code, "1234");
    }

    #[test]
    fn split_button_and_button_group_interact() {
        struct State {
            menu_open: bool,
            primary_clicks: usize,
            chosen_opt: Option<usize>,
            group_click: Option<usize>,
        }
        struct SplitApp;
        impl Program for SplitApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                match ui.split_button(&mut m.menu_open, "Save", &["Save As", "Export"]) {
                    SplitButtonEvent::Primary => m.primary_clicks += 1,
                    SplitButtonEvent::Option(i) => m.chosen_opt = Some(i),
                    SplitButtonEvent::None => {}
                }
                if let Some(i) = ui.button_group(&["Cut", "Copy", "Paste"]) {
                    m.group_click = Some(i);
                }
            }
        }
        let mut h = TestHarness::<SplitApp>::new(
            State {
                menu_open: false,
                primary_clicks: 0,
                chosen_opt: None,
                group_click: None,
            },
            VP,
        );
        let save = h.find_access(AccessRole::Button, "Save").unwrap().rect;
        h.click_at(center(save));
        assert_eq!(h.app.model.primary_clicks, 1);

        let toggle = h
            .find_access(AccessRole::Button, "Save options")
            .unwrap()
            .rect;
        h.click_at(center(toggle));
        assert!(h.app.model.menu_open);

        let export = h.find_access(AccessRole::Button, "Export").unwrap().rect;
        h.click_at(center(export));
        assert_eq!(h.app.model.chosen_opt, Some(1));
        assert!(!h.app.model.menu_open);

        let copy = h.find_access(AccessRole::Button, "Copy").unwrap().rect;
        h.click_at(center(copy));
        assert_eq!(h.app.model.group_click, Some(1));
    }

    #[test]
    fn drawer_opens_and_dismisses_with_esc_or_close() {
        struct State {
            open: bool,
            edge: SheetEdge,
            dismissed: usize,
        }
        struct DrawerApp;
        impl Program for DrawerApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                if ui.drawer(&mut m.open, m.edge, "Filters", 220.0, |ui| {
                    ui.label("Drawer body");
                }) {
                    m.dismissed += 1;
                }
            }
        }
        let mut h = TestHarness::<DrawerApp>::new(
            State {
                open: true,
                edge: SheetEdge::Right,
                dismissed: 0,
            },
            VP,
        );
        assert!(h.find_access(AccessRole::Button, "Close").is_some());
        h.press(KeyAction::Escape);
        assert!(!h.app.model.open);
        assert_eq!(h.app.model.dismissed, 1);

        // Reopen as bottom sheet and close via button.
        h.app.model.open = true;
        h.app.model.edge = SheetEdge::Bottom;
        h.frame(&FrameInput::default());
        let close = h.find_access(AccessRole::Button, "Close").unwrap().rect;
        h.click_at(center(close));
        assert!(!h.app.model.open);
        assert_eq!(h.app.model.dismissed, 2);
    }

    #[test]
    fn nav_rail_bottom_nav_and_fab_interact() {
        struct State {
            rail: usize,
            bottom: usize,
            fab_clicks: usize,
        }
        struct NavApp;
        impl Program for NavApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                let items = [NavItem::new("H", "Home"), NavItem::new("S", "Settings")];
                let _ = ui.navigation_rail(&mut m.rail, &items);
                let bottom_items = [NavItem::new("F", "Feed"), NavItem::new("P", "Profile")];
                let _ = ui.bottom_nav(&mut m.bottom, &bottom_items);
                if ui.fab("+", FabCorner::BottomRight) {
                    m.fab_clicks += 1;
                }
            }
        }
        let mut h = TestHarness::<NavApp>::new(
            State {
                rail: 0,
                bottom: 0,
                fab_clicks: 0,
            },
            VP,
        );
        let settings = h.find_access(AccessRole::Button, "Settings").unwrap().rect;
        h.click_at(center(settings));
        assert_eq!(h.app.model.rail, 1);

        let profile = h.find_access(AccessRole::Button, "Profile").unwrap().rect;
        h.click_at(center(profile));
        assert_eq!(h.app.model.bottom, 1);

        let fab = h.find_access(AccessRole::Button, "+").unwrap().rect;
        h.click_at(center(fab));
        assert_eq!(h.app.model.fab_clicks, 1);
    }

    #[test]
    fn alert_dialog_and_toast_countdown_interact() {
        struct State {
            alert_open: bool,
            acked: usize,
            toast_action: usize,
            toast_dismissed: usize,
        }
        struct AlertToastApp;
        impl Program for AlertToastApp {
            type Model = State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                match ui.toast_with_progress(
                    "Deleted item",
                    ToastLevel::Warning,
                    2.5,
                    5.0,
                    Some("Undo"),
                ) {
                    ToastResponse::Action => m.toast_action += 1,
                    ToastResponse::Dismissed => m.toast_dismissed += 1,
                    ToastResponse::None => {}
                }
                if ui.alert_dialog(&mut m.alert_open, "Notice", "Saved locally.", "OK") {
                    m.acked += 1;
                }
            }
        }
        let mut h = TestHarness::<AlertToastApp>::new(
            State {
                alert_open: true,
                acked: 0,
                toast_action: 0,
                toast_dismissed: 0,
            },
            VP,
        );
        assert!(h
            .find_access(AccessRole::ProgressBar, "Time remaining")
            .is_some());
        h.press(KeyAction::Escape);
        assert!(!h.app.model.alert_open);
        assert_eq!(h.app.model.acked, 1);
        // Settle frame so modal clears before clicking toast buttons.
        h.frame(&FrameInput::default());
        let undo = h.find_access(AccessRole::Button, "Undo").unwrap().rect;
        h.click_at(center(undo));
        assert_eq!(h.app.model.toast_action, 1);
        let dismiss = h.find_access(AccessRole::Button, "Dismiss").unwrap().rect;
        h.click_at(center(dismiss));
        assert_eq!(h.app.model.toast_dismissed, 1);
    }

    #[test]
    fn widgets_pack_7_interactions() {
        struct Pack7State {
            mode: usize,
            left: Vec<String>,
            right: Vec<String>,
            split: f64,
            toc: usize,
            remaining: usize,
            loaded: usize,
        }
        struct Pack7App;
        impl Program for Pack7App {
            type Model = Pack7State;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                let _ = ui.toggle_group(&mut m.mode, &["Day", "Week"]);
                let _ = ui.transfer_list(&mut m.left, &mut m.right, "Available", "Selected");
                let _ = ui.before_after_slider(&mut m.split, "Before", "After");
                let _ = ui.toc_outline(&[(0, "Intro"), (1, "Details")], &mut m.toc);
                if ui.infinite_scroll_sentinel(m.remaining, "Load more") {
                    m.remaining = 0;
                    m.loaded += 1;
                }
            }
        }
        let mut h = TestHarness::<Pack7App>::new(
            Pack7State {
                mode: 0,
                left: vec!["Alpha".into()],
                right: vec!["Beta".into()],
                split: 0.4,
                toc: 0,
                remaining: 5,
                loaded: 0,
            },
            Size { w: 600.0, h: 600.0 },
        );
        let week = h.find_access(AccessRole::Button, "Week").unwrap().rect;
        h.click_at(center(week));
        assert_eq!(h.app.model.mode, 1);

        let alpha = h.find_access(AccessRole::Button, "Alpha").unwrap().rect;
        h.click_at(center(alpha));
        assert!(h.app.model.left.is_empty());
        assert_eq!(h.app.model.right, vec!["Beta", "Alpha"]);

        let details = h.find_access(AccessRole::Button, "Details").unwrap().rect;
        h.click_at(center(details));
        assert_eq!(h.app.model.toc, 1);

        let more = h
            .find_access(AccessRole::Button, "Load more (5)")
            .unwrap()
            .rect;
        h.click_at(center(more));
        assert_eq!(h.app.model.remaining, 0);
        assert_eq!(h.app.model.loaded, 1);
    }

    #[test]
    fn widgets_pack_6_battery_signal_and_sparkline() {
        struct AppM;
        impl Program for AppM {
            type Model = ();
            type Msg = ();
            fn update(_: &mut (), (): ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.column(Style::default().gap(6.0), |ui| {
                    ui.battery_indicator(0.75, true);
                    ui.battery_indicator(f32::NAN, false);
                    ui.signal_strength(3, 5);
                    ui.sparkline(&[1.0, 4.0, f32::NAN, 2.0], 24.0);
                });
            }
        }
        let mut h = TestHarness::<AppM>::new((), Size::new(320.0, 240.0));
        h.frame(&FrameInput::default());
        assert!(h.texts().iter().any(|t| t == "75%+"));
        assert!(h.texts().iter().any(|t| t == "0%"));
        assert!(h.frame(&FrameInput::default()).skipped);
    }

    #[test]
    fn widgets_pack_5_avatar_otp_relative_time_autosave_confirm_button() {
        #[derive(Default)]
        struct M {
            code: String,
            armed: bool,
            confirmed: bool,
            saving: bool,
        }
        struct AppM;
        impl Program for AppM {
            type Model = M;
            type Msg = ();
            fn update(_: &mut M, (): ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(m: &mut M, ui: &mut Ui<'_, ()>) {
                ui.column(Style::default().gap(6.0), |ui| {
                    ui.avatar("GD", 32.0);
                    ui.otp_input(&mut m.code, 4);
                    ui.relative_time_label(300);
                    ui.autosave_status(m.saving, false);
                    if ui.confirm_action_button("Reset", &mut m.armed) {
                        m.confirmed = true;
                    }
                });
            }
        }
        let mut h = TestHarness::<AppM>::new(M::default(), Size::new(400.0, 400.0));
        h.frame(&FrameInput::default());
        assert!(h.texts().iter().any(|t| t == "GD"));
        assert!(h.texts().iter().any(|t| t == "5m ago"));
        assert!(h.texts().iter().any(|t| t == "Saved"));

        h.type_text("12a345");
        assert_eq!(
            h.app.model.code, "1234",
            "OTP filters non-digits and caps length"
        );

        assert!(h.click_text("Reset"));
        assert!(h.app.model.armed && !h.app.model.confirmed);
        assert!(h.click_text("Confirm Reset"));
        assert!(!h.app.model.armed && h.app.model.confirmed);
    }

    #[test]
    fn widgets_pack_4_range_accordion_tile_callout_description_wizard_counter() {
        #[derive(Default)]
        struct M {
            low: f64,
            high: f64,
            open: Option<usize>,
            selected: bool,
        }
        struct AppM;
        impl Program for AppM {
            type Model = M;
            type Msg = ();
            fn update(_: &mut M, (): ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(m: &mut M, ui: &mut Ui<'_, ()>) {
                ui.column(Style::default().gap(6.0), |ui| {
                    ui.range_slider(&mut m.low, &mut m.high, 0.0, 100.0);
                    ui.accordion(&mut m.open, &["First", "Second"], |ui, i| {
                        ui.label_fmt(format_args!("Body {i}"));
                    });
                    if ui.list_tile("Profile", "Edit details", m.selected) {
                        m.selected = !m.selected;
                    }
                    ui.callout("Warning", "Check settings", true);
                    ui.description_list(&[("Version", "0.2.3")]);
                    ui.wizard_steps(1, &["Account", "Plan", "Done"]);
                    ui.text_counter("hello world");
                });
            }
        }
        let mut h = TestHarness::<AppM>::new(
            M {
                low: 20.0,
                high: 80.0,
                open: Some(0),
                selected: false,
            },
            Size::new(400.0, 480.0),
        );
        h.frame(&FrameInput::default());
        assert!(h.texts().iter().any(|t| t == "Body 0"));
        assert!(!h.texts().iter().any(|t| t == "Body 1"));
        assert!(h.texts().iter().any(|t| t == "2 words · 11 chars"));
        assert!(h.texts().iter().any(|t| t == "Check settings"));
        assert!(h.texts().iter().any(|t| t == "0.2.3"));

        // Opening second accordion section closes the first.
        assert!(h.click_text("Second"));
        assert_eq!(h.app.model.open, Some(1));
        assert!(!h.texts().iter().any(|t| t == "Body 0"));
        assert!(h.texts().iter().any(|t| t == "Body 1"));

        // Clicking list tile toggles selection.
        assert!(h.click_text("Profile"));
        assert!(h.app.model.selected);
    }

    #[test]
    fn widgets_pack_3_badge_chip_breadcrumb_pagination_rating_containers() {
        #[derive(Default)]
        struct M {
            chip_clicked: bool,
            chip_removed: bool,
            crumb: Option<usize>,
            page: usize,
            stars: usize,
        }
        struct AppM;
        impl Program for AppM {
            type Model = M;
            type Msg = ();
            fn update(_: &mut M, (): ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(m: &mut M, ui: &mut Ui<'_, ()>) {
                ui.column(Style::default().gap(6.0), |ui| {
                    ui.card(|ui| {
                        ui.badge("NEW");
                        ui.skeleton(80.0, 12.0, 4.0);
                        let (c, r) = ui.chip("rust", true, true);
                        m.chip_clicked |= c;
                        m.chip_removed |= r;
                    });
                    ui.labeled_frame("Nav", |ui| {
                        if let Some(i) = ui.breadcrumb(&["Home", "Docs", "Widgets"]) {
                            m.crumb = Some(i);
                        }
                        ui.pagination(&mut m.page, 3);
                        ui.rating(&mut m.stars, 5);
                    });
                    ui.status_bar(|ui| {
                        ui.label("Ready");
                    });
                });
            }
        }
        let mut h = TestHarness::<AppM>::new(M::default(), Size::new(400.0, 400.0));
        h.frame(&FrameInput::default());
        assert!(h.texts().iter().any(|t| t == "NEW"));
        assert!(h.texts().iter().any(|t| t == "1 / 3"));
        assert!(h.texts().iter().any(|t| t == "Ready"));

        assert!(h.click_text("rust"));
        assert!(h.app.model.chip_clicked);
        let rm = h.find_access(AccessRole::Button, "Remove rust").unwrap();
        assert!(h.click_access(rm.id));
        assert!(h.app.model.chip_removed);

        assert!(h.click_text("Docs"));
        assert_eq!(h.app.model.crumb, Some(1));

        assert!(h.click_text("Next"));
        assert_eq!(h.app.model.page, 1);

        let star = h.find_access(AccessRole::Button, "4 of 5 stars").unwrap();
        assert!(h.click_access(star.id));
        assert_eq!(h.app.model.stars, 4);
    }

    #[test]
    fn searchable_combo_multi_select_slider_stepped_and_confirm_dialog() {
        #[derive(Default)]
        struct M {
            choice: usize,
            filter: String,
            multi: [bool; 3],
            vol: f64,
            confirm_open: bool,
            decision: Option<bool>,
        }
        struct AppM;
        impl Program for AppM {
            type Model = M;
            type Msg = ();
            fn update(_: &mut M, (): ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(m: &mut M, ui: &mut Ui<'_, ()>) {
                ui.column(Style::default().gap(6.0), |ui| {
                    ui.searchable_combo_box(
                        &mut m.choice,
                        &mut m.filter,
                        &["Apple", "Banana", "Cherry"],
                    );
                    ui.multi_select(&mut m.multi, &["A", "B", "C"], "Pick tags");
                    ui.slider_stepped(&mut m.vol, 0.0, 10.0, 2.5, "Volume");
                });
                if m.confirm_open {
                    if let Some(d) = ui.confirm_dialog("Delete?", "Cannot undo.", "Delete", true) {
                        m.decision = Some(d);
                        m.confirm_open = false;
                    }
                }
            }
        }
        let mut h = TestHarness::<AppM>::new(
            M {
                vol: 5.0,
                confirm_open: true,
                ..M::default()
            },
            VP,
        );
        h.frame(&FrameInput::default());
        assert!(h.texts().iter().any(|t| t == "5.00"));
        assert!(h.texts().iter().any(|t| t == "Delete?"));
        h.press(KeyAction::Escape);
        assert_eq!(h.app.model.decision, Some(false));
        assert!(!h.app.model.confirm_open);
        h.frame(&FrameInput::default()); // settle modal close

        // Open searchable combo and pick Cherry via filtering.
        assert!(h.click_text("Apple"));
        h.frame(&FrameInput::default());
        h.type_text("che");
        assert!(h.click_text("Cherry"));
        assert_eq!(h.app.model.choice, 2);

        // Open multi-select and toggle two items.
        assert!(h.click_text("Pick tags"));
        h.frame(&FrameInput::default());
        assert!(h.click_text("A"));
        assert!(h.click_text("C"));
        assert_eq!(h.app.model.multi, [true, false, true]);
    }

    #[test]
    fn search_tri_checkbox_variants_and_icon_button() {
        #[derive(Default)]
        struct M {
            query: String,
            submitted: u32,
            state: CheckState,
            danger_clicks: u32,
            icon_clicks: u32,
        }
        struct AppM;
        impl Program for AppM {
            type Model = M;
            type Msg = ();
            fn update(_: &mut M, (): ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(m: &mut M, ui: &mut Ui<'_, ()>) {
                ui.column(Style::default(), |ui| {
                    let (_, sub) = ui.search_field(&mut m.query, "Search");
                    if sub {
                        m.submitted += 1;
                    }
                    ui.tri_checkbox(&mut m.state, "Select all");
                    if ui.button_variant("Delete", ButtonVariant::Danger) {
                        m.danger_clicks += 1;
                    }
                    if ui.icon_button("+", "Add item") {
                        m.icon_clicks += 1;
                    }
                });
            }
        }
        let mut h = TestHarness::<AppM>::new(
            M {
                state: CheckState::Indeterminate,
                ..M::default()
            },
            VP,
        );
        h.frame(&FrameInput::default());
        h.type_text("rust");
        assert_eq!(h.app.model.query, "rust");
        h.press(KeyAction::Enter);
        assert_eq!(h.app.model.submitted, 1);
        assert!(h.find_access(AccessRole::Button, "Clear search").is_some());
        h.press(KeyAction::Escape);
        assert!(h.app.model.query.is_empty());

        // Tri-state checkbox: Indeterminate -> Checked -> Unchecked -> Checked.
        assert!(h.find_access(AccessRole::CheckBox, "Select all").is_some());
        assert!(h.click_text("Select all"));
        assert_eq!(h.app.model.state, CheckState::Checked);
        assert!(h.click_text("Select all"));
        assert_eq!(h.app.model.state, CheckState::Unchecked);

        // Danger button variant and icon button with mandatory a11y label.
        assert!(h.click_text("Delete"));
        assert_eq!(h.app.model.danger_clicks, 1);
        let add = h
            .find_access(AccessRole::Button, "Add item")
            .expect("icon button");
        assert!(h.click_access(add.id));
        assert_eq!(h.app.model.icon_clicks, 1);
    }
    #[test]
    fn number_snapping_keeps_unbounded_and_extreme_finite_input_finite() {
        for (value, lo, hi, step) in [
            (43.0, f64::NEG_INFINITY, f64::INFINITY, 1.0),
            (1e308, f64::NEG_INFINITY, f64::INFINITY, 1e-300),
            (1e308, -1e308, f64::INFINITY, 1.0),
        ] {
            assert_eq!(snap_number(value, lo, hi, step), value);
        }
        assert_eq!(snap_number(f64::NAN, f64::NEG_INFINITY, -10.0, 1.0), -10.0);
        assert_eq!(
            format_number(43.0, f64::NEG_INFINITY, f64::INFINITY, 1.0, ""),
            "43"
        );
    }
}
