//! Opt-in run control API for ludius-console: start/stop warp, live or production runs and unwarp clocks.
//! Disabled by default (read-only console) unless `CONSOLE_RUN_SCRIPT` or `CONSOLE_RUN_CONTROL=1` is set.
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Datelike, Local, NaiveDate, Weekday};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::{App, companies, now_ms, origin_ok, problem};

const LOG_LIMIT: usize = 120;

static USER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9_]{1,32}$").unwrap());
static HHMM_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([01][0-9]|2[0-3]):[0-5][0-9]$").unwrap());
// IANA zone shape only; `ludius range up` parses the zone itself.
static TZ_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_+-]*(/[A-Za-z0-9_+-]+){0,2}$").unwrap());

#[derive(Clone, Debug)]
pub enum RunnerMode {
    Disabled,
    /// Custom launcher script: `<script> start --mode warp|live --clock compressed|realtime --start YYYY-MM-DD --days N --users a,b`,
    /// `<script> start --mode production --clock realtime --plan-at HH:MM --day-at HH:MM --timezone TZ [--today] --users a,b` / `<script> unwarp`.
    Script(PathBuf),
    /// Standard Proxmox range: `<ludius> range warp ...`, `<ludius> range up --today ...` (live) or
    /// `<ludius> range up --managed ...` (production) / `<ludius> range unwarp`.
    RangeWarp(PathBuf),
}

impl RunnerMode {
    pub fn from_env() -> Result<Self, String> {
        if let Ok(script) = std::env::var("CONSOLE_RUN_SCRIPT")
            && !script.trim().is_empty()
        {
            return Ok(Self::Script(PathBuf::from(script.trim())));
        }
        let enabled = std::env::var("CONSOLE_RUN_CONTROL")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
        if !enabled {
            return Ok(Self::Disabled);
        }
        Ok(Self::RangeWarp(default_bin()))
    }

    pub fn enabled(&self) -> bool {
        !matches!(self, Self::Disabled)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Script(_) => "script",
            Self::RangeWarp(_) => "range-warp",
        }
    }
}

/// `LUDIUS_BIN`, else the `ludius` next to this executable.
fn local_lab() -> bool {
    std::env::var("CONSOLE_HYPERV").as_deref() == Ok("1")
}

fn default_bin() -> PathBuf {
    std::env::var("LUDIUS_BIN")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("ludius"))))
        .unwrap_or_else(|| PathBuf::from("ludius"))
}

#[derive(Default)]
struct RunState {
    /// Active managed subprocess PID (also its process group leader on Unix).
    pid: Option<u32>,
    stop_pipe: Option<tokio::process::ChildStdin>,
    kind: String, // "warp" | "live" | "production" | "unwarp" | ""
    stopping: bool,
    started_at: Option<i64>,
    ended_at: Option<i64>,
    exit_code: Option<i32>,
    params: Option<Value>,
    error: Option<String>,
    logs: VecDeque<String>,
}

#[derive(Clone)]
pub struct Controller {
    mode: RunnerMode,
    state: Arc<Mutex<RunState>>,
    /// The console's single company job (catalogue changes). Locked only while holding `state`, never the reverse.
    pub company: companies::Jobs,
    /// The console's single infra job (lab desktops, VMs, add-ons). Same lock order as `company`.
    pub infra: crate::infra::Jobs,
}

impl Controller {
    pub fn new(mode: RunnerMode) -> Self {
        Self {
            mode,
            state: Arc::new(Mutex::new(RunState::default())),
            company: companies::Jobs::default(),
            infra: crate::infra::Jobs::default(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.mode.enabled()
    }

    /// The `ludius` binary the company CLI runs from (the run script mode has none of its own).
    pub fn ludius_bin(&self) -> PathBuf {
        match &self.mode {
            RunnerMode::RangeWarp(bin) => bin.clone(),
            _ => default_bin(),
        }
    }

    /// Claims the company job slot. Never beside another company job or a run starting; `idle_range` jobs
    /// (activate, remove) also need no console run active.
    pub fn begin_company_job(&self, idle_range: bool) -> Result<(), String> {
        let st = self.state.lock().unwrap();
        if idle_range && st.pid.is_some() {
            return Err("A run is active: stop it before activating or removing a company".into());
        }
        if self.infra.is_active() {
            return Err("An infra job is in progress: wait for it to finish".into());
        }
        if !self.company.claim() {
            return Err("A company job is already in progress".into());
        }
        Ok(())
    }

    /// Claims the infra job slot: the range changes, so no run, run start or company job may be active.
    pub fn begin_infra_job(&self) -> Result<(), String> {
        let st = self.state.lock().unwrap();
        if st.pid.is_some() {
            return Err("A run is active: stop it before changing the lab".into());
        }
        if self.company.is_active() {
            return Err("A company job is in progress: wait for it to finish".into());
        }
        if !self.infra.claim() {
            return Err("An infra job is already in progress".into());
        }
        Ok(())
    }

    /// Best-effort graceful stop of any active managed run (used on console shutdown).
    pub fn stop_if_running(&self) {
        let mut state = self.state.lock().unwrap();
        state.stop_pipe.take();
        let pid = state.pid;
        if let Some(pid) = pid {
            signal_group(pid, false);
        }
    }

    fn push_log(&self, line: String) {
        let mut st = self.state.lock().unwrap();
        if st.logs.len() >= LOG_LIMIT {
            st.logs.pop_front();
        }
        st.logs.push_back(line);
    }

    fn snapshot(&self) -> Value {
        let st = self.state.lock().unwrap();
        let active = st.pid.is_some();
        let today = Local::now().date_naive();
        json!({
            "enabled": self.mode.enabled(),
            "hyperv": local_lab(),
            "mode": self.mode.label(),
            "active": active,
            "kind": if st.kind.is_empty() { Value::Null } else { json!(st.kind) },
            "stopping": st.stopping,
            "startedAt": st.started_at,
            "endedAt": st.ended_at,
            "exitCode": st.exit_code,
            "params": st.params,
            "error": st.error,
            "today": today.format("%Y-%m-%d").to_string(),
            "defaultStart": next_weekday(today).format("%Y-%m-%d").to_string(),
            "logs": st.logs.iter().cloned().collect::<Vec<_>>(),
        })
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/runs/control", get(status))
        .route("/runs/start", post(start))
        .route("/runs/stop", post(stop))
        .route("/runs/unwarp", post(unwarp))
}

/// First weekday (Mon-Fri) strictly after `today`.
pub fn next_weekday(today: NaiveDate) -> NaiveDate {
    let mut d = today.succ_opt().unwrap_or(today);
    while matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
        d = d.succ_opt().unwrap_or(d);
    }
    d
}

pub fn known_personas(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut users: Vec<String> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "yaml"))
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(String::from))
        .filter(|u| USER_RE.is_match(u))
        .collect();
    users.sort();
    users
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRequest {
    /// "warp" | "live" | "production"; absent falls back to `warp` (older clients).
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default = "default_true")]
    pub warp: bool,
    #[serde(default = "default_clock")]
    pub clock: String,
    #[serde(default)]
    pub start: String,
    #[serde(default = "default_days")]
    pub days: usize,
    #[serde(default)]
    pub users: Vec<String>,
    #[serde(default = "default_social")]
    pub social: f64,
    #[serde(default = "default_true")]
    pub assist: bool,
    #[serde(default = "default_true")]
    pub visual: bool,
    #[serde(default = "default_true")]
    pub escalate: bool,
    #[serde(default = "default_true")]
    pub adaptive: bool,
    #[serde(default)]
    pub decision_cap: Option<u32>,
    #[serde(default)]
    pub llm_cap: Option<u32>,
    #[serde(default = "default_plan_at")]
    pub plan_at: String,
    #[serde(default = "default_day_at")]
    pub day_at: String,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    /// Production: also plan and play today instead of waiting for the first scheduled day.
    #[serde(default)]
    pub today: bool,
}

fn default_plan_at() -> String {
    "22:00".into()
}

fn default_day_at() -> String {
    "06:30".into()
}

fn default_timezone() -> String {
    "Europe/Stockholm".into()
}

fn default_true() -> bool {
    true
}

fn default_clock() -> String {
    "compressed".into()
}

fn default_days() -> usize {
    1
}

fn default_social() -> f64 {
    1.0
}

#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedRun {
    pub warp: bool,
    pub production: bool,
    pub clock: String,
    pub date: NaiveDate,
    pub days: usize,
    pub users: Vec<String>,
    pub social: f64,
    pub assist: bool,
    pub visual: bool,
    pub escalate: bool,
    pub adaptive: bool,
    pub decision_cap: Option<u32>,
    pub llm_cap: Option<u32>,
    pub plan_at: String,
    pub day_at: String,
    pub timezone: String,
    pub today: bool,
}

impl ValidatedRun {
    pub fn kind(&self) -> &'static str {
        if self.production {
            "production"
        } else if self.warp {
            "warp"
        } else {
            "live"
        }
    }
}

fn format_social(v: f64) -> String {
    let rounded = (v * 100.0).round() / 100.0;
    let s = format!("{rounded:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn validate_start(req: &StartRequest, available: &[String], today: NaiveDate) -> Result<ValidatedRun, String> {
    let mode = match req.mode.as_deref().map(str::trim) {
        None | Some("") => if req.warp { "warp" } else { "live" },
        Some(m @ ("warp" | "live" | "production")) => m,
        Some(m) => return Err(format!("Unknown run mode: {m:?}")),
    };
    let (warp, production) = (mode == "warp", mode == "production");
    let clock = req.clock.trim().to_ascii_lowercase();
    if clock != "compressed" && clock != "realtime" {
        return Err("Clock pacing must be compressed or realtime".into());
    }
    // Spec 7: delivery ranges are always aged in realtime.
    if production && clock != "realtime" {
        return Err("Production runs use realtime pacing".into());
    }
    let (plan_at, day_at, timezone) = (req.plan_at.trim().to_string(), req.day_at.trim().to_string(), req.timezone.trim().to_string());
    if production {
        if !HHMM_RE.is_match(&plan_at) || !HHMM_RE.is_match(&day_at) {
            return Err("Plan and day start times must be HH:MM".into());
        }
        if !TZ_RE.is_match(&timezone) {
            return Err("Time zone must be an IANA name such as Europe/Stockholm".into());
        }
    }

    let (date, days) = if warp {
        let date = NaiveDate::parse_from_str(req.start.trim(), "%Y-%m-%d").map_err(|_| "Start date must be YYYY-MM-DD".to_string())?;
        if date <= today {
            return Err("Warp is forward only: choose a date after today".into());
        }
        if !(1..=7).contains(&req.days) {
            return Err("Days must be between 1 and 7".into());
        }
        (date, req.days)
    } else {
        // Production starts from today's schedule; a start date only means something to warp and live.
        if !production && !req.start.trim().is_empty() {
            let parsed = NaiveDate::parse_from_str(req.start.trim(), "%Y-%m-%d").map_err(|_| "Start date must be YYYY-MM-DD".to_string())?;
            if parsed != today {
                return Err("Live (no-warp) mode runs today without jumping clocks".into());
            }
        }
        (today, 1)
    };

    if !req.social.is_finite() || !(0.0..=3.0).contains(&req.social) {
        return Err("Gossip level must be between 0 and 3".into());
    }
    let social = (req.social * 100.0).round() / 100.0;

    if let Some(cap) = req.decision_cap
        && !(10..=5000).contains(&cap)
    {
        return Err("Per-persona decision cap must be between 10 and 5000".into());
    }
    if let Some(cap) = req.llm_cap
        && !(5..=1000).contains(&cap)
    {
        return Err("Per-persona LLM cap must be between 5 and 1000".into());
    }

    let chosen: Vec<String> = if req.users.is_empty() {
        available.to_vec()
    } else {
        let mut dedup = Vec::new();
        for u in &req.users {
            let u = u.trim();
            if !USER_RE.is_match(u) {
                return Err(format!("Invalid persona id: {u:?}"));
            }
            if !available.is_empty() && !available.iter().any(|k| k == u) {
                return Err(format!("Unknown persona: {u}"));
            }
            if !dedup.iter().any(|x| x == u) {
                dedup.push(u.to_string());
            }
        }
        dedup
    };
    if chosen.is_empty() {
        return Err("Select at least one persona".into());
    }

    Ok(ValidatedRun {
        warp,
        production,
        clock,
        date,
        days,
        users: chosen,
        social,
        assist: req.assist,
        visual: req.visual,
        escalate: req.escalate,
        adaptive: req.adaptive,
        decision_cap: req.decision_cap,
        llm_cap: req.llm_cap,
        plan_at,
        day_at,
        timezone,
        today: production && req.today,
    })
}

fn lifetime_calls(runs_dir: &Path) -> (u32, u32) {
    let Ok(text) = std::fs::read_to_string(runs_dir.join("openrouter-calls.json")) else { return (0, 0) };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return (0, 0) };
    let dec = v.get("decision").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
    let llm = v.get("llm").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
    (dec, llm)
}

pub fn build_start_command(mode: &RunnerMode, run: &ValidatedRun, base_calls: (u32, u32)) -> Result<(PathBuf, Vec<String>, Vec<(String, String)>), String> {
    let date_s = run.date.format("%Y-%m-%d").to_string();
    let days_s = run.days.to_string();

    let mut envs = vec![
        ("LUDIUS_SOCIAL".into(), format_social(run.social)),
        ("LUDIUS_ASSIST".into(), if run.assist { "1".into() } else { "0".into() }),
        ("LUDIUS_VISUAL".into(), if run.visual { "decisions".into() } else { "0".into() }),
        ("LUDIUS_CONTINUOUS".into(), if run.adaptive { "1".into() } else { "0".into() }),
        ("LUDIUS_NO_ESCALATE".into(), if run.escalate { "0".into() } else { "1".into() }),
    ];
    let n = u32::try_from(run.users.len().max(1)).unwrap_or(1);
    let d = u32::try_from(run.days.max(1)).unwrap_or(1);
    // Production has no last day, so only the per-persona daily caps apply; a run-wide total would end it.
    if let Some(cap) = run.decision_cap {
        envs.push(("LUDIUS_CAP_PERSONA_DECISION".into(), cap.to_string()));
        if !run.production {
            envs.push(("LUDIUS_CAP_DECISION".into(), base_calls.0.saturating_add(cap.saturating_mul(n).saturating_mul(d)).to_string()));
        }
    }
    if let Some(cap) = run.llm_cap {
        envs.push(("LUDIUS_CAP_PERSONA_LLM".into(), cap.to_string()));
        if !run.production {
            envs.push(("LUDIUS_CAP_LLM".into(), base_calls.1.saturating_add(cap.saturating_mul(n).saturating_mul(d)).to_string()));
        }
    }
    let schedule = || {
        let mut a: Vec<String> = vec!["--clock".into(), run.clock.clone(), "--plan-at".into(), run.plan_at.clone(), "--day-at".into(), run.day_at.clone(), "--timezone".into(), run.timezone.clone()];
        if run.today {
            a.push("--today".into());
        }
        a
    };

    match mode {
        RunnerMode::Disabled => Err("Run controls are disabled on this read-only console".into()),
        RunnerMode::Script(script) if run.production => {
            let mut args: Vec<String> = vec!["start".into(), "--mode".into(), "production".into()];
            args.extend(schedule());
            args.extend(["--users".into(), run.users.join(",")]);
            Ok((script.clone(), args, envs))
        }
        RunnerMode::Script(script) => Ok((
            script.clone(),
            vec![
                "start".into(),
                "--mode".into(),
                if run.warp { "warp".into() } else { "live".into() },
                "--clock".into(),
                run.clock.clone(),
                "--start".into(),
                date_s,
                "--days".into(),
                days_s,
                "--users".into(),
                run.users.join(","),
            ],
            envs,
        )),
        RunnerMode::RangeWarp(bin) => {
            let mut args = if run.production {
                let mut a: Vec<String> = vec!["range".into(), "up".into(), "--managed".into()];
                a.extend(schedule());
                a
            } else if run.warp {
                vec!["range".into(), "warp".into(), "--clock".into(), run.clock.clone(), "--start".into(), date_s, "--days".into(), days_s]
            } else {
                vec!["range".into(), "up".into(), "--today".into(), "--clock".into(), run.clock.clone()]
            };
            if local_lab() {
                if !run.production {
                    args[1] = "play".into();
                }
                args.extend(["--temporal".into(), "127.0.0.1:17233".into()]);
            }
            args.extend(run.users.iter().cloned());
            Ok((bin.clone(), args, envs))
        }
    }
}

fn build_unwarp_command(mode: &RunnerMode) -> Result<(PathBuf, Vec<String>), String> {
    match mode {
        RunnerMode::Disabled => Err("Run controls are disabled on this read-only console".into()),
        RunnerMode::Script(script) => Ok((script.clone(), vec!["unwarp".into()])),
        RunnerMode::RangeWarp(bin) => Ok((bin.clone(), vec!["range".into(), "unwarp".into()])),
    }
}

#[cfg(unix)]
fn signal_group(pid: u32, force: bool) {
    let sig = if force { "-KILL" } else { "-TERM" };
    // Negative PID targets the entire process group created with process_group(0).
    let _ = std::process::Command::new("kill")
        .args([sig, &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(unix))]
fn signal_group(_pid: u32, _force: bool) {}

fn spawn_managed(
    app: &App,
    kind: &str,
    program: PathBuf,
    args: Vec<String>,
    envs: Vec<(String, String)>,
    params: Value,
) -> Result<(), (StatusCode, String)> {
    let mut cmd = Command::new(&program);
    cmd.args(&args).envs(envs.iter().cloned()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        cmd.creation_flags(0x08000000);
        if matches!(app.runs.mode, RunnerMode::RangeWarp(_)) {
            cmd.stdin(Stdio::piped()).env("LUDIUS_STOP_ON_EOF", "1");
        }
    }
    #[cfg(unix)]
    cmd.process_group(0);

    let mut st = app.runs.state.lock().unwrap();
    if st.pid.is_some() {
        return Err((StatusCode::CONFLICT, "A run operation is already in progress".into()));
    }
    if app.runs.company.is_active() {
        return Err((StatusCode::CONFLICT, "A company job is in progress: wait for it to finish".into()));
    }
    if app.runs.infra.is_active() {
        return Err((StatusCode::CONFLICT, "An infra job is in progress: wait for it to finish".into()));
    }
    let mut child = cmd.spawn().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("Failed to start {}: {e}", program.display())))?;
    let Some(pid) = child.id() else {
        return Err((StatusCode::INTERNAL_SERVER_ERROR, "Spawned process exited immediately".into()));
    };
    st.stop_pipe = child.stdin.take();
    st.pid = Some(pid);
    st.kind = kind.into();
    st.stopping = false;
    st.started_at = Some(now_ms());
    st.ended_at = None;
    st.exit_code = None;
    st.params = Some(params);
    st.error = None;
    st.logs.clear();
    let env_prefix = if envs.is_empty() {
        String::new()
    } else {
        format!("{} ", envs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" "))
    };
    st.logs.push_back(format!("$ {env_prefix}{} {}", program.display(), args.join(" ")));
    drop(st);

    let ctrl = app.runs.clone();
    let log_file = app.cfg.runs.join("range").join("console-runner.log");
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    tokio::spawn(async move {
        let _ = std::fs::create_dir_all(log_file.parent().unwrap_or_else(|| Path::new(".")));
        let out_ctrl = ctrl.clone();
        let out_path = log_file.clone();
        let out_task = tokio::spawn(async move {
            if let Some(s) = stdout {
                let mut lines = BufReader::new(s).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    append_log(&out_path, &line);
                    out_ctrl.push_log(line);
                }
            }
        });
        let err_ctrl = ctrl.clone();
        let err_path = log_file.clone();
        let err_task = tokio::spawn(async move {
            if let Some(s) = stderr {
                let mut lines = BufReader::new(s).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    append_log(&err_path, &line);
                    err_ctrl.push_log(line);
                }
            }
        });

        let wait = child.wait().await;
        let _ = out_task.await;
        let _ = err_task.await;

        let mut st = ctrl.state.lock().unwrap();
        st.stop_pipe.take();
        st.pid = None;
        st.ended_at = Some(now_ms());
        match wait {
            Ok(status) => {
                let code = status.code().unwrap_or(-1);
                st.exit_code = Some(code);
                if code != 0 && !st.stopping {
                    st.error = Some(format!("Process exited with code {code}"));
                }
            }
            Err(e) => {
                st.exit_code = Some(-1);
                st.error = Some(format!("Failed waiting on process: {e}"));
            }
        }
        st.stopping = false;
    });

    Ok(())
}

fn append_log(path: &Path, line: &str) {
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

async fn status(State(app): State<App>) -> Response {
    Json(app.runs.snapshot()).into_response()
}

async fn start(State(app): State<App>, headers: HeaderMap, Json(req): Json<StartRequest>) -> Response {
    if !origin_ok(&app, &headers) {
        return problem(StatusCode::FORBIDDEN, "Cross-origin request refused");
    }
    if !app.runs.enabled() {
        return problem(StatusCode::FORBIDDEN, "Run controls are disabled on this read-only console");
    }
    let available = known_personas(&app.cfg.personas);
    let mut run = match validate_start(&req, &available, Local::now().date_naive()) {
        Ok(v) => v,
        Err(why) => return problem(StatusCode::BAD_REQUEST, &why),
    };
    if local_lab() {
        run.decision_cap.get_or_insert(180);
        run.llm_cap.get_or_insert(18);
    }
    let base_calls = lifetime_calls(&app.cfg.runs);
    let (program, args, envs) = match build_start_command(&app.runs.mode, &run, base_calls) {
        Ok(v) => v,
        Err(why) => return problem(StatusCode::FORBIDDEN, &why),
    };
    let kind = run.kind();
    let params = json!({
        "mode": kind,
        "warp": run.warp,
        "clock": run.clock,
        "start": run.date.format("%Y-%m-%d").to_string(),
        "days": run.days,
        "users": run.users,
        "social": run.social,
        "assist": run.assist,
        "visual": run.visual,
        "escalate": run.escalate,
        "adaptive": run.adaptive,
        "decisionCap": run.decision_cap,
        "llmCap": run.llm_cap,
        "planAt": run.production.then_some(&run.plan_at),
        "dayAt": run.production.then_some(&run.day_at),
        "timezone": run.production.then_some(&run.timezone),
        "today": run.today,
    });
    match spawn_managed(&app, kind, program, args, envs, params) {
        Ok(()) => (StatusCode::ACCEPTED, Json(app.runs.snapshot())).into_response(),
        Err((code, msg)) => problem(code, &msg),
    }
}

async fn stop(State(app): State<App>, headers: HeaderMap) -> Response {
    if !origin_ok(&app, &headers) {
        return problem(StatusCode::FORBIDDEN, "Cross-origin request refused");
    }
    if !app.runs.enabled() {
        return problem(StatusCode::FORBIDDEN, "Run controls are disabled on this read-only console");
    }
    let pid = {
        let mut st = app.runs.state.lock().unwrap();
        let Some(pid) = st.pid else {
            return problem(StatusCode::CONFLICT, "No active managed run to stop");
        };
        st.stopping = true;
        st.stop_pipe.take();
        st.logs.push_back("Stopping run…".into());
        pid
    };
    signal_group(pid, false);
    (StatusCode::ACCEPTED, Json(app.runs.snapshot())).into_response()
}

async fn unwarp(State(app): State<App>, headers: HeaderMap) -> Response {
    if !origin_ok(&app, &headers) {
        return problem(StatusCode::FORBIDDEN, "Cross-origin request refused");
    }
    if !app.runs.enabled() {
        return problem(StatusCode::FORBIDDEN, "Run controls are disabled on this read-only console");
    }
    if local_lab() { return problem(StatusCode::BAD_REQUEST, "Local runs never change guest clocks"); }
    let (program, args) = match build_unwarp_command(&app.runs.mode) {
        Ok(v) => v,
        Err(why) => return problem(StatusCode::FORBIDDEN, &why),
    };
    match spawn_managed(&app, "unwarp", program, args, vec![], json!({})) {
        Ok(()) => (StatusCode::ACCEPTED, Json(app.runs.snapshot())).into_response(),
        Err((code, msg)) => problem(code, &msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_req() -> StartRequest {
        StartRequest {
            mode: None,
            warp: true,
            clock: "compressed".into(),
            start: "2026-12-21".into(),
            days: 2,
            users: vec![],
            social: 1.0,
            assist: true,
            visual: false,
            escalate: true,
            adaptive: false,
            decision_cap: None,
            llm_cap: None,
            plan_at: default_plan_at(),
            day_at: default_day_at(),
            timezone: default_timezone(),
            today: false,
        }
    }

    #[test]
    fn visual_and_adaptive_default_on_but_allow_opt_out() {
        let defaults: StartRequest = serde_json::from_str("{}").unwrap();
        assert!(defaults.visual && defaults.adaptive);
        let disabled: StartRequest = serde_json::from_str(r#"{"visual":false,"adaptive":false}"#).unwrap();
        assert!(!disabled.visual && !disabled.adaptive);
    }

    #[test]
    fn validates_warp_live_social_and_limits() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        assert_eq!(next_weekday(today), NaiveDate::from_ymd_opt(2026, 12, 21).unwrap());
        let avail = vec!["aberg".into(), "lnord".into()];

        let ok = validate_start(&base_req(), &avail, today).unwrap();
        assert!(ok.warp);
        assert_eq!(ok.date.to_string(), "2026-12-21");
        assert_eq!(ok.days, 2);
        assert_eq!(ok.users, avail);

        // Live (no warp) uses today and forces 1 day without requiring start date.
        let mut live = base_req();
        live.warp = false;
        live.start = String::new();
        live.days = 5;
        live.clock = "realtime".into();
        live.social = 0.0;
        let live_ok = validate_start(&live, &avail, today).unwrap();
        assert!(!live_ok.warp);
        assert_eq!(live_ok.date, today);
        assert_eq!(live_ok.days, 1);
        assert_eq!(live_ok.clock, "realtime");
        assert_eq!(live_ok.social, 0.0);

        // Reject invalid inputs.
        let mut bad_date = base_req();
        bad_date.start = "2026-12-18".into();
        assert!(validate_start(&bad_date, &avail, today).is_err());

        let mut bad_clock = base_req();
        bad_clock.clock = "time-jump".into();
        assert!(validate_start(&bad_clock, &avail, today).is_err());

        let mut bad_social = base_req();
        bad_social.social = -0.5;
        assert!(validate_start(&bad_social, &avail, today).is_err());

        let mut high_social = base_req();
        high_social.social = 3.5;
        assert!(validate_start(&high_social, &avail, today).is_err());

        let mut bad_cap = base_req();
        bad_cap.decision_cap = Some(2);
        assert!(validate_start(&bad_cap, &avail, today).is_err());

        let mut bad_user = base_req();
        bad_user.users = vec!["../evil".into()];
        assert!(validate_start(&bad_user, &avail, today).is_err());
    }

    #[test]
    fn company_jobs_and_runs_exclude_each_other() {
        let c = Controller::new(RunnerMode::RangeWarp(PathBuf::from("/usr/bin/ludius")));
        assert_eq!(c.ludius_bin(), PathBuf::from("/usr/bin/ludius"));
        // One company job at a time.
        c.begin_company_job(false).unwrap();
        assert!(c.begin_company_job(false).is_err());
        c.company.release();
        // An active run refuses activate/remove (idle range) but not new/staff.
        c.state.lock().unwrap().pid = Some(1);
        assert!(c.begin_company_job(true).is_err());
        c.begin_company_job(false).unwrap();
        c.company.release();
        c.state.lock().unwrap().pid = None;
        c.begin_company_job(true).unwrap();
        // While a company job holds the slot, a run start is refused (see spawn_managed).
        assert!(c.company.is_active());
        // Infra jobs exclude runs, company jobs and each other.
        assert!(c.begin_infra_job().is_err());
        c.company.release();
        c.begin_infra_job().unwrap();
        assert!(c.begin_infra_job().is_err());
        assert!(c.begin_company_job(false).is_err());
        c.infra.release();
        c.state.lock().unwrap().pid = Some(1);
        assert!(c.begin_infra_job().is_err());
    }

    #[test]
    fn builds_script_and_range_commands_with_env() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        let avail = vec!["aberg".into(), "lnord".into()];

        let mut req = base_req();
        req.social = 1.75;
        req.assist = false;
        req.visual = true;
        req.escalate = false;
        req.adaptive = true;
        req.decision_cap = Some(300);
        req.llm_cap = Some(50);
        let run = validate_start(&req, &avail, today).unwrap();

        let (p, a, e) = build_start_command(&RunnerMode::Script(PathBuf::from("/tmp/w.sh")), &run, (800, 70)).unwrap();
        assert_eq!(p, PathBuf::from("/tmp/w.sh"));
        assert_eq!(a, vec!["start", "--mode", "warp", "--clock", "compressed", "--start", "2026-12-21", "--days", "2", "--users", "aberg,lnord"]);
        assert!(e.contains(&("LUDIUS_SOCIAL".into(), "1.75".into())));
        assert!(e.contains(&("LUDIUS_CONTINUOUS".into(), "1".into())));
        assert!(e.contains(&("LUDIUS_ASSIST".into(), "0".into())));
        assert!(e.contains(&("LUDIUS_VISUAL".into(), "decisions".into())));
        assert!(e.contains(&("LUDIUS_NO_ESCALATE".into(), "1".into())));
        assert!(e.contains(&("LUDIUS_CAP_PERSONA_DECISION".into(), "300".into())));
        assert!(e.contains(&("LUDIUS_CAP_DECISION".into(), "2000".into())));
        assert!(e.contains(&("LUDIUS_CAP_PERSONA_LLM".into(), "50".into())));
        assert!(e.contains(&("LUDIUS_CAP_LLM".into(), "270".into())));

        let mut live_req = base_req();
        live_req.warp = false;
        live_req.start.clear();
        live_req.clock = "realtime".into();
        let live_run = validate_start(&live_req, &avail, today).unwrap();
        let (p, a, e) = build_start_command(&RunnerMode::RangeWarp(PathBuf::from("/usr/bin/ludius")), &live_run, (0, 0)).unwrap();
        assert_eq!(p, PathBuf::from("/usr/bin/ludius"));
        assert_eq!(a, vec!["range", "up", "--today", "--clock", "realtime", "aberg", "lnord"]);
        assert!(e.contains(&("LUDIUS_SOCIAL".into(), "1".into())));

        // Production: realtime schedules, managed range up, only per-persona caps.
        let mut prod_req = base_req();
        prod_req.mode = Some("production".into());
        prod_req.clock = "realtime".into();
        prod_req.plan_at = "21:30".into();
        prod_req.day_at = "07:15".into();
        prod_req.today = true;
        prod_req.decision_cap = Some(300);
        let prod = validate_start(&prod_req, &avail, today).unwrap();
        assert_eq!((prod.kind(), prod.date, prod.days, prod.today), ("production", today, 1, true));
        let (_, a, e) = build_start_command(&RunnerMode::RangeWarp(PathBuf::from("/usr/bin/ludius")), &prod, (800, 70)).unwrap();
        assert_eq!(a, vec!["range", "up", "--managed", "--clock", "realtime", "--plan-at", "21:30", "--day-at", "07:15", "--timezone", "Europe/Stockholm", "--today", "aberg", "lnord"]);
        assert!(e.contains(&("LUDIUS_CAP_PERSONA_DECISION".into(), "300".into())));
        assert!(!e.iter().any(|(k, _)| k == "LUDIUS_CAP_DECISION"));
        let (_, a, _) = build_start_command(&RunnerMode::Script(PathBuf::from("/tmp/w.sh")), &prod, (0, 0)).unwrap();
        assert_eq!(a, vec!["start", "--mode", "production", "--clock", "realtime", "--plan-at", "21:30", "--day-at", "07:15", "--timezone", "Europe/Stockholm", "--today", "--users", "aberg,lnord"]);
        for bad in [
            StartRequest { clock: "compressed".into(), ..prod_req.clone() },
            StartRequest { day_at: "7:15".into(), ..prod_req.clone() },
            StartRequest { timezone: "Europe/../x".into(), ..prod_req.clone() },
            StartRequest { mode: Some("nightly".into()), ..prod_req.clone() },
        ] {
            assert!(validate_start(&bad, &avail, today).is_err());
        }

        assert_eq!(format_social(0.0), "0");
        assert_eq!(format_social(0.5), "0.5");
        assert_eq!(format_social(1.0), "1");
        assert_eq!(format_social(1.25), "1.25");
        assert_eq!(format_social(3.0), "3");
    }
}
