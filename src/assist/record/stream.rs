//! Keep GIF bytes or bounded, downscaled WebM frames until sharing ends.
use super::*;

enum Encoder {
    Gif(
        Box<gif::Encoder<Limited<Vec<u8>>>>,
        Option<gif::Frame<'static>>,
    ),
    #[cfg(feature = "assist-webm")]
    Webm(Vec<(Duration, av1::Sample)>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Audio {
    Microphone,
    System { sink_serial: u64 },
}

pub(crate) struct Recording {
    duration: Duration,
    extension: &'static str,
    pub(crate) audio: Option<Audio>,
    pub(crate) window: bool,
    started: Option<(Instant, (u32, u32))>,
    last: Duration,
    encoder: Option<Encoder>,
}

impl Recording {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let usage = "Use portal record [window] [gif|webm] SECONDS (1–15) or portal record [window] webm (mic|system SINK_SERIAL) SECONDS (1–10).";
        let window = text.strip_prefix("window ");
        let text = window.unwrap_or(text);
        let (extension, seconds) = match text.split_once(' ') {
            Some(("webm", seconds)) => ("webm", seconds),
            Some(("gif", seconds)) => ("gif", seconds),
            None => ("gif", text),
            _ => return Err(usage.into()),
        };
        if extension == "webm" && !cfg!(feature = "assist-webm") {
            return Err("WebM recording requires assist-webm.".into());
        }
        let (audio, seconds) = match seconds.split_once(' ') {
            Some(("mic", seconds)) => (Some(Audio::Microphone), seconds),
            Some(("system", args)) => {
                let (serial, seconds) = args.split_once(' ').ok_or(usage)?;
                let sink_serial = serial
                    .parse::<u64>()
                    .ok()
                    .filter(|n| *n > 0 && n.to_string() == serial)
                    .ok_or(usage)?;
                (Some(Audio::System { sink_serial }), seconds)
            }
            Some(_) => return Err(usage.into()),
            None => (None, seconds),
        };
        if audio.is_some() && (extension != "webm" || !cfg!(feature = "assist-audio")) {
            return Err("Audio recording requires WebM and assist-audio.".into());
        }
        let seconds = seconds
            .parse::<u64>()
            .ok()
            .filter(|n| (1..=15).contains(n) && (audio.is_none() || *n <= 10))
            .ok_or(usage)?;
        Ok(Self {
            duration: Duration::from_secs(seconds),
            extension,
            audio,
            window: window.is_some(),
            started: None,
            last: Duration::ZERO,
            encoder: None,
        })
    }

    pub(crate) fn duration(&self) -> Duration {
        self.duration
    }

    pub(crate) fn target(&self) -> &'static str {
        if self.window {
            "Wayland window"
        } else {
            "Wayland monitor"
        }
    }

    pub(crate) fn review(&self) -> String {
        let target = self.target();
        if let Some(audio) = self.audio {
            let source = match audio {
                Audio::Microphone => "Microphone access".into(),
                Audio::System { sink_serial } => {
                    format!("System audio from PipeWire output serial {sink_serial}")
                }
            };
            return format!(
                "Record the entire {target} you select for {}s and save a private WebM in assist/recordings? {source} requires separate approval. Stop discards the recording.",
                self.duration.as_secs()
            );
        }
        format!(
            "Record the entire {target} you select for {}s and save a private silent {} in assist/recordings? Stop discards the recording.",
            self.duration.as_secs(),
            self.extension.to_uppercase()
        )
    }

    pub(crate) fn push(&mut self, image: RgbaImage) -> Result<(), String> {
        check_cancelled()?;
        let now = Instant::now();
        let (start, size) = *self.started.get_or_insert((now, image.dimensions()));
        if image.dimensions() != size {
            return Err(format!("{} changed size during recording.", self.target()));
        }
        let timestamp = now.duration_since(start).min(self.duration);
        if self.encoder.is_none() {
            self.encoder = Some(match self.extension {
                #[cfg(feature = "assist-webm")]
                "webm" => Encoder::Webm(Vec::new()),
                _ => Encoder::Gif(Box::new(gif_encoder(Vec::new(), size)?), None),
            });
        }
        match self.encoder.as_mut().unwrap() {
            Encoder::Gif(encoder, pending) => {
                if let Some(mut previous) = pending.replace(indexed(image)) {
                    previous.delay = ticks(timestamp - self.last);
                    encoder.write_frame(&previous).map_err(gif_error)?;
                }
            }
            #[cfg(feature = "assist-webm")]
            Encoder::Webm(frames) => {
                // At most 60 unpadded 1080p samples use less than 178 MiB.
                if frames.len() < 60 && (frames.is_empty() || timestamp - self.last >= PERIOD) {
                    let target = mux::target_size(size, (1920, 1080))?;
                    frames.push((timestamp, av1::sample(&image, target)));
                } else {
                    return Ok(());
                }
            }
        }
        self.last = timestamp;
        check_cancelled()
    }

    pub(crate) fn finish(
        self,
        root: &Path,
        closed: Result<(), String>,
        progress: &dyn Fn(String) -> bool,
    ) -> Result<String, String> {
        self.finish_with_audio(root, closed, progress, &[])
    }

    /// Supply mono 24 kHz PCM starting at the first video frame, or an empty
    /// slice to omit the audio track. This never opens an audio device.
    pub(crate) fn finish_with_audio(
        self,
        root: &Path,
        closed: Result<(), String>,
        progress: &dyn Fn(String) -> bool,
        pcm: &[i16],
    ) -> Result<String, String> {
        closed?;
        check_cancelled()?;
        if self.audio.is_some() && pcm.is_empty() {
            return Err("No audio. Recording discarded.".into());
        }
        if !pcm.is_empty() && (self.audio.is_none() || self.extension != "webm") {
            return Err("Audio requires explicit WebM audio selection.".into());
        }
        if !progress(format!(
            "Capture ended. Saving {}. Stop to discard.",
            self.extension.to_uppercase()
        )) {
            return Err("Viewer closed.".into());
        }
        let bytes = match self.encoder {
            Some(Encoder::Gif(mut encoder, Some(mut frame))) => {
                frame.delay = ticks(self.duration - self.last);
                encoder.write_frame(&frame).map_err(gif_error)?;
                encoder.into_inner().map_err(gif_error)?.writer
            }
            #[cfg(feature = "assist-webm")]
            Some(Encoder::Webm(frames)) if !frames.is_empty() => {
                let mut writer = Limited {
                    writer: Vec::new(),
                    remaining: MAX_BYTES,
                };
                let mut audio = mux::Audio::new(pcm, self.duration)?;
                let mut encoder = mux::start_track(
                    &mut writer,
                    frames[0].1.size,
                    self.duration,
                    audio.is_some(),
                )?;
                let total = frames.len();
                let mut update = Instant::now();
                for (index, (timestamp, frame)) in frames.into_iter().enumerate() {
                    check_cancelled()?;
                    if update.elapsed() >= Duration::from_secs(1) {
                        if !progress(format!(
                            "Encoded {index} of {total} frames. Stop to discard."
                        )) {
                            return Err("Viewer closed.".into());
                        }
                        update = Instant::now();
                    }
                    if let Some(audio) = &mut audio {
                        audio.write_before(&mut writer, timestamp)?;
                    }
                    mux::write_frame(&mut writer, &mut encoder, &frame, timestamp)?;
                }
                if let Some(audio) = &mut audio {
                    audio.write_before(&mut writer, Duration::MAX)?;
                }
                writer.writer
            }
            _ => return Err("No Wayland frames received.".into()),
        };
        write_clip(
            root,
            self.duration.as_secs() as u8,
            self.extension,
            |file, _| file.write_all(&bytes).map_err(save_error),
        )
    }
}

fn ticks(duration: Duration) -> u16 {
    (duration.as_millis() / 10).max(1) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "assist-webm")]
    #[test]
    fn webm_preserves_desktop_detail_within_the_frame_budget() {
        for (source, expected) in [
            ((1920, 1080), (1920, 1080)),
            ((2160, 3840), (1080, 1920)),
            ((1440, 1440), (1080, 1080)),
            ((801, 601), (800, 600)),
        ] {
            let mut stream = Recording::parse("webm 1").unwrap();
            stream.push(RgbaImage::new(source.0, source.1)).unwrap();
            let Some(Encoder::Webm(frames)) = stream.encoder else {
                panic!("Expected WebM frames.");
            };
            assert_eq!(frames[0].1.size, expected);
        }
    }

    #[cfg(feature = "assist-webm")]
    #[test]
    fn webm_opus_round_trip() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut stream = Recording::parse("webm 1").unwrap();
        stream.audio = Some(Audio::Microphone);
        stream.push(RgbaImage::new(64, 64)).unwrap();
        stream.started.as_mut().unwrap().0 -= PERIOD;
        stream.push(RgbaImage::new(64, 64)).unwrap();
        // End one sample short of a full packet to exercise both lookahead
        // and the final BlockGroup's discard padding.
        let pcm: Vec<i16> = (0..23_999)
            .map(|n| {
                let phase = std::f32::consts::TAU * 440.0 * n as f32 / 24_000.0;
                (phase.sin() * 12_000.0) as i16
            })
            .collect();
        let path = stream
            .finish_with_audio(&root, Ok(()), &|_| true, &pcm)
            .unwrap();
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.windows(6).any(|w| w == b"A_OPUS"));
        assert!(bytes.windows(8).any(|w| w == b"OpusHead"));
        if std::env::var_os("MAGE_TEST_FFMPEG").is_some() {
            let decoded = crate::procs::command("ffmpeg")
                .args(["-nostdin", "-v", "error", "-xerror", "-i", &path])
                .args(["-map", "0:v:0", "-f", "null", "/dev/null"])
                .args(["-map", "0:a:0", "-f", "s16le", "-"])
                .output()
                .unwrap();
            assert!(
                decoded.status.success(),
                "{}",
                String::from_utf8_lossy(&decoded.stderr)
            );
            // Opus decodes at 48 kHz, twice the input rate.
            assert_eq!(decoded.stdout.len(), pcm.len() * 2 * 2);
            let samples = decoded.stdout.as_chunks::<2>().0;
            assert!(samples.iter().any(|&s| i16::from_le_bytes(s) > 5_000));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(feature = "assist-webm")]
    #[test]
    fn invalid_audio_is_not_saved() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        for format in ["gif", "webm"] {
            let mut stream = Recording::parse(&format!("{format} 1")).unwrap();
            stream.push(RgbaImage::new(64, 64)).unwrap();
            let count = if format == "gif" { 1 } else { 24_001 };
            assert!(
                stream
                    .finish_with_audio(&root, Ok(()), &|_| true, &vec![0; count])
                    .is_err()
            );
            assert!(!root.exists());
        }
    }

    #[test]
    fn only_completed_streams_are_saved() {
        for format in [
            "gif",
            #[cfg(feature = "assist-webm")]
            "webm",
        ] {
            let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
            let recording = || Recording::parse(&format!("{format} 2")).unwrap();
            assert!(recording().finish(&root, Ok(()), &|_| true).is_err());
            for revoked in [true, false] {
                let mut stream = recording();
                assert!(stream.review().contains(&format.to_uppercase()));
                stream.push(RgbaImage::new(64, 64)).unwrap();
                stream.push(RgbaImage::new(64, 64)).unwrap();
                if revoked {
                    assert!(
                        stream
                            .finish(&root, Err("revoked".into()), &|_| unreachable!())
                            .is_err()
                    );
                    assert!(!root.exists());
                } else {
                    let saving = std::cell::Cell::new(false);
                    stream
                        .finish(&root, Ok(()), &|status| {
                            if status.starts_with("Capture ended.") {
                                assert!(!root.exists());
                                saving.set(true);
                            }
                            true
                        })
                        .unwrap();
                    assert!(saving.get());
                    let path = root
                        .join("recordings")
                        .read_dir()
                        .unwrap()
                        .next()
                        .unwrap()
                        .unwrap()
                        .path();
                    assert_eq!(path.extension().unwrap(), format);
                    let bytes = fs::read(path).unwrap();
                    if format == "gif" {
                        let mut decoder = gif::DecodeOptions::new().read_info(&bytes[..]).unwrap();
                        assert!(decoder.read_next_frame().unwrap().is_some());
                        assert!(decoder.read_next_frame().unwrap().is_some());
                    } else {
                        assert!(bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]));
                        assert!(!bytes.windows(6).any(|w| w == b"A_OPUS"));
                    }
                    fs::remove_dir_all(&root).unwrap();
                }
            }
        }
    }

    #[test]
    fn validates_duration_format_and_geometry() {
        for bad in ["", "0", "gif 16", "mp4 3", "3 extra"] {
            assert!(Recording::parse(bad).is_err());
        }
        assert_eq!(
            Recording::parse("webm 1").is_ok(),
            cfg!(feature = "assist-webm")
        );
        for text in [
            "gif mic 1",
            "mic 1",
            "webm mic 0",
            "webm mic 11",
            "webm mic",
        ] {
            assert!(Recording::parse(text).is_err());
        }
        assert_eq!(
            Recording::parse("webm mic 10").is_ok(),
            cfg!(all(feature = "assist-webm", feature = "assist-audio"))
        );
        let mut stream = Recording::parse("15").unwrap();
        stream.push(RgbaImage::new(16, 16)).unwrap();
        assert!(stream.push(RgbaImage::new(17, 16)).is_err());
    }
}
