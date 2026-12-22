use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Browsers are first-class targets. Kept here so policy can recognise them
/// even when the user's deny list was customised.
pub const DEFAULT_BROWSERS: &[&str] = &[
    "com.google.Chrome",
    "com.apple.Safari",
    "org.mozilla.firefox",
    "com.microsoft.edgemac",
    "com.brave.Browser",
    "company.thebrowser.Browser",
    "com.operasoftware.Opera",
    "com.vivaldi.Vivaldi",
    "org.chromium.Chromium",
];

/// Apps that carry credentials or a shell: refused unless a user explicitly
/// removes them from `policy.deny_apps`.
pub const DEFAULT_DENY_APPS: &[&str] = &[
    "com.apple.keychainaccess",
    "com.apple.Passwords",
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "dev.warp.Warp-Stable",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "com.apple.systempreferences",
    "com.apple.loginwindow",
];

pub const DEFAULT_CONFIRM_WORDS: &[&str] = &[
    "send", "submit", "post", "publish", "delete", "remove", "pay", "buy", "purchase", "checkout",
    "transfer", "confirm", "发送", "提交", "发布", "删除", "支付", "购买", "转账", "确认",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub server: ServerConfig,
    pub model: ModelConfig,
    pub router: RouterConfig,
    pub policy: PolicyConfig,
    pub traces: TracesConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub port: u16,
    pub token_env: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            port: 18790,
            token_env: "SMALLSKYDIVE_TOKEN".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelConfig {
    /// OpenAI-compatible endpoint. Loopback by default (Ollama).
    pub base_url: String,
    pub vision_model: String,
    pub timeout_ms: u64,
    /// Optional env var holding a Bearer token for a cloud OpenAI-compatible endpoint.
    pub api_key_env: String,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            vision_model: "qwen3-vl:4b".to_string(),
            timeout_ms: 20_000,
            api_key_env: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RouterConfig {
    pub label_min_score: f64,
    pub vision_min_confidence: f64,
    pub dual_check: bool,
    pub max_steps: u32,
    pub max_budget_ms: u64,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            label_min_score: 0.8,
            vision_min_confidence: 0.7,
            dual_check: true,
            max_steps: 10,
            max_budget_ms: 60_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PolicyConfig {
    pub allow_apps: Vec<String>,
    pub deny_apps: Vec<String>,
    pub confirm_words: Vec<String>,
    /// Browsers get the foreground (active) input mode by default because
    /// Chromium ignores many synthetic background events.
    pub browser_input_mode: String,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            allow_apps: Vec::new(),
            deny_apps: DEFAULT_DENY_APPS.iter().map(|s| s.to_string()).collect(),
            confirm_words: DEFAULT_CONFIRM_WORDS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            browser_input_mode: "active".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TracesConfig {
    pub enabled: bool,
    pub dir: Option<String>,
}

impl Default for TracesConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: None,
        }
    }
}

impl Config {
    /// Environment overrides (useful for a second local Ollama on another port):
    /// SMALLSKYDIVE_MODEL_BASE_URL, SMALLSKYDIVE_VISION_MODEL.
    fn apply_env(mut self) -> Self {
        if let Ok(v) = std::env::var("SMALLSKYDIVE_MODEL_BASE_URL") {
            if !v.trim().is_empty() {
                self.model.base_url = v;
            }
        }
        if let Ok(v) = std::env::var("SMALLSKYDIVE_VISION_MODEL") {
            if !v.trim().is_empty() {
                self.model.vision_model = v;
            }
        }
        self
    }

    pub fn load() -> Result<Self> {
        let path = config_path();
        if !path.exists() {
            return Ok(Self::default().apply_env());
        }
        let text = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let cfg: Self =
            toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))?;
        Ok(cfg.apply_env())
    }

    /// A browser bundle id (case-insensitive) from the built-in list.
    pub fn is_browser(&self, app: &str) -> bool {
        let a = app.to_ascii_lowercase();
        DEFAULT_BROWSERS
            .iter()
            .any(|b| b.eq_ignore_ascii_case(&a) || a.contains(&b.to_ascii_lowercase()))
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    home_dir()
        .join(".config")
        .join("smallskydive")
        .join("config.toml")
}

pub fn state_dir() -> PathBuf {
    home_dir()
        .join("Library")
        .join("Application Support")
        .join("smallskydive")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_has_browsers_allowed() {
        let cfg = Config::default();
        assert!(cfg.is_browser("com.google.Chrome"));
        assert!(!cfg
            .policy
            .deny_apps
            .iter()
            .any(|d| d == "com.google.Chrome"));
        assert!(cfg
            .policy
            .deny_apps
            .iter()
            .any(|d| d == "com.apple.Terminal"));
    }

    #[test]
    fn parses_sample_toml() {
        let cfg: Config = toml::from_str(
            r#"
[model]
vision_model = "qwen3-vl:4b"
[policy]
deny_apps = ["com.apple.Terminal"]
"#,
        )
        .unwrap();
        assert_eq!(cfg.model.vision_model, "qwen3-vl:4b");
        assert_eq!(cfg.policy.deny_apps, vec!["com.apple.Terminal".to_string()]);
        assert_eq!(cfg.router.max_steps, 10);
    }
}
