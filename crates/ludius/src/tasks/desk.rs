//! Server evidence for work desk actions. The desktop only interacts through Edge.
use super::*;
use serde_json::Value as Json;

pub(super) fn validate(cap: &str, values: &mut HashMap<String, String>) -> Result<()> {
    let get = |key: &str| values.get(key).map(String::as_str).unwrap_or("");
    ensure!(
        fullmatch("[A-Z]{2,6}-[0-9]{3,8}", get("reference"), false),
        "invalid work reference"
    );
    if matches!(cap, "desk.create" | "desk.update") {
        ensure!(
            (2..=4000).contains(&get("details").trim().len()),
            "invalid details"
        );
    }
    if cap == "desk.create" {
        ensure!(
            matches!(get("kind"), "Ticket" | "Document" | "Expense" | "Order"),
            "invalid record type"
        );
        ensure!(
            (2..=100).contains(&get("subject").trim().len()),
            "invalid subject"
        );
        let (account, domain) = get("to").split_once('@').context("missing recipient")?;
        ensure!(
            domain == mail::domain() && fullmatch("[a-z][a-z0-9._-]*", account, false),
            "invalid assignee"
        );
        values.insert("assignee".into(), account.to_string());
        values.insert("version".into(), "0".into());
    } else {
        ensure!(
            fullmatch("[1-9][0-9]{0,5}", get("version"), false),
            "invalid version"
        );
        if cap == "desk.update" {
            ensure!(
                matches!(get("action"), "Respond" | "Close record"),
                "invalid transition"
            );
        }
    }
    Ok(())
}

#[cfg(feature = "chat")]
fn read(task: &Task) -> Option<Json> {
    let query = serde_json::json!([
        task.values["reference"],
        task.values["version"],
        task.owner,
        task.template.cap().strip_prefix("desk.")?
    ]);
    let data = chat::desk_read(&query.to_string())?;
    let result: Json = serde_json::from_slice(&data).ok()?;
    result.get("receipt")?.as_u64()?;
    let record = result.get("record")?;
    if !record.is_null() && record["ref"] != task.values["reference"] {
        return None;
    }
    Some(result)
}

#[cfg(not(feature = "chat"))]
fn read(_: &Task) -> Option<Json> {
    None
}

fn eligible(cap: &str, v: &HashMap<String, String>, actor: &str, r: &Json) -> bool {
    let version = v["version"].parse::<u64>().ok();
    match cap {
        "desk.create" => r.is_null() && v["assignee"] != actor,
        "desk.update" => {
            r["assignee"] == actor
                && r["version"].as_u64() == version
                && matches!(
                    (r["state"].as_str(), v["action"].as_str()),
                    (Some("Submitted"), "Respond") | (Some("Responded"), "Close record")
                )
        }
        "desk.pdf" | "desk.print" => r["kind"] == "Document" && r["version"].as_u64() == version,
        _ => false,
    }
}

pub fn baseline(
    task: &mut Task,
    policy: &crate::policy::Policy,
    narrative: &Path,
) -> Option<String> {
    if std::env::var("LUDIUS_DESK").as_deref() != Ok("1") {
        return Some("work desk disabled".into());
    }
    let people = match crate::reply::people(narrative) {
        Ok(p) if p.contains_key(&task.owner) => p,
        _ => return Some("work desk persona unavailable".into()),
    };
    if task.template.cap() == "desk.create"
        && !people
            .get(&task.values["assignee"])
            .is_some_and(|n| Some(n) == task.values.get("to_name"))
    {
        return Some("work desk assignee mismatch".into());
    }
    let Some(data) = read(task) else {
        return Some("work desk unavailable".into());
    };
    let record = &data["record"];
    if !record.is_null()
        && (policy.reserved(&record.to_string())
            || policy.page_reserved(&record.to_string())
            || ["author", "assignee"].iter().any(|key| {
                !record[*key]
                    .as_str()
                    .is_some_and(|u| people.contains_key(u))
            }))
    {
        return Some("reserved or unknown work desk record".into());
    }
    if !eligible(
        task.template.cap(),
        &task.values,
        &task.owner,
        &data["record"],
    ) {
        return Some("work desk record unavailable, assigned elsewhere or stale".into());
    }
    task.desk_before = data["receipt"].as_u64();
    None
}

pub(super) fn verify(task: &Task) -> Result<Option<bool>> {
    let Some(before) = task.desk_before else {
        return Ok(None);
    };
    let Some(data) = read(task) else {
        return Ok(None);
    };
    let v = &task.values;
    let r = &data["record"];
    let cap = task.template.cap();
    if matches!(cap, "desk.pdf" | "desk.print") {
        return Ok(data["receipt"].as_u64().map(|n| n > before));
    }
    let fresh = r["author"] == task.owner
        && r["version"] == v["version"].parse::<u64>()? + 1
        && r["body"] == v["details"].trim();
    Ok(Some(
        fresh
            && if cap == "desk.create" {
                r["kind"] == v["kind"]
                    && r["subject"] == v["subject"].trim()
                    && r["assignee"] == v["assignee"]
                    && r["state"] == "Submitted"
            } else {
                r["state"]
                    == if v["action"] == "Respond" {
                        "Responded"
                    } else {
                        "Closed"
                    }
            },
    ))
}

/// Unknown or unavailable work lists never authorize a planned transition.
#[cfg(feature = "chat")]
pub fn inbox(actor: &str, policy: &crate::policy::Policy) -> Option<Vec<Json>> {
    let query = serde_json::json!(["", 0, actor, "inbox"]);
    let mut records: Vec<Json> =
        serde_json::from_slice(&chat::desk_read(&query.to_string())?).ok()?;
    records.retain(|r| {
        r.is_object() && !policy.reserved(&r.to_string()) && !policy.page_reserved(&r.to_string())
    });
    for r in &mut records {
        r["assigned"] = Json::Bool(r["assignee"] == actor);
        // A print can succeed even when closure fails. Do not schedule another
        // copy on the next day unless the reviewer has a new revision.
        if r["assigned"] == true && r["kind"] == "Document" && r["state"] == "Responded" {
            let query = serde_json::json!([r["ref"], r["version"], actor, "print"]);
            let receipt = chat::desk_read(&query.to_string())
                .and_then(|bytes| serde_json::from_slice::<Json>(&bytes).ok());
            r["needs_print"] = Json::Bool(receipt.is_some_and(|v| v["receipt"] == 0
                && v["record"]["ref"] == r["ref"] && v["record"]["version"] == r["version"]));
        }
    }
    Some(records)
}

#[cfg(not(feature = "chat"))]
pub fn inbox(_: &str, _: &crate::policy::Policy) -> Option<Vec<Json>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desk_examples_load() {
        for name in ["create", "update", "print", "pdf"] {
            let t = load_template(&office_fixture(&format!("edge_desk_{name}"))).unwrap();
            let mut params = t.example.clone();
            if name == "create" {
                params.insert("to".into(), format!("dkoster@{}", mail::domain()));
            }
            let inst = TaskInstance {
                template: t.task.clone(),
                params,
                ..Default::default()
            };
            Task::new(t, inst, &mut rand::rng()).unwrap();
        }
    }

    #[test]
    fn only_current_assignee_can_respond() {
        let v = HashMap::from([
            ("version".into(), "1".into()),
            ("action".into(), "Respond".into()),
        ]);
        let mut r =
            serde_json::json!({"state":"Submitted","assignee":"bob","version":1,"kind":"Ticket"});
        assert!(eligible("desk.update", &v, "bob", &r));
        assert!(!eligible("desk.update", &v, "alice", &r));
        assert!(!eligible("desk.print", &v, "bob", &r));
        r["version"] = 2.into();
        assert!(!eligible("desk.update", &v, "bob", &r));
    }
}
