//! Writing a day plan (planner.plan_day): seeded slots decide what happens when and to whom, the planner LLM
//! writes the content, `validate` rejects what doesn't hold, one fix round, the rest is dropped and reported.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};
use chrono::{Datelike, NaiveDate};
use indexmap::IndexMap;
use rand::distr::weighted::WeightedIndex;
use rand::rngs::StdRng;
use rand::seq::{IndexedRandom, SliceRandom};
use rand::{RngExt as _, SeedableRng};
use serde::Deserialize;
use sha2::Digest;

use super::check::{owned_problem, taken_names, uses_own_file};
use super::validate::{Context, validate};
use super::{BREAK, DayPlan, Narrative, PlanItem, REACTION_ONLY, Scenario, chat_channels, leaf, minutes};
use crate::calls::CapReached;
use crate::decisions::DecisionsClient;
use crate::llm::{Check, LlmClient};
use crate::policy::Policy;
use crate::tasks::{ATTACHABLE, Persona, Template, sends};
use crate::template::casefold;

pub(crate) const NARRATIVE_SYSTEM: &str = "You write the backstory of a fictional, ordinary small company for a cyber-defence training range. \
It must read as mundane and plausible: real-sounding departments, projects and calendar events. \
No security incidents, no hacking, no real companies or real people.";
const PLAN_SYSTEM: &str = "You write the content of one ordinary working day for one employee of a fictional company in a training range. \
The day's tasks, times and recipients are fixed; you give each one a concrete reason that follows from the \
company story, the persona's role and what really happened before, and write all content (file names, note \
text, search queries, messages) in the persona's own style. Use plain ASCII only. Never mention the range, \
training, Ludius, security tools or anything outside the fiction.";
pub(crate) const GOSSIP: &str = "harmless office gossip about colleagues or the company, built only on the company story's people, projects and events (their facts and dates exactly as the story gives them, never a new state or date that could contradict what colleagues say), never about anyone's misconduct, health, pay, relationships or job";
const DM_PURPOSES: [&str; 2] = [
    "one brief observation grounded in today’s work, no question or greeting",
    "ask the colleague for something concrete the persona needs (a note, a file, a mail with a figure), saying what",
];
const WORK_ITEMS: (usize, usize) = (5, 8);
const GOSSIP_DAYS: f64 = 0.7;
const INTERRUPT: f64 = 0.4;
const SLOT_GAP: i64 = 15;
const SHOWN_EXISTING: usize = 80;
/// Capabilities that can settle a follow-up ("" is a template without one).
const SETTLES: [&str; 5] = ["", "file.write", "mail.send", "chat.dm", "calendar.invite"];
const TO_SOMEONE: [&str; 5] = ["mail.send", "chat.dm", "chat.file", "chat.read", "calendar.invite"];
pub(crate) const NEEDS_INBOX: [&str; 9] = ["mail.read", "mail.file", "mail.delete", "mail.archive", "mail.save", "mail.reply", "mail.reply_all", "mail.forward", "mail.search"];

/// A mail search for this subject: its first few words, as a person types into the search box.
pub(crate) fn search_query(subject: &str) -> String {
    subject.split_whitespace().take(4).collect::<Vec<_>>().join(" ")
}
const DERIVED: [&str; 1] = ["to_name"];

/// Everything a day plan is written from.
pub struct Day<'a> {
    pub narrative: &'a Narrative,
    pub persona: &'a Persona,
    pub date: NaiveDate,
    /// What happened so far (World::summary).
    pub world: String,
    pub history: Vec<String>,
    pub waiting_chat: Option<BTreeSet<String>>,
    pub policy: Policy,
    pub scenario: Option<Scenario>,
    /// Open follow-up id -> what it is about, in the order they came in.
    pub followups: IndexMap<String, String>,
    pub existing: Vec<String>,
    pub mail_threads: BTreeMap<String, (String, String)>,
    pub inbox: BTreeSet<(String, String)>,
    /// Messages with other recipients verified against the roster.
    pub group_mail: BTreeSet<(String, String)>,
    /// None means unavailable, including failed reads.
    pub desk: Option<Vec<serde_json::Value>>,
    /// Unambiguous inbox mail with no reply in successfully read Sent Items.
    pub replyable: BTreeSet<(String, String)>,
    pub recipient_files: super::RecipientFiles,
    pub owned: BTreeMap<String, String>,
    pub invites: BTreeSet<(String, String)>,
    pub unread: BTreeSet<(String, String)>,
    /// Times already taken today (HH:MM).
    pub taken: Vec<String>,
    /// Inbox mail -> its attachment names.
    pub attached: BTreeMap<(String, String), Vec<String>>,
}

impl Day<'_> {
    fn day(&self) -> String {
        self.date.format("%Y-%m-%d").to_string()
    }

    fn window(&self) -> Option<&Scenario> {
        self.scenario.as_ref().filter(|s| s.date == self.day())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    items: Vec<PlanItem>,
}

impl Check for Draft {
    fn check(&self) -> Result<()> {
        self.items.iter().try_for_each(|it| it.clone().normalize())
    }
}

impl Check for Narrative {
    fn check(&self) -> Result<()> {
        Narrative::check(self)
    }
}

pub(crate) fn seeded(seed: &str) -> StdRng {
    StdRng::from_seed(sha2::Sha256::digest(seed.as_bytes()).into())
}

fn hhmm(m: i64) -> String {
    format!("{:02}:{:02}", m.div_euclid(60).rem_euclid(24), m.rem_euclid(60))
}

/// The task catalog the planner LLM picks content for (shuffled by `seed` when given).
pub fn catalog(templates: &BTreeMap<String, Template>, seed: &str) -> String {
    let mut lines: Vec<String> = templates
        .values()
        .map(|t| {
            let params: Vec<&str> = t.params.iter().map(String::as_str).filter(|p| !DERIVED.contains(p)).collect();
            let params = if params.is_empty() { "none".to_string() } else { params.join(", ") };
            let rare = if t.plan_weight < 1.0 { format!(" Plan it rarely, about {} times as often as other tasks.", t.plan_weight) } else { String::new() };
            format!("- {}: {} Parameters: {params}.{rare}", t.task, t.about)
        })
        .collect();
    if !seed.is_empty() {
        lines.shuffle(&mut seeded(seed));
    }
    lines.push(format!("- {BREAK}: away from the desk (lunch, coffee, meeting), screen locked. Set minutes."));
    lines.join("\n")
}

/// `brief`: the company as the range spec gives it (name, industry, departments), or empty to invent one.
pub fn make_narrative(llm: &LlmClient, personas: &[Persona], start: NaiveDate, brief: &str) -> Result<Narrative> {
    let who: Vec<String> = personas.iter().map(|p| format!("- {} (account {}): {}, {}", p.name, p.user, p.role, p.department)).collect();
    let user = format!(
        "{brief}{}Range start date: {}.\nThese employees are personas and must appear in people with their account as user:\n{}\n\n\
         Return JSON with keys company, city, summary (3-5 sentences), people (8-15 entries: name, role, department, user (a short \
         lower-case account for everyone), manager (the user of the person they report to; empty only for the head of the company; \
         every employee listed above reports to someone who is not one of them)), projects (3-6 short strings) and events (6-12 \
         entries: date YYYY-MM-DD within four weeks of the start, what). Include the routine (month-end close, team meetings) and a \
         few one-offs (an office move, a supplier change, a system migration).",
        if brief.is_empty() { "" } else { "
" },
        start.format("%Y-%m-%d"),
        who.join("\n")
    );
    let mut n: Narrative = llm.json(NARRATIVE_SYSTEM, &user, 0.9, 2)?;
    n.accounts = personas.iter().map(|p| p.user.clone()).collect();
    Ok(n)
}

pub fn installed(app: &str) -> bool {
    std::env::var("LUDIUS_APPS").map_or(true, |apps| apps.split(',').any(|a| a.trim() == app))
}

/// The templates this persona may be planned: lookalikes only from their risk profile, installed apps,
/// fallbacks only when the main app is missing, the add-ons their checks need, and every `$VAR` default set.
pub fn role_templates(templates: &BTreeMap<String, Template>, persona: &Persona) -> BTreeMap<String, Template> {
    templates
        .iter()
        .filter(|(k, t)| {
            (t.resembles.is_empty() || persona.risk_profile.contains(k))
                && !REACTION_ONLY.contains(&t.cap())
                && super::missing_addon(t.cap()).is_none()
                && installed(&t.app)
                && !(!t.fallback_for.is_empty() && installed(&t.fallback_for))
                && t.defaults.values().filter_map(|v| v.strip_prefix('$')).all(|v| std::env::var(v).is_ok_and(|x| !x.is_empty()))
        })
        .map(|(k, t)| (k.clone(), t.clone()))
        .collect()
}

/// Sets `to_name` from the company story. A `to` copied from a list as "Name <address>" becomes the address.
pub fn fill_recipient_names(items: &mut [PlanItem], people: &BTreeMap<String, String>) {
    for it in items {
        if let Some(to) = it.params.get_mut("to") {
            if let Some((_, address)) = to.trim().strip_suffix('>').and_then(|t| t.rsplit_once('<')) {
                *to = address.trim().to_string();
            }
            let user = to.trim().to_lowercase().split('@').next().unwrap_or("").to_string();
            it.content.shift_remove("to_name");
            it.params.insert("to_name".into(), people.get(&user).cloned().unwrap_or_default());
        }
    }
}

/// LUDIUS_SOCIAL: how much chat and gossip a day has (0 = off, 1 = normal).
pub(crate) fn social() -> Result<f64> {
    let raw = std::env::var("LUDIUS_SOCIAL").unwrap_or_else(|_| "1".into());
    match raw.trim().parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(v),
        _ => bail!("LUDIUS_SOCIAL must be a non-negative number, got {raw:?}"),
    }
}

/// Per-template plausibility weights and the task that settles each follow-up, from the Decider.
fn fit(decider: Option<&DecisionsClient>, d: &Day, eligible: &BTreeMap<String, Template>, followups: &IndexMap<String, String>, open: &[String]) -> Result<(BTreeMap<String, f64>, BTreeMap<String, String>)> {
    let Some(decider) = decider else { return Ok((eligible.keys().map(|k| (k.clone(), 1.0)).collect(), BTreeMap::new())) };
    let p = d.persona;
    let who = format!("{}, {} ({}). Style: {}", p.name, p.role, p.department, if p.style.is_empty() { "ordinary" } else { &p.style });
    let weekday = d.date.format("%A");
    let mut questions = serde_json::Map::new();
    for (k, t) in eligible {
        questions.insert(
            format!("t_{k}"),
            serde_json::json!({
                "type": "noul",
                "instructions": format!("Would {} plausibly do this kind of task on {weekday} as part of their work, given their role and what is going on? Task: {}", p.name, t.about),
                "criteria": {"true": "A plausible task for this person today.", "false": "Out of character or role."},
            }),
        );
    }
    let followup_keys: Vec<(String, String)> = followups.keys().enumerate().map(|(i, f)| (f.clone(), format!("f_{i}"))).collect();
    if !open.is_empty() {
        let criteria: serde_json::Map<String, serde_json::Value> = open.iter().map(|k| (k.clone(), eligible[k].about.clone().into())).collect();
        for (f, qk) in &followup_keys {
            let about = &followups[f];
            questions.insert(qk.clone(), serde_json::json!({"type": "choice", "instructions": format!("Which task settles this follow-up best? {about}"), "criteria": criteria}));
        }
    }
    let tail: String = d.world.chars().rev().take(6000).collect::<Vec<_>>().into_iter().rev().collect();
    let answers = decider.ask(&serde_json::json!({"persona": who, "what happened so far": tail}), &serde_json::Value::Object(questions))?;
    let weights = eligible.keys().map(|k| Ok((k.clone(), answers.noul(&format!("t_{k}"))?.max(0.02)))).collect::<Result<_>>()?;
    let settle = if open.is_empty() {
        BTreeMap::new()
    } else {
        followup_keys.iter().filter_map(|(f, qk)| answers.answers[qk]["choice"].as_str().map(|c| (f.clone(), c.to_string()))).collect()
    };
    Ok((weights, settle))
}

/// The seeded slot planner's state (planner.day_slots' closures).
struct Slots<'a> {
    d: &'a Day<'a>,
    templates: &'a BTreeMap<String, Template>,
    rng: StdRng,
    colleagues: Vec<String>,
    people: BTreeMap<String, String>,
    channels: Vec<String>,
    shares: Vec<String>,
    mails: Vec<(String, String)>,
    cleanable: Vec<(String, String)>,
    replies: Vec<(String, String)>,
    saves: Vec<((String, String), String)>,
    fresh: Vec<(String, String)>,
    downloads: Vec<(String, String)>,
    used_files: BTreeSet<String>,
    recycled_files: BTreeSet<String>,
}

impl Slots<'_> {
    fn to(&mut self, mut it: PlanItem, user: Option<&str>) -> PlanItem {
        let Some(user) = user.map(String::from).or_else(|| self.colleagues.choose(&mut self.rng).cloned()) else { return it };
        it.params.insert("to".into(), format!("{user}@{}", crate::mail::domain()));
        it.params.insert("to_name".into(), self.people.get(&user).cloned().unwrap_or_else(|| user.clone()));
        if sends(self.templates[&it.template].cap()).is_some() {
            it.handoff = user;
        }
        it
    }

    /// A Cc colleague other than the To recipient.
    fn cc(&mut self, mut it: PlanItem) -> PlanItem {
        let to = it.params.get("to").map(|a| a.split('@').next().unwrap_or("").to_string()).unwrap_or_default();
        let others: Vec<String> = self.colleagues.iter().filter(|c| **c != to).cloned().collect();
        if let Some(user) = others.choose(&mut self.rng) {
            it.params.insert("cc".into(), format!("{user}@{}", crate::mail::domain()));
            it.params.insert("cc_name".into(), self.people.get(user).cloned().unwrap_or_else(|| user.clone()));
        }
        it
    }

    fn of(&self, cap: &str) -> Vec<String> {
        self.templates.iter().filter(|(_, t)| t.cap() == cap && t.resembles.is_empty()).map(|(k, _)| k.clone()).collect()
    }

    /// The persona's own files this template can act on; None when nothing tells (no files, or no file parameter).
    fn own(&self, k: &str) -> Option<Vec<IndexMap<String, String>>> {
        let (t, owned, day) = (&self.templates[k], &self.d.owned, self.d.day());
        let (mut fits, mut known) = (Vec::new(), owned.is_empty());
        let recycle = t.cap() == "file.recycle";
        let folder = owned.keys().filter_map(|p| p.strip_prefix("documents\\")).find(|p| !p.contains(['.', '\\']));
        if t.cap() == "file.move" && folder.is_none() {
            return Some(vec![]);
        }
        for path in owned.keys() {
            let name = path.rsplit('\\').next().unwrap_or(path);
            let (stem, ext) = name.rsplit_once('.').unwrap_or(("", name));
            let stem_cf = casefold(stem);
            let name_cf = casefold(name);
            if self.recycled_files.contains(&stem_cf) || self.recycled_files.contains(&name_cf) {
                known = true;
                continue;
            }
            if recycle && (self.used_files.contains(&stem_cf) || self.used_files.contains(&name_cf)) {
                known = true;
                continue;
            }
            for c in [vec![("file_name", name)], vec![("file_name", stem)], vec![("file_name", stem), ("file_ext", ext)]] {
                let mut params: IndexMap<String, String> = c.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
                if t.cap() == "file.move" && let Some(folder) = folder {
                    params.insert("folder_name".into(), folder.into());
                }
                let it = PlanItem { at: "00:00".into(), template: k.into(), params: params.clone(), ..Default::default() };
                let why = owned_problem(&it, t, owned, &day, &[]);
                known |= why.as_deref() != Some("missing parameters");
                if why.is_none() {
                    fits.push(params);
                    break;
                }
            }
        }
        known.then_some(fits)
    }

    fn slot(&mut self, k: &str, why: &str) -> PlanItem {
        let mut it = PlanItem { at: "00:00".into(), template: k.into(), context: why.into(), ..Default::default() };
        let t = &self.templates[k];
        let cap = t.cap().to_string();
        if uses_own_file(t)
            && let Some(fits) = self.own(k)
            && let Some(c) = fits.choose(&mut self.rng)
        {
            if let Some(f) = c.get("file_name") {
                let cf = casefold(f);
                if cap == "file.recycle" {
                    self.recycled_files.insert(cf.clone());
                }
                self.used_files.insert(cf);
            }
            it.params.extend(c.clone());
        }
        let domain = crate::mail::domain();
        match cap.as_str() {
            c if TO_SOMEONE.contains(&c) => {
                it = self.to(it, None);
                if t.params.iter().any(|p| p == "cc") {
                    it = self.cc(it);
                }
            }
            "mail.forward" => {
                if let Some((u, subject)) = self.mails.choose(&mut self.rng).cloned() {
                    it.params.extend([("sender".into(), format!("{u}@{domain}")), ("subject".into(), subject)]);
                    if let Some(to) = self.colleagues.iter().filter(|c| **c != u).cloned().collect::<Vec<_>>().choose(&mut self.rng).cloned() {
                        it = self.to(it, Some(&to));
                    }
                }
            }
            "mail.search" => {
                if let Some((u, subject)) = self.fresh.pop() {
                    let query = search_query(&subject);
                    it.params.extend([("sender".into(), format!("{u}@{domain}")), ("subject".into(), subject), ("query".into(), query)]);
                }
            }
            "mail.reply" | "mail.reply_all" => {
                if let Some(i) = self.replies.iter().rposition(|key| cap == "mail.reply" || self.d.group_mail.contains(key)) {
                    let (u, subject) = self.replies.remove(i);
                    it = self.to(it, Some(&u));
                    it.params.insert("subject".into(), subject);
                }
            }
            "mail.read" => {
                if let Some((u, subject)) = self.fresh.pop() {
                    it.params.extend([("sender".into(), format!("{u}@{domain}")), ("subject".into(), subject)]);
                }
            }
            "mail.save" => {
                if let Some(((u, subject), name)) = self.saves.choose(&mut self.rng).cloned() {
                    it.params.extend([("sender".into(), format!("{u}@{domain}")), ("subject".into(), subject), ("file_name".into(), name)]);
                }
            }
            "mail.file" => {
                if let Some((u, subject)) = self.mails.choose(&mut self.rng).cloned() {
                    let key = (u.clone(), subject.clone());
                    self.mails.retain(|m| m != &key);
                    self.cleanable.retain(|m| m != &key);
                    self.replies.retain(|m| m != &key);
                    self.saves.retain(|(m, _)| m != &key);
                    it.params.extend([("sender".into(), format!("{u}@{domain}")), ("subject".into(), subject)]);
                }
            }
            "mail.delete" | "mail.archive" => {
                let cap_n = self.cleanable.len().min(4);
                let n = if cap_n == 0 { 0 } else { self.rng.random_range(0..=cap_n) };
                let mut lines = Vec::with_capacity(n);
                for _ in 0..n {
                    if let Some((u, subject)) = self.cleanable.pop() {
                        let key = (u.clone(), subject.clone());
                        self.mails.retain(|m| m != &key);
                        self.replies.retain(|m| m != &key);
                        self.saves.retain(|(m, _)| m != &key);
                        lines.push(format!("{u}@{domain}|{subject}"));
                    }
                }
                it.params.insert("targets".into(), lines.join("\n"));
            }
            "chat.post" => {
                if let Some(c) = self.channels.choose(&mut self.rng) {
                    it.params.insert("channel".into(), c.clone());
                }
            }
            "file.share" => {
                if let Some(s) = self.shares.choose(&mut self.rng) {
                    it.params.insert("share".into(), s.clone());
                }
            }
            "file.download" => {
                if let Some((file_name, page)) = self.downloads.pop() {
                    it.params.extend([("page".into(), page), ("file_name".into(), file_name)]);
                }
            }
            _ => {}
        }
        it
    }

    fn eligible(&self, k: &str, t: &Template) -> bool {
        let cap = t.cap();
        t.resembles.is_empty()
            && cap != "calendar.respond"
            && (!TO_SOMEONE.contains(&cap) || !self.colleagues.is_empty())
            && (!matches!(cap, "mail.read" | "mail.file" | "mail.save" | "mail.reply" | "mail.forward" | "mail.search") || !self.mails.is_empty())
            && (!matches!(cap, "mail.read" | "mail.search") || !self.fresh.is_empty())
            && (cap != "mail.forward" || self.colleagues.len() > 1)
            && (cap != "mail.reply_all" || self.replies.iter().any(|key| self.d.group_mail.contains(key)))
            && !cap.starts_with("desk.")
            && (!t.params.iter().any(|p| p == "cc") || self.colleagues.len() >= 2)
            && (cap != "mail.reply" || !self.replies.is_empty())
            && (cap != "mail.save" || !self.saves.is_empty())
            && (cap != "chat.post" || !self.channels.is_empty())
            && (cap != "file.share" || !self.shares.is_empty())
            && (cap != "file.download" || !self.downloads.is_empty())
            && (!uses_own_file(t) || self.own(k).is_none_or(|f| !f.is_empty()))
    }
}

fn shuffled<T: Clone>(v: &[T], rng: &mut StdRng) -> Vec<T> {
    let mut v = v.to_vec();
    v.shuffle(rng);
    v
}

// Only server-observed revisions can advance. Unfinished work remains assigned
// on the server and is reconsidered on the next planning day.
fn desk_slots(d: &Day, templates: &BTreeMap<String, Template>) -> Vec<PlanItem> {
    if d.desk.is_none() { return Vec::new(); }
    let name = |cap: &str| templates.iter().find(|(_, t)| t.cap() == cap && t.plan_weight > 0.0).map(|(k, _)| k.clone());
    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(template) = name("desk.update") {
        for r in d.desk.iter().flatten().rev() {
            let Some((reference, version, action)) = transition(r, &d.persona.user) else { continue };
            if !seen.insert(reference.clone()) { continue; }
            if r["kind"] == "Document" {
                let cap = if action == "Respond" { "desk.pdf" } else { "desk.print" };
                if (cap != "desk.print" || r["needs_print"] == true) && let Some(task) = name(cap) {
                    items.push(PlanItem {
                        template: task, objective: reference.clone(),
                        context: format!("Review the current revision of {reference} before {action}"),
                        params: [("reference".into(), reference.clone()), ("version".into(), version.clone())].into(),
                        ..Default::default()
                    });
                }
            }
            items.push(PlanItem {
                template: template.clone(),
                context: format!("{action} for {reference} using the latest work desk details"),
                objective: reference.clone(),
                params: [("reference".into(), reference), ("version".into(), version), ("action".into(), action.into())].into(),
                ..Default::default()
            });
            if seen.len() == 2 { break; }
        }
    }
    let accounts = &d.narrative.accounts;
    let weekday = d.date.weekday().num_days_from_monday() as usize;
    let offset = d.date.num_days_from_ce() as usize;
    // Rotate the requester. Leave Thursday and Friday for responses and closure.
    if weekday < 3 && accounts.len() > 1 && accounts[offset % accounts.len()] == d.persona.user
        && let (Some(template), Some(_)) = (name("desk.create"), name("desk.update"))
    {
        let target = &accounts[(offset + 1) % accounts.len()];
        let (prefix, kind) = if weekday == 1 { ("DOC", "Document") } else { ("IT", "Ticket") };
        let reference = format!("{prefix}-{}", d.date.format("%Y%m%d"));
        if let Some(person) = d.narrative.people.iter().find(|p| &p.user == target && p.user != d.persona.user) {
            items.push(PlanItem {
                template, objective: reference.clone(),
                context: format!("Ask {} to review a {kind} for an active project", person.name),
                params: [("reference".into(), reference), ("kind".into(), kind.into()),
                    ("to".into(), format!("{target}@{}", crate::mail::domain())), ("to_name".into(), person.name.clone())].into(),
                ..Default::default()
            });
        }
    }
    items
}

fn transition(r: &serde_json::Value, actor: &str) -> Option<(String, String, &'static str)> {
    if r["assignee"] != actor { return None; }
    let action = match r["state"].as_str()? {
        "Submitted" => "Respond",
        "Responded" => "Close record",
        _ => return None,
    };
    Some((r["ref"].as_str()?.into(), r["version"].as_u64()?.to_string(), action))
}

pub(crate) fn day_slots(d: &Day, templates: &BTreeMap<String, Template>, channels: Vec<String>, weights: &BTreeMap<String, f64>, settle: &BTreeMap<String, String>, lookalikes: &[String]) -> Result<Vec<PlanItem>> {
    let mut rng = seeded(&format!("{}:{}", d.persona.user, d.day()));
    let mails: Vec<(String, String)> = d.inbox.iter().cloned().collect();
    let saved: BTreeSet<String> = d.owned.keys().filter_map(|p| p.rsplit_once('\\').filter(|(dir, _)| dir.ends_with("documents")).map(|(_, n)| casefold(n))).collect();
    let mut saves = Vec::new();
    for k in &mails {
        let names = d.attached.get(k).map(Vec::as_slice).unwrap_or(&[]);
        for n in names {
            let once = names.iter().filter(|x| casefold(x) == casefold(n)).count() == 1;
            if once && ATTACHABLE.iter().any(|x| n.to_lowercase().ends_with(x)) && !saved.contains(&casefold(n)) {
                saves.push((k.clone(), n.clone()));
            }
        }
    }
    let fresh = shuffled(&d.unread.intersection(&d.inbox).cloned().collect::<Vec<_>>(), &mut rng);
    let threads: BTreeSet<&(String, String)> = d.mail_threads.values().collect();
    let cleanable = shuffled(
        &d.inbox.difference(&d.unread).filter(|m| !threads.contains(m)).cloned().collect::<Vec<_>>(),
        &mut rng,
    );
    let replies = shuffled(&d.replyable.intersection(&d.inbox).cloned().collect::<Vec<_>>(), &mut rng);
    let taken_existing = taken_names(d.existing.iter().map(String::as_str), true);
    let downloads = shuffled(
        &super::downloads(&d.policy)
            .into_iter()
            .filter(|(f, _)| taken_names([f.as_str()], true).is_disjoint(&taken_existing))
            .collect::<Vec<_>>(),
        &mut rng,
    );
    let people = d.narrative.people_names();
    let mut s = Slots {
        d,
        templates,
        rng,
        // the manager is a range account too: mail and chat may go to them (react/manager.rs answers)
        colleagues: d.narrative.colleagues(&d.persona.user).into_iter().chain(d.narrative.boss(&d.persona.user)).collect(),
        people,
        channels,
        shares: d.narrative.team_shares(&d.persona.user),
        mails,
        cleanable,
        replies,
        saves,
        fresh,
        downloads,
        used_files: BTreeSet::new(),
        recycled_files: BTreeSet::new(),
    };
    let social = social()?;
    let mut first = desk_slots(d, templates);
    if !s.fresh.is_empty()
        && let Some(read) = s.of("mail.read").first()
    {
        first.push(s.slot(read, "the morning look at new mail"));
    }
    let open: Vec<String> = templates.iter().filter(|(k, t)| SETTLES.contains(&t.cap()) && s.eligible(k, t)).map(|(k, _)| k.clone()).collect();
    for (f, about) in &d.followups {
        let mut it = if let Some((u, subject)) = d.mail_threads.get(f) {
            let Some(reply) = s.of("mail.reply").first().cloned() else { continue };
            let key = (u.clone(), subject.clone());
            if !s.replies.contains(&key) {
                continue;
            }
            s.replies.retain(|m| m != &key);
            let mut it = s.to(PlanItem { at: "00:00".into(), template: reply, context: about.clone(), ..Default::default() }, Some(u));
            it.params.insert("subject".into(), subject.clone());
            it
        } else if !open.is_empty() {
            let k = settle.get(f).filter(|k| open.contains(k)).cloned().unwrap_or_else(|| open.choose(&mut s.rng).unwrap().clone());
            s.slot(&k, about)
        } else {
            continue;
        };
        it.followup = f.clone();
        first.push(it);
    }
    for (u, subject) in d.invites.iter().take(2) {
        if let Some(answer) = s.of("calendar.respond").first().cloned() {
            let mut it = s.to(PlanItem { at: "00:00".into(), template: answer, context: format!("answers the invitation {subject:?}"), ..Default::default() }, Some(u));
            it.params.insert("subject".into(), subject.clone());
            first.push(it);
        }
    }
    if !s.colleagues.is_empty()
        && let Some(dm) = s.of("chat.dm").first().cloned()
        && s.rng.random::<f64>() < GOSSIP_DAYS * social
    {
        first.push(s.slot(&dm, &format!("gossip with a colleague the persona is friendly with: {GOSSIP}")));
    }

    let (h0, h1) = (minutes(&d.persona.hours.0) + 10, minutes(&d.persona.hours.1) - 30);
    let lunch = 11 * 60 + 45 + 5 * s.rng.random_range(0..10);
    let lunch_end = lunch + [30, 40, 45].choose(&mut s.rng).unwrap();
    let mut busy: Vec<(i64, i64)> = vec![(lunch - SLOT_GAP, lunch_end + SLOT_GAP)];
    busy.extend(d.taken.iter().map(|t| (minutes(t) - SLOT_GAP, minutes(t) + SLOT_GAP)));
    let free_of = |busy: &[(i64, i64)], m: i64| !busy.iter().any(|(x, y)| *x <= m && m <= *y);
    let free: Vec<i64> = (h0 - h0 % 5..h1).step_by(5).filter(|m| free_of(&busy, *m)).collect();
    let (mut late, mut pinned) = (Vec::new(), Vec::<i64>::new());
    if let Some(w) = d.window()
        && !lookalikes.is_empty()
    {
        let (a, b) = (minutes(&w.start), minutes(&w.end));
        let picks = shuffled(lookalikes, &mut s.rng);
        for (k, aim) in picks.iter().take(2).zip([a - 60, b + 20]) {
            let near = free.iter().filter(|m| pinned.iter().all(|t| (**m - t).abs() >= SLOT_GAP) && !(a - 15 <= **m && **m <= b + 15)).min_by_key(|m| (**m - aim).abs());
            if let Some(m) = near {
                pinned.push(*m);
                late.push(PlanItem { at: hhmm(*m), template: k.clone(), context: "part of the normal job, due today".into(), ..Default::default() });
            }
        }
        busy.push((a - 90, b + 90));
    }
    let grid: Vec<i64> = free.iter().copied().filter(|m| free_of(&busy, *m)).collect();

    let want = s.rng.random_range(WORK_ITEMS.0..=WORK_ITEMS.1);
    first.truncate(want.saturating_sub(late.len()));
    let mut pool: Vec<(String, f64)> = templates
        .iter()
        .filter(|(k, t)| s.eligible(k, t))
        .map(|(k, t)| (k.clone(), weights.get(k).copied().unwrap_or(1.0) * t.plan_weight * if t.cap().starts_with("chat.") { social } else { 1.0 }))
        .collect();
    let mut rest = Vec::new();
    while !pool.is_empty() && first.len() + rest.len() + late.len() < want {
        let Ok(w) = WeightedIndex::new(pool.iter().map(|(_, w)| *w)) else { break };
        let (k, _) = pool.remove(s.rng.sample(&w));
        if !s.eligible(&k, &templates[&k]) {
            continue;
        }
        let why = match templates[&k].cap() {
            "chat.dm" => DM_PURPOSES.choose(&mut s.rng).unwrap().to_string(),
            "chat.post" => "small talk".into(),
            _ => String::new(),
        };
        rest.push(s.slot(&k, &why));
    }

    // Spend an available work slot on a related outcome. Keep priority slots,
    // the work budget and app selection intact. Only link a fresh download.
    let mut pair = None;
    if let Some(i) = rest.iter().position(|it| it.template == "edge_download_file")
        && let Some(file) = rest[i].params.get("file_name").cloned()
        && first.len() + late.len() + 1 < want
    {
        let mut choices = vec![("explorer_file_download", file.as_str(), "File the downloaded reference")];
        if let Some(stem) = file.strip_suffix(".csv") {
            choices.push(("excel_import_csv", stem, "Prepare a workbook from the published rates or timetable"));
        }
        choices.retain(|(k, _, _)| templates.get(*k).is_some_and(|t| t.plan_weight > 0.0 && t.resembles.is_empty())
            && weights.get(*k).copied().unwrap_or(1.0) > 0.0
            && !rest.iter().chain(&first).chain(&late).any(|x| x.template == *k));
        if let Some(&(k, value, goal)) = choices.choose(&mut s.rng) {
            let mut download = rest.remove(i);
            download.objective = format!("{goal}: {file}");
            let next = PlanItem { template: k.into(), objective: download.objective.clone(),
                params: [("file_name".into(), value.into())].into(), ..Default::default() };
            pair = Some((download, next));
            rest.truncate(want.saturating_sub(first.len() + late.len() + 2));
        }
    }
    let mut times: Vec<i64> = Vec::new();
    for m in shuffled(&grid, &mut s.rng) {
        if times.len() == first.len() + rest.len() + 2 * usize::from(pair.is_some()) {
            break;
        }
        if times.iter().chain(&pinned).all(|t| (m - t).abs() >= SLOT_GAP) {
            times.push(m);
        }
    }
    times.sort();
    let index = first.len();
    let mut items: Vec<PlanItem> = first.into_iter().chain(shuffled(&rest, &mut s.rng)).collect();
    if let Some((download, next)) = pair {
        items.splice(index..index, [download, next]);
    }
    items.truncate(times.len());
    for (it, m) in items.iter_mut().zip(&times) {
        it.at = hhmm(*m);
    }
    items.extend(late);
    // Keep required handoffs. Only one optional conversation starter per available colleague.
    let mut busy = d.waiting_chat.clone().unwrap_or_default();
    for it in &items {
        if !it.followup.is_empty() && let Some(to) = it.value("to") {
            busy.insert(to.split('@').next().unwrap_or_default().to_lowercase());
        }
    }
    items.retain(|it| !it.followup.is_empty() || templates[&it.template].cap() != "chat.dm"
        || (d.waiting_chat.is_some() && it.value("to").is_some_and(|to| busy.insert(to.split('@').next().unwrap_or_default().to_lowercase()))));
    for it in items.iter_mut().skip(1) {
        if it.template == "edge_web_lookup" && s.rng.random::<f64>() < INTERRUPT {
            it.interrupt = true;
            break;
        }
    }
    items.push(PlanItem { at: hhmm(lunch), template: BREAK.into(), minutes: (lunch_end - lunch) as u32, context: "Lunch.".into(), ..Default::default() });
    items.sort_by(|a, b| a.at.cmp(&b.at));
    Ok(items)
}

/// Write one day's plan; returns the plan and why any planned item or follow-up was dropped.
pub fn plan_day(llm: &LlmClient, d: &Day, templates: &BTreeMap<String, Template>, decider: Option<&DecisionsClient>) -> Result<(DayPlan, Vec<String>)> {
    plan_day_with_progress(llm, d, templates, decider, &|_, _| {})
}

/// Write one day's plan while reporting coarse sub-steps (`stage`, `detail`) for live UI progress.
pub fn plan_day_with_progress(
    llm: &LlmClient,
    d: &Day,
    templates: &BTreeMap<String, Template>,
    decider: Option<&DecisionsClient>,
    on_stage: &dyn Fn(&str, &str),
) -> Result<(DayPlan, Vec<String>)> {
    let (p, n) = (d.persona, d.narrative);
    let mut templates = role_templates(templates, p);
    let desk = d.desk.as_deref().unwrap_or_default();
    templates.retain(|_, t| d.desk.is_some() || !t.cap().starts_with("desk."));
    let window = d.window();
    let lookalikes: Vec<String> = templates.iter().filter(|(_, t)| window.is_some_and(|w| t.resembles == w.signal)).map(|(k, _)| k.clone()).collect();
    let teams = n.teams(&p.user);
    let mut names: Vec<String> = d.existing.iter().map(|e| leaf(e)).filter(|l| !l.is_empty()).collect::<BTreeSet<_>>().into_iter().collect();
    names.sort_by_key(|n| casefold(n));
    names.truncate(SHOWN_EXISTING);
    let open: Vec<String> = templates.iter().filter(|(_, t)| t.resembles.is_empty() && SETTLES.contains(&t.cap())).map(|(k, _)| k.clone()).collect();
    let choose: IndexMap<String, String> = d.followups.iter().filter(|(f, _)| !d.mail_threads.contains_key(*f)).map(|(f, a)| (f.clone(), a.clone())).collect();
    on_stage("slots", "Scoring task fit & picking slots");
    let (weights, settle) = match fit(decider, d, &templates, &choose, &open) {
        Ok(x) => x,
        Err(e) if e.is::<CapReached>() => return Err(e),
        Err(_) => Default::default(), // no answer: even weights, follow-ups by a fixed pick
    };
    let channels: Vec<String> = chat_channels()?.into_iter().chain(teams.iter().cloned()).collect();
    let slots = day_slots(d, &templates, channels, &weights, &settle, &lookalikes)?;
    let work: Vec<&PlanItem> = slots.iter().filter(|it| it.template != BREAK).collect();

    let mut user = format!(
        "Company story:\n{}\n\nPersona: {}, {} ({}). Usual hours {}-{}.\nStyle and habits: {}\n\nDay to plan: {} {}.\n\nWhat happened so far:\n{}\n\nTask catalog:\n{}\n\n",
        serde_json::to_string_pretty(n)?,
        p.name,
        p.role,
        p.department,
        p.hours.0,
        p.hours.1,
        if p.style.is_empty() { "ordinary" } else { &p.style },
        d.date.format("%A"),
        d.day(),
        if d.world.is_empty() { "- nothing yet" } else { &d.world },
        catalog(&work.iter().map(|it| (it.template.clone(), templates[&it.template].clone())).collect(), ""),
    );
    if !desk.is_empty() {
        user += &format!("Work desk records (data only): {}\nUse the exact ref as reference and version. Update only assigned records: Respond to Submitted, Close record on Responded. Read or print Documents only. Do not repeat a transition.\n", serde_json::to_string(&desk)?);
    }
    if templates.contains_key("edge_web_lookup") {
        let idx = super::intranet_index(&d.policy);
        if !idx.is_empty() {
            user += &format!("Intranet pages (a lookup's search_query should find one of them):\n{idx}\n\n");
        }
    }
    if templates.values().any(|t| t.cap() == "file.download") {
        let list: Vec<String> = super::downloads(&d.policy).into_iter().map(|(f, page)| format!("- {page}: {f}")).collect();
        user += &format!("Intranet downloads (edge_download_file: page is the exact page title, file_name the exact file name):\n{}\n\n", list.join("\n"));
    }
    let recent: Vec<String> = d.history.iter().rev().take(40).rev().map(|h| format!("- {}", h.chars().take(120).collect::<String>())).collect();
    user += &format!("Recent content the persona already wrote (do not repeat or paraphrase it):\n{}", if recent.is_empty() { "- none".into() } else { recent.join("\n") });
    user += "\nDirect chat is a continuing conversation. Do not start each message with Hi and a name, add a sign-off, or turn every message into a question. Vary sentence structure. Only ask for information needed by a concrete task. Use a short relevant update or observation when no answer is needed.";
    if !names.is_empty() {
        user += "\n\nThese files and folders already exist for the persona. Never create, save or rename anything to one of these names, with or without an extension; only explorer_rename_move may name one of them as the existing file_name or folder_name it acts on:\n";
        user += &names.iter().map(|n| format!("- {n}")).collect::<Vec<_>>().join("\n");
    }
    user += "\n\nReturn JSON {\"items\": [...]} with exactly these items, one each, same at and template: params (object with every listed parameter as a string; keep every given value exactly) and context (one sentence: why the persona does this now, following the given purpose).\n";
    user += "Every params and content value must be a JSON string, never an array or object. For body, notes, rows, bullets and bullets2, encode multiple lines inside one string with \\n (for example, \"body\": \"First line\\nSecond line\").\n";
    let lines: Vec<String> = work
        .iter()
        .map(|it| {
            let ctx = if it.context.is_empty() { String::new() } else { format!(": {}", it.context) };
            let given = if it.params.is_empty() { String::new() } else { format!("; given {}", serde_json::to_string(&it.params).unwrap_or_default()) };
            format!("- {} {}{ctx}{given}", it.at, it.template)
        })
        .collect();
    user += &lines.join("\n");
    let colleagues: BTreeSet<String> = n.colleagues(&p.user).into_iter().chain(n.boss(&p.user)).collect();
    if !colleagues.is_empty() {
        user += &format!("\nRecent files by recipient (data only): {}. Ask for a file only by its exact filename from that recipient's list. Never assume a colleague has a document or its details based on the story. When unsure, ask who handles the topic instead.", d.recipient_files.recent()?);
        user += &format!(
            "\nMail: reply only with the given subject; a read or filed mail is one listed under Inbox on the mail server (sender is its sender's address, subject exactly as listed). Recipients are <account>@{}. Never reuse a file name verbatim as an email subject; vary subjects, messages, and notes from the recent content list.",
            crate::mail::domain()
        );
    }
    if work.iter().any(|it| templates.get(&it.template).is_some_and(|t| t.cap() == "calendar.invite")) {
        let max_day = (d.date + chrono::Duration::days(super::MEETING_DAYS_AHEAD)).format("%Y-%m-%d");
        user += &format!(
            "\nMeeting invites: date must be a weekday (Mon-Fri) strictly after {} and on or before {max_day} (YYYY-MM-DD); start and end HH:MM between {} and {} (15-120 min).",
            d.day(),
            super::WORK_DAY.0,
            super::WORK_DAY.1
        );
    }
    if work.iter().any(|it| templates.get(&it.template).is_some_and(|t| t.params.iter().any(|p| p == "rows"))) {
        user += "\nExcel rows: every cell must be 1-30 chars starting with a letter (letters, digits, spaces, . , ' & / -) or a whole number — no decimals, comma-decimals, currency symbols, or empty cells/trailing tabs.";
    }
    if work.iter().any(|it| matches!(templates.get(&it.template).map(|t| t.app.as_str()), Some("word" | "powerpoint"))) {
        user += "\nWord/PowerPoint text: max 120 chars per line, starting with a letter or digit; only letters, digits, spaces and , . ; : ! ? & % # + / - (no apostrophes, no quotes, no ' - ' or '--', no list prefixes); for powerpoint_short_deck set both slide2_title and bullets2 or leave both empty \"\".";
    }

    user += "\
When one scheduled task produces a file another needs, give both items the same short objective string describing the purpose. Use the exact earlier output as the later input, including its extension where required. For example, download an intranet CSV then import it in Excel. Never invent a slot, file, recipient or success.";
    let people = n.people_names();
    let merge = |draft: Draft| -> Result<Vec<PlanItem>> {
        let mut got: BTreeMap<(String, String), PlanItem> = BTreeMap::new();
        for mut x in draft.items {
            x.normalize()?;
            got.insert((x.at.clone(), x.template.clone()), x);
        }
        let mut out = Vec::new();
        for it in &work {
            if let Some(x) = got.remove(&(it.at.clone(), it.template.clone())) {
                let mut m = (*it).clone();
                if m.objective.is_empty() { m.objective = x.objective; }
                m.content = x.content.into_iter().filter(|(k, _)| !it.params.contains_key(k)).collect();
                m.params = x.params;
                m.params.extend(it.params.clone());
                if !x.context.is_empty() {
                    m.context = x.context;
                }
                out.push(m);
            }
        }
        fill_recipient_names(&mut out, &people);
        Ok(out)
    };
    let ctx = Context {
        templates: templates.clone(),
        history: d.history.clone(),
        policy: d.policy.clone(),
        colleagues,
        scenario: window,
        followups: d.followups.keys().cloned().collect(),
        existing: d.existing.clone(),
        mail_threads: d.mail_threads.clone(),
        people: people.clone(),
        user: p.user.clone(),
        day: d.day(),
        inbox: d.inbox.clone(),
        teams,
        recipient_files: d.recipient_files.clone(),
        owned: d.owned.clone(),
        shares: n.team_shares(&p.user),
        invites: d.invites.clone(),
    };

    on_stage("draft", "Writing day plan with LLM");
    let mut items = merge(llm.json(PLAN_SYSTEM, &user, 0.9, 3)?)?;
    let mut rejects = validate(&items, &ctx)?;
    let have: BTreeSet<(&str, &str)> = items.iter().map(|it| (it.at.as_str(), it.template.as_str())).collect();
    let missing_slots: Vec<&PlanItem> = work.iter().copied().filter(|it| !have.contains(&(it.at.as_str(), it.template.as_str()))).collect();
    if !rejects.is_empty() || !missing_slots.is_empty() {
        // Keep items that already passed validation; only ask the LLM to fix rejected/missing slots,
        // showing its rejected attempts so it can address the exact cause without regressing good items.
        let bad_idx: BTreeSet<usize> = rejects.iter().map(|(i, _)| *i).collect();
        let good: BTreeMap<(String, String), PlanItem> = items
            .iter()
            .enumerate()
            .filter(|(i, _)| !bad_idx.contains(i))
            .map(|(_, it)| ((it.at.clone(), it.template.clone()), it.clone()))
            .collect();
        let mut fix_lines: Vec<String> = rejects
            .iter()
            .map(|(i, why)| {
                let it = &items[*i];
                let prev = serde_json::json!({"at": it.at, "template": it.template, "params": it.params, "context": it.context});
                format!("- {} at {}: {why}\n  previous attempt: {prev}", it.template, it.at)
            })
            .collect();
        for it in &missing_slots {
            let given = if it.params.is_empty() { String::new() } else { format!("; given {}", serde_json::to_string(&it.params).unwrap_or_default()) };
            fix_lines.push(format!("- {} at {} is missing{given}", it.template, it.at));
        }
        let mut accepted_note = String::new();
        if !good.is_empty() {
            let used: Vec<String> = good.values().flat_map(|it| super::check::targets(it, &ctx.templates).into_iter().map(|(_, v)| v)).collect();
            if !used.is_empty() {
                accepted_note = format!("\nNames already accepted today (do not reuse): {}", used.join(", "));
            }
        }
        let fix_prompt = format!(
            "{user}\n\nOnly the following items were rejected or missing (all other items are already accepted). Return JSON {{\"items\": [...]}} containing ONLY the corrected items for these slots:{accepted_note}\n{}",
            fix_lines.join("\n")
        );
        on_stage("repair", &format!("Fixing {} rejected item(s) with LLM", rejects.len() + missing_slots.len()));
        let fixed_draft: Draft = llm.json(PLAN_SYSTEM, &fix_prompt, 0.7, 3)?;
        let mut fixed_map: BTreeMap<(String, String), PlanItem> = BTreeMap::new();
        for mut x in fixed_draft.items {
            x.normalize()?;
            fixed_map.insert((x.at.clone(), x.template.clone()), x);
        }
        let mut combined = Vec::new();
        for it in &work {
            let key = (it.at.clone(), it.template.clone());
            if let Some(ok_item) = good.get(&key) {
                combined.push(ok_item.clone());
            } else if let Some(x) = fixed_map.remove(&key) {
                let mut m = (*it).clone();
                if m.objective.is_empty() { m.objective = x.objective; }
                m.content = x.content.into_iter().filter(|(k, _)| !it.params.contains_key(k)).collect();
                m.params = x.params;
                m.params.extend(it.params.clone());
                if !x.context.is_empty() {
                    m.context = x.context;
                }
                combined.push(m);
            }
        }
        fill_recipient_names(&mut combined, &people);
        items = combined;
        rejects = validate(&items, &ctx)?;
    }
    let bad: BTreeSet<usize> = rejects.iter().map(|(i, _)| *i).collect();
    let mut kept: Vec<PlanItem> = items.iter().enumerate().filter(|(i, _)| !bad.contains(i)).map(|(_, it)| it.clone()).collect();
    let scheduled: BTreeSet<&str> = kept.iter().map(|it| it.followup.as_str()).collect();
    let mut missing: Vec<&String> = d.followups.keys().filter(|f| !scheduled.contains(f.as_str())).collect();
    missing.sort();
    let mut notes: Vec<String> = rejects.iter().map(|(i, why)| format!("{} at {}: {why}", items[*i].template, items[*i].at)).collect();
    notes.extend(missing.iter().map(|f| format!("follow-up {f}: not scheduled, stays open")));
    kept.extend(slots.iter().filter(|it| it.template == BREAK).cloned());
    kept.sort_by(|a, b| a.at.cmp(&b.at));
    Ok((DayPlan { persona: p.user.clone(), date: d.day(), items: kept }, notes))
}
