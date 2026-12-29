//! Minimal form field state helper (`no_std + alloc`).
//!
//! Tracks current value, touched/dirty flags, and the most recent validation
//! error message for a single form control.

use alloc::string::String;

/// State of a single validated form field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldState<T> {
    /// Current field value.
    pub value: T,
    /// True after the user has edited or blurred the field.
    pub touched: bool,
    /// True after the value has been modified since creation or [`Self::reset`].
    pub dirty: bool,
    /// Most recent validation error, if any.
    pub error: Option<String>,
}

impl<T> FieldState<T> {
    /// Create a clean, untouched field with `initial`.
    pub fn new(initial: T) -> Self {
        Self {
            value: initial,
            touched: false,
            dirty: false,
            error: None,
        }
    }

    /// Update the value and mark the field dirty and touched.
    pub fn set(&mut self, value: T) {
        self.value = value;
        self.dirty = true;
        self.touched = true;
    }

    /// Mark the field as having been focused/blurred by the user.
    pub fn mark_touched(&mut self) {
        self.touched = true;
    }

    /// Run `validator` against the current value and store any error message.
    pub fn validate(&mut self, validator: impl FnOnce(&T) -> Result<(), String>) -> bool {
        match validator(&self.value) {
            Ok(()) => {
                self.error = None;
                true
            }
            Err(msg) => {
                self.error = Some(msg);
                false
            }
        }
    }

    /// True when no validation error is currently recorded.
    pub fn is_valid(&self) -> bool {
        self.error.is_none()
    }

    /// Reset value and clear dirty, touched, and error state.
    pub fn reset(&mut self, initial: T) {
        self.value = initial;
        self.touched = false;
        self.dirty = false;
        self.error = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn field_state_lifecycle() {
        let mut f = FieldState::new(String::new());
        assert!(!f.dirty && !f.touched && f.is_valid());
        assert!(!f.validate(|s| if s.is_empty() {
            Err("required".to_string())
        } else {
            Ok(())
        }));
        assert_eq!(f.error.as_deref(), Some("required"));

        f.set("ok".to_string());
        assert!(f.dirty && f.touched);
        assert!(f.validate(|s| if s.is_empty() {
            Err("required".to_string())
        } else {
            Ok(())
        }));
        assert!(f.is_valid());

        f.reset(String::new());
        assert!(!f.dirty && !f.touched && f.is_valid());
        assert!(f.value.is_empty());
    }
}
