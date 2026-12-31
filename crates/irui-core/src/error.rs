//! Typed error enum for IRUI core, layout, rendering, and host boundaries (`no_std + alloc`).

use alloc::string::String;
use core::fmt;

/// Typed error returned by IRUI APIs instead of opaque strings or `Box<dyn Error>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IruiError {
    /// Invalid input or configuration value.
    InvalidInput(String),
    /// Requested resource, widget, or asset was not found.
    NotFound(String),
    /// Rendering or surface creation failed.
    Render(String),
    /// Platform/windowing/OS integration failed.
    Platform(String),
    /// Input/output or persistence error.
    Io(String),
    /// Serialization, deserialization, or wire-protocol error.
    Protocol(String),
}

impl fmt::Display for IruiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(m) => write!(f, "invalid input: {m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Render(m) => write!(f, "render error: {m}"),
            Self::Platform(m) => write!(f, "platform error: {m}"),
            Self::Io(m) => write!(f, "io error: {m}"),
            Self::Protocol(m) => write!(f, "protocol error: {m}"),
        }
    }
}

impl core::error::Error for IruiError {}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn irui_error_formats_and_implements_error() {
        let e = IruiError::NotFound(String::from("widget #7"));
        assert_eq!(format!("{e}"), "not found: widget #7");
        let _: &dyn core::error::Error = &e;
    }
}
