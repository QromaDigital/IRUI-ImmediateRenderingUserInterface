//! # irui-core — IRUI Layer 2, the universal brain
//!
//! Geometry, the slab arena + style interner + signals, flex layout with
//! the structural-hash skip gate, own-hash diff/damage, the batched scene
//! and `GpuDevice` seam, the CPU rasterizer, animation springs and the
//! task executor. The `irui` facade re-exports the core.
//!
//! The core is dependency-free. Solver plugins live in `irui-layout`.
//!
//! `#![no_std]` + `alloc`: the default `std` feature adds only
//! the std-gated surface (thread-local signal registries, `FileDialog`,
//! PPM/terminal io). `--no-default-features` builds pure no_std+alloc
//! with local signals. Dependency tracking and wakeup registration require `std`.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[cfg_attr(not(feature = "std"), macro_use)]
extern crate alloc;
#[cfg(feature = "std")]
#[macro_use]
extern crate std;

pub mod anim;
pub mod audit;
pub mod backend;
pub mod core;
pub mod edit_cache;
pub mod creative_models;
pub mod editor_layout;
pub mod error;
pub mod debug_overlay;
pub mod data_view;
pub mod dnd_schema;
pub mod executor;
pub mod form;
pub mod fuzzy;
pub mod geom;
pub mod history;
pub mod i18n;
pub mod kit_models;
pub mod prelude;
pub mod panel;
pub mod input_filter;
pub mod key;
pub mod keymap;
pub mod render;
pub mod schedule_models;
pub mod table_tree;
pub mod state_machine;
pub mod rich_text;
#[cfg(feature = "std")]
pub mod shared_signal;
pub mod ring;
pub mod router;
pub mod resource;
pub mod text_doc;
pub mod text_edit;
pub mod theme;
pub mod tile_layout;
pub mod tree;
pub mod window;

pub use anim::{Easing, Keyframes, RepaintScheduler, Spring};
pub use audit::{
    finding, match_glob, AuditFinding, AuditReport, AuditSeverity, AuditTag, ToolAnnotation,
};
pub use backend::{Frame, IRUIBackend};
#[cfg(feature = "std")]
pub use core::{
    batch_signals, deps_changed, register_wakeup, register_wakeup_guard, report_deps,
    signal_version, track, untracked, Computed, Effect, FileDialog, WakeupGuard,
};
pub use core::{
    char_advance, fnv1a, mix_u64, shape_text, visual_order, wrap_lines, Align, Arena,
    BuildFastHasher, Clipboard, Color, DefaultTextSystem, Direction, Edges, FastHasher, FastMap,
    GenHandle, Glyph, GlyphImage, InternId, Interner, Justify, KeyAction, NodeId, OutlineCmd,
    Point, Rect, ShapedText, Signal, Size, Style, TextAlign, TextCache, TextEditor, TextStyle,
    TextSystem,
};
pub use debug_overlay::{FrameHistory, FrameSample, PaintFlashOverlay};
pub use error::IruiError;
pub use executor::{CancelToken, Executor, FakeClock, TaskId};
pub use keymap::{KeyBinding, ShortcutConflict, ShortcutEntry, ShortcutRegistry};
pub use geom::{zeroize_bytes, zeroize_string, Lens};
pub use form::FieldState;
pub use key::WidgetKey;
pub use input_filter::{Debouncer, RotaryAccel};
pub use panel::{ColorOrder, PanelConfig, PanelRotation};
pub use data_view::{
    nice_ticks, simulate_cvd, CvdKind, PlotBounds, TableSelection, VariableHeightIndex,
};
pub use dnd_schema::{
    validate_field, DragPayload, DragSession, DropEffect, DropPosition, FieldRule, ValidationError,
};
pub use editor_layout::{
    find_all_matches, matching_bracket, replace_all, resolve_tracks, wrap_flex_items, ThrottleGate,
    TrackSize,
};
pub use creative_models::{format_hex_row, CanvasCamera, KnobState, StorySpec, XyPadState};
pub use edit_cache::{EditHistoryRetention, HiddenEditCache};
pub use executor::{Executor, TaskId};
pub use kit_models::{
    matches_css_selector, parse_markdown, DateRange, GraphEdge, GraphNode, KanbanBoard, KanbanCard,
    KanbanColumn, LogBuffer, LogEntry, LogLevel, MarkdownBlock, NodeGraph, SignaturePad,
};
pub use render::{
    batch, translate_items, Batch, BatchKind, CpuRenderer, DisplayItem, GpuDevice, NullGpu,
    TextItem,
};
pub use schedule_models::{CalendarEvent, CalendarWeek, GanttTask, QrBuffer};
pub use table_tree::{ColumnConfig, ColumnLayout, GlyphRangeSet, TreeModelState};
pub use state_machine::{
    DismissableLayerStack, LayerEntry, MacroEntry, OperatorRegistry, OperatorSpec, PressSource,
    PressState,
};
pub use rich_text::{truncate_end, truncate_middle, RichText, SpanStyle, TextSpan};
#[cfg(feature = "std")]
pub use shared_signal::SharedSignal;
pub use ring::RingBuffer;
pub use router::NavStack;
pub use resource::Resource;
pub use text_doc::{DocEdit, Document, Lines, Pos};
pub use text_edit::{EditCommand, EditState, KeyMods, Motion, Segmenter, TextBuffer};
pub use theme::{Breakpoint, Density, SafeAreaInsets, StateColors, Theme, ThemeMode, WidgetStateStyle};
pub use tile_layout::{ArenaBudget, NineSlice, SliceRect, TileId, TileNode, TileRect, TileTree};
pub use tree::{
    arrange_ex, build_scene_ex, build_scene_ex_vp, capture_subtree, diff, diff_access_trees, hash_subtree, measure, measure_ex, AccessDiff, AccessInfo, AccessNode, AccessRole, CustomWidget, Damage, Kind, LayoutCache, Node, Retained, SpatialIndex, TextCaret, WidgetEvent, inspect_access_at,
    WidgetRegistry,
};
pub use window::{CloseDecision, WindowConfig, WindowEntry, WindowId, WindowManager};
