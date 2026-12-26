//! Local, read-only evidence. Only use trusted classifiers: the digest checks identity,
//! not the memory or compute required by an RTen graph. Never route labels to input.
use super::models::{Bundle, Graph};
use image::{RgbaImage, imageops};
use rten::{Dimension, Model, Value};
use serde::Deserialize;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

const MAX_MODEL: u64 = 128 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(8);
static BUSY: Mutex<()> = Mutex::new(());
const SHAPE: [usize; 4] = [1, 3, 224, 224];
const OUTPUT_ERROR: &str = "Expected one finite float32 logit per vision label in shape [1,N].";

#[derive(Deserialize)]
struct Settings {
    model: PathBuf,
    model_bytes: u64,
    model_sha256: String,
    labels: Vec<String>,
    license: Option<String>,
}

fn read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let error = "Cannot read a bounded, regular local vision file.";
    let meta = path.metadata().map_err(|_| error)?;
    if !meta.is_file() || meta.len() > limit {
        return Err(error.into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .and_then(|f| f.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|_| error)?;
    if bytes.len() as u64 > limit {
        return Err(error.into());
    }
    Ok(bytes)
}

fn settings() -> Result<Settings, String> {
    section("vision")?
        .try_into()
        .map_err(|_| "Configure the local classifier and labels in global [desktop.vision].".into())
}

fn section(name: &str) -> Result<toml::Value, String> {
    let path = crate::config::global_config_path().ok_or("No global config directory.")?;
    let bytes = read(&path, 1024 * 1024)?;
    let config: toml::Value = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|s| toml::from_str(s).ok())
        .ok_or("Invalid global config.")?;
    config
        .get("desktop")
        .and_then(|d| d.get(name))
        .cloned()
        .ok_or_else(|| format!("Configure global [desktop.{name}]."))
}

pub(super) fn bundle() -> Result<Bundle<1>, String> {
    configured(&settings()?)
}

fn configured(cfg: &Settings) -> Result<Bundle<1>, String> {
    if !(2..=10_000).contains(&cfg.labels.len())
        || cfg.labels.iter().any(|s| {
            s.trim().is_empty()
                || s.len() > 128
                || !s
                    .chars()
                    .all(|c| c.is_alphanumeric() || " -_.,'()/".contains(c))
        })
    {
        return Err("Provide 2 to 10000 short, plain-text vision labels in class order.".into());
    }
    Ok(Bundle {
        name: "vision",
        license: cfg.license.clone(),
        graphs: [Graph::new(
            &cfg.model,
            Some(cfg.model_bytes),
            MAX_MODEL,
            &cfg.model_sha256,
        )?],
    })
}

// Preserve the whole capture rather than cropping away windows at the edges.
fn input(image: &RgbaImage) -> Result<Value, String> {
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 || w.max(h) > 16384 || w * h > 32_000_000 {
        return Err("Invalid or oversized vision capture.".into());
    }
    let small = imageops::resize(image, 224, 224, imageops::FilterType::Triangle);
    let mut data = Vec::with_capacity(SHAPE.iter().product());
    for (channel, (mean, std)) in [(0.485, 0.229), (0.456, 0.224), (0.406, 0.225)]
        .into_iter()
        .enumerate()
    {
        data.extend(
            small
                .pixels()
                .map(|p| (f32::from(p[channel]) / 255.0 - mean) / std),
        );
    }
    Value::from_shape(SHAPE, data).map_err(|_| "Cannot prepare vision input.".into())
}

fn prediction(output: Value, labels: &[String]) -> Result<String, String> {
    let (shape, scores) = output
        .into_shape_vec::<f32, 2>()
        .map_err(|_| OUTPUT_ERROR)?;
    if shape != [1, labels.len()] || scores.iter().any(|s| !s.is_finite()) {
        return Err(OUTPUT_ERROR.into());
    }
    // Normalize over every class, not just the displayed labels.
    let mut ranked: Vec<_> = scores.iter().enumerate().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(a.1));
    let &(_, &peak) = ranked.first().ok_or(OUTPUT_ERROR)?;
    let sum: f32 = scores.iter().map(|s| (s - peak).exp()).sum();
    let guesses = ranked
        .into_iter()
        .take(3)
        .map(|(i, &score)| {
            let percent = 100.0 * (score - peak).exp() / sum;
            format!("{} (softmax {percent:.1}%)", labels[i])
        })
        .collect::<Vec<_>>();
    Ok(format!("Local classifier guess: {}.", guesses.join("; ")))
}

fn check(start: Instant) -> Result<(), String> {
    super::check()?;
    if start.elapsed() >= TIMEOUT {
        return Err("Local vision timed out.".into());
    }
    Ok(())
}

fn infer(input: Value, start: Instant) -> Result<String, String> {
    // An in-flight native operation cannot be interrupted. Keep the slot until it exits,
    // even if the caller has already cancelled or stopped waiting.
    let _guard = BUSY
        .try_lock()
        .map_err(|_| "Local vision is busy or unavailable.")?;
    let cfg = settings()?;
    let [bytes] = configured(&cfg)?.load(|| check(start))?;
    let model = Model::load(bytes).map_err(|_| "Invalid RTen vision model.")?;
    if model.input_ids().len() != 1
        || model.output_ids().len() != 1
        || model.input_shape(0).is_some_and(|dims| {
            dims.len() != SHAPE.len()
                || dims
                    .iter()
                    .zip(SHAPE)
                    .any(|(d, size)| matches!(d, Dimension::Fixed(n) if *n != size))
        })
    {
        return Err("Expected a single RGB [1,3,224,224] input and one classifier output.".into());
    }
    check(start)?;
    let output = model
        .run_one(input.into(), None)
        .map_err(|_| "Local vision inference failed.")?;
    prediction(output, &cfg.labels)
}

pub(super) fn start_classification(
    image: RgbaImage,
    start: Instant,
) -> Result<mpsc::Receiver<Result<String, String>>, String> {
    start_worker(move || input(&image), start)
}

fn start_worker(
    prepare: impl FnOnce() -> Result<Value, String> + Send + 'static,
    start: Instant,
) -> Result<mpsc::Receiver<Result<String, String>>, String> {
    check(start)?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let _ = tx.send(prepare().and_then(|input| {
                check(start)?;
                infer(input, start)
            }));
        })
        .map_err(|_| "Cannot start local vision.")?;
    Ok(rx)
}

pub(super) fn classify(image: &RgbaImage) -> Result<String, String> {
    let start = Instant::now();
    check(start)?;
    let input = input(image)?;
    let rx = start_worker(move || Ok(input), start)?;
    receive(rx, start)
}

fn receive(rx: mpsc::Receiver<Result<String, String>>, start: Instant) -> Result<String, String> {
    loop {
        let result = rx.recv_timeout(Duration::from_millis(40));
        check(start)?;
        match result {
            Ok(value) => return value,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("Local vision stopped.".into()),
        }
    }
}

#[derive(Deserialize)]
struct Caption {
    model: PathBuf,
    model_bytes: u64,
    model_sha256: String,
    license: Option<String>,
}

pub(super) fn language_bundle(name: &'static str) -> Result<Bundle<1>, String> {
    let cfg: Caption = section(name)?
        .try_into()
        .map_err(|_| format!("Invalid [desktop.{name}]."))?;
    Ok(Bundle {
        name,
        license: cfg.license,
        graphs: [Graph::new(
            &cfg.model,
            Some(cfg.model_bytes),
            512 * 1024 * 1024,
            &cfg.model_sha256,
        )?],
    })
}

/// The graph supplies next-token logits. Caption and planning use independent
/// pins; neither output is ever passed to the free-form command dispatcher.
fn generate(
    name: &'static str,
    pixels: Value,
    prompt: String,
    start: Instant,
) -> Result<String, String> {
    const INVALID: &str = "Expected a visual language graph with image, prompt and prefix inputs and 257 finite logits.";
    let _guard = BUSY
        .try_lock()
        .map_err(|_| "Local vision is busy or unavailable.")?;
    let [bytes] = language_bundle(name)?.load(|| check(start))?;
    let model = Model::load(bytes).map_err(|_| INVALID)?;
    let [image_id, prompt_id, prefix_id] = model.input_ids() else {
        return Err(INVALID.into());
    };
    let [output] = model.output_ids() else {
        return Err(INVALID.into());
    };
    for (id, dtype, shape) in [
        (*image_id, rten::DataType::Float, &SHAPE[..]),
        (*prompt_id, rten::DataType::Int32, &[1, 0][..]),
        (*prefix_id, rten::DataType::Int32, &[1, 0][..]),
        (*output, rten::DataType::Float, &[1, 257][..]),
    ] {
        let info = model.node_info(id).ok_or(INVALID)?;
        if info.dtype() != Some(rten::ValueType::Tensor(dtype))
            || !info.shape().is_some_and(|dims| {
                dims.len() == shape.len()
                    && dims.iter().zip(shape).all(|(dim, &size)| match dim {
                        rten::Dimension::Fixed(actual) => size != 0 && *actual == size,
                        rten::Dimension::Symbolic(_) => size == 0,
                    })
            })
        {
            return Err(INVALID.into());
        }
    }
    let tokens = prompt.bytes().map(i32::from).collect::<Vec<_>>();
    let query = Value::from_shape([1, tokens.len()], tokens).map_err(|_| INVALID)?;
    let mut prefix = vec![256_i32];
    for _ in 0..=512 {
        check(start)?;
        let context = Value::from_shape([1, prefix.len()], prefix.clone()).map_err(|_| INVALID)?;
        let mut outputs = model
            .run(
                vec![
                    (*image_id, pixels.as_view().into()),
                    (*prompt_id, query.as_view().into()),
                    (*prefix_id, context.into()),
                ],
                &[*output],
                None,
            )
            .map_err(|_| INVALID)?;
        check(start)?;
        let (shape, logits) = outputs
            .pop()
            .ok_or(INVALID)?
            .into_shape_vec::<f32, 2>()
            .map_err(|_| INVALID)?;
        if shape != [1, 257] || !logits.iter().all(|x| x.is_finite()) {
            return Err(INVALID.into());
        }
        let (next, _) = logits
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .ok_or(INVALID)?;
        if next == 256 {
            let answer = String::from_utf8(prefix[1..].iter().map(|&b| b as u8).collect())
                .map_err(|_| "Invalid caption encoding.")?;
            if answer.trim().is_empty() || answer.chars().any(char::is_control) {
                return Err("Empty or unsafe caption.".into());
            }
            return Ok(answer.trim().to_owned());
        }
        prefix.push(next as i32);
    }
    Err("Local caption exceeded 512 bytes.".into())
}

pub(super) fn caption(image: &RgbaImage, prompt: &str) -> Result<String, String> {
    let prompt = prompt.trim();
    let prompt = if prompt.is_empty() {
        "Describe the screen."
    } else {
        prompt
    };
    language("caption", image, prompt).map(|answer| format!("Local model (unverified): {answer}"))
}

pub(super) fn propose(
    image: &RgbaImage,
    goal: &str,
    automatic: bool,
) -> Result<Option<super::planner::Decision>, String> {
    let proposal = language("planner", image, goal)?;
    // A stop request is not evidence of success.
    if automatic && proposal == r#"{"stop":true}"# {
        return Ok(None);
    }
    super::planner::local_proposal(&proposal).map(Some)
}

fn language(name: &'static str, image: &RgbaImage, prompt: &str) -> Result<String, String> {
    if prompt.trim().is_empty() || prompt.len() > 512 || prompt.chars().any(char::is_control) {
        return Err("Use one line of 1–512 bytes with the local model.".into());
    }
    let start = Instant::now();
    check(start)?;
    let pixels = input(image)?;
    let prompt = prompt.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let _ = tx.send(generate(name, pixels, prompt, start));
        })
        .map_err(|_| "Cannot start local visual inference.")?;
    receive(rx, start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rten::ops::FloatOperators;
    use sha2::{Digest, Sha256};

    #[test]
    fn classifies_rgb_captures_with_a_local_channel_mean_classifier() {
        let labels = ["red".into(), "green".into(), "blue".into()];
        for (i, label) in labels.iter().enumerate() {
            let mut pixel = image::Rgba([0, 0, 0, 255]);
            pixel[i] = 255;
            let frame = RgbaImage::from_pixel(16, 9, pixel);
            let tensor = input(&frame).unwrap().into_tensor::<f32>().unwrap();
            let logits = tensor.reduce_mean(Some(&[2, 3]), false).unwrap();
            let result = prediction(logits.into(), &labels).unwrap();
            assert!(result.starts_with(&format!("Local classifier guess: {label} ")));
        }
        assert!(input(&RgbaImage::new(0, 1)).is_err());
    }

    #[test]
    fn checks_score_shape_and_finiteness_and_handles_large_logits() {
        let labels = ["one".into(), "two".into()];
        let score =
            |shape, data: Vec<f32>| prediction(Value::from_shape(shape, data).unwrap(), &labels);
        assert!(score([2, 1], vec![1., 2.]).is_err());
        assert!(score([1, 2], vec![1., f32::NAN]).is_err());
        assert!(
            score([1, 2], vec![1000., 1001.])
                .unwrap()
                .contains("two (softmax 73.1%)")
        );
    }

    #[test]
    fn ranks_three_labels_and_normalizes_over_every_class() {
        let labels = ["a", "b", "c", "d"].map(String::from);
        let scores = Value::from_shape([1, 4], vec![0f32; 4]).unwrap();
        assert_eq!(
            prediction(scores, &labels).unwrap(),
            "Local classifier guess: a (softmax 25.0%); b (softmax 25.0%); c (softmax 25.0%)."
        );
    }

    #[test]
    fn verifies_local_bytes_before_parsing_and_rejects_control_text() {
        let verified_bytes = |cfg: &Settings| configured(cfg)?.graphs[0].source_bytes();
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
        let mut cfg = Settings {
            model: path,
            model_bytes: bytes.len() as u64,
            model_sha256: hex::encode(Sha256::digest(bytes)),
            labels: vec!["one".into(), "two".into()],
            license: None,
        };
        assert_eq!(verified_bytes(&cfg).unwrap().as_slice(), bytes);
        cfg.labels[0].push('\n');
        assert!(verified_bytes(&cfg).is_err());
        cfg.labels[0].pop();
        cfg.model_bytes += 1;
        assert!(verified_bytes(&cfg).is_err());
        cfg.model_bytes -= 1;
        cfg.model_sha256 = "00".repeat(32);
        assert!(verified_bytes(&cfg).is_err());
    }
}
