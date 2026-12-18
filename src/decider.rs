//! L2 visual grounding through a local OpenAI-compatible server (Ollama).
//!
//! The request is sent with curl and a temporary JSON file: no HTTP client
//! dependency, and the (potentially multi-MB) base64 image never hits argv
//! limits. Default endpoint is loopback, so screenshots stay local.

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::process::Command;

use crate::config::ModelConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocateResult {
    pub found: bool,
    /// Normalized 0–1000 coordinates, origin top-left.
    pub x: f64,
    pub y: f64,
    pub confidence: f64,
}

fn prompt(target: &str) -> String {
    format!(
        "You are a GUI grounding model. Look at the screenshot and locate the UI element described as: {target:?}. \
Return ONLY JSON: {{\"found\": true|false, \"x\": <0-1000>, \"y\": <0-1000>, \"confidence\": 0-1}}. \
Coordinates are normalized 0-1000 with origin at the top-left of the image. If not visible, set found=false."
    )
}

pub fn vision_locate(png: &[u8], target: &str, cfg: &ModelConfig) -> Option<LocateResult> {
    let b64 = base64::engine::general_purpose::STANDARD.encode(png);
    let body = serde_json::json!({
        "model": cfg.vision_model,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": prompt(target)},
                {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{b64}")}}
            ]
        }],
        "stream": false,
        "options": {"temperature": 0}
    });
    let path = std::env::temp_dir().join(format!("smallskydive-vl-{}.json", std::process::id()));
    std::fs::write(&path, serde_json::to_vec(&body).ok()?).ok()?;
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let timeout = (cfg.timeout_ms / 1000).max(1).to_string();
    let out = Command::new("curl")
        .args([
            "-s",
            "--max-time",
            &timeout,
            "-H",
            "Content-Type: application/json",
            "--data-binary",
        ])
        .arg(format!("@{}", path.display()))
        .arg(&url)
        .output()
        .ok();
    let _ = std::fs::remove_file(&path);
    let out = out?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_response(&text)
}

pub fn parse_response(body: &str) -> Option<LocateResult> {
    let v: Value = serde_json::from_str(body).ok()?;
    let content = v["choices"][0]["message"]["content"].as_str()?;
    let start = content.find('{')?;
    let end = content.rfind('}')?;
    if end <= start {
        return None;
    }
    let parsed: LocateResult = serde_json::from_str(&content[start..=end]).ok()?;
    Some(parsed)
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
}
