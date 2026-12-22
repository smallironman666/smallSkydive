//! Replay a recorded `run_task` trace.
//!
//! Check mode (default) is deterministic and side-effect free: every recorded
//! `model.response` is parsed again with the current parser and compared with
//! the recorded `action.parse`, and every recorded step is evaluated again
//! against the current policy. With `live`, the recorded steps are executed
//! again through the same `Backend::act` path (the policy still applies).

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

use crate::backend::Backend;
use crate::config::Config;
use crate::decider;
use crate::policy::{self, Verdict};
use crate::trace;

pub struct ReplayOptions {
    pub live: bool,
    pub confirm: bool,
}

fn verdict_name(verdict: &Verdict) -> &'static str {
    match verdict {
        Verdict::Allow => "allow",
        Verdict::Confirm(_) => "confirm",
        Verdict::Deny(_) => "deny",
    }
}

/// Resolve a recorded element index to its name using the `labels_text`
/// recorded for the same step (`index|role|name|x,y,w,h` lines).
fn recorded_label_name(labels_text: &str, index: u64) -> Option<String> {
    let needle = index.to_string();
    for line in labels_text.lines() {
        let mut parts = line.splitn(3, '|');
        let (Some(idx), Some(_role), Some(rest)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if idx != needle {
            continue;
        }
        let (name, _coords) = rest.rsplit_once('|')?;
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

/// Turn a recorded `action.parse` value into the step JSON for live replay.
/// Index clicks become label targets resolved from the recorded observation,
/// so a shifted index in the current tree does not click the wrong element.
fn recorded_action_to_step(action: &Value, labels_text: Option<&str>) -> Option<Value> {
    match action["action"].as_str()? {
        "click" => {
            let index = action["index"].as_u64()?;
            match labels_text.and_then(|t| recorded_label_name(t, index)) {
                Some(name) => Some(json!({"click": {"target": name}})),
                None => Some(json!({"click": index})),
            }
        }
        "click_xy" => Some(json!({"click": [action["x"], action["y"]]})),
        "type" => Some(json!({"type": action["text"]})),
        "key" => Some(json!({"key": action["keys"]})),
        "scroll" => Some(json!({
            "scroll": {"direction": action["direction"], "pages": action["pages"]}
        })),
        "wait" => Some(json!({"wait": {"ms": action["ms"]}})),
        _ => None,
    }
}

pub fn replay(path: &Path, cfg: &Config, opts: &ReplayOptions) -> Result<Value, String> {
    let events = trace::read_events(path)?;
    let app = events
        .iter()
        .find(|e| e["event"] == "task.start")
        .and_then(|e| e["app"].as_str())
        .unwrap_or("")
        .to_string();

    // Recorded parse results by step.
    let mut recorded_actions: Vec<(u64, Value)> = Vec::new();
    for e in &events {
        if e["event"] == "action.parse" {
            if let Some(step) = e["step"].as_u64() {
                recorded_actions.push((step, e["action"].clone()));
            }
        }
    }

    let mut mismatches: Vec<Value> = Vec::new();
    let mut model_responses = 0u32;
    for e in &events {
        if e["event"] != "model.response" {
            continue;
        }
        let Some(step) = e["step"].as_u64() else {
            continue;
        };
        let Some(content) = e["content"].as_str() else {
            continue;
        };
        model_responses += 1;
        let replayed = decider::parse_plan(content)
            .map(|a| a.to_json())
            .unwrap_or(Value::Null);
        let recorded = recorded_actions
            .iter()
            .find(|(s, _)| *s == step)
            .map(|(_, v)| v.clone())
            .unwrap_or(Value::Null);
        if replayed != recorded {
            mismatches.push(json!({
                "kind": "action.parse",
                "step": step,
                "recorded": recorded,
                "replayed": replayed
            }));
        }
    }

    let mut policy_checks = 0u32;
    for e in &events {
        if e["event"] != "safety.check" {
            continue;
        }
        let Some(step_json) = e.get("step_json") else {
            continue;
        };
        let recorded = e["verdict"].as_str().unwrap_or("");
        let replayed = verdict_name(&policy::evaluate(&app, step_json, &cfg.policy));
        policy_checks += 1;
        if replayed != recorded {
            mismatches.push(json!({
                "kind": "safety.check",
                "step": e["step"],
                "recorded": recorded,
                "replayed": replayed
            }));
        }
    }

    let mut dual_checks = 0u32;
    for e in &events {
        if e["event"] != "dual.check" {
            continue;
        }
        let Some(content) = e["content"].as_str() else {
            continue;
        };
        dual_checks += 1;
        let replayed = decider::parse_check(content).map(|c| c.approve);
        let recorded = e["approved"].as_bool();
        if replayed != recorded {
            mismatches.push(json!({
                "kind": "dual.check",
                "step": e["step"],
                "recorded": recorded,
                "replayed": replayed
            }));
        }
    }

    let mut live_ok = true;
    let mut live_result: Option<Value> = None;
    if opts.live {
        let mut labels_by_step: HashMap<u64, &str> = HashMap::new();
        for e in &events {
            if e["event"] == "observe" {
                if let (Some(step), Some(text)) = (e["step"].as_u64(), e["labels_text"].as_str()) {
                    labels_by_step.insert(step, text);
                }
            }
        }
        let mut steps: Vec<Value> = Vec::new();
        for e in &events {
            if e["event"] != "action.parse" {
                continue;
            }
            let Some(step) = e["step"].as_u64() else {
                continue;
            };
            let action = &e["action"];
            if action.is_null() {
                continue;
            }
            if let Some(step_json) =
                recorded_action_to_step(action, labels_by_step.get(&step).copied())
            {
                steps.push(step_json);
            }
        }
        if steps.is_empty() {
            // L0 traces have no action.parse events; fall back to the
            // recorded step JSON when there is none.
            steps = events
                .iter()
                .filter(|e| e["event"] == "safety.check")
                .filter(|e| e.get("dry_run").and_then(Value::as_bool) == Some(false))
                .filter_map(|e| e.get("step_json").cloned())
                .collect();
        }
        if steps.is_empty() {
            return Err("trace has no executed steps to replay live".into());
        }
        let mut backend = Backend::new(cfg.clone());
        // Populate the observation cache for the current tree: label targets
        // and fallback indices resolve against it.
        let _ = backend.observe(&app, false, false);
        let mut results = Vec::new();
        for step in steps {
            let res = backend.act(&app, &[step], false, opts.confirm);
            let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
            live_ok &= ok;
            results.push(res);
            if !ok {
                break;
            }
        }
        live_result = Some(json!({
            "steps": results.len(),
            "ok": live_ok,
            "results": results
        }));
    }

    let ok = mismatches.is_empty() && live_ok;
    let mut report = json!({
        "trace": path.display().to_string(),
        "app": app,
        "events": events.len(),
        "model_responses": model_responses,
        "policy_checks": policy_checks,
        "dual_checks": dual_checks,
        "mismatches": mismatches,
        "ok": ok
    });
    if let Some(live) = live_result {
        report["live"] = live;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::Tracer;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "smallskydive-replay-test-{}-{}-{}",
            tag,
            std::process::id(),
            trace::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_trace(tag: &str, content: &str, recorded_action: Value, step: Value, verdict: &str) -> (PathBuf, Tracer) {
        let dir = temp_dir(tag);
        let mut t = Tracer::create(&dir).unwrap();
        t.record("task.start", json!({"app": "com.example.App", "goal": "g", "max_steps": 3}));
        t.record("model.response", json!({"step": 0, "duration_ms": 5, "content": content}));
        t.record("action.parse", json!({"step": 0, "action": recorded_action}));
        t.record(
            "safety.check",
            json!({"step": 0, "step_json": step, "verdict": verdict, "dry_run": false}),
        );
        t.record("action.execute", json!({"step": 0, "ok": true, "ms": 1}));
        t.record("task.end", json!({"outcome": "done"}));
        let path = t.path().to_path_buf();
        (path, t)
    }

    #[test]
    fn matching_trace_replays_clean() {
        let (path, _t) = sample_trace(
            "ok",
            r#"{"action":"click","index":3}"#,
            json!({"action": "click", "index": 3}),
            json!({"click": 3}),
            "allow",
        );
        let report = replay(&path, &Config::default(), &ReplayOptions { live: false, confirm: false }).unwrap();
        assert_eq!(report["ok"], true);
        assert_eq!(report["model_responses"], 1);
        assert_eq!(report["policy_checks"], 1);
        assert!(report["mismatches"].as_array().unwrap().is_empty());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn changed_model_reply_is_a_mismatch() {
        let (path, _t) = sample_trace(
            "parse",
            r#"{"action":"click","index":9}"#,
            json!({"action": "click", "index": 3}),
            json!({"click": 3}),
            "allow",
        );
        let report = replay(&path, &Config::default(), &ReplayOptions { live: false, confirm: false }).unwrap();
        assert_eq!(report["ok"], false);
        let mismatches = report["mismatches"].as_array().unwrap();
        assert_eq!(mismatches.len(), 1);
        assert_eq!(mismatches[0]["kind"], "action.parse");
        assert_eq!(mismatches[0]["replayed"]["index"], 9);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn changed_policy_verdict_is_a_mismatch() {
        let (path, _t) = sample_trace(
            "policy",
            r#"{"action":"type","text":"rm -rf /"}"#,
            json!({"action": "type", "text": "rm -rf /"}),
            json!({"type": "rm -rf /"}),
            "allow",
        );
        let report = replay(&path, &Config::default(), &ReplayOptions { live: false, confirm: false }).unwrap();
        assert_eq!(report["ok"], false);
        let mismatches = report["mismatches"].as_array().unwrap();
        assert_eq!(mismatches.len(), 1);
        assert_eq!(mismatches[0]["kind"], "safety.check");
        assert_eq!(mismatches[0]["replayed"], "deny");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn recorded_index_resolves_to_label_target() {
        let labels = "0|AXWindow|smalldive-test|0,33,1512,949\n30|AXButton|Hello Button|48,370,89,22\n";
        let step =
            recorded_action_to_step(&json!({"action": "click", "index": 30}), Some(labels)).unwrap();
        assert_eq!(step, json!({"click": {"target": "Hello Button"}}));
        let missing =
            recorded_action_to_step(&json!({"action": "click", "index": 99}), Some(labels)).unwrap();
        assert_eq!(missing, json!({"click": 99}));
        let done = recorded_action_to_step(&json!({"action": "done", "reason": "ok"}), Some(labels));
        assert!(done.is_none());
        assert_eq!(
            recorded_action_to_step(&json!({"action": "key", "keys": "cmd+l"}), None),
            Some(json!({"key": "cmd+l"}))
        );
    }

    #[test]
    fn changed_dual_check_verdict_is_a_mismatch() {
        let dir = temp_dir("dual");
        let mut t = Tracer::create(&dir).unwrap();
        t.record("task.start", json!({"app": "com.example.App", "goal": "g"}));
        t.record(
            "dual.check",
            json!({"step": 0, "approved": true, "content": "{\"approve\": false, \"reason\": \"wrong\"}"}),
        );
        let path = t.path().to_path_buf();
        let report = replay(&path, &Config::default(), &ReplayOptions { live: false, confirm: false }).unwrap();
        assert_eq!(report["dual_checks"], 1);
        assert_eq!(report["ok"], false);
        let mismatches = report["mismatches"].as_array().unwrap();
        assert_eq!(mismatches[0]["kind"], "dual.check");
        let _ = fs::remove_file(&path);
    }
}