//! Read-only text evidence from a single capture. No downloads or project settings.
use super::models::{Bundle, Graph};
use super::{frame::Rect, targeting::OcrLabel};
use image::RgbaImage;
use ocrs::{ImageSource, OcrEngine, OcrEngineParams, TextItem};
use serde::Deserialize;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(8);
const MAX_MODEL: u64 = 64 * 1024 * 1024;
const TOO_LARGE: &str = "The OCR input exceeds the size limit.";

#[derive(Deserialize)]
struct Settings {
    detection_model: PathBuf,
    detection_sha256: String,
    recognition_model: PathBuf,
    recognition_sha256: String,
    license: Option<String>,
}

fn read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let meta = path.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > limit {
        return Err(TOO_LARGE.into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .and_then(|f| f.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(TOO_LARGE.into());
    }
    Ok(bytes)
}

fn settings() -> Result<Settings, String> {
    let path = crate::config::global_config_path().ok_or("No global config directory.")?;
    let bytes = read(&path, 1024 * 1024)?;
    let config: toml::Value =
        toml::from_str(std::str::from_utf8(&bytes).map_err(|_| "Invalid config encoding.")?)
            .map_err(|_| "Invalid global config.")?;
    config
        .get("desktop")
        .and_then(|d| d.get("ocr"))
        .cloned()
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| {
            "Configure both local models and SHA-256 pins in global [desktop.ocr].".into()
        })
}

pub(super) fn bundle() -> Result<Bundle<2>, String> {
    let cfg = settings()?;
    Ok(Bundle {
        name: "ocr",
        license: cfg.license,
        graphs: [
            Graph::new(&cfg.detection_model, None, MAX_MODEL, &cfg.detection_sha256)?,
            Graph::new(
                &cfg.recognition_model,
                None,
                MAX_MODEL,
                &cfg.recognition_sha256,
            )?,
        ],
    })
}

fn model(bytes: Vec<u8>) -> Result<rten::Model, String> {
    rten::Model::load(bytes).map_err(|_| "Invalid RTen OCR model.".into())
}

fn absolute(
    [top, left, bottom, right]: [i32; 4],
    size: (u32, u32),
    origin: (i32, i32),
) -> Option<Rect> {
    let left = left.max(0);
    let top = top.max(0);
    let right = right.min(size.0 as i32);
    let bottom = bottom.min(size.1 as i32);
    if right <= left || bottom <= top {
        return None;
    }
    origin.0.checked_add(right)?;
    origin.1.checked_add(bottom)?;
    Some(Rect {
        x: origin.0.checked_add(left)?,
        y: origin.1.checked_add(top)?,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    })
}

fn check(start: Instant) -> Result<(), String> {
    if super::cancelled() {
        Err("Stopped.".into())
    } else if start.elapsed() >= TIMEOUT {
        Err("Local OCR timed out.".into())
    } else {
        Ok(())
    }
}

fn recognize(
    image: &RgbaImage,
    origin: (i32, i32),
    start: Instant,
) -> Result<Vec<OcrLabel>, String> {
    let [detection, recognition] = bundle()?.load(|| check(start))?;
    let detection = model(detection)?;
    check(start)?;
    let recognition = model(recognition)?;
    let engine = OcrEngine::new(OcrEngineParams {
        detection_model: Some(detection),
        recognition_model: Some(recognition),
        ..Default::default()
    })
    .map_err(|e| e.to_string())?;
    check(start)?;
    let source =
        ImageSource::from_bytes(image.as_raw(), image.dimensions()).map_err(|e| e.to_string())?;
    let input = engine.prepare_input(source).map_err(|e| e.to_string())?;
    let words = engine.detect_words(&input).map_err(|e| e.to_string())?;
    check(start)?;
    if words.len() > 1024 {
        return Err(TOO_LARGE.into());
    }
    let lines = engine.find_text_lines(&input, &words);
    let mut labels = Vec::new();
    for batch in lines.chunks(8) {
        check(start)?;
        let results = engine
            .recognize_text(&input, batch)
            .map_err(|e| e.to_string())?;
        for line in results.into_iter().flatten() {
            let text = line.to_string();
            if text.len() > 4096 {
                return Err(TOO_LARGE.into());
            }
            let rect = absolute(line.bounding_rect().tlbr(), image.dimensions(), origin)
                .ok_or("Invalid OCR coordinates.")?;
            labels.push(OcrLabel { text, rect });
            // Keep whole-line matches, but locate each word of a multi-word
            // line at its own bounds. Repeated words must remain ambiguous.
            if line.words().nth(1).is_some() {
                for word in line.words() {
                    let rect = absolute(word.bounding_rect().tlbr(), image.dimensions(), origin)
                        .ok_or("Invalid OCR coordinates.")?;
                    labels.push(OcrLabel {
                        text: word.to_string(),
                        rect,
                    });
                }
            }
            if labels.len() > 2048 {
                return Err(TOO_LARGE.into());
            }
        }
    }
    Ok(labels)
}

pub fn exact(labels: &[OcrLabel], name: &str) -> Result<Rect, &'static str> {
    let mut found = labels.iter().filter(|l| l.text.eq_ignore_ascii_case(name));
    let label = found.next().ok_or("No exact text match.")?;
    if found.next().is_some() {
        return Err("Ambiguous text match.");
    }
    Ok(label.rect)
}

pub fn labels(image: &RgbaImage, origin: (i32, i32)) -> Result<Vec<OcrLabel>, String> {
    let start = Instant::now();
    check(start)?;
    let (w, h) = image.dimensions();
    if w == 0
        || h == 0
        || w.max(h) > 8192
        || u64::from(w) * u64::from(h) > 4_000_000
        || image.as_raw().len() != (w * h * 4) as usize
    {
        return Err(TOO_LARGE.into());
    }
    // RTen calls cannot be interrupted. Bound the caller's wait and never pile up
    // inference jobs if a cancelled or timed-out call is still finishing.
    static WORKER: Mutex<()> = Mutex::new(());
    let (tx, rx) = mpsc::channel();
    let image = image.clone();
    std::thread::Builder::new()
        .name("assist-ocr".into())
        .spawn(move || {
            let result = match WORKER.try_lock() {
                Ok(_guard) => recognize(&image, origin, start),
                Err(_) => Err("Local OCR is unavailable or busy.".into()),
            };
            let _ = tx.send(result);
        })
        .map_err(|e| e.to_string())?;
    loop {
        check(start)?;
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(result) => {
                check(start)?;
                return result;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("Local OCR failed.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn clips_before_translating_to_desktop() {
        assert_eq!(
            absolute([4, -2, 12, 30], (20, 10), (-80, 2)),
            Some(Rect {
                x: -80,
                y: 6,
                width: 20,
                height: 6
            })
        );
        assert_eq!(absolute([0, 2, 3, 4], (8, 8), (-9, -5)).unwrap().x, -7);
        assert!(absolute([0, 8, 1, 9], (8, 8), (0, 0)).is_none());
        assert!(absolute([0, 1, 1, 2], (8, 8), (i32::MAX, 0)).is_none());
    }

    #[test]
    fn checks_pin_before_parsing_model() {
        let model = |path: &Path, pin: &str| {
            Graph::new(path, None, MAX_MODEL, pin)?
                .source_bytes()
                .and_then(model)
        };
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        assert!(model(Path::new("relative.rten"), "").is_err());
        assert!(model(&path, "").is_err());
        assert_eq!(
            model(&path, &"00".repeat(32)).err().as_deref(),
            Some("Model size or SHA-256 mismatch.")
        );
        let pin = hex::encode(Sha256::digest(std::fs::read(&path).unwrap()));
        assert_eq!(
            model(&path, &pin).err().as_deref(),
            Some("Invalid RTen OCR model.")
        );
    }
}
