//! Taffy whole-tree solver plugin (feature `taffy-layout`): builds a
//! TaffyTree mirroring the arena, solves once, writes absolute rects.

use irui_core::core::*;
use irui_core::tree::{measure_ex, Kind, LayoutCache, Node, WidgetRegistry};
use taffy::prelude::TraversePartialTree;
use taffy::TaffyTree;

const MAX_MEASUREMENTS: usize = 8;

struct Slot {
    index: usize,
    id: taffy::NodeId,
    first_child: Option<usize>,
    next_sibling: Option<usize>,
    style: StyleId,
    kind: Kind,
    text: InternId,
}

struct Context {
    index: usize,
    measurements: Vec<(Size, Size)>,
}

impl Context {
    fn record_width(&mut self, available: Size, measured: Size) {
        if self.measurements.len() < MAX_MEASUREMENTS
            && !self
                .measurements
                .iter()
                .any(|(prior, _)| prior.w.to_bits() == available.w.to_bits())
        {
            self.measurements.push((available, measured));
        }
    }

    fn still_fits(&self, measure: &mut impl FnMut(usize, Size) -> Size) -> bool {
        !self.measurements.is_empty()
            && self.measurements.len() < MAX_MEASUREMENTS
            && self.measurements.iter().all(|&(available, old)| {
                let new = measure(self.index, available);
                new.w.to_bits() == old.w.to_bits() && new.h.to_bits() == old.h.to_bits()
            })
    }
}

/// Solver state scoped to one app's style table, interner and text system.
#[doc(hidden)]
pub struct RetainedTaffy {
    tree: TaffyTree<Context>,
    slots: Vec<Slot>,
    viewport: Size,
}

impl RetainedTaffy {
    fn matches(&self, arena: &Arena<Node>, root: usize, viewport: Size) -> bool {
        self.viewport == viewport
            && self.slots.len() == arena.alive()
            && self.slots.last().is_some_and(|slot| slot.index == root)
            && self.slots.iter().all(|slot| {
                let node = arena.get(slot.index);
                node.first_child() == slot.first_child
                    && node.next_sibling() == slot.next_sibling
                    && node.style == slot.style
                    && node.kind == slot.kind
            })
    }

    fn refresh(&mut self, arena: &Arena<Node>, mut measure: impl FnMut(usize, Size) -> Size) {
        for slot in &mut self.slots {
            let node = arena.get(slot.index);
            if node.text == slot.text {
                continue;
            }
            slot.text = node.text;
            let context = self
                .tree
                .get_node_context_mut(slot.id)
                .expect("taffy context");
            if !context.still_fits(&mut measure) {
                context.measurements.clear();
                self.tree.mark_dirty(slot.id).expect("taffy node");
            }
        }
    }
}

fn to_taffy_style(style: &Style) -> taffy::Style {
    use taffy::prelude::*;
    fn edges<T: FromLength>(e: Edges) -> taffy::Rect<T> {
        taffy::Rect {
            left: length(e.left),
            right: length(e.right),
            top: length(e.top),
            bottom: length(e.bottom),
        }
    }
    taffy::Style {
        display: if style.grid_cols.is_some() {
            Display::Grid
        } else {
            Display::Flex
        },
        grid_template_columns: style.grid_cols.map_or_else(Vec::new, |cols| {
            vec![
                GridTemplateComponent::Single(TrackSizingFunction {
                    min: MinTrackSizingFunction::AUTO,
                    max: MaxTrackSizingFunction::fr(1.0),
                });
                cols.max(1)
            ]
        }),
        flex_direction: match style.direction {
            Direction::Row => FlexDirection::Row,
            Direction::Column => FlexDirection::Column,
        },
        align_items: match style.align {
            Align::Start => AlignItems::FLEX_START,
            Align::Center => AlignItems::CENTER,
            Align::End => AlignItems::FLEX_END,
            Align::Stretch => AlignItems::STRETCH,
        },
        justify_content: match style.justify {
            Justify::Start => JustifyContent::FLEX_START,
            Justify::Center => JustifyContent::CENTER,
            Justify::End => JustifyContent::FLEX_END,
            Justify::SpaceBetween => JustifyContent::SPACE_BETWEEN,
        },
        gap: Size {
            width: length(style.gap),
            height: length(style.gap),
        },
        padding: edges(style.padding),
        margin: edges(style.margin),
        flex_grow: style.grow,
        size: Size {
            width: style.width.map_or(Dimension::AUTO, Dimension::length),
            height: style.height.map_or(Dimension::AUTO, Dimension::length),
        },
        min_size: Size {
            width: style
                .min_width
                .map_or(LengthPercentageAuto::AUTO, LengthPercentageAuto::length),
            height: style
                .min_height
                .map_or(LengthPercentageAuto::AUTO, LengthPercentageAuto::length),
        },
        max_size: Size {
            width: style
                .max_width
                .map_or(LengthPercentageAuto::AUTO, LengthPercentageAuto::length),
            height: style
                .max_height
                .map_or(LengthPercentageAuto::AUTO, LengthPercentageAuto::length),
        },
        ..Default::default()
    }
}

/// Whole-tree arrangement via taffy (feature `taffy-layout`): builds a
/// TaffyTree mirroring the arena (leaf sizes from our cached measure),
/// solves once, and writes absolute rects in DFS order.
#[allow(clippy::too_many_arguments)]
pub fn arrange_taffy(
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
    arrange_taffy_with(
        arena,
        styles,
        interner,
        text,
        cache,
        idx,
        rect,
        customs,
        None,
        |index, rect| {
            let id = arena.get(index).id;
            rects.insert(id, rect);
            order.push(id);
        },
    );
}

#[allow(clippy::too_many_arguments)]
#[doc(hidden)]
pub fn arrange_taffy_with(
    arena: &Arena<Node>,
    styles: &StyleTable,
    interner: &Interner,
    text: &mut TextCache,
    cache: &mut LayoutCache,
    idx: usize,
    rect: Rect,
    customs: Option<&WidgetRegistry>,
    retained: Option<&mut Option<RetainedTaffy>>,
    mut visit: impl FnMut(usize, Rect),
) {
    fn build(
        solver: &mut RetainedTaffy,
        arena: &Arena<Node>,
        styles: &StyleTable,
        idx: usize,
        root: usize,
    ) -> taffy::NodeId {
        let node = arena.get(idx);
        let mut style = to_taffy_style(styles.get(node.style));
        if idx == root {
            style.size = taffy::Size {
                width: taffy::Dimension::length(solver.viewport.w),
                height: taffy::Dimension::length(solver.viewport.h),
            };
        }
        let context = Context {
            index: idx,
            measurements: Vec::new(),
        };
        let id = if node.first_child().is_none() {
            solver
                .tree
                .new_leaf_with_context(style, context)
                .expect("taffy leaf")
        } else {
            let mut ctids = Vec::with_capacity(node.child_count as usize);
            let mut cur = node.first_child();
            while let Some(c) = cur {
                ctids.push(build(solver, arena, styles, c, root));
                cur = arena.get(c).next_sibling();
            }
            let tid = solver
                .tree
                .new_with_children(style, &ctids)
                .expect("taffy container");
            solver
                .tree
                .set_node_context(tid, Some(context))
                .expect("taffy context");
            tid
        };
        solver.slots.push(Slot {
            index: idx,
            id,
            first_child: node.first_child(),
            next_sibling: node.next_sibling(),
            style: node.style,
            kind: node.kind,
            text: node.text,
        });
        id
    }
    fn walk(
        tree: &TaffyTree<Context>,
        tid: taffy::NodeId,
        parent: Point,
        visit: &mut impl FnMut(usize, Rect),
    ) {
        let l = tree.layout(tid).expect("taffy layout");
        let abs = Point::new(parent.x + l.location.x, parent.y + l.location.y);
        if let Some(context) = tree.get_node_context(tid) {
            visit(
                context.index,
                Rect::new(abs.x, abs.y, l.size.width, l.size.height),
            );
        }
        for child in tree.child_ids(tid) {
            walk(tree, child, abs, visit);
        }
    }

    let viewport = Size::new(rect.w, rect.h);
    let mut measure = |index, available| {
        measure_ex(
            arena, styles, interner, text, cache, index, available, customs,
        )
    };
    let mut temporary = None;
    let retained = retained.filter(|_| customs.is_none_or(WidgetRegistry::is_empty));
    let can_retain = retained.is_some();
    let state = retained.unwrap_or(&mut temporary);
    let solver = if let Some(solver) = state
        .as_mut()
        .filter(|solver| solver.matches(arena, idx, viewport))
    {
        solver.refresh(arena, &mut measure);
        solver
    } else {
        let count = arena.get(idx).subtree_size as usize;
        let mut solver = RetainedTaffy {
            tree: TaffyTree::with_capacity(count),
            slots: Vec::with_capacity(count),
            viewport,
        };
        solver.tree.disable_rounding();
        build(&mut solver, arena, styles, idx, idx);
        state.insert(solver)
    };
    let root_tid = solver.slots.last().expect("taffy root").id;
    solver
        .tree
        .compute_layout_with_measure(
            root_tid,
            taffy::Size {
                width: taffy::AvailableSpace::Definite(rect.w),
                height: taffy::AvailableSpace::Definite(rect.h),
            },
            |input, _, ctx, _| {
                let (known, avail) = (input.known_dimensions, input.available_space);
                let dim = |a, k: Option<f32>, fb| match a {
                    taffy::AvailableSpace::Definite(v) => v,
                    _ => k.unwrap_or(fb),
                };
                let size = match ctx {
                    Some(context) => {
                        let available = Size::new(
                            dim(avail.width, known.width, rect.w),
                            dim(avail.height, known.height, rect.h),
                        );
                        let measured = measure(context.index, available);
                        if can_retain && arena.get(context.index).kind == Kind::Label {
                            context.record_width(available, measured);
                        }
                        taffy::Size {
                            width: known.width.unwrap_or(measured.w),
                            height: known.height.unwrap_or(measured.h),
                        }
                    }
                    None => taffy::Size {
                        width: known.width.unwrap_or(rect.w),
                        height: known.height.unwrap_or(rect.h),
                    },
                };
                let mut out = taffy::tree::LayoutOutput::HIDDEN;
                out.size = size;
                out
            },
        )
        .expect("taffy layout");
    walk(
        &solver.tree,
        root_tid,
        Point::new(rect.x, rect.y),
        &mut visit,
    );
}
