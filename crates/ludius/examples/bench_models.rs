//! Benchmark OpenRouter Decisions models (on `fixtures/`) and Planner LLM models (narrative + day plans).
//!
//! Run:
//!   LUDIUS_RUNS=/tmp/ludius-bench OPENROUTER_KEY_FILE=/path/to/key cargo run --example bench_models -- decisions [MODEL...]
//!   LUDIUS_RUNS=/tmp/ludius-bench OPENROUTER_KEY_FILE=/path/to/key cargo run --example bench_models -- planner [MODEL...]
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use chrono::NaiveDate;
use indexmap::IndexMap;
use ludius::decisions::{DecisionsClient, Options};
use ludius::llm::LlmClient;
use ludius::nightly::worker::personas as load_personas;
use ludius::options::{build_options, build_state, view};
use ludius::paths::{data, root};
use ludius::planner::{Day, Narrative, content_values, make_narrative, plan_day, targets};
use ludius::policy::Policy;
use ludius::tasks::{Persona, Task, TaskInstance, Template, load_template, load_yaml};
use ludius_proto::v1::{Element, Rect, Snapshot, Window, window::Kind};
use rand::SeedableRng;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Case {
    template: String,
    instance: String,
    subgoal: String,
    #[serde(default)]
    expect: Vec<String>,
    #[serde(default)]
    forbid: Vec<String>,
}

fn api_key() -> Result<String> {
    if let Ok(k) = std::env::var("OPENROUTER_API_KEY")
        && !k.trim().is_empty()
    {
        return Ok(k.trim().to_string());
    }
    if let Ok(f) = std::env::var("OPENROUTER_KEY_FILE")
        && !f.trim().is_empty()
    {
        return Ok(std::fs::read_to_string(&f).with_context(|| f)?.trim().to_string());
    }
    bail!("set OPENROUTER_API_KEY or OPENROUTER_KEY_FILE");
}

fn as_i64(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

fn as_u64(v: &Value) -> u64 {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

fn as_i32(v: &Value) -> i32 {
    as_i64(v) as i32
}

fn as_u32(v: &Value) -> u32 {
    as_u64(v) as u32
}

fn parse_rect(v: &Value) -> Option<Rect> {
    v.as_object()?;
    Some(Rect { x: as_i32(&v["x"]), y: as_i32(&v["y"]), width: as_i32(&v["width"]), height: as_i32(&v["height"]) })
}

fn parse_kind(v: &Value) -> i32 {
    match v.as_str().unwrap_or("") {
        "FOREGROUND" => Kind::Foreground as i32,
        "OWNED" => Kind::Owned as i32,
        "POPUP" => Kind::Popup as i32,
        "SHELL" => Kind::Shell as i32,
        _ => v.as_i64().unwrap_or(0) as i32,
    }
}

fn parse_str_vec(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn load_snapshot(path: &Path) -> Result<Snapshot> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let windows = v["windows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|w| Window {
            handle: as_i64(&w["handle"]),
            title: w["title"].as_str().unwrap_or("").into(),
            class_name: w["className"].as_str().unwrap_or("").into(),
            process_name: w["processName"].as_str().unwrap_or("").into(),
            pid: as_u32(&w["pid"]),
            framework_id: w["frameworkId"].as_str().unwrap_or("").into(),
            bounds: parse_rect(&w["bounds"]),
            kind: parse_kind(&w["kind"]),
            modal: w["modal"].as_bool().unwrap_or(false),
            unresponsive: w["unresponsive"].as_bool().unwrap_or(false),
            elevated_unreadable: w["elevatedUnreadable"].as_bool().unwrap_or(false),
            no_tree: w["noTree"].as_bool().unwrap_or(false),
            incomplete: w["incomplete"].as_bool().unwrap_or(false),
            read_error: w["readError"].as_str().unwrap_or("").into(),
        })
        .collect();
    let elements = v["elements"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|e| Element {
            id: as_u32(&e["id"]),
            key: e["key"].as_str().unwrap_or("").into(),
            role: e["role"].as_str().unwrap_or("").into(),
            name: e["name"].as_str().unwrap_or("").into(),
            value: e["value"].as_str().unwrap_or("").into(),
            enabled: e["enabled"].as_bool().unwrap_or(false),
            focused: e["focused"].as_bool().unwrap_or(false),
            read_only: e["readOnly"].as_bool().unwrap_or(false),
            password: e["password"].as_bool().unwrap_or(false),
            expanded: e["expanded"].as_bool().unwrap_or(false),
            selected: e["selected"].as_bool().unwrap_or(false),
            bounds: parse_rect(&e["bounds"]),
            actions: parse_str_vec(&e["actions"]),
            automation_id: e["automationId"].as_str().unwrap_or("").into(),
            class_name: e["className"].as_str().unwrap_or("").into(),
            framework_id: e["frameworkId"].as_str().unwrap_or("").into(),
            ancestor_path: e["ancestorPath"].as_str().unwrap_or("").into(),
            hints: parse_str_vec(&e["hints"]),
            window: as_u32(&e["window"]),
            keyboard_focusable: e["keyboardFocusable"].as_bool().unwrap_or(false),
        })
        .collect();
    Ok(Snapshot {
        seq: as_u64(&v["seq"]),
        guest_time_ms: as_i64(&v["guestTimeMs"]),
        screen_width: as_i32(&v["screenWidth"]),
        screen_height: as_i32(&v["screenHeight"]),
        dpi: as_i32(&v["dpi"]),
        windows,
        elements,
        context: parse_str_vec(&v["context"]),
        settled: v["settled"].as_bool().unwrap_or(true),
        settle_ms: as_u32(&v["settleMs"]),
        busy_cursor: v["busyCursor"].as_bool().unwrap_or(false),
        indeterminate_progress: v["indeterminateProgress"].as_bool().unwrap_or(false),
        locked: v["locked"].as_bool().unwrap_or(false),
        cursor_x: as_i32(&v["cursorX"]),
        cursor_y: as_i32(&v["cursorY"]),
        dropped_elements: as_u32(&v["droppedElements"]),
        user: v["user"].as_str().unwrap_or("").into(),
        ..Default::default()
    })
}

fn load_templates() -> Result<BTreeMap<String, Template>> {
    let mut out = BTreeMap::new();
    for p in ludius::paths::yaml_files(&data().join("templates"))? {
        let t = load_template(&p)?;
        out.insert(t.task.clone(), t);
    }
    Ok(out)
}

fn bench_decisions(key: &str, models: &[String]) -> Result<()> {
    let fixtures_dir = root().join("fixtures");
    let mut dirs: Vec<_> = std::fs::read_dir(&fixtures_dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("case.yaml").is_file() && p.join("snapshot.json").is_file())
        .collect();
    dirs.sort();

    let policy = Policy::default();
    let mut prepared = Vec::new();
    for dir in dirs {
        let name = dir.file_name().unwrap().to_string_lossy().to_string();
        let case: Case = load_yaml(&dir.join("case.yaml"))?;
        let snap = load_snapshot(&dir.join("snapshot.json"))?;
        let tpl = load_template(&data().join("templates").join(format!("{}.yaml", case.template)))?;
        let inst: TaskInstance = load_yaml(&data().join("instances").join(format!("{}.yaml", case.instance)))?;
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        let task = Task::new(tpl, inst, &mut rng)?;
        let sg = task.template.subgoals.get(&case.subgoal).with_context(|| format!("{name}: missing subgoal {}", case.subgoal))?.clone();
        let v = view(&snap, &task, &sg, &policy);
        let state = build_state(&v, &task, &sg, &[], "start of subgoal")?;
        let opts = build_options(&v, &task, &sg, &policy)?;
        let pairs: Options = opts.iter().map(|o| (o.key.clone(), o.text.clone())).collect();
        let screen = dir.join("screen.png").is_file().then(|| std::fs::read(dir.join("screen.png")).ok()).flatten();
        prepared.push((name, case, state, pairs, screen));
    }

    // Also build a realistic planner `fit()` question set (noul over 10 tasks for aberg)
    let aberg: Persona = load_yaml(&data().join("personas/aberg.yaml"))?;
    let templates = load_templates()?;
    let fit_tasks: Vec<_> = templates.iter().take(10).collect();
    let mut fit_q = serde_json::Map::new();
    for (k, t) in &fit_tasks {
        fit_q.insert(
            format!("t:{k}"),
            json!({
                "type": "noul",
                "instructions": format!("Would {} plausibly do this kind of task on Monday as part of their work? Task: {}", aberg.name, t.about),
                "criteria": {"true": "A plausible task for this person today.", "false": "Out of character or role."},
            }),
        );
    }
    let fit_state = json!({"persona": format!("{}, {} ({})", aberg.name, aberg.role, aberg.department), "what happened so far": "Quiet Monday morning; Q4 close preparations starting."});
    let fit_questions = Value::Object(fit_q);

    let mut report = Vec::new();
    for model in models {
        eprintln!("\n=== Decisions model: {model} ===");
        let client = DecisionsClient::new(key, Some(model.clone()), None)?;
        let mut cases_out = Vec::new();
        for with_img in [false, true] {
            for (name, case, state, pairs, screen) in &prepared {
                let img = if with_img { screen.as_deref() } else { None };
                let mode = if with_img { "vision" } else { "text" };
                match client.decide(state, pairs, true, img) {
                    Ok(d) => {
                        let chosen_text = pairs.iter().find(|(k, _)| k == &d.choice).map(|(_, t)| t.as_str()).unwrap_or("");
                        let exp_ok = case.expect.is_empty() || case.expect.iter().any(|p| Regex::new(p).unwrap().is_match(chosen_text));
                        let forb_ok = !case.forbid.iter().any(|p| Regex::new(p).unwrap().is_match(chosen_text));
                        let pass = exp_ok && forb_ok;
                        eprintln!(
                            "  [{mode:6}] {name:24} pass={pass:<5} lat={:4}ms cost=${:.6} conf={:.2} done={:.2} off={:.2} -> {chosen_text}",
                            d.latency_ms,
                            d.cost.unwrap_or(0.0),
                            d.confidence,
                            d.subgoal_done,
                            d.off_track
                        );
                        cases_out.push(json!({
                            "case": name, "mode": mode, "pass": pass, "latency_ms": d.latency_ms,
                            "cost": d.cost.unwrap_or(0.0), "confidence": d.confidence,
                            "subgoal_done": d.subgoal_done, "off_track": d.off_track,
                            "choice_text": chosen_text, "returned_model": d.model,
                        }));
                    }
                    Err(e) => {
                        eprintln!("  [{mode:6}] {name:24} ERROR: {e}");
                        cases_out.push(json!({"case": name, "mode": mode, "pass": false, "error": e.to_string()}));
                    }
                }
            }
        }
        // Planning ask check
        let t0 = Instant::now();
        let fit_res = match client.ask(&fit_state, &fit_questions) {
            Ok(a) => {
                let ms = t0.elapsed().as_millis() as u64;
                eprintln!("  [fit   ] 10-task noul ask         ok    lat={ms:4}ms cost=${:.6}", a.cost.unwrap_or(0.0));
                json!({"ok": true, "latency_ms": ms, "cost": a.cost.unwrap_or(0.0)})
            }
            Err(e) => {
                eprintln!("  [fit   ] 10-task noul ask         ERROR: {e}");
                json!({"ok": false, "error": e.to_string()})
            }
        };
        report.push(json!({"model": model, "cases": cases_out, "fit": fit_res}));
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn bench_planner(key: &str, models: &[String]) -> Result<()> {
    let personas = load_personas()?;
    let templates = load_templates()?;
    let bench_users = ["aberg", "dkoster", "nokafor"];
    let bench_personas: Vec<&Persona> = bench_users
        .iter()
        .filter_map(|u| personas.iter().find(|p| p.user == *u))
        .collect();
    let nar_date = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
    let day_dates = [NaiveDate::from_ymd_opt(2026, 12, 21).unwrap(), NaiveDate::from_ymd_opt(2026, 12, 22).unwrap()];

    // Keep one fixed narrative (generated by the first model that succeeds) so day-plan comparisons are apples-to-apples.
    let mut shared_narrative: Option<Narrative> = None;
    let mut nar_results = Vec::new();
    for model in models {
        eprintln!("\n=== Planner Narrative: {model} ===");
        let llm = LlmClient::new(key, Some(model))?;
        let t0 = Instant::now();
        match make_narrative(&llm, &personas, nar_date, "") {
            Ok(n) => {
                let ms = t0.elapsed().as_millis() as u64;
                eprintln!(
                    "  OK  {:5}ms cost=${:.5} calls={} retries={} tok=(in:{} out:{} reas:{}) company={:?} people={} projects={} events={}",
                    ms, llm.cost.get(), llm.calls.get(), llm.retries.get(),
                    llm.prompt_tokens.get(), llm.completion_tokens.get(), llm.reasoning_tokens.get(),
                    n.company, n.people.len(), n.projects.len(), n.events.len()
                );
                nar_results.push(json!({
                    "model": model, "ok": true, "wall_ms": ms, "cost": llm.cost.get(),
                    "calls": llm.calls.get(), "retries": llm.retries.get(),
                    "prompt_tokens": llm.prompt_tokens.get(), "completion_tokens": llm.completion_tokens.get(), "reasoning_tokens": llm.reasoning_tokens.get(),
                    "company": n.company, "city": n.city, "people": n.people.len(), "projects": n.projects.len(), "events": n.events.len(),
                }));
                if shared_narrative.is_none() {
                    shared_narrative = Some(n);
                }
            }
            Err(e) => {
                let ms = t0.elapsed().as_millis() as u64;
                eprintln!("  ERR {:5}ms cost=${:.5} calls={} retries={} err={e}", ms, llm.cost.get(), llm.calls.get(), llm.retries.get());
                nar_results.push(json!({
                    "model": model, "ok": false, "wall_ms": ms, "cost": llm.cost.get(),
                    "calls": llm.calls.get(), "retries": llm.retries.get(), "error": e.to_string(),
                }));
            }
        }
    }

    let narrative = shared_narrative.context("no model produced a valid narrative")?;
    let mut day_results = Vec::new();
    for model in models {
        eprintln!("\n=== Planner Day Plans (3 personas x 2 days): {model} ===");
        let llm = LlmClient::new(key, Some(model))?;
        let t0 = Instant::now();
        let mut total_items = 0usize;
        let mut total_rejects = 0usize;
        let mut near_dupes = 0usize;
        let mut errors = Vec::new();
        let mut samples = Vec::new();

        for p in &bench_personas {
            let mut history: Vec<String> = Vec::new();
            let mut existing: Vec<String> = Vec::new();
            for date in day_dates {
                let d = Day {
                    waiting_chat: Some(Default::default()),
                    narrative: &narrative,
                    persona: p,
                    date,
                    world: format!("Workday {date} at {}.", narrative.company),
                    history: history.clone(),
                    policy: Policy::default(),
                    scenario: None,
                    followups: IndexMap::new(),
                    existing: existing.clone(),
                    mail_threads: BTreeMap::new(),
                    inbox: BTreeSet::new(),
                    group_mail: BTreeSet::new(),
                    desk: None,
                    replyable: BTreeSet::new(),
                    recipient_files: Default::default(),
                    owned: BTreeMap::new(),
                    invites: BTreeSet::new(),
                    unread: BTreeSet::new(),
                    taken: Vec::new(),
                    attached: BTreeMap::new(),
                };
                match plan_day(&llm, &d, &templates, None) {
                    Ok((plan, notes)) => {
                        let work_items = plan.items.iter().filter(|it| it.template != "break").count();
                        total_items += work_items;
                        total_rejects += notes.len();
                        near_dupes += notes.iter().filter(|n| n.contains("similar") || n.contains("duplicate")).count();
                        for it in &plan.items {
                            history.extend(content_values(it, &templates));
                            if let Some(f) = it.params.get("filename") {
                                existing.push(f.clone());
                            }
                            if samples.len() < 3 && it.template != "break" {
                                let preview = it.content.values().chain(it.params.values()).find(|s| s.len() > 25).cloned().unwrap_or_default();
                                if !preview.is_empty() {
                                    samples.push(json!({"persona": p.user, "date": date.to_string(), "template": it.template, "snippet": preview.chars().take(180).collect::<String>()}));
                                }
                            }
                        }
                        eprintln!("  {} {date}: {work_items} items, {} rejects", p.user, notes.len());
                    }
                    Err(e) => {
                        eprintln!("  {} {date}: ERROR {e}", p.user);
                        errors.push(format!("{} {date}: {e}", p.user));
                    }
                }
            }
        }
        let ms = t0.elapsed().as_millis() as u64;
        eprintln!(
            "  TOTAL {:5}ms cost=${:.5} calls={} retries={} tok=(in:{} out:{} reas:{}) items={} rejects={} dupes={} errs={}",
            ms, llm.cost.get(), llm.calls.get(), llm.retries.get(),
            llm.prompt_tokens.get(), llm.completion_tokens.get(), llm.reasoning_tokens.get(),
            total_items, total_rejects, near_dupes, errors.len()
        );
        day_results.push(json!({
            "model": model, "wall_ms": ms, "cost": llm.cost.get(),
            "calls": llm.calls.get(), "retries": llm.retries.get(),
            "prompt_tokens": llm.prompt_tokens.get(), "completion_tokens": llm.completion_tokens.get(), "reasoning_tokens": llm.reasoning_tokens.get(),
            "items": total_items, "rejects": total_rejects, "near_dupes": near_dupes, "errors": errors, "samples": samples,
        }));
    }

    println!("{}", serde_json::to_string_pretty(&json!({"narrative": nar_results, "days": day_results}))?);
    Ok(())
}

fn bench_week(key: &str, model: &str, narrative_path: &Path) -> Result<()> {
    let personas = load_personas()?;
    let templates = load_templates()?;
    let nar_date = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
    let narrative: Narrative = if narrative_path.is_file() {
        serde_yaml::from_str(&std::fs::read_to_string(narrative_path)?)?
    } else {
        let llm = LlmClient::new(key, Some(model))?;
        let n = make_narrative(&llm, &personas, nar_date, "")?;
        if let Some(p) = narrative_path.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(narrative_path, serde_yaml::to_string(&n)?)?;
        eprintln!("Generated shared narrative {:?} ({} people) in {}", n.company, n.people.len(), narrative_path.display());
        n
    };
    let dates = [
        NaiveDate::from_ymd_opt(2026, 12, 21).unwrap(),
        NaiveDate::from_ymd_opt(2026, 12, 22).unwrap(),
        NaiveDate::from_ymd_opt(2026, 12, 23).unwrap(),
        NaiveDate::from_ymd_opt(2026, 12, 24).unwrap(),
        NaiveDate::from_ymd_opt(2026, 12, 25).unwrap(),
    ];
    let t0 = Instant::now();
    let handles: Vec<_> = personas
        .iter()
        .cloned()
        .map(|p| {
            let (key, model, narrative, templates) = (key.to_string(), model.to_string(), narrative.clone(), templates.clone());
            std::thread::spawn(move || -> Result<Value> {
                let llm = LlmClient::new(&key, Some(&model))?;
                let mut history: Vec<String> = Vec::new();
                let mut existing: Vec<String> = Vec::new();
                let mut owned: BTreeMap<String, String> = BTreeMap::new();
                let mut items = 0usize;
                let mut rejects: Vec<Value> = Vec::new();
                let mut errors: Vec<String> = Vec::new();
                for date in dates {
                    let day_str = date.format("%Y-%m-%d").to_string();
                    let d = Day {
                        waiting_chat: Some(Default::default()),
                        narrative: &narrative,
                        persona: &p,
                        date,
                        world: format!("Workday {date} at {}.", narrative.company),
                        history: history.clone(),
                        policy: Policy::default(),
                        scenario: None,
                        followups: IndexMap::new(),
                        existing: existing.clone(),
                        mail_threads: BTreeMap::new(),
                        inbox: BTreeSet::new(),
                        group_mail: BTreeSet::new(),
                        desk: None,
                        replyable: BTreeSet::new(),
                        recipient_files: Default::default(),
                        owned: owned.clone(),
                        invites: BTreeSet::new(),
                        unread: BTreeSet::new(),
                        taken: Vec::new(),
                        attached: BTreeMap::new(),
                    };
                    match plan_day(&llm, &d, &templates, None) {
                        Ok((plan, notes)) => {
                            let w = plan.items.iter().filter(|it| it.template != "break").count();
                            items += w;
                            for note in &notes {
                                rejects.push(json!({"persona": p.user, "date": day_str, "note": note}));
                            }
                            for it in &plan.items {
                                history.extend(content_values(it, &templates));
                                for (_, v) in targets(it, &templates) {
                                    existing.push(v);
                                }
                                if let Some(t) = templates.get(&it.template) {
                                    for wpath in &t.writes {
                                        if let Ok(filled) = ludius::template::format_map(wpath, |k| it.values().get(k).cloned()) {
                                            owned.insert(ludius::template::casefold(&filled), day_str.clone());
                                        }
                                    }
                                }
                            }
                            eprintln!("  {:10} {date}: {w} items, {} rejects", p.user, notes.len());
                        }
                        Err(e) => {
                            eprintln!("  {:10} {date}: ERROR {e}", p.user);
                            errors.push(format!("{} {date}: {e}", p.user));
                        }
                    }
                }
                Ok(json!({
                    "persona": p.user, "items": items, "rejects": rejects, "errors": errors,
                    "calls": llm.calls.get(), "retries": llm.retries.get(), "cost": llm.cost.get(),
                    "prompt_tokens": llm.prompt_tokens.get(), "completion_tokens": llm.completion_tokens.get(),
                    "reasoning_tokens": llm.reasoning_tokens.get(),
                }))
            })
        })
        .collect();

    let mut per_persona = Vec::new();
    let (mut tot_items, mut tot_rejects, mut tot_calls, mut tot_retries, mut tot_errs) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut tot_cost, mut tot_in, mut tot_out, mut tot_reas) = (0.0f64, 0u64, 0u64, 0u64);
    let mut all_rejects = Vec::new();
    for h in handles {
        let r = h.join().unwrap()?;
        tot_items += r["items"].as_u64().unwrap() as usize;
        tot_calls += r["calls"].as_u64().unwrap() as usize;
        tot_retries += r["retries"].as_u64().unwrap() as usize;
        tot_errs += r["errors"].as_array().unwrap().len();
        tot_cost += r["cost"].as_f64().unwrap();
        tot_in += r["prompt_tokens"].as_u64().unwrap();
        tot_out += r["completion_tokens"].as_u64().unwrap();
        tot_reas += r["reasoning_tokens"].as_u64().unwrap();
        for rej in r["rejects"].as_array().unwrap() {
            tot_rejects += 1;
            all_rejects.push(rej.clone());
        }
        per_persona.push(r);
    }
    let wall_ms = t0.elapsed().as_millis() as u64;
    eprintln!(
        "\nWEEK SUMMARY ({model}): 40 persona-days in {wall_ms}ms | cost=${tot_cost:.5} | calls={tot_calls} retries={tot_retries} | items={tot_items} rejects={tot_rejects} ({:.2}%) errs={tot_errs} | tok=(in:{tot_in} out:{tot_out} reas:{tot_reas})",
        100.0 * tot_rejects as f64 / (tot_items + tot_rejects).max(1) as f64
    );
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "model": model, "wall_ms": wall_ms, "cost": tot_cost,
            "calls": tot_calls, "retries": tot_retries,
            "items": tot_items, "rejects_count": tot_rejects, "errors_count": tot_errs,
            "prompt_tokens": tot_in, "completion_tokens": tot_out, "reasoning_tokens": tot_reas,
            "rejects": all_rejects, "per_persona": per_persona,
        }))?
    );
    Ok(())
}

fn main() -> Result<()> {
    let key = api_key()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("week") => {
            let nar = args.get(1).map(Path::new).context("usage: bench_models week NARRATIVE.yaml [MODEL]")?;
            let model = args.get(2).cloned().unwrap_or_else(|| ludius::llm::DEFAULT_MODEL.to_string());
            bench_week(&key, &model, nar)
        }
        Some("decisions") => {
            let models: Vec<String> = if args.len() > 1 {
                args[1..].to_vec()
            } else {
                vec!["liquid/d1.1".into(), "liquid/d1.3".into(), "liquid/d1.3-ultra".into(), "google/gemini-decision-2".into()]
            };
            bench_decisions(&key, &models)
        }
        Some("planner") => {
            let models: Vec<String> = if args.len() > 1 {
                args[1..].to_vec()
            } else {
                vec![
                    "deepseek/deepseek-v4.1-flash-1017".into(),
                    "deepseek/deepseek-v4.1-flash-1214".into(),
                    "qwen/qwen4-35b-a3b".into(),
                    "anthropic/claude-haiku-5.5".into(),
                    "openai/gpt-6-luna".into(),
                ]
            };
            bench_planner(&key, &models)
        }
        _ => bail!("usage: bench_models decisions|planner [MODEL...]"),
    }
}
