use super::{doctor, mcp, remote, replay, scaffold};
use irui::{automation, App, Button, FrameInput, Program, Size, Style, Task, Ui};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "usage: irui <command>

  new <name> [options]        Scaffold a new IRUI project (--template immediate|elm|dashboard|tui,
                              --path <dir>, --irui-path <path>, --updatable, --json)
  doctor [--json]             Check Rust toolchain, compiled features, and GPU readiness
  version [--json]            Print the IRUI version
  features [--json]           List the compiled features
  inspect [--json]            Inspect the built-in counter scene without writing a file
  inspect --attach <addr> [--json] Inspect a running app started with IRUI_AUTOMATION=1
  inspect --trace <trace.json> Replay a trace; print its accessibility tree without rendering
  tree [--attach <addr>] [--json] Print the accessibility tree (built-in demo or running app)
    [--label <text> [--role <role>]] List exact matches with their ancestry
  screenshot --attach <addr> <out.png|out.ppm> [--json] Capture a screenshot from a running app
  click --attach <addr> (<x> <y> | --label <text> | --node <id>) Send a click
  focus --attach <addr> (--label <text> | --node <id>) Move focus
  hover --attach <addr> <x> <y> Hover a point
  scroll --attach <addr> <dy> [<x> <y>] Scroll by dy pixels
  type --attach <addr> <text> Type text into the focused input
  paste --attach <addr> <text> Paste text into the focused input
  key --attach <addr> <key>   Press a named key
  render [--json] [--] [path] Write the counter scene (default: irui.ppm)
  replay <trace.json> <new-image> Replay the built-in counter; print its accessibility tree as JSON
  mcp [--attach <addr>]       Run the MCP server over stdio; --attach drives a running
                              app started with IRUI_AUTOMATION=1 (prints its address)
  completions <shell>         Print shell completions (bash, zsh, fish, powershell)
  -h, --help                  Show this help
  -V, --version               Alias for version

Use a .png output path with the png-output Cargo feature.

Replay trace: a JSON array of up to 256 events (64 KiB maximum).
Events: {\"click\":[x,y]} in viewport pixels, {\"key\":\"Tab\"} (also BackTab, Enter, Space, Escape),
or {\"frame\":{...}} from a session recorder JSON trace.";

pub(super) const VIEWPORT: Size = Size { w: 400.0, h: 300.0 };

pub(super) struct CounterApp;
impl Program for CounterApp {
    type Model = i32;
    type Msg = ();
    fn update(_: &mut i32, _: ()) -> Task<Self::Msg> {
        Task::none()
    }
    fn view(m: &mut i32, ui: &mut Ui<'_, ()>) {
        ui.column(Style::default().padding_all(16.0).gap(8.0), |ui| {
            ui.label_fmt(format_args!("count: {m}"));
            if ui.add(Button::new("+").focusable(true)).clicked() {
                *m += 1;
            }
        });
    }
}

pub(super) fn demo_app(render: bool) -> App<CounterApp> {
    let mut app = App::<CounterApp>::new(0, if render { VIEWPORT } else { Size::ZERO });
    app.viewport = VIEWPORT;
    app.frame(&FrameInput::default());
    app
}
pub(super) fn version() -> String {
    format!("irui {}", irui::VERSION)
}
pub(super) fn features() -> String {
    irui::compiled_features().join(", ")
}
pub(super) fn version_json() -> Value {
    json!({"name": "irui", "version": irui::VERSION})
}
pub(super) fn features_json() -> Value {
    json!({"features": irui::compiled_features()})
}
pub(super) fn stats_line(app: &App<CounterApp>) -> String {
    let s = &app.stats;
    format!(
        "nodes={} items={} batches={} frames={} skipped_frames={}",
        s.nodes_total, s.items_total, s.batches_total, s.frames, s.skipped_frames
    )
}
pub(super) fn stats_json(app: &App<CounterApp>) -> Value {
    let s = &app.stats;
    json!({"nodes": s.nodes_total, "items": s.items_total, "batches": s.batches_total, "frames": s.frames, "skippedFrames": s.skipped_frames})
}
pub(super) fn scene_texts(app: &App<CounterApp>) -> String {
    format!("{}\n---\n{}", app.scene_texts().join("\n"), stats_line(app))
}
pub(super) fn inspect_json(app: &App<CounterApp>) -> Value {
    json!({"scene": "counter", "width": app.viewport.w as u32, "height": app.viewport.h as u32, "texts": app.scene_texts(), "stats": stats_json(app)})
}

pub(super) fn write_image<P: Program>(app: &App<P>, path: &Path, new_only: bool) -> io::Result<()> {
    let is_png = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    if is_png && !cfg!(feature = "png-output") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "PNG requires the png-output Cargo feature",
        ));
    }
    let mut file = BufWriter::new(if new_only {
        File::create_new(path)?
    } else {
        File::create(path)?
    });
    let r = &app.renderer;
    let write_rows = |out: &mut dyn Write| -> io::Result<()> {
        let mut row = Vec::with_capacity(r.w as usize * 3);
        for px in r.fb.chunks_exact(r.w as usize) {
            row.clear();
            for p in px {
                row.extend_from_slice(&p.to_be_bytes()[1..]);
            }
            out.write_all(&row)?;
        }
        Ok(())
    };
    #[cfg(feature = "png-output")]
    if is_png {
        let mut enc = png::Encoder::new(&mut file, r.w, r.h);
        enc.set_color(png::ColorType::Rgb);
        let mut png = enc.write_header().map_err(io::Error::other)?;
        let mut stream = png.stream_writer().map_err(io::Error::other)?;
        write_rows(&mut stream)?;
        stream.finish().map_err(io::Error::other)?;
        png.finish().map_err(io::Error::other)?;
        return file.flush();
    }
    write!(file, "P6\n{} {}\n255\n", r.w, r.h)?;
    write_rows(&mut file)?;
    file.flush()
}

fn json_option(args: &[OsString]) -> Result<bool, String> {
    match args {
        [] => Ok(false),
        [flag] if flag == "--json" => Ok(true),
        _ => Err("expected only the optional --json flag".into()),
    }
}

fn render_options(args: &[OsString]) -> Result<(bool, &str), String> {
    let (mut json, mut literal, mut path) = (false, false, None);
    for arg in args {
        if !literal && arg == "--" {
            literal = true;
        } else if !literal && arg == "--json" && !json {
            json = true;
        } else if !literal && arg.to_str().is_some_and(|a| a.starts_with('-')) {
            return Err(format!(
                "unexpected render option {arg:?}; use -- before a dash-prefixed path"
            ));
        } else {
            let a = arg.to_str().ok_or("the render path must be valid UTF-8")?;
            if path.replace(a).is_some() {
                return Err("render accepts only one output path".into());
            }
        }
    }
    Ok((json, path.unwrap_or("irui.ppm")))
}

fn output(msg: impl std::fmt::Display) -> Result<(), (u8, String)> {
    writeln!(io::stdout().lock(), "{msg}").map_err(|e| (1, e.to_string()))
}

fn write_rgb_image(path: &Path, w: u32, h: u32, rgb: &[u8]) -> io::Result<()> {
    let expected = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "image dimensions overflow"))?;
    if rgb.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "expected {expected} RGB bytes for {w}x{h}, got {}",
                rgb.len()
            ),
        ));
    }
    let extension = path.extension().unwrap_or_default();
    let is_png = extension.eq_ignore_ascii_case("png");
    if !is_png && !extension.eq_ignore_ascii_case("ppm") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "screenshot output must end in .png or .ppm",
        ));
    }
    if is_png && !cfg!(feature = "png-output") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "PNG requires the png-output Cargo feature",
        ));
    }
    let mut file = BufWriter::new(File::create_new(path)?);
    #[cfg(feature = "png-output")]
    if is_png {
        let mut enc = png::Encoder::new(&mut file, w, h);
        enc.set_color(png::ColorType::Rgb);
        let mut writer = enc.write_header().map_err(io::Error::other)?;
        writer.write_image_data(rgb).map_err(io::Error::other)?;
        writer.finish().map_err(io::Error::other)?;
        return file.flush();
    }
    write!(file, "P6\n{w} {h}\n255\n")?;
    file.write_all(rgb)?;
    file.flush()
}

fn format_tree_text(nodes: &[Value]) -> String {
    let mut children: HashMap<Option<&str>, Vec<&Value>> = HashMap::new();
    for node in nodes {
        let parent = node["parent"].as_str();
        children.entry(parent).or_default().push(node);
    }
    fn walk<'a>(
        parent: Option<&'a str>,
        depth: usize,
        children: &HashMap<Option<&'a str>, Vec<&'a Value>>,
        visited: &mut HashSet<&'a str>,
        out: &mut String,
    ) {
        if depth > 128 {
            return;
        }
        let Some(list) = children.get(&parent) else {
            return;
        };
        for node in list {
            if let Some(id) = node["id"].as_str() {
                if !visited.insert(id) {
                    continue;
                }
            }
            for _ in 0..depth {
                out.push_str("  ");
            }
            let role = node["role"].as_str().unwrap_or("Generic");
            let label = node["label"].as_str().unwrap_or("");
            let r = &node["rect"];
            let (x, y, w, h) = if let Some(arr) = r.as_array() {
                (
                    arr.first().and_then(Value::as_f64).unwrap_or(0.0),
                    arr.get(1).and_then(Value::as_f64).unwrap_or(0.0),
                    arr.get(2).and_then(Value::as_f64).unwrap_or(0.0),
                    arr.get(3).and_then(Value::as_f64).unwrap_or(0.0),
                )
            } else {
                (
                    r["x"].as_f64().unwrap_or(0.0),
                    r["y"].as_f64().unwrap_or(0.0),
                    r["w"].as_f64().unwrap_or(0.0),
                    r["h"].as_f64().unwrap_or(0.0),
                )
            };
            let mut flags = Vec::new();
            if node["focused"].as_bool() == Some(true) {
                flags.push("focused");
            }
            if node["disabled"].as_bool() == Some(true) {
                flags.push("disabled");
            }
            let suffix = if flags.is_empty() {
                String::new()
            } else {
                format!(" ({})", flags.join(", "))
            };
            if label.is_empty() {
                out.push_str(&format!("{role} [{x:.0},{y:.0} {w:.0}x{h:.0}]{suffix}\n"));
            } else {
                out.push_str(&format!(
                    "{role} {label:?} [{x:.0},{y:.0} {w:.0}x{h:.0}]{suffix}\n"
                ));
            }
            if let Some(id) = node["id"].as_str() {
                walk(Some(id), depth + 1, children, visited, out);
            }
        }
    }
    let mut out = String::new();
    let mut visited = HashSet::new();
    walk(None, 0, &children, &mut visited, &mut out);
    out.trim_end().to_owned()
}

fn inspect_attached(addr: &str, as_json: bool) -> Result<(), (u8, String)> {
    let mut conn = remote::Remote::connect(addr).map_err(|e| (1, e))?;
    let info = conn.command(&json!({"cmd": "info"})).map_err(|e| (1, e))?;
    let texts = conn.command(&json!({"cmd": "texts"})).map_err(|e| (1, e))?;
    let stats = conn.command(&json!({"cmd": "stats"})).map_err(|e| (1, e))?;
    if as_json {
        output(json!({
            "addr": conn.addr.to_string(),
            "info": info,
            "texts": texts["texts"],
            "stats": stats,
        }))
    } else {
        let vp = &info["viewport"];
        let (vw, vh) = if let Some(arr) = vp.as_array() {
            (
                arr.first().and_then(Value::as_f64).unwrap_or(0.0) as u32,
                arr.get(1).and_then(Value::as_f64).unwrap_or(0.0) as u32,
            )
        } else {
            (
                vp["w"].as_f64().unwrap_or(0.0) as u32,
                vp["h"].as_f64().unwrap_or(0.0) as u32,
            )
        };
        let text_lines: Vec<&str> = texts["texts"]
            .as_array()
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        let nodes = stats["nodesTotal"]
            .as_u64()
            .or_else(|| stats["nodes"].as_u64())
            .unwrap_or(0);
        let items = stats["itemsTotal"]
            .as_u64()
            .or_else(|| stats["items"].as_u64())
            .unwrap_or(0);
        let batches = stats["batchesTotal"]
            .as_u64()
            .or_else(|| stats["batches"].as_u64())
            .unwrap_or(0);
        output(format!(
            "attached: {} ({vw}x{vh})\n{}\n---\nframes={} skipped_frames={} nodes={nodes} items={items} batches={batches}",
            conn.addr,
            text_lines.join("\n"),
            stats["frames"].as_u64().unwrap_or(0),
            stats["skippedFrames"].as_u64().unwrap_or(0),
        ))
    }
}

pub(super) const ACCESS_ROLES: [&str; 6] = [
    "button",
    "slider",
    "textInput",
    "progressBar",
    "text",
    "generic",
];

/// Filter the existing tree response on the client, so older attached apps
/// need no new wire command. Ancestry contains accessibility nodes only.
pub(super) fn find_widgets(tree: &Value, label: &str, role: Option<&str>) -> Value {
    let nodes = tree["nodes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let by_id: HashMap<_, _> = nodes
        .iter()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let nodes: Vec<_> = nodes
        .iter()
        .filter(|n| n["label"] == label && role.is_none_or(|r| n["role"] == r))
        .map(|n| {
            let mut ancestors = Vec::new();
            let mut visited = HashSet::new();
            let mut parent = n["parent"].as_str();
            while let Some(id) = parent.filter(|id| visited.insert(*id)) {
                let Some(p) = by_id.get(id) else {
                    break;
                };
                ancestors.push(json!({"id": id, "role": p["role"], "label": p["label"]}));
                parent = p["parent"].as_str();
            }
            ancestors.reverse();
            let mut n = n.clone();
            n["ancestors"] = json!(ancestors);
            n
        })
        .collect();
    json!({"ok": true, "nodes": nodes})
}

pub(super) fn format_matches(result: &Value) -> String {
    if result["nodes"].as_array().is_some_and(Vec::is_empty) {
        return "No matching widgets.".into();
    }
    // The filtered output must include paths even when their nodes don't match.
    serde_json::to_string_pretty(&result["nodes"]).expect("serializing a JSON value")
}

fn run_tree(args: &[OsString]) -> Result<(), (u8, String)> {
    let mut attach: Option<&str> = None;
    let mut as_json = false;
    let mut label = None;
    let mut role = None;
    let mut i = 0;
    while i < args.len() {
        let a = args[i]
            .to_str()
            .ok_or_else(|| (2, "tree arguments must be valid UTF-8".into()))?;
        match a {
            "--json" => as_json = true,
            "--attach" => {
                i += 1;
                let addr = args
                    .get(i)
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| (2, "--attach requires an address".into()))?;
                attach = Some(addr);
            }
            "--label" | "--role" => {
                i += 1;
                let value = args
                    .get(i)
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| (2, format!("{a} requires a value")))?;
                if a == "--label" {
                    label = Some(value);
                } else {
                    role = Some(value);
                }
            }
            _ => return Err((2, format!("unknown tree option {a:?}"))),
        }
        i += 1;
    }
    if role.is_some_and(|r| !ACCESS_ROLES.contains(&r)) {
        return Err((
            2,
            format!("--role must be one of {}", ACCESS_ROLES.join(", ")),
        ));
    }
    if role.is_some() && label.is_none() {
        return Err((2, "--role requires --label".into()));
    }
    let reply = if let Some(addr) = attach {
        let mut conn = remote::Remote::connect(addr).map_err(|e| (1, e))?;
        conn.command(&json!({"cmd": "tree"})).map_err(|e| (1, e))?
    } else {
        let mut app = demo_app(false);
        automation::handle_request(&mut app, &json!({"cmd": "tree"}), &mut |a, i| {
            a.frame(i);
        })
    };
    if let Some(label) = label {
        let result = find_widgets(&reply, label, role);
        if as_json {
            output(result)
        } else {
            output(format_matches(&result))
        }
    } else if as_json {
        output(reply)
    } else {
        let nodes = reply["nodes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        output(format_tree_text(nodes))
    }
}

fn run_screenshot(args: &[OsString]) -> Result<(), (u8, String)> {
    let mut attach: Option<&str> = None;
    let mut path: Option<&str> = None;
    let mut as_json = false;
    let mut literal = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i]
            .to_str()
            .ok_or_else(|| (2, "screenshot arguments must be valid UTF-8".into()))?;
        if !literal && a == "--" {
            literal = true;
        } else if !literal && a == "--json" {
            as_json = true;
        } else if !literal && a == "--attach" {
            i += 1;
            let addr = args
                .get(i)
                .and_then(|s| s.to_str())
                .ok_or_else(|| (2, "--attach requires an address".into()))?;
            attach = Some(addr);
        } else if !literal && a.starts_with('-') {
            return Err((2, format!("unexpected screenshot option {a:?}")));
        } else if path.replace(a).is_some() {
            return Err((2, "screenshot accepts only one output path".into()));
        }
        i += 1;
    }
    let addr = attach.ok_or_else(|| (2, "screenshot requires --attach <addr>".into()))?;
    let out_path = path.ok_or_else(|| (2, "screenshot requires an output path".into()))?;
    let mut conn = remote::Remote::connect(addr).map_err(|e| (1, e))?;
    let shot = conn
        .command(&json!({"cmd": "screenshot"}))
        .map_err(|e| (1, e))?;
    let w = shot["width"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0)
        .ok_or_else(|| (1, "screenshot reply missing valid width".into()))?;
    let h = shot["height"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0)
        .ok_or_else(|| (1, "screenshot reply missing valid height".into()))?;
    let b64 = shot["rgb"]
        .as_str()
        .ok_or_else(|| (1, "screenshot reply missing rgb".into()))?;
    let rgb = automation::base64_decode(b64)
        .ok_or_else(|| (1, "decoding screenshot: invalid base64".into()))?;
    write_rgb_image(Path::new(out_path), w, h, &rgb)
        .map_err(|e| (1, format!("writing {out_path:?}: {e}")))?;
    if as_json {
        output(json!({
            "path": out_path,
            "width": w,
            "height": h,
            "addr": conn.addr.to_string(),
        }))
    } else {
        output(format!("wrote {out_path} ({w}x{h}) from {}", conn.addr))
    }
}

fn parse_attach(args: &[OsString]) -> Result<(&str, &[OsString]), (u8, String)> {
    match args {
        [flag, addr, rest @ ..] if flag == "--attach" => {
            let a = addr
                .to_str()
                .ok_or_else(|| (2, "the attach address must be valid UTF-8".into()))?;
            Ok((a, rest))
        }
        _ => Err((2, "expected --attach <addr>".into())),
    }
}

fn build_remote_request(cmd: &str, rest: &[OsString]) -> Result<Value, (u8, String)> {
    fn to_str(s: &OsString) -> Result<&str, (u8, String)> {
        s.to_str()
            .ok_or_else(|| (2, "arguments must be valid UTF-8".into()))
    }
    let to_f64 = |s: &OsString| -> Result<f64, (u8, String)> {
        let v = to_str(s)?
            .parse::<f64>()
            .map_err(|_| (2, format!("expected number, got {s:?}")))?;
        if !v.is_finite() {
            return Err((2, format!("expected finite number, got {s:?}")));
        }
        Ok(v)
    };
    match cmd {
        "click" => match rest {
            [flag, val] if flag == "--label" => Ok(json!({"cmd": "click", "label": to_str(val)?})),
            [flag, val] if flag == "--node" => Ok(json!({"cmd": "click", "node": to_str(val)?})),
            [x, y] => Ok(json!({"cmd": "click", "x": to_f64(x)?, "y": to_f64(y)?})),
            _ => Err((
                2,
                "expected click --attach <addr> (<x> <y> | --label <text> | --node <id>)".into(),
            )),
        },
        "focus" => match rest {
            [flag, val] if flag == "--label" => Ok(json!({"cmd": "focus", "label": to_str(val)?})),
            [flag, val] if flag == "--node" => Ok(json!({"cmd": "focus", "node": to_str(val)?})),
            _ => Err((
                2,
                "expected focus --attach <addr> (--label <text> | --node <id>)".into(),
            )),
        },
        "hover" => match rest {
            [x, y] => Ok(json!({"cmd": "hover", "x": to_f64(x)?, "y": to_f64(y)?})),
            _ => Err((2, "expected hover --attach <addr> <x> <y>".into())),
        },
        "scroll" => match rest {
            [dy] => Ok(json!({"cmd": "scroll", "dy": to_f64(dy)?})),
            [dy, x, y] => {
                Ok(json!({"cmd": "scroll", "dy": to_f64(dy)?, "x": to_f64(x)?, "y": to_f64(y)?}))
            }
            _ => Err((2, "expected scroll --attach <addr> <dy> [<x> <y>]".into())),
        },
        "type" | "paste" => match rest {
            [text] => Ok(json!({"cmd": cmd, "text": to_str(text)?})),
            _ => Err((2, format!("expected {cmd} --attach <addr> <text>"))),
        },
        "key" => match rest {
            [key] => Ok(json!({"cmd": "key", "key": to_str(key)?})),
            _ => Err((2, "expected key --attach <addr> <key>".into())),
        },
        _ => Err((2, format!("unknown remote command {cmd:?}"))),
    }
}

fn run_remote_action(cmd: &str, args: &[OsString]) -> Result<(), (u8, String)> {
    let (addr, rest) = parse_attach(args)?;
    let req = build_remote_request(cmd, rest)?;
    let mut remote = remote::Remote::connect(addr).map_err(|e| (1, e))?;
    let reply = remote.request(&req).map_err(|e| (1, e))?;
    if reply["ok"] == true {
        output(reply)
    } else {
        Err((
            1,
            reply["error"]
                .as_str()
                .unwrap_or("request failed")
                .to_owned(),
        ))
    }
}

fn shell_completions(shell: &str) -> Result<&'static str, (u8, String)> {
    match shell {
        "bash" => Ok(r#"_irui_completions() {
  local cur="${COMP_WORDS[COMP_CWORD]}"
  if [[ ${COMP_CWORD} -eq 1 ]]; then
    COMPREPLY=( $(compgen -W "new doctor version features inspect tree screenshot render replay mcp completions help" -- "$cur") )
  elif [[ "${COMP_WORDS[1]}" == "completions" ]]; then
    COMPREPLY=( $(compgen -W "bash zsh fish powershell" -- "$cur") )
  fi
}
complete -F _irui_completions irui"#),
        "zsh" => Ok(r#"#compdef irui
_irui() {
  local -a cmds
  cmds=(
    'new:Scaffold a new IRUI project'
    'doctor:Check toolchain, features, and GPU readiness'
    'version:Print the IRUI version'
    'features:List compiled features'
    'inspect:Inspect counter scene, trace, or running app'
    'tree:Print the accessibility tree'
    'screenshot:Capture a screenshot from a running app'
    'render:Write the counter scene to an image'
    'replay:Replay a trace and render an image'
    'mcp:Run the MCP server over stdio'
    'completions:Print shell completions'
    'help:Show help'
  )
  if (( CURRENT == 2 )); then
    _describe 'command' cmds
  elif [[ $words[2] == completions ]]; then
    compadd bash zsh fish powershell
  fi
}
_irui"#),
        "fish" => Ok(
            r#"complete -c irui -f -n '__fish_use_subcommand' -a 'new doctor version features inspect tree screenshot render replay mcp completions help'
complete -c irui -f -n '__fish_seen_subcommand_from completions' -a 'bash zsh fish powershell'"#,
        ),
        "powershell" | "pwsh" => Ok(
            r#"Register-ArgumentCompleter -Native -CommandName irui -ScriptBlock {
  param($wordToComplete, $commandAst, $cursorPosition)
  $cmds = @('new','doctor','version','features','inspect','tree','screenshot','render','replay','mcp','completions','help')
  $elems = $commandAst.CommandElements
  if ($elems.Count -lt 2 -or $cursorPosition -le $elems[1].Extent.EndOffset) {
    $cmds | Where-Object { $_ -like "$wordToComplete*" } | ForEach-Object { [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }
  } elseif ($elems[1].Value -eq 'completions') {
    @('bash','zsh','fish','powershell') | Where-Object { $_ -like "$wordToComplete*" } | ForEach-Object { [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }
  }
}"#,
        ),
        other => Err((
            2,
            format!("unknown shell {other:?}; expected bash, zsh, fish, or powershell"),
        )),
    }
}

fn dispatch(args: &[OsString]) -> Result<(), (u8, String)> {
    let Some((cmd, args)) = args.split_first() else {
        return Err((2, "a command is required".into()));
    };
    let cmd = cmd
        .to_str()
        .ok_or_else(|| (2, "command name must be valid UTF-8".into()))?;
    match cmd {
        "help" | "-h" | "--help" if args.is_empty() => output(USAGE),
        "completions" => match args {
            [shell] => {
                let s = shell
                    .to_str()
                    .ok_or_else(|| (2, "shell name must be valid UTF-8".into()))?;
                output(shell_completions(s)?)
            }
            _ => Err((2, "usage: irui completions <bash|zsh|fish|powershell>".into())),
        },
        "new" => scaffold::run(args),
        "doctor" => doctor::run(args),
        "version" | "-V" | "--version" => {
            if json_option(args).map_err(|m| (2, m))? {
                output(version_json())
            } else {
                output(version())
            }
        }
        "features" => {
            if json_option(args).map_err(|m| (2, m))? {
                output(features_json())
            } else {
                output(features())
            }
        }
        "inspect" => match args {
            [] => output(scene_texts(&demo_app(false))),
            [f] if f == "--json" => output(inspect_json(&demo_app(false))),
            [f, p] if f == "--trace" => output(replay::inspect_file(p)?),
            [f, a] if f == "--attach" => {
                let addr = a
                    .to_str()
                    .ok_or_else(|| (2, "the attach address must be valid UTF-8".into()))?;
                inspect_attached(addr, false)
            }
            [f, a, j] if f == "--attach" && j == "--json" => {
                let addr = a
                    .to_str()
                    .ok_or_else(|| (2, "the attach address must be valid UTF-8".into()))?;
                inspect_attached(addr, true)
            }
            [j, f, a] if j == "--json" && f == "--attach" => {
                let addr = a
                    .to_str()
                    .ok_or_else(|| (2, "the attach address must be valid UTF-8".into()))?;
                inspect_attached(addr, true)
            }
            _ => Err((
                2,
                "expected inspect [--json], inspect --trace <trace.json>, or inspect --attach <addr> [--json]"
                    .into(),
            )),
        },
        "tree" => run_tree(args),
        "screenshot" => run_screenshot(args),
        "click" | "focus" | "hover" | "scroll" | "type" | "paste" | "key" => {
            run_remote_action(cmd, args)
        }
        "render" => {
            let (json, path) = render_options(args).map_err(|m| (2, m))?;
            let app = demo_app(true);
            write_image(&app, Path::new(path), false)
                .map_err(|e| (1, format!("writing {path:?}: {e}")))?;
            if json {
                output(json!({"path": path, "stats": stats_json(&app)}))
            } else {
                output(format_args!("wrote {path}\n{}", stats_line(&app)))
            }
        }
        "replay" => output(replay::run(args)?),
        "mcp" => {
            let attach = match args {
                [] => None,
                [f, a] if f == "--attach" => Some(
                    a.to_str()
                        .ok_or_else(|| (2, "the attach address must be valid UTF-8".into()))?,
                ),
                _ => return Err((2, "expected mcp [--attach <addr>]".into())),
            };
            mcp::serve(attach).map_err(|e| (1, format!("mcp server: {e}")))
        }
        "help" | "-h" | "--help" => Err((2, format!("{cmd} does not accept arguments"))),
        _ => Err((2, format!("unknown command {cmd:?}"))),
    }
}

pub(super) fn run() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match dispatch(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, msg)) => {
            let mut err = io::stderr().lock();
            let _ = writeln!(err, "irui: {msg}");
            if code == 2 {
                let _ = writeln!(err, "{USAGE}");
            }
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_action_request_builder_covers_cli_parity() {
        let os = |xs: &[&str]| xs.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(
            build_remote_request("click", &os(&["--label", "Save"])).unwrap(),
            json!({"cmd": "click", "label": "Save"})
        );
        assert_eq!(
            build_remote_request("click", &os(&["12.5", "30"])).unwrap(),
            json!({"cmd": "click", "x": 12.5, "y": 30.0})
        );
        assert_eq!(
            build_remote_request("focus", &os(&["--node", "7"])).unwrap(),
            json!({"cmd": "focus", "node": "7"})
        );
        assert_eq!(
            build_remote_request("hover", &os(&["1", "2"])).unwrap(),
            json!({"cmd": "hover", "x": 1.0, "y": 2.0})
        );
        assert_eq!(
            build_remote_request("scroll", &os(&["-40"])).unwrap(),
            json!({"cmd": "scroll", "dy": -40.0})
        );
        assert_eq!(
            build_remote_request("type", &os(&["hi"])).unwrap(),
            json!({"cmd": "type", "text": "hi"})
        );
        assert_eq!(
            build_remote_request("paste", &os(&["clip"])).unwrap(),
            json!({"cmd": "paste", "text": "clip"})
        );
        assert_eq!(
            build_remote_request("key", &os(&["Enter"])).unwrap(),
            json!({"cmd": "key", "key": "Enter"})
        );
        assert!(build_remote_request("click", &os(&[])).is_err());
    }

    #[test]
    fn demo_inspection_skips_pixels_without_changing_the_scene() {
        let (insp, rend) = (demo_app(false), demo_app(true));
        assert_eq!(
            (insp.renderer.fb.capacity(), insp.renderer.pixels_written),
            (0, 0)
        );
        assert!(!rend.renderer.fb.is_empty() && inspect_json(&insp) == inspect_json(&rend));
        for t in insp.scene_texts() {
            assert_eq!(insp.find_rect(&t), rend.find_rect(&t));
        }
    }
}
