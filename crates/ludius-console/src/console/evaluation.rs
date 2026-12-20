//! Evidence for one Daybook view. Never return the raw text used to compare messages.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

fn current(events: &[Obj]) -> &[Obj] {
    &events[events
        .iter()
        .rposition(|e| text(e, "event") == "day_start")
        .unwrap_or(0)..]
}

fn outcomes(events: &[Obj]) -> impl Iterator<Item = &Obj> {
    current(events).iter().filter(|e| {
        matches!(text(e, "event"), "item_end" | "reaction_end")
            && text(e, "status") == "done"
            && !matches!(text(e, "template"), "" | "break")
    })
}

fn message(e: &Obj) -> Option<String> {
    let field = match text(e, "template") {
        "chat_direct_message" | "chat_post_message" => "message",
        "outlook_send_mail" | "outlook_reply_mail" => "body",
        _ => return None,
    };
    let body = e.get("params")?.get(field)?.as_str()?;
    let normalized = body
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    (!normalized.is_empty()).then_some(normalized)
}

fn ratio(hits: usize, total: usize) -> Value {
    if total == 0 {
        Value::Null
    } else {
        json!([hits, total])
    }
}

pub(super) fn measure(runs: &FsPath, date: &str, user: &str, events: Option<&[Obj]>) -> Rd<Value> {
    let Some(rows) = events.map(current) else {
        return Ok(Value::Null);
    };
    let day = NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| Bad)?;
    let mut tasks = BTreeSet::new();
    let mut messages = BTreeSet::new();
    let mut openings = BTreeSet::new();
    let opening = |s: &str| s.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
    let mut days = 0;
    for back in 1..=10 {
        let prior = day - chrono::Duration::days(back);
        if let Some(history) = lines(&runs.join("days").join(format!("{prior}-{user}.jsonl")))? {
            if !current(&history)
                .iter()
                .any(|e| text(e, "event") == "day_end")
            {
                continue;
            }
            days += 1;
            for e in outcomes(&history) {
                tasks.insert(text(e, "template").to_owned());
                if let Some(body) = message(e) {
                    if text(e, "template") == "chat_direct_message" {
                        openings.insert(opening(&body));
                    }
                    messages.insert(body);
                }
            }
        }
    }
    let done: Vec<_> = outcomes(rows).collect();
    let sent: Vec<_> = done.iter().filter_map(|e| message(e)).collect();
    let repeats = (!tasks.is_empty()).then(|| {
        ratio(
            done.iter()
                .filter(|e| tasks.contains(text(e, "template")))
                .count(),
            done.len(),
        )
    });
    let duplicates = (!messages.is_empty()).then(|| {
        ratio(
            sent.iter().filter(|s| messages.contains(*s)).count(),
            sent.len(),
        )
    });
    let mut familiar = 0;
    let mut compared = 0;
    for body in done
        .iter()
        .filter(|e| text(e, "template") == "chat_direct_message")
        .filter_map(|e| message(e))
    {
        if !openings.is_empty() {
            compared += 1;
            familiar += usize::from(openings.contains(&opening(&body)));
        }
        openings.insert(opening(&body));
    }
    let questions = ratio(sent.iter().filter(|s| s.contains('?')).count(), sent.len());
    // A concrete time cue is one measurable aspect of an actionable request.
    static TIME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"\b(today|tomorrow|tonight|noon|eod|monday|tuesday|wednesday|thursday|friday|saturday|sunday|\d{1,2}:\d{2}|\d{4}-\d{2}-\d{2})\b"
    ).unwrap()
    });
    let asks: Vec<_> = sent.iter().filter(|s| s.contains('?')).collect();
    let timed = ratio(asks.iter().filter(|s| TIME.is_match(s)).count(), asks.len());
    let mut objectives = BTreeMap::<String, [usize; 2]>::new();
    let mut reasons = Vec::new();
    let mut blocked = Vec::new();
    let mut memory = Value::Null;
    let mut revisions = 0;
    let mut review = None;
    let mut result = None;
    for e in rows {
        match text(e, "event") {
            "chat_review" => review = e.get("posts").and_then(Value::as_array).map(Vec::len),
            "chat_review_result" => result = Some(text(e, "status") == "done"),
            "reaction_plan" => {
                // A rejected batch runs no items. Raw diagnostics may contain draft text.
                if e.contains_key("error") {
                    blocked.push("Could not plan a response");
                } else if let Some(rejects) = e
                    .get("rejects")
                    .and_then(Value::as_array)
                    .filter(|r| !r.is_empty())
                {
                    blocked.push(
                        if rejects
                            .iter()
                            .any(|r| r.as_str().is_some_and(|s| s.contains("to_name: non-ASCII")))
                        {
                            "Chat search could not type the recipient’s name"
                        } else {
                            "Response failed plan validation"
                        },
                    );
                }
            }
            "agenda_revision" => {
                revisions += 1;
                let v = Value::Object(e.clone());
                let channels: Option<BTreeMap<_, _>> =
                    v["memory"]["channels"].as_object().map(|c| {
                        c.iter()
                            .filter(|(u, k)| {
                                USER.is_match(u)
                                    && matches!(k.as_str(), Some("mail.send" | "chat.dm"))
                            })
                            .map(|(u, k)| (u.clone(), k.clone()))
                            .collect()
                    });
                memory = json!({"at":text(e,"at"), "channels":channels, "open":v["memory"]["open"].as_u64(),
                    "waiting":v["memory"]["waiting_chat"].as_u64(),"pending":v["memory"]["pending"].as_u64(),"ties":v["known"]["ties"].as_u64()});
                for change in v["changes"].as_array().into_iter().flatten() {
                    if let Some(why) = change["why"].as_str() {
                        reasons.push(format!(
                            "{} · {} · {}",
                            text(e, "at"),
                            change["template"].as_str().unwrap_or_default(),
                            why
                        ));
                    }
                }
            }
            "item_end" if !text(e, "objective").is_empty() => {
                let score = objectives
                    .entry(text(e, "objective").to_string())
                    .or_default();
                score[1] += 1;
                score[0] += usize::from(text(e, "status") == "done");
            }
            _ => {}
        }
    }
    // A rerun of the same logical day must never inherit the previous run's evidence.
    let forensic = file_text(&runs.join("forensics").join(date).join("summary.json"))?
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter(|s| s["date"] == date)
        .and_then(|s| {
            let item = &s["personas"][user];
            let start = rows.first()?.get("host_ms")?.as_i64()?;
            (item["start"].as_i64() == Some(start) && item["missing"].is_array())
                .then(|| item.clone())
        });
    let summary = file_text(&runs.join("benchmark").join(date).join("summary.json"))?
        .map(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).map_err(|_| Bad))
        .transpose()?;
    let benchmark = if let Some(s) = summary {
        if s["date"] != date {
            return Err(Bad);
        }
        let p = &s["performance"];
        let median = |k: &str| {
            p[k]["samples"]
                .as_u64()
                .filter(|n| *n > 0)
                .and_then(|_| p[k]["p50"].as_f64())
        };
        let priced = s["priced_responses"].as_u64();
        Some(
            json!({"observe":median("observe_ms"),"settle":median("settle_ms"),"task":median("task_ms"),
            "usd":priced.filter(|n| *n>0).and_then(|_|s["reported_usd"].as_f64()), "priced":priced,
            "responses":s["responses"].as_u64(),"missing":s["requests_without_usage"].as_u64()}),
        )
    } else {
        None
    };
    Ok(
        json!({"days":days,"openings":ratio(familiar,compared),"review":review,"sentReview":result,"repeats":repeats,"duplicates":duplicates,"questions":questions,"timed":timed,
        "objectives":objectives,"reasons":reasons,"blocked":blocked,"memory":memory,"revisions":revisions,"benchmark":benchmark,"forensic":forensic}),
    )
}
