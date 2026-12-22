//! One subgoal: observe, guard, decide, act, until done, stuck or out of budget.
use std::collections::{HashMap, HashSet};

use anyhow::{Result, anyhow};
use ludius_proto::v1::{Element, Snapshot};
use serde_json::json;

use super::act::{launch_text, no_text, typed_text};
use super::wrapup::{equivalent, ident, typed_landed};
use super::*;
use crate::decisions::{Decision, DecisionError};
use crate::keys::chord;
use crate::options::{Opt, StepView, build_options, build_state, describe, launch_target, search_target, view};
use crate::policy::{OVERWRITE_REASON, overwrite_prompt};
use crate::tasks::{RESERVED_RECIPIENT, added_baseline, check_done, declared_commits, preconditions, recipient_reserved, window_matches};

type Res = (bool, i64, String);
const AFTER_COMMIT: &str = "the outside check after the commit";

// Undo can reach edits made before this task. A changing grid after each Undo also defeats
// fingerprint-based loop detection. Keep history commands out of text-entry recovery.
pub(super) fn history_command(o: &Opt) -> bool {
    matches!(o.kind.as_str(), "click" | "double_click")
        && o.element.as_ref().is_some_and(|e| matches!(e.role.as_str(), "button" | "split button" | "menu item")
            && (e.name.eq_ignore_ascii_case("undo") || e.name.eq_ignore_ascii_case("redo")))
}

pub(super) fn guarded_key<'a>(task: &Task, sg: &'a Subgoal) -> Option<&'a str> {
    let [key] = sg.keys.as_slice() else { return None };
    (sg.done.as_ref().is_some_and(|d| d.outside())
        && sg.require.iter().any(|c| c.focused == Some(true) && c.value.is_some())
        && task.template.key_commits.iter().any(|c| c.keys.eq_ignore_ascii_case(key)))
        .then_some(key)
}

pub(super) fn navigation_key(sg: &Subgoal) -> Option<&str> {
    let [key] = sg.keys.as_slice() else { return None };
    match key.as_str() {
        "Ctrl+Shift+Q" | "Ctrl+Shift+V" => Some(key),
        "Ctrl+C" if !sg.breadcrumb.is_empty() && !sg.require.is_empty() => Some(key),
        _ => None,
    }
}

pub(super) fn navigation_ready(sg: &Subgoal, snap: &Snapshot) -> bool {
    match navigation_key(sg) {
        Some("Ctrl+C") => snap.elements.iter().filter(|e| e.role == "list item" && e.selected).count() == 1
            && !snap.elements.iter().any(|e| e.focused && e.role == "edit"),
        Some(_) => foreground(snap).is_some_and(|w| w.process_name.eq_ignore_ascii_case("outlook.exe") && w.class_name == "rctrl_renwnd32")
            && !snap.windows.iter().any(|w| matches!(w.kind(), ludius_proto::v1::window::Kind::Owned | ludius_proto::v1::window::Kind::Popup)),
        None => true,
    }
}

fn failed(steps: i64, why: impl Into<String>) -> Result<Res> {
    Ok((false, steps, why.into()))
}

fn opt(key: usize, kind: &str, text: String) -> Opt {
    Opt { key: format!("o{key}"), kind: kind.into(), text, ..Default::default() }
}

impl Runner<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn subgoal_steps(&mut self, task: &mut Task, name: &str, sg: &Subgoal, budget: i64, t0: Instant, may_detour: bool, mut carry: Option<&mut Option<Carry>>) -> Result<Res> {
        let t = task.template.task.clone();
        let mut history: Vec<String> = Vec::new();
        let mut verifications = 0;
        let mut last_result = "start of subgoal".to_string();
        let mut no_change = 0;
        let (mut typed_ok, mut pressed_ok, mut clicked_ok, mut acted) = (false, false, false, false);
        let mut typed_front: Option<i64> = None;
        let mut last_click: Option<Element> = None;
        let mut recovering = false;
        let mut dead: HashMap<Fingerprint, HashSet<(String, String)>> = HashMap::new();
        task.outside_unknown = false;
        let mut snap = self.observe(5000)?;
        match carry.as_deref_mut() {
            Some(Some(c)) => {
                (typed_ok, pressed_ok, clicked_ok, last_click) = (c.0, c.1, c.2, c.3.clone());
                task.added_base = c.4;
            }
            c => {
                added_baseline(sg.done.as_ref(), &snap, task)?;
                if let Some(c) = c {
                    *c = Some((typed_ok, pressed_ok, clicked_ok, last_click.clone(), task.added_base));
                }
            }
        }
        let mut seen: HashSet<Fingerprint> = HashSet::from([fingerprint(&snap)]);
        let mut off_track_seen: HashSet<Fingerprint> = HashSet::new();
        let (mut escs, mut ladders, mut blocks) = (0, 0, 0);
        let mut sat: Vec<String> = Vec::new();
        let mut shot_why: Option<&'static str> = None;
        let mut step: i64 = 0;
        let (mut waited, mut wait_why) = (0.0f64, String::new());
        let ask = sg.done.as_ref().and_then(|d| d.ask.clone());
        let mut asked: Option<Fingerprint> = None;
        let had_app = app_open(&snap, task);
        let outside = sg.done.as_ref().is_some_and(|d| d.outside());
        let mut committed = false;
        let mut unreadable_reads = 0;
        let mut routine_used = false;
        let mut restored_folder = false;
        let mut pressed_send = false;
        let mut unavailable = 0;
        while step < budget || committed {
            step += 1;
            self.live = step;
            if t0.elapsed().as_secs_f64() > task.template.budget_minutes * 60.0 {
                return failed(step - 1, "time budget");
            }
            if waited > WAIT_CAP_S {
                return failed(step - 1, format!("waited too long: {wait_why}"));
            }
            if snap.locked {
                return failed(step - 1, "session locked");
            }
            if !self.mapping_ok {
                return failed(step - 1, "pointer mapping drift after a display change");
            }
            if snap.secure_desktop {
                self.agent.chord(chord("Esc")?)?;
                self.log.write(json!({"event": "blocked", "host_ms": now_ms(), "task": t, "subgoal": name, "reason": "elevation required"}))?;
                return failed(step - 1, "blocked: elevation required");
            }
            let code_done = check_done(sg.done.as_ref(), &snap, task, typed_ok, true, pressed_ok, clicked_ok, last_click.as_ref())?;
            if code_done == Some(true) && (outside || unreadable_foreground(&snap).is_none()) {
                self.log.write(json!({"event": "subgoal_done", "host_ms": now_ms(), "guest_ms": snap.guest_time_ms, "task": t, "subgoal": name, "by": "code", "steps": step - 1}))?;
                return Ok((true, step - 1, String::new()));
            }
            if code_done == Some(false) && check_done(sg.done.as_ref(), &snap, task, typed_ok, false, pressed_ok, clicked_ok, last_click.as_ref())? == Some(true) {
                self.log.write(json!({"event": "wait", "host_ms": now_ms(), "task": t, "subgoal": name, "step": step, "reason": "done on screen, waiting for the outside check"}))?;
                let w0 = Instant::now();
                std::thread::sleep(BLOCKED_WAIT);
                snap = self.observe(10000)?;
                (step, waited, wait_why) = (step - 1, waited + w0.elapsed().as_secs_f64(), "the outside check".into());
                continue;
            }
            if pressed_send && let Some(e) = send_anyway(&snap).cloned() {
                // Outlook asks about a forgotten attachment from the wording alone. Text and recipients were checked
                // before Send was pressed, so the answer is known; it is given once, then only the outside check counts.
                pressed_send = false;
                self.move_to(&e)?;
                if !self.front_moved()? {
                    self.agent.click(1)?;
                    self.log.write(json!({"event": "send_anyway", "host_ms": now_ms(), "task": t, "subgoal": name, "element": describe(&e)}))?;
                    committed = true;
                }
                snap = self.observe(5000)?;
                continue;
            }
            if committed {
                // The commit went through; only the outside check is left. Deciding more can undo or repeat it
                // (warp8: eyilmaz minimised Outlook after sending, sdekker waited on the Move Items dialog OK had closed).
                if wait_why != AFTER_COMMIT {
                    self.log.write(json!({"event": "wait", "host_ms": now_ms(), "task": t, "subgoal": name, "step": step, "reason": AFTER_COMMIT}))?;
                }
                let w0 = Instant::now();
                std::thread::sleep(BLOCKED_WAIT);
                snap = self.observe(10000)?;
                (step, waited, wait_why) = (step - 1, waited + w0.elapsed().as_secs_f64(), AFTER_COMMIT.into());
                continue;
            }
            if unreadable_foreground(&snap).is_some() {
                if let Some(locator) = self.visual.as_deref()
                    && let Some((fg_idx, fg)) = snap.windows.iter().enumerate().find(|(_, w)| w.kind() == ludius_proto::v1::window::Kind::Foreground)
                    && crate::visual::fallback_eligible(fg)
                    && let Ok(png) = self.agent.screenshot()
                    && !png.is_empty()
                {
                    match crate::visual::locate_for_subgoal(locator, &snap, fg_idx, &png, task, sg) {
                        Ok(res) => {
                            self.log.write(json!({
                                "event": "visual_box", "host_ms": now_ms(), "task": t, "subgoal": name, "step": step,
                                "model": res.location.model, "accepted": res.accepted,
                                "present": round3(res.location.present), "confidence": round3(res.location.confidence),
                                "latency_ms": res.location.latency_ms, "cost": res.location.cost,
                                "crop": [res.crop.x, res.crop.y, res.crop.width, res.crop.height],
                                "rect": [res.rect.x, res.rect.y, res.rect.width, res.rect.height],
                            }))?;
                            if let Some(el) = res.element {
                                snap = crate::visual::attach_element(&snap, fg_idx, el);
                            }
                        }
                        Err(e) => {
                            self.log.write(json!({
                                "event": "visual_box_error", "host_ms": now_ms(), "task": t, "subgoal": name, "step": step,
                                "error": short(&e.to_string(), 300),
                            }))?;
                        }
                    }
                }
                if let Some(reason) = unreadable_foreground(&snap) {
                    // Never let taskbar controls stand in for an unreadable app. Two fresh reads tolerate
                    // transient startup failures; exhausting them abandons without an LLM detour.
                    unreadable_reads += 1;
                    if unreadable_reads >= UNREADABLE_READS {
                        self.log.write(json!({"event": "blocked", "host_ms": now_ms(), "task": t, "subgoal": name, "reason": reason}))?;
                        return failed(step - 1, reason);
                    }
                    self.log.write(json!({"event": "wait", "host_ms": now_ms(), "task": t, "subgoal": name, "step": step, "reason": reason}))?;
                    std::thread::sleep(HUNG_WAIT);
                    snap = self.observe(10000)?;
                    step -= 1;
                    continue;
                }
            }
            unreadable_reads = 0;
            // Ask once per screen: a wait or a no-change step leaves the answer as it was (warp8: 430 asks, 65% "not yet").
            // Never skip an LLM detour before taking at least one real action: the detour was triggered on this exact screen.
            let skip_detour_before_act = name.ends_with("/detour") && !acted;
            if !skip_detour_before_act
                && let Some(q) = &ask
                && asked.as_ref() != Some(&fingerprint(&snap))
            {
                asked = Some(fingerprint(&snap));
                let (done, yes) = self.decider_says_done(task, name, q, &snap)?;
                // More steps in a draft that already holds its text only damage it. The send asks for the text again.
                let drafted = typed_ok && task.template.sends_mail() && sg.text.as_deref() == Some("body") && yes.is_some_and(|p| p >= TEXT_THERE);
                if done || drafted {
                    self.log.write(json!({"event": "subgoal_done", "host_ms": now_ms(), "guest_ms": snap.guest_time_ms, "task": t, "subgoal": name, "by": "decider", "steps": step - 1}))?;
                    return Ok((true, step - 1, String::new()));
                }
                if step > 2
                    && let Some(q) = &sg.give_up
                    && self.decider_says_done(task, &format!("{name}/give_up"), q, &snap)?.0
                {
                    return failed(step - 1, "nothing here fits");
                }
                // If the typed text is clearly absent (yes < 0.25) or we moved to a different window, allow typing again.
                if typed_ok && (yes.is_some_and(|p| p < 0.25) || (typed_front.is_some() && typed_front != foreground(&snap).map(|w| w.handle))) {
                    typed_ok = false;
                    typed_front = None;
                    if let Some(c) = carry.as_deref_mut() {
                        *c = Some((typed_ok, pressed_ok, clicked_ok, last_click.clone(), task.added_base));
                    }
                }
            }
            if had_app && !app_open(&snap, task) {
                std::thread::sleep(BLOCKED_WAIT);
                snap = self.observe(10000)?;
                if !app_open(&snap, task) {
                    // No step brings it back inside this subgoal (warp8: aberg spent 6 min on an empty desktop).
                    return failed(step - 1, "the task's app was closed");
                }
            }
            if recipient_reserved(sg, task, &self.policy)? {
                self.log.write(json!({"event": "blocked", "host_ms": now_ms(), "task": t, "subgoal": name, "reason": RESERVED_RECIPIENT}))?;
                return failed(step - 1, RESERVED_RECIPIENT);
            }
            if overwrite_prompt(&snap) {
                self.log.write(json!({"event": "blocked", "host_ms": now_ms(), "task": t, "subgoal": name, "reason": OVERWRITE_REASON}))?;
                return failed(step - 1, OVERWRITE_REASON);
            }
            let blocked = preconditions(sg, &snap, task, None)?;
            let popup = if blocked.is_some() { popup_over(sg, &snap, task)? } else { None };
            match popup {
                None => sat.clear(),
                Some(p) => {
                    if sat.last() != Some(&p) {
                        sat.clear();
                    }
                    sat.push(p.clone());
                    if sat.len() % 3 == 0 && may_detour {
                        return failed(step - 1, format!("{STUCK}: '{p}' is in front of the task window"));
                    }
                    if sat.len() % 3 == 0 && escs < 2 && !outlook_compose_foreground(&snap)
                        && snap.settled && !snap.busy_cursor && !snap.indeterminate_progress && !self.front_moved()? {
                        escs += 1;
                        self.agent.chord(chord("Esc")?)?;
                        self.log.write(json!({"event": "dismiss", "host_ms": now_ms(), "task": t, "subgoal": name, "step": step, "window": p}))?;
                    }
                }
            }
            blocks = if blocked.is_some() { blocks + 1 } else { 0 };
            if let Some(b) = blocked {
                // A detour or a collapsed ribbon can leave Explorer in the wrong
                // folder. Restore a known view once, then re-evaluate every guard.
                if blocks == 2 && !restored_folder && self.routine
                    && let Some(want) = &sg.in_window
                    && let Some(fg) = foreground(&snap)
                    && fg.class_name == "CabinetWClass" && fg.process_name.eq_ignore_ascii_case("explorer.exe")
                    && !window_matches(fg, want, task)?
                    && let Some(nav) = match want.title.as_deref() {
                        Some("^Downloads( - File Explorer)?$") => Some("go_downloads"),
                        Some("^Documents( - File Explorer)?$") => Some("go_documents"),
                        _ => None,
                    }
                    && let Ok(route) = task.subgoal(nav)
                    && route.keys.is_empty() && no_text(&route) && route.require.is_empty() && route.allow_destructive.is_empty()
                {
                    let opts = build_options(&view(&snap, task, &route, &self.policy), task, &route, &self.policy)?;
                    if let Some(decision) = self.routine(task, nav, &route, &snap, &opts, step)? {
                        let choice = self.choose(&decision, &opts)?;
                        if self.post_check(&choice, &route, task)?.is_none() {
                            restored_folder = true;
                            let start = now_ms();
                            let refused = self.act(&choice, task, Some(&route))?;
                            snap = self.observe(5000)?;
                            self.log_step(task, name, &snap, &choice, &decision, refused.as_deref().unwrap_or("restore folder"), step, start, &opts, None, code_done, None)?;
                            continue;
                        }
                    }
                }
                if blocks >= STUCK_WAITS {
                    return failed(step - 1, format!("{STUCK}: {b}"));
                }
                self.log.write(json!({"event": "wait", "host_ms": now_ms(), "task": t, "subgoal": name, "step": step, "reason": b}))?;
                let w0 = Instant::now();
                self.refocus(task, name, sg, &snap)?;
                std::thread::sleep(BLOCKED_WAIT);
                snap = self.observe(10000)?;
                (step, waited, wait_why) = (step - 1, waited + w0.elapsed().as_secs_f64(), b);
                continue;
            }
            let v = view(&snap, task, sg, &self.policy);
            // Once a guarded editor is ready, keep unrelated navigation out of
            // the commit decision. The decider can still wait or decline.
            let commit = guarded_key(task, sg);
            let constrained = sg.only_type || commit.is_some() || navigation_key(sg).is_some() || name == "close_edge" || (task.template.cap() == "calendar.invite" && sg.replace);
            let mut all = if recovering && !constrained { recovery_options(&v) } else { build_options(&v, task, sg, &self.policy)? };
            if sg.replace {
                let mut valid = Vec::new();
                for option in all {
                    if super::act::editor_option(&option, &snap, task, sg)? {
                        valid.push(option);
                    }
                }
                all = valid;
            }
            if sg.only_type {
                // Tab, Esc or a second typing would move the text or double it (PowerPoint slides).
                all.retain(|o| o.kind == "rescan" || (o.kind == "type" && o.element.is_none() && !typed_ok));
            }
            if name == "close_edge" {
                let edge = foreground(&snap).is_some_and(|w| w.process_name.eq_ignore_ascii_case("msedge.exe"));
                let blocked = snap.windows.iter().any(|w| w.modal || w.kind() == ludius_proto::v1::window::Kind::Popup);
                all.retain(|o| o.kind == "rescan" || !blocked && if edge {
                    o.kind == "key" && o.keys == "Alt+F4"
                } else {
                    o.kind == "click" && o.element.as_ref().is_some_and(|e| {
                        e.role == "button" && e.name.replace('\u{200b}', "").contains("Microsoft Edge")
                            && snap.windows.get(e.window as usize).is_some_and(|w| matches!(w.class_name.as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"))
                    })
                });
                if !edge && all.iter().filter(|o| o.kind == "click").count() != 1 {
                    all.retain(|o| o.kind == "rescan");
                }
            }
            if let Some(key) = commit.or_else(|| navigation_key(sg)) {
                let mut offered = false;
                all.retain(|o| o.kind == "rescan" || (o.kind == "key" && o.keys == key && navigation_ready(sg, &snap) && !std::mem::replace(&mut offered, true)));
            }
            if all.len() == 1 && all[0].kind == "rescan" {
                // A filtered-out key is never permission to submit. A single
                // option is not a valid Decisions request either.
                unavailable += 1;
                if let Some(key) = commit {
                    let why = self.policy.key_allowed(key, &snap, &declared_commits(task, sg)).unwrap_or_else(|| "ambiguous editor focus".into());
                    self.log.write(json!({"event":"key_unavailable","task":t,"subgoal":name,"reason":why,"host_ms":now_ms()}))?;
                    if unavailable == 1 {
                        self.refocus(task, name, sg, &snap)?;
                    }
                    std::thread::sleep(BLOCKED_WAIT);
                }
                if unavailable >= 3 {
                    return failed(step - 1, format!("{STUCK}: no safe action for the focused control"));
                }
                self.log.write(json!({"event":"wait","task":t,"subgoal":name,"step":step,"host_ms":now_ms(),"reason":"only rescan is allowed"}))?;
                snap = self.observe(5000)?;
                continue;
            }
            unavailable = 0;
            let here = fingerprint(&snap);
            let front = foreground(&snap).map(|w| w.handle);
            // Typed once, judged by an ask: an unsure "no" must not type it all again (warp9: aberg, lsmit and nokafor
            // typed the same rows 14 times into one sheet or document).
            let retype = |o: &Opt| ask.is_some() && typed_ok && o.kind == "type" && !o.content.is_empty();
            let all: Vec<Opt> = all.into_iter().filter(|o| !retype(o) && (no_text(sg) || !history_command(o))).collect();
            let mut options: Vec<Opt> = all.iter().filter(|o| !dead.get(&here).is_some_and(|d| d.contains(&ident(o)))).cloned().collect();
            if options.len() < 2 {
                options = all;
            }
            for (index, option) in options.iter_mut().enumerate() {
                option.key = format!("o{}", index + 1);
            }
            let state = build_state(&v, task, sg, &history, &last_result)?;
            // One local pick per subgoal attempt, never in recovery; if it does not finish the step, Decisions takes over.
            let local = if self.routine && step == 1 && !recovering && !routine_used { self.routine(task, name, sg, &snap, &options, step)? } else { None };
            routine_used |= local.is_some();
            let mut image = None;
            let decision = match local {
                Some(d) => d,
                None => {
                    let choices: Vec<(String, String)> = options.iter().map(|o| (o.key.clone(), o.text.clone())).collect();
                    image = image_reason(shot_why, &snap, self.image);
                    let shot = if image.is_some() { self.shot(&here) } else { None };
                    if shot.is_none() {
                        image = None;
                    }
                    match self.decider.decide(&state, &choices, !recovering, shot.as_deref()) {
                        Err(e) if e.is::<DecisionError>() => {
                            self.log.write(json!({"event": "decision_error", "host_ms": now_ms(), "task": t, "subgoal": name, "step": step, "error": short(&e.to_string(), 300)}))?;
                            return failed(step - 1, "decision error");
                        }
                        r => r?,
                    }
                }
            };
            shot_why = None;
            let chosen = self.choose(&decision, &options)?;

            let mut decider_done = code_done.is_none() && ask.is_none() && decision.subgoal_done >= DONE_THRESHOLD && !recovering;
            if decider_done {
                if let Some(a) = &self.assist
                    && verifications < 2
                {
                    verifications += 1;
                    let verdict = a.verify(&state)?;
                    self.log.write(json!({"event": "llm_verify", "host_ms": now_ms(), "task": t, "subgoal": name, "done": verdict.done, "reason": verdict.reason}))?;
                    // Python also sets last_result to "not done yet: ..." here; every path below overwrites it.
                    decider_done = verdict.done;
                }
                if decider_done {
                    self.log.write(json!({"event": "subgoal_done", "host_ms": now_ms(), "guest_ms": snap.guest_time_ms, "task": t, "subgoal": name, "by": "decision", "p": decision.subgoal_done, "steps": step - 1}))?;
                    return Ok((true, step - 1, String::new()));
                }
            }
            if !recovering && decision.off_track >= OFF_TRACK_THRESHOLD && off_track_seen.insert(here.clone()) {
                recovering = true;
                last_result = "screen looked unrelated to the goal".into();
                self.log_step(task, name, &snap, &chosen, &decision, "off_track -> recovery", step, 0, &options, None, code_done, image)?;
                continue;
            }
            if let Some(reason) = self.post_check(&chosen, sg, task)? {
                self.log_step(task, name, &snap, &chosen, &decision, &format!("blocked: {reason}"), step, 0, &options, None, code_done, image)?;
                last_result = format!("that action is not allowed ({reason})");
                shot_why = Some("refused");
                continue;
            }

            self.think();
            let (host_ms, w0) = (now_ms(), Instant::now());
            let refused = self.act(&chosen, task, Some(sg))?;
            let rescan = chosen.kind == "rescan";
            if !rescan && refused.is_none() {
                acted = true;
            }
            let guarded = !sg.require.is_empty() && refused.is_none() && !rescan;
            snap = self.observe(if rescan { 10000 } else { 5000 })?;
            if rescan {
                (step, waited, wait_why) = (step - 1, waited + w0.elapsed().as_secs_f64(), "the screen to load".into());
            }
            let slow_window = sg.done.as_ref().is_some_and(|d| d.window.is_some() || d.foreground.is_some());
            if chosen.kind == "key" && refused.is_none() && sg.keys.contains(&chosen.keys) {
                let slow = fingerprint(&snap) == here
                    || slow_window && check_done(sg.done.as_ref(), &snap, task, typed_ok, false, pressed_ok, clicked_ok, last_click.as_ref())? != Some(true);
                if slow {
                    std::thread::sleep(SLOW_KEY_WAIT);
                    snap = self.observe(10000)?;
                }
            }
            let after = fingerprint(&snap);
            let (changed, revisit) = (after != here, seen.contains(&after));
            seen.insert(after);
            // An inline post leaves the window open. Never repeat it while
            // waiting for the server to confirm delivery.
            pressed_send |= refused.is_none() && sg.done.as_ref().is_some_and(|d| d.mail.is_some())
                && (commits(&chosen, sg) || (chosen.kind == "key" && sg.keys.contains(&chosen.keys)));
            committed = refused.is_none() && ((chosen.kind == "key" && commit == Some(chosen.keys.as_str()))
                || (sg.done.as_ref().is_some_and(|d| d.desk) && chosen.kind == "click")
                || (outside && changed && commits(&chosen, sg) && closed(front, &snap)));
            if chosen.kind == "type" {
                asked = None; // typed text may not show in the element tree, so the same fingerprint can be a new answer
                typed_ok = refused.is_none() && typed_landed(&snap, &chosen, sg);
                typed_front = if typed_ok { foreground(&snap).map(|w| w.handle) } else { None };
            }
            pressed_ok = pressed_ok || (guarded && chosen.kind == "key" && sg.keys.contains(&chosen.keys));
            clicked_ok = clicked_ok || (sg.in_window.is_some() && refused.is_none() && chosen.kind == "click");
            if !rescan {
                last_click = if chosen.kind == "click" && refused.is_none() { chosen.element.clone() } else { None };
            }
            if let Some(c) = carry.as_deref_mut() {
                *c = Some((typed_ok, pressed_ok, clicked_ok, last_click.clone(), task.added_base));
            }
            let mut outcome = if changed && revisit { "back to an earlier screen" } else if changed { "changed" } else { "no change" }.to_string();
            last_result = if changed { outcome.clone() } else { "no visible change".into() };
            if let Some(r) = &refused {
                outcome = format!("not typed: {r}");
                last_result = outcome.clone();
            }
            if !snap.settled {
                last_result += " (screen still busy)";
            }
            history.push(format!("{} -> {outcome}", wrapup::short_opt(&chosen)));
            self.log_step(task, name, &snap, &chosen, &decision, &last_result, step, host_ms, &options, Some((sg, typed_ok)), code_done, image)?;
            shot_why = if refused.is_some() { Some("refused") } else if !changed { Some("no_change") } else { None };
            recovering = false;

            let progress = changed && !revisit;
            no_change = if progress { 0 } else { no_change + 1 };
            if !progress && !rescan && refused.as_deref() != Some(FRONT_MOVED) {
                dead.entry(here).or_default().insert(ident(&chosen));
            }
            if no_change == 2 {
                snap = self.observe(10000)?;
                self.log.write(json!({"event": "ladder", "step": 1, "action": "rescan", "host_ms": now_ms(), "task": t}))?;
            } else if no_change >= 3 {
                ladders += 1;
                if ladders >= 2 {
                    return failed(step, format!("{STUCK}: no progress, even after in-app recovery"));
                }
                recovering = true;
                no_change = 0;
                self.log.write(json!({"event": "ladder", "step": 2, "action": "in-app recovery", "host_ms": now_ms(), "task": t}))?;
            }
        }
        failed(budget, "step budget")
    }

    pub(super) fn choose(&mut self, d: &Decision, options: &[Opt]) -> Result<Opt> {
        let top = options.iter().find(|o| o.key == d.choice).ok_or_else(|| anyhow!("choice {:?} is not an option", d.choice))?;
        let p_top = d.probabilities.get(&d.choice).copied().unwrap_or(0.0);
        let ties: Vec<&Opt> = d
            .probabilities
            .iter()
            .filter(|(_, p)| **p >= p_top - NEAR_TIE)
            .filter_map(|(k, _)| options.iter().find(|o| &o.key == k))
            .filter(|o| equivalent(o, top))
            .collect();
        Ok(if ties.len() > 1 { ties[self.rng.random_range(0..ties.len())].clone() } else { top.clone() })
    }

    fn post_check(&self, o: &Opt, sg: &Subgoal, task: &Task) -> Result<Option<String>> {
        if o.kind != "rescan" {
            if recipient_reserved(sg, task, &self.policy)? {
                return Ok(Some(RESERVED_RECIPIENT.into()));
            }
            if let Some(r) = preconditions(sg, &self.snap, task, o.element.as_ref())? {
                return Ok(Some(r));
            }
        }
        if let Some(e) = &o.element
            && let Some(r) = self.policy.element_allowed(e, &sg.allow_destructive, Some(&self.snap))
        {
            return Ok(Some(r));
        }
        match o.kind.as_str() {
            "type" => {
                if overwrite_prompt(&self.snap) {
                    return Ok(Some(OVERWRITE_REASON.into()));
                }
                if no_text(sg) && !sg.copy_text && !search_target(o.element.as_ref(), &self.snap, task) {
                    return Ok(Some("template text goes into an edit field of the task's foreground app only".into()));
                }
                let focus = self.snap.elements.iter().find(|e| e.focused);
                if launch_text(sg) && !launch_target(o.element.as_ref().or(focus), &self.snap) {
                    return Ok(Some(LAUNCH_REASON.into()));
                }
                // Check the original page/query too, before shortening the article title.
                if o.content == "intranet_search"
                    && let Some(query) = task.values.get("page").or_else(|| task.values.get("search_query"))
                    && let Some(reason) = self.policy.text_allowed(query, o.element.as_ref()) {
                    return Ok(Some(reason));
                }
                Ok(self.policy.text_allowed(&typed_text(o, task)?, o.element.as_ref()))
            }
            "key" => Ok(self.policy.key_allowed(&o.keys, &self.snap, &declared_commits(task, sg))),
            _ => Ok(None),
        }
    }
}

/// An allowlisted click or the subgoal's own key; a commit only once it also closed its window (see `closed`).
pub(super) fn commits(o: &Opt, sg: &Subgoal) -> bool {
    match o.kind.as_str() {
        "click" => o.element.as_ref().is_some_and(|e| crate::policy::Policy::any_full(&sg.allow_destructive, &e.name.replace('&', ""))),
        "key" => !sg.allow_destructive.is_empty() && sg.keys.contains(&o.keys),
        _ => false,
    }
}

/// The window that was in front before the action is gone: a "Send to" that opens a submenu is not a commit, an OK that
/// closes Move Items or a Send that closes the compose window is. An unreadable (windowless) snapshot is not closed.
pub(super) fn closed(front: Option<i64>, snap: &Snapshot) -> bool {
    !snap.windows.is_empty() && front.is_some_and(|h| !snap.windows.iter().chain(&snap.apps).any(|w| w.handle == h))
}

/// A window of the task's app is on screen; an unreadable (windowless) snapshot counts as open, not closed.
pub(super) fn app_open(snap: &Snapshot, task: &Task) -> bool {
    snap.windows.is_empty() || snap.windows.iter().chain(&snap.apps).any(|w| task.template.processes.iter().any(|p| p.eq_ignore_ascii_case(&w.process_name)))
}

fn popup_over(sg: &Subgoal, snap: &Snapshot, task: &Task) -> Result<Option<String>> {
    let (Some(want), Some(fg)) = (&sg.in_window, foreground(snap)) else { return Ok(None) };
    if window_matches(fg, want, task)? {
        return Ok(None);
    }
    let p = fg.process_name.to_lowercase();
    Ok(task.template.processes.iter().any(|x| x.to_lowercase() == p).then(|| fg.title.clone()))
}

/// The "Send Anyway" button of Outlook's attachment reminder, when that dialog is in front.
fn send_anyway(snap: &Snapshot) -> Option<&Element> {
    let front = snap.windows.iter().position(|w| w.kind() == ludius_proto::v1::window::Kind::Foreground)?;
    if !snap.windows[front].process_name.eq_ignore_ascii_case("outlook.exe") || snap.windows[front].title != "Attachment Reminder" {
        return None;
    }
    snap.elements.iter().find(|e| e.window as usize == front && e.role == "button" && e.enabled && e.name.replace('&', "") == "Send Anyway")
}

fn outlook_compose_foreground(snap: &Snapshot) -> bool {
    let has_dialog = snap.windows.iter().any(|w| {
        matches!(w.kind(), ludius_proto::v1::window::Kind::Owned | ludius_proto::v1::window::Kind::Popup)
            && !w.process_name.eq_ignore_ascii_case("explorer.exe")
    });
    if has_dialog {
        return false;
    }
    foreground(snap).is_some_and(|w| {
        w.process_name.eq_ignore_ascii_case("outlook.exe")
            && (w.title.contains(" - Message") || w.title.contains(" - Meeting") || w.title.contains(" - Appointment"))
    })
}

fn recovery_options(v: &StepView) -> Vec<Opt> {
    let mut opts = Vec::new();
    let mut added_ids = HashSet::new();
    // In Outlook Classic compose/meeting windows, Esc closes the window and triggers a discard prompt.
    if !outlook_compose_foreground(&v.snapshot) {
        opts.push(Opt { keys: "Esc".into(), ..opt(opts.len() + 1, "key", "press Esc".into()) });
    }
    opts.push(Opt { keys: "Alt+Left".into(), ..opt(opts.len() + 1, "key", "press Alt+Left (back)".into()) });
    for e in &v.allowed {
        if e.enabled && !crate::policy::commits(e) && !e.hints.iter().any(|h| h == "destructive")
            && ["close", "cancel", "back", "not now", "maybe later", "skip for now", "dismiss"].contains(&e.name.to_lowercase().as_str()) {
            added_ids.insert(e.id);
            opts.push(Opt { element: Some(e.clone()), ..opt(opts.len() + 1, "click", format!("click {}", describe(e))) });
        }
    }
    // Include safe, non-destructive foreground/dialog buttons so unexpected modals (e.g. first-run,
    // consent, "Start without your data", "Not now") can be dismissed directly during recovery.
    let mut dialog_buttons = 0usize;
    for e in &v.allowed {
        if dialog_buttons >= 12 {
            break;
        }
        if added_ids.contains(&e.id) || e.role != "button" || !e.enabled || e.name.trim().is_empty() {
            continue;
        }
        if e.hints.iter().any(|h| h == "destructive") || crate::policy::commits(e) {
            continue;
        }
        let non_shell = v.snapshot.windows.get(e.window as usize).is_some_and(|w| {
            matches!(
                w.kind(),
                ludius_proto::v1::window::Kind::Foreground | ludius_proto::v1::window::Kind::Owned | ludius_proto::v1::window::Kind::Popup
            ) && !crate::policy::SHELL_PROCESSES.contains(&w.process_name.to_lowercase().as_str())
        });
        if non_shell {
            added_ids.insert(e.id);
            dialog_buttons += 1;
            opts.push(Opt { element: Some(e.clone()), ..opt(opts.len() + 1, "click", format!("click {}", describe(e))) });
        }
    }
    opts.push(opt(opts.len() + 1, "rescan", "rescan: wait and look again".into()));
    opts
}
