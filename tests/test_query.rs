//! Testing-Library-style query and assert API on `TestHarness` (D26).

mod common;
use irui::*;

#[test]
fn query_helpers_resolve_unique_and_report_ambiguity() {
    view_app!(Demo, (), |_, ui| {
        ui.column(Style::default(), |ui| {
            ui.label("Welcome");
            ui.button("Submit");
            ui.button("Dup");
            ui.button("Dup");
        });
    });

    let mut h = TestHarness::<Demo>::new((), Size::new(320.0, 240.0));
    h.frame(&FrameInput::default());

    assert_eq!(h.get_by_role(AccessRole::Button, "Submit").label, "Submit");
    assert_eq!(h.get_by_label("Welcome").role, AccessRole::Text);
    h.expect_text("Welcome");
    h.expect_absent("Missing");

    let missing = h.try_get_by_role(AccessRole::Button, "Nope").unwrap_err();
    assert!(missing.contains("no Button node"), "{missing}");

    let dup = h.try_get_by_role(AccessRole::Button, "Dup").unwrap_err();
    assert!(dup.contains("ambiguous query: found 2"), "{dup}");

    let dup_label = h.try_get_by_label("Dup").unwrap_err();
    assert!(
        dup_label.contains("ambiguous query: found 2"),
        "{dup_label}"
    );
}
