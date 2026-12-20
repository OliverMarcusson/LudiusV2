//! Reusable subgoal skills: `data/skills/<name>.yaml`, composed into a template's subgoals at load.
//!
//! A template subgoal `{use: <skill>}` is replaced by the skill's subgoal before the template is parsed, so the
//! template's own validators (policy, send contract, done checks) run on the composed result exactly as if it had
//! been written out. A `use` entry may override only `goal` and `steps`, and add `allow_destructive`: the done check,
//! window scope and require/forbid/avoid lists stay the skill's, and destructive clicks stay allowlisted in the
//! template file itself (a skill may not carry them). Composition checks the skill's app and that the template
//! provides (as a param or default) every placeholder the skill uses.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use serde_yaml::{Mapping, Value};

/// Keys a `use` entry may set besides `use`.
pub const OVERRIDES: [&str; 3] = ["goal", "steps", "allow_destructive"];

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    pub skill: String,
    /// The app whose templates may use it; empty means any.
    #[serde(default)]
    pub app: String,
    /// Placeholders the subgoal uses, which a using template must provide as params or defaults.
    #[serde(default)]
    pub params: Vec<String>,
    #[serde(default)]
    pub about: String,
    pub subgoal: Value,
}

/// Every `{name}` placeholder in the strings of `v` (a malformed format string is an error).
fn placeholders(v: &Value, out: &mut BTreeSet<String>) -> Result<()> {
    match v {
        Value::String(s) => {
            let seen = std::cell::RefCell::new(Vec::new());
            super::format_map(s, |k| {
                seen.borrow_mut().push(k.to_string());
                Some(String::new())
            })
            .with_context(|| format!("format string {s:?}"))?;
            out.extend(seen.into_inner());
        }
        Value::Sequence(xs) => xs.iter().try_for_each(|x| placeholders(x, out))?,
        Value::Mapping(m) => m.values().try_for_each(|x| placeholders(x, out))?,
        Value::Tagged(t) => placeholders(&t.value, out)?,
        _ => {}
    }
    Ok(())
}

impl Skill {
    fn check(&self, stem: &str) -> Result<()> {
        let s = &self.skill;
        ensure!(s == stem, "skill {s:?} must be in {s}.yaml");
        let m = self.subgoal.as_mapping().ok_or_else(|| anyhow!("{s}: subgoal must be a mapping"))?;
        ensure!(!m.contains_key("use"), "{s}: a skill cannot use another skill");
        ensure!(!m.contains_key("allow_destructive"), "{s}: destructive clicks are allowlisted by the template, not a skill");
        ensure!(!serde_yaml::to_string(&self.subgoal)?.contains("${"), "{s}: range settings (${{...}}) belong in templates");
        let sg: crate::tasks::Subgoal = serde_yaml::from_value(self.subgoal.clone()).with_context(|| format!("{s}: subgoal"))?;
        sg.validate().with_context(|| format!("{s}: subgoal"))?;
        let mut used = BTreeSet::new();
        placeholders(&self.subgoal, &mut used).with_context(|| s.clone())?;
        let declared: BTreeSet<String> = self.params.iter().cloned().collect();
        ensure!(declared.len() == self.params.len(), "{s}: duplicate params");
        ensure!(used == declared, "{s}: params {declared:?} must be exactly the placeholders it uses {used:?}");
        Ok(())
    }
}

/// All skills in `dir`, validated; a missing directory is no skills.
pub fn load_skills(dir: &Path) -> Result<BTreeMap<String, Skill>> {
    let mut out = BTreeMap::new();
    if !dir.is_dir() {
        return Ok(out);
    }
    for p in crate::paths::yaml_files(dir)? {
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
        let skill: Skill = serde_yaml::from_str(&std::fs::read_to_string(&p)?).with_context(|| p.display().to_string())?;
        skill.check(&stem).with_context(|| p.display().to_string())?;
        out.insert(skill.skill.clone(), skill);
    }
    Ok(out)
}

/// The skills directory for a template file: `skills/` next to its `templates/` folder.
pub fn skills_dir(template: &Path) -> PathBuf {
    // A proposal (templates/proposed/<task>.yaml) uses the same skills as the catalog next to it.
    let dir = template.parent().filter(|d| d.file_name().is_some_and(|n| n == "proposed")).and_then(Path::parent).or(template.parent());
    dir.and_then(Path::parent).map(|d| d.join("skills")).unwrap_or_else(|| crate::paths::data().join("skills"))
}

fn uses(raw: &Value) -> bool {
    raw.get("subgoals").and_then(Value::as_mapping).is_some_and(|m| m.values().any(|sg| sg.get("use").is_some()))
}

/// Replace every `{use: <skill>}` subgoal in a raw template with the skill's subgoal, validated.
pub fn compose_value(raw: &mut Value, skills: &BTreeMap<String, Skill>) -> Result<()> {
    let task = raw.get("task").and_then(Value::as_str).unwrap_or("template").to_string();
    let app = raw.get("app").and_then(Value::as_str).unwrap_or_default().to_string();
    let mut provided: BTreeSet<String> = raw.get("params").and_then(Value::as_sequence).into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
    provided.extend(raw.get("defaults").and_then(Value::as_mapping).into_iter().flat_map(|m| m.keys()).filter_map(Value::as_str).map(String::from));
    let Some(subgoals) = raw.get_mut("subgoals").and_then(Value::as_mapping_mut) else { return Ok(()) };
    for (name, body) in subgoals.iter_mut() {
        let name = name.as_str().unwrap_or_default().to_string();
        let Some(entry) = body.as_mapping() else { continue };
        let Some(used) = entry.get("use") else { continue };
        let id = used.as_str().ok_or_else(|| anyhow!("{task}: {name}: use takes a skill name"))?;
        let skill = skills.get(id).ok_or_else(|| anyhow!("{task}: {name}: unknown skill {id:?}"))?;
        ensure!(skill.app.is_empty() || skill.app == app, "{task}: {name}: skill {id:?} is for app {:?}, not {app:?}", skill.app);
        let missing: Vec<&String> = skill.params.iter().filter(|p| !provided.contains(*p)).collect();
        ensure!(missing.is_empty(), "{task}: {name}: skill {id:?} needs {missing:?} as params or defaults");
        let mut out: Mapping = skill.subgoal.as_mapping().cloned().unwrap_or_default();
        for (k, v) in entry {
            let k = k.as_str().unwrap_or_default();
            if k == "use" {
                continue;
            }
            if !OVERRIDES.contains(&k) {
                bail!("{task}: {name}: skill {id:?} fixes {k:?}; a use entry may set only {OVERRIDES:?}");
            }
            out.insert(k.into(), v.clone());
        }
        *body = Value::Mapping(out);
    }
    Ok(())
}

/// Compose a template's text with the skills in `dir`. Text without a `use` subgoal comes back unchanged.
pub fn compose(text: &str, dir: &Path) -> Result<String> {
    let mut raw: Value = serde_yaml::from_str(text)?;
    if !uses(&raw) {
        return Ok(text.to_string());
    }
    let skills = load_skills(dir).with_context(|| format!("skills in {}", dir.display()))?;
    compose_value(&mut raw, &skills)?;
    Ok(serde_yaml::to_string(&raw)?)
}

/// `compose` for a template file, with the skills next to its folder (see `skills_dir`).
pub fn compose_file(path: &Path, text: &str) -> Result<String> {
    compose(text, &skills_dir(path))
}

#[cfg(test)]
mod tests;
