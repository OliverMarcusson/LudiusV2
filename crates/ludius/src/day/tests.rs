use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use super::*;

pub(crate) type Calls = Rc<RefCell<Vec<String>>>;

/// Records what the day asks of the desktop; a task named in `fail` (file_name or template) fails.
#[derive(Default)]
pub(crate) struct Fake {
    pub calls: Calls,
    pub locked_out: bool,
    pub dirty: bool,
    pub time: Option<Rc<Cell<NaiveDateTime>>>,
    pub fail: BTreeSet<String>,
}

impl Desk for Fake {
    fn run(&mut self, task: &mut Task, between: Option<Between>, hygiene: bool, keep: &BTreeSet<String>) -> Result<Outcome> {
        if hygiene {
            self.calls.borrow_mut().push(if keep.is_empty() { "normalize".into() } else { format!("normalize keep {keep:?}") });
            if self.dirty && self.escalate().is_err() {
                return Ok(Outcome { status: "abandoned".into(), steps: 0, reason: "escalation denied".into(), subgoals_done: vec![], request_evidence: None });
            }
        }
        if let Some(t) = &self.time {
            self.calls.borrow_mut().push(t.get().format("%H:%M").to_string());
        }
        let name = task.inst.params.get("file_name").cloned().unwrap_or_else(|| task.template.task.clone());
        self.calls.borrow_mut().push(format!("run {name}"));
        if let Some(b) = between {
            b(self)?;
        }
        let status = if self.fail.contains(&name) { "failed" } else { "done" };
        Ok(Outcome { status: status.into(), steps: 1, reason: String::new(), subgoals_done: vec![], request_evidence: None })
    }
    fn normalize(&mut self) -> Result<bool> {
        self.calls.borrow_mut().push("normalize".into());
        Ok(!self.dirty)
    }
    fn escalate(&mut self) -> Result<u32> {
        Err(EscalationDenied("LUDIUS_NO_ESCALATE=1".into()).into())
    }
    fn unlock(&mut self) -> Result<bool> {
        self.calls.borrow_mut().push("unlock".into());
        Ok(!self.locked_out)
    }
    fn lock(&mut self) -> Result<()> {
        self.calls.borrow_mut().push("lock".into());
        Ok(())
    }
}

pub(crate) fn note(at: &str, interrupt: bool) -> PlanItem {
    let params = [("file_name".to_string(), format!("note {}", at.replace(':', ""))), ("body".to_string(), "text".to_string())];
    PlanItem { template: "notepad_write_note".into(), at: at.into(), interrupt, params: params.into_iter().collect(), ..Default::default() }
}

fn brk(at: &str) -> PlanItem {
    PlanItem { template: BREAK.into(), at: at.into(), minutes: 30, ..Default::default() }
}

fn plan(items: Vec<PlanItem>) -> DayPlan {
    DayPlan { persona: "aberg".into(), date: "2026-11-02".into(), items }
}

pub(crate) fn log(name: &str) -> GroundTruth {
    // SAFETY: tests only read LUDIUS_DATA and LUDIUS_APPS, always set to the same values.
    unsafe {
        std::env::set_var("LUDIUS_DATA", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"));
        std::env::set_var("LUDIUS_APPS", "edge,excel,explorer,notepad,outlook,powerpoint,powershell,wordpad");
        std::env::set_var("LUDIUS_SCENARIO", "none");
        std::env::set_var("LUDIUS_MAIL_DOMAIN", "ludius.test");
    }
    let path = std::env::temp_dir().join(format!("ludius-day-{}-{name}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&path);
    GroundTruth::open(&path).unwrap()
}

fn time_jump<'r>(log: &'r GroundTruth, calls: &Calls, clock_fails: bool) -> DayRunner<'r> {
    let mut day = DayRunner::new(crate::planner::templates().unwrap(), log, Clock::TimeJump, 0);
    let c = calls.clone();
    day.sleep = Box::new(move |s| c.borrow_mut().push(format!("sleep {s}")));
    let c = calls.clone();
    day.set_clock = Some(Box::new(move |t| {
        anyhow::ensure!(!clock_fails, "set-clock failed");
        c.borrow_mut().push(t.map_or("clock reset".into(), |t| format!("clock {}", t.format("%H:%M"))));
        Ok(())
    }));
    day
}

pub(crate) fn d() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 2).unwrap()
}

#[test]
fn failed_producer_skips_the_dependent_desktop_action() {
    let (log, calls) = (log("dependency"), Calls::default());
    let mut desk = Fake { calls: calls.clone(), fail: ["note 0900".into()].into(), ..Default::default() };
    let mut day = time_jump(&log, &calls, false);
    let source = note("09:00", false);
    let mut dependent = note("10:00", false);
    dependent.requires = Some((source.at.clone(), source.template.clone()));
    let results = day.run(&mut desk, &plan(vec![source, dependent, note("11:00", false)])).unwrap();
    assert_eq!(results.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), ["failed", "skipped", "done"]);
    assert!(!calls.borrow().iter().any(|c| c == "run note 1000"));
}

#[test]
fn time_jump_day_keeps_order_breaks_and_interrupts() {
    let p = plan(vec![note("10:00", false), note("08:55", true), note("09:00", false), note("09:10", true), brk("12:00"), note("12:05", true)]);
    let got: Vec<(String, Vec<String>)> = slots(&p).into_iter().map(|(i, xs)| (i.at, xs.into_iter().map(|x| x.at).collect())).collect();
    let want: Vec<(String, Vec<String>)> = vec![("08:55".into(), vec![]), ("09:00".into(), vec!["09:10".into()]), ("10:00".into(), vec![]), ("12:00".into(), vec!["12:05".into()])];
    assert_eq!(got, want);

    let (log, calls) = (log("jump"), Calls::default());
    let mut desk = Fake { calls: calls.clone(), ..Default::default() };
    let mut day = time_jump(&log, &calls, false);
    let results = day.run(&mut desk, &p).unwrap();
    // The 09:10 note ends by closing Notepad, so it waits for the 09:00 note to finish.
    let want = "clock 08:55,normalize,run note 0855,clock 09:00,normalize,run note 0900,normalize,run note 0910,clock 10:00,normalize,run note 1000,\
                clock 12:00,normalize,lock,sleep 5,clock 12:30,unlock,normalize,run note 1205,clock reset";
    assert_eq!(calls.borrow().join(","), want);
    let got: Vec<(&str, &str)> = results.iter().map(|r| (r.item.at.as_str(), r.status.as_str())).collect();
    assert_eq!(got, [("08:55", "done"), ("09:00", "done"), ("09:10", "done"), ("10:00", "done"), ("12:00", "done"), ("12:05", "done")]);

    assert_eq!(day.slot(&mut desk, d(), &note("13:00", false), &mut vec![], None).unwrap()[0].item.at, "13:00");
    calls.borrow_mut().clear();
    day.slot(&mut desk, d(), &note("12:05", false), &mut vec![], Some("12:30")).unwrap();
    assert_eq!(calls.borrow()[..2], ["clock 12:30", "normalize"]);
    calls.borrow_mut().clear();
    // an interrupt writing the same file waits until the task is done
    let same = PlanItem { at: "09:10".into(), ..note("09:00", true) };
    day.slot(&mut desk, d(), &note("09:00", false), &mut vec![same], None).unwrap();
    assert_eq!(calls.borrow().iter().filter(|c| c.starts_with("run")).collect::<Vec<_>>(), ["run note 0900", "run note 0900"]);
    assert_eq!(day.results[day.results.len() - 2..].iter().map(|r| r.item.at.as_str()).collect::<Vec<_>>(), ["09:00", "09:10"]);
}

#[test]
fn an_interrupt_that_closes_the_tasks_app_waits_for_the_task() {
    let (log, calls) = (log("closes"), Calls::default());
    let mut desk = Fake { calls: calls.clone(), ..Default::default() };
    let mut day = DayRunner::new(crate::planner::templates().unwrap(), &log, Clock::Compressed, 0);
    let item = |template: &str, at: &str, interrupt: bool, params: &[(&str, &str)]| PlanItem {
        template: template.into(), at: at.into(), interrupt, params: params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), ..Default::default()
    };
    let chat = item("chat_post_message", "11:00", false, &[("channel", "Town Square"), ("message", "soup is good today")]);
    let lookup = item("edge_web_lookup", "11:05", true, &[("search_query", "expenses")]);
    day.slot(&mut desk, d(), &chat, &mut vec![lookup.clone()], None).unwrap();
    assert_eq!(day.results.iter().map(|r| r.item.template.as_str()).collect::<Vec<_>>(), ["chat_post_message", "edge_web_lookup"]);
    // Another app is not in the way: the lookup still interrupts.
    day.results.clear();
    day.slot(&mut desk, d(), &note("12:00", false), &mut vec![lookup], None).unwrap();
    assert_eq!(day.results[0].item.template, "edge_web_lookup");
}

#[test]
fn failed_break_unlock_stops_the_day_and_resets_the_clock() {
    let (log, calls) = (log("unlock"), Calls::default());
    let mut desk = Fake { calls: calls.clone(), locked_out: true, ..Default::default() };
    let mut day = time_jump(&log, &calls, false);
    let e = day.run(&mut desk, &plan(vec![note("09:00", false), brk("12:00"), note("12:05", true), note("13:00", false)])).unwrap_err();
    assert!(e.is::<BreakUnlockFailed>() && e.to_string().contains("12:00"));
    assert_eq!(calls.borrow().join(","), "clock 09:00,normalize,run note 0900,clock 12:00,normalize,lock,sleep 5,clock 12:30,unlock,clock reset");
    assert_eq!(day.results.iter().map(|r| (r.item.at.as_str(), r.status.as_str())).collect::<Vec<_>>(), [("09:00", "done"), ("12:00", "failed")]);
    let events = std::fs::read_to_string(&log.path).unwrap();
    assert!(events.contains("\"status\":\"failed\"") && !events.contains("day_end"), "{events}");
}

#[test]
fn break_end_fails_closed_when_the_clock_cannot_be_set() {
    let (log, calls) = (log("clock"), Calls::default());
    let mut desk = Fake { calls: calls.clone(), ..Default::default() };
    let mut day = time_jump(&log, &calls, true);
    assert!(day.end_break(&mut desk, d(), &brk("12:00")).is_err(), "end_break acted on an unknown clock");
    assert!(!calls.borrow().contains(&"unlock".to_string()));
}

#[test]
fn realtime_day_waits_for_each_slot_in_logical_order() {
    let (log, calls) = (log("realtime"), Calls::default());
    let t = Rc::new(Cell::new(d().and_hms_opt(8, 0, 0).unwrap()));
    let mut desk = Fake { calls: calls.clone(), time: Some(t.clone()), ..Default::default() };
    let mut day = DayRunner::new(crate::planner::templates().unwrap(), &log, Clock::Realtime, 0);
    let t2 = t.clone();
    day.sleep = Box::new(move |s| t2.set(t2.get() + Duration::milliseconds((s * 1000.0) as i64)));
    day.now = Box::new(move || t.get());
    day.run(&mut desk, &plan(vec![note("09:00", false), note("08:55", true)])).unwrap();
    let runs: Vec<String> = calls.borrow().iter().filter(|c| *c != "normalize").cloned().collect();
    assert!(["08:55", "08:56", "08:57"].contains(&runs[0].as_str()) && runs[1] == "run note 0855", "{runs:?}");
    assert!(runs[2].as_str() >= "09:00" && runs[3] == "run note 0900", "{runs:?}");
}

#[test]
fn denied_escalation_abandons_the_task_and_the_day_goes_on() {
    let (log, calls) = (log("denied"), Calls::default());
    let mut desk = Fake { calls: calls.clone(), dirty: true, ..Default::default() };
    let mut day = DayRunner::new(crate::planner::templates().unwrap(), &log, Clock::Compressed, 0);
    let got: Vec<String> = day.run(&mut desk, &plan(vec![note("09:00", false), note("10:00", false)])).unwrap().into_iter().map(|r| r.status).collect();
    assert_eq!(got, ["abandoned", "abandoned"]);
    assert!(!calls.borrow().iter().any(|c| c.starts_with("run")));
}

#[test]
fn failed_attempt_suspends_and_later_work_resumes_to_in_progress_and_fulfills() -> Result<()> {
    use crate::persona::{self, Event, Status};
    let log = log("failed-attempt");
    let root = log.path.with_extension(format!("memory-{}", rand::random::<u64>()));
    let date = NaiveDate::from_ymd_opt(2026, 11, 3).unwrap();
    let user = "aberg";
    let mail = PlanItem { template: "outlook_send_mail".into(), at: "09:00".into(), request: "m2".into(), ..Default::default() };
    persona::record(&root, user, Event::Observed {
        request: mail.request.clone(), manager: "boss".into(), subject: "Report".into(),
        task: mail.template.clone(), at: "2026-11-02T09:00".into(), due: None, priority: Default::default(),
    })?;
    let mut day = DayRunner::new(crate::planner::templates()?, &log, Clock::Compressed, 0);
    day.memory = Some((root.clone(), user.into()));
    let state = || persona::load(&root, user).unwrap().get("m2").unwrap().clone();
    day.track(date, &mail, None)?;
    assert_eq!(state().status, Status::InProgress);
    let failed = Outcome { status: "failed".into(), steps: 2, reason: "request: request check failed".into(), subgoals_done: vec![], request_evidence: None };
    day.track(date, &mail, Some(&failed))?;
    let c = state();
    assert_eq!(c.status, Status::Suspended);
    assert!(!c.status.closed());
    assert_eq!(c.attempts, 1);
    assert_eq!(c.until, None);
    assert!(c.reason.as_deref().unwrap().contains("failed"));
    assert!(c.evidence.is_none() && c.closed_at.is_none());

    let next = date.succ_opt().unwrap();
    let retry = PlanItem { at: "10:00".into(), ..mail.clone() };
    day.track(next, &retry, None)?;
    let c = state();
    assert_eq!(c.status, Status::InProgress);
    assert_eq!(c.attempts, 2);
    assert!(c.reason.is_none() && c.until.is_none());
    let done = Outcome { status: "done".into(), steps: 3, reason: "request: matches".into(), subgoals_done: vec![], request_evidence: Some("sent mail verified".into()) };
    day.track(next, &retry, Some(&done))?;
    let c = state();
    assert_eq!(c.status, Status::Fulfilled);
    assert!(c.status.closed());
    assert_eq!(c.attempts, 2);
    assert_eq!(c.evidence.as_deref(), Some("outlook_send_mail: sent mail verified"));
    assert_eq!(c.closed_at.as_deref(), Some("2026-11-04T10:00"));
    Ok(())
}

#[test]
fn recoverable_runner_failures_suspend_and_explicit_abandonment_is_terminal() -> Result<()> {
    use crate::persona::{self, Event, Status};
    let log = log("abandon-terminal");
    let root = log.path.with_extension(format!("memory-{}", rand::random::<u64>()));
    let date = NaiveDate::from_ymd_opt(2026, 11, 3).unwrap();
    let user = "aberg";
    let mut day = DayRunner::new(crate::planner::templates()?, &log, Clock::Compressed, 0);
    day.memory = Some((root.clone(), user.into()));
    let state = |id: &str| persona::load(&root, user).unwrap().get(id).unwrap().clone();

    let failed_item = PlanItem { template: "outlook_send_mail".into(), at: "09:00".into(), request: "m3".into(), ..Default::default() };
    persona::record(&root, user, Event::Observed {
        request: "m3".into(), manager: "boss".into(), subject: "Failed".into(),
        task: failed_item.template.clone(), at: "2026-11-02T09:00".into(), due: None, priority: Default::default(),
    })?;
    day.track(date, &failed_item, None)?;
    let abandoned = Outcome { status: "abandoned".into(), steps: 0, reason: "start: file baseline unreadable".into(), subgoals_done: vec![], request_evidence: None };
    day.track(date, &failed_item, Some(&abandoned))?;
    let c = state("m3");
    assert_eq!(c.status, Status::Suspended);
    assert!(!c.status.closed());
    assert!(c.reason.as_deref().unwrap().contains("abandoned"));
    assert!(c.reason.as_deref().unwrap().contains("file baseline unreadable"));
    assert!(c.evidence.is_none() && c.closed_at.is_none());
    // Not terminal: a later attempt can resume and fulfil it.
    let later = PlanItem { at: "10:00".into(), ..failed_item.clone() };
    day.track(date.succ_opt().unwrap(), &later, None)?;
    assert_eq!(state("m3").status, Status::InProgress);
    assert_eq!(state("m3").attempts, 2);
    let done = Outcome { status: "done".into(), steps: 2, reason: "request: ok".into(), subgoals_done: vec![], request_evidence: Some("sent mail verified".into()) };
    day.track(date.succ_opt().unwrap(), &later, Some(&done))?;
    assert_eq!(state("m3").status, Status::Fulfilled);

    // Explicit planning rejection / user closure records Event::Abandoned and stays terminal.
    let closed_item = PlanItem { template: "outlook_send_mail".into(), at: "11:00".into(), request: "m5".into(), ..Default::default() };
    persona::record(&root, user, Event::Observed {
        request: "m5".into(), manager: "boss".into(), subject: "Closed".into(),
        task: closed_item.template.clone(), at: "2026-11-02T09:00".into(), due: None, priority: Default::default(),
    })?;
    persona::record(&root, user, Event::Abandoned {
        request: "m5".into(), at: "2026-11-03T08:00".into(), reason: "planning rejected: not a request task".into(),
    })?;
    day.track(date, &closed_item, None)?;
    let c = state("m5");
    assert_eq!(c.status, Status::Abandoned);
    assert!(c.status.closed());
    assert_eq!(c.closed_at.as_deref(), Some("2026-11-03T08:00"));
    let retried = Outcome { status: "failed".into(), steps: 1, reason: "temporary".into(), subgoals_done: vec![], request_evidence: None };
    day.track(date.succ_opt().unwrap(), &closed_item, Some(&retried))?;
    assert_eq!(state("m5").status, Status::Abandoned);
    assert_eq!(state("m5").attempts, 0);

    let unknown_item = PlanItem { template: "outlook_send_mail".into(), at: "11:00".into(), request: "m4".into(), ..Default::default() };
    persona::record(&root, user, Event::Observed {
        request: "m4".into(), manager: "boss".into(), subject: "Unreadable".into(),
        task: unknown_item.template.clone(), at: "2026-11-02T09:00".into(), due: None, priority: Default::default(),
    })?;
    day.track(date, &unknown_item, None)?;
    let unknown = Outcome { status: "unknown".into(), steps: 2, reason: "send_button: outside check unreadable".into(), subgoals_done: vec![], request_evidence: None };
    day.track(date, &unknown_item, Some(&unknown))?;
    let c = state("m4");
    assert_eq!(c.status, Status::Suspended);
    assert!(!c.status.closed());
    assert!(c.reason.as_deref().unwrap().contains("unknown"));
    assert!(c.evidence.is_none() && c.closed_at.is_none());
    // Done without outside evidence cannot fulfil the commitment.
    let unproven = Outcome { status: "done".into(), steps: 2, reason: String::new(), subgoals_done: vec![], request_evidence: None };
    day.track(date, &unknown_item, Some(&unproven))?;
    assert_eq!(state("m4").status, Status::Suspended);
    // A later verified outside check still closes it, even after an unreadable attempt.
    let proven = Outcome { status: "done".into(), steps: 2, reason: "request: matches".into(), subgoals_done: vec![], request_evidence: Some("sent mail verified".into()) };
    day.track(date, &unknown_item, Some(&proven))?;
    let c = state("m4");
    assert_eq!(c.status, Status::Fulfilled);
    assert_eq!(c.evidence.as_deref(), Some("outlook_send_mail: sent mail verified"));
    Ok(())
}

#[test]
fn restarted_irreversible_item_does_not_repeat_or_leave_commitment_stuck() -> Result<()> {
    use crate::persona::{self, Event, Status};
    let log = log("restart-irreversible");
    let root = log.path.with_extension(format!("memory-{}", rand::random::<u64>()));
    let date = NaiveDate::from_ymd_opt(2026, 11, 3).unwrap();
    let user = "aberg";
    let request = "m6";
    let item = PlanItem {
        template: "edge_desk_print".into(),
        at: "09:00".into(),
        request: request.into(),
        params: [("reference".into(), "DOC-102".into()), ("version".into(), "1".into())].into_iter().collect(),
        ..Default::default()
    };
    persona::record(&root, user, Event::Observed {
        request: request.into(), manager: "boss".into(), subject: "Status".into(),
        task: item.template.clone(), at: "2026-11-02T09:00".into(), due: None, priority: Default::default(),
    })?;
    let mut day = DayRunner::new(crate::planner::templates()?, &log, Clock::Compressed, 0);
    day.memory = Some((root.clone(), user.into()));
    day.track(date, &item, None)?;
    // Simulate a crash after item_start and before any outcome was recorded.
    log.write(json!({"event": "item_start", "host_ms": 1_700_000_000_000i64, "logical": "2026-11-03T09:00", "at": item.at, "template": item.template, "context": item.context, "interrupt": false}))?;
    let (calls, mut desk) = (Calls::default(), Fake::default());
    desk.calls = calls.clone();
    day.slot(&mut desk, date, &item, &mut vec![], None)?;
    assert!(!calls.borrow().iter().any(|c| c.starts_with("run")), "irreversible effect repeated: {:?}", calls.borrow());
    assert_eq!(day.results.last().unwrap().status, "skipped");
    let c = persona::load(&root, user)?.get(request).cloned().unwrap();
    assert_eq!(c.status, Status::Suspended);
    assert!(!c.status.closed());
    assert_eq!(c.attempts, 1);
    assert!(c.reason.as_deref().unwrap().contains("already attempted"));
    assert!(c.evidence.is_none() && c.closed_at.is_none());
    Ok(())
}

#[test]
fn commitment_survives_restart_and_only_closes_on_verified_delivery() -> Result<()> {
    use crate::persona::{self, Event, Status};
    let log = log("commitment");
    let root = log.path.with_extension(format!("memory-{}", rand::random::<u64>()));
    let date = NaiveDate::from_ymd_opt(2026, 11, 3).unwrap();
    let user = "aberg";
    let mut write = note("09:00", false);
    write.request = "m1".into();
    persona::record(&root, user, Event::Observed {
        request: write.request.clone(), manager: "boss".into(), subject: "Expenses".into(),
        task: write.template.clone(), at: "2026-11-02T09:00".into(), due: None, priority: Default::default(),
    })?;
    let mut day = DayRunner::new(crate::planner::templates()?, &log, Clock::Compressed, 0);
    day.memory = Some((root.clone(), user.into()));
    let state = || persona::load(&root, user).unwrap().get("m1").unwrap().clone();
    day.track(date, &write, None)?;
    day.track(date, &write, None)?;
    assert_eq!(state().attempts, 1);
    let mut result = Outcome { status: "done".into(), steps: 1, reason: String::new(), subgoals_done: vec![], request_evidence: Some("file checked".into()) };
    day.track(date, &write, Some(&result))?;
    assert_eq!(state().status, Status::Suspended);
    let send = PlanItem { at: "09:30".into(), template: "outlook_send_attachment".into(), request: "m1".into(), ..Default::default() };
    day.track(date, &send, None)?;
    result.request_evidence = None;
    day.track(date, &send, Some(&result))?;
    assert_eq!(state().status, Status::InProgress);
    result.request_evidence = Some("delivery verified".into());
    day.track(date, &send, Some(&result))?;
    day.track(date, &send, None)?;
    assert_eq!(state().status, Status::Fulfilled);
    assert_eq!(state().attempts, 2);
    assert!(state().reason.is_none());
    Ok(())
}
