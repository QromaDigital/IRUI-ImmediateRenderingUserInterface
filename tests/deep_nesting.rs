//! A very deeply nested view is laid out without overflowing the stack.

mod common;
use irui::*;

fn nest(ui: &mut Ui<'_, ()>, depth: usize) {
    if depth == 0 {
        ui.label("bottom");
    } else {
        ui.column(Style::default(), |ui| nest(ui, depth - 1));
    }
}

view_app!(Deep, usize, |depth, ui| {
    nest(ui, *depth);
});

#[test]
fn deep_views_do_not_overflow() {
    // The main thread of a Windows program has a 1 MiB stack.
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            let mut h = TestHarness::<Deep>::new(250, Size::new(200.0, 100.0));
            h.frame(&FrameInput::default());
            h.frame(&FrameInput::default());
            assert!(h.app.find_rect("bottom").is_some());
            assert!(!h.app.accessibility_tree().is_empty());
        })
        .unwrap()
        .join()
        .unwrap();
}
