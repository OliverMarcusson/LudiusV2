//! Console data: the company narrative, personas, plans and day recordings, the warp journal and the
//! admission log. Every source is read-only; an unreadable or malformed source is a 503, never empty.
use crate::{App, now_ms, problem};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono::{DateTime, FixedOffset, Local, NaiveDate, NaiveDateTime, TimeZone};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path as FsPath, PathBuf};
use std::sync::LazyLock;
use std::time::UNIX_EPOCH;

const MAX_READ: u64 = 16 << 20;

pub type Obj = Map<String, Value>;

/// An unreadable or malformed source.
#[derive(Debug)]
pub struct Bad;

pub type Rd<T> = Result<T, Bad>;

/// `Ok(None)` for a missing file or folder, `Bad` for any other error: unreadable is unknown, never empty.
fn missing<T>(r: std::io::Result<T>) -> Rd<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Bad),
    }
}

pub static USER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_-]{0,63}$").unwrap());
static DAY_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4}-\d{2}-\d{2})-([a-z][a-z0-9_-]{0,63})$").unwrap());

const PERSON: &[&str] = &["user", "name", "role", "department", "manager"];
const TRAIT: &[&str] = &["user", "name", "role", "department", "hours", "style", "risk_profile", "tz", "typing_mean_ms", "typing_jitter_ms", "think_mean_s", "pointer_ms"];
const ITEM: &[&str] = &["at", "template", "context", "minutes", "interrupt", "handoff"];
const EVENT: &[&str] = &["event", "host_ms", "logical", "at", "template", "task", "status", "reason", "subgoal", "steps", "by", "clock", "done", "items"];
const TEMPLATE: &[&str] = &["task", "app", "capability", "about", "params", "budget_minutes"];

pub fn routes() -> Router<App> {
    Router::new()
        .route("/templates", get(|State(a): State<App>| async move { read(|| templates(&a.cfg.templates)) }))
        .route("/console", get(|State(a): State<App>| async move { read(|| catalog(&a.cfg.runs, &a.cfg.personas)) }))
        .route("/run", get(|State(a): State<App>| async move { read(|| run(&a.cfg.runs, now_ms())) }))
        .route(
            "/daybook/{date}/{user}",
            get(|State(a): State<App>, Path((date, user)): Path<(String, String)>| async move {
                if !valid_date(&date) || !USER.is_match(&user) {
                    return StatusCode::BAD_REQUEST.into_response();
                }
                read(|| read_day(&a.cfg.runs, &date, &user, true).map(|d| d.json()))
            }),
        )
}

fn read(f: impl FnOnce() -> Rd<Value>) -> Response {
    match f() {
        Ok(v) => axum::Json(v).into_response(),
        Err(Bad) => problem(StatusCode::SERVICE_UNAVAILABLE, "Console source is unreadable or malformed"),
    }
}

pub fn valid_date(s: &str) -> bool {
    s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

pub fn text<'a>(o: &'a Obj, k: &str) -> &'a str {
    o.get(k).and_then(Value::as_str).unwrap_or("")
}

fn pick(root: &Obj, fields: &[&str]) -> Obj {
    fields.iter().filter_map(|k| root.get(*k).filter(|v| !v.is_null()).map(|v| (k.to_string(), v.clone()))).collect()
}

fn project(root: &Obj, key: &str, fields: &[&str]) -> Rd<Value> {
    match root.get(key) {
        None | Some(Value::Null) => Ok(json!([])),
        Some(Value::Array(list)) => list.iter().map(|n| n.as_object().map(|o| Value::Object(pick(o, fields))).ok_or(Bad)).collect::<Rd<_>>().map(Value::Array),
        _ => Err(Bad),
    }
}

/// The file's text, None if it does not exist; too large or unreadable is Bad.
fn file_text(path: &FsPath) -> Rd<Option<String>> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Bad),
    };
    let mut text = String::new();
    f.take(MAX_READ + 1).read_to_string(&mut text).map_err(|_| Bad)?;
    if text.len() as u64 > MAX_READ {
        return Err(Bad);
    }
    Ok(Some(text))
}

/// YAML as JSON with every scalar a string (as the console has always seen it).
fn yaml(path: &FsPath) -> Rd<Option<Obj>> {
    let Some(text) = file_text(path)? else { return Ok(None) };
    match serde_yaml::from_str::<serde_yaml::Value>(&text).map(convert) {
        Ok(Value::Object(o)) => Ok(Some(o)),
        _ => Err(Bad),
    }
}

fn convert(v: serde_yaml::Value) -> Value {
    use serde_yaml::Value as Y;
    match v {
        Y::Null => Value::String(String::new()),
        Y::Bool(b) => Value::String(b.to_string()),
        Y::Number(n) => Value::String(n.to_string()),
        Y::String(s) => Value::String(s),
        Y::Sequence(s) => Value::Array(s.into_iter().map(convert).collect()),
        Y::Mapping(m) => Value::Object(
            m.into_iter()
                .map(|(k, v)| {
                    let k = match convert(k) {
                        Value::String(s) => s,
                        other => other.to_string(),
                    };
                    (k, convert(v))
                })
                .collect(),
        ),
        Y::Tagged(t) => convert(t.value),
    }
}

/// JSON lines; a last line without its newline is still being written and is skipped.
fn lines(path: &FsPath) -> Rd<Option<Vec<Obj>>> {
    let Some(text) = file_text(path)? else { return Ok(None) };
    let parts: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    for (i, line) in parts.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if i == parts.len() - 1 && !text.ends_with('\n') {
            break;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Object(o)) => out.push(o),
            _ => return Err(Bad),
        }
    }
    Ok(Some(out))
}

/// The last `count` parseable records of a JSON-lines file (from its last 64 KB).
pub fn last_lines(path: &FsPath, count: usize) -> Rd<Vec<Value>> {
    let Some(mut f) = missing(std::fs::File::open(path))? else { return Ok(vec![]) };
    let len = f.metadata().map_err(|_| Bad)?.len();
    let start = len.saturating_sub(64 << 10);
    let mut buf = Vec::new();
    f.seek(SeekFrom::Start(start)).map_err(|_| Bad)?;
    f.read_to_end(&mut buf).map_err(|_| Bad)?;
    let text = String::from_utf8_lossy(&buf);
    let mut parts: Vec<&str> = text.split('\n').collect();
    if start > 0 && !parts.is_empty() {
        parts.remove(0);
    }
    if !text.ends_with('\n') {
        parts.pop();
    }
    let records: Vec<Value> = parts.iter().filter_map(|l| serde_json::from_str::<Value>(l).ok().filter(Value::is_object)).collect();
    Ok(records[records.len().saturating_sub(count)..].to_vec())
}

fn yaml_files(dir: &FsPath) -> Rd<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|_| Bad)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "yaml"))
        .collect();
    files.sort();
    Ok(files)
}

fn templates(dir: &FsPath) -> Rd<Value> {
    yaml_files(dir)?.iter().map(|p| yaml(p)?.map(|o| Value::Object(pick(&o, TEMPLATE))).ok_or(Bad)).collect::<Rd<_>>().map(Value::Array)
}

fn mtime(path: &FsPath) -> std::time::SystemTime {
    std::fs::metadata(path).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH)
}

mod evaluation;

pub struct Day {
    evaluation: Value,
    date: String,
    user: String,
    plan: Option<Value>,
    events: Option<Vec<Obj>>,
}

impl Day {
    fn json(&self) -> Value {
        json!({
            "evaluation": self.evaluation,
            "date": self.date,
            "user": self.user,
            "plan": self.plan,
            "events": self.events,
            "sources": {
                "plan": if self.plan.is_some() { "ok" } else { "missing" },
                "recording": if self.events.is_some() { "ok" } else { "missing" },
            },
        })
    }
}

pub fn day(runs: &FsPath, date: &str, user: &str) -> Rd<Day> {
    read_day(runs, date, user, false)
}

fn read_day(runs: &FsPath, date: &str, user: &str, detail: bool) -> Rd<Day> {
    if !valid_date(date) || !USER.is_match(user) {
        return Err(Bad);
    }
    let stem = format!("{date}-{user}");
    let plan = yaml(&runs.join("plans").join(format!("{stem}.yaml")))?;
    if let Some(p) = &plan
        && (text(p, "persona") != user || text(p, "date") != date)
    {
        return Err(Bad);
    }
    let events = lines(&runs.join("days").join(format!("{stem}.jsonl")))?;
    Ok(Day {
        evaluation: if detail { evaluation::measure(runs, date, user, events.as_deref())? } else { Value::Null },
        date: date.into(),
        user: user.into(),
        plan: plan.map(|p| project(&p, "items", ITEM)).transpose()?,
        events: events.map(|e| e.iter().map(|x| pick(x, EVENT)).collect()),
    })
}

pub fn catalog(runs: &FsPath, persona_dir: &FsPath) -> Rd<Value> {
    let narrative = yaml(&runs.join("world").join("narrative.yaml"))?;
    let company = match &narrative {
        Some(n) => {
            let mut c = pick(n, &["company", "city", "summary", "projects", "revised"]);
            c.insert("people".into(), project(n, "people", PERSON)?);
            c.insert("events".into(), project(n, "events", &["date", "what"])?);
            c.insert("history".into(), project(n, "history", &["date", "what"])?);
            Some(c)
        }
        None => None,
    };
    let people: Option<Vec<Obj>> = if persona_dir.is_dir() {
        let people = yaml_files(persona_dir)?.iter().map(|p| yaml(p)?.map(|o| pick(&o, TRAIT)).ok_or(Bad)).collect::<Rd<Vec<_>>>()?;
        if people.iter().any(|p| !USER.is_match(text(p, "user"))) {
            return Err(Bad);
        }
        Some(people)
    } else {
        None
    };
    let mut index: Vec<(String, String, &str)> = vec![];
    for folder in ["plans", "days"] {
        let Some(dir) = missing(std::fs::read_dir(runs.join(folder)))? else { continue };
        let ext = if folder == "plans" { "yaml" } else { "jsonl" };
        let dir = dir.map(|e| e.map(|e| e.path())).collect::<std::io::Result<Vec<_>>>().map_err(|_| Bad)?;
        for p in dir.into_iter().filter(|p| p.extension().is_some_and(|x| x == ext)) {
            let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            if let Some(m) = DAY_FILE.captures(&stem)
                && valid_date(&m[1])
            {
                index.push((m[1].to_string(), m[2].to_string(), folder));
            }
        }
    }
    let written = |date: &str, user: &str, source: &str| {
        let ext = if source == "plans" { "yaml" } else { "jsonl" };
        mtime(&runs.join(source).join(format!("{date}-{user}.{ext}")))
    };
    let latest = match &people {
        None => None,
        Some(people) => Some(
            people
                .iter()
                .map(|p| {
                    let user = text(p, "user");
                    // Most recently written, not the highest date: a warp can play a day before an earlier warp's.
                    let newest = |days_only: bool| {
                        index
                            .iter()
                            .filter(|(_, u, s)| u == user && (!days_only || *s == "days"))
                            .max_by_key(|(d, u, s)| written(d, u, s))
                            .map(|(d, _, _)| d.clone())
                    };
                    let date = newest(true).or_else(|| newest(false));
                    let day = date.as_deref().map(|d| day(runs, d, user)).transpose()?;
                    let events = day.as_ref().and_then(|d| d.events.as_deref());
                    let since: Option<&[Obj]> = events.map(|e| {
                        let start = e.iter().rposition(|x| text(x, "event") == "day_start").unwrap_or(0);
                        &e[start..]
                    });
                    let ends: Option<Vec<&Obj>> = since.map(|s| s.iter().filter(|x| text(x, "event") == "item_end").collect());
                    let plan = day.as_ref().and_then(|d| d.plan.as_ref()).and_then(Value::as_array);
                    let next = plan.and_then(|items| {
                        items.iter().filter_map(Value::as_object).find(|item| {
                            !ends.as_ref().is_some_and(|ends| ends.iter().any(|e| text(e, "at") == text(item, "at") && text(e, "template") == text(item, "template")))
                        })
                    });
                    let reacting = since.and_then(|s| {
                        let i = s.iter().rposition(|x| text(x, "event") == "reaction_start")?;
                        if s[i..].iter().any(|x| text(x, "event") == "reaction_end") {
                            return None;
                        }
                        let at = text(&s[i], "logical").rsplit('T').next().unwrap_or("");
                        Some(json!({ "at": at, "template": text(&s[i], "template"), "context": text(&s[i], "context") }))
                    });
                    let count = |status: &str| ends.as_ref().map(|e| e.iter().filter(|x| text(x, "status") == status).count());
                    Ok(json!({
                        "user": user, "date": date, "done": count("done"), "abandoned": count("abandoned"),
                        "next": next, "reacting": reacting,
                    }))
                })
                .collect::<Rd<Vec<Value>>>()?,
        ),
    };
    let ok = |b: bool| if b { "ok" } else { "missing" };
    Ok(json!({
        "company": company,
        "people": people,
        "desktops": desktops(runs.parent().unwrap_or(runs))?,
        "index": index.iter().map(|(d, u, s)| json!({ "date": d, "user": u, "source": s })).collect::<Vec<_>>(),
        "latest": latest,
        "sources": {
            "narrative": ok(company.is_some()), "people": ok(people.is_some()),
            "plans": ok(runs.join("plans").is_dir()), "days": ok(runs.join("days").is_dir()),
        },
    }))
}

/// An ISO time; without an offset it is the box's local time (the journal writes naive local times).
/// Desktop user -> VM name: range-vms.yml (user -> vmid), then vms.json (vmid -> name). Company activation signs new
/// staff on to the existing desktops, so a VM's name need not be `ludius-<user>`. Either file missing: no desktops.
// shortcut: the lab is the runs folder's parent (the lab layout); give it its own setting if runs ever moves out.
fn desktops(lab: &FsPath) -> Rd<Obj> {
    let (Some(range), Some(vms)) = (yaml(&lab.join("range-vms.yml"))?, file_text(&lab.join("vms.json"))?) else {
        return Ok(Obj::new());
    };
    let vms: Vec<Obj> = serde_json::from_str(&vms).map_err(|_| Bad)?;
    let slots = range.get("range_personas").and_then(Value::as_array).ok_or(Bad)?;
    let mut out = Obj::new();
    for s in slots.iter().filter_map(Value::as_object) {
        // yaml() turns scalars into strings, so vmid is "121" here and 121 in vms.json.
        let vm = vms.iter().find(|v| v.get("id").map(|i| i.to_string()).as_deref() == Some(text(s, "vmid")));
        match (USER.is_match(text(s, "user")), vm.and_then(|v| v.get("name")).and_then(Value::as_str)) {
            (true, Some(name)) => out.insert(text(s, "user").into(), name.into()),
            _ => return Err(Bad),
        };
    }
    Ok(out)
}

fn parse_time(s: &str) -> Option<DateTime<FixedOffset>> {
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t);
    }
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S%.f"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(s, f).ok())
        .and_then(|n| Local.from_local_datetime(&n).earliest())
        .map(|t| t.fixed_offset())
}

/// The last `infra/box/range-ops.sh` run (pre-flight or rollback): each step's latest status, in order.
fn ops(runs: &FsPath) -> Rd<Value> {
    let Some(log) = lines(&runs.join("ops.jsonl"))? else { return Ok(Value::Null) };
    let Some(i) = log.iter().rposition(|e| text(e, "step") == "begin") else { return Ok(Value::Null) };
    let kind = text(&log[i], "event");
    let mut steps: Vec<(String, String, String)> = vec![];
    for e in log[i + 1..].iter().filter(|e| text(e, "event") == kind && matches!(text(e, "status"), "running" | "ok" | "failed")) {
        let (step, status, detail) = (text(e, "step").to_string(), text(e, "status").to_string(), text(e, "detail").to_string());
        match steps.iter_mut().find(|x| x.0 == step) {
            Some(x) => (x.1, x.2) = (status, detail),
            None => steps.push((step, status, detail)),
        }
    }
    let status = steps.iter().position(|x| x.0 == "end").map_or("running".into(), |j| steps.remove(j).1);
    Ok(json!({
        "kind": if kind == "rollback" { "rollback" } else { "preflight" },
        "at": parse_time(text(&log[i], "at")).map(|t| t.timestamp_millis()),
        "status": status,
        "summary": text(&log[i], "detail"),
        "steps": steps.iter().map(|(step, status, detail)| json!({ "step": step, "status": status, "detail": detail })).collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Clone)]
struct StageInfo {
    stage: String,
    detail: String,
    date: String,
    at_ms: i64,
}

fn read_stages(runs: &FsPath, since_ms: i64, want_phase: &str) -> HashMap<String, StageInfo> {
    let mut out = HashMap::new();
    let Ok(rd) = std::fs::read_dir(runs.join("range")) else { return out };
    for entry in rd.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(user) = name.strip_prefix("stage-").and_then(|s| s.strip_suffix(".json")) else { continue };
        if !USER.is_match(user) {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else { continue };
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) else { continue };
        let at_ms = obj.get("at_ms").and_then(Value::as_i64).unwrap_or(0);
        let phase = text(&obj, "phase");
        if at_ms < since_ms.saturating_sub(5_000) || phase != want_phase {
            continue;
        }
        out.insert(
            user.to_string(),
            StageInfo {
                stage: text(&obj, "stage").to_string(),
                detail: text(&obj, "detail").to_string(),
                date: text(&obj, "date").to_string(),
                at_ms,
            },
        );
    }
    out
}

/// The warp journal: phase, day, the range clock now, and per-persona progress; plus the last pre-flight or rollback.
pub fn run(runs: &FsPath, now: i64) -> Rd<Value> {
    let ops = ops(runs)?;
    let journal = match lines(&runs.join("range").join("warp.jsonl"))? {
        Some(j) if !j.is_empty() => j,
        _ => return Ok(json!({ "phase": "none", "ops": ops })),
    };
    let (mut phase, mut date, mut error) = ("none", String::new(), String::new());
    let mut logical: Option<String> = None;
    let mut logical_day = false;
    let mut plan_count = 0;
    let (mut set_at, mut last, mut day, mut planned) = (0i64, 0i64, 0, false);
    let (mut users, mut unplanned): (Vec<String>, Vec<String>) = (vec![], vec![]);
    let mut plan_errors: HashMap<String, String> = HashMap::new();
    let mut results: HashMap<String, (&str, i64)> = HashMap::new();
    for e in &journal {
        last = parse_time(text(e, "at")).map_or(0, |t| t.timestamp_millis());
        let persona = text(e, "persona");
        match text(e, "event") {
            "clock_set" | "logical_day" => {
                logical_day = text(e, "event") == "logical_day";
                if matches!(phase, "finished" | "stopped" | "failed") {
                    (day, planned, error) = (0, false, String::new());
                }
                logical = (!logical_day).then(|| text(e, "logical").to_string());
                set_at = last;
                if planned && !logical_day {
                    (phase, planned) = ("preparing", false);
                } else {
                    (phase, date) = ("planning", String::new());
                    plan_count = 0;
                    if logical_day {
                        day = e.get("day").and_then(Value::as_u64).unwrap_or(1);
                        if valid_date(text(e, "date")) {
                            date = text(e, "date").into();
                        }
                    } else {
                        day += 1;
                    }
                    users.clear();
                    unplanned.clear();
                    plan_errors.clear();
                    results.clear();
                }
            }
            "no_plan" if USER.is_match(persona) => {
                if !unplanned.iter().any(|u| u == persona) {
                    unplanned.push(persona.into());
                }
                plan_errors.insert(persona.into(), text(e, "error").into());
            }
            "planned" => {
                plan_count = e.get("items").and_then(Value::as_object).map_or(0, |items| items.len());
                date = if valid_date(text(e, "date")) { text(e, "date").into() } else { String::new() };
                users = e
                    .get("items")
                    .and_then(Value::as_object)
                    .map(|items| items.iter().filter(|(k, v)| USER.is_match(k) && v.as_i64().is_some_and(|n| n > 0)).map(|(k, _)| k.clone()).collect())
                    .unwrap_or_default();
                planned = !logical_day && !users.is_empty();
                if logical_day {
                    set_at = last;
                    phase = if users.is_empty() { "finished" } else { "preparing" };
                }
            }
            "day" if USER.is_match(persona) => {
                results.insert(persona.into(), (if e.get("result").is_some_and(Value::is_array) { "done" } else { "failed" }, last));
                if logical_day && phase == "preparing" && users.iter().all(|u| results.contains_key(u)) {
                    phase = "finished";
                }
            }
            "interrupted" => phase = "stopped",
            "warp_failed" | "clock_reset_failed" => {
                phase = "failed";
                error = text(e, "error").into();
            }
            "clock_reset" => {
                if !matches!(phase, "stopped" | "failed") {
                    phase = "finished";
                }
                logical = None;
            }
            _ => {}
        }
    }
    users.extend(unplanned.iter().filter(|u| !users.contains(u)).cloned().collect::<Vec<_>>());
    let live_stages = if matches!(phase, "planning" | "preparing") { read_stages(runs, set_at, phase) } else { HashMap::new() };
    if phase == "planning" && users.is_empty() && !live_stages.is_empty() {
        let mut staged_users: Vec<String> = live_stages.keys().cloned().collect();
        staged_users.sort();
        users = staged_users;
        if date.is_empty()
            && let Some(d) = live_stages.values().find(|s| valid_date(&s.date)).map(|s| s.date.clone())
        {
            date = d;
        }
    }
    let personas: Vec<Value> = users
        .iter()
        .map(|user| {
            let log = if date.is_empty() || phase == "planning" { None } else { lines(&runs.join("days").join(format!("{date}-{user}.jsonl")))? };
            let run: &[Obj] = match &log {
                Some(l) => match l.iter().rposition(|x| text(x, "event") == "day_start") {
                    Some(i) => &l[i..],
                    None => &[],
                },
                None => &[],
            };
            let started = run.first().and_then(|x| x.get("host_ms")).and_then(Value::as_i64).unwrap_or(0);
            let has = |ev: &str| run.iter().any(|x| text(x, "event") == ev);
            let activity = run.iter().rev().find(|x| matches!(text(x, "event"), "wait" | "blocked" | "step" | "task_start" | "task_end" | "subgoal_done" | "item_start" | "item_end" | "break"));
            let blocked = activity.is_some_and(|e| text(e, "event") == "blocked" || (text(e, "event") == "wait" && text(e, "reason").starts_with("foreground unreadable:")));
            let st = live_stages.get(user);
            let status = match results.get(user) {
                _ if plan_errors.contains_key(user) => "unplanned",
                Some((s, at)) if started <= *at => *s,
                _ if has("day_aborted") => "failed",
                _ if has("day_end") => "done",
                _ if matches!(phase, "stopped" | "failed" | "finished") => "stopped",
                _ if blocked => "blocked",
                _ if activity.is_some_and(|e| text(e, "event") == "wait") => "waiting",
                _ if !run.is_empty() => "running",
                _ if phase == "planning" && st.is_some_and(|s| s.stage == "planned") => "done",
                _ if phase == "planning" && st.is_some_and(|s| s.stage == "failed") => "unplanned",
                _ if phase == "planning" && st.is_some_and(|s| !matches!(s.stage.as_str(), "queued" | "clock")) => "running",
                _ => "waiting",
            };
            let detail = match status {
                "unplanned" => plan_errors
                    .get(user)
                    .cloned()
                    .or_else(|| st.map(|s| s.detail.clone()))
                    .unwrap_or_default(),
                "done" if phase == "planning" => st.map(|s| s.detail.clone()).unwrap_or_else(|| "Plan ready".into()),
                "done" => "Day finished".into(),
                "stopped" => "Stopped before the day finished".into(),
                "blocked" => activity.map(|e| text(e, "reason").to_string()).unwrap_or_default(),
                "waiting" => activity
                    .map(|e| text(e, "reason").to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| st.map(|s| s.detail.clone()))
                    .unwrap_or_default(),
                _ if phase == "planning" => st.map(|s| s.detail.clone()).unwrap_or_default(),
                _ => activity.map(|e| {
                    let task = text(e, "task");
                    let task = if task.is_empty() { text(e, "template") } else { task };
                    format!("{} {}", task, text(e, "subgoal")).trim().to_string()
                }).unwrap_or_default(),
            };
            let mut items = run.first().and_then(|x| x.get("items")).and_then(Value::as_u64).unwrap_or(0);
            let (mut ended, mut done, mut abandoned) = (0, 0, 0);
            for entry in run {
                match text(entry, "event") {
                    "agenda_revision" => {
                        if let Some(remaining) = entry.get("items").and_then(Value::as_array) {
                            items = ended + remaining.len() as u64;
                        }
                    }
                    "item_end" => {
                        ended += 1;
                        done += usize::from(text(entry, "status") == "done");
                        abandoned += usize::from(text(entry, "status") == "abandoned");
                    }
                    _ => {}
                }
            }
            let mut rec = json!({ "user": user, "status": status, "detail": detail, "items": items, "done": done });
            if status == "done" && abandoned > 0 {
                rec["detail"] = json!(format!("{abandoned} abandoned"));
            }
            if let Some(s) = st.filter(|_| run.is_empty()) {
                rec["stage"] = json!(s.stage);
                rec["stageAgeMs"] = json!((now - s.at_ms).max(0));
            }
            Ok(rec)
        })
        .collect::<Rd<_>>()?;
    if phase == "preparing" && personas.iter().any(|p| matches!(p["status"].as_str(), Some("running" | "blocked" | "done" | "failed"))) {
        phase = "running";
    }
    let active = matches!(phase, "planning" | "preparing" | "running");
    let l = logical.as_deref().and_then(parse_time);
    let clock = l.filter(|_| active).map(|l| json!({ "ms": l.timestamp_millis() + (now - set_at), "offset": l.offset().local_minus_utc() / 60 }));
    let plans = match phase {
        "planning" if l.is_some() || !date.is_empty() => {
            let next = l.map(|eve| (eve.date_naive() + chrono::Days::new(1)).format("%Y-%m-%d").to_string()).unwrap_or_else(|| date.clone());
            std::fs::read_dir(runs.join("plans"))
                .map(|d| {
                    d.filter_map(|e| e.ok().map(|e| e.path()))
                        .filter(|p| {
                            let name = p.file_name().unwrap_or_default().to_string_lossy();
                            name.starts_with(&format!("{next}-")) && name.ends_with(".yaml")
                        })
                        .filter(|p| mtime(p).duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64) >= set_at)
                        .count()
                })
                .unwrap_or(0)
        }
        _ => plan_count,
    };
    let phase_age_ms = if active && set_at > 0 { (now - set_at).max(0) } else { 0 };
    Ok(json!({ "phase": phase, "day": day, "date": date, "ageMs": (now - last).max(0), "phaseAgeMs": phase_age_ms, "clock": clock, "unplanned": unplanned, "plans": plans, "personas": personas, "error": error, "ops": ops }))
}

// --- admission ----------------------------------------------------------------------------------

static ADMISSION_LOG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{8}-\d{6}-([a-z0-9_]{1,64})\.jsonl$").unwrap());
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.:+-]{1,64}$").unwrap());
const MAX_ADMISSION_READ: u64 = 8 << 20;
const ACTIVE_MS: i64 = 90_000;

fn tok(e: &Obj, k: &str) -> Option<String> {
    let s = match e.get(k)? {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    TOKEN.is_match(&s).then_some(s)
}

/// The newest admission log, summarised for the console.
pub fn admission(dir: &FsPath, now: i64) -> Rd<Value> {
    let none = || Ok(json!({ "state": "none" }));
    let Some(entries) = missing(std::fs::read_dir(dir))? else { return none() };
    let names = entries.map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned())).collect::<std::io::Result<Vec<_>>>().map_err(|_| Bad)?;
    let Some(name) = names.into_iter().filter(|n| ADMISSION_LOG.is_match(n)).max() else { return none() };
    let path = dir.join(&name);
    let mut f = std::fs::File::open(&path).map_err(|_| Bad)?;
    let len = f.metadata().map_err(|_| Bad)?.len();
    let truncated = len > MAX_ADMISSION_READ;
    if truncated {
        f.seek(SeekFrom::End(-(MAX_ADMISSION_READ as i64))).map_err(|_| Bad)?;
    }
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).map_err(|_| Bad)?;
    let text = String::from_utf8_lossy(&buf);

    let mut last: Option<i64> = None;
    let [mut variant, mut subgoal, mut action, mut result, mut status]: [Option<String>; 5] = Default::default();
    let (mut run, mut step, mut done, mut failed, mut run_done, mut run_failed) = (0, 0i64, 0, 0, 0, 0);
    let (mut in_run, mut ended, mut per_run, mut stopped) = (false, false, false, false);
    let mut admitted: Option<bool> = None;
    let mut runs: HashMap<String, i32> = HashMap::new();
    for line in text.lines() {
        let Ok(Value::Object(e)) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(t) = e.get("host_ms").and_then(Value::as_i64) {
            last = Some(t);
        }
        match tok(&e, "event").as_deref() {
            Some("task_start") => {
                variant = tok(&e, "variant");
                let n = runs.entry(variant.clone().unwrap_or_default()).or_default();
                *n += 1;
                run = *n;
                (in_run, step, subgoal, action, result, status) = (true, 0, None, None, None, None);
            }
            Some("step") => {
                subgoal = tok(&e, "subgoal");
                action = tok(&e, "action");
                result = tok(&e, "result");
                step = tok(&e, "step").and_then(|s| s.parse().ok()).unwrap_or(step);
            }
            Some("task_end") => {
                status = tok(&e, "status");
                if status.as_deref() == Some("done") {
                    done += 1;
                } else {
                    failed += 1;
                }
                in_run = false;
            }
            Some("admission_run") => {
                per_run = true;
                if tok(&e, "status").as_deref() == Some("done") {
                    run_done += 1;
                } else {
                    run_failed += 1;
                }
                in_run = false;
            }
            Some("admission_end") => {
                (ended, in_run) = (true, false);
                stopped = e.get("stopped").is_some_and(Value::is_string);
                admitted = e.get("admitted").and_then(Value::as_bool);
            }
            _ => {}
        }
    }
    if per_run {
        (done, failed) = (run_done, run_failed);
    }
    let written = mtime(&path).duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let age = now - last.unwrap_or(written);
    let state = if ended {
        "completed"
    } else if age < ACTIVE_MS {
        "running"
    } else if in_run {
        "stale"
    } else {
        "idle"
    };
    let task = ADMISSION_LOG.captures(&name).map(|m| m[1].to_string()).unwrap_or_default();
    Ok(json!({
        "state": state, "task": task, "variant": variant, "run": run, "inRun": in_run, "step": step, "subgoal": subgoal,
        "action": action, "result": result, "status": status, "done": done, "failed": failed, "admitted": admitted,
        "stopped": stopped, "ageMs": age.max(0), "truncated": truncated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ludius-console-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn shipped_templates_are_yaml_before_substitution() {
        // the console reads data/templates raw: an unquoted ${MAIL_DOMAIN} in a {...} mapping 503s the Tasks page
        let dir = FsPath::new(env!("CARGO_MANIFEST_DIR")).join("../../data/templates");
        assert!(templates(&dir).is_ok());
    }

    #[test]
    fn dates_and_yaml_scalars() {
        assert!(valid_date("2027-02-03") && !valid_date("2027-2-03") && !valid_date("2027-02-30"));
        let d = tmp("yaml");
        std::fs::write(d.join("a.yaml"), "task: x\nbudget_minutes: 30\nparams: [1, true]\n").unwrap();
        let o = yaml(&d.join("a.yaml")).unwrap().unwrap();
        assert_eq!(o["budget_minutes"], "30");
        assert_eq!(o["params"], json!(["1", "true"]));
        std::fs::write(d.join("b.yaml"), "- not a mapping\n").unwrap();
        assert!(yaml(&d.join("b.yaml")).is_err());
    }

    #[test]
    fn metrics_compare_only_verified_outcomes_and_preserve_missing_values() {
        let runs = tmp("evaluation");
        std::fs::create_dir_all(runs.join("days")).unwrap();
        let event = json!({"event":"item_end","template":"chat_direct_message","status":"done","params":{"message":"Private question?"}});
        let path = runs.join("days/2027-02-02-aberg.jsonl");
        let rejected = json!({"event":"reaction_plan","rejects":["chat_direct_message: to_name: non-ASCII text cannot be typed", "Private"]});
        std::fs::write(&path, format!("{event}\n{rejected}\n")).unwrap();
        let read = || read_day(&runs,"2027-02-02","aberg",true).unwrap().evaluation;
        let first = read();
        assert!(first["duplicates"].is_null() && first["benchmark"].is_null());
        assert_eq!(first["questions"],json!([1,1]));
        assert_eq!(first["blocked"],json!(["Chat search could not type the recipient’s name"]));
        assert!(!first.to_string().contains("Private"));
        std::fs::write(runs.join("days/2027-02-01-aberg.jsonl"), format!("{event}\n{{\"event\":\"day_end\"}}\n")).unwrap();
        assert_eq!(read()["duplicates"],json!([1,1]));
        std::fs::write(&path,format!("{}\n", event.to_string().replace("Private question?", "A new update"))).unwrap();
        assert_eq!(read()["duplicates"],json!([0,1]));
        assert_eq!(read()["questions"],json!([0,1]));
        std::fs::write(&path,format!("{}\n", event.to_string().replace("done","abandoned"))).unwrap();
        assert!(read()["questions"].is_null());
    }

    #[test]
    fn day_and_catalog() {
        let runs = tmp("runs");
        let personas = runs.join("personas");
        for sub in ["plans", "days", "world"] {
            std::fs::create_dir_all(runs.join(sub)).unwrap();
        }
        std::fs::create_dir_all(&personas).unwrap();
        std::fs::write(personas.join("aberg.yaml"), "user: aberg\nname: A Berg\n").unwrap();
        std::fs::write(runs.join("plans/2027-02-03-aberg.yaml"), "persona: aberg\ndate: 2027-02-03\nitems:\n- {at: '09:00', template: t1}\n- {at: '10:00', template: t2}\n").unwrap();
        std::fs::write(
            runs.join("days/2027-02-03-aberg.jsonl"),
            "{\"event\":\"day_start\",\"host_ms\":1}\n{\"event\":\"item_end\",\"at\":\"09:00\",\"template\":\"t1\",\"status\":\"done\"}\n{\"event\":\"reaction_start\",\"logical\":\"2027-02-03T09:15\",\"template\":\"r\",\"context\":\"c\"}\n{\"partial\":",
        )
        .unwrap();
        let c = catalog(&runs, &personas).unwrap();
        let l = &c["latest"][0];
        assert_eq!(l["date"], "2027-02-03");
        assert_eq!(l["done"], 1);
        assert_eq!(l["next"]["template"], "t2");
        assert_eq!(l["reacting"]["at"], "09:15");
        assert_eq!(c["sources"]["narrative"], "missing");
        let lab = tmp("lab");
        std::fs::write(lab.join("range-vms.yml"), "range_personas:\n- user: asjodin\n  vmid: 121\n").unwrap();
        std::fs::write(lab.join("vms.json"), r#"[{"id": 110, "name": "ludius-srv01"}, {"id": 121, "name": "ludius-aberg"}]"#).unwrap();
        assert_eq!(desktops(&lab).unwrap()["asjodin"], "ludius-aberg");
        assert!(desktops(&tmp("nolab")).unwrap().is_empty());
        std::fs::write(lab.join("range-vms.yml"), "range_personas:\n- user: asjodin\n  vmid: 999\n").unwrap();
        assert!(desktops(&lab).is_err());
        std::fs::write(runs.join("plans/2027-02-04-aberg.yaml"), "persona: lnord\ndate: 2027-02-04\n").unwrap();
        assert!(day(&runs, "2027-02-04", "aberg").is_err());
    }

    #[test]
    fn logical_day_status() {
        let runs = tmp("logical");
        std::fs::create_dir_all(runs.join("range")).unwrap();
        std::fs::create_dir_all(runs.join("days")).unwrap();
        let path = runs.join("range/warp.jsonl");
        let mut events = String::new();
        let mut push = |event: Value| {
            events.push_str(&format!("{event}\n"));
            std::fs::write(&path, &events).unwrap();
            run(&runs, now_ms()).unwrap()
        };
        let r = push(json!({"event":"logical_day","date":"2027-01-11"}));
        assert_eq!(r["phase"], "planning");
        assert_eq!(r["date"], "2027-01-11");
        assert_eq!(r["day"], 1);
        assert!(r["clock"].is_null());
        std::fs::create_dir_all(runs.join("plans")).unwrap();
        std::fs::write(runs.join("plans/2027-01-11-aberg.yaml"), "").unwrap();
        assert_eq!(run(&runs, now_ms()).unwrap()["plans"], 1);
        let r = push(json!({"event":"planned","date":"2027-01-11","items":{"aberg":1,"lnord":1}}));
        assert_eq!(r["phase"], "preparing");
        assert_eq!(r["plans"], 2);
        std::fs::write(runs.join("days/2027-01-11-aberg.jsonl"), concat!(
            "{\"event\":\"day_start\",\"items\":1}\n",
            "{\"event\":\"item_end\",\"status\":\"done\"}\n",
            "{\"event\":\"agenda_revision\",\"items\":[{}]}\n",
        )).unwrap();
        let r = run(&runs, now_ms()).unwrap();
        assert_eq!(r["phase"], "running");
        assert_eq!(r["personas"][0]["items"], 2);
        assert_eq!(push(json!({"event":"day","persona":"aberg","result":[]}))["phase"], "running");
        assert_eq!(push(json!({"event":"day","persona":"lnord","result":[]}))["phase"], "finished");
        let r = push(json!({"event":"logical_day","date":"2027-01-12","day":2}));
        assert_eq!(r["day"], 2);
        assert_eq!(r["personas"], json!([]));
        assert_eq!(push(json!({"event":"interrupted"}))["phase"], "stopped");
    }

    #[test]
    fn warp_journal() {
        let runs = tmp("warp");
        std::fs::create_dir_all(runs.join("range")).unwrap();
        std::fs::create_dir_all(runs.join("days")).unwrap();
        std::fs::write(
            runs.join("range/warp.jsonl"),
            "{\"at\":\"2026-10-30T23:09:13\",\"event\":\"clock_set\",\"logical\":\"2027-02-01T22:00:00+01:00\"}\n\
             {\"at\":\"2026-10-30T23:10:55\",\"event\":\"planned\",\"date\":\"2027-02-02\",\"items\":{\"aberg\":9,\"lnord\":0}}\n\
             {\"at\":\"2026-10-30T23:11:00\",\"event\":\"clock_set\",\"logical\":\"2027-02-02T08:00:00+01:00\"}\n",
        )
        .unwrap();
        std::fs::write(runs.join("days/2027-02-02-aberg.jsonl"), "{\"event\":\"day_start\",\"host_ms\":5,\"items\":9}\n").unwrap();
        let r = run(&runs, now_ms()).unwrap();
        assert_eq!(r["phase"], "running");
        assert_eq!(r["day"], 1);
        assert_eq!(r["personas"], json!([{ "user": "aberg", "status": "running", "detail": "", "items": 9, "done": 0 }]));
        assert_eq!(r["clock"]["offset"], 60);
        assert_eq!(r["ops"], Value::Null);
        use std::io::Write as _;
        let mut journal = std::fs::OpenOptions::new().append(true).open(runs.join("range/warp.jsonl")).unwrap();
        writeln!(journal, "{{\"event\":\"no_plan\",\"persona\":\"pvanloon\",\"error\":\"items[0].params.body: expected string\"}}").unwrap();
        let mut recording = std::fs::OpenOptions::new().append(true).open(runs.join("days/2027-02-02-aberg.jsonl")).unwrap();
        writeln!(recording, "{{\"event\":\"item_end\",\"status\":\"done\"}}\n{{\"event\":\"item_end\",\"status\":\"abandoned\"}}").unwrap();
        assert_eq!(run(&runs, now_ms()).unwrap()["personas"][0]["done"], 1);
        writeln!(recording, "{{\"event\":\"wait\",\"reason\":\"foreground unreadable: Outlook\"}}").unwrap();
        let r = run(&runs, now_ms()).unwrap();
        assert_eq!(r["personas"][0]["status"], "blocked");
        assert_eq!(r["personas"][1]["status"], "unplanned");
        assert!(r["personas"][1]["detail"].as_str().unwrap().contains("expected string"));
        writeln!(journal, "{{\"event\":\"interrupted\"}}").unwrap();
        assert_eq!(run(&runs, now_ms()).unwrap()["personas"][0]["status"], "stopped");
        writeln!(recording, "{{\"event\":\"day_end\"}}").unwrap();
        assert_eq!(run(&runs, now_ms()).unwrap()["personas"][0]["status"], "done");
        // only the last ops run counts, each step at its latest status, the end line as the run's status
        std::fs::write(
            runs.join("ops.jsonl"),
            "{\"at\":\"2026-10-30T20:00:00Z\",\"event\":\"preflight\",\"step\":\"begin\",\"status\":\"running\"}
             {\"at\":\"2026-10-30T20:00:01Z\",\"event\":\"preflight\",\"step\":\"end\",\"status\":\"ok\"}
             {\"at\":\"2026-10-31T09:00:00Z\",\"event\":\"rollback\",\"step\":\"begin\",\"status\":\"running\",\"detail\":\"3 servers\"}
             {\"event\":\"rollback\",\"step\":\"idle\",\"status\":\"running\"}
             {\"event\":\"rollback\",\"step\":\"idle\",\"status\":\"ok\"}
             {\"event\":\"rollback\",\"step\":\"rollback\",\"status\":\"failed\",\"detail\":\"failed on: 121\"}
             {\"event\":\"rollback\",\"step\":\"end\",\"status\":\"failed\"}
",
        )
        .unwrap();
        let o = &run(&runs, now_ms()).unwrap()["ops"];
        assert_eq!((o["kind"].as_str(), o["status"].as_str(), o["summary"].as_str()), (Some("rollback"), Some("failed"), Some("3 servers")));
        assert_eq!(o["steps"], json!([{ "step": "idle", "status": "ok", "detail": "" }, { "step": "rollback", "status": "failed", "detail": "failed on: 121" }]));
    }

    #[test]
    fn warp_live_stages() {
        let runs = tmp("stages");
        std::fs::create_dir_all(runs.join("range")).unwrap();
        let set_ts = parse_time("2026-10-30T23:09:13").unwrap().timestamp_millis();
        std::fs::write(
            runs.join("range/warp.jsonl"),
            "{\"at\":\"2026-10-30T23:09:13\",\"event\":\"clock_set\",\"logical\":\"2027-02-01T22:00:00+01:00\"}\n",
        )
        .unwrap();
        std::fs::write(
            runs.join("range/stage-aberg.json"),
            json!({"user":"aberg","phase":"planning","stage":"draft","detail":"Writing day plan with LLM","date":"2027-02-02","at_ms":set_ts + 2000}).to_string(),
        )
        .unwrap();
        std::fs::write(
            runs.join("range/stage-lnord.json"),
            json!({"user":"lnord","phase":"planning","stage":"planned","detail":"Plan ready (7 items)","date":"2027-02-02","at_ms":set_ts + 3000}).to_string(),
        )
        .unwrap();
        let r = run(&runs, set_ts + 5000).unwrap();
        assert_eq!(r["phase"], "planning");
        assert_eq!(r["date"], "2027-02-02");
        assert_eq!(r["phaseAgeMs"], 5000);
        assert_eq!(r["personas"][0]["user"], "aberg");
        assert_eq!(r["personas"][0]["status"], "running");
        assert_eq!(r["personas"][0]["stage"], "draft");
        assert_eq!(r["personas"][0]["detail"], "Writing day plan with LLM");
        assert_eq!(r["personas"][1]["user"], "lnord");
        assert_eq!(r["personas"][1]["status"], "done");
        assert_eq!(r["personas"][1]["stage"], "planned");
    }
}
