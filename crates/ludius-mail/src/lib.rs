//! Mail add-on: outcome checks (what a mailbox holds, read state, invites, responses) and planned
//! deliveries. Backends are features: `ews` (Exchange) and `imap` (IMAPS reads, SMTP deliveries; no calendar). Without one, every read is unknown and nothing is sent.
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::OnceLock;

#[cfg(feature = "ews")]
pub mod ews;
#[cfg(feature = "imap")]
pub mod imap;

/// (prefix, normalized subject) as MAPI splits them: one prefix of 1-3 letters, a colon and a space ("RE: ").
pub fn split_subject(s: &str) -> (String, String) {
    let re = regex::Regex::new(r"^(\p{L}{1,3}: )(.*)$").unwrap();
    match re.captures(s) {
        Some(c) => (c[1].to_string(), c[2].to_string()),
        None => (String::new(), s.to_string()),
    }
}

type Query = fn(&str, &str, Option<&str>, bool) -> Option<Vec<Message>>;

/// The selected backend's calls.
struct Backend {
    read_state: fn(&str, u64, &str) -> Option<bool>,
    msgids: fn(&str, &str) -> Option<Vec<String>>,
    query: Query,
    send: fn(&str, &str, &str, &str, &str, &str, &str) -> bool,
}

/// LUDIUS_MAIL_BACKEND, if compiled in: `exchange` (feature ews) or `imap` (feature imap). None: every read is
/// unknown, never empty, and nothing is delivered.
fn backend() -> Option<Backend> {
    match std::env::var("LUDIUS_MAIL_BACKEND").unwrap_or_default().as_str() {
        #[cfg(feature = "ews")]
        "exchange" => Some(Backend { read_state: ews::read_state, msgids: ews::msgids, query: ews::query, send: ews::send }),
        #[cfg(feature = "imap")]
        "imap" => Some(Backend { read_state: imap::read_state, msgids: imap::msgids, query: imap::query, send: imap::send }),
        _ => None,
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Message {
    pub sender: String,
    pub submit_ms: i64,
    pub delivery_ms: i64,
    pub body: String,
    pub recipients: Vec<String>,
    /// The Cc recipients alone (also in `recipients`), sorted.
    pub cc: Vec<String>,
    pub id: u64,
    pub cls: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub created_ms: i64,
    pub organizer: String,
    pub subject: String,
    pub prefix: String,
    pub msgid: String,
    pub in_reply_to: String,
    pub read: bool,
    /// (casefolded name, sha256 hex), sorted; None = not asked or unreadable.
    pub attachments: Option<Vec<(String, String)>>,
    pub files: Vec<String>,
}

#[cfg(any(feature = "ews", feature = "imap"))]
fn env(key: &str) -> String {
    std::env::var(key).unwrap_or_default()
}

/// Repo root: LUDIUS_ROOT, else the working directory (as ludius::paths::root).
fn root() -> PathBuf {
    std::env::var_os("LUDIUS_ROOT").map(PathBuf::from).unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

fn casefold(s: &str) -> String {
    s.to_lowercase().replace('ß', "ss").replace('ς', "σ")
}

pub const MINUTE_MS: i64 = 60_000;
pub const MEETING_REQUEST: &str = "IPM.Schedule.Meeting.Request";
pub const APPOINTMENT: &str = "IPM.Appointment";
/// Sentinel folder names for Exchange/IMAP special-use folders (never collide with custom Inbox subfolders).
pub const DELETED_FOLDER: &str = "\0deleted";
pub const ARCHIVE_FOLDER: &str = "\0archive";

/// (user, folder, item id) seen before a task ran.
pub type Seen = BTreeSet<(String, String, u64)>;

/// LUDIUS_MAIL_DOMAIN, else the checkout's .env; unset is empty, so no address passes as a colleague's.
pub fn domain() -> &'static str {
    static D: OnceLock<String> = OnceLock::new();
    D.get_or_init(|| {
        std::env::var("LUDIUS_MAIL_DOMAIN")
            .ok()
            .filter(|d| !d.is_empty())
            .or_else(|| {
                let env = std::fs::read_to_string(root().join(".env")).ok()?;
                env.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == "LUDIUS_MAIL_DOMAIN").map(|(_, v)| v.trim().to_string())
            })
            .filter(|d| !d.is_empty())
            .unwrap_or_default()
    })
}

pub fn response_class(response: &str) -> Option<&'static str> {
    match response.to_lowercase().as_str() {
        "accept" => Some("IPM.Schedule.Meeting.Resp.Pos"),
        "decline" => Some("IPM.Schedule.Meeting.Resp.Neg"),
        _ => None,
    }
}

const RESPONSES: [&str; 2] = ["IPM.Schedule.Meeting.Resp.Pos", "IPM.Schedule.Meeting.Resp.Neg"];

/// Whether this build and range read and deliver mail (a backend compiled in and selected); otherwise every read is unknown.
pub fn available() -> bool {
    backend().is_some()
}

/// Whether invites and responses can be checked (the Exchange backend only; IMAP has no calendar).
pub fn calendar() -> bool {
    cfg!(feature = "ews") && std::env::var("LUDIUS_MAIL_BACKEND").is_ok_and(|b| b == "exchange")
}

/// Whether `user` signs in to an adopted IMAP server's mail submission (sends nothing). None: no such server.
pub fn submit_check(user: &str) -> Option<bool> {
    #[cfg(feature = "imap")]
    if user_ok(user) && std::env::var("LUDIUS_MAIL_BACKEND").is_ok_and(|b| b == "imap") {
        return imap::submit_check(&address(user));
    }
    let _ = user;
    None
}

fn user_ok(user: &str) -> bool {
    !user.is_empty() && user.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn address(user: &str) -> String {
    format!("{user}@{}", domain())
}

pub fn read_state(user: &str, message_id: u64, folder: &str) -> Option<bool> {
    if !user_ok(user) || message_id == 0 {
        return None;
    }
    (backend()?.read_state)(&address(user), message_id, folder)
}

pub fn placed(user: &str, msgid: &str, folder: &str) -> Option<(usize, usize)> {
    if !user_ok(user) || msgid.is_empty() {
        return None;
    }
    let b = backend()?;
    let inbox = (b.msgids)(&address(user), "inbox")?;
    let there = (b.msgids)(&address(user), folder)?;
    Some((inbox.iter().filter(|m| *m == msgid).count(), there.iter().filter(|m| *m == msgid).count()))
}

pub fn deleted(user: &str, msgid: &str) -> Option<(usize, usize)> {
    placed(user, msgid, DELETED_FOLDER)
}

pub fn archived(user: &str, msgid: &str) -> Option<(usize, usize)> {
    placed(user, msgid, ARCHIVE_FOLDER)
}

fn query(user: &str, folder: &str, subject: Option<&str>, attachments: bool) -> Option<Vec<Message>> {
    if !user_ok(user) {
        return None;
    }
    (backend()?.query)(&address(user), folder, subject, attachments)
}

pub fn matching(user: &str, folder: &str, subject: &str, attachments: bool) -> Option<Vec<Message>> {
    query(user, folder, Some(subject), attachments)
}

pub fn newest(user: &str, folder: &str) -> Option<Vec<Message>> {
    query(user, folder, None, false)
}

/// Lowercase ASCII letters and digits only, after folding typographic quotes and dashes.
pub fn letters(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201C}' | '\u{201D}' => '"',
            '\u{2013}' | '\u{2014}' => '-',
            c => c,
        })
        .collect();
    casefold(&s).chars().filter(|c| c.is_ascii_digit() || c.is_ascii_lowercase()).collect()
}

/// A word as typed, or as Office's autocorrect leaves it ("finalised" becomes "finalized"). Never one with a digit.
pub fn same_word(got: &str, typed: &str) -> bool {
    got == typed
        || (typed.chars().count() >= 5 && got.chars().next() == typed.chars().next() && !got.chars().chain(typed.chars()).any(|c| c.is_ascii_digit()) && edits(got, typed) <= 2)
}

/// Levenshtein distance.
fn edits(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diagonal = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(x != *y)).min(above + 1).min(row[j] + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

/// Whether `text` holds what was typed: the same letters and digits, or the same words in a row, autocorrect allowed.
fn holds(text: &str, typed: &str) -> bool {
    if letters(text).contains(&letters(typed)) {
        return true;
    }
    let words = |s: &str| -> Vec<String> { casefold(s).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect() };
    let (text, typed) = (words(text), words(typed));
    !typed.is_empty() && text.windows(typed.len()).any(|w| w.iter().zip(&typed).all(|(g, t)| same_word(g, t)))
}

pub fn above_quote(body: &str) -> &str {
    let re = regex::Regex::new(r"(?m)^From:[^\n]*\r?\nSent:").unwrap();
    re.find(body).map(|m| &body[..m.start()]).unwrap_or(body)
}

fn local(addr: &str) -> (String, String) {
    let a = addr.trim().to_lowercase();
    match a.split_once('@') {
        Some((u, d)) => (u.to_string(), d.to_string()),
        None => (a, String::new()),
    }
}

/// What `subject` already holds in every recipient's `folder` and the sender's `mine` before a task sends.
pub fn present(addresses: &[String], folder: &str, subject: &str, sender: &str, mine: &str) -> Option<Seen> {
    let mut boxes: Vec<(String, &str)> = addresses.iter().map(|a| (local(a).0, folder)).collect();
    boxes.push((local(sender).0, mine));
    let mut seen = Seen::new();
    for (u, f) in boxes {
        for m in query(&u, f, Some(subject), false)? {
            seen.insert((u.clone(), f.to_string(), m.id));
        }
    }
    Some(seen)
}

fn recent(m: &Message, since_ms: i64) -> bool {
    // Outlook can retain a draft's delivery timestamp across a range-clock jump.
    // Callers also require an item absent from their successful before-task baseline.
    m.submit_ms >= since_ms
}

/// What one sent mail must look like where it lands. `to` and `cc` are the full recipient lists (lowercase
/// in-domain addresses; every one gets the mail, the sent copy names exactly them); `reply_to` asks for an RE: of that
/// message id, `forwards` for an FW: whose quoted part holds these letters (the original's text, as `letters` folds it).
#[derive(Debug, Clone, Default)]
pub struct Expect<'a> {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub folder: &'a str,
    pub subject: &'a str,
    pub body: &'a str,
    pub sender: &'a str,
    pub since_ms: i64,
    pub above: bool,
    pub reply_to: &'a str,
    pub forwards: &'a str,
    pub attachment: Option<&'a (String, String)>,
}

fn sorted(v: &[String]) -> Vec<String> {
    let mut v: Vec<String> = v.iter().map(|a| a.trim().to_lowercase()).collect();
    v.sort();
    v
}

/// A mail this task sent: absent from the baseline, from the sender, after the start, with the text, the thread
/// and the attachment asked for, in every recipient's folder, and Sent Items copies naming exactly those recipients.
pub fn delivered(e: &Expect, before: Option<&Seen>) -> Option<bool> {
    let seen = before?;
    let (to, cc) = (sorted(&e.to), sorted(&e.cc));
    let mut all: Vec<String> = to.iter().chain(&cc).cloned().collect();
    all.sort();
    let unique = all.windows(2).all(|w| w[0] != w[1]);
    let sender = e.sender.trim().to_lowercase();
    let (me, my_dom) = local(&sender);
    let want = letters(e.body);
    let in_range = |a: &String| local(a).1 == domain() && user_ok(&local(a).0);
    if to.is_empty() || !unique || !all.iter().all(in_range) || all.contains(&sender) || my_dom != domain() || want.is_empty() || e.since_ms <= 0 {
        return Some(false);
    }
    let prefix = if !e.reply_to.is_empty() { "RE:" } else if !e.forwards.is_empty() { "FW:" } else { "" };
    let ours = |m: &Message, u: &str, f: &str, recipient: bool| {
        let attached = e.attachment.is_none() || !recipient || m.attachments.as_deref() == e.attachment.map(std::slice::from_ref);
        let text = if e.above { above_quote(&m.body) } else { &m.body };
        let threaded = (e.reply_to.is_empty() || m.in_reply_to == e.reply_to)
            && (prefix.is_empty() || m.prefix.trim().to_uppercase() == prefix)
            && (e.forwards.is_empty() || letters(&m.body).contains(e.forwards));
        !seen.contains(&(u.to_string(), f.to_string(), m.id))
            && m.sender == sender
            && recent(m, e.since_ms)
            && holds(text, e.body)
            && threaded
            && attached
    };
    for address in &all {
        let user = local(address).0;
        if !matching(&user, e.folder, e.subject, e.attachment.is_some())?.iter().any(|m| ours(m, &user, e.folder, true)) {
            return Some(false);
        }
    }
    // Every new Sent Items copy names exactly the planned To and Cc (a recipient's copy may show unresolved names).
    let sent: Vec<Message> = matching(&me, "sent", e.subject, false)?.into_iter().filter(|m| ours(m, &me, "sent", false)).collect();
    Some(!sent.is_empty() && sent.iter().all(|m| sorted(&m.recipients) == all && m.cc == cc))
}

#[allow(clippy::too_many_arguments)]
pub fn invited(address: &str, subject: &str, body: &str, organizer: &str, since_ms: i64, start_ms: i64, end_ms: i64, before: Option<&Seen>) -> Option<bool> {
    let (address, organizer) = (address.trim().to_lowercase(), organizer.trim().to_lowercase());
    let (user, dom) = local(&address);
    let (me, my_dom) = local(&organizer);
    let want = letters(body);
    let seen = before?;
    if dom != domain() || my_dom != domain() || user == me || since_ms <= 0 || start_ms >= end_ms || (!body.is_empty() && want.is_empty()) {
        return Some(false);
    }
    let ours = |m: &Message, u: &str, f: &str| {
        let mut others: Vec<&String> = Vec::new();
        for r in m.recipients.iter().filter(|r| **r != organizer) {
            if !others.contains(&r) {
                others.push(r);
            }
        }
        !seen.contains(&(u.to_string(), f.to_string(), m.id)) && (m.start_ms, m.end_ms) == (start_ms, end_ms) && others == [&address]
    };
    let request = matching(&user, "inbox", subject, false)?.iter().any(|m| {
        ours(m, &user, "inbox")
            && m.cls == MEETING_REQUEST
            && organizer == m.sender
            && m.sender == m.organizer
            && recent(m, since_ms)
            && holds(&m.body, body)
    });
    if !request {
        return Some(false);
    }
    Some(matching(&me, "calendar", subject, false)?.iter().any(|m| {
        ours(m, &me, "calendar") && m.cls == APPOINTMENT && m.organizer == organizer && m.created_ms / MINUTE_MS >= since_ms / MINUTE_MS
    }))
}

pub fn responded(address: &str, subject: &str, sender: &str, response: &str, since_ms: i64, before: Option<&Seen>) -> Option<bool> {
    let (address, sender) = (address.trim().to_lowercase(), sender.trim().to_lowercase());
    let (user, dom) = local(&address);
    let seen = before?;
    if dom != domain() || local(&sender).1 != domain() || address == sender || since_ms <= 0 {
        return Some(false);
    }
    let new: Vec<String> = matching(&user, "inbox", subject, false)?
        .into_iter()
        .filter(|m| !seen.contains(&(user.clone(), "inbox".into(), m.id)) && RESPONSES.contains(&m.cls.as_str()) && m.sender == sender && recent(m, since_ms))
        .map(|m| m.cls)
        .collect();
    Some(response_class(response).is_some_and(|c| new == [c]))
}

/// Deliver a planned mail inside the range (idempotent on msgid). Only within the mail domain.
pub fn deliver(sender: &str, sender_name: &str, to: &str, to_name: &str, subject: &str, body: &str, msgid: &str) -> bool {
    let addrs = [sender.trim().to_lowercase(), to.trim().to_lowercase()];
    let in_range = |a: &str| local(a).1 == domain() && user_ok(&local(a).0);
    if !addrs.iter().all(|a| in_range(a)) || addrs[0] == addrs[1] {
        return false;
    }
    let Some(have) = matching(&local(&addrs[1]).0, "inbox", subject, false) else { return false };
    if have.iter().any(|m| m.msgid == msgid) {
        return true;
    }
    backend().is_some_and(|b| (b.send)(&addrs[0], sender_name, &addrs[1], to_name, subject, body, msgid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_time_can_precede_submission_in_a_warp() {
        let m = Message { submit_ms: 1_793_860_519_000, delivery_ms: 1_793_859_468_000, ..Default::default() };
        assert!(recent(&m, m.submit_ms - 60_000));
        assert!(!recent(&m, m.submit_ms + 1));
    }

    #[test]
    fn a_mail_text_survives_autocorrect_only() {
        let typed = "Quick check of accruals before the close is finalised.\nOrder 4821, 12 units.\nMikael";
        assert!(holds("Quick check of accruals before the close is finalized.\n\nOrder 4821, 12 units.\n\nMikael\n", typed));
        assert!(!holds("Quick check of accruals before the close is finalized.\nOrder 4822, 12 units.\nMikael", typed));
        assert!(!holds("Quick check of accruals before the close is cancelled.\nOrder 4821, 12 units.\nMikael", typed));
        assert!(!holds("Order 4821, 12 units.\nMikael", typed) && !holds("", typed));
    }

    #[test]
    fn letters_fold() {
        assert_eq!(letters("Hello, World’s – 42!"), "helloworlds42");
    }

    #[test]
    fn quote_split() {
        assert_eq!(above_quote("Thanks\nFrom: A\nSent: x\nold"), "Thanks\n");
        assert_eq!(above_quote("no quote"), "no quote");
    }

    #[test]
    fn unreadable_is_unknown() {
        // No baseline (it was unreadable) or no backend to read with: unknown, never "not delivered".
        let e = Expect { to: vec!["a@x".into()], folder: "inbox", subject: "s", body: "b", sender: "c@x", since_ms: 1, ..Default::default() };
        assert_eq!(delivered(&e, None), None);
        assert_eq!(responded("a@x", "s", "c@x", "accept", 1, None), None);
        if !available() {
            let (seen, at) = (Seen::new(), |u: &str| format!("{u}@{}", domain()));
            let (a, c) = (at("a"), at("c"));
            let e = Expect { to: vec![a], folder: "inbox", subject: "s", body: "b", sender: &c, since_ms: 1, ..Default::default() };
            assert_eq!(delivered(&e, Some(&seen)), None);
            assert_eq!(invited(&at("a"), "s", "", &at("c"), 1, 1, 2, Some(&seen)), None);
        }
    }
}
