//! Visual fallback via OpenRouter `/api/v1/decisions` `box` localization (replaces local ONNX + PaddleOCR).
//!
//! When a foreground window has `no_tree` (canvas or custom-drawn controls, never elevated/unresponsive),
//! crops the screenshot to the window bounds (padded to at least 480x320, downscaled to <=1280px), asks a
//! `box`-capable Decisions model (default `typesafe/jev-1.16`) for presence + bounding box, and synthesizes
//! a normal `framework_id = "visual"` element in guest physical pixels if presence and confidence pass.
use std::io::Cursor;

use anyhow::{Context, Result, bail};
use jpeg_encoder::{ColorType, Encoder};
use ludius_proto::v1::{Element, Rect, Snapshot, Window, window::Kind};

use crate::decisions::{BoxLocation, BoxLocator, DecisionsClient, default_visual_model};
use crate::tasks::{Subgoal, Task};

/// Build a Decisions `box` visual fallback locator from `LUDIUS_VISUAL`.
/// Unset or `"0"` disables it; `"1"`, `"decisions"`, or `"box"` uses `LUDIUS_VISUAL_MODEL` (default `typesafe/jev-1.16`);
/// any other non-URL string is treated as a model slug. Legacy HTTP OCR agent URLs are refused clearly.
pub fn from_env(api_key: &str) -> Result<Option<Box<dyn BoxLocator>>> {
    let raw = std::env::var("LUDIUS_VISUAL").unwrap_or_default();
    let v = raw.trim();
    if v.is_empty() || v == "0" || v.eq_ignore_ascii_case("false") {
        return Ok(None);
    }
    if v.starts_with("http://") || v.starts_with("https://") {
        bail!("LUDIUS_VISUAL={v:?}: local OCR server URLs are replaced by Decisions `box` localization; set LUDIUS_VISUAL=decisions (or a box-capable model slug like typesafe/jev-1.16)");
    }
    let model = if matches!(v, "1" | "true" | "decisions" | "box") { default_visual_model() } else { v.to_string() };
    Ok(Some(Box::new(DecisionsClient::new(api_key, Some(model), None)?)))
}

/// Minimum presence probability (`noul`) before trusting a localized box (observation honesty: below is unknown).
pub const MIN_PRESENT: f64 = 0.65;
/// Minimum box confidence before trusting a localized box.
pub const MIN_CONFIDENCE: f64 = 0.45;
/// Maximum width or height accepted by TypeSafe Jev `box` localization.
pub const MAX_SIDE: u32 = 1280;
/// Minimum padded crop dimensions so small dialogs satisfy image dimension bounds with fine 0.01 grid precision.
pub const MIN_CROP_W: i32 = 480;
pub const MIN_CROP_H: i32 = 320;
const CROP_PAD: i32 = 20;
const JPEG_QUALITY: u8 = 85;

/// A cropped and resized screenshot ready for `BoxLocator`, with its mapping back to guest physical pixels.
#[derive(Debug, Clone)]
pub struct PreparedImage {
    pub origin_x: i32,
    pub origin_y: i32,
    pub crop_w: i32,
    pub crop_h: i32,
    pub sent_w: u32,
    pub sent_h: u32,
    pub bytes: Vec<u8>,
}

/// Outcome of one visual localization fallback attempt (logged to ground truth).
#[derive(Debug, Clone)]
pub struct FallbackResult {
    pub accepted: bool,
    pub location: BoxLocation,
    pub rect: Rect,
    pub crop: Rect,
    pub element: Option<Element>,
}

fn decode_png_rgb(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut dec = png::Decoder::new(Cursor::new(png_bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().context("decode screenshot PNG")?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).context("read screenshot PNG frame")?;
    let raw = &buf[..info.buffer_size()];
    let (w, h) = (info.width, info.height);
    let rgb = match info.color_type {
        png::ColorType::Rgb => raw.to_vec(),
        png::ColorType::Rgba => raw.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect(),
        png::ColorType::Grayscale => raw.iter().flat_map(|&g| [g, g, g]).collect(),
        png::ColorType::GrayscaleAlpha => raw.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0]]).collect(),
        other => bail!("unsupported PNG color type {other:?}"),
    };
    Ok((w, h, rgb))
}

fn crop_rect(screen_w: i32, screen_h: i32, bounds: Option<Rect>) -> (i32, i32, i32, i32) {
    let Some(b) = bounds.filter(|b| b.width > 0 && b.height > 0) else {
        return (0, 0, screen_w, screen_h);
    };
    let cx = b.x + b.width / 2;
    let cy = b.y + b.height / 2;
    let w = (b.width + CROP_PAD * 2).max(MIN_CROP_W).min(screen_w);
    let h = (b.height + CROP_PAD * 2).max(MIN_CROP_H).min(screen_h);
    let x = (cx - w / 2).clamp(0, (screen_w - w).max(0));
    let y = (cy - h / 2).clamp(0, (screen_h - h).max(0));
    (x, y, w, h)
}

fn crop_and_scale(rgb: &[u8], src_w: u32, ox: u32, oy: u32, cw: u32, ch: u32) -> (u32, u32, Vec<u8>) {
    let (dw, dh) = if cw > MAX_SIDE || ch > MAX_SIDE {
        let scale = (MAX_SIDE as f64 / cw as f64).min(MAX_SIDE as f64 / ch as f64);
        (((cw as f64 * scale).round() as u32).max(1), ((ch as f64 * scale).round() as u32).max(1))
    } else {
        (cw, ch)
    };
    let mut out = vec![0u8; (dw * dh * 3) as usize];
    for y in 0..dh {
        let sy = oy + (y * ch) / dh;
        for x in 0..dw {
            let sx = ox + (x * cw) / dw;
            let si = ((sy * src_w + sx) * 3) as usize;
            let di = ((y * dw + x) * 3) as usize;
            out[di..di + 3].copy_from_slice(&rgb[si..si + 3]);
        }
    }
    (dw, dh, out)
}

/// Crop a PNG screenshot to an optional window bounds (padded to >=480x320) and scale to <=1280px JPEG.
pub fn prepare_image(png_bytes: &[u8], window_bounds: Option<Rect>) -> Result<PreparedImage> {
    let (sw, sh, rgb) = decode_png_rgb(png_bytes)?;
    let (ox, oy, cw, ch) = crop_rect(sw as i32, sh as i32, window_bounds);
    let (dw, dh, scaled) = crop_and_scale(&rgb, sw, ox as u32, oy as u32, cw as u32, ch as u32);
    let mut bytes = Vec::new();
    Encoder::new(&mut bytes, JPEG_QUALITY).encode(&scaled, dw as u16, dh as u16, ColorType::Rgb).context("encode visual JPEG")?;
    Ok(PreparedImage { origin_x: ox, origin_y: oy, crop_w: cw, crop_h: ch, sent_w: dw, sent_h: dh, bytes })
}

/// True when `w` is a custom-drawn/canvas foreground window eligible for visual `box` fallback
/// (never elevated UAC or hung/unresponsive windows).
pub fn fallback_eligible(w: &Window) -> bool {
    w.no_tree && !w.elevated_unreadable && !w.unresponsive
}

/// Run one visual `box` localization attempt for a `no_tree` foreground window.
/// Returns `FallbackResult` with `element: Some(...)` only when both `present` and `confidence` pass.
pub fn locate_for_subgoal(locator: &dyn BoxLocator, snap: &Snapshot, fg_idx: usize, screenshot_png: &[u8], task: &Task, sg: &Subgoal) -> Result<FallbackResult> {
    let fg = &snap.windows[fg_idx];
    let prep = prepare_image(screenshot_png, fg.bounds)?;
    let goal = task.fmt(&sg.goal).unwrap_or_else(|_| sg.goal.clone());
    let ctx = if task.inst.context.is_empty() {
        format!("Window: {} ({})", fg.title, fg.process_name)
    } else {
        format!("Window: {} ({}). Task: {}", fg.title, fg.process_name, task.inst.context)
    };
    let present_q = format!("Is the UI control needed to accomplish this goal visible in the screenshot? Goal: {goal}");
    let locate_q = format!("Locate the single UI control to interact with to accomplish this goal: {goal}");
    let loc = locator.locate(&prep.bytes, &present_q, &locate_q, Some(&ctx))?;
    let rect = loc.to_rect(prep.origin_x, prep.origin_y, prep.crop_w, prep.crop_h);
    let crop = Rect { x: prep.origin_x, y: prep.origin_y, width: prep.crop_w, height: prep.crop_h };
    let accepted = loc.present >= MIN_PRESENT && loc.confidence >= MIN_CONFIDENCE && rect.width > 0 && rect.height > 0;
    let element = accepted.then(|| {
        let next_id = snap.elements.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        let editable = sg.text.as_deref().is_some_and(|t| !t.is_empty());
        let label: String = goal.chars().take(80).collect();
        Element {
            id: next_id,
            key: format!("visual-box-{next_id}"),
            role: if editable { "edit" } else { "button" }.into(),
            name: label,
            enabled: true,
            bounds: Some(rect),
            actions: vec![if editable { "value" } else { "invoke" }.into()],
            framework_id: "visual".into(),
            window: fg_idx as u32,
            ..Default::default()
        }
    });
    Ok(FallbackResult { accepted, location: loc, rect, crop, element })
}

/// Apply a visual fallback element to a snapshot clone, clearing `no_tree` on the foreground window
/// so the normal `view -> build_options -> Policy -> Decider -> act` pipeline handles it identically.
pub fn attach_element(snap: &Snapshot, fg_idx: usize, el: Element) -> Snapshot {
    let mut out = snap.clone();
    if let Some(w) = out.windows.get_mut(fg_idx)
        && w.kind() == Kind::Foreground
    {
        w.no_tree = false;
    }
    out.elements.push(el);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    struct StubLocator(BoxLocation);
    impl BoxLocator for StubLocator {
        fn locate(&self, image: &[u8], _: &str, _: &str, _: Option<&str>) -> Result<BoxLocation> {
            assert!(image.starts_with(&[0xFF, 0xD8]), "expected JPEG bytes");
            Ok(self.0.clone())
        }
    }

    #[test]
    fn prepares_ledger_and_1080p_crops_within_bounds() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let ledger = std::fs::read(fixtures.join("ledger-drawn/client.png")).unwrap();
        let p = prepare_image(&ledger, None).unwrap();
        assert_eq!((p.origin_x, p.origin_y, p.crop_w, p.crop_h), (0, 0, 780, 610));
        assert_eq!((p.sent_w, p.sent_h), (780, 610));

        let desktop = std::fs::read(fixtures.join("desktop/screen.png")).unwrap();
        let full = prepare_image(&desktop, None).unwrap();
        assert_eq!((full.origin_x, full.origin_y, full.crop_w, full.crop_h), (0, 0, 1920, 1080));
        assert!(full.sent_w <= MAX_SIDE && full.sent_h <= MAX_SIDE);

        // Small dialog (366x141) gets padded to >=480x320 while preserving exact mapping back to 1920x1080
        let dialog = prepare_image(&desktop, Some(Rect { x: 769, y: 418, width: 366, height: 141 })).unwrap();
        assert_eq!((dialog.crop_w, dialog.crop_h), (480, 320));
        assert!(dialog.origin_x >= 0 && dialog.origin_x + dialog.crop_w <= 1920);
        assert!(dialog.origin_y >= 0 && dialog.origin_y + dialog.crop_h <= 1080);
    }

    #[test]
    fn fallback_gates_on_presence_and_confidence_and_never_touches_elevated() {
        assert!(fallback_eligible(&Window { no_tree: true, ..Default::default() }));
        assert!(!fallback_eligible(&Window { no_tree: true, elevated_unreadable: true, ..Default::default() }));
        assert!(!fallback_eligible(&Window { no_tree: true, unresponsive: true, ..Default::default() }));

        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let ledger = std::fs::read(fixtures.join("ledger-drawn/client.png")).unwrap();
        let snap = Snapshot {
            screen_width: 780,
            screen_height: 610,
            windows: vec![Window { title: "Ledger".into(), process_name: "Ledger.exe".into(), kind: Kind::Foreground as i32, no_tree: true, bounds: Some(Rect { x: 0, y: 0, width: 780, height: 610 }), ..Default::default() }],
            ..Default::default()
        };
        let tpl = crate::tasks::load_template(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/templates/notepad_write_note.yaml")).unwrap();
        let inst = crate::tasks::TaskInstance { template: tpl.task.clone(), params: tpl.example.clone(), variant: Some(0), ..Default::default() };
        use rand::SeedableRng;
        let task = Task::new(tpl, inst, &mut rand::rngs::StdRng::seed_from_u64(0)).unwrap();
        let sg: Subgoal = serde_json::from_value(serde_json::json!({"goal": "Click the blue Save button"})).unwrap();

        let good = StubLocator(BoxLocation { present: 0.99, left: 0.72, top: 0.91, right: 0.85, bottom: 0.96, confidence: 0.97, ..Default::default() });
        let res = locate_for_subgoal(&good, &snap, 0, &ledger, &task, &sg).unwrap();
        assert!(res.accepted);
        let el = res.element.unwrap();
        assert_eq!(el.framework_id, "visual");
        assert_eq!(el.role, "button");
        let attached = attach_element(&snap, 0, el);
        assert!(!attached.windows[0].no_tree);
        assert_eq!(attached.elements.len(), 1);

        // Low confidence or absent -> unknown (None), never a blind click
        let unsure = StubLocator(BoxLocation { present: 0.99, left: 0.72, top: 0.91, right: 0.85, bottom: 0.96, confidence: 0.27, ..Default::default() });
        assert!(!locate_for_subgoal(&unsure, &snap, 0, &ledger, &task, &sg).unwrap().accepted);
        let absent = StubLocator(BoxLocation { present: 0.05, left: 0.1, top: 0.1, right: 0.2, bottom: 0.2, confidence: 0.90, ..Default::default() });
        assert!(!locate_for_subgoal(&absent, &snap, 0, &ledger, &task, &sg).unwrap().accepted);
    }
}
