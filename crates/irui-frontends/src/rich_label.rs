//! Wires `irui_core::rich_text::RichText` spans directly into
//! [`Ui::rich_label`] (Top pick 2: `W42`).

#[cfg(test)]
use irui_core::core::Color;
use irui_core::core::{visual_order, visual_order_indices, Style};
use irui_core::rich_text::RichText;

use crate::ui::Ui;

impl<M> Ui<'_, M> {
    /// Render styled spans and keyboard-operable links, wrapping at the parent's
    /// declared width (or the viewport). Use `rich_label_wrapped` for an explicit
    /// width in layouts whose available width is computed externally.
    #[track_caller]
    pub fn rich_label(&mut self, rich: &RichText) -> Option<String> {
        self.rich_label_wrapped(rich, self.inline_width())
    }

    /// Render one rich paragraph with word wrapping and explicit newline support.
    /// Oversized words split at grapheme boundaries with the `grapheme` feature.
    /// Without it, oversized non-ASCII words stay intact.
    /// A clicked link returns its URL; opening it remains the application's choice.
    #[track_caller]
    pub fn rich_label_wrapped(&mut self, rich: &RichText, width: f32) -> Option<String> {
        let width = if width.is_finite() {
            width.max(1.0)
        } else {
            self.inline_width()
        };
        let mut styles = Vec::new();
        let mut chars = Vec::new();
        for (index, span) in rich.spans().iter().enumerate() {
            let mut style = Style::default().fg(span.style.color.unwrap_or_else(|| {
                if span.style.link.is_some() {
                    self.theme().accent
                } else {
                    self.theme().text
                }
            }));
            if let Some(size) = span.style.font_size.filter(|s| s.is_finite() && *s > 0.0) {
                style.font_size = size;
            }
            style.text.bold = span.style.bold;
            style.text.italic = span.style.italic;
            style.text.underline = span.style.underline;
            style.text.strikethrough = span.style.strikethrough;
            styles.push(style);
            chars.extend(span.text.chars().map(|ch| (ch, index)));
        }

        let default_height = Style::default().font_size * 1.25;
        let line_height = |span: usize| styles[span].font_size * styles[span].text.line_height();
        let measure = |chars: &[StyledChar]| {
            visual_runs(chars)
                .iter()
                .map(|(span, text)| self.inline_measure(text, styles[*span].font_size))
                .sum::<f32>()
        };
        let mut lines = Vec::new();
        let mut line = Vec::new();
        let mut space = &[][..];
        let mut empty_height = default_height;
        // Keep separators pending until the next word either fits or wraps.
        // Paragraph edges and explicit newlines instead preserve source space.
        for token in chars.chunk_by(|a, b| {
            a.0 != '\n' && b.0 != '\n' && is_wrap_separator(a.0) == is_wrap_separator(b.0)
        }) {
            if token[0].0 == '\n' {
                empty_height = line_height(token[0].1);
                append_wrapped(&mut lines, &mut line, space, empty_height, width, &measure);
                lines.push((std::mem::take(&mut line), empty_height));
                space = &[];
            } else if is_wrap_separator(token[0].0) {
                space = token;
            } else {
                let prefix = line.len();
                line.extend_from_slice(space);
                line.extend_from_slice(token);
                if measure(&line) > width {
                    line.truncate(prefix);
                    if prefix != 0 {
                        lines.push((std::mem::take(&mut line), empty_height));
                    } else {
                        append_wrapped(&mut lines, &mut line, space, empty_height, width, &measure);
                    }
                    // The last indentation fragment can still share a line with the
                    // word. If it cannot, move a fitting word as a whole.
                    if !line.is_empty() && measure(token) <= width {
                        let indent = line.len();
                        line.extend_from_slice(token);
                        if measure(&line) > width {
                            line.truncate(indent);
                            lines.push((std::mem::take(&mut line), empty_height));
                            line.extend_from_slice(token);
                        }
                    } else {
                        append_wrapped(&mut lines, &mut line, token, empty_height, width, &measure);
                    }
                }
                space = &[];
            }
        }
        append_wrapped(&mut lines, &mut line, space, empty_height, width, &measure);
        lines.push((line, empty_height));

        let mut clicked = None;
        let mut seen = vec![false; styles.len()];
        self.column(Style::default().width(width).gap(0.0), |ui| {
            let link_ids: Vec<_> = (0..styles.len())
                .map(|span| ui.inline_link_id(span))
                .collect();
            for (line, empty_height) in lines {
                let height = if line.is_empty() {
                    empty_height
                } else {
                    line.iter()
                        .map(|c| line_height(c.1))
                        .fold(default_height, f32::max)
                };
                let runs = visual_runs(&line);
                ui.row(Style::default().height(height).gap(0.0), |row| {
                    for (span, text) in runs {
                        let mut style = styles[span].clone();
                        style.width = Some(row.inline_measure(&text, style.font_size));
                        let source = &rich.spans()[span];
                        if let Some(url) = &source.style.link {
                            let id = link_ids[span];
                            let name = (!seen[span]).then_some(source.text.as_str());
                            if row.inline_link_fragment(id, name, &text, style.no_wrap()) {
                                clicked = Some(url.clone());
                            }
                            seen[span] = true;
                        } else {
                            row.label_styled(&text, style.no_wrap());
                        }
                    }
                });
            }
            for (span, source) in rich.spans().iter().enumerate() {
                if seen[span] && ui.inline_link_key(ui.inline_link_id(span)) {
                    clicked = source.style.link.clone();
                }
            }
        });
        clicked
    }
}

type StyledChar = (char, usize);

fn is_wrap_separator(ch: char) -> bool {
    // Unicode glue spaces must stay with their word.
    ch.is_whitespace() && !matches!(ch, '\u{00a0}' | '\u{2007}' | '\u{202f}')
}

fn wrap_units(chars: &[StyledChar]) -> impl Iterator<Item = &[StyledChar]> {
    #[cfg(feature = "grapheme")]
    let text = chars.iter().map(|c| c.0).collect::<String>();
    #[cfg(feature = "grapheme")]
    let mut byte = 0;
    let mut remaining = chars;
    #[cfg(not(feature = "grapheme"))]
    let ascii = chars.iter().all(|c| c.0.is_ascii());
    std::iter::from_fn(move || {
        if remaining.is_empty() {
            return None;
        }
        #[cfg(feature = "grapheme")]
        let count = {
            let rest = &text[byte..];
            let end = irui_layout::grapheme::next_grapheme_boundary(rest, 0);
            byte += end;
            rest[..end].chars().count()
        };
        #[cfg(not(feature = "grapheme"))]
        let count = if ascii { 1 } else { remaining.len() };
        let (unit, rest) = remaining.split_at(count);
        remaining = rest;
        Some(unit)
    })
}

fn append_wrapped(
    lines: &mut Vec<(Vec<StyledChar>, f32)>,
    line: &mut Vec<StyledChar>,
    chars: &[StyledChar],
    empty_height: f32,
    width: f32,
    measure: &impl Fn(&[StyledChar]) -> f32,
) {
    if chars.is_empty() {
        return;
    }
    let prefix = line.len();
    line.extend_from_slice(chars);
    if measure(line) <= width {
        return;
    }
    line.truncate(prefix);
    for unit in wrap_units(chars) {
        let prefix = line.len();
        line.extend_from_slice(unit);
        if prefix != 0 && measure(line) > width {
            line.truncate(prefix);
            lines.push((std::mem::take(line), empty_height));
            line.extend_from_slice(unit);
        }
    }
}

fn visual_runs(line: &[StyledChar]) -> Vec<(usize, String)> {
    let logical: String = line.iter().map(|c| c.0).collect();
    let Some(order) = visual_order_indices(&logical) else {
        return line
            .chunk_by(|a, b| a.1 == b.1)
            .map(|run| (run[0].1, run.iter().map(|c| c.0).collect()))
            .collect();
    };
    let mut runs = Vec::new();
    for group in order.chunk_by(|&a, &b| line[a].1 == line[b].1) {
        let span = line[group[0]].1;
        let range = |indices: &[usize]| {
            let lo = *indices.iter().min().unwrap();
            let hi = *indices.iter().max().unwrap();
            if hi - lo + 1 != indices.len() {
                return None;
            }
            let text: String = line[lo..=hi].iter().map(|c| c.0).collect();
            // Renderers shape or reorder their own runs. Pass logical text if
            // it produces the order resolved in the context of the whole line.
            visual_order(&text)
                .chars()
                .eq(indices.iter().map(|&i| line[i].0))
                .then_some(text)
        };
        if let Some(text) = range(group) {
            runs.push((span, text));
        } else {
            for piece in group.chunk_by(|&a, &b| a.abs_diff(b) == 1) {
                if let Some(text) = range(piece) {
                    runs.push((span, text));
                } else {
                    runs.extend(piece.iter().map(|&i| (span, line[i].0.to_string())));
                }
            }
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    use irui_core::rich_text::SpanStyle;

    use crate::ui::{App, FrameInput, Program};
    use irui_core::core::Size;

    #[test]
    fn leading_whitespace_does_not_split_a_word_that_fits() {
        struct Paragraph;
        impl Program for Paragraph {
            type Model = ();
            type Msg = ();
            fn update(_: &mut (), _: ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.rich_label_wrapped(&RichText::new().plain(" abc"), 25.3);
                ui.rich_label_wrapped(&RichText::new().plain("    abc"), 25.3);
                ui.rich_label_wrapped(&RichText::new().plain("    a"), 25.3);
            }
        }
        let mut app = App::<Paragraph>::new((), Size::new(100.0, 160.0));
        app.frame(&FrameInput::default());
        assert_eq!(
            app.scene_texts(),
            [" ", "abc", "   ", " ", "abc", "   ", " a"]
        );
    }

    #[test]
    fn non_breaking_spaces_keep_their_words_together() {
        struct Paragraph;
        impl Program for Paragraph {
            type Model = ();
            type Msg = ();
            fn update(_: &mut (), _: ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                for (space, width) in [('\u{00a0}', 42.1), ('\u{2007}', 48.0), ('\u{202f}', 48.0)] {
                    let text = format!("x 10{space}kg");
                    ui.rich_label_wrapped(&RichText::new().plain(&text), width);
                }
            }
        }
        let mut app = App::<Paragraph>::new((), Size::new(100.0, 160.0));
        app.frame(&FrameInput::default());
        assert_eq!(
            app.scene_texts(),
            [
                "x",
                "10\u{00a0}kg",
                "x",
                "10\u{2007}kg",
                "x",
                "10\u{202f}kg"
            ]
        );
    }

    #[test]
    fn emergency_wrap_preserves_graphemes_and_span_assignments() {
        for text in ["e\u{0301}", "👩\u{200d}🚀", "🇨🇦"] {
            let cluster: Vec<_> = text
                .chars()
                .enumerate()
                .map(|(span, ch)| (ch, span))
                .collect();
            let mut lines = Vec::new();
            let mut line = vec![('x', cluster.len())];
            let mut word = cluster.clone();
            word.push(('y', cluster.len()));
            append_wrapped(&mut lines, &mut line, &word, 1.0, 1.0, &|s| s.len() as f32);
            assert_eq!(lines[0].0, [('x', cluster.len())]);
            if cfg!(feature = "grapheme") {
                assert_eq!(lines.len(), 2);
                assert_eq!(lines[1].0, cluster);
                assert_eq!(line, [('y', cluster.len())]);
            } else {
                assert_eq!(lines.len(), 1);
                assert_eq!(line, word);
            }
        }
    }

    #[test]
    fn preserves_explicit_whitespace_and_measures_shaped_wrap_candidates() {
        use irui_core::core::TextSystem;
        struct NonAdditive;
        impl TextSystem for NonAdditive {
            fn measure(&self, text: &str, _: f32) -> Size {
                let n = text.chars().count();
                Size::new((8 * n + 4 * n.saturating_sub(1)) as f32, 17.5)
            }
        }
        struct Paragraph;
        impl Program for Paragraph {
            type Model = ();
            type Msg = ();
            fn update(_: &mut (), _: ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.rich_label_wrapped(&RichText::new().plain(" A \n B "), 80.0);
                ui.rich_label_wrapped(&RichText::new().plain("abcd"), 16.0);
            }
        }
        let mut app = App::<Paragraph>::new((), Size::new(150.0, 200.0));
        app.set_text_system(std::rc::Rc::new(NonAdditive));
        app.frame(&FrameInput::default());
        assert_eq!(app.scene_texts(), [" A ", " B ", "a", "b", "c", "d"]);
    }

    #[test]
    fn bidi_order_keeps_styles_and_spaces_with_their_spans() {
        let line = "אב גד"
            .chars()
            .enumerate()
            .map(|(i, ch)| (ch, usize::from(i >= 3)))
            .collect::<Vec<_>>();
        let runs = visual_runs(&line);
        assert_eq!(
            runs.iter().map(|(span, _)| *span).collect::<Vec<_>>(),
            [1, 0]
        );
        assert_eq!(
            runs.iter()
                .map(|(_, text)| visual_order(text))
                .collect::<String>(),
            "דג בא"
        );
    }

    #[test]
    fn rich_label_layout_keeps_words_and_newline_metrics() {
        use irui_core::render::DisplayItem;

        struct Layout;
        impl Program for Layout {
            type Model = ();
            type Msg = ();
            fn update(_: &mut (), _: ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
                ui.rich_label_wrapped(
                    &RichText::new()
                        .plain("a ")
                        .styled(
                            "bc",
                            SpanStyle {
                                bold: true,
                                ..Default::default()
                            },
                        )
                        .plain("def"),
                    50.4,
                );
                ui.rich_label(&RichText::new().styled(
                    "A\n\nB",
                    SpanStyle {
                        font_size: Some(40.0),
                        ..Default::default()
                    },
                ));
                ui.column(Style::default().width(600.0), |ui| {
                    ui.rich_label(&RichText::new().plain(
                        "abcdefghij abcdefghij abcdefghij abcdefghij abcdefghij abcdefghij",
                    ));
                });
            }
        }
        let mut app = App::<Layout>::new((), Size::new(400.0, 300.0));
        app.frame(&FrameInput::default());
        let scene = app.scene_texts();
        let lines: Vec<_> = app
            .scene()
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Text(t) => Some(t.origin.y),
                _ => None,
            })
            .collect();
        assert_eq!(&scene[..5], ["a", "bc", "def", "A", "B"]);
        assert!(lines[0] < lines[1]);
        assert_eq!(lines[1], lines[2]);
        assert_eq!(lines[4] - lines[3], 100.0);
        assert_eq!(scene.len(), 6);
        assert_eq!(scene[5].split_whitespace().count(), 6);
    }

    #[test]
    fn wrapped_links_keep_one_focus_target_and_clickable_fragments() {
        use crate::ui::TestHarness;
        use irui_core::{
            core::{KeyAction, Point},
            render::DisplayItem,
            tree::AccessRole,
        };
        struct Links;
        impl Program for Links {
            type Model = Option<String>;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(clicked: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                let rich = RichText::new()
                    .link("Read the docs", "docs")
                    .plain(" ")
                    .link("Examples", "examples");
                if let Some(url) = ui.rich_label(&rich) {
                    *clicked = Some(url);
                }
            }
        }
        let mut h = TestHarness::<Links>::new(None, Size::new(240.0, 200.0));
        h.frame(&FrameInput::default());
        assert_eq!(h.find_all_access(AccessRole::Link).len(), 2);
        let examples = h.get_by_role(AccessRole::Link, "Examples").id;
        let docs = h.get_by_role(AccessRole::Link, "Read the docs");
        assert!(docs.focusable);
        let docs = docs.id;
        h.press(KeyAction::Tab);
        assert_eq!(h.focused_access().unwrap().id, docs);
        assert!(h
            .app
            .scene()
            .iter()
            .any(|item| matches!(item, DisplayItem::Line { .. })));
        h.press(KeyAction::Tab);
        assert_eq!(h.focused_access().unwrap().id, examples);
        h.resize(65.0, 200.0);
        h.frame(&FrameInput::default());
        assert_eq!(h.find_all_access(AccessRole::Link).len(), 2);
        assert_eq!(h.get_by_role(AccessRole::Link, "Read the docs").id, docs);
        assert!(h.find_all_access(AccessRole::Text).is_empty());
        assert_eq!(h.focused_access().unwrap().id, examples);
        h.press(KeyAction::Enter);
        assert_eq!(h.app.model.as_deref(), Some("examples"));

        let y = h
            .app
            .scene_texts()
            .iter()
            .zip(h.app.scene().iter().filter_map(|item| {
                if let DisplayItem::Text(t) = item {
                    Some(t.origin.y)
                } else {
                    None
                }
            }))
            .find_map(|(text, y)| (text == "docs").then_some(y))
            .unwrap();
        h.click_at(Point::new(2.0, y + 2.0));
        assert_eq!(h.app.model.as_deref(), Some("docs"));
    }

    #[test]
    fn removing_bitmap_emphasis_clears_ink_outside_the_label() {
        struct Emphasis;
        impl Program for Emphasis {
            type Model = bool;
            type Msg = ();
            fn update(_: &mut bool, _: ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(italic: &mut bool, ui: &mut Ui<'_, ()>) {
                ui.rich_label(&RichText::new().styled(
                    "T",
                    SpanStyle {
                        font_size: Some(40.0),
                        italic: *italic,
                        ..Default::default()
                    },
                ));
            }
        }
        let viewport = Size::new(100.0, 80.0);
        let mut app = App::<Emphasis>::new(true, viewport);
        app.frame(&FrameInput::default());
        let before = app.renderer.pixel(28, 1);
        app.model = false;
        app.frame(&FrameInput::default());
        assert_ne!(app.renderer.pixel(28, 1), before);
        assert_eq!(app.renderer.pixel(28, 1), app.renderer.clear);
    }

    struct RichDemo;
    impl Program for RichDemo {
        type Model = ();
        type Msg = ();
        fn update(_: &mut (), _: ()) -> crate::effect::Task<()> {
            crate::effect::Task::none()
        }
        fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
            let rich = RichText::new()
                .plain("Read ")
                .styled(
                    "docs",
                    SpanStyle {
                        bold: true,
                        color: Some(Color::rgb(0xff, 0xcc, 0x00)),
                        ..SpanStyle::default()
                    },
                )
                .link("here", "https://irui.dev");
            let _ = ui.rich_label(&rich);
        }
    }

    #[test]
    fn rich_label_renders_all_spans_and_links() {
        let mut app = App::<RichDemo>::new((), Size::new(400.0, 120.0));
        app.frame(&FrameInput::default());
        let texts = app.scene_texts();
        assert!(texts.iter().any(|t| t.contains("Read")));
        assert!(texts.iter().any(|t| t.contains("docs")));
        assert!(texts.iter().any(|t| t.contains("here")));
    }
    #[test]
    fn rich_spans_wrap_decorate_and_keep_links_keyboard_operable() {
        use crate::ui::TestHarness;
        use irui_core::{core::KeyAction, render::DisplayItem, tree::AccessRole};
        struct Paragraph;
        impl Program for Paragraph {
            type Model = Option<String>;
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> crate::effect::Task<()> {
                crate::effect::Task::none()
            }
            fn view(clicked: &mut Self::Model, ui: &mut Ui<'_, ()>) {
                let rich = RichText::new()
                    .styled(
                        "Bold italic words wrap across lines",
                        SpanStyle {
                            bold: true,
                            italic: true,
                            underline: true,
                            strikethrough: true,
                            ..Default::default()
                        },
                    )
                    .plain("\n")
                    .link("Open", "https://example.test");
                if let Some(url) = ui.rich_label_wrapped(&rich, 100.0) {
                    *clicked = Some(url);
                }
            }
        }
        let mut h = TestHarness::<Paragraph>::new(None, Size::new(240.0, 200.0));
        h.frame(&FrameInput::default());
        let emphasized: Vec<_> = h
            .app
            .scene()
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Text(t) if t.bold && t.italic => Some(t),
                _ => None,
            })
            .collect();
        assert!(!emphasized.is_empty());
        assert!(emphasized
            .iter()
            .any(|t| t.origin.y > emphasized[0].origin.y));
        assert!(
            h.app
                .scene()
                .iter()
                .filter(|item| matches!(item, DisplayItem::Line { .. }))
                .count()
                >= 2
        );
        let link = h.get_by_role(AccessRole::Link, "Open");
        h.app.set_focus_by_id(Some(link.id));
        h.press(KeyAction::Enter);
        assert_eq!(h.app.model.as_deref(), Some("https://example.test"));
    }
}
