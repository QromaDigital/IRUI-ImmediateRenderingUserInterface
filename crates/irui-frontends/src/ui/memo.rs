//! Flat-pooled memoized/reactive subtree storage.
//!
//! Instead of allocating a `Box<RegionCache>` and three `Vec`s per memoized
//! row, every cached node, local rect, and scene item lives in three
//! contiguous pools on [`MemoCache`] addressed by compact `(start, len)` spans.

use super::*;

#[derive(Default)]
pub(super) enum RegionDeps {
    #[default]
    Empty,
    One((u64, u64)),
    Many(Box<[(u64, u64)]>),
}

impl RegionDeps {
    #[inline(always)]
    pub(super) fn as_slice(&self) -> &[(u64, u64)] {
        match self {
            Self::Empty => &[],
            Self::One(dep) => std::slice::from_ref(dep),
            Self::Many(deps) => deps,
        }
    }

    #[inline]
    pub(super) fn set_from(&mut self, src: &[(u64, u64)]) {
        match src {
            [] => *self = Self::Empty,
            [dep] => *self = Self::One(*dep),
            _ => match self {
                Self::Many(deps) if deps.len() == src.len() => deps.copy_from_slice(src),
                _ => *self = Self::Many(src.into()),
            },
        }
    }
}

/// Inline single-focusable tracking so ordinary reactive rows avoid allocating
/// a boxed [`RegionExtras`].
#[derive(Default, Clone, Copy)]
pub(super) enum RegionFocus {
    #[default]
    None,
    Active {
        id: NodeId,
        focused: bool,
    },
    Passive {
        id: NodeId,
        focused: bool,
    },
}

#[derive(Default)]
pub(super) struct RegionExtras {
    pub(super) focus: Option<NodeId>,
    pub(super) requested_focus: Option<NodeId>,
    pub(super) focusables: Vec<NodeId>,
    pub(super) passive_focusables: Vec<NodeId>,
    pub(super) has_active_focusable: bool,
    pub(super) bindings: Vec<(NodeId, BoundValue)>,
    pub(super) motions: Vec<(u64, Spring)>,
    pub(super) access: Vec<(NodeId, AccessInfo)>,
    pub(super) access_state: Vec<(NodeId, AccessState)>,
    pub(super) access_numeric: Vec<(NodeId, (f64, f64, f64, f64))>,
    pub(super) native_text: Vec<(NodeId, NativeTextBinding)>,
    pub(super) nested: Vec<NodeId>,
}

#[derive(Default)]
pub(super) struct RegionEntry {
    pub(super) id: NodeId,
    pub(super) root_node_id: NodeId,
    pub(super) inputs: u64,
    pub(super) theme_hash: u64,
    pub(super) deps: RegionDeps,
    pub(super) checked_epoch: u64,
    // Zero means the pool owns the nodes. Otherwise the range belongs to this arena epoch.
    pub(super) capture_epoch: u64,
    pub(super) viewport: Option<Size>,
    pub(super) last_frame: u64,
    pub(super) capture_idx: u32,
    pub(super) capture_len: u32,
    pub(super) node_start: u32,
    pub(super) node_len: u32,
    pub(super) scene_start: u32,
    pub(super) scene_len: u32,
    pub(super) cached_layout_size: (u32, u32),
    pub(super) local_bounds: Rect,
    pub(super) cached_scene_gen: Option<u64>,
    pub(super) has_local_rects: bool,
    pub(super) lazy_ready: bool,
    pub(super) cacheable: bool,
    pub(super) unwrapped: bool,
    pub(super) focus: RegionFocus,
    pub(super) extras: Option<Box<RegionExtras>>,
}

impl RegionEntry {
    #[inline]
    pub(super) fn needs_children(&self) -> bool {
        matches!(
            self.focus,
            RegionFocus::Active { focused: true, .. } | RegionFocus::Passive { focused: true, .. }
        ) || self.extras.as_ref().is_some_and(|extras| {
            extras.focus.is_some() || !extras.bindings.is_empty() || !extras.motions.is_empty()
        })
    }

    #[inline]
    pub(super) fn cached_nodes<'a>(&self, pool: &'a [Node]) -> &'a [Node] {
        let s = self.node_start as usize;
        let e = s + self.node_len as usize;
        &pool[s..e]
    }

    #[inline]
    pub(super) fn cached_local_rects<'a>(&self, pool: &'a [Rect]) -> &'a [Rect] {
        if !self.has_local_rects {
            return &[];
        }
        let s = self.node_start as usize;
        let e = s + self.node_len as usize;
        &pool[s..e]
    }

    #[inline]
    pub(super) fn cached_scene<'a>(&self, pool: &'a [DisplayItem]) -> &'a [DisplayItem] {
        let s = self.scene_start as usize;
        let e = s + self.scene_len as usize;
        &pool[s..e]
    }

    pub(super) fn record_layout(&mut self, rect_pool: &[Rect], rect: Rect) {
        self.cached_layout_size = (rect.w.to_bits(), rect.h.to_bits());
        self.local_bounds = self
            .cached_local_rects(rect_pool)
            .iter()
            .copied()
            .fold(Rect::EMPTY, |bounds, r| bounds.union(r));
        self.cached_scene_gen = None;
    }

    pub(super) fn lazy_placeholder(&self, node_pool: &[Node]) -> Option<Node> {
        if !self.lazy_ready || self.node_len == 0 {
            return None;
        }
        let mut root = node_pool[self.node_start as usize].clone();
        root.set_first_child(None);
        root.set_last_child(None);
        root.child_count = 0;
        root.set_has_grow_child(false);
        Some(root)
    }
}

/// Cached subtrees kept between frames for [`Ui::memo`] and [`Ui::reactive`].
#[derive(Default)]
pub struct MemoCache {
    pub(super) entries: Vec<RegionEntry>,
    pub(super) index: FastMap<NodeId, usize>,
    pub(super) node_pool: Vec<Node>,
    pub(super) rect_pool: Vec<Rect>,
    pub(super) scene_pool: Vec<DisplayItem>,
    pub(super) live_nodes: usize,
    pub(super) live_scene: usize,
    pub(super) cursor: usize,
    pub(super) touched: usize,
    pub(super) frame: u64,
    pub(super) hits: u64,
    pub(super) misses: u64,
}

impl MemoCache {
    /// Number of cached regions.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no region is cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drops every cached region, so each one rebuilds on its next frame.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.index.clear();
        self.node_pool.clear();
        self.rect_pool.clear();
        self.scene_pool.clear();
        self.live_nodes = 0;
        self.live_scene = 0;
        self.cursor = 0;
        self.touched = 0;
    }

    pub(super) fn begin_frame(&mut self) {
        self.frame += 1;
        self.cursor = 0;
        self.touched = 0;
    }

    #[inline]
    pub(super) fn lookup_slot(&self, id: NodeId) -> Option<usize> {
        if let Some(e) = self.entries.get(self.cursor) {
            if e.id == id {
                return Some(self.cursor);
            }
        }
        self.index.get(&id).copied()
    }

    #[inline]
    pub(super) fn cached_nodes(&self, slot: usize) -> &[Node] {
        self.entries[slot].cached_nodes(&self.node_pool)
    }

    pub(super) fn store_contiguous(&mut self, slot: usize, nodes: &[Node], src_start: usize) {
        let count = nodes.len();
        let e = &mut self.entries[slot];
        let old_len = e.node_len as usize;
        let old_start = e.node_start as usize;
        e.cached_scene_gen = None;
        e.has_local_rects = false;
        e.lazy_ready = false;
        self.live_nodes = self.live_nodes.saturating_sub(old_len) + count;
        let write_copy = |dst: &mut Node, node: &Node, offset: usize| {
            *dst = node.clone();
            dst.set_first_child(dst.first_child().map(|i| i - src_start));
            dst.set_last_child(dst.last_child().map(|i| i - src_start));
            dst.set_next_sibling(if offset == 0 {
                None
            } else {
                dst.next_sibling().map(|i| i - src_start)
            });
        };
        if old_len == count && count > 0 {
            for (offset, node) in nodes.iter().enumerate() {
                write_copy(&mut self.node_pool[old_start + offset], node, offset);
            }
            return;
        }
        let start = self.node_pool.len();
        self.node_pool.reserve(count);
        self.rect_pool.resize(start + count, Rect::EMPTY);
        for (offset, node) in nodes.iter().enumerate() {
            let mut copy = node.clone();
            copy.set_first_child(copy.first_child().map(|i| i - src_start));
            copy.set_last_child(copy.last_child().map(|i| i - src_start));
            copy.set_next_sibling(if offset == 0 {
                None
            } else {
                copy.next_sibling().map(|i| i - src_start)
            });
            self.node_pool.push(copy);
        }
        let e = &mut self.entries[slot];
        e.node_start = start as u32;
        e.node_len = count as u32;
    }

    pub(super) fn store_subtree(&mut self, slot: usize, arena: &Arena<Node>, root: usize) {
        let old_len = self.entries[slot].node_len as usize;
        self.live_nodes = self.live_nodes.saturating_sub(old_len);
        let start = self.node_pool.len();
        let count = capture_subtree_into_vec(arena, root, &mut self.node_pool);
        self.rect_pool.resize(start + count, Rect::EMPTY);
        self.live_nodes += count;
        let e = &mut self.entries[slot];
        e.node_start = start as u32;
        e.node_len = count as u32;
        e.cached_scene_gen = None;
        e.has_local_rects = false;
        e.lazy_ready = false;
    }

    pub(super) fn materialize(&mut self, slot: usize, nodes: &[Node], rects: &[Rect]) {
        let (c_idx, c_len) = {
            let e = &self.entries[slot];
            (e.capture_idx as usize, e.capture_len as usize)
        };
        let end = c_idx + c_len;
        self.store_contiguous(slot, &nodes[c_idx..end], c_idx);
        if let Some(region) = rects.get(c_idx..end) {
            let origin = region[0];
            let start = self.entries[slot].node_start as usize;
            let dst = &mut self.rect_pool[start..start + c_len];
            for (out, r) in dst.iter_mut().zip(region) {
                *out = Rect::new(r.x - origin.x, r.y - origin.y, r.w, r.h);
            }
            let e = &mut self.entries[slot];
            e.has_local_rects = true;
            e.record_layout(&self.rect_pool, origin);
            if nodes[c_idx].hash != 0 && !e.needs_children() {
                e.lazy_ready = true;
            }
        }
        self.entries[slot].capture_epoch = 0;
    }

    pub(super) fn store_scene(&mut self, slot: usize, items: &[DisplayItem], scene_gen: u64) {
        let count = items.len();
        let old_len = self.entries[slot].scene_len as usize;
        let old_start = self.entries[slot].scene_start as usize;
        self.live_scene = self.live_scene.saturating_sub(old_len) + count;
        if count <= old_len {
            let dst = &mut self.scene_pool[old_start..old_start + count];
            dst.clone_from_slice(items);
            let e = &mut self.entries[slot];
            e.scene_len = count as u32;
            e.cached_scene_gen = Some(scene_gen);
            return;
        }
        let start = self.scene_pool.len();
        self.scene_pool.extend_from_slice(items);
        let e = &mut self.entries[slot];
        e.scene_start = start as u32;
        e.scene_len = count as u32;
        e.cached_scene_gen = Some(scene_gen);
    }

    pub(super) fn compact_pools_if_needed(&mut self) {
        let dead_nodes = self.node_pool.len().saturating_sub(self.live_nodes);
        if dead_nodes > self.live_nodes.saturating_add(256) {
            let mut new_nodes = Vec::with_capacity(self.live_nodes);
            let mut new_rects = Vec::with_capacity(self.live_nodes);
            for e in &mut self.entries {
                if e.capture_epoch != 0 || e.node_len == 0 {
                    e.node_start = 0;
                    e.node_len = 0;
                    continue;
                }
                let s = e.node_start as usize;
                let len = e.node_len as usize;
                let ns = new_nodes.len();
                new_nodes.extend_from_slice(&self.node_pool[s..s + len]);
                new_rects.extend_from_slice(&self.rect_pool[s..s + len]);
                e.node_start = ns as u32;
            }
            self.node_pool = new_nodes;
            self.rect_pool = new_rects;
            self.live_nodes = self.node_pool.len();
        }
        let dead_scene = self.scene_pool.len().saturating_sub(self.live_scene);
        if dead_scene > self.live_scene.saturating_add(256) {
            let mut new_scene = Vec::with_capacity(self.live_scene);
            for e in &mut self.entries {
                if e.scene_len == 0 {
                    e.scene_start = 0;
                    continue;
                }
                let s = e.scene_start as usize;
                let len = e.scene_len as usize;
                let ns = new_scene.len();
                new_scene.extend_from_slice(&self.scene_pool[s..s + len]);
                e.scene_start = ns as u32;
            }
            self.scene_pool = new_scene;
            self.live_scene = self.scene_pool.len();
        }
    }

    pub(super) fn end_frame(&mut self, cur_lazy: &mut [u32]) -> bool {
        if self.touched == self.entries.len() {
            self.compact_pools_if_needed();
            return false;
        }
        let frame = self.frame;
        let old_len = self.entries.len();
        let mut remap = vec![u32::MAX; old_len];
        let mut write = 0usize;
        for (read, slot) in remap.iter_mut().enumerate() {
            if self.entries[read].last_frame == frame {
                *slot = write as u32;
                if write != read {
                    self.entries.swap(write, read);
                }
                write += 1;
            } else {
                let dead = &self.entries[read];
                self.live_nodes = self.live_nodes.saturating_sub(dead.node_len as usize);
                self.live_scene = self.live_scene.saturating_sub(dead.scene_len as usize);
            }
        }
        if write == old_len {
            self.compact_pools_if_needed();
            return false;
        }
        self.entries.truncate(write);
        self.index.clear();
        for (i, e) in self.entries.iter().enumerate() {
            self.index.insert(e.id, i);
        }
        for slot in cur_lazy {
            if *slot != u32::MAX {
                *slot = remap[*slot as usize];
            }
        }
        self.compact_pools_if_needed();
        true
    }

    pub(super) fn mark_live_ids(&self, live_intern: &mut [bool], live_styles: &mut [bool]) {
        for e in &self.entries {
            if e.capture_epoch != 0 {
                continue;
            }
            if e.node_len != 0 {
                let s = e.node_start as usize;
                let end = s + e.node_len as usize;
                for n in &self.node_pool[s..end] {
                    if let Some(slot) = live_intern.get_mut(n.text.0 as usize) {
                        *slot = true;
                    }
                    if let Some(slot) = live_styles.get_mut(n.style.0 as usize) {
                        *slot = true;
                    }
                }
            }
            if e.scene_len != 0 {
                let s = e.scene_start as usize;
                let end = s + e.scene_len as usize;
                for item in &self.scene_pool[s..end] {
                    super::memory::mark_item_intern(item, live_intern);
                }
            }
        }
    }

    pub(super) fn remap_ids(&mut self, intern_remap: Option<&[u32]>, style_remap: Option<&[u32]>) {
        for e in &mut self.entries {
            if e.capture_epoch != 0 {
                continue;
            }
            if e.node_len != 0 {
                let s = e.node_start as usize;
                let end = s + e.node_len as usize;
                for n in &mut self.node_pool[s..end] {
                    if let Some(rm) = intern_remap {
                        if let Some(&ni) = rm.get(n.text.0 as usize) {
                            if ni != u32::MAX {
                                n.text = InternId(ni);
                            }
                        }
                    }
                    if let Some(rm) = style_remap {
                        if let Some(&ns) = rm.get(n.style.0 as usize) {
                            if ns != u32::MAX {
                                n.style = StyleId(ns);
                            }
                        }
                    }
                }
            }
            if let Some(rm) = intern_remap {
                if e.scene_len != 0 {
                    let s = e.scene_start as usize;
                    let end = s + e.scene_len as usize;
                    let mut ok = true;
                    for item in &mut self.scene_pool[s..end] {
                        if !super::memory::remap_item_intern(item, rm) {
                            ok = false;
                            break;
                        }
                    }
                    if !ok {
                        self.live_scene = self.live_scene.saturating_sub(e.scene_len as usize);
                        e.scene_len = 0;
                        e.cached_scene_gen = None;
                    }
                }
            }
        }
    }
}
