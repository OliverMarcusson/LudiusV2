//! Task templates, their plan-load validators, personas and planned instances.
use super::*;

pub(crate) fn save_extension(app: &str) -> Option<&'static str> {
    match app {
        "notepad" => Some(".txt"),
        "wordpad" => Some(".rtf"),
        "excel" => Some(".xlsx"),
        "word" => Some(".docx"),
        "powerpoint" => Some(".pptx"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyCommit {
    pub keys: String,
    pub focus: ElementCheck,
}

pub(crate) fn d_budget_steps() -> u32 {
    40
}
pub(crate) fn d_budget_minutes() -> f64 {
    8.0
}
pub(crate) fn d_abandon() -> String {
    "close_without_saving".into()
}
pub(crate) fn d_weight() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub task: String,
    pub app: String,
    #[serde(default)]
    pub capability: Option<String>,
    #[serde(default)]
    pub processes: Vec<String>,
    pub variants: Vec<Vec<String>>,
    #[serde(default)]
    pub weights: Option<Vec<f64>>,
    pub subgoals: IndexMap<String, Subgoal>,
    #[serde(default = "d_budget_steps")]
    pub budget_steps: u32,
    #[serde(default = "d_budget_minutes")]
    pub budget_minutes: f64,
    #[serde(default = "d_abandon")]
    pub on_abandon: String,
    #[serde(default)]
    pub params: Vec<String>,
    #[serde(default)]
    pub defaults: IndexMap<String, String>,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub example: IndexMap<String, String>,
    #[serde(default)]
    pub resembles: String,
    #[serde(default = "d_weight")]
    pub plan_weight: f64,
    #[serde(default)]
    pub pixels: Option<Pixels>,
    #[serde(default)]
    pub writes: Vec<String>,
    #[serde(default)]
    pub removes: Vec<String>,
    #[serde(default)]
    pub fallback_for: String,
    #[serde(default)]
    pub key_commits: Vec<KeyCommit>,
}

impl Template {
    pub fn cap(&self) -> &str {
        self.capability.as_deref().unwrap_or("")
    }

    pub fn attaches(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for d in self.subgoals.values().filter_map(|s| s.done.as_ref()) {
            for p in [d.mail.as_ref().and_then(|m| m.attachment.clone()), d.chat_file.as_ref().map(|c| c.path.clone())].into_iter().flatten() {
                if !p.is_empty() && !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    pub fn sends_mail(&self) -> bool {
        sends(self.cap()).is_some()
    }

    /// Whether a step ends with every window of one of `processes` gone.
    pub fn closes(&self, processes: &[String]) -> bool {
        self.dones().filter_map(|d| d.window.as_ref()).any(|w| {
            w.absent && w.title.is_none() && w.process.as_ref().is_some_and(|p| processes.iter().any(|x| x.eq_ignore_ascii_case(p)))
        })
    }

    pub fn irreversible(&self) -> bool {
        irreversible(self.cap())
    }

    pub fn send_form(&self) -> &'static str {
        sends(self.cap()).unwrap_or("mail")
    }

    pub fn task_content(&self) -> Option<&'static str> {
        matches!(self.cap(), "mail.reply" | "mail.reply_all").then_some("reply")
    }

    pub(crate) fn dones(&self) -> impl Iterator<Item = &Done> {
        self.subgoals.values().filter_map(|s| s.done.as_ref())
    }

    /// Pydantic's after-validators, in their order; some fill in derived fields.
    pub(crate) fn validate(&mut self) -> Result<()> {
        let t = self.task.clone();
        if let Some(c) = &self.capability {
            ensure!(CAPABILITIES.contains(&c.as_str()), "{t}: unknown capability {c:?}");
        }
        ensure!(self.cap().starts_with("desk.") == self.dones().any(|d| d.desk), "{t}: desk tasks require their own external check");
        if self.sends_mail() {
            ensure!(!self.subgoals.values().any(|s| matches!(s.text.as_deref(), Some("to" | "cc" | "also_to"))),
                "{t}: use Outlook's address book or preserve reply recipients");
        }
        ensure!(self.plan_weight > 0.0 && self.plan_weight <= 1.0, "{t}: plan_weight in (0, 1]");
        if let Some(px) = &self.pixels {
            ensure!(!px.anchors.is_empty() && px.done.values().all(|c| !c.present.is_empty()), "{t}: pixels need anchors and present");
        }
        for sg in self.subgoals.values() {
            sg.validate().with_context(|| t.clone())?;
        }
        // _profile
        let p = profile(&self.app)?;
        if self.processes.is_empty() && !p.process.is_empty() {
            self.processes = vec![p.process.clone()];
        }
        ensure!(!self.processes.is_empty(), "{t}: no processes, and app {:?} has no profile process", self.app);
        if !p.launch_query.is_empty() {
            self.defaults.entry("launch_query".into()).or_insert(p.launch_query.clone());
        }
        for sg in self.subgoals.values_mut() {
            sg.keys = sg.keys.iter().map(|k| p.keys.get(k).cloned().unwrap_or_else(|| k.clone())).collect();
        }
        // _task_content
        if self.task_content() == Some("reply") {
            let checks: Vec<&MailCheck> = self.dones().filter_map(|d| d.mail.as_ref()).collect();
            ensure!(
                !checks.is_empty() && checks.iter().all(|c| c.reply_to == "{reply_to}") && !self.params.contains(&"body".into()),
                "{t}: a task-time reply needs mail checks with reply_to and no planned body"
            );
        }
        // _recipients: more To and Cc go with the capabilities that mail several colleagues
        let checks: Vec<&MailCheck> = self.dones().filter_map(|d| d.mail.as_ref()).collect();
        let reply_all = self.cap() == "mail.reply_all";
        ensure!(
            checks.iter().all(|c| c.also_to.is_none() || reply_all) && checks.iter().all(|c| c.cc.is_none() || matches!(self.cap(), "mail.send" | "mail.reply_all")),
            "{t}: also_to goes with mail.reply_all, cc with mail.send or mail.reply_all"
        );
        ensure!(
            !reply_all || (!checks.is_empty() && checks.iter().all(|c| c.also_to.as_deref() == Some("{also_to}") && c.cc.as_deref() == Some("{cc}"))),
            "{t}: mail.reply_all checks also_to '{{also_to}}' and cc '{{cc}}', bound from the original mail"
        );
        let forwards = self.cap() == "mail.forward";
        ensure!(
            checks.iter().all(|c| c.forward == forwards) && (!forwards || (!checks.is_empty() && self.params.iter().any(|p| p == "sender"))),
            "{t}: mail.forward needs mail checks with forward (only it) and a sender param"
        );
        // _read
        let params: BTreeSet<&str> = self.params.iter().map(String::as_str).collect();
        let reads = self.dones().any(|d| d.read);
        let readers = matches!(self.cap(), "mail.read" | "mail.search");
        ensure!(
            reads == readers && (!reads || params.is_superset(&BTreeSet::from(["sender", "subject"]))),
            "{t}: mail.read and mail.search need a read done check and params sender, subject (only they)"
        );
        ensure!(self.cap() != "mail.search" || params.contains("query"), "{t}: mail.search types a planned query");
        let typed = self.subgoals.values().any(|sg| {
            let searched = self.cap() == "mail.search" && sg.text.as_deref() == Some("query");
            sg.text.as_deref().is_some_and(|x| x != LAUNCH_TEXT && !searched) || !sg.search.is_empty() || sg.copy_text || !sg.allow_destructive.is_empty()
        });
        ensure!(!(reads && (!self.writes.is_empty() || typed)), "{t}: mail.read and mail.search type only the launch query (a search its query), no writes or destructive clicks");
        let files = self.dones().any(|d| d.filed);
        ensure!(
            files == (self.cap() == "mail.file") && (!files || params == BTreeSet::from(["sender", "subject", "folder"])),
            "{t}: mail.file needs a filed done check and params sender, subject, folder"
        );
        let deletes = self.dones().any(|d| d.deleted);
        ensure!(
            deletes == (self.cap() == "mail.delete") && (!deletes || params == BTreeSet::from(["targets"])),
            "{t}: mail.delete needs a deleted done check and param targets"
        );
        let archives = self.dones().any(|d| d.archived);
        ensure!(
            archives == (self.cap() == "mail.archive") && (!archives || params == BTreeSet::from(["targets"])),
            "{t}: mail.archive needs an archived done check and param targets"
        );
        let chats = self.dones().any(|d| d.chat_file.as_ref().is_some_and(|c| c.posted));
        ensure!(chats == (self.cap() == "chat.file"), "{t}: chat.file needs a chat_file done check (only it)");
        // _writes_declared
        let attaches = self.attaches();
        let own = !attaches.is_empty() || matches!(self.cap(), "file.recycle" | "file.share" | "file.find");
        let opens = self.dones().any(|d| d.file.as_ref().is_some_and(|f| f.opened));
        ensure!(opens == (self.cap() == "file.find"), "{t}: file.find needs an opened file check (only it)");
        ensure!(!opens || (self.writes.is_empty() && self.removes.is_empty()), "{t}: file.find only opens a file: no writes or removes");
        let names: Vec<&str> = NAME_PARAMS.iter().copied().filter(|n| params.contains(n)).collect();
        ensure!(names.is_empty() || !self.writes.is_empty() || own, "{t}: creates {names:?} but declares no writes");
        for r in &self.removes {
            ensure!(noise(r.strip_suffix(".*").unwrap_or(r)), "{t}: remove {r:?} is not in a noise folder {:?}", guestfile::NOISE_FOLDERS);
        }
        for w in &self.writes {
            ensure!(noise(w.strip_suffix(".*").unwrap_or(w)), "{t}: write {w:?} is not in a noise folder {:?}", guestfile::NOISE_FOLDERS);
            if let Some(ext) = save_extension(&self.app)
                && w.contains("{file_name}")
            {
                let ok = if self.app == "word" { ends(w, &[ext, ".pdf"]) } else { ends(w, &[ext]) };
                ensure!(ok, "{t}: {} saves {ext}, so write {w:?} must end with it", self.app);
            }
        }
        let marks: BTreeSet<&str> = self.dones().filter_map(|d| d.added.as_ref().map(|a| a.mark.as_str())).collect();
        for (name, sg) in &self.subgoals {
            if let Some(at) = sg.done.as_ref().and_then(|d| d.element.as_ref()).and_then(|e| e.at.as_deref()) {
                ensure!(marks.contains(at), "{t}: {name} checks the item at {at:?}, which no added check marks");
            }
        }
        for f in self.dones().filter_map(|d| d.file.as_ref()) {
            if f.opened {
                continue;
            } else if f.recycled {
                ensure!(self.removes.contains(&f.path) && self.cap() == "file.recycle", "{t}: recycled check {:?} is not a file.recycle remove", f.path);
            } else if f.share.is_some() {
                ensure!(self.cap() == "file.share", "{t}: share check {:?} needs capability file.share", f.path);
            } else if let Some(from) = &f.moved_from {
                ensure!(self.removes.contains(from) && MOVES.contains(&self.cap()), "{t}: move check {:?} needs a move capability removing it", f.path);
                ensure!(self.writes.contains(&f.path), "{t}: file check {:?} is not a declared write", f.path);
            } else {
                ensure!(self.writes.contains(&f.path), "{t}: file check {:?} is not a declared write", f.path);
            }
        }
        let appends: Vec<&FileCheck> = self.dones().filter_map(|d| d.file.as_ref()).filter(|f| f.append.is_some() || f.comment.is_some() || f.sheet().is_some()).collect();
        let kinds: BTreeSet<&str> = appends.iter().map(|c| if c.source.is_some() { "file.reuse" } else { "file.edit" }).collect();
        let revise = self.cap() == "mail.send" && kinds == BTreeSet::from(["file.edit"]);
        if revise {
            ensure!(appends.iter().all(|c| attaches.contains(&c.path)), "{t}: a mail.send edits only the file it attaches");
        } else {
            let want: BTreeSet<&str> = [self.cap()].into_iter().filter(|c| matches!(*c, "file.edit" | "file.reuse")).collect();
            ensure!(kinds == want, "{t}: file.edit takes an append or comment check, file.reuse one with a source");
        }
        ensure!(!appends.iter().any(|c| c.source.as_ref().is_some_and(|s| self.writes.contains(s))), "{t}: a reused source is read, never a write");
        // _send_contract
        let sends_names: Vec<String> =
            self.subgoals.iter().filter(|(_, sg)| sg.done.as_ref().is_some_and(|d| d.mail.is_some() || d.invite.is_some())).map(|(n, _)| n.clone()).collect();
        ensure!(sends_names.is_empty() || self.sends_mail(), "{t}: a mail or meeting done check needs a sending capability");
        let form_kind = self.send_form();
        let wrong = self.dones().any(|d| if form_kind == "mail" { d.invite.is_some() } else { d.mail.is_some() });
        ensure!(!wrong, "{t}: a {} done check does not fit send_form {form_kind:?}", if form_kind == "mail" { "invite" } else { "mail" });
        if self.sends_mail() {
            ensure!(!sends_names.is_empty(), "{t}: {} without a subgoal whose done check is a mail check", self.cap());
            let form = p.forms.get(form_kind).ok_or_else(|| anyhow!("{t}: app {:?} has no {form_kind} form in its profile", self.app))?;
            let checks: Vec<&MailCheck> = self.dones().filter_map(|d| d.mail.as_ref()).collect();
            let (many_to, cc) = (checks.iter().any(|c| c.also_to.is_some()), checks.iter().any(|c| c.cc.is_some()));
            let (require, forbid, avoid) = form.contract(many_to, cc).with_context(|| t.clone())?;
            for (name, sg) in self.subgoals.iter_mut() {
                sg.avoid = avoid.iter().cloned().chain(sg.avoid.drain(..)).collect();
                if sends_names.contains(name) {
                    sg.require = require.iter().cloned().chain(sg.require.drain(..)).collect();
                    sg.forbid = forbid.iter().cloned().chain(sg.forbid.drain(..)).collect();
                }
            }
        }
        // _pixels_done
        if let Some(px) = self.pixels.clone() {
            for (name, check) in px.done {
                let sg = self.subgoals.get_mut(&name).ok_or_else(|| anyhow!("{t}: pixels done for unknown subgoal {name:?}"))?;
                sg.done.get_or_insert_with(Done::default).pixels = Some(check);
            }
            for (name, hint) in px.hints {
                let sg = self.subgoals.get_mut(&name).ok_or_else(|| anyhow!("{t}: pixels hint for unknown subgoal {name:?}"))?;
                sg.pixels_hint = hint;
            }
        }
        // check()
        for v in &self.variants {
            for name in v {
                ensure!(self.subgoals.contains_key(name), "{t}: variant uses unknown subgoal {name:?}");
            }
        }
        Ok(())
    }

    pub fn from_yaml(text: &str) -> Result<Self> {
        let mut t: Template = serde_yaml::from_str(text)?;
        t.validate()?;
        Ok(t)
    }
}

/// Range settings in a template's text: ${MAIL_DOMAIN} (LUDIUS_MAIL_DOMAIN) and ${CHAT_URL} (LUDIUS_CHAT_URL, the chat
/// as personas type it in the browser; empty without the chat add-on).
pub fn load_template(path: &Path) -> Result<Template> {
    let text = crate::template::compose_file(path, &std::fs::read_to_string(path)?)?.replace("${MAIL_DOMAIN}", crate::mail::domain()).replace("${CHAT_URL}", &std::env::var("LUDIUS_CHAT_URL").unwrap_or_default());
    Template::from_yaml(&text).with_context(|| path.display().to_string())
}

pub fn load_yaml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_yaml::from_str(&std::fs::read_to_string(path)?).with_context(|| path.display().to_string())?)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Persona {
    pub name: String,
    pub user: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub department: String,
    #[serde(default = "d_hours")]
    pub hours: (String, String),
    #[serde(default)]
    pub style: String,
    #[serde(default = "d_typing")]
    pub typing_mean_ms: u32,
    #[serde(default = "d_jitter")]
    pub typing_jitter_ms: u32,
    #[serde(default = "d_think")]
    pub think_mean_s: f64,
    #[serde(default = "d_pointer")]
    pub pointer_ms: (u32, u32),
    #[serde(default)]
    pub risk_profile: Vec<String>,
    /// How far a new message from the manager may jump the queue. Zero keeps FIFO.
    #[serde(default)]
    pub manager_priority_minutes: u8,
    #[serde(default = "d_tz")]
    pub tz: String,
}
pub(crate) fn d_hours() -> (String, String) {
    ("08:30".into(), "17:00".into())
}
pub(crate) fn d_typing() -> u32 {
    140
}
pub(crate) fn d_jitter() -> u32 {
    60
}
pub(crate) fn d_think() -> f64 {
    1.6
}
pub(crate) fn d_pointer() -> (u32, u32) {
    (180, 520)
}
pub fn d_tz() -> String {
    "Europe/Stockholm".into()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskInstance {
    pub template: String,
    #[serde(default)]
    pub params: IndexMap<String, String>,
    #[serde(default)]
    pub content: IndexMap<String, String>,
    #[serde(default)]
    pub variant: Option<usize>,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub request: String,
}
