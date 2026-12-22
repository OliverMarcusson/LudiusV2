//! Replays a world's recorded manager requests through the persona's mapping, with the live Decider and planner LLM.
//! Usage: `bench_requests WORLD_COPY` (a scratch copy of a runs directory: mapping writes to its journals).
//! Needs OPENROUTER_API_KEY and the range's LUDIUS_DATA, LUDIUS_PERSONAS, LUDIUS_MAIL_* and add-on variables.
use anyhow::{Context, Result, ensure};
use ludius::decisions::DecisionsClient;
use ludius::llm::LlmClient;
use ludius::mail::Message;
use ludius::planner::{World, fill_recipient_names, role_templates, templates};
use ludius::requests::{self, Item, MAP_SYSTEM};

fn main() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::args().nth(1).context("usage: bench_requests WORLD_COPY")?);
    ensure!(!root.join("plans").exists(), "{}: use a scratch copy without plans/", root.display());
    let key = std::env::var("OPENROUTER_API_KEY")?;
    let model = std::env::var("LUDIUS_PLANNER_MODEL").ok();
    let (llm, decider) = (LlmClient::new(&key, model.as_deref())?, DecisionsClient::new(&key, None, None)?);
    let world = World::new(&root);
    let n = world.narrative()?;
    let (people, all) = (n.people_names(), templates()?);
    let personas = ludius::nightly::worker::personas()?;
    // `--ask DATE...`: first have the managers write fresh requests for these days, as the nightly planner does.
    let dates: Vec<chrono::NaiveDate> = std::env::args().skip_while(|a| a != "--ask").skip(1).map(|d| d.parse()).collect::<std::result::Result<_, _>>()?;
    let boss = requests::manager_of(&n, &personas[0].user).map_err(anyhow::Error::msg)?;
    for d in &dates {
        let day = requests::ensure(
            &mut |u| llm.json::<requests::Asks>(requests::SYSTEM, u, 0.8, 2), &mut |s, o| decider.decide(s, o, false, None), &|_, _, _, _, _, _, _| true,
            &world, &n, &Default::default(), &personas, &all, &ludius::policy::Policy::default(), *d, &boss, &personas.iter().map(|p| (p.user.clone(), Some(vec![]))).collect(),
        )?;
        println!("{d}: {} sent; {}", day.requests.len(), day.rejects.join(" | "));
    }
    let (mut ok, mut total) = (0, 0);
    for day in requests::days(&root)? {
        for r in day.requests.iter().filter(|r| r.status.as_deref() == Some("sent")) {
            let Some(persona) = personas.iter().find(|p| p.user == r.to) else { continue };
            let boss = requests::manager_of(&n, &r.to).map_err(anyhow::Error::msg)?;
            let role = role_templates(&all, persona);
            let mail = Message { sender: format!("{}@{}", r.manager, ludius::mail::domain()), subject: r.subject.clone(), body: r.body.clone(), msgid: r.msgid.clone(), cls: "IPM.Note".into(), ..Default::default() };
            ludius::persona::record(&root, &r.to, ludius::persona::Event::Observed {
                request: r.msgid.clone(), manager: r.manager.clone(), subject: r.subject.clone(), task: r.task.clone(), at: format!("{}T00:00", day.date), due: None, priority: Default::default(),
            })?;
            let (mut items, notes) = requests::candidates(&mut |u| llm.json::<Item>(MAP_SYSTEM, u, 0.7, 1), &mut |s, o| decider.decide(s, o, false, None), &world, persona, &boss, &[mail], &role, day.date.parse()?, &people)?;
            total += 1;
            let raw = items.first().and_then(|i| i.params.get("to").cloned()).unwrap_or_default();
            fill_recipient_names(&mut items, &people);
            let verdict = match items.first() {
                None => notes.join("; "),
                Some(it) => match requests::planned(it, &all, &root) {
                    Some(why) => why,
                    None if it.params.get("to_name").is_some_and(String::is_empty) => "unknown recipient".into(),
                    None => {
                        ok += 1;
                        "ok".into()
                    }
                },
            };
            println!("{} {} asked {} -> {} to={raw:?}: {verdict}", day.date, r.to, r.task, items.first().map_or("-", |i| i.template.as_str()));
        }
    }
    println!("{ok}/{total} mapped");
    Ok(())
}
