use std::cell::RefCell;

use super::*;
use crate::requests::*;
use crate::decisions::{Decision, Options};
use crate::planner::PlanItem;
use chrono::Duration;
use serde_json::{Value, json};

const BODY: &str = "Hi Anna,\ncan you mail me the lund accruals with the totals?\nThanks, Marcus";

fn story() -> Narrative {
    let p = |name: &str, role: &str, dep: &str, user: &str, manager: &str| json!({"name": name, "role": role, "department": dep, "user": user, "manager": manager});
    serde_json::from_value(json!({
        "company": "Harbourline", "city": "Rotterdam", "summary": "s", "projects": ["q4 close"], "events": [],
        "people": [p("Marcus Vellinga", "Managing director", "Executive", "mvellinga", ""), p("Anna Berg", "Finance controller", "Finance", "aberg", "mvellinga"),
                   p("Priya Nanda", "IT administrator", "IT", "pnanda", "mvellinga"), p("Lars Nord", "IT administrator", "IT", "lnord", "aberg")]
    }))
    .unwrap()
}

fn persona(name: &str, user: &str, role: &str, dep: &str) -> Persona {
    serde_json::from_value(json!({"name": name, "user": user, "role": role, "department": dep})).unwrap()
}

fn personas() -> Vec<Persona> {
    vec![persona("Anna Berg", "aberg", "Finance controller", "Finance"), persona("Lars Nord", "lnord", "IT administrator", "IT")]
}

fn ask() -> Value {
    json!({"to": "aberg", "task": "notepad_write_note", "subject": "lund accruals note", "body": BODY, "file_name": "lund accruals q4", "include": ["totals"]})
}

fn asks(xs: Vec<Value>) -> Asks {
    serde_json::from_value(json!({ "requests": xs })).unwrap()
}

/// No Decider: a valid request stands as the manager wrote it.
fn silent(_: &Value, _: &Options) -> Result<Decision> {
    anyhow::bail!("no Decider in this test")
}

fn thu() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, 29).unwrap()
}

fn setup(name: &str) -> (World, BTreeMap<String, Template>) {
    crate::day::tests::log(name);
    let root = std::env::temp_dir().join(format!("ludius-requests-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    (World::new(&root), crate::planner::templates().unwrap())
}

type Sent = RefCell<Vec<Vec<String>>>;

fn run(world: &World, templates: &BTreeMap<String, Template>, answer: Option<Asks>, date: NaiveDate, inbox: Vec<Message>, policy: &Policy, sent: &Sent) -> Day {
    let mut answer = answer;
    let send = |a: &str, b: &str, c: &str, d: &str, e: &str, f: &str, g: &str| {
        sent.borrow_mut().push([a, b, c, d, e, f, g].map(String::from).to_vec());
        true
    };
    let n = story();
    let boss = n.people[0].clone();
    let briefs = BTreeMap::from([("aberg".to_string(), "- nothing".to_string())]);
    let inbox = BTreeMap::from([("aberg".to_string(), Some(inbox))]);
    ensure(&mut |_| answer.take().ok_or_else(|| anyhow::anyhow!("no answer left")), &mut silent, &send, world, &n, &briefs, &personas(), templates, policy, date, &boss, &inbox).unwrap()
}

#[test]
fn manager_can_correct_a_rejected_request_once() {
    let (w, ts) = setup("correction");
    let n = story();
    let mut calls = 0;
    let mut llm = |prompt: &str| {
        calls += 1;
        let mut bad = ask();
        bad["subject"] = "".into();
        if calls == 1 { return Ok(asks(vec![bad])); }
        assert!(prompt.contains("subject: one ASCII line"));
        Ok(asks(vec![bad, ask(), ask()]))
    };
    let day = plan(&mut llm, &mut silent, &w, &n, &BTreeMap::new(), &personas(), &ts, &Policy::default(), thu(), &n.people[0],
        &BTreeMap::from([("aberg".into(), Some(vec![]))])).unwrap();
    assert_eq!(calls, 2);
    assert_eq!(day.requests.len(), 1);
    assert_eq!(day.requests[0].subject, "lund accruals note");
}

#[test]
fn org_chart_managers() {
    let n = story();
    assert_eq!(manager_of(&n, "aberg").unwrap(), n.people[0]);
    assert_eq!(manager_of(&n, "lnord").unwrap().user, "aberg");
    assert!(manager_of(&n, "mvellinga").unwrap_err().contains("no manager"));
}

#[test]
fn requests_are_validated_sent_once_and_capped() {
    let (w, ts) = setup("capped");
    let (sent, policy) = (Sent::default(), Policy::default());
    let with = |k: &str, v: Value| {
        let mut a = ask();
        a[k] = v;
        a
    };
    let bad = vec![with("to", "lnord".into()), with("body", "Hi, totals?".into()), with("include", json!(["budget"])), with("task", "edge_web_lookup".into()), with("subject", "RE: lund".into())];
    let day = run(&w, &ts, Some(asks([bad, vec![ask(), with("subject", "second today".into())]].concat())), thu(), vec![], &policy, &sent);
    assert_eq!(day.requests.iter().map(|r| (r.subject.as_str(), r.status.as_deref())).collect::<Vec<_>>(), [("lund accruals note", Some("sent"))]);
    assert_eq!(day.rejects.len(), 6, "{:?}", day.rejects);
    assert!(day.rejects[5].contains("not a report with requests left"));
    assert_eq!(sent.borrow()[0][..5], [addr("mvellinga"), "Marcus Vellinga".into(), addr("aberg"), "Anna Berg".into(), "lund accruals note".into()]);
    assert_eq!(run(&w, &ts, None, thu(), vec![], &policy, &sent).requests, day.requests);
    assert_eq!(sent.borrow().len(), 1);
    assert_eq!(run(&w, &ts, None, NaiveDate::from_ymd_opt(2026, 10, 31).unwrap(), vec![], &policy, &sent).rejects, ["no request: weekend"]);
    let dir = w.root.join("world").join("requests");
    let text = std::fs::read_to_string(dir.join("2026-10-29-mvellinga.yaml")).unwrap();
    for d in [27, 28] {
        std::fs::write(dir.join(format!("2026-10-{d}-mvellinga.yaml")), text.replace("10-29", &format!("10-{d}"))).unwrap();
    }
    assert_eq!(run(&w, &ts, None, NaiveDate::from_ymd_opt(2026, 10, 30).unwrap(), vec![], &policy, &sent).rejects, ["no request: weekly budget used"]);
    let dup = Message { sender: "x".into(), subject: "Lund accruals note".into(), ..Default::default() };
    let next = run(&w, &ts, Some(asks(vec![ask()])), thu() + Duration::days(7), vec![dup], &policy, &sent);
    assert!(next.rejects[0].contains("already in aberg's Inbox"), "{:?}", next.rejects);
    let a: Ask = serde_json::from_value(with("heading", "x".into())).unwrap();
    let reserved = Policy { reserved_paths: vec!["aberg@".into()], ..Default::default() };
    let all = BTreeMap::from([("aberg".to_string(), ts.clone())]);
    let why = problem(&a, &BTreeMap::from([("aberg".into(), 1)]), &all, &BTreeMap::new(), &story().people[0], &reserved, &BTreeMap::from([("aberg".into(), Some(BTreeSet::new()))]));
    assert_eq!(why.unwrap(), format!("{} is scenario-reserved", addr("aberg")));
}

#[test]
fn a_recorded_request_is_checked_against_todays_policy() {
    let (w, ts) = setup("policy");
    let n = story();
    let planned = plan(&mut |_| Ok(asks(vec![ask()])), &mut silent, &w, &n, &BTreeMap::new(), &personas(), &ts, &Policy::default(), thu(), &n.people[0], &BTreeMap::from([("aberg".into(), Some(vec![]))])).unwrap();
    dump(&dir(&w.root).join("2026-10-29-mvellinga.yaml"), &planned, true).unwrap();
    let sent = Sent::default();
    let reserved = Policy { reserved_paths: vec!["aberg@".into()], ..Default::default() };
    let day = run(&w, &ts, None, thu(), vec![], &reserved, &sent);
    assert!(sent.borrow().is_empty() && day.requests[0].status.as_deref() == Some("rejected"));
    assert!(day.rejects.last().unwrap().contains("scenario-reserved"));
}

#[test]
fn persona_maps_a_request_fail_closed() {
    let (w, ts) = setup("map");
    let n = story();
    let boss = n.people[0].clone();
    let msgid = run(&w, &ts, Some(asks(vec![ask()])), thu(), vec![], &Policy::default(), &Sent::default()).requests[0].msgid.clone();
    let at = NaiveDate::from_ymd_opt(2026, 9, 28).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis();
    let m = Message { sender: addr("mvellinga"), delivery_ms: at, body: BODY.into(), cls: "IPM.Note".into(), subject: "lund accruals note".into(), msgid: msgid.clone(), ..Default::default() };
    let seed = Message { subject: "seeded".into(), msgid: "<s1@x>".into(), ..m.clone() };
    let anna = &personas()[0];
    // Eligibility follows the recorded request date, even with an offset mail server.
    for day in [thu() - Duration::days(1), thu() + Duration::days(8)] {
        assert!(pending(&w, "aberg", &boss, Some(std::slice::from_ref(&m)), &Policy::default(), day).unwrap().is_empty());
    }
    assert_eq!(pending(&w, "aberg", &boss, Some(&[m.clone(), seed]), &Policy::default(), thu()).unwrap(), std::slice::from_ref(&m));
    let quiet = Policy { reserved_subjects: vec!["lund accruals note".into()], ..Default::default() };
    assert!(pending(&w, "aberg", &boss, Some(std::slice::from_ref(&m)), &quiet, thu()).unwrap().is_empty());
    let book = BTreeMap::from([("aberg".to_string(), "Anna Berg".to_string())]);
    let calls = RefCell::new(0);
    let mut llm = |_: &str| -> Result<Item> {
        *calls.borrow_mut() += 1;
        Ok(serde_json::from_value(json!({"at": "09:30", "params": {"file_name": "lund accruals q4", "body": "lund totals\n12 400 booked"}, "context": "c"}))?)
    };
    let decider = |choice: &'static str, p: f64| {
        move |_: &Value, o: &Options| -> Result<Decision> {
            assert!(o.iter().any(|(k, _)| k == "none"));
            Ok(Decision { choice: choice.into(), probabilities: [(choice.to_string(), p)].into(), ..Default::default() })
        }
    };
    let (mut items, notes) = candidates(&mut llm, &mut decider("notepad_write_note", 0.9), &w, anna, &boss, std::slice::from_ref(&m), &ts, thu(), &book).unwrap();
    assert_eq!(items.iter().map(|i| (i.template.as_str(), i.request.as_str())).collect::<Vec<_>>(), [("notepad_write_note", msgid.as_str())]);
    assert!(notes.is_empty());
    assert_eq!(planned(&items[0], &ts, &w.root), None);
    let own = |at: &str, f: &str, b: &str| PlanItem { template: "notepad_write_note".into(), at: at.into(), params: [("file_name".to_string(), f.to_string()), ("body".to_string(), b.to_string())].into_iter().collect(), ..Default::default() };
    let mine = [own("09:00", "a", "Totals"), own("10:00", "b", "sums")];
    assert_eq!(duplicates(&mine, &items[0], &w.root).unwrap(), mine[..1]);
    items[0].params.insert("body".into(), "lund sums".into());
    assert!(planned(&items[0], &ts, &w.root).unwrap().starts_with("content lacks") && planned(&items[0], &ts, &w.root).unwrap().contains("totals"));
    items[0].params.insert("file_name".into(), "other".into());
    assert!(planned(&items[0], &ts, &w.root).unwrap().starts_with("content lacks"), "the persona names the file");
    for (choice, p) in [("none", 0.9), ("notepad_write_note", 0.4)] {
        assert!(candidates(&mut llm, &mut decider(choice, p), &w, anna, &boss, std::slice::from_ref(&m), &ts, thu(), &book).unwrap().0.is_empty());
        assert!(pending(&w, "aberg", &boss, Some(std::slice::from_ref(&m)), &Policy::default(), thu()).unwrap().is_empty());
        std::fs::remove_file(dir(&w.root).join("seen-aberg.yaml")).unwrap();
    }
    assert_eq!(*calls.borrow(), 1);
    // the write's file goes back to the manager after its budget, read first before it
    let back = deliver(&items[0], &boss, Some(std::slice::from_ref(&m)), &ts, &[]).unwrap();
    assert_eq!((back.params["to"].as_str(), back.params["file_name"].as_str(), back.request.as_str()), (addr("mvellinga").as_str(), "other.txt", msgid.as_str()));
    let read = read_first(&items[0], Some(&[m]), &ts, &[own("09:25", "x", "y")]).unwrap();
    assert_eq!((read.at.as_str(), read.params["subject"].as_str()), ("09:24", "lund accruals note"));
}

#[test]
fn suspended_open_commitment_replans_later_with_same_identity_and_parameters() {
    use crate::persona::{self, Event, Priority};

    let (w, ts) = setup("resume-suspended");
    let n = story();
    let boss = n.people[0].clone();
    let anna = &personas()[0];
    let sent_day = thu();
    let next = sent_day + Duration::days(1);
    let req = |msgid: &str, subject: &str| Request {
        to: "aberg".into(),
        task: "notepad_write_note".into(),
        subject: subject.into(),
        body: BODY.into(),
        file_name: String::new(),
        include: vec!["totals".into()],
        colleague: String::new(),
        manager: "mvellinga".into(),
        msgid: msgid.into(),
        status: Some("sent".into()),
    };
    let day = Day {
        manager: "mvellinga".into(),
        date: "2026-10-29".into(),
        requests: vec![req("<open@x>", "open totals note"), req("<done@x>", "done totals note"), req("<gone@x>", "gone totals note")],
        rejects: vec![],
    };
    dump(&dir(&w.root).join("2026-10-29-mvellinga.yaml"), &day, true).unwrap();

    let prior = PlanItem {
        template: "notepad_write_note".into(),
        at: "09:30".into(),
        request: "<open@x>".into(),
        params: [("file_name".to_string(), "lund accruals q4".to_string()), ("body".to_string(), "lund totals\n- 12 400".to_string())].into_iter().collect(),
        context: "The manager asked for the totals.".into(),
        ..Default::default()
    };
    crate::planner::dump(&w.plan_path("aberg", "2026-10-29"), &crate::planner::DayPlan { persona: "aberg".into(), date: "2026-10-29".into(), items: vec![prior.clone()] }, true).unwrap();

    let log = w.day_log("aberg", "2026-10-29");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(log, "{\"event\":\"day_start\"}\n{\"event\":\"day_end\"}\n").unwrap();

    let at = sent_day.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis();
    let mail = |msgid: &str, subject: &str| Message {
        sender: addr("mvellinga"), delivery_ms: at, body: BODY.into(), cls: "IPM.Note".into(),
        subject: subject.into(), msgid: msgid.into(), ..Default::default()
    };
    let (m_open, m_done, m_gone) = (mail("<open@x>", "open totals note"), mail("<done@x>", "done totals note"), mail("<gone@x>", "gone totals note"));
    let observed = |id: &str, subject: &str, task: &str| Event::Observed {
        request: id.into(), manager: "mvellinga".into(), subject: subject.into(), task: task.into(),
        at: "2026-10-29T09:00".into(), due: None, priority: Priority::Normal,
    };
    persona::record(&w.root, "aberg", observed("<open@x>", "open totals note", "notepad_write_note")).unwrap();
    persona::record(&w.root, "aberg", Event::Started { request: "<open@x>".into(), attempt: "2026-10-29T09:30:notepad_write_note".into(), at: "2026-10-29T09:30".into() }).unwrap();
    persona::record(&w.root, "aberg", Event::Suspended { request: "<open@x>".into(), at: "2026-10-29T09:35".into(), reason: "temporary failure".into(), until: None }).unwrap();
    persona::record(&w.root, "aberg", observed("<done@x>", "done totals note", "notepad_write_note")).unwrap();
    persona::record(&w.root, "aberg", Event::Fulfilled { request: "<done@x>".into(), at: "2026-10-29T09:40".into(), evidence: "file checked".into() }).unwrap();
    persona::record(&w.root, "aberg", observed("<gone@x>", "gone totals note", "notepad_write_note")).unwrap();
    persona::record(&w.root, "aberg", Event::Abandoned { request: "<gone@x>".into(), at: "2026-10-29T09:45".into(), reason: "rejected".into() }).unwrap();

    let inbox = vec![m_open.clone(), m_done, m_gone];
    let got = pending(&w, "aberg", &boss, Some(&inbox), &Policy::default(), next).unwrap();
    assert_eq!(got, [m_open.clone()], "only the suspended open commitment is eligible again");

    let calls = RefCell::new(0);
    let mut llm = |_: &str| -> Result<Item> {
        *calls.borrow_mut() += 1;
        anyhow::bail!("suspended request must reuse its previous mapping")
    };
    let mut decider = |_: &Value, _: &Options| -> Result<Decision> {
        anyhow::bail!("suspended request must reuse its previous template")
    };
    let book = BTreeMap::from([("aberg".to_string(), "Anna Berg".to_string())]);
    let (items, notes) = candidates(&mut llm, &mut decider, &w, anna, &boss, &got, &ts, next, &book).unwrap();
    assert_eq!(*calls.borrow(), 0);
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(items, [prior], "identity, template and parameters stay the same");
    assert_eq!(items[0].request, "<open@x>");

    persona::record(&w.root, "aberg", Event::Fulfilled { request: "<open@x>".into(), at: "2026-10-30T09:30".into(), evidence: "file checked".into() }).unwrap();
    assert!(pending(&w, "aberg", &boss, Some(&[m_open]), &Policy::default(), next).unwrap().is_empty());
}

#[test]
fn a_request_offers_only_tasks_its_mail_can_fill() {
    let (_w, ts) = setup("requestable");
    let sends: Vec<String> = requestable(&ts).into_iter().filter(|(_, t)| t.cap() == "mail.send").map(|(k, _)| k).collect();
    assert_eq!(sends, ["outlook_send_mail"], "no own file, no Cc");
    assert!(requestable(&ts).contains_key("word_short_document"));
}

#[test]
fn include_may_be_one_comma_separated_string() {
    let mut a = ask();
    a["include"] = json!("delivery list, service review filing");
    let a: Ask = serde_json::from_value(a).unwrap();
    assert_eq!(a.include, ["delivery list", "service review filing"]);
}

#[test]
fn a_mapped_mail_gets_its_address_and_name_and_one_correction() {
    let (w, ts) = setup("map-mail");
    let n = story();
    let boss = n.people[0].clone();
    let r = Request {
        to: "aberg".into(), task: "outlook_send_mail".into(), subject: "lund totals".into(), body: "Hi Anna, can you send Priya the lund totals today?".into(),
        file_name: String::new(), include: vec!["totals".into()], colleague: "pnanda".into(), manager: boss.user.clone(), msgid: "<mail@x>".into(), status: Some("sent".into()),
    };
    dump(&dir(&w.root).join("2026-10-29-mvellinga.yaml"), &Day { manager: boss.user.clone(), date: iso(thu()), requests: vec![r.clone()], rejects: vec![] }, true).unwrap();
    let m = Message { sender: addr("mvellinga"), body: r.body.clone(), subject: r.subject.clone(), msgid: r.msgid.clone(), ..Default::default() };
    let mut decide = |_: &Value, _: &Options| -> Result<Decision> {
        Ok(Decision { choice: "outlook_send_mail".into(), probabilities: [("outlook_send_mail".to_string(), 0.55)].into(), ..Default::default() })
    };
    let mut go = |bodies: [&str; 2]| {
        let mut prompts: Vec<String> = vec![];
        let mut llm = |p: &str| -> Result<Item> {
            let body = bodies[prompts.len().min(1)];
            prompts.push(p.into());
            Ok(serde_json::from_value(json!({"at": "09:30", "params": {"to": format!("Priya Nanda <{}>", addr("pnanda")), "subject": "lund", "body": body}, "context": "c"}))?)
        };
        let got = candidates(&mut llm, &mut decide, &w, &personas()[0], &boss, std::slice::from_ref(&m), &ts, thu(), &n.people_names()).unwrap();
        (got, prompts)
    };
    let ((items, notes), prompts) = go(["the lund figures", "the lund totals"]);
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!((items[0].params["to"].as_str(), items[0].params["to_name"].as_str(), items[0].params["body"].as_str()), (addr("pnanda").as_str(), "Priya Nanda", "the lund totals"));
    assert!(prompts.len() == 2 && prompts[1].contains("content lacks"), "{prompts:?}");
    // Bad drafts plan nothing, but do not close the request.
    let ((items, notes), prompts) = go(["the lund figures", "still no figures"]);
    assert_eq!(prompts.len(), 3);
    assert!(items.is_empty() && notes[0].contains("content lacks"), "{notes:?}");
    assert!(seen(&w.root, "aberg").unwrap().is_empty());

    // A mail that reads as another task can never pass: it closes without a model call.
    crate::persona::record(&w.root, "aberg", crate::persona::Event::Observed {
        request: r.msgid.clone(), manager: boss.user.clone(), subject: r.subject.clone(), task: r.task.clone(), at: "2026-10-29T08:00".into(), due: None, priority: Default::default(),
    }).unwrap();
    let mut other = |_: &Value, _: &Options| -> Result<Decision> {
        Ok(Decision { choice: "notepad_write_note".into(), probabilities: [("notepad_write_note".to_string(), 0.9)].into(), ..Default::default() })
    };
    let mut never = |_: &str| -> Result<Item> { panic!("no draft can pass") };
    let (items, notes) = candidates(&mut never, &mut other, &w, &personas()[0], &boss, std::slice::from_ref(&m), &ts, thu(), &n.people_names()).unwrap();
    assert!(items.is_empty() && notes[0].contains("reads as notepad_write_note"), "{notes:?}");
    assert!(seen(&w.root, "aberg").unwrap().contains_key("<mail@x>"));
}

#[test]
fn a_request_goes_out_only_when_its_mail_reads_as_its_task() {
    let (w, mut ts) = setup("understood");
    // A second file task that every persona has in the test environment.
    let other = Template { task: "notepad_other_note".into(), ..ts["notepad_write_note"].clone() };
    ts.insert(other.task.clone(), other);
    let n = story();
    let at = |answers: Vec<(&'static str, f64)>, drafts: usize| {
        let (mut answers, mut asked, mut prompts) = (answers.into_iter(), 0, vec![]);
        let mut decide = |_: &Value, _: &Options| -> Result<Decision> {
            asked += 1;
            let (choice, p) = answers.next().unwrap();
            Ok(Decision { choice: choice.into(), probabilities: [(choice.to_string(), p)].into(), ..Default::default() })
        };
        let mut llm = |p: &str| { prompts.push(p.to_string()); Ok(asks(vec![ask()])) };
        let day = plan(&mut llm, &mut decide, &w, &n, &BTreeMap::new(), &personas(), &ts, &Policy::default(), thu(), &n.people[0], &BTreeMap::from([("aberg".into(), Some(vec![]))])).unwrap();
        assert_eq!((asked, prompts.len()), (drafts, drafts));
        (day.requests.iter().map(|r| r.task.clone()).collect::<Vec<_>>(), day.rejects, prompts)
    };
    assert_eq!(at(vec![("notepad_write_note", 0.9)], 1).0, ["notepad_write_note"]);
    // A clear mail filed under the wrong task gets the right one.
    assert_eq!(at(vec![("notepad_other_note", 0.8)], 1).0, ["notepad_other_note"]);
    // One that reads as something this request cannot be goes back once, with the reason.
    let (tasks, rejects, prompts) = at(vec![("none", 0.8), ("notepad_write_note", 0.7)], 2);
    assert!(tasks == ["notepad_write_note"] && rejects[0].contains("reads more like none"), "{rejects:?}");
    assert!(prompts[1].contains("does not clearly ask for notepad_write_note"));
    // Never understood: nothing is sent.
    assert!(at(vec![("notepad_write_note", 0.3), ("none", 0.9), ("none", 0.9)], 3).0.is_empty());
}
