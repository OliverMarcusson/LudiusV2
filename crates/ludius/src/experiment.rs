//! Deterministic three-day monthly-reporting recovery experiment.
//!
//! Day 1 observes a manager request, writes the draft in Word and opens a Work desk document
//! for review. Day 2 interrupts and restarts the author's independent work while the reviewer
//! reads the submitted revision and responds. Day 3 resumes the same request: read the reviewed
//! revision, edit the exact draft, close the record and mail it to the manager. A retried send
//! must not deliver twice.
//!
//! The day runner, planner validation, request records, persona journal and day logs are the
//! production ones. External services (files, Work desk, mail) are persisted under
//! `service/state.json` and re-read for every task, so a restarted process sees only that state.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use chrono::NaiveDate;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::day::{Between, DayRunner, Desk, ItemResult};
use crate::planner::{DayPlan, Narrative, Person, PlanItem, World, dump, load_plan, templates};
use crate::policy::Policy;
use crate::requests::{self, Day as RequestDay, Request};
use crate::runner::{Clock, GroundTruth, Outcome};
use crate::tasks::{Task, Template, leaf, sha256_hex, write_paths};
use crate::template::casefold;

pub const DAY1: &str = "2026-12-02";
pub const DAY2: &str = "2026-12-03";
pub const DAY3: &str = "2026-12-04";
pub const MANAGER: &str = "mvellinga";
pub const AUTHOR: &str = "aberg";
pub const REVIEWER: &str = "sdekker";
pub const REQUEST_MSGID: &str = "<monthly-reporting-2026-12@mvellinga>";
pub const DESK_REF: &str = "DOC-410";
pub const DOC_NAME: &str = "monthly reporting draft";
pub const DOC_FILE: &str = "monthly reporting draft.docx";
pub const DOC_PATH: &str = r"Documents\monthly reporting draft.docx";
pub const REVIEW_DETAILS: &str = "Reviewed the monthly reporting draft and added the November close notes.";
pub const CLOSE_DETAILS: &str = "Closed after adding the reviewed November close notes.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StepResult {
    pub at: String,
    pub template: String,
    pub status: String,
    pub requires: Option<(String, String)>,
}

impl From<ItemResult> for StepResult {
    fn from(r: ItemResult) -> Self {
        Self { at: r.item.at, template: r.item.template, status: r.status, requires: r.item.requires }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileRevision {
    pub revision: u32,
    pub author: String,
    pub template: String,
    pub path: String,
    pub content: String,
    pub paragraphs: Vec<String>,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeskRevision {
    pub version: u64,
    pub actor: String,
    pub action: String,
    pub state: String,
    pub assignee: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeskRecord {
    pub reference: String,
    pub kind: String,
    pub subject: String,
    pub author: String,
    pub assignee: String,
    pub state: String,
    pub version: u64,
    pub body: String,
    pub revisions: Vec<DeskRevision>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeskRead {
    pub reference: String,
    pub version: u64,
    pub actor: String,
    pub receipt: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MailRecord {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub body: String,
    pub msgid: String,
    #[serde(default)]
    pub cls: String,
    #[serde(default)]
    pub delivery_ms: i64,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub attachment: Option<String>,
    #[serde(default)]
    pub attachment_sha256: Option<String>,
    #[serde(default)]
    pub attachment_revision: Option<u32>,
    #[serde(default)]
    pub consumed_by: Option<String>,
    #[serde(default)]
    pub consumed_at: Option<String>,
}

impl MailRecord {
    fn to_message(&self) -> crate::mail::Message {
        crate::mail::Message {
            sender: self.from.clone(),
            delivery_ms: self.delivery_ms,
            body: self.body.clone(),
            recipients: vec![self.to.clone()],
            cls: self.cls.clone(),
            subject: self.subject.clone(),
            msgid: self.msgid.clone(),
            read: self.read,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Confirmation {
    pub manager: String,
    pub mail_subject: String,
    pub attachment: String,
    pub attachment_sha256: String,
    pub attachment_revision: u32,
    pub consumed_by: String,
    pub consumed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Services {
    files: BTreeMap<String, Vec<FileRevision>>,
    desk: BTreeMap<String, DeskRecord>,
    desk_reads: Vec<DeskRead>,
    receipts: u64,
    inbox: Vec<MailRecord>,
    sent: Vec<MailRecord>,
    confirmations: Vec<Confirmation>,
    audit: Vec<String>,
}

impl Services {
    fn path(root: &Path) -> PathBuf {
        root.join("service").join("state.json")
    }

    fn load(root: &Path) -> Result<Self> {
        let path = Self::path(root);
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).with_context(|| path.display().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| path.display().to_string()),
        }
    }

    fn save(&self, root: &Path) -> Result<()> {
        dump(&Self::path(root), self, false)
    }
}

#[derive(Debug, Clone)]
pub struct Report {
    pub root: PathBuf,
    pub request_id: String,
    pub day1: Vec<StepResult>,
    pub day2_interruption: String,
    pub day2_review: Vec<StepResult>,
    pub day2_resumed: Vec<StepResult>,
    pub day3: Vec<StepResult>,
    pub day3_retry: Vec<StepResult>,
    pub commitment_observed: crate::persona::Commitment,
    pub commitment_after_day1: crate::persona::Commitment,
    pub commitment_after_day2: crate::persona::Commitment,
    pub commitment_final: crate::persona::Commitment,
    pub desk: DeskRecord,
    pub desk_reads: Vec<DeskRead>,
    pub document_revisions: Vec<FileRevision>,
    pub mail_sent: Vec<MailRecord>,
    pub confirmation: Option<Confirmation>,
}

/// Run the complete deterministic three-day experiment under a fresh `root`.
pub fn run(root: &Path) -> Result<Report> {
    if ["plans", "days", "world", "service"].iter().any(|d| root.join(d).exists()) {
        bail!("experiment root {} is not fresh", root.display());
    }
    let templates = templates()?;
    let world = World::new(root);
    let story = story();
    world.save_narrative(&story)?;
    let request = request_day();
    dump(&world.root.join("world").join("requests").join(format!("{DAY1}-{MANAGER}.yaml")), &request, true)?;

    let mut services = Services::default();
    let delivery_ms = NaiveDate::parse_from_str(DAY1, "%Y-%m-%d")?.and_hms_opt(8, 30, 0).unwrap().and_utc().timestamp_millis();
    services.inbox.push(MailRecord {
        from: format!("{MANAGER}@{}", crate::mail::domain()),
        to: format!("{AUTHOR}@{}", crate::mail::domain()),
        subject: request.requests[0].subject.clone(),
        body: request.requests[0].body.clone(),
        msgid: REQUEST_MSGID.into(),
        cls: "IPM.Note".into(),
        delivery_ms,
        read: false,
        attachment: None,
        attachment_sha256: None,
        attachment_revision: None,
        consumed_by: None,
        consumed_at: None,
    });
    services.save(root)?;

    // Observe the request through the existing request-mapping path.
    let boss = story.people.iter().find(|p| p.user == MANAGER).context("manager missing from story")?.clone();
    let inbox: Vec<_> = services.inbox.iter().map(MailRecord::to_message).collect();
    let date = NaiveDate::parse_from_str(DAY1, "%Y-%m-%d")?;
    let pending = requests::pending(&world, AUTHOR, &boss, Some(&inbox), &Policy::default(), date)?;
    ensure!(pending.len() == 1 && pending[0].msgid == REQUEST_MSGID, "the request mail was not observed");
    let commitment_observed = persona_commitment(root, AUTHOR, REQUEST_MSGID)?;
    ensure!(commitment_observed.status == crate::persona::Status::Open, "observed request is not open");

    // Day 1: draft the document for the request and open a Work desk record for review.
    let day1_plan = save_and_load(&world, &templates, &day1_plan())?;
    let day1_results = run_day(root, &world, &templates, &day1_plan, AUTHOR, None)?;
    expect_done(&day1_results, &["word_short_document", "edge_desk_create"])?;
    let commitment_after_day1 = persona_commitment(root, AUTHOR, REQUEST_MSGID)?;

    // Day 2: the author's independent work is interrupted before its first save, then restarted
    // in a fresh runner from the same day log and persisted service state.
    let day2_author_plan = save_and_load(&world, &templates, &day2_author_plan())?;
    let interruption = run_day(root, &world, &templates, &day2_author_plan, AUTHOR, Some("excel_new_workbook"))
        .err()
        .context("the injected Day 2 interruption did not stop the day")?;
    let day2_interruption = format!("{interruption:#}");

    // While the author restarts, the reviewer reads revision 1 and responds, producing revision 2.
    let day2_reviewer_plan = save_and_load(&world, &templates, &day2_reviewer_plan())?;
    let day2_review_results = run_day(root, &world, &templates, &day2_reviewer_plan, REVIEWER, None)?;
    expect_done(&day2_review_results, &["edge_desk_pdf", "edge_desk_update"])?;

    let day2_resumed_results = run_day(root, &world, &templates, &day2_author_plan, AUTHOR, None)?;
    expect_done(&day2_resumed_results, &["excel_new_workbook", "notepad_write_note"])?;
    let commitment_after_day2 = persona_commitment(root, AUTHOR, REQUEST_MSGID)?;

    // Day 3: the author reads the reviewed revision, edits the same draft, closes the record and
    // sends the final document back to the manager.
    let day3_plan = save_and_load(&world, &templates, &day3_plan())?;
    let day3_results = run_day(root, &world, &templates, &day3_plan, AUTHOR, None)?;
    expect_done(&day3_results, &["edge_desk_pdf", "word_edit_document", "edge_desk_update", "outlook_send_attachment"])?;
    let commitment_final = persona_commitment(root, AUTHOR, REQUEST_MSGID)?;

    // The manager consumes the delivered attachment; confirmation is persisted separately from
    // the task outcome and the persona journal.
    let _confirmation = manager_confirm(root)?;

    // Retrying the irreversible send in a fresh runner and desk must skip it and deliver nothing new.
    let send = day3_plan.items.iter().find(|it| it.template == "outlook_send_attachment").context("send item missing")?.clone();
    let day3_retry = run_slot(root, &world, &templates, &day3_plan, &send, AUTHOR)?;

    let services = Services::load(root)?;
    let desk = services.desk.get(DESK_REF).cloned().context("work desk record missing")?;
    let document_revisions = services.files.get(&casefold(DOC_PATH)).cloned().unwrap_or_default();
    Ok(Report {
        root: root.to_path_buf(),
        request_id: REQUEST_MSGID.into(),
        day1: steps(day1_results),
        day2_interruption,
        day2_review: steps(day2_review_results),
        day2_resumed: steps(day2_resumed_results),
        day3: steps(day3_results),
        day3_retry: steps(day3_retry),
        commitment_observed,
        commitment_after_day1,
        commitment_after_day2,
        commitment_final,
        desk,
        desk_reads: services.desk_reads,
        document_revisions,
        mail_sent: services.sent,
        confirmation: services.confirmations.last().cloned(),
    })
}

fn steps(results: Vec<ItemResult>) -> Vec<StepResult> {
    results.into_iter().map(StepResult::from).collect()
}

fn expect_done(results: &[ItemResult], templates: &[&str]) -> Result<()> {
    let got: Vec<(&str, &str)> = results.iter().map(|r| (r.item.template.as_str(), r.status.as_str())).collect();
    ensure!(
        got.len() == templates.len() && got.iter().zip(templates).all(|((t, s), want)| t == want && *s == "done"),
        "unexpected day results: {got:?}"
    );
    Ok(())
}

fn persona_commitment(root: &Path, user: &str, request: &str) -> Result<crate::persona::Commitment> {
    crate::persona::load(root, user)?.get(request).cloned().with_context(|| format!("missing commitment {request} for {user}"))
}

fn item(template: &str, at: &str, params: &[(&str, &str)], context: &str, request: &str) -> PlanItem {
    PlanItem {
        template: template.into(),
        at: at.into(),
        params: params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<IndexMap<_, _>>(),
        context: context.into(),
        request: request.into(),
        ..Default::default()
    }
}

fn story() -> Narrative {
    let person = |name: &str, role: &str, department: &str, user: &str, manager: &str| Person {
        name: name.into(),
        role: role.into(),
        department: department.into(),
        user: user.into(),
        manager: manager.into(),
    };
    Narrative {
        company: "Harbourline".into(),
        city: "Rotterdam".into(),
        summary: "A small packaging company preparing its monthly reporting pack.".into(),
        people: vec![
            person("Marcus Vellinga", "Managing director", "Executive", MANAGER, ""),
            person("Anna Berg", "Finance controller", "Finance", AUTHOR, MANAGER),
            person("Sofia Dekker", "Accounts payable clerk", "Finance", REVIEWER, MANAGER),
        ],
        channels: Default::default(),
        shares: Default::default(),
        projects: vec!["monthly reporting".into()],
        events: vec![],
        revised: String::new(),
        accounts: vec![MANAGER.into(), AUTHOR.into(), REVIEWER.into()],
        history: vec![],
    }
}

fn request_day() -> RequestDay {
    RequestDay {
        manager: MANAGER.into(),
        date: DAY1.into(),
        requests: vec![Request {
            to: AUTHOR.into(),
            task: "word_short_document".into(),
            subject: "Monthly reporting draft for December".into(),
            body: "Hi Anna,\nplease draft the monthly reporting summary for the November close and send it back to me when it is ready.\nThanks, Marcus".into(),
            file_name: String::new(),
            include: vec!["monthly reporting".into(), "november close".into()],
            colleague: String::new(),
            manager: MANAGER.into(),
            msgid: REQUEST_MSGID.into(),
            status: Some("sent".into()),
        }],
        rejects: vec![],
    }
}

fn day1_plan() -> DayPlan {
    let reviewer = format!("{REVIEWER}@{}", crate::mail::domain());
    DayPlan {
        persona: AUTHOR.into(),
        date: DAY1.into(),
        items: vec![
            item(
                "word_short_document",
                "09:10",
                &[
                    ("file_name", DOC_NAME),
                    ("title", "Monthly reporting draft"),
                    ("body", "Monthly reporting summary for November\nNovember close figures for the Lund office\nPrepared for review by Sofia Dekker"),
                ],
                "Drafts the monthly reporting summary the manager asked for.",
                REQUEST_MSGID,
            ),
            item(
                "edge_desk_create",
                "10:00",
                &[
                    ("reference", DESK_REF),
                    ("kind", "Document"),
                    ("subject", "Monthly reporting draft review"),
                    ("to", &reviewer),
                    ("to_name", "Sofia Dekker"),
                    ("details", "Please review the monthly reporting draft for the November close and add your notes."),
                ],
                "Opens a Work desk document for Sofia to review.",
                "",
            ),
        ],
    }
}

fn day2_author_plan() -> DayPlan {
    DayPlan {
        persona: AUTHOR.into(),
        date: DAY2.into(),
        items: vec![
            item(
                "excel_new_workbook",
                "09:10",
                &[("file_name", "office supplies count"), ("rows", "Item\tCount\nPens\t12\nPads\t3")],
                "Counts office supplies while the monthly reporting draft is out for review.",
                "",
            ),
            item(
                "notepad_write_note",
                "10:00",
                &[("file_name", "vendor call notes"), ("body", "Called the Lund supplier about the open invoice list\nWaiting for the revised statement")],
                "Notes the supplier call while the draft is out for review.",
                "",
            ),
        ],
    }
}

fn day2_reviewer_plan() -> DayPlan {
    DayPlan {
        persona: REVIEWER.into(),
        date: DAY2.into(),
        items: vec![
            item(
                "edge_desk_pdf",
                "09:00",
                &[("reference", DESK_REF), ("version", "1")],
                "Reads the submitted monthly reporting draft revision.",
                "",
            ),
            item(
                "edge_desk_update",
                "09:30",
                &[("reference", DESK_REF), ("version", "1"), ("action", "Respond"), ("details", REVIEW_DETAILS)],
                "Responds with review notes for the author.",
                "",
            ),
        ],
    }
}

fn day3_plan() -> DayPlan {
    let manager = format!("{MANAGER}@{}", crate::mail::domain());
    DayPlan {
        persona: AUTHOR.into(),
        date: DAY3.into(),
        items: vec![
            item(
                "edge_desk_pdf",
                "09:00",
                &[("reference", DESK_REF), ("version", "2")],
                "Reads the reviewer's responded revision before finalizing.",
                "",
            ),
            item(
                "word_edit_document",
                "09:20",
                &[
                    ("file_name", DOC_NAME),
                    ("body", "Added the November close notes from the review\nFinal monthly reporting figures are ready for the manager"),
                ],
                "Adds the reviewed November close notes to the same draft.",
                "",
            ),
            item(
                "edge_desk_update",
                "09:45",
                &[("reference", DESK_REF), ("version", "2"), ("action", "Close record"), ("details", CLOSE_DETAILS)],
                "Closes the reviewed record after revising the draft.",
                "",
            ),
            item(
                "outlook_send_attachment",
                "10:15",
                &[
                    ("to", &manager),
                    ("to_name", "Marcus Vellinga"),
                    ("subject", "Monthly reporting draft for November close"),
                    ("body", "hi marcus\nhere is the final monthly reporting draft\n- anna"),
                    ("file_name", DOC_FILE),
                ],
                "Sends the final draft back to the manager.",
                REQUEST_MSGID,
            ),
        ],
    }
}

fn save_and_load(world: &World, templates: &BTreeMap<String, Template>, plan: &DayPlan) -> Result<DayPlan> {
    let path = world.save_plan(plan, templates, true)?;
    load_plan(&path, false)
}

fn run_day(
    root: &Path,
    world: &World,
    templates: &BTreeMap<String, Template>,
    plan: &DayPlan,
    actor: &str,
    fail: Option<&str>,
) -> Result<Vec<ItemResult>> {
    let log = GroundTruth::open(&world.day_log(actor, &plan.date))?;
    let mut day = DayRunner::new(templates.clone(), &log, Clock::Compressed, 0);
    day.memory = Some((root.to_path_buf(), actor.to_string()));
    let mut desk = ExperimentDesk { root: root.to_path_buf(), actor: actor.to_string(), fail: fail.map(String::from) };
    day.run(&mut desk, plan)
}

fn run_slot(
    root: &Path,
    world: &World,
    templates: &BTreeMap<String, Template>,
    plan: &DayPlan,
    slot: &PlanItem,
    actor: &str,
) -> Result<Vec<ItemResult>> {
    let log = GroundTruth::open(&world.day_log(actor, &plan.date))?;
    let mut day = DayRunner::new(templates.clone(), &log, Clock::Compressed, 0);
    day.memory = Some((root.to_path_buf(), actor.to_string()));
    let mut desk = ExperimentDesk { root: root.to_path_buf(), actor: actor.to_string(), fail: None };
    let date = NaiveDate::parse_from_str(&plan.date, "%Y-%m-%d")?;
    day.slot(&mut desk, date, slot, &mut vec![], None)
}

/// Persists external services under `root/service/state.json` and re-reads them for every task.
struct ExperimentDesk {
    root: PathBuf,
    actor: String,
    fail: Option<String>,
}

impl ExperimentDesk {
    fn run_cap(&mut self, task: &mut Task, state: &mut Services) -> Result<Outcome> {
        match task.template.cap() {
            "file.write" => self.file_write(task, state),
            "file.edit" => self.file_edit(task, state),
            "desk.create" => self.desk_create(task, state),
            "desk.update" => self.desk_update(task, state),
            "desk.pdf" => self.desk_pdf(task, state),
            "mail.send" => self.mail_send(task, state),
            cap => Ok(stopped("abandoned", format!("experiment does not simulate capability {cap}"))),
        }
    }

    fn file_write(&self, task: &Task, state: &mut Services) -> Result<Outcome> {
        let paths = write_paths(task)?;
        ensure!(paths.len() == 1, "expected one written path, got {paths:?}");
        let path = paths[0].clone();
        let paragraphs: Vec<String> = match task.template.task.as_str() {
            "word_short_document" => {
                let title = task.values.get("title").cloned().unwrap_or_default();
                let body = task.values.get("body").cloned().unwrap_or_default();
                std::iter::once(title).chain(body.lines().map(str::to_string)).collect()
            }
            "excel_new_workbook" => task.values.get("rows").cloned().unwrap_or_default().lines().map(str::to_string).collect(),
            _ => task.values.get("body").cloned().unwrap_or_default().lines().map(str::to_string).collect(),
        };
        let content = if task.template.task == "excel_new_workbook" { task.values.get("rows").cloned().unwrap_or_default() } else { paragraphs.join("\n") };
        let key = casefold(&path);
        let revision = state.files.get(&key).and_then(|v| v.last()).map_or(1, |r| r.revision + 1);
        let record = FileRevision {
            revision,
            author: self.actor.clone(),
            template: task.template.task.clone(),
            path: path.clone(),
            content: content.clone(),
            paragraphs: paragraphs.clone(),
            sha256: sha256_hex(content.as_bytes()),
        };
        state.files.entry(key).or_default().push(record);
        state.audit.push(format!("file {path} revision {revision} written by {} via {}", self.actor, task.template.task));

        let mut evidence = None;
        if !task.inst.request.is_empty() {
            let Some(ask) = requests::find(&task.inst.request, &self.root)? else {
                return Ok(stopped("failed", "request: no record of this request"));
            };
            if let Some(why) = requests::mismatch(&ask, &task.template, &task.values) {
                return Ok(stopped("failed", format!("request: {why}")));
            }
            let text = crate::mail::letters(&content);
            let missing: Vec<_> = ask.include.iter().filter(|x| !text.contains(&crate::mail::letters(x))).cloned().collect();
            if !missing.is_empty() {
                return Ok(stopped("failed", format!("request: file lacks {missing:?}")));
            }
            requests::remember(&self.root, &self.actor, &task.inst.request, requests::WRITTEN)?;
            evidence = Some(format!("file {path} revision {revision} written and matches request {}", task.inst.request));
        }
        Ok(done(evidence))
    }

    fn file_edit(&self, task: &Task, state: &mut Services) -> Result<Outcome> {
        let paths = write_paths(task)?;
        ensure!(paths.len() == 1, "expected one edited path, got {paths:?}");
        let path = paths[0].clone();
        let key = casefold(&path);
        let Some(previous) = state.files.get(&key).and_then(|v| v.last()).cloned() else {
            return Ok(stopped("abandoned", format!("{path}: not there, nothing to edit")));
        };
        let body = task.values.get("body").cloned().unwrap_or_default();
        let added: Vec<String> = body.lines().map(str::to_string).collect();
        if added.is_empty() {
            return Ok(stopped("abandoned", "empty edit body"));
        }
        let mut paragraphs = previous.paragraphs.clone();
        paragraphs.extend(added);
        let content = paragraphs.join("\n");
        let revision = previous.revision + 1;
        let record = FileRevision {
            revision,
            author: self.actor.clone(),
            template: task.template.task.clone(),
            path: path.clone(),
            content: content.clone(),
            paragraphs,
            sha256: sha256_hex(content.as_bytes()),
        };
        state.files.entry(key).or_default().push(record);
        state.audit.push(format!("file {path} revision {revision} edited by {}", self.actor));
        Ok(done(None))
    }

    fn desk_create(&self, task: &Task, state: &mut Services) -> Result<Outcome> {
        let reference = task.values["reference"].clone();
        if state.desk.contains_key(&reference) {
            return Ok(stopped("abandoned", "work desk record already exists"));
        }
        let assignee = task.values["assignee"].clone();
        if assignee == self.actor {
            return Ok(stopped("abandoned", "work desk record cannot be assigned to its author"));
        }
        let body = task.values["details"].trim().to_string();
        let record = DeskRecord {
            reference: reference.clone(),
            kind: task.values["kind"].clone(),
            subject: task.values["subject"].trim().to_string(),
            author: self.actor.clone(),
            assignee: assignee.clone(),
            state: "Submitted".into(),
            version: 1,
            body: body.clone(),
            revisions: vec![DeskRevision {
                version: 1,
                actor: self.actor.clone(),
                action: "Create".into(),
                state: "Submitted".into(),
                assignee: assignee.clone(),
                body: body.clone(),
            }],
        };
        state.desk.insert(reference.clone(), record);
        state.receipts += 1;
        state.audit.push(format!("desk {reference} v1 Submitted by {} assigned to {assignee}", self.actor));
        Ok(done(None))
    }

    fn desk_update(&self, task: &Task, state: &mut Services) -> Result<Outcome> {
        let reference = task.values["reference"].clone();
        let version: u64 = task.values["version"].parse()?;
        let action = task.values["action"].clone();
        let body = task.values["details"].trim().to_string();
        let Some(record) = state.desk.get(&reference).cloned() else {
            return Ok(stopped("abandoned", "work desk record unavailable"));
        };
        let transition = matches!((record.state.as_str(), action.as_str()), ("Submitted", "Respond") | ("Responded", "Close record"));
        if record.assignee != self.actor || record.version != version || !transition {
            return Ok(stopped("abandoned", "work desk record unavailable, assigned elsewhere or stale"));
        }
        let next_version = record.version + 1;
        let next_state = if action == "Respond" { "Responded" } else { "Closed" };
        let next_assignee = if action == "Respond" { record.author.clone() } else { self.actor.clone() };
        let mut revisions = record.revisions.clone();
        revisions.push(DeskRevision {
            version: next_version,
            actor: self.actor.clone(),
            action: action.clone(),
            state: next_state.into(),
            assignee: next_assignee.clone(),
            body: body.clone(),
        });
        state.desk.insert(
            reference.clone(),
            DeskRecord {
                reference: reference.clone(),
                kind: record.kind,
                subject: record.subject,
                author: self.actor.clone(),
                assignee: next_assignee,
                state: next_state.into(),
                version: next_version,
                body,
                revisions,
            },
        );
        state.receipts += 1;
        state.audit.push(format!("desk {reference} v{next_version} {next_state} by {} via {action}", self.actor));
        Ok(done(None))
    }

    fn desk_pdf(&self, task: &Task, state: &mut Services) -> Result<Outcome> {
        let reference = task.values["reference"].clone();
        let version: u64 = task.values["version"].parse()?;
        let Some(record) = state.desk.get(&reference) else {
            return Ok(stopped("abandoned", "work desk document unavailable"));
        };
        if record.kind != "Document" || record.version != version {
            return Ok(stopped("abandoned", format!("work desk document {reference} v{version} unavailable")));
        }
        state.receipts += 1;
        let receipt = state.receipts;
        state.desk_reads.push(DeskRead { reference: reference.clone(), version, actor: self.actor.clone(), receipt });
        state.audit.push(format!("desk {reference} v{version} PDF read by {} receipt {receipt}", self.actor));
        Ok(done(None))
    }

    fn mail_send(&self, task: &Task, state: &mut Services) -> Result<Outcome> {
        if let Some(why) = requests::waiting(task, &self.root) {
            return Ok(stopped("abandoned", format!("start: {why}")));
        }
        let to = task.values.get("to").cloned().unwrap_or_default().trim().to_lowercase();
        let subject = task.values.get("subject").cloned().unwrap_or_default();
        let body = task.values.get("body").cloned().unwrap_or_default();
        let file_name = task.values.get("file_name").cloned().unwrap_or_default();
        if !task.inst.request.is_empty() {
            let Some(ask) = requests::find(&task.inst.request, &self.root)? else {
                return Ok(stopped("failed", "request: no record of this request"));
            };
            if let Some(why) = requests::mismatch(&ask, &task.template, &task.values) {
                return Ok(stopped("failed", format!("request: {why}")));
            }
        }
        let pattern = task.template.attaches().into_iter().next().unwrap_or_else(|| format!(r"Documents\{}", "{file_name}"));
        let path = task.fmt(&pattern)?;
        let key = casefold(&path);
        let Some(attachment) = state.files.get(&key).and_then(|v| v.last()).cloned() else {
            return Ok(stopped("abandoned", format!("{path}: attachment not found")));
        };
        if leaf(&path).to_lowercase() != file_name.to_lowercase() {
            return Ok(stopped("failed", format!("attachment {:?} does not match {file_name:?}", leaf(&path))));
        }
        let before = state.sent.len();
        let sent = MailRecord {
            from: format!("{}@{}", self.actor, crate::mail::domain()),
            to: to.clone(),
            subject: subject.clone(),
            body,
            msgid: format!("<sent-{DAY3}-{}@{}>", before + 1, crate::mail::domain()),
            cls: "IPM.Note".into(),
            delivery_ms: 0,
            read: false,
            attachment: Some(file_name.clone()),
            attachment_sha256: Some(attachment.sha256.clone()),
            attachment_revision: Some(attachment.revision),
            consumed_by: None,
            consumed_at: None,
        };
        state.sent.push(sent.clone());
        state.audit.push(format!("mail from {} to {to} with {file_name} revision {}", self.actor, attachment.revision));
        state.save(&self.root)?;
        let reloaded = Services::load(&self.root)?;
        let verified = reloaded.sent.len() == before + 1
            && reloaded.sent.last().is_some_and(|m| {
                m.from == sent.from
                    && m.to == sent.to
                    && m.subject == sent.subject
                    && m.attachment.as_deref() == Some(file_name.as_str())
                    && m.attachment_sha256.as_deref() == Some(attachment.sha256.as_str())
                    && m.attachment_revision == Some(attachment.revision)
            });
        if !verified {
            return Ok(stopped("failed", "sent mail not verified in external state"));
        }
        Ok(done(Some(format!(
            "verified sent mail to {to} with attachment {file_name} revision {} sha256 {}",
            attachment.revision, attachment.sha256
        ))))
    }
}

impl Desk for ExperimentDesk {
    fn run(&mut self, task: &mut Task, _between: Option<Between>, _hygiene: bool, _keep: &BTreeSet<String>) -> Result<Outcome> {
        task.owner = self.actor.clone();
        let name = task.template.task.clone();
        if self.fail.as_deref() == Some(name.as_str()) {
            return Err(anyhow::anyhow!("simulated interruption before {name} saved"));
        }
        let mut state = Services::load(&self.root)?;
        let outcome = self.run_cap(task, &mut state)?;
        state.save(&self.root)?;
        Ok(outcome)
    }

    fn normalize(&mut self) -> Result<bool> {
        Ok(true)
    }

    fn escalate(&mut self) -> Result<u32> {
        Ok(0)
    }

    fn unlock(&mut self) -> Result<bool> {
        Ok(true)
    }

    fn lock(&mut self) -> Result<()> {
        Ok(())
    }
}

fn done(evidence: Option<String>) -> Outcome {
    Outcome { status: "done".into(), steps: 1, reason: String::new(), subgoals_done: vec![], request_evidence: evidence }
}

fn stopped(status: &str, reason: impl Into<String>) -> Outcome {
    Outcome { status: status.into(), steps: 0, reason: reason.into(), subgoals_done: vec![], request_evidence: None }
}

fn manager_confirm(root: &Path) -> Result<Confirmation> {
    let mut state = Services::load(root)?;
    let final_doc = state.files.get(&casefold(DOC_PATH)).and_then(|v| v.last()).cloned().context("final document revision missing")?;
    let manager_addr = format!("{MANAGER}@{}", crate::mail::domain());
    let index = state
        .sent
        .iter()
        .position(|m| {
            m.to == manager_addr && m.attachment.as_deref() == Some(DOC_FILE) && m.consumed_by.is_none()
        })
        .context("no delivered mail for the manager to consume")?;
    ensure!(
        state.sent[index].attachment_sha256.as_deref() == Some(final_doc.sha256.as_str())
            && state.sent[index].attachment_revision == Some(final_doc.revision),
        "delivered attachment does not match the final document revision"
    );
    let subject = state.sent[index].subject.clone();
    let consumed_at = format!("{DAY3}T11:00:00");
    state.sent[index].consumed_by = Some(MANAGER.into());
    state.sent[index].consumed_at = Some(consumed_at.clone());
    let confirmation = Confirmation {
        manager: MANAGER.into(),
        mail_subject: subject.clone(),
        attachment: DOC_FILE.into(),
        attachment_sha256: final_doc.sha256.clone(),
        attachment_revision: final_doc.revision,
        consumed_by: MANAGER.into(),
        consumed_at,
    };
    state.confirmations.push(confirmation.clone());
    state.audit.push(format!("manager {MANAGER} consumed mail {subject:?} with {DOC_FILE} revision {}", final_doc.revision));
    state.save(root)?;
    let reloaded = Services::load(root)?;
    let got = reloaded.confirmations.last().cloned().context("confirmation not persisted")?;
    ensure!(got == confirmation, "confirmation changed after reload");
    Ok(confirmation)
}

#[cfg(all(test, feature = "chat", feature = "mail"))]
mod tests {
    use super::*;
    use crate::persona::{self, Event, Status};

    fn setup(name: &str) -> PathBuf {
        // SAFETY: tests only read these variables, always set to the same shared test values.
        unsafe {
            std::env::set_var("LUDIUS_DATA", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"));
            std::env::set_var("LUDIUS_APPS", "edge,excel,explorer,notepad,outlook,powerpoint,powershell,wordpad");
            std::env::set_var("LUDIUS_SCENARIO", "none");
            std::env::set_var("LUDIUS_MAIL_DOMAIN", "ludius.test");
            std::env::set_var("LUDIUS_MAIL_BACKEND", "exchange");
            std::env::set_var("LUDIUS_DESK", "1");
            std::env::set_var("LUDIUS_CHAT_HOST", "chat.ludius.test");
        }
        let root = std::env::temp_dir().join(format!("ludius-experiment-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    fn journal_types(root: &Path, user: &str) -> Vec<String> {
        let path = persona::journal_path(root, user).unwrap();
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                v["event"]["type"].as_str().unwrap().to_string()
            })
            .collect()
    }

    #[test]
    fn commitment_continues_across_days_and_restart() -> Result<()> {
        let root = setup("commitment");
        let report = run(&root)?;
        assert_eq!(report.commitment_observed.status, Status::Open);
        assert_eq!(report.commitment_after_day1.status, Status::Suspended);
        assert_eq!(report.commitment_after_day1.attempts, 1);
        assert!(report.commitment_after_day1.reason.as_deref().is_some_and(|r| r.contains("awaiting verified delivery")));
        assert!(report.commitment_after_day2.status == Status::Suspended, "Day 2 restart must not lose the suspended commitment");
        assert_eq!(report.commitment_after_day2.attempts, 1);
        assert_eq!(report.commitment_final.status, Status::Fulfilled);
        assert_eq!(report.commitment_final.attempts, 2);
        let evidence = report.commitment_final.evidence.as_deref().unwrap();
        assert!(evidence.contains("outlook_send_attachment") && evidence.contains("verified sent mail"), "{evidence}");
        assert_eq!(journal_types(&root, AUTHOR), ["observed", "started", "suspended", "started", "fulfilled"]);
        // The journal replay is the persisted commitment state.
        assert_eq!(persona::load(&root, AUTHOR)?.get(REQUEST_MSGID).unwrap(), &report.commitment_final);
        // Day 2's crash left an item_start without item_end, then the restart completed both items.
        let day2_log = std::fs::read_to_string(root.join("days").join(format!("{DAY2}-{AUTHOR}.jsonl")))?;
        assert_eq!(day2_log.matches("\"event\":\"day_start\"").count(), 2, "{day2_log}");
        assert!(day2_log.contains(&format!("\"template\":\"excel_new_workbook\"")) && day2_log.contains("\"status\":\"done\""));
        Ok(())
    }

    #[test]
    fn document_and_work_desk_lineage_is_exact() -> Result<()> {
        let root = setup("lineage");
        let report = run(&root)?;
        assert_eq!(report.desk.version, 3);
        assert_eq!(report.desk.state, "Closed");
        assert_eq!(report.desk.author, AUTHOR);
        let got: Vec<_> = report
            .desk
            .revisions
            .iter()
            .map(|r| (r.version, r.actor.as_str(), r.action.as_str(), r.state.as_str(), r.body.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (1, AUTHOR, "Create", "Submitted", "Please review the monthly reporting draft for the November close and add your notes."),
                (2, REVIEWER, "Respond", "Responded", REVIEW_DETAILS),
                (3, AUTHOR, "Close record", "Closed", CLOSE_DETAILS),
            ]
        );
        assert_eq!(report.desk.revisions[0].assignee, REVIEWER);
        assert_eq!(report.desk.revisions[1].assignee, AUTHOR);
        let reads: Vec<_> = report.desk_reads.iter().map(|r| (r.reference.as_str(), r.version, r.actor.as_str())).collect();
        assert_eq!(reads, [(DESK_REF, 1, REVIEWER), (DESK_REF, 2, AUTHOR)]);
        assert!(report.desk_reads[0].receipt < report.desk_reads[1].receipt);
        // The reviewer plan derives its Respond prerequisite from the exact earlier PDF read.
        let review: Vec<_> = report.day2_review.iter().map(|r| (r.template.as_str(), r.requires.clone())).collect();
        assert_eq!(
            review,
            [
                ("edge_desk_pdf", None),
                ("edge_desk_update", Some(("09:00".to_string(), "edge_desk_pdf".to_string()))),
            ]
        );
        // The Word draft has two revisions: the Day 1 write and the Day 3 edit appending review notes.
        let revs: Vec<_> = report.document_revisions.iter().map(|r| (r.revision, r.author.as_str(), r.path.as_str())).collect();
        assert_eq!(revs, [(1, AUTHOR, DOC_PATH), (2, AUTHOR, DOC_PATH)]);
        assert!(report.document_revisions[0].content.contains("Monthly reporting summary for November"));
        assert!(!report.document_revisions[0].content.contains("Added the November close notes from the review"));
        assert!(report.document_revisions[1].content.contains("Added the November close notes from the review"));
        assert_eq!(report.document_revisions[1].sha256, sha256_hex(report.document_revisions[1].content.as_bytes()));
        // Day 2 independent work survived the restart with one revision each.
        let services = Services::load(&root)?;
        for (path, rev) in [
            (r"Documents\office supplies count.xlsx", 1),
            (r"Documents\vendor call notes.txt", 1),
            (DOC_PATH, 2),
        ] {
            let revs = services.files.get(&casefold(path)).with_context(|| path.to_string())?;
            assert_eq!(revs.iter().map(|r| r.revision).collect::<Vec<_>>(), (1..=rev).collect::<Vec<_>>());
        }
        Ok(())
    }

    #[test]
    fn confirmation_comes_from_external_delivery_state() -> Result<()> {
        let root = setup("confirmation");
        let report = run(&root)?;
        assert_eq!(report.mail_sent.len(), 1);
        let sent = &report.mail_sent[0];
        assert_eq!(sent.from, format!("{AUTHOR}@ludius.test"));
        assert_eq!(sent.to, format!("{MANAGER}@ludius.test"));
        assert_eq!(sent.attachment.as_deref(), Some(DOC_FILE));
        assert_eq!(sent.attachment_revision, Some(2));
        let final_doc = report.document_revisions.last().unwrap();
        assert_eq!(sent.attachment_sha256.as_deref(), Some(final_doc.sha256.as_str()));
        let confirmation = report.confirmation.as_ref().context("missing confirmation")?;
        assert_eq!(confirmation.manager, MANAGER);
        assert_eq!(confirmation.consumed_by, MANAGER);
        assert_eq!(confirmation.attachment, DOC_FILE);
        assert_eq!(confirmation.attachment_revision, 2);
        assert_eq!(confirmation.attachment_sha256, final_doc.sha256);
        // The confirmation and consumed flag are in the persisted external service state.
        let persisted = Services::load(&root)?;
        assert_eq!(persisted.sent[0].consumed_by.as_deref(), Some(MANAGER));
        assert_eq!(persisted.confirmations, vec![confirmation.clone()]);
        let evidence = report.commitment_final.evidence.as_deref().unwrap();
        assert!(evidence.contains(&final_doc.sha256), "journal evidence must carry the external delivery proof: {evidence}");
        Ok(())
    }

    #[test]
    fn retrying_the_send_after_restart_never_delivers_twice() -> Result<()> {
        let root = setup("duplicate");
        let report = run(&root)?;
        let send = report.day3_retry.iter().find(|r| r.template == "outlook_send_attachment").context("retry result missing")?;
        assert_eq!(send.status, "skipped");
        assert_eq!(report.mail_sent.len(), 1);
        assert_eq!(Services::load(&root)?.sent.len(), 1);
        assert_eq!(report.document_revisions.len(), 2, "retrying the send must not edit or rewrite the final document");
        let events: Vec<Event> = std::fs::read_to_string(persona::journal_path(&root, AUTHOR)?)?
            .lines()
            .map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                serde_json::from_value(v["event"].clone()).unwrap()
            })
            .collect();
        assert_eq!(events.iter().filter(|e| matches!(e, Event::Fulfilled { .. })).count(), 1);
        assert_eq!(journal_types(&root, AUTHOR).iter().filter(|t| t.as_str() == "fulfilled").count(), 1);
        Ok(())
    }
}
