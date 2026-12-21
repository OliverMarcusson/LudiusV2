//! planner.load_plan: a day plan is validated whole when loaded, before any of it runs.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Result, bail};

use super::check::{asked_files, item_problem, meeting_day, owned_problem, recipient, sender, uses_own_file};
use super::{DayPlan, Narrative, fullmatch, owned_files, templates};
use crate::policy::Policy;

const MESSAGE_ID: &str = r"<[!-;=?-~]{1,200}@[!-;=?-~]{1,100}>";

/// Load a day plan. `history`: an old plan read for its record (shape only, duplicate slots dropped);
/// otherwise every item is validated as the controller would run it.
pub fn load_plan(path: &Path, history: bool) -> Result<DayPlan> {
    let mut plan: DayPlan = crate::tasks::load_yaml(path)?;
    for it in &mut plan.items {
        it.normalize().map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    }
    let mut count: BTreeMap<(String, String), usize> = BTreeMap::new();
    for it in &plan.items {
        *count.entry((it.at.clone(), it.template.clone())).or_default() += 1;
    }
    let dup: BTreeSet<_> = count.into_iter().filter(|(_, n)| *n > 1).map(|(k, _)| k).collect();
    if !dup.is_empty() {
        if !history {
            bail!("{}: items share a time and template: {dup:?}", path.display());
        }
        plan.items.retain(|it| !dup.contains(&(it.at.clone(), it.template.clone())));
    }
    if history {
        return Ok(plan);
    }
    if chrono::NaiveDate::parse_from_str(&plan.date, "%Y-%m-%d").is_err() || plan.date.len() != 10 {
        bail!("{}: date must be YYYY-MM-DD", path.display());
    }
    let (policy, templates) = (Policy::from_env()?, templates()?);
    let root = path.parent().and_then(Path::parent).unwrap_or(Path::new("."));
    let narrative = root.join("world").join("narrative.yaml");
    let world = if narrative.exists() { Some(Narrative::load(&narrative)?) } else { None };
    let (teams, shares) = world.as_ref().map(|w| (w.teams(&plan.persona), w.team_shares(&plan.persona))).unwrap_or_default();
    let at = |it: &super::PlanItem| format!("{}: {} at {}", path.display(), it.template, it.at);
    let edits: Vec<_> = plan.items.iter().filter(|it| templates.get(&it.template).is_some_and(uses_own_file)).collect();
    let owned = if edits.is_empty() { BTreeMap::new() } else { owned_files(root, &plan.persona, &plan.date)? };
    for it in edits {
        let mut mine = owned.clone();
        mine.extend(asked_files(it, &plan.items, &templates, &plan.date));
        if let Some(why) = owned_problem(it, &templates[&it.template], &mine, &plan.date, &plan.items) {
            bail!("{}: {why}", at(it));
        }
    }
    for it in &plan.items {
        if templates.contains_key(&it.template)
            && let Some(why) = item_problem(it, &templates, &policy, &plan.persona, &teams, &shares)?.or_else(|| meeting_day(it, &plan.date))
        {
            bail!("{}: {why}", at(it));
        }
        if !it.request.is_empty() && !fullmatch(MESSAGE_ID, &it.request) {
            bail!("{}: request {:?} is not a message id", at(it), it.request);
        }
    }
    let people = world.as_ref().map(Narrative::people_names).unwrap_or_default();
    let mates: BTreeSet<String> = world.as_ref().map(|w| w.colleagues(&plan.persona).into_iter().chain(w.boss(&plan.persona)).collect()).unwrap_or_default();
    let mut files = super::RecipientFiles::default();
    let others: BTreeSet<String> = people.keys().filter(|u| **u != plan.persona).cloned().collect();
    for it in &plan.items {
        if let Some(why) = recipient(it, &mates, &people).or_else(|| sender(it, &others)) {
            bail!("{}: {why}", at(it));
        }
        if let Some(user) = super::recipient_files::request_to(it) {
            files.load(root, &user, &plan.date, &policy)?;
            if let Some(why) = files.problem(it) {
                bail!("{}: {why}", at(it));
            }
        }
    }
    let edges: Vec<_> = plan.items.iter().map(|it| {
        let prerequisite = super::check::producer(it, &plan.items, &templates).map(|(x, _)| x)
            .or_else(|| desk_review(it, &plan.items, &templates));
        prerequisite.map(|x| (x.at.clone(), x.template.clone()))
    }).collect();
    for (item, edge) in plan.items.iter_mut().zip(edges) {
        item.requires = edge;
    }
    Ok(plan)
}

/// When the plan includes a review, only a verified read of this revision
/// qualifies. A print receipt is independent of the review decision.
pub(super) fn desk_review<'a>(
    item: &super::PlanItem,
    items: &'a [super::PlanItem],
    templates: &BTreeMap<String, crate::tasks::Template>,
) -> Option<&'a super::PlanItem> {
    if templates.get(&item.template)?.cap() != "desk.update" || item.value("action")? != "Respond" {
        return None;
    }
    let reference = item.value("reference")?;
    let version = item.value("version")?;
    items.iter().find(|earlier| {
        earlier.at < item.at
            && templates.get(&earlier.template).is_some_and(|t| t.cap() == "desk.pdf")
            && earlier.value("reference") == Some(reference)
            && earlier.value("version") == Some(version)
    })
}
