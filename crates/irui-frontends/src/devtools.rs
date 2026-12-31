//! Developer tooling helpers (`D1`, `D3`, `D4`, `D5`):
//!
//! - [`InspectorState`]: toggleable in-app box-model overlay emitting bounds
//!   and padding highlight [`DisplayItem`]s for the selected node.
//! - [`SignalGraph`]: tracks signal → reactive-region invalidation edges and
//!   exports Graphviz DOT / diagnostic summaries.
//! - [`ReloadTracker`]: zero-dependency file modification-time watcher for
//!   live-reloading themes, i18n catalogs, fonts, and assets.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
            self.selected = None;
            self.selected_rect = None;
        }
        self.enabled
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

#[cfg(test)]
mod tests {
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
