//! Live per-persona progress during planning and day preparation, read by ludius-console (`/api/run`).
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Atomically write `$runs/range/stage-<user>.json` so the console shows live planning/prep sub-steps.
/// Best-effort: progress reporting never fails the run.
pub fn write(runs: &Path, user: &str, phase: &str, stage: &str, detail: &str, date: &str) {
    let dir = runs.join("range");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(format!("stage-{user}.json"));
    let tmp = dir.join(format!(".stage-{user}.{}.tmp", std::process::id()));
    let body = json!({
        "user": user,
        "phase": phase,
        "stage": stage,
        "detail": detail,
        "date": date,
        "at_ms": now_ms(),
    });
    if std::fs::write(&tmp, body.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}
