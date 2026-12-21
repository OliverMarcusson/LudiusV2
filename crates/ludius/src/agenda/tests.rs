use std::cell::Cell;

use super::*;
use crate::durable::{DayInput, remaining};
use crate::persona::{Event, replay};
use crate::planner::DayPlan;
use crate::runner::Clock;

fn d() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 2).unwrap()
}

fn persona() -> Persona {
    serde_yaml::from_str("{name: Anna Berg, user: aberg, hours: ['08:00', '17:00']}").unwrap()
}

/// The real templates (LUDIUS_DATA set by the day tests' helper) limited to `keep`.
fn templates(keep: &[&str]) -> BTreeMap<String, Template> {
    static ENV: std::sync::Once = std::sync::Once::new();
    ENV.call_once(|| {
        drop(crate::day::tests::log("agenda-env")); // sets LUDIUS_DATA and the mail domain
        // SAFETY: tests only read these and always set the same test values (as the planner and react tests do).
        unsafe {
            std::env::set_var("LUDIUS_CHAT_HOST", "chat.ludius.test");
            std::env::set_var("LUDIUS_MAIL_BACKEND", "exchange");
        }
    });
    crate::planner::templates().unwrap().into_iter().filter(|(k, _)| keep.contains(&k.as_str())).collect()
}

fn ctx(templates: BTreeMap<String, Template>) -> Context<'static> {
    Context {
        templates,
        colleagues: ["boss", "bob", "cara"].into_iter().map(String::from).collect(),
        people: [("boss", "Bea Oss"), ("bob", "Bob Lind"), ("cara", "Cara Holm")].into_iter().map(|(u, n)| (u.to_string(), n.to_string())).collect(),
        user: "aberg".into(),
        day: "2026-11-02".into(),
        ..Default::default()
    }
}

fn ties() -> BTreeMap<String, f64> {
    [("boss", 3.0), ("bob", 1.5), ("cara", 0.5)].into_iter().map(|(u, w)| (u.to_string(), w)).collect()
}

fn note(at: &str, request: &str) -> PlanItem {
    let params = [("file_name".to_string(), format!("note {}", at.replace(':', ""))), ("body".to_string(), "text".to_string())];
    PlanItem { template: "notepad_write_note".into(), at: at.into(), request: request.into(), params: params.into_iter().collect(), ..Default::default() }
}

fn send(at: &str, to: &str) -> PlanItem {
    let params = [("to", format!("{to}@ludius.test")), ("to_name", String::new()), ("subject", "figures".into()), ("body", "here they are".into())];
    PlanItem { template: "outlook_send_mail".into(), at: at.into(), params: params.into_iter().map(|(k, v)| (k.to_string(), v)).collect(), ..Default::default() }
}

fn read(at: &str, sender: &str, subject: &str) -> PlanItem {
    let params = [("sender", format!("{sender}@ludius.test")), ("subject", subject.to_string())];
    PlanItem { template: "outlook_read_mail".into(), at: at.into(), params: params.into_iter().map(|(k, v)| (k.to_string(), v)).collect(), ..Default::default() }
}

fn brk(at: &str) -> PlanItem {
    PlanItem { template: BREAK.into(), at: at.into(), minutes: 30, ..Default::default() }
}

fn observed(id: &str, due: Option<&str>, priority: Priority) -> Event {
    Event::Observed { request: id.into(), manager: "boss".into(), subject: format!("About {id}"), task: "file.write".into(), at: "2026-11-01T09:00".into(), due: due.map(String::from), priority }
}

struct Fix {
    persona: Persona,
    ties: BTreeMap<String, f64>,
    started: BTreeSet<(String, String)>,
    ctx: Context<'static>,
}

fn fix(keep: &[&str]) -> Fix {
    Fix { persona: persona(), ties: ties(), started: BTreeSet::new(), ctx: ctx(templates(keep)) }
}

const ALL: [&str; 4] = ["notepad_write_note", "outlook_send_mail", "outlook_read_mail", "chat_direct_message"];

fn situation<'a>(f: &'a Fix, now: &str, journal: Option<&'a persona::State>) -> Situation<'a> {
    Situation {
        persona: &f.persona,
        date: d(),
        now: now.into(),
        journal,
        contacts: None,
        ties: &f.ties,
        boss: Some("boss".into()),
        inbox: None,
        chat: None,
        since_ms: d().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis(),
        started: &f.started,
        used: Used::default(),
        social: false,
        ctx: &f.ctx,
    }
}

fn ats(items: &[PlanItem]) -> Vec<(String, String)> {
    items.iter().map(|i| (i.at.clone(), if i.request.is_empty() { i.template.clone() } else { i.request.clone() })).collect()
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

#[test]
fn activation_values() {
    for on in ["1", "on", "TRUE", " continuous "] {
        assert!(mode(on).unwrap(), "{on}");
    }
    for off in ["", "0", "off", "false", "frozen"] {
        assert!(!mode(off).unwrap(), "{off}");
    }
    assert!(mode("maybe").is_err());
}

#[test]
fn frozen_day_input_payload_is_unchanged() {
    let plan = DayPlan { persona: "aberg".into(), date: "2026-11-02".into(), items: vec![] };
    let frozen = DayInput { plan, clock: Clock::Compressed, utc_offset_s: 0, heartbeat_s: 300, retry_s: 30, canary: false, clocks_jumped: false, continuous: false };
    let text = serde_json::to_string(&frozen).unwrap();
    assert!(!text.contains("continuous"), "{text}");
    assert_eq!(serde_json::from_str::<DayInput>(&text).unwrap(), frozen);
    let on = DayInput { continuous: true, ..frozen };
    assert!(serde_json::to_string(&on).unwrap().contains("\"continuous\":true"));
}

#[test]
fn memory_drops_closed_work_and_waits_for_suspended_work() {
    let f = fix(&ALL);
    let j = replay(&[
        observed("r1", None, Priority::Normal),
        Event::Fulfilled { request: "r1".into(), at: "2026-11-01T15:00".into(), evidence: "file checked".into() },
        observed("r2", None, Priority::Normal),
        Event::Suspended { request: "r2".into(), at: "2026-11-02T08:30".into(), reason: "waiting for figures".into(), until: Some("2026-11-02T14:00".into()) },
        observed("r3", None, Priority::Normal),
        Event::Suspended { request: "r3".into(), at: "2026-11-02T08:30".into(), reason: "boss away".into(), until: Some("2026-11-03T09:00".into()) },
        observed("r6", None, Priority::Normal),
        Event::Abandoned { request: "r6".into(), at: "2026-11-01T16:00".into(), reason: "not needed".into() },
    ])
    .unwrap();
    let plan = vec![note("09:00", ""), note("10:00", "r1"), note("11:00", "r2"), note("12:00", "r3"), note("13:00", "r6")];
    let (items, changes, _) = revise(&situation(&f, "09:00", Some(&j)), &plan, None).unwrap();
    assert_eq!(ats(&items), pairs(&[("09:00", "notepad_write_note"), ("14:00", "r2")]));
    let drops = changes.iter().filter(|c| matches!(c, Change::Drop { .. })).count();
    assert_eq!(drops, 3, "{changes:?}");
    assert!(changes.contains(&Change::Move { from: "11:00".into(), to: "14:00".into(), template: "notepad_write_note".into(), why: "request r2 suspended until 14:00".into() }));
}

#[test]
fn overdue_and_urgent_work_runs_first_but_pinned_items_stay() {
    let mut f = fix(&ALL);
    let j = replay(&[observed("late", Some("2026-11-01T17:00"), Priority::Normal), observed("hot", None, Priority::Urgent), observed("calm", None, Priority::Low)]).unwrap();
    let plan = vec![send("09:00", "bob"), brk("10:00"), note("11:00", "calm"), note("13:00", "hot"), note("15:00", "late")];
    let (items, changes, _) = revise(&situation(&f, "09:00", Some(&j)), &plan, None).unwrap();
    // overdue first, then urgent, ahead of the slot they land on (the second one minute on: one slot per time and
    // template); the break and low-priority work keep their times
    assert_eq!(ats(&items), pairs(&[("09:00", "late"), ("09:00", "outlook_send_mail"), ("09:01", "hot"), ("10:00", "break"), ("11:00", "calm")]));
    assert_eq!(changes.len(), MOVES_PER_REVISION);

    // an item already started is never moved (the never-twice guard keys on its time)
    f.started.insert(("15:00".into(), "notepad_write_note".into()));
    let (items, _, _) = revise(&situation(&f, "09:00", Some(&j)), &plan, None).unwrap();
    assert!(items.iter().any(|i| i.request == "late" && i.at == "15:00"), "{:?}", ats(&items));
}

#[test]
fn promotion_never_duplicates_a_slot_identity() {
    let f = fix(&ALL);
    let j = replay(&[observed("hot", None, Priority::Urgent)]).unwrap();
    // the current item has the same template: (09:00, notepad_write_note) stays one slot, the work runs right after
    let plan = vec![note("09:00", ""), note("13:00", "hot")];
    let (items, changes, _) = revise(&situation(&f, "09:00", Some(&j)), &plan, None).unwrap();
    assert_eq!(ats(&items), pairs(&[("09:00", "notepad_write_note"), ("09:01", "hot")]));
    assert_eq!(changes.len(), 1);
    // and never into a break
    let plan = vec![note("09:00", ""), PlanItem { minutes: 1, ..brk("09:01") }, note("13:00", "hot")];
    let (items, _, _) = revise(&situation(&f, "09:00", Some(&j)), &plan, None).unwrap();
    assert_eq!(items[2].at, "09:02");
}

#[test]
fn incoming_mail_and_chat_reprioritise_and_retire_stale_reads() {
    let f = fix(&ALL);
    let today = d().and_hms_opt(8, 40, 0).unwrap().and_utc().timestamp_millis();
    let mail = |sender: &str, subject: &str, read: bool| Message { sender: format!("{sender}@ludius.test"), subject: subject.into(), cls: "IPM.Note".into(), delivery_ms: today, read, ..Default::default() };
    let inbox = vec![mail("cara", "agenda", false), mail("bob", "old news", true)];
    let chat = vec![Post { id: "p1".into(), sender: "bob".into(), message: "got a minute?".into(), at: today, channel: String::new() }];
    let plan = vec![note("09:00", ""), read("10:00", "bob", "old news"), send("11:00", "cara"), send("14:00", "bob")];
    let mut s = situation(&f, "09:00", None);
    s.inbox = Some(&inbox);
    s.chat = Some(&chat);
    let (items, changes, _) = revise(&s, &plan, None).unwrap();
    // bob (closer tie) first, then cara; the read of bob's already read mail is dropped
    assert_eq!(ats(&items).iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(), ["09:00", "09:00", "09:01"]);
    assert_eq!(items[0].value("to").unwrap(), "bob@ludius.test");
    assert_eq!(items[2].value("to").unwrap(), "cara@ludius.test");
    assert!(changes.iter().any(|c| matches!(c, Change::Drop { why, .. } if why.contains("read meanwhile"))), "{changes:?}");

    // unknown inbox and chat: nothing they would drive changes
    let (items, changes, _) = revise(&situation(&f, "09:00", None), &plan, None).unwrap();
    assert_eq!(ats(&items), ats(&plan));
    assert!(changes.is_empty());
}

#[test]
fn unknown_journal_changes_nothing() {
    let f = fix(&ALL);
    let plan = vec![note("09:00", ""), note("10:00", "r1"), brk("12:00")];
    let (items, changes, notes) = revise(&situation(&f, "09:00", None), &plan, None).unwrap();
    assert_eq!(items, plan);
    assert!(changes.is_empty() && notes.is_empty());
}

fn writer<'r>(out: &'r [(&'r str, &'r str)], calls: &'r Cell<usize>) -> Write<'r> {
    Box::new(move |_, _| {
        calls.set(calls.get() + 1);
        Ok(out.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    })
}

#[test]
fn self_initiated_status_note_has_code_fixed_recipient_and_time() {
    let f = fix(&ALL);
    let j = replay(&[observed("late", Some("2026-11-01T17:00"), Priority::Normal)]).unwrap();
    let calls = Cell::new(0);
    // the writer tries to pick its own recipient: only content parameters are kept
    let w = writer(&[("message", "the lund figures are half done, you get them by three"), ("to", "eve@elsewhere.example")], &calls);
    let plan = vec![note("09:00", ""), note("09:20", "")];
    let (items, changes, notes) = revise(&situation(&f, "09:00", Some(&j)), &plan, Some(&w)).unwrap();
    assert_eq!(calls.get(), 1);
    let new = items.iter().find(|i| i.template == "chat_direct_message").unwrap_or_else(|| panic!("{notes:?}"));
    assert_eq!(new.value("to").unwrap(), "boss@ludius.test");
    assert_eq!(new.value("to_name").unwrap(), "Bea Oss");
    assert_eq!(new.at, "09:35", "first free time at least the slot gap from 09:20");
    assert!(changes.iter().any(|c| matches!(c, Change::Insert { initiative: true, .. })));
}

#[test]
fn self_initiated_work_falls_back_to_mail_and_is_validated() {
    let mut f = fix(&["notepad_write_note", "outlook_send_attachment", "outlook_send_mail"]);
    let j = replay(&[observed("hot", None, Priority::High)]).unwrap();
    let calls = Cell::new(0);
    let w = writer(&[("subject", "Status on the report"), ("body", "Halfway there, done by Thursday.")], &calls);
    let plan = vec![note("09:00", "")];
    let (items, _, notes) = revise(&situation(&f, "09:00", Some(&j)), &plan, Some(&w)).unwrap();
    assert!(items.iter().any(|i| i.template == "outlook_send_mail" && i.value("to").unwrap() == "boss@ludius.test"), "{notes:?}");

    // a recipient the validator rejects (not a colleague) is never inserted
    f.ctx.colleagues.remove("boss");
    let (items, changes, notes) = revise(&situation(&f, "09:00", Some(&j)), &plan, Some(&w)).unwrap();
    assert_eq!(items, plan);
    assert!(changes.is_empty());
    assert!(notes.iter().any(|n| n.contains("rejected")), "{notes:?}");
}

#[test]
fn idle_persona_asks_closest_colleague_only_when_social() {
    let f = fix(&ALL);
    let calls = Cell::new(0);
    let w = writer(&[("message", "who handles october freight bookings?")], &calls);
    let plan = vec![note("09:00", ""), note("15:00", "")];
    let (items, _, _) = revise(&situation(&f, "09:00", None), &plan, Some(&w)).unwrap();
    assert_eq!(items, plan, "not social: no question");
    let mut s = situation(&f, "09:00", None);
    s.social = true;
    let (items, _, _) = revise(&s, &plan, Some(&w)).unwrap();
    let missing = writer(&[("message", "could you send me the october freight sheet by noon")], &calls);
    let (rejected, _, _) = revise(&s, &plan, Some(&missing)).unwrap();
    assert_eq!(rejected, plan, "the story alone cannot establish that Bob has a sheet");
    let new = items.iter().find(|i| i.template == "chat_direct_message").unwrap();
    assert_eq!(new.value("to").unwrap(), "bob@ludius.test", "strongest tie that is not the manager");
    s.used.initiated = 1;
    let (items, _, _) = revise(&s, &plan, Some(&w)).unwrap();
    assert_eq!(items, plan, "avoid a second discretionary question on the same day");
}

#[test]
fn initiative_budget_and_cap() {
    let f = fix(&ALL);
    let j = replay(&[observed("late", Some("2026-11-01T17:00"), Priority::Normal)]).unwrap();
    let calls = Cell::new(0);
    let w = writer(&[("message", "status: half done")], &calls);
    let mut s = situation(&f, "09:00", Some(&j));
    s.used = Used { revisions: 3, inserted: 2, initiated: INITIATIVE_PER_DAY };
    let (_, changes, notes) = revise(&s, &[note("09:00", "")], Some(&w)).unwrap();
    assert_eq!(calls.get(), 0);
    assert!(changes.is_empty() && notes.iter().any(|n| n.contains("budget")));

    let capped: Write = Box::new(|_, _| Err(CapReached("llm budget".into()).into()));
    let err = revise(&situation(&f, "09:00", Some(&j)), &[note("09:00", "")], Some(&capped)).unwrap_err();
    assert!(err.is::<CapReached>());

    let failing: Write = Box::new(|_, _| anyhow::bail!("model said no"));
    let (items, _, notes) = revise(&situation(&f, "09:00", Some(&j)), &[note("09:00", "")], Some(&failing)).unwrap();
    assert_eq!(items.len(), 1);
    assert!(notes.iter().any(|n| n.contains("writer failed")));
}

#[test]
fn budget_is_counted_from_ground_truth_and_retries_get_the_same_revision() {
    let log = crate::day::tests::log("agenda-used");
    let items = vec![note("09:00", "")];
    let k = key("09:00", &items).unwrap();
    assert_eq!(used(&log.path, &k).unwrap(), (Used::default(), None));
    let insert = Change::Insert { at: "09:45".into(), template: "chat_direct_message".into(), why: "w".into(), initiative: true };
    log.write(json!({"event": EVENT, "key": k, "items": items, "changes": [insert]})).unwrap();
    log.write(json!({"event": EVENT, "key": "other", "items": [], "changes": []})).unwrap();
    let (u, again) = used(&log.path, &k).unwrap();
    assert_eq!(u, Used { revisions: 2, inserted: 1, initiated: 1 });
    assert_eq!(again, Some(items.clone()));
    assert_ne!(key("09:00", &[note("09:15", "")]).unwrap(), k);
}

#[test]
fn requeue_rebuilds_slots_with_interrupts() {
    let mut interrupt = note("11:10", "");
    interrupt.interrupt = true;
    let plan = DayPlan { persona: "aberg".into(), date: "2026-11-02".into(), items: vec![note("09:00", ""), note("11:00", ""), interrupt.clone(), note("13:00", "")] };
    let mut queue = crate::day::slots(&plan);
    let rest = remaining(&queue[1..]);
    assert_eq!(rest.iter().map(|i| i.at.as_str()).collect::<Vec<_>>(), ["11:00", "11:10", "13:00"]);
    // 13:00 promoted to 11:00 ahead of the planned 11:00 item: the interrupt stays in the 11:00 window
    let mut promoted = note("13:00", "");
    promoted.at = "11:00".into();
    promoted.template = "outlook_send_mail".into();
    requeue(&mut queue, 1, vec![promoted.clone(), note("11:00", ""), interrupt]);
    let got: Vec<(String, String, usize)> = queue.iter().map(|(i, x)| (i.at.clone(), i.template.clone(), x.len())).collect();
    assert_eq!(got[0].0, "09:00");
    assert_eq!(got[1], ("11:00".into(), "outlook_send_mail".into(), 0));
    assert_eq!(got[2], ("11:00".into(), "notepad_write_note".into(), 1));
}

#[test]
fn ties_rank_manager_team_and_recent_sends() {
    let n: Narrative = serde_yaml::from_str(
        "{company: Acme, city: Delft, summary: s, projects: [], events: [], \
         people: [{name: Anna Berg, role: Clerk, department: Ops, user: aberg, manager: boss}, {name: Bea Oss, role: Lead, department: Ops, user: boss, manager: ''}, \
                  {name: Bob Lind, role: Clerk, department: Ops, user: bob, manager: boss}, {name: Cara Holm, role: Clerk, department: Ops, user: cara, manager: boss}], \
         accounts: [aberg, boss, bob, cara], channels: {freight: [aberg, bob]}}",
    )
    .unwrap();
    let t = super::ties(&n, "aberg", &["cara".into(), "cara".into(), "cara".into()], &Policy::default());
    assert_eq!(t["boss"], 3.0);
    assert_eq!(t["bob"], 1.0);
    assert_eq!(t["cara"], 0.5 + 0.75);
    assert!(!t.contains_key("aberg"));
    // a manager without an account is no tie (nothing to reach them with)
    let mut n = n;
    n.accounts.retain(|a| a != "boss");
    assert!(!super::ties(&n, "aberg", &[], &Policy::default()).contains_key("boss"));
}

#[test]
fn follow_up_needs_known_inbox_and_is_reserved_once() {
    let f = fix(&ALL);
    let mut contacts = Contacts::default();
    let mut sent = json!({"event":"item_end","template":"outlook_send_mail","status":"unknown",
        "params":{"to":"bob@ludius.test","subject":"Packing list","body":"Can you confirm the quantities?"}});
    contacts.observe(&sent, 2, &Policy::default());
    assert!(contacts.questions.is_empty());
    sent["status"] = json!("done");
    contacts.observe(&sent, 2, &Policy::default());
    let calls = Cell::new(0);
    let w = writer(&[("subject", "Warehouse update"), ("body", "Any news on the quantities for next week?")], &calls);
    let plan = [note("09:00", "")];
    let mut s = situation(&f, "09:00", None);
    s.contacts = Some(&contacts);
    revise(&s, &plan, Some(&w)).unwrap();
    assert_eq!(calls.get(), 0);
    s.inbox = Some(&[]);
    let (items, changes, notes) = revise(&s, &plan, Some(&w)).unwrap();
    assert!(items.iter().any(|i| i.template == "outlook_send_mail" && i.value("to").unwrap() == "bob@ludius.test"), "{notes:?}");
    let answer = Message { sender: "bob@ludius.test".into(), subject: "Packing list".into(), ..Default::default() };
    assert_eq!(contacts.answered(&[answer]).len(), 1);
    contacts.observe(&json!({"event": EVENT, "changes": changes}), 1, &Policy::default());
    let mut again = situation(&f, "10:00", None);
    again.contacts = Some(&contacts);
    again.inbox = Some(&[]);
    revise(&again, &plan, Some(&w)).unwrap();
    assert_eq!(calls.get(), 1);
}

#[test]
fn verified_chat_question_pauses_optional_asks_until_the_next_incoming_turn() {
    let f = fix(&ALL);
    let mut c = Contacts::default();
    let mut it = PlanItem { at:"11:00".into(), template:"chat_direct_message".into(), ..Default::default() };
    it.params.insert("to".into(), "bob@ludius.test".into());
    it.params.insert("message".into(), "Which supplier?".into());
    let sent = json!({"event":"item_end","template":"chat_direct_message","status":"done","params":{"to":"bob@ludius.test","message":"Is the order ready?"}});
    c.observe(&sent, 1, &Policy::default());
    let revise_for = |c: &Contacts, it: &PlanItem| {
        let mut s = situation(&f, "10:00", None);
        s.contacts = Some(c);
        revise(&s, std::slice::from_ref(it), None).unwrap().0.len()
    };
    assert_eq!(revise_for(&c,&it),0);
    it.request = "manager".into();
    assert_eq!(revise_for(&c,&it),1);
    it.request.clear();
    for ok in [false,true] {
        c.observe(&json!({"event":"chat_read_check","sender":"bob","ok":ok}),0,&Policy::default());
        assert_eq!(revise_for(&c,&it),usize::from(ok));
    }
}
