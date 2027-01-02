use super::*;

#[derive(Default)]
pub(super) struct SignalColumn {
    site: Option<LocSlot>,
    signals: Vec<Signal<String>>,
    hashes: Vec<u64>,
    root_hash: u64,
    epoch: u64,
    changed: u64,
    matched: usize,
    edit: Option<(usize, Node)>,
}

impl SignalColumn {
    #[inline]
    pub(super) fn is_active(&self) -> bool {
        self.site.is_some()
    }

    pub(super) fn last_id(&self, previous: &[Node]) -> Option<NodeId> {
        (self.matched != 0).then(|| previous[self.matched].id)
    }

    pub(super) fn commit(&mut self, prev_nodes: &[Node]) {
        if self.site.is_some() {
            self.hashes
                .extend(prev_nodes[1..].iter().map(|node| node.hash));
        }
    }

    pub(super) fn begin(&mut self, previous: &[Node]) -> bool {
        self.matched = 0;
        self.edit = None;
        if self.hashes.is_empty() || self.epoch.wrapping_add(1) != signal_epoch() {
            self.site = None;
        } else {
            self.root_hash = previous[0].own_hash;
        }
        self.changed = last_changed_signal();
        self.site.is_some()
    }

    #[inline(always)]
    fn matches(
        &self,
        signal: &Signal<String>,
        site: &'static std::panic::Location<'static>,
    ) -> bool {
        self.site
            .is_some_and(|slot| slot.ptr == std::ptr::from_ref(site) as usize)
            && self
                .signals
                .get(self.matched)
                .is_some_and(|previous| previous.id() == signal.id())
            && signal_epoch() == self.epoch.wrapping_add(1)
    }

    fn materialize(
        &mut self,
        arena: &mut Arena<Node>,
        previous: &[Node],
        bindings: &mut Vec<(NodeId, BoundValue)>,
    ) {
        self.site = None;
        if self.matched == 0 {
            return;
        }
        let count = std::mem::take(&mut self.matched);
        for (node, signal) in previous[1..=count].iter().zip(&self.signals) {
            arena.alloc(node.clone());
            bindings.push((node.id, BoundValue::Text(signal.clone())));
        }
        let root = arena.get_mut(0);
        root.set_first_child(Some(1));
        root.set_last_child(Some(count));
        root.child_count = count as u32;
        arena.get_mut(count).set_next_sibling(None);
    }
}

impl<Msg> Ui<'_, Msg> {
    #[track_caller]
    #[inline(always)]
    pub(super) fn match_signal_label(&mut self, signal: &Signal<String>) -> bool {
        let column = &mut self.signal_column;
        if !column.matches(signal, std::panic::Location::caller())
            || self.ext.theme.text != Style::DEFAULT_FG
            || self.next_key.is_some()
            || self.next_motion.is_some()
        {
            return false;
        }
        let hash = &mut column.hashes[column.matched];
        if signal.id() == column.changed {
            if column.edit.is_some() {
                return false;
            }
            let index = column.matched + 1;
            let mut label = self.prev_arena_nodes[index].clone();
            label.text = self.interner.get_or_intern(&signal.peek_ref());
            *hash = label.refresh_leaf_hash(self.styles, self.interner);
            column.edit = Some((index, label));
        }
        column.root_hash = mix_u64(column.root_hash, *hash);
        column.matched += 1;
        true
    }

    #[inline]
    pub(super) fn flush_signal_column(&mut self) {
        if let Some(mut site) = self.signal_column.site {
            if self.signal_column.matched != 0 {
                site.ord = self.signal_column.matched as u32;
                self.stack.frames[0].inline[0] = site;
                self.stack.frames[0].inline_len = 1;
            }
            self.signal_column
                .materialize(self.arena, self.prev_arena_nodes, self.bindings);
        }
    }
}

impl AppInner {
    pub(super) fn capture_signal_column(&mut self) {
        let column = &mut self.signal_column;
        column.site = None;
        column.signals.clear();
        column.hashes.clear();
        let frame = &self.ui_stack[0];
        let count = self.bindings.len();
        if irui_layout::USES_BUILT_IN_LAYOUT
            && count > 0
            && self.arena.alive() == count + 1
            && frame.inline_len == 1
            && frame.inline[0].ord as usize == count
            && self.motion.pending.is_empty()
            && self.text_cache.system().is_none()
            && self.arena.get(0).style == StyleId::DEFAULT
            && self.arena.as_slice()[1..]
                .iter()
                .zip(&self.bindings)
                .all(|(node, (id, binding))| {
                    node.kind == Kind::Label
                        && node.id == *id
                        && node.style == StyleId::DEFAULT
                        && matches!(binding, BoundValue::Text(_))
                })
        {
            column.site = Some(frame.inline[0]);
            column.epoch = signal_epoch();
            column
                .signals
                .extend(self.bindings.drain(..).map(|(_, binding)| {
                    let BoundValue::Text(signal) = binding else {
                        unreachable!()
                    };
                    signal
                }));
        }
        self.bindings.clear();
    }

    fn can_reuse_column(&self, viewport: Rect) -> bool {
        let column = &self.signal_column;
        column.matched == column.signals.len()
            && column.epoch.wrapping_add(1) == signal_epoch()
            && self.arena.get(0).style == StyleId::DEFAULT
            && self.prev_rects[0] == viewport
            && viewport.w > 0.0
            && viewport.h > 0.0
            && self.last_root_hash != Some(column.root_hash)
    }

    fn relayout_label(&mut self) -> Option<Damage> {
        let (index, label) = self.signal_column.edit.take()?;
        let rect = self.prev_rects[index];
        let font_size = self.styles.get(label.style).font_size;
        let size = measure_label(
            &mut self.text_cache,
            &self.interner,
            label.text,
            font_size,
            rect.w,
        );
        if size.h != rect.h {
            return None;
        }
        self.signal_column.epoch = signal_epoch();
        self.layout_cache.hits += (self.signal_column.matched - 1) as u64;
        self.layout_cache.misses += 1;
        std::mem::swap(&mut self.arena, &mut self.prev_arena);
        self.swap_layout_buffers();
        if index < self.measured.len() {
            self.measured[index] = MeasuredSlot::new(label.hash, rect.w.to_bits(), 0, size);
        }
        *self.arena.get_mut(index) = label;
        let root = self.arena.get_mut(0);
        root.hash = self.signal_column.root_hash;
        root.mark_ordered_labels();
        let mut damage = Damage::default();
        damage.add(rect.union(self.cur_rects[index]));
        Some(damage)
    }

    pub(super) fn update_signal_column(
        &mut self,
        viewport: Rect,
        eligible: bool,
    ) -> Option<Damage> {
        if self.signal_column.matched == 0 {
            return None;
        }
        if eligible && self.can_reuse_column(viewport) {
            if let Some(damage) = self.relayout_label() {
                return Some(damage);
            }
        }
        self.signal_column.materialize(
            &mut self.arena,
            self.prev_arena.as_slice(),
            &mut self.bindings,
        );
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extend::{Immediate, ImmediateApp, NoMsg};

    #[derive(Clone)]
    struct List {
        rows: Vec<Signal<String>>,
        views: usize,
        footer: bool,
        write_after: bool,
    }

    impl ImmediateApp for List {
        fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
            self.views += 1;
            for row in &self.rows {
                ui.label_signal(row);
            }
            if self.footer {
                ui.button("Footer");
            }
            if self.write_after {
                self.rows[0].set("late".into());
            }
        }
    }

    fn compare_frame(incremental: &mut App<Immediate<List>>, full: &mut App<Immediate<List>>) {
        full.inner.signal_column = SignalColumn::default();
        let previous_views = incremental.model.views;
        let actual = incremental.frame(&FrameInput::default());
        let expected = full.frame(&FrameInput::default());
        assert_eq!(incremental.model.views, previous_views + 1);
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
        assert_eq!(incremental.arena_snapshot(), full.arena_snapshot());
        assert_eq!(incremental.accessibility_tree(), full.accessibility_tree());
        assert_eq!(incremental.last_damage_rects(), full.last_damage_rects());
        assert_eq!(incremental.scene(), full.scene());
        assert_eq!(incremental.renderer.fb, full.renderer.fb);
        assert_eq!(incremental.inner.last_root_hash, full.inner.last_root_hash);
    }

    #[test]
    fn single_edits_and_structural_changes_match_full_layout() {
        let rows: Vec<_> = (0..16).map(|row| Signal::new(row.to_string())).collect();
        let list = List {
            rows: rows.clone(),
            views: 0,
            footer: false,
            write_after: false,
        };
        let viewport = Size::new(120.0, 60.0);
        let mut incremental = App::<Immediate<List>>::new(list.clone(), viewport);
        let mut full = App::<Immediate<List>>::new(list, viewport);
        compare_frame(&mut incremental, &mut full);
        for index in [5, 0, 15, 3] {
            rows[index].set(format!("row {index}"));
            compare_frame(&mut incremental, &mut full);
            if irui_layout::USES_BUILT_IN_LAYOUT {
                assert_eq!(incremental.inner.signal_column.matched, rows.len());
            }
        }
        rows[1].set("long enough to wrap over several lines".into());
        compare_frame(&mut incremental, &mut full);
        rows[2].set("two".into());
        rows[4].set("four".into());
        compare_frame(&mut incremental, &mut full);
        rows[0].set("new".into());
        for app in [&mut incremental, &mut full] {
            app.model.rows.swap(7, 9);
        }
        compare_frame(&mut incremental, &mut full);
        rows[1].set("short".into());
        for app in [&mut incremental, &mut full] {
            app.model.rows.truncate(5);
        }
        compare_frame(&mut incremental, &mut full);
        rows[3].set("changed".into());
        for app in [&mut incremental, &mut full] {
            app.model.footer = true;
        }
        compare_frame(&mut incremental, &mut full);
    }

    #[test]
    fn view_write_resamples_the_matched_prefix() {
        let model = List {
            rows: vec![Signal::new("first".into()), Signal::new("last".into())],
            views: 0,
            footer: false,
            write_after: false,
        };
        let mut app = App::<Immediate<List>>::new(model, Size::new(120.0, 60.0));
        app.frame(&FrameInput::default());
        app.model.rows[1].set("edited".into());
        app.model.write_after = true;
        app.frame(&FrameInput::default());
        assert_eq!(app.scene_texts(), ["late", "edited"]);
    }
}
