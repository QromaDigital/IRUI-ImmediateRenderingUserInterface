//! # IRUI: an immediate-mode UI that does no work when nothing changes
//!
//! Add `irui` with `cargo add irui` and put this in `src/main.rs`. Run
//! `cargo run` to open a counter window with the default features.
//!
//! ```no_run
//! # #[cfg(feature = "window")]
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     irui::app(0_i32, |count, ui| {
//!         ui.label(format!("Clicked {count} times"));
//!         if ui.button("Click me") {
//!             *count += 1;
//!         }
//!     })
//!     .title("Counter")
//!     .run()
//! }
//! # #[cfg(not(feature = "window"))] fn main() {}
//! ```
//!
//! [`app`] owns the initial count and passes it to your closure by mutable
//! reference. The window sleeps between input events, signal writes and
//! timers. IRUI reuses layout for unchanged subtrees and repaints only
//! damaged rectangles. An unchanged frame ends before layout.
//!
//! The resulting batched scene is backend-neutral: the built-in CPU
//! rasterizer, the wgpu renderer (`window`), the terminal device and the
//! optional `vello-cpu` and `tiny-skia` devices all draw the same items.
//!
//! State can flow three ways, freely mixed in one view:
//!
//! - **Immediate responses**: change state directly, as in the counter above.
//! - **Signals**: reading a [`Signal`] in the view records a dependency, so a
//!   later `set` wakes only the frames that read it.
//! - **Messages**: widgets emit a `Msg` that [`Program::update`] applies
//!   after the view returns, as in the example below.
//!
//! ## Render a frame without a window
//!
//! For tests or screenshots, drive an [`App`] directly. This example uses
//! messages and writes a CPU-rendered image to `frame.ppm`.
//!
//! ```rust,no_run
//! use irui::prelude::*;
//!
//! struct Counter { count: i32 }
//! #[derive(Clone)]
//! enum Msg { Inc }
//! struct CounterApp;
//! impl Program for CounterApp {
//!     type Model = Counter;
//!     type Msg = Msg;
//!     fn update(m: &mut Counter, msg: Msg) -> Task<Msg> {
//!         match msg { Msg::Inc => m.count += 1 }
//!         Task::none()
//!     }
//!     fn view(m: &mut Counter, ui: &mut Ui<'_, Msg>) {
//!         ui.column(Style::default().padding_all(16.0).gap(8.0), |ui| {
//!             ui.label(format!("count: {}", m.count));
//!             ui.add(Button::new("+").on_press(Msg::Inc));
//!         });
//!     }
//! }
//!
//! fn main() {
//!     let mut app = App::<CounterApp>::new(Counter { count: 0 }, Size::new(400.0, 300.0));
//!     app.frame(&FrameInput::default());
//!     app.write_ppm("frame.ppm").unwrap();
//! }
//! ```
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/main/docs/images/icon.png",
    html_favicon_url = "https://raw.githubusercontent.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/main/docs/images/favicon.ico"
)]

/// Crate version reported by the CLI and MCP server.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Optional features that can appear in [`compiled_features`], in report order.
const OPTIONAL_FEATURES: &[(&str, bool)] = &[
    ("window", cfg!(feature = "window")),
    ("shaped-text", cfg!(feature = "shaped-text")),
    ("mcp", cfg!(feature = "mcp")),
    ("automation", cfg!(feature = "automation")),
    ("png-output", cfg!(feature = "png-output")),
    ("svg-icons", cfg!(feature = "svg-icons")),
    ("clipboard", cfg!(feature = "clipboard")),
    ("accesskit", cfg!(feature = "accesskit")),
    ("accesskit-winit", cfg!(feature = "accesskit-winit")),
    ("rope", cfg!(feature = "rope")),
    ("grapheme", cfg!(feature = "grapheme")),
    ("ui-events", cfg!(feature = "ui-events")),
    ("vello-cpu", cfg!(feature = "vello-cpu")),
    ("tiny-skia", cfg!(feature = "tiny-skia")),
    ("ui-events-winit", cfg!(feature = "ui-events-winit")),
    ("taffy-layout", cfg!(feature = "taffy-layout")),
    ("softbuffer", cfg!(feature = "softbuffer")),
    ("tui", cfg!(feature = "tui")),
    ("file-dialog", cfg!(feature = "file-dialog")),
    ("win32", cfg!(feature = "win32")),
    ("appkit", cfg!(feature = "appkit")),
    ("gtk", cfg!(feature = "gtk")),
    ("uikit", cfg!(feature = "uikit")),
    ("html", cfg!(feature = "html")),
    ("web", cfg!(feature = "web")),
    ("qr", cfg!(feature = "qr")),
    ("baremetal", cfg!(feature = "baremetal")),
    ("persist", cfg!(feature = "persist")),
    ("autoupdate", cfg!(feature = "autoupdate")),
    ("autoupdate-http", cfg!(feature = "autoupdate-http")),
    ("autoupdate-delta", cfg!(feature = "autoupdate-delta")),
];

/// Optional features compiled into this build (for tooling/diagnostics).
pub fn compiled_features() -> Vec<&'static str> {
    OPTIONAL_FEATURES
        .iter()
        .filter(|&&(_, on)| on)
        .map(|&(n, _)| n)
        .collect()
}

#[cfg(test)]
mod feature_tests {
    #[test]
    fn reports_facade_backend_features() {
        let compiled = super::compiled_features();
        for (feature, enabled) in [
            ("appkit", cfg!(feature = "appkit")),
            ("gtk", cfg!(feature = "gtk")),
            ("uikit", cfg!(feature = "uikit")),
            ("html", cfg!(feature = "html")),
            ("web", cfg!(feature = "web")),
            ("baremetal", cfg!(feature = "baremetal")),
        ] {
            assert_eq!(compiled.contains(&feature), enabled, "{feature}");
        }
    }
}

/// The strip renderer for microcontrollers (feature `baremetal`).
#[cfg(feature = "baremetal")]
pub use irui_backend_baremetal as baremetal;
/// The native AppKit host (feature `appkit`, macOS only).
#[cfg(all(feature = "appkit", target_os = "macos"))]
pub use irui_backend_os::apple_host;
/// The native GTK4 host (feature `gtk`, Linux only).
#[cfg(all(feature = "gtk", target_os = "linux"))]
pub use irui_backend_os::gtk_host;
/// The native UIKit host (feature `uikit`, iOS and tvOS only).
#[cfg(all(feature = "uikit", any(target_os = "ios", target_os = "tvos")))]
pub use irui_backend_os::uikit_host;
/// The native Win32 host (feature `win32`, Windows only).
#[cfg(all(feature = "win32", target_os = "windows"))]
pub use irui_backend_os::windows_host;
/// Run `P` with real Win32 controls in a native window until it is closed
/// (feature `win32`, Windows only). `size` is in logical pixels.
#[cfg(all(feature = "win32", target_os = "windows"))]
pub use irui_backend_os::windows_host::run as run_native;
#[cfg(all(feature = "win32", target_os = "windows"))]
pub use irui_backend_os::HostError;
/// The browser patch protocol and LiveView projection (feature `web`).
#[cfg(feature = "web")]
pub mod web {
    pub use irui_backend_web::*;
    pub use irui_frontends::web::{WebApp, WebError};
}
/// Build a view from a subset of HTML (feature `html`).
#[cfg(feature = "html")]
pub use irui_frontends::html;

#[cfg(feature = "autoupdate")]
pub mod autoupdate;
#[cfg(feature = "clipboard")]
pub mod clipboard;
#[cfg(feature = "file-dialog")]
pub mod file_dialog;
#[cfg(feature = "persist")]
pub mod persist;
#[cfg(feature = "svg-icons")]
pub mod svg;
/// Experimental tiny-skia CPU backend (prefer the built-in `CpuRenderer` + `softbuffer`).
#[cfg(feature = "tiny-skia")]
pub use irui_backend_cpu::tiny_skia_backend;
/// Experimental `vello_cpu` software backend (prototype; prefer `CpuRenderer` + `softbuffer`).
#[cfg(feature = "vello-cpu")]
pub use irui_backend_cpu::vello_backend;
#[cfg(feature = "ui-events")]
pub use irui_frontends::input;
#[cfg(feature = "rope")]
pub use irui_layout::rope_editor;
#[cfg(feature = "shaped-text")]
pub use irui_layout::shaping;

pub mod prelude;

pub use irui_core::{
    anim, core, executor, fuzzy, geom, history, i18n, rich_text, text_doc, text_edit, theme, window,
};
pub use irui_core::{EditHistoryRetention, RichText, SpanStyle, TextSpan};
#[cfg(feature = "automation")]
pub use irui_frontends::automation;
pub use irui_frontends::{effect, extend, kit, panels, recorder, snapshot, table, ui, widget};

pub mod application;
pub use application::{app, application, immediate, Application, ImmediateApplication};

/// Scene types and devices from `irui-core`, plus the terminal device.
pub mod render {
    pub use irui_backend_tui::TerminalDevice;
    pub use irui_core::render::*;
}

/// Tree types from `irui-core` and the optional taffy solver.
pub mod tree {
    pub use irui_core::tree::*;
    #[cfg(feature = "taffy-layout")]
    pub use irui_layout::taffy_layout::arrange_taffy;
}

/// Automatic GPU→CPU fallback: device-level composition and
/// the runtime-choice windowed runner. Items are individually gated.
#[cfg(feature = "window")]
pub mod fallback;
#[cfg(feature = "window")]
pub use fallback::run;
#[cfg(all(feature = "window", feature = "softbuffer"))]
pub use fallback::run_windowed_auto;
#[cfg(all(feature = "window", feature = "tiny-skia"))]
pub use fallback::FallbackDevice;

/// GPU renderer and window runner, with the optional softbuffer CPU runner.
#[cfg(feature = "window")]
pub mod gpu {
    #[cfg(feature = "softbuffer")]
    pub use irui_backend_cpu::softbuffer_runner::run_windowed_cpu;
    pub use irui_backend_gpu::gpu::*;
    pub use irui_backend_gpu::runner::*;
}

#[cfg(feature = "clipboard")]
pub use clipboard::ArboardClipboard;
#[cfg(feature = "file-dialog")]
pub use file_dialog::RfdFileDialog;
#[cfg(feature = "softbuffer")]
pub use gpu::run_windowed_cpu;
#[cfg(feature = "window")]
pub use gpu::{run_windowed, IruiWake, WgpuRenderer};
#[cfg(feature = "tiny-skia")]
pub use irui_backend_cpu::tiny_skia_backend::TinySkiaDevice;
#[cfg(feature = "vello-cpu")]
pub use irui_backend_cpu::vello_backend::VelloCpuDevice;
#[cfg(feature = "tui")]
pub use irui_backend_tui::run_tui;
pub use irui_backend_tui::TerminalDevice;
pub use irui_core::anim::{Easing, Keyframes, Spring};
pub use irui_core::core::{
    char_advance, deps_changed, fnv1a, mix_u64, register_wakeup, report_deps, shape_text,
    signal_version, track, visual_order, wrap_lines, Align, Arena, BuildFastHasher, Clipboard,
    Color, CursorIcon, DefaultTextSystem, Direction, Edges, FastHasher, FastMap, FileDialog,
    GenHandle, Glyph, GlyphImage, InternId, Interner, Justify, KeyAction, KeyModifiers, NodeId,
    OutlineCmd, Point, Rect, Shadow, ShapedText, Signal, Size, Style, StyleId, StyleTable,
    TextAlign, TextCache, TextEditor, TextStyle, TextSystem,
};
pub use irui_core::executor::{Executor, TaskId};
pub use irui_core::fuzzy::{fuzzy_filter, fuzzy_match, FuzzyMatch};
pub use irui_core::history::History;
pub use irui_core::i18n::{Arg, Catalog, Localizer};
pub use irui_core::render::{
    batch, image_key, Batch, BatchKind, CpuRenderer, DisplayItem, GpuDevice, ImageData, ImageStore,
    NullGpu, TextItem,
};
pub use irui_core::text_doc::{DocEdit, Document, Lines, Pos};
pub use irui_core::text_edit::{EditCommand, EditState, KeyMods, TextBuffer};
pub use irui_core::theme::{Theme, ThemeMode};
pub use irui_core::tree::{
    arrange_ex, build_scene_ex, capture_subtree, diff, hash_subtree, measure, measure_ex,
    AccessInfo, AccessNode, AccessRole, CustomWidget, Damage, Kind, LayoutCache, Node,
    NodeSnapshot, Retained, SpatialIndex, TextCaret, WidgetEvent, WidgetRegistry,
};
pub use irui_frontends::effect::{AbortHandle, Subscription, Task};
#[cfg(feature = "accesskit")]
pub use irui_frontends::extend::{
    build_accesskit_tree, build_accesskit_tree_update, to_accesskit_node,
};
pub use irui_frontends::extend::{Immediate, ImmediateApp, NoMsg, ViewProgram, ViewProgramApp};
#[cfg(feature = "ui-events")]
pub use irui_frontends::input::UiEventsInput;
pub use irui_frontends::panels::{CentralPanel, SidePanel, SplitPane, TopBottomPanel};
pub use irui_frontends::table::{Column, RowUi, SortOrder, Table, TableResponse, TableState};
pub use irui_frontends::ui::{
    required_error, AccessValue, App, AuditIssue, AuditKind, AuditSeverity, BoundValue,
    ButtonVariant, CheckState, Date, FlightRecord, FrameInput, FrameProfile, FrameStats,
    InputFilter, MemoCache, Program, ScrollAreaState, ScrollController, Stats, TestHarness,
    TextView, Time, Ui, INTERNER_COMPACT_BYTES, ROOT_ID,
};
pub use irui_frontends::widget::{
    Button, Checkbox, Label, Response, ScrollArea, ScrollAreaOutput, Slider, TextEdit, Widget,
};
#[cfg(feature = "rope")]
pub use irui_layout::rope_editor::RopeEditor;
#[cfg(feature = "shaped-text")]
pub use irui_layout::shaping::CosmicTextSystem;

/// Run a Program with GTK native controls on Linux's owning UI thread.
#[cfg(all(feature = "gtk", target_os = "linux"))]
pub use irui_backend_os::gtk_host::run as run_native;
#[cfg(all(feature = "gtk", target_os = "linux"))]
pub use irui_backend_os::HostError;

/// Run a Program with AppKit native controls on the process main thread.
#[cfg(all(feature = "appkit", target_os = "macos"))]
pub use irui_backend_os::apple_host::run as run_native;
#[cfg(all(feature = "appkit", target_os = "macos"))]
pub use irui_backend_os::HostError;

/// Start a Program in UIKit's application lifecycle from the process main thread.
#[cfg(all(feature = "uikit", any(target_os = "ios", target_os = "tvos")))]
pub use irui_backend_os::uikit_host::run as run_native;
#[cfg(all(feature = "uikit", any(target_os = "ios", target_os = "tvos")))]
pub use irui_backend_os::HostError;

/// Domain models used by the integrated docking, scheduling and creative widgets.
pub use irui_core::{
    creative_models, data_view, dnd_schema, kit_models, schedule_models, table_tree, tile_layout,
};

/// QR content encoding and scan-ready rendering (optional feature `qr`).
#[cfg(feature = "qr")]
pub use irui_frontends::qr;

/// Coordinated native windows and their UI-thread commands.
#[cfg(feature = "softbuffer")]
pub use irui_backend_cpu::multi_window::{MultiWindowApp, WindowCommands};

/// Run coordinated GPU windows with per-window software recovery.
#[cfg(feature = "softbuffer")]
pub use irui_backend_gpu::runner::run_multi_window_gpu;
