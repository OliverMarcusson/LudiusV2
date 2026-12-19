//! Opt-in reversible navigation from live options. Uncertain matches go to Decisions.
//!
//! The routine only replaces the Decisions call. The chosen option is still one of the live options code built, and
//! it still passes `post_check` (policy, preconditions), `act` (foreground re-check right before the input), the
//! step and time budgets, the done checks and the ground-truth step record (with `model: local:routine`).
use std::collections::BTreeMap;

use ludius_proto::v1::{Element, Snapshot, window::Kind};

use super::*;
use crate::decisions::Decision;
use crate::options::Opt;
use crate::tasks::element_matches;

pub const ROUTINE_MODEL: &str = "local:routine";
/// Hints that mean the click does more than select (spec: Hints).
const ACTING_HINTS: [&str; 5] = ["destructive", "submits", "closes dialog", "Enter triggers", "link to"];

pub(super) fn enabled() -> bool {
    std::env::var("LUDIUS_ROUTINE").as_deref() == Ok("1")
}

/// The subgoal is a pure click-to-select step whose done check names the clicked item and its on-screen state.
pub(super) fn subgoal_reason(name: &str, sg: &Subgoal) -> Option<&'static str> {
    let Some(d) = &sg.done else { return Some("no done check") };
    if name != "select_mail" {
        Some("not a mail selection")
    } else if d.clicked_on.as_ref().and_then(|e| e.name.as_deref()).is_none_or(str::is_empty)
        || d.element.as_ref().and_then(|e| e.selected) != Some(true)
        || d.clicked_on.as_ref().and_then(|e| e.name.as_ref()) != d.element.as_ref().and_then(|e| e.name.as_ref()) {
        Some("done is not clicked_on plus an element state")
    } else if d.ask.is_some() || d.outside() || d.typed || d.pressed || d.pixels.is_some() || d.added.is_some() {
        Some("done needs more than the click and its on-screen state")
    } else if sg.text.as_deref().is_some_and(|t| !t.is_empty()) || !sg.search.is_empty() || sg.copy_text || sg.replace {
        Some("the subgoal types")
    } else if !sg.keys.is_empty() || sg.launch || sg.confirm.is_some() || !sg.require.is_empty() {
        Some("the subgoal has keys, a launch, a confirm or guards")
    } else if !sg.allow_destructive.is_empty() {
        Some("the subgoal allows a destructive action")
    } else {
        None
    }
}

/// The snapshot is settled, readable and shows the task's app in front with no dialog or popup over it.
pub(super) fn screen_reason(snap: &Snapshot, task: &Task) -> Option<&'static str> {
    let Some(fg) = foreground(snap) else { return Some("no foreground window") };
    if snap.dropped_elements != 0 || !fg.read_error.is_empty() {
        Some("partial observation")
    } else if !snap.settled || snap.busy_cursor || snap.indeterminate_progress {
        Some("screen not settled")
    } else if snap.locked || snap.secure_desktop {
        Some("session locked or secure desktop")
    } else if !task.template.processes.iter().any(|p| p.eq_ignore_ascii_case(&fg.process_name)) {
        Some("foreground is not the task's app")
    } else if pixels_window(fg) || fg.no_tree || fg.incomplete || fg.unresponsive || fg.elevated_unreadable {
        Some("foreground not fully readable")
    } else if snap.windows.iter().any(|w| matches!(w.kind(), Kind::Owned | Kind::Popup)) {
        Some("a dialog or popup is open")
    } else {
        None
    }
}

fn navigation(e: &Element, fg: u32) -> bool {
    e.window == fg
        && e.role == "data item"
        && e.enabled
        && e.bounds.is_some_and(|b| b.width > 0 && b.height > 0)
        && !crate::policy::commits(e)
        && !e.hints.iter().any(|h| ACTING_HINTS.iter().any(|a| h.contains(a)))
}

/// Exactly one live click option on a navigation item in the foreground that the done check's `clicked_on` names.
pub(super) fn pick<'o>(snap: &Snapshot, task: &Task, sg: &Subgoal, policy: &Policy, options: &'o [Opt]) -> Result<Result<&'o Opt, &'static str>> {
    let Some(want) = sg.done.as_ref().and_then(|d| d.clicked_on.as_ref()) else { return Ok(Err("no clicked_on check")) };
    let Some(fg) = crate::tasks::foreground(snap).map(|i| i as u32) else { return Ok(Err("no foreground window")) };
    // Options can be capped or filtered after a failed action. Check uniqueness before filtering.
    let mut matched = None;
    for e in snap.elements.iter().filter(|e| e.window == fg && e.role == "data item") {
        if element_matches(e, want, task)? && matched.replace(e).is_some() {
            return Ok(Err("ambiguous mail row"));
        }
    }
    let mut hits = Vec::new();
    for o in options.iter().filter(|o| o.kind == "click") {
        let Some(e) = &o.element else { continue };
        if Some(e) == matched && navigation(e, fg) && policy.element_allowed(e, &[], Some(snap)).is_none() {
            hits.push(o);
        }
    }
    Ok(match hits.as_slice() {
        [one] => Ok(*one),
        [] => Err("no live option is the named navigation item"),
        _ => Err("more than one live option matches"),
    })
}

/// Restrict shortcuts to known document/browser windows. Never choose Enter, save, send or paste.
fn navigate<'a>(name: &str, sg: &Subgoal, snap: &Snapshot, options: &'a [Opt]) -> Option<&'a Opt> {
    let fg = foreground(snap)?;
    let process = fg.process_name.to_ascii_lowercase();
    let class = fg.class_name.as_str();
    let index = crate::tasks::foreground(snap)? as u32;
    let (role, label) = match (process.as_str(), class, name) {
        ("msedge.exe", "Chrome_WidgetWin_1", "search") => ("edit", "Search the intranet"),
        ("explorer.exe", "CabinetWClass", "open_share") => {
            if !sg.keys.iter().any(|k| k == "Ctrl+L") || sg.field.is_empty() { return None }
            let mut keys = options.iter().filter(|o| o.kind == "key" && o.keys == "Ctrl+L");
            return keys.next().filter(|_| keys.next().is_none());
        }
        ("winword.exe", "OpusApp", "browse") | ("excel.exe", "XLMAIN", "browse") => ("button", "Browse"),
        ("winword.exe", "OpusApp", "new_blank_click") => ("list item", "Blank document"),
        ("excel.exe", "XLMAIN", "new_blank_click") => ("list item", "Blank workbook"),
        ("explorer.exe", "CabinetWClass", "go_documents") => ("tree item", "Documents"),
        ("explorer.exe", "CabinetWClass", "go_downloads") => ("tree item", "Downloads"),
        ("explorer.exe", "CabinetWClass", "show_extensions") => ("tab item", "View"),
        _ => return None,
    };
    let mut candidates = snap.elements.iter().filter(|e| e.window == index && e.role == role && (e.name == label || role == "tree item" && e.name.strip_suffix(" (pinned)") == Some(label)));
    let e = candidates.next()?;
    if candidates.next().is_some() || (role == "edit" && e.focused) || !e.enabled || !e.bounds.is_some_and(|b| b.width > 0 && b.height > 0)
        || crate::policy::commits(e) || e.hints.iter().any(|h| ACTING_HINTS.iter().any(|a| h.contains(a))) {
        return None;
    }
    let mut hits = options.iter().filter(|o| o.kind == "click" && o.element.as_ref() == Some(e));
    hits.next().filter(|_| hits.next().is_none())
}

/// The Decision record a routine choice leaves in the step trace.
pub(super) fn decision(o: &Opt) -> Decision {
    Decision { choice: o.key.clone(), confidence: 1.0, probabilities: BTreeMap::from([(o.key.clone(), 1.0)]), model: ROUTINE_MODEL.into(), ..Default::default() }
}

impl Runner<'_> {
    /// A local choice for this step, or None to ask Decisions. Uses the settled step observation.
    /// Subgoals of another shape fall back silently; an eligible one logs why it fell back.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn routine(&mut self, task: &Task, name: &str, sg: &Subgoal, snap: &Snapshot, options: &[Opt], step: i64) -> Result<Option<Decision>> {
        let shortcut = super::steps::navigation_key(sg).filter(|k| matches!(*k, "Ctrl+Shift+Q" | "Ctrl+Shift+V"));
        let mail = task.template.app == "outlook" && shortcut.is_none();
        if mail && (subgoal_reason(name, sg).is_some() || !matches!(task.template.task.as_str(), "outlook_archive_mail" | "outlook_file_mail" | "outlook_delete_mail")
            || ["sender_name", "subject"].iter().any(|k| task.values.get(*k).is_none_or(|v| v.trim().is_empty()))) {
            return Ok(None);
        }
        let mut why = screen_reason(snap, task);
        let mut chosen = None;
        if !mail && why.is_none() {
            chosen = match shortcut {
                Some(key) => options.iter().find(|o| o.kind == "key" && o.keys == key),
                None => navigate(name, sg, snap, options),
            }.cloned();
            if chosen.is_none() { return Ok(None) }
        } else if !mail {
            return Ok(None);
        } else if why.is_none() {
            match pick(snap, task, sg, &self.policy, options)? {
                Ok(o) => chosen = Some(o.clone()),
                Err(w) => why = Some(w),
            }
        }
        let t = &task.template.task;
        match (why, chosen) {
            (None, Some(o)) => {
                let e = o.element.as_ref().map(|e| json!({"id": e.id, "key": e.key, "role": e.role, "name": e.name}));
                self.log.write(json!({"event": "routine", "host_ms": now_ms(), "task": t, "subgoal": name, "step": step, "option": o.text, "element": e, "model": ROUTINE_MODEL}))?;
                Ok(Some(decision(&o)))
            }
            (why, _) => {
                self.log.write(json!({"event": "routine_fallback", "host_ms": now_ms(), "task": t, "subgoal": name, "step": step, "reason": why.unwrap_or("no choice")}))?;
                Ok(None)
            }
        }
    }
}
