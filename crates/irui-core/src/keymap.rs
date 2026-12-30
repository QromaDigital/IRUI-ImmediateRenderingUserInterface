//! Application keyboard shortcut registry with scope-aware conflict detection.
//!
//! Pure `no_std + alloc` helper built on [`KeyModifiers`]. Apps register named
//! actions with a [`KeyBinding`] and an optional scope (`""` means global),
//! query conflicts at startup or after user rebinding, and format hints like
//! `"Ctrl+S"` / `"Cmd+S"` for menus and tooltips.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::core::KeyModifiers;

/// A keyboard shortcut chord (normalized key name + modifier flags).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyBinding {
    /// Normalized key name (e.g. `"S"`, `"Enter"`, `"F4"`).
    pub key: String,
    /// Required modifier flags.
    pub mods: KeyModifiers,
}

impl KeyBinding {
    /// Create a new binding, normalizing ASCII letters and common named keys.
    pub fn new(key: impl Into<String>, mods: KeyModifiers) -> Self {
        Self {
            key: normalize_key(&key.into()),
            mods,
        }
    }

    /// Parse a human-readable chord such as `"Ctrl+Shift+S"` or `"Cmd+K"`.
    pub fn parse(spec: &str) -> Option<Self> {
        let mut mods = KeyModifiers::NONE;
        let trimmed = spec.trim();
        let (spec, mut key): (&str, Option<&str>) = if trimmed == "+" {
            ("", Some("+"))
        } else if let Some(prefix) = trimmed.strip_suffix("++") {
            (prefix, Some("+"))
        } else {
            (trimmed, None)
        };
        for part in spec.split('+') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            if p.eq_ignore_ascii_case("ctrl") || p.eq_ignore_ascii_case("control") {
                mods.ctrl = true;
            } else if p.eq_ignore_ascii_case("alt")
                || p.eq_ignore_ascii_case("option")
                || p.eq_ignore_ascii_case("opt")
            {
                mods.alt = true;
            } else if p.eq_ignore_ascii_case("shift") {
                mods.shift = true;
            } else if p.eq_ignore_ascii_case("cmd")
                || p.eq_ignore_ascii_case("meta")
                || p.eq_ignore_ascii_case("super")
                || p.eq_ignore_ascii_case("win")
            {
                mods.meta = true;
            } else if key.is_none() {
                key = Some(p);
            } else {
                return None;
            }
        }
        Some(Self::new(key?, mods))
    }

    /// Format this binding for menus and tooltips.
    ///
    /// When `mac_style` is true, `meta` renders as `"Cmd+"` and `alt` as `"Opt+"`;
    /// otherwise `meta` renders as `"Super+"` and `alt` as `"Alt+"`.
    pub fn format(&self, mac_style: bool) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if self.mods.ctrl {
            parts.push("Ctrl");
        }
        if self.mods.alt {
            parts.push(if mac_style { "Opt" } else { "Alt" });
        }
        if self.mods.shift {
            parts.push("Shift");
        }
        if self.mods.meta {
            parts.push(if mac_style { "Cmd" } else { "Super" });
        }
        parts.push(&self.key);
        parts.join("+")
    }
}

fn normalize_key(raw: &str) -> String {
    let t = raw.trim();
    if (t.len() == 1 && t.is_ascii())
        || t.strip_prefix(['f', 'F']).is_some_and(|suffix| {
            suffix
                .parse::<u8>()
                .is_ok_and(|number| (1..=24).contains(&number))
        })
    {
        return t.to_ascii_uppercase();
    }
    const NAMED_KEYS: &[&str] = &[
        "Backspace",
        "Delete",
        "Down",
        "End",
        "Enter",
        "Escape",
        "Home",
        "Insert",
        "Left",
        "PageDown",
        "PageUp",
        "Right",
        "Space",
        "Tab",
        "Up",
    ];
    NAMED_KEYS
        .iter()
        .copied()
        .find(|key| key.eq_ignore_ascii_case(t))
        .unwrap_or(t)
        .to_string()
}

/// A single registered shortcut entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutEntry {
    /// Stable action identifier (e.g. `"file.save"`).
    pub id: String,
    /// Bound key chord.
    pub binding: KeyBinding,
    /// Human-readable description shown in command palettes or help sheets.
    pub label: String,
    /// Optional context scope; `""` means global.
    pub scope: String,
}

/// Describes two shortcuts whose bindings conflict in overlapping scopes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutConflict {
    /// The conflicting chord.
    pub binding: KeyBinding,
    /// Already-registered action id.
    pub existing_id: String,
    /// Newly added (or duplicate) action id.
    pub new_id: String,
    /// Effective scope where the conflict occurs (`""` for global).
    pub scope: String,
}

/// Registry of application shortcuts with conflict detection and hint formatting.
#[derive(Debug, Clone, Default)]
pub struct ShortcutRegistry {
    entries: Vec<ShortcutEntry>,
}

impl ShortcutRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// All registered entries in insertion order.
    pub fn entries(&self) -> &[ShortcutEntry] {
        &self.entries
    }

    /// Register a shortcut if it does not conflict with an existing entry in the
    /// same scope or global scope.
    pub fn register(
        &mut self,
        id: impl Into<String>,
        binding: KeyBinding,
        label: impl Into<String>,
        scope: impl Into<String>,
    ) -> Result<(), ShortcutConflict> {
        let id = id.into();
        let scope = scope.into();
        for e in &self.entries {
            if e.binding == binding && scopes_overlap(&e.scope, &scope) {
                return Err(ShortcutConflict {
                    binding,
                    existing_id: e.id.clone(),
                    new_id: id,
                    scope: if scope.is_empty() {
                        e.scope.clone()
                    } else {
                        scope
                    },
                });
            }
        }
        self.entries.push(ShortcutEntry {
            id,
            binding,
            label: label.into(),
            scope,
        });
        Ok(())
    }

    /// Remove the shortcut with `id`, returning true if one was removed.
    pub fn unregister(&mut self, id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        self.entries.len() != before
    }

    /// Find the active shortcut matching `binding`, preferring `active_scope`
    /// over global (`""`) entries.
    pub fn lookup(&self, binding: &KeyBinding, active_scope: &str) -> Option<&ShortcutEntry> {
        if !active_scope.is_empty() {
            if let Some(e) = self
                .entries
                .iter()
                .find(|e| e.scope == active_scope && e.binding == *binding)
            {
                return Some(e);
            }
        }
        self.entries
            .iter()
            .find(|e| e.scope.is_empty() && e.binding == *binding)
    }

    /// Format the shortcut hint for action `id`, if registered.
    pub fn hint(&self, id: &str, mac_style: bool) -> Option<String> {
        self.entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.binding.format(mac_style))
    }

    /// Return all conflicting shortcut pairs currently in the registry.
    pub fn conflicts(&self) -> Vec<ShortcutConflict> {
        let mut out = Vec::new();
        for i in 0..self.entries.len() {
            for j in (i + 1)..self.entries.len() {
                let a = &self.entries[i];
                let b = &self.entries[j];
                if a.binding == b.binding && scopes_overlap(&a.scope, &b.scope) {
                    out.push(ShortcutConflict {
                        binding: a.binding.clone(),
                        existing_id: a.id.clone(),
                        new_id: b.id.clone(),
                        scope: if b.scope.is_empty() {
                            a.scope.clone()
                        } else {
                            b.scope.clone()
                        },
                    });
                }
            }
        }
        out
    }
}

fn scopes_overlap(a: &str, b: &str) -> bool {
    a.is_empty() || b.is_empty() || a == b
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn parse_normalize_and_format() {
        let b = KeyBinding::parse("ctrl+shift+s").unwrap();
        assert_eq!(b.key, "S");
        assert_eq!(b.format(false), "Ctrl+Shift+S");
        let m = KeyBinding::parse("cmd+alt+k").unwrap();
        assert_eq!(m.format(true), "Opt+Cmd+K");
        assert_eq!(KeyBinding::parse(&m.format(true)), Some(m.clone()));
        assert_eq!(m.format(false), "Alt+Super+K");
        assert_eq!(KeyBinding::parse("Ctrl+f12"), KeyBinding::parse("ctrl+F12"));
        assert!(KeyBinding::parse("").is_none());
        assert!(KeyBinding::parse("Ctrl+A+B").is_none());
    }

    #[test]
    fn register_detects_conflicts_and_respects_scopes() {
        let mut reg = ShortcutRegistry::new();
        let save = KeyBinding::parse("Ctrl+S").unwrap();
        reg.register("file.save", save.clone(), "Save", "").unwrap();
        // Global conflict.
        let err = reg
            .register(
                "other.save",
                KeyBinding::parse("ctrl+s").unwrap(),
                "Dup",
                "editor",
            )
            .unwrap_err();
        assert_eq!(err.existing_id, "file.save");
        assert_eq!(err.new_id, "other.save");
        assert_eq!(err.scope, "editor");
        // Disjoint scopes do not conflict.
        let del = KeyBinding::parse("Delete").unwrap();
        reg.register("list.delete", del.clone(), "Delete item", "list")
            .unwrap();
        reg.register("canvas.delete", del.clone(), "Delete node", "canvas")
            .unwrap();
        let duplicate = KeyBinding::parse("delete").unwrap();
        assert!(reg
            .register("duplicate", duplicate, "Duplicate", "canvas")
            .is_err());
        assert_eq!(reg.lookup(&del, "list").unwrap().id, "list.delete");
        assert_eq!(reg.lookup(&del, "canvas").unwrap().id, "canvas.delete");
        assert!(reg.lookup(&del, "other").is_none());
        assert_eq!(reg.hint("file.save", false).as_deref(), Some("Ctrl+S"));
        assert!(reg.unregister("list.delete"));
        assert!(reg.lookup(&del, "list").is_none());
    }
}
