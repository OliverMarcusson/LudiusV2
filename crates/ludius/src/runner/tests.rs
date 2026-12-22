use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use ludius_proto::v1::Rect;

use super::*;
use crate::decisions::{Decision, Options};
use crate::options::Opt;

#[test]
fn only_first_cold_outlook_after_jump_claims_a_start() -> Result<()> {
    let agent = Fake::default();
    let log = log();
    let mut r = runner(&agent, &log);
    let path = std::env::temp_dir().join(format!("ludius-outlook-{}", rand::random::<u64>()));
    assert_eq!(r.wait_for_outlook("outlook")?, Duration::ZERO);
    r.outlook_start = Some(path.clone());
    assert_eq!(r.wait_for_outlook("explorer")?, Duration::ZERO);
    r.snap.apps.push(ludius_proto::v1::Window { process_name: "OUTLOOK.EXE".into(), ..Default::default() });
    assert_eq!(r.wait_for_outlook("outlook")?, Duration::ZERO);
    assert!(!path.exists());
    r.snap.apps.clear();
    r.wait_for_outlook("outlook")?;
    assert!(r.outlook_start.is_none());
    let first = std::fs::read_to_string(&path)?.parse::<i64>()?;
    assert_eq!(outlook_wait(&path, || first + 12_000)?, Some(Duration::from_secs(33)));
    assert_eq!(outlook_wait(&path, || first + 45_000)?, None);
    assert_eq!(outlook_wait(&path, || first + 45_000)?, Some(Duration::from_secs(45)));
    std::fs::remove_file(&path)?;
    std::fs::remove_file(path.with_extension("lock"))?;
    Ok(())
}

#[test]
fn text_recovery_excludes_history_commands_only() {
    let choice = |role: &str, name: &str| Opt {
        kind: "click".into(),
        element: Some(ludius_proto::v1::Element { role: role.into(), name: name.into(), ..Default::default() }),
        ..Default::default()
    };
    assert!(steps::history_command(&choice("button", "Undo")));
    assert!(steps::history_command(&choice("split button", "Redo")));
    assert!(!steps::history_command(&choice("edit", "Undo")));
    assert!(!steps::history_command(&choice("button", "Cancel")));
}

#[derive(Default)]
struct Fake {
    snapshot: RefCell<Option<Snapshot>>,
    shot: RefCell<Vec<u8>>,
    size: Cell<(i32, i32)>,
    pos: Cell<(i32, i32)>,
    offset: Cell<i32>,
    chords: RefCell<Vec<Vec<u32>>>,
    clicks: Cell<usize>,
    after_click: RefCell<Option<Snapshot>>,
}

impl Agent for Fake {
    fn vm(&self) -> &str {
        "t"
    }
    fn move_to(&self, x: i32, y: i32, _: u32) -> Result<i64> {
        self.pos.set((x + self.offset.get(), y));
        Ok(0)
    }
    fn click(&self, _: u32) -> Result<i64> {
        self.clicks.set(self.clicks.get() + 1);
        if let Some(next) = self.after_click.borrow_mut().take() {
            *self.snapshot.borrow_mut() = Some(next);
        }
        if let Some(s) = self.snapshot.borrow_mut().as_mut()
            && s.windows.iter().any(|w| w.no_tree && !w.elevated_unreadable)
        {
            s.windows.clear();
        }
        Ok(0)
    }
    fn chord(&self, vks: Vec<u32>) -> Result<i64> {
        self.chords.borrow_mut().push(vks);
        Ok(0)
    }
    fn type_text(&self, _: &str, _: u32, _: u32) -> Result<i64> {
        Ok(0)
    }
    fn scroll(&self, _: i32) -> Result<i64> {
        Ok(0)
    }
    fn ctrl_alt_del(&self) -> Result<i64> {
        Ok(0)
    }
    fn observe(&self, _: bool, _: u32, _: u32) -> Result<Snapshot> {
        if let Some(s) = &*self.snapshot.borrow() {
            return Ok(s.clone());
        }
        let ((w, h), (x, y)) = (self.size.get(), self.pos.get());
        Ok(Snapshot { screen_width: w, screen_height: h, dpi: 96, cursor_x: x, cursor_y: y, ..Default::default() })
    }
    fn screenshot(&self) -> Result<Vec<u8>> {
        Ok(self.shot.borrow().clone())
    }
}

#[test]
fn guarded_submit_rechecks_the_live_draft_before_pressing_enter() -> Result<()> {
    use ludius_proto::v1::Window;
    let agent = Fake::default();
    let log = log();
    let mut r = runner(&agent, &log);
    let t = crate::tasks::load_template(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/templates/chat_direct_message.yaml"))?;
    let mut inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), ..Default::default() };
    inst.params.insert("to_name".into(), "Mikael Bergström".into());
    inst.params.insert("to".into(), format!("mbergstrom@{}", crate::mail::domain()));
    let task = Task::new(t, inst, &mut StdRng::seed_from_u64(0))?;
    assert_eq!(task.values["chat_account"], "mbergstrom");
    assert_eq!(task.subgoal("open_conversation")?.text.as_deref(), Some("chat_account"));
    let sg = task.subgoal("send_message")?;
    assert_eq!(steps::guarded_key(&task, &sg), Some("Enter"));
    assert_eq!(steps::guarded_key(&task, &task.subgoal("open_conversation")?), None);
    let draft = Element { name: format!("Write to {}", task.values["to_name"]), value: task.values["message"].clone(),
        focused: true, enabled: true, role: "edit".into(), actions: vec!["value".into()],
        bounds: Some(Rect { width: 200, height: 24, ..Default::default() }), ..Default::default() };
    let snap = Snapshot { settled: true, elements: vec![draft], windows: vec![Window { handle: 10,
        process_name: "msedge.exe".into(), kind: Kind::Foreground as i32, ..Default::default() }], ..Default::default() };
    let write = task.subgoal("write_message")?;
    let typing = Opt { kind: "type".into(), ..Default::default() };
    assert!(act::editor_option(&typing, &snap, &task, &write)?);
    let mut stale = snap.clone();
    stale.elements[0].name = "Write to Off-Topic".into();
    assert!(!act::editor_option(&typing, &stale, &task, &write)?);
    assert!(!act::editor_option(&Opt { kind: "click".into(), element: Some(stale.elements[0].clone()), ..Default::default() }, &stale, &task, &write)?);
    r.snap = snap.clone();
    let enter = Opt { kind: "key".into(), keys: "Enter".into(), ..Default::default() };
    for n in 0..5 {
        let mut changed = snap.clone();
        match n {
            0 => changed.elements[0].name = "Write to Off-Topic".into(),
            1 => changed.elements[0].value.clear(),
            2 => changed.windows[0].handle += 1,
            3 => changed.elements[0].bounds = None,
            _ => changed.elements[0].focused = false,
        }
        *agent.snapshot.borrow_mut() = Some(changed);
        assert!(r.act(&enter, &task, Some(&sg))?.is_some());
    }
    assert!(agent.chords.borrow().is_empty());
    let mut popup = snap.clone();
    popup.windows.push(Window { kind: Kind::Owned as i32, process_name: "msedge.exe".into(), ..Default::default() });
    assert!(r.policy.key_allowed("Enter", &popup, &[]).is_none());
    popup.windows[1].modal = true;
    assert!(r.policy.key_allowed("Enter", &popup, &[]).is_some());
    *agent.snapshot.borrow_mut() = Some(popup.clone());
    assert!(r.act(&enter, &task, Some(&sg))?.is_some());
    popup.windows[1].modal = false;
    *agent.snapshot.borrow_mut() = Some(popup.clone());
    r.refocus(&task, "send_message", &sg, &popup)?;
    assert_eq!(agent.clicks.get(), 1);
    assert!(agent.chords.borrow().is_empty());
    *agent.snapshot.borrow_mut() = Some(snap);
    assert_eq!(r.act(&enter, &task, Some(&sg))?, None);
    assert_eq!(agent.chords.borrow().len(), 1);
    Ok(())
}

#[test]
fn a_mail_without_its_text_is_not_sent() -> Result<()> {
    use ludius_proto::v1::Window;
    struct Sees(f64);
    impl Decider for Sees {
        fn decide(&self, q: &Value, _: &Options, _: bool, _: Option<&[u8]>) -> Result<Decision> {
            assert!(q["question"].as_str().unwrap().contains("lund totals are ready"));
            Ok(Decision { choice: if self.0 > 0.5 { "yes" } else { "no" }.into(), probabilities: [("yes".to_string(), self.0)].into(), ..Default::default() })
        }
    }
    let t = crate::tasks::load_template(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/templates/outlook_send_mail.yaml"))?;
    let mut inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), ..Default::default() };
    inst.params.insert("body".into(), "lund totals are ready".into());
    let task = Task::new(t, inst, &mut StdRng::seed_from_u64(0))?;
    let snap = Snapshot { settled: true, windows: vec![Window { handle: 10, process_name: "OUTLOOK.EXE".into(), kind: Kind::Foreground as i32, ..Default::default() }], ..Default::default() };
    let button = Element { name: "Send".into(), role: "button".into(), enabled: true, bounds: Some(Rect { width: 40, height: 24, ..Default::default() }), ..Default::default() };
    let click = Opt { kind: "click".into(), element: Some(button), ..Default::default() };
    let shortcut = task.subgoal("send_shortcut")?;
    let press = Opt { kind: "key".into(), keys: shortcut.keys[0].clone(), ..Default::default() };
    for (yes, sent) in [(0.04, false), (0.65, true)] {
        let (agent, log, sees) = (Fake::default(), log(), Sees(yes));
        agent.shot.replace(b"png".to_vec());
        *agent.snapshot.borrow_mut() = Some(snap.clone());
        let persona: Persona = serde_yaml::from_str("{name: t, user: t}")?;
        let mut r = Runner::new(&agent, &sees, persona, &log, Clock::Compressed, Policy::default(), Some(1), None, None);
        r.snap = snap.clone();
        assert_eq!(r.act(&click, &task, Some(&task.subgoal("send_button")?))?.is_none(), sent, "click at {yes}");
        assert_eq!(r.act(&press, &task, Some(&shortcut))?.is_none(), sent, "key at {yes}");
        assert_eq!((agent.clicks.get(), agent.chords.borrow().len()), if sent { (1, 1) } else { (0, 0) });
    }
    Ok(())
}

#[test]
fn the_attachment_reminder_is_answered_only_after_this_step_pressed_send() -> Result<()> {
    use ludius_proto::v1::Window;
    struct Sends;
    impl Decider for Sends {
        fn decide(&self, _: &Value, opts: &Options, _: bool, _: Option<&[u8]>) -> Result<Decision> {
            let pick = opts.iter().find(|(k, t)| k == "yes" || t.contains("'Send'")).or(opts.last()).unwrap().0.clone();
            Ok(Decision { probabilities: [(pick.clone(), 0.95)].into(), choice: pick, confidence: 0.95, ..Default::default() })
        }
    }
    let t = crate::tasks::load_template(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/templates/outlook_send_mail.yaml"))?;
    let inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), ..Default::default() };
    let window = |handle, title: &str| Window { handle, title: title.into(), process_name: "OUTLOOK.EXE".into(), kind: Kind::Foreground as i32, ..Default::default() };
    let button = |id, name: &str| Element { id, key: name.into(), name: name.into(), role: "button".into(), enabled: true, actions: vec!["invoke".into()], bounds: Some(Rect { x: 10, y: 10, width: 40, height: 24 }), ..Default::default() };
    let field = |id, name: &str, value: &str| Element { id, key: name.into(), name: name.into(), role: "edit".into(), value: value.into(), enabled: true, actions: vec!["value".into()], bounds: Some(Rect { x: 10, y: 60, width: 40, height: 24 }), ..Default::default() };
    let reminder = Snapshot { screen_width: 800, screen_height: 600, settled: true, windows: vec![window(11, "Attachment Reminder")], elements: vec![button(4, "Don't Send"), button(5, "Send Anyway")], ..Default::default() };
    let run = |first: Snapshot, after_click: bool| -> Result<(usize, String)> {
        let (agent, log) = (Fake::default(), log());
        let from = std::fs::metadata(&log.path).map_or(0, |m| m.len() as usize);
        agent.shot.replace(b"png".to_vec());
        *agent.snapshot.borrow_mut() = Some(first);
        if after_click {
            *agent.after_click.borrow_mut() = Some(reminder.clone());
        }
        let mut task = Task::new(t.clone(), inst.clone(), &mut StdRng::seed_from_u64(0))?;
        let sg = task.subgoal("send_button")?;
        let persona: Persona = serde_yaml::from_str("{name: t, user: t}")?;
        let mut r = Runner::new(&agent, &Sends, persona, &log, Clock::Compressed, Policy::default(), Some(1), None, None);
        // The time budget ends the wait for a mail server this test does not have.
        let began = Instant::now() - Duration::from_secs_f64(task.template.budget_minutes * 60.0 - 6.0);
        let _ = r.subgoal_steps(&mut task, "send_button", &sg, 2, began, false, None)?;
        Ok((agent.clicks.get(), std::fs::read_to_string(&log.path)?[from..].to_string()))
    };
    let compose = Snapshot { screen_width: 800, screen_height: 600, settled: true, windows: vec![window(10, "Totals - Message (HTML)")],
        elements: vec![field(1, "To", &inst.params["to_name"]), field(2, "Cc", ""), button(3, "Send")], ..Default::default() };
    let (clicks, text) = run(compose, true)?;
    assert!(clicks == 2 && text.contains("send_anyway"), "{clicks} clicks\n{text}");
    // A reminder left by something else is not answered: this step has checked nothing yet.
    let (clicks, text) = run(reminder.clone(), false)?;
    assert!(clicks == 0 && !text.contains("send_anyway"), "{clicks} clicks\n{text}");
    Ok(())
}

#[test]
fn a_slide_text_is_typed_once_with_no_other_key() -> Result<()> {
    use ludius_proto::v1::Window;
    struct Fidgets(RefCell<Vec<Vec<String>>>);
    impl Decider for Fidgets {
        fn decide(&self, _: &Value, opts: &Options, _: bool, _: Option<&[u8]>) -> Result<Decision> {
            self.0.borrow_mut().push(opts.iter().map(|o| o.1.clone()).collect());
            let pick = opts.iter().find(|(_, t)| t.contains("Tab")).or(opts.iter().find(|(_, t)| t.starts_with("type"))).unwrap_or(&opts[0]).0.clone();
            Ok(Decision { probabilities: [(pick.clone(), 0.95)].into(), choice: pick, ..Default::default() })
        }
    }
    let t = crate::tasks::load_template(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/templates/powerpoint_short_deck.yaml"))?;
    let inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), variant: Some(0), ..Default::default() };
    let mut task = Task::new(t, inst, &mut StdRng::seed_from_u64(0))?;
    let sg = task.subgoal("write_title")?;
    let (agent, log, decider) = (Fake::default(), log(), Fidgets(RefCell::default()));
    let button = Element { id: 1, key: "b".into(), name: "Bold".into(), role: "button".into(), enabled: true, bounds: Some(Rect { width: 40, height: 24, ..Default::default() }), ..Default::default() };
    *agent.snapshot.borrow_mut() = Some(Snapshot { settled: true, elements: vec![button], windows: vec![Window { handle: 10, title: "Presentation1 - PowerPoint".into(), process_name: "POWERPNT.EXE".into(), kind: Kind::Foreground as i32, ..Default::default() }], ..Default::default() });
    let persona: Persona = serde_yaml::from_str("{name: t, user: t}")?;
    let mut r = Runner::new(&agent, &decider, persona, &log, Clock::Compressed, Policy::default(), Some(1), None, None);
    let (done, _, why) = r.subgoal_steps(&mut task, "write_title", &sg, 10, Instant::now(), false, None)?;
    assert!(!done && why.contains("no safe action"), "{why}");
    let asked = decider.0.borrow();
    assert!(asked.len() == 1 && asked[0].len() == 2 && agent.chords.borrow().is_empty(), "{asked:?}");
    Ok(())
}

#[test]
fn edge_cleanup_can_restore_its_taskbar_button_from_outlook() -> Result<()> {
    use ludius_proto::v1::Window;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/templates/chat_read_messages.yaml");
    let t = crate::tasks::load_template(&path)?;
    let inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), variant: Some(4), ..Default::default() };
    let task = Task::new(t, inst, &mut StdRng::seed_from_u64(0))?;
    let sg = task.subgoal("close_edge")?;
    let mut snap = Snapshot::default();
    snap.windows.push(Window { process_name: "OUTLOOK.EXE".into(), kind: Kind::Foreground as i32, ..Default::default() });
    snap.windows.push(Window { process_name: "explorer.exe".into(), class_name: "Shell_TrayWnd".into(), kind: Kind::Shell as i32, ..Default::default() });
    snap.apps.push(Window { process_name: "msedge.exe".into(), title: "Chat - Microsoft\u{200b} Edge".into(), ..Default::default() });
    snap.elements.push(Element { window: 1, name: "Microsoft Edge".into(), role: "button".into(), enabled: true,
        bounds: Some(Rect { width: 40, height: 24, ..Default::default() }), ..Default::default() });
    let v = crate::options::view(&snap, &task, &sg, &Policy::default());
    assert_eq!(v.allowed.len(), 1);
    assert_eq!(v.allowed[0].name, "Microsoft Edge");
    Ok(())
}

struct NoDecider;

impl Decider for NoDecider {
    fn decide(&self, _: &Value, _: &Options, _: bool, _: Option<&[u8]>) -> Result<Decision> {
        bail!("no decisions in this test")
    }
}

fn runner<'a>(agent: &'a Fake, log: &'a GroundTruth) -> Runner<'a> {
    let persona: Persona = serde_yaml::from_str("{name: t, user: t}").unwrap();
    Runner::new(agent, &NoDecider, persona, log, Clock::Compressed, Policy::default(), Some(1), None, None)
}

fn log() -> GroundTruth {
    GroundTruth::open(&std::env::temp_dir().join(format!("ludius-runner-{}-{:?}.jsonl", std::process::id(), std::thread::current().id()))).unwrap()
}

#[test]
fn background_shell_clock_is_not_task_progress() {
    use ludius_proto::v1::{Window, window::Kind};
    let mut snap = Snapshot {
        windows: vec![Window { title: "Inbox - Outlook".into(), kind: Kind::Foreground as i32, ..Default::default() }, Window { kind: Kind::Shell as i32, ..Default::default() }],
        elements: vec![Element { key: "mail".into(), window: 0, ..Default::default() }, Element { key: "clock-14:30".into(), window: 1, ..Default::default() }],
        ..Default::default()
    };
    let before = fingerprint(&snap);
    snap.elements[1].key = "clock-14:31".into();
    assert_eq!(before, fingerprint(&snap));
    snap.elements[0].selected = true;
    assert_ne!(before, fingerprint(&snap));
    // The shell is relevant when it is the foreground, including Start search.
    snap.windows[0].kind = Kind::Shell as i32;
    snap.windows[1].kind = Kind::Foreground as i32;
    let before = fingerprint(&snap);
    snap.elements[1].value = "outlook".into();
    assert_ne!(before, fingerprint(&snap));
}

#[test]
fn unreadable_launch_does_not_pass_on_its_title_or_ask_for_blind_actions() {
    use ludius_proto::v1::{Window, window::Kind};
    let (agent, log) = (Fake::default(), log());
    *agent.snapshot.borrow_mut() = Some(Snapshot {
        windows: vec![Window { title: "Inbox - Outlook".into(), process_name: "OUTLOOK.EXE".into(), kind: Kind::Foreground as i32, no_tree: true, incomplete: true, read_error: "BuildUpdatedCache: E_FAIL".into(), ..Default::default() }],
        ..Default::default()
    });
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
    let t = crate::tasks::load_template(&data.join("templates/outlook_read_mail.yaml")).unwrap();
    let inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), variant: Some(0), ..Default::default() };
    let mut task = Task::new(t, inst, &mut StdRng::seed_from_u64(0)).unwrap();
    let sg = task.subgoal("open_outlook").unwrap();
    let result = runner(&agent, &log).subgoal_steps(&mut task, "open_outlook", &sg, 8, Instant::now(), true, None).unwrap();
    assert!(!result.0);
    assert_eq!(result.1, 0);
    assert!(result.2.starts_with("foreground unreadable:"));
    assert!(agent.chords.borrow().is_empty());
}

#[test]
fn mapping_recheck_on_display_change() {
    let (agent, log) = (Fake::default(), log());
    agent.size.set((1920, 1080));
    let mut r = runner(&agent, &log);
    r.observe(5000).unwrap();
    assert!(r.mapping_ok);
    agent.size.set((1280, 720));
    r.observe(5000).unwrap();
    assert!(r.mapping_ok);
    agent.size.set((1600, 900));
    agent.offset.set(7);
    r.observe(5000).unwrap();
    assert!(!r.mapping_ok);
}

#[test]
fn document_click_keeps_the_caret_at_the_end() {
    let (agent, log) = (Fake::default(), log());
    let mut r = runner(&agent, &log);
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
    unsafe { std::env::set_var("LUDIUS_DATA", &data) };
    let t = crate::tasks::load_template(&data.join("templates/notepad_write_note.yaml")).unwrap();
    let inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), variant: Some(0), ..Default::default() };
    let task = Task::new(t, inst, &mut StdRng::seed_from_u64(0)).unwrap();
    let b = Some(Rect { x: 0, y: 0, width: 800, height: 600 });
    let doc = Element { key: "d".into(), role: "document".into(), value: "heading\r".into(), bounds: b, ..Default::default() };
    let web = Element { key: "w".into(), role: "document".into(), value: "https://intranet/".into(), read_only: true, bounds: b, ..Default::default() };
    let button = Element { key: "b".into(), role: "button".into(), bounds: b, ..Default::default() };
    for (e, expected) in [(doc, vec![crate::keys::chord("Ctrl+End").unwrap()]), (web, vec![]), (button, vec![])] {
        agent.chords.borrow_mut().clear();
        let o = Opt { key: "o1".into(), kind: "click".into(), text: "click".into(), element: Some(e.clone()), ..Default::default() };
        r.act(&o, &task, None).unwrap();
        assert_eq!(*agent.chords.borrow(), expected, "{}", e.role);
    }
}

#[test]
fn near_tie_only_between_equivalent_options() {
    let (agent, log) = (Fake::default(), log());
    let mut r = runner(&agent, &log);
    let el = |i: u32, name: &str| Some(Element { id: i, key: format!("k{i}"), role: "button".into(), name: name.into(), ..Default::default() });
    let o = |k: &str, e| Opt { key: k.into(), kind: "click".into(), text: k.into(), element: e, ..Default::default() };
    let opts = vec![o("o1", el(1, "Save")), o("o2", el(2, "&Save")), o("o3", el(3, "Cancel"))];
    let d = Decision {
        choice: "o1".into(),
        confidence: 0.5,
        probabilities: BTreeMap::from([("o1".into(), 0.45), ("o2".into(), 0.42), ("o3".into(), 0.44)]),
        ..Default::default()
    };
    let picks: std::collections::BTreeSet<String> = (0..40).map(|_| r.choose(&d, &opts).unwrap().key).collect();
    assert_eq!(picks, ["o1".to_string(), "o2".to_string()].into());
}

#[test]
fn reply_titles_and_a_closed_app() {
    use ludius_proto::v1::Window;
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
    unsafe { std::env::set_var("LUDIUS_DATA", &data) };
    let t = crate::tasks::load_template(&data.join("templates/outlook_read_mail.yaml")).unwrap();
    let mut inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), variant: Some(0), ..Default::default() };
    inst.params.insert("subject".into(), "packaging receipts".into());
    let task = Task::new(t, inst, &mut StdRng::seed_from_u64(0)).unwrap();
    // The server's subject is normalized; Outlook's title keeps the reply prefix.
    let check = task.template.subgoals["open_message_click"].done.as_ref().unwrap().window.clone().unwrap();
    let w = |title: &str, p: &str| Window { title: title.into(), process_name: p.into(), ..Default::default() };
    for (title, ok) in [("RE: packaging receipts - Message (HTML) ", true), ("packaging receipts - Message", true), ("RE: other packaging receipts - Message", false)] {
        assert_eq!(crate::tasks::window_matches(&w(title, "OUTLOOK.EXE"), &check, &task).unwrap(), ok, "{title}");
    }
    let snap = |ws: Vec<Window>| Snapshot { windows: ws, ..Default::default() };
    assert!(steps::app_open(&snap(vec![w("Inbox - Outlook", "OUTLOOK.EXE")]), &task));
    assert!(!steps::app_open(&snap(vec![w("Program Manager", "explorer.exe")]), &task));
    assert!(steps::app_open(&snap(vec![]), &task), "an unreadable screen is not a closed app");
}

#[test]
fn an_original_titled_re_is_not_the_reply() {
    use ludius_proto::v1::Window;
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
    unsafe { std::env::set_var("LUDIUS_DATA", &data) };
    let t = crate::tasks::load_template(&data.join("templates/outlook_reply_mail.yaml")).unwrap();
    let mut inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), variant: Some(0), ..Default::default() };
    inst.params.insert("subject".into(), "packaging receipts".into());
    let mut task = Task::new(t, inst, &mut StdRng::seed_from_u64(0)).unwrap();
    let done = task.template.subgoals["reply_shortcut"].done.clone();
    let win = Window { title: "RE: packaging receipts - Message (HTML) ".into(), process_name: "OUTLOOK.EXE".into(), ..Default::default() };
    let mut snap = Snapshot { windows: vec![win], ..Default::default() };
    let check = |snap: &Snapshot, task: &mut Task| crate::tasks::check_done(done.as_ref(), snap, task, false, false, false, false, None).unwrap();
    assert_eq!(check(&snap, &mut task), Some(false), "the read window of a RE: mail");
    snap.elements.push(Element { role: "button".into(), name: "Send".into(), ..Default::default() });
    assert_eq!(check(&snap, &mut task), Some(true), "the compose window");
}

#[test]
fn a_commit_is_an_allowlisted_click_or_the_subgoals_key() {
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
    unsafe { std::env::set_var("LUDIUS_DATA", &data) };
    let file = crate::tasks::load_template(&data.join("templates/outlook_file_mail.yaml")).unwrap();
    let invite = crate::tasks::load_template(&data.join("templates/outlook_send_invite.yaml")).unwrap();
    let click = |name: &str| Opt { kind: "click".into(), element: Some(Element { name: name.into(), ..Default::default() }), ..Default::default() };
    let key = |k: &str| Opt { kind: "key".into(), keys: k.into(), ..Default::default() };
    let (mv, send) = (&file.subgoals["move"], &invite.subgoals["send_shortcut"]);
    assert!(steps::commits(&click("OK"), mv));
    assert!(!steps::commits(&click("Cancel"), mv));
    assert!(steps::commits(&key(&send.keys[0]), send));
    assert!(!steps::commits(&key("Esc"), send));
    assert!(!steps::commits(&key(&send.keys[0]), &invite.subgoals["write_body"]), "no allowlist, no commit");
    let win = |h: i64| ludius_proto::v1::Window { handle: h, ..Default::default() };
    let snap = |hs: &[i64]| Snapshot { windows: hs.iter().map(|h| win(*h)).collect(), ..Default::default() };
    assert!(steps::closed(Some(7), &snap(&[3])), "the dialog in front closed");
    assert!(!steps::closed(Some(7), &snap(&[7, 9])), "Send to opened a submenu, Explorer still there");
    assert!(!steps::closed(Some(7), &snap(&[])), "unreadable is not closed");
}

#[test]
fn visual_box_fallback_clicks_no_tree_target_and_skips_elevated() {
    use crate::decisions::{BoxLocation, BoxLocator};
    use ludius_proto::v1::{Window, window::Kind};

    struct PickFirstVisual;
    impl Decider for PickFirstVisual {
        fn decide(&self, _: &Value, opts: &Options, _: bool, _: Option<&[u8]>) -> Result<Decision> {
            let pick = opts.iter().find(|(_, t)| t.starts_with("click [")).or_else(|| opts.first()).unwrap().0.clone();
            Ok(Decision { choice: pick, confidence: 0.95, ..Default::default() })
        }
    }
    struct StubBox(BoxLocation);
    impl BoxLocator for StubBox {
        fn locate(&self, _: &[u8], _: &str, _: &str, _: Option<&str>) -> Result<BoxLocation> {
            Ok(self.0.clone())
        }
    }

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ledger_png = std::fs::read(root.join("fixtures/ledger-drawn/client.png")).unwrap();
    let tpl = crate::tasks::load_template(&root.join("data/templates/notepad_write_note.yaml")).unwrap();
    let inst = crate::tasks::TaskInstance { template: tpl.task.clone(), params: tpl.example.clone(), variant: Some(0), ..Default::default() };

    // 1. Custom-drawn no_tree window -> visual fallback synthesizes element and Runner clicks inside its bounds
    let (agent, gt_log) = (Fake::default(), log());
    *agent.shot.borrow_mut() = ledger_png.clone();
    *agent.snapshot.borrow_mut() = Some(Snapshot {
        screen_width: 780,
        screen_height: 610,
        windows: vec![Window { title: "Ledger".into(), process_name: "notepad.exe".into(), kind: Kind::Foreground as i32, no_tree: true, bounds: Some(Rect { x: 0, y: 0, width: 780, height: 610 }), ..Default::default() }],
        ..Default::default()
    });
    let mut task = Task::new(tpl.clone(), inst.clone(), &mut StdRng::seed_from_u64(0)).unwrap();
    let sg: Subgoal = serde_json::from_value(json!({"goal": "Click the blue Save button", "allow_destructive": ["Save"], "done": {"window": {"process": "notepad.exe", "absent": true}}})).unwrap();
    let persona = || -> Persona { serde_yaml::from_str("{name: t, user: t}").unwrap() };
    let decider = PickFirstVisual;
    let mut r = Runner::new(&agent, &decider, persona(), &gt_log, Clock::Compressed, Policy::default(), Some(1), None, None)
        .with_visual(Some(Box::new(StubBox(BoxLocation { present: 0.99, left: 0.72, top: 0.91, right: 0.85, bottom: 0.96, confidence: 0.97, model: "typesafe/jev-1.16".into(), ..Default::default() }))));
    let (ok, steps, why) = r.subgoal_steps(&mut task, "save_ledger", &sg, 3, Instant::now(), false, None).unwrap();
    assert!(ok, "expected visual click to succeed, got {why}");
    assert_eq!(steps, 1);
    assert_eq!(agent.clicks.get(), 1);
    let (cx, cy) = agent.pos.get();
    assert!((560..=665).contains(&cx) && (555..=590).contains(&cy), "clicked outside Save box: ({cx}, {cy})");

    // 2. Elevated UAC window must NEVER use visual fallback even when no_tree is set
    let (agent2, gt_log2) = (Fake::default(), log());
    *agent2.shot.borrow_mut() = ledger_png;
    *agent2.snapshot.borrow_mut() = Some(Snapshot {
        screen_width: 780,
        screen_height: 610,
        windows: vec![Window { title: "Elevated".into(), process_name: "notepad.exe".into(), kind: Kind::Foreground as i32, no_tree: true, elevated_unreadable: true, bounds: Some(Rect { x: 0, y: 0, width: 780, height: 610 }), ..Default::default() }],
        ..Default::default()
    });
    let mut task2 = Task::new(tpl, inst, &mut StdRng::seed_from_u64(0)).unwrap();
    let mut r2 = Runner::new(&agent2, &decider, persona(), &gt_log2, Clock::Compressed, Policy::default(), Some(1), None, None)
        .with_visual(Some(Box::new(StubBox(BoxLocation { present: 0.99, left: 0.72, top: 0.91, right: 0.85, bottom: 0.96, confidence: 0.97, ..Default::default() }))));
    let (ok2, _, why2) = r2.subgoal_steps(&mut task2, "elevated", &sg, 2, Instant::now(), false, None).unwrap();
    assert!(!ok2 && why2.starts_with("foreground unreadable:"), "{why2}");
    assert_eq!(agent2.clicks.get(), 0);
}

#[test]
fn off_track_recovery_dismisses_unexpected_popup_and_detour_acts_before_done_ask() {
    use ludius_proto::v1::{Element, Window, window::Kind};

    struct PopupDecider;
    impl Decider for PopupDecider {
        fn decide(&self, _: &Value, opts: &Options, progress: bool, _: Option<&[u8]>) -> Result<Decision> {
            // decider_says_done asks a yes/no choice: simulate a false-positive yes=0.90 before acting.
            if opts.len() == 2 && opts[0].0 == "yes" {
                let mut probs = std::collections::BTreeMap::new();
                probs.insert("yes".into(), 0.90);
                probs.insert("no".into(), 0.10);
                return Ok(Decision { choice: "yes".into(), confidence: 0.90, probabilities: probs, ..Default::default() });
            }
            let pick = opts
                .iter()
                .find(|(_, t)| t.contains("Start without your data"))
                .or_else(|| opts.first())
                .unwrap()
                .0
                .clone();
            // On the normal step (progress=true), report off_track=0.90 just like Edge's welcome modal.
            Ok(Decision { choice: pick, confidence: 0.8, off_track: if progress { 0.90 } else { 0.0 }, ..Default::default() })
        }
    }

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tpl = crate::tasks::load_template(&root.join("data/templates/edge_web_lookup.yaml")).unwrap();
    let inst = crate::tasks::TaskInstance { template: tpl.task.clone(), params: tpl.example.clone(), variant: Some(0), ..Default::default() };
    let popup_snap = Snapshot {
        screen_width: 1920,
        screen_height: 1080,
        windows: vec![Window { title: String::new(), process_name: "msedge.exe".into(), kind: Kind::Foreground as i32, bounds: Some(Rect { x: 0, y: 0, width: 1920, height: 1080 }), ..Default::default() }],
        elements: vec![
            Element { id: 371, key: "k1".into(), role: "button".into(), name: "Sign in to sync data".into(), enabled: true, window: 0, bounds: Some(Rect { x: 500, y: 500, width: 200, height: 40 }), ..Default::default() },
            Element { id: 373, key: "k2".into(), role: "button".into(), name: "Start without your data".into(), enabled: true, window: 0, bounds: Some(Rect { x: 500, y: 560, width: 200, height: 40 }), ..Default::default() },
        ],
        ..Default::default()
    };

    // 1. off_track=0.90 enters recovery, which now exposes the safe popup button and clicks it (1 click!).
    let (agent, gt_log) = (Fake::default(), log());
    *agent.snapshot.borrow_mut() = Some(popup_snap.clone());
    let mut task = Task::new(tpl.clone(), inst.clone(), &mut StdRng::seed_from_u64(0)).unwrap();
    let sg: Subgoal = serde_json::from_value(json!({"goal": "Open intranet page", "done": {"clicked_on": {"role": "button", "name": "^Start without your data$"}}})).unwrap();
    let persona = || -> Persona { serde_yaml::from_str("{name: t, user: t}").unwrap() };
    let decider = PopupDecider;
    let mut r = Runner::new(&agent, &decider, persona(), &gt_log, Clock::Compressed, Policy::default(), Some(1), None, None);
    let (ok, steps, why) = r.subgoal_steps(&mut task, "open_page", &sg, 4, Instant::now(), false, None).unwrap();
    assert!(ok, "expected recovery to click 'Start without your data', got {why}");
    assert_eq!(agent.clicks.get(), 1, "must click the popup dismiss button during recovery");
    assert_eq!(steps, 2, "step 1 off_track -> recovery, step 2 clicks popup button");

    // 2. An LLM detour must never exit at step 0 on a false-positive done.ask before taking an action.
    let (agent2, gt_log2) = (Fake::default(), log());
    *agent2.snapshot.borrow_mut() = Some(popup_snap);
    let mut task2 = Task::new(tpl, inst, &mut StdRng::seed_from_u64(0)).unwrap();
    let detour_sg = helper("Click 'Start without your data' to dismiss the Edge welcome screen", false).unwrap();
    let mut r2 = Runner::new(&agent2, &decider, persona(), &gt_log2, Clock::Compressed, Policy::default(), Some(1), None, None);
    let (ok2, steps2, why2) = r2.subgoal_steps(&mut task2, "open_page/detour", &detour_sg, 4, Instant::now(), false, None).unwrap();
    assert!(ok2, "detour should succeed after clicking: {why2}");
    assert!(steps2 >= 1 && agent2.clicks.get() >= 1, "detour exited in {steps2} steps / {} clicks without acting!", agent2.clicks.get());
}

#[test]
fn routine_selects_one_live_mail_row_or_defers() -> Result<()> {
    use ludius_proto::v1::Window;
    let agent = Fake::default();
    let log = log();
    let mut r = runner(&agent, &log);
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/templates/outlook_archive_mail.yaml");
    let t = crate::tasks::load_template(&path)?;
    let inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), variant: Some(0), ..Default::default() };
    let mut task = Task::new(t, inst, &mut StdRng::seed_from_u64(0))?;
    task.values.insert("sender_name".into(), "Anna".into());
    task.values.insert("subject".into(), "Expenses".into());
    let sg = task.subgoal("select_mail")?;
    let row = Element {
        role: "data item".into(), enabled: true, name: "From Anna, Subject Expenses, ".into(),
        bounds: Some(Rect { width: 100, height: 20, ..Default::default() }), ..Default::default()
    };
    let mut snap = Snapshot {
        settled: true, elements: vec![row.clone()],
        windows: vec![Window { process_name: "OUTLOOK.EXE".into(), kind: Kind::Foreground as i32, ..Default::default() }],
        ..Default::default()
    };
    let options = [Opt { key: "click:1".into(), kind: "click".into(), element: Some(row.clone()), ..Default::default() }];
    let mut pick = |name, snap: &Snapshot| r.routine(&task, name, &sg, snap, &options, 1);
    assert_eq!(pick("select_mail", &snap)?.unwrap().model, ROUTINE_MODEL);
    assert!(pick("archive_mail", &snap)?.is_none());
    snap.settled = false;
    assert!(pick("select_mail", &snap)?.is_none());
    snap.settled = true;
    snap.dropped_elements = 1;
    assert!(pick("select_mail", &snap)?.is_none());
    snap.dropped_elements = 0;
    snap.elements.push(row);
    assert!(pick("select_mail", &snap)?.is_none());
    Ok(())
}

#[test]
fn navigation_requires_live_unique_options_and_the_right_window() -> Result<()> {
    use ludius_proto::v1::Window;
    let agent = Fake::default();
    let log = log();
    let mut r = runner(&agent, &log);
    for (template, process, class, name, role, label) in [
        ("word_short_document", "winword.exe", "OpusApp", "browse", "button", "Browse"),
        ("excel_new_workbook", "excel.exe", "XLMAIN", "browse", "button", "Browse"),
        ("explorer_new_folder", "explorer.exe", "CabinetWClass", "go_documents", "tree item", "Documents"),
        ("edge_download_file", "msedge.exe", "Chrome_WidgetWin_1", "search", "edit", "Search the intranet"),
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../data/templates/{template}.yaml"));
        let t = crate::tasks::load_template(&path)?;
        let inst = crate::tasks::TaskInstance { template: t.task.clone(), params: t.example.clone(), ..Default::default() };
        let task = Task::new(t, inst, &mut StdRng::seed_from_u64(0))?;
        let sg = task.subgoal(name)?;
        let e = Element { role: role.into(), name: label.into(), enabled: true, bounds: Some(Rect { width: 40, height: 20, ..Default::default() }), ..Default::default() };
        let mut snap = Snapshot { settled: true, elements: vec![e.clone()], windows: vec![Window {
            process_name: process.into(), class_name: class.into(), kind: Kind::Foreground as i32, ..Default::default()
        }], ..Default::default() };
        if name == "search" {
            assert_eq!(task.values["intranet_search"], "month end close");
            let address = Element { name: "Address and search bar".into(), ..e.clone() };
            assert!(crate::options::field_of_another_step(Some(&address), &task, &sg)?);
            assert!(crate::options::field_of_another_step(None, &task, &sg)?);
        }
        let opt = Opt { kind: "click".into(), element: Some(e), ..Default::default() };
        let opts = [opt.clone()];
        assert!(r.routine(&task, name, &sg, &snap, &opts, 1)?.is_some(), "{template}");
        assert!(r.routine(&task, name, &sg, &snap, &[opt.clone(), opt], 1)?.is_none());
        snap.windows[0].incomplete = true;
        assert!(r.routine(&task, name, &sg, &snap, &opts, 1)?.is_none());
        snap.windows[0].incomplete = false;
        snap.windows[0].class_name = "#32770".into();
        assert!(r.routine(&task, name, &sg, &snap, &opts, 1)?.is_none());
    }
    Ok(())
}
