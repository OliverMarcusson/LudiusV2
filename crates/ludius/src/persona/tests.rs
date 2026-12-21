use std::path::PathBuf;

use super::*;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ludius-persona-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn observed(id: &str, at: &str, due: Option<&str>, priority: Priority) -> Event {
    Event::Observed {
        request: id.into(),
        manager: "boss".into(),
        subject: format!("About {id}"),
        task: "file.write".into(),
        at: at.into(),
        due: due.map(String::from),
        priority,
    }
}

fn fulfilled(id: &str, at: &str) -> Event {
    Event::Fulfilled { request: id.into(), at: at.into(), evidence: "file present and checked".into() }
}

#[test]
fn record_is_idempotent_and_load_replays() {
    let runs = tmp("idem");
    let o = observed("<a@x>", "2026-12-01T09:00", None, Priority::Normal);
    record(&runs, "aberg", o.clone()).unwrap();
    record(&runs, "aberg", o.clone()).unwrap();
    let start = Event::Started { request: "<a@x>".into(), attempt: "slot-3".into(), at: "2026-12-01T09:10".into() };
    record(&runs, "aberg", start.clone()).unwrap();
    record(&runs, "aberg", start).unwrap();
    record(&runs, "aberg", fulfilled("<a@x>", "2026-12-01T09:30")).unwrap();
    record(&runs, "aberg", fulfilled("<a@x>", "2026-12-01T09:45")).unwrap();

    let text = std::fs::read_to_string(journal_path(&runs, "aberg").unwrap()).unwrap();
    assert_eq!(text.lines().count(), 3, "{text}");
    let s = load(&runs, "aberg").unwrap();
    let c = s.get("<a@x>").unwrap();
    assert_eq!((c.status, c.attempts), (Status::Fulfilled, 1));
    assert_eq!(c.closed_at.as_deref(), Some("2026-12-01T09:30"));
    assert_eq!(c.evidence.as_deref(), Some("file present and checked"));
    assert_eq!(s.open().count(), 0);
}

#[test]
fn scoped_per_persona() {
    let runs = tmp("scope");
    record(&runs, "aberg", observed("<a@x>", "2026-12-01T09:00", None, Priority::Normal)).unwrap();
    assert!(load(&runs, "sdekker").unwrap().commitments.is_empty());
    let err = record(&runs, "sdekker", fulfilled("<a@x>", "2026-12-01T10:00")).unwrap_err();
    assert!(format!("{err:#}").contains("never observed"), "{err:#}");
    for bad in ["", "..", "../aberg", "a/b", "a\\b", ".hidden"] {
        assert!(record(&runs, bad, observed("<b@x>", "2026-12-01T09:00", None, Priority::Low)).is_err(), "{bad:?}");
        assert!(load(&runs, bad).is_err(), "{bad:?}");
    }
}

#[test]
fn invalid_events_rejected_and_not_written() {
    let runs = tmp("invalid");
    assert!(record(&runs, "aberg", observed("<a@x>", "yesterday", None, Priority::Normal)).is_err());
    assert!(record(&runs, "aberg", observed("<a@x>", "2026-12-01T09:00", Some("soon"), Priority::Normal)).is_err());
    let mut o = observed("<a@x>", "2026-12-01T09:00", None, Priority::Normal);
    if let Event::Observed { subject, .. } = &mut o {
        *subject = "two\nlines".into();
    }
    assert!(record(&runs, "aberg", o).is_err());
    record(&runs, "aberg", observed("<a@x>", "2026-12-01T09:00", None, Priority::Normal)).unwrap();
    assert!(record(&runs, "aberg", Event::Fulfilled { request: "<a@x>".into(), at: "2026-12-01T10:00".into(), evidence: " ".into() }).is_err());
    assert_eq!(load(&runs, "aberg").unwrap().get("<a@x>").unwrap().status, Status::Open);
}

#[test]
fn suspend_resume_and_stale_retries() {
    let runs = tmp("suspend");
    let r = "<a@x>";
    record(&runs, "aberg", observed(r, "2026-12-01T09:00", None, Priority::Normal)).unwrap();
    // Resuming work that is not suspended is stale: accepted, not written.
    record(&runs, "aberg", Event::Resumed { request: r.into(), at: "2026-12-01T09:05".into() }).unwrap();
    record(&runs, "aberg", Event::Suspended { request: r.into(), at: "2026-12-01T09:20".into(), reason: "meeting".into(), until: Some("2026-12-01T11:00".into()) }).unwrap();
    let s = load(&runs, "aberg").unwrap();
    assert_eq!(s.suspended().count(), 1);
    assert!(s.attention("2026-12-01T10:00").unwrap().is_empty(), "suspended until 11:00");
    assert_eq!(s.attention("2026-12-01T11:00").unwrap().len(), 1, "resume time passed");

    record(&runs, "aberg", Event::Resumed { request: r.into(), at: "2026-12-01T10:30".into() }).unwrap();
    record(&runs, "aberg", Event::Suspended { request: r.into(), at: "2026-12-01T10:40".into(), reason: "waiting on input".into(), until: None }).unwrap();
    let s = load(&runs, "aberg").unwrap();
    assert!(s.attention("2026-12-31T00:00").unwrap().is_empty(), "no resume time: waits for Resumed");

    record(&runs, "aberg", Event::Abandoned { request: r.into(), at: "2026-12-01T12:00".into(), reason: "gave up".into() }).unwrap();
    // A retried suspend of closed work is dropped.
    record(&runs, "aberg", Event::Suspended { request: r.into(), at: "2026-12-01T12:05".into(), reason: "late retry".into(), until: None }).unwrap();
    assert_eq!(load(&runs, "aberg").unwrap().get(r).unwrap().status, Status::Abandoned);
    // A verified outcome still wins over abandonment: ground truth follows what happened.
    record(&runs, "aberg", fulfilled(r, "2026-12-01T12:10")).unwrap();
    let s = load(&runs, "aberg").unwrap();
    assert_eq!(s.get(r).unwrap().status, Status::Fulfilled);
    let text = std::fs::read_to_string(journal_path(&runs, "aberg").unwrap()).unwrap();
    assert_eq!(text.lines().count(), 6, "{text}");
}

#[test]
fn resume_transitions_suspended_work_to_in_progress() {
    let runs = tmp("resume-state");
    let r = "<a@x>";
    record(&runs, "aberg", observed(r, "2026-12-01T09:00", None, Priority::Normal)).unwrap();
    record(&runs, "aberg", Event::Started { request: r.into(), attempt: "1".into(), at: "2026-12-01T09:10".into() }).unwrap();
    assert_eq!(load(&runs, "aberg").unwrap().get(r).unwrap().status, Status::InProgress);
    record(&runs, "aberg", Event::Suspended { request: r.into(), at: "2026-12-01T09:20".into(), reason: "temporary failure".into(), until: Some("2026-12-01T11:00".into()) }).unwrap();
    assert_eq!(load(&runs, "aberg").unwrap().get(r).unwrap().status, Status::Suspended);
    record(&runs, "aberg", Event::Resumed { request: r.into(), at: "2026-12-01T09:30".into() }).unwrap();
    let c = load(&runs, "aberg").unwrap().get(r).unwrap().clone();
    assert_eq!((c.status, c.attempts), (Status::InProgress, 1));
    assert!(c.until.is_none() && c.reason.is_none());

    record(&runs, "aberg", Event::Suspended { request: r.into(), at: "2026-12-01T09:40".into(), reason: "temporary failure".into(), until: None }).unwrap();
    record(&runs, "aberg", Event::Started { request: r.into(), attempt: "2".into(), at: "2026-12-01T10:00".into() }).unwrap();
    let c = load(&runs, "aberg").unwrap().get(r).unwrap().clone();
    assert_eq!((c.status, c.attempts), (Status::InProgress, 2));
    assert!(c.reason.is_none() && c.until.is_none());
}

#[test]
fn suspended_without_resume_time_is_plannable_but_closed_work_is_not() {
    let events = [
        observed("open", "2026-12-01T08:00", None, Priority::Normal),
        observed("susp", "2026-12-01T08:00", None, Priority::High),
        Event::Suspended { request: "susp".into(), at: "2026-12-01T09:00".into(), reason: "failed attempt".into(), until: None },
        observed("later", "2026-12-01T08:00", None, Priority::Normal),
        Event::Suspended { request: "later".into(), at: "2026-12-01T09:00".into(), reason: "waiting".into(), until: Some("2026-12-03T09:00".into()) },
        observed("done", "2026-12-01T08:00", None, Priority::Normal),
        fulfilled("done", "2026-12-01T09:00"),
        observed("gone", "2026-12-01T08:00", None, Priority::Normal),
        Event::Abandoned { request: "gone".into(), at: "2026-12-01T09:00".into(), reason: "closed".into() },
    ];
    let s = replay(&events).unwrap();
    assert!(s.attention("2026-12-02T00:00").unwrap().iter().all(|c| c.request != "susp"), "attention still waits for resume");
    let plan: Vec<&str> = s.plannable("2026-12-02T00:00").unwrap().iter().map(|c| c.request.as_str()).collect();
    assert_eq!(plan, ["susp", "open"]);
    let plan: Vec<&str> = s.plannable("2026-12-03T00:00").unwrap().iter().map(|c| c.request.as_str()).collect();
    assert_eq!(plan, ["susp", "open"], "resume time still ahead");
    let plan: Vec<&str> = s.plannable("2026-12-03T10:00").unwrap().iter().map(|c| c.request.as_str()).collect();
    assert_eq!(plan, ["susp", "later", "open"]);
    assert!(s.plannable("noon").is_err());
}

#[test]
fn attention_ranking() {
    let events = [
        observed("plain-old", "2026-12-01T08:00", None, Priority::Normal),
        observed("plain-new", "2026-12-01T09:00", None, Priority::Normal),
        observed("due-late", "2026-12-01T09:00", Some("2026-12-03T17:00"), Priority::Normal),
        observed("due-soon", "2026-12-01T09:00", Some("2026-12-02T12:00"), Priority::Normal),
        observed("urgent", "2026-12-01T10:00", None, Priority::Urgent),
        observed("low-overdue", "2026-12-01T07:00", Some("2026-12-01T09:00"), Priority::Low),
        observed("done", "2026-12-01T07:00", None, Priority::Urgent),
        fulfilled("done", "2026-12-01T07:30"),
    ];
    let s = replay(&events).unwrap();
    let order: Vec<&str> = s.attention("2026-12-01T12:00").unwrap().iter().map(|c| c.request.as_str()).collect();
    assert_eq!(order, ["low-overdue", "urgent", "due-soon", "due-late", "plain-old", "plain-new"]);
    assert!(s.attention("noon").is_err());
}

#[test]
fn replay_is_deterministic() {
    let events = vec![
        observed("a", "2026-12-01T08:00", None, Priority::High),
        observed("b", "2026-12-01T08:30", Some("2026-12-01T12:00"), Priority::Normal),
        Event::Started { request: "a".into(), attempt: "1".into(), at: "2026-12-01T08:40".into() },
        Event::Started { request: "a".into(), attempt: "1".into(), at: "2026-12-01T08:41".into() },
        Event::Started { request: "a".into(), attempt: "2".into(), at: "2026-12-01T09:00".into() },
        fulfilled("b", "2026-12-01T09:30"),
    ];
    let one = replay(&events).unwrap();
    assert_eq!(one, replay(&events).unwrap());
    assert_eq!(one.get("a").unwrap().attempts, 2);
    let runs = tmp("determ");
    for e in &events {
        record(&runs, "aberg", e.clone()).unwrap();
    }
    assert_eq!(load(&runs, "aberg").unwrap(), one);
}

#[test]
fn torn_tail_ignored_and_trimmed_but_corruption_is_an_error() {
    let runs = tmp("torn");
    record(&runs, "aberg", observed("a", "2026-12-01T08:00", None, Priority::Normal)).unwrap();
    let p = journal_path(&runs, "aberg").unwrap();
    let mut f = OpenOptions::new().append(true).open(&p).unwrap();
    f.write_all(br#"{"id":"fulfilled:a","event":{"type":"fulf"#).unwrap();
    drop(f);
    assert_eq!(load(&runs, "aberg").unwrap().get("a").unwrap().status, Status::Open);
    record(&runs, "aberg", fulfilled("a", "2026-12-01T09:00")).unwrap();
    let text = std::fs::read_to_string(&p).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
    assert_eq!(load(&runs, "aberg").unwrap().get("a").unwrap().status, Status::Fulfilled);

    std::fs::write(&p, format!("{text}not json\n")).unwrap();
    assert!(load(&runs, "aberg").is_err());
    assert!(record(&runs, "aberg", observed("b", "2026-12-01T08:00", None, Priority::Normal)).is_err());
    // An id that does not match its event is rejected too.
    std::fs::write(&p, text.replace("fulfilled:a", "fulfilled:z")).unwrap();
    assert!(load(&runs, "aberg").is_err());
}

#[test]
fn concurrent_records_write_once() {
    let runs = tmp("race");
    record(&runs, "aberg", observed("a", "2026-12-01T08:00", None, Priority::Normal)).unwrap();
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let runs = runs.clone();
            std::thread::spawn(move || record(&runs, "aberg", fulfilled("a", "2026-12-01T09:00")).unwrap())
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let text = std::fs::read_to_string(journal_path(&runs, "aberg").unwrap()).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
}

#[test]
fn event_json_shape_is_stable() {
    let e = observed("<a@x>", "2026-12-01T09:00", Some("2026-12-02T09:00"), Priority::High);
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(v["type"], "observed");
    assert_eq!(v["priority"], "high");
    let back: Event = serde_json::from_value(v).unwrap();
    assert_eq!(back, e);
    let minimal: Event = serde_json::from_str(r#"{"type":"observed","request":"r","manager":"m","subject":"s","task":"t","at":"2026-12-01T09:00"}"#).unwrap();
    assert_eq!(minimal.id(), "observed:r");
    assert!(serde_json::from_str::<Event>(r#"{"type":"resumed","request":"r","at":"2026-12-01T09:00","extra":1}"#).is_err());
}
