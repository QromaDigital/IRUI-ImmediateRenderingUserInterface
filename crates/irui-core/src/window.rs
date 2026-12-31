//! Canonical multi-window public API shape (`D70` / `P20`).
//!
//! Pure `no_std`, zero dependencies. Single-window `App` / `irui::run` remain
//! untouched; host runners adopt [`WindowConfig`] and [`WindowManager`] to
//! coordinate multiple windows and close interception uniformly.

use alloc::string::String;
use alloc::vec::Vec;

use crate::core::{Point, Size};

/// Stable identifier assigned to one window by [`WindowManager`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(pub u64);

/// Whether a window's close request should proceed or be intercepted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloseDecision {
    /// Close and destroy the window immediately.
    #[default]
    Allow,
    /// Keep the window open (e.g., show an unsaved-changes confirmation dialog).
    Prevent,
}

/// Declarative configuration for creating a host window.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowConfig {
    /// Window title bar text.
    pub title: String,
    /// Initial inner logical size.
    pub size: Size,
    /// Optional minimum inner logical size.
    pub min_size: Option<Size>,
    /// Optional maximum inner logical size.
    pub max_size: Option<Size>,
    /// Optional initial outer position in logical coordinates.
    pub position: Option<Point>,
    /// Whether the user can resize the window.
    pub resizable: bool,
    /// Whether OS window decorations (title bar / borders) are shown.
    pub decorations: bool,
    /// Keep the window above normal windows.
    pub always_on_top: bool,
    /// Start maximized.
    pub maximized: bool,
    /// Start fullscreen.
    pub fullscreen: bool,
}

impl WindowConfig {
    /// Create a default resizable decorated window with `title` and `size`.
    pub fn new(title: impl Into<String>, size: Size) -> Self {
        Self {
            title: title.into(),
            size,
            min_size: None,
            max_size: None,
            position: None,
            resizable: true,
            decorations: true,
            always_on_top: false,
            maximized: false,
            fullscreen: false,
        }
    }

    /// Set minimum inner logical size.
    pub fn min_size(mut self, size: Size) -> Self {
        self.min_size = Some(size);
        self
    }

    /// Set maximum inner logical size.
    pub fn max_size(mut self, size: Size) -> Self {
        self.max_size = Some(size);
        self
    }

    /// Set initial position.
    pub fn position(mut self, pos: Point) -> Self {
        self.position = Some(pos);
        self
    }

    /// Control whether the window is resizable.
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// Control OS window decorations.
    pub fn decorations(mut self, decorations: bool) -> Self {
        self.decorations = decorations;
        self
    }

    /// Keep the window on top of standard windows.
    pub fn always_on_top(mut self, always_on_top: bool) -> Self {
        self.always_on_top = always_on_top;
        self
    }

    /// Start the window maximized.
    pub fn maximized(mut self, maximized: bool) -> Self {
        self.maximized = maximized;
        self
    }

    /// Start the window fullscreen.
    pub fn fullscreen(mut self, fullscreen: bool) -> Self {
        self.fullscreen = fullscreen;
        self
    }
}

/// Live entry tracked by [`WindowManager`].
#[derive(Clone, Debug, PartialEq)]
pub struct WindowEntry {
    /// Window identifier.
    pub id: WindowId,
    /// Configuration snapshot.
    pub config: WindowConfig,
    /// Whether this window currently holds OS focus.
    pub focused: bool,
}

/// Tracks open windows, focus, and close-interception decisions across a host loop.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowManager {
    windows: Vec<WindowEntry>,
    next_id: u64,
}

impl Default for WindowManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowManager {
    /// Create an empty window manager.
    pub fn new() -> Self {
        Self {
            windows: Vec::new(),
            next_id: 1,
        }
    }

    /// Register a new window and return its [`WindowId`].
    pub fn open(&mut self, config: WindowConfig) -> WindowId {
        let id = WindowId(self.next_id);
        self.next_id += 1;
        let focus = self.windows.is_empty();
        self.windows.push(WindowEntry {
            id,
            config,
            focused: focus,
        });
        id
    }

    /// Move focus to `id`, clearing focus on other windows.
    pub fn set_focused(&mut self, id: WindowId) -> bool {
        if !self.windows.iter().any(|w| w.id == id) {
            return false;
        }
        for w in &mut self.windows {
            w.focused = w.id == id;
        }
        true
    }

    /// Clear focus when this window loses OS focus.
    pub fn clear_focused(&mut self, id: WindowId) {
        if let Some(window) = self.windows.iter_mut().find(|window| window.id == id) {
            window.focused = false;
        }
    }

    /// Update a window's current logical size after a host resize event.
    pub fn set_size(&mut self, id: WindowId, size: Size) -> bool {
        if !size.w.is_finite() || !size.h.is_finite() || size.w <= 0.0 || size.h <= 0.0 {
            return false;
        }
        if let Some(window) = self.windows.iter_mut().find(|window| window.id == id) {
            window.config.size = size;
            true
        } else {
            false
        }
    }

    /// Currently focused window, if any.
    pub fn focused(&self) -> Option<WindowId> {
        self.windows.iter().find(|w| w.focused).map(|w| w.id)
    }

    /// Look up a window entry by ID.
    pub fn get(&self, id: WindowId) -> Option<&WindowEntry> {
        self.windows.iter().find(|w| w.id == id)
    }

    /// All open windows in creation order.
    pub fn all(&self) -> &[WindowEntry] {
        &self.windows
    }

    /// Number of open windows.
    pub fn len(&self) -> usize {
        self.windows.len()
    }

    /// True when no windows remain open.
    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    /// Handle a close request using `decision`. Removes the window only when
    /// `CloseDecision::Allow` is returned; returns `true` if removed.
    pub fn request_close(&mut self, id: WindowId, decision: CloseDecision) -> bool {
        if decision != CloseDecision::Allow {
            return false;
        }
        let before = self.windows.len();
        self.windows.retain(|w| w.id != id);
        let removed = self.windows.len() != before;
        if removed && self.focused().is_none() {
            if let Some(first) = self.windows.first_mut() {
                first.focused = true;
            }
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_manager_handles_open_focus_and_close_intercept() {
        let mut mgr = WindowManager::new();
        assert!(mgr.is_empty());

        let main_id = mgr.open(
            WindowConfig::new("Main", Size::new(1024.0, 768.0))
                .min_size(Size::new(640.0, 480.0))
                .resizable(true),
        );
        let tool_id = mgr.open(
            WindowConfig::new("Inspector", Size::new(320.0, 480.0))
                .always_on_top(true)
                .decorations(false),
        );
        assert_eq!(mgr.len(), 2);
        assert_eq!(mgr.focused(), Some(main_id));

        assert!(mgr.set_focused(tool_id));
        assert_eq!(mgr.focused(), Some(tool_id));
        assert!(!mgr.set_focused(WindowId(999)));

        // Intercepting close keeps the window open.
        assert!(!mgr.request_close(tool_id, CloseDecision::Prevent));
        assert_eq!(mgr.len(), 2);

        // Allowing close removes the window and restores focus to remaining window.
        assert!(mgr.request_close(tool_id, CloseDecision::Allow));
        assert_eq!(mgr.len(), 1);
        assert_eq!(mgr.focused(), Some(main_id));
        assert!(mgr.get(main_id).unwrap().config.resizable);
    }
}
