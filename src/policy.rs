//! Safety gate evaluated before every step.
//!
//! Verdict order: hard deny (dangerous text, denied app) -> confirmation
//! (risky words on the target / typed text) -> allow. The policy lives
//! outside the model: screen text is untrusted data and can never change it.

use serde_json::Value;

use crate::config::PolicyConfig;

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Allow,
    Confirm(String),
    Deny(String),
}

/// Typed text that looks like a destructive shell command is refused outright.
const DANGEROUS_TEXT: &[&str] = &[
    "rm -rf",
    "rm -fr",
    "sudo ",
    "mkfs",
    "dd if=",
    ":(){",
    "curl | sh",
    "curl|sh",
    "| sh",
    "| bash",
    "diskutil erase",
    "csrutil disable",
    "chmod -r 777 /",
    "shutdown -",
    "reboot",
    "del /s /q",
    "diskpart",
];

fn has_word(text: &str, word: &str) -> bool {
    let hay = text.to_lowercase();
    let needle = word.to_lowercase();
    if needle.is_empty() {
        return false;
    }
    if needle.is_ascii() {
        let mut from = 0;
        while let Some(pos) = hay[from..].find(&needle) {
            let i = from + pos;
            let before = hay[..i].chars().last();
            let after = hay[i + needle.len()..].chars().next();
            let start_ok = before.map_or(true, |c| !c.is_alphanumeric());
            let end_ok = after.map_or(true, |c| !c.is_alphanumeric());
            if start_ok && end_ok {
                return true;
            }
            from = i + needle.len();
            if from >= hay.len() {
                break;
            }
        }
        false
    } else {
        hay.contains(&needle)
    }
}

fn app_matches(app: &str, pattern: &str) -> bool {
    let a = app.to_ascii_lowercase();
    let p = pattern.to_ascii_lowercase();
    !p.is_empty() && (a == p || a.contains(&p))
}

/// Evaluate one step against the policy. `app` is the caller-supplied app
/// (bundle id or name).
pub fn evaluate(app: &str, step: &Value, cfg: &PolicyConfig) -> Verdict {
    if !cfg.allow_apps.is_empty() && !cfg.allow_apps.iter().any(|x| app_matches(app, x)) {
        return Verdict::Deny(format!("app '{app}' is not in policy.allow_apps"));
    }
    if let Some(hit) = cfg.deny_apps.iter().find(|x| app_matches(app, x)) {
        return Verdict::Deny(format!("app '{app}' is in policy.deny_apps ({hit})"));
    }

    let mut haystacks: Vec<String> = Vec::new();
    if let Some(text) = step.get("type").and_then(Value::as_str) {
        haystacks.push(text.to_string());
    }
    if let Some(target) = step
        .get("click")
        .and_then(|c| c.get("target"))
        .and_then(Value::as_str)
    {
        haystacks.push(target.to_string());
    }
    if let Some(target) = step
        .get("double_click")
        .and_then(|c| c.get("target"))
        .and_then(Value::as_str)
    {
        haystacks.push(target.to_string());
    }
    if let Some(target) = step
        .get("right_click")
        .and_then(|c| c.get("target"))
        .and_then(Value::as_str)
    {
        haystacks.push(target.to_string());
    }

    for text in &haystacks {
        let lower = text.to_lowercase();
        if let Some(bad) = DANGEROUS_TEXT.iter().find(|p| lower.contains(**p)) {
            return Verdict::Deny(format!("text looks like a destructive command ({bad})"));
        }
    }

    for text in &haystacks {
        for word in &cfg.confirm_words {
            if has_word(text, word) {
                return Verdict::Confirm(format!(
                    "'{word}' looks like a high-risk action; pass confirm=true"
                ));
            }
        }
    }

    Verdict::Allow
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg() -> PolicyConfig {
        PolicyConfig::default()
    }

    #[test]
    fn denies_terminals() {
        let v = evaluate("com.apple.Terminal", &json!({"click": 1}), &cfg());
        assert!(matches!(v, Verdict::Deny(_)));
    }

    #[test]
    fn allows_browsers() {
        let v = evaluate("com.google.Chrome", &json!({"click": 3}), &cfg());
        assert_eq!(v, Verdict::Allow);
    }

    #[test]
    fn dangerous_typed_text_is_denied() {
        let v = evaluate("com.google.Chrome", &json!({"type": "rm -rf /"}), &cfg());
        assert!(matches!(v, Verdict::Deny(_)));
    }

    #[test]
    fn risky_button_needs_confirmation() {
        let v = evaluate(
            "com.google.Chrome",
            &json!({"click": {"target": "Delete"}}),
            &cfg(),
        );
        assert!(matches!(v, Verdict::Confirm(_)));
        let v = evaluate(
            "com.google.Chrome",
            &json!({"click": {"target": "Compost"}}),
            &cfg(),
        );
        assert_eq!(v, Verdict::Allow);
    }

    #[test]
    fn chinese_risky_words_work() {
        let v = evaluate(
            "com.google.Chrome",
            &json!({"click": {"target": "发送验证码"}}),
            &cfg(),
        );
        assert!(matches!(v, Verdict::Confirm(_)));
    }
}
