//! # irui-frontends — IRUI Layer 1, the Rust front-end
//!
//! Immediate/Elm API: `Ui` + widgets, `Program`/`App` frame pipeline,
//! app-shape adapters (`ImmediateApp`, `ViewProgram`, AccessKit builders)
//! and the normalized `UiEventsInput` accumulator. The `irui` facade
//! re-exports the Rust frontend.
//! `FrameInput` lives here in `ui`, which is what lets `input` sit in
//! this crate instead of cycling through the facade.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

/// Crate version (kept in lockstep with the workspace crates; the
/// AccessKit tree builder reports it as the toolkit version).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(feature = "automation")]
pub mod automation;
pub mod devtools;
pub mod effect;
pub mod extend;
#[cfg(feature = "html")]
pub mod html;
#[cfg(feature = "ui-events")]
pub mod input;
pub mod kit;
pub mod paint_flash;
pub mod panels;
mod perfetto;
#[cfg(feature = "qr")]
pub mod qr;
pub mod recorder;
mod rich_label;
pub mod snapshot;
pub mod stubs;
pub mod table;
pub mod test_fakes;
pub mod ui;
/// Stateful browser sessions, bounded outbound patches, and input delivery.
#[cfg(feature = "web")]
pub mod web;
pub mod widget;
#[cfg(feature = "winit-input")]
#[doc(hidden)]
pub mod winit_input;
