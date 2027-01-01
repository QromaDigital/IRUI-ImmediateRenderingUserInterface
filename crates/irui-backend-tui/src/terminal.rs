//! ANSI terminal device (Ratatui-style): renders the scene as ANSI
//! escapes — rects become background-coloured cell runs, text is
//! written as real terminal text at cell coordinates (cell ≈ 8×16px
//! by default), wrapped with UAX#14 line-break opportunities.

use irui_core::core::*;
use irui_core::render::{
    image_key, Batch, CpuRenderer, DisplayItem, GpuDevice, ImageData, ImageStore,
};
use irui_core::tree::Damage;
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
    bold: bool,
    italic: bool,
}
impl Default for TermCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: (255, 255, 255),
            bg: None,
            bold: false,
            italic: false,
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
    shapes: CpuRenderer,
    images: ImageStore,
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
            shapes: CpuRenderer::new(u32::from(cols), u32::from(rows), Color::TRANSPARENT),
            images: ImageStore::default(),
        }
    }
    /// Resize the cell grid (next draw repaints everything).
    pub fn resize(&mut self, cols: u16, rows: u16) {
        (self.cols, self.rows, self.drawn_once) = (cols, rows, false);
        let len = cols as usize * rows as usize;
        self.prev.resize(len, TermCell::default());
        self.prev.fill(TermCell::default());
        self.grid.resize(len, TermCell::default());
        self.shapes.resize(u32::from(cols), u32::from(rows));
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

    fn hide_covered_glyphs(&mut self, mut item: DisplayItem, clip: Rect, inr: &Interner) {
        // Black over white encodes effective coverage: only fully covered pixels
        // become black. Use the same rasterizer that will paint the backgrounds.
        let black = |color: &mut Color| *color = Color::BLACK.with_alpha(color.a);
        let area = match &mut item {
            DisplayItem::Rect {
                rect,
                color,
                border,
                ..
            } => {
                black(color);
                if let Some(edge) = border {
                    black(edge);
                }
                *rect
            }
            DisplayItem::Border { rect, color, .. } if color.a == 255 => {
                black(color);
                *rect
            }
            DisplayItem::Shadow {
                rect, color, blur, ..
            } if color.a == 255 => {
                black(color);
                rect.inflate((*blur).max(1.0))
            }
            DisplayItem::Line { a, b, width, color } if color.a == 255 => {
                black(color);
                Rect::new(
                    a.x.min(b.x),
                    a.y.min(b.y),
                    (a.x - b.x).abs(),
                    (a.y - b.y).abs(),
                )
                .inflate(*width * 0.5 + 1.0)
            }
            _ => return,
        };
        let area = area.intersect(clip);
        if area.is_empty() {
            return;
        }
        let (x0, x1) = (area.x.floor() as usize, area.right().ceil() as usize);
        let (y0, y1) = (area.y.floor() as usize, area.bottom().ceil() as usize);
        let cols = usize::from(self.cols);
        let spans = || {
            (y0..y1.min(usize::from(self.rows)))
                .map(|y| y * cols + x0.min(cols)..y * cols + x1.min(cols))
        };
        if !spans().any(|span| self.grid[span].iter().any(|cell| cell.ch != ' ')) {
            return;
        }
        let mut damage = Damage::default();
        damage.add(area);
        let clear = self.shapes.clear;
        self.shapes.clear = Color::WHITE;
        self.shapes.render_with_assets(
            &[DisplayItem::PushClip { rect: clip }, item],
            inr,
            &damage,
            None,
            None,
        );
        self.shapes.clear = clear;
        for span in spans() {
            for i in span {
                if self.shapes.fb[i] == Color::BLACK.to_argb() {
                    self.grid[i] = TermCell::default();
                }
            }
        }
    }
}

// Match the cell-center sampling and rounded coverage used by the CPU image rasterizer.
fn opaque_image_cell(rect: Rect, radius: f32, image: &ImageData, x: u16, y: u16) -> bool {
    let (x, y) = (f32::from(x) + 0.5 - rect.x, f32::from(y) + 0.5 - rect.y);
    let (iw, ih) = (image.width(), image.height());
    let sx = (x / rect.w * iw as f32).clamp(0.0, (iw - 1) as f32) as usize;
    let sy = (y / rect.h * ih as f32).clamp(0.0, (ih - 1) as f32) as usize;
    if image.rgba()[(sy * iw as usize + sx) * 4 + 3] != 255 {
        return false;
    }
    let (hx, hy) = (rect.w * 0.5, rect.h * 0.5);
    let radius = radius.min(hx).min(hy);
    if radius <= 0.0 {
        return true;
    }
    let dx = (x - hx).abs() - (hx - radius);
    let dy = (y - hy).abs() - (hy - radius);
    let distance =
        (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() + dx.max(dy).min(0.0) - radius;
    ((0.5 - distance).clamp(0.0, 1.0) * 255.0 + 0.5) as u8 == 255
}

impl<W: std::io::Write> GpuDevice for TerminalDevice<W> {
    fn draw(&mut self, _: &[Batch], items: &[DisplayItem], inr: &Interner) {
        let cols = self.cols;
        let len = cols as usize * self.rows as usize;
        self.grid.resize(len, TermCell::default());
        self.grid.fill(TermCell::default());
        let idx = |x: u16, y: u16| y as usize * cols as usize + x as usize;
        let bounds = Rect::new(
            0.0,
            0.0,
            f32::from(cols) * self.cell_w,
            f32::from(self.rows) * self.cell_h,
        );
        let (cell_w, cell_h) = (self.cell_w, self.cell_h);
        let rect = |r: Rect| Rect::new(r.x / cell_w, r.y / cell_h, r.w / cell_w, r.h / cell_h);
        let point = |p: Point| Point::new(p.x / cell_w, p.y / cell_h);
        let unit = cell_w.max(cell_h).max(1.0);
        let raster_item = |item: &DisplayItem| {
            Some(match item {
                DisplayItem::Text(_) => return None,
                DisplayItem::Line { width, .. } | DisplayItem::Border { width, .. }
                    if *width <= 0.0 =>
                {
                    return None
                }
                DisplayItem::Rect {
                    rect: r,
                    color,
                    radius,
                    border,
                } => DisplayItem::Rect {
                    rect: rect(*r),
                    color: *color,
                    radius: *radius / unit,
                    border: *border,
                },
                DisplayItem::Image {
                    rect: r,
                    path,
                    radius,
                    opacity,
                } => DisplayItem::Image {
                    rect: rect(*r),
                    path: *path,
                    radius: *radius / unit,
                    opacity: *opacity,
                },
                DisplayItem::Border {
                    rect: r,
                    color,
                    radius,
                    width,
                } => DisplayItem::Border {
                    rect: rect(*r),
                    color: *color,
                    radius: *radius / unit,
                    width: (*width / unit).max(1.0),
                },
                DisplayItem::Shadow {
                    rect: r,
                    color,
                    radius,
                    blur,
                } => DisplayItem::Shadow {
                    rect: rect(*r),
                    color: *color,
                    radius: *radius / unit,
                    blur: *blur / unit,
                },
                DisplayItem::Line { a, b, width, color } => DisplayItem::Line {
                    a: point(*a),
                    b: point(*b),
                    width: (*width / unit).max(1.0),
                    color: *color,
                },
                DisplayItem::PushClip { rect: r } => DisplayItem::PushClip { rect: rect(*r) },
                DisplayItem::PopClip => DisplayItem::PopClip,
            })
        };
        let mut clips = vec![bounds];
        for item in items {
            match item {
                DisplayItem::PushClip { rect } => {
                    clips.push(clips.last().copied().unwrap_or(bounds).intersect(*rect));
                }
                DisplayItem::PopClip => {
                    if clips.len() > 1 {
                        clips.pop();
                    }
                }
                DisplayItem::Rect {
                    rect,
                    color,
                    radius,
                    border: None,
                } if *radius <= 0.0 && color.a == 255 => {
                    let clipped = rect.intersect(*clips.last().expect("base clip"));
                    let (x0, y0, x1, y1) = self.cell_range(clipped);
                    if x0 >= x1 {
                        continue;
                    }
                    let cell = TermCell {
                        ch: ' ',
                        fg: (255, 255, 255),
                        bg: Some((color.r, color.g, color.b)),
                        bold: false,
                        italic: false,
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
                            let glyph_cols = col..col + w;
                            col += w;
                            let clip = *clips.last().expect("base clip");
                            // Check the full glyph before replacing either half of a wide cell pair.
                            if !glyph_cols.clone().all(|x| {
                                let rect = Rect::new(
                                    f32::from(x) * self.cell_w,
                                    f32::from(row) * self.cell_h,
                                    self.cell_w,
                                    self.cell_h,
                                );
                                !clip.intersect(rect).is_empty()
                            }) {
                                continue;
                            }
                            for (x, ch) in glyph_cols.zip([terminal_char(ch), WIDE_TAIL]) {
                                let cell = &mut self.grid[idx(x, row)];
                                (cell.ch, cell.fg, cell.bold, cell.italic) =
                                    (ch, (t.color.r, t.color.g, t.color.b), t.bold, t.italic);
                            }
                        }
                    }
                }
                DisplayItem::Image {
                    rect: area,
                    path,
                    radius,
                    opacity,
                } => {
                    let clipped = area.intersect(*clips.last().expect("base clip"));
                    if clipped.is_empty() {
                        continue;
                    }
                    let (x0, y0, x1, y1) = self.cell_range(clipped);
                    if let Some(image) = self.images.get(&image_key(inr.resolve(*path))) {
                        if *opacity == 255 {
                            let area = rect(*area);
                            for y in y0..y1 {
                                for x in x0..x1 {
                                    let cell = &mut self.grid[idx(x, y)];
                                    if cell.ch != ' '
                                        && opaque_image_cell(area, *radius / unit, image, x, y)
                                    {
                                        *cell = TermCell::default();
                                    }
                                }
                            }
                        }
                    } else if x0 < x1 && y0 < y1 {
                        self.grid[idx(x0, y0)] = TermCell {
                            ch: '[',
                            fg: (255, 255, 255),
                            bg: Some((80, 80, 120)),
                            bold: false,
                            italic: false,
                        };
                    }
                }
                DisplayItem::Rect { .. }
                | DisplayItem::Border { .. }
                | DisplayItem::Shadow { .. }
                | DisplayItem::Line { .. } => {
                    if let Some(item) = raster_item(item) {
                        self.hide_covered_glyphs(
                            item,
                            rect(*clips.last().expect("base clip")),
                            inr,
                        );
                    }
                }
            }
        }
        // Quantize geometric operations into terminal cells through the same
        // renderer. Text remains real terminal text, preserving copy/search.
        let complex = items.iter().any(|item| match item {
            DisplayItem::Image { .. } | DisplayItem::Shadow { .. } => true,
            DisplayItem::Rect {
                radius,
                border,
                color,
                ..
            } => border.is_some() || *radius > 0.0 || color.a < 255,
            DisplayItem::Line { width, .. } | DisplayItem::Border { width, .. } => *width > 0.0,
            _ => false,
        });
        if complex {
            let scene: Vec<_> = items.iter().filter_map(raster_item).collect();
            let mut damage = Damage::default();
            damage.add(Rect::new(0.0, 0.0, f32::from(cols), f32::from(self.rows)));
            self.shapes.fb.fill(Color::TRANSPARENT.to_argb());
            self.shapes
                .render_with_assets(&scene, inr, &damage, None, Some(&self.images));
            for (cell, &pixel) in self.grid.iter_mut().zip(&self.shapes.fb) {
                let color = Color::from_argb(pixel);
                if color.a > 0 {
                    cell.bg = Some((color.r, color.g, color.b));
                }
            }
        }
        if cols > 0 {
            self.grid.chunks_mut(cols as usize).for_each(repair_wide);
        }
        self.buf.clear();
        if !self.drawn_once {
            self.buf.push_str("\x1b[0m\x1b[2J\x1b[H");
            self.drawn_once = true;
        }
        let mut bg_set = false;
        let (mut bold, mut italic) = (false, false);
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
                    let next = (c.bg, c.fg, c.bold, c.italic);
                    if style != Some(next) {
                        let _ = write!(self.buf, "\x1b[{};{}H", y + 1, x + 1);
                        if c.bold != bold {
                            self.buf
                                .push_str(if c.bold { "\x1b[1m" } else { "\x1b[22m" });
                            bold = c.bold;
                        }
                        if c.italic != italic {
                            self.buf
                                .push_str(if c.italic { "\x1b[3m" } else { "\x1b[23m" });
                            italic = c.italic;
                        }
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
    fn sync_images(&mut self, images: &ImageStore) {
        self.images.clone_from(images);
    }
}

irui_core::impl_gpu_backend!(TerminalDevice<W>, core::convert::Infallible, irui_frontends::ui::FrameInput; where W: std::io::Write);

#[cfg(test)]
mod tests {
    use super::*;
    use irui_core::backend::{Frame, IRUIBackend};
    use irui_core::render::TextItem;

    #[test]
    fn terminal_emphasis_resets_and_nested_clips_hide_text() {
        let mut names = Interner::new();
        let mut styled = text_item(&mut names, "AB", 0.0);
        if let DisplayItem::Text(text) = &mut styled {
            text.bold = true;
            text.italic = true;
        }
        let mut terminal = TerminalDevice::new(Vec::new(), 5, 1);
        terminal.draw(
            &[],
            &[
                DisplayItem::PushClip {
                    rect: Rect::new(8.0, 0.0, 8.0, 16.0),
                },
                styled,
                DisplayItem::PopClip,
                text_item(&mut names, "C", 24.0),
            ],
            &names,
        );
        assert_eq!(terminal.prev[0].ch, ' ');
        assert_eq!(terminal.prev[1].ch, 'B');
        let output = String::from_utf8(terminal.out).unwrap();
        assert!(
            output.contains("\x1b[1m")
                && output.contains("\x1b[3m")
                && output.contains("\x1b[22m")
                && output.contains("\x1b[23m")
        );
    }

    #[test]
    fn terminal_geometry_and_registered_images_reach_cells_inside_clips() {
        let mut names = Interner::new();
        let path = names.get_or_intern("test-image");
        let mut terminal = TerminalDevice::new(Vec::new(), 6, 3);
        let mut images = ImageStore::default();
        images.insert(
            irui_core::render::image_key("test-image"),
            irui_core::render::ImageData::new(1, 1, vec![30, 200, 40, 255]).unwrap(),
        );
        terminal.sync_images(&images);
        terminal.draw(
            &[],
            &[
                DisplayItem::PushClip {
                    rect: Rect::new(8.0, 0.0, 24.0, 48.0),
                },
                DisplayItem::Image {
                    rect: Rect::new(0.0, 0.0, 48.0, 48.0),
                    path,
                    radius: 0.0,
                    opacity: 255,
                },
                DisplayItem::Line {
                    a: Point::new(8.0, 16.0),
                    b: Point::new(32.0, 16.0),
                    width: 2.0,
                    color: Color::WHITE,
                },
                DisplayItem::PopClip,
            ],
            &names,
        );
        assert!(terminal
            .prev
            .iter()
            .any(|cell| cell.bg == Some((30, 200, 40))));
        assert_eq!(terminal.prev[0].bg, None);
        assert_eq!(terminal.prev[5].bg, None);
        assert!(terminal.prev.iter().all(|cell| cell.ch != '['));
    }

    #[test]
    fn opaque_lines_cover_earlier_text_but_respect_clips_and_later_text() {
        let mut inr = Interner::new();
        let mut terminal = TerminalDevice::new(Vec::new(), 4, 1);
        let red = Color::rgb(255, 0, 0);
        let line = |color| DisplayItem::Line {
            a: Point::new(0.0, 8.0),
            b: Point::new(32.0, 8.0),
            width: 16.0,
            color,
        };
        terminal.draw(
            &[],
            &[
                text_item(&mut inr, "ABCD", 0.0),
                line(red.with_alpha(128)),
                DisplayItem::PushClip {
                    rect: Rect::new(0.0, 0.0, 16.0, 16.0),
                },
                line(red),
                DisplayItem::PopClip,
                text_item(&mut inr, "Z", 8.0),
            ],
            &inr,
        );
        assert_eq!(
            terminal.prev.iter().map(|cell| cell.ch).collect::<String>(),
            " ZCD"
        );
        assert_eq!(terminal.prev[0].bg, Some((255, 0, 0)));
        assert_eq!(terminal.prev[2].bg, Some((128, 0, 0)));
    }

    #[test]
    fn opaque_border_covers_text_on_the_ring_only() {
        let mut inr = Interner::new();
        let mut terminal = TerminalDevice::new(Vec::new(), 5, 5);
        let mut text = text_item(&mut inr, "ABCDE", 0.0);
        if let DisplayItem::Text(text) = &mut text {
            text.origin.y = 32.0;
        }
        terminal.draw(
            &[],
            &[
                text,
                DisplayItem::Border {
                    rect: Rect::new(0.0, 0.0, 40.0, 80.0),
                    color: Color::WHITE,
                    radius: 0.0,
                    width: 16.0,
                },
            ],
            &inr,
        );
        assert_eq!(
            terminal.prev[10..15]
                .iter()
                .map(|cell| cell.ch)
                .collect::<String>(),
            " BCD "
        );
    }

    #[test]
    fn placeholder_starts_inside_the_clip() {
        let mut inr = Interner::new();
        let mut terminal = TerminalDevice::new(Vec::new(), 2, 1);
        terminal.draw(
            &[],
            &[
                text_item(&mut inr, "AB", 0.0),
                DisplayItem::PushClip {
                    rect: Rect::new(8.0, 0.0, 8.0, 16.0),
                },
                DisplayItem::Image {
                    rect: Rect::new(0.0, 0.0, 16.0, 16.0),
                    path: inr.get_or_intern("missing"),
                    radius: 0.0,
                    opacity: 255,
                },
                DisplayItem::PopClip,
            ],
            &inr,
        );
        assert_eq!((terminal.prev[0].ch, terminal.prev[1].ch), ('A', '['));
    }

    #[test]
    fn inline_border_renders_without_other_geometry_and_zero_width_strokes_are_invisible() {
        let inr = Interner::new();
        let mut terminal = TerminalDevice::new(Vec::new(), 4, 3);
        let rect = Rect::new(0.0, 0.0, 24.0, 48.0);
        let bordered = DisplayItem::Rect {
            rect,
            color: Color::rgb(100, 0, 0),
            radius: 0.0,
            border: Some(Color::WHITE),
        };
        terminal.draw(&[], std::slice::from_ref(&bordered), &inr);
        assert_eq!(terminal.prev[0].bg, Some((255, 255, 255)));
        assert_eq!(terminal.prev[5].bg, Some((100, 0, 0)));
        let expected = terminal.prev.clone();
        terminal.draw(
            &[],
            &[
                bordered,
                DisplayItem::Border {
                    rect,
                    color: Color::BLACK,
                    radius: 0.0,
                    width: 0.0,
                },
                DisplayItem::Line {
                    a: Point::new(9.0, 24.0),
                    b: Point::new(31.0, 24.0),
                    width: 0.0,
                    color: Color::BLACK,
                },
            ],
            &inr,
        );
        assert!(terminal.prev == expected);
    }

    #[test]
    fn moving_a_translucent_image_clears_old_cells_and_blends_once() {
        let mut inr = Interner::new();
        let path = inr.get_or_intern("moving");
        let mut terminal = TerminalDevice::new(Vec::new(), 3, 1);
        register_test_image(&mut terminal, "moving", vec![200, 0, 0, 128]);
        for x in [0.0, 8.0] {
            terminal.draw(
                &[],
                &[DisplayItem::Image {
                    rect: Rect::new(x, 0.0, 16.0, 16.0),
                    path,
                    radius: 0.0,
                    opacity: 255,
                }],
                &inr,
            );
            let start = (x / 8.0) as usize;
            for (i, cell) in terminal.prev.iter().enumerate() {
                assert_eq!(
                    cell.bg,
                    (start..start + 2).contains(&i).then_some((100, 0, 0))
                );
            }
        }
    }

    #[test]
    fn registered_images_hide_only_earlier_glyphs_under_opaque_pixels() {
        let mut inr = Interner::new();
        let path = inr.get_or_intern("mixed");
        let mut terminal = TerminalDevice::new(Vec::new(), 5, 1);
        register_test_image(
            &mut terminal,
            "mixed",
            [255, 0, 128, 255, 255]
                .into_iter()
                .flat_map(|a| [30, 200, 40, a])
                .collect(),
        );
        terminal.draw(
            &[],
            &[
                text_item(&mut inr, "ABCDE", 0.0),
                DisplayItem::PushClip {
                    rect: Rect::new(0.0, 0.0, 32.0, 16.0),
                },
                DisplayItem::Image {
                    rect: Rect::new(0.0, 0.0, 40.0, 16.0),
                    path,
                    radius: 0.0,
                    opacity: 255,
                },
                DisplayItem::PopClip,
                text_item(&mut inr, "Z", 24.0),
            ],
            &inr,
        );
        assert_eq!(
            terminal.prev.iter().map(|cell| cell.ch).collect::<String>(),
            " BCZE"
        );
    }

    fn register_test_image(terminal: &mut TerminalDevice<Vec<u8>>, path: &str, rgba: Vec<u8>) {
        let mut images = ImageStore::default();
        images.insert(
            image_key(path),
            ImageData::new((rgba.len() / 4) as u32, 1, rgba).unwrap(),
        );
        terminal.sync_images(&images);
    }

    #[test]
    fn recovery_resets_attributes_before_repainting() {
        use std::io::{self, Write};
        #[derive(Default)]
        struct Output {
            bytes: Vec<u8>,
            remaining: Option<usize>,
        }
        impl Write for Output {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                let n = if let Some(left) = &mut self.remaining {
                    if *left == 0 {
                        return Err(io::Error::other("simulated partial write"));
                    }
                    let n = (*left).min(buf.len());
                    *left -= n;
                    n
                } else {
                    buf.len()
                };
                self.bytes.write(&buf[..n])
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut inr = Interner::new();
        let mut styled = text_item(&mut inr, "A", 0.0);
        if let DisplayItem::Text(text) = &mut styled {
            text.bold = true;
            text.italic = true;
        }
        let mut terminal = TerminalDevice::new(Output::default(), 2, 1);
        terminal.out.remaining = Some(b"\x1b[0m\x1b[2J\x1b[H\x1b[1;1H\x1b[1m\x1b[3m".len());
        terminal.draw(&[], &[styled], &inr);
        assert!(terminal.out.bytes.ends_with(b"\x1b[1m\x1b[3m"));
        terminal.out.remaining = None;
        terminal.out.bytes.clear();
        terminal.draw(&[], &[text_item(&mut inr, "B", 0.0)], &inr);
        assert!(terminal.out.bytes.starts_with(b"\x1b[0m\x1b[2J\x1b[H"));
        assert!(terminal.out.bytes.contains(&b'B'));
    }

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
    fn partial_clip_does_not_replace_either_half_of_a_wide_glyph() {
        let mut inr = Interner::new();
        let old = text_item(&mut inr, "界", 0.0);
        let overlay = text_item(&mut inr, "世A", 0.0);
        for (x, width, expected_last) in [(0.0, 8.0, ' '), (8.0, 16.0, 'A')] {
            let mut terminal = TerminalDevice::new(Vec::new(), 3, 1);
            terminal.draw(
                &[],
                &[
                    old.clone(),
                    DisplayItem::PushClip {
                        rect: Rect::new(x, 0.0, width, 16.0),
                    },
                    overlay.clone(),
                    DisplayItem::PopClip,
                ],
                &inr,
            );
            assert_eq!(terminal.prev[0].ch, '界');
            assert_eq!(terminal.prev[1].ch, WIDE_TAIL);
            assert_eq!(terminal.prev[2].ch, expected_last);
            assert!(!String::from_utf8_lossy(&terminal.out).contains('世'));
        }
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
