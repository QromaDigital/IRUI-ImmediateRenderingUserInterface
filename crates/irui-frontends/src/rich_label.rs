//! Wires `irui_core::rich_text::RichText` spans directly into
//! [`Ui::rich_label`] (Top pick 2: `W42`).

#[cfg(test)]
use irui_core::core::Color;
use irui_core::core::Style;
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
    /// A clicked link returns its URL; opening it remains the application's choice.
    #[track_caller]
    pub fn rich_label_wrapped(&mut self, rich: &RichText, width: f32) -> Option<String> {
        struct Run<'a> {
            text: String,
            style: Style,
            link: Option<&'a str>,
            width: f32,
        }
        let width = if width.is_finite() {
            width.max(1.0)
        } else {
            self.inline_width()
        };
        let mut lines: Vec<Vec<Run<'_>>> = vec![Vec::new()];
        let mut used = 0.0;
        for span in rich.spans() {
            let mut style = Style::default().fg(span.style.color.unwrap_or_else(|| {
                if span.style.link.is_some() {
                    self.theme().accent
                } else {
                    self.theme().text
                }
            }));
            if let Some(size) = span
                .style
                .font_size
                .filter(|size| size.is_finite() && *size > 0.0)
            {
                style.font_size = size;
            }
            style.text.bold = span.style.bold;
            style.text.italic = span.style.italic;
            style.text.underline = span.style.underline;
            style.text.strikethrough = span.style.strikethrough;
            for paragraph in span.text.split_inclusive('\n') {
                for word in paragraph
                    .trim_end_matches('\n')
                    .split_inclusive(char::is_whitespace)
                {
                    let measured = self.inline_measure(word, style.font_size);
                    let fragments = if measured > width {
                        irui_core::core::wrap_lines(word, width, |s| {
                            self.inline_measure(s, style.font_size)
                        })
                    } else {
                        vec![word.to_owned()]
                    };
                    for fragment in fragments {
                        let measured = self.inline_measure(&fragment, style.font_size);
                        if used > 0.0 && used + measured > width {
                            lines.push(Vec::new());
                            used = 0.0;
                        }
                        if used == 0.0 && fragment.trim().is_empty() {
                            continue;
                        }
                        used += measured;
                        lines.last_mut().expect("initial line").push(Run {
                            text: fragment,
                            style: style.clone(),
                            link: span.style.link.as_deref(),
                            width: measured,
                        });
                    }
                }
                if paragraph.ends_with('\n') {
                    lines.push(Vec::new());
                    used = 0.0;
                }
            }
        }
        let mut clicked = None;
        self.column(Style::default().width(width).gap(0.0), |ui| {
            for line in lines {
                let height = line
                    .iter()
                    .map(|run| run.style.font_size * run.style.text.line_height())
                    .fold(0.0, f32::max)
                    .max(Style::default().font_size * 1.25);
                ui.row(Style::default().height(height).gap(0.0), |ui| {
                    for run in line {
                        let style = run.style.width(run.width).no_wrap();
                        if let Some(link) = run.link {
                            if ui.inline_link(&run.text, style) {
                                clicked = Some(link.to_owned());
                            }
                        } else {
                            ui.label_styled(&run.text, style);
                        }
                    }
                });
            }
        });
        clicked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use irui_core::rich_text::SpanStyle;

    use crate::ui::{App, FrameInput, Program};
    use irui_core::core::Size;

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
