//! Headless UI interaction primitives (`no_std`):
//!
//! - [`DismissableLayerStack`]: stack of floating layers (menus, popovers,
//!   dialogs, drawers) where Escape and outside-click dismiss only the topmost
//!   eligible layer (Radix Primitives pattern).
//! - [`PressState`]: normalized press/hover interaction state across pointer,
//!   touch, and keyboard activation (React Aria pattern).
//! - [`OperatorRegistry`]: named command/operator registry with descriptions,
//!   undoability metadata, and macro recording for CLI/MCP automation (Blender
//!   pattern).

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::core::NodeId;

/// Entry on a [`DismissableLayerStack`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerEntry {
    /// Node identity of the floating layer.
    pub id: NodeId,
    /// Whether pressing Escape dismisses this layer.
    pub dismiss_on_escape: bool,
    /// Whether a pointer press outside this layer dismisses it.
    pub dismiss_on_outside: bool,
    /// Whether this layer is modal (blocks dismissal/events to layers beneath).
    pub modal: bool,
}

/// Ordered stack of dismissable floating layers (bottom = index 0, top = last).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DismissableLayerStack {
    layers: Vec<LayerEntry>,
}

impl DismissableLayerStack {
    /// Create an empty layer stack.
    pub const fn new() -> Self {
        Self { layers: Vec::new() }
    }

    /// Push a layer onto the top of the stack (moving it to top if already present).
    pub fn push(&mut self, entry: LayerEntry) {
        self.layers.retain(|l| l.id != entry.id);
        self.layers.push(entry);
    }

    /// Remove a specific layer by id. Returns `true` if it was present.
    pub fn remove(&mut self, id: NodeId) -> bool {
        let before = self.layers.len();
        self.layers.retain(|l| l.id != id);
        self.layers.len() != before
    }

    /// Current topmost layer, if any.
    pub fn top(&self) -> Option<LayerEntry> {
        self.layers.last().copied()
    }

    /// Number of active layers.
    pub fn len(&self) -> usize {
        self.layers.len()
    }

    /// True when no floating layer is open.
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Returns `true` if `id` is currently blocked by a modal layer above it.
    pub fn is_blocked_by_modal(&self, id: NodeId) -> bool {
        if let Some(pos) = self.layers.iter().position(|l| l.id == id) {
            self.layers[pos + 1..].iter().any(|l| l.modal)
        } else {
            self.layers.iter().any(|l| l.modal)
        }
    }

    /// Handle an Escape key press: pops and returns the topmost layer if it
    /// opts in to `dismiss_on_escape`.
    pub fn handle_escape(&mut self) -> Option<NodeId> {
        let top = self.layers.last()?;
        if top.dismiss_on_escape {
            self.layers.pop().map(|l| l.id)
        } else {
            None
        }
    }

    /// Handle an outside-click against the topmost layer. Pops and returns its
    /// id if it opts in to `dismiss_on_outside`.
    pub fn handle_outside_click(&mut self) -> Option<NodeId> {
        let top = self.layers.last()?;
        if top.dismiss_on_outside {
            self.layers.pop().map(|l| l.id)
        } else {
            None
        }
    }
}

/// Source that initiated a press interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressSource {
    /// Mouse or trackpad button.
    Pointer,
    /// Keyboard Space / Enter activation.
    Keyboard,
    /// Assistive technology / programmatic action.
    Programmatic,
}

/// Normalized press & hover state for a button-like control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PressState {
    hovered: bool,
    focused: bool,
    active_source: Option<PressSource>,
    disabled: bool,
}

impl PressState {
    /// Create a fresh idle press state.
    pub const fn new() -> Self {
        Self {
            hovered: false,
            focused: false,
            active_source: None,
            disabled: false,
        }
    }

    /// Update disabled flag; disabling clears any active press.
    pub fn set_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
        if disabled {
            self.active_source = None;
        }
    }

    /// Update hover state.
    pub fn set_hovered(&mut self, hovered: bool) {
        self.hovered = hovered;
    }

    /// Update focus state; losing focus cancels keyboard presses.
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        if !focused && self.active_source == Some(PressSource::Keyboard) {
            self.active_source = None;
        }
    }

    /// Begin a press from `source`. Ignored when disabled.
    pub fn press_start(&mut self, source: PressSource) {
        if !self.disabled {
            self.active_source = Some(source);
        }
    }

    /// End a press from `source`. Returns `true` if a matching press completes
    /// (activation should fire).
    pub fn press_end(&mut self, source: PressSource, inside: bool) -> bool {
        if self.disabled || self.active_source != Some(source) {
            return false;
        }
        self.active_source = None;
        inside || source != PressSource::Pointer
    }

    /// Cancel any in-flight press without firing activation.
    pub fn cancel(&mut self) {
        self.active_source = None;
    }

    /// True while visibly pressed.
    pub fn is_pressed(&self) -> bool {
        self.active_source.is_some()
    }

    /// True when hovered and enabled.
    pub fn is_hovered(&self) -> bool {
        self.hovered && !self.disabled
    }

    /// True when focused.
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// True when disabled.
    pub fn is_disabled(&self) -> bool {
        self.disabled
    }
}

/// Metadata describing one registered operator/command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorSpec {
    /// Stable dotted identifier (e.g. `"doc.save"`).
    pub id: String,
    /// Human-readable label.
    pub label: String,
    /// Optional description for command palettes and MCP tools.
    pub description: String,
    /// Optional shortcut hint (e.g. `"Ctrl+S"`).
    pub shortcut: Option<String>,
    /// Whether invocations are eligible for undo history.
    pub undoable: bool,
}

/// One recorded invocation inside an [`OperatorRegistry`] macro.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacroEntry {
    /// Operator identifier invoked.
    pub id: String,
    /// Optional JSON or plain-text payload.
    pub payload: String,
}

/// Registry of named operators with optional macro recording.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OperatorRegistry {
    ops: Vec<OperatorSpec>,
    recording: bool,
    macro_log: Vec<MacroEntry>,
}

impl OperatorRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register or replace an operator specification by `id`.
    pub fn register(&mut self, spec: OperatorSpec) {
        if let Some(existing) = self.ops.iter_mut().find(|o| o.id == spec.id) {
            *existing = spec;
        } else {
            self.ops.push(spec);
        }
    }

    /// Look up an operator specification by `id`.
    pub fn get(&self, id: &str) -> Option<&OperatorSpec> {
        self.ops.iter().find(|o| o.id == id)
    }

    /// All registered operators in registration order.
    pub fn all(&self) -> &[OperatorSpec] {
        &self.ops
    }

    /// Start recording operator invocations into the macro log.
    pub fn start_macro(&mut self) {
        self.macro_log.clear();
        self.recording = true;
    }

    /// Stop recording and return the captured macro entries.
    pub fn stop_macro(&mut self) -> Vec<MacroEntry> {
        self.recording = false;
        core::mem::take(&mut self.macro_log)
    }

    /// Record an invocation of a registered operator. Returns `false` if `id`
    /// is not registered.
    pub fn record_invoke(&mut self, id: &str, payload: &str) -> bool {
        if self.get(id).is_none() {
            return false;
        }
        if self.recording {
            self.macro_log.push(MacroEntry {
                id: id.to_string(),
                payload: payload.to_string(),
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismissable_layer_stack_handles_escape_outside_and_modal_blocking() {
        let mut stack = DismissableLayerStack::new();
        stack.push(LayerEntry {
            id: 1,
            dismiss_on_escape: true,
            dismiss_on_outside: true,
            modal: true,
        });
        stack.push(LayerEntry {
            id: 2,
            dismiss_on_escape: false,
            dismiss_on_outside: true,
            modal: false,
        });
        assert!(stack.is_blocked_by_modal(99));
        assert!(!stack.is_blocked_by_modal(2));
        assert_eq!(stack.handle_escape(), None);
        assert_eq!(stack.handle_outside_click(), Some(2));
        assert_eq!(stack.top().map(|l| l.id), Some(1));
        assert_eq!(stack.handle_escape(), Some(1));
        assert!(stack.is_empty());
    }

    #[test]
    fn press_state_normalizes_pointer_keyboard_and_disabled() {
        let mut ps = PressState::new();
        ps.press_start(PressSource::Pointer);
        assert!(ps.is_pressed());
        // Releasing outside cancels pointer activation.
        assert!(!ps.press_end(PressSource::Pointer, false));
        assert!(!ps.is_pressed());

        ps.set_focused(true);
        ps.press_start(PressSource::Keyboard);
        assert!(ps.press_end(PressSource::Keyboard, false));

        ps.press_start(PressSource::Keyboard);
        ps.set_focused(false);
        assert!(!ps.is_pressed());

        ps.set_disabled(true);
        ps.press_start(PressSource::Pointer);
        assert!(!ps.is_pressed());
    }

    #[test]
    fn operator_registry_records_macros_for_registered_ops() {
        let mut reg = OperatorRegistry::new();
        reg.register(OperatorSpec {
            id: "doc.save".into(),
            label: "Save".into(),
            description: "Write document to disk".into(),
            shortcut: Some("Ctrl+S".into()),
            undoable: false,
        });
        assert!(reg.get("doc.save").is_some());
        reg.start_macro();
        assert!(reg.record_invoke("doc.save", "{}"));
        assert!(!reg.record_invoke("missing.op", ""));
        let recorded = reg.stop_macro();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].id, "doc.save");
    }
}
