//! A registered image can be taken back.

mod common;
use irui::*;

view_app!(Picture, (), |_m, ui| {
    ui.image("photo", Style::default().size(2.0, 2.0));
});

#[test]
fn a_removed_image_is_forgotten() {
    let mut h = TestHarness::<Picture>::new((), Size::new(16.0, 16.0));
    let pixels = ImageData::new(1, 1, vec![255; 4]).unwrap();
    h.app.register_image("photo", pixels);
    h.frame(&FrameInput::default());
    assert_eq!(h.app.images().len(), 1);
    assert!(h.app.remove_image("photo"));
    assert!(h.app.images().is_empty());
    assert!(!h.app.remove_image("photo"));
}
