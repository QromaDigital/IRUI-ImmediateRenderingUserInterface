//! Docking/tile layout model (`egui_dock` / `egui_tiles`, List 4 N1),
//! nine-slice image slicing (Slint, List 4 N28), and arena-size precomputation
//! (Clay, List 4 #11). Pure `no_std`, zero dependencies.

use alloc::string::String;
use alloc::vec::Vec;

use crate::core::{Direction, Edges, Rect};

/// Identifier of a node in a [`TileTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileId(pub u32);

/// Node inside an n-ary [`TileTree`].
#[derive(Clone, Debug, PartialEq)]
pub enum TileNode {
    /// Leaf pane carrying an application-defined key or title.
    Pane {
        /// Pane identifier / title.
        title: String,
    },
    /// Tabbed container showing one `active` child at a time.
    Tabs {
        /// Child tab tile IDs.
        children: Vec<TileId>,
        /// Index of the active tab within `children`.
        active: usize,
    },
    /// Linear split container (`Row` or `Column`) with proportional `shares`.
    Linear {
        /// Split direction.
        direction: Direction,
        /// Child tile IDs.
        children: Vec<TileId>,
        /// Relative size shares (one per child; defaults to equal when missing or zero).
        shares: Vec<f32>,
    },
}

/// Computed rectangle for one visible pane in a [`TileTree`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileRect {
    /// Leaf pane ID.
    pub id: TileId,
    /// Assigned rectangle inside the root viewport.
    pub rect: Rect,
}

/// N-ary dock/tile tree supporting leaf panes, tabs, and proportional splits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TileTree {
    nodes: Vec<(TileId, TileNode)>,
    root: Option<TileId>,
    next_id: u32,
}

impl TileTree {
    /// Create an empty tile tree.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a node and return its [`TileId`].
    pub fn insert(&mut self, node: TileNode) -> TileId {
        let id = TileId(self.next_id);
        self.next_id += 1;
        self.nodes.push((id, node));
        if self.root.is_none() {
            self.root = Some(id);
        }
        id
    }

    /// Set the root tile.
    pub fn set_root(&mut self, root: TileId) {
        self.root = Some(root);
    }

    /// Current root tile.
    pub fn root(&self) -> Option<TileId> {
        self.root
    }

    /// Stable identities and nodes, for application docking controls.
    pub fn nodes(&self) -> impl Iterator<Item = (TileId, &TileNode)> {
        self.nodes.iter().map(|(id, node)| (*id, node))
    }

    /// Move a leaf pane before/after a sibling tab or into a tabs group.
    /// Invalid destinations leave the tree unchanged. Empty groups are removed.
    pub fn move_pane(&mut self, pane: TileId, target: TileId, after: bool) -> bool {
        if pane == target || !matches!(self.get(pane), Some(TileNode::Pane { .. })) {
            return false;
        }
        let destination = if matches!(self.get(target), Some(TileNode::Tabs { .. })) {
            Some((target, None))
        } else {
            self.nodes.iter().find_map(|(id, node)| match node {
                TileNode::Tabs { children, .. } => children
                    .iter()
                    .position(|child| *child == target)
                    .map(|index| (*id, Some(index))),
                _ => None,
            })
        };
        let Some((group, _)) = destination else {
            return false;
        };
        self.remove_reference(pane);
        let Some(TileNode::Tabs { children, active }) = self.get_mut(group) else {
            return false;
        };
        let index = children
            .iter()
            .position(|child| *child == target)
            .map_or(children.len(), |index| index + usize::from(after));
        children.insert(index, pane);
        *active = index;
        self.prune_empty();
        true
    }

    /// Detach a leaf without destroying its identity/content key. The returned
    /// independent tree can be hosted in another OS window and restored on failure.
    pub fn detach_pane(&mut self, pane: TileId) -> Option<Self> {
        let node = self.get(pane)?.clone();
        if !matches!(node, TileNode::Pane { .. }) {
            return None;
        }
        self.remove_reference(pane);
        self.nodes.retain(|(id, _)| *id != pane);
        self.prune_empty();
        Some(Self {
            nodes: alloc::vec![(pane, node)],
            root: Some(pane),
            next_id: self.next_id,
        })
    }

    fn remove_reference(&mut self, pane: TileId) {
        if self.root == Some(pane) {
            self.root = None;
        }
        for (_, node) in &mut self.nodes {
            match node {
                TileNode::Tabs { children, active } => {
                    let selected = children.get(*active).copied();
                    children.retain(|child| *child != pane);
                    *active = selected
                        .and_then(|id| children.iter().position(|child| *child == id))
                        .unwrap_or(0)
                        .min(children.len().saturating_sub(1));
                }
                TileNode::Linear {
                    children, shares, ..
                } => {
                    for index in (0..children.len()).rev() {
                        if children[index] == pane {
                            children.remove(index);
                            if index < shares.len() {
                                shares.remove(index);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    fn prune_empty(&mut self) {
        for _ in 0..64 {
            let empty: Vec<_> = self
                .nodes
                .iter()
                .filter_map(|(id, node)| match node {
                    TileNode::Tabs { children, .. } | TileNode::Linear { children, .. }
                        if children.is_empty() =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
                .collect();
            if empty.is_empty() {
                break;
            }
            for id in empty {
                self.remove_reference(id);
                self.nodes.retain(|(key, _)| *key != id);
            }
        }
    }

    /// Look up a node by ID.
    pub fn get(&self, id: TileId) -> Option<&TileNode> {
        self.nodes.iter().find(|(k, _)| *k == id).map(|(_, v)| v)
    }

    /// Look up a mutable node by ID.
    pub fn get_mut(&mut self, id: TileId) -> Option<&mut TileNode> {
        self.nodes
            .iter_mut()
            .find(|(k, _)| *k == id)
            .map(|(_, v)| v)
    }

    /// Switch the active tab on a [`TileNode::Tabs`] node.
    pub fn set_active_tab(&mut self, tabs_id: TileId, index: usize) -> bool {
        let Some(TileNode::Tabs { children, active }) = self.get_mut(tabs_id) else {
            return false;
        };
        if index < children.len() {
            *active = index;
            true
        } else {
            false
        }
    }

    /// Compute the visible leaf pane rectangles inside `bounds`, leaving `gap`
    /// logical pixels between linear split children.
    pub fn layout(&self, bounds: Rect, gap: f32) -> Vec<TileRect> {
        let mut out = Vec::new();
        if let Some(root) = self.root {
            self.layout_node(root, bounds, gap.max(0.0), 0, &mut out);
        }
        out
    }

    fn layout_node(
        &self,
        id: TileId,
        bounds: Rect,
        gap: f32,
        depth: usize,
        out: &mut Vec<TileRect>,
    ) {
        if depth > 64 {
            return;
        }
        let Some(node) = self.get(id) else {
            return;
        };
        match node {
            TileNode::Pane { .. } => out.push(TileRect { id, rect: bounds }),
            TileNode::Tabs { children, active } => {
                if let Some(&child) = children.get(*active).or_else(|| children.first()) {
                    self.layout_node(child, bounds, gap, depth + 1, out);
                }
            }
            TileNode::Linear {
                direction,
                children,
                shares,
            } => {
                if children.is_empty() {
                    return;
                }
                let count = children.len();
                let total_gap = gap * (count.saturating_sub(1) as f32);
                let main_size = match direction {
                    Direction::Row => (bounds.w - total_gap).max(0.0),
                    Direction::Column => (bounds.h - total_gap).max(0.0),
                };
                let weights: Vec<f32> = (0..count)
                    .map(|i| {
                        let w = shares.get(i).copied().unwrap_or(1.0);
                        if w.is_finite() && w > 0.0 {
                            w
                        } else {
                            1.0
                        }
                    })
                    .collect();
                let sum: f32 = weights.iter().sum();
                let mut cursor = match direction {
                    Direction::Row => bounds.x,
                    Direction::Column => bounds.y,
                };
                for (i, &child) in children.iter().enumerate() {
                    let span = if sum > 0.0 {
                        main_size * (weights[i] / sum)
                    } else {
                        0.0
                    };
                    let rect = match direction {
                        Direction::Row => Rect::new(cursor, bounds.y, span, bounds.h),
                        Direction::Column => Rect::new(bounds.x, cursor, bounds.w, span),
                    };
                    cursor += span + gap;
                    self.layout_node(child, rect, gap, depth + 1, out);
                }
            }
        }
    }
}

/// Nine-slice image border insets (in source image pixels).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NineSlice {
    /// Source image insets (`top`, `right`, `bottom`, `left`).
    pub insets: Edges,
}

/// One `(source_rect, dest_rect)` slice pair from [`NineSlice::compute`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliceRect {
    /// Rectangle in source image space.
    pub src: Rect,
    /// Rectangle in destination widget space.
    pub dst: Rect,
}

impl NineSlice {
    /// Create a nine-slice specification with uniform corner insets.
    pub const fn uniform(px: f32) -> Self {
        Self {
            insets: Edges {
                top: px,
                right: px,
                bottom: px,
                left: px,
            },
        }
    }

    /// Compute the 9 `(src, dst)` rectangles for drawing a `(src_w, src_h)`
    /// image into `dst`.
    pub fn compute(&self, src_w: f32, src_h: f32, dst: Rect) -> [SliceRect; 9] {
        let l = self.insets.left.max(0.0).min(src_w * 0.5);
        let r = self.insets.right.max(0.0).min(src_w * 0.5);
        let t = self.insets.top.max(0.0).min(src_h * 0.5);
        let b = self.insets.bottom.max(0.0).min(src_h * 0.5);

        let dl = l.min(dst.w * 0.5);
        let dr = r.min(dst.w * 0.5);
        let dt = t.min(dst.h * 0.5);
        let db = b.min(dst.h * 0.5);

        let sx = [0.0, l, (src_w - r).max(l), src_w];
        let sy = [0.0, t, (src_h - b).max(t), src_h];
        let dx = [
            dst.x,
            dst.x + dl,
            (dst.x + dst.w - dr).max(dst.x + dl),
            dst.x + dst.w,
        ];
        let dy = [
            dst.y,
            dst.y + dt,
            (dst.y + dst.h - db).max(dst.y + dt),
            dst.y + dst.h,
        ];

        let mut out = [SliceRect {
            src: Rect::EMPTY,
            dst: Rect::EMPTY,
        }; 9];
        for row in 0..3 {
            for col in 0..3 {
                out[row * 3 + col] = SliceRect {
                    src: Rect::new(
                        sx[col],
                        sy[row],
                        sx[col + 1] - sx[col],
                        sy[row + 1] - sy[row],
                    ),
                    dst: Rect::new(
                        dx[col],
                        dy[row],
                        dx[col + 1] - dx[col],
                        dy[row + 1] - dy[row],
                    ),
                };
            }
        }
        out
    }
}

/// Precomputed static memory budget estimate for embedded/no-alloc UIs (Clay pattern).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArenaBudget {
    /// Bytes reserved for the node arena.
    pub node_bytes: usize,
    /// Bytes reserved for the style table.
    pub style_bytes: usize,
    /// Bytes reserved for the display-list command buffer.
    pub display_item_bytes: usize,
    /// Bytes reserved for traversal/layout stack scratch.
    pub stack_bytes: usize,
}

impl ArenaBudget {
    /// Estimate the total static byte budget needed for `max_nodes`,
    /// `max_styles`, `max_display_items`, and `max_depth`.
    pub const fn estimate(
        max_nodes: usize,
        max_styles: usize,
        max_display_items: usize,
        max_depth: usize,
    ) -> Self {
        Self {
            node_bytes: max_nodes.saturating_mul(core::mem::size_of::<crate::tree::Node>()),
            style_bytes: max_styles.saturating_mul(core::mem::size_of::<crate::core::Style>()),
            display_item_bytes: max_display_items
                .saturating_mul(core::mem::size_of::<crate::render::DisplayItem>()),
            stack_bytes: max_depth.saturating_mul(32),
        }
    }

    /// Combined byte total across all arenas.
    pub const fn total_bytes(&self) -> usize {
        self.node_bytes
            .saturating_add(self.style_bytes)
            .saturating_add(self.display_item_bytes)
            .saturating_add(self.stack_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_tree_layouts_proportional_splits_and_active_tabs() {
        let mut tree = TileTree::new();
        let left = tree.insert(TileNode::Pane {
            title: "Nav".into(),
        });
        let tab_a = tree.insert(TileNode::Pane {
            title: "Editor".into(),
        });
        let tab_b = tree.insert(TileNode::Pane {
            title: "Logs".into(),
        });
        let tabs = tree.insert(TileNode::Tabs {
            children: vec![tab_a, tab_b],
            active: 0,
        });
        let root = tree.insert(TileNode::Linear {
            direction: Direction::Row,
            children: vec![left, tabs],
            shares: vec![1.0, 3.0],
        });
        tree.set_root(root);

        let rects = tree.layout(Rect::new(0.0, 0.0, 404.0, 200.0), 4.0);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].id, left);
        assert!((rects[0].rect.w - 100.0).abs() < 1e-4);
        assert_eq!(rects[1].id, tab_a);
        assert!((rects[1].rect.x - 104.0).abs() < 1e-4);
        assert!((rects[1].rect.w - 300.0).abs() < 1e-4);

        assert!(tree.set_active_tab(tabs, 1));
        assert!(!tree.set_active_tab(tabs, 99));
        let rects2 = tree.layout(Rect::new(0.0, 0.0, 404.0, 200.0), 4.0);
        assert_eq!(rects2[1].id, tab_b);
    }

    #[test]
    fn nine_slice_and_arena_budget_compute_exact_regions() {
        let slices =
            NineSlice::uniform(8.0).compute(32.0, 32.0, Rect::new(10.0, 20.0, 100.0, 60.0));
        // Top-left corner stays unscaled 8x8.
        assert_eq!(slices[0].src, Rect::new(0.0, 0.0, 8.0, 8.0));
        assert_eq!(slices[0].dst, Rect::new(10.0, 20.0, 8.0, 8.0));
        // Center stretches cleanly.
        assert_eq!(slices[4].src, Rect::new(8.0, 8.0, 16.0, 16.0));
        assert_eq!(slices[4].dst, Rect::new(18.0, 28.0, 84.0, 44.0));
        // Bottom-right corner stays unscaled 8x8.
        assert_eq!(slices[8].dst, Rect::new(102.0, 72.0, 8.0, 8.0));

        let budget = ArenaBudget::estimate(64, 32, 128, 16);
        assert_eq!(
            budget.total_bytes(),
            budget.node_bytes + budget.style_bytes + budget.display_item_bytes + budget.stack_bytes
        );
        assert!(budget.total_bytes() > 0);
    }
}
