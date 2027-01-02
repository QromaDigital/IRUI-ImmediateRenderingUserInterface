use super::*;
use std::collections::HashSet;
use std::fmt::Write;

enum TreeSource<'a> {
    Frame(&'a AppInner),
    CurrentFrame(&'a AppInner),
    Region(&'a AppInner, &'a RegionEntry, Option<Rect>),
}

impl TreeSource<'_> {
    fn walk<Parent: Copy>(
        &self,
        index: usize,
        parent: Parent,
        sibling: usize,
        visit: &mut impl FnMut(&Node, Option<Rect>, Parent, usize) -> Parent,
    ) {
        let (nodes, rect) = match self {
            Self::Frame(frame) | Self::CurrentFrame(frame) => {
                let nodes = frame.arena.as_slice();
                let rect = if matches!(self, Self::CurrentFrame(_)) {
                    frame.cur_rects.get(index).copied()
                } else if frame.arena_holds_prev {
                    frame.prev_rects.get(index).copied()
                } else {
                    frame.rect_of_id(nodes[index].id)
                };
                if let Some(slot) = frame.arena_lazy_slot(index) {
                    return Self::Region(frame, &frame.memo.entries[slot], rect)
                        .walk(0, parent, sibling, visit);
                }
                (nodes, rect)
            }
            Self::Region(frame, entry, origin) => {
                let rect = origin.and_then(|origin| {
                    let local = entry.cached_local_rects(&frame.memo.rect_pool).get(index)?;
                    Some(Rect::new(
                        origin.x + local.x,
                        origin.y + local.y,
                        local.w,
                        local.h,
                    ))
                });
                (entry.cached_nodes(&frame.memo.node_pool), rect)
            }
        };
        let node = &nodes[index];
        let child_parent = visit(node, rect, parent, sibling);
        let mut child = node.first_child();
        let mut ordinal = 0;
        while let Some(index) = child {
            self.walk(index, child_parent, ordinal, visit);
            child = nodes[index].next_sibling();
            ordinal += 1;
        }
    }
}

impl AppInner {
    fn visit_tree<Parent: Copy>(
        &self,
        root_parent: Parent,
        mut visit: impl FnMut(&Node, Option<Rect>, Parent, usize) -> Parent,
    ) {
        if self.arena.alive() != 0 {
            TreeSource::Frame(self).walk(self.last_root, root_parent, 0, &mut visit);
        }
    }

    pub(super) fn inspector_hit(&self, point: Point) -> Option<NodeId> {
        let mut hit = None;
        self.visit_tree(true, |node, rect, visible, _| {
            let inside = rect.is_some_and(|r| !r.is_empty() && r.contains(point));
            if visible && inside && self.accessible_label(node).is_some() {
                hit = Some(node.id);
            }
            visible && (!self.styles.get(node.style).clip || inside)
        });
        hit
    }

    pub(super) fn inspector_box(&self, id: NodeId) -> Option<(Rect, Edges)> {
        let mut selected = None;
        TreeSource::CurrentFrame(self).walk(self.last_root, (), 0, &mut |node, rect, (), _| {
            if node.id == id {
                selected = rect.map(|rect| (rect, self.styles.get(node.style).padding));
            }
        });
        selected
    }

    #[inline]
    fn has_access_node(&self, node: &Node) -> bool {
        self.access_info.contains_key(&node.id)
            || (!node.is_inline_link()
                && matches!(
                    node.kind,
                    Kind::Button
                        | Kind::Checkbox
                        | Kind::Slider
                        | Kind::Progress
                        | Kind::TextInput
                        | Kind::Label
                ))
    }

    fn accessible_label(&self, node: &Node) -> Option<(AccessRole, String)> {
        if let Some(info) = self.access_info.get(&node.id) {
            return Some((info.role, info.label.clone()));
        }
        // Only the representative fragment has a logical link name.
        if node.is_inline_link() {
            return None;
        }
        let text = || self.interner.resolve(node.text).to_owned();
        Some(match node.kind {
            Kind::Button => (AccessRole::Button, text()),
            Kind::Checkbox => (AccessRole::CheckBox, text()),
            Kind::Slider => (AccessRole::Slider, text()),
            Kind::Progress => (
                AccessRole::ProgressBar,
                format!(
                    "{:.0}%",
                    if node.value.is_finite() {
                        node.value.clamp(0.0, 1.0)
                    } else {
                        0.0
                    } * 100.0
                ),
            ),
            Kind::TextInput => (AccessRole::TextInput, text()),
            Kind::Label => (AccessRole::Text, text()),
            _ => return None,
        })
    }

    fn visit_access(&self, mut emit: impl FnMut(AccessNode, usize)) {
        const LINEAR_FOCUS_LIMIT: usize = 128;
        let mut focus_index: Option<HashSet<NodeId, BuildFastHasher>> = None;
        let mut in_focus_ring = |id| {
            if self.focusables.len() <= LINEAR_FOCUS_LIMIT {
                self.focusables.contains(&id)
            } else {
                focus_index
                    .get_or_insert_with(|| self.focusables.iter().copied().collect())
                    .contains(&id)
            }
        };
        self.visit_tree((None, 0), |node, rect, ancestry, _| {
            let Some(rect) = rect else { return ancestry };
            let Some((role, label)) = self.accessible_label(node) else {
                return ancestry;
            };
            let (parent, depth) = ancestry;
            let id = node.id;
            let focusable = node.is_keyboard_button()
                || node.kind == Kind::TextInput
                || ((role == AccessRole::Link
                    || matches!(
                        node.kind,
                        Kind::Container | Kind::Checkbox | Kind::Slider | Kind::Custom
                    ))
                    && in_focus_ring(id))
                || self
                    .customs
                    .get(&id)
                    .is_some_and(|widget| widget.focusable());
            let st = self.access_state.get(&id).copied().unwrap_or_default();
            let numeric = self.access_numeric.get(&id).copied();
            emit(
                AccessNode {
                    id,
                    parent,
                    role,
                    label,
                    rect,
                    focused: self.focus == Some(id),
                    disabled: node.is_disabled(),
                    focusable,
                    checked: st
                        .checked()
                        .or_else(|| (node.kind == Kind::Checkbox).then_some(node.checked)),
                    checked_mixed: st.checked_mixed(),
                    value_range: numeric.map(|(_, min, max, step)| (min, max, step)),
                    value: numeric.map(|(value, _, _, _)| value).or_else(|| {
                        matches!(node.kind, Kind::Slider | Kind::Progress).then(|| {
                            if node.value.is_finite() {
                                node.value.clamp(0.0, 1.0)
                            } else {
                                0.0
                            }
                        })
                    }),
                    expanded: st.expanded(),
                    selected: st.selected(),
                    invalid: st.invalid(),
                    required: st.required(),
                    live: st.live(),
                },
                depth,
            );
            (Some(id), depth + 1)
        });
    }
}

impl<P: Program> App<P> {
    /// Live accessibility tree data for this frame: built-in widgets get
    /// roles/labels from their kind+text; custom widgets override via
    /// `CustomWidget::accessibility`. Platform adapters (e.g.
    /// `to_accesskit_node`, feature `accesskit`) consume this list.
    pub fn accessibility_tree(&self) -> Vec<AccessNode> {
        let mut count = 0usize;
        self.inner.visit_tree((), |n, r, (), _| {
            if r.is_some() && self.inner.has_access_node(n) {
                count += 1;
            }
        });
        let mut nodes = Vec::with_capacity(count);
        self.inner.visit_access(|node, _| nodes.push(node));
        nodes
    }

    #[cfg(any(feature = "web", feature = "accesskit"))]
    pub(crate) fn access_modal(&self, id: NodeId) -> bool {
        self.inner.ext.modal == Some(id)
    }

    #[cfg(feature = "web")]
    pub(crate) fn modal_popup_layers(&self) -> impl Iterator<Item = (NodeId, NodeId)> + '_ {
        self.inner.ext.floating.iter().filter_map(|layer| {
            let owner = layer.modal_owner?;
            (!layer.passthrough && self.access_modal(owner))
                .then(|| (self.inner.arena.get(layer.index).id, owner))
        })
    }

    #[cfg(feature = "web")]
    pub(crate) fn access_radio_group(&self, id: NodeId) -> bool {
        self.inner
            .access_state
            .get(&id)
            .is_some_and(|state| state.radio_group())
    }

    #[cfg(feature = "accesskit")]
    pub(crate) fn access_scrollable(&self, id: NodeId) -> bool {
        self.inner
            .access_state
            .get(&id)
            .is_some_and(|state| state.scrollable())
    }

    /// Wire-ready snapshot of the whole arena tree for the patch protocol: every node with parent link, kind, resolved
    /// text, laid-out rect and style, in DFS order. Empty before the
    /// first frame.
    pub fn arena_snapshot(&self) -> Vec<NodeSnapshot> {
        let mut nodes = Vec::with_capacity(self.inner.arena.alive());
        self.inner
            .visit_tree(None, |node, rect, parent, sibling_index| {
                nodes.push(NodeSnapshot {
                    id: node.id,
                    parent,
                    sibling_index,
                    kind: node.kind,
                    text: self.inner.interner.resolve(node.text).to_owned(),
                    rect: rect.unwrap_or(Rect::EMPTY),
                    style: self.inner.styles.get(node.style).clone(),
                    value: node.value,
                    checked: node.checked,
                });
                Some(node.id)
            });
        nodes
    }

    /// Indented inspector dump of the last frame's tree (kind, rect, text) —
    /// Floem-inspector-style debugging for tests and tooling.
    pub fn debug_tree(&self) -> String {
        if self.inner.arena.alive() == 0 {
            return "(no frame yet)".to_owned();
        }
        let mut output = String::new();
        self.inner.visit_tree(0, |node, rect, depth, _| {
            let text = self.inner.interner.resolve(node.text);
            let end = text
                .char_indices()
                .nth(28)
                .map_or(text.len(), |(end, _)| end);
            writeln!(
                output,
                "{:indent$}{:?} {:?} {:?}",
                "",
                node.kind,
                rect,
                &text[..end],
                indent = depth * 2
            )
            .unwrap();
            depth + 1
        });
        output
    }
}

/// Severity of an [`AuditIssue`] reported by [`App::audit_ui`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditSeverity {
    /// Likely broken accessibility or usability.
    Error,
    /// Potential layout or accessibility concern.
    Warning,
}

/// Category of an [`AuditIssue`] reported by [`App::audit_ui`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditKind {
    /// An interactive control has no accessible label.
    MissingLabel,
    /// Multiple enabled interactive controls share the same role and label.
    DuplicateLabel,
    /// An enabled interactive control is smaller than 24x24 logical pixels.
    TinyTarget,
    /// An interactive control has zero width or height.
    ZeroSizeControl,
    /// A node extends past the right or bottom edge of the viewport.
    OverflowViewport,
}

/// One layout or accessibility lint issue found by [`App::audit_ui`].
#[derive(Debug, Clone, PartialEq)]
pub struct AuditIssue {
    /// Severity level.
    pub severity: AuditSeverity,
    /// Issue category.
    pub kind: AuditKind,
    /// Offending node id.
    pub node_id: NodeId,
    /// Human-readable description.
    pub message: String,
    /// Node bounds at the time of the audit.
    pub rect: Rect,
}

impl<P: Program> App<P> {
    /// Runs layout and accessibility lints over the last frame's tree:
    /// missing labels, duplicate interactive labels, tiny targets (< 24×24),
    /// zero-size controls, and viewport overflow.
    pub fn audit_ui(&self) -> Vec<AuditIssue> {
        let mut issues = Vec::new();
        let vp = self.viewport;
        let nodes = self.accessibility_tree();
        let mut seen: FastMap<(u8, String), NodeId> = FastMap::default();
        let mut reported_dup: FastMap<(u8, String), bool> = FastMap::default();

        for n in &nodes {
            let interactive = n.role.is_clickable()
                || matches!(n.role, AccessRole::Slider | AccessRole::TextInput);
            if interactive && !n.disabled {
                if n.label.trim().is_empty() {
                    issues.push(AuditIssue {
                        severity: AuditSeverity::Error,
                        kind: AuditKind::MissingLabel,
                        node_id: n.id,
                        message: format!("{:?} has no accessible label", n.role),
                        rect: n.rect,
                    });
                } else {
                    let key = (n.role as u8, n.label.clone());
                    if seen.contains_key(&key) && !reported_dup.contains_key(&key) {
                        reported_dup.insert(key, true);
                        issues.push(AuditIssue {
                            severity: AuditSeverity::Warning,
                            kind: AuditKind::DuplicateLabel,
                            node_id: n.id,
                            message: format!("duplicate {:?} label {:?}", n.role, n.label),
                            rect: n.rect,
                        });
                    } else {
                        seen.insert(key, n.id);
                    }
                }
                if n.rect.w <= 0.0 || n.rect.h <= 0.0 {
                    issues.push(AuditIssue {
                        severity: AuditSeverity::Error,
                        kind: AuditKind::ZeroSizeControl,
                        node_id: n.id,
                        message: format!("{:?} {:?} has zero size", n.role, n.label),
                        rect: n.rect,
                    });
                } else if n.rect.w < 24.0 || n.rect.h < 24.0 {
                    issues.push(AuditIssue {
                        severity: AuditSeverity::Warning,
                        kind: AuditKind::TinyTarget,
                        node_id: n.id,
                        message: format!(
                            "{:?} {:?} is {:.0}x{:.0} (below 24x24)",
                            n.role, n.label, n.rect.w, n.rect.h
                        ),
                        rect: n.rect,
                    });
                }
            }
            if vp.w > 0.0
                && vp.h > 0.0
                && (n.rect.right() > vp.w + 1.0 || n.rect.bottom() > vp.h + 1.0)
            {
                issues.push(AuditIssue {
                    severity: AuditSeverity::Warning,
                    kind: AuditKind::OverflowViewport,
                    node_id: n.id,
                    message: format!(
                        "{:?} {:?} overflows viewport {}x{}",
                        n.role, n.label, vp.w, vp.h
                    ),
                    rect: n.rect,
                });
            }
        }
        issues
    }
}

impl<P: Program> TestHarness<P> {
    /// Runs [`App::audit_ui`] on the harness's app.
    pub fn audit_ui(&self) -> Vec<AuditIssue> {
        self.app.audit_ui()
    }

    /// Deterministic indented rendering of the accessibility tree
    /// (parent-link depth), suitable for snapshot assertions.
    pub fn a11y_snapshot(&self) -> String {
        use std::borrow::Cow;
        let inner = &self.app.inner;
        let mut output = String::new();
        inner.visit_tree((None::<NodeId>, 0usize), |node, rect, ancestry, _| {
            let Some(_rect) = rect else { return ancestry };
            let (role, label): (AccessRole, Cow<'_, str>) =
                if let Some(info) = inner.access_info.get(&node.id) {
                    (info.role, Cow::Borrowed(info.label.as_str()))
                } else if node.is_inline_link() {
                    return ancestry;
                } else {
                    match node.kind {
                        Kind::Button => (
                            AccessRole::Button,
                            Cow::Borrowed(inner.interner.resolve(node.text)),
                        ),
                        Kind::Checkbox => (
                            AccessRole::CheckBox,
                            Cow::Borrowed(inner.interner.resolve(node.text)),
                        ),
                        Kind::Slider => (
                            AccessRole::Slider,
                            Cow::Borrowed(inner.interner.resolve(node.text)),
                        ),
                        Kind::Progress => (
                            AccessRole::ProgressBar,
                            Cow::Owned(format!(
                                "{:.0}%",
                                if node.value.is_finite() {
                                    node.value.clamp(0.0, 1.0)
                                } else {
                                    0.0
                                } * 100.0
                            )),
                        ),
                        Kind::TextInput => (
                            AccessRole::TextInput,
                            Cow::Borrowed(inner.interner.resolve(node.text)),
                        ),
                        Kind::Label => (
                            AccessRole::Text,
                            Cow::Borrowed(inner.interner.resolve(node.text)),
                        ),
                        _ => return ancestry,
                    }
                };
            let (_parent, depth) = ancestry;
            write!(
                output,
                "{:indent$}{:?} {:?}",
                "",
                role,
                label,
                indent = depth * 2
            )
            .unwrap();
            if inner.focus == Some(node.id) {
                output.push_str(" [focused]");
            }
            if node.is_disabled() {
                output.push_str(" [disabled]");
            }
            output.push('\n');
            (Some(node.id), depth + 1)
        });
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_flags_an_unlabeled_checkbox() {
        struct Check;
        impl Program for Check {
            type Model = bool;
            type Msg = ();
            fn update(_: &mut bool, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(value: &mut bool, ui: &mut Ui<'_, ()>) {
                ui.checkbox(value, "");
            }
        }
        let mut app = App::<Check>::new(false, Size::new(100.0, 80.0));
        app.frame(&FrameInput::default());
        assert!(app
            .audit_ui()
            .iter()
            .any(|issue| issue.kind == AuditKind::MissingLabel));
    }

    #[test]
    fn non_finite_access_values_keep_their_accessibility_states() {
        struct Controls;
        impl Program for Controls {
            type Model = ();
            type Msg = ();

            fn update(_: &mut (), _: ()) -> Task<()> {
                Task::none()
            }

            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.slider(f64::NAN, Style::default());
                let slider = ui.last_node_id().expect("slider node");
                ui.set_access_expanded(slider, true);
                ui.set_access_selected(slider, true);
                ui.set_invalid_last(true);
                ui.set_required_last(true);
                ui.announce_last(AccessLive::Polite);
                ui.progress(f64::NAN, Style::default());
            }
        }

        let mut harness = TestHarness::<Controls>::new((), Size::new(300.0, 200.0));
        harness.frame(&FrameInput::default());
        let nodes = harness.app.accessibility_tree();
        let slider = nodes
            .iter()
            .find(|node| node.role == AccessRole::Slider)
            .unwrap();
        assert_eq!(slider.value, Some(0.0));
        assert_eq!(slider.expanded, Some(true));
        assert_eq!(slider.selected, Some(true));
        assert!(slider.invalid && slider.required);
        assert_eq!(slider.live, AccessLive::Polite);
        let progress = nodes
            .iter()
            .find(|node| node.role == AccessRole::ProgressBar)
            .unwrap();
        assert_eq!(progress.value, Some(0.0));
        assert_eq!(progress.label, "0%");
    }
}
