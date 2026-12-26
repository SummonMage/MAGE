//! AV1 with an optional Opus track. Each packet starts a timestamped cluster.
use super::*;

const PCM_RATE: u32 = 24_000;
// Restricted low-delay Opus has 2.5 ms of lookahead.
const DELAY_NS: u32 = 2_500_000;

fn element(id: u32, data: &[u8]) -> Vec<u8> {
    let bytes = id.to_be_bytes();
    let mut out = bytes[(id.leading_zeros() / 8) as usize..].to_vec();
    // Four-byte EBML sizes cover every element under the clip cap.
    assert!(data.len() < 0x0fff_ffff);
    out.extend_from_slice(&(0x1000_0000 | data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn uint(id: u32, value: u32) -> Vec<u8> {
    let start = (value.leading_zeros() / 8).min(3) as usize;
    element(id, &value.to_be_bytes()[start..])
}

fn header(size: (u32, u32), codec: &[u8], duration: Duration, audio: bool) -> Vec<u8> {
    let ebml = [
        uint(0x4286, 1),
        uint(0x42f7, 1),
        uint(0x42f2, 4),
        uint(0x42f3, 8),
        element(0x4282, b"webm"),
        uint(0x4287, 4),
        uint(0x4285, 2),
    ]
    .concat();
    let info = [
        uint(0x2ad7b1, 1_000_000),
        element(0x4d80, b"MAGE"),
        element(0x5741, b"MAGE"),
        element(0x4489, &(duration.as_millis() as f64).to_be_bytes()),
    ]
    .concat();
    let video = [uint(0xb0, size.0), uint(0xba, size.1)].concat();
    let track = [
        uint(0xd7, 1),
        uint(0x73c5, 1),
        uint(0x83, 1),
        uint(0x9c, 0),
        element(0x86, b"V_AV1"),
        element(0x63a2, codec),
        uint(0x23e383, PERIOD.as_nanos() as u32),
        element(0xe0, &video),
    ]
    .concat();
    let mut tracks = element(0xae, &track);
    if audio {
        // OpusHead uses little endian, including the pre-skip in 48 kHz samples.
        let mut head = b"OpusHead\x01\x01".to_vec();
        head.extend(120u16.to_le_bytes());
        head.extend(PCM_RATE.to_le_bytes());
        head.extend([0, 0, 0]);
        let settings = [element(0xb5, &48_000f64.to_be_bytes()), uint(0x9f, 1)].concat();
        let opus = [
            uint(0xd7, 2),
            uint(0x73c5, 2),
            uint(0x83, 2),
            uint(0x9c, 0),
            element(0x86, b"A_OPUS"),
            element(0x63a2, &head),
            uint(0x56aa, DELAY_NS),
            uint(0x56bb, 80_000_000),
            element(0xe1, &settings),
        ]
        .concat();
        tracks.extend(element(0xae, &opus));
    }
    [
        element(0x1a45dfa3, &ebml),
        // An unknown segment length permits streaming without seeking.
        vec![0x18, 0x53, 0x80, 0x67, 0xff],
        element(0x1549a966, &info),
        element(0x1654ae6b, &tracks),
    ]
    .concat()
}

pub(super) fn target_size(size: (u32, u32), bounds: (u32, u32)) -> Result<(u32, u32), String> {
    let long = size.0.max(size.1).max(bounds.0);
    let short = size.0.min(size.1).max(bounds.1);
    let fit = |n: u32| {
        let n = u64::from(n);
        (n * u64::from(bounds.0) / u64::from(long)).min(n * u64::from(bounds.1) / u64::from(short))
            as u32
            & !1
    };
    let target = (fit(size.0), fit(size.1));
    if target.0.min(target.1) < 64 {
        return Err("Display too small or narrow for WebM.".into());
    }
    Ok(target)
}

pub(super) fn start_track(
    writer: &mut impl Write,
    target: (u32, u32),
    duration: Duration,
    audio: bool,
) -> Result<av1::Encoder, String> {
    let encoder = av1::Encoder::new(target.0 as usize, target.1 as usize)?;
    writer
        .write_all(&header(target, &encoder.header(), duration, audio))
        .map_err(save_error)?;
    Ok(encoder)
}

pub(super) fn write_frame(
    writer: &mut impl Write,
    encoder: &mut av1::Encoder,
    image: &av1::Sample,
    timestamp: Duration,
) -> Result<(), String> {
    let (packet, keyframe) = encoder.frame(image)?;
    write_packet(writer, 1, keyframe, &packet, timestamp, 0)
}

fn write_packet(
    writer: &mut impl Write,
    track: u8,
    keyframe: bool,
    packet: &[u8],
    timestamp: Duration,
    discard_ns: i64,
) -> Result<(), String> {
    check_cancelled()?;
    let mut block = vec![0x80 | track, 0, 0, 0];
    block.extend(packet);
    let payload = if discard_ns == 0 {
        if keyframe {
            block[3] = 0x80;
        }
        element(0xa3, &block)
    } else {
        // Only BlockGroup can trim zero padding from the final Opus packet.
        let group = [
            element(0xa1, &block),
            element(0x75a2, &discard_ns.to_be_bytes()),
        ]
        .concat();
        element(0xa0, &group)
    };
    let cluster = [uint(0xe7, timestamp.as_millis() as u32), payload].concat();
    writer
        .write_all(&element(0x1f43b675, &cluster))
        .map_err(save_error)
}

#[cfg(target_os = "linux")]
pub(super) struct Audio<'a> {
    encoder: opus_rs::OpusEncoder,
    pcm: &'a [i16],
    offset: usize,
}

#[cfg(target_os = "linux")]
impl<'a> Audio<'a> {
    pub(super) fn new(pcm: &'a [i16], duration: Duration) -> Result<Option<Self>, String> {
        if pcm.is_empty() {
            return Ok(None);
        }
        if pcm.len() > duration.as_secs() as usize * PCM_RATE as usize {
            return Err("Audio exceeds the recording duration.".into());
        }
        let encoder = opus_rs::OpusEncoder::new(
            PCM_RATE as i32,
            1,
            opus_rs::Application::RestrictedLowDelay,
        )?;
        Ok(Some(Self {
            encoder,
            pcm,
            offset: 0,
        }))
    }

    // Interleave whole 20 ms packets by their start times. Flush the encoder's
    // lookahead with zeros so the decoder can recover the last input sample.
    pub(super) fn write_before(
        &mut self,
        writer: &mut impl Write,
        until: Duration,
    ) -> Result<(), String> {
        const FRAME: usize = PCM_RATE as usize / 50;
        let end = self.pcm.len() + self.encoder.lookahead();
        while self.offset < end {
            let timestamp = Duration::from_millis((self.offset / FRAME) as u64 * 20);
            if timestamp >= until {
                break;
            }
            check_cancelled()?;
            let mut frame = [0i16; FRAME];
            let count = self.pcm.len().saturating_sub(self.offset).min(FRAME);
            if count > 0 {
                frame[..count].copy_from_slice(&self.pcm[self.offset..self.offset + count]);
            }
            let mut packet = [0u8; 1275];
            let len = self.encoder.encode_i16(&frame, FRAME, &mut packet)?;
            self.offset += FRAME;
            let padding = self.offset.saturating_sub(end) as i64;
            let discard_ns = padding * 1_000_000_000 / i64::from(PCM_RATE);
            write_packet(writer, 2, true, &packet[..len], timestamp, discard_ns)?;
        }
        Ok(())
    }
}

pub(super) fn encode(
    out: &mut File,
    duration: Duration,
    mut capture: impl FnMut() -> Result<RgbaImage, String>,
) -> Result<(), String> {
    let mut writer = Limited {
        writer: BufWriter::new(out),
        remaining: MAX_BYTES,
    };
    check_cancelled()?;
    let start = Instant::now();
    let mut image = capture()?;
    let size = image.dimensions();
    let target = target_size(size, (640, 640))?;
    let mut encoder = start_track(&mut writer, target, duration, false)?;
    let mut timestamp = Duration::ZERO;
    loop {
        check_cancelled()?;
        if image.dimensions() != size {
            return Err("The display size changed during recording.".into());
        }
        let sample = av1::sample(&image, target);
        write_frame(&mut writer, &mut encoder, &sample, timestamp)?;
        timestamp += PERIOD;
        while timestamp < duration && timestamp < start.elapsed() {
            timestamp += PERIOD;
        }
        while let Some(left) = timestamp.checked_sub(start.elapsed()) {
            check_cancelled()?;
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
        if start.elapsed() >= duration {
            break;
        }
        check_cancelled()?;
        image = capture()?;
    }
    writer.flush().map_err(save_error)
}

#[cfg(all(test, unix))]
#[test]
fn private_webm_round_trip() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let path = webm(&root, 1, || {
        Ok(RgbaImage::from_pixel(
            128,
            96,
            image::Rgba([240, 20, 40, 255]),
        ))
    })
    .unwrap();
    let id = Path::new(&path).file_name().unwrap().to_str().unwrap();
    assert!(manage(&root, None, |_| false).unwrap().contains(id));
    assert!(
        fs::read(&path)
            .unwrap()
            .starts_with(&0x1a45dfa3u32.to_be_bytes())
    );
    if std::env::var_os("MAGE_TEST_FFMPEG").is_some() {
        let frames = crate::procs::command("ffmpeg")
            .args(["-nostdin", "-v", "error", "-xerror", "-i", &path])
            .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .unwrap();
        assert!(frames.status.success(), "{:?}", frames.stderr);
        assert!(frames.stdout.len() >= 128 * 96 * 3);
        let (pixels, remainder) = frames.stdout.as_chunks::<3>();
        assert!(remainder.is_empty());
        for rgb in pixels {
            assert!(rgb[0] > 200 && rgb[1] < 60 && rgb[2] < 80);
        }
    }
    manage(&root, Some(id), |_| true).unwrap();
    assert!(!Path::new(&path).exists());
    fs::remove_dir_all(root).unwrap();
}
