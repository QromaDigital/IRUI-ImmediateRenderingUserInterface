//! Wire compatibility corpus and corruption-rejection sweep for
//! `irui-backend-web` (List 2 Section C).

use irui_backend_web::liveview::{decode_events, encode_events, ClientEvent, ClientKey};
use irui_backend_web::{DecodeError, Patch, WIRE_VERSION};
use irui_core::core::{Align, Color, Direction, Justify, Rect, Style};
use irui_core::tree::{Kind, NodeSnapshot};

fn all_kinds() -> [Kind; 9] {
    [
        Kind::Container,
        Kind::Label,
        Kind::Button,
        Kind::TextInput,
        Kind::Checkbox,
        Kind::Slider,
        Kind::Progress,
        Kind::Image,
        Kind::Custom,
    ]
}

#[test]
fn round_trips_every_kind_direction_align_and_justify() {
    let mut upserts = Vec::new();
    for (i, &kind) in all_kinds().iter().enumerate() {
        let style = Style {
            direction: if i % 2 == 0 {
                Direction::Row
            } else {
                Direction::Column
            },
            align: [Align::Start, Align::Center, Align::End, Align::Stretch][i % 4],
            justify: [
                Justify::Start,
                Justify::Center,
                Justify::End,
                Justify::SpaceBetween,
            ][i % 4],
            bg: Some(Color::rgba(10, 20, 30, 255)),
            border: Some(Color::rgba(200, 210, 220, 255)),
            width: Some(120.0 + i as f32),
            height: Some(32.0),
            grid_cols: Some(i + 1),
            clip: i == 0,
            ..Style::default()
        };
        upserts.push(NodeSnapshot {
            id: i as u64 + 1,
            parent: (i > 0).then_some(1),
            sibling_index: i,
            kind,
            text: format!("node-{i}-é"),
            rect: Rect::new(0.0, i as f32 * 40.0, 120.0, 32.0),
            style,
            value: 0.25 * (i as f64),
            checked: i % 2 == 1,
        });
    }
    let patch = Patch {
        seq: Some(99),
        viewport: Some((800.0, 600.0)),
        damage: vec![Rect::new(0.0, 0.0, 800.0, 600.0)],
        removes: vec![1000, 1001],
        upserts,
    };
    let wire = patch.encode();
    assert_eq!(wire[4], WIRE_VERSION);
    let decoded = Patch::decode(&wire).expect("valid v4 patch");
    assert_eq!(decoded, patch);
}

#[test]
fn decodes_frozen_v1_empty_patch() {
    let v1_empty = b"IRUI\x01\x00\x00\x00\x00";
    let decoded = Patch::decode(v1_empty).expect("v1 empty patch must remain readable");
    assert_eq!(decoded.seq, None);
    assert_eq!(decoded.viewport, None);
    assert!(decoded.is_empty());
}

#[test]
fn rejects_every_prefix_truncation_and_trailing_byte() {
    let patch = Patch {
        seq: Some(7),
        viewport: Some((320.0, 240.0)),
        damage: vec![Rect::new(1.0, 2.0, 3.0, 4.0)],
        removes: vec![42],
        upserts: vec![NodeSnapshot {
            id: 1,
            parent: None,
            sibling_index: 0,
            kind: Kind::Button,
            text: "OK".into(),
            rect: Rect::new(0.0, 0.0, 40.0, 20.0),
            style: Style::default(),
            value: 0.0,
            checked: false,
        }],
    };
    let wire = patch.encode();
    for cut in 0..wire.len() {
        assert!(
            Patch::decode(&wire[..cut]).is_err(),
            "truncation at {cut} must fail"
        );
    }
    let mut extended = wire;
    extended.push(0x00);
    assert_eq!(
        Patch::decode(&extended),
        Err(DecodeError::InvalidData("trailing bytes"))
    );
}

#[test]
fn event_wire_round_trips_every_key_variant() {
    let keys = [
        ClientKey::Left,
        ClientKey::Right,
        ClientKey::Home,
        ClientKey::End,
        ClientKey::Delete,
        ClientKey::Backspace,
        ClientKey::Enter,
        ClientKey::Tab,
        ClientKey::BackTab,
        ClientKey::Space,
        ClientKey::PageUp,
        ClientKey::PageDown,
        ClientKey::Up,
        ClientKey::Down,
        ClientKey::Escape,
    ];
    let events: Vec<ClientEvent> = keys
        .iter()
        .map(|&key| ClientEvent::Key { node: Some(1), key })
        .collect();
    let wire = encode_events(&events);
    assert_eq!(decode_events(&wire).unwrap(), events);
}

#[test]
fn v3_preserves_text_styles_and_v2_nodes_remain_readable() {
    let node = NodeSnapshot {
        id: 1,
        parent: None,
        sibling_index: 0,
        kind: Kind::Label,
        text: "styled".into(),
        rect: Rect::new(0.0, 0.0, 80.0, 20.0),
        value: 0.0,
        checked: false,
        style: Style::default()
            .bold()
            .italic()
            .underline()
            .strikethrough()
            .max_lines(2)
            .line_height(1.5),
    };
    let patch = Patch {
        seq: None,
        viewport: None,
        damage: vec![],
        removes: vec![],
        upserts: vec![node],
    };
    let wire = patch.encode();
    assert_eq!(wire[4], 3);
    assert_eq!(Patch::decode(&wire).unwrap(), patch);
    let mut v2 = wire[..wire.len() - 5].to_vec();
    v2[4] = 2;
    let old = Patch::decode(&v2).unwrap();
    assert_eq!(old.upserts[0].style.text, Default::default());
    let mut view = irui_backend_web::liveview::LiveView::new();
    view.apply_wire(&wire).unwrap();
    let html = view.html();
    for expected in [
        "font-weight:700",
        "font-style:italic",
        "underline",
        "line-through",
        "line-height:1.5",
        "-webkit-line-clamp:2",
    ] {
        assert!(html.contains(expected), "{expected}: {html}");
    }
}
