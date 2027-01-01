//! End-to-end CLI and MCP stdio tests for the `irui` binary.
#![cfg(feature = "mcp")]

use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn irui() -> Command {
    Command::new(env!("CARGO_BIN_EXE_irui"))
}

fn run_in(dir: Option<&Path>, args: &[&str]) -> Output {
    let mut cmd = irui();
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    cmd.args(args).output().unwrap()
}

fn ok_out(dir: Option<&Path>, args: &[&str]) -> Vec<u8> {
    let out = run_in(dir, args);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    out.stdout
}

fn stdout_json(args: &[&str]) -> Value {
    serde_json::from_slice(&ok_out(None, args)).unwrap()
}

fn mcp(dir: Option<&Path>, lines: &[&str]) -> Vec<Value> {
    let mut cmd = irui();
    cmd.arg("mcp");
    if let Some(p) = dir {
        cmd.current_dir(p);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for l in lines {
            writeln!(stdin, "{l}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
const INITED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
const RENDER: &str = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"irui_render","arguments":{"path":"demo.ppm"}}}"#;
const PPM_HDR: &[u8] = b"P6\n400 300\n255\n";

#[test]
fn cli_metadata_render_and_errors() {
    let help = String::from_utf8(ok_out(None, &["--help"])).unwrap();
    assert!(help.contains("inspect"));
    assert!(help.contains(r#"{"frame":{...}}"#));
    assert_eq!(
        String::from_utf8(ok_out(None, &["--version"]))
            .unwrap()
            .trim(),
        format!("irui {}", irui::VERSION)
    );
    assert_eq!(
        stdout_json(&["version", "--json"]),
        json!({"name": "irui", "version": irui::VERSION})
    );
    assert_eq!(
        stdout_json(&["features", "--json"]),
        json!({"features": irui::compiled_features()})
    );
    let s = stdout_json(&["inspect", "--json"]);
    assert_eq!(
        (
            &s["scene"],
            &s["width"],
            &s["height"],
            &s["texts"],
            &s["stats"]["frames"],
            &s["stats"]["skippedFrames"]
        ),
        (
            &json!("counter"),
            &json!(400),
            &json!(300),
            &json!(["count: 0", "+"]),
            &json!(1),
            &json!(0)
        )
    );
    assert!(s["stats"]["nodes"].as_u64().unwrap() > 0);

    let dir = tempdir();
    let path = "--preview é.ppm";
    let r: Value =
        serde_json::from_slice(&ok_out(Some(dir.path()), &["render", "--json", "--", path]))
            .unwrap();
    assert_eq!((&r["path"], &r["stats"]), (&json!(path), &s["stats"]));
    let data = fs::read(dir.path().join(path)).unwrap();
    assert!(data.starts_with(PPM_HDR) && data.len() == PPM_HDR.len() + 400 * 300 * 3);

    let dir = tempdir();
    for args in [
        &["version", "extra"][..],
        &["render", "unexpected.ppm", "extra"],
        &["render", "--unknown"],
        &["mcp", "extra"],
    ] {
        let out = run_in(Some(dir.path()), args);
        assert!(
            out.status.code() == Some(2) && out.stdout.is_empty() && !out.stderr.is_empty(),
            "{out:?}"
        );
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let out = run_in(
        Some(dir.path()),
        &["render", "--json", "missing/preview.ppm"],
    );
    assert!(
        out.status.code() == Some(1)
            && out.stdout.is_empty()
            && String::from_utf8_lossy(&out.stderr).contains("writing")
    );
    assert!(String::from_utf8(ok_out(Some(dir.path()), &["inspect"]))
        .unwrap()
        .contains("count: 0"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    #[cfg(unix)]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let out = irui()
            .current_dir(dir.path())
            .arg("render")
            .arg(OsStr::from_bytes(b"frame-\xff.ppm"))
            .output()
            .unwrap();
        assert!(
            out.status.code() == Some(2)
                && out.stdout.is_empty()
                && String::from_utf8_lossy(&out.stderr).contains("must be valid UTF-8")
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

#[test]
fn cli_replay_bounds_and_image_formats() {
    let dir = tempdir();
    let replay = |img: &str| ok_out(Some(dir.path()), &["replay", "trace.json", img]);
    fs::write(dir.path().join("trace.json"), b"[]").unwrap();
    let base: Value = serde_json::from_slice(&replay("initial.ppm")).unwrap();
    let r = &base["nodes"][1]["rect"];
    let (x, y) = (
        r[0].as_f64().unwrap() + r[2].as_f64().unwrap() / 2.0,
        r[1].as_f64().unwrap() + r[3].as_f64().unwrap() / 2.0,
    );
    fs::write(
        dir.path().join("trace.json"),
        json!([{"click": [x, y]}, {"key": "Tab"}, {"key": "Enter"}]).to_string(),
    )
    .unwrap();

    let insp = ok_out(Some(dir.path()), &["inspect", "--trace", "trace.json"]);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    let out = replay("first.ppm");
    assert!(insp == out && out == replay("second.ppm"));
    let rep: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(
        (
            &rep["scene"],
            &rep["events"],
            rep["nodes"].as_array().unwrap().len()
        ),
        (&json!("counter"), &json!(3), 2)
    );
    assert_eq!(
        (
            &rep["nodes"][0]["id"],
            &rep["nodes"][0]["role"],
            &rep["nodes"][0]["label"],
            &rep["nodes"][0]["parent"]
        ),
        (&json!(0), &json!("text"), &json!("count: 2"), &Value::Null)
    );
    assert_eq!(
        (
            &rep["nodes"][1]["id"],
            &rep["nodes"][1]["role"],
            &rep["nodes"][1]["label"],
            &rep["nodes"][1]["parent"],
            &rep["nodes"][1]["focused"]
        ),
        (
            &json!(1),
            &json!("button"),
            &json!("+"),
            &Value::Null,
            &json!(true)
        )
    );
    let px = fs::read(dir.path().join("first.ppm")).unwrap();
    assert!(
        px.starts_with(PPM_HDR)
            && px.len() == PPM_HDR.len() + 400 * 300 * 3
            && px == fs::read(dir.path().join("second.ppm")).unwrap()
            && px != fs::read(dir.path().join("initial.ppm")).unwrap()
    );

    let dir = tempdir();
    let (trace, img) = (dir.path().join("trace.json"), dir.path().join("image.ppm"));
    for (bad, msg) in [
        ("[".into(), "invalid replay trace"),
        (
            r#"[{"key":"Tab"},{"click":[400,0]}]"#.into(),
            "invalid replay event 2",
        ),
        (
            r#"[{"click":[399.999999,0]}]"#.into(),
            "invalid replay event 1",
        ),
        (
            r#"[{"click":[0,299.999999]}]"#.into(),
            "invalid replay event 1",
        ),
        (
            json!(vec![json!({"key":"Space"}); 257]).to_string(),
            "256 events",
        ),
        (" ".repeat(64 * 1024 + 1), "64 KiB"),
    ] {
        fs::write(&trace, bad).unwrap();
        let out = run_in(Some(dir.path()), &["replay", "trace.json", "image.ppm"]);
        assert!(
            out.status.code() == Some(2)
                && out.stdout.is_empty()
                && String::from_utf8_lossy(&out.stderr).contains(msg)
                && !img.exists(),
            "{out:?}"
        );
        let i = run_in(Some(dir.path()), &["inspect", "--trace", "trace.json"]);
        assert_eq!(
            (i.status, i.stdout, i.stderr),
            (out.status, out.stdout, out.stderr)
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    fs::write(&trace, b"[]").unwrap();
    fs::write(&img, b"previous image").unwrap();
    for target in ["trace.json", "image.ppm"] {
        let out = run_in(Some(dir.path()), &["replay", "trace.json", target]);
        assert!(
            out.status.code() == Some(1)
                && out.stdout.is_empty()
                && String::from_utf8_lossy(&out.stderr).contains("writing replay image")
        );
    }
    assert_eq!(
        (fs::read(&trace).unwrap(), fs::read(&img).unwrap()),
        (b"[]".to_vec(), b"previous image".to_vec())
    );

    #[cfg(feature = "png-output")]
    {
        let dir = tempdir();
        fs::write(
            dir.path().join("trace.json"),
            r#"[{"key":"Tab"},{"key":"Enter"}]"#,
        )
        .unwrap();
        for args in [&["render", "--json"][..], &["replay", "trace.json"]] {
            let run = |n| {
                irui()
                    .current_dir(dir.path())
                    .args(args)
                    .arg(n)
                    .output()
                    .unwrap()
            };
            for n in ["frame.ppm", "frame.PNG"] {
                assert!(run(n).status.success());
            }
            if args[0] == "replay" {
                assert_eq!(run("frame.PNG").status.code(), Some(1));
            }
            let ppm = fs::read(dir.path().join("frame.ppm")).unwrap();
            let mut dec = png::Decoder::new(std::io::BufReader::new(
                fs::File::open(dir.path().join("frame.PNG")).unwrap(),
            ))
            .read_info()
            .unwrap();
            let mut buf = vec![0; dec.output_buffer_size().unwrap()];
            let f = dec.next_frame(&mut buf).unwrap();
            assert_eq!(
                (f.width, f.height, f.color_type, &buf[..f.buffer_size()]),
                (
                    400,
                    300,
                    png::ColorType::Rgb,
                    ppm.strip_prefix(PPM_HDR).unwrap()
                )
            );
            for n in ["frame.ppm", "frame.PNG"] {
                fs::remove_file(dir.path().join(n)).unwrap();
            }
        }
    }
    #[cfg(not(feature = "png-output"))]
    {
        let dir = tempdir();
        let file = dir.path().join("frame.png");
        fs::write(&file, b"existing file").unwrap();
        let out = run_in(Some(dir.path()), &["render", "frame.png"]);
        assert!(
            out.status.code() == Some(1)
                && String::from_utf8_lossy(&out.stderr).contains("requires the png-output")
                && fs::read(file).unwrap() == b"existing file"
        );
    }
}

#[test]
fn mcp_stdio_negotiation_errors_batches_and_replay() {
    let r = mcp(
        None,
        &[
            r#"{"jsonrpc":"2.0","id":"before","method":"tools/list"}"#,
            INIT,
            INITED,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"irui_version","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"irui_features"}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"irui_scene_texts"}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"irui_inspect"}}"#,
            RENDER,
        ],
    );
    assert_eq!(
        (
            r.len(),
            &r[0]["error"]["code"],
            &r[1]["result"]["protocolVersion"],
            &r[1]["result"]["serverInfo"]["version"],
            &r[1]["result"]["serverInfo"]["name"]
        ),
        (
            8,
            &json!(-32002),
            &json!("2025-11-25"),
            &json!(irui::VERSION),
            &json!("irui")
        )
    );
    let tools = r[2]["result"]["tools"].as_array().unwrap();
    #[allow(unused_mut)]
    let mut expected = vec![
        "irui_version",
        "irui_features",
        "irui_scene_texts",
        "irui_inspect",
        "irui_replay",
        "irui_attach",
        "irui_detach",
        "irui_find",
        "irui_wait_for",
        "irui_tree",
        "irui_stats",
        "irui_diagnostics",
        "irui_batch",
        "irui_diff",
        "irui_screenshot",
        "irui_click",
        "irui_drag",
        "irui_hover",
        "irui_paste",
        "irui_focus",
        "irui_scroll",
        "irui_type",
        "irui_key",
        "irui_resize",
        "irui_set_theme",
    ];
    #[cfg(feature = "autoupdate")]
    expected.push("irui_verify_feed");
    assert_eq!(
        tools
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        expected
    );
    // Reading tools are read-only; tools that send input to the app are not.
    for t in tools {
        let name = t["name"].as_str().unwrap();
        let reads = !matches!(
            name,
            "irui_attach"
                | "irui_detach"
                | "irui_batch"
                | "irui_click"
                | "irui_drag"
                | "irui_hover"
                | "irui_paste"
                | "irui_focus"
                | "irui_scroll"
                | "irui_type"
                | "irui_key"
                | "irui_resize"
                | "irui_set_theme"
        );
        let schema = &t["inputSchema"]["properties"];
        if name == "irui_find" {
            assert_eq!(t["inputSchema"]["required"], json!(["label"]));
            assert_eq!(schema["role"]["enum"][0], "button");
        }
        let keys = match name {
            "irui_key" => Some(&schema["key"]["enum"]),
            "irui_replay" => {
                let alternatives = schema["events"]["items"]["oneOf"].as_array().unwrap();
                assert!(alternatives.iter().any(|event| {
                    event["required"] == json!(["frame"])
                        && event["properties"]["frame"]["type"] == "object"
                }));
                Some(&schema["events"]["items"]["oneOf"][1]["properties"]["key"]["enum"])
            }
            _ => None,
        };
        if let Some(keys) = keys {
            assert!(
                keys.as_array().unwrap().contains(&json!("Escape")),
                "{name}"
            );
        }
        assert_eq!(t["annotations"]["readOnlyHint"], reads, "{name}");
    }
    assert_eq!(
        r[3]["result"]["structuredContent"]["version"],
        irui::VERSION
    );
    assert!(r[4]["result"]["structuredContent"]["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == "mcp"));
    assert!(r[5]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("count: 0"));
    let sc = &r[6]["result"]["structuredContent"];
    assert_eq!(
        (
            &sc["width"],
            &sc["height"],
            &sc["stats"]["frames"],
            &sc["texts"][0]
        ),
        (&json!(400), &json!(300), &json!(1), &json!("count: 0"))
    );
    assert!(
        r[7]["error"]["code"] == -32602
            && r[7]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("irui render PATH")
    );

    let r = mcp(
        None,
        &[
            "{",
            "[]",
            r#"{"jsonrpc":"2.0","id":false,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":"a\"b\u00e9","params":{"id":null,"method":"initialize"},"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":12,"method":"initialize","params":{}}"#,
            INITED,
            r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"irui_scene_texts"}}"#,
            r#"{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"irui_version","arguments":[1]}}"#,
            r#"{"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"irui_version"}}"#,
            r#"{"jsonrpc":"2.0","id":15,"method":"unknown"}"#,
        ],
    );
    assert_eq!(
        (
            r.len(),
            &r[0]["error"]["code"],
            &r[1]["error"]["code"],
            &r[2]["error"]["code"],
            &r[3]["id"],
            &r[3]["result"],
            &r[4]["result"]["protocolVersion"],
            &r[5]["error"]["code"],
            r[6]["result"]["structuredContent"].is_null(),
            &r[7]["error"]["code"]
        ),
        (
            8,
            &json!(-32700),
            &json!(-32600),
            &json!(-32600),
            &json!("a\"bé"),
            &json!({}),
            &json!("2024-11-05"),
            &json!(-32602),
            true,
            &json!(-32601)
        )
    );

    let dir = tempdir();
    fs::write(dir.path().join("existing.ppm"), b"keep").unwrap();
    let r = mcp(
        Some(dir.path()),
        &[
            INIT,
            INITED,
            RENDER,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"irui_render","arguments":{"path":"existing.ppm"}}}"#,
        ],
    );
    assert!(
        r[1..].iter().all(|v| v["error"]["code"] == -32602)
            && !dir.path().join("demo.ppm").exists()
            && fs::read(dir.path().join("existing.ppm")).unwrap() == b"keep"
    );

    let r = mcp(
        None,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
            INITED,
            r#"[{"jsonrpc":"2.0","id":2,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":999}},{"jsonrpc":"2.0","id":"second","method":"tools/call","params":{"name":"irui_version"}}]"#,
            r#"[{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":999}}]"#,
        ],
    );
    let b = r[1].as_array().unwrap();
    assert_eq!(
        (
            r.len(),
            &r[0]["result"]["protocolVersion"],
            b.len(),
            &b[0]["id"],
            &b[1]["id"],
            b[1]["result"]["structuredContent"].is_null()
        ),
        (
            2,
            &json!("2025-03-26"),
            2,
            &json!(2),
            &json!("second"),
            true
        )
    );

    let call = |id: u32, arguments: Value| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"irui_replay","arguments":arguments}}).to_string()
    };
    let trace = json!([{"key": "Tab"}, {"key": "Escape"}, {"key": "Enter"}]);
    let (good, bad, extra, fresh, many) = (
        call(4, json!({"events": trace})),
        call(5, json!({"events": [{"key": "Tab"}, {"key": "Unknown"}]})),
        call(6, json!({"events": [], "path": "never.ppm"})),
        call(7, json!({"events": []})),
        call(8, json!({"events": vec![json!({"key": "Tab"}); 257]})),
    );
    let r = mcp(None, &[INIT, INITED, &good, &bad, &extra, &fresh, &many]);
    let snap = &r[1]["result"]["structuredContent"];
    assert!(
        snap["events"] == 3
            && snap["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["label"] == "count: 1")
    );
    assert_eq!(
        serde_json::from_str::<Value>(r[1]["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap(),
        *snap
    );
    assert!([2, 3, 5]
        .into_iter()
        .all(|i| r[i]["result"]["isError"] == true));
    assert!(
        r[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("event 2")
            && r[5]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("256")
    );
    assert!(r[4]["result"]["structuredContent"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["label"] == "count: 0"));

    let legacy = mcp(
        None,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            INITED,
            &good,
        ],
    );
    assert!(
        legacy[1]["result"]["content"] == r[1]["result"]["content"]
            && legacy[1]["result"].get("structuredContent").is_none()
    );
    let p = dir.path().join("replay.json");
    fs::write(&p, trace.to_string()).unwrap();
    let out = irui()
        .args(["inspect", "--trace"])
        .arg(&p)
        .output()
        .unwrap();
    assert!(out.status.success() && serde_json::from_slice::<Value>(&out.stdout).unwrap() == *snap);
}

#[test]
fn cli_new_scaffolds_templates_validates_names_and_rewrites_local_patches() {
    let dir = tempdir();
    let checkout = dir.path().join("local irui");
    fs::create_dir_all(checkout.join("vendor/test-dep")).unwrap();
    fs::write(
        checkout.join("Cargo.toml"),
        "[patch.crates-io]\ntest-dep = { path = \"vendor/test-dep\" }\n",
    )
    .unwrap();

    for template in ["immediate", "elm", "dashboard", "tui"] {
        let proj_name = format!("demo-{template}");
        let target = dir.path().join(&proj_name);
        let out = ok_out(
            Some(dir.path()),
            &[
                "new",
                &proj_name,
                "--template",
                template,
                "--irui-path",
                checkout.to_str().unwrap(),
                "--json",
            ],
        );
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["name"], proj_name);
        assert_eq!(v["template"], template);

        let cargo_toml = fs::read_to_string(target.join("Cargo.toml")).unwrap();
        let main_rs = fs::read_to_string(target.join("src/main.rs")).unwrap();
        assert!(cargo_toml.contains(&format!("name = \"{proj_name}\"")));
        assert!(cargo_toml.contains("irui = { path = "));
        if template == "tui" {
            assert!(!cargo_toml.contains("[patch.crates-io]"));
        } else {
            assert!(cargo_toml.contains("[patch.crates-io]"));
            assert!(cargo_toml.contains("/local irui/vendor/test-dep\""));
        }
        assert!(main_rs.contains("into_harness"));
        if template == "tui" {
            assert!(cargo_toml.contains("features = [\"tui\"]"));
            assert!(main_rs.contains(".run_tui()"));
        } else {
            assert!(main_rs.contains(".run()"));
        }
    }

    // Without --irui-path, Cargo.toml stays clean without local [patch.crates-io].
    let clean = dir.path().join("clean-app");
    ok_out(Some(dir.path()), &["new", "clean-app"]);
    let clean_toml = fs::read_to_string(clean.join("Cargo.toml")).unwrap();
    assert!(clean_toml.contains(&format!("irui = \"{}\"", irui::VERSION)));
    assert!(!clean_toml.contains("[patch.crates-io]"));

    // Existing non-empty directory is refused.
    let dup = run_in(Some(dir.path()), &["new", "clean-app"]);
    assert!(!dup.status.success());

    // Invalid package names are rejected.
    for bad in ["../evil", "foo/bar", "123bad", "bad name"] {
        let res = run_in(Some(dir.path()), &["new", bad]);
        assert!(!res.status.success(), "expected {bad:?} to be rejected");
    }
}

#[test]
fn cli_doctor_reports_toolchain_and_features() {
    let text = String::from_utf8(ok_out(None, &["doctor"])).unwrap();
    assert!(text.contains("rustc:"));
    assert!(text.contains("cargo:"));
    assert!(text.contains("features:"));

    let report = stdout_json(&["doctor", "--json"]);
    assert_eq!(report["version"], irui::VERSION);
    assert_eq!(report["healthy"], true);
    assert_eq!(report["msrvOk"], true);
    assert!(report["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == "mcp"));
}

#[test]
fn mcp_wait_for_sees_a_change_and_times_out_on_none() {
    use irui::prelude::*;
    use std::sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    };
    use std::time::{Duration, Instant};

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let auto = irui::automation::Automation::bind("127.0.0.1:0", || {}).unwrap();
    let addr = auto.local_addr().to_string();
    let server = std::thread::spawn(move || {
        let step = Arc::new(AtomicU32::new(1));
        let shown = Arc::clone(&step);
        let mut app = irui::app((), move |_, ui| {
            ui.label(format!("step {}", shown.load(Ordering::Relaxed)));
        })
        .window_size((200.0, 100.0))
        .into_app();
        app.frame(&FrameInput::default());
        let mut first_request = None;
        while !stop_bg.load(Ordering::Relaxed) {
            if auto.poll(&mut app) > 0 {
                first_request.get_or_insert_with(Instant::now);
            }
            // Change some time after the client has started to wait.
            if first_request.is_some_and(|t| t.elapsed() > Duration::from_millis(300)) {
                step.store(2, Ordering::Relaxed);
                app.request_repaint(irui::ROOT_ID);
                app.frame(&FrameInput::default());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });

    let call = |id: u32, args: Value| {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": "irui_wait_for", "arguments": args}})
        .to_string()
    };
    let attach = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                        "params": {"name": "irui_attach", "arguments": {"address": addr}}})
    .to_string();
    let lines = [
        INIT.to_owned(),
        INITED.to_owned(),
        attach,
        call(3, json!({"label": "step 2"})),
        call(
            4,
            json!({"label": "step 1", "state": "absent", "timeout_ms": 0}),
        ),
        call(5, json!({"label": "step 1", "timeout_ms": 100})),
        call(6, json!({"label": "step 2", "state": "gone"})),
        call(7, json!({"label": "step 2", "timeout": 1})),
    ];
    let replies = mcp(None, &lines.iter().map(String::as_str).collect::<Vec<_>>());
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();

    let failed: Vec<_> = replies
        .iter()
        .skip(1)
        .map(|r| r["result"]["isError"] == true)
        .collect();
    assert_eq!(
        failed,
        [false, false, false, true, true, true],
        "{replies:#?}"
    );
}

#[test]
fn cli_attach_inspect_tree_and_screenshot_drive_live_app() {
    use irui::prelude::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::thread;
    use std::time::Duration;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let auto = irui::automation::Automation::bind("127.0.0.1:0", || {}).unwrap();
    let addr = auto.local_addr().to_string();

    let server = thread::spawn(move || {
        let mut live_app = irui::app(42_i32, |count, ui| {
            ui.column(Style::default().padding_all(12.0).gap(6.0), |ui| {
                ui.label(format!("Live Count: {count}"));
                if ui.add(Button::new("Bump").focusable(true)).clicked() {
                    *count += 1;
                }
            });
        })
        .title("Live Attach Test")
        .window_size((320.0, 200.0))
        .into_app();
        live_app.frame(&FrameInput::default());
        while !stop_bg.load(Ordering::Relaxed) {
            auto.poll(&mut live_app);
            thread::sleep(Duration::from_millis(5));
        }
    });

    // Built-in demo tree without --attach works too.
    let demo_tree = String::from_utf8(ok_out(None, &["tree"])).unwrap();
    assert!(demo_tree.contains("count: 0"));

    // Live inspect --attach --json reports texts and stats without repainting.
    let insp = stdout_json(&["inspect", "--attach", &addr, "--json"]);
    assert!(insp["texts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t == "Live Count: 42"));
    assert_eq!(insp["stats"]["frames"], 1);

    let insp_text = String::from_utf8(ok_out(None, &["inspect", "--attach", &addr])).unwrap();
    assert!(insp_text.contains("Live Count: 42"));
    assert!(
        insp_text.contains("(320x200)"),
        "expected viewport dimensions in inspect output: {insp_text}"
    );
    assert!(
        !insp_text.contains("nodes=0"),
        "expected non-zero node count in inspect output: {insp_text}"
    );

    // Live tree --attach prints indented accessibility nodes with non-zero rects.
    let live_tree = String::from_utf8(ok_out(None, &["tree", "--attach", &addr])).unwrap();
    assert!(live_tree.contains("Live Count: 42"));
    assert!(live_tree.contains("Bump"));
    let bump_line = live_tree
        .lines()
        .find(|l| l.contains("Bump"))
        .expect("Bump line");
    assert!(
        !bump_line.contains("[0,0 0x0]"),
        "expected non-zero rect for Bump button: {bump_line}"
    );

    // Live screenshot --attach writes PPM (and PNG when png-output is enabled).
    let dir = tempdir();
    let ppm_path = dir.path().join("live.ppm");
    let shot_json: Value = serde_json::from_slice(&ok_out(
        None,
        &[
            "screenshot",
            "--attach",
            &addr,
            ppm_path.to_str().unwrap(),
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(
        (&shot_json["width"], &shot_json["height"]),
        (&json!(320), &json!(200))
    );
    let ppm_bytes = fs::read(&ppm_path).unwrap();
    assert!(ppm_bytes.starts_with(b"P6\n320 200\n255\n"));
    fs::write(&ppm_path, "existing file").unwrap();
    let overwrite = run_in(
        None,
        &["screenshot", "--attach", &addr, ppm_path.to_str().unwrap()],
    );
    assert!(!overwrite.status.success());
    assert_eq!(fs::read_to_string(&ppm_path).unwrap(), "existing file");

    let invalid_path = dir.path().join("live.jpg");
    let invalid_format = run_in(
        None,
        &[
            "screenshot",
            "--attach",
            &addr,
            invalid_path.to_str().unwrap(),
        ],
    );
    assert!(!invalid_format.status.success());
    assert!(!invalid_path.exists());

    let png_path = dir.path().join("live.png");
    if cfg!(feature = "png-output") {
        ok_out(
            None,
            &["screenshot", "--attach", &addr, png_path.to_str().unwrap()],
        );
        let png_bytes = fs::read(&png_path).unwrap();
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    } else {
        let res = run_in(
            None,
            &["screenshot", "--attach", &addr, png_path.to_str().unwrap()],
        );
        assert!(!res.status.success());
    }

    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn cli_completions_for_supported_shells() {
    for (shell, marker) in [
        ("bash", "complete -F _irui_completions irui"),
        ("zsh", "#compdef irui"),
        ("fish", "complete -c irui"),
        ("powershell", "Register-ArgumentCompleter"),
    ] {
        let out = run_in(None, &["completions", shell]);
        assert!(out.status.success(), "{shell}: {out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains(marker), "{shell}: {stdout}");
        assert!(stdout.contains("inspect"), "{shell}: {stdout}");
    }
    let bad = run_in(None, &["completions", "tcsh"]);
    assert_eq!(bad.status.code(), Some(2));
}
