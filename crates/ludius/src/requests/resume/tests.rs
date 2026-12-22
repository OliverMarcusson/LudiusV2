use std::collections::BTreeMap;

use serde_json::json;

use super::*;
use crate::persona::{self, Event, Priority, Status};
use crate::planner::{DayPlan, dump, templates};
use crate::requests::{Day, Request, pending};

const ID: &str = "<open@x>";
const DAY: &str = "2026-10-29";
const START: i64 = 1_700_000_000_000;

struct Case {
    world: World,
    templates: BTreeMap<String, Template>,
    boss: Person,
    mail: Message,
    write: PlanItem,
    send: PlanItem,
}

/// Anna was asked for a note; `DAY`'s plan writes it and mails it back.
fn case(name: &str) -> Case {
    crate::day::tests::log(name); // sets the shared test environment
    let root = std::env::temp_dir().join(format!("ludius-resume-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (world, templates) = (World::new(&root), templates().unwrap());
    let boss = Person { name: "Marcus Vellinga".into(), role: "Managing director".into(), department: "Executive".into(), user: "mvellinga".into(), manager: String::new() };
    let request = Request {
        to: "aberg".into(), task: "notepad_write_note".into(), subject: "totals note".into(), body: "please send the totals".into(),
        file_name: String::new(), include: vec!["totals".into()], colleague: String::new(), manager: boss.user.clone(), msgid: ID.into(), status: Some("sent".into()),
    };
    dump(&root.join("world/requests").join(format!("{DAY}-mvellinga.yaml")), &Day { manager: boss.user.clone(), date: DAY.into(), requests: vec![request], rejects: vec![] }, true).unwrap();
    let mail = Message {
        sender: format!("mvellinga@{}", crate::mail::domain()), delivery_ms: START, body: "please send the totals".into(), cls: "IPM.Note".into(),
        subject: "totals note".into(), msgid: ID.into(), read: true, ..Default::default()
    };
    let write = PlanItem {
        template: "notepad_write_note".into(), at: "09:30".into(), request: ID.into(), context: "The manager asked.".into(),
        params: [("file_name".to_string(), "lund accruals q4".to_string()), ("body".to_string(), "lund totals\n- 12 400".to_string())].into_iter().collect(),
        ..Default::default()
    };
    let send = deliver(&write, &boss, Some(std::slice::from_ref(&mail)), &templates, &[]).unwrap();
    dump(&world.plan_path("aberg", DAY), &DayPlan { persona: "aberg".into(), date: DAY.into(), items: vec![write.clone(), send.clone()] }, true).unwrap();
    Case { world, templates, boss, mail, write, send }
}

impl Case {
    fn next(&self, prove: Prove) -> Next {
        self.next_on("2026-10-31", prove)
    }

    fn next_on(&self, day: &str, prove: Prove) -> Next {
        resume(&self.world, "aberg", ID, day.parse().unwrap(), &self.boss, std::slice::from_ref(&self.mail), &self.templates, prove).unwrap().unwrap()
    }

    fn log(&self, lines: &[serde_json::Value]) {
        let path = self.world.day_log("aberg", DAY);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    }

    fn proven(&self, it: &PlanItem, file: Option<GuestFile>) -> Option<bool> {
        proven(&self.world.day_log("aberg", DAY), &self.world.root, "aberg", "", it, &self.templates[&it.template], &|_, _| file.clone()).0
    }
}

fn began(it: &PlanItem) -> [serde_json::Value; 2] {
    [json!({"event": "item_start", "at": it.at, "template": it.template}), json!({"event": "task_start", "task": it.template, "started_ms": START})]
}

#[test]
fn a_written_file_with_a_failed_send_is_only_delivered() {
    let c = case("resume-deliver");
    let send_failed = |_: &Path, it: &PlanItem, _: &Template| (Some(it.template == "notepad_write_note"), String::new());
    assert_eq!(c.next(&send_failed), Next::Plan(Box::new(c.send.clone())));
    assert_eq!(seen(&c.world.root, "aberg").unwrap()[ID], WRITTEN, "the runner sends only a file recorded as written");
    // Once recorded, the file is not checked again.
    let only_send = |_: &Path, it: &PlanItem, _: &Template| {
        assert_ne!(it.template, "notepad_write_note");
        (Some(false), String::new())
    };
    assert_eq!(c.next(&only_send), Next::Plan(Box::new(c.send.clone())));
}

#[test]
fn a_day_that_may_still_send_is_not_planned_twice() {
    let c = case("resume-running");
    let prove = |_: &Path, it: &PlanItem, _: &Template| (Some(it.template == "notepad_write_note"), String::new());
    let tomorrow = "2026-10-30";
    let (start, end) = (json!({"event": "day_start"}), json!({"event": "day_end"}));
    assert!(matches!(c.next_on(tomorrow, &prove), Next::Wait(_)), "not played yet");
    c.log(std::slice::from_ref(&start));
    assert!(matches!(c.next_on(tomorrow, &prove), Next::Wait(_)));
    c.log(&[start.clone(), end.clone(), start.clone()]);
    assert!(matches!(c.next_on(tomorrow, &prove), Next::Wait(_)), "restarted");
    assert!(matches!(c.next_on("2026-10-31", &prove), Next::Plan(_)), "a crashed day does not block for good");
    c.log(&[start, end]);
    assert!(matches!(c.next_on(tomorrow, &prove), Next::Plan(_)));
}

#[test]
fn an_unclear_send_is_never_planned_again_and_a_proven_one_closes() {
    let c = case("resume-unclear");
    let send = |outcome: Option<bool>| move |_: &Path, it: &PlanItem, _: &Template| (if it.template == "notepad_write_note" { Some(true) } else { outcome }, "sent items".to_string());
    assert!(matches!(c.next(&send(None)), Next::Wait(why) if why.contains("sent items")));
    assert!(matches!(c.next(&send(Some(true))), Next::Done(why) if why.contains("outlook_send_attachment")));
}

#[test]
fn an_unwritten_file_is_written_again_and_an_unclear_one_waits() {
    let c = case("resume-write");
    assert_eq!(c.next(&|_, _, _| (Some(false), String::new())), Next::Plan(Box::new(c.write.clone())));
    assert!(matches!(c.next(&|_, _, _| (None, "unreadable".into())), Next::Wait(_)));
}

#[test]
fn a_mail_that_speaks_of_a_missing_file_is_written_anew() {
    let c = case("resume-attachment");
    let mail = |body: &str| PlanItem {
        template: "outlook_send_mail".into(), at: "08:20".into(), request: ID.into(),
        params: [("to".to_string(), "sdekker@x".to_string()), ("body".to_string(), body.to_string())].into_iter().collect(), ..Default::default()
    };
    let plan = |body: &str| dump(&c.world.plan_path("aberg", DAY), &DayPlan { persona: "aberg".into(), date: DAY.into(), items: vec![mail(body)] }, false).unwrap();
    let next = |outcome: Option<bool>| {
        let prove = move |_: &Path, _: &PlanItem, _: &Template| (outcome, String::new());
        resume(&c.world, "aberg", ID, "2026-10-31".parse().unwrap(), &c.boss, std::slice::from_ref(&c.mail), &c.templates, &prove).unwrap()
    };
    plan("see attached draft");
    assert_eq!(next(Some(false)), None);
    assert!(matches!(next(None), Some(Next::Wait(_))), "an unclear send still waits");
    plan("please check the totals");
    assert_eq!(next(Some(false)), Some(Next::Plan(Box::new(mail("please check the totals")))));
}

#[test]
fn file_attempts_are_judged_by_the_file() {
    let c = case("resume-file");
    let file = |ms: i64, body: &str| Some(GuestFile { exists: true, written_ms: ms, data: body.into() });
    assert_eq!(c.proven(&c.write, None), Some(false), "no task began");
    c.log(&began(&c.write));
    assert_eq!(c.proven(&c.write, file(START + 1, "lund totals")), Some(true));
    assert_eq!(c.proven(&c.write, Some(GuestFile::missing())), Some(false));
    assert_eq!(c.proven(&c.write, None), None, "unreadable is not absent");
    assert_eq!(c.proven(&c.write, file(START - 1, "lund totals")), None, "an older file is not this attempt's");
    assert_eq!(c.proven(&c.write, file(START + 1, "lund")), None, "an incomplete file is not delivered or overwritten");
}

#[test]
fn a_started_send_without_evidence_is_unknown() {
    let c = case("resume-send");
    let [item, _] = began(&c.send);
    c.log(std::slice::from_ref(&item));
    assert_eq!(c.proven(&c.send, None), Some(false), "crashed before the task began");
    c.log(&[item, json!({"event": "task_start", "task": c.send.template})]);
    assert_eq!(c.proven(&c.send, None), None, "no guest time on record");
    c.log(&began(&c.send));
    // No mail server answers here. The attachment check has no baseline and must not turn that into "not sent".
    assert_eq!(c.proven(&c.send, None), None);
}

#[test]
fn a_written_request_stays_pending_until_it_is_delivered() {
    let c = case("resume-pending");
    let root = &c.world.root;
    let next = DAY.parse::<chrono::NaiveDate>().unwrap().succ_opt().unwrap();
    let get = || pending(&c.world, "aberg", &c.boss, Some(std::slice::from_ref(&c.mail)), &crate::policy::Policy::default(), next).unwrap().len();
    persona::record(root, "aberg", Event::Observed {
        request: ID.into(), manager: "mvellinga".into(), subject: "totals note".into(), task: "notepad_write_note".into(),
        at: format!("{DAY}T09:00"), due: None, priority: Priority::Normal,
    }).unwrap();
    remember(root, "aberg", ID, WRITTEN).unwrap();
    assert_eq!(get(), 0, "today's own delivery is still planned");
    persona::record(root, "aberg", Event::Suspended { request: ID.into(), at: format!("{DAY}T09:35"), reason: "send failed".into(), until: None }).unwrap();
    assert_eq!(get(), 1);
    persona::record(root, "aberg", Event::Fulfilled { request: ID.into(), at: format!("{DAY}T10:00"), evidence: "sent".into() }).unwrap();
    assert_eq!(get(), 0);
    assert_eq!(persona::load(root, "aberg").unwrap().get(ID).unwrap().status, Status::Fulfilled);
}
