//! Done checks outside the UI (mail, calendar, chat, files) and their baselines.
use super::*;

/// Every outside check passes. A check that could not read is unknown, not a pass and not a fail:
/// it sets `task.outside_unknown` (unless another check failed), so a task that ends on it is
/// recorded as unknown, never abandoned (warp9: 8 sent mails logged as abandoned while EWS was unreadable).
pub(crate) fn outside_ok(done: &Done, task: &mut Task) -> Result<bool> {
    let verdict = outside(done, task)?;
    task.outside_unknown = verdict.is_none();
    Ok(verdict == Some(true))
}

fn outside(done: &Done, task: &mut Task) -> Result<Option<bool>> {
    let mut unknown = false;
    let mut failed = |v: Option<bool>| {
        unknown |= v.is_none();
        v == Some(false)
    };
    if done.desk && failed(desk::verify(task)?) {
        return Ok(Some(false));
    }
    if let Some(c) = &done.mail
        && failed(mail_ok(c, task)?)
    {
        return Ok(Some(false));
    }
    if let Some(c) = &done.invite
        && failed(invite_ok(c, task)?)
    {
        return Ok(Some(false));
    }
    if let Some(c) = &done.response
        && failed(response_ok(c, task)?)
    {
        return Ok(Some(false));
    }
    if let Some(c) = &done.file
        && !file_ok(c, task)?
    {
        return Ok(Some(false));
    }
    if done.read && failed(if task.read_id > 0 && !task.owner.is_empty() { mail::read_state(&task.owner, task.read_id, "inbox") } else { Some(false) }) {
        return Ok(Some(false));
    }
    if done.filed {
        let folder = task.values.get("folder").cloned().unwrap_or_default();
        let placed = if task.owner.is_empty() { Some(false) } else { mail::placed(&task.owner, &task.file_msgid, &folder).map(|p| p == (0, 1)) };
        if failed(placed) {
            return Ok(Some(false));
        }
    }
    if done.deleted {
        let gone = if task.owner.is_empty() { Some(false) } else { mail::deleted(&task.owner, &task.file_msgid).map(|p| p == (0, 1)) };
        if failed(gone) {
            return Ok(Some(false));
        }
    }
    if done.archived {
        let gone = if task.owner.is_empty() { Some(false) } else { mail::archived(&task.owner, &task.file_msgid).map(|p| p == (0, 1)) };
        if failed(gone) {
            return Ok(Some(false));
        }
    }
    if let Some(c) = &done.chat_file
        && failed(chat_file_ok(c, task)?)
    {
        return Ok(Some(false));
    }
    if let Some(c) = &done.chat_post
        && failed(chat_post_ok(c, task)?)
    {
        return Ok(Some(false));
    }
    Ok(if unknown { None } else { Some(true) })
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn split_addr(a: &str) -> (String, String) {
    let l = a.to_lowercase();
    match l.split_once('@') {
        Some((u, d)) => (u.into(), d.into()),
        None => (l, String::new()),
    }
}

pub(crate) fn chat_file_ok(c: &ChatFileCheck, task: &Task) -> Result<Option<bool>> {
    let (rel, to) = (task.fmt(&c.path)?, task.fmt(&c.to)?);
    let (user, dom) = split_addr(&to);
    let Some(data) = task.sources_before.get(&rel) else { return Ok(Some(false)) };
    if task.owner.is_empty() || dom != mail::domain() {
        return Ok(Some(false));
    }
    Ok(chat::shared(&task.owner, &user, &leaf(&rel), task.started_ms, c.posted).map(|got| got == vec![sha256_hex(data)]))
}

pub(crate) fn chat_post_ok(c: &ChatPostCheck, task: &Task) -> Result<Option<bool>> {
    let mut to = task.fmt(&c.to)?;
    if !to.starts_with('~') {
        let (u, d) = split_addr(&to);
        if d != mail::domain() {
            return Ok(Some(false));
        }
        to = u;
    }
    if task.owner.is_empty() {
        return Ok(Some(false));
    }
    Ok(chat::posted(&task.owner, &to, &task.fmt(&c.message)?, task.started_ms).map(|n| n > 0))
}

// Outlook splits a typed subject into MAPI prefix and normalized subject.
// Replies already carry the normalized subject of the original message.
fn mail_subject(c: &MailCheck, task: &Task) -> Result<String> {
    let subject = task.fmt(&c.subject)?;
    Ok(if c.reply_to.is_empty() { mail::split_subject(&subject).1 } else { subject })
}

#[test]
fn new_mail_uses_outlooks_normalized_subject_once() -> Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/templates/outlook_send_mail.yaml");
    let t = load_template(&path)?;
    let inst = TaskInstance { template: t.task.clone(), params: t.example.clone(), ..Default::default() };
    let mut task = Task::new(t, inst, &mut rand::rng())?;
    task.values.insert("subject".into(), "Re: January close purchase orders".into());
    let mut c: MailCheck = serde_yaml::from_str("mailbox: '{to}'")?;
    assert_eq!(mail_subject(&c, &task)?, "January close purchase orders");
    c.reply_to = "{reply_to}".into();
    assert_eq!(mail_subject(&c, &task)?, "Re: January close purchase orders");
    Ok(())
}

/// Task value holding the forwarded mail's folded text (`mail::letters`), bound when the task starts.
pub const FORWARDED: &str = "forwarded";

/// Split a formatted recipient list ("a@x, b@x" or one per line) into lowercase addresses.
pub fn address_list(raw: &str) -> Vec<String> {
    raw.split([',', ';', '\n']).map(|a| a.trim().to_lowercase()).filter(|a| !a.is_empty()).collect()
}

/// (To, Cc) of a mail check, formatted.
pub(crate) fn mail_recipients(c: &MailCheck, task: &Task) -> Result<(Vec<String>, Vec<String>)> {
    let mut to = vec![task.fmt(&c.mailbox)?.trim().to_lowercase()];
    if let Some(a) = &c.also_to {
        to.extend(address_list(&task.fmt(a)?));
    }
    let cc = match &c.cc {
        Some(c) => address_list(&task.fmt(c)?),
        None => vec![],
    };
    Ok((to, cc))
}

pub(crate) fn mail_ok(c: &MailCheck, task: &Task) -> Result<Option<bool>> {
    let sender = if task.owner.is_empty() { String::new() } else { format!("{}@{}", task.owner, mail::domain()) };
    let mut attachment = None;
    if let Some(a) = &c.attachment {
        let rel = task.fmt(a)?;
        let Some(data) = task.sources_before.get(&rel) else { return Ok(Some(false)) };
        attachment = Some((casefold(&leaf(&rel)), sha256_hex(data)));
    }
    let forwards = if c.forward { task.values.get(FORWARDED).cloned().unwrap_or_default() } else { String::new() };
    if c.forward && forwards.is_empty() {
        return Ok(Some(false));
    }
    let (to, cc) = mail_recipients(c, task)?;
    let (subject, body, reply_to) = (mail_subject(c, task)?, task.fmt(&c.body)?, task.fmt(&c.reply_to)?);
    let expect = mail::Expect {
        to,
        cc,
        folder: &c.folder,
        subject: &subject,
        body: &body,
        sender: &sender,
        since_ms: task.started_ms,
        above: c.above_quote,
        reply_to: &reply_to,
        forwards: &forwards,
        attachment: attachment.as_ref(),
    };
    Ok(mail::delivered(&expect, task.mail_before.as_ref()))
}

pub fn local_ms(date: &str, hhmm: &str, tz: &str) -> Result<i64> {
    let tz: chrono_tz::Tz = tz.parse().map_err(|e| anyhow!("{e}"))?;
    let naive = chrono::NaiveDateTime::parse_from_str(&format!("{date}T{hhmm}"), "%Y-%m-%dT%H:%M")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(&format!("{date}T{hhmm}"), "%Y-%m-%dT%H:%M:%S"))?;
    // Python's replace(tzinfo=ZoneInfo) takes the earlier offset (fold=0) on a DST overlap.
    let t = naive.and_local_timezone(tz).earliest().ok_or_else(|| anyhow!("{date} {hhmm} does not exist in {tz}"))?;
    Ok(t.timestamp_millis())
}

pub(crate) fn response_ok(c: &ResponseCheck, task: &Task) -> Result<Option<bool>> {
    if task.owner.is_empty() {
        return Ok(Some(false));
    }
    Ok(mail::responded(
        &task.fmt(&c.mailbox)?,
        &task.fmt(&c.subject)?,
        &format!("{}@{}", task.owner, mail::domain()),
        &task.fmt(&c.response)?,
        task.started_ms,
        task.mail_before.as_ref(),
    ))
}

pub(crate) fn invite_ok(c: &InviteCheck, task: &Task) -> Result<Option<bool>> {
    if task.owner.is_empty() {
        return Ok(Some(false));
    }
    let date = task.fmt(&c.date)?;
    Ok(mail::invited(
        &task.fmt(&c.mailbox)?,
        &task.fmt(&c.subject)?,
        &task.fmt(&c.body)?,
        &format!("{}@{}", task.owner, mail::domain()),
        task.started_ms,
        local_ms(&date, &task.fmt(&c.start)?, &task.tz)?,
        local_ms(&date, &task.fmt(&c.end)?, &task.tz)?,
        task.mail_before.as_ref(),
    ))
}

/// (mailbox, folder, subject, the sender's folder) of a subgoal's sent check.
pub(crate) fn sent_check(done: Option<&Done>) -> Option<(String, String, String, &'static str)> {
    let d = done?;
    if let Some(m) = &d.mail {
        return Some((m.mailbox.clone(), m.folder.clone(), m.subject.clone(), "sent"));
    }
    if let Some(i) = &d.invite {
        return Some((i.mailbox.clone(), "inbox".into(), i.subject.clone(), "calendar"));
    }
    d.response.as_ref().map(|r| (r.mailbox.clone(), "inbox".into(), r.subject.clone(), "sent"))
}

/// Prove an irreversible task's effect after the fact, from external state alone and without its baselines.
/// Some(false) needs positive evidence that nothing was sent; anything unreadable or unclear is unknown.
pub(crate) fn effect_after(task: &mut Task, since_ms: i64, read: &dyn Fn(&str, &str) -> Option<guestfile::GuestFile>) -> Option<bool> {
    if since_ms <= 0 {
        return None;
    }
    task.started_ms = since_ms;
    task.mail_before = Some(mail::Seen::new());
    let dones: Vec<Done> = task.template.dones().cloned().collect();
    for path in dones.iter().filter_map(|d| d.mail.as_ref().and_then(|c| c.attachment.as_ref()).or(d.chat_file.as_ref().map(|c| &c.path))) {
        let rel = task.fmt(path).ok()?;
        if let Some(f) = read(&task.owner, &rel).filter(|f| f.exists) {
            task.sources_before.insert(rel, f.data);
        }
    }
    let mut verdicts = vec![];
    for d in &dones {
        let sent = |ok: Result<Option<bool>>| if matches!(ok, Ok(Some(true))) { Some(true) } else { unsent(d, task) };
        if let Some(c) = &d.mail {
            verdicts.push(sent(mail_ok(c, task)));
        }
        if let Some(c) = &d.invite {
            verdicts.push(sent(invite_ok(c, task)));
        }
        if let Some(c) = &d.response {
            verdicts.push(sent(response_ok(c, task)));
        }
        if let Some(c) = &d.chat_file {
            // The file may have changed since: a mismatch does not prove it was not shared.
            verdicts.push(chat_file_ok(c, task).ok().flatten().filter(|ok| *ok));
        }
        if let Some(c) = &d.chat_post {
            verdicts.push(chat_post_ok(c, task).ok().flatten());
        }
        if d.desk {
            verdicts.push(super::desk::verify(task).ok().flatten());
        }
    }
    if verdicts.is_empty() || verdicts.contains(&None) { None } else { Some(!verdicts.contains(&Some(false))) }
}

/// Some(false) when neither the sender's folder nor any recipient's holds a mail like this one since the task began.
/// A similar mail that failed the full check (other text, changed attachment) is unknown.
fn unsent(d: &Done, task: &Task) -> Option<bool> {
    let (_, folder, subject, own) = sent_check(Some(d))?;
    let subject = match &d.mail {
        Some(c) => mail_subject(c, task),
        None => task.fmt(&subject),
    }.ok()?;
    let recent = |m: &mail::Message| m.submit_ms.max(m.created_ms) >= task.started_ms;
    if task.owner.is_empty() || mail::matching(&task.owner, own, &subject, false)?.iter().any(recent) {
        return None;
    }
    let me = format!("{}@{}", task.owner, mail::domain());
    for address in sent_recipients(Some(d), task).ok()? {
        if mail::matching(&split_addr(address.trim()).0, &folder, &subject, false)?.iter().any(|m| m.sender == me && recent(m)) {
            return None;
        }
    }
    Some(false)
}

/// Every address a subgoal's sent check mails (To, more To, Cc; or the invitee or organizer).
pub(crate) fn sent_recipients(done: Option<&Done>, task: &Task) -> Result<Vec<String>> {
    if let Some(c) = done.and_then(|d| d.mail.as_ref()) {
        let (to, cc) = mail_recipients(c, task)?;
        return Ok(to.into_iter().chain(cc).collect());
    }
    Ok(match sent_check(done) {
        Some((mb, ..)) => vec![task.fmt(&mb)?],
        None => vec![],
    })
}

pub fn mail_baseline(task: &Task) -> Result<Option<mail::Seen>> {
    let sender = format!("{}@{}", task.owner, mail::domain());
    let mut seen = mail::Seen::new();
    for sg in task.template.subgoals.values() {
        if let Some((_, folder, subject, mine)) = sent_check(sg.done.as_ref()) {
            let subject = match sg.done.as_ref().and_then(|d| d.mail.as_ref()) {
                Some(c) => mail_subject(c, task)?,
                None => task.fmt(&subject)?,
            };
            match mail::present(&sent_recipients(sg.done.as_ref(), task)?, &folder, &subject, &sender, mine) {
                Some(found) => seen.extend(found),
                None => return Ok(None),
            }
        }
    }
    Ok(Some(seen))
}

pub const RESERVED_RECIPIENT: &str = "precondition: the planned recipient is scenario-reserved";

pub fn recipient_reserved(sg: &Subgoal, task: &Task, policy: &crate::policy::Policy) -> Result<bool> {
    Ok(sent_recipients(sg.done.as_ref(), task)?.iter().any(|a| policy.reserved(a)))
}

pub fn write_paths(task: &Task) -> Result<Vec<String>> {
    task.template.writes.iter().map(|w| task.fmt(w)).collect()
}

pub fn file_reserved(user: &str, rel: &str, policy: &crate::policy::Policy) -> bool {
    let any_ext = if rel.ends_with(".*") { ".*" } else { "" };
    let full = if user.is_empty() { None } else { profile_path(user, rel.strip_suffix(".*").unwrap_or(rel)) };
    policy.path_reserved(rel) || full.is_some_and(|f| policy.path_reserved(&format!("{f}{any_ext}")))
}

/// Sheet checks keep the workbook as it was and set the cells the subgoals go to; an opened check keeps the
/// file and needs its owner file absent. A reason means abandon before acting.
fn sheet_baseline(task: &mut Task, files: &[FileCheck]) -> Result<Option<String>> {
    let owner = task.owner.clone();
    for c in files.iter().filter(|c| c.sheet().is_some() || c.opened) {
        let rel = task.fmt(&c.path)?;
        let f = match guestfile::read(&owner, &rel) {
            None => return Ok(Some(format!("{rel}: unreadable on the guest"))),
            Some(f) if !f.exists => return Ok(Some(format!("{rel}: not there, nothing to {}", if c.opened { "open" } else { "edit" }))),
            Some(f) => f,
        };
        if c.opened {
            for l in sheet::owner_files(&rel) {
                match guestfile::read(&owner, &l) {
                    None => return Ok(Some(format!("{l}: unreadable on the guest"))),
                    Some(o) if o.exists => return Ok(Some(format!("{rel}: already open (owner file {l})"))),
                    Some(_) => {}
                }
            }
            task.sources_before.insert(rel, f.data);
            continue;
        }
        let Some((kind, args)) = c.sheet() else { continue };
        let Some(before) = guestfile::xlsx_sheet(&f.data) else { return Ok(Some(format!("{rel}: not a one-sheet workbook"))) };
        let (a, b) = (task.fmt(&args[0])?, task.fmt(&args[1])?);
        let prepared = match kind {
            "total" => sheet::total_prepare(&before, &a, &b),
            "sorted" => sheet::sorted_prepare(&before, &a, &b),
            _ => sheet::filtered_prepare(&before, &a, &b),
        };
        match prepared {
            Err(why) => return Ok(Some(format!("{rel}: {why}"))),
            Ok(values) => task.values.extend(values),
        }
        task.sources_before.insert(rel, f.data);
    }
    Ok(None)
}

/// Read what the done checks will compare against; a reason string means abandon before acting.
pub fn file_baseline(task: &mut Task, policy: &crate::policy::Policy) -> Result<Option<String>> {
    let files: Vec<FileCheck> = task.template.dones().filter_map(|d| d.file.clone()).collect();
    let owner = task.owner.clone();
    let mut sources = Vec::new();
    for c in &files {
        if let Some(s) = c.source.as_ref().or(c.export_of.as_ref()).or(c.extract_of.as_ref()) {
            sources.push(task.fmt(s)?);
        }
        if c.opened {
            let rel = task.fmt(&c.path)?;
            sources.extend(sheet::owner_files(&rel));
            sources.push(rel);
        }
    }
    let attached: Vec<String> = task.template.attaches().iter().map(|a| task.fmt(a)).collect::<Result<_>>()?;
    let removes: Vec<String> = task.template.removes.iter().map(|r| task.fmt(r)).collect::<Result<_>>()?;
    for rel in write_paths(task)?.iter().chain(&removes).chain(&sources).chain(&attached) {
        if file_reserved(&owner, rel, policy) {
            return Ok(Some(format!("{rel}: scenario-reserved file")));
        }
    }
    if let Some(why) = sheet_baseline(task, &files)? {
        return Ok(Some(why));
    }
    let mut absent = BTreeSet::new();
    let mut present = BTreeSet::new();
    let recycled: BTreeSet<String> = files.iter().filter(|c| c.recycled).map(|c| task.fmt(&c.path)).collect::<Result<_>>()?;
    for rel in recycled {
        match guestfile::read(&owner, &rel) {
            None => return Ok(Some(format!("{rel}: unreadable on the guest"))),
            Some(f) if !f.exists => return Ok(Some(format!("{rel}: not there, nothing to recycle"))),
            Some(_) => {
                present.insert(rel);
            }
        }
    }
    task.files_present = present;
    for c in files.iter().filter(|c| c.share.is_some()) {
        let (rel, dest) = (task.fmt(&c.path)?, task.fmt(c.share.as_deref().unwrap_or(""))?);
        let copy = share::unc(&dest, &leaf(&rel));
        if file_reserved(&owner, &rel, policy) || copy.is_empty() || policy.path_reserved(&copy) {
            let shown = if copy.is_empty() { "(no share add-on or LUDIUS_SHARE_HOST unset)".to_string() } else { copy };
            return Ok(Some(format!("{rel} or its copy {shown}: scenario-reserved or unknown")));
        }
        let (f, s) = (guestfile::read(&owner, &rel), share::read(&dest, &leaf(&rel)));
        let (Some(f), Some(s)) = (f.clone(), s) else {
            return Ok(Some(format!("{}: unreadable", if f.is_none() { rel } else { copy })));
        };
        if !f.exists {
            return Ok(Some(format!("{rel}: not there, nothing to copy")));
        }
        if s.exists {
            return Ok(Some(format!("{copy}: already exists, never overwritten")));
        }
        absent.insert(copy);
    }
    let moved: BTreeSet<String> = files.iter().filter_map(|c| c.moved_from.as_ref()).map(|m| task.fmt(m)).collect::<Result<_>>()?;
    for src in moved {
        match guestfile::read(&owner, &src) {
            None => return Ok(Some(format!("{src}: unreadable on the guest"))),
            Some(f) if !f.exists => return Ok(Some(format!("{src}: not there, nothing to move"))),
            Some(f) => {
                task.sources_before.insert(src, f.data);
            }
        }
    }
    for rel in attached.iter().collect::<BTreeSet<_>>() {
        match guestfile::read(&owner, rel) {
            None => return Ok(Some(format!("{rel}: unreadable on the guest"))),
            Some(f) if !f.exists || f.data.len() > ATTACH_MAX_BYTES => {
                return Ok(Some(format!("{rel}: not there or over {ATTACH_MAX_BYTES} bytes, nothing to attach")));
            }
            Some(f) => {
                task.sources_before.insert(rel.clone(), f.data);
            }
        }
    }
    let exports: BTreeSet<String> = files.iter().filter_map(|c| c.export_of.as_ref()).map(|m| task.fmt(m)).collect::<Result<_>>()?;
    for src in exports {
        match guestfile::read(&owner, &src) {
            None => return Ok(Some(format!("{src}: unreadable on the guest"))),
            Some(f) if !f.exists => return Ok(Some(format!("{src}: not there, nothing to export"))),
            Some(f) => {
                task.sources_before.insert(src, f.data);
            }
        }
    }
    for c in files.iter().filter(|c| c.extract_of.is_some()) {
        let (rel, src) = (task.fmt(&c.path)?, task.fmt(c.extract_of.as_deref().unwrap_or(""))?);
        let Some(f) = guestfile::read(&owner, &src) else { return Ok(Some(format!("{src}: unreadable on the guest"))) };
        let member = if f.exists { zip_single(&f.data) } else { None };
        let Some((name, data)) = member.filter(|(n, _)| casefold(n) == casefold(&leaf(&rel))) else {
            return Ok(Some(format!("{src}: not an archive of exactly {}, nothing to extract", leaf(&rel))));
        };
        let _ = name;
        task.sources_before.insert(rel.clone(), data);
        let parent = rel.rsplit_once('\\').map(|(p, _)| p.to_string()).unwrap_or_default();
        let folder = guestfile::read(&owner, &parent);
        if folder.as_ref().is_some_and(|f| f.exists) {
            return Ok(Some(format!("{parent}: a file, not a folder to extract into")));
        }
        if folder.is_some() {
            absent.insert(rel);
        }
    }
    for c in files.iter().filter(|c| c.attachment_of.as_ref().is_some_and(|a| !a.is_empty())) {
        let a = c.attachment_of.as_ref().unwrap();
        let (rel, sender, subject) = (task.fmt(&c.path)?, task.fmt(&a[0])?, task.fmt(&a[1])?);
        let Some(got) = mail::matching(&owner, "inbox", &subject, true) else { return Ok(Some(format!("{subject:?}: inbox unreadable"))) };
        let address = format!("{}@{}", split_addr(sender.trim()).0, mail::domain());
        let hits: Vec<&mail::Message> = got.iter().filter(|m| m.sender.trim().to_lowercase() == address).collect();
        if hits.len() != 1 || hits[0].attachments.is_none() {
            return Ok(Some(format!("{subject:?} from {address}: not exactly one mail with readable attachments")));
        }
        if policy.mail_reserved(&hits[0].sender, &hits[0].subject, &hits[0].body) {
            return Ok(Some(format!("{subject:?} from {address}: scenario-reserved mail")));
        }
        let want = casefold(&leaf(&rel));
        let sha: Vec<&String> = hits[0].attachments.as_ref().unwrap().iter().filter(|(n, _)| *n == want).map(|(_, h)| h).collect();
        if sha.len() != 1 {
            return Ok(Some(format!("{subject:?}: no single attachment named {:?}", leaf(&rel))));
        }
        task.saved_sha.insert(rel, sha[0].clone());
    }
    let mut edits = BTreeMap::new();
    let mut appends = HashMap::new();
    for c in files.iter().filter(|c| c.append.is_some()) {
        let rel = task.fmt(&c.path)?;
        edits.insert(rel.clone(), task.fmt(c.source.as_deref().unwrap_or(&c.path))?);
        appends.insert(rel, c.append.clone().unwrap_or_default());
    }
    for (rel, src) in &edits {
        let f = guestfile::read(&owner, src);
        if f.as_ref().is_some_and(|f| !f.exists) {
            return Ok(Some(format!("{src}: not there, nothing to edit")));
        }
        let Some(f) = f else { return Ok(Some(format!("{src}: unreadable on the guest"))) };
        let Some(lines) = doc_lines(src, &f.data) else { return Ok(Some(format!("{src}: unreadable on the guest"))) };
        if rel.to_lowercase().ends_with(".xlsx")
            && let Some(why) = completes(&lines, &task.fmt(&appends[rel])?)
        {
            return Ok(Some(format!("{rel}: {why}")));
        }
        task.files_before.insert(rel.clone(), lines);
        if src != rel {
            task.sources_before.insert(src.clone(), f.data);
            match guestfile::read(&owner, rel) {
                None => return Ok(Some(format!("{rel}: unreadable on the guest"))),
                Some(n) if n.exists => return Ok(Some(format!("{rel}: already exists, never overwritten"))),
                Some(_) => {
                    absent.insert(rel.clone());
                }
            }
        }
    }
    let mut commented: Vec<String> = Vec::new();
    for c in files.iter().filter(|c| c.comment.is_some()) {
        let rel = task.fmt(&c.path)?;
        if !commented.contains(&rel) {
            commented.push(rel);
        }
    }
    for rel in commented {
        let f = guestfile::read(&owner, &rel);
        if f.as_ref().is_some_and(|f| !f.exists) {
            return Ok(Some(format!("{rel}: not there, nothing to comment on")));
        }
        let (paras, notes) = match &f {
            Some(f) => (guestfile::docx_paragraphs(&f.data), guestfile::docx_comments(&f.data)),
            None => (None, None),
        };
        let (Some(paras), Some(notes)) = (paras, notes) else { return Ok(Some(format!("{rel}: unreadable on the guest"))) };
        task.files_before.insert(rel.clone(), paras.iter().map(|x| casefold(x)).collect());
        task.comments_before.insert(rel, notes);
    }
    let mut checked: Vec<String> = Vec::new();
    // A sheet check edits a file in place and an opened check reads one: neither must be absent first.
    let in_place: BTreeSet<String> = files.iter().filter(|c| c.sheet().is_some() || c.opened).map(|c| task.fmt(&c.path)).collect::<Result<_>>()?;
    for c in files.iter().filter(|c| c.append.is_none() && c.comment.is_none() && !c.recycled && c.share.is_none() && c.sheet().is_none() && !c.opened) {
        checked.push(task.fmt(&c.path)?);
    }
    if !task.inst.request.is_empty() {
        checked.extend(write_paths(task)?.into_iter().filter(|w| !w.ends_with(".*") && !edits.contains_key(w) && !in_place.contains(w)));
    }
    let mut done_rel: Vec<String> = Vec::new();
    for rel in checked {
        if absent.contains(&rel) || done_rel.contains(&rel) {
            continue;
        }
        done_rel.push(rel.clone());
        match guestfile::read(&owner, &rel) {
            None => return Ok(Some(format!("{rel}: unreadable on the guest"))),
            Some(f) if f.exists => return Ok(Some(format!("{rel}: already exists, never overwritten"))),
            Some(_) => {
                absent.insert(rel);
            }
        }
    }
    task.files_absent = Some(absent);
    Ok(None)
}

pub(crate) fn file_ok(c: &FileCheck, task: &mut Task) -> Result<bool> {
    let rel = task.fmt(&c.path)?;
    let owner = task.owner.clone();
    if let Some(dest) = &c.share {
        let (dest, name) = (task.fmt(dest)?, leaf(&rel));
        if !task.files_absent.as_ref().is_some_and(|a| a.contains(&share::unc(&dest, &name))) {
            return Ok(false);
        }
        let (s, f) = (share::read(&dest, &name), guestfile::read(&owner, &rel));
        return Ok(matches!((s, f), (Some(s), Some(f)) if s.exists && f.exists && s.data == f.data));
    }
    if c.recycled {
        let f = guestfile::read(&owner, &rel);
        return Ok(task.files_present.contains(&rel) && f.is_some_and(|f| !f.exists));
    }
    if c.opened {
        let unchanged = guestfile::read(&owner, &rel).is_some_and(|f| f.exists && Some(&f.data) == task.sources_before.get(&rel));
        let owner_file = sheet::owner_files(&rel).iter().any(|l| guestfile::read(&owner, l).is_some_and(|f| f.exists));
        return Ok(task.sources_before.contains_key(&rel) && unchanged && owner_file);
    }
    if let Some((kind, args)) = c.sheet() {
        let (Some(before), Some(f)) = (task.sources_before.get(&rel).and_then(|d| guestfile::xlsx_sheet(d)), guestfile::read(&owner, &rel)) else { return Ok(false) };
        if !f.exists || f.written_ms < task.started_ms {
            return Ok(false);
        }
        let Some(after) = guestfile::xlsx_sheet(&f.data) else { return Ok(false) };
        let (a, b) = (task.fmt(&args[0])?, task.fmt(&args[1])?);
        return Ok(match kind {
            "total" => sheet::total_ok(&before, &after, &a, &b),
            "sorted" => sheet::sorted_ok(&before, &after, &a, &b),
            _ => sheet::filtered_ok(&before, &after, &a, &b),
        });
    }
    if let Some(comment) = &c.comment {
        let (f, before) = (guestfile::read(&owner, &rel), task.comments_before.get(&rel));
        let (Some(f), Some(before)) = (f, before) else { return Ok(false) };
        if !f.exists || f.written_ms < task.started_ms {
            return Ok(false);
        }
        let (Some(paras), Some(notes)) = (guestfile::docx_paragraphs(&f.data), guestfile::docx_comments(&f.data)) else { return Ok(false) };
        if Some(&paras.iter().map(|x| casefold(x)).collect::<Vec<_>>()) != task.files_before.get(&rel) {
            return Ok(false);
        }
        let mut count: HashMap<&String, i64> = HashMap::new();
        for n in &notes {
            *count.entry(n).or_default() += 1;
        }
        for b in before {
            *count.entry(b).or_default() -= 1;
        }
        if count.values().any(|n| *n < 0) {
            return Ok(false);
        }
        let new: Vec<String> = notes
            .iter()
            .filter(|n| {
                let c = count.get_mut(n).unwrap();
                if *c > 0 {
                    *c -= 1;
                    true
                } else {
                    false
                }
            })
            .map(|x| casefold(&x.split_whitespace().collect::<Vec<_>>().join(" ")))
            .collect();
        let want = casefold(&task.fmt(comment)?.split_whitespace().collect::<Vec<_>>().join(" "));
        return Ok(new == [want]);
    }
    if let Some(append) = &c.append {
        if let Some(src) = &c.source {
            let src = task.fmt(src)?;
            let s = guestfile::read(&owner, &src);
            let unchanged = s.is_some_and(|s| s.exists && Some(&s.data) == task.sources_before.get(&src));
            if !task.files_absent.as_ref().is_some_and(|a| a.contains(&rel)) || !unchanged {
                return Ok(false);
            }
        }
        let f = guestfile::read(&owner, &rel);
        let Some(before) = task.files_before.get(&rel).cloned() else { return Ok(false) };
        let Some(f) = f.filter(|f| f.exists && f.written_ms >= task.started_ms) else { return Ok(false) };
        if rel.to_lowercase().ends_with(".xlsx") {
            let Some(got) = doc_lines(&rel, &f.data) else { return Ok(false) };
            let mut want = below(&before, &task.fmt(append)?);
            let gotset: BTreeSet<&String> = got.iter().collect();
            let beforeset: BTreeSet<&String> = before.iter().collect();
            let mut new: Vec<String> = gotset.difference(&beforeset).map(|x| fold_value(x)).collect();
            new.sort();
            want.sort();
            return Ok(!want.is_empty() && beforeset.is_subset(&gotset) && new == want);
        }
        let add = lines(&task.fmt(append)?);
        // What was there before stays exact; only the typed lines may be autocorrected.
        let ok = !add.is_empty() && doc_lines(&rel, &f.data).is_some_and(|got| got.starts_with(&before) && typed_lines_match(&got[before.len()..], &add));
        let attaches: Vec<String> = task.template.attaches().iter().map(|a| task.fmt(a)).collect::<Result<_>>()?;
        if ok && task.sources_before.contains_key(&rel) && attaches.contains(&rel) {
            task.sources_before.insert(rel, f.data);
        }
        return Ok(ok);
    }
    if !task.files_absent.as_ref().is_some_and(|a| a.contains(&rel)) {
        return Ok(false);
    }
    let f = guestfile::read(&owner, &rel);
    if let Some(from) = &c.moved_from {
        let mut gone_paths: Vec<String> = Vec::new();
        for r in std::iter::once(from).chain(&task.template.removes) {
            if !gone_paths.contains(r) {
                gone_paths.push(r.clone());
            }
        }
        let mut all_gone = true;
        for r in gone_paths {
            all_gone &= guestfile::read(&owner, &task.fmt(&r)?).is_some_and(|s| !s.exists);
        }
        let from = task.fmt(from)?;
        let moved = f.is_some_and(|f| f.exists && Some(&f.data) == task.sources_before.get(&from));
        return Ok(moved && all_gone);
    }
    if let Some(name) = &c.download {
        let want = download_bytes(&task.fmt(name)?);
        return Ok(f.is_some_and(|f| f.exists && Some(f.data) == want));
    }
    if c.extract_of.is_some() {
        return Ok(f.is_some_and(|f| f.exists && Some(&f.data) == task.sources_before.get(&rel)));
    }
    if c.attachment_of.is_some() {
        return Ok(f.is_some_and(|f| f.exists && Some(&sha256_hex(&f.data)) == task.saved_sha.get(&rel)));
    }
    let Some(f) = f.filter(|f| f.exists && f.written_ms >= task.started_ms) else { return Ok(false) };
    if let Some(src) = &c.export_of {
        let src = task.fmt(src)?;
        let s = guestfile::read(&owner, &src);
        let unchanged = s.as_ref().is_some_and(|s| s.exists && Some(&s.data) == task.sources_before.get(&src));
        let sdata = s.map(|s| s.data).unwrap_or_default();
        let l = rel.to_lowercase();
        if l.ends_with(".zip") {
            return Ok(unchanged && zip_holds(&f.data, &leaf(&src), &sdata));
        }
        if l.ends_with(".xlsx") {
            let (cells, want) = (guestfile::xlsx_cells(&f.data), csv_cells(&sdata));
            return Ok(unchanged && !want.is_empty() && cells.is_some_and(|c| fold(&c) == fold(&want)));
        }
        let tail = &f.data[f.data.len().saturating_sub(1024)..];
        return Ok(unchanged && f.data.starts_with(b"%PDF-") && tail.windows(5).any(|w| w == b"%%EOF"));
    }
    if let Some(cells) = &c.cells {
        let (got, want) = (guestfile::xlsx_cells(&f.data), guestfile::grid_cells(&task.fmt(cells)?));
        return Ok(!want.is_empty() && got.is_some_and(|g| fold(&g) == fold(&want)));
    }
    if let Some(p) = &c.paragraphs {
        let want = lines(&task.fmt(p)?);
        return Ok(!want.is_empty() && doc_lines(&rel, &f.data).is_some_and(|got| typed_lines_match(&got, &want)));
    }
    let slides = guestfile::pptx_slides(&f.data);
    let mut want = Vec::new();
    for s in c.slides.iter().flatten() {
        let w = lines(&task.fmt(s)?);
        if !w.is_empty() {
            want.push(w);
        }
    }
    Ok(!want.is_empty() && slides.is_some_and(|s| {
        s.len() == want.len() && s.iter().zip(&want).all(|(got, want)| typed_lines_match(&got.iter().map(|y| casefold(y)).collect::<Vec<_>>(), want))
    }))
}

#[cfg(feature = "intranet")]
pub(crate) fn download_bytes(name: &str) -> Option<Vec<u8>> {
    crate::intranet::download_bytes(name)
}

/// Without the intranet add-on a download is unknown, so its check never passes.
#[cfg(not(feature = "intranet"))]
pub(crate) fn download_bytes(_name: &str) -> Option<Vec<u8>> {
    None
}
