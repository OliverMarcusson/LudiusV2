//! Lab infrastructure: the Infra page's status (desktops, VMs, host resources, add-ons) and its changes, all
//! through the lab script named by `CONSOLE_INFRA_SCRIPT` (argv only, no shell). Without it the page is read-only
//! and empty. One infra job at a time, never beside a run or a company job (`Controller::begin_infra_job`).

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::{App, now_ms, origin_ok, problem};

const LOG_LIMIT: usize = 300;
const STATUS_TTL: Duration = Duration::from_secs(5);
const STATUS_TIMEOUT: Duration = Duration::from_secs(30);
const SERVER_VMID: u32 = 110;
const DESKTOP_VMIDS: std::ops::RangeInclusive<u32> = 121..=199;
const FEATURES: [&str; 3] = ["chat", "intranet", "share"];

static SCRIPT: LazyLock<Option<PathBuf>> =
    LazyLock::new(|| std::env::var("CONSOLE_INFRA_SCRIPT").ok().filter(|v| !v.is_empty()).map(PathBuf::from));
static USER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9]{1,19}$").unwrap());
static STATUS: LazyLock<Mutex<Option<(Instant, Value)>>> = LazyLock::new(|| Mutex::new(None));

#[derive(Default)]
struct JobState {
    active: bool,
    kind: String,
    target: Option<String>,
    started_at: Option<i64>,
    ended_at: Option<i64>,
    exit_code: Option<i32>,
    error: Option<String>,
    /// The last stdout line that parsed as JSON (the script's `--json` result).
    result: Option<Value>,
    last_stderr: Option<String>,
    logs: VecDeque<String>,
}

#[derive(Clone, Default)]
pub struct Jobs(Arc<Mutex<JobState>>);

impl Jobs {
    pub fn is_active(&self) -> bool {
        self.0.lock().unwrap().active
    }

    /// Claims the single job slot; false if a job already holds it.
    pub fn claim(&self) -> bool {
        !std::mem::replace(&mut self.0.lock().unwrap().active, true)
    }

    pub fn release(&self) {
        self.0.lock().unwrap().active = false;
    }

    fn push(&self, line: String, stdout: bool) {
        let mut st = self.0.lock().unwrap();
        if stdout {
            if let Ok(v) = serde_json::from_str::<Value>(line.trim())
                && v.is_object()
            {
                st.result = Some(v);
            }
        } else if !line.trim().is_empty() {
            st.last_stderr = Some(line.clone());
        }
        if st.logs.len() >= LOG_LIMIT {
            st.logs.pop_front();
        }
        st.logs.push_back(line);
    }

    fn snapshot(&self, enabled: bool) -> Value {
        let st = self.0.lock().unwrap();
        json!({
            "enabled": enabled,
            "active": st.active,
            "kind": if st.kind.is_empty() { Value::Null } else { json!(st.kind) },
            "target": st.target,
            "startedAt": st.started_at,
            "endedAt": st.ended_at,
            "exitCode": st.exit_code,
            "error": st.error,
            "result": st.result,
            "logs": st.logs.iter().cloned().collect::<Vec<_>>(),
        })
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/infra", get(status))
        .route("/infra/job", get(job))
        .route("/infra/desktop/add", post(desktop_add))
        .route("/infra/desktop/remove", post(desktop_remove))
        .route("/infra/vm/start", post(|s, h, j| vm(s, h, j, "start")))
        .route("/infra/vm/stop", post(|s, h, j| vm(s, h, j, "stop")))
        .route("/infra/vm/restart", post(|s, h, j| vm(s, h, j, "restart")))
        .route("/infra/feature", post(feature))
}

// --- validation and argv -----------------------------------------------------------------------

#[derive(Deserialize)]
pub struct AddRequest {
    pub user: String,
    #[serde(default)]
    pub vmid: Option<u32>,
}

#[derive(Deserialize)]
pub struct VmRequest {
    pub vmid: u32,
}

#[derive(Deserialize)]
pub struct FeatureRequest {
    pub name: String,
    pub enabled: bool,
}

pub fn build_add(req: &AddRequest) -> Result<Vec<String>, String> {
    if !USER_RE.is_match(&req.user) {
        return Err("Invalid user name".into());
    }
    let mut args = vec!["desktop".into(), "add".into(), "--user".into(), req.user.clone()];
    if let Some(id) = req.vmid {
        if !DESKTOP_VMIDS.contains(&id) {
            return Err(format!("Desktop vmids are {}-{}", DESKTOP_VMIDS.start(), DESKTOP_VMIDS.end()));
        }
        args.extend(["--vmid".into(), id.to_string()]);
    }
    args.push("--json".into());
    Ok(args)
}

pub fn build_remove(req: &VmRequest) -> Result<Vec<String>, String> {
    if req.vmid == SERVER_VMID {
        return Err("The range server is never removed".into());
    }
    if !DESKTOP_VMIDS.contains(&req.vmid) {
        return Err("Not a desktop vmid".into());
    }
    Ok(vec!["desktop".into(), "remove".into(), "--vmid".into(), req.vmid.to_string(), "--json".into()])
}

pub fn build_vm(op: &str, req: &VmRequest) -> Result<Vec<String>, String> {
    if !["start", "stop", "restart"].contains(&op) {
        return Err("Unknown VM operation".into());
    }
    if req.vmid != SERVER_VMID && !DESKTOP_VMIDS.contains(&req.vmid) {
        return Err("Not a lab vmid".into());
    }
    Ok(vec!["vm".into(), op.into(), "--vmid".into(), req.vmid.to_string(), "--json".into()])
}

pub fn build_feature(req: &FeatureRequest) -> Result<Vec<String>, String> {
    if req.name == "mail" {
        return Err("Mail is required and cannot be switched off".into());
    }
    if !FEATURES.contains(&req.name.as_str()) {
        return Err("Unknown feature".into());
    }
    let op = if req.enabled { "enable" } else { "disable" };
    Ok(vec!["feature".into(), op.into(), req.name.clone(), "--json".into()])
}

// --- handlers ----------------------------------------------------------------------------------

fn enabled(app: &App) -> bool {
    SCRIPT.is_some() && app.runs.enabled()
}

/// `status --json`, cached for a few seconds: it samples CPU and asks every VM's QMP socket.
async fn status(State(app): State<App>) -> Response {
    let Some(script) = SCRIPT.as_ref() else {
        return Json(json!({ "configured": false, "enabled": false, "status": null, "error": null })).into_response();
    };
    let cached = STATUS.lock().unwrap().as_ref().filter(|(at, _)| at.elapsed() < STATUS_TTL).map(|(_, v)| v.clone());
    let (status, error) = match cached {
        Some(v) => (v, None),
        None => match read_status(&app, script).await {
            Ok(v) => {
                *STATUS.lock().unwrap() = Some((Instant::now(), v.clone()));
                (v, None)
            }
            Err(e) => (Value::Null, Some(e)),
        },
    };
    Json(json!({ "configured": true, "enabled": enabled(&app), "status": status, "error": error })).into_response()
}

pub fn script_command(script: &std::path::Path) -> Command {
    #[cfg(windows)]
    let cmd = if script.extension().is_some_and(|e| e == "ps1") {
        let mut ps = Command::new("pwsh.exe");
        ps.args(["-NoProfile", "-NonInteractive", "-File"]).arg(script);
        ps.creation_flags(0x08000000);
        ps
    } else {
        Command::new(script)
    };
    #[cfg(not(windows))]
    let cmd = Command::new(script);
    cmd
}

async fn read_status(app: &App, script: &PathBuf) -> Result<Value, String> {
    let mut cmd = script_command(script);
    cmd.args(["status", "--json"]).stdin(Stdio::null()).kill_on_drop(true);
    env(app, &mut cmd);
    let out = tokio::time::timeout(STATUS_TIMEOUT, cmd.output())
        .await
        .map_err(|_| "lab status timed out".to_string())?
        .map_err(|e| format!("Failed to run {}: {e}", script.display()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("lab status failed: {}", err.lines().last().unwrap_or("").trim()));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("lab status is not JSON: {e}"))
}

fn env(app: &App, cmd: &mut Command) {
    // the script and the console must agree on where the catalogue and the range live
    cmd.env("LUDIUS_COMPANIES", &app.cfg.companies)
        .env("LUDIUS_RUNS", &app.cfg.runs)
        .env("LUDIUS_PERSONAS", &app.cfg.personas)
        .env("PYTHONUNBUFFERED", "1");
}

async fn job(State(app): State<App>) -> Response {
    Json(app.runs.infra.snapshot(enabled(&app))).into_response()
}

fn gate(app: &App, headers: &HeaderMap) -> Result<PathBuf, Response> {
    if !origin_ok(app, headers) {
        return Err(problem(StatusCode::FORBIDDEN, "Cross-origin request refused"));
    }
    if !app.runs.enabled() {
        return Err(problem(StatusCode::FORBIDDEN, "Infra changes are disabled on this read-only console"));
    }
    SCRIPT
        .clone()
        .ok_or_else(|| problem(StatusCode::FORBIDDEN, "Infra changes need CONSOLE_INFRA_SCRIPT on the console"))
}

fn start(app: &App, headers: &HeaderMap, kind: &str, target: String, args: Result<Vec<String>, String>) -> Response {
    let script = match gate(app, headers) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let args = match args {
        Ok(a) => a,
        Err(e) => return problem(StatusCode::BAD_REQUEST, &e),
    };
    if let Err(why) = app.runs.begin_infra_job() {
        return problem(StatusCode::CONFLICT, &why);
    }
    let mut cmd = script_command(&script);
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    env(app, &mut cmd);
    // VMs the script starts detach into their own session, so they outlive this group
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            app.runs.infra.release();
            return problem(StatusCode::INTERNAL_SERVER_ERROR, &format!("Failed to start {}: {e}", script.display()));
        }
    };
    {
        let mut st = app.runs.infra.0.lock().unwrap();
        *st = JobState { active: true, kind: kind.into(), target: Some(target), started_at: Some(now_ms()), ..Default::default() };
        st.logs.push_back(format!("$ {} {}", script.display(), args.join(" ")));
    }
    let jobs = app.runs.infra.clone();
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    tokio::spawn(async move {
        let out_jobs = jobs.clone();
        let out = tokio::spawn(async move {
            if let Some(s) = stdout {
                let mut lines = BufReader::new(s).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    out_jobs.push(line, true);
                }
            }
        });
        let err_jobs = jobs.clone();
        let err = tokio::spawn(async move {
            if let Some(s) = stderr {
                let mut lines = BufReader::new(s).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    err_jobs.push(line, false);
                }
            }
        });
        let wait = child.wait().await;
        let _ = out.await;
        let _ = err.await;
        *STATUS.lock().unwrap() = None;
        let mut st = jobs.0.lock().unwrap();
        st.active = false;
        st.ended_at = Some(now_ms());
        match wait {
            Ok(status) => {
                let code = status.code().unwrap_or(-1);
                st.exit_code = Some(code);
                if code != 0 {
                    let tail = st.last_stderr.as_deref().map(|l| format!(": {l}")).unwrap_or_default();
                    st.error = Some(format!("{} exited with code {code}{tail}", st.kind));
                }
            }
            Err(e) => {
                st.exit_code = Some(-1);
                st.error = Some(format!("Failed waiting on process: {e}"));
            }
        }
    });
    (StatusCode::ACCEPTED, Json(app.runs.infra.snapshot(true))).into_response()
}

async fn desktop_add(State(app): State<App>, headers: HeaderMap, Json(req): Json<AddRequest>) -> Response {
    start(&app, &headers, "desktop add", req.user.clone(), build_add(&req))
}

async fn desktop_remove(State(app): State<App>, headers: HeaderMap, Json(req): Json<VmRequest>) -> Response {
    start(&app, &headers, "desktop remove", req.vmid.to_string(), build_remove(&req))
}

async fn vm(State(app): State<App>, headers: HeaderMap, Json(req): Json<VmRequest>, op: &'static str) -> Response {
    start(&app, &headers, &format!("vm {op}"), req.vmid.to_string(), build_vm(op, &req))
}

async fn feature(State(app): State<App>, headers: HeaderMap, Json(req): Json<FeatureRequest>) -> Response {
    start(&app, &headers, "feature", req.name.clone(), build_feature(&req))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_desktop_argv_and_rejects_bad_input() {
        let add = |user: &str, vmid| build_add(&AddRequest { user: user.into(), vmid });
        assert_eq!(add("hwallin", None).unwrap(), ["desktop", "add", "--user", "hwallin", "--json"]);
        assert_eq!(add("hwallin", Some(123)).unwrap(), ["desktop", "add", "--user", "hwallin", "--vmid", "123", "--json"]);
        for bad in ["", "H", "-rf", "a b", "x;rm", "abcdefghijklmnopqrstu"] {
            assert!(add(bad, None).is_err(), "{bad}");
        }
        assert!(add("hwallin", Some(110)).is_err());
        assert!(add("hwallin", Some(200)).is_err());

        let rm = |vmid| build_remove(&VmRequest { vmid });
        assert_eq!(rm(122).unwrap(), ["desktop", "remove", "--vmid", "122", "--json"]);
        assert!(rm(110).unwrap_err().contains("range server"));
        assert!(rm(120).is_err() && rm(0).is_err());
    }

    #[test]
    fn builds_vm_and_feature_argv() {
        let vm = |op, vmid| build_vm(op, &VmRequest { vmid });
        assert_eq!(vm("restart", 110).unwrap(), ["vm", "restart", "--vmid", "110", "--json"]);
        assert_eq!(vm("start", 121).unwrap(), ["vm", "start", "--vmid", "121", "--json"]);
        assert!(vm("destroy", 121).is_err() && vm("stop", 111).is_err());

        let f = |name: &str, enabled| build_feature(&FeatureRequest { name: name.into(), enabled });
        assert_eq!(f("chat", false).unwrap(), ["feature", "disable", "chat", "--json"]);
        assert_eq!(f("share", true).unwrap(), ["feature", "enable", "share", "--json"]);
        assert!(f("mail", false).unwrap_err().contains("required"));
        assert!(f("--help", true).is_err());
    }

    #[test]
    fn one_job_slot_and_json_result() {
        let j = Jobs::default();
        assert!(j.claim() && !j.claim() && j.is_active());
        j.push("[plan] text".into(), true);
        j.push(r#"{"ok": true, "vmid": 123}"#.into(), true);
        j.push("lab-infra: ERROR: busy".into(), false);
        let s = j.snapshot(true);
        assert_eq!(s["result"]["vmid"], 123);
        assert_eq!(s["logs"].as_array().unwrap().len(), 3);
        j.release();
        assert!(!j.is_active());
    }
}
