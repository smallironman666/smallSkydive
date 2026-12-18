//! The observation cache + step executor shared by the MCP tools.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Value};

use crate::config::Config;
use crate::decider;
use crate::macos;
use crate::policy::{self, Verdict};
use crate::protocol::{Label, Observation};
use crate::router::{self, L0Command};

pub struct Backend {
    pub cfg: Config,
    /// Retained AX element lists from the most recent `observe` of each app.
    cache: HashMap<String, Vec<macos::AxElement>>,
    stopped: bool,
}

fn step_needs_labels(step: &Value) -> bool {
    for key in ["click", "double_click", "right_click"] {
        if let Some(v) = step.get(key) {
            if v.is_object() && v.get("target").is_some() {
                return true;
            }
        }
    }
    false
}

impl Backend {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            cache: HashMap::new(),
            stopped: false,
        }
    }

    fn build_tree(&self, app: &str, pid: i32) -> Result<macos::AppTree, String> {
        macos::build_tree(pid, self.cfg.is_browser(app))
    }

    fn labels_of(&self, app: &str) -> Vec<Label> {
        self.cache
            .get(app)
            .map(|els| els.iter().enumerate().map(|(i, e)| e.to_label(i)).collect())
            .unwrap_or_default()
    }

    /// Foreground (real HID) input is the default for browsers; native apps
    /// stay on background events / AX actions.
    fn use_hid(&self, app: &str) -> bool {
        self.cfg.is_browser(app)
            && self
                .cfg
                .policy
                .browser_input_mode
                .eq_ignore_ascii_case("active")
    }

    pub fn observe(
        &mut self,
        app: &str,
        screenshot: bool,
        include_ax: bool,
    ) -> Result<Observation, String> {
        let pid = macos::resolve_pid(app).ok_or_else(|| format!("app not running: {app}"))?;
        let tree = self.build_tree(app, pid)?;
        let labels: Vec<Label> = tree
            .elements
            .iter()
            .enumerate()
            .map(|(i, e)| e.to_label(i))
            .collect();
        let app_name = app.to_string();
        let window = tree.window;
        let ax = tree.ax_text;
        self.cache.insert(app_name.clone(), tree.elements);

        let png = if screenshot {
            macos::capture_screen_png().ok()
        } else {
            None
        };
        Ok(Observation {
            app: app_name,
            pid,
            window,
            ax: if include_ax { Some(ax) } else { None },
            labels,
            screenshot_png_base64: png.map(|p| base64::engine::general_purpose::STANDARD.encode(p)),
        })
    }

    pub fn stop(&mut self) -> Value {
        self.stopped = true;
        json!({ "ok": true, "stopped": true })
    }

    fn click_index(
        &self,
        app: &str,
        pid: i32,
        idx: usize,
        right: bool,
        double: bool,
        hid: bool,
    ) -> Result<(), String> {
        let el = self
            .cache
            .get(app)
            .and_then(|els| els.get(idx))
            .ok_or_else(|| format!("no element index {idx}; call observe first"))?;
        if !hid && !right && !double && macos::perform_press(el.ptr) {
            return Ok(());
        }
        let (x, y) = el.center();
        macos::click_at(pid, x, y, right, double, hid);
        Ok(())
    }

    fn click_target(&self, app: &str, pid: i32, target: &str, hid: bool) -> Result<(), String> {
        let labels = self.labels_of(app);
        let (label, _) = router::match_label(target, &labels, self.cfg.router.label_min_score)
            .ok_or_else(|| {
                format!("no unique element matches {target:?}; observe again or use locate")
            })?;
        let idx = label.index;
        self.click_index(app, pid, idx, false, false, hid)
    }

    /// Execute one step (after policy evaluation).
    fn run_step(&mut self, app: &str, pid: i32, step: &Value, hid: bool) -> Result<(), String> {
        if let Some(v) = step.get("click") {
            if let Some(idx) = v.as_u64() {
                return self.click_index(app, pid, idx as usize, false, false, hid);
            }
            if let Some(arr) = v.as_array() {
                let x = arr
                    .first()
                    .and_then(Value::as_f64)
                    .ok_or("click coordinates must be [x, y]")?;
                let y = arr
                    .get(1)
                    .and_then(Value::as_f64)
                    .ok_or("click coordinates must be [x, y]")?;
                macos::click_at(pid, x, y, false, false, hid);
                return Ok(());
            }
            if let Some(obj) = v.as_object() {
                let target = obj
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or("click object needs `target`")?;
                return self.click_target(app, pid, target, hid);
            }
            return Err("invalid click step".into());
        }
        if let Some(v) = step.get("double_click") {
            if let Some(idx) = v.as_u64() {
                return self.click_index(app, pid, idx as usize, false, true, hid);
            }
            if let Some(t) = v.get("target").and_then(Value::as_str) {
                let labels = self.labels_of(app);
                let (label, _) = router::match_label(t, &labels, self.cfg.router.label_min_score)
                    .ok_or_else(|| format!("no unique element matches {t:?}"))?;
                let idx = label.index;
                return self.click_index(app, pid, idx, false, true, hid);
            }
            return Err("invalid double_click step".into());
        }
        if let Some(v) = step.get("right_click") {
            if let Some(idx) = v.as_u64() {
                return self.click_index(app, pid, idx as usize, true, false, hid);
            }
            if let Some(t) = v.get("target").and_then(Value::as_str) {
                let labels = self.labels_of(app);
                let (label, _) = router::match_label(t, &labels, self.cfg.router.label_min_score)
                    .ok_or_else(|| format!("no unique element matches {t:?}"))?;
                let idx = label.index;
                return self.click_index(app, pid, idx, true, false, hid);
            }
            return Err("invalid right_click step".into());
        }
        if let Some(t) = step.get("type").and_then(Value::as_str) {
            macos::type_text(pid, t, hid);
            return Ok(());
        }
        if let Some(k) = step.get("key").and_then(Value::as_str) {
            macos::press_key(pid, k, hid);
            return Ok(());
        }
        if let Some(v) = step.get("scroll") {
            let direction = v.get("direction").and_then(Value::as_str).unwrap_or("down");
            let pages = v.get("pages").and_then(Value::as_f64).unwrap_or(1.0);
            macos::scroll(pid, direction, pages, hid);
            return Ok(());
        }
        if let Some(v) = step.get("wait") {
            return self.wait(v);
        }
        Err(format!("unknown step: {step}"))
    }

    fn wait(&mut self, v: &Value) -> Result<(), String> {
        if let Some(ms) = v.as_u64() {
            std::thread::sleep(Duration::from_millis(ms));
            return Ok(());
        }
        if let Some(ms) = v.get("ms").and_then(Value::as_u64) {
            std::thread::sleep(Duration::from_millis(ms));
            return Ok(());
        }
        let until = match v.get("until") {
            Some(u) => u,
            None => return Err("wait needs ms or until".into()),
        };
        let timeout_ms = v
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(10_000);
        let started = Instant::now();
        if let Some(text) = until.get("ax_contains").and_then(Value::as_str) {
            let app = v.get("app").and_then(Value::as_str).unwrap_or("");
            while started.elapsed().as_millis() < timeout_ms as u128 {
                if let Some(pid) = macos::resolve_pid(app) {
                    if let Ok(tree) = self.build_tree(app, pid) {
                        if tree.ax_text.contains(text) {
                            return Ok(());
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            return Err(format!("wait ax_contains {text:?} timed out"));
        }
        if let Some(text) = until.get("ax_absent").and_then(Value::as_str) {
            let app = v.get("app").and_then(Value::as_str).unwrap_or("");
            while started.elapsed().as_millis() < timeout_ms as u128 {
                if let Some(pid) = macos::resolve_pid(app) {
                    if let Ok(tree) = self.build_tree(app, pid) {
                        if !tree.ax_text.contains(text) {
                            return Ok(());
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            return Err(format!("wait ax_absent {text:?} timed out"));
        }
        if until.get("screen_changed").is_some() {
            let before = macos::capture_screen_png().ok();
            while started.elapsed().as_millis() < timeout_ms as u128 {
                if let Ok(now) = macos::capture_screen_png() {
                    if before.as_ref().map(|b| *b != now).unwrap_or(true) {
                        return Ok(());
                    }
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            return Err("wait screen_changed timed out".into());
        }
        Err("unsupported wait condition".into())
    }

    pub fn act(&mut self, app: &str, steps: &[Value], dry_run: bool, confirm: bool) -> Value {
        let pid = match macos::resolve_pid(app) {
            Some(p) => p,
            None => return json!({"ok": false, "error": format!("app not running: {app}")}),
        };
        let hid = self.use_hid(app);
        // If the caller jumped straight to `act` with target-based steps (no
        // prior `observe`), build the accessibility tree once so label
        // matching works. This keeps the common "act with a target" path to a
        // single MCP call.
        if !self.cache.contains_key(app) && steps.iter().any(step_needs_labels) {
            if let Ok(tree) = self.build_tree(app, pid) {
                self.cache.insert(app.to_string(), tree.elements);
            }
        }
        if !dry_run && hid {
            macos::activate(pid);
            std::thread::sleep(Duration::from_millis(80));
        }
        let mut results: Vec<Value> = Vec::new();
        for (i, step) in steps.iter().enumerate() {
            match policy::evaluate(app, step, &self.cfg.policy) {
                Verdict::Deny(reason) => {
                    results.push(
                        json!({"step": i, "ok": false, "error": format!("denied: {reason}")}),
                    );
                    break;
                }
                Verdict::Confirm(reason) if !confirm => {
                    results.push(json!({"step": i, "ok": false, "error": format!("needs_confirmation: {reason}")}));
                    break;
                }
                _ => {}
            }
            if dry_run {
                results.push(json!({"step": i, "ok": true, "dry_run": true, "plan": step}));
                continue;
            }
            let started = Instant::now();
            match self.run_step(app, pid, step, hid) {
                Ok(()) => results.push(json!({
                    "step": i,
                    "ok": true,
                    "ms": started.elapsed().as_millis() as u64
                })),
                Err(e) => {
                    results.push(json!({"step": i, "ok": false, "error": e}));
                    break;
                }
            }
        }
        let all_ok = results
            .iter()
            .all(|r| r.get("ok").and_then(Value::as_bool).unwrap_or(false));
        json!({ "ok": all_ok, "results": results })
    }

    /// L1 label match, then L2 local vision grounding.
    pub fn locate(&self, app: &str, target: &str) -> Value {
        let pid = match macos::resolve_pid(app) {
            Some(p) => p,
            None => return json!({"found": false, "error": format!("app not running: {app}")}),
        };
        let tree = match self.build_tree(app, pid) {
            Ok(t) => t,
            Err(e) => return json!({"found": false, "error": e}),
        };
        let labels: Vec<Label> = tree
            .elements
            .iter()
            .enumerate()
            .map(|(i, e)| e.to_label(i))
            .collect();
        if let Some((label, score)) =
            router::match_label(target, &labels, self.cfg.router.label_min_score)
        {
            let (x, y) = label.center();
            return json!({
                "found": true, "x": x, "y": y, "box": [label.x, label.y, label.w, label.h],
                "via": "ax", "confidence": score, "index": label.index
            });
        }
        if let Ok(png) = macos::capture_screen_png() {
            if let Some(r) = decider::vision_locate(&png, target, &self.cfg.model) {
                if r.found && r.confidence >= self.cfg.router.vision_min_confidence {
                    let (w, h) = macos::main_display_points();
                    return json!({
                        "found": true,
                        "x": r.x / 1000.0 * w,
                        "y": r.y / 1000.0 * h,
                        "via": "vision",
                        "confidence": r.confidence
                    });
                }
            }
        }
        json!({ "found": false })
    }

    /// Single-intent task loop: observe, route (L0/L1), act, return.
    /// Complex goals come back as `needs_planner` for the MCP caller.
    pub fn run_task(&mut self, app: &str, goal: &str, max_steps: u32) -> Value {
        let steps_budget = max_steps.min(self.cfg.router.max_steps).max(1);
        let Some(cmd) = router::parse_command(goal) else {
            return json!({"outcome": "needs_planner", "reason": "no deterministic route; ask the caller to plan"});
        };
        let _ = steps_budget;
        match cmd {
            L0Command::Open(target) => {
                let ok = if target.contains("://") || target.starts_with("www.") {
                    macos::open_url(&target)
                } else {
                    macos::open_app(&target)
                };
                if ok {
                    json!({"outcome": "done", "steps": [{"open": target}]})
                } else {
                    json!({"outcome": "error", "error": format!("could not open {target}")})
                }
            }
            L0Command::Wait { ms } => {
                std::thread::sleep(Duration::from_millis(ms));
                json!({"outcome": "done", "steps": [{"wait_ms": ms}]})
            }
            other => {
                let step = match other {
                    L0Command::ClickLabel(t) => json!({"click": {"target": t}}),
                    L0Command::Key(k) => json!({"key": k}),
                    L0Command::Type(t) => json!({"type": t}),
                    L0Command::Scroll { direction, pages } => {
                        json!({"scroll": {"direction": direction, "pages": pages}})
                    }
                    _ => unreachable!(),
                };
                let res = self.act(app, &[step], false, false);
                let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
                if ok {
                    json!({"outcome": "done", "result": res})
                } else {
                    json!({"outcome": "blocked", "result": res})
                }
            }
        }
    }

    pub fn status(&self) -> Value {
        json!({
            "version": crate::VERSION,
            "permissions": {
                "accessibility": macos::ax_trusted(),
                "screen_recording": macos::screen_capture_allowed()
            },
            "model": {
                "base_url": self.cfg.model.base_url,
                "vision_model": self.cfg.model.vision_model
            },
            "config_path": crate::config::config_path().display().to_string(),
            "cached_apps": self.cache.keys().cloned().collect::<Vec<_>>(),
            "stopped": self.stopped,
        })
    }
}
