//! The report's side of manager requests (port of requests.py): the nightly planner maps each unanswered request
//! to a task, reads the mail first and mails a requested file back.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Result;
use chrono::{Duration, NaiveDate};
use serde_json::{Value, json};

use super::plan::{DECISION_MIN, DERIVED, Item, MAPPED_MAX, READ_LEAD, SHOWN, addr, hhmm, iso, minutes, requestable};
use super::resume::{Next, proven, resume};
use super::{WRITTEN, days, find, mismatch, remember, seen};
use crate::decisions::{Decision, Options};
use crate::mail::{self, Message};
use crate::planner::{Person, PlanItem, World, fill_recipient_names, load_plan};
use crate::policy::Policy;
use crate::persona::{self, Event, Priority, Status};

/// Only explicit cues above the quoted history. Relative deadlines use the logical send day.
fn timing(m: &Message, day: NaiveDate) -> (Priority, Option<String>) {
    let text = format!("{}\n{}", m.subject, mail::above_quote(&m.body)).to_lowercase();
    let matches = |s| regex::Regex::new(s).unwrap().is_match(&text);
    let priority = if matches(r"\b(no rush|not urgent|low priority|when convenient)\b") { Priority::Low }
        else if matches(r"\b(urgent|asap|immediately|time sensitive)\b") { Priority::Urgent }
        else if matches(r"\b(high priority|important|by today|by noon|by eod)\b") { Priority::High }
        else { Priority::Normal };
    let deadline = regex::Regex::new(r"(?x)\b(?:by|due|before|deadline)[:\s]+(?:(today|tomorrow|\d{4}-\d{2}-\d{2})\b(?:\s+(?:at\s+)?)?)?(noon|eod|end\s+of\s+day|\d{1,2}:\d{2})?\b").unwrap();
    let due = deadline.captures_iter(&text).find_map(|c| {
        let date = match c.get(1).map(|s| s.as_str()) {
            Some("tomorrow") => day.succ_opt()?,
            Some("today") => day,
            Some(s) => s.parse().ok()?,
            None if c.get(2).is_some() => day,
            _ => return None,
        };
        let time = match c.get(2).map(|s| s.as_str()) {
            Some("noon") => "12:00",
            Some(t) if t.contains(':') => t,
            _ => "17:00",
        };
        let time = chrono::NaiveTime::parse_from_str(time, "%H:%M").ok()?;
        Some(format!("{date}T{}", time.format("%H:%M")))
    });
    (priority, due)
}

#[test]
fn explicit_request_timing() {
    let day = "2026-12-31".parse().unwrap();
    let mut m = Message { subject: "Urgent".into(), body: "Please send by tomorrow at 09:30".into(), ..Default::default() };
    assert_eq!(timing(&m, day), (Priority::Urgent, Some("2027-01-01T09:30".into())));
    m.body = "Not urgent. Review the 2027-02-01 budget.".into();
    assert_eq!(timing(&m, day), (Priority::Low, None));
    m.subject = "Check".into();
    m.body = "Due: 2027-02-01".into();
    assert_eq!(timing(&m, day), (Priority::Normal, Some("2027-02-01T17:00".into())));
}
use crate::reply::{RECENT_DAYS, py_repr};
use crate::tasks::{Persona, Template};

pub(super) fn plans_for(world: &World, user: &str) -> Vec<std::path::PathBuf> {
    let suffix = format!("-{user}.yaml");
    let mut plans: Vec<_> = std::fs::read_dir(world.root.join("plans")).map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect()).unwrap_or_default();
    plans.retain(|p: &std::path::PathBuf| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(&suffix)));
    plans.sort();
    plans
}

/// The main item a prior day planned for request `msgid` (not its file delivery companion).
pub(super) fn prior_item(world: &World, user: &str, msgid: &str, templates: &BTreeMap<String, Template>) -> Result<Option<PlanItem>> {
    let ask = find(msgid, &world.root)?;
    for p in plans_for(world, user).into_iter().rev() {
        let Ok(plan) = load_plan(&p, true) else { continue };
        let mine: Vec<PlanItem> = plan.items.into_iter().filter(|it| it.request == msgid).collect();
        let found = mine.iter().find(|it| match &ask {
            Some(a) => it.template == a.task,
            None => templates.get(&it.template).is_none_or(|t| !super::delivery(t)),
        }).or_else(|| mine.iter().find(|it| templates.get(&it.template).is_none_or(|t| !super::delivery(t))));
        if let Some(found) = found {
            return Ok(Some(found.clone()));
        }
    }
    Ok(None)
}

/// The boss's sent requests in `user`'s Inbox not yet mapped or answered, in attention order, at most MAPPED_MAX.
pub fn pending(world: &World, user: &str, boss: &Person, inbox: Option<&[Message]>, policy: &Policy, date: NaiveDate) -> Result<Vec<Message>> {
    let answered = seen(&world.root, user)?;
    let mut planned: BTreeSet<String> = BTreeSet::new();
    for p in plans_for(world, user) {
        // an unreadable plan is skipped, as Python: its requests are mapped again, and planned() rejects repeats
        if let Ok(plan) = load_plan(&p, true) {
            planned.extend(plan.items.into_iter().map(|it| it.request).filter(|r| !r.is_empty()));
        }
    }
    let Some(inbox) = inbox else { return Ok(vec![]) };
    let prior = persona::load(&world.root, user)?;
    let sent: BTreeMap<_, _> = days(&world.root)?.into_iter().flat_map(|d| d.requests.into_iter().map(move |r| (r, d.date.clone())))
        .filter(|(r, _)| r.to == user && r.manager == boss.user && r.status.as_deref() == Some("sent"))
        .map(|(r, date)| (r.msgid, (r.task, date))).collect();
    // Requests carry a simulation date. The mail server may run on a different calendar.
    let since = date - Duration::days(RECENT_DAYS);
    let from = addr(&boss.user);
    let mut eligible = BTreeMap::new();
    for m in inbox {
        let Some((task, sent_day)) = sent.get(&m.msgid) else { continue };
        let sent_day: NaiveDate = sent_day.parse()?;
        let status = prior.get(&m.msgid).map(|c| c.status);
        // A written file still has to reach the manager: only then is the request answered.
        let answered = answered.get(&m.msgid).is_some_and(|why| status != Some(Status::Suspended) || why != WRITTEN);
        // A still-open suspended commitment does not expire with the ordinary mail window.
        let fresh = sent_day <= date && (status == Some(Status::Suspended) || sent_day >= since);
        if m.sender != from || m.cls != "IPM.Note" || m.subject.trim().is_empty() || answered
            || !fresh || policy.mail_reserved(&m.sender, &m.subject, &m.body) {
            continue;
        }
        // Closed commitments stay closed. A suspended open commitment is eligible again even if an
        // earlier day planned it; other work already in a plan is not mapped twice.
        match status {
            Some(Status::Fulfilled | Status::Abandoned) => continue,
            Some(Status::Suspended) => {}
            _ if planned.contains(&m.msgid) => continue,
            _ => {}
        }
        let Some(delivered) = chrono::DateTime::from_timestamp_millis(m.delivery_ms) else { continue };
        let (priority, due) = timing(m, sent_day);
        persona::record(&world.root, user, Event::Observed {
            request: m.msgid.clone(), manager: boss.user.clone(), subject: m.subject.clone(),
            task: task.clone(), at: delivered.format("%Y-%m-%dT%H:%M:%S").to_string(),
            due, priority,
        })?;
        eligible.insert(m.msgid.as_str(), m);
    }
    if eligible.is_empty() { return Ok(vec![]) }
    // Memory can rank eligible mail, but can never make a missing or reserved message eligible.
    let state = persona::load(&world.root, user)?;
    Ok(state.plannable(&format!("{date}T00:00"))?.into_iter()
        .filter_map(|c| eligible.get(c.request.as_str()).copied()).take(MAPPED_MAX).cloned().collect())
}

/// The Decider: which of these options the state calls for.
pub type Decide<'a> = &'a mut dyn FnMut(&Value, &Options) -> Result<Decision>;

/// Which of `kinds` a request mail asks `persona` for, and how surely: the report's reading of it. The manager's side
/// asks the same before sending, so a mail goes out only when it will be understood.
pub fn reads_as(decide: Decide, persona: &Persona, boss: &str, subject: &str, body: &str, kinds: &BTreeMap<String, Template>) -> Result<(String, f64)> {
    let shown: String = mail::above_quote(body).trim().chars().take(SHOWN).collect();
    let state = json!({"goal": "Your manager sent you this mail. Which one task does it ask you to do? When it wants something made and then mailed to the manager, the task is making it.",
        "you": format!("{}, {}", persona.name, persona.role), "mail": {"from": boss, "subject": subject, "body": shown}});
    let mut options: Options = kinds.iter().map(|(k, t)| (k.clone(), format!("{k}: {}", t.about))).collect();
    options.push(("none".into(), "none: it asks for none of these tasks, or for nothing to do".into()));
    let d = decide(&state, &options)?;
    let p = d.probabilities.get(&d.choice).copied().unwrap_or(0.0);
    Ok((d.choice, p))
}

/// Each pending mail mapped to one plan item: the Decider picks the task (fail closed), the LLM fills it in.
#[allow(clippy::too_many_arguments)]
pub fn candidates(llm: &mut dyn FnMut(&str) -> Result<Item>, decide: Decide, world: &World, persona: &Persona, boss: &Person, mails: &[Message], templates: &BTreeMap<String, Template>, date: NaiveDate, people: &BTreeMap<String, String>) -> Result<(Vec<PlanItem>, Vec<String>)> {
    let kinds = requestable(templates);
    let book: Vec<String> = people.iter().filter(|(u, _)| **u != persona.user).map(|(u, name)| format!("{} ({name})", addr(u))).collect();
    let (mut items, mut notes) = (vec![], vec![]);
    for m in mails {
        // Resuming an open commitment keeps its earlier mapped identity and parameters.
        let read = |user: &str, rel: &str| crate::guestfile::read_on(&crate::rangerun::vm_of(user), user, rel);
        let prove = |log: &Path, it: &PlanItem, t: &Template| proven(log, &world.root, &persona.user, &persona.tz, it, t, &read);
        match resume(world, &persona.user, &m.msgid, date, boss, mails, templates, &prove)? {
            None => {}
            Some(Next::Plan(it)) => {
                items.push(*it);
                continue;
            }
            Some(Next::Done(why)) => {
                persona::record(&world.root, &persona.user, Event::Fulfilled {
                    request: m.msgid.clone(), at: format!("{date}T00:00"), evidence: why.replace(['\r', '\n'], " "),
                })?;
                notes.push(format!("request {}: already done, {why}", py_repr(&m.subject)));
                continue;
            }
            Some(Next::Wait(why)) => {
                notes.push(format!("request {}: stays suspended, {why}", py_repr(&m.subject)));
                continue;
            }
        }
        let shown: String = mail::above_quote(&m.body).trim().chars().take(SHOWN).collect();
        let (choice, p) = match reads_as(decide, persona, &boss.name, &m.subject, &m.body, &kinds) {
            Ok(read) => read,
            Err(e) => {
                // fail closed: no answer maps nothing (asked again next night)
                notes.push(format!("request {}: Decisions failed: {e:#}", py_repr(&m.subject)));
                continue;
            }
        };
        let Some(t) = kinds.get(&choice).filter(|_| p >= DECISION_MIN) else {
            let why = format!("decision {choice} {p:.2}");
            persona::record(&world.root, &persona.user, Event::Abandoned {
                request: m.msgid.clone(), at: format!("{date}T00:00"), reason: why.clone(),
            })?;
            remember(&world.root, &persona.user, &m.msgid, &why)?;
            notes.push(format!("request {}: Decisions maps it to {choice} ({p:.2}), not planned", py_repr(&m.subject)));
            continue;
        };
        // The mail reads as another task than the manager meant. No draft of it can pass, tonight or later.
        if let Some(ask) = find(&m.msgid, &world.root)?.filter(|a| a.task != t.task) {
            let why = format!("asked for {}, reads as {}", ask.task, t.task);
            persona::record(&world.root, &persona.user, Event::Abandoned {
                request: m.msgid.clone(), at: format!("{date}T00:00"), reason: why.clone(),
            })?;
            remember(&world.root, &persona.user, &m.msgid, &why)?;
            notes.push(format!("request {}: {why}, not planned", py_repr(&m.subject)));
            continue;
        }
        let params: Vec<&str> = t.params.iter().map(String::as_str).filter(|x| !DERIVED.contains(x)).collect();
        let reply = if t.cap() == "mail.reply" { format!(" For this reply: to is {} and subject is exactly {}.", m.sender, py_repr(&m.subject)) } else { String::new() };
        let user = format!(
            "Employee: {}, {} ({}). Usual hours {}-{}. Style: {}\nDay: {} {}.\n\nMail from {} <{}>, subject {}:\n<<<\n{shown}\n>>>\n\n\
             Task: {}: {}\nColleagues' addresses: {}\n\n\
             Return JSON {{\"at\": \"HH:MM\", \"params\": {{{}}}, \"context\": \"...\"}}: at within the usual hours; \
             params as strings, every one listed; use exactly the recipient and subject the mail gives; a file name: \
             a short plain one the employee would pick (the mail's own, if it gives one); \
             write the content in the employee's style, and repeat verbatim the words the mail uses for each thing \
             it asks to be covered; context: one sentence, why now.{reply}",
            persona.name,
            persona.role,
            persona.department,
            persona.hours.0,
            persona.hours.1,
            if persona.style.is_empty() { "ordinary" } else { &persona.style },
            date.format("%A"),
            iso(date),
            boss.name,
            m.sender,
            py_repr(&m.subject),
            t.task,
            t.about,
            book.join(", "),
            params.join(", "),
        );
        let mut fill = |prompt: &str| -> Result<PlanItem> {
            let x = llm(prompt)?;
            let mut it = PlanItem { template: t.task.clone(), at: x.at, params: x.params, context: x.context, request: m.msgid.clone(), ..Default::default() };
            it.normalize()?;
            fill_recipient_names(std::slice::from_mut(&mut it), people);
            // The form too, while it can still be corrected (a cell too long, a meeting outside office hours).
            let form = crate::planner::item_problem(&it, templates, &Policy::default(), &persona.user, &[], &[])?;
            if let Some(why) = form.or_else(|| planned(&it, templates, &world.root)).or_else(|| crate::reply::missing_attachment(&it, templates)) {
                anyhow::bail!(why);
            }
            Ok(it)
        };
        // Two corrections, as the manager's drafts get. A request that still fails stays open for the next night.
        let mut item = fill(&user);
        for _ in 0..2 {
            let Err(e) = &item else { break };
            item = fill(&format!("{user}\n\nYour previous answer was rejected: {e:#}. Return the corrected JSON object."));
        }
        match item {
            Ok(it) => items.push(it),
            Err(e) => notes.push(format!("request {}: parameters: {e:#}", py_repr(&m.subject))),
        }
    }
    Ok((items, notes))
}

/// A mail.read of the request mail READ_LEAD minutes before `it`, when it is still unread.
pub fn read_first(it: &PlanItem, inbox: Option<&[Message]>, templates: &BTreeMap<String, Template>, items: &[PlanItem]) -> Option<PlanItem> {
    let kind = templates.iter().find(|(_, t)| t.cap() == "mail.read")?.0;
    let m = inbox.unwrap_or_default().iter().find(|m| m.msgid == it.request && !m.read)?;
    let taken: BTreeSet<&str> = items.iter().map(|x| x.at.as_str()).collect();
    let mut t = minutes(&it.at)? - READ_LEAD;
    while t >= 0 && taken.contains(hhmm(t).as_str()) {
        t -= 1;
    }
    if t < 0 {
        return None;
    }
    Some(PlanItem {
        template: kind.clone(),
        at: hhmm(t),
        params: [("sender".to_string(), m.sender.clone()), ("subject".to_string(), m.subject.clone())].into_iter().collect(),
        context: format!("Reads the manager's mail {} before doing what it asks.", py_repr(&m.subject)),
        ..Default::default()
    })
}

/// Mail a requested file back to the manager once its write is done: saving it alone never reaches them.
pub fn deliver(it: &PlanItem, boss: &Person, inbox: Option<&[Message]>, templates: &BTreeMap<String, Template>, items: &[PlanItem]) -> Option<PlanItem> {
    let t = templates.get(&it.template).filter(|t| t.cap() == "file.write")?;
    let kind = templates.iter().find(|(_, x)| super::delivery(x))?.0;
    let m = inbox.unwrap_or_default().iter().find(|m| m.msgid == it.request)?;
    let mut values = t.defaults.clone();
    values.extend(it.values());
    let path = crate::template::format_map(t.writes.first()?, |k| values.get(k).cloned()).ok()?;
    let (folder, name) = path.rsplit_once('\\').unwrap_or(("", &path));
    if folder != "Documents" {
        return None;
    }
    let taken: BTreeSet<&str> = items.iter().map(|x| x.at.as_str()).collect();
    let mut at = minutes(&it.at)? + t.budget_minutes.ceil() as i64 + 1;
    while at < 24 * 60 && taken.contains(hhmm(at).as_str()) {
        at += 1;
    }
    if at >= 24 * 60 {
        return None;
    }
    let first = boss.name.split_whitespace().next().unwrap_or_default();
    let params = [
        ("to", addr(&boss.user)),
        ("to_name", boss.name.clone()),
        ("subject", format!("RE: {}", m.subject)),
        ("body", format!("hi {first}\nhere is {name} as you asked\n")),
        ("file_name", name.to_string()),
    ];
    Some(PlanItem {
        template: kind.clone(),
        at: hhmm(at),
        params: params.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        context: format!("Sends {name} back to the manager, who asked for it in {}.", py_repr(&m.subject)),
        request: it.request.clone(),
        ..Default::default()
    })
}

/// Why `it` does not do what its request asked, if it does not.
pub fn planned(it: &PlanItem, templates: &BTreeMap<String, Template>, root: &Path) -> Option<String> {
    let ask = match find(&it.request, root) {
        Err(e) => return Some(format!("request records unreadable: {e:#}")),
        Ok(None) => return Some("no record of this request".into()),
        Ok(Some(a)) => a,
    };
    let Some(t) = templates.get(&it.template) else { return Some(format!("unknown template {}", py_repr(&it.template))) };
    let mut values: std::collections::HashMap<String, String> = t.defaults.clone().into_iter().collect();
    values.extend(it.values());
    mismatch(&ask, t, &values)
}

/// Unrequested items that already do what `it`'s request asks (same task, every include phrase).
pub fn duplicates(items: &[PlanItem], it: &PlanItem, root: &Path) -> Result<Vec<PlanItem>> {
    let Some(ask) = find(&it.request, root)? else { return Ok(vec![]) };
    let words: Vec<String> = ask.include.iter().map(|p| mail::letters(p)).collect();
    if words.is_empty() {
        return Ok(vec![]);
    }
    Ok(items
        .iter()
        .filter(|x| x.request.is_empty() && x.template == ask.task)
        .filter(|x| {
            let text = mail::letters(&x.values().into_values().collect::<Vec<_>>().join(" "));
            words.iter().all(|w| text.contains(w))
        })
        .cloned()
        .collect())
}
