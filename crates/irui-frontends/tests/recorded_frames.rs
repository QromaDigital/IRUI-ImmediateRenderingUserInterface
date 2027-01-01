#![cfg(feature = "automation")]
use irui_core::{
    core::*,
    text_edit::{EditCommand, KeyMods},
};
use irui_frontends::{recorder::*, ui::*};

#[test]
fn exact_input_frames_roundtrip_combined_actions_and_every_supported_field() {
    let input = FrameInput {
        mouse: Some(Point::new(12.0, 44.0)),
        click_edge: true,
        right_click: true,
        middle_click: true,
        click_count: 3,
        mouse_down: true,
        scroll_x: 2.0,
        scroll_y: 3.0,
        text: "日本語".into(),
        backspace: true,
        paste: Some("a'b".into()),
        ime_composition: Some("é".into()),
        ime_cursor: Some(2),
        ime_commit: Some("é".into()),
        key: Some(KeyAction::Left),
        key_repeat: true,
        mods: KeyMods {
            shift: true,
            word: true,
        },
        shortcut_mods: KeyModifiers::CTRL,
        shortcut_key: Some('s'),
        function_key: Some(5),
        command: Some(EditCommand::SelectAll),
        access_click: Some(u64::MAX - 1),
        access_value: Some((
            7,
            AccessValue::Scroll {
                forward: true,
                page: false,
            },
        )),
    };
    let mut recorder = SessionRecorder::new();
    recorder.record(RecordedStep::Frame {
        input: Box::new(input.clone()),
    });
    let json: serde_json::Value = serde_json::from_str(&recorder.to_trace_json()).unwrap();
    assert_eq!(decode_frame(&json[0]["frame"]).unwrap(), input);
    assert_eq!(recorder.steps()[0].native_input().unwrap(), input);
    assert!(recorder.to_rust_test("exact").contains("key_repeat:true"));
    assert!(recorder.to_yaml_flow().contains("a''b"));
    let mut malformed = json[0]["frame"].clone();
    malformed["key"] = serde_json::json!("NotAKey");
    assert!(decode_frame(&malformed).is_err());
    malformed = json[0]["frame"].clone();
    malformed["extra"] = true.into();
    assert!(decode_frame(&malformed).is_err());
    malformed = json[0]["frame"].clone();
    malformed["scroll_x"] = serde_json::json!(1e100);
    assert!(decode_frame(&malformed).is_err());
}

#[test]
fn exact_frames_preserve_accessibility_number_bits() {
    let values = [
        0.009999999999999998,
        1.0000000000000002,
        f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::MAX,
    ];
    let mut recorder = SessionRecorder::new();
    for number in values {
        recorder.record(RecordedStep::Frame {
            input: Box::new(FrameInput {
                access_value: Some((7, AccessValue::Number(number))),
                ..Default::default()
            }),
        });
    }

    let events: Vec<serde_json::Value> = serde_json::from_str(&recorder.to_trace_json()).unwrap();
    assert_eq!(events.len(), values.len());
    for (event, number) in events.iter().zip(values) {
        let input = decode_frame(&event["frame"]).unwrap();
        let Some((7, AccessValue::Number(decoded))) = input.access_value else {
            panic!("expected a numeric accessibility value for node 7");
        };
        assert_eq!(
            decoded.to_bits(),
            number.to_bits(),
            "round trip for {number:e}"
        );
    }
}
