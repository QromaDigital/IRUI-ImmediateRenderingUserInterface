//! Rich-text spans (`W42`) and Unicode-safe middle/end truncation (`W44`).
//!
//! Pure `no_std` data model and helpers with zero dependencies.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::core::Color;

/// Styling attributes for one [`TextSpan`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpanStyle {
    /// Override foreground colour (`None` inherits the surrounding label colour).
    pub color: Option<Color>,
    /// Override font size in logical pixels (`None` inherits).
    pub font_size: Option<f32>,
    /// Bold emphasis.
    pub bold: bool,
    /// Italic emphasis.
    pub italic: bool,
    /// Underline decoration.
    pub underline: bool,
    /// Strikethrough decoration.
    pub strikethrough: bool,
    /// Optional hyperlink target URL.
    pub link: Option<String>,
}

/// A contiguous run of text sharing a [`SpanStyle`].
#[derive(Clone, Debug, PartialEq)]
pub struct TextSpan {
    /// Text content of this run.
    pub text: String,
    /// Style overrides for this run.
    pub style: SpanStyle,
}

impl TextSpan {
    /// Create an unstyled plain span.
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: SpanStyle::default(),
        }
    }

    /// Create a span with explicit style overrides.
    pub fn styled(text: impl Into<String>, style: SpanStyle) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }

    /// Create an underlined hyperlink span targeting `url`.
    pub fn link(text: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: SpanStyle {
                underline: true,
                link: Some(url.into()),
                ..SpanStyle::default()
            },
        }
    }
}

/// An ordered sequence of [`TextSpan`]s forming a styled paragraph or inline label.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RichText {
    spans: Vec<TextSpan>,
}

impl RichText {
    /// Create an empty rich-text run.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a plain unstyled run.
    pub fn plain(mut self, text: impl Into<String>) -> Self {
        self.spans.push(TextSpan::plain(text));
        self
    }

    /// Append a styled run.
    pub fn styled(mut self, text: impl Into<String>, style: SpanStyle) -> Self {
        self.spans.push(TextSpan::styled(text, style));
        self
    }

    /// Append an underlined hyperlink run.
    pub fn link(mut self, text: impl Into<String>, url: impl Into<String>) -> Self {
        self.spans.push(TextSpan::link(text, url));
        self
    }

    /// Append a prebuilt [`TextSpan`].
    pub fn push(&mut self, span: TextSpan) {
        self.spans.push(span);
    }

    /// All spans in display order.
    pub fn spans(&self) -> &[TextSpan] {
        &self.spans
    }

    /// True when no non-empty text is present.
    pub fn is_empty(&self) -> bool {
        self.spans.iter().all(|s| s.text.is_empty())
    }

    /// Concatenated plain text of all spans (for accessibility labels and search).
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for span in &self.spans {
            out.push_str(&span.text);
        }
        out
    }

    /// Iterator over `(span_index, url)` for every hyperlink span.
    pub fn links(&self) -> impl Iterator<Item = (usize, &str)> {
        self.spans
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.style.link.as_deref().map(|url| (i, url)))
    }
}

/// Truncate `s` to at most `max_chars` Unicode scalar values, appending `…`
/// when shortened.
pub fn truncate_end(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Truncate `s` in the middle to at most `max_chars` Unicode scalar values,
/// preserving both the prefix and suffix (useful for file paths and IDs).
pub fn truncate_middle(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        return s.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let keep = max_chars - 1;
    let head = keep.div_ceil(2);
    let tail = keep - head;
    let mut out = String::with_capacity(s.len());
    for &ch in &chars[..head] {
        out.push(ch);
    }
    out.push('…');
    for &ch in &chars[chars.len() - tail..] {
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_text_builder_collects_plain_text_and_links() {
        let rt = RichText::new()
            .plain("See ")
            .styled(
                "docs",
                SpanStyle {
                    bold: true,
                    color: Some(Color::rgb(0x2e, 0x8b, 0xff)),
                    ..SpanStyle::default()
                },
            )
            .plain(" at ")
            .link("irui.dev", "https://irui.dev");
        assert!(!rt.is_empty());
        assert_eq!(rt.plain_text(), "See docs at irui.dev");
        assert_eq!(rt.spans().len(), 4);
        assert!(rt.spans()[1].style.bold);
        assert!(rt.spans()[3].style.underline);
        assert_eq!(
            rt.links().collect::<Vec<_>>(),
            vec![(3, "https://irui.dev")]
        );
    }

    #[test]
    fn unicode_safe_end_and_middle_truncation() {
        assert_eq!(truncate_end("hello", 5), "hello");
        assert_eq!(truncate_end("hello world", 6), "hello…");
        assert_eq!(truncate_end("hello", 1), "…");
        assert_eq!(truncate_end("hello", 0), "");

        assert_eq!(truncate_middle("file.rs", 10), "file.rs");
        assert_eq!(truncate_middle("very_long_filename.rs", 12), "very_l…me.rs");
        assert_eq!(truncate_middle("héllo_世界_end", 7), "hél…end");
        assert_eq!(truncate_middle("abcdef", 1), "…");
        assert_eq!(truncate_middle("abcdef", 0), "");
    }
}
