//! Live benchmark of Ludius's pure-Rust `visual::prepare_image` + `DecisionsClient::locate` (`box`)
//! against `fixtures/ledger-drawn/client.png` and real 1920x1080 Windows screenshots in `fixtures/`.
//!
//! Run:
//!   OPENROUTER_KEY_FILE=/path/to/key cargo run --example bench_visual_box -- [typesafe/jev-1.16]
use anyhow::{Context, Result, bail};
use ludius::decisions::{DecisionsClient, default_visual_model};
use ludius::paths::root;
use ludius::visual::{MIN_CONFIDENCE, MIN_PRESENT, prepare_image};
use ludius_proto::v1::Rect;
use serde_json::Value;

fn api_key() -> Result<String> {
    if let Ok(k) = std::env::var("OPENROUTER_API_KEY")
        && !k.trim().is_empty()
    {
        return Ok(k.trim().to_string());
    }
    if let Ok(f) = std::env::var("OPENROUTER_KEY_FILE")
        && !f.trim().is_empty()
    {
        return Ok(std::fs::read_to_string(&f).with_context(|| f)?.trim().to_string());
    }
    bail!("set OPENROUTER_API_KEY or OPENROUTER_KEY_FILE");
}

struct Target {
    name: &'static str,
    image: &'static str,
    crop: Option<Rect>,
    gt: Option<Rect>,
    present_q: &'static str,
    locate_q: &'static str,
}

fn fg_bounds(fixture: &str) -> Rect {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(root().join("fixtures").join(fixture).join("snapshot.json")).unwrap()).unwrap();
    let fg = v["windows"].as_array().unwrap().iter().find(|w| w["kind"] == "FOREGROUND").unwrap();
    let b = &fg["bounds"];
    Rect { x: b["x"].as_i64().unwrap_or(0) as i32, y: b["y"].as_i64().unwrap_or(0) as i32, width: b["width"].as_i64().unwrap_or(0) as i32, height: b["height"].as_i64().unwrap_or(0) as i32 }
}

fn uia_rect(fixture: &str, role: &str, exact_or_prefix: &str) -> Rect {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(root().join("fixtures").join(fixture).join("snapshot.json")).unwrap()).unwrap();
    let el = v["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["role"] == role && e["name"].as_str().unwrap_or("").starts_with(exact_or_prefix))
        .unwrap_or_else(|| panic!("missing {fixture} {role} {exact_or_prefix}"));
    let b = &el["bounds"];
    Rect { x: b["x"].as_i64().unwrap_or(0) as i32, y: b["y"].as_i64().unwrap_or(0) as i32, width: b["width"].as_i64().unwrap_or(0) as i32, height: b["height"].as_i64().unwrap_or(0) as i32 }
}

fn main() -> Result<()> {
    let key = api_key()?;
    let model = std::env::args().nth(1).unwrap_or_else(default_visual_model);
    let client = DecisionsClient::new(&key, Some(model.clone()), None)?;
    let fx = root().join("fixtures");

    let targets = vec![
        // Dark-themed custom-drawn GDI app (Ledger.cs, 780x610)
        Target { name: "ledger: Save button", image: "ledger-drawn/client.png", crop: None, gt: Some(Rect { x: 560, y: 560, width: 90, height: 30 }), present_q: "Is there a blue Save button visible?", locate_q: "Locate the blue Save button." },
        Target { name: "ledger: Scissors icon (30x30)", image: "ledger-drawn/client.png", crop: None, gt: Some(Rect { x: 156, y: 10, width: 30, height: 30 }), present_q: "Is there a scissors icon in the top toolbar?", locate_q: "Locate the scissors icon in the top toolbar." },
        Target { name: "ledger: Filter funnel (30x30)", image: "ledger-drawn/client.png", crop: None, gt: Some(Rect { x: 372, y: 10, width: 30, height: 30 }), present_q: "Is there a filter funnel icon in the top toolbar?", locate_q: "Locate the filter funnel icon in the top toolbar." },
        Target { name: "ledger: Row 'Invoice 4170'", image: "ledger-drawn/client.png", crop: None, gt: Some(Rect { x: 12, y: 268, width: 748, height: 19 }), present_q: "Is there a table row for 'Invoice 4170'?", locate_q: "Locate the table row containing 'Invoice 4170'." },
        Target { name: "ledger: Row 'Invoice 4261'", image: "ledger-drawn/client.png", crop: None, gt: Some(Rect { x: 12, y: 515, width: 748, height: 19 }), present_q: "Is there a table row for 'Invoice 4261'?", locate_q: "Locate the table row containing 'Invoice 4261'." },
        Target { name: "ledger: NEGATIVE (Delete btn)", image: "ledger-drawn/client.png", crop: None, gt: None, present_q: "Is there a red Delete button visible?", locate_q: "Locate the red Delete button." },
        // Real 1920x1080 Windows screens (full screen & window-cropped)
        Target { name: "desktop: Start button", image: "desktop/screen.png", crop: None, gt: Some(uia_rect("desktop", "button", "Start")), present_q: "Is the Windows Start button visible?", locate_q: "Locate the Windows Start button on the bottom-left taskbar." },
        Target { name: "start-menu: Search box", image: "start-menu/screen.png", crop: None, gt: Some(uia_rect("start-menu", "edit", "Search box")), present_q: "Is the taskbar search box visible?", locate_q: "Locate the 'Type here to search' input box on the taskbar." },
        Target { name: "notepad-empty: Text Editor", image: "notepad-empty/screen.png", crop: Some(fg_bounds("notepad-empty")), gt: Some(uia_rect("notepad-empty", "document", "Text Editor")), present_q: "Is the Notepad text editor area visible?", locate_q: "Locate the white text editing area inside Notepad." },
        Target { name: "notepad-save-as: File name", image: "notepad-save-as/screen.png", crop: Some(fg_bounds("notepad-save-as")), gt: Some(uia_rect("notepad-save-as", "edit", "File name:")), present_q: "Is the 'File name:' edit box visible in Save As?", locate_q: "Locate the 'File name:' text input field in the Save As dialog." },
        Target { name: "notepad-unsaved: Save (crop)", image: "notepad-unsaved-prompt/screen.png", crop: Some(fg_bounds("notepad-unsaved-prompt")), gt: Some(uia_rect("notepad-unsaved-prompt", "button", "Save")), present_q: "Is the Save button visible in the dialog?", locate_q: "Locate the 'Save' button in the dialog." },
        Target { name: "notepad-unsaved: Don't Save", image: "notepad-unsaved-prompt/screen.png", crop: Some(fg_bounds("notepad-unsaved-prompt")), gt: Some(uia_rect("notepad-unsaved-prompt", "button", "Don't Save")), present_q: "Is the 'Don't Save' button visible in the dialog?", locate_q: "Locate the 'Don't Save' button in the dialog." },
    ];

    eprintln!("=== Rust visual::prepare_image + Decisions box ({model}) ===");
    let (mut hits, mut total, mut lat_sum, mut cost_sum) = (0usize, 0usize, 0u64, 0.0f64);
    for t in &targets {
        let png = std::fs::read(fx.join(t.image))?;
        let prep = prepare_image(&png, t.crop)?;
        let loc = client.locate(&prep.bytes, t.present_q, t.locate_q, None)?;
        let r = loc.to_rect(prep.origin_x, prep.origin_y, prep.crop_w, prep.crop_h);
        let (cx, cy) = (r.x + r.width / 2, r.y + r.height / 2);
        let accepted = loc.present >= MIN_PRESENT && loc.confidence >= MIN_CONFIDENCE;
        lat_sum += loc.latency_ms;
        cost_sum += loc.cost.unwrap_or(0.0);
        total += 1;
        let ok = match t.gt {
            None => !accepted,
            Some(gt) => {
                let inside = cx >= gt.x && cx <= gt.x + gt.width && cy >= gt.y && cy <= gt.y + gt.height;
                inside && accepted
            }
        };
        if ok { hits += 1; }
        eprintln!(
            "  {:30} ok={:<5} acc={:<5} pres={:.2} conf={:.2} {:4}ms ${:.6} sent={}x{} pred=({cx},{cy})",
            t.name, ok, accepted, loc.present, loc.confidence, loc.latency_ms, loc.cost.unwrap_or(0.0), prep.sent_w, prep.sent_h
        );
    }
    eprintln!("SUMMARY ({model}): {hits}/{total} passed, avg_lat={}ms, total_cost=${cost_sum:.6}", lat_sum / total as u64);
    Ok(())
}
