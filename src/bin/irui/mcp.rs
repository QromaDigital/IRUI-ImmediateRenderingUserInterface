//! Bounded MCP stdio adapter. Stdout is JSON-RPC only.
//!
//! The `irui_*` app tools (tree, click, type, key, scroll, focus, screenshot,
//! stats) drive the built-in headless counter until `irui_attach` (or
//! `irui mcp --attach ADDR`) connects to a running app started with
//! `IRUI_AUTOMATION=1`; then they drive that app over its loopback endpoint.

use super::cli::{
    demo_app, features, features_json, inspect_json, scene_texts, version, version_json, CounterApp,
};
use super::remote::Remote;
use super::replay;
use irui::automation;
use irui::App;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::time::{Duration, Instant};

const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const BATCH_PROTOCOL: &str = "2025-03-26";
const MAX_BATCH_MESSAGES: usize = 64;
const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// `irui_wait_for` blocks the server, so it has a ceiling.
const MAX_WAIT_MS: u64 = 30_000;
const DEFAULT_WAIT_MS: u64 = 5_000;
const SNAPSHOT_TIMEOUT: Duration = Duration::from_millis(100);
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(50);
const WAIT_STATES: &[&str] = &["present", "absent", "focused", "enabled", "idle"];
const MATCH_MODES: &[&str] = &["exact", "contains", "fuzzy"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    New,
    Initializing,
    Ready,
}

struct Server {
    phase: Phase,
    protocol: &'static str,
    demo: Option<(String, String, Value)>,
    remote: Option<Remote>,
    local: Option<App<CounterApp>>,
    /// Label and row of every node in the last tree the agent was shown, by id.
    seen: HashMap<String, Value>,
    /// Previous full tree snapshot for `irui_diff`.
    last_tree: Option<Vec<Value>>,
}

impl Server {
    fn new(remote: Option<Remote>) -> Self {
        Self {
            phase: Phase::New,
            protocol: PROTOCOLS[0],
            demo: None,
            remote,
            local: None,
            seen: HashMap::new(),
            last_tree: None,
        }
    }

    /// Send one automation request to the attached app, or to the built-in demo.
    /// A node action carries what the agent last saw of that node as `expect`,
    /// so a re-render that moved the id to another row fails instead of acting.
    fn automation(&mut self, req: Value) -> Result<Value, String> {
        self.automation_until(req, None)
    }

    fn automation_until(
        &mut self,
        mut req: Value,
        deadline: Option<Instant>,
    ) -> Result<Value, String> {
        if let Some(seen) = req["node"]
            .as_str()
            .filter(|_| req.get("expect").is_none())
            .and_then(|id| self.seen.get(id))
        {
            req["expect"] = seen.clone();
        }
        let reply = match (&mut self.remote, deadline) {
            (Some(r), Some(deadline)) => match r.request_before(&req, deadline) {
                Ok(reply) => reply,
                Err(error) => {
                    self.remote = None;
                    self.seen.clear();
                    return Err(format!("{error}. Reattach to the app before retrying."));
                }
            },
            (Some(r), None) => r.request(&req)?,
            (None, _) => {
                let app = self.local.get_or_insert_with(|| demo_app(false));
                automation::handle_request(app, &req, &mut |a, i| {
                    a.frame(i);
                })
            }
        };
        if reply["ok"] == true {
            if let Some(nodes) = reply["nodes"].as_array() {
                self.seen = nodes
                    .iter()
                    .filter_map(|n| {
                        let mut expect = json!({"label": n["label"]});
                        // Apps older than the row field still get the label check.
                        if n["row"].is_array() {
                            expect["row"] = n["row"].clone();
                        }
                        Some((n["id"].as_str()?.to_owned(), expect))
                    })
                    .collect();
            }
            Ok(reply)
        } else {
            Err(reply["error"]
                .as_str()
                .unwrap_or("request failed")
                .to_owned())
        }
    }

    /// Poll the tree until the widgets matching `label` reach `state` (or the app is idle).
    fn wait_for(&mut self, args: &Map<String, Value>, structured: bool) -> Value {
        const HELP: &str = "Provide an accessible label (or state \"idle\"), and optionally role, \
                            match (exact or contains), state (present, absent, focused, enabled or idle) \
                            and timeout_ms (0 to 30000)";
        let known = ["label", "role", "match", "state", "timeout_ms"];
        if !args.keys().all(|k| known.contains(&k.as_str())) {
            return tool_error(HELP);
        }
        let state = match args.get("state") {
            None => Some("present"),
            Some(v) => v.as_str().filter(|s| WAIT_STATES.contains(s)),
        };
        let mode = match args.get("match") {
            None => Some("exact"),
            Some(v) => v.as_str().filter(|m| MATCH_MODES.contains(m)),
        };
        let role = match args.get("role") {
            None => None,
            Some(v) => match v.as_str().filter(|r| super::cli::ACCESS_ROLES.contains(r)) {
                Some(r) => Some(r),
                None => return tool_error(HELP),
            },
        };
        let timeout = match args.get("timeout_ms") {
            None => Some(DEFAULT_WAIT_MS),
            Some(v) => v.as_u64().filter(|&ms| ms <= MAX_WAIT_MS),
        };
        let (Some(state), Some(mode), Some(timeout)) = (state, mode, timeout) else {
            return tool_error(HELP);
        };
        let label = args.get("label").and_then(Value::as_str);
        if state != "idle" && label.is_none() {
            return tool_error(HELP);
        }
        let started = Instant::now();
        let deadline = started
            + if timeout == 0 {
                SNAPSHOT_TIMEOUT
            } else {
                Duration::from_millis(timeout)
            };
        let mut last_frames: Option<u64> = None;
        loop {
            if state == "idle" {
                let stats = match self.automation_until(json!({"cmd": "stats"}), Some(deadline)) {
                    Ok(s) => s,
                    Err(e) => return tool_error(&e),
                };
                let frames = stats["frames"].as_u64().unwrap_or(0);
                if last_frames == Some(frames) {
                    let waited = started.elapsed();
                    return tool_result(
                        format!(
                            "app is idle after {} ms ({frames} frames)",
                            waited.as_millis()
                        ),
                        structured.then_some(stats),
                    );
                }
                last_frames = Some(frames);
                let remaining = deadline.saturating_duration_since(Instant::now());
                if timeout == 0 || remaining <= WAIT_POLL_INTERVAL {
                    if timeout != 0 {
                        std::thread::sleep(remaining);
                    }
                    return tool_error(&format!(
                        "app did not become idle within {timeout} ms ({frames} frames)"
                    ));
                }
                std::thread::sleep(WAIT_POLL_INTERVAL);
                continue;
            }
            let label = label.expect("checked above");
            let tree = match self.automation_until(json!({"cmd": "tree"}), Some(deadline)) {
                Ok(t) => t,
                Err(e) => return tool_error(&e),
            };
            let found = find_matching_widgets(&tree, label, role, mode);
            let nodes = found["nodes"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let met = match state {
                "absent" => nodes.is_empty(),
                "focused" => nodes.iter().any(|n| n["focused"] == true),
                "enabled" => nodes.iter().any(|n| n["disabled"] != true),
                _ => !nodes.is_empty(),
            };
            let waited = started.elapsed();
            if met {
                let text = format!(
                    "\"{label}\" is {state} after {} ms\n{}",
                    waited.as_millis(),
                    tree_text(&tree["nodes"])
                );
                return tool_result(text, structured.then_some(found));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if timeout == 0 || remaining <= WAIT_POLL_INTERVAL {
                if timeout != 0 {
                    std::thread::sleep(remaining);
                }
                return tool_error(&format!(
                    "\"{label}\" was not {state} within {timeout} ms\n{}",
                    tree_text(&tree["nodes"])
                ));
            }
            std::thread::sleep(WAIT_POLL_INTERVAL);
        }
    }

    fn target_name(&self) -> String {
        match &self.remote {
            Some(r) => format!("app at {}", r.addr),
            None => "built-in demo (not attached)".into(),
        }
    }

    fn app_tool(
        &mut self,
        name: &str,
        args: &Map<String, Value>,
        structured: bool,
    ) -> Option<Value> {
        let cmd = match name {
            "irui_attach" => {
                let Some(addr) = args.get("address").and_then(Value::as_str) else {
                    return Some(tool_error("Provide an address such as \"127.0.0.1:47000\""));
                };
                return Some(match Remote::connect(addr) {
                    Ok(r) => {
                        self.remote = Some(r);
                        self.seen.clear();
                        match self.automation(json!({"cmd": "info"})) {
                            Ok(info) => tool_result(
                                format!(
                                    "Attached to {}: {} {}",
                                    self.target_name(),
                                    info["toolkit"].as_str().unwrap_or("?"),
                                    info["version"].as_str().unwrap_or("?")
                                ),
                                structured.then_some(info),
                            ),
                            Err(e) => {
                                self.remote = None;
                                tool_error(&e)
                            }
                        }
                    }
                    Err(e) => tool_error(&e),
                });
            }
            "irui_detach" => {
                self.remote = None;
                self.seen.clear();
                return Some(tool_result(
                    "Detached; tools now drive the built-in demo.",
                    None,
                ));
            }
            "irui_find" => {
                let Some(label) = args.get("label").and_then(Value::as_str) else {
                    return Some(tool_error("Provide an accessible label"));
                };
                let role = match args.get("role") {
                    None => None,
                    Some(v) => match v.as_str().filter(|r| super::cli::ACCESS_ROLES.contains(r)) {
                        Some(r) => Some(r),
                        None => return Some(tool_error("Provide a valid accessibility role")),
                    },
                };
                let mode = match args.get("match") {
                    None => "exact",
                    Some(v) => match v.as_str().filter(|m| MATCH_MODES.contains(m)) {
                        Some(m) => m,
                        None => return Some(tool_error("match must be exact or contains")),
                    },
                };
                return Some(match self.automation(json!({"cmd": "tree"})) {
                    Ok(tree) => {
                        let result = find_matching_widgets(&tree, label, role, mode);
                        tool_result(
                            super::cli::format_matches(&result),
                            structured.then_some(result),
                        )
                    }
                    Err(e) => tool_error(&e),
                });
            }
            "irui_wait_for" => return Some(self.wait_for(args, structured)),
            "irui_tree" => {
                let max_depth = args.get("max_depth").and_then(Value::as_u64);
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|l| l as usize);
                return Some(match self.automation(json!({"cmd": "tree"})) {
                    Ok(tree) => {
                        let filtered = filter_tree(&tree["nodes"], max_depth, offset, limit);
                        let reply = json!({
                            "ok": true,
                            "total": tree["nodes"].as_array().map_or(0, Vec::len),
                            "offset": offset,
                            "nodes": filtered,
                        });
                        tool_result(tree_text(&reply["nodes"]), structured.then_some(reply))
                    }
                    Err(e) => tool_error(&e),
                });
            }
            "irui_stats" => "stats",
            "irui_diagnostics" => {
                let mut errors = Vec::new();
                let stats = match self.automation(json!({"cmd": "stats"})) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        errors.push(format!("stats: {e}"));
                        None
                    }
                };
                let tree = match self.automation(json!({"cmd": "tree"})) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        errors.push(format!("tree: {e}"));
                        None
                    }
                };
                let nodes = tree
                    .as_ref()
                    .and_then(|t| t["nodes"].as_array())
                    .map_or(0, Vec::len);
                let focused = tree
                    .as_ref()
                    .and_then(|t| t["nodes"].as_array())
                    .and_then(|arr| arr.iter().find(|n| n["focused"] == true).cloned());
                let bundle = json!({
                    "version": irui::VERSION,
                    "features": irui::compiled_features(),
                    "target": self.target_name(),
                    "nodeCount": nodes,
                    "focused": focused,
                    "stats": stats,
                    "errors": errors,
                });
                let summary = format!(
                    "irui {} ({}, {} nodes)",
                    irui::VERSION,
                    self.target_name(),
                    nodes
                );
                return Some(tool_result(summary, structured.then_some(bundle)));
            }
            "irui_batch" => {
                let Some(cmds) = args.get("commands").and_then(Value::as_array) else {
                    return Some(tool_error("irui_batch needs a \"commands\" array"));
                };
                if cmds.len() > 64 {
                    return Some(tool_error("irui_batch accepts at most 64 commands"));
                }
                let dry_run = args
                    .get("dry_run")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                const ALLOWED: &[&str] = &[
                    "click", "drag", "hover", "paste", "type", "key", "scroll", "focus", "resize",
                    "theme", "stats", "tree",
                ];
                for (i, step) in cmds.iter().enumerate() {
                    let Some(obj) = step.as_object() else {
                        return Some(tool_error(&format!("step {i} must be a JSON object")));
                    };
                    let Some(name) = obj.get("cmd").and_then(Value::as_str) else {
                        return Some(tool_error(&format!("step {i} is missing \"cmd\"")));
                    };
                    if !ALLOWED.contains(&name) {
                        return Some(tool_error(&format!(
                            "step {i}: unknown or disallowed command {name:?}"
                        )));
                    }
                }
                if dry_run {
                    let summary = format!(
                        "dry_run ok: {} allowlisted step(s) (parameters not executed)",
                        cmds.len()
                    );
                    return Some(tool_result(
                        summary,
                        structured.then(|| json!({"dry_run": true, "valid": cmds.len()})),
                    ));
                }
                let mut results = Vec::with_capacity(cmds.len());
                for (i, step) in cmds.iter().enumerate() {
                    match self.automation(step.clone()) {
                        Ok(r) => results.push(r),
                        Err(e) => {
                            let mut err = tool_error(&format!(
                                "step {i} failed after {} ok: {e}",
                                results.len()
                            ));
                            if structured {
                                err["structuredContent"] = json!({
                                    "failed_step": i,
                                    "completed": results.len(),
                                    "error": e,
                                    "results": results,
                                });
                            }
                            return Some(err);
                        }
                    }
                }
                let summary = format!("batch done ({} steps)", results.len());
                return Some(tool_result(
                    summary,
                    structured.then(|| json!({"steps": results.len(), "results": results})),
                ));
            }
            "irui_diff" => {
                let prev = self.last_tree.clone().unwrap_or_default();
                return Some(match self.automation(json!({"cmd": "tree"})) {
                    Ok(tree) => {
                        let cur = tree["nodes"].as_array().cloned().unwrap_or_default();
                        let diff = diff_trees(&prev, &cur);
                        self.last_tree = Some(cur);
                        let summary = format!(
                            "diff: +{} added, -{} removed, ~{} changed",
                            diff["added"].as_array().map_or(0, Vec::len),
                            diff["removed"].as_array().map_or(0, Vec::len),
                            diff["changed"].as_array().map_or(0, Vec::len),
                        );
                        tool_result(summary, structured.then_some(diff))
                    }
                    Err(e) => tool_error(&e),
                });
            }
            "irui_screenshot" => "screenshot",
            "irui_click" => "click",
            "irui_drag" => "drag",
            "irui_hover" => "hover",
            "irui_paste" => "paste",
            "irui_type" => "type",
            "irui_key" => "key",
            "irui_scroll" => "scroll",
            "irui_focus" => "focus",
            "irui_resize" => "resize",
            "irui_set_theme" => "theme",
            _ => return None,
        };
        let mut req = args.clone();
        req.insert("cmd".into(), json!(cmd));
        let reply = match self.automation(Value::Object(req)) {
            Ok(r) => r,
            Err(e) => return Some(tool_error(&e)),
        };
        Some(match cmd {
            "screenshot" => {
                let crop = args
                    .get("rect")
                    .and_then(Value::as_array)
                    .filter(|a| a.len() == 4)
                    .map(|a| {
                        let n = |i: usize| a[i].as_f64().unwrap_or(0.0);
                        [n(0), n(1), n(2), n(3)]
                    });
                match screenshot_png(&reply, crop) {
                    Ok((png, w, h)) => {
                        let mut r = json!({"content": [
                            {"type": "image", "data": automation::base64_encode(&png), "mimeType": "image/png"},
                            {"type": "text", "text": format!("{w}x{h} screenshot of the {}", self.target_name())}
                        ], "isError": false});
                        if structured {
                            r["structuredContent"] = json!({"width": w, "height": h});
                        }
                        r
                    }
                    Err(e) => tool_error(&e),
                }
            }
            "stats" => tool_result(reply.to_string(), structured.then_some(reply)),
            "tree" => tool_result(tree_text(&reply["nodes"]), structured.then_some(reply)),
            _ => {
                // Return the tree after every action so the agent sees the result.
                let tree = match self.automation(json!({"cmd": "tree"})) {
                    Ok(t) => t,
                    Err(e) => return Some(tool_error(&e)),
                };
                let text = format!(
                    "{cmd} done ({} frames)\n{}",
                    reply["frames"],
                    tree_text(&tree["nodes"])
                );
                tool_result(
                    text,
                    structured.then(|| json!({"frames": reply["frames"], "nodes": tree["nodes"]})),
                )
            }
        })
    }

    fn handle(&mut self, bytes: &[u8]) -> Option<Value> {
        let Ok(req) = serde_json::from_slice::<Value>(bytes) else {
            return Some(rpc_error(&Value::Null, -32700, "Parse error"));
        };
        match req {
            Value::Array(batch) if self.protocol == BATCH_PROTOCOL => {
                if batch.is_empty() || batch.len() > MAX_BATCH_MESSAGES {
                    return Some(rpc_error(
                        &Value::Null,
                        -32600,
                        "Expected 1 to 64 batch messages",
                    ));
                }
                let res: Vec<_> = batch
                    .iter()
                    .filter_map(|r| self.handle_message(r))
                    .collect();
                (!res.is_empty()).then_some(Value::Array(res))
            }
            r => self.handle_message(&r),
        }
    }

    fn handle_message(&mut self, req: &Value) -> Option<Value> {
        let Some(obj) = req.as_object() else {
            return Some(rpc_error(
                &Value::Null,
                -32600,
                "Expected a JSON-RPC request object",
            ));
        };
        let id = obj.get("id");
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return Some(rpc_error(&Value::Null, -32600, "Invalid JSON-RPC request"));
        };
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || id.is_some_and(|i| !(i.is_string() || i.is_i64() || i.is_u64()))
        {
            return Some(rpc_error(&Value::Null, -32600, "Invalid JSON-RPC request"));
        }
        let Some(id) = id else {
            if method == "notifications/initialized"
                && self.phase == Phase::Initializing
                && obj.get("params").is_none_or(Value::is_object)
            {
                self.phase = Phase::Ready;
            }
            return None;
        };
        let params = match obj.get("params") {
            None => None,
            Some(Value::Object(p)) => Some(p),
            _ => return Some(rpc_error(id, -32602, "Expected an object in params")),
        };
        let result = match method {
            "initialize" if self.phase != Phase::New => {
                return Some(rpc_error(id, -32600, "Server already initialized"))
            }
            "initialize" => {
                let req_v = match params.and_then(|p| p.get("protocolVersion")) {
                    None => "2024-11-05",
                    Some(Value::String(v)) => v.as_str(),
                    _ => return Some(rpc_error(id, -32602, "Expected string protocolVersion")),
                };
                self.protocol = PROTOCOLS
                    .iter()
                    .copied()
                    .find(|&v| v == req_v)
                    .unwrap_or(PROTOCOLS[0]);
                self.phase = Phase::Initializing;
                json!({
                    "protocolVersion": self.protocol,
                    "capabilities": { "tools": {}, "resources": {}, "prompts": {} },
                    "serverInfo": { "name": "irui", "version": irui::VERSION }
                })
            }
            "ping" => json!({}),
            "tools/list" | "tools/call" | "resources/list" | "resources/read" | "prompts/list"
            | "prompts/get"
                if self.phase != Phase::Ready =>
            {
                return Some(rpc_error(id, -32002, "Awaiting MCP initialization"))
            }
            "tools/list" => tools(),
            "tools/call" => match self.call(params) {
                Ok(v) => v,
                Err(m) => return Some(rpc_error(id, -32602, m)),
            },
            "resources/list" => resources_list(),
            "resources/read" => match self.resource_read(params) {
                Ok(v) => v,
                Err(m) => return Some(rpc_error(id, -32602, m)),
            },
            "prompts/list" => prompts_list(),
            "prompts/get" => match prompts_get(params) {
                Ok(v) => v,
                Err(m) => return Some(rpc_error(id, -32602, m)),
            },
            _ => return Some(rpc_error(id, -32601, "Method not found")),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn resource_read(
        &mut self,
        params: Option<&Map<String, Value>>,
    ) -> Result<Value, &'static str> {
        let uri = params
            .and_then(|p| p.get("uri"))
            .and_then(Value::as_str)
            .ok_or("Expected resource uri string")?;
        let text = match uri {
            "irui://version" => version_json().to_string(),
            "irui://features" => features_json().to_string(),
            "irui://stats" => self
                .automation(json!({"cmd": "stats"}))
                .map_err(|_| "Failed to read stats")?
                .to_string(),
            _ => return Err("Unknown resource uri"),
        };
        Ok(json!({
            "contents": [{ "uri": uri, "mimeType": "application/json", "text": text }]
        }))
    }

    fn call(&mut self, params: Option<&Map<String, Value>>) -> Result<Value, &'static str> {
        let params = params.ok_or("Expected tools/call params")?;
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or("Expected tool name")?;
        let structured = self.protocol >= "2025-06-18";
        let args = match params.get("arguments") {
            None => None,
            Some(Value::Object(a)) => Some(a),
            _ => return Err("Expected an object in arguments"),
        };
        if name == "irui_render" {
            return Err("MCP is read-only; use irui render PATH for an explicit local export");
        }
        if name == "irui_replay" {
            let Some(events) = args.filter(|a| a.len() == 1).and_then(|a| a.get("events")) else {
                return Ok(tool_error(
                    "Provide only an events array, e.g. {\"events\":[{\"key\":\"Tab\"}]}",
                ));
            };
            return Ok(match replay::inspect_events(events) {
                Ok(s) => tool_result(s.to_string(), structured.then_some(s)),
                Err((_, m)) => tool_error(&m),
            });
        }
        #[cfg(feature = "autoupdate")]
        if name == "irui_verify_feed" {
            let Some(args) = args else {
                return Ok(tool_error("Provide feed_json and channel"));
            };
            let Some(feed_json) = args.get("feed_json").and_then(Value::as_str) else {
                return Ok(tool_error("Provide a feed_json string"));
            };
            let Some(channel_raw) = args.get("channel").and_then(Value::as_str) else {
                return Ok(tool_error("Provide channel (stable, beta, or nightly)"));
            };
            let channel: irui::autoupdate::Channel = match channel_raw.parse() {
                Ok(c) => c,
                Err(e) => return Ok(tool_error(&e.to_string())),
            };
            return Ok(match irui_autoupdate::parse_release(feed_json, channel) {
                Ok(rel) => {
                    let summary = json!({
                        "valid": true,
                        "version": rel.version.to_string(),
                        "channel": rel.channel.as_str(),
                        "format": rel.format,
                        "url": rel.url,
                        "expires_at": rel.expires_at,
                        "rollout_percent": rel.rollout_percent,
                        "yanked": rel.yanked,
                        "revoked_count": rel.revoked_versions.len(),
                        "delta_count": rel.deltas.len(),
                    });
                    tool_result(summary.to_string(), structured.then_some(summary))
                }
                Err(e) => tool_error(&e.to_string()),
            });
        }
        let empty = Map::new();
        if let Some(r) = self.app_tool(name, args.unwrap_or(&empty), structured) {
            return Ok(r);
        }
        if args.is_some_and(|a| !a.is_empty()) {
            return Err("This tool takes no arguments");
        }
        Ok(match name {
            "irui_version" => tool_result(version(), structured.then(version_json)),
            "irui_features" => tool_result(features(), structured.then(features_json)),
            "irui_scene_texts" | "irui_inspect" => {
                let (st, it, sum) = self.demo.get_or_insert_with(|| {
                    let app = demo_app(false);
                    let sum = inspect_json(&app);
                    (scene_texts(&app), sum.to_string(), sum)
                });
                tool_result(
                    if name == "irui_scene_texts" { st } else { it },
                    structured.then(|| sum.clone()),
                )
            }
            _ => return Err("Unknown tool"),
        })
    }
}

fn tool_result(text: impl AsRef<str>, structured: Option<Value>) -> Value {
    let mut r = json!({"content": [{"type": "text", "text": text.as_ref()}], "isError": false});
    if let Some(v) = structured {
        r["structuredContent"] = v;
    }
    r
}
fn tool_error(msg: &str) -> Value {
    json!({"content": [{"type": "text", "text": msg}], "isError": true})
}
fn rpc_error(id: &Value, code: i32, msg: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}})
}

/// Find widgets matching `label` by exact equality, case-insensitive substring, or fuzzy score.
fn find_matching_widgets(tree: &Value, label: &str, role: Option<&str>, mode: &str) -> Value {
    let nodes = tree["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if mode == "fuzzy" {
        let mut scored: Vec<(i32, Value)> = nodes
            .iter()
            .filter(|n| role.is_none_or(|r| n["role"].as_str() == Some(r)))
            .filter_map(|n| {
                let text = n["label"].as_str()?;
                let m = irui::fuzzy::fuzzy_match(label, text)?;
                Some((m.score, n.clone()))
            })
            .collect();
        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
        let matches: Vec<Value> = scored.into_iter().map(|(_, n)| n).collect();
        return json!({"count": matches.len(), "nodes": matches});
    }
    if mode != "contains" {
        return super::cli::find_widgets(tree, label, role);
    }
    let needle = label.to_lowercase();
    let matches: Vec<Value> = nodes
        .iter()
        .filter(|n| {
            let role_ok = role.is_none_or(|r| n["role"].as_str() == Some(r));
            let label_ok = n["label"]
                .as_str()
                .is_some_and(|l| l.to_lowercase().contains(&needle));
            role_ok && label_ok
        })
        .cloned()
        .collect();
    json!({"count": matches.len(), "nodes": matches})
}

fn node_depth(nodes: &[Value], node: &Value) -> usize {
    let (mut depth, mut parent) = (0, node["parent"].as_str());
    while let Some(p) = parent {
        depth += 1;
        parent = nodes
            .iter()
            .find(|m| m["id"] == p)
            .and_then(|m| m["parent"].as_str());
        if depth >= 100 {
            break;
        }
    }
    depth
}

fn filter_tree(
    nodes: &Value,
    max_depth: Option<u64>,
    offset: usize,
    limit: Option<usize>,
) -> Value {
    let all = nodes.as_array().map(Vec::as_slice).unwrap_or_default();
    let iter = all
        .iter()
        .filter(|n| max_depth.is_none_or(|d| node_depth(all, n) as u64 <= d))
        .skip(offset);
    let out: Vec<Value> = match limit {
        Some(l) => iter.take(l).cloned().collect(),
        None => iter.cloned().collect(),
    };
    Value::Array(out)
}

/// One line per node: indentation, id, role, label, rect and state.
fn tree_text(nodes: &Value) -> String {
    let nodes = nodes.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut out = String::new();
    for n in nodes {
        let depth = node_depth(nodes, n);
        let r = &n["rect"];
        out.push_str(&format!(
            "{}[{}] {} {} @({},{} {}x{})",
            "  ".repeat(depth),
            n["id"].as_str().unwrap_or("?"),
            n["role"].as_str().unwrap_or("?"),
            n["label"],
            r[0],
            r[1],
            r[2],
            r[3]
        ));
        for flag in ["focused", "disabled"] {
            if n[flag] == true {
                out.push_str(&format!(" [{flag}]"));
            }
        }
        out.push('\n');
    }
    if out.is_empty() {
        out.push_str("(empty tree)\n");
    }
    out
}

fn diff_trees(before: &[Value], after: &[Value]) -> Value {
    let before_map: HashMap<&str, &Value> = before
        .iter()
        .filter_map(|n| n["id"].as_str().map(|id| (id, n)))
        .collect();
    let after_map: HashMap<&str, &Value> = after
        .iter()
        .filter_map(|n| n["id"].as_str().map(|id| (id, n)))
        .collect();
    let added: Vec<Value> = after
        .iter()
        .filter(|n| {
            n["id"]
                .as_str()
                .is_some_and(|id| !before_map.contains_key(id))
        })
        .cloned()
        .collect();
    let removed: Vec<Value> = before
        .iter()
        .filter(|n| {
            n["id"]
                .as_str()
                .is_some_and(|id| !after_map.contains_key(id))
        })
        .cloned()
        .collect();
    let mut changed = Vec::new();
    for n in after {
        let Some(id) = n["id"].as_str() else { continue };
        let Some(&prev) = before_map.get(id) else {
            continue;
        };
        if prev != n {
            changed.push(json!({"id": id, "before": prev, "after": n}));
        }
    }
    json!({"added": added, "removed": removed, "changed": changed})
}

fn screenshot_png(reply: &Value, crop: Option<[f64; 4]>) -> Result<(Vec<u8>, u32, u32), String> {
    let (Some(w), Some(h)) = (reply["width"].as_u64(), reply["height"].as_u64()) else {
        return Err("screenshot reply has no size".into());
    };
    let rgb = reply["rgb"]
        .as_str()
        .and_then(automation::base64_decode)
        .ok_or("screenshot reply has no pixels")?;
    let (mut w, mut h) = (
        u32::try_from(w).map_err(|e| e.to_string())?,
        u32::try_from(h).map_err(|e| e.to_string())?,
    );
    if w == 0 || h == 0 || rgb.len() as u64 != u64::from(w) * u64::from(h) * 3 {
        return Err("screenshot reply has the wrong number of pixels".into());
    }
    let pixels = if let Some([rx, ry, rw, rh]) = crop {
        if !rx.is_finite()
            || !ry.is_finite()
            || !rw.is_finite()
            || !rh.is_finite()
            || !(rx + rw).is_finite()
            || !(ry + rh).is_finite()
        {
            return Err("crop rect must be finite".into());
        }
        let x0 = (rx.max(0.0) as u32).min(w);
        let y0 = (ry.max(0.0) as u32).min(h);
        let x1 = ((rx + rw).max(0.0) as u32).min(w);
        let y1 = ((ry + rh).max(0.0) as u32).min(h);
        if x1 <= x0 || y1 <= y0 {
            return Err("crop rect is empty or outside screenshot bounds".into());
        }
        let (cw, ch) = (x1 - x0, y1 - y0);
        let row_len = (cw as usize)
            .checked_mul(3)
            .ok_or("crop rect exceeds addressable buffer size")?;
        let cap = (ch as usize)
            .checked_mul(row_len)
            .ok_or("crop rect exceeds addressable buffer size")?;
        let mut out_rgb = Vec::with_capacity(cap);
        for y in y0..y1 {
            let start = (y as usize)
                .checked_mul(w as usize)
                .and_then(|o| o.checked_add(x0 as usize))
                .and_then(|o| o.checked_mul(3))
                .ok_or("crop rect offset overflow")?;
            out_rgb.extend_from_slice(&rgb[start..start + row_len]);
        }
        w = cw;
        h = ch;
        out_rgb
    } else {
        rgb
    };
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgb);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    writer
        .write_image_data(&pixels)
        .map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok((out, w, h))
}

fn resources_list() -> Value {
    json!({
        "resources": [
            { "uri": "irui://version", "name": "IRUI Version", "mimeType": "application/json" },
            { "uri": "irui://features", "name": "Enabled Features", "mimeType": "application/json" },
            { "uri": "irui://stats", "name": "Frame Counters", "mimeType": "application/json" }
        ]
    })
}

fn prompts_list() -> Value {
    json!({
        "prompts": [
            {
                "name": "audit_ui",
                "description": "Inspect the attached IRUI app tree and summarize focus, disabled states, and potential accessibility gaps."
            },
            {
                "name": "smoke_counter",
                "description": "Exercise the built-in counter demo with Tab + Enter and verify frame skipping."
            }
        ]
    })
}

fn prompts_get(params: Option<&Map<String, Value>>) -> Result<Value, &'static str> {
    let name = params
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .ok_or("Expected prompt name")?;
    let text = match name {
        "audit_ui" => {
            "Call irui_tree, check every interactive node for a non-empty label and focus order, and report any issues."
        }
        "smoke_counter" => {
            "Call irui_inspect, then irui_replay with Tab and Enter, and verify the counter incremented while idle frames stay skipped."
        }
        _ => return Err("Unknown prompt name"),
    };
    Ok(json!({
        "messages": [{ "role": "user", "content": { "type": "text", "text": text } }]
    }))
}

fn tools() -> Value {
    let empty = json!({"type": "object", "additionalProperties": false});
    let obj = |props: Value, required: &[&str]| json!({"type": "object", "additionalProperties": false, "required": required, "properties": props});
    let target = json!({
        "node": {"type": "string", "description": "Node id from irui_tree or irui_find. Fails if that node's label or row changed since the tree was read; read it again and retry"},
        "label": {"type": "string", "description": "Exact accessible label, e.g. a button's text"},
        "role": {"enum": super::cli::ACCESS_ROLES},
        "x": {"type": "number", "minimum": 0, "description": "Viewport x in pixels"},
        "y": {"type": "number", "minimum": 0, "description": "Viewport y in pixels"}
    });
    let with_target = |extra: Value, required: &[&str]| {
        let mut props = target.as_object().cloned().unwrap_or_default();
        if let Value::Object(e) = extra {
            props.extend(e);
        }
        obj(Value::Object(props), required)
    };
    let replay_schema = obj(
        json!({"events": {"type": "array", "maxItems": 256, "items": {"oneOf": [
            obj(json!({"click": {"type": "array", "minItems": 2, "maxItems": 2,
                "prefixItems": [{"type": "number", "minimum": 0, "exclusiveMaximum": 400},
                                {"type": "number", "minimum": 0, "exclusiveMaximum": 300}]}}), &["click"]),
            obj(json!({"key": {"enum": ["Tab", "BackTab", "Enter", "Space", "Escape"]}}), &["key"]),
            obj(json!({"frame": {"type": "object", "description": "Complete input frame from a session recorder JSON trace"}}), &["frame"])
        ]}}}),
        &["events"],
    );
    let specs = [
        ("irui_version", "Report the IRUI version.", empty.clone(), true),
        ("irui_features", "List enabled Cargo features.", empty.clone(), true),
        ("irui_scene_texts", "Read the built-in counter demo texts and frame counts.", empty.clone(), true),
        ("irui_inspect", "Inspect the built-in counter demo: viewport, texts and frame counts.", empty.clone(), true),
        ("irui_replay", "Replay inline events on a fresh built-in 400×300 counter. Returns the final accessibility tree; no files, pixels or host input.", replay_schema, true),
        ("irui_attach", "Attach to a running IRUI app started with IRUI_AUTOMATION=1 (it prints its loopback address). Until then, app tools drive a built-in demo counter.",
         obj(json!({"address": {"type": "string", "description": "Loopback address, e.g. 127.0.0.1:47000"}}), &["address"]), false),
        ("irui_detach", "Detach from the running app; app tools go back to the built-in demo.", empty.clone(), false),
        ("irui_find", "Find widgets by exact accessible label or case-insensitive substring (match: \"contains\") and optional role.",
         obj(json!({"label": target["label"], "role": target["role"], "match": {"enum": MATCH_MODES}}), &["label"]), true),
        ("irui_wait_for", "Wait until widgets matching a label are present, absent, focused or enabled, or until the app is idle (state: \"idle\"), then return the tree. Use timeout_ms 0 to check without waiting.",
         obj(json!({
             "label": target["label"], "role": target["role"],
             "match": {"enum": MATCH_MODES},
             "state": {"enum": WAIT_STATES},
             "timeout_ms": {"type": "integer", "minimum": 0, "maximum": MAX_WAIT_MS}
         }), &[]), true),
        ("irui_tree", "Read the app's accessibility tree: node ids, roles, labels, rects, focus and disabled state. Supports optional max_depth, offset and limit.",
         obj(json!({
             "max_depth": {"type": "integer", "minimum": 0},
             "offset": {"type": "integer", "minimum": 0},
             "limit": {"type": "integer", "minimum": 1, "maximum": 1000}
         }), &[]), true),
        ("irui_stats", "Read the app's frame counters (frames, skipped frames, paint-skipped frames).", empty.clone(), true),
        ("irui_diagnostics", "One-call diagnostic bundle: IRUI version, compiled features, target, node count, focused node, and frame stats.", empty.clone(), true),
        ("irui_batch", "Run up to 64 automation commands in order (click, drag, hover, paste, type, key, scroll, focus, resize, theme, stats, tree). Supports dry_run validation.",
         obj(json!({
             "commands": {"type": "array", "maxItems": 64, "items": {"type": "object"}},
             "dry_run": {"type": "boolean"}
         }), &["commands"]), false),
        ("irui_diff", "Diff the current accessibility tree against the previous snapshot taken by irui_diff (added, removed, changed nodes).", empty, true),
        ("irui_screenshot", "Take a PNG screenshot of the app's current scene. Optionally crop to rect [x, y, w, h] in pixels.",
         obj(json!({
             "rect": {
                 "type": "array",
                 "minItems": 4,
                 "maxItems": 4,
                 "items": {"type": "number"}
             }
         }), &[]), true),
        ("irui_click", "Click a node (by node id or label) or a point. Supports button (left/right/middle), count (1-3 for double/triple click), and shift/word modifiers. Returns the updated tree.",
         with_target(json!({
             "button": {"enum": ["left", "right", "middle"]},
             "count": {"type": "integer", "minimum": 1, "maximum": 3},
             "shift": {"type": "boolean"},
             "word": {"type": "boolean"}
         }), &[]), false),
        ("irui_drag", "Drag the primary mouse button from (from_x, from_y) to (to_x, to_y) in interpolated steps. Returns the updated tree.",
         obj(json!({
             "from_x": {"type": "number"},
             "from_y": {"type": "number"},
             "to_x": {"type": "number"},
             "to_y": {"type": "number"},
             "steps": {"type": "integer", "minimum": 1, "maximum": 64}
         }), &["from_x", "from_y", "to_x", "to_y"]), false),
        ("irui_hover", "Move the pointer over a node (by node id or label) or a point without clicking. Returns the updated tree.", with_target(json!({}), &[]), false),
        ("irui_paste", "Paste text into the focused text input. Returns the updated tree.",
         obj(json!({"text": {"type": "string", "maxLength": 4096}}), &["text"]), false),
        ("irui_focus", "Move keyboard focus to a node (by node id or label). Returns the updated tree.", with_target(json!({}), &[]), false),
        ("irui_scroll", "Scroll by dy pixels (positive scrolls down) at a node or point. Returns the updated tree.", with_target(json!({"dy": {"type": "number"}}), &["dy"]), false),
        ("irui_type", "Type text into the focused text input. Returns the updated tree.",
         obj(json!({"text": {"type": "string", "maxLength": 4096}}), &["text"]), false),
        ("irui_key", "Press a key in the app, optionally holding shift or word (Ctrl/Alt). Returns the updated tree.",
         obj(json!({
             "key": {"enum": ["Tab", "BackTab", "Enter", "Space", "Left", "Right", "Up", "Down", "Home", "End", "Delete", "Backspace", "PageUp", "PageDown", "Escape"]},
             "shift": {"type": "boolean"},
             "word": {"type": "boolean"}
         }), &["key"]), false),
        ("irui_resize", "Resize the app viewport to (width, height) logical pixels. Returns the updated tree.",
         obj(json!({
             "width": {"type": "number", "minimum": 1, "maximum": 8192},
             "height": {"type": "number", "minimum": 1, "maximum": 8192}
         }), &["width", "height"]), false),
        ("irui_set_theme", "Switch the app theme between dark and light. Returns the updated tree.",
         obj(json!({"mode": {"enum": ["dark", "light"]}}), &["mode"]), false),
    ];
    #[allow(unused_mut)]
    let mut list: Vec<Value> = specs
        .into_iter()
        .map(|(n, d, schema, read_only)| {
            json!({
                "name": n, "description": d, "inputSchema": schema,
                "annotations": {"readOnlyHint": read_only, "openWorldHint": false}
            })
        })
        .collect();
    #[cfg(feature = "autoupdate")]
    list.push(json!({
        "name": "irui_verify_feed",
        "description": "Validate an IRUI auto-update JSON feed document in memory for a channel (read-only; no network or filesystem access).",
        "inputSchema": obj(json!({
            "feed_json": {"type": "string", "maxLength": 65536},
            "channel": {"enum": ["stable", "beta", "nightly"]}
        }), &["feed_json", "channel"]),
        "annotations": {"readOnlyHint": true, "openWorldHint": false}
    }));
    json!({"tools": list})
}

/// Read one message without letting a missing newline grow the buffer.
/// Drain an oversized record before resuming normal protocol operations.
fn read_frame(input: &mut impl BufRead, frame: &mut Vec<u8>) -> io::Result<Option<bool>> {
    frame.clear();
    let mut oversized = false;
    loop {
        let chunk = input.fill_buf()?;
        if chunk.is_empty() {
            return Ok((oversized || !frame.is_empty()).then_some(oversized));
        }
        let nl = chunk.iter().position(|&b| b == b'\n');
        let len = nl.unwrap_or(chunk.len());
        if !oversized {
            if frame.len() + len > MAX_REQUEST_BYTES {
                oversized = true;
            } else {
                frame.extend_from_slice(&chunk[..len]);
            }
        }
        input.consume(len + usize::from(nl.is_some()));
        if nl.is_some() {
            return Ok(Some(oversized));
        }
    }
}

pub(crate) fn serve(attach: Option<&str>) -> io::Result<()> {
    let remote = attach
        .map(Remote::connect)
        .transpose()
        .map_err(io::Error::other)?;
    let (mut server, mut stdin, mut stdout, mut frame) = (
        Server::new(remote),
        io::stdin().lock(),
        io::BufWriter::new(io::stdout().lock()),
        Vec::new(),
    );
    while let Some(oversized) = read_frame(&mut stdin, &mut frame)? {
        let res = if oversized {
            Some(rpc_error(&Value::Null, -32700, "Request exceeds 64 KiB"))
        } else if frame.iter().all(u8::is_ascii_whitespace) {
            None
        } else {
            server.handle(&frame)
        };
        if let Some(r) = res {
            serde_json::to_writer(&mut stdout, &r)?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_wait_disconnects_an_app_that_misses_the_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let app = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = String::new();
            if io::BufReader::new(&stream).read_line(&mut request).unwrap() == 0 {
                // A busy runner may exhaust the deadline before sending stats.
                // Closing without a request is also a successful disconnect.
                return;
            }
            assert_eq!(
                serde_json::from_str::<Value>(&request).unwrap()["cmd"],
                "stats"
            );
            std::thread::sleep(Duration::from_millis(400));
            let _ = stream.write_all(b"{\"ok\":true,\"frames\":1}\n");
        });
        let remote = Remote::connect(&address.to_string()).unwrap();
        let mut server = Server::new(Some(remote));
        let args = json!({"state": "idle", "timeout_ms": 40});
        let reply = server.wait_for(args.as_object().unwrap(), true);
        assert_eq!(reply["isError"], true);
        assert!(server.remote.is_none());
        app.join().unwrap();
    }

    #[test]
    fn idle_wait_accepts_a_stable_local_app() {
        let mut server = Server::new(None);
        let args = json!({"state": "idle", "timeout_ms": 1000});
        let reply = server.wait_for(args.as_object().unwrap(), true);
        assert_ne!(reply["isError"], true, "{reply}");
    }

    #[test]
    fn resources_and_prompts_respond_after_init() {
        let mut srv = Server::new(None);
        let init = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#;
        let init_res = srv.handle(init).unwrap();
        assert!(init_res["result"]["capabilities"]["resources"].is_object());
        assert!(init_res["result"]["capabilities"]["prompts"].is_object());

        let ready = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        assert!(srv.handle(ready).is_none());

        let rlist = srv
            .handle(br#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#)
            .unwrap();
        assert_eq!(rlist["result"]["resources"].as_array().unwrap().len(), 3);

        let rread = srv
            .handle(br#"{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"irui://version"}}"#)
            .unwrap();
        assert!(rread["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains(irui::VERSION));

        let plist = srv
            .handle(br#"{"jsonrpc":"2.0","id":4,"method":"prompts/list"}"#)
            .unwrap();
        assert_eq!(plist["result"]["prompts"].as_array().unwrap().len(), 2);

        let pget = srv
            .handle(
                br#"{"jsonrpc":"2.0","id":5,"method":"prompts/get","params":{"name":"audit_ui"}}"#,
            )
            .unwrap();
        assert!(pget["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("irui_tree"));
    }

    #[test]
    fn framing_accepts_limit_and_drains_oversized_messages() {
        let mut bytes = vec![b' '; MAX_REQUEST_BYTES];
        bytes.push(b'\n');
        bytes.extend(std::iter::repeat_n(b'x', MAX_REQUEST_BYTES + 1));
        bytes.extend_from_slice(b"\n{}");
        let (mut reader, mut frame) = (io::BufReader::with_capacity(127, &bytes[..]), Vec::new());
        assert_eq!(read_frame(&mut reader, &mut frame).unwrap(), Some(false));
        assert_eq!(frame.len(), MAX_REQUEST_BYTES);
        assert_eq!(read_frame(&mut reader, &mut frame).unwrap(), Some(true));
        assert!(frame.len() <= MAX_REQUEST_BYTES);
        assert_eq!(read_frame(&mut reader, &mut frame).unwrap(), Some(false));
        assert_eq!(frame, b"{}");
        assert_eq!(read_frame(&mut reader, &mut frame).unwrap(), None);
    }

    #[test]
    fn find_contains_and_tree_pagination() {
        let tree = json!({
            "nodes": [
                {"id": "1", "role": "button", "label": "Save Draft"},
                {"id": "2", "parent": "1", "role": "label", "label": "Nested"},
                {"id": "3", "role": "button", "label": "Cancel"},
            ]
        });
        let found = find_matching_widgets(&tree, "save", Some("button"), "contains");
        assert_eq!(found["count"], 1);
        assert_eq!(found["nodes"][0]["id"], "1");

        let fuzzy = find_matching_widgets(&tree, "svd", Some("button"), "fuzzy");
        assert_eq!(fuzzy["count"], 1);
        assert_eq!(fuzzy["nodes"][0]["id"], "1");

        let shallow = filter_tree(&tree["nodes"], Some(0), 0, None);
        assert_eq!(shallow.as_array().unwrap().len(), 2);

        let paged = filter_tree(&tree["nodes"], None, 1, Some(1));
        assert_eq!(paged.as_array().unwrap().len(), 1);
        assert_eq!(paged[0]["id"], "2");
    }
}
