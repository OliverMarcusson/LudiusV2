//! Evidence for requests in authored chat messages and mail. Reuse the
//! own-file ledger so abandoned writes and recycled files never qualify.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Result;

use super::{PlanItem, leaf, owned_files, re};
use crate::policy::Policy;
use crate::tasks::{ATTACHABLE, file_reserved};
use crate::template::casefold;

#[derive(Clone, Default)]
pub struct RecipientFiles(BTreeMap<String, Vec<String>>);

impl RecipientFiles {
    pub fn for_users(root: &Path, users: &BTreeSet<String>, day: &str, policy: &Policy) -> Result<Self> {
        let mut files = Self::default();
        for user in users {
            files.load(root, user, day, policy)?;
        }
        Ok(files)
    }

    pub(super) fn load(&mut self, root: &Path, user: &str, day: &str, policy: &Policy) -> Result<()> {
        if self.0.contains_key(user) {
            return Ok(());
        }
        let mut known: Vec<_> = owned_files(root, user, day)?.into_iter()
            .filter(|(path, _)| ATTACHABLE.iter().any(|ext| path.ends_with(ext)) && !file_reserved(user, path, policy))
            .collect();
        known.sort_by(|a, b| b.1.cmp(&a.1));
        self.0.insert(user.into(), known.iter().map(|(path, _)| leaf(path)).collect());
        Ok(())
    }

    pub(super) fn recent(&self) -> Result<String> {
        let recent: BTreeMap<_, _> = self.0.iter().map(|(u, names)| (u, &names[..names.len().min(8)])).collect();
        Ok(serde_json::to_string(&recent)?)
    }

    pub(super) fn problem(&self, it: &PlanItem) -> Option<String> {
        let user = recipient(it)?;
        let names = self.0.get(&user).map(Vec::as_slice).unwrap_or_default();
        for object in requests(it) {
            if !matches_files(&object, names) {
                return Some(format!("Ask {user} for a file only by its exact recorded filename. Otherwise ask who handles the topic without assuming they have the file or its contents."));
            }
        }
        None
    }
}

pub(super) fn request_to(it: &PlanItem) -> Option<String> {
    requests(it).next()?;
    recipient(it)
}

fn recipient(it: &PlanItem) -> Option<String> {
    let to = it.value("to")?;
    Some(to.trim().split('@').next()?.to_lowercase())
}

// Only inspect the requested object. A filename in another sentence, a
// sender's offer, or the name of their outgoing attachment proves nothing.
fn requests(it: &PlanItem) -> impl Iterator<Item = String> + '_ {
    let request = re(r"(?i)(?:^|\b(?:can|could|will|would)\s+you\s+|\bplease\s+|,\s*)(?:please\s+)?(?:send|share|attach|forward|upload|provide|email|resend|pass along)\b");
    let material = re(r"(?i)\b(?:files?|documents?|copies|copy|lists?|sheets?|spreadsheets?|workbooks?|reports?|slides?|decks?|pdfs?|attachments?|part numbers?|quantities|figures)\b|^\s+(?:it|them)\b");
    let text = it.value("message").or_else(|| it.value("body")).map(String::as_str).unwrap_or("");
    re(r"[!?]|\.(?:\s|$)").split(text).filter_map(move |sentence| {
        let sentence = sentence.trim();
        let object = &sentence[request.find(sentence)?.end()..];
        (material.is_match(object) || extensions().is_match(object)).then(|| casefold(object))
    })
}

fn extensions() -> &'static regex::Regex {
    re(r"(?i)\.(?:docx?|xlsx?|pptx?|pdf|txt|csv|zip)\b")
}

fn matches_files(object: &str, names: &[String]) -> bool {
    let mut found = false;
    for ext in extensions().find_iter(object) {
        let prefix = &object[..ext.end()];
        if !names.iter().any(|name| prefix.strip_suffix(name).is_some_and(|before| {
            !before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        })) {
            return false;
        }
        found = true;
    }
    found
}
