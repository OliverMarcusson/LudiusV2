//! Continuous persona planning (opt-in with `LUDIUS_CONTINUOUS=1`; the default is the frozen baseline, where the
//! nightly plan plays exactly as written). Before each regular slot of a durable day the persona looks at what is
//! left of today and updates it from what it knows now: its persistent memory (the commitment journal, persona.rs),
//! relationships (the narrative's manager and teams plus verified sends of the last days), commitment priorities and
//! due times, and incoming mail and chat. Code decides every change (drop, move, insert) and its time; the
//! Decider is not needed; the LLM only writes the content of a self-initiated item whose template, recipient and
//! time code fixed, and that item passes the same plan validator as a nightly item.
//!
//! Bounds: at most MAX_REVISIONS revisions, INSERTS_PER_DAY inserted items (INITIATIVE_PER_DAY of them self-
//! initiated) and MOVES_PER_REVISION moves per revision, counted from the day's ground truth, so a retried activity
//! or a restarted worker never exceeds them. Breaks, interrupts and items already started are never touched (the
//! "never twice" guard of irreversible items keys on their time). Unknown inputs (an unreadable journal, inbox or chat)
//! change nothing they would have driven. Every revision is one `agenda_revision` ground-truth record.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Result, bail};
use chrono::{Duration, NaiveDate, NaiveTime};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::calls::CapReached;
use crate::chat::Post;
use crate::llm::Check;
use crate::mail::Message;
use crate::persona::{self, Priority, Status};
use crate::planner::{BREAK, Context, Narrative, PlanItem, World, day_records, fill_recipient_names, role_templates, started_slots, validate};
use crate::policy::Policy;
use crate::runner::{GroundTruth, now_ms};
use crate::tasks::{Persona, Template};

pub const ENV: &str = "LUDIUS_CONTINUOUS";
pub const EVENT: &str = "agenda_revision";
/// Revisions per day; the workflow stops asking after this many, the activity refuses more.
pub const MAX_REVISIONS: usize = 16;
pub const INSERTS_PER_DAY: usize = 3;
pub const INITIATIVE_PER_DAY: usize = 2;
pub const MOVES_PER_REVISION: usize = 2;
/// Minutes kept free around an inserted item, as the nightly slot planner does.
const GAP: i64 = 15;
/// A self-initiated question to a colleague needs this much idle time before the next planned item.
const IDLE: i64 = 45;
/// Days of verified sends that make a relationship stronger.
const RECENT_DAYS: i64 = 10;
const HISTORY_SHOWN: usize = 30;

const WRITE_SYSTEM: &str = "You write the content of one task for one employee of a fictional, ordinary company in a training range. \
The task, its time and its recipient are fixed; you write only the text, in the persona's own style, following the given purpose. \
Use plain ASCII only. Never mention the range, training, Ludius, security tools or anything outside the fiction. \
Never invent figures, file names or deadlines that the purpose does not give.";

/// `LUDIUS_CONTINUOUS`: 1/on (continuous) or unset/0/off (frozen baseline). Anything else is an error at plan load.
pub fn enabled() -> Result<bool> {
    mode(&std::env::var(ENV).unwrap_or_default())
}

fn mode(raw: &str) -> Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" | "false" | "frozen" => Ok(false),
        "1" | "on" | "true" | "continuous" => Ok(true),
        _ => bail!("{ENV} must be 1/on (continuous personas) or 0/off (frozen baseline), got {raw:?}"),
    }
}

/// One change to the remaining plan, as recorded in ground truth.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Change {
    Drop { at: String, template: String, why: String },
    Move { from: String, to: String, template: String, why: String },
    Insert { at: String, template: String, why: String, initiative: bool },
}

/// What today's earlier revisions used of the day's budget.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Used {
    pub revisions: usize,
    pub inserted: usize,
    pub initiated: usize,
}

/// Budget used so far and the recorded result of this exact revision, if a retried activity already made it.
pub fn used(log: &std::path::Path, key: &str) -> Result<(Used, Option<Vec<PlanItem>>)> {
    let mut u = Used::default();
    let mut again = None;
    if !log.exists() {
        return Ok((u, None));
    }
    for r in day_records(log)?.into_iter().filter(|r| r.get("event").and_then(Value::as_str) == Some(EVENT)) {
        u.revisions += 1;
        let changes: Vec<Change> = r.get("changes").cloned().map(serde_json::from_value).transpose()?.unwrap_or_default();
        for c in &changes {
            if let Change::Insert { initiative, .. } = c {
                u.inserted += 1;
                u.initiated += usize::from(*initiative);
            }
        }
        if r.get("key").and_then(Value::as_str) == Some(key) {
            again = Some(r.get("items").cloned().map(serde_json::from_value).transpose()?.unwrap_or_default());
        }
    }
    Ok((u, again))
}

/// A revision's identity: the slot it runs before and the exact remaining items it revises.
pub fn key(at: &str, remaining: &[PlanItem]) -> Result<String> {
    let digest = Sha256::digest(serde_json::to_vec(&(at, remaining))?);
    Ok(format!("{at}:{}", digest[..8].iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

/// Relationship strength per account: the manager strongest, then team-channel mates, then other colleagues, each
/// raised by verified sends to them in the last days (`sent`: recipient accounts, one per done send).
pub fn ties(n: &Narrative, user: &str, sent: &[String], policy: &Policy) -> BTreeMap<String, f64> {
    let domain = crate::mail::domain();
    let boss = n.boss(user);
    let team: BTreeSet<String> = n.channels.values().filter(|m| m.iter().any(|x| x == user)).flatten().cloned().collect();
    let mut out = BTreeMap::new();
    // only narrative accounts (n.colleagues): a manager without an account has no mailbox or chat to reach
    for u in n.colleagues(user) {
        if u == user || policy.reserved(&format!("{u}@{domain}")) {
            continue;
        }
        let base = if boss.contains(&u) { 3.0 } else if team.contains(&u) { 1.0 } else { 0.5 };
        let sends = sent.iter().filter(|s| **s == u).count().min(8) as f64;
        out.insert(u, base + 0.25 * sends);
    }
    out
}

/// Recent communication preferences and open questions reconstructed from the day logs.
#[derive(Default)]
pub struct Contacts {
    sent: Vec<String>,
    pub(crate) waiting_chat: BTreeSet<String>,
    channel: BTreeMap<String, String>,
    questions: BTreeMap<String, (String, String, i64)>,
    handled: BTreeSet<String>,
}

impl Contacts {
    /// Rebuild contact history from external outcomes, including reaction sends.
    pub(crate) fn recent(world: &World, user: &str, date: NaiveDate, policy: &Policy) -> Result<Contacts> {
        let mut contacts = Contacts::default();
        for back in (0..=RECENT_DAYS).rev() {
            let path = world.day_log(user, &(date - Duration::days(back)).to_string());
            if !path.try_exists()? { continue }
            for line in std::fs::read_to_string(path)?.lines() {
                contacts.observe(&serde_json::from_str(line)?, back, policy);
            }
        }
        Ok(contacts)
    }

    fn observe(&mut self, r: &Value, age: i64, policy: &Policy) {
        if r["event"] == "chat_read_check" && r["ok"] == true {
            if let Some(user) = r["sender"].as_str() { self.waiting_chat.remove(user); }
            return;
        }
        if r["event"] == EVENT {
            for change in r["changes"].as_array().into_iter().flatten() {
                if change["initiative"] == true && let Some(reason) = change["why"].as_str() {
                    self.handled.insert(reason.to_string());
                }
            }
            for id in r["answered"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                self.handled.insert(id.to_string());
            }
            return;
        }
        if !matches!(r["event"].as_str(), Some("item_end" | "reaction_end")) || r["status"] != "done" { return }
        let params = &r["params"];
        let Some(to) = params["to"].as_str() else { return };
        let user = account(to);
        let subject = params["subject"].as_str().unwrap_or_default();
        let body = params["body"].as_str().or_else(|| params["message"].as_str()).unwrap_or_default();
        if policy.mail_reserved(to, subject, body) { return }
        let channel = match r["template"].as_str() {
            Some("chat_direct_message") => "chat.dm",
            Some("outlook_send_mail") => "mail.send",
            _ => return,
        };
        if channel == "chat.dm" && body.contains('?') {
            self.waiting_chat.insert(user.clone());
        }
        self.sent.push(user.clone());
        self.channel.insert(user.clone(), channel.into());
        // A later contact supersedes an older question to the same person.
        self.questions.remove(&user);
        if channel == "mail.send" && !subject.is_empty() && body.contains('?')
            && !r["context"].as_str().is_some_and(|s| s.starts_with("On their own initiative: briefly check whether")) {
            let key = format!("follow-up to {user} about {subject}");
            self.questions.insert(user, (key, subject.into(), age));
        }
    }

    fn answered(&self, inbox: &[Message]) -> Vec<String> {
        self.questions.iter().filter(|(u, (_, subject, _))| inbox.iter().any(|m| {
            m.sender.eq_ignore_ascii_case(&format!("{u}@{}", crate::mail::domain())) && m.subject.eq_ignore_ascii_case(subject)
        })).map(|(_, (key, _, _))| key.clone()).collect()
    }
}

pub struct Situation<'a> {
    pub persona: &'a Persona,
    pub date: NaiveDate,
    /// HH:MM of the slot about to start.
    pub now: String,
    /// None: the journal is unreadable, so no commitment drives a change.
    pub journal: Option<&'a persona::State>,
    pub contacts: Option<&'a Contacts>,
    pub ties: &'a BTreeMap<String, f64>,
    pub boss: Option<String>,
    /// None: unknown (no reprioritising by mail).
    pub inbox: Option<&'a [Message]>,
    /// None: unknown (no reprioritising by chat).
    pub chat: Option<&'a [Post]>,
    /// Start of today, ms, for "new today".
    pub since_ms: i64,
    /// (at, template) of items already started today: never touched.
    pub started: &'a BTreeSet<(String, String)>,
    pub used: Used,
    /// Self-initiated questions to colleagues (LUDIUS_SOCIAL > 0).
    pub social: bool,
    /// What an inserted item is validated against (templates are the persona's role templates).
    pub ctx: &'a Context<'a>,
}

/// The LLM writer: (system, user prompt) -> the content parameters of one fixed item.
pub type Write<'r> = Box<dyn Fn(&str, &str) -> Result<IndexMap<String, String>> + 'r>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Written {
    pub params: IndexMap<String, String>,
}

impl Check for Written {}

fn minutes(at: &str) -> i64 {
    NaiveTime::parse_from_str(at, "%H:%M").map_or(0, |t| (t.signed_duration_since(NaiveTime::MIN)).num_minutes())
}

fn hhmm(m: i64) -> String {
    format!("{:02}:{:02}", m.div_euclid(60).clamp(0, 23), m.rem_euclid(60))
}

fn account(addr: &str) -> String {
    addr.trim().to_lowercase().split('@').next().unwrap_or_default().to_string()
}

/// A revision's working copy: items with a sort rank, so promoted work runs before the slot it lands on.
struct Draft<'a> {
    s: &'a Situation<'a>,
    items: Vec<(PlanItem, u8)>,
    changes: Vec<Change>,
    moves: usize,
}

impl Draft<'_> {
    fn pinned(&self, it: &PlanItem) -> bool {
        it.template == BREAK || it.interrupt || (!it.objective.is_empty() && it.request.is_empty()) || self.s.started.contains(&(it.at.clone(), it.template.clone()))
    }

    fn cap(&self, it: &PlanItem) -> String {
        self.s.ctx.templates.get(&it.template).map(|t| t.cap().to_string()).unwrap_or_default()
    }

    fn drop_where(&mut self, why: impl Fn(&Self, &PlanItem) -> Option<String>) {
        let mut keep = vec![];
        for (it, rank) in std::mem::take(&mut self.items) {
            match (!self.pinned(&it)).then(|| why(self, &it)).flatten() {
                Some(why) => self.changes.push(Change::Drop { at: it.at.clone(), template: it.template.clone(), why }),
                None => keep.push((it, rank)),
            }
        }
        self.items = keep;
    }

    /// Move item `i` to `to` (rank 0 runs before others at the same time).
    fn shift(&mut self, i: usize, to: String, rank: u8, why: String) {
        let (it, r) = &mut self.items[i];
        self.changes.push(Change::Move { from: it.at.clone(), to: to.clone(), template: it.template.clone(), why });
        let old = (it.at.clone(), it.template.clone());
        it.at = to.clone();
        *r = rank;
        for (next, _) in &mut self.items {
            if let Some(edge) = &mut next.requires && *edge == old {
                edge.0 = to.clone();
            }
        }
        self.moves += 1;
    }

    /// Pull the first unpinned item after now that `hit` matches to now, within the per-revision move budget.
    /// (at, template) identifies a slot (the never-twice guard, the day's end report), so when an item of the same
    /// template already sits at now it goes to the next minute that has none (right after the current slot).
    fn promote(&mut self, hit: impl Fn(&PlanItem) -> bool, why: &str) -> bool {
        if self.moves >= MOVES_PER_REVISION {
            return false;
        }
        let now = minutes(&self.s.now);
        let i = self.items.iter().enumerate().filter(|(_, (it, _))| !self.pinned(it) && minutes(&it.at) > now && hit(it)).min_by_key(|(_, (it, _))| minutes(&it.at)).map(|(i, _)| i);
        let Some(i) = i else { return false };
        let (t, from) = (self.items[i].0.template.clone(), minutes(&self.items[i].0.at));
        let taken = |m: i64| {
            self.items.iter().any(|(it, _)| {
                let at = minutes(&it.at);
                (at == m && it.template == t) || (it.template == BREAK && at <= m && m < at + it.minutes as i64)
            })
        };
        let Some(to) = (now..from).find(|m| !taken(*m)) else { return false };
        self.shift(i, hhmm(to), if to == now { 0 } else { 1 }, why.into());
        true
    }

    fn end(&self) -> i64 {
        (minutes(&self.s.persona.hours.1) - 30).min(23 * 60 + 55)
    }

    /// The first time at or after `from` (5-minute grid) at least GAP from every other regular item and outside
    /// every break, before the end of the persona's day.
    fn free_at(&self, from: i64, skip: Option<usize>) -> Option<i64> {
        let busy: Vec<(i64, i64)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(i, (it, _))| Some(*i) != skip && !it.interrupt)
            .map(|(_, (it, _))| {
                let m = minutes(&it.at);
                if it.template == BREAK { (m - GAP, m + it.minutes as i64 + GAP) } else { (m - GAP + 1, m + GAP - 1) }
            })
            .collect();
        let start = from + (5 - from.rem_euclid(5)) % 5;
        (start..=self.end()).step_by(5).find(|m| !busy.iter().any(|(a, b)| a <= m && m <= b))
    }

    fn next_work(&self) -> Option<i64> {
        let now = minutes(&self.s.now);
        self.items.iter().filter(|(it, _)| it.template != BREAK && !it.interrupt && minutes(&it.at) > now).map(|(it, _)| minutes(&it.at)).min()
    }

    /// Validate `it` after every kept item; accepted items are inserted.
    fn insert(&mut self, mut it: PlanItem, why: &str, initiative: bool) -> Result<Option<String>> {
        fill_recipient_names(std::slice::from_mut(&mut it), &self.s.ctx.people);
        if let Err(e) = it.normalize() {
            return Ok(Some(e.to_string()));
        }
        let mut all: Vec<PlanItem> = self.items.iter().map(|(x, _)| x.clone()).filter(|x| x.template != BREAK).collect();
        all.push(it.clone());
        if let Some((_, why)) = validate(&all, self.s.ctx)?.into_iter().find(|(i, _)| *i == all.len() - 1) {
            return Ok(Some(why));
        }
        self.changes.push(Change::Insert { at: it.at.clone(), template: it.template.clone(), why: why.into(), initiative });
        self.items.push((it, 1));
        Ok(None)
    }

    fn template_for(&self, cap: &str) -> Option<String> {
        self.s.ctx.templates.iter().find(|(_, t)| {
            // Initiative can supply prose and an address, never an attachment or another resource.
            t.cap() == cap && t.resembles.is_empty() && t.params.iter().all(|p| matches!(p.as_str(), "to" | "to_name" | "message" | "subject" | "body"))
        }).map(|(k, _)| k.clone())
    }
}

/// One revision of the remaining items (`remaining`: today's not yet played items, the slot at `now` first).
/// Returns the revised remaining items (time order; promoted work first at equal times), the changes and notes on
/// what was considered and left out.
pub fn revise(s: &Situation, remaining: &[PlanItem], write: Option<&Write>) -> Result<(Vec<PlanItem>, Vec<Change>, Vec<String>)> {
    let mut d = Draft { s, items: remaining.iter().cloned().map(|it| (it, 1)).collect(), changes: vec![], moves: 0 };
    let mut notes = vec![];
    let now_t = format!("{}T{}", s.date.format("%Y-%m-%d"), s.now);
    let now = minutes(&s.now);

    // A reply, manager request or promised handoff still runs. Defer unrelated questions.
    if let Some(c) = s.contacts {
        d.drop_where(|d, it| {
            let user = account(it.value("to")?);
            (d.cap(it) == "chat.dm" && it.request.is_empty() && it.followup.is_empty()
                && it.value("message")?.contains('?') && c.waiting_chat.contains(&user))
                .then(|| format!("waiting for {user} to respond before asking another question"))
        });
    }

    // 1. Memory: work for a commitment that is closed is dropped; suspended work waits until its resume time.
    if let Some(j) = s.journal {
        d.drop_where(|_, it| {
            let c = j.get(&it.request).filter(|_| !it.request.is_empty())?;
            match c.status {
                Status::Fulfilled => Some(format!("request {} already fulfilled", it.request)),
                Status::Abandoned => Some(format!("request {} abandoned", it.request)),
                _ => None,
            }
        });
        let today = s.date;
        d.drop_where(|_, it| {
            let c = j.get(&it.request).filter(|_| !it.request.is_empty())?;
            let until = persona::time(c.until.as_deref().filter(|_| c.status == Status::Suspended)?).ok()?;
            (until.date() > today).then(|| format!("request {} suspended until {}; stays open", it.request, c.until.as_deref().unwrap_or_default()))
        });
        let waits: Vec<(usize, i64)> = d
            .items
            .iter()
            .enumerate()
            .filter(|(_, (it, _))| !d.pinned(it) && !it.request.is_empty())
            .filter_map(|(i, (it, _))| {
                let c = j.get(&it.request).filter(|c| c.status == Status::Suspended)?;
                let until = persona::time(c.until.as_deref()?).ok()?;
                let m = minutes(&until.format("%H:%M").to_string());
                (until.date() == s.date && m > minutes(&it.at)).then_some((i, m))
            })
            .collect();
        // last first, so a dropped item never shifts the index of one still to handle
        for (i, m) in waits.into_iter().rev() {
            let (at, template) = (d.items[i].0.at.clone(), d.items[i].0.template.clone());
            match d.free_at(m, Some(i)) {
                Some(to) => d.shift(i, hhmm(to), 1, format!("request {} suspended until {}", d.items[i].0.request, hhmm(m))),
                None => {
                    d.changes.push(Change::Drop { at, template, why: "suspended past the end of the day; stays open".into() });
                    d.items.remove(i);
                }
            }
        }
        // 2. Priorities: overdue or high-priority open commitments jump the queue.
        match j.attention(&now_t) {
            Ok(list) => {
                for c in list.into_iter().filter(|c| c.overdue(persona::time(&now_t).unwrap_or_default()) || c.priority >= Priority::High) {
                    let why = if c.priority >= Priority::High { format!("{:?} priority request", c.priority).to_lowercase() } else { "overdue request".into() };
                    let req = c.request.clone();
                    d.promote(|it| it.request == req, &why);
                }
            }
            Err(e) => notes.push(format!("attention: {e}")),
        }
    }

    // 3. Incoming events: a planned read of a mail no longer unread is stale; work for whoever just wrote moves up.
    let domain = crate::mail::domain();
    let mut writers: Vec<(f64, i64, String)> = vec![];
    if let Some(inbox) = s.inbox {
        let unread: BTreeSet<(String, String)> = inbox.iter().filter(|m| !m.read).map(|m| (account(&m.sender), m.subject.clone())).collect();
        let listed: BTreeSet<(String, String)> = inbox.iter().map(|m| (account(&m.sender), m.subject.clone())).collect();
        d.drop_where(|d, it| {
            let key = (account(it.value("sender").map(String::as_str).unwrap_or("")), it.value("subject").cloned().unwrap_or_default());
            // only a mail the inbox still lists as read: a missing one may be past the newest page, so unknown
            (d.cap(it) == "mail.read" && listed.contains(&key) && !unread.contains(&key)).then(|| "the mail was read meanwhile".into())
        });
        for m in inbox.iter().filter(|m| !m.read && m.cls == "IPM.Note" && m.delivery_ms >= s.since_ms && m.sender.to_lowercase().ends_with(&format!("@{domain}"))) {
            let u = account(&m.sender);
            if let Some(w) = s.ties.get(&u).filter(|_| !s.ctx.policy.mail_reserved(&m.sender, &m.subject, &m.body)) {
                writers.push((*w, m.delivery_ms, u));
            }
        }
    }
    if let Some(posts) = s.chat {
        for p in posts.iter().filter(|p| p.channel.is_empty() && p.at >= s.since_ms) {
            if let Some(w) = s.ties.get(&p.sender) {
                writers.push((*w, p.at, p.sender.clone()));
            }
        }
    }
    writers.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    let mut moved_for = BTreeSet::new();
    for (_, _, u) in writers {
        if !moved_for.insert(u.clone()) {
            continue;
        }
        let to_them = |it: &PlanItem| it.value("to").or(it.value("sender")).is_some_and(|a| account(a) == u);
        d.promote(to_them, &format!("{u} just wrote"));
    }

    // 4. Self-initiated work: a word to the manager about overdue or urgent work with nothing planned today, else a
    // question to a close colleague when the persona is idle. Code fixes template, recipient and time.
    let room = s.used.inserted < INSERTS_PER_DAY && s.used.initiated < INITIATIVE_PER_DAY;
    if let (Some(write), true) = (write, room) {
        let planned: BTreeSet<&str> = d.items.iter().map(|(it, _)| it.request.as_str()).filter(|r| !r.is_empty()).collect();
        let mut intents: Vec<(String, String, String)> = vec![];
        if let (Some(j), Some(boss)) = (s.journal, &s.boss) {
            let nowt = persona::time(&now_t)?;
            if let Some(c) = j.attention(&now_t)?.into_iter().find(|c| !planned.contains(c.request.as_str())
                && !s.contacts.is_some_and(|h| h.handled.contains(&format!("self-initiated about request {}", c.request))) && (c.overdue(nowt) || c.priority >= Priority::High)) {
                let purpose = format!(
                    "tell your manager briefly where the work they asked for ({:?}) stands and when they can expect it; do not claim it is done{}",
                    c.subject,
                    c.reason.as_deref().map(|r| format!(" (last note: {r})")).unwrap_or_default()
                );
                intents.push((boss.clone(), purpose, c.request.clone()));
            }
        }
        let idle = d.next_work().is_none_or(|n| n - now >= IDLE);
        if idle && s.inbox.is_some() && let Some(c) = s.contacts {
            for (u, (key, subject, age)) in &c.questions {
                if *age < 2 { continue }
                if !s.ties.contains_key(u) || c.handled.contains(key) || d.items.iter().any(|(it, _)| it.value("to").is_some_and(|v| account(v) == *u)) { continue }
                intents.push((u.clone(), format!("briefly check whether they have an update about {subject:?}. Do not assume they failed to reply, repeat the question or invent details"), key.clone()));
                break;
            }
        }
        if s.social && idle && s.used.initiated == 0 {
            let best = s.ties.iter().filter(|(u, _)| Some(*u) != s.boss.as_ref() && !s.contacts.is_some_and(|c| c.questions.contains_key(*u) || c.waiting_chat.contains(*u))).max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(a.0)));
            if let Some((u, _)) = best {
                intents.push((u.clone(), "Ask only about a specific need in the current work. Continue in plain conversational language without a greeting or sign-off. Do not invent a deadline, client, project, document or transaction".into(), String::new()));
            }
        }
        for (to, purpose, request) in intents.into_iter().take(1) {
            let why = if request.is_empty() { format!("self-initiated: {purpose}") }
                else if request.starts_with("follow-up to ") { request.clone() }
                else { format!("self-initiated about request {request}") };
            if !request.is_empty() && s.contacts.is_some_and(|c| c.handled.contains(&why)) { break }
            let prefer_mail = s.contacts.and_then(|c| c.channel.get(&to)).is_some_and(|v| v == "mail.send");
            let chat = d.template_for("chat.dm").filter(|_| !prefer_mail || d.template_for("mail.send").is_none());
            let Some(template) = chat.or_else(|| d.template_for("mail.send")) else {
                notes.push("initiative: no chat or mail template for this persona".into());
                break;
            };
            let Some(at) = d.free_at(now + 5, None) else {
                notes.push("initiative: no free time left today".into());
                break;
            };
            let t = &s.ctx.templates[&template];
            let name = s.ctx.people.get(&to).cloned().unwrap_or_else(|| to.clone());
            let fixed: IndexMap<String, String> = [("to".to_string(), format!("{to}@{domain}")), ("to_name".to_string(), name.clone())].into_iter().collect();
            let wanted: Vec<&str> = t.params.iter().map(String::as_str).filter(|p| !fixed.contains_key(*p)).collect();
            let p = s.persona;
            let recent: Vec<String> = s.ctx.history.iter().rev().take(HISTORY_SHOWN).map(|h| format!("- {}", h.chars().take(120).collect::<String>())).collect();
            let user = format!(
                "Persona: {}, {} ({}). Style: {}\nToday: {} {}, {hhmm}.\nTask: {}: {}\nRecipient: {name} ({to}@{domain}). Ask for information without assuming they have files or figures.\nPurpose: {purpose}.\n\
                 Recent content the persona already wrote (do not repeat or paraphrase it):\n{}\n\n\
                 Return JSON {{\"params\": {{{}}}}} with every listed parameter as a string.",
                p.name,
                p.role,
                p.department,
                if p.style.is_empty() { "ordinary" } else { &p.style },
                s.date.format("%A"),
                s.date.format("%Y-%m-%d"),
                t.task,
                t.about,
                if recent.is_empty() { "- none".into() } else { recent.join("\n") },
                wanted.iter().map(|k| format!("\"{k}\": \"...\"")).collect::<Vec<_>>().join(", "),
                hhmm = hhmm(at),
            );
            let mut params = match write(WRITE_SYSTEM, &user) {
                Ok(v) => v,
                Err(e) if e.is::<CapReached>() => return Err(e),
                Err(e) => {
                    notes.push(format!("initiative: writer failed: {}", e.to_string().chars().take(200).collect::<String>()));
                    break;
                }
            };
            params.retain(|k, _| wanted.contains(&k.as_str()));
            params.extend(fixed);
            let it = PlanItem { at: hhmm(at), template: template.clone(), params, context: format!("On their own initiative: {purpose}."), ..Default::default() };
            if let Some(rejected) = d.insert(it, &why, true)? {
                notes.push(format!("initiative {template} at {}: rejected: {rejected}", hhmm(at)));
            }
        }
    } else if write.is_some() {
        notes.push("initiative: today's budget is used".into());
    }

    let mut out = d.items;
    out.sort_by_key(|(it, rank)| (minutes(&it.at), *rank));
    Ok((out.into_iter().map(|(it, _)| it).collect(), d.changes, notes))
}

/// The durable day's replan step (DayRunner::replan calls it before a regular slot).
pub trait Replan {
    fn replan(&mut self, log: &GroundTruth, date: NaiveDate, at: &str, remaining: Vec<PlanItem>) -> Result<Vec<PlanItem>>;
}

/// The live agenda: reads the persona's journal, narrative, mail and chat, and writes self-initiated content.
pub struct Agenda<'r> {
    pub persona: Persona,
    pub templates: BTreeMap<String, Template>,
    pub policy: Policy,
    pub runs: PathBuf,
    pub narrative: PathBuf,
    /// The persona's Inbox, newest first; None = unreadable.
    pub inbox: Box<dyn Fn(&str) -> Option<Vec<Message>> + 'r>,
    /// Unread chat posts to the persona; None = unknown.
    pub chat: Box<dyn Fn(&str) -> Option<Vec<Post>> + 'r>,
    /// Files that already exist for the persona; unreadable is an error.
    pub existing: Box<dyn Fn() -> Result<Vec<String>> + 'r>,
    pub write: Option<Write<'r>>,
}

impl<'r> Agenda<'r> {
    pub fn new(persona: Persona, templates: BTreeMap<String, Template>, policy: Policy, runs: PathBuf) -> Self {
        let narrative = runs.join("world").join("narrative.yaml");
        Self {
            persona,
            templates,
            policy,
            runs,
            narrative,
            inbox: Box::new(|u| if crate::mail::available() { crate::mail::newest(u, "inbox") } else { None }),
            chat: Box::new(|u| if crate::chat::available() { crate::chat::unread(u) } else { None }),
            existing: Box::new(|| Ok(vec![])),
            write: None,
        }
    }

    pub fn with_writer(mut self, llm: &'r crate::llm::LlmClient) -> Self {
        self.write = Some(Box::new(move |s, u| Ok(llm.json::<Written>(s, u, 0.8, 2)?.params)));
        self
    }


}

impl Replan for Agenda<'_> {
    fn replan(&mut self, log: &GroundTruth, date: NaiveDate, at: &str, remaining: Vec<PlanItem>) -> Result<Vec<PlanItem>> {
        let key = key(at, &remaining)?;
        let (used, again) = used(&log.path, &key)?;
        if let Some(items) = again {
            return Ok(items); // a retried activity gets the revision it already made, never a second one
        }
        let record = |items: &[PlanItem], changes: &[Change], notes: &[String], extra: Value| -> Result<()> {
            let mut rec = json!({"event": EVENT, "host_ms": now_ms(), "logical": format!("{}T{at}", date.format("%Y-%m-%d")), "at": at, "key": key,
                "items": items, "changes": changes, "notes": notes});
            rec.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
            log.write(rec)
        };
        if used.revisions >= MAX_REVISIONS {
            record(&remaining, &[], &["revision budget used; plan kept".into()], json!({}))?;
            return Ok(remaining);
        }
        let user = self.persona.user.clone();
        let n = match Narrative::load(&self.narrative) {
            Ok(n) => n,
            Err(e) => {
                record(&remaining, &[], &[format!("narrative unreadable: {e}; plan kept")], json!({}))?;
                return Ok(remaining);
            }
        };
        let journal = match persona::load(&self.runs, &user) {
            Ok(j) => Some(j),
            Err(e) => {
                log.write(json!({"event": "agenda_unknown", "host_ms": now_ms(), "what": "journal", "error": e.to_string()}))?;
                None
            }
        };
        let inbox = (self.inbox)(&user);
        let chat = (self.chat)(&user);
        let mut contacts = Contacts::recent(&World::new(&self.runs), &user, date, &self.policy).ok();
        let answered = match (&mut contacts, &inbox) {
            (Some(c), Some(messages)) => {
                let found = c.answered(messages);
                c.handled.extend(found.clone());
                found
            }
            _ => vec![],
        };
        let ties = ties(&n, &user, contacts.as_ref().map_or(&[], |c| c.sent.as_slice()), &self.policy);
        let started = started_slots(&log.path)?;
        let role = role_templates(&self.templates, &self.persona);
        let people = n.people_names();
        let domain = crate::mail::domain();
        let inbox_keys: BTreeSet<(String, String)> = inbox.iter().flatten().filter(|m| !self.policy.mail_reserved(&m.sender, &m.subject, &m.body)).map(|m| (account(&m.sender), m.subject.clone())).collect();
        let ctx = Context {
            templates: role,
            history: World::new(&self.runs).history(&user)?,
            policy: self.policy.clone(),
            colleagues: n.colleagues(&user).into_iter().filter(|u| !self.policy.reserved(&format!("{u}@{domain}"))).collect(),
            existing: (self.existing)()?,
            people,
            user: user.clone(),
            day: date.format("%Y-%m-%d").to_string(),
            inbox: inbox_keys,
            teams: n.teams(&user),
            shares: n.team_shares(&user),
            ..Default::default()
        };
        // Compressed days can be dated in the future. Mail and chat still use server time.
        let since_ms = day_records(&log.path)?.into_iter()
            .find(|r| r.get("event").and_then(Value::as_str) == Some("day_start") && r.get("clock").and_then(Value::as_str) == Some("compressed"))
            .and_then(|r| r.get("host_ms").and_then(Value::as_i64))
            .unwrap_or_else(|| date.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc().timestamp_millis());
        let s = Situation {
            persona: &self.persona,
            date,
            now: at.to_string(),
            journal: journal.as_ref(),
            contacts: contacts.as_ref(),
            ties: &ties,
            boss: n.boss(&user).into_iter().find(|b| ties.contains_key(b)),
            inbox: inbox.as_deref(),
            chat: chat.as_deref(),
            since_ms,
            started: &started,
            used,
            social: crate::planner::make::social().is_ok_and(|v| v > 0.0),
            ctx: &ctx,
        };
        let (items, changes, notes) = revise(&s, &remaining, self.write.as_ref().filter(|_| contacts.is_some()))?;
        let known = json!({"journal": journal.is_some(), "inbox": inbox.is_some(), "chat": chat.is_some(), "ties": ties.len()});
        let memory = json!({
            "open": journal.as_ref().map(|j| j.open().count()),
            "pending": contacts.as_ref().filter(|_| inbox.is_some()).map(|c|
                c.questions.values().filter(|(id, _, _)| !c.handled.contains(id)).count()),
            "channels": contacts.as_ref().map(|c| &c.channel),
            "waiting_chat": contacts.as_ref().map(|c| c.waiting_chat.len()),
        });
        record(&items, &changes, &notes, json!({"known": known, "answered": answered, "contacts_known": contacts.is_some(), "memory": memory}))?;
        Ok(items)
    }
}

/// Rebuild the workflow's slot queue from position `i` with a revision's remaining items.
pub fn requeue(queue: &mut Vec<(PlanItem, Vec<PlanItem>)>, i: usize, items: Vec<PlanItem>) {
    queue.truncate(i);
    queue.extend(crate::day::slots(&crate::planner::DayPlan { persona: String::new(), date: String::new(), items }));
}

#[cfg(test)]
mod tests;
