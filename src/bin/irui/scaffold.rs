//! Project scaffolding for `irui new`.

use serde_json::json;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Template {
    Immediate,
    Elm,
    Dashboard,
    Tui,
}

impl Template {
    fn parse(s: &str) -> Result<Self, String> {
        match s {
            "immediate" => Ok(Self::Immediate),
            "elm" => Ok(Self::Elm),
            "dashboard" => Ok(Self::Dashboard),
            "tui" => Ok(Self::Tui),
            other => Err(format!(
                "unknown template {other:?}; expected immediate, elm, dashboard, or tui"
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Immediate => "immediate",
            Self::Elm => "elm",
            Self::Dashboard => "dashboard",
            Self::Tui => "tui",
        }
    }
}

fn validate_package_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err("package name must be 1..=64 ASCII characters".into());
    }
    let bytes = name.as_bytes();
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return Err(format!(
            "invalid package name {name:?}: must start with an ASCII letter or '_'"
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
    {
        return Err(format!(
            "invalid package name {name:?}: only ASCII letters, digits, '-' and '_' are allowed"
        ));
    }
    Ok(())
}

fn toml_path(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let s = resolved.to_string_lossy();
    let normalized = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!("//{unc}")
    } else if let Some(stripped) = s.strip_prefix(r"\\?\") {
        stripped.to_owned()
    } else {
        s.into_owned()
    };
    normalized.replace('\\', "/").replace('"', "\\\"")
}

/// Copies `[patch.crates-io]` from a local IRUI checkout's Cargo.toml,
/// rewriting relative `path = "..."` entries to absolute paths so offline
/// local builds resolve cleanly.
fn extract_local_patches(irui_dir: &Path) -> Option<String> {
    let manifest = fs::read_to_string(irui_dir.join("Cargo.toml")).ok()?;
    let mut in_patch = false;
    let mut lines = Vec::new();
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if trimmed == "[patch.crates-io]" {
                in_patch = true;
                continue;
            } else if in_patch {
                break;
            }
        }
        if !in_patch || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rewritten) = rewrite_relative_patch_line(line, irui_dir) {
            lines.push(rewritten);
        } else {
            lines.push(line.to_owned());
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(format!("\n[patch.crates-io]\n{}\n", lines.join("\n")))
    }
}

fn rewrite_relative_patch_line(line: &str, base: &Path) -> Option<String> {
    let marker = "path = \"";
    let start = line.find(marker)?;
    let val_start = start + marker.len();
    let rest = &line[val_start..];
    let end = rest.find('"')?;
    let rel = &rest[..end];
    let p = Path::new(rel);
    if p.is_absolute() {
        return None;
    }
    let abs = toml_path(&base.join(p));
    Some(format!("{}{}{}", &line[..val_start], abs, &rest[end..]))
}

fn cargo_toml(name: &str, template: Template, irui_path: Option<&Path>, updatable: bool) -> String {
    let dep = match (template, irui_path, updatable) {
        (Template::Tui, Some(p), false) => format!(
            "irui = {{ path = \"{}\", default-features = false, features = [\"tui\"] }}",
            toml_path(p)
        ),
        (Template::Tui, None, false) => format!(
            "irui = {{ version = \"{}\", default-features = false, features = [\"tui\"] }}",
            irui::VERSION
        ),
        (Template::Tui, Some(p), true) => format!(
            "irui = {{ path = \"{}\", default-features = false, features = [\"tui\", \"autoupdate-http\"] }}",
            toml_path(p)
        ),
        (Template::Tui, None, true) => format!(
            "irui = {{ version = \"{}\", default-features = false, features = [\"tui\", \"autoupdate-http\"] }}",
            irui::VERSION
        ),
        (_, Some(p), false) => format!("irui = {{ path = \"{}\" }}", toml_path(p)),
        (_, None, false) => format!("irui = \"{}\"", irui::VERSION),
        (_, Some(p), true) => format!(
            "irui = {{ path = \"{}\", features = [\"autoupdate-http\", \"autoupdate-delta\"] }}",
            toml_path(p)
        ),
        (_, None, true) => format!(
            "irui = {{ version = \"{}\", features = [\"autoupdate-http\", \"autoupdate-delta\"] }}",
            irui::VERSION
        ),
    };
    let patch_block = if template == Template::Tui {
        String::new()
    } else {
        irui_path
            .and_then(extract_local_patches)
            .unwrap_or_default()
    };
    let bundle_block = if updatable {
        let id_slug = name.replace('_', "-");
        format!(
            "\n[package.metadata.irui-bundle]\nidentifier = \"com.example.{id_slug}\"\nproduct-name = \"{name}\"\nformats = [\"nsis\", \"deb\", \"rpm\", \"appimage\", \"app\", \"dmg\"]\n\n[package.metadata.irui-bundle.update]\n# Generate with: irui-bundle keygen --out ~/.irui-keys\npubkey = \"REPLACE_WITH_IRUI_BUNDLE_KEYGEN_OUTPUT\"\nendpoint = \"https://example.com/feed/{{channel}}/{{target}}.json\"\nchannels = [\"stable\", \"beta\", \"nightly\"]\n"
        )
    } else {
        String::new()
    };
    format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dep}\n{bundle_block}{patch_block}"
    )
}

fn main_rs(name: &str, template: Template) -> String {
    match template {
        Template::Immediate => format!(
            r#"use irui::prelude::*;

#[derive(Default)]
struct State {{
    name: String,
    count: i32,
}}

fn view(state: &mut State, ui: &mut Ui<'_, NoMsg>) {{
    CentralPanel::default().show(ui, |ui| {{
        ui.heading("{name}");
        ui.horizontal(|ui| {{
            ui.label("Name:");
            ui.add(TextEdit::singleline(&mut state.name).hint_text("Type your name"));
        }});
        ui.horizontal(|ui| {{
            if ui.button("Increment") {{
                state.count += 1;
            }}
            ui.label(format!("Count: {{}}", state.count));
        }});
        ScrollArea::vertical().show(ui, |ui| {{
            for i in 0..state.count.max(1) {{
                ui.label(format!("Entry #{{}}", i + 1));
            }}
        }});
    }});
}}

fn build_app() -> ImmediateApplication<State, fn(&mut State, &mut Ui<'_, NoMsg>)> {{
    irui::app(State::default(), view as fn(&mut State, &mut Ui<'_, NoMsg>))
        .title("{name}")
        .window_size((520.0, 360.0))
}}

fn main() -> Result<(), Box<dyn std::error::Error>> {{
    build_app().run()
}}

#[cfg(test)]
mod tests {{
    use super::*;

    #[test]
    fn increment_button_updates_count() {{
        let mut h = build_app().into_harness();
        assert!(h.click_text("Increment"));
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.state().count, 1);
    }}
}}
"#
        ),
        Template::Elm => format!(
            r#"use irui::prelude::*;
use irui::widget::{{button, text}};

#[derive(Debug, Clone)]
enum Message {{
    Increment,
    Decrement,
    ToggleTheme,
}}

#[derive(Default)]
struct State {{
    count: i64,
    light: bool,
}}

fn update(state: &mut State, msg: Message) {{
    match msg {{
        Message::Increment => state.count += 1,
        Message::Decrement => state.count -= 1,
        Message::ToggleTheme => state.light = !state.light,
    }}
}}

fn view(state: &State, ui: &mut Ui<'_, Message>) {{
    CentralPanel::default().show(ui, |ui| {{
        ui.heading("{name}");
        ui.add(text(state.count).size(42.0));
        ui.horizontal(|ui| {{
            ui.add(button("-").on_press(Message::Decrement));
            ui.add(button("+").on_press(Message::Increment));
            ui.add(button("Toggle Theme").on_press(Message::ToggleTheme));
        }});
    }});
}}

fn build_app() -> Application<State, Message, fn(&mut State, Message), fn(&State, &mut Ui<'_, Message>)> {{
    irui::application(State::default, update as fn(&mut State, Message), view as fn(&State, &mut Ui<'_, Message>))
        .title("{name}")
        .window_size((420.0, 260.0))
        .theme_fn(|s| if s.light {{ Theme::light() }} else {{ Theme::dark() }})
        .subscription(|_| Subscription::none())
}}

fn main() -> Result<(), Box<dyn std::error::Error>> {{
    build_app().run()
}}

#[cfg(test)]
mod tests {{
    use super::*;

    #[test]
    fn elm_counter_increments_and_decrements() {{
        let mut h = build_app().into_harness();
        assert!(h.click_text("+"));
        assert!(h.click_text("+"));
        assert!(h.click_text("-"));
        assert_eq!(h.app.model.state().count, 1);
    }}
}}
"#
        ),
        Template::Dashboard => format!(
            r#"use irui::prelude::*;

struct Item {{
    id: usize,
    name: String,
    status: &'static str,
}}

struct State {{
    items: Vec<Item>,
    table: TableState,
    filter: String,
    light: bool,
    status_line: String,
}}

impl Default for State {{
    fn default() -> Self {{
        let items = (1..=500)
            .map(|id| Item {{
                id,
                name: format!("Service-{{id:04}}"),
                status: if id % 7 == 0 {{ "Degraded" }} else {{ "Healthy" }},
            }})
            .collect();
        Self {{
            items,
            table: TableState::new(),
            filter: String::new(),
            light: false,
            status_line: "Ready".into(),
        }}
    }}
}}

fn view(state: &mut State, ui: &mut Ui<'_, NoMsg>) {{
    TopBottomPanel::top("toolbar").show(ui, |ui| {{
        ui.heading("{name}");
        ui.add(TextEdit::singleline(&mut state.filter).hint_text("Filter..."));
        if ui
            .add(Button::new(if state.light {{ "Dark" }} else {{ "Light" }}))
            .on_hover_text(ui, "Switch color theme")
            .clicked()
        {{
            state.light = !state.light;
            ui.set_theme(if state.light {{ Theme::light() }} else {{ Theme::dark() }});
        }}
    }});

    ui.fill_row(|ui| {{
        SidePanel::left("sidebar")
            .default_width(200.0)
            .resizable(true)
            .show(ui, |ui| {{
                ui.label("Navigation");
                ui.separator();
                ui.label(format!("Total items: {{}}", state.items.len()));
            }});

        CentralPanel::default().show(ui, |ui| {{
            let filter = state.filter.to_ascii_lowercase();
            let indices: Vec<usize> = state
                .items
                .iter()
                .enumerate()
                .filter(|(_, it)| filter.is_empty() || it.name.to_ascii_lowercase().contains(&filter))
                .map(|(i, _)| i)
                .collect();

            SplitPane::horizontal("main-split")
                .default_ratio(0.68)
                .show_mut(
                    ui,
                    state,
                    |state, ui| {{
                        let resp = Table::new("services")
                            .columns([
                                Column::initial(72.0).header("ID").sortable(true),
                                Column::remainder().header("Service").sortable(true),
                                Column::fixed(100.0).header("Status").sortable(true),
                            ])
                            .show(ui, &mut state.table, indices.len(), |row_idx, row| {{
                                let item = &state.items[indices[row_idx]];
                                row.cell(|ui| ui.label(item.id.to_string()));
                                row.cell(|ui| ui.label(&item.name));
                                row.cell(|ui| ui.label(item.status));
                            }});
                        if let Some((col, order)) = resp.sort_changed {{
                            state.items.sort_by(|a, b| {{
                                let cmp = match col {{
                                    0 => a.id.cmp(&b.id),
                                    1 => a.name.cmp(&b.name),
                                    _ => a.status.cmp(b.status),
                                }};
                                if order == SortOrder::Descending {{ cmp.reverse() }} else {{ cmp }}
                            }});
                        }}
                        resp.row_context_menu(ui, |row_idx, ui| {{
                            if ui.menu_item("Inspect row") {{
                                if let Some(&idx) = indices.get(row_idx) {{
                                    state.status_line = format!("Inspected {{}}", state.items[idx].name);
                                }}
                            }}
                        }});
                    }},
                    |state, ui| {{
                        ScrollArea::vertical().show(ui, |ui| {{
                            ui.heading("Inspector");
                            if let Some(sel) = state.table.selected().and_then(|r| indices.get(r)) {{
                                let item = &state.items[*sel];
                                ui.label(format!("Name: {{}}", item.name));
                                ui.label(format!("Status: {{}}", item.status));
                            }} else {{
                                ui.label("Select a row to inspect details.");
                            }}
                        }});
                    }},
                );
        }});
    }});

    TopBottomPanel::bottom("status").show(ui, |ui| {{
        ui.label(&state.status_line);
    }});
}}

fn build_app() -> ImmediateApplication<State, fn(&mut State, &mut Ui<'_, NoMsg>)> {{
    irui::app(State::default(), view as fn(&mut State, &mut Ui<'_, NoMsg>))
        .title("{name}")
        .window_size((960.0, 620.0))
}}

fn main() -> Result<(), Box<dyn std::error::Error>> {{
    build_app().run()
}}

#[cfg(test)]
mod tests {{
    use super::*;

    #[test]
    fn dashboard_renders_and_sorts() {{
        let mut h = build_app().into_harness();
        h.frame(&FrameInput::default());
        assert!(h.click_text("ID"));
        assert!(h.app.model.state().table.sort().is_some());
    }}
}}
"#
        ),
        Template::Tui => format!(
            r#"use irui::prelude::*;

fn view(count: &mut i32, ui: &mut Ui<'_, NoMsg>) {{
    ui.column(Style::default().padding_all(8.0).gap(4.0), |ui| {{
        ui.label(format!("{name} (Ctrl+C to quit)"));
        ui.label(format!("Count: {{count}}"));
        if ui.add(Button::new("Increment").focusable(true)).clicked() {{
            *count += 1;
        }}
    }});
}}

fn build_app() -> ImmediateApplication<i32, fn(&mut i32, &mut Ui<'_, NoMsg>)> {{
    irui::app(0_i32, view as fn(&mut i32, &mut Ui<'_, NoMsg>))
        .title("{name}")
        .window_size((320.0, 160.0))
}}

fn main() -> Result<(), Box<dyn std::error::Error>> {{
    build_app().run_tui()
}}

#[cfg(test)]
mod tests {{
    use super::*;

    #[test]
    fn tui_counter_works_headlessly() {{
        let mut h = build_app().into_harness();
        assert!(h.click_text("Increment"));
        h.frame(&FrameInput::default());
        assert_eq!(*h.app.model.state(), 1);
    }}
}}
"#
        ),
    }
}

pub(super) fn run(args: &[OsString]) -> Result<(), (u8, String)> {
    let mut name: Option<String> = None;
    let mut template = Template::Immediate;
    let mut target_dir: Option<PathBuf> = None;
    let mut irui_path: Option<PathBuf> = None;
    let mut updatable = false;
    let mut as_json = false;

    let mut i = 0;
    while i < args.len() {
        let a = args[i]
            .to_str()
            .ok_or_else(|| (2, "arguments to `new` must be valid UTF-8".into()))?;
        match a {
            "--template" | "-t" => {
                i += 1;
                let v = args
                    .get(i)
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| (2, "--template requires a value".into()))?;
                template = Template::parse(v).map_err(|e| (2, e))?;
            }
            "--path" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| (2, "--path requires a directory".into()))?;
                target_dir = Some(PathBuf::from(v));
            }
            "--irui-path" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| (2, "--irui-path requires a directory".into()))?;
                irui_path = Some(PathBuf::from(v));
            }
            "--updatable" => updatable = true,
            "--json" => as_json = true,
            flag if flag.starts_with('-') => {
                return Err((2, format!("unexpected option {flag:?} for `irui new`")));
            }
            pos => {
                if name.replace(pos.to_owned()).is_some() {
                    return Err((2, "`irui new` accepts only one project name".into()));
                }
            }
        }
        i += 1;
    }

    let name = name.ok_or_else(|| (2, "`irui new` requires a project name".into()))?;
    validate_package_name(&name).map_err(|e| (2, e))?;

    let dir = target_dir.unwrap_or_else(|| PathBuf::from(&name));
    if dir.exists() {
        let is_non_empty = fs::read_dir(&dir)
            .map_err(|e| (1, format!("reading {}: {e}", dir.display())))?
            .next()
            .is_some();
        if is_non_empty {
            return Err((
                1,
                format!(
                    "destination directory {} already exists and is not empty",
                    dir.display()
                ),
            ));
        }
    }

    let src_dir = dir.join("src");
    fs::create_dir_all(&src_dir)
        .map_err(|e| (1, format!("creating {}: {e}", src_dir.display())))?;

    let cargo_path = dir.join("Cargo.toml");
    let main_path = src_dir.join("main.rs");
    let gitignore_path = dir.join(".gitignore");

    for (path, contents) in [
        (
            &cargo_path,
            cargo_toml(&name, template, irui_path.as_deref(), updatable),
        ),
        (&main_path, main_rs(&name, template)),
        (&gitignore_path, "/target\n".to_owned()),
    ] {
        fs::File::create_new(path)
            .and_then(|mut file| file.write_all(contents.as_bytes()))
            .map_err(|e| (1, format!("writing {}: {e}", path.display())))?;
    }

    let mut out = io::stdout().lock();
    if as_json {
        let payload = json!({
            "name": name,
            "template": template.as_str(),
            "dir": dir.to_string_lossy(),
            "files": ["Cargo.toml", "src/main.rs", ".gitignore"],
        });
        writeln!(out, "{payload}").map_err(|e| (1, e.to_string()))?;
    } else {
        writeln!(
            out,
            "Created IRUI project `{name}` (template: {}) in {}\n\nNext steps:\n  cd {}\n  cargo test\n  cargo run",
            template.as_str(),
            dir.display(),
            dir.display()
        )
        .map_err(|e| (1, e.to_string()))?;
    }
    Ok(())
}
