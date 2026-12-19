//! Persona portraits and the company logo: generated on request through OpenRouter, stored under
//! runs/portraits. Generation needs an allowed Origin and a JSON request, one image at a time.
use crate::console::{USER, catalog};
use crate::{App, origin_ok, problem};
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

pub use ludius::images::mime;
use ludius::images::{ENDPOINT, extract, logo_payload, portrait_payload};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/portraits", get(list))
        .route("/portraits/{user}", get(portrait).post(generate_portrait))
        .route("/logo", get(logo).post(generate_logo))
}

pub fn key(app: &App) -> Option<String> {
    if let Some(k) = &app.cfg.openrouter_key {
        return Some(k.clone());
    }
    // The key alone, or an env file with an OPENROUTER_API_KEY= line.
    let text = std::fs::read_to_string(app.cfg.openrouter_key_file.as_ref()?).ok()?;
    let key = match text.lines().find_map(|l| l.strip_prefix("OPENROUTER_API_KEY=")) {
        Some(k) => k,
        None if !text.contains('=') => text.trim(),
        None => return None,
    };
    Some(key.trim().trim_matches(['"', '\'']).to_string()).filter(|k| !k.is_empty())
}

fn file_for(app: &App, user: &str) -> PathBuf {
    app.cfg.portraits.join(format!("{user}.image"))
}

fn logo_file(app: &App) -> PathBuf {
    app.cfg.portraits.join("company.logo")
}

pub fn version(p: &std::path::Path) -> u128 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() / 100)
}

async fn list(State(app): State<App>) -> Response {
    let images: BTreeMap<String, String> = std::fs::read_dir(&app.cfg.portraits)
        .map(|d| {
            d.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "image"))
                .filter_map(|p| {
                    let user = p.file_stem()?.to_string_lossy().into_owned();
                    USER.is_match(&user).then(|| (user.clone(), format!("/api/portraits/{user}?v={}", version(&p))))
                })
                .collect()
        })
        .unwrap_or_default();
    let logo = logo_file(&app);
    let logo = logo.is_file().then(|| format!("/api/logo?v={}", version(&logo)));
    axum::Json(json!({ "enabled": key(&app).is_some(), "images": images, "logo": logo })).into_response()
}

fn image(path: PathBuf, png_only: bool) -> Response {
    match std::fs::read(path) {
        Ok(b) => {
            let m = if png_only { "image/png" } else { mime(&b) };
            ([(header::CONTENT_TYPE, m)], Body::from(b)).into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn portrait(State(app): State<App>, Path(user): Path<String>) -> Response {
    if !USER.is_match(&user) {
        return StatusCode::NOT_FOUND.into_response();
    }
    image(file_for(&app, &user), false)
}

async fn logo(State(app): State<App>) -> Response {
    image(logo_file(&app), true)
}

fn refused(app: &App, h: &HeaderMap) -> Option<Response> {
    if h.get(header::ORIGIN).is_none() || !origin_ok(app, h) {
        return Some(StatusCode::FORBIDDEN.into_response());
    }
    let ct = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let essence = ct.split(';').next().unwrap_or("").trim().to_lowercase();
    (essence != "application/json" && !essence.ends_with("+json")).then(|| StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response())
}

enum Fail {
    Generate(String),
    Storage,
}

async fn guarded(app: &App, what: &str, work: impl Future<Output = Result<Response, Fail>>) -> Response {
    let Ok(_gate) = app.image_gate.try_lock() else {
        return (StatusCode::CONFLICT, axum::Json(json!({ "error": "Another image is being generated. Try again when it finishes." }))).into_response();
    };
    match work.await {
        Ok(r) => r,
        Err(Fail::Generate(detail)) if !detail.is_empty() => problem(StatusCode::BAD_GATEWAY, &detail),
        Err(Fail::Generate(_)) => problem(StatusCode::BAD_GATEWAY, &format!("{what} generation failed. The existing image was kept; try again.")),
        Err(Fail::Storage) => problem(StatusCode::SERVICE_UNAVAILABLE, &format!("{what} storage or persona data is unavailable.")),
    }
}

fn saved() -> Result<Response, Fail> {
    Ok(axum::Json(json!({ "saved": true })).into_response())
}

async fn generate(app: &App, target: PathBuf, payload: Value, png_only: bool) -> Result<Response, Fail> {
    let Some(key) = key(app) else {
        return Ok(problem(StatusCode::SERVICE_UNAVAILABLE, "OpenRouter image generation is not configured."));
    };
    // Counted like the CLI's images (LUDIUS_CAP_IMAGE): a reached cap or an unusable counter sends nothing.
    match tokio::task::spawn_blocking(|| ludius::calls::count("image")).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(Fail::Generate(format!("Image generation is not allowed now: {e:#}"))),
        Err(_) => return Err(Fail::Generate(String::new())),
    }
    let mut res = app.http.post(ENDPOINT).bearer_auth(key).json(&payload).send().await.map_err(|_| Fail::Generate(String::new()))?;
    if !res.status().is_success() {
        return Err(Fail::Generate(format!("OpenRouter image generation failed (HTTP {}).", res.status().as_u16())));
    }
    let mut raw = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| Fail::Generate(String::new()))? {
        raw.extend_from_slice(&chunk);
        if raw.len() > ludius::images::MAX_BODY {
            return Err(Fail::Generate("OpenRouter returned an oversized response.".into()));
        }
    }
    let body: Value = serde_json::from_slice(&raw).map_err(|_| Fail::Generate(String::new()))?;
    let img = extract(&body, png_only).map_err(Fail::Generate)?;
    std::fs::create_dir_all(&app.cfg.portraits).map_err(|_| Fail::Storage)?;
    let tmp = target.with_extension(format!("{}.tmp", target.extension().unwrap_or_default().to_string_lossy()));
    std::fs::write(&tmp, &img).map_err(|_| Fail::Storage)?;
    std::fs::rename(&tmp, &target).map_err(|_| Fail::Storage)?;
    saved()
}

#[derive(serde::Deserialize)]
struct Replace {
    replace: Option<String>,
}

async fn generate_portrait(State(app): State<App>, Path(user): Path<String>, Query(q): Query<Replace>, h: HeaderMap) -> Response {
    if let Some(r) = refused(&app, &h) {
        return r;
    }
    if !USER.is_match(&user) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let work = async {
        let catalog = catalog(&app.cfg.runs, &app.cfg.personas).map_err(|_| Fail::Storage)?;
        let mine = |list: &Value| list.as_array().and_then(|l| l.iter().find(|p| p["user"] == user.as_str()).cloned());
        let Some(person) = mine(&catalog["people"]).or_else(|| mine(&catalog["company"]["people"])) else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        let target = file_for(&app, &user);
        if target.is_file() && q.replace.as_deref() != Some("true") {
            return saved();
        }
        let s = |v: &Value| v.as_str().unwrap_or("").to_string();
        let company = &catalog["company"];
        let payload = portrait_payload(&s(&person["name"]), &s(&person["role"]), &s(&person["department"]), &s(&company["company"]), &s(&company["city"]));
        generate(&app, target, payload, false).await
    };
    guarded(&app, "Portrait", work).await
}

async fn generate_logo(State(app): State<App>, Query(q): Query<Replace>, h: HeaderMap) -> Response {
    if let Some(r) = refused(&app, &h) {
        return r;
    }
    let work = async {
        let catalog = catalog(&app.cfg.runs, &app.cfg.personas).map_err(|_| Fail::Storage)?;
        let company = &catalog["company"];
        let Some(name) = company["company"].as_str() else { return Ok(StatusCode::NOT_FOUND.into_response()) };
        let target = logo_file(&app);
        if target.is_file() && q.replace.as_deref() != Some("true") {
            return saved();
        }
        let payload = logo_payload(name, company["city"].as_str().unwrap_or(""), company["summary"].as_str().unwrap_or(""));
        generate(&app, target, payload, true).await
    };
    guarded(&app, "Logo", work).await
}
