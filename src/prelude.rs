//! The types most apps need, in one import.
//!
//! ```
//! use irui::prelude::*;
//! ```
//!
//! This brings in the app model ([`Program`], [`App`], [`Ui`], and the
//! [`Task`] and [`Subscription`] effects `Program` returns), styling and
//! geometry, themes, signals, and the test harness. Everything else stays under its
//! module path (`irui::render`, `irui::tree`, ...) so a glob import does not
//! pull hundreds of names into scope. The prelude only grows in minor
//! releases, and removing a name from it is a breaking change (see
//! [the stability policy](https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/blob/main/docs/STABILITY.md)).

pub use crate::anim::{Easing, Spring};
pub use crate::application::{app, application, immediate, Application, ImmediateApplication};
pub use crate::core::{
    Align, Color, CursorIcon, Direction, Edges, Justify, KeyAction, KeyModifiers, NodeId, Point,
    Rect, Shadow, Signal, Size, Style, TextEditor,
};
pub use crate::effect::{AbortHandle, Subscription, Task};
pub use crate::extend::{Immediate, ImmediateApp, NoMsg};
pub use crate::panels::{CentralPanel, SidePanel, SplitPane, TopBottomPanel};
pub use crate::render::ImageData;
pub use crate::rich_text::{RichText, SpanStyle, TextSpan};
pub use crate::table::{Column, RowUi, SortOrder, Table, TableResponse, TableState};
pub use crate::text_doc::Lines;
pub use crate::text_edit::EditCommand;
pub use crate::theme::{Theme, ThemeMode};
pub use crate::tree::{AccessInfo, AccessRole, CustomWidget, WidgetEvent};
pub use crate::ui::{
    required_error, App, ButtonVariant, CheckState, Date, FrameInput, Program, ScrollAreaState,
    ScrollController, TestHarness, TextView, Ui,
};
pub use crate::widget::{
    Button, Checkbox, Label, Response, ScrollArea, ScrollAreaOutput, Slider, TextEdit, Widget,
};

#[cfg(feature = "window")]
pub use crate::run;
