//! `Ui::text_view`: a virtualized editor and log viewer.
//!
//! Only the rows on screen become nodes, so cost per frame depends on the
//! view's height, not the document's length: a million-line log scrolls and
//! edits like a ten-line one. Positions are `(line, column)` pairs over any
//! [`Document`], so typing touches one line. Long lines are windowed
//! horizontally around the caret.

use super::*;
use irui_core::text_doc::{DocEdit, DocMotion, Document, Pos};
use irui_core::text_edit::nearest_boundary;

/// State of one [`Ui::text_view`]: the document plus caret, selection,
/// history and scroll position.
#[derive(Debug, Clone)]
pub struct TextView<D: Document> {
    /// The text being shown or edited.
    pub doc: D,
    /// Caret, selection and undo history.
    pub edit: DocEdit,
    /// Typing, paste, cut and undo change the document.
    pub editable: bool,
    /// Show a line-number gutter.
    pub line_numbers: bool,
    /// Keep showing the newest lines while the view is scrolled to the end.
    pub follow_tail: bool,
    first_line: usize,
    scroll_frac: f32,
    scroll_x: f32,
    seen_lines: usize,
    seen_dropped: u64,
    reveal: bool,
}

impl<D: Document> TextView<D> {
    /// An editor: editable, line numbers, no tail following.
    pub fn editor(doc: D) -> Self {
        let seen_dropped = doc.dropped_lines();
        Self {
            seen_lines: doc.line_count(),
            doc,
            edit: DocEdit::default(),
            editable: true,
            line_numbers: true,
            follow_tail: false,
            first_line: 0,
            scroll_frac: 0.0,
            scroll_x: 0.0,
            seen_dropped,
            reveal: false,
        }
    }
    /// A log viewer: read-only (select and copy still work), follows new
    /// lines while scrolled to the bottom.
    pub fn log(doc: D) -> Self {
        let first_line = doc.line_count(); // start at the tail
        Self {
            editable: false,
            follow_tail: true,
            first_line,
            ..Self::editor(doc)
        }
    }
    /// Index of the top visible line.
    pub fn first_visible_line(&self) -> usize {
        self.first_line
    }
    /// Scroll so `line` is at the top (clamped on the next frame).
    pub fn scroll_to_line(&mut self, line: usize) {
        self.first_line = line;
        self.scroll_frac = 0.0;
    }
    /// Put the caret at `p` and scroll it into view.
    pub fn set_cursor(&mut self, p: Pos) {
        self.edit.set_cursor(&self.doc, p, false);
        self.reveal = true;
    }
}

fn line_window(
    line: &str,
    scroll_x: f32,
    width: f32,
    ascii_adv: Option<f32>,
    m: &dyn Fn(&str) -> Size,
) -> (usize, usize) {
    if let Some(adv) = ascii_adv {
        if line.is_ascii() && adv > 0.0 {
            let len = line.len();
            if scroll_x <= 0.0 && len as f32 * adv <= width {
                return (0, len);
            }
            let mut b0 = ((scroll_x / adv).max(0.0).round() as usize).min(len);
            if b0 as f32 * adv < scroll_x - 0.5 && b0 < len {
                b0 += 1;
            }
            let mut b1 = (((scroll_x + width) / adv).max(0.0).round() as usize).min(len);
            if b1 as f32 * adv > scroll_x + width && b1 > b0 {
                b1 -= 1;
            }
            return (b0, b1.max(b0));
        }
    }
    let w = |b: usize| m(&line[..b]).w;
    if scroll_x <= 0.0 && w(line.len()) <= width {
        return (0, line.len());
    }
    let mut b0 = nearest_boundary(line, scroll_x, m);
    if w(b0) < scroll_x - 0.5 {
        b0 = line[b0..].chars().next().map_or(b0, |c| b0 + c.len_utf8());
    }
    let mut b1 = nearest_boundary(line, scroll_x + width, m);
    if w(b1) > scroll_x + width {
        b1 = line[..b1].char_indices().next_back().map_or(b0, |(i, _)| i);
    }
    (b0, b1.max(b0))
}

impl<'a, M> Ui<'a, M> {
    /// A virtualized text editor or log viewer over any [`Document`]. The
    /// height comes from `style.height` (default 320). Returns `true` when
    /// the document changed.
    #[track_caller]
    pub fn text_view<D: Document>(&mut self, tv: &mut TextView<D>, style: Style) -> bool {
        let fs = style.font_size;
        let line_h = (fs * 1.25).ceil();
        let h = style.height.unwrap_or(320.0).max(line_h + 2.0);
        let fg = style.fg;
        let mut text_style = Style::default().font_size(fs).fg(fg);
        text_style.text.bold = style.text.bold;
        text_style.text.italic = style.text.italic;
        text_style.text.underline = style.text.underline;
        text_style.text.strikethrough = style.text.strikethrough;
        let (bold, italic) = (text_style.text.bold, text_style.text.italic);
        let mut outer = style;
        outer.height = Some(h);
        outer.direction = Direction::Column;
        outer.padding = Edges::all(1.0);
        outer.bg.get_or_insert(Color::from_hex(0x111118));
        outer.border.get_or_insert(Color::from_hex(0x3c3c48));
        outer.cursor.get_or_insert(CursorIcon::Text);
        let idx = self.push_node(Kind::Container, "", outer, 0.0, false);
        let id = self.arena.get(idx).id;
        self.register_page_key_consumer(id);
        let focused = self.focus_register(id);
        let prev = self.prev_rect(id);
        let inp = self.input;
        let cache = self.text_cache.filter(|cache| cache.system().is_some());
        let measure = |text: &str| {
            cache.map_or_else(
                || measure_text_size(text, fs),
                |cache| cache.measure_editor_styled(text, fs, bold, italic),
            )
        };
        let ascii_adv = cache.is_none().then_some(fs * 0.6);
        let rows_n = (((h - 2.0) / line_h).floor() as usize).max(1);

        // The document dropped lines (capped log): keep caret and view on
        // the same text.
        let dropped = tv.doc.dropped_lines();
        if dropped > tv.seen_dropped {
            let n = usize::try_from(dropped - tv.seen_dropped).unwrap_or(usize::MAX);
            tv.edit.lines_dropped(n);
            tv.first_line = tv.first_line.saturating_sub(n);
            tv.seen_lines = tv.seen_lines.saturating_sub(n);
            tv.seen_dropped = dropped;
        }
        let total = tv.doc.line_count();
        if tv.follow_tail && total != tv.seen_lines && tv.first_line + rows_n >= tv.seen_lines {
            tv.first_line = total.saturating_sub(rows_n);
        }
        tv.seen_lines = total;

        const NINES: &str = "99999999999999999999";
        let digits = (tv.seen_dropped + total as u64).max(1).ilog10() as usize + 1;
        let gutter = if tv.line_numbers {
            let sample = &NINES[..digits.min(NINES.len())];
            measure(sample).w + 14.0
        } else {
            6.0
        };
        let rect = prev.unwrap_or(Rect::new(0.0, 0.0, 0.0, h));
        let (top, text_x, text_w) = (
            rect.y + 1.0,
            rect.x + 1.0 + gutter,
            (rect.w - 2.0 - gutter - 4.0).max(1.0),
        );
        let pos_at = |tv: &TextView<D>, p: Point| {
            let row = ((p.y - top) / line_h).max(0.0) as usize;
            let line = (tv.first_line + row).min(total - 1);
            let text = tv.doc.line(line);
            let col = nearest_boundary(&text, p.x - text_x + tv.scroll_x, &measure);
            Pos::new(line, col)
        };

        // Wheel scrolls the view, not the caret.
        let wheel = self.scroll_y_over(id);
        if wheel != 0.0 {
            tv.scroll_frac += wheel / line_h;
            let whole = tv.scroll_frac.trunc();
            tv.scroll_frac -= whole;
            tv.first_line = (tv.first_line as isize + whole as isize).max(0) as usize;
        }

        let mut changed = false;
        let before = (tv.edit.cursor(), tv.edit.anchor());
        tv.edit.clamp(&tv.doc);
        if focused {
            struct DocAdapter<'b, D: Document>(&'b mut TextView<D>, usize);
            impl<D: Document> super::TextEditable for DocAdapter<'_, D> {
                const MULTILINE_TYPED: bool = false;
                const MULTILINE_PASTE: bool = true;
                fn editable(&self) -> bool {
                    self.0.editable
                }
                fn select_all(&mut self) {
                    self.0.edit.select_all(&self.0.doc);
                }
                fn copy(&self) -> Option<String> {
                    self.0.edit.selected_text(&self.0.doc)
                }
                fn cut(&mut self) -> Option<String> {
                    self.0.edit.cut(&mut self.0.doc)
                }
                fn undo(&mut self) -> bool {
                    self.0.edit.undo(&mut self.0.doc)
                }
                fn redo(&mut self) -> bool {
                    self.0.edit.redo(&mut self.0.doc)
                }
                fn backspace(&mut self, word: bool) -> bool {
                    self.0.edit.backspace(&mut self.0.doc, word, &Seg)
                }
                fn insert(&mut self, s: &str) -> bool {
                    self.0.edit.insert(&mut self.0.doc, s)
                }
                fn paste(&mut self, s: &str) -> bool {
                    self.0.edit.paste(&mut self.0.doc, s)
                }
                fn handle_key(&mut self, k: KeyAction, mods: KeyMods) -> bool {
                    let motion = match k {
                        KeyAction::Left => Some(DocMotion::Left),
                        KeyAction::Right => Some(DocMotion::Right),
                        KeyAction::Up => Some(DocMotion::Up),
                        KeyAction::Down => Some(DocMotion::Down),
                        KeyAction::Home => Some(DocMotion::Home),
                        KeyAction::End => Some(DocMotion::End),
                        KeyAction::PageUp => Some(DocMotion::PageUp(self.1)),
                        KeyAction::PageDown => Some(DocMotion::PageDown(self.1)),
                        _ => None,
                    };
                    if let Some(mo) = motion {
                        self.0.edit.move_caret(&self.0.doc, mo, mods, &Seg);
                    }
                    if !self.0.editable {
                        return false;
                    }
                    match k {
                        KeyAction::Delete => self.0.edit.delete(&mut self.0.doc, mods.word, &Seg),
                        KeyAction::Enter => {
                            let line = self.0.doc.line(self.0.edit.selection().0.line);
                            let indent = &line[..line.len() - line.trim_start().len()];
                            let s = format!("\n{indent}");
                            self.0.edit.insert(&mut self.0.doc, &s)
                        }
                        KeyAction::Tab => self.0.edit.insert(&mut self.0.doc, "    "),
                        _ => false,
                    }
                }
            }
            if let Some((m, dragging)) = self.pointer_drag(id, prev) {
                let p = pos_at(tv, m);
                tv.edit.set_cursor(&tv.doc, p, dragging || inp.mods.shift);
            }
            changed |= self.handle_text_input(&mut DocAdapter(tv, rows_n.saturating_sub(1)));
        }
        self.release_capture(id);
        let total = tv.doc.line_count();
        tv.seen_lines = total;
        let caret = tv.edit.cursor();
        if (tv.edit.cursor(), tv.edit.anchor()) != before
            || changed
            || std::mem::take(&mut tv.reveal)
        {
            // Scroll the caret into view, both ways.
            if caret.line < tv.first_line {
                tv.first_line = caret.line;
            } else if caret.line >= tv.first_line + rows_n {
                tv.first_line = caret.line + 1 - rows_n;
            }
            let line = tv.doc.line(caret.line);
            let cx = measure(&line[..caret.col.min(line.len())]).w;
            if cx < tv.scroll_x {
                tv.scroll_x = (cx - text_w / 3.0).max(0.0);
            } else if cx > tv.scroll_x + text_w - 2.0 {
                tv.scroll_x = cx - text_w * 2.0 / 3.0;
            }
        }
        tv.first_line = tv.first_line.min(total.saturating_sub(rows_n));
        if tv.first_line + rows_n >= total {
            tv.scroll_frac = tv.scroll_frac.min(0.0);
        }

        // Rows on screen only.
        self.push_frame(idx);
        let (sa, sb) = tv.edit.selection();
        let dim = Color::from_hex(0x6a6a78);
        let gutter_style = Style::default()
            .width(gutter)
            .font_size(fs)
            .fg(dim)
            .padding(Edges {
                left: 6.0,
                ..Edges::ZERO
            });
        let end = (tv.first_line + rows_n).min(total);
        let mut caret_start = None;
        for line in tv.first_line..end {
            self.key(0x7465_7874_7669_6577 ^ line as u64);
            self.row(Style::default().height(line_h), |ui| {
                if tv.line_numbers {
                    let n = tv.seen_dropped + line as u64 + 1;
                    ui.label_fmt_styled(format_args!("{n}"), gutter_style.clone());
                } else {
                    ui.spacer(Style::default().width(gutter));
                }
                let text = tv.doc.line(line);
                let (b0, b1) = line_window(&text, tv.scroll_x, text_w, ascii_adv, &measure);
                let shown = &text[b0..b1];
                let li = ui.push_node(Kind::Label, shown, text_style.clone(), 0.0, false);
                let in_sel = sa != sb && sa.line <= line && line <= sb.line;
                let has_caret = focused && caret.line == line;
                if has_caret {
                    caret_start = Some(b0);
                }
                // Every row carries a caret record (hidden when unused): it
                // also marks the label as one unwrapped line.
                let clip = |c: usize| (c.clamp(b0, b1) - b0) as u32;
                let s = if line == sa.line { sa.col } else { 0 };
                let e = if line == sb.line { sb.col } else { text.len() };
                let (cursor, anchor) = if !in_sel && !has_caret {
                    (0, 0)
                } else if !in_sel {
                    (clip(caret.col), clip(caret.col))
                } else if has_caret && caret == sa {
                    (clip(s), clip(e))
                } else {
                    (clip(e), clip(s))
                };
                let line_id = ui.arena.get(li).id;
                ui.set_caret(
                    line_id,
                    Some(TextCaret {
                        cursor,
                        anchor,
                        hide_caret: !has_caret || caret.col < b0 || caret.col > b1,
                        select_eol: in_sel && line < sb.line && e >= b1,
                        ..Default::default()
                    }),
                );
            });
        }
        self.stack.pop();
        if focused {
            let line = tv.doc.line(caret.line);
            let b0 = caret_start
                .unwrap_or_else(|| line_window(&line, tv.scroll_x, text_w, ascii_adv, &measure).0);
            let x = text_x + measure(&line[b0..caret.col.max(b0).min(line.len())]).w;
            let row = caret.line.saturating_sub(tv.first_line) as f32;
            self.ime_area = Some(Rect::new(x, top + row * line_h, 1.5, line_h));
            let sid = self.arena.get(idx).style;
            let mut st = self.styles.get(sid).clone();
            st.border = Some(Color::from_hex(0x2e8bff));
            let new_sid = self.styles.intern(st);
            self.arena.get_mut(idx).style = new_sid;
        }
        self.set_access(
            id,
            if tv.editable {
                AccessRole::TextInput
            } else {
                AccessRole::Generic
            },
            format!("{total} lines"),
        );
        changed
    }
}
