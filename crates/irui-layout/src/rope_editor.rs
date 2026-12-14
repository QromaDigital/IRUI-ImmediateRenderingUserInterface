//! Rope-backed multi-line editor buffer (feature `rope`, ropey):
//! same cursor/editing semantics as `TextEditor` (String-backed) but O(log n)
//! edits on large documents. Convert with `to_string` via `text()`.

use irui_core::core::KeyAction;
use irui_core::text_doc::{collect_range, DocumentRevision, Pos};
use ropey::Rope;
use std::borrow::Cow;

/// Multi-line editor buffer on a rope, for documents too large for [`irui_core::core::TextEditor`].
#[derive(Debug, Clone)]
pub struct RopeEditor {
    rope: Rope,
    revision: DocumentRevision,
    /// Cursor position as a byte offset.
    pub cursor: usize,
}

impl RopeEditor {
    /// An editor over `text` with the cursor at the end.
    pub fn new(text: String) -> Self {
        let cursor = text.len();
        Self {
            rope: Rope::from_str(&text),
            revision: DocumentRevision::fresh(),
            cursor,
        }
    }
    /// The whole buffer as a `String`. Allocates.
    pub fn text(&self) -> String {
        String::from(&self.rope)
    }
    /// Number of lines (at least 1).
    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }
    fn cursor_char(&self) -> usize {
        self.rope
            .byte_to_char(self.cursor.min(self.rope.len_bytes()))
    }
    fn replace_chars(&mut self, s: usize, e: usize, with: &str) {
        if s != e {
            self.rope.remove(s..e);
        }
        if !with.is_empty() {
            self.rope.insert(s, with);
        }
        if s != e || !with.is_empty() {
            self.revision = DocumentRevision::fresh();
        }
    }
    /// Inserts `s` at the cursor and moves the cursor past it.
    pub fn insert_str(&mut self, s: &str) {
        let i = self.cursor_char();
        self.cursor = self.rope.char_to_byte(i) + s.len();
        self.replace_chars(i, i, s);
    }
    /// Deletes the character before the cursor.
    pub fn backspace(&mut self) {
        let i = self.cursor_char();
        let prev = i.saturating_sub(1);
        self.replace_chars(prev, i, "");
        self.cursor = self.rope.char_to_byte(prev);
    }
    /// Deletes the character after the cursor.
    pub fn delete(&mut self) {
        let i = self.cursor_char();
        self.cursor = self.rope.char_to_byte(i);
        if i < self.rope.len_chars() {
            self.replace_chars(i, i + 1, "");
        }
    }
    #[cfg(feature = "grapheme")]
    pub(crate) fn remove_bytes(&mut self, range: core::ops::Range<usize>) {
        let (s, e) = (
            self.rope.byte_to_char(range.start),
            self.rope.byte_to_char(range.end),
        );
        self.replace_chars(s, e, "");
        self.cursor = range.start;
    }
    /// Extracts a small local byte window (previous, current, and next line)
    /// around `self.cursor`, avoiding O(N) full-rope string copies for
    /// grapheme-cluster navigation on large documents.
    #[cfg(feature = "grapheme")]
    pub(crate) fn local_window(&self) -> (usize, String) {
        let len = self.rope.len_bytes();
        let cur = self.cursor.min(len);
        let line = self.rope.byte_to_line(cur);
        let start_line = line.saturating_sub(1);
        let end_line = (line + 2).min(self.rope.len_lines());
        let start_byte = self.rope.line_to_byte(start_line);
        let end_byte = if end_line >= self.rope.len_lines() {
            len
        } else {
            self.rope.line_to_byte(end_line)
        };
        let s = self.rope.byte_slice(start_byte..end_byte).to_string();
        (start_byte, s)
    }
    /// Moves the cursor one character left.
    pub fn move_left(&mut self) {
        self.cursor = self.rope.char_to_byte(self.cursor_char().saturating_sub(1));
    }
    /// Moves the cursor one character right.
    pub fn move_right(&mut self) {
        self.cursor = self
            .rope
            .char_to_byte((self.cursor_char() + 1).min(self.rope.len_chars()));
    }
    /// Moves the cursor to the start of its line.
    pub fn move_home(&mut self) {
        let line = self.rope.char_to_line(self.cursor_char());
        self.cursor = self.rope.line_to_byte(line);
    }
    /// Moves the cursor to the end of its line.
    pub fn move_end(&mut self) {
        let len = self.rope.len_bytes();
        let start = self.cursor.min(len);
        self.cursor = self
            .rope
            .bytes_at(start)
            .position(|b| b == b'\n')
            .map_or(len, |off| start + off);
    }
    /// Applies a navigation or delete key, like [`irui_core::core::TextEditor::apply_key`].
    pub fn apply_key(&mut self, key: KeyAction) {
        match key {
            KeyAction::Left => self.move_left(),
            KeyAction::Right => self.move_right(),
            KeyAction::Home => self.move_home(),
            KeyAction::End => self.move_end(),
            KeyAction::Delete => self.delete(),
            _ => {}
        }
    }
}

impl irui_core::text_edit::TextBuffer for RopeEditor {
    fn text(&self) -> Cow<'_, str> {
        Cow::Owned(String::from(&self.rope))
    }
    fn replace(&mut self, range: core::ops::Range<usize>, with: &str) {
        let (s, e) = (
            self.rope.byte_to_char(range.start),
            self.rope.byte_to_char(range.end),
        );
        self.replace_chars(s, e, with);
    }
}

/// Line access for `Ui::text_view`: O(log n) per line and per edit, so
/// multi-million-line files stay responsive. Line breaks are whatever ropey
/// counts (`\n`, `\r\n`, and with its default features other Unicode breaks);
/// lines are returned without them.
impl irui_core::text_doc::Document for RopeEditor {
    fn revision(&self) -> DocumentRevision {
        self.revision
    }
    fn line_count(&self) -> usize {
        self.rope.len_lines()
    }
    fn line(&self, i: usize) -> Cow<'_, str> {
        if i >= self.rope.len_lines() {
            return Cow::Borrowed("");
        }
        line_text(self.rope.line(i))
    }
    fn text_range(&self, from: Pos, to: Pos) -> String {
        if from >= to || from.line >= self.line_count() {
            return String::new();
        }
        if from.line == to.line {
            let line = self.line(from.line);
            return line
                .get(from.col..to.col.min(line.len()))
                .unwrap_or_default()
                .to_owned();
        }
        if to.line < self.line_count()
            && from.col <= self.line(from.line).len()
            && to.col <= self.line(to.line).len()
        {
            let start = self.rope.line_to_byte(from.line) + from.col;
            let end = self.rope.line_to_byte(to.line) + to.col;
            if let Some(slice) = self.rope.get_byte_slice(start..end) {
                let text = String::from(slice);
                if !text.contains('\r')
                    && str_indices::lines_lf::count_breaks(&text) == to.line - from.line
                {
                    return text;
                }
            }
        }
        collect_range(from, to, self.rope.lines_at(from.line).map(line_text))
    }
    fn replace(&mut self, from: Pos, to: Pos, with: &str) -> bool {
        let at =
            |p: Pos| self.rope.line_to_char(p.line) + self.rope.line(p.line).byte_to_char(p.col);
        let (s, e) = (at(from), at(to));
        self.replace_chars(s, e, with);
        self.cursor = self.cursor.min(self.rope.len_bytes());
        true
    }
}

fn line_text(line: ropey::RopeSlice<'_>) -> Cow<'_, str> {
    match Cow::from(line) {
        Cow::Borrowed(text) => Cow::Borrowed(text.trim_end_matches(is_break)),
        Cow::Owned(mut text) => {
            text.truncate(text.trim_end_matches(is_break).len());
            Cow::Owned(text)
        }
    }
}

fn is_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

impl Default for RopeEditor {
    fn default() -> Self {
        Self::new(String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_preserve_byte_columns_and_normalize_line_endings() {
        use irui_core::text_doc::Document;
        for separator in [
            "\n", "\r\n", "\r", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            let middle = "界".repeat(1600);
            let editor = RopeEditor::new(format!("éab{separator}{middle}{separator}אב"));
            assert_eq!(
                editor.text_range(Pos::new(0, 2), Pos::new(2, 2)),
                format!("ab\n{middle}\nא")
            );
            assert_eq!(
                editor.text_range(Pos::new(0, 1), Pos::new(2, 99)),
                format!("\n{middle}\nאב")
            );
            assert_eq!(editor.text_range(Pos::new(2, 2), Pos::new(8, 0)), "ב");
            assert_eq!(editor.text_range(Pos::new(2, 0), Pos::new(2, 3)), "");
        }
    }

    #[test]
    fn mixed_line_break_ranges_match_line_by_line_extraction() {
        use irui_core::text_doc::Document;
        let editor = RopeEditor::new(format!(
            "a\n{}\n\r\nb\u{2028}c\rd\u{85}e\n",
            "界".repeat(1600)
        ));
        for first in 0..editor.line_count() {
            for last in first + 1..editor.line_count() {
                let from = Pos::new(first, editor.line(first).len());
                let to = Pos::new(last, editor.line(last).len());
                let expected =
                    collect_range(from, to, (first..=last).map(|line| editor.line(line)));
                assert_eq!(editor.text_range(from, to), expected, "{from:?}..{to:?}");
            }
        }
    }

    #[test]
    fn rope_editor_operations_and_multibyte_move_end() {
        let mut ed = RopeEditor::new("é界".into());
        ed.insert_str("!");
        ed.cursor = 3;
        ed.delete();
        assert_eq!((ed.text(), ed.cursor), ("é!".into(), 2));
        ed.backspace();
        assert_eq!((ed.text(), ed.cursor), ("!".into(), 0));

        for text in [
            String::new(),
            "aé界\r\nline\u{2028}after\nlast".into(),
            format!("{}\nend\n", "é界".repeat(480)),
        ] {
            let mut ed = RopeEditor::new(text.clone());
            assert_eq!(ed.text(), text);
            for c in 0..=text.len() + 2 {
                ed.cursor = c;
                ed.move_end();
                let cur = text.floor_char_boundary(c);
                assert_eq!(
                    ed.cursor,
                    text[cur..].find('\n').map_or(text.len(), |i| cur + i)
                );
            }
        }

        let mut ed = RopeEditor::new("hello\nworld".into());
        assert_eq!(ed.line_count(), 2);
        ed.move_home();
        assert_eq!(ed.cursor, 6);
        ed.insert_str("brave ");
        assert_eq!(ed.text(), "hello\nbrave world");
        ed.backspace();
        assert_eq!(ed.text(), "hello\nbraveworld");
        ed.move_end();
        assert_eq!(ed.cursor, ed.rope.len_bytes());
        ed.delete();
        assert_eq!(ed.line_count(), 2);
    }

    #[test]
    fn rope_document_lines_and_edits() {
        use irui_core::text_doc::{DocEdit, Document};
        let mut ed = RopeEditor::new("ab\r\ncé\nlast".into());
        assert_eq!(ed.line_count(), 3);
        assert_eq!(
            (ed.line(0), ed.line(1), ed.line(9)),
            ("ab".into(), "cé".into(), "".into())
        );
        assert!(ed.replace(Pos::new(0, 1), Pos::new(1, 3), "X\nY"));
        assert_eq!(ed.text(), "aX\nY\nlast");
        let mut e = DocEdit::default();
        e.select_all(&ed);
        e.paste(&mut ed, "new");
        assert_eq!(ed.text(), "new");
        e.undo(&mut ed);
        assert_eq!(ed.text(), "aX\nY\nlast");
    }
}
