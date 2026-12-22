//! planner.validate: the checks a freshly written plan passes before it is saved (load-time checks plus
//! history, near-duplicates, threads, invitations, follow-ups and name collisions).
use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Result;

use super::check::{asked_files, content_values, item_problem, meeting_day, owned_problem, recipient, sender, taken_names, targets, uses_own_file};
use super::make::NEEDS_INBOX;
use super::{PlanItem, Scenario};
use crate::policy::Policy;
use crate::tasks::{ATTACHABLE, Template};

const NEAR_DUPLICATE: f64 = 0.85;

/// What a plan is checked against; empty fields mean "none known".
#[derive(Default)]
pub struct Context<'a> {
    pub templates: BTreeMap<String, Template>,
    pub history: Vec<String>,
    pub policy: Policy,
    pub colleagues: BTreeSet<String>,
    pub scenario: Option<&'a Scenario>,
    pub followups: BTreeSet<String>,
    pub existing: Vec<String>,
    /// follow-up id -> (sender account, subject) of the mail it answers
    pub mail_threads: BTreeMap<String, (String, String)>,
    pub people: BTreeMap<String, String>,
    pub user: String,
    pub day: String,
    /// (sender account, subject)
    pub inbox: BTreeSet<(String, String)>,
    pub teams: Vec<String>,
    pub recipient_files: super::RecipientFiles,
    pub owned: BTreeMap<String, String>,
    pub shares: Vec<String>,
    /// (organizer account, subject)
    pub invites: BTreeSet<(String, String)>,
}

fn account(addr: &str) -> String {
    let a = addr.trim().to_lowercase();
    a.split_once('@').map(|(u, _)| u.to_string()).unwrap_or(a)
}

/// (item index, why) for every rejected item; accepted items' content and names count against later ones.
pub fn validate(items: &[PlanItem], c: &Context) -> Result<Vec<(usize, String)>> {
    let mut rejects = Vec::new();
    let mut seen = c.history.clone();
    let mut taken = taken_names(c.existing.iter().map(String::as_str), true);
    for (i, it) in items.iter().enumerate() {
        let t = c.templates.get(&it.template);
        let cap = t.map(|t| t.cap()).unwrap_or("");
        let mut why = check_item(it, c, &seen)?;
        let mut next = |f: &dyn Fn() -> Option<String>| {
            if why.is_none() {
                why = f();
            }
        };
        next(&|| recipient(it, &c.colleagues, &c.people));
        next(&|| c.recipient_files.problem(it));
        next(&|| meeting_day(it, &c.day));
        next(&|| matches!(cap, "mail.reply" | "mail.reply_all").then(|| reply_thread(it, &c.mail_threads, &c.inbox)).flatten());
        next(&|| (cap == "mail.forward").then(|| forward(it, &c.colleagues, &c.inbox)).flatten());
        next(&|| {
            let reader = |x: &PlanItem| matches!(c.templates.get(&x.template).map(|t| t.cap()), Some("mail.read" | "mail.search"));
            (cap == "mail.search")
                .then(|| {
                    search_query(it).or_else(|| {
                        items[..i]
                            .iter()
                            .any(|x| reader(x) && x.value("subject") == it.value("subject"))
                            .then(|| "that mail is already opened by an earlier read or search in the plan".into())
                    })
                })
                .flatten()
        });
        next(&|| (cap == "calendar.respond").then(|| invite(it, &c.invites)).flatten());
        next(&|| {
            let name = it.params.get("file_name").map(|n| n.to_lowercase()).unwrap_or_default();
            (cap == "mail.save" && !ATTACHABLE.iter().any(|x| name.ends_with(x))).then(|| format!("file_name: the attachment's exact name, a {} file", ATTACHABLE.join(", ")))
        });
        next(&|| ["mail.read", "mail.save", "mail.file", "mail.search"].contains(&cap).then(|| read_mail(it, &c.colleagues, &c.inbox, &items[..i])).flatten());
        next(&|| matches!(cap, "mail.delete" | "mail.archive").then(|| clean_targets(it, &c.colleagues, &c.inbox)).flatten());
        next(&|| {
            // a filed, deleted, or archived mail has left the Inbox, where the mail templates open it
            let removed_by = |x: &PlanItem| -> Vec<(String, String)> {
                match c.templates.get(&x.template).map(|t| t.cap()).unwrap_or("") {
                    "mail.file" => vec![(account(x.value("sender").map(String::as_str).unwrap_or("")), x.value("subject").cloned().unwrap_or_default())],
                    "mail.delete" | "mail.archive" => crate::reply::parse_mail_targets(x.value("targets").map(String::as_str).unwrap_or(""))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(s, subj)| (account(&s), subj))
                        .collect(),
                    _ => vec![],
                }
            };
            let needed: Vec<(String, String)> = match cap {
                "mail.delete" | "mail.archive" => crate::reply::parse_mail_targets(it.value("targets").map(String::as_str).unwrap_or(""))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(s, subj)| (account(&s), subj))
                    .collect(),
                _ if NEEDS_INBOX.contains(&cap) => {
                    vec![(account(it.value("sender").or(it.value("to")).map(String::as_str).unwrap_or("")), it.value("subject").cloned().unwrap_or_default())]
                }
                _ => vec![],
            };
            (!needed.is_empty() && items[..i].iter().flat_map(removed_by).any(|r| needed.contains(&r)))
                .then(|| "that mail is filed or removed out of the Inbox earlier in the plan".into())
        });
        next(&|| {
            let t = t.filter(|t| uses_own_file(t))?;
            let mut owned = c.owned.clone();
            owned.extend(asked_files(it, items, &c.templates, &c.day));
            owned_problem(it, t, &owned, &c.day, items)
        });
        next(&|| (!it.handoff.is_empty() && !c.colleagues.contains(&it.handoff)).then(|| format!("handoff {:?} is not a colleague's account", it.handoff)));
        next(&|| (!it.followup.is_empty() && !c.followups.contains(&it.followup)).then(|| format!("followup {:?} is not an open follow-up", it.followup)));
        next(&|| items[..i].iter().any(|x| x.at == it.at && x.template == it.template).then(|| format!("another item is already {} at {}", it.template, it.at)));
        next(&|| (!it.followup.is_empty() && items[..i].iter().any(|x| x.followup == it.followup)).then(|| format!("followup {:?} is already scheduled", it.followup)));
        next(&|| {
            let (s, t) = (c.scenario?, t?);
            (!t.resembles.is_empty() && s.start <= it.at && it.at <= s.end).then(|| format!("{}-like work must not overlap the scenario window {}-{}", t.resembles, s.start, s.end))
        });
        next(&|| {
            targets(it, &c.templates).into_iter().find(|(k, v)| !taken_names([v.as_str()], k != "folder_name").is_disjoint(&taken)).map(|(k, v)| format!("{k}: {v:?} already exists or is used by another item, choose a different name"))
        });
        match why {
            Some(why) => rejects.push((i, why)),
            None => {
                seen.extend(content_values(it, &c.templates));
                for (k, v) in targets(it, &c.templates) {
                    taken.extend(taken_names([v.as_str()], k != "folder_name"));
                }
            }
        }
    }
    Ok(rejects)
}

fn check_item(it: &PlanItem, c: &Context, seen: &[String]) -> Result<Option<String>> {
    if let Some(why) = item_problem(it, &c.templates, &c.policy, &c.user, &c.teams, &c.shares)? {
        return Ok(Some(why));
    }
    if let Some(why) = crate::reply::missing_attachment(it, &c.templates) {
        return Ok(Some(why));
    }
    // Mailing a requested file back is written by code, and names the request and the file on purpose.
    if !it.request.is_empty() && c.templates.get(&it.template).is_some_and(crate::requests::delivery) {
        return Ok(None);
    }
    Ok(content_values(it, &c.templates).iter().find_map(|v| near_duplicate(v, seen)).map(|dup| format!("too similar to earlier content {:?}", dup.chars().take(60).collect::<String>())))
}

fn reply_thread(it: &PlanItem, threads: &BTreeMap<String, (String, String)>, inbox: &BTreeSet<(String, String)>) -> Option<String> {
    let sender = account(it.value("to").map(String::as_str).unwrap_or(""));
    let subject = it.value("subject").map(|s| s.trim().to_string()).unwrap_or_default();
    if it.followup.is_empty() && (inbox.contains(&(sender.clone(), subject.clone())) || (subject.is_empty() && inbox.iter().any(|(s, _)| *s == sender))) {
        return None;
    }
    match threads.get(&it.followup) {
        None => Some("a reply answers a colleague's mail: set followup to that mail's open follow-up, or a listed inbox mail".into()),
        Some(t) if *t != (sender, subject) => Some(format!("followup {:?} is {:?}'s mail {:?}: reply to that, with that subject", it.followup, t.0, t.1)),
        Some(_) => None,
    }
}

fn invite(it: &PlanItem, invites: &BTreeSet<(String, String)>) -> Option<String> {
    if !matches!(it.value("response").map(String::as_str), Some("accept" | "decline")) {
        return Some("response: accept or decline".into());
    }
    let key = (account(it.value("to").map(String::as_str).unwrap_or("")), it.value("subject").cloned().unwrap_or_default());
    (!invites.contains(&key)).then(|| "answer only a listed meeting invitation: to is its organizer, subject its exact subject".into())
}

fn read_mail(it: &PlanItem, colleagues: &BTreeSet<String>, inbox: &BTreeSet<(String, String)>, earlier: &[PlanItem]) -> Option<String> {
    if let Some(why) = sender(it, colleagues) {
        return Some(why);
    }
    let Some(from) = it.value("sender") else { return Some("sender: missing".into()) };
    let key = (account(from), it.value("subject").cloned().unwrap_or_default());
    if !inbox.contains(&key) {
        return Some("a read opens a mail listed under Inbox on the mail server: its sender and exact subject".into());
    }
    earlier
        .iter()
        .any(|x| x.template == it.template && x.value("subject") == Some(&key.1))
        .then(|| format!("the mail {:?} is already read earlier in the plan", key.1))
}

/// A forward passes a listed Inbox mail from a colleague on to another colleague (not back to its sender).
fn forward(it: &PlanItem, colleagues: &BTreeSet<String>, inbox: &BTreeSet<(String, String)>) -> Option<String> {
    if let Some(why) = sender(it, colleagues) {
        return Some(why);
    }
    let from = account(it.value("sender").map(String::as_str).unwrap_or(""));
    if !inbox.contains(&(from.clone(), it.value("subject").cloned().unwrap_or_default())) {
        return Some("a forward passes on a mail listed under Inbox on the mail server: its sender and exact subject".into());
    }
    (account(it.value("to").map(String::as_str).unwrap_or("")) == from).then(|| "forward to another colleague, not back to the mail's sender".into())
}

/// The search words: 1-6 plain words, each taken from the mail's subject, so the search box finds that mail.
fn search_query(it: &PlanItem) -> Option<String> {
    let query = it.value("query").map(|q| q.trim().to_string()).unwrap_or_default();
    let subject: BTreeSet<String> = it.value("subject").map(|s| s.split_whitespace().map(crate::mail::letters).collect()).unwrap_or_default();
    let words: Vec<String> = query.split_whitespace().map(crate::mail::letters).collect();
    let ok = query.is_ascii() && query.len() <= 80 && (1..=6).contains(&words.len()) && words.iter().all(|w| !w.is_empty() && subject.contains(w));
    (!ok).then(|| "query: 1-6 words copied from the mail's subject, as typed into Outlook's search box".into())
}

fn clean_targets(it: &PlanItem, colleagues: &BTreeSet<String>, inbox: &BTreeSet<(String, String)>) -> Option<String> {
    let raw = it.value("targets").map(String::as_str).unwrap_or("");
    let parsed = match crate::reply::parse_mail_targets(raw) {
        Ok(v) => v,
        Err(e) => return Some(e),
    };
    let domain = crate::mail::domain();
    for (from, subject) in parsed {
        let (u, dom) = from.trim().to_lowercase().split_once('@').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((from.trim().to_lowercase(), String::new()));
        if dom != domain || !colleagues.contains(&u) {
            return Some(format!("targets: sender {from:?} is not a colleague's address"));
        }
        if !inbox.contains(&(u, subject.clone())) {
            return Some(format!("targets: {subject:?} from {from} is not listed under Inbox on the mail server"));
        }
    }
    None
}

/// The first earlier text whose normalized form is at least NEAR_DUPLICATE similar (difflib ratio, no autojunk).
pub fn near_duplicate<'a>(text: &str, earlier: &'a [String]) -> Option<&'a String> {
    let a: Vec<char> = norm(text).chars().collect();
    earlier.iter().find(|b| {
        let b: Vec<char> = norm(b).chars().collect();
        let total = (a.len() + b.len()) as f64;
        // real_quick_ratio: an upper bound from the lengths alone
        total > 0.0 && 2.0 * a.len().min(b.len()) as f64 / total >= NEAR_DUPLICATE && 2.0 * matched(&a, &b) as f64 / total >= NEAR_DUPLICATE
    })
}

fn norm(s: &str) -> String {
    super::re("[a-z0-9]+").find_iter(&s.to_lowercase()).map(|m| m.as_str()).collect::<Vec<_>>().join(" ")
}

/// difflib.SequenceMatcher(None, a, b, autojunk=False): the total size of the matching blocks.
pub(crate) fn matched(a: &[char], b: &[char]) -> usize {
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (j, c) in b.iter().enumerate() {
        b2j.entry(*c).or_default().push(j);
    }
    let longest = |alo: usize, ahi: usize, blo: usize, bhi: usize| -> (usize, usize, usize) {
        let (mut besti, mut bestj, mut best) = (alo, blo, 0);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut next = HashMap::new();
            for &j in b2j.get(&a[i]).map(Vec::as_slice).unwrap_or(&[]) {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = j.checked_sub(1).and_then(|p| j2len.get(&p)).copied().unwrap_or(0) + 1;
                next.insert(j, k);
                if k > best {
                    (besti, bestj, best) = (i + 1 - k, j + 1 - k, k);
                }
            }
            j2len = next;
        }
        (besti, bestj, best)
    };
    let (mut total, mut queue) = (0, vec![(0, a.len(), 0, b.len())]);
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(alo, ahi, blo, bhi);
        if k > 0 {
            total += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    total
}

#[cfg(test)]
mod mail_tests {
    use super::*;

    fn item(params: &[(&str, &str)]) -> PlanItem {
        PlanItem { params: params.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect(), ..Default::default() }
    }

    #[test]
    fn search_words_come_from_the_subject() {
        let subject = "Points for tomorrow's ERP cost policy review";
        assert!(search_query(&item(&[("subject", subject), ("query", "ERP cost policy")])).is_none());
        assert!(search_query(&item(&[("subject", subject), ("query", super::super::make::search_query(subject).as_str())])).is_none());
        for bad in ["", "budget", "ERP cost policy review points for tomorrow's"] {
            assert!(search_query(&item(&[("subject", subject), ("query", bad)])).is_some(), "{bad}");
        }
    }

    #[test]
    fn a_forward_passes_a_listed_mail_to_someone_else() {
        let d = crate::mail::domain();
        let colleagues: BTreeSet<String> = ["mv".into(), "sd".into()].into();
        let inbox: BTreeSet<(String, String)> = [("mv".into(), "Q4".into())].into();
        let (mv, sd) = (format!("mv@{d}"), format!("sd@{d}"));
        assert!(forward(&item(&[("sender", &mv), ("subject", "Q4"), ("to", &sd)]), &colleagues, &inbox).is_none());
        assert!(forward(&item(&[("sender", &mv), ("subject", "Q4"), ("to", &mv)]), &colleagues, &inbox).is_some());
        assert!(forward(&item(&[("sender", &mv), ("subject", "Q5"), ("to", &sd)]), &colleagues, &inbox).is_some());
    }
}
