//! Browser-only semantic envelope around the backwards-compatible arena patch.
use crate::{put_uvarint, Cursor, DecodeError, Patch};
use alloc::{string::String, vec::Vec};
use irui_core::tree::AccessRole;

/// The control ignores browser input.
pub const DISABLED: u16 = 1;
/// The control participates in keyboard focus traversal.
pub const FOCUSABLE: u16 = 2;
/// A checkbox represents mixed values.
pub const MIXED: u16 = 4;
/// The field obscures its value; raw text is never transported.
pub const PASSWORD: u16 = 8;
/// The password model is empty.
pub const PASSWORD_EMPTY: u16 = 16;
/// The control shows its associated content.
pub const EXPANDED: u16 = 1 << 5;
/// The control hides its associated content.
pub const COLLAPSED: u16 = 1 << 6;
/// The control is selected.
pub const SELECTED: u16 = 1 << 7;
/// The selectable control is not selected.
pub const UNSELECTED: u16 = 1 << 8;
/// The field failed validation.
pub const INVALID: u16 = 1 << 9;
/// The field requires a value.
pub const REQUIRED: u16 = 1 << 10;
/// Announce content changes politely.
pub const LIVE_POLITE: u16 = 1 << 11;
/// Announce content changes immediately.
pub const LIVE_ASSERTIVE: u16 = 1 << 12;

const LEGACY_FLAGS: u16 = DISABLED | FOCUSABLE | MIXED | PASSWORD | PASSWORD_EMPTY;
const SEMANTIC_FLAGS: u16 = EXPANDED
    | COLLAPSED
    | SELECTED
    | UNSELECTED
    | INVALID
    | REQUIRED
    | LIVE_POLITE
    | LIVE_ASSERTIVE
    | RADIO_GROUP;

/// A container explicitly groups descendant radio buttons for LiveView.
pub const RADIO_GROUP: u16 = 1 << 13;

/// An editable field accepts line breaks even when its value is empty.
pub const MULTILINE: u16 = 1 << 14;

/// A dialog that owns the current modal interaction scope.
pub const MODAL: u16 = 1 << 15;

/// Maximum UTF-8 byte length of a semantic label or text value, shared with the browser.
pub const MAX_CONTROL_STRING_BYTES: usize = 1024 * 1024;

const ROLES: [AccessRole; 21] = [
    AccessRole::Button,
    AccessRole::CheckBox,
    AccessRole::RadioButton,
    AccessRole::Switch,
    AccessRole::ComboBox,
    AccessRole::Tab,
    AccessRole::Menu,
    AccessRole::MenuItem,
    AccessRole::Dialog,
    AccessRole::Heading,
    AccessRole::Link,
    AccessRole::List,
    AccessRole::Tree,
    AccessRole::Table,
    AccessRole::Slider,
    AccessRole::TextInput,
    AccessRole::ProgressBar,
    AccessRole::Text,
    AccessRole::Generic,
    AccessRole::TabList,
    AccessRole::TabPanel,
];

/// ARIA role spelling for a control's semantic role.
pub fn role_name(role: AccessRole) -> Option<&'static str> {
    Some(match role {
        AccessRole::Button => "button",
        AccessRole::CheckBox => "checkbox",
        AccessRole::RadioButton => "radio",
        AccessRole::Switch => "switch",
        AccessRole::ComboBox => "combobox",
        AccessRole::Tab => "tab",
        AccessRole::TabList => "tablist",
        AccessRole::TabPanel => "tabpanel",
        AccessRole::Menu => "menu",
        AccessRole::MenuItem => "menuitem",
        AccessRole::Dialog => "dialog",
        AccessRole::Heading => "heading",
        AccessRole::Link => "link",
        AccessRole::List => "list",
        AccessRole::Tree => "tree",
        AccessRole::Table => "table",
        AccessRole::Slider => "slider",
        AccessRole::TextInput => "textbox",
        AccessRole::ProgressBar => "progressbar",
        AccessRole::Text | AccessRole::Generic => return None,
    })
}

/// Actual accessibility semantics, independent of a widget's layout node kind.
#[derive(Debug, Clone, PartialEq)]
pub struct ControlState {
    /// Stable node identity.
    pub id: u64,
    /// Accessible role.
    pub role: AccessRole,
    /// Accessible name.
    pub label: String,
    /// Bitwise union of this module's control flags.
    pub flags: u16,
    /// Modal owning this detached floating layer, when applicable.
    pub modal_owner: Option<u64>,
    /// Checked state when applicable.
    pub checked: Option<bool>,
    /// Current value in the displayed numeric domain.
    pub value: Option<f64>,
    /// Minimum, maximum and increment, when bounded.
    pub range: Option<(f64, f64, f64)>,
    /// Raw ordinary text, including an empty value. Always None for passwords.
    pub text: Option<String>,
}

/// A complete semantic snapshot paired with an incremental arena patch.
#[derive(Debug, Clone, PartialEq)]
pub struct BrowserFrame {
    /// Incremental arena changes, with normal sequence numbering.
    pub patch: Patch,
    /// Current controls, including states whose changes do not alter layout.
    pub controls: Vec<ControlState>,
}

fn string(out: &mut Vec<u8>, text: &str) {
    put_uvarint(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}
fn optional<T>(out: &mut Vec<u8>, value: Option<T>, put: impl FnOnce(&mut Vec<u8>, T)) {
    out.push(u8::from(value.is_some()));
    if let Some(value) = value {
        put(out, value);
    }
}
fn number(c: &mut Cursor<'_>) -> Result<f64, DecodeError> {
    let value = f64::from_le_bytes(c.bytes(8)?.try_into().unwrap());
    if value.is_finite() {
        Ok(value)
    } else {
        Err(DecodeError::InvalidData("non-finite control value"))
    }
}
impl BrowserFrame {
    /// Encode an embedded IRUI patch followed by a complete control snapshot.
    pub fn encode(&self) -> Vec<u8> {
        self.encode_with_password_ack(None)
    }

    /// Encode a semantic frame with the recipient's optional password edit acknowledgement.
    /// Modal scope metadata uses v5. Frames without it retain older encodings.
    pub fn encode_with_password_ack(&self, ack: Option<u64>) -> Vec<u8> {
        let patch = self.patch.encode();
        let mut out = b"IRUF".to_vec();
        let extended = self
            .controls
            .iter()
            .any(|control| control.flags & SEMANTIC_FLAGS != 0);
        let needs_v4 = self.controls.iter().any(|control| {
            control.flags & MULTILINE != 0
                || matches!(control.role, AccessRole::TabList | AccessRole::TabPanel)
        });
        let needs_v5 = self
            .controls
            .iter()
            .any(|control| control.flags & MODAL != 0 || control.modal_owner.is_some());
        out.push(if needs_v5 {
            5
        } else if needs_v4 {
            4
        } else if extended {
            3
        } else if ack.is_some() {
            2
        } else {
            1
        });
        if extended || needs_v4 || needs_v5 {
            out.push(u8::from(ack.is_some()));
        }
        if let Some(ack) = ack {
            out.extend_from_slice(&ack.to_le_bytes());
        }
        put_uvarint(&mut out, patch.len() as u64);
        out.extend(patch);
        put_uvarint(&mut out, self.controls.len() as u64);
        for control in &self.controls {
            out.extend_from_slice(&control.id.to_le_bytes());
            out.push(
                ROLES
                    .iter()
                    .position(|role| *role == control.role)
                    .expect("all roles are mapped") as u8,
            );
            string(&mut out, &control.label);
            out.extend_from_slice(&control.flags.to_le_bytes());
            if needs_v5 {
                optional(&mut out, control.modal_owner, |out, id| {
                    out.extend_from_slice(&id.to_le_bytes());
                });
            }
            optional(&mut out, control.checked, |out, value| {
                out.push(u8::from(value))
            });
            optional(&mut out, control.value, |out, value| {
                out.extend_from_slice(&value.to_le_bytes())
            });
            optional(&mut out, control.range, |out, (min, max, step)| {
                for value in [min, max, step] {
                    out.extend_from_slice(&value.to_le_bytes());
                }
            });
            optional(
                &mut out,
                control
                    .text
                    .as_deref()
                    .filter(|_| control.flags & PASSWORD == 0),
                string,
            );
        }
        out
    }
    /// Decode a bounded semantic frame. Legacy raw IRUI patches remain accepted.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.starts_with(b"IRUG") {
            return Ok(crate::graphics::GraphicsFrame::decode(bytes)?.frame);
        }
        if !bytes.starts_with(b"IRUF") {
            return Ok(Self {
                patch: Patch::decode(bytes)?,
                controls: Vec::new(),
            });
        }
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(DecodeError::InvalidData("browser frame exceeds 4 MiB"));
        }
        let mut c = Cursor { bytes, pos: 0 };
        let version = c.header(b"IRUF", &[1, 2, 3, 4, 5])?;
        if version == 2 || (version >= 3 && c.bool("password acknowledgement present")?) {
            c.u64()?; // Acknowledgements are only used by the browser editor.
        }
        let length = usize::try_from(c.uvarint()?).map_err(|_| DecodeError::Truncated)?;
        let bytes = c.bytes(length)?;
        if !bytes.starts_with(b"IRUI") {
            return Err(DecodeError::BadMagic);
        }
        let patch = Patch::decode(bytes)?;
        let count = c.uvarint()?;
        if count > 4096 {
            return Err(DecodeError::InvalidData("control budget exceeded"));
        }
        let mut controls = Vec::new();
        let mut ids = alloc::collections::BTreeSet::new();
        for _ in 0..count {
            let id = c.u64()?;
            if !ids.insert(id) {
                return Err(DecodeError::InvalidData("duplicate control identity"));
            }
            let role = c.tag(
                if version >= 4 { &ROLES } else { &ROLES[..19] },
                "control role",
            )?;
            let label = c.bounded_string(MAX_CONTROL_STRING_BYTES)?;
            let flags = u16::from_le_bytes(c.bytes(2)?.try_into().unwrap());
            let allowed = LEGACY_FLAGS
                | if version >= 3 { SEMANTIC_FLAGS } else { 0 }
                | if version >= 4 { MULTILINE } else { 0 }
                | if version >= 5 { MODAL } else { 0 };
            if flags & !allowed != 0
                || (flags & MODAL != 0 && role != AccessRole::Dialog)
                || (flags & MULTILINE != 0
                    && (role != AccessRole::TextInput || flags & PASSWORD != 0))
                || [
                    EXPANDED | COLLAPSED,
                    SELECTED | UNSELECTED,
                    LIVE_POLITE | LIVE_ASSERTIVE,
                ]
                .into_iter()
                .any(|pair| flags & pair == pair)
            {
                return Err(DecodeError::InvalidData("control flags"));
            }
            let modal_owner = if version >= 5 {
                c.opt("modal owner", |c| c.u64())?
            } else {
                None
            };
            let checked = c.opt("checked option", |c| c.bool("checked"))?;
            let value = c.opt("value option", number)?;
            let range = c.opt("range option", |c| Ok((number(c)?, number(c)?, number(c)?)))?;
            if range.is_some_and(|(min, max, step)| min > max || step <= 0.0) {
                return Err(DecodeError::InvalidData("control range"));
            }
            let text = c.opt("text option", |c| {
                c.bounded_string(MAX_CONTROL_STRING_BYTES)
            })?;
            if flags & PASSWORD != 0 && text.is_some() {
                return Err(DecodeError::InvalidData(
                    "password text must not be transported",
                ));
            }
            controls.push(ControlState {
                id,
                role,
                label,
                flags,
                modal_owner,
                checked,
                value,
                range,
                text,
            });
        }
        c.eof()?;
        Ok(Self { patch, controls })
    }
}
