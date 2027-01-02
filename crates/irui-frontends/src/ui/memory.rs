//! Live-set compaction for `Interner`/`StyleTable` and adaptive cache trimming.
//!
//! Because `hash_subtree_tracked` content-hashes text rather than raw `InternId`
//! integers, compacting dead strings and styles preserves every node's hash and
//! causes zero spurious damage or full repaints.

use super::*;

#[inline]
pub(super) fn mark_item_intern(item: &DisplayItem, live: &mut [bool]) {
    let id = match item {
        DisplayItem::Text(t) => t.text,
        DisplayItem::Image { path, .. } => *path,
        _ => return,
    };
    if let Some(slot) = live.get_mut(id.0 as usize) {
        *slot = true;
    }
}

#[inline]
pub(super) fn remap_item_intern(item: &mut DisplayItem, remap: &[u32]) -> bool {
    let id = match item {
        DisplayItem::Text(t) => &mut t.text,
        DisplayItem::Image { path, .. } => path,
        _ => return true,
    };
    let Some(&new_id) = remap.get(id.0 as usize) else {
        return false;
    };
    if new_id == u32::MAX {
        return false;
    }
    *id = InternId(new_id);
    true
}

impl AppInner {
    /// Checks adaptive working-set thresholds and compacts dead interned strings
    /// and styles in place without invalidating layout or forcing a full repaint.
    pub(super) fn maybe_compact_live(&mut self) -> bool {
        let str_len = self.interner.len();
        let str_bytes = self.interner.byte_len();
        let style_len = self.styles.len();

        let need_interner = str_bytes > INTERNER_COMPACT_BYTES
            || str_bytes > self.last_live_bytes + (self.last_live_bytes / 2).max(4 * 1024)
            || str_len > self.last_live_strings + (self.last_live_strings / 2).max(64);
        let need_styles = style_len > 16_384
            || style_len > self.last_live_styles + (self.last_live_styles / 2).max(32);
        if !need_interner && !need_styles {
            return false;
        }

        let mut live_intern = need_interner.then(|| vec![false; str_len]);
        let mut live_styles = need_styles.then(|| vec![false; style_len]);

        // Mark IDs live in the retained previous frame arena.
        let prev_slice = if self.arena_holds_prev {
            self.arena.as_slice()
        } else {
            self.prev_arena.as_slice()
        };
        for n in prev_slice {
            if let Some(li) = live_intern.as_deref_mut() {
                if let Some(slot) = li.get_mut(n.text.0 as usize) {
                    *slot = true;
                }
            }
            if let Some(ls) = live_styles.as_deref_mut() {
                if let Some(slot) = ls.get_mut(n.style.0 as usize) {
                    *slot = true;
                }
            }
        }
        // Mark IDs live in memo pools (when not referencing prev_arena directly).
        let mut empty_i = Vec::new();
        let mut empty_s = Vec::new();
        self.memo.mark_live_ids(
            live_intern.as_deref_mut().unwrap_or(&mut empty_i),
            live_styles.as_deref_mut().unwrap_or(&mut empty_s),
        );
        // Mark IDs live in retained scene buffers.
        if let Some(li) = live_intern.as_deref_mut() {
            for item in self
                .scene
                .iter()
                .chain(&self.previous_scene)
                .chain(&self.scaled_scene)
            {
                mark_item_intern(item, li);
            }
            // Note: `ink_damage.previous` runs are remapped below; any run no
            // longer in the current scene is dropped cleanly.
        }

        let mut skip_intern = false;
        if let Some(li) = live_intern.as_deref() {
            let mut live_count = 0usize;
            let mut live_bytes = 0usize;
            for (i, &is_live) in li.iter().enumerate() {
                if is_live || i == 0 {
                    live_count += 1;
                    live_bytes += self.interner.resolve(InternId(i as u32)).len();
                }
            }
            if live_count * 4 >= str_len * 3
                && live_bytes * 4 >= str_bytes * 3
                && str_bytes <= INTERNER_COMPACT_BYTES
            {
                self.last_live_strings = live_count;
                self.last_live_bytes = live_bytes;
                skip_intern = true;
            }
        }
        if skip_intern {
            live_intern = None;
        }

        let mut skip_styles = false;
        if let Some(ls) = live_styles.as_deref() {
            let live_style_count = ls.iter().filter(|&&b| b).count();
            if live_style_count * 4 >= style_len * 3 && style_len <= 16_384 {
                self.last_live_styles = live_style_count;
                skip_styles = true;
            }
        }
        if skip_styles {
            live_styles = None;
        }

        if live_intern.is_none() && live_styles.is_none() {
            return false;
        }

        let intern_remap = live_intern.map(|li| self.interner.compact_with_remap(&li));
        let style_remap = live_styles.map(|ls| self.styles.compact_with_remap(&ls));

        // Remap nodes in the retained arena.
        let prev_mut = if self.arena_holds_prev {
            self.arena.as_mut_slice()
        } else {
            self.prev_arena.as_mut_slice()
        };
        for n in prev_mut {
            if let Some(rm) = intern_remap.as_deref() {
                if let Some(&ni) = rm.get(n.text.0 as usize) {
                    if ni != u32::MAX {
                        n.text = InternId(ni);
                    }
                }
            }
            if let Some(rm) = style_remap.as_deref() {
                if let Some(&ns) = rm.get(n.style.0 as usize) {
                    if ns != u32::MAX {
                        n.style = StyleId(ns);
                    }
                }
            }
        }
        self.memo
            .remap_ids(intern_remap.as_deref(), style_remap.as_deref());

        if let Some(rm) = intern_remap.as_deref() {
            self.scene.retain_mut(|item| remap_item_intern(item, rm));
            self.previous_scene
                .retain_mut(|item| remap_item_intern(item, rm));
            self.scaled_scene
                .retain_mut(|item| remap_item_intern(item, rm));
            self.ink_damage.remap_intern_ids(rm);
            self.text_cache.remap_intern_ids(rm, self.interner.len());
            self.last_live_strings = self.interner.len();
            self.last_live_bytes = self.interner.byte_len();
        }
        if style_remap.is_some() {
            self.last_live_styles = self.styles.len();
        }
        self.retained_cell.take();
        #[cfg(feature = "taffy-layout")]
        {
            self.taffy = None;
        }
        // Only count as an interner compaction if the interner itself compacted
        // (keeps `Stats::interner_compactions` meaningful for tests and callers).
        intern_remap.is_some()
    }

    /// Shrinks optional transient buffers and updates adaptive cache caps
    /// after each committed layout frame.
    pub(super) fn trim_frame_buffers(&mut self, n_nodes: usize, n_containers: usize) {
        #[inline]
        fn shrink_vec_excess<T>(v: &mut Vec<T>) {
            if v.capacity() > v.len() + v.len() / 4 + 16 {
                v.shrink_to_fit();
            }
        }
        if !self.scene_has_clips && !self.previous_scene.is_empty() {
            self.previous_scene = Vec::new();
        }
        if self.scale == 1.0 {
            if !self.scaled_scene.is_empty() {
                self.scaled_scene = Vec::new();
            }
            if !self.scaled_batches.is_empty() {
                self.scaled_batches = Vec::new();
            }
        }
        if self.memo.is_empty() {
            if !self.prev_lazy.is_empty() {
                self.prev_lazy = Vec::new();
            }
            if !self.cur_lazy.is_empty() {
                self.cur_lazy = Vec::new();
            }
        }
        shrink_vec_excess(&mut self.prev_rects);
        shrink_vec_excess(&mut self.cur_rects);
        shrink_vec_excess(&mut self.prev_order);
        shrink_vec_excess(&mut self.cur_order);
        shrink_vec_excess(&mut self.prev_contiguous);
        shrink_vec_excess(&mut self.cur_contiguous);
        shrink_vec_excess(&mut self.measured);
        if self.scene.capacity() > self.scene.len() + 8 {
            self.scene.shrink_to_fit();
        }
        shrink_vec_excess(&mut self.batches);
        shrink_vec_excess(&mut self.focusables);
        self.arena.shrink_excess();
        self.prev_arena.shrink_excess();
        self.prev_compact = Vec::new();
        if n_nodes <= 512 {
            self.cur_rects = Vec::new();
            self.cur_order = Vec::new();
            self.cur_contiguous = Vec::new();
            self.batches = Vec::new();
            self.arrange_scratch = Vec::new();
        }
        self.interner.shrink_excess();
        self.styles.shrink_excess();
        self.text_cache.shrink_excess();
        self.layout_cache.set_working_set_hint(n_containers);
        self.text_cache
            .set_working_set_hint(self.last_live_strings.max(n_nodes).min(self.interner.len()));
    }
}
