//! Local (or OpenAI-compatible) vision: L2 grounding and L3 plan steps.
//!
//! Requests go out through curl with a temporary JSON file: no HTTP client
//! dependency, and the (potentially multi-MB) base64 image never hits argv
//! limits. Default endpoint is loopback Ollama; a cloud endpoint works by
//! changing `model.base_url` and setting `model.api_key_env`.

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::config::ModelConfig;

static REQ_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocateResult {
    pub found: bool,
    /// Normalized 0–1000 coordinates, origin top-left.
    pub x: f64,
    pub y: f64,
    pub confidence: f64,
}

/// One next action chosen by the local multimodal planner (L3).
#[derive(Debug, Clone, PartialEq)]
pub enum PlanAction {
    ClickIndex(usize),
    ClickXY { x: f64, y: f64 },
    Type { text: String },
    Key { keys: String },
    Scroll { direction: String, pages: f64 },
    Wait { ms: u64 },
    Done { reason: String },
}

impl PlanAction {
    /// Canonical JSON form, used in traces and by replay comparisons.
    pub fn to_json(&self) -> Value {
        match self {
            PlanAction::ClickIndex(index) => json!({"action": "click", "index": index}),
            PlanAction::ClickXY { x, y } => json!({"action": "click_xy", "x": x, "y": y}),
            PlanAction::Type { text } => json!({"action": "type", "text": text}),
            PlanAction::Key { keys } => json!({"action": "key", "keys": keys}),
            PlanAction::Scroll { direction, pages } => {
                json!({"action": "scroll", "direction": direction, "pages": pages})
            }
            PlanAction::Wait { ms } => json!({"action": "wait", "ms": ms}),
            PlanAction::Done { reason } => json!({"action": "done", "reason": reason}),
        }
    }
}

/// One `plan_next` call: the parsed action (if any), the raw model reply, the
/// prompt that was sent and how long the request took.
#[derive(Debug, Clone)]
pub struct PlanReply {
    pub action: Option<PlanAction>,
    pub prompt: String,
    pub content: Option<String>,
    pub duration_ms: u64,
}

fn auth_args(cfg: &ModelConfig) -> Vec<String> {
    if cfg.api_key_env.is_empty() {
        return Vec::new();
    }
    match std::env::var(&cfg.api_key_env) {
        Ok(key) if !key.is_empty() => {
            vec!["-H".to_string(), format!("Authorization: Bearer {key}")]
        }
        _ => Vec::new(),
    }
}

fn extract_content(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).ok()?;
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_string)
}

fn chat_with_image(png: &[u8], text: &str, cfg: &ModelConfig) -> Option<String> {
    let b64 = base64::engine::general_purpose::STANDARD.encode(png);
    let mime = if png.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else {
        "image/png"
    };
    let body = serde_json::json!({
        "model": cfg.vision_model,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": text},
                {"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{b64}")}}
            ]
        }],
        "stream": false,
        "options": {"temperature": 0}
    });
    let n = REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("smallskydive-vl-{}-{n}.json", std::process::id()));
    std::fs::write(&path, serde_json::to_vec(&body).ok()?).ok()?;

    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let timeout = (cfg.timeout_ms / 1000).max(1).to_string();
    let mut args: Vec<String> = vec![
        "-s".into(),
        "--max-time".into(),
        timeout,
        "-H".into(),
        "Content-Type: application/json".into(),
    ];
    args.extend(auth_args(cfg));
    args.push("--data-binary".into());
    args.push(format!("@{}", path.display()));
    args.push(url);
    let out = Command::new("curl").args(&args).output().ok();
    let _ = std::fs::remove_file(&path);
    let out = out?;
    if !out.status.success() {
        return None;
    }
    extract_content(&String::from_utf8_lossy(&out.stdout))
}

fn locate_prompt(target: &str) -> String {
    format!(
        "You are a GUI grounding model. Look at the screenshot and locate the UI element described as: {target:?}. \
Return ONLY JSON: {{\"found\": true|false, \"x\": <0-1000>, \"y\": <0-1000>, \"confidence\": 0-1}}. \
Coordinates are normalized 0-1000 with origin at the top-left of the image. If not visible, set found=false."
    )
}

pub fn vision_locate(png: &[u8], target: &str, cfg: &ModelConfig) -> Option<LocateResult> {
    let content = chat_with_image(png, &locate_prompt(target), cfg)?;
    parse_locate_content(&content)
}

pub fn parse_locate_content(content: &str) -> Option<LocateResult> {
    let start = content.find('{')?;
    let end = content.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str(&content[start..=end]).ok()
}

/// Kept for the smoke tests: parse an OpenAI-style response body.
pub fn parse_response(body: &str) -> Option<LocateResult> {
    parse_locate_content(&extract_content(body)?)
}

pub fn parse_plan(content: &str) -> Option<PlanAction> {
    let start = content.find('{')?;
    let end = content.rfind('}')?;
    if end <= start {
        return None;
    }
    let v: Value = serde_json::from_str(&content[start..=end]).ok()?;
    match v.get("action")?.as_str()? {
        "click" => Some(PlanAction::ClickIndex(v.get("index")?.as_u64()? as usize)),
        "click_xy" => Some(PlanAction::ClickXY {
            x: v.get("x")?.as_f64()?,
            y: v.get("y")?.as_f64()?,
        }),
        "type" => Some(PlanAction::Type {
            text: v.get("text")?.as_str()?.to_string(),
        }),
        "key" => Some(PlanAction::Key {
            keys: v.get("keys")?.as_str()?.to_string(),
        }),
        "scroll" => Some(PlanAction::Scroll {
            direction: v
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("down")
                .to_string(),
            pages: v.get("pages").and_then(Value::as_f64).unwrap_or(1.0),
        }),
        "wait" => Some(PlanAction::Wait {
            ms: v.get("ms").and_then(Value::as_u64).unwrap_or(500),
        }),
        "done" => Some(PlanAction::Done {
            reason: v
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        }),
        _ => None,
    }
}

/// Ask the local multimodal model for the single next action toward `goal`.
pub fn plan_next(png: &[u8], goal: &str, labels_text: &str, cfg: &ModelConfig) -> PlanReply {
    let prompt = format!(
        "You control one app on macOS. Goal: {goal}\n\n\
Accessible elements of the front window (index|role|name|x,y,w,h):\n{labels_text}\n\n\
Choose the single next action. Return ONLY one JSON object, no prose:\n\
{{\"action\":\"click\",\"index\":<index from the list>}}\n\
{{\"action\":\"click_xy\",\"x\":<global x>,\"y\":<global y>}}\n\
{{\"action\":\"type\",\"text\":\"...\"}}\n\
{{\"action\":\"key\",\"keys\":\"cmd+l\"}}\n\
{{\"action\":\"scroll\",\"direction\":\"down\",\"pages\":1}}\n\
{{\"action\":\"wait\",\"ms\":500}}\n\
{{\"action\":\"done\",\"reason\":\"...\"}}\n\
Prefer click with an index from the list. If the goal is already done, return done."
    );
    let started = Instant::now();
    let content = chat_with_image(png, &prompt, cfg);
    let duration_ms = started.elapsed().as_millis() as u64;
    let action = content.as_deref().and_then(parse_plan);
    PlanReply {
        action,
        prompt,
        content,
        duration_ms,
    }
}

/// Verdict of the dual-check: a second, independent model call that can only
/// veto the action proposed by `plan_next` (never propose a different one).
#[derive(Debug, Clone, PartialEq)]
pub struct CheckResult {
    pub approve: bool,
    pub reason: String,
    pub content: String,
}

pub fn parse_check(content: &str) -> Option<CheckResult> {
    let start = content.find('{')?;
    let end = content.rfind('}')?;
    if end <= start {
        return None;
    }
    let v: Value = serde_json::from_str(&content[start..=end]).ok()?;
    let approve = v.get("approve")?.as_bool()?;
    let reason = v
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Some(CheckResult {
        approve,
        reason,
        content: content.to_string(),
    })
}

/// Second model call asked to approve or veto a proposed action (dual-check).
pub fn check_action(
    png: &[u8],
    goal: &str,
    labels_text: &str,
    action: &PlanAction,
    cfg: &ModelConfig,
) -> Option<CheckResult> {
    let prompt = format!(
        "You are a careful reviewer for GUI automation on macOS. \
Another model proposed the next action toward the goal.\nGoal: {goal}\n\
Proposed action: {}\n\n\
Accessible elements of the front window (index|role|name|x,y,w,h):\n{labels_text}\n\n\
Look at the screenshot and the element list: is this action a correct next step toward the goal? \
Veto anything that clicks the wrong element, does not move toward the goal, or does something risky \
the goal does not ask for. Return ONLY one JSON object, no prose:\n\
{{\"approve\": true|false, \"reason\": \"...\"}}",
        action.to_json()
    );
    let content = chat_with_image(png, &prompt, cfg)?;
    parse_check(&content)
}

/// Width and height from a PNG IHDR chunk (bytes 16..24, big-endian).
pub fn png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    Some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_style_content() {
        let body = r#"{"choices":[{"message":{"content":"Here:\n{\"found\":true,\"x\":500,\"y\":250,\"confidence\":0.82}"}}]}"#;
        let r = parse_response(body).unwrap();
        assert!(r.found);
        assert_eq!(r.x, 500.0);
        assert!((r.confidence - 0.82).abs() < 1e-6);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_response("not json").is_none());
    }

    #[test]
    fn parses_plan_actions() {
        assert_eq!(
            parse_plan(r#"{"action":"click","index":12}"#),
            Some(PlanAction::ClickIndex(12))
        );
        assert_eq!(
            parse_plan(r#"thinking... {"action":"type","text":"hello"}"#),
            Some(PlanAction::Type {
                text: "hello".into()
            })
        );
        assert_eq!(
            parse_plan(r#"{"action":"done","reason":"done"}"#),
            Some(PlanAction::Done {
                reason: "done".into()
            })
        );
        assert!(parse_plan(r#"{"action":"wat"}"#).is_none());
    }

    #[test]
    fn parses_dual_check_verdicts() {
        let ok = parse_check(r#"{"approve": true, "reason": "right target"}"#).unwrap();
        assert!(ok.approve);
        assert_eq!(ok.reason, "right target");
        let veto =
            parse_check("noise {\"approve\": false, \"reason\": \"wrong element\"} tail").unwrap();
        assert!(!veto.approve);
        assert_eq!(veto.reason, "wrong element");
        assert!(parse_check("not json").is_none());
        assert!(parse_check(r#"{"reason": "missing approve"}"#).is_none());
    }
}
