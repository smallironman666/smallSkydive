//! The observation cache + step executor shared by the MCP tools.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Value};

use crate::config::Config;
use crate::decider::{self, PlanAction};
use crate::macos;
use crate::policy::{self, Verdict};
use crate::protocol::{Label, Observation};
use crate::router::{self, L0Command};
use crate::stream::FrameStream;
use crate::trace::Tracer;

pub struct Backend {
    pub cfg: Config,
    /// Retained AX element lists from the most recent `observe` of each app.
    cache: HashMap<String, Vec<macos::AxElement>>,
    stopped: bool,
    /// Active trace of the current `run_task` (when `traces.enabled`).
    tracer: Option<Tracer>,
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

fn compact_labels(labels: &[Label]) -> String {
    let mut out = String::new();
    let mut n = 0;
    for label in labels {
        let name = label.name();
        if name.is_empty() || !label.enabled {
            continue;
        }
        out.push_str(&format!(
            "{}|{}|{}|{:.0},{:.0},{:.0},{:.0}\n",
            label.index,
            label.role,
            name.replace('\n', " "),
            label.x,
            label.y,
            label.w,
            label.h
        ));
        n += 1;
        if n >= 150 {
            break;
        }
    }
    out
}

fn plan_to_step(action: &PlanAction) -> Value {
    match action {
        PlanAction::ClickIndex(i) => json!({"click": i}),
        PlanAction::ClickXY { x, y } => json!({"click": [x, y]}),
        PlanAction::Type { text } => json!({"type": text}),
        PlanAction::Key { keys } => json!({"key": keys}),
        PlanAction::Scroll { direction, pages } => {
            json!({"scroll": {"direction": direction, "pages": pages}})
        }
        PlanAction::Wait { ms } => json!({"wait": {"ms": ms}}),
        PlanAction::Done { .. } => json!({"wait": {"ms": 0}}),
    }
}

impl Backend {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            cache: HashMap::new(),
            stopped: false,
            tracer: None,
        }
    }

    /// Append an event to the active trace, if any.
    fn trace_record(&mut self, event: &str, fields: Value) {
        if let Some(t) = self.tracer.as_mut() {
            t.record(event, fields);
        }
    }

    /// Save a screenshot next to the active trace and return its file name.
    fn trace_frame(&mut self, ext: &str, bytes: &[u8]) -> Option<String> {
        self.tracer.as_mut().and_then(|t| t.save_frame(ext, bytes))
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
            let before = macos::capture_screen_jpg().ok();
            while started.elapsed().as_millis() < timeout_ms as u128 {
                if let Ok(now) = macos::capture_screen_jpg() {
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
            let verdict = policy::evaluate(app, step, &self.cfg.policy);
            let (verdict_name, verdict_reason) = match &verdict {
                Verdict::Allow => ("allow", Value::Null),
                Verdict::Confirm(reason) => ("confirm", json!(reason)),
                Verdict::Deny(reason) => ("deny", json!(reason)),
            };
            self.trace_record(
                "safety.check",
                json!({
                    "step": i,
                    "step_json": step,
                    "verdict": verdict_name,
                    "reason": verdict_reason,
                    "dry_run": dry_run
                }),
            );
            match verdict {
                Verdict::Deny(reason) => {
                    let error = format!("denied: {reason}");
                    self.trace_record(
                        "action.execute",
                        json!({"step": i, "ok": false, "error": error}),
                    );
                    results.push(json!({"step": i, "ok": false, "error": error}));
                    break;
                }
                Verdict::Confirm(reason) if !confirm => {
                    let error = format!("needs_confirmation: {reason}");
                    self.trace_record(
                        "action.execute",
                        json!({"step": i, "ok": false, "error": error}),
                    );
                    results.push(json!({"step": i, "ok": false, "error": error}));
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
                Ok(()) => {
                    let ms = started.elapsed().as_millis() as u64;
                    self.trace_record(
                        "action.execute",
                        json!({"step": i, "ok": true, "ms": ms}),
                    );
                    results.push(json!({"step": i, "ok": true, "ms": ms}));
                }
                Err(e) => {
                    self.trace_record(
                        "action.execute",
                        json!({"step": i, "ok": false, "error": e}),
                    );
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
        if let Ok(png) = macos::capture_screen_jpg() {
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

    /// Single-intent task: records a local trace (when `traces.enabled`) and
    /// adds its path to the result as `trace`.
    pub fn run_task(&mut self, app: &str, goal: &str, max_steps: u32) -> Value {
        if self.cfg.traces.enabled {
            let dir = crate::trace::traces_dir(&self.cfg.traces);
            self.tracer = Tracer::create(&dir);
            if let Some(t) = self.tracer.as_mut() {
                t.record(
                    "task.start",
                    json!({"app": app, "goal": goal, "max_steps": max_steps}),
                );
            }
        }
        let mut out = self.run_task_inner(app, goal, max_steps);
        let outcome = out.get("outcome").cloned().unwrap_or(Value::Null);
        if let Some(t) = self.tracer.as_mut() {
            t.record("task.end", json!({"outcome": outcome}));
        }
        if let Some(t) = self.tracer.take() {
            if let Value::Object(map) = &mut out {
                map.insert("trace".into(), json!(t.path().display().to_string()));
            }
        }
        out
    }

    /// Single-intent task loop: observe, route (L0/L1), act, return.
    /// Complex goals come back as `needs_planner` for the MCP caller.
    fn run_task_inner(&mut self, app: &str, goal: &str, max_steps: u32) -> Value {
        let steps_budget = max_steps.min(self.cfg.router.max_steps).max(1);
        let Some(cmd) = router::parse_command(goal) else {
            self.trace_record("route", json!({"layer": "L3"}));
            return self.run_task_local(app, goal, steps_budget);
        };
        self.trace_record("route", json!({"layer": "L0", "command": format!("{cmd:?}")}));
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
                    // A label that did not match may be a free-form goal like
                    // "click the Save button on the page" — fall back to L3.
                    let text = res.to_string();
                    if text.contains("no unique element matches") {
                        return self.run_task_local(app, goal, steps_budget);
                    }
                    json!({"outcome": "blocked", "result": res})
                }
            }
        }
    }

    /// L3: local multimodal loop — the model sees the screenshot + labels and
    /// picks one action per step until done / budget / blocked.
    fn run_task_local(&mut self, app: &str, goal: &str, max_steps: u32) -> Value {
        let Some(pid) = macos::resolve_pid(app) else {
            return json!({"outcome": "error", "error": format!("app not running: {app}")});
        };
        let deadline = Instant::now() + Duration::from_millis(self.cfg.router.max_budget_ms);
        let mut history: Vec<Value> = Vec::new();
        for step in 0..max_steps {
            if Instant::now() >= deadline {
                return json!({"outcome": "max_steps", "reason": "budget", "steps": history});
            }
            let tree = match self.build_tree(app, pid) {
                Ok(t) => t,
                Err(e) => return json!({"outcome": "error", "error": e}),
            };
            let window = serde_json::to_value(&tree.window).unwrap_or(Value::Null);
            let labels: Vec<Label> = tree
                .elements
                .iter()
                .enumerate()
                .map(|(i, e)| e.to_label(i))
                .collect();
            let labels_text = compact_labels(&labels);
            self.cache.insert(app.to_string(), tree.elements);
            self.trace_record(
                "observe",
                json!({
                    "step": step,
                    "pid": pid,
                    "window": window,
                    "labels": labels.len(),
                    "labels_text": labels_text.clone()
                }),
            );
            let png = match macos::capture_screen_jpg() {
                Ok(p) => p,
                Err(e) => return json!({"outcome": "error", "error": e}),
            };
            let frame = self.trace_frame("jpg", &png);
            self.trace_record(
                "screen.capture",
                json!({"step": step, "bytes": png.len(), "frame": frame}),
            );
            let reply = decider::plan_next(&png, goal, &labels_text, &self.cfg.model);
            self.trace_record(
                "model.request",
                json!({
                    "step": step,
                    "model": self.cfg.model.vision_model,
                    "base_url": self.cfg.model.base_url,
                    "prompt": reply.prompt,
                    "image_bytes": png.len()
                }),
            );
            self.trace_record(
                "model.response",
                json!({
                    "step": step,
                    "duration_ms": reply.duration_ms,
                    "content": reply.content
                }),
            );
            self.trace_record(
                "action.parse",
                json!({
                    "step": step,
                    "action": reply.action.as_ref().map(|a| a.to_json())
                }),
            );
            let action = match reply.action {
                Some(a) => a,
                None => {
                    return json!({
                        "outcome": "needs_planner",
                        "reason": "local model returned no action (is the model pulled and Ollama running?)",
                        "steps": history
                    })
                }
            };
            // Dual check: a second model call reviews the proposed action and
            // can only veto it (it never proposes a different action).
            if self.cfg.router.dual_check
                && !matches!(&action, PlanAction::Done { .. } | PlanAction::Wait { .. })
            {
                let check_started = Instant::now();
                let check =
                    decider::check_action(&png, goal, &labels_text, &action, &self.cfg.model);
                self.trace_record(
                    "dual.check",
                    json!({
                        "step": step,
                        "action": action.to_json(),
                        "approved": check.as_ref().map(|c| c.approve),
                        "reason": check.as_ref().map(|c| c.reason.clone()),
                        "content": check.as_ref().map(|c| c.content.clone()),
                        "ms": check_started.elapsed().as_millis() as u64
                    }),
                );
                match check {
                    Some(c) if c.approve => {}
                    Some(c) => {
                        return json!({
                            "outcome": "blocked",
                            "reason": format!("dual check vetoed the action: {}", c.reason),
                            "steps": history
                        })
                    }
                    None => {
                        return json!({
                            "outcome": "blocked",
                            "reason": "dual check returned no verdict",
                            "steps": history
                        })
                    }
                }
            }
            match action {
                PlanAction::Done { reason } => {
                    return json!({"outcome": "done", "reason": reason, "steps": history});
                }
                other => {
                    let step_json = plan_to_step(&other);
                    history.push(step_json.clone());
                    let res = self.act(app, &[step_json], false, false);
                    let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
                    if !ok {
                        return json!({"outcome": "blocked", "step": step, "result": res, "steps": history});
                    }
                    // Let the screen settle for up to 1.5 s (timeout ignored).
                    let verify_started = Instant::now();
                    let changed = self
                        .wait(&json!({"until": {"screen_changed": true}, "timeout_ms": 1500}))
                        .is_ok();
                    self.trace_record(
                        "screen.verify",
                        json!({
                            "step": step,
                            "changed": changed,
                            "ms": verify_started.elapsed().as_millis() as u64
                        }),
                    );
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        json!({"outcome": "max_steps", "steps": history})
    }

    /// Change-gated screen stream over a fixed window: returns sample and
    /// change counts. Useful to see whether the screen is still / loading.
    pub fn watch(&mut self, duration_ms: u64, interval_ms: u64) -> Value {
        let dur = duration_ms.clamp(100, 15_000);
        let start = Instant::now();
        let stream = FrameStream::start(interval_ms);
        let mut last_seq = 0u64;
        let mut events: Vec<Value> = Vec::new();
        while start.elapsed().as_millis() < dur as u128 {
            if let Some(seq) = stream.wait_change(last_seq, Duration::from_millis(100)) {
                if last_seq == 0 {
                    last_seq = seq; // first frame is the baseline
                } else {
                    last_seq = seq;
                    events.push(json!({"seq": seq, "at_ms": start.elapsed().as_millis() as u64}));
                    if events.len() >= 50 {
                        break;
                    }
                }
            }
        }
        let (seq, samples, changes) = stream.snapshot();
        json!({
            "duration_ms": dur,
            "interval_ms": stream.interval_ms(),
            "samples": samples,
            "changes": changes,
            "seq": seq,
            "events": events
        })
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
            "traces": {
                "enabled": self.cfg.traces.enabled,
                "dir": crate::trace::traces_dir(&self.cfg.traces).display().to_string()
            },
            "config_path": crate::config::config_path().display().to_string(),
            "cached_apps": self.cache.keys().cloned().collect::<Vec<_>>(),
            "stopped": self.stopped,
        })
    }
}
