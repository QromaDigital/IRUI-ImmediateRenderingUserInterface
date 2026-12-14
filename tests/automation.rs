//! An agent drives a real app through the automation endpoint: directly over
//! TCP, and through `irui mcp --attach` the way an MCP client would.
#![cfg(feature = "mcp")]

use irui::automation::{self, Automation};
use irui::{App, Button, FrameInput, Program, Size, Style, Ui};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[derive(Default)]
struct Model {
    count: i32,
    name: String,
    agree: bool,
}
#[derive(Clone)]
enum Msg {
    Inc,
    Save(i32),
}
/// A small app the tests know nothing special about: a counter, a text box
/// and a checkbox.
struct Form;
impl Program for Form {
    type Model = Model;
    type Msg = Msg;
    fn update(m: &mut Model, msg: Msg) -> irui::Task<Msg> {
        match msg {
            Msg::Inc => m.count += 1,
            Msg::Save(amount) => m.count += amount,
        }
        irui::Task::none()
    }
    fn view(m: &mut Model, ui: &mut Ui<'_, Msg>) {
        ui.column(Style::default().padding_all(12.0).gap(8.0), |ui| {
            ui.label(format!("count: {}", m.count));
            ui.add(Button::new("Add one").on_press(Msg::Inc));
            ui.text_input(&mut m.name, "Your name", Style::default().width(240.0));
            ui.label(format!("hello, {}", m.name));
            ui.checkbox(&mut m.agree, "I agree");
            ui.label(if m.agree { "agreed" } else { "not agreed" });
            for (panel, amount) in [(1, 10), (2, 20)] {
                ui.key(panel);
                let mut scroll = irui::ScrollController::new(28.0);
                ui.virtual_scroll(
                    &mut scroll,
                    1,
                    28.0,
                    |_| 0,
                    |_| Some(0),
                    |ui, _, _| {
                        ui.add(Button::new("Save").on_press(Msg::Save(amount)));
                    },
                );
            }
            ui.add(Button::new("Save").on_press(Msg::Save(100)).enabled(false));
            ui.label("Save");
        });
    }
}

fn new_app() -> App<Form> {
    let mut app = App::<Form>::new(Model::default(), Size::new(320.0, 260.0));
    app.frame(&FrameInput::default());
    app
}

/// Run `client` on another thread while this thread hosts the app, the way a
/// UI thread would: wait for requests and render the frames they ask for.
fn with_hosted_app<T: Send + 'static>(
    client: impl FnOnce(SocketAddr) -> T + Send + 'static,
) -> (App<Form>, T) {
    let auto = Automation::bind("127.0.0.1:0", || {}).unwrap();
    let addr = auto.local_addr();
    let mut app = new_app();
    let (tx, rx) = mpsc::channel();
    let t = thread::spawn(move || {
        let r = client(addr);
        let _ = tx.send(());
        r
    });
    while rx.try_recv() == Err(mpsc::TryRecvError::Empty) {
        auto.wait_with(&mut app, Duration::from_millis(20), |a, i| {
            a.frame(i);
        });
    }
    (app, t.join().unwrap())
}

struct Conn(BufReader<TcpStream>, TcpStream);
impl Conn {
    fn open(addr: SocketAddr) -> Self {
        let s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        Self(BufReader::new(s.try_clone().unwrap()), s)
    }
    fn raw(&mut self, line: &str) -> Value {
        writeln!(self.1, "{line}").unwrap();
        let mut buf = String::new();
        self.0.read_line(&mut buf).unwrap();
        serde_json::from_str(&buf).unwrap()
    }
    fn req(&mut self, v: Value) -> Value {
        self.raw(&v.to_string())
    }
}

fn node<'a>(tree: &'a Value, role: &str, label: &str) -> &'a Value {
    tree["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["role"] == role && n["label"] == label)
        .unwrap_or_else(|| panic!("no {role} {label:?} in {tree}"))
}
fn has_text(tree: &Value, label: &str) -> bool {
    tree["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["label"] == label)
}

#[test]
fn agent_clicks_types_reads_tree_and_screenshots_over_tcp() {
    let (app, replies) = with_hosted_app(|addr| {
        let mut c = Conn::open(addr);
        let mut out = Vec::new();
        out.push(c.req(json!({"cmd": "info", "id": 7})));
        let tree = c.req(json!({"cmd": "tree"}));
        let add = node(&tree, "button", "Add one")["id"].clone();
        out.push(c.req(json!({"cmd": "click", "node": add})));
        out.push(c.req(json!({"cmd": "click", "label": "Add one", "role": "button"})));
        out.push(c.req(json!({"cmd": "click", "label": "Your name"})));
        out.push(c.req(json!({"cmd": "type", "text": "Ada"})));
        out.push(c.req(json!({"cmd": "key", "key": "Backspace"})));
        out.push(c.req(json!({"cmd": "paste", "text": "a!"})));
        out.push(c.req(json!({"cmd": "click", "label": "I agree"})));
        out.push(c.req(json!({"cmd": "tree"})));
        out.push(c.req(json!({"cmd": "screenshot"})));
        out.push(c.req(json!({"cmd": "stats"})));
        out.push(c.req(json!({"cmd": "stats"})));
        // Errors are replies, not dropped connections.
        out.push(c.req(json!({"cmd": "click", "label": "Missing"})));
        out.push(c.req(json!({"cmd": "click", "x": 9999, "y": 1})));
        out.push(c.req(json!({"cmd": "key", "key": "F13"})));
        out.push(c.req(json!({"cmd": "warp"})));
        out.push(c.raw("{not json"));
        out.push(c.raw(&"x".repeat(automation::MAX_REQUEST_BYTES + 10)));
        out.push(c.req(json!({"cmd": "texts"})));
        out
    });
    let r = &replies;
    assert_eq!(
        (
            &r[0]["ok"],
            &r[0]["id"],
            &r[0]["toolkit"],
            &r[0]["viewport"]
        ),
        (
            &json!(true),
            &json!(7),
            &json!("irui"),
            &json!([320.0, 260.0])
        )
    );
    assert!(r[1..8].iter().all(|v| v["ok"] == true), "{r:?}");
    let tree = &r[8];
    assert!(has_text(tree, "count: 2"), "{tree}");
    assert!(has_text(tree, "hello, Ada!"), "{tree}");
    assert!(has_text(tree, "agreed"), "{tree}");

    let shot = &r[9];
    let (w, h) = (
        shot["width"].as_u64().unwrap(),
        shot["height"].as_u64().unwrap(),
    );
    let rgb = automation::base64_decode(shot["rgb"].as_str().unwrap()).unwrap();
    assert_eq!((w, h, rgb.len() as u64), (320, 260, 320 * 260 * 3));
    let distinct: std::collections::HashSet<_> = rgb.chunks(3).collect();
    assert!(distinct.len() > 3, "screenshot should show widgets");

    // Reading stats, the tree or a screenshot never renders a frame.
    assert_eq!(r[10]["frames"], r[11]["frames"]);
    assert_eq!(r[10]["frames"], app.stats.frames);

    for (v, needle) in [
        (&r[12], "no node labelled"),
        (&r[13], "outside the 320x260 viewport"),
        (&r[14], "unknown key"),
        (&r[15], "unknown command"),
        (&r[16], "invalid JSON"),
        (&r[17], "exceeds 64 KiB"),
    ] {
        assert!(
            v["ok"] == false && v["error"].as_str().unwrap().contains(needle),
            "{v}"
        );
    }
    assert_eq!(r[18]["ok"], true, "connection survives bad requests");
    assert_eq!(app.model.count, 2);
    assert_eq!(app.model.name, "Ada!");
    assert!(app.model.agree);
}

#[test]
fn keyboard_focus_and_disabled_nodes() {
    let (_, r) = with_hosted_app(|addr| {
        let mut c = Conn::open(addr);
        vec![
            c.req(json!({"cmd": "key", "key": "Tab"})),
            c.req(json!({"cmd": "tree"})),
            c.req(json!({"cmd": "key", "key": "Enter"})),
            c.req(json!({"cmd": "focus", "label": "Your name"})),
            c.req(json!({"cmd": "tree"})),
            c.req(json!({"cmd": "focus", "label": "hello, "})),
            c.req(json!({"cmd": "scroll", "x": 5, "y": 5, "dy": 40})),
        ]
    });
    let focused: Vec<_> = r[1]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["focused"] == true)
        .collect();
    assert_eq!(focused.len(), 1, "{}", r[1]);
    assert_eq!(focused[0]["focusable"], true);
    assert_eq!(r[2]["ok"], true);
    assert_eq!(node(&r[4], "textInput", "Your name")["focused"], true);
    assert!(r[5]["error"].as_str().unwrap().contains("not focusable"));
    assert_eq!(r[6]["ok"], true);
}

/// The MCP server attaches to the running app and drives it with tool calls.
#[test]
fn mcp_server_attaches_to_a_running_app() {
    let (app, r) = with_hosted_app(|addr| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_irui"))
            .args(["mcp", "--attach", &addr.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let call = |id: u32, name: &str, args: Value| {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                   "params": {"name": name, "arguments": args}})
            .to_string()
        };
        let lines = [
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                   "params": {"protocolVersion": "2025-06-18"}})
            .to_string(),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string(),
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string(),
            call(2, "irui_tree", json!({})),
            call(3, "irui_click", json!({"label": "Add one"})),
            call(4, "irui_click", json!({"label": "Your name"})),
            call(5, "irui_type", json!({"text": "Grace"})),
            call(6, "irui_key", json!({"key": "Tab"})),
            call(7, "irui_screenshot", json!({})),
            call(8, "irui_stats", json!({})),
            call(9, "irui_click", json!({"label": "nope"})),
        ];
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut out = Vec::new();
        for l in lines {
            writeln!(stdin, "{l}").unwrap();
            if l.contains("notifications/") {
                continue;
            }
            let mut buf = String::new();
            stdout.read_line(&mut buf).unwrap();
            out.push(serde_json::from_str::<Value>(&buf).unwrap());
        }
        drop(stdin);
        assert!(child.wait().unwrap().success());
        out
    });
    let names: Vec<_> = r[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for t in [
        "irui_attach",
        "irui_tree",
        "irui_click",
        "irui_type",
        "irui_key",
        "irui_screenshot",
    ] {
        assert!(names.contains(&t), "{names:?}");
    }
    let text = |i: usize| {
        r[i]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(text(2).contains("button \"Add one\""), "{}", text(2));
    assert!(text(3).contains("\"count: 1\""), "{}", text(3));
    assert!(text(5).contains("\"hello, Grace\""), "{}", text(5));
    assert!(text(6).contains("[focused]"), "{}", text(6));
    let img = &r[7]["result"]["content"][0];
    assert_eq!(img["type"], "image");
    assert_eq!(img["mimeType"], "image/png");
    let png = automation::base64_decode(img["data"].as_str().unwrap()).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(r[7]["result"]["structuredContent"]["width"], 320);
    assert!(
        r[8]["result"]["structuredContent"]["frames"]
            .as_u64()
            .unwrap()
            > 1
    );
    assert_eq!(r[9]["result"]["isError"], true);
    assert_eq!((app.model.count, app.model.name.as_str()), (1, "Grace"));
}

#[test]
fn widget_lookup_reads_duplicate_labels_and_clicks_only_the_selected_id() {
    let (app, ()) = with_hosted_app(|addr| {
        let frames = Conn::open(addr).req(json!({"cmd": "stats"}))["frames"].clone();
        let bin = env!("CARGO_BIN_EXE_irui");
        let addr = addr.to_string();
        let run = |args: &[&str]| Command::new(bin).args(args).output().unwrap();
        let out = run(&[
            "tree", "--attach", &addr, "--label", "Save", "--role", "button", "--json",
        ]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let cli: Value = serde_json::from_slice(&out.stdout).unwrap();

        let mut child = Command::new(bin)
            .args(["mcp", "--attach", &addr])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut rpc = |id: Option<u32>, method, params: Value| {
            let mut request = json!({"jsonrpc": "2.0", "method": method, "params": params});
            if let Some(id) = id {
                request["id"] = json!(id);
            }
            writeln!(input, "{request}").unwrap();
            if id.is_none() {
                return Value::Null;
            }
            let mut line = String::new();
            output.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
        };
        rpc(
            Some(1),
            "initialize",
            json!({"protocolVersion": "2025-06-18"}),
        );
        rpc(None, "notifications/initialized", json!({}));
        let lookup = rpc(
            Some(2),
            "tools/call",
            json!({"name":"irui_find","arguments":{"label":"Save","role":"button"}}),
        );
        assert_eq!(lookup["isError"], false, "{lookup}");
        let result = &lookup["structuredContent"];
        assert_eq!(result, &cli);
        let nodes = result["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 3);
        assert_ne!(nodes[0]["id"], nodes[1]["id"]);
        assert_eq!(nodes[1]["ancestors"][0]["label"], "Scrollable list");
        assert_ne!(
            nodes[0]["ancestors"][0]["id"],
            nodes[1]["ancestors"][0]["id"]
        );
        assert_eq!(nodes[2]["disabled"], true);
        assert_eq!(nodes[2]["ancestors"], json!([]));
        let empty = rpc(
            Some(3),
            "tools/call",
            json!({"name":"irui_find","arguments":{"label":"Missing"}}),
        );
        assert_eq!(empty["structuredContent"]["nodes"], json!([]));
        let stats = rpc(
            Some(4),
            "tools/call",
            json!({"name":"irui_stats","arguments":{}}),
        );
        assert_eq!(stats["structuredContent"]["frames"], frames);
        let clicked = rpc(
            Some(5),
            "tools/call",
            json!({"name":"irui_click","arguments":{"node":nodes[1]["id"]}}),
        );
        assert_eq!(clicked["isError"], false, "{clicked}");
        drop(input);
        assert!(child.wait().unwrap().success());
    });
    assert_eq!(app.model.count, 20);
}

#[test]
fn mcp_attach_refuses_remote_hosts() {
    let out = Command::new(env!("CARGO_BIN_EXE_irui"))
        .args(["mcp", "--attach", "192.0.2.1:9"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("loopback"));
}
