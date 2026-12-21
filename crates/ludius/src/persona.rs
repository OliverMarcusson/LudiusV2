//! Per-persona journal of manager requests the persona actually saw, the commitments they became, and
//! their verified outcome. Append-only JSON lines under `<runs>/world/personas/<user>/journal.jsonl`;
//! `load` replays it into a `State` deterministically. Every event has a stable id, so recording the same
//! event again (a retried activity, a re-observed inbox) is a no-op. Outcomes are only what an external
//! check proved: `Fulfilled` carries evidence, and nothing here infers success from the UI.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use chrono::NaiveDateTime;
use fs2::FileExt as _;
use serde::{Deserialize, Serialize};

/// How urgent Decisions judged an observed request (interpretation is Decisions', not the LLM writer's).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
    Urgent,
}

/// One journal event. Times are the range's logical clock, `YYYY-MM-DDTHH:MM[:SS]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    /// The persona saw a manager request (its message id is `request`); opens a commitment.
    Observed {
        request: String,
        manager: String,
        subject: String,
        /// Template or capability expected to fulfil it.
        task: String,
        at: String,
        #[serde(default)]
        due: Option<String>,
        #[serde(default)]
        priority: Priority,
    },
    /// Work on the commitment started in one attempt (e.g. a plan slot id).
    Started { request: String, attempt: String, at: String },
    /// Work was set aside; without `until` it waits for an explicit `Resumed` or a later attempt.
    Suspended {
        request: String,
        at: String,
        reason: String,
        #[serde(default)]
        until: Option<String>,
    },
    /// Suspended work became active again; the commitment is in progress.
    Resumed { request: String, at: String },
    /// An outcome check outside the UI proved the request done; `evidence` says which check and what it saw.
    Fulfilled { request: String, at: String, evidence: String },
    /// The persona gave up (explicit, human abandonment).
    Abandoned { request: String, at: String, reason: String },
}

impl Event {
    /// Stable id: the same real-world event always maps to the same id, across retries and processes.
    pub fn id(&self) -> String {
        match self {
            Event::Observed { request, .. } => format!("observed:{request}"),
            Event::Started { request, attempt, .. } => format!("started:{request}:{attempt}"),
            Event::Suspended { request, at, .. } => format!("suspended:{request}:{at}"),
            Event::Resumed { request, at } => format!("resumed:{request}:{at}"),
            Event::Fulfilled { request, .. } => format!("fulfilled:{request}"),
            Event::Abandoned { request, .. } => format!("abandoned:{request}"),
        }
    }

    pub fn request(&self) -> &str {
        match self {
            Event::Observed { request, .. }
            | Event::Started { request, .. }
            | Event::Suspended { request, .. }
            | Event::Resumed { request, .. }
            | Event::Fulfilled { request, .. }
            | Event::Abandoned { request, .. } => request,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Event::Observed { at, .. }
            | Event::Started { at, .. }
            | Event::Suspended { at, .. }
            | Event::Resumed { at, .. }
            | Event::Fulfilled { at, .. }
            | Event::Abandoned { at, .. } => at,
        }
    }

    fn validate(&self) -> Result<()> {
        let text = |name: &str, v: &str| -> Result<()> {
            ensure!(!v.trim().is_empty(), "{name} is empty");
            ensure!(!v.contains(['\n', '\r']), "{name} contains a line break");
            Ok(())
        };
        text("request", self.request())?;
        time(self.at())?;
        match self {
            Event::Observed { manager, subject, task, due, .. } => {
                text("manager", manager)?;
                text("subject", subject)?;
                text("task", task)?;
                if let Some(d) = due {
                    time(d)?;
                }
            }
            Event::Started { attempt, .. } => text("attempt", attempt)?,
            Event::Suspended { reason, until, .. } => {
                text("reason", reason)?;
                if let Some(u) = until {
                    time(u)?;
                }
            }
            Event::Resumed { .. } => {}
            Event::Fulfilled { evidence, .. } => text("evidence", evidence)?,
            Event::Abandoned { reason, .. } => text("reason", reason)?,
        }
        Ok(())
    }
}

/// Parse a logical time; seconds optional.
pub fn time(s: &str) -> Result<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M"))
        .with_context(|| format!("logical time {s:?} is not YYYY-MM-DDTHH:MM[:SS]"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    InProgress,
    Suspended,
    Fulfilled,
    Abandoned,
}

impl Status {
    pub fn closed(self) -> bool {
        matches!(self, Status::Fulfilled | Status::Abandoned)
    }
}

/// A manager request the persona took on, as replayed from the journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commitment {
    pub request: String,
    pub manager: String,
    pub subject: String,
    pub task: String,
    pub priority: Priority,
    pub observed_at: String,
    pub due: Option<String>,
    pub status: Status,
    /// Distinct attempts started.
    pub attempts: u32,
    /// Set while suspended with a resume time.
    pub until: Option<String>,
    /// Last suspend or abandon reason.
    pub reason: Option<String>,
    /// The outcome check's evidence, only when fulfilled.
    pub evidence: Option<String>,
    pub closed_at: Option<String>,
}

impl Commitment {
    /// Can work on it now: open or in progress, or suspended with a resume time that has passed.
    pub fn actionable(&self, now: NaiveDateTime) -> bool {
        match self.status {
            Status::Open | Status::InProgress => true,
            Status::Suspended => self.until.as_deref().and_then(|u| time(u).ok()).is_some_and(|u| u <= now),
            Status::Fulfilled | Status::Abandoned => false,
        }
    }

    pub fn overdue(&self, now: NaiveDateTime) -> bool {
        !self.status.closed() && self.due.as_deref().and_then(|d| time(d).ok()).is_some_and(|d| d <= now)
    }
}

/// A persona's replayed journal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    /// By request id.
    pub commitments: BTreeMap<String, Commitment>,
    /// Ids of every applied event (what makes `record` idempotent).
    pub seen: BTreeSet<String>,
}

/// What applying an event to a state does.
#[derive(Debug, PartialEq, Eq)]
enum Effect {
    /// Changes state: append it.
    Apply,
    /// Already recorded, or stale for the current state (e.g. a retried suspend of finished work): drop it.
    Skip,
}

impl State {
    pub fn get(&self, request: &str) -> Option<&Commitment> {
        self.commitments.get(request)
    }

    /// Commitments not yet fulfilled or abandoned, by request id.
    pub fn open(&self) -> impl Iterator<Item = &Commitment> {
        self.commitments.values().filter(|c| !c.status.closed())
    }

    /// Suspended work, by request id.
    pub fn suspended(&self) -> impl Iterator<Item = &Commitment> {
        self.commitments.values().filter(|c| c.status == Status::Suspended)
    }

    /// Actionable commitments, most deserving of attention first: overdue, then priority, then earliest due
    /// (no due date last), then oldest observed, then request id. Deterministic for a given state and `now`.
    pub fn attention(&self, now: &str) -> Result<Vec<&Commitment>> {
        let now = time(now)?;
        Ok(self.ranked(now, self.commitments.values().filter(|c| c.actionable(now))))
    }

    /// Commitments eligible when planning a new day at `now`: actionable work plus suspended work that
    /// may be attempted again (no resume time, or one that has passed). Fulfilled and abandoned stay out.
    pub fn plannable(&self, now: &str) -> Result<Vec<&Commitment>> {
        let now = time(now)?;
        Ok(self.ranked(now, self.commitments.values().filter(|c| match c.status {
            Status::Open | Status::InProgress => true,
            Status::Suspended => c.until.as_deref().is_none_or(|u| time(u).is_ok_and(|u| u <= now)),
            Status::Fulfilled | Status::Abandoned => false,
        })))
    }

    fn ranked<'a>(&'a self, now: NaiveDateTime, items: impl Iterator<Item = &'a Commitment>) -> Vec<&'a Commitment> {
        let mut out: Vec<&Commitment> = items.collect();
        out.sort_by_cached_key(|c| {
            let due = c.due.as_deref().and_then(|d| time(d).ok());
            (!c.overdue(now), std::cmp::Reverse(c.priority), due.is_none(), due, time(&c.observed_at).ok(), c.request.clone())
        });
        out
    }

    fn effect(&self, e: &Event) -> Result<Effect> {
        if self.seen.contains(&e.id()) {
            return Ok(Effect::Skip);
        }
        let Some(c) = self.commitments.get(e.request()) else {
            return match e {
                Event::Observed { .. } => Ok(Effect::Apply),
                _ => bail!("{}: request {:?} was never observed by this persona", e.id(), e.request()),
            };
        };
        Ok(match (e, c.status) {
            (Event::Observed { .. }, _) => unreachable!("observed id is per request"),
            // A verified outcome is the truth, even after the persona gave up.
            (Event::Fulfilled { .. }, Status::Fulfilled) => Effect::Skip,
            (Event::Fulfilled { .. }, _) => Effect::Apply,
            (_, s) if s.closed() => Effect::Skip,
            (Event::Abandoned { .. }, _) => Effect::Apply,
            (Event::Started { .. }, _) => Effect::Apply,
            (Event::Suspended { .. }, Status::Suspended) => Effect::Skip,
            (Event::Suspended { .. }, _) => Effect::Apply,
            (Event::Resumed { .. }, Status::Suspended) => Effect::Apply,
            (Event::Resumed { .. }, _) => Effect::Skip,
        })
    }

    /// Apply one event (validated, idempotent). Returns whether it changed the state.
    pub fn apply(&mut self, e: &Event) -> Result<bool> {
        e.validate().with_context(|| e.id())?;
        if self.effect(e)? == Effect::Skip {
            return Ok(false);
        }
        self.seen.insert(e.id());
        let at = e.at().to_string();
        if let Event::Observed { request, manager, subject, task, due, priority, .. } = e {
            self.commitments.insert(
                request.clone(),
                Commitment {
                    request: request.clone(),
                    manager: manager.clone(),
                    subject: subject.clone(),
                    task: task.clone(),
                    priority: *priority,
                    observed_at: at,
                    due: due.clone(),
                    status: Status::Open,
                    attempts: 0,
                    until: None,
                    reason: None,
                    evidence: None,
                    closed_at: None,
                },
            );
            return Ok(true);
        }
        let c = self.commitments.get_mut(e.request()).expect("effect checked the request exists");
        match e {
            Event::Observed { .. } => unreachable!(),
            Event::Started { .. } => {
                c.reason = None;
                c.attempts += 1;
                c.status = Status::InProgress;
                c.until = None;
            }
            Event::Suspended { reason, until, .. } => {
                c.status = Status::Suspended;
                c.until = until.clone();
                c.reason = Some(reason.clone());
            }
            Event::Resumed { .. } => {
                c.reason = None;
                c.status = Status::InProgress;
                c.until = None;
            }
            Event::Fulfilled { evidence, .. } => {
                c.reason = None;
                c.status = Status::Fulfilled;
                c.until = None;
                c.evidence = Some(evidence.clone());
                c.closed_at = Some(at);
            }
            Event::Abandoned { reason, .. } => {
                c.status = Status::Abandoned;
                c.until = None;
                c.reason = Some(reason.clone());
                c.closed_at = Some(at);
            }
        }
        Ok(true)
    }
}

/// Fold events in order into a state: the same events always give the same state.
pub fn replay<'a>(events: impl IntoIterator<Item = &'a Event>) -> Result<State> {
    let mut s = State::default();
    for e in events {
        s.apply(e)?;
    }
    Ok(s)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    id: String,
    event: Event,
}

/// A user name safe as one path component.
fn check_user(user: &str) -> Result<()> {
    ensure!(
        !user.is_empty() && !user.starts_with('.') && user.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
        "persona name {user:?} is not a plain account name"
    );
    Ok(())
}

pub fn dir(runs: &Path, user: &str) -> Result<PathBuf> {
    check_user(user)?;
    Ok(runs.join("world").join("personas").join(user))
}

pub fn journal_path(runs: &Path, user: &str) -> Result<PathBuf> {
    Ok(dir(runs, user)?.join("journal.jsonl"))
}

/// Held for the whole read-modify-append; a separate file so readers on Windows never hit a locked range.
fn lock(runs: &Path, user: &str, exclusive: bool) -> Result<File> {
    let d = dir(runs, user)?;
    std::fs::create_dir_all(&d).with_context(|| d.display().to_string())?;
    let f = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(d.join("journal.lock"))?;
    if exclusive { f.lock_exclusive()? } else { f.lock_shared()? }
    Ok(f)
}

/// Parsed events plus the byte length of the acknowledged (newline-terminated) part. A trailing line without
/// a newline was a write cut short and never acknowledged: it is ignored, and trimmed by the next `record`.
/// Any other unreadable line is an error: the journal is unknown, never silently empty.
fn read(path: &Path) -> Result<(Vec<Event>, u64)> {
    let mut buf = vec![];
    match File::open(path) {
        Ok(mut f) => {
            f.read_to_end(&mut buf)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((vec![], 0)),
        Err(e) => return Err(e).with_context(|| path.display().to_string()),
    }
    let good = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let text = std::str::from_utf8(&buf[..good]).with_context(|| format!("{}: not UTF-8", path.display()))?;
    let mut events = vec![];
    for (n, l) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let line: Line = serde_json::from_str(l).with_context(|| format!("{}:{}", path.display(), n + 1))?;
        ensure!(line.id == line.event.id(), "{}:{}: id {:?} does not match its event ({:?})", path.display(), n + 1, line.id, line.event.id());
        events.push(line.event);
    }
    Ok((events, good as u64))
}

/// Record one event for `user`. Idempotent: an event already recorded (same id), or one that is stale for
/// the current state (suspending finished work, resuming open work), is accepted and not written again.
/// Errors on an invalid event, one for a request this persona never observed, or an unreadable journal.
pub fn record(runs: &Path, user: &str, event: Event) -> Result<()> {
    let _lock = lock(runs, user, true)?;
    let path = journal_path(runs, user)?;
    let (events, good) = read(&path)?;
    let mut state = replay(&events).with_context(|| path.display().to_string())?;
    if !state.apply(&event)? {
        return Ok(());
    }
    let mut line = serde_json::to_string(&Line { id: event.id(), event })?;
    line.push('\n');
    let mut f = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&path)?;
    if f.metadata()?.len() != good {
        f.set_len(good)?;
    }
    f.seek(SeekFrom::Start(good))?;
    f.write_all(line.as_bytes())?;
    f.sync_data()?;
    Ok(())
}

/// Replay `user`'s journal. No journal yet is an empty state; an unreadable one is an error.
pub fn load(runs: &Path, user: &str) -> Result<State> {
    let path = journal_path(runs, user)?;
    if !path.try_exists()? {
        return Ok(State::default());
    }
    let _lock = lock(runs, user, false)?;
    let (events, _) = read(&path)?;
    replay(&events).with_context(|| path.display().to_string())
}

#[cfg(test)]
mod tests;
