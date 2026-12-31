//! Convenience re-exports for everyday IRUI core code (`no_std + alloc`).
//!
//! ```
//! use irui_core::prelude::*;
//! let r = Rect::new(0.0, 0.0, 100.0, 40.0);
//! assert!(!r.is_empty());
//! ```

pub use crate::core::{
    Align, Color, Direction, Edges, Justify, KeyAction, NodeId, Point, Rect, Signal, Size, Style,
};
pub use crate::theme::{Theme, ThemeMode};
pub use crate::tree::{AccessRole, Kind};
