//! ANSI terminal device (Ratatui-style): renders the scene as ANSI
//! escapes — rects become background-coloured cell runs, text is
//! written as real terminal text at cell coordinates (cell ≈ 8×16px
//! by default), wrapped with UAX#14 line-break opportunities.

use irui_core::core::*;
use irui_core::render::{Batch, DisplayItem, GpuDevice};
use std::fmt::Write as _;
use unicode_width::UnicodeWidthChar;

/// Terminal backend (Ratatui-style): renders the scene as ANSI escapes —
/// rects become background-coloured cell runs, text is written as real
/// terminal text at cell coordinates (cell ≈ 8×16px by default).
#[derive(Clone, Copy, PartialEq)]
struct TermCell {
    ch: char,
    fg: (u8, u8, u8),
    bg: Option<(u8, u8, u8)>,
}
impl Default for TermCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: (255, 255, 255),
            bg: None,
        }
    }
}

/// Marks the second cell of a double-width character.
const WIDE_TAIL: char = '\0';

/// Control characters would move the cursor or start an escape sequence.
fn terminal_char(ch: char) -> char {
    if ch.is_control() {
        '?'
    } else {
        ch
    }
}

/// Cells `ch` occupies: 0 for combining marks, 2 for wide characters.
fn cell_width(ch: char) -> u16 {
    ch.width().map_or(1, |w| w as u16)
}

/// Blanks halves of wide characters that something else was drawn over.
fn repair_wide(row: &mut [TermCell]) {
    let mut x = 0;
    while x < row.len() {
        if cell_width(row[x].ch) == 2 {
            if row.get(x + 1).is_some_and(|next| next.ch == WIDE_TAIL) {
                x += 2;
                continue;
            }
            row[x].ch = ' ';
        } else if row[x].ch == WIDE_TAIL {
            row[x].ch = ' ';
        }
        x += 1;
    }
}

/// Terminal device: draws the scene as ANSI text, rewriting only cells that changed.
pub struct TerminalDevice<W: std::io::Write> {
    /// Where ANSI output is written.
    pub out: W,
    /// Terminal width in cells.
    pub cols: u16,
    /// Terminal height in cells.
    pub rows: u16,
    /// Logical pixels per cell, horizontally.
    pub cell_w: f32,
    /// Logical pixels per cell, vertically.
    pub cell_h: f32,
    prev: Vec<TermCell>,
    grid: Vec<TermCell>,
    buf: String,
    drawn_once: bool,
}

impl<W: std::io::Write> TerminalDevice<W> {
    /// A device writing to `out` for a `cols` × `rows` terminal.
    pub fn new(out: W, cols: u16, rows: u16) -> Self {
        let len = cols as usize * rows as usize;
        Self {
            out,
            cols,
            rows,
            cell_w: 8.0,
            cell_h: 16.0,
            prev: vec![TermCell::default(); len],
            grid: vec![TermCell::default(); len],
            buf: String::new(),
            drawn_once: false,
        }
    }
    /// Resize the cell grid (next draw repaints everything).
    pub fn resize(&mut self, cols: u16, rows: u16) {
        (self.cols, self.rows, self.drawn_once) = (cols, rows, false);
        let len = cols as usize * rows as usize;
        self.prev.resize(len, TermCell::default());
        self.prev.fill(TermCell::default());
        self.grid.resize(len, TermCell::default());
    }
    fn cell_range(&self, r: Rect) -> (u16, u16, u16, u16) {
        let cl = |v: f32, max: u16| (v.clamp(0.0, max as f32) as u16).min(max);
        (
            cl((r.x / self.cell_w).floor(), self.cols),
            cl((r.y / self.cell_h).floor(), self.rows),
            cl((r.right() / self.cell_w).ceil(), self.cols),
            cl((r.bottom() / self.cell_h).ceil(), self.rows),
        )
    }
}

impl<W: std::io::Write> GpuDevice for TerminalDevice<W> {
    fn draw(&mut self, _: &[Batch], items: &[DisplayItem], inr: &Interner) {
        let cols = self.cols;
        let len = cols as usize * self.rows as usize;
        self.grid.resize(len, TermCell::default());
        self.grid.fill(TermCell::default());
        let idx = |x: u16, y: u16| y as usize * cols as usize + x as usize;
        for item in items {
            match item {
                DisplayItem::Rect { rect, color, .. } => {
                    let (x0, y0, x1, y1) = self.cell_range(*rect);
                    if x0 >= x1 {
                        continue;
                    }
                    let cell = TermCell {
                        ch: ' ',
                        fg: (255, 255, 255),
                        bg: Some((color.r, color.g, color.b)),
                    };
                    for y in y0..y1 {
                        self.grid[idx(x0, y)..idx(x1, y)].fill(cell);
                    }
                }
                DisplayItem::Text(t) => {
                    let (x0, y0, _, _) =
                        self.cell_range(Rect::new(t.origin.x, t.origin.y, 0.0, 0.0));
                    if x0 >= cols || y0 >= self.rows {
                        continue;
                    }
                    let vis = visual_order(inr.resolve(t.text));
                    let text = vis.as_ref();
                    let (mut prev, mut breaks) = (0usize, unicode_linebreak::linebreaks(text));
                    let (width, mut row, mut col) = ((cols - x0) as usize, y0, x0);
                    'outer: while let Some(end) = breaks
                        .next()
                        .map(|(i, _)| i)
                        .or_else(|| (prev < text.len()).then_some(text.len()))
                    {
                        let seg = &text[prev..end];
                        prev = end;
                        if col > x0 {
                            let len: usize = seg
                                .chars()
                                .map(|c| cell_width(c) as usize)
                                .take(width + 1)
                                .sum();
                            if len > (cols - col) as usize && len <= width {
                                (row, col) = (row + 1, x0);
                                if row >= self.rows {
                                    break 'outer;
                                }
                            }
                        }
                        for ch in seg.chars() {
                            if ch == '\n' {
                                (row, col) = (row + 1, x0);
                                if row >= self.rows {
                                    break 'outer;
                                }
                                continue;
                            }
                            let w = cell_width(ch);
                            if w == 0 || ch == '\r' {
                                continue;
                            }
                            if w > cols - col {
                                (row, col) = (row + 1, x0);
                                if row >= self.rows || w > cols - col {
                                    break 'outer;
                                }
                            }
                            for (dx, ch) in [terminal_char(ch), WIDE_TAIL]
                                .into_iter()
                                .take(w as usize)
                                .enumerate()
                            {
                                let cell = &mut self.grid[idx(col + dx as u16, row)];
                                (cell.ch, cell.fg) = (ch, (t.color.r, t.color.g, t.color.b));
                            }
                            col += w;
                        }
                    }
                }
                DisplayItem::Image { rect, .. } => {
                    let (x0, y0, _, _) = self.cell_range(*rect);
                    if x0 < cols && y0 < self.rows {
                        self.grid[idx(x0, y0)] = TermCell {
                            ch: '[',
                            fg: (255, 255, 255),
                            bg: Some((80, 80, 120)),
                        };
                    }
                }
                DisplayItem::Border { .. }
                | DisplayItem::Shadow { .. }
                | DisplayItem::Line { .. }
                | DisplayItem::PushClip { .. }
                | DisplayItem::PopClip => {}
            }
        }
        if cols > 0 {
            self.grid.chunks_mut(cols as usize).for_each(repair_wide);
        }
        self.buf.clear();
        if !self.drawn_once {
            self.buf.push_str("\x1b[2J\x1b[H");
            self.drawn_once = true;
        }
        let mut bg_set = false;
        for y in 0..self.rows {
            let mut style = None;
            for x in 0..cols {
                let i = idx(x, y);
                let c = self.grid[i];
                // Written by the wide character before it.
                if c.ch == WIDE_TAIL {
                    continue;
                }
                let tail_changed = cell_width(c.ch) == 2 && self.grid[i + 1] != self.prev[i + 1];
                if c != self.prev[i] || tail_changed {
                    let next = (c.bg, c.fg);
                    if style != Some(next) {
                        let _ = write!(self.buf, "\x1b[{};{}H", y + 1, x + 1);
                        if let Some((r, g, b)) = c.bg {
                            let _ = write!(self.buf, "\x1b[48;2;{r};{g};{b}m");
                        } else if bg_set {
                            self.buf.push_str("\x1b[49m");
                        }
                        bg_set = c.bg.is_some();
                        let _ = write!(self.buf, "\x1b[38;2;{};{};{}m", c.fg.0, c.fg.1, c.fg.2);
                        style = Some(next);
                    }
                    self.buf.push(c.ch);
                } else {
                    style = None;
                }
            }
        }
        self.buf.push_str("\x1b[0m");
        let written = self.out.write_all(self.buf.as_bytes());
        if written.and_then(|_| self.out.flush()).is_ok() {
            std::mem::swap(&mut self.prev, &mut self.grid);
        } else {
            // What reached the screen is unknown: clear and repaint next time.
            self.drawn_once = false;
            self.prev.fill(TermCell::default());
        }
    }
}

irui_core::impl_gpu_backend!(TerminalDevice<W>, core::convert::Infallible, irui_frontends::ui::FrameInput; where W: std::io::Write);

#[cfg(test)]
mod tests {
    use super::*;
    use irui_core::backend::{Frame, IRUIBackend};
    use irui_core::render::TextItem;

    fn text_item(inr: &mut Interner, s: &str, x: f32) -> DisplayItem {
        DisplayItem::Text(TextItem {
            origin: Point::new(x, 0.0),
            text: inr.get_or_intern(s),
            size: 14.0,
            color: Color::WHITE,
            bold: false,
            italic: false,
        })
    }

    #[test]
    fn inverted_rect_does_not_change_terminal_output() {
        let interner = Interner::new();
        let rect = DisplayItem::Rect {
            rect: Rect::new(24.0, 0.0, -16.0, 16.0),
            color: Color::WHITE,
            radius: 0.0,
            border: None,
        };
        let mut empty = TerminalDevice::new(Vec::new(), 12, 4);
        empty.draw(&[], &[], &interner);

        let mut terminal = TerminalDevice::new(Vec::new(), 12, 4);
        terminal.draw(&[], &[rect], &interner);

        assert_eq!(terminal.out, empty.out);
    }

    #[test]
    fn wide_characters_take_two_cells_and_text_keeps_the_background() {
        let mut names = Interner::new();
        let mut terminal = TerminalDevice::new(Vec::new(), 6, 1);
        let fill = DisplayItem::Rect {
            rect: Rect::new(0.0, 0.0, 48.0, 16.0),
            color: Color::rgb(10, 20, 30),
            radius: 0.0,
            border: None,
        };
        let text = text_item(&mut names, "é世x", 0.0);
        terminal.draw(&[], &[fill.clone(), text], &names);
        let out = String::from_utf8(terminal.out.clone()).unwrap();
        assert!(out.contains("é世x"), "{out:?}");
        assert!(
            out.contains("48;2;10;20;30m\x1b[38;2;255;255;255mé"),
            "{out:?}"
        );

        // Drawing over half of the wide character blanks the other half.
        terminal.out.clear();
        let text = text_item(&mut names, "é世x", 0.0);
        let over = text_item(&mut names, "!", 16.0);
        terminal.draw(&[], &[fill, text, over], &names);
        let out = String::from_utf8(terminal.out).unwrap();
        assert!(out.contains(" !") && !out.contains('世'), "{out:?}");
    }

    #[test]
    fn wide_character_at_last_column_does_not_overflow() {
        let mut names = Interner::new();
        let mut terminal = TerminalDevice::new(Vec::new(), u16::MAX, 1);
        let last_column = f32::from(u16::MAX - 1) * terminal.cell_w;
        let text = text_item(&mut names, "世", last_column);
        terminal.draw(&[], &[text], &names);
        assert!(!String::from_utf8(terminal.out).unwrap().contains('世'));
    }

    #[test]
    fn changed_runs_stop_at_gaps_and_style_changes() {
        let mut names = Interner::new();
        let mut terminal = TerminalDevice::new(Vec::new(), 6, 2);
        terminal.draw(&[], &[text_item(&mut names, "abcde", 0.0)], &names);
        assert!(String::from_utf8_lossy(&terminal.out).contains("mabcde"));
        terminal.out.clear();
        let mut last = text_item(&mut names, "Z", 40.0);
        if let DisplayItem::Text(text) = &mut last {
            text.color = Color::rgb(1, 2, 3);
        }
        terminal.draw(&[], &[text_item(&mut names, "12c45", 0.0), last], &names);
        assert_eq!(terminal.out, b"\x1b[1;1H\x1b[38;2;255;255;255m12\x1b[1;4H\x1b[38;2;255;255;255m45\x1b[1;6H\x1b[38;2;1;2;3mZ\x1b[0m");
    }

    #[test]
    fn terminal_rendering_wrapping_and_backend_contract() {
        for b in 0..=255_u8 {
            let ch = char::from(b);
            assert_eq!(terminal_char(ch), if ch.is_control() { '?' } else { ch });
        }
        assert_eq!((terminal_char('世'), cell_width('世')), ('世', 2));

        let mut inr = Interner::new();
        let items = [
            DisplayItem::Rect {
                rect: Rect::new(0.0, 0.0, 80.0, 16.0),
                color: Color::rgb(10, 20, 30),
                radius: 0.0,
                border: None,
            },
            text_item(&mut inr, "hello terminal", 8.0),
        ];
        let mut dev = TerminalDevice::new(Vec::<u8>::new(), 80, 24);
        dev.draw(&[], &items, &inr);
        let out1 = String::from_utf8(dev.out.clone()).unwrap();
        assert!(
            out1.contains("\x1b[48;2;10;20;30m")
                && out1.contains("\x1b[2J")
                && out1.contains('h')
                && out1.contains('o')
        );
        dev.draw(&[], &items, &inr);
        let out2 = String::from_utf8(dev.out[out1.len()..].to_vec()).unwrap();
        assert!(!out2.contains("\x1b[2J") && out2.len() < 32);

        let mut dev = TerminalDevice::new(Vec::<u8>::new(), 10, 4);
        dev.draw(
            &[],
            &[text_item(&mut inr, "aaa bbb ccc ddd eee", 0.0)],
            &inr,
        );
        let out = String::from_utf8(dev.out).unwrap();
        assert!(out.contains("\x1b[2;1H") && out.contains('c'));

        let mut dev = TerminalDevice::new(Vec::<u8>::new(), 20, 4);
        let hi = [text_item(&mut inr, "hi", 0.0)];
        dev.render_frame(&Frame {
            items: &hi,
            batches: &[],
            interner: &inr,
            damage_rects: &[],
        })
        .unwrap();
        let out = String::from_utf8(dev.out).unwrap();
        assert!(out.contains('h') && out.contains('i'));
    }
}
