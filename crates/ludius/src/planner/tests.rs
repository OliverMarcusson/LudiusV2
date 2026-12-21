use super::*;
use std::path::Path;

fn setup() -> std::path::PathBuf {
    // SAFETY: tests only read LUDIUS_DATA and LUDIUS_APPS, always set to the same values.
    unsafe {
        std::env::set_var("LUDIUS_DATA", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"));
        std::env::set_var("LUDIUS_MAIL_BACKEND", "exchange");
        std::env::set_var("LUDIUS_APPS", "edge,excel,explorer,notepad,outlook,powerpoint,powershell,wordpad");
        std::env::set_var("LUDIUS_SCENARIO", "none");
        std::env::set_var("LUDIUS_MAIL_DOMAIN", "ludius.test");
    }
    let dir = std::env::temp_dir().join(format!("ludius-planner-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn item(template: &str, at: &str, params: &[(&str, &str)]) -> PlanItem {
    PlanItem { template: template.into(), at: at.into(), params: params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), ..Default::default() }
}

#[test]
fn move_needs_the_exact_owned_destination() {
    setup();
    let t = &templates().unwrap()["explorer_rename_move"];
    let it = item("explorer_rename_move", "09:00", &[("file_name", "report"), ("file_ext", "txt"), ("new_name", "final"), ("folder_name", "Review-08")]);
    let mut owned = BTreeMap::from([(r"documents\report.txt".into(), String::new()), (r"documents\review-088".into(), String::new())]);
    assert!(check::owned_problem(&it, t, &owned, "2027-01-13", &[]).is_some());
    owned.insert(r"documents\review-08".into(), String::new());
    assert!(check::owned_problem(&it, t, &owned, "2027-01-13", &[]).is_none());
}

#[test]
fn office_creation_normalizes_one_format_suffix() {
    for (template, ext) in [("word_short_document", ".DOCX"), ("excel_new_workbook", ".xlsx")] {
        let mut it = item(template, "09:00", &[("file_name", &format!("report{ext}"))]);
        it.normalize().unwrap();
        it.normalize().unwrap();
        assert_eq!(it.params["file_name"], "report");
        for bad in [ext.to_owned(), format!("report{ext}{ext}")] {
            it.params.insert("file_name".into(), bad);
            assert!(it.normalize().is_err());
        }
    }
}

fn plan(items: Vec<PlanItem>) -> DayPlan {
    DayPlan { persona: "aberg".into(), date: "2026-10-28".into(), items }
}

#[test]
fn new_plan_is_published_once_and_never_replaced() {
    let root = setup();
    let world = World::new(&root);
    let p = plan(vec![item("notepad_write_note", "09:00", &[("file_name", "standup notes"), ("body", "one\r\ntwo")])]);
    let path = world.save_plan(&p, &templates().unwrap(), true).unwrap();
    let mut back = load_plan(&path, false).unwrap();
    assert_eq!(back.items[0].params["body"], "one\ntwo");
    back.items[0].params["body"] = "one\r\ntwo".into();
    assert_eq!(back, p);
    let before = std::fs::read(&path).unwrap();
    assert!(world.save_plan(&p, &templates().unwrap(), true).unwrap_err().to_string().contains("already exists"));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(std::fs::read_dir(path.parent().unwrap()).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    // the journal holds the content once; a repair adds nothing
    assert_eq!(world.history("aberg").unwrap(), vec!["standup notes".to_string()]);
    assert_eq!(world.repair_history(&p, &templates().unwrap()).unwrap(), 0);
    std::fs::write(&world.history_path, "{\"date\": 1}\n").unwrap();
    assert!(world.history("aberg").is_err(), "a malformed history row is an error, never skipped");
}

#[test]
fn duplicate_slots_are_refused_or_dropped_for_history() {
    let root = setup();
    let p = plan(vec![item("break", "10:00", &[]), item("break", "10:00", &[])]);
    let path = root.join("plans").join("2026-10-28-aberg.yaml");
    dump(&path, &p, false).unwrap();
    assert!(load_plan(&path, false).unwrap_err().to_string().contains("share a time and template"));
    assert!(load_plan(&path, true).unwrap().items.is_empty());
}

#[test]
fn owned_files_follow_done_items_only() {
    let root = setup();
    let world = World::new(&root);
    let day1 = DayPlan { date: "2026-10-20".into(), ..plan(vec![item("notepad_write_note", "09:00", &[("file_name", "Kept"), ("body", "x")]), item("notepad_write_note", "10:00", &[("file_name", "never saved"), ("body", "x")])]) };
    dump(&world.plan_path("aberg", &day1.date), &day1, false).unwrap();
    let log = world.day_log("aberg", &day1.date);
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "{\"event\":\"item_end\",\"at\":\"09:00\",\"template\":\"notepad_write_note\",\"status\":\"done\"}\nnot json\n{\"event\":\"item_end\",\"at\":\"10:00\",\"template\":\"notepad_write_note\",\"status\":\"abandoned\"}\n").unwrap();
    let owned = owned_files(&root, "aberg", "2026-10-28").unwrap();
    assert_eq!(owned.into_iter().collect::<Vec<_>>(), vec![(r"documents\kept.txt".to_string(), "2026-10-20".to_string())]);
    assert!(owned_files(&root, "aberg", "2026-10-20").unwrap().is_empty(), "only days before `before`");

    // recycling: own file, untouched for RECYCLE_AGE_DAYS
    let ts = templates().unwrap();
    let t = &ts["explorer_recycle_file"];
    let owned = owned_files(&root, "aberg", "2026-10-28").unwrap();
    let rec = item("explorer_recycle_file", "11:00", &[("file_name", "kept"), ("file_ext", "txt")]);
    assert_eq!(owned_problem(&rec, t, &owned, "2026-10-28", &[]), None);
    assert!(owned_problem(&rec, t, &owned, "2026-10-22", &[]).unwrap().contains("untouched"));
    let other = item("explorer_recycle_file", "11:00", &[("file_name", "someone else"), ("file_ext", "txt")]);
    assert!(owned_problem(&other, t, &owned, "2026-10-28", &[]).unwrap().contains("own files"));
}

#[test]
fn item_checks() {
    setup();
    let ts = templates().unwrap();
    let policy = crate::policy::Policy::default();
    let problem = |it: &PlanItem| item_problem(it, &ts, &policy, "aberg", &[], &[]).unwrap();
    assert_eq!(problem(&item("notepad_write_note", "09:00", &[("file_name", "standup notes"), ("body", "first\nsecond")])), None);
    assert!(problem(&item("notepad_write_note", "09:00", &[("file_name", "a:b"), ("body", "x")])).unwrap().contains("valid file name"));
    assert!(problem(&item("notepad_write_note", "09:00", &[("file_name", "CON"), ("body", "x")])).unwrap().contains("valid file name"));
    assert!(problem(&item("notepad_write_note", "09:00", &[("file_name", "caf\u{e9}"), ("body", "x")])).unwrap().contains("non-ASCII"));
    assert!(problem(&item("nope", "09:00", &[])).unwrap().contains("unknown template"));
    assert!(problem(&item("break", "09:00", &[])).unwrap().contains("1-120"));
    assert!(problem(&item("notepad_write_note", "09:00", &[("file_name", "x")])).is_some(), "missing body");

    assert_eq!(check::grid("Item\tQty\nApples\t3"), None);
    assert!(check::grid("Apples\nApp").unwrap().contains("complete"));
    assert!(check::grid("1.5").is_some());
    assert_eq!(check::office_text("Budget review done", 10), None);
    assert!(check::office_text("1. first point", 10).is_some());
    assert!(check::office_text("Meet on Tues", 10).unwrap().contains("complete"));

    let m = |date: &str, start: &str, end: &str| {
        check::meeting(&[("location", "Room 2"), ("date", date), ("start", start), ("end", end)].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    };
    assert_eq!(m("2026-10-29", "10:00", "11:00"), None);
    assert!(m("2026-10-31", "10:00", "11:00").unwrap().contains("weekday"));
    assert!(m("2026-10-29", "16:30", "17:30").is_some());
    let mut inv = item("x", "09:00", &[("date", "2026-10-28")]);
    assert!(check::meeting_day(&inv, "2026-10-28").is_some());
    inv.params["date"] = "2026-11-11".into();
    assert_eq!(check::meeting_day(&inv, "2026-10-28"), None);
    inv.params["date"] = "2026-11-12".into();
    assert!(check::meeting_day(&inv, "2026-10-28").is_some());

    assert_eq!(taken_names([r"Documents\Report.final.docx "], true), ["report.final", "report.final.docx"].map(String::from).into());
}


#[test]
fn requests_use_the_primary_recipients_completed_files() {
    let root = setup();
    let world = World::new(&root);
    let prior = DayPlan { persona: "bek".into(), date: "2026-10-20".into(), ..plan(vec![
        item("notepad_write_note", "09:00", &[("file_name", "Rates"), ("body", "x")]),
        item("notepad_write_note", "10:00", &[("file_name", "Missing"), ("body", "x")]),
    ]) };
    dump(&world.plan_path("bek", &prior.date), &prior, false).unwrap();
    let log = world.day_log("bek", &prior.date);
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, concat!(
        "{\"event\":\"item_end\",\"at\":\"09:00\",\"template\":\"notepad_write_note\",\"status\":\"done\"}\n",
        "{\"event\":\"item_end\",\"at\":\"10:00\",\"template\":\"notepad_write_note\",\"status\":\"abandoned\"}\n",
    )).unwrap();
    let files = RecipientFiles::for_users(&root, &["bek".into()].into(), "2026-10-28", &Default::default()).unwrap();
    assert_eq!(files.recent().unwrap(), r#"{"bek":["rates.txt"]}"#);
    let problem = |to: &str, text: &str| files.problem(&item("chat_direct_message", "09:00", &[("to", to), ("message", text)]));
    assert!(problem("bek", "Could you send me Rates.txt?").is_none());
    assert!(problem("other", "Could you send me Rates.txt?").is_some());
    assert!(problem("bek", "Please share rates.txt and missing.txt.").is_some());
    assert!(problem("bek", "Please share old-rates.txt.").is_some());
    assert!(problem("bek", "I read rates.txt. Could you send me the purchase order list?").is_some());
    assert!(problem("bek", "Sofia, could you send me the open purchase order list?").is_some());
    assert!(problem("bek", "I will send you my report tomorrow.").is_none());
    assert!(problem("bek", "Who handles the purchase order list?").is_none());

    #[cfg(feature = "mail")]
    {
        let story = serde_json::json!({"company":"Acme","city":"Town","summary":"s","projects":[],"events":[],
            "accounts":["aberg","bek"],"people":[{"name":"Bo Ek","user":"bek","role":"Clerk","department":"Finance"}]});
        dump(&root.join("world/narrative.yaml"), &story, false).unwrap();
        let path = world.plan_path("aberg", "2026-10-28");
        let mail = |body: &str| item("outlook_send_mail", "09:00", &[("to", "bek@ludius.test"), ("to_name", "Bo Ek"),
            ("subject", "Invoice review"), ("body", body)]);
        let ctx = Context { templates: templates().unwrap(), recipient_files: files, people: [("bek".into(), "Bo Ek".into())].into(),
            colleagues: ["bek".into()].into(), user: "aberg".into(), day: "2026-10-28".into(), ..Default::default() };
        for body in ["Please share Missing.txt.", "I need the transducer part numbers.\nCan you send them over today?"] {
            let bad = plan(vec![mail(body)]);
            assert!(validate(&bad.items, &ctx).unwrap()[0].1.contains("exact recorded filename"));
            dump(&path, &bad, false).unwrap();
            assert!(load_plan(&path, false).unwrap_err().to_string().contains("exact recorded filename"));
            assert!(load_plan(&path, true).is_ok());
        }
        let good = plan(vec![mail("Please share Rates.txt.")]);
        assert!(validate(&good.items, &ctx).unwrap().is_empty());
        dump(&path, &good, false).unwrap();
        load_plan(&path, false).unwrap();
    }
}

#[test]
fn near_duplicate_matches_difflib() {
    let ratio = |a: &str, b: &str| {
        let norm = |s: &str| re("[a-z0-9]+").find_iter(&s.to_lowercase()).map(|m| m.as_str()).collect::<Vec<_>>().join(" ").chars().collect::<Vec<_>>();
        let (a, b) = (norm(a), norm(b));
        2.0 * validate::matched(&a, &b) as f64 / (a.len() + b.len()) as f64
    };
    // difflib.SequenceMatcher(None, a, b, autojunk=False).ratio() on the normalized strings
    for (a, b, want) in [
        ("Quarterly budget review notes for March", "quarterly budget review note for march!", 0.987012987012987),
        ("Send the Q3 numbers to Anna", "Send Q3 figures to Anna please", 0.6666666666666666),
        ("abcabcabcabc xyz", "xyzabc abcabcab", 0.5161290322580645),
        ("meeting about the new office move", "office move: new meeting about it", 0.46153846153846156),
    ] {
        assert!((ratio(a, b) - want).abs() < 1e-12, "{a:?} {b:?}: {} != {want}", ratio(a, b));
    }
    let earlier = vec!["Send Q3 figures to Anna please".to_string(), "quarterly budget review note for march!".to_string()];
    assert_eq!(near_duplicate("Quarterly budget review notes for March", &earlier), Some(&earlier[1]));
    assert_eq!(near_duplicate("Send the Q3 numbers to Anna", &earlier), None);
}

#[test]
fn day_slots_are_seeded_and_spaced() {
    setup();
    let persona: crate::tasks::Persona = crate::tasks::load_yaml(&crate::paths::data().join("personas").join("aberg.yaml")).unwrap();
    let person = |name: &str, user: &str| Person { name: name.into(), role: "Clerk".into(), department: "Finance".into(), user: user.into(), manager: String::new() };
    let narrative = Narrative {
        company: "Acme".into(),
        city: "Town".into(),
        summary: "s".into(),
        // bek is the persona's manager, not a persona account: still a recipient
        people: vec![Person { manager: "bek".into(), ..person(&persona.name, &persona.user) }, person("Bo Ek", "bek")],
        channels: Default::default(),
        shares: Default::default(),
        projects: vec![],
        events: vec![],
        revised: String::new(),
        accounts: vec![persona.user.clone()],
        history: vec![],
    };
    let mut d = Day {
        narrative: &narrative,
        persona: &persona,
        date: chrono::NaiveDate::from_ymd_opt(2026, 10, 28).unwrap(),
        world: String::new(),
        waiting_chat: Some(Default::default()),
        history: vec![],
        policy: Default::default(),
        scenario: None,
        followups: Default::default(),
        existing: vec![],
        mail_threads: Default::default(),
        inbox: Default::default(),
        group_mail: Default::default(),
        desk: None,
        replyable: Default::default(),
        recipient_files: Default::default(),
        owned: Default::default(),
        invites: Default::default(),
        unread: Default::default(),
        taken: vec![],
        attached: Default::default(),
    };
    let ts = role_templates(&templates().unwrap(), &persona);
    let slots = || make::day_slots(&d, &ts, vec!["general".into()], &Default::default(), &Default::default(), &[]).unwrap();
    let items = slots();
    assert_eq!(items, slots(), "same persona and day, same slots");
    let lunch: Vec<_> = items.iter().filter(|it| it.template == BREAK).collect();
    assert_eq!(lunch.len(), 1);
    let work: Vec<i64> = items.iter().filter(|it| it.template != BREAK).map(|it| minutes(&it.at)).collect();
    assert!((5..=8).contains(&work.len()), "{items:?}");
    assert!(work.windows(2).all(|w| w[1] - w[0] >= 15), "{items:?}");
    assert!(work.iter().all(|m| *m >= minutes(&persona.hours.0) + 10 && *m < minutes(&persona.hours.1) - 30));
    assert!(items.iter().any(|it| it.params.contains_key("to")), "{items:?}");
    for it in items.iter().filter(|it| it.params.contains_key("to")) {
        assert_eq!(it.params["to"], format!("bek@{}", crate::mail::domain()));
    }
    let dms = ts.iter().filter(|(_, t)| t.cap() == "chat.dm").map(|(k,t)| (k.clone(),t.clone())).collect();
    d.waiting_chat = Some(BTreeSet::from(["bek".to_string()]));
    let quiet = make::day_slots(&d, &dms, vec![], &Default::default(), &Default::default(), &[]).unwrap();
    assert!(quiet.iter().all(|it| it.template == BREAK));
    let replies = ts.into_iter().filter(|(_, t)| t.cap() == "mail.reply").collect();
    let key = ("bek".to_string(), "Lead times".to_string());
    d.inbox.insert(key.clone());
    let no_reply = make::day_slots(&d, &replies, vec![], &Default::default(), &Default::default(), &[]).unwrap();
    assert!(no_reply.iter().all(|it| it.template == BREAK));
    d.replyable.insert(key.clone());
    let one_reply = make::day_slots(&d, &replies, vec![], &Default::default(), &Default::default(), &[]).unwrap();
    assert_eq!(one_reply.iter().filter(|it| it.template != BREAK).count(), usize::from(cfg!(feature = "mail")));

    let load = |name| crate::tasks::load_template(&crate::tasks::office_fixture(name)).unwrap();
    let group = BTreeMap::from([("outlook_reply_all_mail".into(), load("outlook_reply_all_mail"))]);
    let work = |d: &Day, ts| make::day_slots(d, ts, vec![], &Default::default(), &Default::default(), &[]).unwrap()
        .into_iter().filter(|it| it.template != BREAK).collect::<Vec<_>>();
    assert!(work(&d, &group).is_empty());
    d.group_mail.insert(key);
    assert_eq!(work(&d, &group)[0].params["subject"], "Lead times");

    let desk = ["edge_desk_pdf", "edge_desk_update", "edge_desk_print", "edge_desk_create"]
        .into_iter().map(|name| (name.into(), load(name))).collect();
    assert!(work(&d, &desk).is_empty());
    let mut record = serde_json::json!({"kind":"Document","ref":"DOC-501","assignee":persona.user,"version":1,"state":"Submitted"});
    d.desk = Some(vec![record.clone(), record.clone()]);
    let review = work(&d, &desk);
    assert_eq!(review.len(), 2);
    assert_eq!(review[0].template, "edge_desk_pdf");
    assert_eq!(review[1].params["action"], "Respond");
    assert_eq!(review[1].params["version"], "1");
    assert_eq!(super::load::desk_review(&review[1], &review, &desk), Some(&review[0]));
    let mut stale = review.clone();
    stale[0].params.insert("version".into(), "2".into());
    assert!(super::load::desk_review(&review[1], &stale, &desk).is_none());
    record["state"] = "Responded".into();
    record["version"] = 2.into();
    record["assignee"] = "bek".into();
    d.desk = Some(vec![record.clone()]);
    assert!(work(&d, &desk).is_empty());
    record["assignee"] = persona.user.clone().into();
    d.desk = Some(vec![record.clone()]);
    assert_eq!(work(&d, &desk)[0].template, "edge_desk_update");
    record["needs_print"] = true.into();
    d.desk = Some(vec![record.clone()]);
    let close = work(&d, &desk);
    assert_eq!(close[0].template, "edge_desk_print");
    assert_eq!(close[1].params["action"], "Close record");
    assert_eq!(close[1].params["version"], "2");
    record["state"] = "Closed".into();
    d.desk = Some(vec![record]);
    assert!(work(&d, &desk).is_empty());

    let mut team = narrative.clone();
    team.accounts.push("bek".into());
    d.narrative = &team;
    d.date = chrono::NaiveDate::from_ymd_opt(2027, 1, 18).unwrap();
    let mut requests = Vec::new();
    for _ in 0..5 {
        requests.extend(work(&d, &desk));
        d.date = d.date.succ_opt().unwrap();
    }
    assert!(!requests.is_empty());
    assert!(requests.iter().all(|it| it.template == "edge_desk_create" && it.params["to_name"] == "Bo Ek"));
}

#[test]
fn validate_rejects_collisions_and_repeats() {
    setup();
    let ctx = Context { templates: templates().unwrap(), existing: vec![r"Documents\Budget.xlsx".into()], history: vec!["old weekly summary of sales".into()], ..Default::default() };
    let note = |at: &str, name: &str, body: &str| item("notepad_write_note", at, &[("file_name", name), ("body", body)]);
    let items = [
        note("09:00", "Team lunch plan", "x"),
        note("10:00", "team lunch plan", "y"),
        note("11:00", "budget", "z"),
        note("12:00", "Old weekly summary of sales", "w"),
        note("09:00", "Another note", "v"),
    ];
    let got: Vec<usize> = validate(&items, &ctx).unwrap().into_iter().map(|(i, _)| i).collect();
    assert_eq!(got, vec![1, 2, 3, 4]);
}

#[test]
fn addons_gate_their_templates() {
    setup();
    assert_eq!(super::missing_addon("file.share").is_none(), crate::share::available());
    assert_eq!(super::missing_addon("chat.dm").is_none(), crate::chat::available());
    assert_eq!(super::missing_addon("file.download").is_none(), super::intranet_available());
    assert_eq!(super::missing_addon("web.lookup").is_none(), super::intranet_available());
    assert_eq!(super::missing_addon("mail.send").is_none(), cfg!(feature = "mail"));
    assert_eq!(super::missing_addon("calendar.invite").is_none(), cfg!(feature = "mail"));
    assert_eq!(super::missing_addon("file.edit"), None);
}

#[test]
#[cfg(feature = "mail")]
fn validate_rejects_opening_a_mail_filed_earlier() {
    setup();
    let ctx = Context { templates: templates().unwrap(), colleagues: ["bek".to_string()].into(), inbox: [("bek".to_string(), "Lead times".to_string())].into(), ..Default::default() };
    let mail = |t: &str, at: &str, extra: &[(&str, &str)]| { let s = format!("bek@{}", crate::mail::domain()); item(t, at, &[&[("sender", s.as_str()), ("subject", "Lead times")], extra].concat()) };
    let items = [mail("outlook_file_mail", "09:00", &[("folder", "Suppliers")]), mail("outlook_read_mail", "14:40", &[])];
    let got = validate(&items, &ctx).unwrap();
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, 1);
    assert!(got[0].1.contains("filed"), "{got:?}");

    // Deleting or archiving 0..N mails: 0 is valid, 2 in one sitting is valid, and later items cannot open any removed mail.
    let s = format!("bek@{}", crate::mail::domain());
    let ctx2 = Context {
        templates: templates().unwrap(),
        colleagues: ["bek".to_string()].into(),
        inbox: [("bek".to_string(), "Lead times".to_string()), ("bek".to_string(), "Stock sheet".to_string())].into(),
        ..Default::default()
    };
    for cleaner in ["outlook_delete_mail", "outlook_archive_mail"] {
        // 0 targets is valid (inbox check with nothing to clean).
        let zero = [item(cleaner, "09:00", &[("targets", "")])];
        assert!(validate(&zero, &ctx2).unwrap().is_empty(), "{cleaner} 0-target should pass");

        // 2 targets in one sitting is valid, and reading either later is rejected.
        let batch = format!("{s}|Lead times\n{s}|Stock sheet");
        let ok_batch = [item(cleaner, "09:00", &[("targets", batch.as_str())])];
        assert!(validate(&ok_batch, &ctx2).unwrap().is_empty(), "{cleaner} 2-target should pass");

        let clash = [item(cleaner, "09:00", &[("targets", batch.as_str())]), mail("outlook_read_mail", "14:40", &[])];
        let got = validate(&clash, &ctx2).unwrap();
        assert_eq!(got.len(), 1, "{cleaner}: {got:?}");
        assert_eq!(got[0].0, 1);
        assert!(got[0].1.contains("Inbox"), "{cleaner}: {got:?}");
    }
}

#[test]
fn non_prose_identifiers_skip_dedup_but_keep_collision_checks() {
    setup();
    let ts = templates().unwrap();
    // Intranet download page/file_name are fixed server picks, not LLM prose
    let dl = item("edge_download_file", "09:00", &[("page", "Month-end close checklist and timetable"), ("file_name", "Close timetable October 2026.csv")]);
    assert!(content_values(&dl, &ts).is_empty());
    assert_eq!(targets(&dl, &ts), vec![("file_name".into(), "Close timetable October 2026.csv".into())]);
    // Meeting room location is reusable across days, while subject/body are still prose-deduped
    let inv = item("outlook_send_invite", "10:00", &[("to", "bek@ludius.test"), ("to_name", "Bo Ek"), ("subject", "Quarterly planning sync"), ("location", "Warehouse conference room"), ("date", "2026-11-02"), ("start", "10:00"), ("end", "10:30"), ("body", "Let us align on Q4 targets.")]);
    let vals = content_values(&inv, &ts);
    assert!(!vals.iter().any(|v| v == "Warehouse conference room"), "{vals:?}");
    assert!(vals.iter().any(|v| v == "Quarterly planning sync"), "{vals:?}");
    // word_save_as_copy new_name is expected to be a version of file_name, so skip near-dup but still check collisions
    let copy = item("word_save_as_copy", "11:00", &[("file_name", "year-end close notes"), ("new_name", "year-end close notes v2"), ("body", "Added Q4 appendix items.")]);
    let cvals = content_values(&copy, &ts);
    assert!(!cvals.iter().any(|v| v.contains("year-end close")), "{cvals:?}");
    assert_eq!(targets(&copy, &ts), vec![("new_name".into(), "year-end close notes v2".into())]);
}

#[test]
fn slots_prefill_downloads_and_avoid_recycle_conflicts() {
    setup();
    let persona: crate::tasks::Persona = crate::tasks::load_yaml(&crate::paths::data().join("personas").join("aberg.yaml")).unwrap();
    let narrative = Narrative {
        company: "Acme".into(),
        city: "Town".into(),
        summary: "s".into(),
        people: vec![Person { name: persona.name.clone(), role: "Clerk".into(), department: "Finance".into(), user: persona.user.clone(), manager: String::new() }],
        channels: Default::default(),
        shares: Default::default(),
        projects: vec![],
        events: vec![],
        revised: String::new(),
        accounts: vec![persona.user.clone()],
        history: vec![],
    };
    let all = templates().unwrap();
    let dl_only: BTreeMap<_, _> = all.iter().filter(|(_, t)| t.cap() == "file.download").map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut d = Day {
        narrative: &narrative,
        persona: &persona,
        date: chrono::NaiveDate::from_ymd_opt(2026, 10, 28).unwrap(),
        world: String::new(),
        waiting_chat: Some(Default::default()),
        history: vec![],
        policy: Default::default(),
        scenario: None,
        followups: Default::default(),
        existing: vec![],
        mail_threads: Default::default(),
        inbox: Default::default(),
        group_mail: Default::default(),
        desk: None,
        replyable: Default::default(),
        recipient_files: Default::default(),
        owned: BTreeMap::from([(r"documents\old_note.txt".into(), "2026-10-20".into())]),
        invites: Default::default(),
        unread: Default::default(),
        taken: vec![],
        attached: Default::default(),
    };
    let dl_slots = make::day_slots(&d, &dl_only, vec![], &Default::default(), &Default::default(), &[]).unwrap();
    let work: Vec<_> = dl_slots.iter().filter(|it| it.template != BREAK).collect();
    assert!(!work.is_empty());
    for it in &work {
        assert!(!it.params.get("page").unwrap_or(&String::new()).is_empty());
        assert!(!it.params.get("file_name").unwrap_or(&String::new()).is_empty());
    }
    let paired = all.iter().filter(|(k, _)| matches!(k.as_str(), "edge_download_file" | "explorer_file_download")).map(|(k,t)| (k.clone(), t.clone())).collect();
    let mut tasks = make::day_slots(&d, &paired, vec![], &Default::default(), &Default::default(), &[]).unwrap();
    tasks.retain(|it| it.template != BREAK);
    assert_eq!(tasks.len(), 2);
    let source = check::producer(&tasks[1], &tasks, &paired).unwrap();
    assert_eq!(source.0.template, "edge_download_file");
    assert_eq!(source.0.params["file_name"], tasks[1].params["file_name"]);
    tasks[0].interrupt = true;
    assert!(check::producer(&tasks[1], &tasks, &paired).is_none());
    tasks[0].interrupt = false;
    tasks[1].params.insert("file_name".into(), "unrelated.csv".into());
    assert!(check::producer(&tasks[1], &tasks, &paired).is_none());
    // Recycling the only owned file must not conflict with another own-file slot on the same day
    let own_only: BTreeMap<_, _> = all.iter().filter(|(k, _)| matches!(k.as_str(), "explorer_recycle_file" | "explorer_rename_move")).map(|(k, v)| (k.clone(), v.clone())).collect();
    for day in 1..=10 {
        d.date = chrono::NaiveDate::from_ymd_opt(2026, 11, day).unwrap();
        let items = make::day_slots(&d, &own_only, vec![], &Default::default(), &Default::default(), &[]).unwrap();
        let work: Vec<_> = items.iter().filter(|it| it.template != BREAK).collect();
        if let Some(rec) = work.iter().find(|it| it.template == "explorer_recycle_file") {
            let f = rec.params.get("file_name").unwrap();
            assert!(!work.iter().any(|it| it.template != "explorer_recycle_file" && it.params.get("file_name") == Some(f)), "{work:?}");
        }
    }
}

/// The Excel total/sort/filter and Explorer lookup proposals load with the shared checks, stay out of the
/// planner catalog until admitted, and plan-load validation rejects bad parameters.
#[test]
fn sheet_and_find_validate() {
    setup();
    let names = ["excel_add_total", "excel_sort_table", "excel_filter_table", "explorer_find_old_file"];
    let mut ts = BTreeMap::new();
    for n in names {
        let t = crate::tasks::load_template(&crate::tasks::office_fixture(n)).unwrap();
        let inst = crate::tasks::TaskInstance { template: n.into(), params: t.example.clone(), ..Default::default() };
        crate::tasks::Task::new(t.clone(), inst, &mut <rand::rngs::StdRng as rand::SeedableRng>::seed_from_u64(0)).unwrap();
        ts.insert(n.to_string(), t);
    }
    let policy = crate::policy::Policy::default();
    let problem = |it: &PlanItem| item_problem(it, &ts, &policy, "aberg", &[], &[]).unwrap();
    let total = |column: &str, label: &str| item("excel_add_total", "09:00", &[("file_name", "budget"), ("column", column), ("label", label)]);
    assert_eq!(problem(&total("Amount", "Total")), None);
    assert!(problem(&total("Amount", "12")).unwrap().contains("label"));
    assert!(problem(&total("", "Total")).is_some());
    let sort = |order: &str| item("excel_sort_table", "09:00", &[("file_name", "budget"), ("column", "Item"), ("order", order)]);
    assert_eq!(problem(&sort("descending")), None);
    assert!(problem(&sort("random")).unwrap().contains("ascending or descending"));
    let filter = item("excel_filter_table", "09:00", &[("file_name", "budget"), ("column", "Item"), ("value", "pens")]);
    assert_eq!(problem(&filter), None);
    assert!(problem(&item("excel_add_total", "09:00", &[("file_name", "budget"), ("column", "Amount"), ("label", "Total"), ("total_cell", "Z9")])).is_some(), "derived cells are never planned");
    let find = |ext: &str, q: &str| item("explorer_find_old_file", "09:00", &[("file_name", "Q3 supplier review"), ("file_ext", ext), ("search_query", q)]);
    assert_eq!(problem(&find("docx", "supplier rev")), None);
    assert!(problem(&find("txt", "supplier")).unwrap().contains("file_ext"));
    assert!(problem(&find("docx", "budget")).unwrap().contains("search_query"));

    // both act on an own file; the lookup only on one untouched for RECYCLE_AGE_DAYS
    let owned = BTreeMap::from([(r"documents\budget.xlsx".to_string(), "2026-10-20".to_string()), (r"documents\q3 supplier review.docx".to_string(), "2026-10-20".to_string())]);
    assert_eq!(owned_problem(&filter, &ts["excel_filter_table"], &owned, "2026-10-28", &[]), None);
    let other = item("excel_sort_table", "09:00", &[("file_name", "someone else"), ("column", "Item"), ("order", "ascending")]);
    assert!(owned_problem(&other, &ts["excel_sort_table"], &owned, "2026-10-28", &[]).unwrap().contains("own files"));
    let t = &ts["explorer_find_old_file"];
    assert_eq!(owned_problem(&find("docx", "supplier"), t, &owned, "2026-10-28", &[]), None);
    assert!(owned_problem(&find("docx", "supplier"), t, &owned, "2026-10-21", &[]).unwrap().contains("untouched"));
    assert!(owned_problem(&find("pptx", "supplier"), t, &owned, "2026-10-28", &[]).unwrap().contains("look up"));
}
