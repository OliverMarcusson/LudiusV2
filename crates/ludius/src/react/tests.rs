use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::day::DayRunner;
use crate::day::tests::{Calls, Fake, d, note};
use crate::planner::{Person, templates};
use crate::runner::Clock;

#[derive(Default)]
struct Llm {
    items: Value,
    prompts: Vec<String>,
    systems: Vec<String>,
}

type Shared = Rc<RefCell<Llm>>;

fn tmp(name: &str) -> PathBuf {
    let log = crate::day::tests::log(name); // sets LUDIUS_DATA
    drop(log);
    // SAFETY: tests only read LUDIUS_CHAT_HOST and always set the same test value.
    unsafe { std::env::set_var("LUDIUS_CHAT_HOST", "chat.ludius.test") };
    let dir = std::env::temp_dir().join(format!("ludius-react-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn world(dir: &std::path::Path, people: &[(&str, &str)], channels: &[(&str, &[&str])]) -> PathBuf {
    let person = |u: &str, n: &str| Person { name: n.into(), role: "Clerk".into(), department: "Ops".into(), user: u.into(), manager: String::new() };
    let n = Narrative {
        company: "Acme".into(),
        city: "Delft".into(),
        summary: "s".into(),
        people: people.iter().map(|(u, n)| person(u, n)).collect(),
        channels: channels.iter().map(|(c, m)| (c.to_string(), m.iter().map(|u| u.to_string()).collect())).collect(),
        shares: Default::default(),
        projects: vec![],
        events: vec![],
        revised: String::new(),
        accounts: vec![],
        history: vec![],
    };
    let path = dir.join("narrative.yaml");
    std::fs::write(&path, serde_yaml::to_string(&n).unwrap()).unwrap();
    path
}

fn post(id: &str, sender: &str, message: &str, at: i64, channel: &str) -> Post {
    Post { id: id.into(), sender: sender.into(), message: message.into(), at, channel: channel.into() }
}

fn persona(name: &str, user: &str) -> Persona {
    serde_yaml::from_str(&format!("{{name: {name}, user: {user}}}")).unwrap()
}

fn reactor<'r>(who: (&str, &str), narrative: PathBuf, log: &'r GroundTruth, llm: &Shared) -> Reactor<'r> {
    let llm = llm.clone();
    Reactor {
        persona: persona(who.0, who.1),
        templates: templates().unwrap(),
        policy: Policy::default(),
        llm: Box::new(move |system, user| {
            let mut l = llm.borrow_mut();
            l.prompts.push(user.into());
            l.systems.push(system.into());
            Ok((serde_json::from_value(json!({"items": l.items}))?, 0.0))
        }),
        narrative,
        log,
        existing: Box::new(|| Ok(vec![])),
        poll: Box::new(|_| Some(vec![])),
        talk: Box::new(|_, _| None),
        decider: None,
        taken: vec![],
        planned_mail: BTreeSet::new(),
        chat: true,
        draft: Box::new(|_, _| Ok("Thanks Anna, that looks good to me.".into())),
        send: Box::new(|_, _, _, _, _, _, _| false),
        inbox: Box::new(|_| None),
        say: Box::new(|_, _, _, _| None),
        personas: Some([who.1.to_string()].into()),
        clock: Clock::Compressed,
        now: Box::new(|| 0),
        due: HashMap::new(),
        decide: None,
        map: Box::new(|_| anyhow::bail!("no map")),
        ask: Box::new(|_| anyhow::bail!("no ask")),
    }
}

fn queue<T: Clone + 'static>(items: Vec<T>, then: T) -> impl Fn() -> T {
    let q = RefCell::new(std::collections::VecDeque::from(items));
    move || q.borrow_mut().pop_front().unwrap_or_else(|| then.clone())
}

fn runs(calls: &Calls) -> Vec<String> {
    calls.borrow().iter().filter(|c| c.starts_with("run")).cloned().collect()
}

fn records(log: &GroundTruth) -> Vec<Value> {
    std::fs::read_to_string(&log.path).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn slot(reactor: &mut Reactor, log: &GroundTruth, desk: &mut Fake) -> Vec<crate::day::ItemResult> {
    let mut day = DayRunner::new(templates().unwrap(), log, Clock::Compressed, 0);
    day.reactor = Some(reactor);
    day.slot(desk, d(), &note("10:00", false), &mut vec![], None).unwrap()
}

#[test]
fn mail_reactions_leave_planned_and_ambiguous_subjects_alone() {
    let dir = tmp("reserved-mail");
    let narrative = world(&dir, &[("aberg", "Anna Berg"), ("lnord", "Lars Nord")], &[]);
    let mut n: Narrative = crate::tasks::load_yaml(&narrative).unwrap();
    n.accounts = vec!["aberg".into(), "lnord".into()];
    std::fs::write(&narrative, serde_yaml::to_string(&n).unwrap()).unwrap();
    let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
    let mut r = reactor(("Anna Berg", "aberg"), narrative, &log, &Shared::default());
    let day = "2026-11-02";
    let today = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap().and_hms_opt(9, 0, 0).unwrap().and_utc().timestamp_millis();
    let mail = crate::mail::Message { sender: format!("lnord@{}", crate::mail::domain()), subject: "stock".into(), msgid: "<stock>".into(), cls: "IPM.Note".into(), delivery_ms: today, ..Default::default() };
    let inbox = mail.clone();
    r.inbox = Box::new(move |_| Some(vec![inbox.clone()]));
    let planned = PlanItem { at: "15:00".into(), template: "outlook_read_mail".into(), params: [("subject".into(), "stock".into())].into(), ..Default::default() };
    r.reserve(&crate::planner::DayPlan { persona: "aberg".into(), date: day.into(), items: vec![planned] });
    let mut ran = vec![];
    r.react_mail(day, "10:00", &mut |it| { ran.push(it.template.clone()); Ok("done".into()) }).unwrap();
    assert!(ran.is_empty());
    r.planned_mail.clear();
    let inbox = mail.clone();
    r.inbox = Box::new(move |_| Some(vec![inbox.clone(), inbox.clone()]));
    r.react_mail(day, "11:00", &mut |it| { ran.push(it.template.clone()); Ok("done".into()) }).unwrap();
    assert!(ran.is_empty());
    r.inbox = Box::new(move |_| Some(vec![mail.clone()]));
    r.react_mail(day, "12:00", &mut |it| { ran.push(it.template.clone()); Ok("done".into()) }).unwrap();
    assert_eq!(ran, vec!["outlook_read_mail"]);
}

#[test]
fn chat_notification_reads_then_reacts_outside_the_plan() {
    let dom = crate::mail::domain();
    for fail in ["", "erp roles", "read", "read ui"] {
        let dir = tmp(&format!("notify{}", fail.replace(' ', "")));
        let narrative = world(&dir, &[("aberg", "Anna Berg"), ("lnord", "Lars Nord")], &[]);
        let p = post("p1", "lnord", "could you put the erp roles in a note and ping me", 100, "");
        let talk = vec![post("p0", "aberg", "morning lars", 50, ""), p.clone(), post("p2", "lnord", "the dock list too", 150, "")];
        let polls = queue(vec![vec![p.clone()], if fail == "read" { vec![p.clone()] } else { vec![] }], vec![]);
        let llm = Shared::default();
        llm.borrow_mut().items = json!([
            {"template": "notepad_write_note", "params": {"file_name": "erp roles", "body": "finance needs ap and ar"}},
            {"template": "chat_direct_message", "params": {"to": format!("lnord@{dom}"), "message": "done, see erp roles"}},
        ]);
        let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
        let calls = Calls::default();
        let failing = match fail {
            "read" => vec![],
            "read ui" => vec!["chat_read_messages".to_string()],
            f => vec![f.to_string()],
        };
        let mut desk = Fake { calls: calls.clone(), fail: failing.into_iter().collect(), ..Default::default() };
        let mut r = reactor(("Anna Berg", "aberg"), narrative, &log, &llm);
        r.poll = Box::new(move |_| Some(polls()));
        r.talk = Box::new(move |_, other| (other == "lnord").then(|| (talk.clone(), 200)));
        let results = slot(&mut r, &log, &mut desk);
        let read = "run chat_read_messages";
        let want: Vec<&str> = match fail {
            "" | "read ui" => vec![read, "run erp roles", "run chat_direct_message", read, "run note 1000"],
            "erp roles" => vec![read, "run erp roles", read, "run note 1000"],
            _ => vec![read, read, "run note 1000"],
        };
        assert_eq!(runs(&calls), want, "{fail}");
        let l = llm.borrow();
        assert_eq!(l.prompts.len(), match fail { "erp roles" => 2, "read" => 0, _ => 1 }, "{fail}");
        let c = calls.borrow();
        let note_at = c.iter().position(|x| x == "run note 1000").unwrap();
        assert!(c.contains(&"normalize keep {\"msedge.exe\"}".to_string()) && !c[..note_at - 1].contains(&"normalize".to_string()), "{c:?}");
        if fail == "erp roles" {
            assert!(l.prompts[1].contains("FAILED: notepad_write_note") && !l.prompts[0].contains("You already tried"));
        }
        assert_eq!(fail != "read", l.prompts.iter().any(|p| p.contains("could you put the erp roles in a note")));
        if fail != "read" {
            assert!(l.prompts[0].contains("You: morning lars\n(new) Lars Nord: could you"));
            assert!(l.prompts[0].contains("(new) Lars Nord: the dock list too"));
        }
        drop(l);
        assert_eq!(results.iter().map(|r| r.item.at.as_str()).collect::<Vec<_>>(), ["10:00"]);
        let ends: Vec<Value> = records(&log).into_iter().filter(|e| e["event"] == "item_end").map(|e| e["template"].clone()).collect();
        assert_eq!(ends, [json!("notepad_write_note")]);

        llm.borrow_mut().items = json!([{"template": "chat_direct_message", "params": {"message": "hi"}, "content": {"to": format!("mvellinga@{dom}"), "to_name": "Marcus Vellinga"}}]);
        let people: BTreeMap<String, String> = [("aberg", "Anna Berg"), ("lnord", "Lars Nord"), ("mvellinga", "Marcus Vellinga")].map(|(u, n)| (u.to_string(), n.to_string())).into();
        assert!(r.plan("lnord", &people, &[p], "10:05", "2026-11-02", &[], "", &[]).unwrap().is_empty());
        let last = records(&log).pop().unwrap();
        assert_eq!(last["event"], "reaction_plan");
        assert_eq!(last["rejects"], json!([format!("chat_direct_message: to must be lnord@{dom}")]));
    }
}

#[test]
fn messages_sent_while_reading_or_answering_are_answered_too() {
    let dir = tmp("more");
    let narrative = world(&dir, &[("dkoster", "Daan Koster"), ("aberg", "Anna Berg")], &[]);
    let (hi, ask) = (post("p1", "aberg", "morning daan", 100, ""), post("p2", "aberg", "could you note the deliveries", 150, ""));
    let more = post("p3", "aberg", "and the carriers", 300, "");
    let polls = queue(vec![vec![hi.clone()], vec![ask.clone()]], vec![]);
    let talks = queue(vec![Some((vec![hi.clone(), ask.clone()], 200)), Some((vec![hi, ask, post("p9", "dkoster", "done", 250, ""), more], 400))], None);
    let llm = Shared::default();
    llm.borrow_mut().items = json!([{"template": "chat_direct_message", "params": {"to": format!("aberg@{}", crate::mail::domain()), "message": "ok"}}]);
    let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
    let calls = Calls::default();
    let mut desk = Fake { calls: calls.clone(), ..Default::default() };
    let mut r = reactor(("Daan Koster", "dkoster"), narrative, &log, &llm);
    r.poll = Box::new(move |_| Some(polls()));
    r.talk = Box::new(move |_, _| talks());
    slot(&mut r, &log, &mut desk);
    let (read, dm) = ("run chat_read_messages", "run chat_direct_message");
    assert_eq!(runs(&calls), [read, read, dm, dm, read, "run note 1000"]);
    let l = llm.borrow();
    assert!(l.prompts[0].contains("(new) Anna Berg: morning daan\n(new) Anna Berg: could you"));
    assert!(l.prompts[1].contains("(new) Anna Berg: and the carriers") && !l.prompts[1].contains("(new) Anna Berg: could"));
}

#[test]
fn team_channel_posts_are_read_and_answered_in_the_channel() {
    let dir = tmp("channel");
    let people = [("aberg", "Anna Berg"), ("lnord", "Lars Nord"), ("nokafor", "Nia Okafor")];
    let narrative = world(&dir, &people, &[("Ops Team", &["aberg", "lnord", "nokafor"]), ("Board", &["lnord", "nokafor"])]);
    let p = post("p1", "lnord", "anna, could you send the dock list here", 100, "Ops Team");
    let other = post("p2", "nokafor", "board only", 120, "Board");
    let polls = queue(vec![vec![p.clone(), other.clone()], vec![other.clone()]], vec![other]);
    let llm = Shared::default();
    llm.borrow_mut().items = json!([{"template": "chat_post_message", "params": {"channel": "Ops Team", "message": "on it"}}]);
    let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
    let calls = Calls::default();
    let mut desk = Fake { calls: calls.clone(), ..Default::default() };
    let seen = Rc::new(RefCell::new(BTreeSet::new()));
    let mut r = reactor(("Anna Berg", "aberg"), narrative, &log, &llm);
    r.poll = Box::new(move |_| Some(polls()));
    let (s, shown) = (seen.clone(), p.clone());
    r.talk = Box::new(move |_, key| {
        s.borrow_mut().insert(key.to_string());
        Some((vec![shown.clone()], 200))
    });
    slot(&mut r, &log, &mut desk);
    let read = "run chat_read_channel";
    assert_eq!(runs(&calls), [read, "run chat_post_message", read, "run note 1000"]);
    assert_eq!(*seen.borrow(), BTreeSet::from(["~Ops Team".to_string()]));
    assert_eq!(llm.borrow().prompts.len(), 1);
    assert!(llm.borrow().prompts[0].contains("Your team channel Ops Team (the others in it: Lars Nord (lnord@"));
    assert!(!llm.borrow().prompts[0].contains("board only"));
    let world: BTreeMap<String, String> = [("aberg", "Anna Berg"), ("lnord", "Lars Nord"), ("nokafor", "Nia Okafor"), ("mvellinga", "Marcus Vellinga")].map(|(u, n)| (u.to_string(), n.to_string())).into();
    let members = ["lnord".to_string(), "nokafor".to_string()];
    for bad in ["Town Square", "Board"] {
        llm.borrow_mut().items = json!([{"template": "chat_post_message", "params": {"channel": bad, "message": "hi"}}]);
        assert!(r.plan("~Ops Team", &world, &[p.clone()], "10:05", "2026-11-02", &[], "", &members).unwrap().is_empty());
        let rejects = records(&log).pop().unwrap()["rejects"].to_string();
        assert!(rejects.contains("channel must be Ops Team"), "{rejects}");
    }
    llm.borrow_mut().items = json!([{"template": "chat_direct_message", "params": {"to": format!("mvellinga@{}", crate::mail::domain()), "message": "hi"}}]);
    assert!(r.plan("~Ops Team", &world, &[p], "10:05", "2026-11-02", &[], "", &members).unwrap().is_empty());
    // a capped channel counts by ~channel
    log.write(json!({"event": "chat_notification", "channel": "Ops Team", "posts": ["p1"]})).unwrap();
    assert_eq!(r.counts().unwrap().0["~Ops Team"], 2);
}

fn decider<'r>(yes: Option<f64>, asked: &Rc<RefCell<Vec<(String, Vec<String>)>>>) -> Ask<'r> {
    let asked = asked.clone();
    Box::new(move |state, questions| {
        let keys: Vec<String> = questions.as_object().unwrap().keys().cloned().collect();
        asked.borrow_mut().push((state["conversation"].as_str().unwrap().into(), keys.clone()));
        let Some(yes) = yes else { anyhow::bail!("down") };
        let answers: serde_json::Map<String, Value> = keys
            .into_iter()
            .map(|k| {
                let a = match k.as_str() {
                    "work" => json!({"type": "choice", "choice": "chat", "probabilities": {"chat": 1.0}}),
                    "gossip" => json!({"type": "noul", "noul": yes}),
                    _ => json!({"type": "noul", "noul": 0.1}),
                };
                (k, a)
            })
            .collect();
        Ok(Answers { answers: Value::Object(answers), cost: None })
    })
}

#[test]
fn gossip_gate_lets_one_dm_pass_news_on_to_a_third_colleague() {
    let dom = crate::mail::domain();
    let people: BTreeMap<String, String> = [("dkoster", "Daan Koster"), ("aberg", "Anna Berg"), ("lnord", "Lars Nord")].map(|(u, n)| (u.to_string(), n.to_string())).into();
    for yes in [Some(0.95), Some(0.3), None] {
        let dir = tmp(&format!("gossip{}", yes.map_or(0, |y| (y * 100.0) as i64)));
        let news = post("p1", "aberg", "the coffee machine on 3 finally works", 100, "");
        let llm = Shared::default();
        llm.borrow_mut().items = json!([
            {"template": "chat_direct_message", "params": {"to": format!("aberg@{dom}"), "message": "nice"}},
            {"template": "chat_direct_message", "params": {"to": format!("lnord@{dom}"), "message": "coffee works on 3"}},
        ]);
        let asked = Rc::new(RefCell::new(vec![]));
        let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
        let mut r = reactor(("Daan Koster", "dkoster"), dir.join("narrative.yaml"), &log, &llm);
        r.decider = Some(decider(yes, &asked));
        let items = r.plan("aberg", &people, std::slice::from_ref(&news), "10:00", "2026-11-02", &[], "", &[]).unwrap();
        let qs: Vec<String> = ["request", "question", "offer", "small_talk", "work", "gossip"].map(String::from).into();
        assert_eq!(*asked.borrow(), [("(new) Anna Berg: the coffee machine on 3 finally works".to_string(), qs)]);
        let l = llm.borrow();
        assert_eq!(l.systems[0].contains(RULES[0].1), yes.is_none());
        assert_eq!(l.prompts[0].contains("- notepad_write_note:"), yes.is_none(), "{}", l.prompts[0]);
        assert_eq!(items.len(), if yes == Some(0.95) { 2 } else { 0 }, "{yes:?}");
        assert_eq!(l.prompts[0].contains(&format!("Lars Nord (lnord@{dom})")), yes == Some(0.95));
        drop(l);
        let mut more = llm.borrow().items.as_array().unwrap().clone();
        more.push(json!({"template": "chat_direct_message", "params": {"to": format!("lnord@{dom}"), "message": "and again"}}));
        llm.borrow_mut().items = Value::Array(more);
        assert!(r.plan("aberg", &people, &[news], "10:01", "2026-11-02", &[], "", &[]).unwrap().is_empty());
        let last: Vec<String> = asked.borrow().iter().map(|(_, q)| q.last().unwrap().clone()).collect();
        assert_eq!(last, ["gossip", if yes == Some(0.95) { "work" } else { "gossip" }]);
    }
}

#[test]
fn received_gossip_skips_the_gate_so_news_never_chains() {
    let dom = crate::mail::domain();
    let dir = tmp("received");
    std::fs::write(dir.join("gossip.jsonl"), json!({"from": "aberg", "to": "dkoster", "message": "the coffee machine  on 3 finally works"}).to_string() + "\n").unwrap();
    let people: BTreeMap<String, String> = [("dkoster", "Daan Koster"), ("aberg", "Anna Berg"), ("lnord", "Lars Nord")].map(|(u, n)| (u.to_string(), n.to_string())).into();
    let news = post("p1", "aberg", "the coffee machine on 3 finally works", 100, "");
    let llm = Shared::default();
    llm.borrow_mut().items = json!([{"template": "chat_direct_message", "params": {"to": format!("lnord@{dom}"), "message": "coffee works on 3"}}]);
    let asked = Rc::new(RefCell::new(vec![]));
    let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
    let mut r = reactor(("Daan Koster", "dkoster"), dir.join("narrative.yaml"), &log, &llm);
    r.decider = Some(decider(Some(0.99), &asked));
    assert!(r.plan("aberg", &people, std::slice::from_ref(&news), "10:00", "2026-11-02", &[], "", &[]).unwrap().is_empty());
    assert_eq!(asked.borrow()[0].1.last().unwrap(), "work");
    assert!(!llm.borrow().prompts[0].contains(&format!("lnord@{dom}")));
    assert!(records(&log).iter().any(|r| r["skipped"] == "received gossip"));
    std::fs::write(dir.join("gossip.jsonl"), json!({"from": null, "to": "dkoster", "message": "x"}).to_string() + "\n").unwrap();
    assert!(r.heard_gossip(&[news]));
}

#[test]
fn manager_answers_a_mail_from_their_report_once() {
    let dom = crate::mail::domain();
    let day = "2026-11-02";
    let today = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap().and_hms_opt(9, 0, 0).unwrap().and_utc().timestamp_millis();
    let mail = |sender: &str, subject: &str, msgid: &str, at: i64| crate::mail::Message {
        sender: format!("{sender}@{dom}"),
        subject: subject.into(),
        msgid: msgid.into(),
        delivery_ms: at,
        cls: "IPM.Note".into(),
        body: "Here is the dock list, can you check it?".into(),
        ..Default::default()
    };
    // yes: one reply to the oldest mail of today from the report; no: none; down: none, tried again next slot
    for yes in [Some(0.9), Some(0.2), None] {
        let dir = tmp(&format!("manager{}", yes.map_or(0, |y| (y * 100.0) as i64)));
        let narrative = world(&dir, &[("aberg", "Anna Berg"), ("fdevries", "Femke de Vries"), ("lnord", "Lars Nord")], &[]);
        let mut n: Narrative = crate::tasks::load_yaml(&narrative).unwrap();
        n.people[0].manager = "fdevries".into();
        std::fs::write(&narrative, serde_yaml::to_string(&n).unwrap()).unwrap();
        let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
        let mut r = reactor(("Anna Berg", "aberg"), narrative, &log, &Shared::default());
        let box_ = vec![
            mail("aberg", "dock list", "<b@x>", today + 60_000),
            mail("aberg", "old one", "<a@x>", today - 86_400_000),
            mail("lnord", "not mine", "<c@x>", today),
            mail("aberg", "first today", "<d@x>", today),
        ];
        r.inbox = Box::new(move |u| (u == "fdevries").then(|| box_.clone()));
        let sent = Rc::new(RefCell::new(vec![]));
        let s = sent.clone();
        r.send = Box::new(move |from, _, to, _, subject, _, msgid| {
            s.borrow_mut().push(format!("{from} {to} {subject} {msgid}"));
            true
        });
        r.decider = Some(Box::new(move |_, _| {
            let Some(y) = yes else { anyhow::bail!("down") };
            Ok(Answers { answers: json!({"reply": {"type": "noul", "noul": y}}), cost: None })
        }));
        r.respond_mail(day, true).unwrap();
        r.respond_mail(day, true).unwrap();
        let want = match yes {
            Some(0.9) => vec![format!("fdevries@{dom} aberg@{dom} Re: first today <re.d@x>"), format!("fdevries@{dom} aberg@{dom} Re: dock list <re.b@x>")],
            _ => vec![],
        };
        assert_eq!(*sent.borrow(), want, "{yes:?}");
        let recs = records(&log);
        let decided = recs.iter().filter(|r| r["final"] == json!(true)).count();
        assert_eq!(decided, if yes.is_some() { 2 } else { 0 }, "{yes:?} {recs:?}");
    }
}

#[test]
fn manager_answers_report_chat_once() {
    let day = "2026-11-02";
    let today = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap().and_hms_opt(9, 0, 0).unwrap().and_utc().timestamp_millis();
    let post = |id: &str, sender: &str, at: i64, channel: &str| Post { id: id.into(), sender: sender.into(), message: format!("msg {id}"), at, channel: channel.into() };
    // yes: one message for both of today's DMs; no: none, final; down: nothing recorded as decided
    for yes in [Some(0.9), Some(0.2), None] {
        let dir = tmp(&format!("mchat{}", yes.map_or(0, |y| (y * 100.0) as i64)));
        let narrative = world(&dir, &[("aberg", "Anna Berg"), ("fdevries", "Femke de Vries"), ("lnord", "Lars Nord")], &[]);
        let mut n: Narrative = crate::tasks::load_yaml(&narrative).unwrap();
        n.people[0].manager = "fdevries".into();
        std::fs::write(&narrative, serde_yaml::to_string(&n).unwrap()).unwrap();
        let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
        let mut r = reactor(("Anna Berg", "aberg"), narrative, &log, &Shared::default());
        let unread = vec![
            post("p1", "aberg", today, ""),
            post("p2", "aberg", today + 5_000, ""),
            post("old", "aberg", today - 86_400_000, ""),
            post("other", "lnord", today, ""),
            post("team", "aberg", today, "Ops"),
        ];
        r.poll = Box::new(move |u| (u == "fdevries").then(|| unread.clone()));
        let said = Rc::new(RefCell::new(vec![]));
        let s = said.clone();
        r.say = Box::new(move |user, other, _, since| {
            s.borrow_mut().push(format!("{user} {other} {since}"));
            Some(true)
        });
        r.decider = Some(Box::new(move |_, _| {
            let Some(y) = yes else { anyhow::bail!("down") };
            Ok(Answers { answers: json!({"reply": {"type": "noul", "noul": y}}), cost: None })
        }));
        r.respond_chat(day, true).unwrap();
        r.respond_chat(day, true).unwrap();
        let want = if yes == Some(0.9) { vec![format!("fdevries aberg {}", today + 5_000)] } else { vec![] };
        assert_eq!(*said.borrow(), want, "{yes:?}");
        let recs = records(&log);
        let decided: Vec<_> = recs.iter().filter(|r| r["final"] == json!(true)).map(|r| r["posts"].clone()).collect();
        let want = if yes.is_some() { vec![json!(["p1", "p2"])] } else { vec![] };
        assert_eq!(decided, want, "{yes:?} {recs:?}");
    }
    // a warp: the guest day is weeks after the host-time posts; the day log's day_start (host clock) bounds them
    let dir = tmp("mchatwarp");
    let narrative = world(&dir, &[("aberg", "Anna Berg"), ("fdevries", "Femke de Vries")], &[]);
    let mut n: Narrative = crate::tasks::load_yaml(&narrative).unwrap();
    n.people[0].manager = "fdevries".into();
    std::fs::write(&narrative, serde_yaml::to_string(&n).unwrap()).unwrap();
    let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
    log.write(json!({"event": "day_start", "host_ms": today - 60_000})).unwrap();
    let mut r = reactor(("Anna Berg", "aberg"), narrative, &log, &Shared::default());
    let unread = vec![post("w1", "aberg", today, ""), post("before", "aberg", today - 120_000, "")];
    r.poll = Box::new(move |u| (u == "fdevries").then(|| unread.clone()));
    let said = Rc::new(RefCell::new(vec![]));
    let s = said.clone();
    r.say = Box::new(move |user, other, _, since| {
        s.borrow_mut().push(format!("{user} {other} {since}"));
        Some(true)
    });
    r.decider = Some(Box::new(|_, _| Ok(Answers { answers: json!({"reply": {"type": "noul", "noul": 0.9}}), cost: None })));
    r.respond_chat("2026-11-30", true).unwrap();
    assert_eq!(*said.borrow(), vec![format!("fdevries aberg {today}")]);
}

#[test]
fn responder_delay_follows_the_day_pacing() {
    use super::manager::{delay_ms, guest_ms};
    assert_eq!(guest_ms(Clock::Realtime, 10.0), 600_000);
    assert_eq!(guest_ms(Clock::Compressed, 10.0), 10_000);
    assert_eq!(guest_ms(Clock::TimeJump, 10.0), 10_000);
    for key in ["a/b/<1@x>", "a/b/<2@x>", "a/b/p9"] {
        let (chat, mail) = (delay_ms(Clock::Realtime, true, false, key), delay_ms(Clock::Realtime, false, false, key));
        assert!((180_000..=1_200_000).contains(&chat) && (1_200_000..=7_200_000).contains(&mail), "{chat} {mail}");
        assert_eq!(delay_ms(Clock::Realtime, true, false, key), chat, "seeded");
        assert!((delay_ms(Clock::Compressed, false, false, key) * 60 - mail).abs() <= 30, "1 guest minute is 1 s in a warp");
        assert!((delay_ms(Clock::Realtime, false, true, key) - (mail as f64 * 1.5).round() as i64).abs() <= 1, "a peer is 1.5x slower");
    }
}

/// A narrative where aberg reports to fdevries and lnord is a peer with a mailbox.
fn office(dir: &std::path::Path) -> PathBuf {
    let narrative = world(dir, &[("aberg", "Anna Berg"), ("fdevries", "Femke de Vries"), ("lnord", "Lars Nord")], &[]);
    let mut n: Narrative = crate::tasks::load_yaml(&narrative).unwrap();
    n.people[0].manager = "fdevries".into();
    n.accounts = vec!["aberg".into(), "fdevries".into(), "lnord".into()];
    std::fs::write(&narrative, serde_yaml::to_string(&n).unwrap()).unwrap();
    narrative
}

fn mail_from_anna(subject: &str, msgid: &str, at: i64) -> crate::mail::Message {
    crate::mail::Message {
        sender: format!("aberg@{}", crate::mail::domain()),
        subject: subject.into(),
        msgid: msgid.into(),
        delivery_ms: at,
        cls: "IPM.Note".into(),
        body: "Can you check the dock list?".into(),
        ..Default::default()
    }
}

fn yes<'r>() -> Ask<'r> {
    Box::new(|_, _| Ok(Answers { answers: json!({"reply": {"type": "noul", "noul": 0.9}}), cost: None }))
}

#[test]
fn manager_mail_reply_waits_for_its_due_time() {
    let day = "2026-11-02";
    let t0 = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap().and_hms_opt(9, 0, 0).unwrap().and_utc().timestamp_millis();
    let dir = tmp("due");
    let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
    let mut r = reactor(("Anna Berg", "aberg"), office(&dir), &log, &Shared::default());
    let box_ = vec![mail_from_anna("dock list", "<d@x>", t0)];
    r.inbox = Box::new(move |u| (u == "fdevries").then(|| box_.clone()));
    let sent = Rc::new(RefCell::new(vec![]));
    let s = sent.clone();
    r.send = Box::new(move |from, _, _, _, _, _, _| {
        s.borrow_mut().push(from.to_string());
        true
    });
    r.decider = Some(yes());
    let now = Rc::new(std::cell::Cell::new(t0));
    let n = now.clone();
    r.now = Box::new(move || n.get());
    let wait = super::manager::delay_ms(Clock::Compressed, false, false, "aberg/fdevries/<d@x>");
    r.respond_mail(day, false).unwrap();
    now.set(t0 + wait - 1);
    r.respond_mail(day, false).unwrap();
    assert!(sent.borrow().is_empty() && records(&log).is_empty(), "{:?}", records(&log));
    now.set(t0 + wait);
    r.respond_mail(day, false).unwrap();
    assert_eq!(*sent.borrow(), [format!("fdevries@{}", crate::mail::domain())]);
    assert_eq!(records(&log)[0]["due_ms"], json!(t0 + wait));
}

#[test]
fn a_peer_answers_mail_and_chat_a_persona_never_server_side() {
    let dom = crate::mail::domain();
    let day = "2026-11-02";
    let t0 = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap().and_hms_opt(9, 0, 0).unwrap().and_utc().timestamp_millis();
    for lnord_has_vm in [false, true] {
        let dir = tmp(&format!("peer{lnord_has_vm}"));
        let log = GroundTruth::open(&dir.join("day.jsonl")).unwrap();
        // Anna wrote to Lars today (mail and chat)
        log.write(json!({"event": "item_end", "params": {"to": format!("lnord@{dom}"), "subject": "dock list"}, "status": "done"})).unwrap();
        let mut r = reactor(("Anna Berg", "aberg"), office(&dir), &log, &Shared::default());
        if lnord_has_vm {
            r.personas = Some(["aberg".to_string(), "lnord".to_string()].into());
        }
        let polled = Rc::new(RefCell::new(vec![]));
        let (p1, p2) = (polled.clone(), polled.clone());
        let box_ = vec![mail_from_anna("dock list", "<p@x>", t0)];
        r.inbox = Box::new(move |u| {
            p1.borrow_mut().push(format!("mail {u}"));
            Some(if u == "lnord" { box_.clone() } else { vec![] })
        });
        r.poll = Box::new(move |u| {
            p2.borrow_mut().push(format!("chat {u}"));
            Some(if u == "lnord" { vec![post("c1", "aberg", "can you check the dock list?", t0, "")] } else { vec![] })
        });
        let out = Rc::new(RefCell::new(vec![]));
        let (o1, o2, o3) = (out.clone(), out.clone(), out.clone());
        r.send = Box::new(move |from, _, to, _, subject, _, _| {
            o1.borrow_mut().push(format!("mail {from} {to} {subject}"));
            true
        });
        r.say = Box::new(move |user, other, _, _| {
            o2.borrow_mut().push(format!("chat {user} {other}"));
            Some(true)
        });
        r.draft = Box::new(move |_, user| {
            o3.borrow_mut().push(format!("prompt peer={}", user.contains("is your colleague (a peer")));
            Ok("Sure Anna, I will look at it today.".into())
        });
        r.decider = Some(yes());
        r.respond_mail(day, true).unwrap();
        r.respond_chat(day, true).unwrap();
        let got = out.borrow().clone();
        if lnord_has_vm {
            assert!(got.is_empty(), "{got:?}");
            assert!(!polled.borrow().iter().any(|p| p.ends_with("lnord")), "{:?}", polled.borrow());
        } else {
            assert_eq!(got, ["prompt peer=true".to_string(), format!("mail lnord@{dom} aberg@{dom} Re: dock list"), "prompt peer=true".into(), "chat lnord aberg".into()]);
            let recs = records(&log);
            assert!(recs.iter().filter(|r| r["responder"] == "lnord").all(|r| r["peer"] == json!(true)));
        }
        // the manager was polled either way (no mail from Anna there)
        assert!(polled.borrow().contains(&"mail fdevries".to_string()));
    }
}
