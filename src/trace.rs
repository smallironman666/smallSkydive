//! Local JSONL traces: one trace per `run_task`.
//!
//! Each line is one event object with `ts_ms` and `event` plus event fields
//! (`task.start`, `observe`, `screen.capture`, `model.request`,
//! `model.response`, `action.parse`, `safety.check`, `action.execute`,
//! `screen.verify`, `task.end`). Screenshots are written next to the trace as
//! `<trace-id>-frame-NNN.jpg` and referenced by name, so the JSONL stays
//! small and diff-readable.

use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::{self, TracesConfig};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Directory for trace files: `traces.dir` from the config, or
/// `~/Library/Application Support/smallskydive/traces` by default.
pub fn traces_dir(cfg: &TracesConfig) -> PathBuf {
    match cfg.dir.as_deref() {
        Some(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        _ => config::home_dir()
            .join("Library")
            .join("Application Support")
            .join("smallskydive")
            .join("traces"),
    }
}

pub struct Tracer {
    id: String,
    path: PathBuf,
    writer: BufWriter<File>,
    frames: u32,
}

impl Tracer {
    /// Create a new trace file `<dir>/<trace-id>.jsonl`. Returns `None` when
    /// the directory or file cannot be created (tracing is best effort and
    /// never blocks a task).
    pub fn create(dir: &Path) -> Option<Tracer> {
        fs::create_dir_all(dir).ok()?;
        let ms = now_ms();
        let mut id = format!("trace-{ms}");
        let mut path = dir.join(format!("{id}.jsonl"));
        // Two traces in the same millisecond: add a suffix.
        let mut n = 1;
        while path.exists() {
            n += 1;
            id = format!("trace-{ms}-{n}");
            path = dir.join(format!("{id}.jsonl"));
        }
        let file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(&path)
            .ok()?;
        Some(Tracer {
            id,
            path,
            writer: BufWriter::new(file),
            frames: 0,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one event line. `fields` should be a JSON object; any other
    /// value is wrapped as `{"value": ...}`.
    pub fn record(&mut self, event: &str, fields: Value) {
        let mut obj = match fields {
            Value::Object(map) => map,
            other => {
                let mut map = serde_json::Map::new();
                map.insert("value".into(), other);
                map
            }
        };
        obj.insert("ts_ms".into(), json!(now_ms()));
        obj.insert("event".into(), json!(event));
        let line = Value::Object(obj).to_string();
        let _ = self.writer.write_all(line.as_bytes());
        let _ = self.writer.write_all(b"\n");
        let _ = self.writer.flush();
    }

    /// Save a screenshot next to the trace and return its file name.
    pub fn save_frame(&mut self, ext: &str, bytes: &[u8]) -> Option<String> {
        let dir = self.path.parent()?;
        self.frames += 1;
        let name = format!("{}-frame-{:03}.{}", self.id, self.frames, ext);
        fs::write(dir.join(&name), bytes).ok()?;
        Some(name)
    }
}

/// Read a trace file into a list of event values.
pub fn read_events(path: &Path) -> Result<Vec<Value>, String> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("read trace {}: {e}", path.display()))?;
    let mut events = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(line)
            .map_err(|e| format!("{}:{}: invalid JSON: {e}", path.display(), n + 1))?;
        events.push(v);
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "smallskydive-trace-test-{}-{}-{}",
            tag,
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn records_events_and_frames() {
        let dir = temp_dir("record");
        let mut t = Tracer::create(&dir).unwrap();
        t.record("task.start", json!({"app": "com.example.App", "goal": "g"}));
        let frame = t.save_frame("jpg", b"fake-jpeg").unwrap();
        assert!(frame.ends_with(".jpg"));
        assert!(dir.join(&frame).exists());
        t.record("task.end", json!({"outcome": "done"}));
        let events = read_events(t.path()).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["event"], "task.start");
        assert_eq!(events[0]["app"], "com.example.App");
        assert!(events[0]["ts_ms"].as_u64().is_some());
        assert_eq!(events[1]["event"], "task.end");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn defaults_to_local_share_dir() {
        let cfg = TracesConfig::default();
        let dir = traces_dir(&cfg);
        assert!(dir.ends_with("smallskydive/traces"));
        let custom = TracesConfig {
            enabled: true,
            dir: Some("/tmp/custom-traces".into()),
        };
        assert_eq!(traces_dir(&custom), PathBuf::from("/tmp/custom-traces"));
    }
}