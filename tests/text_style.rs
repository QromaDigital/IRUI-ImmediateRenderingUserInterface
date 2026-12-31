//! Label alignment, decoration and truncation, as the scene draws them.

mod common;
use irui::core::measure_text_size;
use irui::*;

const LONG: &str = "a label that is much too long";

view_app!(Styled, Style, |m, ui| {
    ui.label_styled(LONG, m.clone().width(100.0));
});

view_app!(Short, Style, |m, ui| {
    ui.label_styled("ok", m.clone().width(100.0));
});

view_app!(Narrow, Style, |m, ui| {
    ui.label_styled(LONG, m.clone().width(measure_text_size(".", 14.0).w));
});

fn texts<P: Program>(h: &TestHarness<P>) -> Vec<(String, f32)> {
    h.app
        .scene()
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Text(t) => Some((h.app.interner().resolve(t.text).to_owned(), t.origin.x)),
            _ => None,
        })
        .collect()
}

fn lines<P: Program>(h: &TestHarness<P>) -> usize {
    h.app
        .scene()
        .iter()
        .filter(|item| matches!(item, DisplayItem::Line { .. }))
        .count()
}

fn draw<P: Program<Model = Style>>(style: Style) -> TestHarness<P> {
    let mut h = TestHarness::<P>::new(style, Size::new(300.0, 200.0));
    h.frame(&FrameInput::default());
    h
}

#[test]
fn ellipsis_keeps_a_long_label_to_one_line_that_fits() {
    let wrapped = draw::<Styled>(Style::default());
    assert!(texts(&wrapped).len() > 1);

    let cut = draw::<Styled>(Style::default().ellipsis());
    let drawn = texts(&cut);
    assert_eq!(drawn.len(), 1);
    let text = &drawn[0].0;
    assert!(text.ends_with("...") && LONG.starts_with(text.trim_end_matches('.')));
    assert!(measure_text_size(text, 14.0).w <= 100.0);

    assert_eq!(
        texts(&draw::<Short>(Style::default().ellipsis()))[0].0,
        "ok"
    );
}

#[test]
fn ellipsis_marker_fits_labels_narrower_than_three_dots() {
    let h = draw::<Narrow>(Style::default().ellipsis());
    let drawn = texts(&h);
    assert_eq!(drawn.len(), 1);
    assert_eq!(drawn[0].0, ".");
}

#[test]
fn alignment_moves_each_line_inside_the_label() {
    let text_w = measure_text_size("ok", 14.0).w;
    let start = texts(&draw::<Short>(Style::default()))[0].1;
    for (align, shift) in [
        (TextAlign::Center, (100.0 - text_w) / 2.0),
        (TextAlign::End, 100.0 - text_w),
    ] {
        let x = texts(&draw::<Short>(Style::default().text_align(align)))[0].1;
        assert!((x - start - shift).abs() < 0.01, "{align:?}: {x} - {start}");
    }
}

#[test]
fn decorations_add_one_line_each_and_changing_them_repaints() {
    let mut h = draw::<Short>(Style::default());
    assert_eq!(lines(&h), 0);
    h.app.model = Style::default().underline().strikethrough();
    let stats = h.frame(&FrameInput::default());
    assert!(!stats.skipped);
    assert_eq!(lines(&h), 2);
    assert!(h.frame(&FrameInput::default()).skipped);
}

#[test]
fn max_lines_no_wrap_and_line_height() {
    let wrapped = draw::<Styled>(Style::default());
    assert!(texts(&wrapped).len() >= 3);

    let capped = draw::<Styled>(Style::default().max_lines(2));
    assert_eq!(texts(&capped).len(), 2);

    let capped_ellipsis = draw::<Styled>(Style::default().max_lines(2).ellipsis());
    let ce = texts(&capped_ellipsis);
    assert_eq!(ce.len(), 2);

    let unwrapped = draw::<Styled>(Style::default().no_wrap());
    assert_eq!(texts(&unwrapped).len(), 1);
    assert_eq!(texts(&unwrapped)[0].0, LONG);

    let tall = draw::<Styled>(Style::default().line_height(2.0).max_lines(2));
    let ys: Vec<f32> = tall
        .app
        .scene()
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Text(t) => Some(t.origin.y),
            _ => None,
        })
        .collect();
    assert_eq!(ys.len(), 2);
    assert!(
        (ys[1] - ys[0] - 28.0).abs() < 0.01,
        "2.0 * 14.0 = 28.0: {ys:?}"
    );
}

#[test]
fn bold_and_italic_affect_style_hash_and_repaint() {
    let mut h = draw::<Short>(Style::default());
    h.app.model = Style::default().bold();
    assert!(!h.frame(&FrameInput::default()).skipped);
    h.app.model = Style::default().bold().italic();
    assert!(!h.frame(&FrameInput::default()).skipped);
    assert!(h.frame(&FrameInput::default()).skipped);
}
