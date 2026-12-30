//! Wires `irui_core::rich_text::RichText` spans directly into
//! [`Ui::rich_label`] (Top pick 2: `W42`).

use irui_core::core::{Color, Style};
use irui_core::rich_text::RichText;

use crate::ui::Ui;

impl<M> Ui<'_, M> {
    /// Render a [`RichText`] sequence of styled spans and inline links on a
    /// horizontal row. Returns `Some(url)` on the frame a hyperlink span is clicked.
    #[track_caller]
    pub fn rich_label(&mut self, rich: &RichText) -> Option<String> {
        let mut clicked_url: Option<String> = None;
        let link_color = Color::rgb(0x4a, 0xa3, 0xff);
        self.row(Style::default().gap(0.0), |ui| {
            for span in rich.spans() {
                let mut style = Style::default();
                if let Some(c) = span.style.color {
                    style = style.fg(c);
                } else if span.style.link.is_some() {
                    style = style.fg(link_color);
                }
                if let Some(sz) = span.style.font_size {
                    style.font_size = sz;
                }
                if let Some(url) = &span.style.link {
                    if ui
                        .add(crate::widget::Button::new(span.text.clone()).style(style))
                        .clicked()
                    {
                        clicked_url = Some(url.clone());
                    }
                } else {
                    ui.label_styled(&span.text, style);
                }
            }
        });
        clicked_url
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
}
