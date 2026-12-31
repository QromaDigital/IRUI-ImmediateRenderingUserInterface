//! Deterministic test fakes for clipboard, HTTP requests, and file dialogs.
//!
//! Keep unit tests fast, offline, and repeatable without OS windows or live
//! network services.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;

use irui_core::Clipboard;

/// In-memory clipboard fake that records every write.
#[derive(Debug, Clone, Default)]
pub struct FakeClipboard {
    current: String,
    writes: Vec<String>,
}

impl FakeClipboard {
    /// Create an empty fake clipboard.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a fake clipboard pre-populated with `text`.
    pub fn with_text(text: impl Into<String>) -> Self {
        Self {
            current: text.into(),
            writes: Vec::new(),
        }
    }

    /// All values written via [`Clipboard::set_text`], oldest first.
    pub fn writes(&self) -> &[String] {
        &self.writes
    }
}

impl Clipboard for FakeClipboard {
    fn get_text(&mut self) -> Option<String> {
        Some(self.current.clone())
    }

    fn set_text(&mut self, text: &str) -> bool {
        self.current = text.to_owned();
        self.writes.push(text.to_owned());
        true
    }
}

/// A canned HTTP response returned by [`FakeHttpClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeHttpResponse {
    /// HTTP status code (e.g. `200`, `404`).
    pub status: u16,
    /// Raw response body bytes.
    pub body: Vec<u8>,
    /// Response headers as `(name, value)` pairs.
    pub headers: Vec<(String, String)>,
}

impl FakeHttpResponse {
    /// Construct a `200 OK` UTF-8 response.
    pub fn ok_text(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into().into_bytes(),
            headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())],
        }
    }

    /// Construct a `404 Not Found` response.
    pub fn not_found() -> Self {
        Self {
            status: 404,
            body: Vec::new(),
            headers: Vec::new(),
        }
    }
}

/// Recorded request made through [`FakeHttpClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    /// HTTP method (e.g. `"GET"`).
    pub method: String,
    /// Requested URL.
    pub url: String,
}

/// Offline HTTP fake mapping exact URLs to canned [`FakeHttpResponse`] values.
#[derive(Debug, Clone, Default)]
pub struct FakeHttpClient {
    routes: BTreeMap<String, FakeHttpResponse>,
    requests: Vec<RecordedRequest>,
}

impl FakeHttpClient {
    /// Create a fake HTTP client with no routes configured.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a canned response for an exact `url`.
    pub fn stub(&mut self, url: impl Into<String>, response: FakeHttpResponse) {
        self.routes.insert(url.into(), response);
    }

    /// Simulate a request, recording it and returning the stubbed response if any.
    pub fn request(&mut self, method: &str, url: &str) -> FakeHttpResponse {
        self.requests.push(RecordedRequest {
            method: method.to_owned(),
            url: url.to_owned(),
        });
        self.routes
            .get(url)
            .cloned()
            .unwrap_or_else(FakeHttpResponse::not_found)
    }

    /// All requests recorded since creation, oldest first.
    pub fn requests(&self) -> &[RecordedRequest] {
        &self.requests
    }
}

/// Queue-backed file dialog fake for headless open/save tests.
#[derive(Debug, Clone, Default)]
pub struct FakeFileDialog {
    open_queue: VecDeque<Option<PathBuf>>,
    save_queue: VecDeque<Option<PathBuf>>,
}

impl FakeFileDialog {
    /// Create an empty fake file dialog.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue the result for the next [`Self::pick_open`] call.
    pub fn push_open(&mut self, result: Option<PathBuf>) {
        self.open_queue.push_back(result);
    }

    /// Enqueue the result for the next [`Self::pick_save`] call.
    pub fn push_save(&mut self, result: Option<PathBuf>) {
        self.save_queue.push_back(result);
    }

    /// Pop the next scripted open-file result (or `None` when the queue is empty).
    pub fn pick_open(&mut self) -> Option<PathBuf> {
        self.open_queue.pop_front().flatten()
    }

    /// Pop the next scripted save-file result (or `None` when the queue is empty).
    pub fn pick_save(&mut self) -> Option<PathBuf> {
        self.save_queue.pop_front().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_clipboard_http_and_file_dialog_work() {
        let mut cb = FakeClipboard::with_text("initial");
        assert_eq!(cb.get_text().as_deref(), Some("initial"));
        assert!(cb.set_text("copied"));
        assert_eq!(cb.get_text().as_deref(), Some("copied"));
        assert_eq!(cb.writes(), ["copied"]);

        let mut http = FakeHttpClient::new();
        http.stub("https://example.test/ok", FakeHttpResponse::ok_text("hi"));
        let ok = http.request("GET", "https://example.test/ok");
        assert_eq!(ok.status, 200);
        assert_eq!(ok.body, b"hi");
        let missing = http.request("GET", "https://example.test/missing");
        assert_eq!(missing.status, 404);
        assert_eq!(http.requests().len(), 2);

        let mut dlg = FakeFileDialog::new();
        dlg.push_open(Some(PathBuf::from("a.txt")));
        dlg.push_open(None);
        assert_eq!(dlg.pick_open(), Some(PathBuf::from("a.txt")));
        assert_eq!(dlg.pick_open(), None);
        assert_eq!(dlg.pick_open(), None);
    }
}
