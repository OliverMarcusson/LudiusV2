use super::*;
use crate::tasks::Template;

fn data() -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
    // SAFETY: tests only read LUDIUS_DATA, always set to this same value (app profiles come from it).
    unsafe { std::env::set_var("LUDIUS_DATA", &d) };
    d
}

/// `load_template`'s range substitution, then composition with the shipped skills, then the template validators.
fn substitute(text: &str) -> String {
    text.replace("${MAIL_DOMAIN}", crate::mail::domain()).replace("${CHAT_URL}", "")
}

fn load(name: &str) -> Template {
    let path = data().join("templates").join(format!("{name}.yaml"));
    let text = substitute(&std::fs::read_to_string(&path).unwrap());
    Template::from_yaml(&compose_file(&path, &text).unwrap()).unwrap_or_else(|e| panic!("{name}: {e:#}"))
}

/// The subgoals as they were written out in each template before the skills existed.
const OPEN: &str = r#"  open_outlook:
    goal: "Bring Outlook to the foreground (click Outlook on the taskbar if it is running, or open it from the Start menu)"
    launch: true
    keys: [Win]
    text: launch_query
    steps: 8
    done: {foreground: {process: outlook.exe, title: " - Outlook$"}}
"#;
const SELECT: &str = r#"  select_mail:
    goal: "In the Inbox, click the mail from {sender_name} with the subject {subject} once to select it, even if it already looks selected (do not open it)"
    steps: 10
    done:
      element: {name: 'From {sender_name}, Subject (?:\w+:\s*)*{subject}, ', selected: true}
      clicked_on: {role: data item, name: 'From {sender_name}, Subject (?:\w+:\s*)*{subject}, '}
"#;
const NEW_MESSAGE: &str = r#"  new_message_shortcut:
    goal: "Start a new mail with Ctrl+N"
    keys: [Ctrl+N]
    done: {window: {process: outlook.exe, title: "^Untitled - Message"}}
"#;

#[test]
fn shipped_skills_load() {
    let skills = load_skills(&data().join("skills")).unwrap();
    for s in ["outlook_open", "outlook_select_mail", "outlook_new_message_shortcut"] {
        assert_eq!(skills[s].app, "outlook", "{s}");
    }
}

#[test]
fn every_template_composes_and_validates() {
    for p in crate::paths::yaml_files(&data().join("templates")).unwrap() {
        let text = substitute(&std::fs::read_to_string(&p).unwrap());
        let composed = compose_file(&p, &text).unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
        Template::from_yaml(&composed).unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
        if !text.contains("{use: ") {
            assert_eq!(composed, text, "{}: text without skills must pass through untouched", p.display());
        }
    }
}

#[test]
fn migrated_templates_equal_their_written_out_form() {
    // Every Outlook template uses outlook_open; three share select_mail, two the Ctrl+N new mail.
    let migrated = [
        ("outlook_answer_invite", &["open_outlook"][..]),
        ("outlook_archive_mail", &["open_outlook", "select_mail"]),
        ("outlook_delete_mail", &["open_outlook", "select_mail"]),
        ("outlook_file_mail", &["open_outlook", "select_mail"]),
        ("outlook_read_mail", &["open_outlook"]),
        ("outlook_reply_mail", &["open_outlook"]),
        ("outlook_save_attachment", &["open_outlook"]),
        ("outlook_send_attachment", &["open_outlook", "new_message_shortcut"]),
        ("outlook_send_invite", &["open_outlook"]),
        ("outlook_send_mail", &["open_outlook", "new_message_shortcut"]),
    ];
    for (name, used) in migrated {
        let path = data().join("templates").join(format!("{name}.yaml"));
        let text = substitute(&std::fs::read_to_string(&path).unwrap()).replace("\r\n", "\n");
        let mut written = text.clone();
        for (sg, skill, block) in
            [("open_outlook", "outlook_open", OPEN), ("select_mail", "outlook_select_mail", SELECT), ("new_message_shortcut", "outlook_new_message_shortcut", NEW_MESSAGE)]
        {
            let line = format!("  {sg}: {{use: {skill}}}\n");
            assert_eq!(text.contains(&line), used.contains(&sg), "{name}: {sg}");
            written = written.replace(&line, block);
        }
        let composed = load(name);
        // Compose any additional directory skills after inlining the legacy blocks under test.
        let expected = Template::from_yaml(&compose_file(&path, &written).unwrap()).unwrap();
        // variants, weights, budgets, policy lists (incl. the send contract's) and done checks all match
        assert_eq!(composed, expected, "{name}");
    }
}

#[test]
fn composed_subgoals_keep_policy_and_verification() {
    let t = load("outlook_delete_mail");
    assert_eq!(t.variants, vec![vec!["open_outlook", "select_mail", "delete_mail"], vec!["open_outlook", "select_mail", "delete_mail_keys"]]);
    let open = &t.subgoals["open_outlook"];
    assert!(open.launch && open.text.as_deref() == Some("launch_query") && open.steps == 8 && open.allow_destructive.is_empty());
    let select = t.subgoals["select_mail"].done.as_ref().unwrap();
    assert!(select.element.as_ref().unwrap().selected == Some(true) && select.clicked_on.is_some());
    assert!(t.subgoals["delete_mail"].allow_destructive == ["Delete"]);
    // the shared send contract still lands on skill subgoals in a sending template (exact lists: the equality test)
    let send = load("outlook_send_mail");
    assert!(!send.subgoals["open_outlook"].avoid.is_empty() && !send.subgoals["new_message_shortcut"].avoid.is_empty());
}

// --- composition rules, on a scratch skills directory ---

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(name: &str, skills: &[(&str, &str)]) -> Scratch {
    data();
    let dir = std::env::temp_dir().join(format!("ludius-skills-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (stem, text) in skills {
        std::fs::write(dir.join(format!("{stem}.yaml")), text).unwrap();
    }
    Scratch(dir)
}

const PICK: &str = "skill: pick\napp: outlook\nparams: [subject]\nsubgoal:\n  goal: \"Select {subject}\"\n  done: {element: {name: '^{subject}$', selected: true}}\n";

fn template(subgoal: &str) -> String {
    format!(
        "task: t\napp: outlook\nparams: [subject]\nvariants: [[open, pick]]\nsubgoals:\n  open: {{goal: Open Outlook, done: {{foreground: {{process: outlook.exe}}}}}}\n  pick: {subgoal}\n"
    )
}

fn err(text: &str, dir: &Path) -> String {
    format!("{:#}", compose(text, dir).unwrap_err())
}

#[test]
fn use_is_replaced_and_overrides_apply() {
    let s = scratch("ok", &[("pick", PICK)]);
    let t = Template::from_yaml(&compose(&template("{use: pick, goal: \"Click {subject} once\", steps: 3}"), &s.0).unwrap()).unwrap();
    let sg = &t.subgoals["pick"];
    assert_eq!((sg.goal.as_str(), sg.steps), ("Click {subject} once", 3));
    assert!(sg.done.as_ref().unwrap().element.is_some());
    let t = Template::from_yaml(&compose(&template("{use: pick}"), &s.0).unwrap()).unwrap();
    assert_eq!(t.subgoals["pick"].goal, "Select {subject}");
}

#[test]
fn text_without_skills_is_untouched_and_needs_no_directory() {
    let text = template("{goal: Pick it}");
    assert_eq!(compose(&text, Path::new("does/not/exist")).unwrap(), text);
}

#[test]
fn use_entries_are_validated() {
    let s = scratch("use", &[("pick", PICK), ("any", "skill: any\nsubgoal: {goal: Wait}\n"), ("excel_only", "skill: excel_only\napp: excel\nsubgoal: {goal: Cell}\n")]);
    assert!(err(&template("{use: nope}"), &s.0).contains("unknown skill \"nope\""));
    assert!(err(&template("{use: excel_only}"), &s.0).contains("is for app \"excel\""));
    assert!(err(&template("{use: 3}"), &s.0).contains("use takes a skill name"));
    for fixed in ["done: {typed: true}", "forbid: []", "in_window: {process: x.exe}", "require: []", "avoid: []", "confirm: sure?", "keys: [Enter]", "text: subject"] {
        assert!(err(&template(&format!("{{use: pick, {fixed}}}")), &s.0).contains("may set only"), "{fixed}");
    }
    let missing = "task: t\napp: outlook\nvariants: [[pick]]\nsubgoals:\n  pick: {use: pick}\n";
    assert!(err(missing, &s.0).contains("needs [\"subject\"] as params or defaults"));
    let by_default = missing.replace("variants:", "defaults: {subject: \"\"}\nvariants:");
    assert!(compose(&by_default, &s.0).is_ok());
    assert!(Template::from_yaml(&compose(&template("{use: any}"), &s.0).unwrap()).is_ok(), "a skill without app fits any app");
}

#[test]
fn skills_are_validated() {
    let cases = [
        ("named", "skill: other\nsubgoal: {goal: x}\n", "must be in other.yaml"),
        ("nested", "skill: nested\nsubgoal: {use: pick}\n", "cannot use another skill"),
        ("destructive", "skill: destructive\nsubgoal: {goal: x, allow_destructive: [Send]}\n", "allowlisted by the template"),
        ("range", "skill: range\nsubgoal: {goal: \"mail x@${MAIL_DOMAIN}\"}\n", "range settings"),
        ("shape", "skill: shape\nsubgoal: {goal: x, frobnicate: true}\n", "unknown field"),
        ("invalid", "skill: invalid\nsubgoal: {goal: x, caret: middle}\n", "caret"),
        ("undeclared", "skill: undeclared\nsubgoal: {goal: \"Open {subject}\"}\n", "must be exactly the placeholders"),
        ("unused", "skill: unused\nparams: [subject]\nsubgoal: {goal: x}\n", "must be exactly the placeholders"),
        ("braces", "skill: braces\nsubgoal: {goal: \"a } b\"}\n", "format string"),
        ("extra", "skill: extra\nsubgoal: {goal: x}\nvariants: []\n", "unknown field"),
        ("list", "skill: list\nsubgoal: [goal]\n", "must be a mapping"),
    ];
    for (stem, text, want) in cases {
        let s = scratch(stem, &[(stem, text)]);
        let e = format!("{:#}", load_skills(&s.0).unwrap_err());
        assert!(e.contains(want), "{stem}: {e}");
        // and a template using any skill from a broken directory does not load
        assert!(compose(&template("{use: pick}"), &s.0).is_err(), "{stem}");
    }
}

#[test]
fn composed_template_still_runs_template_policy() {
    // a skill's mail done check in a template without a sending capability fails the shared send contract
    let s = scratch("policy", &[("mailed", "skill: mailed\napp: outlook\nparams: [to]\nsubgoal: {goal: Send it, done: {mail: {mailbox: \"{to}\"}}}\n")]);
    let text = "task: t\napp: outlook\nparams: [to]\nvariants: [[send]]\nsubgoals:\n  send: {use: mailed, allow_destructive: [Send]}\n";
    let e = format!("{:#}", Template::from_yaml(&compose(text, &s.0).unwrap()).unwrap_err());
    assert!(e.contains("needs a sending capability"), "{e}");
    // and an unknown variant subgoal is still caught after composition
    let s2 = scratch("variant", &[("pick", PICK)]);
    let e = format!("{:#}", Template::from_yaml(&compose(&template("{use: pick}").replace("[[open, pick]]", "[[open, pick, gone]]"), &s2.0).unwrap()).unwrap_err());
    assert!(e.contains("unknown subgoal \"gone\""), "{e}");
}

#[test]
fn skills_dir_sits_next_to_templates() {
    assert_eq!(skills_dir(Path::new("data/templates/outlook_send_mail.yaml")), Path::new("data").join("skills"));
}
