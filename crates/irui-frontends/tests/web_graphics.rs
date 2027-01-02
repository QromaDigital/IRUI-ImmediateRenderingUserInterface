#![cfg(feature = "web")]
use irui_backend_web::{
    controls::BrowserFrame,
    graphics::GraphicsFrame,
    liveview::{ApplyOutcome, LiveView},
    Patch,
};
use irui_core::{core::*, creative_models::KnobState};
use irui_frontends::{effect::Task, ui::*, web::WebApp};
struct Demo;
impl Program for Demo {
    type Model = KnobState;
    type Msg = ();
    fn update(_: &mut KnobState, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(model: &mut KnobState, ui: &mut Ui<'_, ()>) {
        ui.knob(
            "Gain",
            model,
            Style::default().size(64.0, 64.0).opacity(0.5),
        );
    }
}
fn pointer(id: u64, x: f32, y: f32, flags: u8) -> Vec<u8> {
    let mut bytes = b"IRUP\x01".to_vec();
    bytes.extend(id.to_le_bytes());
    bytes.extend(x.to_le_bytes());
    bytes.extend(y.to_le_bytes());
    bytes.push(flags);
    bytes
}
#[test]
fn custom_images_cross_the_wire_and_pointer_frames_change_the_model() {
    let mut app = WebApp::<Demo>::new(KnobState::new(0.0, 1.0, 0.5), Size::new(200.0, 200.0), 2);
    app.connect("one", "token").unwrap();
    let first = app.take_pending("one", "token").unwrap().unwrap();
    let frame = GraphicsFrame::decode(&first[4..]).unwrap();
    assert_eq!(frame.images.len(), 1);
    let image = &frame.images[0];
    let node = frame
        .frame
        .patch
        .upserts
        .iter()
        .find(|node| node.id == image.id)
        .unwrap();
    assert_eq!(node.style.opacity, 0.5);
    assert!(image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[3] == 0));
    assert!(image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[3] == 255));
    assert_eq!(
        (image.width, image.height, image.rgba.len()),
        (64, 64, 16384)
    );
    assert!(image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel != &image.rgba[..4]));
    assert_eq!(BrowserFrame::decode(&first[4..]).unwrap(), frame.frame);
    assert_eq!(Patch::decode(&first[4..]).unwrap(), frame.frame.patch);
    let mut view = LiveView::new();
    assert!(matches!(
        view.apply_wire_resync(&first[4..]).unwrap(),
        ApplyOutcome::Applied(_)
    ));
    assert!(view.html().contains("data:image/bmp;base64,Qk"));
    assert!(view.html().contains("opacity:0.5"));
    let previous = app.app().model.value;
    assert!(app
        .handle("one", "token", &pointer(image.id, f32::NAN, 0.0, 3))
        .is_err());
    assert!(app
        .handle("one", "token", &pointer(image.id, 65.0, 0.0, 3))
        .is_err());
    assert_eq!(app.app().model.value, previous);
    app.handle("one", "token", &pointer(image.id, 60.0, 32.0, 3))
        .unwrap();
    app.handle("one", "token", &pointer(image.id, 32.0, 60.0, 1))
        .unwrap();
    app.handle("one", "token", &pointer(image.id, 32.0, 60.0, 0))
        .unwrap();
    assert_ne!(app.app().model.value, previous);
    let changed = app.take_pending("one", "token").unwrap().unwrap();
    assert_ne!(
        GraphicsFrame::decode(&changed).unwrap().images,
        frame.images
    );
    view.apply_wire(&changed).unwrap();
    let html = view.html();
    let mut invalid = GraphicsFrame::decode(&changed).unwrap();
    invalid.frame.patch.seq = Some(view.expected_sequence().unwrap());
    invalid.images[0].id = u64::MAX;
    assert!(view.apply_wire(&invalid.encode(None)).is_err());
    assert_eq!(view.html(), html);
    for end in [0, 4, 5, 6, first.len() / 2, first.len() - 5] {
        assert!(GraphicsFrame::decode(&first[4..][..end.min(first.len() - 4)]).is_err());
    }
    let mut oversized = frame.clone();
    oversized.images[0].width = 1025;
    assert!(GraphicsFrame::decode(&oversized.encode(None)).is_err());
    let mut duplicate = frame.clone();
    duplicate.images.push(duplicate.images[0].clone());
    assert!(GraphicsFrame::decode(&duplicate.encode(None)).is_err());
}

#[test]
fn removing_captured_canvas_releases_ownership_to_another_client() {
    struct TwoCanvases;
    impl Program for TwoCanvases {
        type Model = (bool, KnobState, KnobState);
        type Msg = ();
        fn update(_: &mut Self::Model, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
            if model.0 {
                ui.knob("First", &mut model.1, Style::default().size(64.0, 64.0));
            }
            ui.knob("Second", &mut model.2, Style::default().size(64.0, 64.0));
        }
    }
    let knob = || KnobState::new(0.0, 1.0, 0.5);
    let mut app = WebApp::<TwoCanvases>::new((true, knob(), knob()), Size::new(200.0, 200.0), 2);
    app.connect("one", "").unwrap();
    app.connect("two", "").unwrap();
    let id = |app: &WebApp<TwoCanvases>, label: &str| {
        app.app()
            .accessibility_tree()
            .into_iter()
            .find(|node| node.label == label)
            .unwrap()
            .id
    };
    let first = id(&app, "First");
    app.handle("one", "", &pointer(first, 60.0, 32.0, 3))
        .unwrap();
    app.update(|app| app.model.0 = false);
    let second = id(&app, "Second");
    let before = app.app().model.2.value;
    app.handle("two", "", &pointer(second, 60.0, 32.0, 3))
        .unwrap();
    app.handle("two", "", &pointer(second, 32.0, 60.0, 1))
        .unwrap();
    app.handle("two", "", &pointer(second, 32.0, 60.0, 0))
        .unwrap();
    assert_ne!(app.app().model.2.value, before);
}

#[test]
fn oversized_semantic_label_is_rejected_before_delivery_is_consumed() {
    struct LongLabel;
    impl Program for LongLabel {
        type Model = (String, KnobState);
        type Msg = ();
        fn update(_: &mut Self::Model, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
            ui.knob(&model.0, &mut model.1, Style::default().size(64.0, 64.0));
        }
    }
    let mut app = WebApp::<LongLabel>::new(
        ("x".repeat(1024 * 1024 + 1), KnobState::new(0.0, 1.0, 0.5)),
        Size::new(100.0, 100.0),
        1,
    );
    app.connect("one", "token").unwrap();
    assert!(app.drain_pending("one", "token").is_err());
    app.update(|app| app.model.0 = "Valid".into());
    let bytes = app.drain_pending("one", "token").unwrap().unwrap();
    assert!(bytes.starts_with(b"IRUS"));
}

#[test]
fn plain_patch_removal_clears_semantics_and_canvas_images_before_identity_reuse() {
    let mut app = WebApp::<Demo>::new(KnobState::new(0.0, 1.0, 0.5), Size::new(100.0, 100.0), 1);
    app.connect("one", "token").unwrap();
    let bytes = app.take_pending("one", "token").unwrap().unwrap();
    let mut frame = GraphicsFrame::decode(&bytes[4..]).unwrap();
    let id = frame.images[0].id;
    frame
        .frame
        .controls
        .iter_mut()
        .find(|control| control.id == id)
        .unwrap()
        .flags |= irui_backend_web::controls::DISABLED;
    let node = frame
        .frame
        .patch
        .upserts
        .iter()
        .find(|node| node.id == id)
        .unwrap()
        .clone();
    let mut view = LiveView::new();
    view.apply_wire(&frame.encode(None)).unwrap();
    let mut remove = irui_backend_web::diff(&[], &[], (100.0, 100.0));
    remove.removes.push(id);
    view.apply_patch(&remove).unwrap();
    let mut add = irui_backend_web::diff(&[], &[], (100.0, 100.0));
    add.upserts.push(node);
    view.apply_patch(&add).unwrap();
    let html = view.html();
    assert!(!html.contains("data:image/bmp"));
    assert!(!html.contains("disabled"));
}

#[test]
fn owner_can_release_at_stale_coordinates_after_canvas_shrinks() {
    struct Resizable;
    impl Program for Resizable {
        type Model = (KnobState, f32);
        type Msg = ();
        fn update(_: &mut Self::Model, _: ()) -> Task<()> {
            Task::none()
        }
        fn view((knob, size): &mut Self::Model, ui: &mut Ui<'_, ()>) {
            ui.knob("Gain", knob, Style::default().size(*size, *size));
        }
    }
    let mut app = WebApp::<Resizable>::new(
        (KnobState::new(0.0, 1.0, 0.5), 64.0),
        Size::new(200.0, 200.0),
        2,
    );
    app.connect("one", "").unwrap();
    app.connect("two", "").unwrap();
    let id = app.app().custom_images().unwrap()[0].0;
    app.handle("one", "", &pointer(id, 60.0, 32.0, 3)).unwrap();
    app.update(|app| app.model.1 = 32.0);
    assert!(app.handle("two", "", &pointer(id, 60.0, 32.0, 0)).is_err());
    assert!(app.handle("one", "", &pointer(id, 60.0, 32.0, 1)).is_err());
    app.handle("one", "", &pointer(id, 60.0, 32.0, 0)).unwrap();
    app.handle("two", "", &pointer(id, 20.0, 16.0, 3)).unwrap();
}

#[test]
fn registered_image_widgets_transport_pixels_instead_of_local_asset_keys() {
    struct Picture;
    impl Program for Picture {
        type Model = ();
        type Msg = ();
        fn update(_: &mut (), _: ()) -> Task<()> {
            Task::none()
        }
        fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
            ui.image_with_alt(
                "local-logo",
                "Logo",
                Style::default().size(8.0, 8.0).min_width(16.0),
            );
            ui.column(Style::default().opacity(0.0), |ui| {
                ui.image("local-logo", Style::default().size(8.0, 8.0));
            });
            ui.image(
                "https://example.test/logo.png",
                Style::default().size(8.0, 8.0),
            );
        }
    }
    let mut app = WebApp::<Picture>::new((), Size::new(32.0, 32.0), 1);
    app.update(|app| {
        app.register_image(
            "local-logo",
            irui_core::render::ImageData::new(1, 1, vec![20, 180, 40, 255]).unwrap(),
        );
    });
    app.connect("one", "").unwrap();
    let bytes = app.take_pending("one", "").unwrap().unwrap();
    let frame = GraphicsFrame::decode(&bytes[4..]).unwrap();
    assert_eq!(frame.images.len(), 2);
    let logo = &frame.images[0];
    assert_eq!(logo.width, 16);
    assert_eq!(&logo.rgba[..4], &[0, 0, 0, 0]);
    assert_eq!(&logo.rgba[16..20], &[20, 180, 40, 255]);
    assert!(frame.images[1]
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|pixel| pixel == &[20, 180, 40, 255]));
    let nodes = &frame.frame.patch.upserts;
    let hidden_image = nodes
        .iter()
        .find(|node| node.id == frame.images[1].id)
        .unwrap();
    let parent = nodes
        .iter()
        .find(|node| Some(node.id) == hidden_image.parent)
        .unwrap();
    assert_eq!(parent.style.opacity, 0.0);
    assert_eq!(
        frame
            .frame
            .patch
            .upserts
            .iter()
            .find(|node| node.id == frame.images[0].id)
            .unwrap()
            .kind,
        irui_core::tree::Kind::Image
    );
    let mut view = LiveView::new();
    view.apply_wire(&bytes[4..]).unwrap();
    assert!(view.html().contains("data:image/bmp"));
    assert!(view
        .html()
        .contains("src=\"https://example.test/logo.png\""));
}

#[test]
fn large_and_numerous_canvases_fit_one_frame_without_changing_logical_geometry() {
    struct LargeScene;
    impl Program for LargeScene {
        type Model = Vec<KnobState>;
        type Msg = ();
        fn update(_: &mut Self::Model, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(knobs: &mut Self::Model, ui: &mut Ui<'_, ()>) {
            ui.column(Style::default(), |ui| {
                for (index, knob) in knobs.iter_mut().enumerate() {
                    let size = if index == 0 { 1400.0 } else { 24.0 };
                    ui.knob("Gain", knob, Style::default().size(size, size));
                }
            });
        }
    }
    let knobs = vec![KnobState::new(0.0, 1.0, 0.5); 65];
    let mut app = WebApp::<LargeScene>::new(knobs, Size::new(1450.0, 3100.0), 1);
    app.connect("one", "token").unwrap();
    let first = app.take_pending("one", "token").unwrap().unwrap();
    let frame = GraphicsFrame::decode(&first[4..]).unwrap();
    assert_eq!(frame.images.len(), 65);
    let big = &frame.images[0];
    let logical = frame
        .frame
        .patch
        .upserts
        .iter()
        .find(|node| node.id == big.id)
        .unwrap();
    assert_eq!(logical.rect.w, 1400.0);
    assert!(big.width < logical.rect.w as u32);
    assert!(
        frame
            .images
            .iter()
            .map(|image| image.rgba.len())
            .sum::<usize>()
            <= 4 * 262_144
    );
    app.handle("one", "token", &pointer(big.id, 1300.0, 700.0, 3))
        .unwrap();
    app.handle("one", "token", &pointer(big.id, 700.0, 1300.0, 1))
        .unwrap();
    app.handle("one", "token", &pointer(big.id, 700.0, 1300.0, 0))
        .unwrap();
    assert_ne!(app.app().model[0].value, 0.5);
}
