//! # irui-backend-cpu — IRUI Layer 4, CPU targets
//!
//! Damage-scoped tiny-skia device, vello_cpu scene device, and the
//! softbuffer/winit CPU window runner. The built-in `CpuRenderer`
//! lives in `irui-core::render`. The `irui` facade re-exports these
//! backends and provides automatic GPU-to-CPU fallback.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

#[cfg(feature = "softbuffer")]
pub mod multi_window;
#[cfg(any(feature = "tiny-skia", feature = "vello-cpu"))]
mod scene_fallback;
#[cfg(feature = "softbuffer")]
pub mod softbuffer_runner;
#[cfg(feature = "tiny-skia")]
pub mod tiny_skia_backend;
#[cfg(feature = "vello-cpu")]
pub mod vello_backend;
