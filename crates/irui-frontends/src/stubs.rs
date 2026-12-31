//! Deterministic automation/test stubs (`D17`) and bounded diagnostic log
//! ring for MCP state introspection (`D21`). Zero extra dependencies.

use std::collections::VecDeque;

/// Scriptable in-memory clipboard stub implementing `irui_core::core::Clipboard`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardStub {
    text: String,
    writes: u64,
}

impl ClipboardStub {
    /// Create a stub pre-populated with `initial`.
    pub fn new(initial: impl Into<String>) -> Self {
        Self {
            text: initial.into(),
            writes: 0,
        }
    }

    /// Current buffered text.
    pub fn current(&self) -> &str {
        &self.text
    }

    /// Number of write calls observed.
    pub fn write_count(&self) -> u64 {
        self.writes
    }
}

impl irui_core::core::Clipboard for ClipboardStub {
    fn get_text(&mut self) -> Option<String> {
        (!self.text.is_empty()).then(|| self.text.clone())
    }
    fn set_text(&mut self, text: &str) -> bool {
        self.text.clear();
        self.text.push_str(text);
        self.writes += 1;
        true
    }
}

/// Scriptable queue of file-dialog responses for headless/MCP tests (`D17`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileDialogStub {
    open_queue: VecDeque<Option<String>>,
    save_queue: VecDeque<Option<String>>,
}

impl FileDialogStub {
    /// Create an empty dialog stub.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a response returned by the next open-file call.
    pub fn push_open(&mut self, path: Option<impl Into<String>>) {
        self.open_queue.push_back(path.map(Into::into));
    }

    /// Enqueue a response returned by the next save-file call.
    pub fn push_save(&mut self, path: Option<impl Into<String>>) {
        self.save_queue.push_back(path.map(Into::into));
    }

    /// Pop the next queued open-file result (returns `None` when empty or cancelled).
    pub fn next_open(&mut self) -> Option<String> {
        self.open_queue.pop_front().flatten()
    }

    /// Pop the next queued save-file result (returns `None` when empty or cancelled).
    pub fn next_save(&mut self) -> Option<String> {
        self.save_queue.pop_front().flatten()
    }
}

/// Bounded ring buffer of app diagnostic messages for MCP introspection (`D21`).
#[derive(Clone, Debug)]
pub struct DiagnosticLog {
    entries: VecDeque<String>,
    capacity: usize,
}

impl Default for DiagnosticLog {
    fn default() -> Self {
        Self::new(64)
    }
}

impl DiagnosticLog {
    /// Create a diagnostic ring keeping the newest `capacity` lines.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            entries: VecDeque::with_capacity(cap),
            capacity: cap,
        }
    }

    /// Record a diagnostic line.
    pub fn record(&mut self, line: impl Into<String>) {
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(line.into());
    }

    /// All retained lines in chronological order.
    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }

    /// Number of retained lines.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Clear all lines.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use irui_core::core::Clipboard;

    #[test]
    fn clipboard_file_dialog_and_diagnostic_log() {
        let mut cb = ClipboardStub::new("seed");
        assert_eq!(cb.get_text(), Some("seed".into()));
        cb.set_text("hello");
        assert_eq!(cb.current(), "hello");
        assert_eq!(cb.write_count(), 1);

        let mut dlg = FileDialogStub::new();
        dlg.push_open(Some("doc.txt"));
        dlg.push_save(None::<&str>);
        assert_eq!(dlg.next_open(), Some("doc.txt".into()));
        assert_eq!(dlg.next_save(), None);

        let mut log = DiagnosticLog::new(2);
        log.record("one");
        log.record("two");
        log.record("three");
        assert_eq!(log.lines().collect::<Vec<_>>(), vec!["two", "three"]);
    }
}
