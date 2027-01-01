#![cfg(all(feature = "tiny-skia", feature = "vello-cpu"))]
use irui_backend_cpu::{tiny_skia_backend::TinySkiaDevice, vello_backend::VelloCpuDevice};
use irui_core::{core::*, render::*, tree::Damage};
use std::rc::Rc;

#[test]
fn alternative_devices_render_images_clips_shapes_and_emphasis_like_the_reference() {
    let mut interner = Interner::new();
    let image = interner.get_or_intern("fixture-image");
    let text = interner.get_or_intern("Bold italic");
    let mut images = ImageStore::default();
    images.insert(
        image_key("fixture-image"),
        ImageData::new(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        )
        .unwrap(),
    );
    let items = [
        DisplayItem::PushClip {
            rect: Rect::new(2.0, 2.0, 60.0, 34.0),
        },
        DisplayItem::Shadow {
            rect: Rect::new(5.0, 5.0, 30.0, 20.0),
            radius: 4.0,
            blur: 3.0,
            color: Color::rgba(0, 0, 0, 130),
        },
        DisplayItem::Rect {
            rect: Rect::new(5.0, 5.0, 30.0, 20.0),
            radius: 5.0,
            border: Some(Color::WHITE),
            color: Color::rgb(40, 90, 140),
        },
        DisplayItem::Image {
            rect: Rect::new(12.0, 10.0, 20.0, 20.0),
            path: image,
            radius: 4.0,
            opacity: 210,
        },
        DisplayItem::PushClip {
            rect: Rect::new(8.0, 8.0, 48.0, 20.0),
        },
        DisplayItem::Line {
            a: Point::new(3.0, 3.0),
            b: Point::new(60.0, 34.0),
            width: 2.0,
            color: Color::WHITE,
        },
        DisplayItem::Text(TextItem {
            origin: Point::new(4.0, 14.0),
            text,
            size: 14.0,
            color: Color::rgba(240, 240, 240, 160),
            bold: true,
            italic: true,
        }),
        DisplayItem::PopClip,
        DisplayItem::Border {
            rect: Rect::new(4.0, 4.0, 45.0, 28.0),
            radius: 5.0,
            width: 2.0,
            color: Color::WHITE,
        },
        DisplayItem::PopClip,
    ];
    let clear = Color::rgb(12, 22, 32);
    let system: Rc<dyn TextSystem> = Rc::new(DefaultTextSystem);
    let mut reference = CpuRenderer::new(64, 40, clear);
    let mut damage = Damage::default();
    damage.add(Rect::new(0.0, 0.0, 64.0, 40.0));
    reference.render_with_assets(&items, &interner, &damage, Some(&*system), Some(&images));
    let mut tiny = TinySkiaDevice::new(64, 40);
    let mut vello = VelloCpuDevice::new(64, 40);
    tiny.set_text_system(Some(system.clone()));
    vello.set_text_system(Some(system));
    for device in [
        &mut tiny as &mut dyn GpuDevice,
        &mut vello as &mut dyn GpuDevice,
    ] {
        device.set_clear(clear);
        device.sync_images(&images);
        device.draw(&[], &items, &interner);
    }
    assert_eq!(tiny.framebuffer_argb(), reference.fb);
    assert_eq!(vello.framebuffer_argb(), reference.fb);
    assert_eq!(reference.fb[0], clear.to_argb());
    assert!(reference.fb.iter().any(|&pixel| pixel != clear.to_argb()));
}

#[test]
fn tiny_skia_complex_fallback_preserves_pixels_outside_damage() {
    let interner = Interner::new();
    let scene = |color| {
        [
            DisplayItem::PushClip {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
            },
            DisplayItem::Rect {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
                color,
                radius: 0.0,
                border: None,
            },
            DisplayItem::PopClip,
        ]
    };
    let mut device = TinySkiaDevice::new(20, 20);
    device.draw(&[], &scene(Color::rgb(180, 20, 20)), &interner);
    let before = device.framebuffer_argb();
    device.render_damage(
        &scene(Color::rgb(20, 20, 180)),
        &interner,
        &[Rect::new(4.0, 4.0, 8.0, 8.0)],
    );
    let after = device.framebuffer_argb();
    for y in 0..20 {
        for x in 0..20 {
            let expected = if (4..12).contains(&x) && (4..12).contains(&y) {
                Color::rgb(20, 20, 180).to_argb()
            } else {
                before[y * 20 + x]
            };
            assert_eq!(after[y * 20 + x], expected, "pixel {x},{y}");
        }
    }
}
