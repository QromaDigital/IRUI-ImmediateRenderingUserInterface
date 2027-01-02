//! Opt-in automation endpoint: lets tests and AI agents drive a running app.
//!
//! An app started with `IRUI_AUTOMATION=1` (or `IRUI_AUTOMATION=127.0.0.1:PORT`)
//! listens on a loopback TCP port. Each request is one JSON object per line and
//! gets one JSON reply per line. The `irui mcp --attach ADDR` server speaks this
//! protocol, so an MCP client can click, type, read the accessibility tree and
//! take screenshots of any IRUI app.
//!
//! The winit runners (`run_windowed`, `run_windowed_cpu`) and the native
//! Win32 host (`irui::run_native`) start the endpoint on their own when the
//! variable is set and the `automation` feature is on.
//! Other hosts create an [`Automation`] and call [`Automation::poll_with`]
//! from their event loop, passing a closure that renders one frame.
//!
//! Requests (`"cmd"` selects the command; an optional `"id"` is echoed back):
//!
//! | `cmd` | Arguments | Reply |
//! | --- | --- | --- |
//! | `info` | | toolkit name, version, protocol, viewport |
//! | `tree` | | accessibility nodes (`id`, `parent`, `role`, `label`, `rect`, state) |
//! | `texts` | | every text item in the current scene |
//! | `stats` | | frame counters (`frames`, `skippedFrames`, `paintSkippedFrames`, ...) |
//! | `click` | target | runs the click; `frames` it took |
//! | `hover` | target | moves the pointer |
//! | `scroll` | target, `dy` | scrolls by `dy` pixels at the target |
//! | `focus` | `node` | moves keyboard focus |
//! | `type` | `text` | inserts text into the focused input |
//! | `paste` | `text` | pastes text into the focused input |
//! | `key` | `key` | presses `Tab`, `BackTab`, `Enter`, `Space`, `Left`, `Right`, `Up`, `Down`, `Home`, `End`, `Delete`, `Backspace`, `PageUp`, `PageDown`, or `Escape` |
//! | `screenshot` | | `width`, `height` and base64 `rgb` bytes (row-major, 3 bytes per pixel) |
//!
//! A target is `{"node": "<id>"}` from `tree`, `{"label": "Save"}` with an
//! optional `"role"`, or `{"x": 10, "y": 20}` in viewport pixels. Node ids are
//! strings because they do not fit in a JSON double.
//!
//! Widgets without a `Ui::key` get ids from their position, so after a list
//! reorders an id can name a different row. A node target may carry
//! `"expect": {"label": ..., "row": [...]}`, copied from that node in `tree`
//! (`row` lists the labels of its siblings on the same line); the request
//! then fails instead of acting if the node no longer matches.
//!
//! A request that times out before execution is cancelled. If execution
//! started before the timeout, the reply reports that its outcome is unknown.
//!
//! The endpoint only binds loopback addresses. While it is on, any local
//! process can drive the app, so enable it only for tests and agent sessions.
//! It serves 16 connections at a time, and one that stalls for 10 s in the
//! middle of a request or reply is closed. A connection whose first line is
//! not a JSON object is closed too, so a web page cannot post commands to it.

use crate::ui::{App, FrameInput, Program};
use irui_core::core::{KeyAction, NodeId, Point};
use irui_core::tree::{AccessNode, AccessRole};
use serde_json::{json, Map, Value};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Environment variable that turns the endpoint on in the built-in runners.
pub const ENV_VAR: &str = "IRUI_AUTOMATION";
/// When set, the runner writes the bound address to this file (useful with port 0).
pub const ADDR_FILE_ENV_VAR: &str = "IRUI_AUTOMATION_ADDR_FILE";
/// When set to a non-empty value, every automation request must carry a matching
/// `"token"` field.
pub const TOKEN_ENV_VAR: &str = "IRUI_AUTOMATION_TOKEN";
/// Protocol version reported by `info`.
pub const PROTOCOL_VERSION: u32 = 1;
/// Longest accepted request line.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// How long a connection waits for the app's event loop to answer.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a client may take over one request line, or block one reply.
const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Connections served at once; also the most requests answered per poll.
const MAX_CONNECTIONS: usize = 16;

struct Job {
    req: Value,
    reply: Sender<Value>,
    claimed: Arc<AtomicBool>,
}

impl Job {
    fn answer<P: Program>(
        self,
        app: &mut App<P>,
        frame: &mut dyn FnMut(&mut App<P>, &FrameInput),
    ) -> usize {
        if self.claimed.swap(true, Ordering::Relaxed) {
            return 0;
        }
        let _ = self.reply.send(handle_request(app, &self.req, frame));
        1
    }
}

/// A loopback automation endpoint whose requests are answered on the UI thread.
pub struct Automation {
    rx: Receiver<Job>,
    addr: SocketAddr,
    stopping: Arc<AtomicBool>,
    listener: Option<thread::JoinHandle<()>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Automation {
    /// Listen on `addr` (loopback only). `wake` is called from the network
    /// thread whenever a request arrives, so a sleeping event loop can poll.
    pub fn bind(
        addr: impl ToSocketAddrs,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::bind_inner(addr, None, wake)
    }

    /// Listen on `addr` (loopback only) requiring every JSON request to carry
    /// a matching `"token"` field (verified in constant time).
    pub fn bind_with_token(
        addr: impl ToSocketAddrs,
        token: impl Into<String>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let token = token.into();
        if token.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "IRUI automation auth token must not be empty",
            ));
        }
        Self::bind_inner(addr, Some(Arc::<str>::from(token)), wake)
    }

    fn bind_inner(
        addr: impl ToSocketAddrs,
        token: Option<Arc<str>>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let addrs: Vec<_> = addr
            .to_socket_addrs()?
            .filter(|a| a.ip().is_loopback())
            .collect();
        if addrs.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "IRUI automation only listens on loopback addresses",
            ));
        }
        let listener = TcpListener::bind(&addrs[..])?;
        let addr = listener.local_addr()?;
        let (tx, rx) = mpsc::channel();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let stopping = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::clone(&stopping);
        let wake_jobs = Arc::clone(&wake);
        let open = Arc::new(AtomicUsize::new(0));
        let listener = thread::Builder::new()
            .name("irui-automation".into())
            .spawn(move || {
                for connection in listener.incoming() {
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let stream = match connection {
                        Ok(stream) => stream,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => {
                            eprintln!("irui automation: accept failed: {error}");
                            break;
                        }
                    };
                    // Only this thread adds, so the check cannot race.
                    if open.load(Ordering::Acquire) >= MAX_CONNECTIONS {
                        refuse(stream);
                        continue;
                    }
                    open.fetch_add(1, Ordering::AcqRel);
                    let slot = Slot(Arc::clone(&open));
                    let (tx, wake, token) = (tx.clone(), wake_jobs.clone(), token.clone());
                    if let Err(error) = thread::Builder::new()
                        .name("irui-automation-conn".into())
                        .spawn(move || {
                            let _slot = slot;
                            serve_connection(stream, &tx, &*wake, token.as_deref());
                        })
                    {
                        eprintln!("irui automation: could not serve connection: {error}");
                    }
                }
            })?;
        Ok(Self {
            rx,
            addr,
            stopping,
            listener: Some(listener),
            wake,
        })
    }

    /// Start the endpoint when [`ENV_VAR`] is set: `1` picks a free port on
    /// 127.0.0.1, anything else is used as the address. Prints the bound
    /// address to stderr and, if [`ADDR_FILE_ENV_VAR`] is set, writes it there.
    pub fn from_env(wake: impl Fn() + Send + Sync + 'static) -> Option<io::Result<Self>> {
        let v = std::env::var(ENV_VAR)
            .ok()
            .filter(|v| !v.is_empty() && v != "0")?;
        let addr = if v == "1" { "127.0.0.1:0" } else { v.as_str() };
        let token = std::env::var(TOKEN_ENV_VAR).ok().filter(|t| !t.is_empty());
        let bound = match token {
            Some(tok) => Self::bind_with_token(addr, tok, wake),
            None => Self::bind(addr, wake),
        };
        Some(bound.and_then(|a| {
            eprintln!("irui automation: listening on {}", a.addr);
            if let Some(path) = std::env::var_os(ADDR_FILE_ENV_VAR) {
                std::fs::write(path, a.addr.to_string())?;
            }
            Ok(a)
        }))
    }

    /// The bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Answer pending requests, rendering frames with [`App::frame`].
    pub fn poll<P: Program>(&self, app: &mut App<P>) -> usize {
        self.poll_with(app, |a, i| {
            a.frame(i);
        })
    }

    /// Answer pending requests. `frame` must render one frame of `app`
    /// with the given input on the host's real device, so the window shows
    /// what the agent did. A busy client cannot hold the event loop: after
    /// a batch of requests this calls `wake` again and returns.
    pub fn poll_with<P: Program>(
        &self,
        app: &mut App<P>,
        mut frame: impl FnMut(&mut App<P>, &FrameInput),
    ) -> usize {
        let mut n = 0;
        for _ in 0..MAX_CONNECTIONS {
            let Ok(job) = self.rx.try_recv() else {
                return n;
            };
            n += job.answer(app, &mut frame);
        }
        (self.wake)();
        n
    }

    /// Wait up to `timeout` for a request, then answer it and others
    /// already queued. For headless hosts that have nothing else to do.
    pub fn wait_with<P: Program>(
        &self,
        app: &mut App<P>,
        timeout: Duration,
        mut frame: impl FnMut(&mut App<P>, &FrameInput),
    ) -> usize {
        match self.rx.recv_timeout(timeout) {
            Ok(job) => job.answer(app, &mut frame) + self.poll_with(app, frame),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => 0,
        }
    }
}

impl Drop for Automation {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        let Some(listener) = self.listener.take() else {
            return;
        };
        // Wake the blocking accept without polling while the host is idle.
        if !listener.is_finished() {
            match TcpStream::connect_timeout(&self.addr, Duration::from_millis(250)) {
                Err(error) if !listener.is_finished() => {
                    eprintln!("irui automation: could not wake listener for shutdown: {error}");
                    return;
                }
                _ => {}
            }
        }
        if listener.join().is_err() {
            eprintln!("irui automation: listener thread panicked");
        }
    }
}

/// One of the [`MAX_CONNECTIONS`] places, freed when dropped.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn refuse(mut stream: TcpStream) {
    let mut bytes =
        serde_json::to_vec(&error_reply(&Value::Null, "too many connections")).unwrap_or_default();
    bytes.push(b'\n');
    // Best effort: the connection is dropped either way.
    let _ = stream
        .set_write_timeout(Some(Duration::from_millis(250)))
        .and_then(|_| stream.write_all(&bytes));
}

/// Read the next request into `line`; `Some(true)` means it was longer than
/// [`MAX_REQUEST_BYTES`] and was dropped, `None` that the client hung up.
/// Waiting for a line to start is unbounded, but once it has, the rest must
/// arrive within `limit`.
fn read_request(
    reader: &mut BufReader<TcpStream>,
    line: &mut Vec<u8>,
    limit: Duration,
) -> io::Result<Option<bool>> {
    line.clear();
    let mut deadline: Option<Instant> = None;
    let mut oversized = false;
    loop {
        let left = match deadline {
            None => None,
            Some(at) => Some(
                at.checked_duration_since(Instant::now())
                    .filter(|left| !left.is_zero())
                    .ok_or(io::ErrorKind::TimedOut)?,
            ),
        };
        reader.get_ref().set_read_timeout(left)?;
        let chunk = match reader.fill_buf() {
            Ok(chunk) => chunk,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok((oversized || !line.is_empty()).then_some(oversized));
        }
        deadline.get_or_insert_with(|| Instant::now() + limit);
        let end = chunk.iter().position(|&b| b == b'\n');
        let take = end.map_or(chunk.len(), |i| i + 1);
        oversized |= line.len() + end.unwrap_or(chunk.len()) > MAX_REQUEST_BYTES;
        if !oversized {
            line.extend_from_slice(&chunk[..take]);
        }
        reader.consume(take);
        if end.is_some() {
            return Ok(Some(oversized));
        }
    }
}

/// Constant-time comparison for shared automation tokens.
fn token_eq(expected: &str, provided: &str) -> bool {
    let (a, b) = (expected.as_bytes(), provided.as_bytes());
    let mut diff = a.len() ^ b.len();
    // Iterate at least 64 bytes so short expected token lengths aren't leaked
    // by loop-count timing when `provided` is shorter.
    let len = a.len().max(b.len()).max(64);
    for i in 0..len {
        let ba = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(ba ^ bb);
    }
    diff == 0
}

fn serve_connection(
    stream: TcpStream,
    tx: &Sender<Job>,
    wake: &(dyn Fn() + Send + Sync),
    token: Option<&str>,
) {
    let Ok(mut out) = stream.try_clone() else {
        return;
    };
    if out.set_write_timeout(Some(IO_TIMEOUT)).is_err() {
        return;
    }
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    // A web page can post to a loopback port, but its first line is always an
    // HTTP request line, never JSON. Close such a connection before its body.
    let mut first = true;
    loop {
        let Ok(Some(oversized)) = read_request(&mut reader, &mut line, IO_TIMEOUT) else {
            return;
        };
        let mut close = false;
        let reply = if !oversized && line.iter().all(u8::is_ascii_whitespace) {
            continue;
        } else if oversized {
            close = first;
            error_reply(&Value::Null, "request exceeds 64 KiB")
        } else {
            match serde_json::from_slice::<Value>(&line) {
                Ok(req) if req.is_object() => {
                    let id = req.get("id").cloned().unwrap_or(Value::Null);
                    if let Some(expected) = token {
                        let ok = req
                            .get("token")
                            .and_then(Value::as_str)
                            .is_some_and(|got| token_eq(expected, got));
                        if !ok {
                            let reply = error_reply(&id, "unauthorized: missing or invalid token");
                            let _ = serde_json::to_writer(&mut out, &reply);
                            let _ = out.write_all(b"\n");
                            let _ = out.flush();
                            return;
                        }
                    }
                    let (rtx, rrx) = mpsc::channel();
                    let claimed = Arc::new(AtomicBool::new(false));
                    let job = Job {
                        req,
                        reply: rtx,
                        claimed: Arc::clone(&claimed),
                    };
                    if tx.send(job).is_err() {
                        return;
                    }
                    wake();
                    match rrx.recv_timeout(REPLY_TIMEOUT) {
                        Ok(reply) => reply,
                        Err(RecvTimeoutError::Disconnected) => {
                            error_reply(&id, "the app stopped before replying")
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            // The host and timeout race to claim the same request.
                            let msg = if claimed.swap(true, Ordering::Relaxed) {
                                "the app started the request but did not reply within 10 s; outcome unknown"
                            } else {
                                "the request timed out before the app started it"
                            };
                            error_reply(&id, msg)
                        }
                    }
                }
                Ok(_) => {
                    close = first;
                    error_reply(&Value::Null, "expected a JSON object")
                }
                Err(e) => {
                    close = first;
                    error_reply(&Value::Null, &format!("invalid JSON: {e}"))
                }
            }
        };
        first = false;
        let mut bytes = serde_json::to_vec(&reply).unwrap_or_default();
        bytes.push(b'\n');
        if out.write_all(&bytes).and_then(|_| out.flush()).is_err() || close {
            return;
        }
    }
}

fn attach_id(mut v: Value, id: &Value) -> Value {
    if !id.is_null() {
        v["id"] = id.clone();
    }
    v
}

fn error_reply(id: &Value, msg: &str) -> Value {
    attach_id(json!({"ok": false, "error": msg}), id)
}

/// Answer one automation request against `app`. Hosts normally go through
/// [`Automation`]; this entry point lets an in-process driver (such as the
/// MCP server's built-in demo) share the same protocol.
pub fn handle_request<P: Program>(
    app: &mut App<P>,
    req: &Value,
    frame: &mut dyn FnMut(&mut App<P>, &FrameInput),
) -> Value {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let reply = match req
        .as_object()
        .ok_or_else(|| "expected a JSON object".to_owned())
        .and_then(|obj| run(app, obj, frame))
    {
        Ok(mut v) => {
            v["ok"] = Value::Bool(true);
            v
        }
        Err(e) => json!({"ok": false, "error": e}),
    };
    attach_id(reply, &id)
}

type Frame<'a, P> = &'a mut dyn FnMut(&mut App<P>, &FrameInput);

fn str_arg<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("expected a \"{key}\" string"))
}

fn send_frames<P: Program>(
    app: &mut App<P>,
    frame: Frame<'_, P>,
    inputs: &[FrameInput],
) -> Result<Value, String> {
    for input in inputs {
        frame(app, input);
    }
    Ok(json!({ "frames": inputs.len() }))
}

fn run<P: Program>(
    app: &mut App<P>,
    obj: &Map<String, Value>,
    frame: Frame<'_, P>,
) -> Result<Value, String> {
    let cmd = str_arg(obj, "cmd")?;
    let idle = FrameInput::default();
    match cmd {
        "info" => Ok(json!({
            "toolkit": "irui",
            "version": crate::VERSION,
            "protocol": PROTOCOL_VERSION,
            "viewport": [app.viewport.w, app.viewport.h],
        })),
        "tree" => Ok(json!({ "nodes": tree_json(&app.accessibility_tree()) })),
        "texts" => Ok(json!({ "texts": app.scene_texts() })),
        "stats" => {
            let s = &app.stats;
            Ok(json!({
                "frames": s.frames,
                "skippedFrames": s.skipped_frames,
                "paintSkippedFrames": s.paint_skipped_frames,
                "nodesTotal": s.nodes_total,
                "itemsTotal": s.items_total,
                "batchesTotal": s.batches_total,
                "wakePending": app.wake_deadline().is_some(),
            }))
        }
        "click" => {
            let button = obj.get("button").and_then(Value::as_str).unwrap_or("left");
            let count = obj
                .get("count")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 3) as u8;
            let mods = irui_core::text_edit::KeyMods {
                shift: obj.get("shift").and_then(Value::as_bool).unwrap_or(false),
                word: obj.get("word").and_then(Value::as_bool).unwrap_or(false),
            };
            let plain_left = button == "left" && count == 1 && !mods.shift && !mods.word;
            match target(app, obj)? {
                Target::Node(n) if n.disabled => {
                    Err(format!("node {} ({:?}) is disabled", n.id, n.label))
                }
                Target::Node(n)
                    if plain_left && n.role.is_clickable() && !app.is_custom_widget(n.id) =>
                {
                    send_frames(
                        app,
                        frame,
                        &[
                            FrameInput {
                                access_click: Some(n.id),
                                ..Default::default()
                            },
                            idle,
                        ],
                    )
                }
                t => {
                    let p = t.point();
                    let press = match button {
                        "left" => FrameInput {
                            mouse: Some(p),
                            click_edge: true,
                            click_count: count,
                            mouse_down: true,
                            mods,
                            ..Default::default()
                        },
                        "right" => FrameInput {
                            mouse: Some(p),
                            right_click: true,
                            mods,
                            ..Default::default()
                        },
                        "middle" => FrameInput {
                            mouse: Some(p),
                            middle_click: true,
                            mods,
                            ..Default::default()
                        },
                        other => return Err(format!("unknown mouse button {other:?}")),
                    };
                    send_frames(
                        app,
                        frame,
                        &[
                            press,
                            FrameInput {
                                mouse: Some(p),
                                mods,
                                ..Default::default()
                            },
                            idle,
                        ],
                    )
                }
            }
        }
        "drag" => {
            let coord = |k: &str| {
                obj.get(k)
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .map(|v| v as f32)
                    .ok_or_else(|| format!("drag needs a finite {k:?} coordinate"))
            };
            let from = Point::new(coord("from_x")?, coord("from_y")?);
            let to = Point::new(coord("to_x")?, coord("to_y")?);
            let steps = obj
                .get("steps")
                .and_then(Value::as_u64)
                .unwrap_or(4)
                .clamp(1, 64) as usize;
            let mut frames = Vec::with_capacity(steps + 3);
            frames.push(FrameInput {
                mouse: Some(from),
                click_edge: true,
                mouse_down: true,
                ..Default::default()
            });
            for i in 1..=steps {
                let t = i as f32 / steps as f32;
                let p = Point::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
                frames.push(FrameInput {
                    mouse: Some(p),
                    mouse_down: true,
                    ..Default::default()
                });
            }
            frames.push(FrameInput {
                mouse: Some(to),
                ..Default::default()
            });
            frames.push(idle);
            send_frames(app, frame, &frames)
        }
        "hover" => {
            let p = target(app, obj)?.point();
            send_frames(
                app,
                frame,
                &[FrameInput {
                    mouse: Some(p),
                    ..Default::default()
                }],
            )
        }
        "scroll" => {
            let dy = obj
                .get("dy")
                .and_then(Value::as_f64)
                .filter(|d| d.is_finite())
                .ok_or("scroll needs a finite \"dy\" in pixels")?;
            let p = target(app, obj)?.point();
            send_frames(
                app,
                frame,
                &[
                    FrameInput {
                        mouse: Some(p),
                        scroll_y: dy as f32,
                        ..Default::default()
                    },
                    idle,
                ],
            )
        }
        "focus" => {
            let n = match target(app, obj)? {
                Target::Node(n) if n.focusable => n,
                Target::Node(n) => return Err(format!("node {} is not focusable", n.id)),
                Target::Point(_) => return Err("focus needs a node or label".into()),
            };
            app.set_focus_by_id(Some(n.id));
            app.request_repaint(n.id);
            send_frames(app, frame, &[idle])
        }
        "type" | "paste" => {
            let text = str_arg(obj, "text")?.to_owned();
            let input = if cmd == "type" {
                FrameInput {
                    text,
                    ..Default::default()
                }
            } else {
                FrameInput {
                    paste: Some(text),
                    ..Default::default()
                }
            };
            send_frames(app, frame, &[input, idle])
        }
        "key" => {
            let name = str_arg(obj, "key")?;
            let mods = irui_core::text_edit::KeyMods {
                shift: obj.get("shift").and_then(Value::as_bool).unwrap_or(false),
                word: obj.get("word").and_then(Value::as_bool).unwrap_or(false),
            };
            let input = if name == "Backspace" {
                FrameInput {
                    backspace: true,
                    mods,
                    ..Default::default()
                }
            } else {
                FrameInput {
                    key: Some(parse_key(name).ok_or_else(|| format!("unknown key {name:?}"))?),
                    mods,
                    ..Default::default()
                }
            };
            send_frames(app, frame, &[input, idle])
        }
        "resize" => {
            let dim = |k: &str| {
                obj.get(k)
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 1.0 && *v <= 8192.0)
                    .map(|v| v as f32)
                    .ok_or_else(|| format!("resize needs a finite {k:?} between 1 and 8192"))
            };
            let (w, h) = (dim("width")?, dim("height")?);
            app.resize(irui_core::core::Size::new(w, h));
            send_frames(app, frame, &[idle])
        }
        "theme" => {
            let mode = str_arg(obj, "mode")?;
            let theme = match mode {
                "dark" => irui_core::theme::Theme::dark(),
                "light" => irui_core::theme::Theme::light(),
                other => return Err(format!("unknown theme {other:?}; expected dark or light")),
            };
            app.set_theme(theme);
            send_frames(app, frame, &[idle])
        }
        "screenshot" => {
            let (w, h, rgb) = screenshot(app);
            Ok(json!({ "width": w, "height": h, "format": "rgb8", "rgb": base64_encode(&rgb) }))
        }
        other => Err(format!("unknown command {other:?}")),
    }
}

enum Target {
    Node(AccessNode),
    Point(Point),
}
impl Target {
    fn point(&self) -> Point {
        match self {
            Target::Node(n) => crate::ui::rect_center(n.rect),
            Target::Point(p) => *p,
        }
    }
}

fn target<P: Program>(app: &App<P>, obj: &Map<String, Value>) -> Result<Target, String> {
    if let Some(v) = obj.get("node") {
        let id = parse_node_id(v).ok_or("\"node\" must be a node id string from tree")?;
        let mut nodes = app.accessibility_tree();
        let i = nodes
            .iter()
            .position(|n| n.id == id)
            .ok_or_else(|| format!("no node {id} in the current tree"))?;
        if let Some(expect) = obj.get("expect") {
            check_expected(&nodes, i, expect)?;
        }
        return Ok(Target::Node(nodes.swap_remove(i)));
    }
    if obj.contains_key("expect") {
        return Err("\"expect\" needs a \"node\" target".into());
    }
    if let Some(label) = obj.get("label") {
        let label = label.as_str().ok_or("\"label\" must be a string")?;
        let role = match obj.get("role") {
            None => None,
            Some(r) => Some(r.as_str().and_then(parse_role).ok_or(
                "unknown \"role\"; use button, slider, textInput, progressBar, text or generic",
            )?),
        };
        let nodes = app.accessibility_tree();
        let matches = |n: &&AccessNode| n.label == label && role.is_none_or(|r| n.role == r);
        // Prefer actionable nodes when a button and a text share a label.
        return nodes
            .iter()
            .filter(matches)
            .min_by_key(|n| n.role == AccessRole::Text)
            .cloned()
            .map(Target::Node)
            .ok_or_else(|| format!("no node labelled {label:?}"));
    }
    let (Some(x), Some(y)) = (
        obj.get("x").and_then(Value::as_f64),
        obj.get("y").and_then(Value::as_f64),
    ) else {
        return Err(
            "expected a target: {\"node\": id}, {\"label\": text} or {\"x\", \"y\"}".into(),
        );
    };
    if !(x >= 0.0 && y >= 0.0 && x < f64::from(app.viewport.w) && y < f64::from(app.viewport.h)) {
        return Err(format!(
            "point ({x}, {y}) is outside the {}x{} viewport",
            app.viewport.w, app.viewport.h
        ));
    }
    Ok(Target::Point(Point::new(x as f32, y as f32)))
}

/// Unkeyed widgets get position-based ids, so after a list reorders the same
/// id can name another row's button. Refuse to act unless the node still has
/// the label and row the caller read.
fn check_expected(nodes: &[AccessNode], i: usize, expect: &Value) -> Result<(), String> {
    let expect = expect
        .as_object()
        .ok_or("\"expect\" must be an object with \"label\" and/or \"row\"")?;
    let (n, row) = (&nodes[i], &rows(nodes)[i]);
    let label_ok = match expect.get("label") {
        None => true,
        Some(Value::String(l)) => *l == n.label,
        Some(_) => return Err("\"expect.label\" must be a string".into()),
    };
    let row_ok = match expect.get("row") {
        None => true,
        Some(Value::Array(want)) => want
            .iter()
            .map(Value::as_str)
            .eq(row.iter().map(|l| Some(*l))),
        Some(_) => return Err("\"expect.row\" must be an array of labels".into()),
    };
    if label_ok && row_ok {
        return Ok(());
    }
    Err(format!(
        "node {} changed since it was read: expected label {} in row {}, found {:?} in row {:?}. \
         The UI was re-rendered (a list may have reordered); read the tree again and pick the node anew.",
        n.id,
        expect.get("label").unwrap_or(&Value::Null),
        expect.get("row").unwrap_or(&Value::Null),
        n.label,
        row,
    ))
}

/// For each node, the labels of nodes with the same parent whose rects share a
/// horizontal band with it, in tree order. Identical buttons in a list (a
/// "Delete" on every row) differ by their row.
pub fn rows(nodes: &[AccessNode]) -> Vec<Vec<&str>> {
    let mut groups: std::collections::HashMap<Option<NodeId>, Vec<usize>> = Default::default();
    for (i, n) in nodes.iter().enumerate() {
        groups.entry(n.parent).or_default().push(i);
    }
    let mut rows = vec![Vec::new(); nodes.len()];
    for mut group in groups.into_values() {
        group.sort_by(|&a, &b| nodes[a].rect.y.total_cmp(&nodes[b].rect.y));
        // Sorted by top edge, so later siblings overlap `i` until one starts below it.
        for (k, &i) in group.iter().enumerate() {
            let a = nodes[i].rect;
            for &j in &group[k + 1..] {
                let b = nodes[j].rect;
                if b.y >= a.bottom() {
                    break;
                }
                if b.bottom() > a.y {
                    rows[i].push(j);
                    rows[j].push(i);
                }
            }
        }
    }
    rows.into_iter()
        .map(|mut row| {
            row.sort_unstable();
            row.into_iter().map(|j| nodes[j].label.as_str()).collect()
        })
        .collect()
}

fn parse_node_id(v: &Value) -> Option<NodeId> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }
}

/// Protocol name of an accessibility role.
pub fn role_name(role: AccessRole) -> &'static str {
    match role {
        AccessRole::Button => "button",
        AccessRole::CheckBox => "checkBox",
        AccessRole::RadioButton => "radioButton",
        AccessRole::Switch => "switch",
        AccessRole::ComboBox => "comboBox",
        AccessRole::Tab => "tab",
        AccessRole::TabList => "tablist",
        AccessRole::TabPanel => "tabpanel",
        AccessRole::Menu => "menu",
        AccessRole::MenuItem => "menuItem",
        AccessRole::Dialog => "dialog",
        AccessRole::Heading => "heading",
        AccessRole::Link => "link",
        AccessRole::List => "list",
        AccessRole::Tree => "tree",
        AccessRole::Table => "table",
        AccessRole::Slider => "slider",
        AccessRole::TextInput => "textInput",
        AccessRole::ProgressBar => "progressBar",
        AccessRole::Text => "text",
        AccessRole::Generic => "generic",
    }
}
fn parse_role(s: &str) -> Option<AccessRole> {
    [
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
    ]
    .into_iter()
    .find(|&r| role_name(r) == s)
}
fn parse_key(s: &str) -> Option<KeyAction> {
    Some(match s {
        "Left" => KeyAction::Left,
        "Right" => KeyAction::Right,
        "Up" => KeyAction::Up,
        "Down" => KeyAction::Down,
        "Home" => KeyAction::Home,
        "End" => KeyAction::End,
        "Delete" => KeyAction::Delete,
        "Tab" => KeyAction::Tab,
        "BackTab" => KeyAction::BackTab,
        "Enter" => KeyAction::Enter,
        "Space" => KeyAction::Space,
        "PageUp" => KeyAction::PageUp,
        "PageDown" => KeyAction::PageDown,
        "Escape" => KeyAction::Escape,
        _ => return None,
    })
}

/// The accessibility tree in protocol form.
pub fn tree_json(nodes: &[AccessNode]) -> Value {
    nodes
        .iter()
        .zip(rows(nodes))
        .map(|(n, row)| {
            let mut node = json!({
                "row": row,
                "id": n.id.to_string(),
                "parent": n.parent.map(|p| p.to_string()),
                "role": role_name(n.role),
                "label": n.label,
                "rect": [n.rect.x, n.rect.y, n.rect.w, n.rect.h],
                "focused": n.focused,
                "disabled": n.disabled,
                "focusable": n.focusable,
            });
            if n.checked_mixed {
                node["checked"] = "mixed".into();
            } else if let Some(checked) = n.checked {
                node["checked"] = checked.into();
            }
            if let Some((min, max, step)) = n.value_range {
                if min.is_finite() {
                    node["value_min"] = min.into();
                }
                if max.is_finite() {
                    node["value_max"] = max.into();
                }
                node["value_step"] = step.into();
            }
            if let Some(value) = n.value {
                node["value"] = value.into();
            }
            if let Some(expanded) = n.expanded {
                node["expanded"] = expanded.into();
            }
            if let Some(selected) = n.selected {
                node["selected"] = selected.into();
            }
            if n.invalid {
                node["invalid"] = true.into();
            }
            if n.required {
                node["required"] = true.into();
            }
            match n.live {
                irui_core::tree::AccessLive::Off => {}
                irui_core::tree::AccessLive::Polite => node["live"] = "polite".into(),
                irui_core::tree::AccessLive::Assertive => node["live"] = "assertive".into(),
            }
            node
        })
        .collect()
}

/// Render the app's current scene with the CPU rasterizer and return
/// `(width, height, rgb8)`. GPU hosts get the same scene, painted in software.
pub fn screenshot<P: Program>(app: &App<P>) -> (u32, u32, Vec<u8>) {
    let (w, h) = (
        app.viewport.w.max(0.0) as u32,
        app.viewport.h.max(0.0) as u32,
    );
    if w == 0 || h == 0 || w.checked_mul(h).is_none_or(|n| n > 1 << 26) {
        return (0, 0, Vec::new());
    }
    let r = app.rasterize_snapshot(w, h, app.scene());
    let mut rgb = vec![0; r.fb.len() * 3];
    for (dest, pixel) in rgb.as_chunks_mut::<3>().0.iter_mut().zip(&r.fb) {
        let [_, red, green, blue] = pixel.to_be_bytes();
        *dest = [red, green, blue];
    }
    (w, h, rgb)
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn base64_encode(bytes: &[u8]) -> String {
    static PAIRS: [[u8; 2]; 4096] = {
        let mut pairs = [[0; 2]; 4096];
        let mut index = 0;
        while index < pairs.len() {
            pairs[index] = [B64[index >> 6], B64[index & 63]];
            index += 1;
        }
        pairs
    };
    fn encode([first, second, third]: [u8; 3]) -> [u8; 4] {
        let bits = u32::from_be_bytes([0, first, second, third]) as usize;
        let [high, upper] = PAIRS[bits >> 12];
        let [lower, low] = PAIRS[bits & 4095];
        [high, upper, lower, low]
    }
    fn encode_chunk(input: &[[u8; 3]], output: &mut [[u8; 4]]) {
        for (&triple, dest) in input.iter().zip(output) {
            *dest = encode(triple);
        }
    }
    let (triples, tail) = bytes.as_chunks::<3>();
    let mut encoded = vec![0; bytes.len().div_ceil(3) * 4];
    let output = encoded.as_chunks_mut::<4>().0;
    if cfg!(not(target_family = "wasm")) && triples.len() >= 1024 * 1024 {
        let workers = std::thread::available_parallelism().map_or(1, |count| count.get().min(4));
        let chunk = triples.len().div_ceil(workers);
        std::thread::scope(|scope| {
            for (input, dest) in triples.chunks(chunk).zip(output.chunks_mut(chunk)) {
                scope.spawn(move || encode_chunk(input, dest));
            }
        });
    } else {
        encode_chunk(triples, output);
    }
    if !tail.is_empty() {
        let mut padded = [0; 3];
        padded[..tail.len()].copy_from_slice(tail);
        let mut last = encode(padded);
        last[tail.len() + 1..].fill(b'=');
        output[triples.len()] = last;
    }
    String::from_utf8(encoded).expect("base64 alphabet is ASCII")
}

/// Decode standard base64 (padding optional). Returns `None` on bad input.
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for &c in s {
        let v = B64.iter().position(|&b| b == c)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        for len in 0..12 {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let enc = base64_encode(&data);
            assert_eq!(enc.len() % 4, 0);
            assert_eq!(base64_decode(&enc).unwrap(), data);
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
        let mut large = b"Man".repeat(1024 * 1024 + 3);
        large.push(b'M');
        assert_eq!(
            base64_encode(&large),
            "TWFu".repeat(1024 * 1024 + 3) + "TQ=="
        );
        assert!(base64_decode("!!").is_none());
    }

    #[test]
    fn poll_and_wait_skip_requests_cancelled_before_execution() {
        use crate::effect::Task;
        use crate::ui::Ui;
        use irui_core::core::Size;

        struct Counter;
        impl Program for Counter {
            type Model = u32;
            type Msg = ();
            fn update(_: &mut u32, (): ()) -> Task<()> {
                Task::none()
            }
            fn view(count: &mut u32, ui: &mut Ui<'_, ()>) {
                if ui.button("Add") {
                    *count += 1;
                }
            }
        }

        let (send, rx) = mpsc::channel();
        let endpoint = Automation {
            rx,
            addr: "127.0.0.1:0".parse().unwrap(),
            stopping: Arc::new(AtomicBool::new(false)),
            listener: None,
            wake: Arc::new(|| {}),
        };
        let mut app = App::<Counter>::new(0, Size::new(100.0, 100.0));
        app.frame(&FrameInput::default());
        for wait in [false, true] {
            let (reply, result) = mpsc::channel();
            send.send(Job {
                req: json!({"cmd": "click", "label": "Add"}),
                reply,
                claimed: Arc::new(AtomicBool::new(true)),
            })
            .unwrap();
            let answered = if wait {
                endpoint.wait_with(&mut app, Duration::ZERO, |a, i| {
                    a.frame(i);
                })
            } else {
                endpoint.poll(&mut app)
            };
            assert_eq!(answered, 0);
            assert_eq!(result.recv(), Err(mpsc::RecvError));
            assert_eq!(app.model, 0);
        }
    }

    #[test]
    fn node_action_refuses_an_id_that_moved_to_another_row() {
        use crate::effect::Task;
        use crate::ui::Ui;
        use irui_core::core::Size;
        use irui_core::geom::Style;

        /// Unkeyed rows, so each Delete's id comes from its position.
        struct Invoices;
        impl Program for Invoices {
            type Model = Vec<u32>;
            type Msg = ();
            fn update(_: &mut Vec<u32>, (): ()) -> Task<()> {
                Task::none()
            }
            fn view(invoices: &mut Vec<u32>, ui: &mut Ui<'_, ()>) {
                let mut delete = None;
                ui.column(Style::default(), |ui| {
                    for (i, n) in invoices.iter().enumerate() {
                        ui.row(Style::default(), |ui| {
                            ui.label(format!("Invoice {n}"));
                            if ui.button("Delete") {
                                delete = Some(i);
                            }
                        });
                    }
                });
                if let Some(i) = delete {
                    invoices.remove(i);
                }
            }
        }

        let mut app = App::<Invoices>::new(vec![1, 2], Size::new(200.0, 200.0));
        app.frame(&FrameInput::default());
        let call = |app: &mut App<Invoices>, req: Value| {
            handle_request(app, &req, &mut |a, i| {
                a.frame(i);
            })
        };
        let delete_of = |tree: &Value, invoice: &str| {
            let node = tree["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n["label"] == "Delete" && n["row"] == json!([invoice]))
                .unwrap_or_else(|| panic!("no Delete beside {invoice} in {tree}"))
                .clone();
            json!({"cmd": "click", "node": node["id"],
                   "expect": {"label": node["label"], "row": node["row"]}})
        };
        let stale = delete_of(&call(&mut app, json!({"cmd": "tree"})), "Invoice 1");

        // The list refreshes between reading the tree and clicking.
        app.model.reverse();
        app.frame(&FrameInput::default());
        let old_id = parse_node_id(&stale["node"]).unwrap();
        assert_eq!(
            app.accessibility_tree()
                .iter()
                .find(|n| n.id == old_id)
                .map(|n| n.label.as_str()),
            Some("Delete"),
            "the old id must now name invoice 2's button for this test to mean anything"
        );
        let reply = call(&mut app, stale);
        assert_eq!(reply["ok"], false, "{reply}");
        assert!(
            reply["error"]
                .as_str()
                .unwrap()
                .contains("changed since it was read"),
            "{reply}"
        );
        assert_eq!(app.model, [2, 1]);

        let fresh = delete_of(&call(&mut app, json!({"cmd": "tree"})), "Invoice 1");
        assert_eq!(call(&mut app, fresh)["ok"], true);
        assert_eq!(app.model, [2]);

        let bad = call(
            &mut app,
            json!({"cmd": "click", "label": "Delete", "expect": {}}),
        );
        assert_eq!(bad["error"], "\"expect\" needs a \"node\" target");
    }

    #[test]
    fn dropping_endpoint_releases_its_listener() {
        let automation = Automation::bind("127.0.0.1:0", || {}).unwrap();
        let addr = automation.local_addr();
        drop(automation);
        assert!(Automation::bind(addr, || {}).is_ok());
    }

    #[test]
    fn a_request_that_stalls_midway_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let mut reader = BufReader::new(listener.accept().unwrap().0);
        let mut line = Vec::new();
        let limit = Duration::from_millis(200);
        client.write_all(b"{}\n{\"cmd\"").unwrap();
        assert_eq!(
            read_request(&mut reader, &mut line, limit).unwrap(),
            Some(false)
        );
        assert_eq!(line, b"{}\n");
        assert!(read_request(&mut reader, &mut line, limit).is_err());
    }

    #[test]
    fn a_web_page_post_is_closed_before_its_body_runs() {
        let automation = Automation::bind("127.0.0.1:0", || {}).unwrap();
        let mut client = TcpStream::connect(automation.local_addr()).unwrap();
        client.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        client
            .write_all(b"POST / HTTP/1.1\r\nHost: app\r\n\r\n{\"cmd\":\"info\"}\n")
            .unwrap();
        let mut reader = BufReader::new(client);
        let mut reply = String::new();
        reader.read_line(&mut reply).unwrap();
        assert!(reply.contains("invalid JSON"), "{reply}");
        // Closed: end of stream, or a reset because the body was left unread.
        reply.clear();
        assert!(
            matches!(reader.read_line(&mut reply), Ok(0) | Err(_)),
            "{reply}"
        );
        assert!(
            automation.rx.try_recv().is_err(),
            "the body became a request"
        );
    }

    #[test]
    fn connections_past_the_cap_are_refused() {
        let automation = Automation::bind("127.0.0.1:0", || {}).unwrap();
        let addr = automation.local_addr();
        let held: Vec<_> = (0..MAX_CONNECTIONS)
            .map(|_| TcpStream::connect(addr).unwrap())
            .collect();
        let mut reply = String::new();
        let extra = TcpStream::connect(addr).unwrap();
        extra.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        BufReader::new(extra).read_line(&mut reply).unwrap();
        assert!(reply.contains("too many connections"), "{reply}");
        drop(held);
    }

    #[test]
    fn bind_refuses_non_loopback_addresses() {
        assert!(Automation::bind("0.0.0.0:0", || {}).is_err());
    }

    #[test]
    fn click_variants_drag_and_key_modifiers() {
        use crate::effect::Task;
        use crate::ui::Ui;
        use irui_core::core::{Size, Style};

        #[derive(Default)]
        struct InputLog {
            right: u32,
            middle: u32,
            double: u32,
            shift_left: bool,
            text: String,
        }
        struct LogApp;
        impl Program for LogApp {
            type Model = InputLog;
            type Msg = ();
            fn update(_: &mut InputLog, (): ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut InputLog, ui: &mut Ui<'_, ()>) {
                ui.button("Target");
                if ui.right_clicked_last() {
                    m.right += 1;
                }
                if ui.middle_clicked_last() {
                    m.middle += 1;
                }
                if ui.double_clicked_last() {
                    m.double += 1;
                }
                if ui.input().key == Some(KeyAction::Left) && ui.input().mods.shift {
                    m.shift_left = true;
                }
                ui.text_input(&mut m.text, "Field", Style::default());
            }
        }
        let mut app = App::<LogApp>::new(InputLog::default(), Size::new(320.0, 200.0));
        app.frame(&FrameInput::default());
        let mut run = |v: Value| {
            handle_request(&mut app, &v, &mut |a, f| {
                a.frame(f);
            })
        };

        assert_eq!(
            run(json!({"cmd": "click", "label": "Target", "button": "right"}))["ok"],
            true
        );
        assert_eq!(
            run(json!({"cmd": "click", "label": "Target", "button": "middle"}))["ok"],
            true
        );
        assert_eq!(
            run(json!({"cmd": "click", "label": "Target", "count": 2}))["ok"],
            true
        );
        assert_eq!(
            run(json!({"cmd": "key", "key": "Left", "shift": true}))["ok"],
            true
        );
        assert_eq!(
            run(
                json!({"cmd": "drag", "from_x": 10.0, "from_y": 10.0, "to_x": 80.0, "to_y": 10.0, "steps": 3})
            )["ok"],
            true
        );
        assert_eq!(
            run(json!({"cmd": "resize", "width": 640.0, "height": 480.0}))["ok"],
            true
        );
        assert_eq!(run(json!({"cmd": "theme", "mode": "light"}))["ok"], true);
        assert!(run(json!({"cmd": "theme", "mode": "sepia"}))["error"].is_string());
        assert!(
            run(json!({"cmd": "click", "label": "Target", "button": "bogus"}))["error"].is_string()
        );

        assert_eq!(app.viewport, Size::new(640.0, 480.0));

        assert_eq!(app.model.right, 1);
        assert_eq!(app.model.middle, 1);
        assert_eq!(app.model.double, 1);
        assert!(app.model.shift_left);
    }

    #[test]
    fn auth_token_rejects_missing_or_wrong_and_accepts_match() {
        assert!(Automation::bind_with_token("127.0.0.1:0", "", || {}).is_err());
        let automation = Automation::bind_with_token("127.0.0.1:0", "s3cr3t", || {}).unwrap();
        let addr = automation.local_addr();

        // Wrong token is rejected before queuing.
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        s.write_all(b"{\"cmd\":\"stats\",\"token\":\"wrong\"}\n")
            .unwrap();
        let mut reply = String::new();
        BufReader::new(s).read_line(&mut reply).unwrap();
        assert!(reply.contains("unauthorized"), "{reply}");
        assert!(automation.rx.try_recv().is_err());

        // Matching token reaches the queue.
        let mut s2 = TcpStream::connect(addr).unwrap();
        s2.write_all(b"{\"cmd\":\"stats\",\"token\":\"s3cr3t\"}\n")
            .unwrap();
        let job = automation
            .rx
            .recv_timeout(IO_TIMEOUT)
            .expect("authorized request");
        assert_eq!(job.req["cmd"], "stats");
    }
}
