//! Layout and accessibility lint checks (`App::audit_ui`).

mod common;
use irui::*;

#[test]
fn audit_catches_missing_duplicate_tiny_and_overflow() {
    #[derive(Default)]
    struct M {
        text: String,
    }
    view_app!(BadUi, M, |m, ui| {
        ui.column(Style::default(), |ui| {
            // Missing label on button.
            ui.add(Button::new(""));
            // Duplicate label on buttons.
            ui.add(Button::new("Save"));
            ui.add(Button::new("Save"));
            // Tiny target below 24x24.
            ui.add(Button::new("x").style(Style::default().size(12.0, 12.0)));
            // Overflows viewport width.
            ui.label_styled("wide", Style::default().min_width(400.0));
            ui.text_input(&mut m.text, "Email", Style::default());
        });
    });

    let mut h = TestHarness::<BadUi>::new(M::default(), Size::new(200.0, 200.0));
    h.frame(&FrameInput::default());
    let issues = h.audit_ui();
    let has = |kind| issues.iter().any(|i| i.kind == kind);

    assert!(has(AuditKind::MissingLabel), "{issues:?}");
    assert!(has(AuditKind::DuplicateLabel), "{issues:?}");
    assert!(has(AuditKind::TinyTarget), "{issues:?}");
    assert!(has(AuditKind::OverflowViewport), "{issues:?}");
}

#[test]
fn clean_ui_has_no_audit_errors() {
    view_app!(GoodUi, (), |_, ui| {
        ui.column(Style::default().gap(8.0), |ui| {
            ui.add(Button::new("Save").style(Style::default().size(80.0, 32.0)));
            ui.add(Button::new("Cancel").style(Style::default().size(80.0, 32.0)));
        });
    });

    let mut h = TestHarness::<GoodUi>::new((), Size::new(320.0, 240.0));
    h.frame(&FrameInput::default());
    let issues = h.audit_ui();
    assert!(issues.is_empty(), "expected no issues, got {issues:?}");
    h.assert_a11y_clean();
    h.resize(480.0, 320.0);
    h.set_theme(Theme::light());
    h.assert_a11y_clean();
}
