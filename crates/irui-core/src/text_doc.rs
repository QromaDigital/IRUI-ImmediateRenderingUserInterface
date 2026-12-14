//! Line-indexed documents and their editing engine, for the editor and
//! log-view widget (`Ui::text_view`).
//!
//! [`EditState`](crate::text_edit::EditState) works on one contiguous string,
//! which is right for form fields but copies the whole text per keystroke.
//! Here positions are `(line, byte column)` pairs, so every caret move and
//! single-line edit touches one line, whatever the document's size. A
//! [`Document`] can be the built-in [`Lines`] (also a capped log buffer) or a
//! rope (`irui-layout`'s `rope` feature).

use crate::text_edit::{
    next_word_boundary, prev_word_boundary, EditCore, Group, KeyMods, Segmenter,
};
use alloc::borrow::Cow;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

/// Identity of one version of a document's contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentRevision(usize);

impl DocumentRevision {
    /// A fresh revision for a new document or after changing its text.
    pub fn fresh() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// A place in a document: line index and byte offset within that line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    /// Line index, from 0.
    pub line: usize,
    /// Byte offset within the line.
    pub col: usize,
}

impl Pos {
    /// Position at `line`, byte `col`.
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// Text stored as lines.
pub trait Document {
    /// The current text revision. Change it after any content mutation.
    fn revision(&self) -> DocumentRevision;
    /// Number of lines; at least 1 (an empty document has one empty line).
    fn line_count(&self) -> usize;
    /// Line `i` without its line break; empty when out of range.
    fn line(&self, i: usize) -> Cow<'_, str>;
    /// Replace `from..to` (`from <= to`, both valid) with `with`, which may
    /// contain `\n`. Returns `false`, changing nothing, if the document is
    /// read-only.
    fn replace(&mut self, from: Pos, to: Pos, with: &str) -> bool;
    /// Lines dropped from the front since creation (capped logs). Views use
    /// it to keep the caret and scroll on the same text.
    fn dropped_lines(&self) -> u64 {
        0
    }
    /// The text between two positions, lines joined by `\n`.
    fn text_range(&self, from: Pos, to: Pos) -> String {
        collect_range(
            from,
            to,
            (from.line..self.line_count()).map(|index| self.line(index)),
        )
    }
}

/// Collect a range from an iterator starting at `from.line`, without line terminators.
#[doc(hidden)]
pub fn collect_range(from: Pos, to: Pos, lines: impl Iterator<Item = impl AsRef<str>>) -> String {
    let mut out = String::new();
    for (index, line) in (from.line..=to.line).zip(lines) {
        let text = line.as_ref();
        let start = if index == from.line {
            from.col.min(text.len())
        } else {
            0
        };
        let end = if index == to.line {
            to.col.min(text.len())
        } else {
            text.len()
        };
        if index > from.line {
            out.push('\n');
        }
        out.push_str(text.get(start..end).unwrap_or(""));
    }
    out
}

const CHUNK_TARGET: usize = 256;
const CHUNK_MAX: usize = 512;
const SUPER_MAX: usize = 64;
const SPARE_LINES: usize = 4 * CHUNK_TARGET;
const SPARE_CAPACITY: usize = 256;

#[derive(Debug, Clone)]
struct SuperBlock {
    total: usize,
    chunks: Vec<Vec<String>>,
}

impl SuperBlock {
    fn single(line: String) -> Self {
        let mut ch = Vec::with_capacity(CHUNK_TARGET);
        ch.push(line);
        Self {
            total: 1,
            chunks: alloc::vec![ch],
        }
    }
}

/// Lines in a chunked ring-tree: an editable document with O(log N) / O(1)
/// local edits at any scale, or with [`with_max_lines`](Self::with_max_lines)
/// an append-only log that drops its oldest lines.
#[derive(Debug, Clone)]
pub struct Lines {
    revision: DocumentRevision,
    spare: Vec<String>,
    supers: VecDeque<SuperBlock>,
    /// Monotonic starting line index (`+ prefix_base`) of each superblock for O(log S) lookup.
    prefix: VecDeque<usize>,
    prefix_base: usize,
    total: usize,
    max_lines: Option<usize>,
    dropped: u64,
    read_only: bool,
}

impl PartialEq for Lines {
    fn eq(&self, other: &Self) -> bool {
        self.total == other.total
            && self.max_lines == other.max_lines
            && self.dropped == other.dropped
            && self.read_only == other.read_only
            && self.iter_lines().eq(other.iter_lines())
    }
}

impl Default for Lines {
    fn default() -> Self {
        Self::new()
    }
}

impl Lines {
    /// An empty document (one empty line).
    pub fn new() -> Self {
        Self {
            revision: DocumentRevision::fresh(),
            supers: VecDeque::from([SuperBlock::single(String::new())]),
            spare: Vec::new(),
            prefix: VecDeque::from([0]),
            prefix_base: 0,
            total: 1,
            max_lines: None,
            dropped: 0,
            read_only: false,
        }
    }
    fn rebuild_prefix_from(&mut self, start_si: usize) {
        if start_si == 0 {
            self.prefix.clear();
            self.prefix_base = 0;
            let mut acc = 0usize;
            for sb in &self.supers {
                self.prefix.push_back(acc);
                acc += sb.total;
            }
            return;
        }
        self.prefix.truncate(start_si);
        let mut acc = self.prefix[start_si - 1] + self.supers[start_si - 1].total;
        for si in start_si..self.supers.len() {
            self.prefix.push_back(acc);
            acc += self.supers[si].total;
        }
    }
    fn iter_lines(&self) -> impl Iterator<Item = &str> {
        self.supers
            .iter()
            .flat_map(|sb| sb.chunks.iter())
            .flat_map(|ch| ch.iter())
            .map(String::as_str)
    }
    fn locate(&self, i: usize) -> Option<(usize, usize, usize)> {
        if i >= self.total {
            return None;
        }
        let target = self.prefix_base + i;
        let (front, back) = self.prefix.as_slices();
        let si = if !back.is_empty() && target >= back[0] {
            let p = back.partition_point(|&start| start <= target);
            front.len() + p.saturating_sub(1)
        } else {
            let p = front.partition_point(|&start| start <= target);
            p.saturating_sub(1)
        };
        let sb = &self.supers[si];
        let mut rem = target - self.prefix[si];
        for (ci, ch) in sb.chunks.iter().enumerate() {
            if rem < ch.len() {
                return Some((si, ci, rem));
            }
            rem -= ch.len();
        }
        None
    }
    #[inline]
    fn line_ref(&self, i: usize) -> &str {
        match self.locate(i) {
            Some((si, ci, li)) => self.supers[si].chunks[ci][li].as_str(),
            None => "",
        }
    }
    fn push_back_raw(&mut self, line: String) {
        let sb = self.supers.back_mut().expect("at least one superblock");
        let need_chunk = sb.chunks.last().is_none_or(|c| c.len() >= CHUNK_TARGET);
        if need_chunk {
            if sb.chunks.len() >= SUPER_MAX / 2 {
                self.prefix.push_back(self.prefix_base + self.total);
                self.supers.push_back(SuperBlock::single(line));
            } else {
                let mut ch = Vec::with_capacity(CHUNK_TARGET);
                ch.push(line);
                sb.chunks.push(ch);
                sb.total += 1;
            }
        } else {
            sb.chunks.last_mut().unwrap().push(line);
            sb.total += 1;
        }
        self.total += 1;
    }
    fn maybe_split(&mut self, si: usize, ci: usize) {
        if self.supers[si].chunks[ci].len() > CHUNK_MAX {
            let split_at = self.supers[si].chunks[ci].len() / 2;
            let right = self.supers[si].chunks[ci].split_off(split_at);
            self.supers[si].chunks.insert(ci + 1, right);
        }
        if self.supers[si].chunks.len() > SUPER_MAX {
            let split_at = self.supers[si].chunks.len() / 2;
            let right_chunks = self.supers[si].chunks.split_off(split_at);
            let right_total: usize = right_chunks.iter().map(Vec::len).sum();
            self.supers[si].total -= right_total;
            self.supers.insert(
                si + 1,
                SuperBlock {
                    total: right_total,
                    chunks: right_chunks,
                },
            );
            self.rebuild_prefix_from(si + 1);
        }
    }
    fn remove_lines(&mut self, start: usize, mut count: usize) {
        if count == 0 || start >= self.total {
            return;
        }
        while count > 0 {
            let Some((si, ci, li)) = self.locate(start) else {
                break;
            };
            let sb_total = self.supers[si].total;
            if li == 0 && ci == 0 && count >= sb_total && self.supers.len() > 1 {
                self.supers.remove(si);
                self.total -= sb_total;
                count -= sb_total;
                if si == 0 {
                    self.prefix.pop_front();
                    self.prefix_base += sb_total;
                } else {
                    self.rebuild_prefix_from(si);
                }
                continue;
            }
            let sb = &mut self.supers[si];
            let ch_len = sb.chunks[ci].len();
            let ch = &mut sb.chunks[ci];
            let take = count.min(ch_len - li);
            let removed = ch.drain(li..li + take);
            if self.max_lines.is_none() && self.spare.len() < SPARE_LINES {
                for mut line in removed.take(SPARE_LINES - self.spare.len()) {
                    if line.capacity() <= SPARE_CAPACITY {
                        line.clear();
                        self.spare.push(line);
                    }
                }
            } else {
                drop(removed);
            }
            sb.total -= take;
            self.total -= take;
            count -= take;
            if sb.chunks[ci].is_empty() && sb.chunks.len() > 1 {
                sb.chunks.remove(ci);
            }
            if sb.total == 0 && self.supers.len() > 1 {
                self.supers.remove(si);
                if si == 0 {
                    self.prefix.pop_front();
                    self.prefix_base += take;
                } else {
                    self.rebuild_prefix_from(si);
                }
            } else {
                self.rebuild_prefix_from(si + 1);
            }
        }
    }
    fn insert_lines(&mut self, at: usize, mut new_lines: Vec<String>) {
        if new_lines.is_empty() {
            return;
        }
        if at >= self.total {
            for s in new_lines {
                self.push_back_raw(s);
            }
            return;
        }
        let (si, ci, li) = self.locate(at).expect("valid insertion index");
        let n = new_lines.len();
        if n <= CHUNK_TARGET {
            let sb = &mut self.supers[si];
            sb.chunks[ci].splice(li..li, new_lines);
            sb.total += n;
            self.total += n;
            self.rebuild_prefix_from(si + 1);
            self.maybe_split(si, ci);
        } else {
            // Split the target chunk at `li`, insert chunked batches in between.
            let tail_lines = self.supers[si].chunks[ci].split_off(li);
            let tail_len = tail_lines.len();
            self.supers[si].total -= tail_len;
            let mut insert_pos = ci + 1;
            let mut cur_si = si;
            let mut rest = new_lines.drain(..);
            loop {
                let mut batch = Vec::with_capacity(CHUNK_TARGET);
                for _ in 0..CHUNK_TARGET {
                    if let Some(s) = rest.next() {
                        batch.push(s);
                    } else {
                        break;
                    }
                }
                if batch.is_empty() {
                    break;
                }
                let blen = batch.len();
                let sb = &mut self.supers[cur_si];
                sb.chunks.insert(insert_pos, batch);
                sb.total += blen;
                self.total += blen;
                insert_pos += 1;
                if sb.chunks.len() > SUPER_MAX {
                    let split_at = sb.chunks.len() / 2;
                    let right_chunks = sb.chunks.split_off(split_at);
                    let right_total: usize = right_chunks.iter().map(Vec::len).sum();
                    sb.total -= right_total;
                    self.supers.insert(
                        cur_si + 1,
                        SuperBlock {
                            total: right_total,
                            chunks: right_chunks,
                        },
                    );
                    if insert_pos > split_at {
                        insert_pos -= split_at;
                        cur_si += 1;
                    }
                }
            }
            if !tail_lines.is_empty() {
                let sb = &mut self.supers[cur_si];
                sb.chunks.insert(insert_pos, tail_lines);
                sb.total += tail_len;
                self.rebuild_prefix_from(si + 1);
                self.maybe_split(cur_si, insert_pos);
            } else {
                self.rebuild_prefix_from(si + 1);
            }
            if self.supers[si].chunks[ci].is_empty() && self.supers[si].chunks.len() > 1 {
                self.supers[si].chunks.remove(ci);
            }
        }
    }
    /// A document holding `text`, split at `\n`.
    pub fn from_text(text: &str) -> Self {
        let mut supers = VecDeque::new();
        let mut chunks = Vec::new();
        let mut chunk = Vec::with_capacity(CHUNK_TARGET);
        let mut sb_total = 0usize;
        let mut total = 0usize;
        for part in text.split('\n') {
            chunk.push(String::from(part));
            sb_total += 1;
            total += 1;
            if chunk.len() == CHUNK_TARGET {
                chunks.push(chunk);
                chunk = Vec::with_capacity(CHUNK_TARGET);
                if chunks.len() == SUPER_MAX / 2 {
                    supers.push_back(SuperBlock {
                        total: sb_total,
                        chunks,
                    });
                    chunks = Vec::new();
                    sb_total = 0;
                }
            }
        }
        if !chunk.is_empty() {
            chunks.push(chunk);
        }
        if !chunks.is_empty() {
            supers.push_back(SuperBlock {
                total: sb_total,
                chunks,
            });
        }
        if supers.is_empty() {
            return Self::new();
        }
        let mut prefix = VecDeque::with_capacity(supers.len());
        let mut acc = 0usize;
        for sb in &supers {
            prefix.push_back(acc);
            acc += sb.total;
        }
        Self {
            revision: DocumentRevision::fresh(),
            supers,
            spare: Vec::new(),
            prefix,
            prefix_base: 0,
            total,
            max_lines: None,
            dropped: 0,
            read_only: false,
        }
    }
    /// Keep at most `n` lines, dropping the oldest on append.
    pub fn with_max_lines(mut self, n: usize) -> Self {
        self.max_lines = Some(n.max(1));
        if self.total > n.max(1) {
            self.trim();
            self.revision = DocumentRevision::fresh();
        }
        self
    }
    /// Refuse edits through [`Document::replace`] (appends still work).
    pub fn read_only(mut self, yes: bool) -> Self {
        self.read_only = yes;
        self
    }
    /// Whether `Document::replace` refuses edits.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }
    /// Append text at the end, like writing to a stream: `\n` starts a new
    /// line. `append("a\nb")` extends the last line with `a`, then starts `b`.
    pub fn append(&mut self, text: &str) {
        let mut parts = text.split('\n');
        if let Some(first) = parts.next() {
            if let Some(last) = self
                .supers
                .back_mut()
                .and_then(|sb| sb.chunks.last_mut())
                .and_then(|ch| ch.last_mut())
            {
                last.push_str(first);
            }
        }
        for p in parts {
            self.push_back_raw(String::from(p));
        }
        self.trim();
        if !text.is_empty() {
            self.revision = DocumentRevision::fresh();
        }
    }
    /// Append one complete line (adds the line break for you).
    pub fn push_line(&mut self, line: &str) {
        let last = self
            .supers
            .back_mut()
            .and_then(|sb| sb.chunks.last_mut())
            .and_then(|ch| ch.last_mut())
            .expect("at least one line");
        last.push_str(line);
        self.push_back_raw(String::new());
        self.trim();
        self.revision = DocumentRevision::fresh();
    }
    fn trim(&mut self) {
        if let Some(max) = self.max_lines {
            if self.total > max {
                let excess = self.total - max;
                self.remove_lines(0, excess);
                self.dropped += excess as u64;
            }
        }
    }
    /// The whole text, lines joined by `\n`.
    pub fn text(&self) -> String {
        let cap: usize = self
            .iter_lines()
            .map(str::len)
            .sum::<usize>()
            .saturating_add(self.total.saturating_sub(1));
        let mut out = String::with_capacity(cap);
        for (i, l) in self.iter_lines().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(l);
        }
        out
    }
}

impl Document for Lines {
    fn revision(&self) -> DocumentRevision {
        self.revision
    }
    fn line_count(&self) -> usize {
        self.total
    }
    fn line(&self, i: usize) -> Cow<'_, str> {
        Cow::Borrowed(self.line_ref(i))
    }
    fn dropped_lines(&self) -> u64 {
        self.dropped
    }
    fn text_range(&self, from: Pos, to: Pos) -> String {
        let Some((block, chunk, offset)) = self.locate(from.line) else {
            return String::new();
        };
        let lines = self
            .supers
            .range(block..)
            .flat_map(|block| &block.chunks)
            .skip(chunk)
            .flatten()
            .skip(offset);
        collect_range(from, to, lines)
    }
    fn replace(&mut self, from: Pos, to: Pos, with: &str) -> bool {
        if self.read_only {
            return false;
        }
        if from.line == to.line {
            let Some((si, ci, li)) = self.locate(from.line) else {
                return false;
            };
            if let Some(nl) = with.find('\n') {
                let second = &with[nl + 1..];
                if !second.contains('\n') {
                    let line = &mut self.supers[si].chunks[ci][li];
                    let mut next = String::with_capacity(second.len() + (line.len() - to.col));
                    next.push_str(second);
                    next.push_str(&line[to.col..]);
                    line.truncate(from.col);
                    line.push_str(&with[..nl]);
                    let sb = &mut self.supers[si];
                    sb.chunks[ci].insert(li + 1, next);
                    sb.total += 1;
                    self.total += 1;
                    self.rebuild_prefix_from(si + 1);
                    self.maybe_split(si, ci);
                    self.revision = DocumentRevision::fresh();
                    return true;
                }
            } else {
                // Single-line edit without newlines: in-place replace_range.
                self.supers[si].chunks[ci][li].replace_range(from.col..to.col, with);
                self.revision = DocumentRevision::fresh();
                return true;
            }
        }
        let tail = String::from(&self.line_ref(to.line)[to.col..]);
        let mut parts = with.split('\n');
        let first = parts.next().unwrap_or("");
        if let Some((si, ci, li)) = self.locate(from.line) {
            let head = &mut self.supers[si].chunks[ci][li];
            head.truncate(from.col);
            head.push_str(first);
        }
        if from.line != to.line {
            self.remove_lines(from.line + 1, to.line - from.line);
        }
        if first.len() == with.len() {
            if let Some((si, ci, li)) = self.locate(from.line) {
                self.supers[si].chunks[ci][li].push_str(&tail);
            }
        } else {
            let mut new_lines = Vec::with_capacity(self.spare.len().min(with.len()));
            let mut spare = self.spare.drain(..);
            for part in parts {
                let mut line = spare.next().unwrap_or_default();
                line.push_str(part);
                new_lines.push(line);
            }
            drop(spare);
            new_lines.last_mut().unwrap().push_str(&tail);
            self.insert_lines(from.line + 1, new_lines);
        }
        self.revision = DocumentRevision::fresh();
        true
    }
}

/// Position just after `s` when inserted at `at`.
pub fn end_of_insert(at: Pos, s: &str) -> Pos {
    match s.rfind('\n') {
        None => Pos::new(at.line, at.col + s.len()),
        Some(index) => {
            let breaks = s.as_bytes()[..index]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count()
                + 1;
            Pos::new(at.line + breaks, s.len() - index - 1)
        }
    }
}

/// Caret movements in a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocMotion {
    /// One character (grapheme with the `grapheme` feature) left, or word with `word`.
    Left,
    /// One character right, or word with `word`.
    Right,
    /// First non-space of the line, then column 0.
    Home,
    /// End of the line.
    End,
    /// Previous line, same column.
    Up,
    /// Next line, same column.
    Down,
    /// Up or down by this many lines (Page Up/Down).
    PageUp(usize),
    /// Down by this many lines (Page Down).
    PageDown(usize),
    /// Start of the document.
    Start,
    /// End of the document.
    EndOfDoc,
}

/// Caret, selection and undo history over a [`Document`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DocEdit {
    core: EditCore<Pos, DocumentRevision>,
}

impl DocEdit {
    /// Caret position.
    pub fn cursor(&self) -> Pos {
        self.core.cursor
    }
    /// Selection anchor, if text is selected.
    pub fn anchor(&self) -> Option<Pos> {
        self.core.anchor
    }
    /// Ordered selection (empty at the caret when nothing is selected).
    pub fn selection(&self) -> (Pos, Pos) {
        self.core.selection()
    }
    /// Whether any text is selected.
    pub fn has_selection(&self) -> bool {
        self.core.has_selection()
    }
    /// Whether there is an edit to undo.
    pub fn can_undo(&self) -> bool {
        self.core.can_undo()
    }
    /// Drop the undo and redo history.
    pub fn clear_history(&mut self) {
        self.core.clear_history();
    }

    /// `p` moved onto the document: valid line, char boundary.
    pub fn clamp_pos(doc: &dyn Document, p: Pos) -> Pos {
        let line = p.line.min(doc.line_count().saturating_sub(1));
        Pos::new(line, doc.line(line).floor_char_boundary(p.col))
    }

    /// Move the caret and anchor onto valid positions of `doc`.
    pub fn clamp(&mut self, doc: &dyn Document) {
        self.core.clamp_with(|p| Self::clamp_pos(doc, p));
    }

    /// Shift positions after the document dropped `n` lines from its front.
    pub fn lines_dropped(&mut self, n: usize) {
        self.core.clamp_with(|p| {
            p.line
                .checked_sub(n)
                .map_or(Pos::default(), |l| Pos::new(l, p.col))
        });
        self.clear_history();
    }

    /// Put the caret at `p`; with `extend`, keep or start a selection.
    pub fn set_cursor(&mut self, doc: &dyn Document, p: Pos, extend: bool) {
        self.core.set_cursor_raw(Self::clamp_pos(doc, p), extend);
    }

    /// Select the whole document.
    pub fn select_all(&mut self, doc: &dyn Document) {
        let last = doc.line_count().saturating_sub(1);
        self.set_cursor(doc, Pos::default(), false);
        self.set_cursor(doc, Pos::new(last, doc.line(last).len()), true);
    }

    /// The selected text, lines joined by `\n`.
    pub fn selected_text(&self, doc: &dyn Document) -> Option<String> {
        let (a, b) = self.selection();
        (a != b).then(|| doc.text_range(a, b))
    }

    fn step(doc: &dyn Document, p: Pos, motion: DocMotion, word: bool, seg: &dyn Segmenter) -> Pos {
        let last = doc.line_count().saturating_sub(1);
        let line = doc.line(p.line);
        match motion {
            DocMotion::Left if p.col == 0 => {
                if p.line == 0 {
                    p
                } else {
                    Pos::new(p.line - 1, doc.line(p.line - 1).len())
                }
            }
            DocMotion::Right if p.col >= line.len() => {
                if p.line >= last {
                    p
                } else {
                    Pos::new(p.line + 1, 0)
                }
            }
            DocMotion::Left if word => Pos::new(p.line, prev_word_boundary(&line, p.col)),
            DocMotion::Right if word => Pos::new(p.line, next_word_boundary(&line, p.col)),
            DocMotion::Left => Pos::new(p.line, seg.prev(&line, p.col)),
            DocMotion::Right => Pos::new(p.line, seg.next(&line, p.col)),
            DocMotion::Home => {
                // Smart home: first non-space, then column 0.
                let indent = line.len() - line.trim_start().len();
                Pos::new(p.line, if p.col == indent { 0 } else { indent })
            }
            DocMotion::End => Pos::new(p.line, line.len()),
            DocMotion::Start => Pos::default(),
            DocMotion::EndOfDoc => Pos::new(last, doc.line(last).len()),
            DocMotion::Up | DocMotion::Down | DocMotion::PageUp(_) | DocMotion::PageDown(_) => {
                unreachable!("vertical motions keep a goal column")
            }
        }
    }

    /// Move the caret; `mods.shift` extends the selection, `mods.word`
    /// jumps words (Left/Right) or to the document ends (Home/End).
    pub fn move_caret(
        &mut self,
        doc: &dyn Document,
        motion: DocMotion,
        mods: KeyMods,
        seg: &dyn Segmenter,
    ) {
        self.clamp(doc);
        let goal = self.core.goal_col.take();
        if !mods.shift
            && matches!(motion, DocMotion::Left | DocMotion::Right)
            && self.core.collapse_selection(motion == DocMotion::Left)
        {
            return;
        }
        let p = self.core.cursor;
        let vertical = match motion {
            DocMotion::Up => Some(-1isize),
            DocMotion::Down => Some(1),
            DocMotion::PageUp(n) => Some(-(n.max(1) as isize)),
            DocMotion::PageDown(n) => Some(n.max(1) as isize),
            _ => None,
        };
        let (to, keep) = match (vertical, motion) {
            (Some(d), _) => {
                let line = doc.line(p.line);
                let col =
                    goal.unwrap_or_else(|| line[..line.floor_char_boundary(p.col)].chars().count());
                let last = doc.line_count().saturating_sub(1) as isize;
                let target = p.line as isize + d;
                let to = if target < 0 {
                    Pos::default()
                } else if target > last {
                    Pos::new(last as usize, doc.line(last as usize).len())
                } else {
                    let t = doc.line(target as usize);
                    Pos::new(
                        target as usize,
                        t.char_indices().nth(col).map_or(t.len(), |(i, _)| i),
                    )
                };
                (to, Some(col))
            }
            (None, DocMotion::Home) if mods.word => (Pos::default(), None),
            (None, DocMotion::End) if mods.word => {
                (Self::step(doc, p, DocMotion::EndOfDoc, false, seg), None)
            }
            (None, m) => (Self::step(doc, p, m, mods.word, seg), None),
        };
        self.set_cursor(doc, to, mods.shift);
        self.core.goal_col = keep;
    }

    fn apply(
        &mut self,
        doc: &mut dyn Document,
        from: Pos,
        to: Pos,
        with: &str,
        group: Group,
    ) -> bool {
        self.core.discard_stale(|&rev| rev == doc.revision());
        let removed = if from == to {
            String::new()
        } else {
            doc.text_range(from, to)
        };
        if !doc.replace(from, to, with) {
            return false;
        }
        self.core.record_edit(
            from,
            to,
            removed,
            with,
            doc.revision(),
            group,
            !with.contains('\n'),
            end_of_insert,
        );
        true
    }

    fn insert_as(&mut self, doc: &mut dyn Document, s: &str, group: Group) -> bool {
        self.clamp(doc);
        let (a, b) = self.selection();
        if s.is_empty() && a == b {
            return false;
        }
        self.apply(doc, a, b, s, group)
    }

    /// Type `s` at the caret (replacing the selection); merges per word.
    pub fn insert(&mut self, doc: &mut dyn Document, s: &str) -> bool {
        self.insert_as(doc, s, Group::Typing)
    }
    /// Insert `s` as one undo step.
    pub fn paste(&mut self, doc: &mut dyn Document, s: &str) -> bool {
        self.insert_as(doc, s, Group::None)
    }

    fn delete_dir(
        &mut self,
        doc: &mut dyn Document,
        back: bool,
        word: bool,
        seg: &dyn Segmenter,
    ) -> bool {
        self.clamp(doc);
        let (mut a, mut b) = self.selection();
        let group = if a != b {
            Group::None
        } else {
            let m = if back {
                DocMotion::Left
            } else {
                DocMotion::Right
            };
            let p = Self::step(doc, self.core.cursor, m, word, seg);
            (a, b) = (p.min(self.core.cursor), p.max(self.core.cursor));
            if back {
                Group::Backspace
            } else {
                Group::Delete
            }
        };
        a != b && self.apply(doc, a, b, "", group)
    }

    /// Delete the selection, or what is before the caret (joins lines at column 0).
    pub fn backspace(&mut self, doc: &mut dyn Document, word: bool, seg: &dyn Segmenter) -> bool {
        self.delete_dir(doc, true, word, seg)
    }
    /// Delete the selection, or what is after the caret (joins lines at line end).
    pub fn delete(&mut self, doc: &mut dyn Document, word: bool, seg: &dyn Segmenter) -> bool {
        self.delete_dir(doc, false, word, seg)
    }

    /// Remove and return the selected text.
    pub fn cut(&mut self, doc: &mut dyn Document) -> Option<String> {
        self.clamp(doc);
        let s = self.selected_text(doc)?;
        let (a, b) = self.selection();
        self.apply(doc, a, b, "", Group::None).then_some(s)
    }

    fn undo_step(&mut self, doc: &mut dyn Document, undo: bool) -> bool {
        self.core.discard_stale(|&rev| rev == doc.revision());
        self.core.step_history(undo, |from, cur, new| {
            let end = end_of_insert(from, cur);
            let fits = end.line < doc.line_count()
                && doc.line(end.line).len() >= end.col
                && doc.text_range(from, end) == cur;
            (fits && doc.replace(from, end, new)).then(|| doc.revision())
        })
    }

    /// Undo the last edit; `false` if none or the document changed underneath.
    pub fn undo(&mut self, doc: &mut dyn Document) -> bool {
        self.undo_step(doc, true)
    }
    /// Redo the last undone edit.
    pub fn redo(&mut self, doc: &mut dyn Document) -> bool {
        self.undo_step(doc, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_edit::CharSegmenter;
    use alloc::string::ToString;

    const SEG: CharSegmenter = CharSegmenter;
    const NO: KeyMods = KeyMods {
        shift: false,
        word: false,
    };
    const SHIFT: KeyMods = KeyMods {
        shift: true,
        word: false,
    };

    #[test]
    fn lines_replace_and_ranges() {
        let mut d = Lines::from_text("one\ntwo\nthree");
        assert_eq!(d.line_count(), 3);
        assert!(d.replace(Pos::new(0, 1), Pos::new(2, 2), "X\nY"));
        assert_eq!(d.text(), "oX\nYree");
        assert!(d.replace(Pos::new(1, 0), Pos::new(1, 0), "a\nb\nc\n"));
        assert_eq!(d.text(), "oX\na\nb\nc\nYree");
        assert_eq!(d.text_range(Pos::new(0, 1), Pos::new(2, 1)), "X\na\nb");
        assert!(d.replace(Pos::new(0, 0), Pos::new(4, 4), ""));
        assert_eq!((d.text(), d.line_count()), ("".to_string(), 1));
        assert_eq!(d.line(99), "");
        let mut ro = Lines::from_text("x").read_only(true);
        assert!(!ro.replace(Pos::default(), Pos::new(0, 1), "y"));
        ro.append("y\nz");
        assert_eq!(ro.text(), "xy\nz");
        assert_eq!(end_of_insert(Pos::new(3, 4), "ab"), Pos::new(3, 6));
        assert_eq!(end_of_insert(Pos::new(3, 4), "ab\ncde\nf"), Pos::new(5, 1));
    }

    #[test]
    fn capped_log_drops_oldest() {
        let mut log = Lines::new().with_max_lines(3);
        for i in 0..5 {
            log.push_line(&i.to_string());
        }
        // Lines: "3", "4", "" (the open line after the last break).
        assert_eq!((log.text(), log.dropped_lines()), ("3\n4\n".to_string(), 3));
        let mut ed = DocEdit::default();
        ed.set_cursor(&log, Pos::new(2, 0), false);
        ed.lines_dropped(1);
        assert_eq!(ed.cursor(), Pos::new(1, 0));
        ed.lines_dropped(5);
        assert_eq!(ed.cursor(), Pos::default());
    }

    #[test]
    fn undo_after_cut_does_not_edit_a_replacement_document() {
        let mut edit = DocEdit::default();
        let mut doc = Lines::from_text("original");
        edit.select_all(&doc);
        assert_eq!(edit.cut(&mut doc).as_deref(), Some("original"));
        doc = Lines::from_text("replacement");
        assert!(!edit.undo(&mut doc));
        assert_eq!(doc.text(), "replacement");
    }

    #[test]
    fn editing_across_lines_with_undo() {
        let mut d = Lines::from_text("fn main() {\n    body\n}");
        let mut e = DocEdit::default();
        e.set_cursor(&d, Pos::new(1, 8), false);
        e.insert(&mut d, "\n");
        e.insert(&mut d, "    x");
        assert_eq!(d.text(), "fn main() {\n    body\n    x\n}");
        // Backspace at column 0 joins lines.
        e.set_cursor(&d, Pos::new(2, 0), false);
        e.backspace(&mut d, false, &SEG);
        assert_eq!(
            (d.text_range(Pos::new(1, 0), Pos::new(1, 99)), e.cursor()),
            ("    body    x".into(), Pos::new(1, 8))
        );
        e.undo(&mut d);
        e.undo(&mut d);
        e.undo(&mut d);
        assert_eq!(d.text(), "fn main() {\n    body\n}");
        assert!(e.redo(&mut d));
        assert_eq!(d.line_count(), 4);
        // Multi-line selection, copy and cut.
        e.set_cursor(&d, Pos::new(0, 3), false);
        e.move_caret(&d, DocMotion::Down, SHIFT, &SEG);
        e.move_caret(&d, DocMotion::Down, SHIFT, &SEG);
        assert_eq!(
            e.selected_text(&d).as_deref(),
            Some("main() {\n    body\n   ")
        );
        let cut = e.cut(&mut d).unwrap();
        assert!(cut.starts_with("main"));
        assert_eq!(d.text(), "fn  x\n}");
        e.undo(&mut d);
        assert_eq!(d.line_count(), 4);
        // A foreign edit invalidates history without panicking.
        let mut other = Lines::from_text("z");
        assert!(!e.undo(&mut other) && !e.can_undo());
    }

    #[test]
    fn motions_wrap_lines_and_keep_goal_column() {
        let d = Lines::from_text("abcdef\n  xy\n\nlonger line");
        let mut e = DocEdit::default();
        e.set_cursor(&d, Pos::new(0, 5), false);
        e.move_caret(&d, DocMotion::Down, NO, &SEG);
        assert_eq!(e.cursor(), Pos::new(1, 4));
        e.move_caret(&d, DocMotion::Down, NO, &SEG);
        e.move_caret(&d, DocMotion::Down, NO, &SEG);
        assert_eq!(e.cursor(), Pos::new(3, 5));
        e.move_caret(&d, DocMotion::PageUp(10), NO, &SEG);
        assert_eq!(e.cursor(), Pos::default());
        e.move_caret(&d, DocMotion::PageDown(2), NO, &SEG);
        assert_eq!(e.cursor(), Pos::new(2, 0));
        e.move_caret(&d, DocMotion::Left, NO, &SEG);
        assert_eq!(e.cursor(), Pos::new(1, 4));
        e.move_caret(&d, DocMotion::Right, NO, &SEG);
        assert_eq!(e.cursor(), Pos::new(2, 0));
        e.set_cursor(&d, Pos::new(1, 4), false);
        e.move_caret(&d, DocMotion::Home, NO, &SEG);
        assert_eq!(e.cursor(), Pos::new(1, 2)); // smart home: indent first
        e.move_caret(&d, DocMotion::Home, NO, &SEG);
        assert_eq!(e.cursor(), Pos::new(1, 0));
        e.move_caret(
            &d,
            DocMotion::End,
            KeyMods {
                shift: false,
                word: true,
            },
            &SEG,
        );
        assert_eq!(e.cursor(), Pos::new(3, 11));
        e.select_all(&d);
        assert_eq!(e.selected_text(&d).unwrap(), d.text());
        e.set_cursor(&d, Pos::new(9, 99), false);
        assert_eq!(e.cursor(), Pos::new(3, 11));
    }

    #[test]
    fn newline_updates_later_blocks_and_undo_restores_the_range() {
        let boundary = CHUNK_TARGET * (SUPER_MAX / 2);
        let original = alloc::format!("{}end\nlast", "row\n".repeat(boundary));
        let mut doc = Lines::from_text(&original);
        let mut edit = DocEdit::default();
        edit.set_cursor(&doc, Pos::new(1, 1), false);
        assert!(edit.paste(&mut doc, "\n"));
        assert_eq!(doc.line(boundary), "row");
        assert_eq!(doc.line(boundary + 1), "end");
        assert_eq!(
            doc.text_range(Pos::new(boundary, 1), Pos::new(boundary + 2, 2)),
            "ow\nend\nla"
        );
        assert!(edit.undo(&mut doc));
        assert_eq!(doc.text(), original);
        assert_eq!(doc.line(boundary), "end");
    }

    #[test]
    fn multiline_undo_reuses_only_bounded_empty_buffers() {
        let original = ["head", "", "abc", &"x".repeat(SPARE_CAPACITY + 1), "tail"].join("\n");
        let mut document = Lines::from_text(&original);
        let mut edit = DocEdit::default();
        edit.select_all(&document);
        assert!(edit.paste(&mut document, "new"));
        assert!(document
            .spare
            .iter()
            .all(|line| line.is_empty() && line.capacity() <= SPARE_CAPACITY));
        assert!(edit.undo(&mut document));
        assert_eq!(document.text(), original);
        assert!(edit.redo(&mut document));
        assert_eq!(document.text(), "new");
        assert!(document.replace(
            Pos::default(),
            Pos::default(),
            &"a\n".repeat(SPARE_LINES + 5)
        ));
        assert!(document.replace(Pos::default(), Pos::new(SPARE_LINES + 5, 0), ""));
        assert_eq!(document.text(), "new");
        assert_eq!(document.spare.len(), SPARE_LINES);
    }

    #[test]
    fn large_multiline_insert_and_delete_preserves_counts() {
        let mut d = Lines::new();
        for i in 0..1_000 {
            d.push_line(&alloc::format!("L{i}"));
        }
        let paste = (0..600)
            .map(|i| alloc::format!("P{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(d.replace(Pos::new(500, 1), Pos::new(500, 1), &paste));
        assert_eq!(d.line_count(), 1_600);
        assert_eq!(d.line(500), "LP0");
        assert_eq!(d.line(1099), "P599500");
        assert!(d.replace(Pos::new(100, 0), Pos::new(1200, 0), ""));
        assert_eq!(d.line_count(), 500);
        for sb in &d.supers {
            let sum: usize = sb.chunks.iter().map(Vec::len).sum();
            assert_eq!(sb.total, sum);
        }
        assert_eq!(d.supers.iter().map(|s| s.total).sum::<usize>(), d.total);
    }

    #[test]
    fn million_line_document_edits_stay_local() {
        let mut d = Lines::new();
        for i in 0..1_000_000 {
            d.push_line(&alloc::format!("line {i}"));
        }
        assert_eq!(d.line_count(), 1_000_001);
        let mut e = DocEdit::default();
        e.set_cursor(&d, Pos::new(500_000, 4), false);
        e.insert(&mut d, "!");
        e.insert(&mut d, "\n");
        assert_eq!(
            (d.line(500_000), d.line(500_001)),
            ("line!".into(), " 500000".into())
        );
        e.move_caret(&d, DocMotion::EndOfDoc, NO, &SEG);
        assert_eq!(e.cursor(), Pos::new(1_000_001, 0));
        e.undo(&mut d);
        e.undo(&mut d);
        assert_eq!(d.line(500_000), "line 500000");
    }
}
