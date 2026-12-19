//! Mail reactions: before a slot the persona reads one new mail a colleague sent today and answers it when it
//! asks something of them. Only unread mail is new: a mail read once (here or in a planned task) is not taken again.
//! An unreadable Inbox is unknown: no reaction. A manager request that arrived today and no plan maps yet is mapped
//! here (react_request, with the nightly planner's requests::pending/candidates/planned) and remembered so the
//! nightly planner never maps it again; older ones are left to the nightly plan. The manager's other mail (a reply,
//! a note) is read like a colleague's.
use std::collections::HashMap;

use anyhow::Result;
use serde_json::{Value, json};

use super::{Reactor, noul};
use crate::calls::CapReached;
use crate::mail;
use crate::planner::{Context, Narrative, PlanItem, World, fill_recipient_names, role_templates, targets, validate};
use crate::requests;

pub const READ: &str = "outlook_read_mail";
pub const REPLY: &str = "outlook_reply_mail";
const PER_SENDER: usize = 3;
const ATTEMPTS: usize = 2;
const SHOWN: usize = 1500;
const REPLY_GATE: f64 = 0.5;
const REQUEST: &str = "request_reaction";

impl Reactor<'_> {
    /// Mail notifications per sender today and attempts per mail (from this day's ground truth).
    fn mail_counts(&self) -> Result<(HashMap<String, usize>, HashMap<String, usize>)> {
        let (mut senders, mut tries) = (HashMap::new(), HashMap::new());
        for r in self.records()? {
            let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
            if s("event") == "mail_notification" && !s("msgid").is_empty() {
                *senders.entry(s("sender")).or_default() += 1;
                *tries.entry(s("msgid")).or_default() += 1;
            }
        }
        Ok((senders, tries))
    }

    pub(super) fn react_mail(&mut self, day: &str, at: &str, run: &mut dyn FnMut(&PlanItem) -> Result<String>) -> Result<()> {
        if !self.templates.contains_key(READ) {
            return Ok(());
        }
        let me = self.persona.user.clone();
        let Some(inbox) = (self.inbox)(&me) else { return self.write(json!({"event": "mail_notification", "unknown": true})) };
        let world = match Narrative::load(&self.narrative) {
            Ok(w) => w,
            Err(e) => return self.write(json!({"event": "mail_notification", "error": format!("narrative unreadable: {e}")})),
        };
        if self.react_request(day, at, &inbox, &world, run)? {
            return Ok(());
        }
        // the manager's request mails are mapped by a plan (a reaction would answer them twice); their other mail is read
        let (people, colleagues) = (world.people_names(), &world.colleagues(&me) | &world.boss(&me));
        let boss = world.boss(&me);
        let root = crate::requests::root();
        let request = |m: &mail::Message| !matches!(crate::requests::find(&m.msgid, &root), Ok(None));
        let since = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")?.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc().timestamp_millis();
        let (senders, tries) = self.mail_counts()?;
        let domain = format!("@{}", mail::domain());
        let mut subjects = HashMap::new();
        for m in &inbox {
            *subjects.entry(m.subject.clone()).or_insert(0) += 1;
        }
        let mut new: Vec<_> = inbox
            .into_iter()
            .filter(|m| {
                let user = m.sender.strip_suffix(&domain).unwrap_or_default().to_string();
                m.cls == "IPM.Note"
                    && !m.read
                    && subjects.get(&m.subject) == Some(&1)
                    && !self.planned_mail.contains(&m.subject)
                    && colleagues.contains(&user)
                    && !m.subject.trim().is_empty()
                    && !m.msgid.is_empty()
                    && m.delivery_ms >= since
                    && tries.get(&m.msgid).copied().unwrap_or(0) < ATTEMPTS
                    && senders.get(&user).copied().unwrap_or(0) < PER_SENDER
                    && !self.policy.mail_reserved(&m.sender, &m.subject, &m.body)
                    && !(boss.contains(&user) && request(m))
            })
            .collect();
        new.sort_by_key(|m| m.delivery_ms);
        // ponytail: one mail per slot; the rest wait for the next slot (the per-sender cap still holds)
        let Some(m) = new.into_iter().next() else { return Ok(()) };
        let user = m.sender.strip_suffix(&domain).unwrap_or_default().to_string();
        let name = people.get(&user).cloned().unwrap_or_else(|| user.clone());
        self.write(json!({"event": "mail_notification", "sender": user, "msgid": m.msgid, "subject": m.subject}))?;
        let read = PlanItem {
            at: at.into(),
            template: READ.into(),
            params: [("sender".to_string(), m.sender.clone()), ("subject".to_string(), m.subject.clone())].into_iter().collect(),
            context: format!("A mail notification: new mail from {name}"),
            ..Default::default()
        };
        if run(&read)? != "done" || !self.templates.contains_key(REPLY) {
            return Ok(());
        }
        // no Decider answer: no reply (a missed answer is noise; an unwanted one is a wrong effect)
        let Some(decider) = &self.decider else { return Ok(()) };
        let body: String = mail::above_quote(&m.body).trim().chars().take(SHOWN).collect();
        let q = noul(
            "Does this mail from a colleague ask the reader (You) a question or for an answer, so that a coworker would reply to it now?",
            "A question or request to the reader that a short reply answers.",
            "Only information, thanks, a done-note, or nothing that needs an answer from the reader.",
        );
        let yes = match decider(&json!({"mail": {"from": name, "subject": m.subject, "body": body}}), &json!({"reply": q})).and_then(|a| Ok((a.noul("reply")?, a.cost))) {
            Ok(y) => y,
            Err(e) if e.is::<CapReached>() => return Err(e),
            Err(e) => return self.write(json!({"event": "mail_triage", "msgid": m.msgid, "error": e.to_string().chars().take(300).collect::<String>()})),
        };
        self.write(json!({"event": "mail_triage", "msgid": m.msgid, "reply": (yes.0 * 1000.0).round() / 1000.0, "cost": yes.1}))?;
        if yes.0 < REPLY_GATE {
            return Ok(());
        }
        let reply = PlanItem {
            at: at.into(),
            template: REPLY.into(),
            params: [("to".to_string(), m.sender.clone()), ("to_name".to_string(), name), ("subject".to_string(), m.subject.clone())].into_iter().collect(),
            context: "Answering the mail just read".into(),
            ..Default::default()
        };
        run(&reply).map(drop)
    }

    /// One manager request mail from today that no plan maps yet: read it, map it to a task (Decider picks the task,
    /// fail closed; the LLM fills it in), check it as the nightly plan does, remember it (the nightly planner then
    /// skips it), do it, and mail a requested file back. One try per mail: a failure is left to the nightly plan.
    /// Returns whether it acted (one mail per slot).
    fn react_request(&mut self, day: &str, at: &str, inbox: &[mail::Message], world: &Narrative, run: &mut dyn FnMut(&PlanItem) -> Result<String>) -> Result<bool> {
        let me = self.persona.user.clone();
        let (Some(decide), Ok(boss)) = (&self.decide, requests::manager_of(world, &me)) else { return Ok(false) };
        if !self.templates.contains_key(READ) {
            return Ok(false);
        }
        let date = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")?;
        let since = date.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc().timestamp_millis();
        let tried: std::collections::BTreeSet<String> =
            self.records()?.iter().filter(|r| r.get("event").and_then(Value::as_str) == Some(REQUEST)).filter_map(|r| r.get("msgid")?.as_str().map(String::from)).collect();
        let root = requests::root();
        let w = World::new(&root);
        let Some(m) = requests::pending(&w, &me, &boss, Some(inbox), &self.policy, date)?.into_iter().filter(|m| m.delivery_ms >= since && !tried.contains(&m.msgid)).min_by_key(|m| m.delivery_ms) else { return Ok(false) };
        let people = world.people_names();
        let role = role_templates(&self.templates, &self.persona);
        let rec = |extra: Value| {
            let mut r = json!({"event": REQUEST, "msgid": m.msgid, "subject": m.subject});
            r.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
            r
        };
        let map = &self.map;
        let mapped = requests::candidates(&mut |u| map(u), &mut |s, o| decide(s, o), &w, &self.persona, &boss, std::slice::from_ref(&m), &role, date, &people);
        let (items, notes) = match mapped {
            Ok(x) => x,
            Err(e) if e.is::<CapReached>() => return Err(e),
            Err(e) => return self.write(rec(json!({"error": format!("{e:#}")}))).map(|_| false),
        };
        let Some(mut it) = items.into_iter().next() else { return self.write(rec(json!({"notes": notes}))).map(|_| false) };
        it.at = at.into();
        fill_recipient_names(std::slice::from_mut(&mut it), &people);
        let ctx = Context {
            templates: role.clone(),
            policy: self.policy.clone(),
            colleagues: people.keys().filter(|u| **u != me).cloned().collect(),
            existing: (self.existing)()?.into_iter().chain(self.taken.iter().cloned()).collect(),
            people: people.clone(),
            user: me.clone(),
            day: day.into(),
            ..Default::default()
        };
        let why = validate(std::slice::from_ref(&it), &ctx)?.into_iter().next().map(|(_, w)| w).or_else(|| requests::planned(&it, &self.templates, &root));
        if let Some(why) = why {
            requests::remember(&root, &me, &m.msgid, &format!("rejected: {why}"))?;
            return self.write(rec(json!({"item": it, "rejected": why}))).map(|_| false);
        }
        let name = people.get(&boss.user).cloned().unwrap_or_else(|| boss.name.clone());
        let read = PlanItem {
            at: at.into(),
            template: READ.into(),
            params: [("sender".to_string(), m.sender.clone()), ("subject".to_string(), m.subject.clone())].into_iter().collect(),
            context: format!("A mail notification: new mail from {name}"),
            ..Default::default()
        };
        self.write(rec(json!({"item": it})))?;
        if run(&read)? != "done" {
            return self.write(rec(json!({"read": "failed"}))).map(|_| true);
        }
        // remembered before the task runs: its outcome check then records the file as written and checked
        requests::remember(&root, &me, &m.msgid, "mapped at run time")?;
        self.taken.extend(targets(&it, &self.templates).into_iter().map(|(_, v)| v));
        let status = run(&it)?;
        let back = (status == "done").then(|| requests::deliver(&it, &boss, Some(inbox), &role, &[])).flatten().map(|b| PlanItem { at: at.into(), ..b });
        let mut done = json!({"status": status});
        if let Some(back) = back {
            done["delivery"] = match requests::planned(&back, &self.templates, &root) {
                Some(why) => json!({"rejected": why}),
                None => json!({"status": run(&back)?}),
            };
        }
        self.write(rec(done)).map(|_| true)
    }
}
