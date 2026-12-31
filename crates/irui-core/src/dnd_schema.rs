//! Typed drag-and-drop payload state (`W41`) and schema-driven field
//! validation rules (List 4 #59 / `W9`). Pure `no_std`, zero dependencies.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::core::NodeId;

/// Visual drop effect advertised by a drop target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DropEffect {
    /// Reject the drop.
    #[default]
    None,
    /// Copy the payload without removing the source.
    Copy,
    /// Move the payload from source to target.
    Move,
    /// Create a link/reference to the payload.
    Link,
}

/// Insertion indicator position relative to a hovered drop target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPosition {
    /// Insert before the target item.
    Before,
    /// Drop onto/inside the target item.
    Inside,
    /// Insert after the target item.
    After,
}

/// Typed drag payload replacing bare `u64` IDs (`W41`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragPayload {
    /// MIME-like or domain type tag (e.g. `"text/plain"`, `"irui/tab"`).
    pub type_tag: String,
    /// UTF-8 payload data (identifier, JSON snippet, file path, etc.).
    pub data: String,
    /// Optional human-readable preview label.
    pub label: Option<String>,
}

impl DragPayload {
    /// Construct a new typed drag payload.
    pub fn new(type_tag: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            type_tag: type_tag.into(),
            data: data.into(),
            label: None,
        }
    }

    /// Attach a preview label shown while dragging.
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Check whether this payload matches any type tag in `accepted`.
    pub fn matches_any(&self, accepted: &[&str]) -> bool {
        accepted.iter().any(|&t| t == "*" || t == self.type_tag)
    }
}

/// Active drag-and-drop session supporting pointer or keyboard drags.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DragSession {
    /// Source widget initiating the drag, if any.
    pub source: Option<NodeId>,
    /// Payload currently being dragged.
    pub payload: Option<DragPayload>,
    /// Currently hovered drop target.
    pub target: Option<NodeId>,
    /// Insertion indicator relative to `target`.
    pub position: Option<DropPosition>,
    /// Advertised drop effect.
    pub effect: DropEffect,
}

impl DragSession {
    /// Start a drag from `source` carrying `payload`.
    pub fn begin(&mut self, source: NodeId, payload: DragPayload) {
        self.source = Some(source);
        self.payload = Some(payload);
        self.target = None;
        self.position = None;
        self.effect = DropEffect::None;
    }

    /// True while a drag is in progress.
    pub fn is_active(&self) -> bool {
        self.payload.is_some()
    }

    /// Update the hovered drop target and insertion indicator.
    pub fn set_hover(&mut self, target: NodeId, position: DropPosition, effect: DropEffect) {
        if self.is_active() {
            self.target = Some(target);
            self.position = Some(position);
            self.effect = effect;
        }
    }

    /// Complete the drag and return `(source, target, position, payload)` if a
    /// drop target accepted the payload. Clears the session regardless.
    pub fn complete(&mut self) -> Option<(NodeId, NodeId, DropPosition, DragPayload)> {
        let out = match (
            self.source,
            self.target,
            self.position,
            self.payload.take(),
            self.effect,
        ) {
            (Some(s), Some(t), Some(p), Some(payload), eff) if eff != DropEffect::None => {
                Some((s, t, p, payload))
            }
            _ => None,
        };
        self.cancel();
        out
    }

    /// Abort the active drag.
    pub fn cancel(&mut self) {
        self.source = None;
        self.payload = None;
        self.target = None;
        self.position = None;
        self.effect = DropEffect::None;
    }
}

/// Declarative validation rule for a text form field (List 4 #59 / `W9`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldRule {
    /// Value must not be empty or whitespace-only.
    Required,
    /// Minimum character count.
    MinLen(usize),
    /// Maximum character count.
    MaxLen(usize),
    /// Value must contain the given substring (e.g. `"@"` for basic email checks).
    Contains(String),
    /// All characters must be ASCII digits (`0..=9`).
    DigitsOnly,
    /// All characters must be ASCII alphanumeric or `_` / `-`.
    SlugChars,
}

/// Structured validation failure returned by [`validate_field`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    /// Name of the field that failed validation.
    pub field: String,
    /// Human-readable reason.
    pub message: String,
}

/// Validate `value` against `rules`, returning all failing rules in order.
pub fn validate_field(field: &str, value: &str, rules: &[FieldRule]) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let char_len = value.chars().count();
    for rule in rules {
        let msg = match rule {
            FieldRule::Required if value.trim().is_empty() => Some("is required".to_string()),
            FieldRule::MinLen(min) if char_len < *min => {
                Some(alloc::format!("must be at least {min} characters"))
            }
            FieldRule::MaxLen(max) if char_len > *max => {
                Some(alloc::format!("must be at most {max} characters"))
            }
            FieldRule::Contains(needle) if !value.contains(needle.as_str()) => {
                Some(alloc::format!("must contain {needle:?}"))
            }
            FieldRule::DigitsOnly if !value.bytes().all(|b| b.is_ascii_digit()) => {
                Some("must contain only digits".to_string())
            }
            FieldRule::SlugChars
                if !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
            {
                Some("must contain only letters, digits, '_' or '-'".to_string())
            }
            _ => None,
        };
        if let Some(message) = msg {
            errors.push(ValidationError {
                field: field.to_string(),
                message,
            });
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_session_supports_typed_payload_accept_and_reject() {
        let payload = DragPayload::new("irui/tab", "editor-1").with_label("Editor");
        assert!(payload.matches_any(&["text/plain", "irui/tab"]));
        assert!(payload.matches_any(&["*"]));
        assert!(!payload.matches_any(&["image/png"]));

        let mut session = DragSession::default();
        session.begin(1, payload.clone());
        assert!(session.is_active());
        session.set_hover(2, DropPosition::After, DropEffect::None);
        assert_eq!(session.complete(), None);
        assert!(!session.is_active());

        session.begin(1, payload.clone());
        session.set_hover(3, DropPosition::Before, DropEffect::Move);
        assert_eq!(
            session.complete(),
            Some((1, 3, DropPosition::Before, payload))
        );
        assert!(!session.is_active());
    }

    #[test]
    fn schema_validation_reports_all_failing_rules() {
        let errs = validate_field(
            "email",
            "ab",
            &[
                FieldRule::Required,
                FieldRule::MinLen(5),
                FieldRule::Contains("@".into()),
            ],
        );
        assert_eq!(errs.len(), 2);
        assert_eq!(errs[0].field, "email");
        assert!(errs[0].message.contains("at least 5"));
        assert!(errs[1].message.contains("@"));

        assert!(
            validate_field("pin", "1234", &[FieldRule::Required, FieldRule::DigitsOnly]).is_empty()
        );
        assert_eq!(
            validate_field("pin", "12a4", &[FieldRule::DigitsOnly]).len(),
            1
        );
        assert!(validate_field("slug", "my-app_1", &[FieldRule::SlugChars]).is_empty());
    }
}
