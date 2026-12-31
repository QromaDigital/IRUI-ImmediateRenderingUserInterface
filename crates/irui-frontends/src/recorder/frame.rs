use super::*;
#[cfg(feature = "automation")]
use irui_core::{
    core::*,
    text_edit::{EditCommand, KeyMods},
};

pub(super) fn write_frame_json(out: &mut String, input: &FrameInput) {
    out.push_str("{\"frame\":{");
    if let Some(mouse) = input.mouse {
        let _ = write!(out, "\"mouse\":[{},{}],", fin(mouse.x), fin(mouse.y));
    } else {
        out.push_str("\"mouse\":null,");
    }
    let _=write!(out,"\"click_edge\":{},\"right_click\":{},\"middle_click\":{},\"click_count\":{},\"mouse_down\":{},\"scroll_x\":{},\"scroll_y\":{},\"backspace\":{},\"key_repeat\":{},",
        input.click_edge,input.right_click,input.middle_click,input.click_count,input.mouse_down,fin(input.scroll_x),fin(input.scroll_y),input.backspace,input.key_repeat);
    for (name, value) in [
        ("text", Some(input.text.as_str())),
        ("paste", input.paste.as_deref()),
        ("ime_composition", input.ime_composition.as_deref()),
        ("ime_commit", input.ime_commit.as_deref()),
    ] {
        let _ = write!(out, "\"{name}\":");
        if let Some(text) = value {
            out.push('"');
            write_json_escaped(out, text);
            out.push('"');
        } else {
            out.push_str("null");
        }
        out.push(',');
    }
    let cursor = input
        .ime_cursor
        .map_or("null".into(), |value| value.to_string());
    let function = input
        .function_key
        .map_or("null".into(), |value| value.to_string());
    let key = input
        .key
        .map_or("null".into(), |value| format!("\"{value:?}\""));
    let command = input
        .command
        .map_or("null".into(), |value| format!("\"{value:?}\""));
    let _=write!(out,"\"ime_cursor\":{cursor},\"function_key\":{function},\"key\":{key},\"command\":{command},\"mods\":[{},{}],\"shortcut_mods\":[{},{},{},{}],\"shortcut_key\":",input.mods.shift,input.mods.word,input.shortcut_mods.ctrl,input.shortcut_mods.alt,input.shortcut_mods.shift,input.shortcut_mods.meta);
    if let Some(key) = input.shortcut_key {
        out.push('"');
        write_json_escaped(out, &key.to_string());
        out.push('"');
    } else {
        out.push_str("null");
    }
    out.push(',');
    if let Some(id) = input.access_click {
        let _ = write!(out, "\"access_click\":\"{id}\",");
    } else {
        out.push_str("\"access_click\":null,");
    }
    if let Some((id, value)) = &input.access_value {
        let mut json = String::new();
        RecordedStep::AccessValue {
            id: *id,
            value: value.clone(),
        }
        .write_native_json(&mut json);
        out.push_str(&json[1..json.len() - 1]);
    } else {
        out.push_str("\"access_value\":null");
    }
    out.push_str("}}");
}

pub(super) fn rust_frame(input: &FrameInput) -> String {
    let mouse = input.mouse.map_or("None".into(), |point| {
        format!(
            "Some(irui::Point::new({:?},{:?}))",
            fin(point.x),
            fin(point.y)
        )
    });
    let string = |text: &Option<String>| {
        text.as_ref()
            .map_or("None".into(), |text| format!("Some({text:?}.into())"))
    };
    let key = input.key.map_or("None".into(), |key| {
        format!("Some(irui::KeyAction::{key:?})")
    });
    let command = input.command.map_or("None".into(), |command| {
        format!("Some(irui::EditCommand::{command:?})")
    });
    let access = input
        .access_value
        .as_ref()
        .map_or("None".into(), |(id, value)| {
            let value = match value {
                AccessValue::Text(text) => format!("Text({text:?}.into())"),
                _ => format!("{value:?}"),
            };
            format!("Some(({id},irui::ui::AccessValue::{value}))")
        });
    format!("irui::FrameInput {{ mouse: {mouse},click_edge:{},right_click:{},middle_click:{},click_count:{},mouse_down:{},scroll_x:{:?},scroll_y:{:?},text:{:?}.into(),backspace:{},paste:{},ime_composition:{},ime_cursor:{:?},ime_commit:{},key:{key},key_repeat:{},mods:irui::KeyMods{{shift:{},word:{}}},shortcut_mods:irui::KeyModifiers{{ctrl:{},alt:{},shift:{},meta:{}}},shortcut_key:{:?},function_key:{:?},command:{command},access_click:{:?},access_value:{access} }}",
        input.click_edge,input.right_click,input.middle_click,input.click_count,input.mouse_down,fin(input.scroll_x),fin(input.scroll_y),input.text,input.backspace,string(&input.paste),string(&input.ime_composition),input.ime_cursor,string(&input.ime_commit),input.key_repeat,input.mods.shift,input.mods.word,input.shortcut_mods.ctrl,input.shortcut_mods.alt,input.shortcut_mods.shift,input.shortcut_mods.meta,input.shortcut_key,input.function_key,input.access_click)
}

/// Decode an exact recorder frame. Rejects unknown fields, invalid enum names,
/// non-finite coordinates and oversized strings instead of partially replaying.
#[cfg(feature = "automation")]
pub fn decode_frame(value: &serde_json::Value) -> Result<FrameInput, String> {
    let object = value.as_object().ok_or("frame must be an object")?;
    const KEYS: [&str; 23] = [
        "mouse",
        "click_edge",
        "right_click",
        "middle_click",
        "click_count",
        "mouse_down",
        "scroll_x",
        "scroll_y",
        "text",
        "backspace",
        "paste",
        "ime_composition",
        "ime_cursor",
        "ime_commit",
        "key",
        "key_repeat",
        "mods",
        "shortcut_mods",
        "shortcut_key",
        "function_key",
        "command",
        "access_click",
        "access_value",
    ];
    if object.len() != KEYS.len() || object.keys().any(|key| !KEYS.contains(&key.as_str())) {
        return Err("frame fields do not match recorder schema".into());
    }
    let boolean = |key: &str| {
        object[key]
            .as_bool()
            .ok_or_else(|| format!("invalid {key}"))
    };
    let number = |value: &serde_json::Value| -> Result<f32, String> {
        let value = value.as_f64().ok_or("expected finite number")? as f32;
        if value.is_finite() {
            Ok(value)
        } else {
            Err("coordinate outside finite f32 range".into())
        }
    };
    let text = |key: &str| -> Result<Option<String>, String> {
        if object[key].is_null() {
            Ok(None)
        } else {
            let text = object[key]
                .as_str()
                .filter(|text| text.len() <= MAX_FRAME_STRING_BYTES)
                .ok_or_else(|| format!("invalid or oversized {key}"))?;
            Ok(Some(text.into()))
        }
    };
    let mut input = FrameInput {
        click_edge: boolean("click_edge")?,
        right_click: boolean("right_click")?,
        middle_click: boolean("middle_click")?,
        mouse_down: boolean("mouse_down")?,
        backspace: boolean("backspace")?,
        key_repeat: boolean("key_repeat")?,
        scroll_x: number(&object["scroll_x"])?,
        scroll_y: number(&object["scroll_y"])?,
        text: text("text")?.ok_or("text is null")?,
        paste: text("paste")?,
        ime_composition: text("ime_composition")?,
        ime_commit: text("ime_commit")?,
        ..Default::default()
    };
    input.click_count = object["click_count"]
        .as_u64()
        .and_then(|value| u8::try_from(value).ok())
        .ok_or("invalid click count")?;
    if !object["mouse"].is_null() {
        let pair = object["mouse"]
            .as_array()
            .filter(|pair| pair.len() == 2)
            .ok_or("invalid mouse")?;
        input.mouse = Some(Point::new(number(&pair[0])?, number(&pair[1])?));
    }
    if !object["ime_cursor"].is_null() {
        input.ime_cursor = Some(
            object["ime_cursor"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or("invalid IME cursor")?,
        );
    }
    let mods = object["mods"]
        .as_array()
        .filter(|value| value.len() == 2)
        .ok_or("invalid modifiers")?;
    input.mods = KeyMods {
        shift: mods[0].as_bool().ok_or("invalid shift")?,
        word: mods[1].as_bool().ok_or("invalid word modifier")?,
    };
    let mods = object["shortcut_mods"]
        .as_array()
        .filter(|value| value.len() == 4)
        .ok_or("invalid shortcut modifiers")?;
    input.shortcut_mods = KeyModifiers {
        ctrl: mods[0].as_bool().ok_or("invalid ctrl")?,
        alt: mods[1].as_bool().ok_or("invalid alt")?,
        shift: mods[2].as_bool().ok_or("invalid shift")?,
        meta: mods[3].as_bool().ok_or("invalid meta")?,
    };
    input.key = match text("key")?.as_deref() {
        None => None,
        Some(key) => Some(match key {
            "Left" => KeyAction::Left,
            "Right" => KeyAction::Right,
            "Home" => KeyAction::Home,
            "End" => KeyAction::End,
            "Delete" => KeyAction::Delete,
            "Tab" => KeyAction::Tab,
            "BackTab" => KeyAction::BackTab,
            "Enter" => KeyAction::Enter,
            "Space" => KeyAction::Space,
            "PageUp" => KeyAction::PageUp,
            "PageDown" => KeyAction::PageDown,
            "Up" => KeyAction::Up,
            "Down" => KeyAction::Down,
            "Escape" => KeyAction::Escape,
            _ => return Err("unknown frame key".into()),
        }),
    };
    input.command = match text("command")?.as_deref() {
        None => None,
        Some(command) => Some(match command {
            "SelectAll" => EditCommand::SelectAll,
            "Copy" => EditCommand::Copy,
            "Cut" => EditCommand::Cut,
            "Undo" => EditCommand::Undo,
            "Redo" => EditCommand::Redo,
            _ => return Err("unknown editing command".into()),
        }),
    };
    if let Some(key) = text("shortcut_key")? {
        let mut chars = key.chars();
        input.shortcut_key = chars.next();
        if input.shortcut_key.is_none() || chars.next().is_some() {
            return Err("shortcut key must be one character".into());
        }
    }
    if !object["function_key"].is_null() {
        input.function_key = Some(
            object["function_key"]
                .as_u64()
                .filter(|value| (1..=12).contains(value))
                .ok_or("invalid function key")? as u8,
        );
    }
    let id = |value: &serde_json::Value| {
        value
            .as_str()
            .and_then(|id| id.parse::<u64>().ok())
            .ok_or_else(|| "invalid node identity".to_owned())
    };
    if !object["access_click"].is_null() {
        input.access_click = Some(id(&object["access_click"])?);
    }
    if !object["access_value"].is_null() {
        let access = object["access_value"]
            .as_object()
            .filter(|value| value.len() == 2)
            .ok_or("invalid accessible value")?;
        let target = id(access.get("id").ok_or("missing accessible identity")?)?;
        let value = if let Some(text) = access.get("text") {
            AccessValue::Text(
                text.as_str()
                    .filter(|text| text.len() <= MAX_FRAME_STRING_BYTES)
                    .ok_or("invalid accessible text")?
                    .into(),
            )
        } else if let Some(number) = access.get("number") {
            AccessValue::Number(
                number
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .ok_or("invalid accessible number")?,
            )
        } else if let Some(expanded) = access.get("expanded") {
            AccessValue::Expanded(expanded.as_bool().ok_or("invalid expanded state")?)
        } else if let Some(scroll) = access.get("scroll") {
            let values = scroll
                .as_object()
                .filter(|values| values.len() == 2)
                .ok_or("invalid scroll action")?;
            AccessValue::Scroll {
                forward: values
                    .get("forward")
                    .and_then(|value| value.as_bool())
                    .ok_or("invalid scroll direction")?,
                page: values
                    .get("page")
                    .and_then(|value| value.as_bool())
                    .ok_or("invalid scroll page")?,
            }
        } else {
            return Err("unknown accessible value".into());
        };
        input.access_value = Some((target, value));
    }
    Ok(input)
}
