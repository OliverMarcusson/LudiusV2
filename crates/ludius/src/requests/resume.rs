//! What to do next about a suspended request: external state decides, never the last attempt's status. A send that
//! may have happened is not repeated, and a file that was already written is delivered instead of written again.
use std::path::Path;

use anyhow::Result;
use chrono::{Duration, NaiveDate};
use rand::SeedableRng as _;

use super::map::{deliver, plans_for, prior_item};
use super::{WRITTEN, find, fulfilled, lacks, mismatch, remember, seen, text};
use crate::guestfile::GuestFile;
use crate::mail::Message;
use crate::planner::{Attempt, Person, PlanItem, World, attempt, day_records, load_plan, stem_of};
use crate::tasks::{Task, Template, effect_after, write_paths};

/// Reads a persona's file: (user, profile path). None: unreadable, so unknown.
pub(crate) type Read<'a> = &'a dyn Fn(&str, &str) -> Option<GuestFile>;
/// Whether an earlier attempt (its day log, item and template) had its effect, and why.
pub(crate) type Prove<'a> = &'a dyn Fn(&Path, &PlanItem, &Template) -> (Option<bool>, String);

#[derive(Debug, PartialEq)]
pub(crate) enum Next {
    Plan(Box<PlanItem>),
    /// An earlier attempt did it after all: the evidence.
    Done(String),
    /// Stays suspended: planning it could repeat an effect or cannot succeed yet.
    Wait(String),
}

/// Whether the attempt at `item` recorded in `log` did what its request asked. Some(false) only when the effect
/// provably did not happen, so another attempt cannot repeat it.
pub(crate) fn proven(log: &Path, root: &Path, user: &str, tz: &str, item: &PlanItem, t: &Template, read: Read) -> (Option<bool>, String) {
    let since = match attempt(log, &item.at, &item.template) {
        Ok(Attempt::None) => return (Some(false), "the task never started".into()),
        Ok(Attempt::At(ms)) => ms,
        Ok(Attempt::Unknown) => return (None, "its start time is not on record".into()),
        Err(e) => return (None, format!("day log unreadable: {e:#}")),
    };
    let mut task = match Task::new(t.clone(), item.instance(), &mut rand::rngs::StdRng::seed_from_u64(0)) {
        Ok(task) => task,
        Err(e) => return (None, format!("external check unavailable: {e:#}")),
    };
    (task.owner, task.tz, task.started_ms) = (user.into(), tz.into(), since);
    if t.cap() == "file.write" {
        return written(&task, root, read);
    }
    if t.cap() == "mail.reply" {
        task.values.insert("reply_to".into(), item.request.clone());
    }
    match effect_after(&mut task, since, read) {
        Some(true) => match fulfilled(&task, root) {
            (true, why) => (Some(true), format!("external state: {why}")),
            (false, why) => (None, format!("it took effect, but the request check failed: {why}")),
        },
        Some(false) => (Some(false), "external check found no effect".into()),
        None => (None, "external outcome unreadable or unclear".into()),
    }
}

/// The attempt began only after its files were seen absent, so a file written since then is its own.
fn written(task: &Task, root: &Path, read: Read) -> (Option<bool>, String) {
    let ask = match find(&task.inst.request, root) {
        Ok(Some(a)) => a,
        Ok(None) => return (None, "no record of this request".into()),
        Err(e) => return (None, format!("request records unreadable: {e:#}")),
    };
    let paths = match write_paths(task) {
        Ok(p) => p,
        Err(e) => return (None, format!("write paths: {e:#}")),
    };
    let (mut texts, mut absent) = (vec![], 0);
    for rel in &paths {
        match read(&task.owner, rel) {
            None => return (None, format!("{rel}: unreadable")),
            Some(f) if !f.exists => absent += 1,
            Some(f) if f.written_ms < task.started_ms => return (None, format!("{rel}: exists, not written by this task")),
            Some(f) => texts.push(text(rel, &f.data)),
        }
    }
    if texts.is_empty() {
        return (Some(false), "the file is not there".into());
    }
    if absent > 0 {
        return (None, "only some of its files are there".into());
    }
    if let Some(why) = mismatch(&ask, &task.template, &task.values) {
        return (None, why);
    }
    let missing = lacks(&ask.include, &texts.join(" "));
    if missing.is_empty() { (Some(true), "matches the request".into()) } else { (None, format!("file lacks {missing:?}")) }
}

/// Whether the day in `log` may still run its remaining items. A day before yesterday is over even if it never ended.
fn running(log: &Path, day: &str, planning: NaiveDate) -> Result<bool> {
    if day.parse::<NaiveDate>()? + Duration::days(1) < planning {
        return Ok(false);
    }
    if !log.exists() {
        return Ok(true);
    }
    let last = day_records(log)?.into_iter().filter_map(|r| r.get("event")?.as_str().map(String::from)).rfind(|e| e == "day_start" || e == "day_end");
    Ok(last.as_deref() != Some("day_end"))
}

/// The next step for request `msgid`, or None when no earlier plan has it (it is mapped as new).
#[allow(clippy::too_many_arguments)]
pub(crate) fn resume(world: &World, user: &str, msgid: &str, planning: NaiveDate, boss: &Person, mails: &[Message], templates: &std::collections::BTreeMap<String, Template>, prove: Prove) -> Result<Option<Next>> {
    let Some(mut main) = prior_item(world, user, msgid, templates)? else { return Ok(None) };
    let mut ready = seen(&world.root, user)?.get(msgid).map(String::as_str) == Some(WRITTEN);
    for path in plans_for(world, user) {
        let Ok(plan) = load_plan(&path, true) else { return Ok(Some(Next::Wait(format!("{} is unreadable", path.display())))) };
        let Some(date) = stem_of(&path).get(..10).map(String::from) else { continue };
        let log = world.day_log(user, &date);
        if plan.items.iter().any(|it| it.request == msgid) && running(&log, &date, planning)? {
            return Ok(Some(Next::Wait(format!("{date} has not ended and may still do it"))));
        }
        for it in plan.items.iter().filter(|it| it.request == msgid) {
            let Some(t) = templates.get(&it.template) else { return Ok(Some(Next::Wait(format!("{} is not available", it.template)))) };
            let file = t.cap() == "file.write";
            if (!file && !t.irreversible()) || (file && ready) {
                continue;
            }
            match prove(&log, it, t) {
                (Some(true), _) if file => {
                    remember(&world.root, user, msgid, WRITTEN)?;
                    ready = true;
                }
                (Some(true), why) => return Ok(Some(Next::Done(format!("{} on {date}: {why}", it.template)))),
                (Some(false), _) => {}
                (None, why) => return Ok(Some(Next::Wait(format!("{} on {date}: {why}", it.template)))),
            }
        }
    }
    if crate::reply::missing_attachment(&main, templates).is_some() {
        return Ok(None); // Its old text cannot be planned again, and nothing was sent: write it anew.
    }
    // Prerequisites and interrupts belong to the earlier day.
    (main.requires, main.interrupt) = (None, false);
    if ready && templates.get(&main.template).is_some_and(|t| t.cap() == "file.write") {
        return Ok(Some(match deliver(&main, boss, Some(mails), templates, &[]) {
            Some(back) => Next::Plan(Box::new(back)),
            None => Next::Wait("the file is written, but no task can mail it back".into()),
        }));
    }
    Ok(Some(Next::Plan(Box::new(main))))
}

#[cfg(test)]
mod tests;
