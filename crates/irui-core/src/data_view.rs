//! Data-view math and selection models (`no_std`, zero deps):
//!
//! - [`TableSelection`]: multi-row selection with single click, Ctrl-toggle,
//!   Shift-range, and select-all (`W36`).
//! - [`VariableHeightIndex`]: Fenwick-tree prefix sums for `O(log n)`
//!   variable-height virtual list scrolling (`W40`).
//! - [`PlotBounds`]: coordinate mapping and nice tick calculation for plots
//!   (List 4 N29 / ImPlot).
//! - [`simulate_cvd`]: colour-vision deficiency preview simulation (List 2 B).

use alloc::collections::BTreeSet;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

use crate::core::Color;

/// Multi-row selection state supporting single, toggle, range, and select-all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableSelection {
    selected: BTreeSet<usize>,
    anchor: Option<usize>,
}

impl TableSelection {
    /// Create an empty selection.
    pub fn new() -> Self {
        Self::default()
    }

    /// Selected row indices in ascending order.
    pub fn selected(&self) -> &BTreeSet<usize> {
        &self.selected
    }

    /// True when `row` is selected.
    pub fn contains(&self, row: usize) -> bool {
        self.selected.contains(&row)
    }

    /// Number of selected rows.
    pub fn len(&self) -> usize {
        self.selected.len()
    }

    /// True when no rows are selected.
    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }

    /// Clear selection and anchor.
    pub fn clear(&mut self) {
        self.selected.clear();
        self.anchor = None;
    }

    /// Select only `row` and update the range anchor.
    pub fn select_single(&mut self, row: usize) {
        self.selected.clear();
        self.selected.insert(row);
        self.anchor = Some(row);
    }

    /// Toggle `row` (Ctrl/Cmd-click behaviour) and update the range anchor.
    pub fn toggle(&mut self, row: usize) {
        if !self.selected.remove(&row) {
            self.selected.insert(row);
        }
        self.anchor = Some(row);
    }

    /// Extend/replace selection from the anchor to `row` (Shift-click behaviour).
    pub fn select_range_to(&mut self, row: usize, additive: bool) {
        let start = self.anchor.unwrap_or(row);
        if !additive {
            self.selected.clear();
        }
        let (lo, hi) = if start <= row {
            (start, row)
        } else {
            (row, start)
        };
        for i in lo..=hi {
            self.selected.insert(i);
        }
        if self.anchor.is_none() {
            self.anchor = Some(row);
        }
    }

    /// Select every row in `0..row_count`.
    pub fn select_all(&mut self, row_count: usize) {
        self.selected.clear();
        self.selected.extend(0..row_count);
    }
}

/// Fenwick-tree prefix-sum index for variable-height virtual lists.
///
/// Updates and offset lookups run in `O(log n)` time so scrolling 100k+
/// variable-height rows stays constant-cost.
#[derive(Clone, Debug, PartialEq)]
pub struct VariableHeightIndex {
    heights: Vec<f32>,
    tree: Vec<f64>,
}

impl VariableHeightIndex {
    /// Build an index for `count` rows initially sized to `default_height`.
    pub fn new(count: usize, default_height: f32) -> Self {
        let h = if default_height.is_finite() {
            default_height.max(0.0)
        } else {
            0.0
        };
        let mut idx = Self {
            heights: vec![0.0; count],
            tree: vec![0.0; count + 1],
        };
        for i in 0..count {
            idx.set_height(i, h);
        }
        idx
    }

    /// Number of rows indexed.
    pub fn len(&self) -> usize {
        self.heights.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    /// Current height of row `i`.
    pub fn height(&self, i: usize) -> f32 {
        self.heights.get(i).copied().unwrap_or(0.0)
    }

    /// Update row `i`'s height in `O(log n)`.
    pub fn set_height(&mut self, i: usize, height: f32) {
        if i >= self.heights.len() {
            return;
        }
        let h = if height.is_finite() && height > 0.0 {
            height
        } else {
            0.0
        };
        let delta = f64::from(h) - f64::from(self.heights[i]);
        self.heights[i] = h;
        let mut k = i + 1;
        while k < self.tree.len() {
            self.tree[k] += delta;
            k += k & k.wrapping_neg();
        }
    }

    /// Cumulative Y offset of row `i` (exclusive of row `i` itself).
    pub fn offset_of(&self, i: usize) -> f64 {
        let mut sum = 0.0;
        let mut k = i.min(self.heights.len());
        while k > 0 {
            sum += self.tree[k];
            k -= k & k.wrapping_neg();
        }
        sum
    }

    /// Total height of all rows.
    pub fn total_height(&self) -> f64 {
        self.offset_of(self.heights.len())
    }

    /// Find the first row whose bottom edge exceeds `scroll_y`.
    pub fn row_at_offset(&self, scroll_y: f64) -> usize {
        let n = self.heights.len();
        if n == 0 || scroll_y < 0.0 {
            return 0;
        }
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.offset_of(mid + 1) <= scroll_y {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo.min(n - 1)
    }

    /// Visible row range intersecting `[scroll_y, scroll_y + viewport_h]`.
    pub fn visible_range(&self, scroll_y: f64, viewport_h: f64) -> Range<usize> {
        let n = self.heights.len();
        if n == 0 || viewport_h <= 0.0 || self.total_height() <= 0.0 {
            return 0..0;
        }
        let start = self.row_at_offset(scroll_y);
        let bottom = scroll_y + viewport_h;
        let end = if bottom >= self.total_height() {
            n
        } else {
            let row = self.row_at_offset(bottom);
            row + usize::from(self.offset_of(row) < bottom)
        };
        start..end
    }
}

/// 2D data-space bounds for plot coordinate conversion and tick generation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlotBounds {
    /// Minimum X value.
    pub x_min: f64,
    /// Maximum X value.
    pub x_max: f64,
    /// Minimum Y value.
    pub y_min: f64,
    /// Maximum Y value.
    pub y_max: f64,
}

impl PlotBounds {
    /// Map a data value `x` to screen X inside `[px_left, px_left + px_width]`.
    pub fn x_to_px(&self, x: f64, px_left: f64, px_width: f64) -> f64 {
        let span = self.x_max - self.x_min;
        if span.abs() < f64::EPSILON {
            return px_left;
        }
        px_left + ((x - self.x_min) / span) * px_width
    }

    /// Map a data value `y` to screen Y inside `[px_top, px_top + px_height]` (Y grows downward).
    pub fn y_to_px(&self, y: f64, px_top: f64, px_height: f64) -> f64 {
        let span = self.y_max - self.y_min;
        if span.abs() < f64::EPSILON {
            return px_top + px_height;
        }
        px_top + px_height - ((y - self.y_min) / span) * px_height
    }

    /// Map screen X back to data X.
    pub fn px_to_x(&self, px: f64, px_left: f64, px_width: f64) -> f64 {
        if px_width.abs() < f64::EPSILON {
            return self.x_min;
        }
        self.x_min + ((px - px_left) / px_width) * (self.x_max - self.x_min)
    }
}

/// Compute human-friendly axis tick positions spanning `[min, max]`.
pub fn nice_ticks(min: f64, max: f64, target_count: usize) -> Vec<f64> {
    if !min.is_finite() || !max.is_finite() || max <= min || target_count == 0 {
        return Vec::new();
    }
    let span = max - min;
    let rough_step = span / (target_count.max(1) as f64);
    if !span.is_finite() || span <= 0.0 || !rough_step.is_finite() || rough_step <= 0.0 {
        return Vec::new();
    }
    let mut mag = 1.0f64;
    while rough_step / mag >= 10.0 && (mag * 10.0).is_finite() {
        mag *= 10.0;
    }
    while rough_step / mag < 1.0 && mag * 0.1 > 0.0 {
        mag *= 0.1;
    }
    let norm = rough_step / mag;
    let nice = if norm <= 1.0 {
        1.0
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 5.0 {
        5.0
    } else {
        10.0
    };
    let step = nice * mag;
    if !step.is_finite() || step <= 0.0 {
        return Vec::new();
    }
    let mut v = (min / step).ceil_approx() * step;
    let mut out = Vec::new();
    while v.is_finite() && v <= max + step * 1e-6 && out.len() < 128 {
        if v >= min - step * 1e-6 {
            out.push(v);
        }
        let next = v + step;
        if next <= v {
            break;
        }
        v = next;
    }
    out
}

trait CeilApprox {
    fn ceil_approx(self) -> f64;
}
impl CeilApprox for f64 {
    fn ceil_approx(self) -> f64 {
        // Every finite f64 with |x| >= 2^52 is already an exact integer.
        if !self.is_finite() || self.abs() >= (1i64 << 52) as f64 {
            return self;
        }
        let t = self as i64 as f64;
        if self > t {
            t + 1.0
        } else {
            t
        }
    }
}

/// Colour-vision deficiency type for inspector preview simulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CvdKind {
    /// Red-weak / missing L-cones.
    Protanopia,
    /// Green-weak / missing M-cones.
    Deuteranopia,
    /// Blue-weak / missing S-cones.
    Tritanopia,
}

/// Approximate how `color` appears under a given colour-vision deficiency.
pub fn simulate_cvd(color: Color, kind: CvdKind) -> Color {
    let (r, g, b) = (color.r as f32, color.g as f32, color.b as f32);
    let m: [[f32; 3]; 3] = match kind {
        CvdKind::Protanopia => [
            [0.567, 0.433, 0.000],
            [0.558, 0.442, 0.000],
            [0.000, 0.242, 0.758],
        ],
        CvdKind::Deuteranopia => [
            [0.625, 0.375, 0.000],
            [0.700, 0.300, 0.000],
            [0.000, 0.300, 0.700],
        ],
        CvdKind::Tritanopia => [
            [0.950, 0.050, 0.000],
            [0.000, 0.433, 0.567],
            [0.000, 0.475, 0.525],
        ],
    };
    let clamp = |v: f32| v.clamp(0.0, 255.0) as u8;
    Color::rgba(
        clamp(m[0][0] * r + m[0][1] * g + m[0][2] * b),
        clamp(m[1][0] * r + m[1][1] * g + m[1][2] * b),
        clamp(m[2][0] * r + m[2][1] * g + m[2][2] * b),
        color.a,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_selection_single_toggle_range_and_all() {
        let mut sel = TableSelection::new();
        sel.select_single(2);
        assert_eq!(sel.len(), 1);
        assert!(sel.contains(2));

        sel.select_range_to(5, false);
        assert_eq!(
            sel.selected().iter().copied().collect::<Vec<_>>(),
            vec![2, 3, 4, 5]
        );

        sel.toggle(3);
        assert!(!sel.contains(3));
        assert_eq!(sel.len(), 3);

        sel.select_all(4);
        assert_eq!(
            sel.selected().iter().copied().collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        sel.clear();
        assert!(sel.is_empty());
    }

    #[test]
    fn variable_height_index_tracks_offsets_and_visible_range() {
        let mut idx = VariableHeightIndex::new(5, 20.0);
        assert_eq!(idx.total_height(), 100.0);
        idx.set_height(1, 50.0);
        assert_eq!(idx.total_height(), 130.0);
        assert_eq!(idx.offset_of(2), 70.0);
        assert_eq!(idx.row_at_offset(25.0), 1);
        assert_eq!(idx.visible_range(25.0, 50.0), 1..3);
    }

    #[test]
    fn plot_bounds_nice_ticks_and_cvd_simulation() {
        let bounds = PlotBounds {
            x_min: 0.0,
            x_max: 100.0,
            y_min: 0.0,
            y_max: 50.0,
        };
        assert!((bounds.x_to_px(25.0, 10.0, 200.0) - 60.0).abs() < 1e-6);
        assert!((bounds.px_to_x(60.0, 10.0, 200.0) - 25.0).abs() < 1e-6);
        assert!((bounds.y_to_px(50.0, 0.0, 100.0) - 0.0).abs() < 1e-6);

        let ticks = nice_ticks(0.0, 100.0, 5);
        assert_eq!(ticks, vec![0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
        assert!(nice_ticks(-1e308, 1e308, 5).is_empty());
        assert!(!nice_ticks(1e20, 2e20, 5).is_empty());
        let huge = nice_ticks(1e308, f64::MAX, 5);
        assert!(!huge.is_empty());
        assert!(huge.iter().all(|tick| tick.is_finite()));
        let narrow = nice_ticks(3.6571541948215994e-11, 3.6571541948216e-11, 5);
        assert!(narrow.len() <= 2);
        assert!(narrow.windows(2).all(|pair| pair[0] < pair[1]));

        let red = Color::rgb(255, 0, 0);
        let deutan = simulate_cvd(red, CvdKind::Deuteranopia);
        assert_ne!(deutan, red);
        assert_eq!(deutan.a, 255);
    }
}
