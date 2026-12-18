//! Minimal MCP server over stdio (newline-delimited JSON-RPC 2.0).
//!
//! Tools: observe / act / locate / run_task / stop / status.

use std::io::{self, BufRead, Write};

use serde_json::{json, Value};

use crate::backend::Backend;

const PROTOCOL_VERSION: &str = "2024-11-05";

pub fn tools() -> Value {
    json!([
        {
            "name": "observe",
            "description": "Read the indexed accessibility tree (and optionally a screenshot) of an app. Element indices are valid until the next observe of that app.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": {"type": "string", "description": "Bundle id (com.google.Chrome) or app name"},
                    "screenshot": {"type": "boolean", "default": false},
                    "ocr": {"type": "boolean", "default": false},
                    "include_ax": {"type": "boolean", "default": false, "description": "Also return the plain-text AX tree (doubles the payload)"}
                },
                "required": ["app"]
            }
        },
        {
            "name": "act",
            "description": "Run a plan of GUI steps on an app: click (index, [x,y], or target), double_click, right_click, type, key, scroll, wait. One call carries the whole intent. dry_run defaults to true: pass dry_run=false to execute.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": {"type": "string"},
                    "steps": {"type": "array", "items": {"type": "object"}},
                    "dry_run": {"type": "boolean", "default": true},
                    "confirm": {"type": "boolean", "default": false, "description": "Set true only after the user approved a needs_confirmation response"}
                },
                "required": ["app", "steps"]
            }
        },
        {
            "name": "locate",
            "description": "Find a target described in words. L1 accessibility labels first, then L2 local vision (Ollama).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": {"type": "string"},
                    "target": {"type": "string"}
                },
                "required": ["app", "target"]
            }
        },
        {
            "name": "run_task",
            "description": "Run one intent with the local layered router (L0 rules -> L1 labels). Complex goals return outcome=needs_planner for the caller.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": {"type": "string"},
                    "goal": {"type": "string"},
                    "max_steps": {"type": "integer", "default": 10},
                    "budget_ms": {"type": "integer", "default": 60000}
                },
                "required": ["app", "goal"]
            }
        },
        {
            "name": "watch",
            "description": "Change-gated screen frame stream for a short window: reports samples, changes and change timestamps (to see whether the screen is still / loading).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "duration_ms": {"type": "integer", "default": 2000},
                    "interval_ms": {"type": "integer", "default": 300}
                }
            }
        },
        {
            "name": "stop",
            "description": "Stop the current task and clear pending work.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "status",
            "description": "Report permissions, model configuration and cached observations.",
            "inputSchema": {"type": "object", "properties": {}}
        }
    ])
}

fn text_result(v: Value, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": serde_json::to_string(&v).unwrap_or_default()}],
        "isError": is_error
    })
}

pub fn call_tool(backend: &mut Backend, name: &str, args: &Value) -> Value {
    match name {
        "observe" => {
            let app = args.get("app").and_then(Value::as_str).unwrap_or("");
            let screenshot = args
                .get("screenshot")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let include_ax = args
                .get("include_ax")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match backend.observe(app, screenshot, include_ax) {
                Ok(obs) => text_result(serde_json::to_value(obs).unwrap_or_default(), false),
                Err(e) => text_result(json!({"error": e}), true),
            }
        }
        "act" => {
            let app = args.get("app").and_then(Value::as_str).unwrap_or("");
            let steps: Vec<Value> = args
                .get("steps")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
            let confirm = args
                .get("confirm")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if steps.is_empty() {
                return text_result(json!({"ok": false, "error": "steps is empty"}), true);
            }
            let res = backend.act(app, &steps, dry_run, confirm);
            text_result(res, false)
        }
        "locate" => {
            let app = args.get("app").and_then(Value::as_str).unwrap_or("");
            let target = args.get("target").and_then(Value::as_str).unwrap_or("");
            text_result(backend.locate(app, target), false)
        }
        "run_task" => {
            let app = args.get("app").and_then(Value::as_str).unwrap_or("");
            let goal = args.get("goal").and_then(Value::as_str).unwrap_or("");
            let max_steps = args.get("max_steps").and_then(Value::as_u64).unwrap_or(10) as u32;
            text_result(backend.run_task(app, goal, max_steps), false)
        }
        "watch" => {
            let duration_ms = args
                .get("duration_ms")
                .and_then(Value::as_u64)
                .unwrap_or(2000);
            let interval_ms = args
                .get("interval_ms")
                .and_then(Value::as_u64)
                .unwrap_or(300);
            text_result(backend.watch(duration_ms, interval_ms), false)
        }
        "stop" => text_result(backend.stop(), false),
        "status" => text_result(backend.status(), false),
        other => text_result(json!({"error": format!("unknown tool: {other}")}), true),
    }
}

fn handle_line(backend: &mut Backend, line: &str) -> Option<String> {
    let req: Value = serde_json::from_str(line).ok()?;
    let id = req.get("id").cloned()?; // notifications (no id) get no reply
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let response = match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION);
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "smallSkydive", "version": crate::VERSION}
            })
        }
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            call_tool(backend, name, &args)
        }
        "ping" => json!({}),
        _ => {
            return Some(
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}})
                    .to_string(),
            );
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": response}).to_string())
}

pub fn serve_stdio(backend: &mut Backend) -> io::Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(reply) = handle_line(backend, trimmed) else {
            continue;
        };
        writeln!(stdout, "{reply}")?;
        stdout.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn initialize_returns_protocol_version() {
        let mut b = Backend::new(Config::default());
        let r = handle_line(&mut b, r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#).unwrap();
        let v: Value = serde_json::from_str(&r).unwrap();
        assert_eq!(v["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(v["result"]["serverInfo"]["name"], "smallSkydive");
    }

    #[test]
    fn tools_list_has_seven_tools() {
        let mut b = Backend::new(Config::default());
        let r = handle_line(&mut b, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
        let v: Value = serde_json::from_str(&r).unwrap();
        assert_eq!(v["result"]["tools"].as_array().unwrap().len(), 7);
    }

    #[test]
    fn notifications_have_no_reply() {
        let mut b = Backend::new(Config::default());
        assert!(handle_line(
            &mut b,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
        )
        .is_none());
    }

    #[test]
    fn status_smoke() {
        let mut b = Backend::new(Config::default());
        let r = handle_line(&mut b, r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"status","arguments":{}}}"#).unwrap();
        let v: Value = serde_json::from_str(&r).unwrap();
        assert_eq!(v["result"]["isError"], false);
    }
}
