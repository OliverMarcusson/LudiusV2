//! Company catalogue API for ludius-console. Reads `<companies>/<slug>/{company,narrative}.yaml` and `staff/*.yaml`
//! directly (read-only, works without run control); every change (new, add staff, activate, remove) shells out to
//! `$LUDIUS_BIN company ...` as the single console company job, never reimplementing generation or activation.
//! The company's logo and staff portraits (`<slug>/portraits/`) are served from the catalogue as they are.
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::Path as FsPath;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::portraits::{mime, version};
use crate::runs::known_personas;
use crate::{App, now_ms, origin_ok, problem};

const LOG_LIMIT: usize = 200;
const SIZE: std::ops::RangeInclusive<u32> = 4..=40;
const ADD: std::ops::RangeInclusive<u32> = 1..=20;

static SLUG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9-]{1,64}$").unwrap());
static USER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9]{1,9}$").unwrap());

#[derive(Default)]
struct JobState {
    active: bool,
    kind: String, // "new" | "staff" | "images" | "activate" | "remove" | ""
    slug: Option<String>,
    started_at: Option<i64>,
    ended_at: Option<i64>,
    exit_code: Option<i32>,
    error: Option<String>,
    /// The last stdout line that parsed as JSON.
    result: Option<Value>,
    last_stderr: Option<String>,
    logs: VecDeque<String>,
}

/// The one console company job. Exclusion against runs lives in the run controller (`begin_company_job`).
#[derive(Clone, Default)]
pub struct Jobs(Arc<Mutex<JobState>>);

impl Jobs {
    pub fn is_active(&self) -> bool {
        self.0.lock().unwrap().active
    }

    /// Claims the single job slot; false if a job already holds it.
    pub fn claim(&self) -> bool {
        let mut st = self.0.lock().unwrap();
        !std::mem::replace(&mut st.active, true)
    }

    pub fn release(&self) {
        self.0.lock().unwrap().active = false;
    }

    fn push(&self, line: String, stdout: bool) {
        let mut st = self.0.lock().unwrap();
        if stdout {
            let t = line.trim_start();
            if (t.starts_with('{') || t.starts_with('['))
                && let Ok(v) = serde_json::from_str::<Value>(t)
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
            "slug": st.slug,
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
        .route("/companies", get(list))
        .route("/companies/job", get(job))
        .route("/companies/new", post(new))
        .route("/companies/{slug}", get(show))
        .route("/companies/{slug}/staff", post(staff))
        .route("/companies/{slug}/images", post(images))
        .route("/companies/{slug}/logo", get(logo))
        .route("/companies/{slug}/portraits/{user}", get(portrait))
        .route("/companies/{slug}/activate", post(activate))
        .route("/companies/{slug}/remove", post(remove))
}

// --- validation and argv -----------------------------------------------------------------------

/// Trimmed optional text: blank is `None`; too long or control characters are errors. Single-line fields
/// may not start with `-` (they are passed as a flag's value).
fn text(label: &str, v: &Option<String>, max: usize, multiline: bool) -> Result<Option<String>, String> {
    let Some(v) = v.as_deref().map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
    if v.chars().count() > max {
        return Err(format!("{label} is too long (at most {max} characters)"));
    }
    if v.chars().any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t'))) {
        return Err(format!("{label} has control characters"));
    }
    if !multiline && v.starts_with('-') {
        return Err(format!("{label} may not start with '-'"));
    }
    Ok(Some(v.to_string()))
}

pub fn valid_slug(slug: &str) -> bool {
    SLUG_RE.is_match(slug)
}

/// Every field is optional: Ludius invents whatever is missing.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub industry: Option<String>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub size: Option<u32>,
    #[serde(default)]
    pub departments: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub seed: Option<u64>,
}

pub fn build_new(req: &NewRequest) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = vec!["company".into(), "new".into()];
    for (flag, label, value) in [("--name", "Name", &req.name), ("--industry", "Industry", &req.industry), ("--city", "City", &req.city), ("--country", "Country", &req.country)] {
        if let Some(v) = text(label, value, 80, false)? {
            args.extend([flag.into(), v]);
        }
    }
    if let Some(n) = req.size {
        if !SIZE.contains(&n) {
            return Err("Staff size must be between 4 and 40".into());
        }
        args.extend(["--size".into(), n.to_string()]);
    }
    let mut departments = Vec::new();
    for d in &req.departments {
        let Some(d) = text("Department", &Some(d.clone()), 40, false)? else { continue };
        if d.contains(',') {
            return Err("Department names may not contain commas".into());
        }
        departments.push(d);
    }
    if departments.len() > 20 {
        return Err("At most 20 departments".into());
    }
    if !departments.is_empty() {
        args.extend(["--departments".into(), departments.join(",")]);
    }
    if let Some(v) = text("Notes", &req.notes, 2000, true)? {
        args.extend(["--notes".into(), v]);
    }
    if let Some(seed) = req.seed {
        args.extend(["--seed".into(), seed.to_string()]);
    }
    args.push("--json".into());
    Ok(args)
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaffRequest {
    pub count: u32,
    #[serde(default)]
    pub roles: Option<String>,
}

pub fn build_staff(slug: &str, req: &StaffRequest) -> Result<Vec<String>, String> {
    if !ADD.contains(&req.count) {
        return Err("Add between 1 and 20 people".into());
    }
    let mut args: Vec<String> = vec!["company".into(), "staff".into(), slug.into(), "--add".into(), req.count.to_string()];
    if let Some(v) = text("Role hints", &req.roles, 500, true)? {
        args.extend(["--roles".into(), v]);
    }
    args.push("--json".into());
    Ok(args)
}

#[derive(Clone, Default, Deserialize)]
pub struct ImagesRequest {
    /// Regenerate every image, not only the missing ones.
    #[serde(default)]
    pub all: bool,
}

pub fn build_images(slug: &str, req: &ImagesRequest) -> Vec<String> {
    vec!["company".into(), "images".into(), slug.into(), if req.all { "--all" } else { "--missing" }.into(), "--json".into()]
}

#[derive(Clone, Deserialize)]
pub struct ActivateRequest {
    #[serde(default)]
    pub users: Vec<String>,
}

/// `staff`: the company's staff users; `desktops`: how many personas the range has now.
pub fn build_activate(slug: &str, req: &ActivateRequest, staff: &[String], desktops: usize) -> Result<Vec<String>, String> {
    let mut users: Vec<&str> = Vec::new();
    for u in &req.users {
        let u = u.trim();
        if !USER_RE.is_match(u) {
            return Err(format!("Invalid user: {u:?}"));
        }
        if !staff.iter().any(|s| s == u) {
            return Err(format!("{u} is not on this company's staff"));
        }
        if users.contains(&u) {
            return Err(format!("{u} is chosen twice"));
        }
        users.push(u);
    }
    if desktops == 0 {
        return Err("The range has no desktops to activate on".into());
    }
    if users.len() != desktops {
        return Err(format!("Choose exactly {desktops} people for the range's {desktops} desktops (got {})", users.len()));
    }
    Ok(vec!["company".into(), "activate".into(), slug.into(), "--users".into(), users.join(","), "--json".into()])
}

/// The contract gives `remove` no `--json`; the console synthesises its result on exit 0.
pub fn build_remove(slug: &str) -> Vec<String> {
    vec!["company".into(), "remove".into(), slug.into()]
}

// --- reading the catalogue ---------------------------------------------------------------------

/// `Ok(None)` when the file does not exist; unreadable or malformed is `Err`.
fn read_yaml(path: &FsPath) -> Result<Option<Value>, ()> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_yaml::from_str::<Value>(&text).map(Some).map_err(|_| ()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

fn active_slug(dir: &FsPath) -> String {
    std::fs::read_to_string(dir.join("active")).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn str_of<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    path.iter().try_fold(v, |v, k| v.get(*k)).and_then(Value::as_str).unwrap_or("")
}

fn first(parts: &[&str]) -> String {
    parts.iter().find(|p| !p.is_empty()).copied().unwrap_or("").to_string()
}

/// `url?v=<mtime>` when `path` holds a valid image (the logo is PNG only).
fn image_url(path: &FsPath, png_only: bool, url: String) -> Option<String> {
    ludius::images::is_image(path, png_only).then(|| format!("{url}?v={}", version(path)))
}

fn logo_url(root: &FsPath, slug: &str) -> Option<String> {
    image_url(&root.join("portraits").join("company.logo"), true, format!("/api/companies/{slug}/logo"))
}

pub fn list_companies(dir: &FsPath) -> Result<Value, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!([])),
        Err(_) => return Err("Company catalogue is unreadable".into()),
    };
    let active = active_slug(dir);
    let mut rows: Vec<Value> = Vec::new();
    for e in entries.flatten() {
        let slug = e.file_name().to_string_lossy().into_owned();
        if !valid_slug(&slug) || !e.path().is_dir() {
            continue;
        }
        let bad = || format!("Company {slug} is unreadable or malformed");
        // No company.yaml: still being generated.
        let Some(meta) = read_yaml(&e.path().join("company.yaml")).map_err(|()| bad())? else { continue };
        let narrative = read_yaml(&e.path().join("narrative.yaml")).map_err(|()| bad())?.unwrap_or(Value::Null);
        let staff = narrative.get("people").and_then(Value::as_array).map_or(0, Vec::len);
        rows.push(json!({
            "slug": slug,
            "company": first(&[str_of(&narrative, &["company"]), str_of(&meta, &["brief", "name"]), &slug]),
            "city": first(&[str_of(&narrative, &["city"]), str_of(&meta, &["brief", "city"])]),
            "industry": first(&[str_of(&narrative, &["industry"]), str_of(&meta, &["brief", "industry"])]),
            "staff": staff,
            "logo": logo_url(&e.path(), &slug),
            "created": str_of(&meta, &["created"]),
            "active": slug == active,
        }));
    }
    rows.sort_by(|a, b| str_of(b, &["created"]).cmp(str_of(a, &["created"])).then_with(|| str_of(a, &["slug"]).cmp(str_of(b, &["slug"]))));
    Ok(Value::Array(rows))
}

/// Sorted `*.yaml` stems (`yaml`) or sub-folder names; a missing folder is empty.
fn dir_names(dir: &FsPath, yaml: bool) -> Result<Vec<String>, ()> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err(()),
    };
    let mut names = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        let name = if yaml {
            if p.extension().is_some_and(|x| x == "yaml") { p.file_stem().and_then(|s| s.to_str()).map(String::from) } else { None }
        } else if p.is_dir() {
            Some(e.file_name().to_string_lossy().into_owned())
        } else {
            None
        };
        names.extend(name);
    }
    names.sort();
    Ok(names)
}

/// Only the fields the console shows (personas may carry more).
fn pick(v: &Value, fields: &[&str]) -> Value {
    Value::Object(fields.iter().filter_map(|k| v.get(*k).filter(|x| !x.is_null()).map(|x| (k.to_string(), x.clone()))).collect())
}

/// `Ok(None)`: no such company.
pub fn show_company(dir: &FsPath, slug: &str) -> Result<Option<Value>, String> {
    let root = dir.join(slug);
    let bad = || format!("Company {slug} is unreadable or malformed");
    let Some(meta) = read_yaml(&root.join("company.yaml")).map_err(|()| bad())? else { return Ok(None) };
    let narrative = read_yaml(&root.join("narrative.yaml")).map_err(|()| bad())?.ok_or_else(bad)?;
    let staff = dir_names(&root.join("staff"), true)
        .map_err(|()| bad())?
        .iter()
        .map(|u| Ok(pick(&read_yaml(&root.join("staff").join(format!("{u}.yaml"))).map_err(|()| bad())?.ok_or_else(bad)?, &["user", "name", "role", "department", "hours", "style", "risk_profile", "tz"])))
        .collect::<Result<Vec<_>, String>>()?;
    let mut story = pick(&narrative, &["company", "city", "summary", "projects", "events", "history", "revised"]);
    story["people"] = Value::Array(narrative.get("people").and_then(Value::as_array).map_or(vec![], |p| p.iter().map(|x| pick(x, &["user", "name", "role", "department", "manager"])).collect()));
    let mut history = dir_names(&root.join("history"), false).map_err(|()| bad())?;
    history.reverse();
    // Everyone on the org chart, as the CLI counts them: what `company images` would still make.
    let users: Vec<String> = story["people"].as_array().into_iter().flatten().filter_map(|p| p["user"].as_str()).filter(|u| USER_RE.is_match(u)).map(String::from).collect();
    let logo = logo_url(&root, slug);
    let mut missing: Vec<String> = logo.is_none().then(|| "company.logo".to_string()).into_iter().collect();
    let mut portraits = serde_json::Map::new();
    for u in &users {
        match image_url(&root.join("portraits").join(format!("{u}.image")), false, format!("/api/companies/{slug}/portraits/{u}")) {
            Some(url) => drop(portraits.insert(u.clone(), json!(url))),
            None => missing.push(format!("{u}.image")),
        }
    }
    let images = json!({ "logo": logo, "portraits": portraits, "missing": missing });
    Ok(Some(json!({ "meta": meta, "narrative": story, "staff": staff, "active": active_slug(dir) == slug, "history": history, "images": images })))
}

async fn list(State(app): State<App>) -> Response {
    match list_companies(&app.cfg.companies) {
        Ok(v) => Json(v).into_response(),
        Err(why) => problem(StatusCode::SERVICE_UNAVAILABLE, &why),
    }
}

async fn show(State(app): State<App>, Path(slug): Path<String>) -> Response {
    if !valid_slug(&slug) {
        return problem(StatusCode::BAD_REQUEST, "Invalid company slug");
    }
    match show_company(&app.cfg.companies, &slug) {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => problem(StatusCode::NOT_FOUND, "Unknown company"),
        Err(why) => problem(StatusCode::SERVICE_UNAVAILABLE, &why),
    }
}

fn serve(path: std::path::PathBuf, png_only: bool) -> Response {
    let Ok(bytes) = std::fs::read(path) else { return StatusCode::NOT_FOUND.into_response() };
    match mime(&bytes) {
        "image/png" => {}
        "image/jpeg" | "image/webp" if !png_only => {}
        _ => return StatusCode::NOT_FOUND.into_response(),
    }
    ([(header::CONTENT_TYPE, mime(&bytes))], Body::from(bytes)).into_response()
}

async fn logo(State(app): State<App>, Path(slug): Path<String>) -> Response {
    if !valid_slug(&slug) {
        return StatusCode::NOT_FOUND.into_response();
    }
    serve(app.cfg.companies.join(slug).join("portraits").join("company.logo"), true)
}

async fn portrait(State(app): State<App>, Path((slug, user)): Path<(String, String)>) -> Response {
    if !valid_slug(&slug) || !USER_RE.is_match(&user) {
        return StatusCode::NOT_FOUND.into_response();
    }
    serve(app.cfg.companies.join(slug).join("portraits").join(format!("{user}.image")), false)
}

async fn job(State(app): State<App>) -> Response {
    Json(app.runs.company.snapshot(app.runs.enabled())).into_response()
}

// --- running the CLI ---------------------------------------------------------------------------

fn gate(app: &App, headers: &HeaderMap) -> Result<(), Response> {
    if !origin_ok(app, headers) {
        return Err(problem(StatusCode::FORBIDDEN, "Cross-origin request refused"));
    }
    if !app.runs.enabled() {
        return Err(problem(StatusCode::FORBIDDEN, "Company changes are disabled on this read-only console"));
    }
    Ok(())
}

fn existing(app: &App, slug: &str) -> Result<(), Response> {
    if !valid_slug(slug) {
        return Err(problem(StatusCode::BAD_REQUEST, "Invalid company slug"));
    }
    if !app.cfg.companies.join(slug).join("company.yaml").is_file() {
        return Err(problem(StatusCode::NOT_FOUND, "Unknown company"));
    }
    Ok(())
}

/// Reserves the company-job slot in the run controller, spawns the CLI and follows it to the end.
/// `idle_range`: the job rewrites the range, so no console run may be active.
fn start_job(app: &App, kind: &'static str, slug: Option<String>, args: Vec<String>, idle_range: bool) -> Response {
    if let Err(why) = app.runs.begin_company_job(idle_range) {
        return problem(StatusCode::CONFLICT, &why);
    }
    let bin = app.runs.ludius_bin();
    let mut cmd = if let Some(script) = std::env::var_os("CONSOLE_COMPANY_SCRIPT").filter(|_| kind == "activate" || kind == "remove") {
        crate::infra::script_command(std::path::Path::new(&script))
    } else {
        Command::new(&bin)
    };
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.args(&args)
        // The CLI and the console must agree on where the catalogue and the range live.
        .env("LUDIUS_COMPANIES", &app.cfg.companies)
        .env("LUDIUS_RUNS", &app.cfg.runs)
        .env("LUDIUS_PERSONAS", &app.cfg.personas)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // the planner and the image calls use the key the console itself was given (a key file too)
    if let Some(key) = crate::portraits::key(app) {
        cmd.env("OPENROUTER_API_KEY", key);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            app.runs.company.release();
            return problem(StatusCode::INTERNAL_SERVER_ERROR, &format!("Failed to start {}: {e}", bin.display()));
        }
    };
    {
        let mut st = app.runs.company.0.lock().unwrap();
        *st = JobState { active: true, kind: kind.into(), slug: slug.clone(), started_at: Some(now_ms()), ..Default::default() };
        st.logs.push_back(format!("$ {} {}", bin.display(), args.join(" ")));
    }
    let jobs = app.runs.company.clone();
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    tokio::spawn(async move {
        let read = |s: Option<tokio::process::ChildStdout>, jobs: Jobs| async move {
            if let Some(s) = s {
                let mut lines = BufReader::new(s).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    jobs.push(line, true);
                }
            }
        };
        let out = tokio::spawn(read(stdout, jobs.clone()));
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
        {
            let mut st = jobs.0.lock().unwrap();
            st.active = false;
            st.ended_at = Some(now_ms());
            match wait {
                Ok(status) => {
                    let code = status.code().unwrap_or(-1);
                    st.exit_code = Some(code);
                    if code != 0 {
                        let tail = st.last_stderr.as_deref().map(|l| format!(": {l}")).unwrap_or_default();
                        st.error = Some(format!("ludius company {} exited with code {code}{tail}", st.kind));
                    } else if st.kind == "remove" && st.result.is_none() {
                        st.result = Some(json!({ "slug": st.slug, "removed": true }));
                    }
                }
                Err(e) => {
                    st.exit_code = Some(-1);
                    st.error = Some(format!("Failed waiting on process: {e}"));
                }
            }
        }
    });
    (StatusCode::ACCEPTED, Json(app.runs.company.snapshot(true))).into_response()
}

async fn new(State(app): State<App>, headers: HeaderMap, Json(req): Json<NewRequest>) -> Response {
    if let Err(r) = gate(&app, &headers) {
        return r;
    }
    match build_new(&req) {
        Ok(args) => start_job(&app, "new", None, args, false),
        Err(why) => problem(StatusCode::BAD_REQUEST, &why),
    }
}

async fn staff(State(app): State<App>, headers: HeaderMap, Path(slug): Path<String>, Json(req): Json<StaffRequest>) -> Response {
    if let Err(r) = gate(&app, &headers).and_then(|()| existing(&app, &slug)) {
        return r;
    }
    match build_staff(&slug, &req) {
        Ok(args) => start_job(&app, "staff", Some(slug), args, false),
        Err(why) => problem(StatusCode::BAD_REQUEST, &why),
    }
}

async fn images(State(app): State<App>, headers: HeaderMap, Path(slug): Path<String>, Json(req): Json<ImagesRequest>) -> Response {
    if let Err(r) = gate(&app, &headers).and_then(|()| existing(&app, &slug)) {
        return r;
    }
    start_job(&app, "images", Some(slug.clone()), build_images(&slug, &req), false)
}

async fn activate(State(app): State<App>, headers: HeaderMap, Path(slug): Path<String>, Json(req): Json<ActivateRequest>) -> Response {
    if let Err(r) = gate(&app, &headers).and_then(|()| existing(&app, &slug)) {
        return r;
    }
    let Ok(staff) = dir_names(&app.cfg.companies.join(&slug).join("staff"), true) else {
        return problem(StatusCode::SERVICE_UNAVAILABLE, "Company staff is unreadable");
    };
    match build_activate(&slug, &req, &staff, known_personas(&app.cfg.personas).len()) {
        Ok(args) => start_job(&app, "activate", Some(slug), args, true),
        Err(why) => problem(StatusCode::BAD_REQUEST, &why),
    }
}

async fn remove(State(app): State<App>, headers: HeaderMap, Path(slug): Path<String>) -> Response {
    if let Err(r) = gate(&app, &headers).and_then(|()| existing(&app, &slug)) {
        return r;
    }
    if active_slug(&app.cfg.companies) == slug {
        return problem(StatusCode::CONFLICT, "The company active on the range cannot be removed");
    }
    start_job(&app, "remove", Some(slug.clone()), build_remove(&slug), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn builds_argv_for_each_action() {
        assert_eq!(build_new(&NewRequest::default()).unwrap(), s(&["company", "new", "--json"]));
        let req = NewRequest {
            name: Some("  Nordlys AB ".into()),
            industry: Some("Energy".into()),
            city: Some("Umeå".into()),
            country: Some("Sweden".into()),
            size: Some(18),
            departments: s(&["Sales", " Ops ", ""]),
            notes: Some("Family run;\nno `shell` $(here)".into()),
            seed: Some(7),
        };
        assert_eq!(
            build_new(&req).unwrap(),
            s(&["company", "new", "--name", "Nordlys AB", "--industry", "Energy", "--city", "Umeå", "--country", "Sweden", "--size", "18", "--departments", "Sales,Ops", "--notes", "Family run;\nno `shell` $(here)", "--seed", "7", "--json"])
        );
        let staff = StaffRequest { count: 3, roles: Some("two engineers".into()) };
        assert_eq!(build_staff("nordlys-ab", &staff).unwrap(), s(&["company", "staff", "nordlys-ab", "--add", "3", "--roles", "two engineers", "--json"]));
        assert_eq!(build_staff("x", &StaffRequest { count: 1, roles: Some("  ".into()) }).unwrap(), s(&["company", "staff", "x", "--add", "1", "--json"]));
        let crew = s(&["aberg", "lnord", "kdahl"]);
        let act = ActivateRequest { users: s(&["lnord", "aberg"]) };
        assert_eq!(build_activate("nordlys-ab", &act, &crew, 2).unwrap(), s(&["company", "activate", "nordlys-ab", "--users", "lnord,aberg", "--json"]));
        assert_eq!(build_remove("nordlys-ab"), s(&["company", "remove", "nordlys-ab"]));
        assert_eq!(build_images("nordlys-ab", &ImagesRequest::default()), s(&["company", "images", "nordlys-ab", "--missing", "--json"]));
        assert_eq!(build_images("x", &ImagesRequest { all: true }), s(&["company", "images", "x", "--all", "--json"]));
    }

    #[test]
    fn rejects_bad_requests() {
        let bad_new = |f: fn(&mut NewRequest)| {
            let mut r = NewRequest::default();
            f(&mut r);
            assert!(build_new(&r).is_err());
        };
        bad_new(|r| r.size = Some(3));
        bad_new(|r| r.size = Some(41));
        bad_new(|r| r.name = Some("x".repeat(81)));
        bad_new(|r| r.name = Some("--json".into()));
        bad_new(|r| r.city = Some("Ume\u{0}å".into()));
        bad_new(|r| r.notes = Some("x".repeat(2001)));
        bad_new(|r| r.departments = s(&["a,b"]));
        bad_new(|r| r.departments = (0..21).map(|i| format!("d{i}")).collect());
        assert!(build_new(&NewRequest { size: Some(4), ..Default::default() }).is_ok());
        assert!(build_new(&NewRequest { size: Some(40), ..Default::default() }).is_ok());

        assert!(build_staff("x", &StaffRequest { count: 0, roles: None }).is_err());
        assert!(build_staff("x", &StaffRequest { count: 21, roles: None }).is_err());
        assert!(build_staff("x", &StaffRequest { count: 20, roles: None }).is_ok());

        let crew = s(&["aberg", "lnord", "kdahl"]);
        let act = |u: &[&str], n: usize| build_activate("x", &ActivateRequest { users: s(u) }, &crew, n);
        assert!(act(&["aberg", "lnord"], 2).is_ok());
        assert!(act(&["aberg"], 2).is_err()); // too few
        assert!(act(&["aberg", "lnord", "kdahl"], 2).is_err()); // too many
        assert!(act(&["aberg", "aberg"], 2).is_err()); // duplicate
        assert!(act(&["aberg", "nobody"], 2).is_err()); // not on staff
        assert!(act(&["aberg", "../evil"], 2).is_err()); // not a user id
        assert!(act(&["Aberg", "lnord"], 2).is_err());
        assert!(act(&[], 0).is_err());

        assert!(valid_slug("nordlys-2"));
        assert!(!valid_slug("") && !valid_slug("A") && !valid_slug("a/b") && !valid_slug("..") && !valid_slug(&"a".repeat(65)));
    }

    #[test]
    fn reads_the_catalogue_from_disk() {
        let dir = std::env::temp_dir().join(format!("ludius-companies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let one = dir.join("nordlys-ab");
        std::fs::create_dir_all(one.join("staff")).unwrap();
        std::fs::create_dir_all(one.join("history/20261201T100000")).unwrap();
        std::fs::create_dir_all(dir.join("half-done")).unwrap(); // no company.yaml yet
        std::fs::write(one.join("company.yaml"), "slug: nordlys-ab\ncreated: 2026-12-18T10:00:00+01:00\nbrief: {name: '', industry: Energy, city: '', country: '', size: 0, departments: [], notes: '', seed: 0}\n").unwrap();
        std::fs::write(one.join("narrative.yaml"), "company: Nordlys AB\ncity: Umeå\nsummary: Hi\npeople:\n- {user: aberg, name: A B, role: CEO, department: Mgmt}\n- {user: lnord, name: L N, role: Dev, department: Eng, manager: aberg}\n").unwrap();
        std::fs::write(one.join("staff/aberg.yaml"), "user: aberg\nname: A B\n").unwrap();
        std::fs::write(dir.join("active"), "nordlys-ab\n").unwrap();

        let list = list_companies(&dir).unwrap();
        assert_eq!(list, json!([{ "slug": "nordlys-ab", "company": "Nordlys AB", "city": "Umeå", "industry": "Energy", "staff": 2, "logo": null, "created": "2026-12-18T10:00:00+01:00", "active": true }]));
        let shown = show_company(&dir, "nordlys-ab").unwrap().unwrap();
        assert_eq!(shown["images"], json!({ "logo": null, "portraits": {}, "missing": ["company.logo", "aberg.image", "lnord.image"] }));
        assert_eq!(shown["staff"][0]["user"], "aberg");
        assert_eq!(shown["history"], json!(["20261201T100000"]));
        assert_eq!(shown["active"], true);
        assert!(show_company(&dir, "half-done").unwrap().is_none());

        // images: only valid files count; the logo must be a PNG; the served bytes are sniffed, not trusted
        let png = [137u8, 80, 78, 71, 13, 10, 26, 10, 0];
        std::fs::create_dir_all(one.join("portraits")).unwrap();
        std::fs::write(one.join("portraits/company.logo"), png).unwrap();
        std::fs::write(one.join("portraits/aberg.image"), [255u8, 216, 255, 0]).unwrap();
        std::fs::write(one.join("portraits/lnord.image"), "<html>").unwrap();
        let shown = show_company(&dir, "nordlys-ab").unwrap().unwrap();
        assert!(shown["images"]["logo"].as_str().unwrap().starts_with("/api/companies/nordlys-ab/logo?v="));
        assert_eq!(shown["images"]["portraits"].as_object().unwrap().keys().collect::<Vec<_>>(), ["aberg"]);
        assert_eq!(shown["images"]["missing"], json!(["lnord.image"]));
        assert!(list_companies(&dir).unwrap()[0]["logo"].is_string());
        assert_eq!(serve(one.join("portraits/company.logo"), true).status(), StatusCode::OK);
        assert_eq!(serve(one.join("portraits/aberg.image"), false).headers()[header::CONTENT_TYPE], "image/jpeg");
        assert_eq!(serve(one.join("portraits/aberg.image"), true).status(), StatusCode::NOT_FOUND);
        assert_eq!(serve(one.join("portraits/lnord.image"), false).status(), StatusCode::NOT_FOUND);
        assert_eq!(serve(one.join("portraits/nobody.image"), false).status(), StatusCode::NOT_FOUND);
        assert_eq!(list_companies(&dir.join("missing")).unwrap(), json!([]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
