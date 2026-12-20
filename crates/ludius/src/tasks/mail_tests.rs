//! Forwarding, Cc, reply all and mail search: template rules, the send contract and recipient guards.
use super::*;

fn data_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data")
}

fn proposed(name: &str) -> Template {
    // SAFETY: tests here only read LUDIUS_DATA.
    unsafe { std::env::set_var("LUDIUS_DATA", data_dir()) };
    load_template(&data_dir().join(format!("templates/proposed/{name}.yaml"))).unwrap_or_else(|e| panic!("{name}: {e:#}"))
}

fn task(t: Template, values: &[(&str, &str)]) -> Task {
    let mut params = t.example.clone();
    for (k, v) in values {
        params.insert((*k).into(), (*v).into());
    }
    let inst = TaskInstance { template: t.task.clone(), params, ..Default::default() };
    Task::new(t, inst, &mut rand::rng()).unwrap()
}

#[test]
fn proposed_templates_load_and_stay_out_of_the_catalog() {
    let dir = data_dir().join("templates/proposed");
    let mut n = 0;
    for p in crate::paths::yaml_files(&dir).unwrap() {
        let t = load_template(&p).unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
        assert!(!data_dir().join("templates").join(p.file_name().unwrap()).exists(), "{} is also in the catalog", t.task);
        n += 1;
    }
    assert!(n >= 4);
    let caps: BTreeSet<String> = ["outlook_forward_mail", "outlook_reply_all_mail", "outlook_search_mail", "outlook_send_mail_cc"].iter().map(|n| proposed(n).cap().to_string()).collect();
    assert_eq!(caps, BTreeSet::from(["mail.forward".into(), "mail.reply_all".into(), "mail.search".into(), "mail.send".into()]));
}

#[test]
fn sends_carry_the_shared_contract_with_planned_cc() {
    let cc = proposed("outlook_send_mail_cc");
    let send = cc.subgoals["send_button"].clone();
    let values = |c: &ElementCheck| (c.name.clone().unwrap_or_default(), c.value.clone().unwrap_or_default());
    let require: Vec<(String, String)> = send.require.iter().map(values).collect();
    assert!(require.contains(&("^To$".into(), RECIPIENT.into())), "{require:?}");
    assert!(require.contains(&("^Cc$".into(), RECIPIENTS_CC.into())), "{require:?}");
    assert!(!require.contains(&("^Cc$".into(), "^$".into())));
    let forbid: Vec<String> = send.forbid.iter().filter_map(|c| c.name.clone()).collect();
    assert!(forbid.contains(&"^Bcc$".into()) && !forbid.contains(&"^Cc$".into()), "{forbid:?}");
    // a mail to one colleague keeps Cc empty
    let one = load_template(&data_dir().join("templates/outlook_send_mail.yaml")).unwrap();
    let forbid: Vec<String> = one.subgoals["send_button"].forbid.iter().filter_map(|c| c.name.clone()).collect();
    assert!(forbid.contains(&"^Cc$".into()));
    let all = proposed("outlook_reply_all_mail");
    let require: Vec<(String, String)> = all.subgoals["send_button"].require.iter().map(values).collect();
    assert!(require.contains(&("^To$".into(), RECIPIENTS_TO.into())) && require.contains(&("^Cc$".into(), RECIPIENTS_CC.into())), "{require:?}");
    for t in [&cc, &all, &proposed("outlook_forward_mail")] {
        assert!(t.sends_mail() && t.irreversible(), "{}", t.task);
    }
}

/// Why the template at `rel` fails to load after replacing `from` with `to` in its text.
fn rejected(rel: &str, from: &str, to: &str) -> String {
    let path = data_dir().join(rel);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains(from), "{rel}: {from:?}");
    let composed = crate::template::compose_file(&path, &text.replace(from, to)).unwrap();
    format!("{:#}", Template::from_yaml(&composed).expect_err(rel))
}

#[test]
fn mail_rules_reject_misplaced_checks() {
    let _ = proposed("outlook_forward_mail");
    let why = rejected("templates/proposed/outlook_forward_mail.yaml", "forward: true", "forward: false");
    assert!(why.contains("mail.forward"), "{why}");
    let why = rejected("templates/outlook_reply_mail.yaml", r#"reply_to: "{reply_to}"}}"#, r#"reply_to: "{reply_to}", cc: "{cc}"}}"#);
    assert!(why.contains("cc with mail.send"), "{why}");
    let why = rejected("templates/proposed/outlook_reply_all_mail.yaml", r#"also_to: "{also_to}", "#, "");
    assert!(why.contains("also_to"), "{why}");
    let why = rejected("templates/proposed/outlook_search_mail.yaml", "    text: query\n", "    text: subject\n");
    assert!(why.contains("mail.search"), "{why}");
}

#[test]
fn recipient_lists_match_exactly_the_planned_people() {
    let planned = vec![("mv@x.test".to_string(), "Marcus Vellinga".to_string()), ("sd@x.test".to_string(), "Sofia Dekker".to_string())];
    for ok in ["Marcus Vellinga; Sofia Dekker", "sd@x.test; Marcus Vellinga <mv@x.test>;", "Old Name <mv@x.test>; Sofia Dekker; "] {
        assert!(recipients_match(ok, &planned), "{ok}");
    }
    for wrong in ["Marcus Vellinga", "Marcus Vellinga; Sofia Dekker; other@x.test", "Marcus Vellinga; Marcus Vellinga", "Vellinga, Marcus; Sofia Dekker", "<mv@x.test>; Sofia Dekker", ""] {
        assert!(!recipients_match(wrong, &planned), "{wrong}");
    }
    assert!(!recipients_match("", &[]));
}

#[test]
fn reply_all_guards_read_the_bound_recipients() {
    let mut t = task(proposed("outlook_reply_all_mail"), &[("to", "mv@x.test"), ("to_name", "Marcus Vellinga")]);
    t.values.insert("also_to".into(), "sd@x.test".into());
    t.values.insert("cc".into(), "rk@x.test, lb@x.test".into());
    t.values.insert(RECIPIENT_NAMES.into(), "sd@x.test\tSofia Dekker\nrk@x.test\tRami Kaya\nlb@x.test\tLena Berg".into());
    let e = |v: &str| Element { actions: vec!["value".into()], role: "edit".into(), name: "To".into(), value: v.into(), ..Default::default() };
    let to = ElementCheck { role: Some("edit".into()), name: Some("^To$".into()), value: Some(RECIPIENTS_TO.into()), ..Default::default() };
    assert!(guard_matches(&e("Marcus Vellinga; Sofia Dekker"), &to, &t).unwrap());
    assert!(!guard_matches(&e("Marcus Vellinga"), &to, &t).unwrap());
    let cc = ElementCheck { role: Some("edit".into()), name: Some("^Cc$".into()), value: Some(RECIPIENTS_CC.into()), ..Default::default() };
    let mut c = e("Lena Berg; Rami Kaya");
    c.name = "Cc".into();
    assert!(guard_matches(&c, &cc, &t).unwrap());
    c.value = "Lena Berg".into();
    assert!(!guard_matches(&c, &cc, &t).unwrap());
    // every recipient is screened against reserved mailboxes, not only the first
    let send = t.template.subgoals["send_button"].clone();
    let mut policy = crate::policy::Policy::default();
    assert!(!recipient_reserved(&send, &t, &policy).unwrap());
    policy.reserved_paths.push("lb@x\\.test".into());
    assert!(recipient_reserved(&send, &t, &policy).unwrap());
}

#[test]
fn a_forward_without_bound_text_never_passes() {
    let mut t = task(proposed("outlook_forward_mail"), &[]);
    t.owner = "aberg".into();
    t.mail_before = Some(mail::Seen::new());
    t.started_ms = 1;
    let check = t.template.subgoals["send_button"].done.clone().unwrap().mail.unwrap();
    assert_eq!(mail_ok(&check, &t).unwrap(), Some(false));
}

#[test]
fn recipient_lists_split_on_commas_and_lines() {
    assert_eq!(address_list(" A@x.test, b@x.test;\nc@x.test ,"), vec!["a@x.test", "b@x.test", "c@x.test"]);
    assert!(address_list("").is_empty());
}
