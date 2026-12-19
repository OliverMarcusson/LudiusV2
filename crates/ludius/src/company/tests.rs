use std::path::Path;

use super::*;

fn person(user: &str, manager: &str) -> Person {
    Person { name: format!("Anna {}", user.to_uppercase()), role: "Clerk".into(), department: "Sales".into(), user: user.into(), manager: manager.into() }
}

fn chart() -> Vec<Person> {
    vec![person("ahead", ""), person("bsales", "ahead"), person("cclerk", "bsales")]
}

fn narrative(company: &str, people: Vec<Person>) -> Narrative {
    Narrative {
        company: company.into(),
        city: "Uppsala".into(),
        summary: "Sells things.".into(),
        people,
        channels: Default::default(),
        shares: Default::default(),
        projects: vec!["Move".into()],
        events: vec![],
        revised: String::new(),
        accounts: vec![],
        history: vec![],
    }
}

fn persona(user: &str) -> Persona {
    crate::setup::persona_from(
        crate::setup::GenPersona {
            name: format!("Anna {user}"),
            user: user.into(),
            role: "Clerk".into(),
            department: "Sales".into(),
            hours: ("08:00".into(), "16:30".into()),
            style: "Short mails.".into(),
        },
        &mut seeded(user),
        DEFAULT_TZ,
    )
}

/// A temp range: catalogue, runs (with state to archive and to keep) and two desktops' legacy personas.
fn range(name: &str) -> (PathBuf, Dirs) {
    // SAFETY: tests only read LUDIUS_DATA, always set to the same value.
    unsafe { std::env::set_var("LUDIUS_DATA", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data")) };
    let root = std::env::temp_dir().join(format!("ludius-company-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dirs = Dirs { companies: root.join("companies"), runs: root.join("runs"), personas: root.join("personas") };
    std::fs::create_dir_all(&dirs.personas).unwrap();
    for u in ["lold", "mold"] {
        std::fs::write(dirs.personas.join(format!("{u}.yaml")), serde_yaml::to_string(&persona(u)).unwrap()).unwrap();
    }
    let mut legacy = narrative("Old Freight AB", vec![person("lold", ""), person("mold", "lold")]);
    legacy.accounts = vec!["lold".into(), "mold".into()];
    World::new(&dirs.runs).save_narrative(&legacy).unwrap();
    for d in ["plans", "range", "locks"] {
        std::fs::create_dir_all(dirs.runs.join(d)).unwrap();
    }
    std::fs::write(dirs.runs.join("plans").join("lold.yaml"), "x").unwrap();
    std::fs::write(dirs.runs.join("monitor-interactions.jsonl"), "{}\n").unwrap();
    std::fs::write(dirs.runs.join("openrouter-calls.json"), "{}").unwrap();
    std::fs::write(dirs.runs.join("locks").join("ludius-lold.lock"), "").unwrap();
    (root, dirs)
}

fn add_company(dirs: &Dirs, name: &str) -> String {
    let n = narrative(name, chart());
    let staff: Vec<Persona> = n.people.iter().map(|p| persona(&p.user)).collect();
    let mut meta = Meta { slug: String::new(), created: "2026-12-18T10:00:00+01:00".into(), model: "m".into(), brief: Brief::default() };
    create(dirs, &mut meta, &n, &staff).unwrap()
}

/// A hook that records its arguments and exits with `code`.
#[cfg(unix)]
fn hook(root: &Path, code: i32) -> PathBuf {
    let path = root.join(format!("hook{code}.sh"));
    std::fs::write(&path, format!("#!/bin/sh\necho \"$@\" > \"{}\"\nexit {code}\n", root.join("hook.args").display())).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(windows)]
fn hook(root: &Path, code: i32) -> PathBuf {
    let path = root.join(format!("hook{code}.cmd"));
    std::fs::write(&path, format!("@echo off\r\n> \"{}\" echo %*\r\nexit /b {code}\r\n", root.join("hook.args").display())).unwrap();
    path
}

fn users(u: &[&str]) -> Vec<String> {
    u.iter().map(|s| s.to_string()).collect()
}

#[test]
fn slugs_are_unique() {
    let dir = std::env::temp_dir().join(format!("ludius-company-slug-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("acme-tools-ab")).unwrap();
    assert_eq!(slugify("  Acme Tools AB!"), "acme-tools-ab");
    assert_eq!(unique_slug(&dir, "Acme Tools AB"), "acme-tools-ab-2");
    std::fs::create_dir_all(dir.join("acme-tools-ab-2")).unwrap();
    assert_eq!(unique_slug(&dir, "Acme Tools AB"), "acme-tools-ab-3");
    assert_eq!(unique_slug(&dir, "Active"), "active-2");
    assert_eq!(unique_slug(&dir, "Åå"), "aa");
    assert_eq!(unique_slug(&dir, "東京"), "company");
    assert_eq!(slugify("Alsterwerk Frischküche GmbH"), "alsterwerk-frischkuche-gmbh");
}

#[test]
fn org_chart_is_validated() {
    check_org(&chart()).unwrap();
    let mut bad = chart();
    bad[2].manager = "nobody".into();
    assert!(check_org(&bad).unwrap_err().to_string().contains("nobody's user"));
    let mut cycle = chart();
    cycle.push(person("dloop", "eloop"));
    cycle.push(person("eloop", "dloop"));
    assert!(check_org(&cycle).unwrap_err().to_string().contains("loops"));
    let mut dup = chart();
    dup.push(person("bsales", "ahead"));
    assert!(check_org(&dup).unwrap_err().to_string().contains("twice"));
    let mut heads = chart();
    heads[1].manager.clear();
    assert!(check_org(&heads).is_err());
    let mut user = chart();
    user[1].user = "Bad.User".into();
    user[2].manager = "Bad.User".into();
    assert!(check_org(&user).is_err());
}

#[test]
fn added_staff_keeps_managers_valid() {
    let all = merge_people(&chart(), &[person("dnew", "bsales"), person("enew", "dnew")], 2).unwrap();
    assert_eq!(all.len(), 5);
    assert!(merge_people(&chart(), &[person("dnew", "bsales")], 2).is_err(), "count");
    assert!(merge_people(&chart(), &[person("dnew", "ghost")], 1).is_err(), "unknown manager");
    assert!(merge_people(&chart(), &[person("cclerk", "ahead")], 1).is_err(), "taken user");
    assert!(merge_people(&chart(), &[person("dnew", "")], 1).is_err(), "second head");
}

#[test]
fn failed_hook_leaves_the_range_untouched() {
    let (root, dirs) = range("fail");
    let slug = add_company(&dirs, "Nordic Dental Supply");
    let before = std::fs::read_to_string(dirs.runs.join("world/narrative.yaml")).unwrap();
    let err = activate(&dirs, &slug, &users(&["bsales", "cclerk"]), Some(&hook(&root, 3))).unwrap_err();
    assert!(err.to_string().contains("unchanged"), "{err}");
    assert_eq!(std::fs::read_to_string(dirs.runs.join("world/narrative.yaml")).unwrap(), before);
    assert!(dirs.runs.join("plans/lold.yaml").exists());
    assert!(dirs.active().unwrap().is_none());
    assert_eq!(slugs(&dirs).unwrap(), vec![slug.clone()], "no legacy import before the hook succeeds");
    assert!(dirs.personas.join("lold.yaml").exists());
    // the hook got the scratch copies
    let args = std::fs::read_to_string(root.join("hook.args")).unwrap().replace('\\', "/").replace('"', "");
    assert!(args.contains("--users bsales,cclerk") && args.contains("activate/narrative.yaml"), "{args}");
    assert!(dirs.company(&slug).join("activate/personas/cclerk.yaml").is_file());
}

#[test]
fn activation_imports_legacy_archives_and_switches() {
    let (root, dirs) = range("ok");
    let slug = add_company(&dirs, "Nordic Dental Supply");
    // refused: count must match the desktops, users must be staff, a run must not hold a lock
    assert!(activate(&dirs, &slug, &users(&["bsales"]), None).is_err());
    assert!(activate(&dirs, &slug, &users(&["bsales", "zz"]), None).is_err());
    let held = std::fs::File::options().write(true).open(dirs.runs.join("locks/ludius-lold.lock")).unwrap();
    held.lock().unwrap();
    assert!(activate(&dirs, &slug, &users(&["bsales", "cclerk"]), None).unwrap_err().to_string().contains("holds"));
    drop(held);

    let done = activate(&dirs, &slug, &users(&["cclerk", "bsales"]), Some(&hook(&root, 0))).unwrap();
    let legacy = "old-freight-ab";
    let archived = done.archived.expect("legacy state archived");
    assert!(archived.starts_with(dirs.company(legacy).join("history")));
    assert!(archived.join("world/narrative.yaml").is_file() && archived.join("plans/lold.yaml").is_file() && archived.join("monitor-interactions.jsonl").is_file());
    for kept in ["range", "locks", "openrouter-calls.json"] {
        assert!(dirs.runs.join(kept).exists(), "{kept} stays");
    }
    let imported = load(&dirs, legacy).unwrap();
    assert_eq!(imported.staff.iter().map(|p| p.user.as_str()).collect::<Vec<_>>(), ["lold", "mold"]);
    assert_eq!(imported.narrative.company, "Old Freight AB");
    let n = World::new(&dirs.runs).narrative().unwrap();
    assert_eq!((n.company.as_str(), n.accounts.clone()), ("Nordic Dental Supply", users(&["cclerk", "bsales"])));
    let desk: Vec<String> = crate::paths::yaml_files(&dirs.personas).unwrap().iter().map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(desk, ["bsales", "cclerk"]);
    assert_eq!(dirs.active().unwrap().as_deref(), Some(slug.as_str()));
    assert_eq!(load(&dirs, &slug).unwrap().narrative.accounts, users(&["cclerk", "bsales"]));
    assert!(remove(&dirs, &slug).is_err(), "active");
    assert!(remove(&dirs, legacy).is_err(), "holds history");

    // re-activating the active company re-provisions only
    std::fs::create_dir_all(dirs.runs.join("plans")).unwrap();
    let again = activate(&dirs, &slug, &users(&["bsales", "cclerk"]), Some(&hook(&root, 0))).unwrap();
    assert!(again.archived.is_none() && dirs.runs.join("plans").is_dir());

    // switching to another catalogue company archives this one's state
    let other = add_company(&dirs, "Nordic Dental Supply");
    assert_eq!(other, format!("{slug}-2"));
    let switched = activate(&dirs, &other, &users(&["ahead", "bsales"]), Some(&hook(&root, 0))).unwrap();
    let to = switched.archived.unwrap();
    assert!(to.starts_with(dirs.company(&slug).join("history")) && to.join("world").is_dir() && to.join("plans").is_dir());
    assert_eq!(history(&dirs, &slug).unwrap().len(), 1);
    assert!(remove(&dirs, &other).is_err(), "active");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn no_provision_skips_the_hook() {
    let (root, dirs) = range("noprov");
    let slug = add_company(&dirs, "Nordic Dental Supply");
    let done = activate(&dirs, &slug, &users(&["ahead", "cclerk"]), None).unwrap();
    assert!(!root.join("hook.args").exists() && !dirs.company(&slug).join("activate").exists());
    assert!(done.archived.is_some());
    assert_eq!(dirs.active().unwrap().as_deref(), Some(slug.as_str()));
    // a fresh catalogue company with no history can go once it is not active
    let spare = add_company(&dirs, "Spare Co");
    remove(&dirs, &spare).unwrap();
    assert!(!dirs.company(&spare).exists());
    std::fs::remove_dir_all(&root).unwrap();
}

const PNG: &[u8] = &[137, 80, 78, 71, 13, 10, 26, 10, 1, 2];

fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).map(|d| d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}

#[test]
fn images_are_generated_once_and_failures_are_recorded() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let (root, dirs) = range("images");
    let slug = add_company(&dirs, "Nordic Dental Supply");
    let want = ["ahead.image", "bsales.image", "cclerk.image", "company.logo"];
    assert_eq!(missing_images(&dirs, &slug).unwrap().iter().map(Image::file).collect::<Vec<_>>(), ["company.logo", "ahead.image", "bsales.image", "cclerk.image"]);

    // --no-images: nothing is made, nothing is reported
    assert_eq!(generated_images(&dirs, &slug, None, None, &|_| {}), ImageReport::default());
    assert!(!dirs.portraits(&slug).exists());

    // one portrait fails; the rest are made, never more than IMAGE_JOBS at once, and the logo asks for a PNG
    let (now, peak, calls) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    let flaky = |payload: &Value, png: bool| -> Result<Vec<u8>> {
        calls.fetch_add(1, SeqCst);
        let at = now.fetch_add(1, SeqCst) + 1;
        peak.fetch_max(at, SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(40));
        now.fetch_sub(1, SeqCst);
        let prompt = payload["prompt"].as_str().unwrap();
        ensure!(!prompt.contains("Anna BSALES"), "refused");
        ensure!(png == prompt.starts_with("Design a logo"), "logo is the PNG-only image");
        Ok(PNG.to_vec())
    };
    let report = images(&dirs, &slug, false, &flaky, None, &|_| {}).unwrap();
    assert_eq!(report.made, ["ahead.image", "cclerk.image", "company.logo"]);
    assert_eq!(report.failed.len(), 1);
    assert!(report.failed[0].0 == "bsales.image" && report.failed[0].1.contains("refused"));
    assert!(peak.load(SeqCst) <= IMAGE_JOBS && calls.load(SeqCst) == 4);
    assert_eq!(missing_images(&dirs, &slug).unwrap(), [Image::Portrait("bsales".into())]);
    assert_eq!(images_json(&dirs, &slug, &report).unwrap()["missing"], json!(["bsales.image"]));

    // --missing makes only what is lacking; a foreign file in a slot counts as missing; --all redoes everything
    let ok = |_: &Value, _: bool| Ok(PNG.to_vec());
    std::fs::write(dirs.portraits(&slug).join("ahead.image"), "not an image").unwrap();
    let again = images(&dirs, &slug, false, &ok, None, &|_| {}).unwrap();
    assert_eq!(again.made, ["ahead.image", "bsales.image"]);
    assert_eq!(files(&dirs.portraits(&slug)), want);
    assert_eq!(images(&dirs, &slug, true, &ok, None, &|_| {}).unwrap().made, want);
    // a user list (staff --add) makes those portraits only, no logo
    std::fs::remove_file(dirs.portraits(&slug).join("company.logo")).unwrap();
    assert_eq!(images(&dirs, &slug, false, &ok, Some(&users(&["cclerk", "ahead"])), &|_| {}).unwrap(), ImageReport::default());
    assert!(!dirs.portraits(&slug).join("company.logo").exists());
    // the active company's new files also go to runs/portraits
    activate(&dirs, &slug, &users(&["ahead", "bsales"]), None).unwrap();
    std::fs::remove_file(dirs.portraits(&slug).join("cclerk.image")).unwrap();
    images(&dirs, &slug, false, &ok, None, &|_| {}).unwrap();
    assert!(dirs.runs.join("portraits/cclerk.image").is_file() && dirs.runs.join("portraits/company.logo").is_file());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn activation_copies_the_companys_images_after_archiving_the_old_ones() {
    let (root, dirs) = range("portraits");
    let ok = |_: &Value, _: bool| Ok(PNG.to_vec());
    let (a, b) = (add_company(&dirs, "Nordic Dental Supply"), add_company(&dirs, "Other Supply"));
    images(&dirs, &a, false, &ok, None, &|_| {}).unwrap();
    images(&dirs, &b, false, &|_: &Value, _: bool| Ok([255, 216, 255, 9].to_vec()), Some(&users(&["ahead"])), &|_| {}).unwrap();
    // stray, non-image names in a catalogue folder are not copied
    std::fs::write(dirs.portraits(&a).join("notes.txt"), "x").unwrap();

    let first = activate(&dirs, &a, &users(&["ahead", "bsales"]), None).unwrap();
    assert_eq!(first.portraits, 4);
    assert_eq!(files(&dirs.runs.join("portraits")), ["ahead.image", "bsales.image", "cclerk.image", "company.logo"]);
    // the console regenerated a portrait on the range: re-activating the same company keeps it
    std::fs::write(dirs.runs.join("portraits/ahead.image"), [255, 216, 255, 7]).unwrap();
    assert_eq!(activate(&dirs, &a, &users(&["ahead", "bsales"]), None).unwrap().portraits, 0);
    assert_eq!(std::fs::read(dirs.runs.join("portraits/ahead.image")).unwrap(), [255, 216, 255, 7]);

    // switching archives a's range portraits (with the console's change) and shows only b's
    let done = activate(&dirs, &b, &users(&["ahead", "bsales"]), None).unwrap();
    assert_eq!(done.portraits, 1);
    assert_eq!(files(&dirs.runs.join("portraits")), ["ahead.image"]);
    assert_eq!(std::fs::read(dirs.runs.join("portraits/ahead.image")).unwrap(), [255, 216, 255, 9]);
    let kept = done.archived.unwrap().join("portraits");
    assert_eq!(std::fs::read(kept.join("ahead.image")).unwrap(), [255, 216, 255, 7]);
    assert!(kept.join("company.logo").is_file());
    // the catalogue's own copy is untouched
    assert!(dirs.portraits(&a).join("company.logo").is_file());
    std::fs::remove_dir_all(&root).unwrap();
}
