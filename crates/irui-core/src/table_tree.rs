//! Table column layout & virtualization (`W37`, `W38`), tree view state
//! (`W39`), and embedded font-subset glyph range collection (`P42`).
//! Pure `no_std`, zero dependencies.

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Configuration for one table column.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnConfig {
    /// Stable column identifier.
    pub id: String,
    /// Column width in logical pixels.
    pub width: f32,
    /// Keep column pinned at the leading edge while scrolling horizontally.
    pub frozen: bool,
    /// Hide column without removing it from the model.
    pub hidden: bool,
}

/// Ordered column list supporting reorder, hide/show, frozen pinning, and
/// horizontal scroll windowing (column virtualization).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColumnLayout {
    columns: Vec<ColumnConfig>,
}

impl ColumnLayout {
    /// Create a column layout from initial configs.
    pub fn new(columns: Vec<ColumnConfig>) -> Self {
        Self { columns }
    }

    /// All columns in current display order.
    pub fn columns(&self) -> &[ColumnConfig] {
        &self.columns
    }

    /// Move column at `from` to `to`. Returns `false` if out of bounds.
    pub fn move_column(&mut self, from: usize, to: usize) -> bool {
        if from >= self.columns.len() || to >= self.columns.len() {
            return false;
        }
        let col = self.columns.remove(from);
        self.columns.insert(to, col);
        true
    }

    /// Toggle visibility of a column by `id`.
    pub fn set_hidden(&mut self, id: &str, hidden: bool) -> bool {
        let Some(c) = self.columns.iter_mut().find(|c| c.id == id) else {
            return false;
        };
        c.hidden = hidden;
        true
    }

    /// Pin or unpin a column without changing its stable identity or order.
    pub fn set_frozen(&mut self, id: &str, frozen: bool) -> bool {
        let Some(column) = self.columns.iter_mut().find(|column| column.id == id) else {
            return false;
        };
        column.frozen = frozen;
        true
    }

    /// Total width of all visible scrollable (non-frozen) columns.
    pub fn scrollable_width(&self) -> f32 {
        self.columns
            .iter()
            .filter(|c| !c.hidden && !c.frozen)
            .map(|c| c.width.max(0.0))
            .sum()
    }

    /// Indices of visible columns intersecting horizontal scroll window
    /// `[scroll_x, scroll_x + viewport_w]`, always including frozen columns.
    pub fn visible_indices(&self, scroll_x: f32, viewport_w: f32) -> Vec<usize> {
        let mut out = Vec::new();
        let mut x = 0.0f32;
        let right = scroll_x + viewport_w.max(0.0);
        for (i, c) in self.columns.iter().enumerate() {
            if c.hidden {
                continue;
            }
            if c.frozen {
                out.push(i);
                continue;
            }
            let w = c.width.max(0.0);
            if x + w > scroll_x && x < right {
                out.push(i);
            }
            x += w;
        }
        out
    }
}

/// Retained interaction state for a tree view (`W39`): expansion, multi-select,
/// and inline rename.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeModelState {
    expanded: BTreeSet<u64>,
    selected: BTreeSet<u64>,
    renaming: Option<(u64, String)>,
}

impl TreeModelState {
    /// Create an empty tree state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Toggle expanded state of `id`. Returns the new expanded state.
    pub fn toggle_expanded(&mut self, id: u64) -> bool {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
            true
        } else {
            false
        }
    }

    /// True when `id` is expanded.
    pub fn is_expanded(&self, id: u64) -> bool {
        self.expanded.contains(&id)
    }

    /// Select `id` (replacing selection unless `additive` is true).
    pub fn select(&mut self, id: u64, additive: bool) {
        if !additive {
            self.selected.clear();
        }
        self.selected.insert(id);
    }

    /// True when `id` is selected.
    pub fn is_selected(&self, id: u64) -> bool {
        self.selected.contains(&id)
    }

    /// Begin inline renaming `id` with its current label.
    pub fn begin_rename(&mut self, id: u64, current_label: &str) {
        self.renaming = Some((id, current_label.to_string()));
    }

    /// Commit inline rename, returning `(id, new_label)`.
    pub fn commit_rename(&mut self) -> Option<(u64, String)> {
        self.renaming.take()
    }

    /// Cancel any active inline rename.
    pub fn cancel_rename(&mut self) {
        self.renaming = None;
    }
}

/// Collects the minimal set of Unicode scalar values required by a UI for
/// embedded font subsetting (`P42`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlyphRangeSet {
    chars: BTreeSet<char>,
}

impl GlyphRangeSet {
    /// Empty glyph set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add all printable ASCII characters (`' '..='~'`).
    pub fn add_ascii_printable(&mut self) {
        self.chars.extend(' '..='~');
    }

    /// Add every character appearing in `text`.
    pub fn add_text(&mut self, text: &str) {
        self.chars.extend(text.chars());
    }

    /// Number of unique glyphs in the subset.
    pub fn len(&self) -> usize {
        self.chars.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// Export sorted contiguous inclusive codepoint ranges `(start, end)`.
    pub fn ranges(&self) -> Vec<(u32, u32)> {
        let mut out: Vec<(u32, u32)> = Vec::new();
        for &ch in &self.chars {
            let cp = ch as u32;
            if let Some(last) = out.last_mut() {
                if cp == last.1 + 1 {
                    last.1 = cp;
                    continue;
                }
            }
            out.push((cp, cp));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_layout_handles_frozen_hidden_reorder_and_windowing() {
        let mut layout = ColumnLayout::new(vec![
            ColumnConfig {
                id: "id".into(),
                width: 50.0,
                frozen: true,
                hidden: false,
            },
            ColumnConfig {
                id: "a".into(),
                width: 100.0,
                frozen: false,
                hidden: false,
            },
            ColumnConfig {
                id: "b".into(),
                width: 100.0,
                frozen: false,
                hidden: false,
            },
            ColumnConfig {
                id: "c".into(),
                width: 100.0,
                frozen: false,
                hidden: false,
            },
        ]);
        assert_eq!(layout.visible_indices(110.0, 80.0), vec![0, 2]);
        assert!(layout.set_hidden("b", true));
        assert_eq!(layout.scrollable_width(), 200.0);
        assert!(layout.move_column(3, 1));
        assert_eq!(layout.columns()[1].id, "c");
    }

    #[test]
    fn tree_model_state_and_glyph_range_set() {
        let mut tree = TreeModelState::new();
        assert!(tree.toggle_expanded(10));
        assert!(tree.is_expanded(10));
        tree.select(1, false);
        tree.select(2, true);
        assert!(tree.is_selected(1) && tree.is_selected(2));
        tree.begin_rename(2, "old");
        assert_eq!(tree.commit_rename(), Some((2, "old".into())));

        let mut glyphs = GlyphRangeSet::new();
        glyphs.add_text("CBAa");
        assert_eq!(glyphs.len(), 4);
        assert_eq!(glyphs.ranges(), vec![(65, 67), (97, 97)]);
    }
}
