//! The company catalogue (`ludius company ...`): generated companies, each with its whole staff as personas, and
//! activating one on the range (its narrative becomes the range's, its chosen staff get the desktops).
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};

use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::images;
use crate::llm::{Check, DEFAULT_MODEL, LlmClient};
use crate::planner::make::{NARRATIVE_SYSTEM, seeded};
use crate::planner::{Narrative, Person, World, dump};
use crate::setup::{Generated, PERSONA_SYSTEM, persona_from};
use crate::tasks::{Persona, load_yaml};

pub const USAGE: &str = "usage: ludius company list [--json]
       ludius company show SLUG [--json]
       ludius company new [--name N] [--industry I] [--city C] [--country C] [--size N] [--departments a,b,c] [--notes TEXT] [--seed N] [--model M] [--no-images] [--json]
       ludius company staff SLUG --add N [--roles TEXT] [--model M] [--no-images] [--json] | staff SLUG --fill [--model M] [--no-images] [--json]
       ludius company images SLUG [--missing | --all] [--json]
       ludius company remove SLUG
       ludius company activate SLUG --users u1,u2,... [--no-provision] [--json]";

/// What a switched-away company's range state is: moved into its history, never deleted.
const ARCHIVED: [&str; 6] = ["world", "plans", "days", "portraits", "calls", "monitor-interactions.jsonl"];
/// People per persona-detail call.
const BATCH: usize = 15;
/// Images generated at once.
const IMAGE_JOBS: usize = 4;
const LOGO: &str = "company.logo";
const DEFAULT_TZ: &str = "Europe/Stockholm";
const USER: &str = r"^[a-z][a-z0-9]{1,9}$";
const NAME: &str = r"^[A-Za-zÀ-ɏ][A-Za-zÀ-ɏ .'-]*$";

/// What the operator gave `company new`; empty / 0 / [] when not given.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Brief {
    pub name: String,
    pub industry: String,
    pub city: String,
    pub country: String,
    pub size: u32,
    pub departments: Vec<String>,
    pub notes: String,
    pub seed: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub slug: String,
    pub created: String,
    pub model: String,
    pub brief: Brief,
}

/// Where the catalogue and the range's state live (env defaults; tests pass temp dirs).
pub struct Dirs {
    pub companies: PathBuf,
    pub runs: PathBuf,
    pub personas: PathBuf,
}

impl Dirs {
    pub fn from_env() -> Self {
        Self { companies: crate::paths::companies(), runs: crate::paths::runs(), personas: crate::paths::personas() }
    }

    fn company(&self, slug: &str) -> PathBuf {
        self.companies.join(slug)
    }

    /// The slug in `companies/active`, if any company was ever activated on this range.
    pub fn active(&self) -> Result<Option<String>> {
        match std::fs::read_to_string(self.companies.join("active")) {
            Ok(s) => Ok(Some(s.trim().to_string()).filter(|s| !s.is_empty())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("companies/active"),
        }
    }

    fn portraits(&self, slug: &str) -> PathBuf {
        self.company(slug).join("portraits")
    }

    fn set_active(&self, slug: &str) -> Result<()> {
        std::fs::create_dir_all(&self.companies)?;
        let tmp = self.companies.join(format!(".active.{}.tmp", std::process::id()));
        std::fs::write(&tmp, format!("{slug}\n"))?;
        std::fs::rename(&tmp, self.companies.join("active"))?;
        Ok(())
    }
}

pub struct Company {
    pub meta: Meta,
    pub narrative: Narrative,
    pub staff: Vec<Persona>,
}

fn rx(p: &str) -> regex::Regex {
    regex::Regex::new(p).expect("static pattern")
}

/// A known slug's catalogue entry (the narrative unchecked: listing must not depend on the range's chat config).
pub fn load(dirs: &Dirs, slug: &str) -> Result<Company> {
    ensure!(rx(r"^[a-z0-9][a-z0-9-]*$").is_match(slug), "slug {slug:?}: lower-case letters, digits and dashes");
    let dir = dirs.company(slug);
    ensure!(dir.join("company.yaml").is_file(), "no company {slug:?} in {}", dirs.companies.display());
    let staff_dir = dir.join("staff");
    let staff = if staff_dir.is_dir() { crate::paths::yaml_files(&staff_dir)?.iter().map(|p| load_yaml(p)).collect::<Result<_>>()? } else { vec![] };
    Ok(Company { meta: load_yaml(&dir.join("company.yaml"))?, narrative: load_yaml(&dir.join("narrative.yaml"))?, staff })
}

fn slugs(dirs: &Dirs) -> Result<Vec<String>> {
    if !dirs.companies.is_dir() {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for e in std::fs::read_dir(&dirs.companies)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && e.path().join("company.yaml").is_file() {
            out.push(name);
        }
    }
    out.sort();
    Ok(out)
}

pub fn slugify(name: &str) -> String {
    // shortcut: folds Latin-1 letters only (Frischküche -> frischkuche); other scripts become '-', add a table if needed.
    let mut s = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
            continue;
        }
        s.push_str(match c {
            'à'..='å' => "a",
            'æ' => "ae",
            'ç' => "c",
            'è'..='ë' => "e",
            'ì'..='ï' => "i",
            'ð' => "d",
            'ñ' => "n",
            'ò'..='ö' | 'ø' => "o",
            'ù'..='ü' => "u",
            'ý' | 'ÿ' => "y",
            'þ' => "th",
            'ß' => "ss",
            _ => "-",
        });
    }
    s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}

/// The company name's slug, made unique in the catalogue with -2, -3 ... (`active` is the marker file's name).
pub fn unique_slug(companies: &Path, name: &str) -> String {
    let base = Some(slugify(name)).filter(|s| !s.is_empty()).unwrap_or_else(|| "company".into());
    let taken = |s: &str| s == "active" || companies.join(s).exists();
    let mut slug = base.clone();
    let mut n = 2;
    while taken(&slug) {
        slug = format!("{base}-{n}");
        n += 1;
    }
    slug
}

/// Org chart: valid unique users, one head (empty manager), every other manager an existing user, no loops.
pub fn check_org(people: &[Person]) -> Result<()> {
    let (user, name) = (rx(USER), rx(NAME));
    let mut seen = BTreeSet::new();
    for p in people {
        ensure!(user.is_match(&p.user), "user {:?}: 2-10 lower-case letters or digits, starting with a letter", p.user);
        ensure!(seen.insert(p.user.as_str()), "user {:?} twice", p.user);
        ensure!(name.is_match(&p.name), "name {:?}: letters, spaces, dots, apostrophes, dashes", p.name);
        ensure!(!p.role.trim().is_empty() && !p.department.trim().is_empty(), "{}: role and department are required", p.user);
    }
    let heads: Vec<&str> = people.iter().filter(|p| p.manager.is_empty()).map(|p| p.user.as_str()).collect();
    ensure!(heads.len() == 1, "exactly one head of the company (empty manager), got {heads:?}");
    for p in people {
        ensure!(p.manager.is_empty() || seen.contains(p.manager.as_str()), "{}: manager {:?} is nobody's user", p.user, p.manager);
        let mut at = p;
        for _ in 0..=people.len() {
            if at.manager.is_empty() {
                break;
            }
            at = people.iter().find(|q| q.user == at.manager).expect("checked above");
        }
        ensure!(at.manager.is_empty(), "{}: the reporting line loops instead of reaching the head", p.user);
    }
    Ok(())
}

/// The org chart with `added` appended: exactly `n` new people with fresh users, existing people unchanged.
pub fn merge_people(existing: &[Person], added: &[Person], n: usize) -> Result<Vec<Person>> {
    ensure!(added.len() == n, "{} new people, {n} asked", added.len());
    let old: BTreeSet<&str> = existing.iter().map(|p| p.user.as_str()).collect();
    for p in added {
        ensure!(!old.contains(p.user.as_str()), "user {:?} is already taken", p.user);
        ensure!(!p.manager.is_empty(), "{}: a new person reports to someone", p.user);
    }
    let all: Vec<Person> = existing.iter().chain(added).cloned().collect();
    check_org(&all)?;
    Ok(all)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Org {
    tz: String,
    narrative: Narrative,
}

impl Check for Org {
    fn check(&self) -> Result<()> {
        check_org(&self.narrative.people)?;
        self.narrative.check()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Added {
    people: Vec<Person>,
}

impl Check for Added {}

/// `llm.json`, plus checks that need context (counts, the existing chart): a rejected answer is asked again with the reason.
fn ask<T: DeserializeOwned + Check>(llm: &LlmClient, system: &str, user: &str, accept: impl Fn(&T) -> Result<()>) -> Result<T> {
    let mut prompt = user.to_string();
    let mut last = None;
    for _ in 0..3 {
        let got: T = llm.json(system, &prompt, 0.9, 3)?;
        match accept(&got) {
            Ok(()) => return Ok(got),
            Err(e) => {
                eprintln!("   rejected: {e:#}");
                prompt = format!("{user}\n\nA previous answer was rejected: {e:#}. Mind that.");
                last = Some(e);
            }
        }
    }
    Err(last.expect("three attempts"))
}

fn brief_text(b: &Brief, seed: u64) -> String {
    let given: Vec<String> = [("Name", &b.name), ("Industry", &b.industry), ("City", &b.city), ("Country", &b.country), ("Notes", &b.notes)]
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| format!("- {k}: {}", v.trim()))
        .chain((!b.departments.is_empty()).then(|| format!("- Departments (use exactly these): {}", b.departments.join(", "))))
        .collect();
    let head = if given.is_empty() {
        "Invent a plausible, ordinary company: its name, industry, city, country and departments.".to_string()
    } else {
        format!("The operator's brief (keep every given detail):\n{}\nInvent everything not given: a plausible, ordinary company.", given.join("\n"))
    };
    format!("{head}\nVariety seed: {seed}.")
}

const PERSON_RULES: &str = "Each person: name (first and last), role (job title), department, user (account: first initial + last \
     name, lower case, 2-10 letters or digits, unique; add a digit on a clash), manager (the user of the person they report to).";

fn time_seed() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(1)
}

/// Full personas for `users` (people of `n`), in batches; name, role and department stay the org chart's.
fn personas_for(llm: &LlmClient, n: &Narrative, users: &[String], tz: &str, seed: u64, progress: &dyn Fn(&str)) -> Result<Vec<Persona>> {
    let mut out = vec![];
    for chunk in users.chunks(BATCH) {
        let people: Vec<&Person> = chunk.iter().map(|u| n.people.iter().find(|p| &p.user == u).context("user not in the org chart")).collect::<Result<_>>()?;
        let lines: Vec<String> = people.iter().map(|p| format!("- {} (user {}): {}, {}", p.name, p.user, p.role, p.department)).collect();
        let user = format!(
            "Company: {} in {}. {}\nReturn JSON {{\"personas\": [...]}} with exactly these {} employees, each with the name, user, role and \
             department given: \n{}\nEach also gets hours ([\"HH:MM\", \"HH:MM\"] working day) and style (2-3 sentences: how they write notes \
             and mails, how they name files, one work habit). They are desk workers who use Windows, Outlook, Word and Excel daily.",
            n.company,
            n.city,
            n.summary,
            chunk.len(),
            lines.join("\n")
        );
        let want: BTreeSet<&str> = chunk.iter().map(String::as_str).collect();
        let g: Generated = ask(llm, PERSONA_SYSTEM, &user, |g: &Generated| {
            let got: BTreeSet<&str> = g.personas.iter().map(|p| p.user.as_str()).collect();
            ensure!(got == want && g.personas.len() == want.len(), "personas for exactly these users: {}", chunk.join(", "));
            Ok(())
        })?;
        for mut p in g.personas {
            let person = people.iter().find(|q| q.user == p.user).expect("checked users");
            (p.name, p.role, p.department) = (person.name.clone(), person.role.clone(), person.department.clone());
            let persona = persona_from(p, &mut seeded(&format!("{seed}:{}", person.user)), tz);
            progress(&format!("   {} ({}): {}, {}", persona.name, persona.user, persona.role, persona.department));
            out.push(persona);
        }
    }
    Ok(out)
}

fn write_staff(dir: &Path, staff: &[Persona]) -> Result<()> {
    std::fs::create_dir_all(dir.join("staff"))?;
    for p in staff {
        std::fs::write(dir.join("staff").join(format!("{}.yaml", p.user)), serde_yaml::to_string(p)?)?;
    }
    Ok(())
}

/// Writes a whole new catalogue entry next to the catalogue, then renames it in, so a failure leaves no half company.
fn create(dirs: &Dirs, meta: &mut Meta, narrative: &Narrative, staff: &[Persona]) -> Result<String> {
    std::fs::create_dir_all(&dirs.companies)?;
    let tmp = dirs.companies.join(format!(".new-{}-{}", std::process::id(), time_seed()));
    dump(&tmp.join("narrative.yaml"), narrative, false)?;
    write_staff(&tmp, staff)?;
    meta.slug = unique_slug(&dirs.companies, &narrative.company);
    dump(&tmp.join("company.yaml"), meta, false)?;
    std::fs::rename(&tmp, dirs.company(&meta.slug))?;
    Ok(meta.slug.clone())
}

/// `company new`: the company, its org chart and every person's persona, then (with `make`) its logo and portraits.
/// Image failures are reported, never fatal: `company images` repeats them.
pub fn new_company(dirs: &Dirs, llm: &LlmClient, brief: Brief, make: Option<&Maker>, progress: &dyn Fn(&str)) -> Result<(String, ImageReport)> {
    let size = if brief.size == 0 { 12 } else { brief.size } as usize;
    ensure!((4..=40).contains(&size), "--size: 4..=40");
    let seed = if brief.seed == 0 { time_seed() } else { brief.seed };
    let departments = if brief.departments.is_empty() {
        "Pick 3-6 departments that fit the company".to_string()
    } else {
        format!("Every department is one of: {}", brief.departments.join(", "))
    };
    let user = format!(
        "{}\nRange start date: {}.\nReturn JSON {{\"tz\": the IANA time zone the company's city lies in (Europe/Stockholm for Uppsala, America/Los_Angeles for Seattle), \
         \"narrative\": {{company, city, summary (3-5 sentences, saying what the company does), people (exactly {size} entries: the whole \
         staff), projects (3-6 short strings), events (6-12 entries: date YYYY-MM-DD within four weeks of the start, what)}}}}.\n{PERSON_RULES} \
         Exactly one person, the head of the company, has manager \"\". Everyone else reports to someone in people, without loops: \
         department heads to the head, their staff to them. {departments}. Include routine events (month-end close, team meetings) and \
         a few one-offs (an office move, a supplier change, a system migration).",
        brief_text(&brief, seed),
        chrono::Local::now().format("%Y-%m-%d"),
    );
    progress(&format!("company: generating the org chart ({size} people) with {}", llm.model));
    let org: Org = ask(llm, NARRATIVE_SYSTEM, &user, |o: &Org| {
        ensure!(o.narrative.people.len() == size, "people: exactly {size} entries, got {}", o.narrative.people.len());
        if !brief.departments.is_empty() {
            for p in &o.narrative.people {
                ensure!(brief.departments.contains(&p.department), "{}: department {:?} is not one of {:?}", p.user, p.department, brief.departments);
            }
        }
        Ok(())
    })?;
    let tz = if org.tz.parse::<chrono_tz::Tz>().is_ok() { org.tz.clone() } else { DEFAULT_TZ.to_string() };
    let mut narrative = org.narrative;
    narrative.accounts.clear();
    progress(&format!("company: {} ({}), tz {tz}; writing {size} personas", narrative.company, narrative.city));
    let users: Vec<String> = narrative.people.iter().map(|p| p.user.clone()).collect();
    let staff = personas_for(llm, &narrative, &users, &tz, seed, progress)?;
    let mut meta = Meta { slug: String::new(), created: chrono::Local::now().to_rfc3339(), model: llm.model.clone(), brief };
    let slug = create(dirs, &mut meta, &narrative, &staff)?;
    progress(&format!("company: {slug} -> {}; planner cost ${:.4}", dirs.company(&slug).display(), llm.cost.get()));
    let report = generated_images(dirs, &slug, make, None, progress);
    Ok((slug, report))
}

/// `company staff --add N` (`n` > 0) or `--fill` (`n` == 0): new people in the org chart and personas for whoever lacks one.
pub fn staff(dirs: &Dirs, llm: &LlmClient, slug: &str, n: usize, roles: &str, make: Option<&Maker>, progress: &dyn Fn(&str)) -> Result<(Vec<String>, ImageReport)> {
    let mut c = load(dirs, slug)?;
    let dir = dirs.company(slug);
    if n > 0 {
        ensure!((1..=20).contains(&n), "--add: 1..=20");
        let chart: Vec<String> = c.narrative.people.iter().map(|p| format!("- {} (user {}): {}, {}, manager {:?}", p.name, p.user, p.role, p.department, p.manager)).collect();
        let roles = if roles.trim().is_empty() { String::new() } else { format!(" Roles wanted: {}.", roles.trim()) };
        let user = format!(
            "Company: {} in {}. {}\nCurrent org chart:\n{}\nAdd exactly {n} new employees that fit the company.{roles} Return JSON {{\"people\": \
             [...]}} with only the new people. {PERSON_RULES} A user must not be anyone's above. Each new person reports to someone \
             existing or newly added (never \"\"), without loops.",
            c.narrative.company,
            c.narrative.city,
            c.narrative.summary,
            chart.join("\n")
        );
        progress(&format!("company {slug}: adding {n} people with {}", llm.model));
        let added: Added = ask(llm, NARRATIVE_SYSTEM, &user, |a: &Added| merge_people(&c.narrative.people, &a.people, n).map(drop))?;
        c.narrative.people = merge_people(&c.narrative.people, &added.people, n)?;
    }
    let have: BTreeSet<String> = c.staff.iter().map(|p| p.user.clone()).collect();
    let missing: Vec<String> = c.narrative.people.iter().map(|p| p.user.clone()).filter(|u| !have.contains(u)).collect();
    let tz = c.staff.first().map(|p| p.tz.clone()).unwrap_or_else(|| DEFAULT_TZ.into());
    let seed = if c.meta.brief.seed == 0 { time_seed() } else { c.meta.brief.seed };
    let staff = personas_for(llm, &c.narrative, &missing, &tz, seed, progress)?;
    // personas first: a narrative person without one is what --fill repairs, the reverse would be an orphan file
    write_staff(&dir, &staff)?;
    dump(&dir.join("narrative.yaml"), &c.narrative, false)?;
    progress(&format!("company {slug}: {} personas written; planner cost ${:.4}", staff.len(), llm.cost.get()));
    let report = generated_images(dirs, slug, make, Some(&missing), progress);
    Ok((missing, report))
}

// --- logo and portraits --------------------------------------------------------------------------------

/// Sends one images-API payload (`true`: the logo, PNG only) and returns the checked image bytes.
pub type Maker<'a> = dyn Fn(&Value, bool) -> Result<Vec<u8>> + Sync + 'a;

/// What a company's `portraits/` folder holds: the logo and one portrait per person on the org chart.
#[derive(Debug, Clone, PartialEq)]
pub enum Image {
    Logo,
    Portrait(String),
}

impl Image {
    pub fn file(&self) -> String {
        match self {
            Image::Logo => LOGO.into(),
            Image::Portrait(user) => format!("{user}.image"),
        }
    }

    fn payload(&self, c: &Company) -> Result<Value> {
        let n = &c.narrative;
        Ok(match self {
            Image::Logo => images::logo_payload(&n.company, &n.city, &n.summary),
            Image::Portrait(user) => {
                let p = n.people.iter().find(|p| &p.user == user).context("user not in the org chart")?;
                images::portrait_payload(&p.name, &p.role, &p.department, &n.company, &n.city)
            }
        })
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct ImageReport {
    pub made: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// The logo, then the people's portraits (`users`: only those people, no logo).
fn wanted(c: &Company, users: Option<&[String]>) -> Vec<Image> {
    let people = c.narrative.people.iter().map(|p| p.user.clone()).filter(|u| users.is_none_or(|only| only.contains(u)));
    users.is_none().then_some(Image::Logo).into_iter().chain(people.map(Image::Portrait)).collect()
}

fn have(dirs: &Dirs, slug: &str, img: &Image) -> bool {
    images::is_image(&dirs.portraits(slug).join(img.file()), matches!(img, Image::Logo))
}

/// The images `slug` lacks (an unreadable or foreign file counts as missing).
pub fn missing_images(dirs: &Dirs, slug: &str) -> Result<Vec<Image>> {
    Ok(wanted(&load(dirs, slug)?, None).into_iter().filter(|i| !have(dirs, slug, i)).collect())
}

fn is_image_name(name: &str) -> bool {
    name == LOGO || name.strip_suffix(".image").is_some_and(|u| rx(USER).is_match(u))
}

/// Copies `names` (default: every image) of the company's `portraits/` into runs/portraits, each file whole or not at all.
/// Without `replace`, a file already there stays (the console may have regenerated it).
fn sync_portraits(dirs: &Dirs, slug: &str, names: Option<&[String]>, replace: bool) -> Result<usize> {
    let from = dirs.portraits(slug);
    if !from.is_dir() {
        return Ok(0);
    }
    let to = dirs.runs.join("portraits");
    std::fs::create_dir_all(&to)?;
    let mut n = 0;
    for e in std::fs::read_dir(&from)? {
        let name = e?.file_name().to_string_lossy().into_owned();
        if !is_image_name(&name) || names.is_some_and(|only| !only.contains(&name)) || (!replace && to.join(&name).exists()) {
            continue;
        }
        let tmp = to.join(format!(".{name}.{}.tmp", std::process::id()));
        std::fs::copy(from.join(&name), &tmp).with_context(|| format!("copy {name} into {}", to.display()))?;
        std::fs::rename(&tmp, to.join(&name))?;
        n += 1;
    }
    Ok(n)
}

fn write_image(dir: &Path, file: &str, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{file}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, dir.join(file))?;
    Ok(())
}

/// Makes `jobs` (at most IMAGE_JOBS at once) into `dir`; one failing never stops the others.
fn make_all(dir: &Path, jobs: Vec<(Image, Value)>, make: &Maker, progress: &dyn Fn(&str)) -> ImageReport {
    let total = jobs.len();
    let queue = Mutex::new(jobs.into_iter());
    let (tx, rx) = mpsc::channel();
    let mut report = ImageReport::default();
    std::thread::scope(|s| {
        for _ in 0..IMAGE_JOBS.min(total) {
            let (tx, queue) = (tx.clone(), &queue);
            s.spawn(move || {
                while let Some((img, payload)) = { let next = queue.lock().unwrap().next(); next } {
                    let file = img.file();
                    let done = make(&payload, matches!(img, Image::Logo)).and_then(|b| write_image(dir, &file, &b));
                    let _ = tx.send((file, done));
                }
            });
        }
        drop(tx);
        for (file, done) in rx {
            match done {
                Ok(()) => {
                    progress(&format!("   image {}/{total}: {file}", report.made.len() + report.failed.len() + 1));
                    report.made.push(file);
                }
                Err(e) => {
                    progress(&format!("   image {file} failed: {e:#}"));
                    report.failed.push((file, format!("{e:#}")));
                }
            }
        }
    });
    report.made.sort();
    report.failed.sort();
    report
}

/// `company images`: generates `which` of `slug`'s images (the missing ones, or all with `all`). On the active company
/// the new files also go to runs/portraits.
pub fn images(dirs: &Dirs, slug: &str, all: bool, make: &Maker, users: Option<&[String]>, progress: &dyn Fn(&str)) -> Result<ImageReport> {
    let c = load(dirs, slug)?;
    let jobs: Vec<(Image, Value)> = wanted(&c, users)
        .into_iter()
        .filter(|i| all || !have(dirs, slug, i))
        .map(|i| i.payload(&c).map(|p| (i, p)))
        .collect::<Result<_>>()?;
    progress(&format!("company {slug}: generating {} images", jobs.len()));
    let report = make_all(&dirs.portraits(slug), jobs, make, progress);
    let _switch = switch_lock(dirs)?; // an activation can't switch companies between this check and the copy
    if dirs.active()?.as_deref() == Some(slug) {
        sync_portraits(dirs, slug, Some(&report.made), true)?;
    }
    Ok(report)
}

/// The images step of `new` / `staff`: skipped without `make`; an error becomes a report that lists the people as failed.
fn generated_images(dirs: &Dirs, slug: &str, make: Option<&Maker>, users: Option<&[String]>, progress: &dyn Fn(&str)) -> ImageReport {
    let Some(make) = make else { return ImageReport::default() };
    images(dirs, slug, false, make, users, progress).unwrap_or_else(|e| {
        progress(&format!("company {slug}: images not generated: {e:#}; `ludius company images {slug}` repeats them"));
        ImageReport { made: vec![], failed: vec![("*".into(), format!("{e:#}"))] }
    })
}

/// `made` / `failed` of a run plus what the folder still lacks, for `--json`.
fn images_json(dirs: &Dirs, slug: &str, report: &ImageReport) -> Result<Value> {
    let missing: Vec<String> = missing_images(dirs, slug)?.iter().map(Image::file).collect();
    Ok(json!({
        "made": report.made,
        "failed": report.failed.iter().map(|(file, error)| json!({"file": file, "error": error})).collect::<Vec<_>>(),
        "missing": missing,
    }))
}

/// Why the range can't be switched now, if a run holds it: a desktop or planner lock held, a day reservation, a warp clock.
pub fn range_busy(runs: &Path) -> Result<Option<String>> {
    let locks = runs.join("locks");
    if !locks.is_dir() {
        return Ok(None);
    }
    for e in std::fs::read_dir(&locks)? {
        let path = e?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if name.ends_with(".day.json") {
            return Ok(Some(format!("a Temporal day reserves a desktop ({})", path.display())));
        }
        if name == "clock-range.json" {
            return Ok(Some(format!("a warp holds the range clock ({}); unwarp first", path.display())));
        }
        if name.ends_with(".lock") {
            let f = std::fs::OpenOptions::new().read(true).write(true).open(&path)?;
            if f.try_lock().is_err() {
                return Ok(Some(format!("a run holds {}", path.display())));
            }
        }
    }
    Ok(None)
}

/// The range's unmanaged narrative and persona files as a catalogue company (staff = the desktops' personas only).
fn import_legacy(dirs: &Dirs) -> Result<String> {
    let narrative: Narrative = load_yaml(&dirs.runs.join("world").join("narrative.yaml"))?;
    let staff: Vec<Persona> = crate::paths::yaml_files(&dirs.personas)?.iter().map(|p| load_yaml(p)).collect::<Result<_>>()?;
    let mut meta = Meta { slug: String::new(), created: chrono::Local::now().to_rfc3339(), model: String::new(), brief: Brief::default() };
    create(dirs, &mut meta, &narrative, &staff)
}

/// Moves the range state of `slug` into its history; the path if anything was there to move.
fn archive(dirs: &Dirs, slug: &str) -> Result<Option<PathBuf>> {
    let present: Vec<&str> = ARCHIVED.iter().copied().filter(|n| dirs.runs.join(n).exists()).collect();
    if present.is_empty() {
        return Ok(None);
    }
    let ts = chrono::Local::now().format("%Y%m%dT%H%M%S").to_string();
    let history = dirs.company(slug).join("history");
    let mut to = history.join(&ts);
    let mut n = 2;
    while to.exists() {
        to = history.join(format!("{ts}-{n}"));
        n += 1;
    }
    std::fs::create_dir_all(&to)?;
    for name in present {
        // rename only: on another filesystem this fails and nothing is lost
        std::fs::rename(dirs.runs.join(name), to.join(name)).with_context(|| format!("archive {} into {}", name, to.display()))?;
    }
    Ok(Some(to))
}

#[derive(Debug)]
pub struct Activated {
    pub slug: String,
    pub users: Vec<String>,
    pub archived: Option<PathBuf>,
    /// Images copied into runs/portraits.
    pub portraits: usize,
}

/// `company activate`: provision through the hook (`script`; None = --no-provision), archive the old company's
/// range state, then make this one the range's. Every step is safe to re-run after a failure.
pub fn activate(dirs: &Dirs, slug: &str, users: &[String], script: Option<&Path>) -> Result<Activated> {
    let mut c = load(dirs, slug)?;
    c.narrative.check()?;
    let dir = dirs.company(slug);
    ensure!(!users.is_empty(), "--users: at least one");
    let mut seen = BTreeSet::new();
    for u in users {
        ensure!(seen.insert(u), "--users: {u} twice");
        ensure!(dir.join("staff").join(format!("{u}.yaml")).is_file(), "{u} is not on {slug}'s staff (company staff {slug} --fill)");
    }
    let desktops = crate::paths::yaml_files(&dirs.personas).with_context(|| format!("persona files in {}", dirs.personas.display()))?.len();
    ensure!(users.len() == desktops, "--users: {} given, the range has {desktops} desktops (persona files in {})", users.len(), dirs.personas.display());
    if let Some(why) = range_busy(&dirs.runs)? {
        bail!("refusing to switch the range's company: {why}");
    }
    c.narrative.accounts = users.to_vec();
    if let Some(script) = script {
        let act = dir.join("activate");
        if act.exists() {
            std::fs::remove_dir_all(&act)?; // our own scratch copy of this company's files
        }
        let personas = act.join("personas");
        std::fs::create_dir_all(&personas)?;
        dump(&act.join("narrative.yaml"), &c.narrative, false)?;
        for u in users {
            std::fs::copy(dir.join("staff").join(format!("{u}.yaml")), personas.join(format!("{u}.yaml")))?;
        }
        let status = std::process::Command::new(script)
            .arg("--company")
            .arg(&dir)
            .arg("--narrative")
            .arg(act.join("narrative.yaml"))
            .arg("--personas")
            .arg(&personas)
            .arg("--users")
            .arg(users.join(","))
            .status()
            .with_context(|| format!("run {}", script.display()))?;
        ensure!(status.success(), "{} failed ({status}); the range's company is unchanged", script.display());
    }
    let _switch = switch_lock(dirs)?;
    let mut old = dirs.active()?;
    if old.is_none() && dirs.runs.join("world").join("narrative.yaml").is_file() {
        let legacy = import_legacy(dirs)?;
        dirs.set_active(&legacy)?; // the range's company is now a catalogue one: a re-run archives it, never imports twice
        old = Some(legacy);
    }
    let archived = match old {
        Some(o) if o != slug => archive(dirs, &o)?,
        _ => None,
    };
    World::new(&dirs.runs).save_narrative(&c.narrative)?;
    for p in crate::paths::yaml_files(&dirs.personas)? {
        std::fs::remove_file(p)?; // copies: the catalogue (or the legacy import above) keeps every persona
    }
    for u in users {
        std::fs::copy(dir.join("staff").join(format!("{u}.yaml")), dirs.personas.join(format!("{u}.yaml")))?;
    }
    dump(&dir.join("narrative.yaml"), &c.narrative, false)?;
    dirs.set_active(slug)?;
    // after set_active: a failed copy is repaired by running the activation again (the old state is archived by now)
    let portraits = sync_portraits(dirs, slug, None, false)?;
    Ok(Activated { portraits, slug: slug.to_string(), users: users.to_vec(), archived })
}

/// Held (blocking) while the active company is switched, and while `company images` copies to the active company's
/// runs/portraits: otherwise those images could land on top of a newly activated company's.
fn switch_lock(dirs: &Dirs) -> Result<std::fs::File> {
    std::fs::create_dir_all(&dirs.companies)?;
    let f = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(dirs.companies.join(".switch.lock"))?;
    f.lock()?;
    Ok(f)
}

/// `company remove`: never the active company, never one holding archived range state.
pub fn remove(dirs: &Dirs, slug: &str) -> Result<()> {
    load(dirs, slug)?;
    ensure!(dirs.active()?.as_deref() != Some(slug), "{slug} is the range's active company");
    let history = dirs.company(slug).join("history");
    ensure!(!history.is_dir() || std::fs::read_dir(&history)?.next().is_none(), "{slug} holds archived range state in {}; move it out first", history.display());
    std::fs::remove_dir_all(dirs.company(slug))?;
    Ok(())
}

fn history(dirs: &Dirs, slug: &str) -> Result<Vec<String>> {
    let h = dirs.company(slug).join("history");
    if !h.is_dir() {
        return Ok(vec![]);
    }
    let mut out: Vec<String> = std::fs::read_dir(&h)?.map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned())).collect::<std::io::Result<_>>()?;
    out.sort();
    Ok(out)
}

fn print_json(v: &serde_json::Value) -> Result<()> {
    println!("{}", serde_json::to_string(v)?);
    Ok(())
}

/// Splits `args` into positionals, flag values (flags in `valued`) and switches.
struct Args {
    pos: Vec<String>,
    vals: std::collections::BTreeMap<String, String>,
    switches: BTreeSet<String>,
}

fn parse(args: &[String], valued: &[&str], switches: &[&str]) -> Result<Args> {
    let mut a = Args { pos: vec![], vals: Default::default(), switches: Default::default() };
    let mut it = args.iter();
    while let Some(x) = it.next() {
        if valued.contains(&x.as_str()) {
            let v = it.next().with_context(|| format!("{x} needs a value\n{USAGE}"))?;
            a.vals.insert(x.clone(), v.clone());
        } else if switches.contains(&x.as_str()) {
            a.switches.insert(x.clone());
        } else if x.starts_with("--") {
            bail!("unknown option {x}\n{USAGE}");
        } else {
            a.pos.push(x.clone());
        }
    }
    Ok(a)
}

impl Args {
    fn val(&self, k: &str) -> String {
        self.vals.get(k).cloned().unwrap_or_default()
    }
    fn num<T: std::str::FromStr + Default>(&self, k: &str) -> Result<T> {
        self.vals.get(k).map(|v| v.parse::<T>().map_err(|_| anyhow::anyhow!("{k}: a number"))).transpose().map(Option::unwrap_or_default)
    }
    fn slug(&self) -> Result<&str> {
        self.pos.first().map(String::as_str).with_context(|| format!("SLUG is required\n{USAGE}"))
    }
}

fn llm(a: &Args) -> Result<LlmClient> {
    let model = a.vals.get("--model").cloned().unwrap_or_else(|| std::env::var("LUDIUS_PLANNER_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into()));
    LlmClient::new(&crate::paths::env("OPENROUTER_API_KEY"), Some(&model))
}

/// The image generator for `new` / `staff` / `images`; None with `--no-images`.
fn maker(a: &Args) -> Result<Option<Box<Maker<'static>>>> {
    if a.switches.contains("--no-images") {
        return Ok(None);
    }
    let (http, key) = (images::client()?, crate::paths::env("OPENROUTER_API_KEY"));
    Ok(Some(Box::new(move |payload, png_only| images::generate(&http, &key, payload, png_only))))
}

/// `ludius company ...` (args after `company`).
pub fn main(args: &[String]) -> Result<()> {
    let Some(cmd) = args.first() else { bail!(USAGE) };
    let a = parse(
        &args[1..],
        &["--name", "--industry", "--city", "--country", "--size", "--departments", "--notes", "--seed", "--model", "--add", "--roles", "--users"],
        &["--json", "--fill", "--no-provision", "--no-images", "--missing", "--all"],
    )?;
    let json = a.switches.contains("--json");
    let dirs = Dirs::from_env();
    let progress = |s: &str| eprintln!("{s}");
    match cmd.as_str() {
        "list" => {
            let active = dirs.active()?;
            let mut rows = vec![];
            for slug in slugs(&dirs)? {
                let c = load(&dirs, &slug)?;
                rows.push(json!({
                    "slug": slug, "company": c.narrative.company, "city": c.narrative.city, "industry": c.meta.brief.industry,
                    "staff": c.staff.len(), "created": c.meta.created, "active": active.as_deref() == Some(slug.as_str()),
                }));
            }
            if json {
                return print_json(&json!(rows));
            }
            for r in &rows {
                println!("{}{} {} ({}): {} staff, created {}", if r["active"] == true { "* " } else { "  " }, r["slug"].as_str().unwrap_or(""), r["company"].as_str().unwrap_or(""), r["city"].as_str().unwrap_or(""), r["staff"], r["created"].as_str().unwrap_or(""));
            }
        }
        "show" => {
            let slug = a.slug()?;
            let c = load(&dirs, slug)?;
            let active = dirs.active()?.as_deref() == Some(slug);
            let hist = history(&dirs, slug)?;
            if json {
                return print_json(&json!({"meta": c.meta, "narrative": c.narrative, "staff": c.staff, "active": active, "history": hist}));
            }
            println!("{} ({}){}\n{}\n", c.narrative.company, c.narrative.city, if active { ", active on this range" } else { "" }, c.narrative.summary);
            for p in &c.narrative.people {
                let has = if c.staff.iter().any(|s| s.user == p.user) { "" } else { "  (no persona)" };
                println!("  {:<10} {} - {}, {} (reports to {}){has}", p.user, p.name, p.role, p.department, if p.manager.is_empty() { "-" } else { &p.manager });
            }
            if !hist.is_empty() {
                println!("\nhistory: {}", hist.join(", "));
            }
        }
        "new" => {
            let brief = Brief {
                name: a.val("--name"),
                industry: a.val("--industry"),
                city: a.val("--city"),
                country: a.val("--country"),
                size: a.num("--size")?,
                departments: a.val("--departments").split(',').map(str::trim).filter(|d| !d.is_empty()).map(String::from).collect(),
                notes: a.val("--notes"),
                seed: a.num("--seed")?,
            };
            ensure!(brief.size == 0 || (4..=40).contains(&brief.size), "--size: 4..=40");
            let (slug, report) = new_company(&dirs, &llm(&a)?, brief, maker(&a)?.as_deref(), &progress)?;
            if json {
                return print_json(&json!({"slug": slug, "images": images_json(&dirs, &slug, &report)?}));
            }
            println!("{slug}");
        }
        "staff" => {
            let slug = a.slug()?;
            let n: usize = a.num("--add")?;
            let fill = a.switches.contains("--fill");
            ensure!((n > 0) != fill, "staff: --add N (1..=20) or --fill\n{USAGE}");
            ensure!(fill || n <= 20, "--add: 1..=20");
            let (added, report) = staff(&dirs, &llm(&a)?, slug, n, &a.val("--roles"), maker(&a)?.as_deref(), &progress)?;
            if json {
                return print_json(&json!({"slug": slug, "added": added, "images": images_json(&dirs, slug, &report)?}));
            }
            println!("{}", added.join(" "));
        }
        "images" => {
            let slug = a.slug()?;
            let all = a.switches.contains("--all");
            ensure!(!(all && a.switches.contains("--missing")), "images: --missing or --all, not both\n{USAGE}");
            ensure!(!a.switches.contains("--no-images"), "images: --no-images makes no sense here\n{USAGE}");
            let make = maker(&a)?.expect("images need a generator");
            let report = images(&dirs, slug, all, &*make, None, &progress)?;
            let failed = report.failed.len();
            if json {
                print_json(&json!({"slug": slug, "images": images_json(&dirs, slug, &report)?}))?;
            } else {
                println!("{} made, {failed} failed", report.made.len());
            }
            ensure!(failed == 0, "{failed} images failed (company images {slug} retries the missing ones)");
        }
        "remove" => {
            let slug = a.slug()?;
            remove(&dirs, slug)?;
            println!("removed {slug}");
        }
        "activate" => {
            let slug = a.slug()?;
            let users: Vec<String> = a.val("--users").split(',').map(str::trim).filter(|u| !u.is_empty()).map(String::from).collect();
            let script = if a.switches.contains("--no-provision") {
                None
            } else {
                let s = crate::paths::env("LUDIUS_ACTIVATE_SCRIPT");
                ensure!(!s.is_empty(), "LUDIUS_ACTIVATE_SCRIPT is not set: nothing can provision the range's accounts (--no-provision to skip)");
                Some(PathBuf::from(s))
            };
            let done = activate(&dirs, slug, &users, script.as_deref())?;
            let archived = done.archived.as_ref().map(|p| p.display().to_string());
            if json {
                return print_json(&json!({"slug": done.slug, "users": done.users, "archived": archived, "portraits": done.portraits}));
            }
            println!("{} active on {}{}", done.slug, done.users.join(", "), archived.map(|p| format!("; archived the previous company's state to {p}")).unwrap_or_default());
        }
        _ => bail!(USAGE),
    }
    Ok(())
}

#[cfg(test)]
mod tests;
