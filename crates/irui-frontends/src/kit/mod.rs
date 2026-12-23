//! Ready-made app pieces built only on the public [`Ui`](crate::ui::Ui) API:
//! toasts, a command palette and a tree view. Each keeps its state in a
//! plain struct you own in your model, so it works with every app shape
//! (`Program`, `ImmediateApp`, `ViewProgram`) and is testable with
//! [`TestHarness`](crate::ui::TestHarness).

pub mod palette;
pub mod toast;
pub mod tree_view;
pub mod update_banner;

use crate::ui::{App, Program};
use std::time::Instant;

pub use palette::CommandPalette;
pub use toast::{show_toasts, Toast, ToastLevel, Toasts};
pub use tree_view::{tree_view, TreeEvent, TreeRow, TreeState};
pub use update_banner::{update_banner, UpdateBannerAction, UpdateBannerStatus};

/// Ask `app` to run a frame at `at` (for example the next toast expiry).
/// Does nothing for `None` or when the app already wakes earlier. The app
/// has one timer, so a later wake set elsewhere is replaced: call this from
/// every frame's hook (as below) and re-arm your own timers there too.
/// Call it from
/// [`Program::after_frame`] with a deadline read from the model:
///
/// ```ignore
/// fn after_frame(app: &mut App<Self>, _: &FrameInput) {
///     let next = app.model.toasts.next_deadline();
///     irui_frontends::kit::wake_at(app, next);
/// }
/// ```
pub fn wake_at<P: Program>(app: &mut App<P>, at: Option<Instant>) {
    if let Some(at) = at {
        if app.wake_deadline().is_none_or(|w| w > at) {
            app.wake_in(at.saturating_duration_since(Instant::now()));
        }
    }
}
