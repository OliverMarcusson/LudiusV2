//! Persona portraits and company logos through OpenRouter's image API. The models, prompts and response checks live
//! only here: `ludius company ...` (blocking `generate`) and the console's on-demand endpoints (its own async HTTP)
//! build their requests and check the answers with the same functions.
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use serde_json::{Value, json};

use crate::calls;

pub const ENDPOINT: &str = "https://openrouter.ai/api/v1/images";
pub const PORTRAIT_MODEL: &str = "qwen/qwen-image-2.1-turbo";
pub const LOGO_MODEL: &str = "openai/gpt-image-2.6-flare";
const MAX_BYTES: usize = 16 << 20;
/// The largest response body read: a MAX_BYTES image as base64 (4/3) plus JSON, so a runaway body is cut off unread.
pub const MAX_BODY: usize = MAX_BYTES * 3 / 2;

pub fn portrait_payload(name: &str, role: &str, department: &str, company: &str, city: &str) -> Value {
    let prompt = format!(
        "Create a realistic staff-directory portrait of one fictional adult employee: {name}, {role}, {department}, at {company} in {city}. \
         Head and shoulders, looking at the camera, natural expression, ordinary work clothing appropriate to the role, soft daylight, plain muted grey office background. \
         Square crop, face clearly visible. Candid corporate directory photography, realistic skin texture. No text, lettering, logo, watermark or collage. \
         This is an invented character, not a real person.",
    );
    json!({ "model": PORTRAIT_MODEL, "prompt": prompt, "n": 1, "aspect_ratio": "1:1", "resolution": "1K" })
}

pub fn logo_payload(company: &str, city: &str, summary: &str) -> Value {
    let summary: String = summary.chars().take(400).collect();
    let prompt = format!(
        "Design a logo emblem for {company}, a fictional company in {city}. About the company: {summary} \
         A single simple, memorable symbol that hints at what the company makes. Flat vector style, two or three solid colours of medium brightness so it reads on both dark and light backgrounds, clean geometric shapes, centred with generous margin. \
         Transparent background: no backdrop, frame, badge, shadow or mockup. No text, letters or numbers.",
    );
    json!({ "model": LOGO_MODEL, "prompt": prompt, "n": 1, "aspect_ratio": "1:1", "background": "transparent", "quality": "medium" })
}

pub fn mime(b: &[u8]) -> &'static str {
    if b.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) {
        "image/png"
    } else if b.starts_with(&[255, 216, 255]) {
        "image/jpeg"
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

/// An existing, non-empty image file; `png_only` for the logo (transparency).
pub fn is_image(path: &Path, png_only: bool) -> bool {
    use std::io::Read;
    let mut head = [0u8; 12];
    let Ok(n) = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)) else { return false };
    let m = mime(&head[..n]);
    m != "application/octet-stream" && (!png_only || m == "image/png")
}

/// The image bytes out of an images-API response, checked: a known format (PNG for `png_only`) and a sane size.
pub fn extract(body: &Value, png_only: bool) -> Result<Vec<u8>, String> {
    let Some(encoded) = body["data"][0]["b64_json"].as_str() else { return Err("OpenRouter returned no image.".into()) };
    let img = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|_| "OpenRouter returned an undecodable image.".to_string())?;
    let m = mime(&img);
    if img.len() > MAX_BYTES || m == "application/octet-stream" || (png_only && m != "image/png") {
        return Err("OpenRouter returned an unsupported image.".into());
    }
    Ok(img)
}

pub fn client() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder().timeout(Duration::from_secs(300)).redirect(reqwest::redirect::Policy::none()).build()?)
}

/// One image: each request counted as "image" (cap `LUDIUS_CAP_IMAGE`); two attempts at most, the second only after a network error, 429 or 5xx.
pub fn generate(http: &reqwest::blocking::Client, key: &str, payload: &Value, png_only: bool) -> Result<Vec<u8>> {
    ensure_key(key)?;
    let mut last = anyhow!("no attempt");
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(2));
        }
        calls::count("image")?;
        let res = match http.post(ENDPOINT).bearer_auth(key).json(payload).send() {
            Ok(r) => r,
            Err(e) => {
                last = anyhow!("OpenRouter image request failed: {}", e.without_url());
                continue;
            }
        };
        let status = res.status();
        if status.as_u16() == 429 || status.is_server_error() {
            last = anyhow!("OpenRouter image generation failed (HTTP {}).", status.as_u16());
            continue;
        }
        if !status.is_success() {
            bail!("OpenRouter image generation failed (HTTP {}).", status.as_u16());
        }
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(res, MAX_BODY as u64 + 1), &mut raw)
            .map_err(|_| anyhow!("OpenRouter returned an unreadable response."))?;
        if raw.len() > MAX_BODY {
            bail!("OpenRouter returned an oversized response.");
        }
        let body: Value = serde_json::from_slice(&raw).map_err(|_| anyhow!("OpenRouter returned an unreadable response."))?;
        return extract(&body, png_only).map_err(|e| anyhow!(e));
    }
    Err(last)
}

fn ensure_key(key: &str) -> Result<()> {
    if key.trim().is_empty() {
        bail!("OPENROUTER_API_KEY is not set");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = &[137, 80, 78, 71, 13, 10, 26, 10, 0, 0];

    fn body(bytes: &[u8]) -> Value {
        json!({ "data": [{ "b64_json": base64::engine::general_purpose::STANDARD.encode(bytes) }] })
    }

    #[test]
    fn extract_accepts_only_known_images() {
        assert_eq!(extract(&body(PNG), true).unwrap(), PNG);
        assert_eq!(extract(&body(&[255, 216, 255, 0]), false).unwrap(), [255, 216, 255, 0]);
        assert!(extract(&body(&[255, 216, 255, 0]), true).is_err(), "logo is PNG only");
        assert!(extract(&body(b"<html>"), false).is_err());
        assert!(extract(&json!({ "data": [] }), false).is_err());
        assert!(extract(&json!({ "data": [{ "b64_json": "!!" }] }), false).is_err());
    }

    #[test]
    fn prompts_carry_the_company() {
        let p = portrait_payload("Anna Berg", "Clerk", "Sales", "Nordlys AB", "Umeå");
        assert!(p["prompt"].as_str().unwrap().contains("Anna Berg, Clerk, Sales, at Nordlys AB in Umeå"));
        assert_eq!(p["model"], PORTRAIT_MODEL);
        let l = logo_payload("Nordlys AB", "Umeå", &"x".repeat(900));
        assert_eq!(l["background"], "transparent");
        assert!(l["prompt"].as_str().unwrap().len() < 1200, "summary is cut");
    }

    #[test]
    fn image_files_are_sniffed() {
        let dir = std::env::temp_dir().join(format!("ludius-images-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.logo"), PNG).unwrap();
        std::fs::write(dir.join("b.image"), [255, 216, 255, 1]).unwrap();
        std::fs::write(dir.join("c.image"), b"").unwrap();
        assert!(is_image(&dir.join("a.logo"), true) && is_image(&dir.join("b.image"), false));
        assert!(!is_image(&dir.join("b.image"), true) && !is_image(&dir.join("c.image"), false) && !is_image(&dir.join("none"), false));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
