//! # irui-layout — IRUI Layer 3, swappable solver plugins
//!
//! Text/layout engines behind the `irui-core` seams: cosmic-text shaping
//! (`shaped-text`), the ropey editor buffer (`rope`), grapheme cursoring
//! (`grapheme`) and the taffy whole-tree solver (`taffy-layout`).
//! The `irui` facade re-exports the optional plugins. The built-in flex/grid
//! solver in `irui-core` is the dependency-free default.
//!
//! The one core-facing layout seam is [`arrange`]: front-ends
//! call it once and never know which solver ran — taffy under
//! `taffy-layout`, the built-in solver otherwise. Text goes through
//! core's `TextSystem` trait; cosmic-text above is its plugin
//! (selected via `App::set_text_system`, default = core bitmap).
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

use irui_core::core::{Arena, FastMap, Interner, NodeId, Rect, StyleTable, TextCache};
use irui_core::tree::{LayoutCache, Node, WidgetRegistry};

#[cfg(feature = "grapheme")]
pub mod grapheme;
#[cfg(feature = "rope")]
pub mod rope_editor;
#[cfg(feature = "shaped-text")]
pub mod shaping;
#[cfg(feature = "taffy-layout")]
pub mod taffy_layout;

/// Whether this build uses the built-in layout solver.
pub const USES_BUILT_IN_LAYOUT: bool = !cfg!(feature = "taffy-layout");

/// Arrange directly into arena-indexed rectangles and paint order when Taffy is enabled.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn try_arrange_taffy_flat(
    arena: &Arena<Node>,
    styles: &StyleTable,
    interner: &Interner,
    text: &mut TextCache,
    cache: &mut LayoutCache,
    idx: usize,
    rect: Rect,
    rects: &mut [Rect],
    order: &mut Vec<u32>,
    customs: Option<&WidgetRegistry>,
) -> bool {
    #[cfg(feature = "taffy-layout")]
    {
        taffy_layout::arrange_taffy_with(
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
                rects[index] = rect;
                order.push(index as u32);
            },
        );
        true
    }
    #[cfg(not(feature = "taffy-layout"))]
    {
        let _ = (
            arena, styles, interner, text, cache, idx, rect, rects, order, customs,
        );
        false
    }
}

/// Arrange the subtree at `idx` into absolute `rects`/`order` (DFS paint
/// order). The single layout entry point for front-ends: taffy
/// whole-tree solve under `taffy-layout`, built-in flex/grid otherwise.
/// Both measure through the shared caches, so unchanged subtrees cost
/// a cache hit; the caller's structural-hash gate skips this entirely
/// on unchanged frames.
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
    customs: Option<&WidgetRegistry>,
) {
    #[cfg(feature = "taffy-layout")]
    taffy_layout::arrange_taffy(
        arena, styles, interner, text, cache, idx, rect, rects, order, customs,
    );
    #[cfg(not(feature = "taffy-layout"))]
    irui_core::tree::arrange_ex(
        arena, styles, interner, text, cache, idx, rect, rects, order, customs,
    );
}
