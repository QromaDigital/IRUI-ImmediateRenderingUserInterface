//! # irui-backend-os — **Experimental** IRUI Layer 4 native OS projector
//!
//! Platform-neutral [`Projector`] diffs arena snapshots onto a [`NativeHost`]
//! (Win32, AppKit, GTK4, or UIKit). Each host provides an event-loop runner
//! over the same Program/App lifecycle; native
//! projection remains experimental and Apple runtime verification is manual.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]
#![cfg_attr(not(test), warn(clippy::undocumented_unsafe_blocks))]

#[cfg(any(
    feature = "windows",
    feature = "appkit",
    feature = "gtk",
    feature = "uikit"
))]
pub mod native_app;

#[cfg(any(
    all(feature = "appkit", target_os = "macos"),
    all(feature = "uikit", any(target_os = "ios", target_os = "tvos"))
))]
mod apple_loop;

use irui_core::core::{FastMap, NodeId, Rect};
use irui_core::tree::{AccessNode, AccessRole, Kind, NodeSnapshot};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[allow(dead_code)]
pub(crate) const MAX_PENDING: usize = 64;

/// A native widget surface the projector can mutate for changed nodes only.
pub trait NativeHost {
    /// Creates or updates the native control for `node`.
    fn upsert(&mut self, node: &NodeSnapshot);
    /// Apply enabled, focus and mixed-state semantics after visual projection.
    /// Embedding hosts should override this alongside their native control mapping.
    fn set_control_state(&mut self, _node: &AccessNode) {}
    /// Restore a native value that may have changed independently of the snapshot.
    fn reconcile_value(&mut self, _node: &NodeSnapshot) {}
    /// Destroys the native control for `id`.
    fn remove(&mut self, id: NodeId);
    /// Present the custom widget's bounded, opaque local RGBA image.
    fn set_custom_image(
        &mut self,
        _id: NodeId,
        _image: &irui_core::render::ImageData,
    ) -> Result<(), HostError> {
        Err(HostError::Runtime(
            "native host does not support custom graphics".into(),
        ))
    }
}

// The same finite window is used for projection and native input conversion.
#[derive(Clone, Copy)]
struct NumericRange {
    min: f64,
    max: f64,
}

impl From<(f64, f64, f64)> for NumericRange {
    fn from((min, max, step): (f64, f64, f64)) -> Self {
        if min.is_nan() || max.is_nan() || min > max {
            return Self { min: 0.0, max: 0.0 };
        }
        if min == max {
            let bound = min.clamp(-f64::MAX, f64::MAX);
            return Self {
                min: bound,
                max: bound,
            };
        }
        // Give each open end room for 100 increments from the finite bound
        // (or zero). At large bounds, use at least 100 relative ULPs.
        let anchor = if min.is_finite() {
            min
        } else if max.is_finite() {
            max
        } else {
            0.0
        };
        let step = if step.is_finite() && step > 0.0 {
            step
        } else {
            1.0
        };
        let span = (step.max(anchor.abs() * f64::EPSILON) * 100.0).min(f64::MAX);
        Self {
            min: if min == f64::NEG_INFINITY {
                (anchor - span).max(-f64::MAX)
            } else {
                min.min(f64::MAX)
            },
            max: if max == f64::INFINITY {
                (anchor + span).min(f64::MAX)
            } else {
                max.max(-f64::MAX)
            },
        }
    }
}

impl NumericRange {
    fn normalize(&self, value: f64) -> f64 {
        if self.min == self.max || value.is_nan() || value <= self.min {
            return 0.0;
        }
        if value >= self.max {
            return 1.0;
        }
        let width = self.max - self.min;
        if width.is_finite() {
            (value - self.min) / width
        } else {
            // An overflowing width straddles zero. Scale before subtracting.
            (value * 0.5 - self.min * 0.5) / (self.max * 0.5 - self.min * 0.5)
        }
    }

    #[cfg(any(
        test,
        feature = "windows",
        feature = "appkit",
        feature = "gtk",
        feature = "uikit"
    ))]
    fn interpolate(&self, position: f64) -> f64 {
        if position.is_nan() || position <= 0.0 {
            return self.min;
        }
        if position >= 1.0 {
            return self.max;
        }
        if self.min.is_sign_negative() != self.max.is_sign_negative() {
            self.min * (1.0 - position) + self.max * position
        } else {
            (self.min + (self.max - self.min) * position).clamp(self.min, self.max)
        }
    }
}

/// Snapshot-diffing projector over any [`NativeHost`].
pub struct Projector<H: NativeHost> {
    host: H,
    state: BTreeMap<NodeId, NodeSnapshot>,
    numeric_ranges: BTreeMap<NodeId, NumericRange>,
    #[cfg(any(
        feature = "windows",
        feature = "appkit",
        feature = "gtk",
        feature = "uikit"
    ))]
    installed_images: BTreeMap<NodeId, irui_core::render::ImageData>,
}

impl<H: NativeHost> Projector<H> {
    /// A projector with no nodes yet.
    pub fn new(host: H, _viewport: (f32, f32)) -> Self {
        Self {
            host,
            state: BTreeMap::new(),
            numeric_ranges: BTreeMap::new(),
            #[cfg(any(
                feature = "windows",
                feature = "appkit",
                feature = "gtk",
                feature = "uikit"
            ))]
            installed_images: BTreeMap::new(),
        }
    }
    /// The native host, for draining events or host-specific calls.
    pub fn host(&mut self) -> &mut H {
        &mut self.host
    }
    /// The snapshot last applied to the host, by node.
    pub fn state(&self) -> &BTreeMap<NodeId, NodeSnapshot> {
        &self.state
    }

    #[cfg(any(
        feature = "windows",
        feature = "appkit",
        feature = "gtk",
        feature = "uikit"
    ))]
    pub(crate) fn install_image(
        &mut self,
        id: NodeId,
        image: irui_core::render::ImageData,
    ) -> Result<(), HostError> {
        if self.installed_images.get(&id) != Some(&image) {
            self.host.set_custom_image(id, &image)?;
            self.installed_images.insert(id, image);
        }
        Ok(())
    }

    /// Project semantic controls even when their visual implementation uses containers.
    /// Children represented by the native control are omitted to avoid duplicate labels.
    pub fn apply_accessible_snapshot(&mut self, snapshot: &[NodeSnapshot], access: &[AccessNode]) {
        let mut projected = snapshot.to_vec();
        self.numeric_ranges.clear();
        let mut leaves = BTreeSet::new();
        let parents: BTreeMap<_, _> = snapshot.iter().map(|node| (node.id, node.parent)).collect();
        let access_by_id: BTreeMap<_, _> = access.iter().map(|node| (node.id, node)).collect();
        let mut readouts = BTreeMap::new();
        // Keep distinct descendant text in the caption of promoted buttons.
        let mut extra_text: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for label in snapshot
            .iter()
            .filter(|node| node.kind == Kind::Label && !node.text.is_empty())
        {
            let mut parent = label.parent;
            for _ in 0..snapshot.len() {
                let Some(id) = parent else { break };
                if access_by_id.get(&id).is_some_and(|control| {
                    let heading = control.expanded.and_then(|expanded| {
                        control.label.strip_suffix(if expanded {
                            " (expanded)"
                        } else {
                            " (collapsed)"
                        })
                    });
                    control.label != label.text && heading != Some(label.text.as_str())
                }) {
                    extra_text.entry(id).or_default().push(&label.text);
                }
                parent = parents.get(&id).copied().flatten();
            }
        }
        for node in &mut projected {
            if node.kind == Kind::Image {
                node.kind = Kind::Custom;
            }
            let Some(control) = access_by_id.get(&node.id) else {
                continue;
            };
            let kind = match control.role {
                AccessRole::CheckBox | AccessRole::Switch | AccessRole::RadioButton
                    if node.kind != Kind::Custom =>
                {
                    Some(Kind::Checkbox)
                }
                AccessRole::Slider if node.kind != Kind::Custom => Some(Kind::Slider),
                role if role.is_clickable() && node.kind == Kind::Container => Some(Kind::Button),
                _ => None,
            };
            if let Some(kind) = kind {
                if kind != node.kind {
                    leaves.insert(node.id);
                    if kind == Kind::Slider {
                        if let Some(label) = snapshot.iter().find(|label| {
                            label.parent == Some(node.id)
                                && label.kind == Kind::Label
                                && !label.text.is_empty()
                        }) {
                            // Native sliders cannot host children. Keep the readout as
                            // a sibling, using the original field's width for both.
                            let mut readout = label.clone();
                            let width = label.rect.w.clamp(0.0, node.rect.w.max(0.0) * 2.0 / 3.0);
                            node.rect.w -= width;
                            readout.parent = node.parent;
                            readout.rect = irui_core::core::Rect::new(
                                node.rect.right(),
                                node.rect.y,
                                width,
                                node.rect.h,
                            );
                            readouts.insert(label.id, readout);
                        }
                    }
                }
                node.kind = kind;
                node.text.clone_from(&control.label);
                node.checked = control.checked.unwrap_or(false);
                if kind == Kind::Button {
                    for text in extra_text.get(&node.id).into_iter().flatten() {
                        node.text.push('\n');
                        node.text.push_str(text);
                    }
                }
            }
            if node.kind == Kind::Slider
                || (node.kind == Kind::Custom && control.role == AccessRole::Slider)
            {
                if let (Some(value), Some(range)) = (control.value, control.value_range) {
                    let range = NumericRange::from(range);
                    self.numeric_ranges.insert(node.id, range);
                    if node.kind == Kind::Slider {
                        node.value = range.normalize(value);
                    }
                }
            }
        }
        projected.retain(|node| {
            let mut parent = node.parent;
            for _ in 0..snapshot.len() {
                let Some(id) = parent else { return true };
                if leaves.contains(&id) {
                    return false;
                }
                parent = parents.get(&id).copied().flatten();
            }
            false
        });
        projected.extend(readouts.into_values());
        self.apply_snapshot(&projected);
        for node in projected
            .iter()
            .filter(|node| matches!(node.kind, Kind::Checkbox | Kind::Slider))
        {
            self.host.reconcile_value(node);
        }
        for control in access {
            if self.state.contains_key(&control.id) {
                self.host.set_control_state(control);
            }
        }
    }

    /// Project a new arena snapshot onto the host. Native controls repaint
    /// themselves, so there is no need to build a damage list.
    pub fn apply_snapshot(&mut self, snapshot: &[NodeSnapshot]) {
        let cur: BTreeMap<_, _> = snapshot.iter().map(|n| (n.id, n)).collect();
        // Replacing a native parent also invalidates its old child handles.
        // Detach children first and recreate in snapshot order.
        let mut removed = Vec::new();
        for old in self.state.values() {
            let mut node = Some(old);
            let mut depth = 0;
            let mut replace = false;
            while let Some(ancestor) = node.filter(|_| depth < self.state.len()) {
                replace |= cur.get(&ancestor.id).is_none_or(|next| {
                    next.kind != ancestor.kind || next.parent != ancestor.parent
                });
                depth += 1;
                node = ancestor.parent.and_then(|id| self.state.get(&id));
            }
            if replace {
                removed.push((depth, old.id));
            }
        }
        removed.sort_unstable_by_key(|&(depth, _)| std::cmp::Reverse(depth));
        for (_, id) in removed {
            self.host.remove(id);
            #[cfg(any(
                feature = "windows",
                feature = "appkit",
                feature = "gtk",
                feature = "uikit"
            ))]
            self.installed_images.remove(&id);
            self.state.remove(&id);
        }
        let parent_geometry = |n: &NodeSnapshot| (n.rect.x, n.rect.y, n.rect.h);
        let mut changed = Vec::new();
        for node in snapshot {
            let dirty = self.state.get(&node.id) != Some(node);
            let parent_changed = node.parent.is_some_and(|p| {
                self.state.get(&p).map(parent_geometry) != cur.get(&p).map(|n| parent_geometry(n))
            });
            if dirty || parent_changed {
                self.host.upsert(node);
            }
            if dirty {
                changed.push(node);
            }
        }
        for n in changed {
            self.state.insert(n.id, n.clone());
        }
    }
}

#[allow(dead_code)]
#[derive(Debug)]
pub(crate) struct Edit {
    pub(crate) id: NodeId,
    pub(crate) bound: bool,
}

/// Input captured from a native control.
#[derive(Debug, PartialEq)]
pub enum ControlInput {
    /// A button or checkbox was activated.
    Click(NodeId),
    /// A text field changed to this raw value.
    Edit(NodeId, String),
    /// A slider changed to this normalized value.
    Slider(NodeId, f64),
    /// Local logical pointer position on a custom canvas; press/move/release stay ordered.
    Pointer {
        /// Target custom widget.
        id: NodeId,
        /// Pointer relative to the widget in logical pixels.
        position: irui_core::core::Point,
        /// Primary press edge in this event.
        pressed: bool,
        /// Primary button remains held after this event.
        down: bool,
    },
}

#[allow(dead_code)]
impl ControlInput {
    fn id(&self) -> NodeId {
        match *self {
            Self::Click(id)
            | Self::Edit(id, _)
            | Self::Slider(id, _)
            | Self::Pointer { id, .. } => id,
        }
    }
}

/// Shared native control event & menu bookkeeping across OS hosts.
#[allow(dead_code)]
#[derive(Debug, Default)]
pub(crate) struct ControlEvents {
    buttons: FastMap<usize, NodeId>,
    input: VecDeque<ControlInput>,
    pub(crate) edits: FastMap<usize, Edit>,
    sliders: FastMap<usize, NodeId>,
    canvases: FastMap<usize, NodeId>,
    #[cfg(all(target_os = "linux", feature = "gtk"))]
    drag_origins: FastMap<usize, (f64, f64)>,
    #[cfg(all(windows, feature = "windows"))]
    win32_input: windows_host::NativeInputQueue,
    #[cfg(all(windows, feature = "windows"))]
    win32_slider_scales: FastMap<usize, windows_host::TrackbarScale>,
    pub(crate) menu_ids: Vec<u16>,
    pub(crate) menu_actions: FastMap<usize, u16>,
    pub(crate) menu_pending: VecDeque<u16>,
    pub(crate) menu_installed: bool,
    /// The user asked to close the window (WM_CLOSE / close button).
    pub(crate) close_requested: bool,
    /// The window's client size or DPI changed since the last pump.
    pub(crate) resized: bool,
    /// A wakeup (signal write, timer, background task) was posted.
    pub(crate) woke: bool,
}

#[allow(dead_code)]
impl ControlEvents {
    pub(crate) fn register(&mut self, key: usize, kind: Kind, id: NodeId) {
        match kind {
            Kind::Button | Kind::Checkbox => {
                self.buttons.insert(key, id);
            }
            Kind::TextInput => {
                self.edits.insert(key, Edit { id, bound: false });
            }
            Kind::Custom => {
                self.canvases.insert(key, id);
            }
            Kind::Slider => {
                self.sliders.insert(key, id);
            }
            _ => {}
        }
    }

    pub(crate) fn remove(&mut self, key: usize, id: NodeId) {
        self.buttons.remove(&key);
        self.edits.remove(&key);
        self.sliders.remove(&key);
        #[cfg(all(windows, feature = "windows"))]
        self.win32_slider_scales.remove(&key);
        self.canvases.remove(&key);
        #[cfg(all(target_os = "linux", feature = "gtk"))]
        self.drag_origins.remove(&key);
        self.input.retain(|event| event.id() != id);
        #[cfg(all(windows, feature = "windows"))]
        self.win32_input
            .lock()
            .expect("native input queue poisoned")
            .retain(|event| event.id() != id);
    }

    pub(crate) fn click(&mut self, key: usize) {
        if let Some(&id) = self.buttons.get(&key) {
            if self
                .input
                .iter()
                .filter(|event| matches!(event, ControlInput::Click(_)))
                .count()
                < MAX_PENDING
            {
                self.input.push_back(ControlInput::Click(id));
            }
        }
    }

    pub(crate) fn pointer(
        &mut self,
        key: usize,
        position: irui_core::core::Point,
        pressed: bool,
        down: bool,
    ) {
        let Some(&id) = self.canvases.get(&key) else {
            return;
        };
        if !position.x.is_finite() || !position.y.is_finite() {
            return;
        }
        if !pressed && down && self.input.back().is_some_and(|input| matches!(input, ControlInput::Pointer { id: target, pressed: false, down: true, .. } if *target == id)) { self.input.pop_back(); }
        if !down && self.input.len() >= MAX_PENDING {
            // Discard the newest non-release rather than strand a held pointer.
            let index = self
                .input
                .iter()
                .rposition(|event| !matches!(event, ControlInput::Pointer { down: false, .. }))
                .unwrap_or(0);
            self.input.remove(index);
        }
        if !down || self.input.len() < MAX_PENDING {
            self.input.push_back(ControlInput::Pointer {
                id,
                position,
                pressed,
                down,
            });
        }
    }

    pub(crate) fn is_bound_edit(&self, key: usize) -> bool {
        self.edits.get(&key).is_some_and(|e| e.bound)
    }

    pub(crate) fn bind_edit(&mut self, key: usize, id: NodeId) {
        if let Some(e) = self.edits.get_mut(&key) {
            e.bound = true;
            self.input
                .retain(|event| !matches!(event, ControlInput::Edit(target, _) if *target == id));
            #[cfg(all(windows, feature = "windows"))]
            self.win32_input.lock().expect("native input queue poisoned").retain(|event| {
                !matches!(event, windows_host::ControlInput::Edit(target, _) if *target == id)
            });
        }
    }

    pub(crate) fn text_edited(&mut self, key: usize, value: String) {
        if let Some(e) = self.edits.get(&key).filter(|e| e.bound) {
            if let Some(ControlInput::Edit(_, previous)) =
                self.input.back_mut().filter(|event| event.id() == e.id)
            {
                *previous = value;
            } else {
                self.input.push_back(ControlInput::Edit(e.id, value));
            }
        }
    }

    pub(crate) fn slider_moved(&mut self, key: usize, value: f64) {
        if let Some(&id) = self.sliders.get(&key) {
            if let Some(ControlInput::Slider(_, previous)) =
                self.input.back_mut().filter(|event| event.id() == id)
            {
                *previous = value;
            } else {
                self.input.push_back(ControlInput::Slider(id, value));
            }
        }
    }

    pub(crate) fn next_input(&mut self) -> Option<ControlInput> {
        self.input.pop_front()
    }

    pub(crate) fn has_pending_input(&self) -> bool {
        !self.input.is_empty()
    }

    pub(crate) fn has_pending_edit(&self, id: NodeId) -> bool {
        self.input
            .iter()
            .any(|event| matches!(event, ControlInput::Edit(target, _) if *target == id))
    }

    fn take_input(&mut self, matches: impl Fn(&ControlInput) -> bool) -> Option<ControlInput> {
        let index = self.input.iter().position(matches)?;
        self.input.remove(index)
    }

    pub(crate) fn push_menu_id(&mut self, id: u16) {
        if self.menu_pending.len() < MAX_PENDING && self.menu_ids.contains(&id) {
            self.menu_pending.push_back(id);
        }
    }

    pub(crate) fn next_click(&mut self) -> Option<NodeId> {
        match self.take_input(|event| matches!(event, ControlInput::Click(_)))? {
            ControlInput::Click(id) => Some(id),
            _ => unreachable!(),
        }
    }
    pub(crate) fn next_edit(&mut self) -> Option<(NodeId, String)> {
        match self.take_input(|event| matches!(event, ControlInput::Edit(..)))? {
            ControlInput::Edit(id, value) => Some((id, value)),
            _ => unreachable!(),
        }
    }
    pub(crate) fn next_slider(&mut self) -> Option<(NodeId, f64)> {
        match self.take_input(|event| matches!(event, ControlInput::Slider(..)))? {
            ControlInput::Slider(id, value) => Some((id, value)),
            _ => unreachable!(),
        }
    }
    pub(crate) fn next_menu(&mut self) -> Option<u16> {
        self.menu_pending.pop_front()
    }
}

/// Why a native host call was refused.
#[derive(Debug)]
#[non_exhaustive]
pub enum HostError {
    /// The menu title is empty or contains NUL, or there are not 1–64 commands.
    InvalidMenu,
    /// A platform event loop or native input synchronization failed.
    Runtime(String),
    /// A menu command ID is zero or repeated, or its label is empty or contains NUL.
    InvalidMenuCommand,
    /// This host already has a menu (or, on Win32, the host window is gone).
    MenuAlreadyInstalled,
    /// No projected control has this node ID.
    UnknownNode(NodeId),
    /// The node exists but is not a text input.
    NotTextInput(NodeId),
    /// Native text controls cannot hold a NUL character.
    NulInText,
    /// The Win32 call failed.
    #[cfg(all(windows, feature = "windows"))]
    Win32(windows::core::Error),
}

impl core::fmt::Display for HostError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Runtime(error) => write!(f, "native host failed: {error}"),
            Self::InvalidMenu => f.write_str("expected a menu title and 1–64 commands"),
            Self::InvalidMenuCommand => {
                f.write_str("menu commands require distinct nonzero IDs and valid labels")
            }
            Self::MenuAlreadyInstalled => f.write_str("a menu is already installed"),
            Self::UnknownNode(id) => write!(f, "unknown node {id}"),
            Self::NotTextInput(id) => write!(f, "node {id} is not a text input"),
            Self::NulInText => f.write_str("native text values cannot contain NUL"),
            #[cfg(all(windows, feature = "windows"))]
            Self::Win32(e) => write!(f, "Win32 call failed: {e}"),
        }
    }
}

impl std::error::Error for HostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            #[cfg(all(windows, feature = "windows"))]
            Self::Win32(e) => Some(e),
            _ => None,
        }
    }
}

#[cfg(all(windows, feature = "windows"))]
impl From<windows::core::Error> for HostError {
    fn from(e: windows::core::Error) -> Self {
        Self::Win32(e)
    }
}

#[allow(dead_code)]
pub(crate) fn validate_menu(title: &str, commands: &[(u16, &str)]) -> Result<(), HostError> {
    let ok = |s: &str| !s.is_empty() && !s.contains('\0');
    if !ok(title) || commands.is_empty() || commands.len() > MAX_PENDING {
        return Err(HostError::InvalidMenu);
    }
    for (i, &(id, label)) in commands.iter().enumerate() {
        if id == 0 || !ok(label) || commands[..i].iter().any(|&(p, _)| p == id) {
            return Err(HostError::InvalidMenuCommand);
        }
    }
    Ok(())
}

#[allow(dead_code)]
pub(crate) fn relative_rect(origins: &FastMap<NodeId, (f32, f32)>, node: &NodeSnapshot) -> Rect {
    let (x, y) = node
        .parent
        .and_then(|id| origins.get(&id))
        .copied()
        .unwrap_or_default();
    Rect::new(node.rect.x - x, node.rect.y - y, node.rect.w, node.rect.h)
}

#[cfg(test)]
pub(crate) fn test_snap(
    id: u64,
    parent: Option<u64>,
    kind: Kind,
    text: &str,
    [x, y, w, h]: [f32; 4],
) -> NodeSnapshot {
    NodeSnapshot {
        id,
        parent,
        sibling_index: 0,
        kind,
        text: text.into(),
        rect: Rect::new(x, y, w, h),
        style: irui_core::core::Style::default(),
        value: 0.0,
        checked: false,
    }
}

#[cfg(any(
    all(feature = "gtk", target_os = "linux"),
    all(feature = "appkit", target_os = "macos"),
    all(feature = "uikit", any(target_os = "ios", target_os = "tvos"))
))]
fn native_font_size(style: &irui_core::core::Style) -> f32 {
    if style.font_size.is_finite() && style.font_size > 0.0 {
        style.font_size.clamp(1.0, 512.0)
    } else {
        irui_core::core::Style::default().font_size
    }
}

#[cfg(any(
    all(feature = "appkit", target_os = "macos"),
    all(feature = "uikit", any(target_os = "ios", target_os = "tvos"))
))]
mod apple_common {
    pub(crate) fn attributed_title(
        node: &irui_core::tree::NodeSnapshot,
        font: &objc2::runtime::AnyObject,
        color: &objc2::runtime::AnyObject,
    ) -> objc2::rc::Retained<objc2_foundation::NSAttributedString> {
        use objc2::AnyThread;
        #[cfg(target_os = "macos")]
        use objc2_app_kit::{
            NSFontAttributeName, NSForegroundColorAttributeName, NSMutableParagraphStyle,
            NSParagraphStyleAttributeName, NSStrikethroughStyleAttributeName, NSTextAlignment,
            NSUnderlineStyleAttributeName,
        };
        use objc2_foundation::{NSAttributedString, NSDictionary, NSNumber};
        #[cfg(any(target_os = "ios", target_os = "tvos"))]
        use objc2_ui_kit::{
            NSFontAttributeName, NSForegroundColorAttributeName, NSStrikethroughStyleAttributeName,
            NSUnderlineStyleAttributeName,
        };
        let text = node.style.text;
        let single_line = NSNumber::new_i32(1);
        #[cfg(target_os = "macos")]
        let paragraph = (node.kind == irui_core::tree::Kind::Button).then(|| {
            let style = NSMutableParagraphStyle::new();
            style.setAlignment(NSTextAlignment::Center);
            style
        });
        // SAFETY: the frameworks export these attribute keys as static strings;
        // the accompanying objects use the types required by each attribute.
        unsafe {
            let mut keys = vec![NSFontAttributeName, NSForegroundColorAttributeName];
            let mut values = vec![font, color];
            #[cfg(target_os = "macos")]
            if let Some(paragraph) = &paragraph {
                keys.push(NSParagraphStyleAttributeName);
                values.push(paragraph);
            }
            if text.underline {
                keys.push(NSUnderlineStyleAttributeName);
                values.push(&single_line);
            }
            if text.strikethrough {
                keys.push(NSStrikethroughStyleAttributeName);
                values.push(&single_line);
            }
            let attrs = NSDictionary::from_slices(&keys, &values);
            NSAttributedString::initWithString_attributes(
                NSAttributedString::alloc(),
                &ns(&node.text),
                Some(&attrs),
            )
        }
    }

    // Keep the platform's eligibility checks and add IRUI's per-view gate.
    // The host sets the gate on existing controls without affecting event delivery.
    macro_rules! focus_control {
        ($name:ident, $super:ident, $selector:ident) => {
            objc2::define_class!(
                // SAFETY: these native controls support main-thread subclassing.
                #[unsafe(super($super))]
                #[thread_kind = objc2::MainThreadOnly]
                #[ivars = std::cell::Cell<bool>]
                struct $name;

                impl $name {
                    #[unsafe(method($selector))]
                    fn focus_eligible(&self) -> bool {
                        // SAFETY: the selector is the superclass's focus query.
                        self.ivars().get() && unsafe { objc2::msg_send![super(self), $selector] }
                    }

                    #[unsafe(method(iruiSetFocusEligible:))]
                    fn set_focus_eligible(&self, eligible: bool) {
                        self.ivars().set(eligible);
                    }
                }
            );

            impl $name {
                fn new_control(mtm: objc2::MainThreadMarker) -> objc2::rc::Retained<Self> {
                    let allocated = Self::alloc(mtm).set_ivars(std::cell::Cell::new(true));
                    // SAFETY: the superclass frame initializer receives initialized ivars.
                    unsafe { objc2::msg_send![super(allocated), initWithFrame: objc2_foundation::NSRect::default()] }
                }
            }
        };
    }
    pub(crate) use focus_control;

    pub(crate) fn set_focus_eligible(view: &impl Message, eligible: bool) {
        // SAFETY: only the focus_control subclasses implement this selector,
        // with a BOOL parameter and no return value.
        unsafe {
            let responds: bool =
                msg_send![view, respondsToSelector: objc2::sel!(iruiSetFocusEligible:)];
            if responds {
                let _: () = msg_send![view, iruiSetFocusEligible: eligible];
            }
        }
    }

    use crate::ControlEvents;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject};
    use objc2::{
        define_class, msg_send, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message,
    };
    #[cfg(target_os = "macos")]
    use objc2_app_kit::{
        NSControlTextEditingDelegate, NSSlider, NSTextField, NSTextFieldDelegate, NSWindowDelegate,
    };
    use objc2_foundation::NSString;
    #[cfg(target_os = "macos")]
    use objc2_foundation::{NSNotification, NSObjectProtocol};
    #[cfg(not(target_os = "macos"))]
    use objc2_ui_kit::{UISlider, UITextField};
    use std::cell::{Cell, RefCell};

    #[derive(Debug, Clone, Copy)]
    pub(crate) struct CanvasRange {
        pub value: f64,
        pub minimum: f64,
        pub maximum: f64,
        step: f64,
        pub enabled: bool,
    }

    #[derive(Debug)]
    pub(crate) struct CanvasState {
        #[cfg(target_os = "macos")]
        pub focusable: Cell<bool>,
        pub sink: Retained<EventSink>,
        pub range: Cell<Option<CanvasRange>>,
    }

    impl CanvasState {
        pub fn new(sink: &Retained<EventSink>) -> Self {
            Self {
                sink: sink.clone(),
                range: Cell::new(None),
                #[cfg(target_os = "macos")]
                focusable: Cell::new(false),
            }
        }

        pub fn sync(&self, key: usize, node: &irui_core::tree::AccessNode) -> Option<CanvasRange> {
            use irui_core::tree::AccessRole;
            let range = node
                .value
                .zip(node.value_range)
                .filter(|(value, (lo, hi, step))| {
                    node.role == AccessRole::Slider
                        && value.is_finite()
                        && lo.is_finite()
                        && hi.is_finite()
                        && step.is_finite()
                        && *lo <= *hi
                })
                .map(|(value, (minimum, maximum, step))| CanvasRange {
                    value,
                    minimum,
                    maximum,
                    step,
                    enabled: !node.disabled,
                });
            #[cfg(target_os = "macos")]
            self.focusable
                .set(node.focusable && range.is_some_and(|range| range.enabled));
            self.range.set(range);
            let mut events = self.sink.ivars().borrow_mut();
            if range.is_some_and(|range| range.enabled) {
                events.sliders.insert(key, node.id);
            } else {
                events.sliders.remove(&key);
            }
            range
        }

        pub fn set_value(&self, key: usize, value: f64) -> bool {
            let Some(mut range) = self.range.get().filter(|range| range.enabled) else {
                return false;
            };
            let span = range.maximum - range.minimum;
            if !value.is_finite() || !span.is_finite() || span <= 0.0 {
                return false;
            }
            range.value = value.clamp(range.minimum, range.maximum);
            self.range.set(Some(range));
            self.sink
                .ivars()
                .borrow_mut()
                .slider_moved(key, (range.value - range.minimum) / span);
            true
        }

        pub fn adjust(&self, key: usize, up: bool) -> bool {
            self.range.get().is_some_and(|range| {
                self.set_value(key, range.value + if up { range.step } else { -range.step })
            })
        }
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; EventSink has no Drop.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = RefCell<ControlEvents>]
        #[derive(Debug)]
        pub(crate) struct EventSink;

        impl EventSink {
            #[unsafe(method(clicked:))]
            fn clicked(&self, sender: &AnyObject) {
                self.ivars().borrow_mut().click(sender as *const AnyObject as usize);
            }
            #[cfg(not(target_os = "macos"))]
            #[unsafe(method(textEdited:))]
            fn text_edited(&self, sender: &UITextField) {
                let value = sender.text().map(|s| s.to_string()).unwrap_or_default();
                self.ivars().borrow_mut().text_edited(sender as *const UITextField as usize, value);
            }
            #[cfg(target_os = "macos")]
            #[unsafe(method(sliderMoved:))]
            fn slider_moved(&self, sender: &NSSlider) {
                self.ivars().borrow_mut().slider_moved(sender as *const NSSlider as usize, sender.doubleValue().clamp(0.0, 100.0) / 100.0);
            }
            #[cfg(not(target_os = "macos"))]
            #[unsafe(method(sliderMoved:))]
            fn slider_moved(&self, sender: &UISlider) {
                self.ivars().borrow_mut().slider_moved(sender as *const UISlider as usize, f64::from(sender.value()).clamp(0.0, 100.0) / 100.0);
            }
            #[cfg(all(feature = "appkit", target_os = "macos"))]
            #[unsafe(method(menuClicked:))]
            fn menu_clicked(&self, sender: &objc2_app_kit::NSMenuItem) {
                if sender.tag() > 0 {
                    self.ivars().borrow_mut().push_menu_id(sender.tag() as u16);
                }
            }
        }
        #[cfg(target_os = "macos")]
        unsafe impl NSObjectProtocol for EventSink {}
        #[cfg(target_os = "macos")]
        unsafe impl NSTextFieldDelegate for EventSink {}
        #[cfg(target_os = "macos")]
        unsafe impl NSControlTextEditingDelegate for EventSink {
            #[unsafe(method(controlTextDidChange:))]
            fn control_text_did_change(&self, notification: &NSNotification) {
                if let Some(field) = notification.object().and_then(|object| object.downcast::<NSTextField>().ok()) {
                    self.record_field(&field);
                }
            }
        }
        #[cfg(target_os = "macos")]
        unsafe impl NSWindowDelegate for EventSink {
            #[unsafe(method(windowWillClose:))]
            fn window_will_close(&self, _: &NSNotification) {
                self.ivars().borrow_mut().close_requested = true;
            }
        }
    );

    impl EventSink {
        #[cfg(target_os = "macos")]
        fn record_field(&self, field: &NSTextField) {
            let value = super::apple_host::field_text(field);
            self.ivars()
                .borrow_mut()
                .text_edited(field as *const NSTextField as usize, value);
        }

        pub(crate) fn new_sink(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(RefCell::new(ControlEvents::default()));
            // SAFETY: `this` has initialized ivars; `init` is NSObject's designated initializer.
            unsafe { msg_send![super(this), init] }
        }
    }

    pub(crate) fn key_of<V: Message>(view: &Retained<V>) -> usize {
        Retained::as_ptr(view) as usize
    }
    pub(crate) fn as_ctrl<T: ClassType + Message>(v: &Retained<impl Message>) -> Retained<T> {
        // SAFETY: host only stores views matching their NodeSnapshot::kind.
        unsafe { Retained::cast_unchecked::<T>(v.clone()) }
    }
    pub(crate) fn ns(s: &str) -> Retained<NSString> {
        NSString::from_str(s)
    }
}

#[cfg(all(feature = "appkit", target_os = "macos"))]
pub mod apple_host;
#[cfg(all(feature = "gtk", target_os = "linux"))]
pub mod gtk_host;
#[cfg(all(feature = "uikit", any(target_os = "ios", target_os = "tvos")))]
pub mod uikit_host;
#[cfg(all(feature = "windows", target_os = "windows"))]
pub mod windows_host;

#[cfg(any(
    all(feature = "appkit", target_os = "macos"),
    all(feature = "gtk", target_os = "linux"),
    all(feature = "uikit", any(target_os = "ios", target_os = "tvos"))
))]
fn custom_png(image: &irui_core::render::ImageData) -> Result<Vec<u8>, HostError> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, image.width(), image.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| HostError::Runtime(error.to_string()))?;
        writer
            .write_image_data(image.rgba())
            .map_err(|error| HostError::Runtime(error.to_string()))?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_slider_maps_extreme_finite_and_open_ranges() {
        let extreme = NumericRange::from((-f64::MAX, f64::MAX, 1.0));
        assert_eq!(extreme.normalize(-f64::MAX), 0.0);
        assert_eq!(extreme.normalize(f64::MAX), 1.0);
        assert_eq!(extreme.interpolate(0.0), -f64::MAX);
        assert_eq!(extreme.interpolate(1.0), f64::MAX);
        assert_eq!(extreme.normalize(0.0), 0.5);
        assert_eq!(extreme.interpolate(0.5), 0.0);
        for (position, value) in [(0.25, -f64::MAX * 0.5), (0.75, f64::MAX * 0.5)] {
            assert_eq!(extreme.normalize(value), position);
            // Interior interpolation can round by an ULP; compare in slider units.
            let round_trip = extreme.normalize(extreme.interpolate(position));
            assert!((round_trip - position).abs() <= f64::EPSILON);
        }
        for (range, expected) in [
            ((10.0, 100.0, 5.0), [10.0, 55.0, 100.0]),
            (
                (f64::NEG_INFINITY, f64::INFINITY, 2.0),
                [-200.0, 0.0, 200.0],
            ),
            ((10.0, f64::INFINITY, 2.0), [10.0, 110.0, 210.0]),
            ((f64::NEG_INFINITY, -10.0, 2.0), [-210.0, -110.0, -10.0]),
        ] {
            let domain = NumericRange::from(range);
            for (position, value) in [0.0, 0.5, 1.0].into_iter().zip(expected) {
                assert_eq!(domain.interpolate(position), value);
                assert_eq!(domain.normalize(value), position);
            }
        }
    }

    #[derive(Default)]
    struct Rec(Vec<String>);
    impl NativeHost for Rec {
        fn upsert(&mut self, n: &NodeSnapshot) {
            self.0.push(format!("upsert:{}:{}", n.id, n.text));
        }
        fn remove(&mut self, id: NodeId) {
            self.0.push(format!("remove:{id}"));
        }
    }

    #[test]
    fn full_input_queue_preserves_canvas_release() {
        let mut events = ControlEvents::default();
        events.register(1, Kind::Custom, 1);
        events.register(2, Kind::Button, 2);
        let point = irui_core::core::Point::ZERO;
        events.pointer(1, point, true, true);
        for _ in 1..MAX_PENDING {
            events.click(2);
        }
        assert_eq!(events.input.len(), MAX_PENDING);
        events.pointer(1, point, false, false);
        assert_eq!(events.input.len(), MAX_PENDING);
        assert!(matches!(
            events.input.front(),
            Some(ControlInput::Pointer { pressed: true, .. })
        ));
        assert!(matches!(
            events.input.back(),
            Some(ControlInput::Pointer {
                id: 1,
                down: false,
                ..
            })
        ));
    }

    #[test]
    fn projector_events_and_menus() {
        let s = |id, p, k, t| test_snap(id, p, k, t, [0.0, 0.0, 10.0, 10.0]);
        let mut p = Projector::new(Rec::default(), (300.0, 100.0));
        let (mut r, mut l, b) = (
            s(1, None, Kind::Container, ""),
            s(2, Some(1), Kind::Label, "hello"),
            s(3, Some(1), Kind::Button, "ok"),
        );
        p.apply_snapshot(&[r.clone(), l.clone(), b.clone()]);
        assert_eq!(p.host().0.len(), 3);
        p.host().0.clear();
        p.apply_snapshot(&[r.clone(), l.clone(), b.clone()]);
        assert!(p.host().0.is_empty());
        r.rect.x = 4.0;
        p.apply_snapshot(&[r.clone(), l.clone(), b.clone()]);
        assert_eq!(p.host().0, ["upsert:1:", "upsert:2:hello", "upsert:3:ok"]);
        l.text = "changed".into();
        p.host().0.clear();
        p.apply_snapshot(&[r.clone(), l, b.clone()]);
        assert_eq!(p.host().0, ["upsert:2:changed"]);
        p.host().0.clear();
        r.rect.h += 100.0;
        p.apply_snapshot(&[r, b]);
        assert_eq!(p.state().len(), 2);
        assert_eq!(p.host().0, ["remove:2", "upsert:1:", "upsert:3:ok"]);

        let mut ev = ControlEvents::default();
        ev.register(1, Kind::Checkbox, 1);
        ev.click(1);
        ev.remove(1, 1);
        ev.click(1);
        assert_eq!(ev.next_click(), None);

        ev.register(2, Kind::TextInput, 2);
        ev.text_edited(2, "text".into());
        assert_eq!(ev.next_edit(), None);
        ev.bind_edit(2, 2);
        ev.text_edited(2, "text".into());
        ev.text_edited(2, "text".into());
        assert_eq!(ev.next_edit(), Some((2, "text".into())));
        ev.text_edited(2, "text".into());
        ev.bind_edit(2, 2);
        assert_eq!(ev.next_edit(), None);

        ev.register(3, Kind::Slider, 3);
        ev.slider_moved(3, 0.7);
        ev.slider_moved(3, 0.7);
        assert_eq!([ev.next_slider(), ev.next_slider()], [Some((3, 0.7)), None]);

        assert!(validate_menu("File", &[(7, "A"), (7, "B")]).is_err());
        assert!(validate_menu("File", &[(0, "X")]).is_err());
        assert!(validate_menu("File", &[(1, "a\0b")]).is_err());
        assert!(validate_menu("File", &[(1, "Open")]).is_ok());
    }
}
