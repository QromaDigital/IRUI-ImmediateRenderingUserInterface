//! Developer tooling helpers (`D1`, `D3`, `D4`, `D5`):
//!
//! - [`InspectorState`]: toggleable in-app box-model overlay emitting bounds
//!   and padding highlight [`DisplayItem`]s for the selected node.
//! - [`SignalGraph`]: tracks signal → reactive-region invalidation edges and
//!   exports Graphviz DOT / diagnostic summaries.
//! - [`ReloadTracker`]: zero-dependency file modification-time watcher for
//!   live-reloading themes, i18n catalogs, fonts, and assets.

use std::collections::{btree_map::Entry, BTreeMap};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use irui_core::core::{Color, Edges, NodeId, Rect};
use irui_core::render::DisplayItem;

/// Toggleable in-app inspector overlay state (`D1`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InspectorState {
    /// Whether the inspector overlay is active.
    pub enabled: bool,
    /// Currently inspected node, if any.
    pub selected: Option<NodeId>,
    /// Selected node's bounding rect.
    pub selected_rect: Option<Rect>,
    /// Selected node's padding insets.
    pub selected_padding: Edges,
}

impl InspectorState {
    /// Create a disabled inspector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Toggle inspector visibility on or off.
    pub fn toggle(&mut self) -> bool {
        self.enabled = !self.enabled;
        if !self.enabled {
            self.clear_selection();
        }
        self.enabled
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selected = None;
        self.selected_rect = None;
        self.selected_padding = Edges::default();
    }

    /// Select a node and its layout box for overlay rendering.
    pub fn select(&mut self, id: NodeId, rect: Rect, padding: Edges) {
        self.selected = Some(id);
        self.selected_rect = Some(rect);
        self.selected_padding = padding;
    }

    /// Emit content-box and outer-border highlights for the selected node.
    pub fn emit_overlay(&self, out: &mut Vec<DisplayItem>) {
        if !self.enabled {
            return;
        }
        let Some(r) = self.selected_rect else {
            return;
        };
        if r.is_empty() {
            return;
        }
        // Outer bounding box (padding area tint).
        out.push(DisplayItem::Rect {
            rect: r,
            color: Color::rgba(0x2e, 0x8b, 0xff, 0x38),
            radius: 0.0,
            border: Some(Color::rgba(0x2e, 0x8b, 0xff, 0xd0)),
        });
        // Inner content box when padding is non-zero.
        let p = self.selected_padding;
        let inner = Rect::new(
            r.x + p.left,
            r.y + p.top,
            (r.w - p.left - p.right).max(0.0),
            (r.h - p.top - p.bottom).max(0.0),
        );
        if !inner.is_empty() && inner != r {
            out.push(DisplayItem::Rect {
                rect: inner,
                color: Color::rgba(0x4c, 0xc3, 0x8a, 0x30),
                radius: 0.0,
                border: Some(Color::rgba(0x4c, 0xc3, 0x8a, 0xc0)),
            });
        }
    }
}

/// Signal → reactive-region dependency graph viewer (`D3`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignalGraph {
    edges: BTreeMap<(String, String), u64>,
}

impl SignalGraph {
    /// Create an empty dependency graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that `signal` caused `region` to invalidate or rebuild.
    pub fn record(&mut self, signal: impl Into<String>, region: impl Into<String>) {
        let key = (signal.into(), region.into());
        *self.edges.entry(key).or_insert(0) += 1;
    }

    /// Number of times `(signal, region)` has fired.
    pub fn count(&self, signal: &str, region: &str) -> u64 {
        self.edges
            .get(&(signal.to_owned(), region.to_owned()))
            .copied()
            .unwrap_or(0)
    }

    /// Total unique dependency edges recorded.
    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Export the graph in Graphviz DOT format.
    pub fn to_dot(&self) -> String {
        let mut out = String::from("digraph irui_signals {\n");
        for ((sig, region), count) in &self.edges {
            let _ = writeln!(out, "  {sig:?} -> {region:?} [label=\"{count}x\"];");
        }
        out.push('}');
        out
    }

    /// Clear all recorded edges.
    pub fn clear(&mut self) {
        self.edges.clear();
    }
}

/// Zero-dependency file modification-time watcher for live reload (`D4`, `D5`).
#[derive(Clone, Debug, Default)]
pub struct ReloadTracker {
    watched: BTreeMap<PathBuf, Option<SystemTime>>,
}

impl ReloadTracker {
    /// Create an empty reload tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Start watching `path`, recording its current modification time.
    pub fn watch(&mut self, path: impl AsRef<Path>) {
        let pb = path.as_ref().to_path_buf();
        let mtime = fs::metadata(&pb).and_then(|m| m.modified()).ok();
        self.watched.insert(pb, mtime);
    }

    /// Poll all watched files and return those whose modification time changed.
    pub fn poll_changed(&mut self) -> Vec<PathBuf> {
        let mut changed = Vec::new();
        for (path, last) in &mut self.watched {
            let cur = fs::metadata(path).and_then(|m| m.modified()).ok();
            if cur != *last {
                *last = cur;
                changed.push(path.clone());
            }
        }
        changed
    }

    /// Number of watched files.
    pub fn len(&self) -> usize {
        self.watched.len()
    }

    /// True when no files are watched.
    pub fn is_empty(&self) -> bool {
        self.watched.is_empty()
    }
}

/// Per-application developer tools. Enable with `App::enable_devtools`.
/// All runners then record frames and input and draw overlays automatically.
pub struct DevTools {
    /// F12 toggles selection mode; pointer clicks select boxes without activation.
    pub inspector: InspectorState,
    /// F11 toggles paint flashing.
    pub overlay: crate::paint_flash::DebugOverlayController,
    /// Observed signal dependencies; counts change when a dependency version changes.
    pub signals: SignalGraph,
    /// Automatically recorded normalized input, bounded to 4096 steps.
    pub recorder: crate::recorder::SessionRecorder,
    /// Recording is opt-in because typed text may contain private data.
    pub is_recording: bool,
    /// Recent reload or recording errors, oldest first (at most 64).
    pub errors: std::collections::VecDeque<String>,
    pub(crate) started: std::time::Instant,
    pub(crate) next_reload: std::time::Instant,
    pub(crate) tracker: ReloadTracker,
    pub(crate) reloads: BTreeMap<PathBuf, ReloadCallback>,
    omitted_signal_edges: usize,
    versions: BTreeMap<(u64, u64), u64>,
    pub(crate) overlay_was_visible: bool,
    pub(crate) flash_wake_at: Option<Instant>,
}

type ReloadCallback = Box<dyn FnMut(&Path) -> Result<(), String>>;

impl Default for DevTools {
    fn default() -> Self {
        Self {
            inspector: InspectorState::default(),
            overlay: Default::default(),
            signals: SignalGraph::default(),
            recorder: Default::default(),
            is_recording: false,
            errors: Default::default(),
            started: std::time::Instant::now(),
            next_reload: std::time::Instant::now(),
            tracker: ReloadTracker::new(),
            reloads: BTreeMap::new(),
            omitted_signal_edges: 0,
            versions: BTreeMap::new(),
            overlay_was_visible: false,
            flash_wake_at: None,
        }
    }
}

impl DevTools {
    /// Watch an asset. Its loader runs automatically before the next view when
    /// the file changes. Update captured application signals in the callback.
    /// Only registered paths are polled, at most every 250 ms.
    pub fn watch_reload(
        &mut self,
        path: impl AsRef<Path>,
        loader: impl FnMut(&Path) -> Result<(), String> + 'static,
    ) {
        let path = path.as_ref().to_path_buf();
        self.tracker.watch(&path);
        self.reloads.insert(path, Box::new(loader));
        self.next_reload = std::time::Instant::now();
    }

    /// Stop watching one asset; no polling occurs once the last watch is removed.
    pub fn unwatch_reload(&mut self, path: impl AsRef<Path>) {
        self.reloads.remove(path.as_ref());
        self.tracker.watched.remove(path.as_ref());
    }

    pub(crate) fn error(&mut self, error: String) {
        if self.errors.len() == 64 {
            self.errors.pop_front();
        }
        self.errors.push_back(error);
    }

    pub(crate) fn deadline(&self) -> Option<std::time::Instant> {
        self.flash_wake_at
            .into_iter()
            .chain((!self.reloads.is_empty()).then_some(self.next_reload))
            .min()
    }

    /// Number of dependency edges omitted in the last frame because the graph is full.
    pub fn omitted_signal_edges(&self) -> usize {
        self.omitted_signal_edges
    }

    pub(crate) fn record_dependencies(
        &mut self,
        dependencies: impl Iterator<Item = ((u64, u64), u64)>,
    ) {
        const MAX_EDGES: usize = 4096;
        self.omitted_signal_edges = 0;
        for (key, version) in dependencies {
            let full = self.versions.len() >= MAX_EDGES;
            match self.versions.entry(key) {
                Entry::Occupied(mut prev) if *prev.get() != version => {
                    prev.insert(version);
                }
                Entry::Vacant(prev) if !full => {
                    prev.insert(version);
                }
                Entry::Vacant(_) => {
                    self.omitted_signal_edges += 1;
                    continue;
                }
                Entry::Occupied(_) => continue,
            }
            self.signals.record(key.0.to_string(), key.1.to_string());
        }
    }

    pub(crate) fn begin_frame(&mut self, input: &crate::ui::FrameInput) -> bool {
        let mut changed = false;
        if std::time::Instant::now() >= self.next_reload && !self.reloads.is_empty() {
            self.next_reload = std::time::Instant::now() + std::time::Duration::from_millis(250);
            for path in self.tracker.poll_changed() {
                if let Some(loader) = self.reloads.get_mut(&path) {
                    if let Err(error) = loader(&path) {
                        self.error(format!("reload {}: {error}", path.display()));
                    }
                    changed = true;
                }
            }
        }
        if input.function_key == Some(12) {
            self.inspector.toggle();
            changed = true;
        }
        if input.function_key == Some(11) {
            self.overlay.toggle_paint_flash();
            changed = true;
        }
        changed
    }

    pub(crate) fn record_input(&mut self, input: &crate::ui::FrameInput, inspector_action: bool) {
        use crate::recorder::{RecordedStep, MAX_FRAME_STRING_BYTES};
        use crate::ui::AccessValue;

        if !self.is_recording {
            return;
        }
        let function_key = input.function_key.filter(|key| !matches!(key, 11 | 12));
        let clears_state = matches!(self.recorder.steps().last(), Some(RecordedStep::Frame { input: previous })
            if (previous.mouse_down && !input.mouse_down)
                || (previous.mouse.is_some() && input.mouse.is_none())
                || (previous.ime_composition.is_some() && input.ime_composition.is_none())
                || (previous.ime_cursor.is_some() && input.ime_cursor.is_none())
                || previous.mods != input.mods
                || previous.shortcut_mods != input.shortcut_mods);
        // A pure inspector selection should not create a pointer-only step.
        let has_input = function_key.is_some()
            || input.access_click.is_some()
            || input.access_value.is_some()
            || input.click_edge
            || input.right_click
            || input.middle_click
            || (input.click_count > 1 && !inspector_action)
            || input.mouse_down
            || (input.mouse.is_some() && !inspector_action)
            || input.scroll_x != 0.0
            || input.scroll_y != 0.0
            || input.key.is_some()
            || input.key_repeat
            || input.command.is_some()
            || input.shortcut_key.is_some()
            || input.mods != Default::default()
            || input.shortcut_mods != Default::default()
            || input.backspace
            || !input.text.is_empty()
            || input.ime_composition.is_some()
            || input.ime_cursor.is_some()
            || input.ime_commit.is_some()
            || input.paste.is_some();
        if !has_input && !clears_state {
            return;
        }
        if self.recorder.len() >= 4096 {
            self.is_recording = false;
            self.error(
                "session recording reached its 4096 step limit; export or clear it before resuming"
                    .into(),
            );
            return;
        }
        let finite = input
            .mouse
            .is_none_or(|point| point.x.is_finite() && point.y.is_finite())
            && input.scroll_x.is_finite()
            && input.scroll_y.is_finite()
            && !matches!(input.access_value, Some((_, AccessValue::Number(value))) if !value.is_finite());
        if !finite {
            self.error("session recording rejected a non-finite input frame".into());
            return;
        }
        let access_text = match &input.access_value {
            Some((_, AccessValue::Text(text))) => Some(text.as_str()),
            _ => None,
        };
        if [
            Some(input.text.as_str()),
            input.paste.as_deref(),
            input.ime_composition.as_deref(),
            input.ime_commit.as_deref(),
            access_text,
        ]
        .into_iter()
        .flatten()
        .any(|text| text.len() > MAX_FRAME_STRING_BYTES)
        {
            self.error("session recording rejected an input frame with oversized text".into());
            return;
        }
        let mut frame = input.clone();
        frame.function_key = function_key;
        if inspector_action {
            frame.click_count = 0;
        }
        self.recorder.record(RecordedStep::Frame {
            input: Box::new(frame),
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn recording_includes_modifier_release_without_pointer_input() {
        use crate::{recorder::RecordedStep, ui::FrameInput};
        let mut tools = super::DevTools {
            is_recording: true,
            ..Default::default()
        };
        let held = FrameInput {
            mods: irui_core::text_edit::KeyMods {
                shift: true,
                ..Default::default()
            },
            shortcut_mods: irui_core::core::KeyModifiers {
                shift: true,
                ..Default::default()
            },
            ..Default::default()
        };
        tools.record_input(&held, false);
        tools.record_input(&FrameInput::default(), false);
        let [_, RecordedStep::Frame { input }] = tools.recorder.steps() else {
            panic!("modifier release must be recorded");
        };
        assert!(!input.mods.shift && !input.shortcut_mods.shift);
    }

    use super::*;

    #[test]
    fn inspector_overlay_emits_bounds_and_content_box() {
        let mut insp = InspectorState::new();
        let mut items = Vec::new();
        insp.select(7, Rect::new(10.0, 20.0, 100.0, 50.0), Edges::all(8.0));
        insp.emit_overlay(&mut items);
        assert!(items.is_empty());

        assert!(insp.toggle());
        insp.emit_overlay(&mut items);
        assert_eq!(items.len(), 2);

        assert!(!insp.toggle());
        items.clear();
        insp.emit_overlay(&mut items);
        assert!(items.is_empty());
    }

    #[test]
    fn dependency_overflow_preserves_retained_history() {
        let mut tools = DevTools::default();
        let dependencies = || (0..4097).map(|signal| ((signal, 1), 0));
        tools.record_dependencies(dependencies());
        let initial = tools.signals.to_dot();
        for _ in 0..2 {
            tools.record_dependencies(dependencies().rev());
            assert_eq!(tools.signals.to_dot(), initial);
            assert_eq!(tools.signals.edge_count(), 4096);
            assert_eq!(tools.omitted_signal_edges(), 1);
        }

        tools.record_dependencies([((0, 1), 1)].into_iter());
        assert_eq!(tools.signals.edge_count(), 4096);
        assert_eq!(tools.signals.count("0", "1"), 2);
        assert_eq!(tools.signals.count("1", "1"), 1);
        assert_eq!(tools.omitted_signal_edges(), 0);
    }

    #[test]
    fn signal_graph_tracks_counts_and_exports_dot() {
        let mut graph = SignalGraph::new();
        graph.record("count", "header");
        graph.record("count", "header");
        graph.record("theme", "root");
        assert_eq!(graph.edge_count(), 2);
        assert_eq!(graph.count("count", "header"), 2);
        let dot = graph.to_dot();
        assert!(dot.starts_with("digraph irui_signals {"));
        assert!(dot.contains("\"count\" -> \"header\" [label=\"2x\"];"));
    }

    #[test]
    fn reload_tracker_detects_modified_files() {
        let dir = std::env::temp_dir().join(format!("irui_reload_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("theme.toml");
        fs::write(&file, "accent = \"#ff0000\"").unwrap();

        let mut tracker = ReloadTracker::new();
        tracker.watch(&file);
        assert_eq!(tracker.len(), 1);
        assert!(tracker.poll_changed().is_empty());

        // Remove the file so mtime flips to None deterministically without sleeping.
        fs::remove_file(&file).unwrap();
        let changed = tracker.poll_changed();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(changed, vec![file]);
    }
}
