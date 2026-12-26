//! Local diagnostics and explicit, reviewed recording retention.

use std::path::Path;

pub(super) fn manage(
    root: &Path,
    text: &str,
    readonly: bool,
    review: &impl Fn(String) -> bool,
) -> Option<Result<String, String>> {
    match text {
        "diagnostics" => {
            // Export only fixed build information and status, never paths or user content.
            #[cfg(unix)]
            let recording = super::record::status(root);
            #[cfg(not(unix))]
            let recording = "unavailable";
            let report = serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "audio_build": cfg!(feature = "assist-audio"),
                "ocr_build": cfg!(feature = "assist-ocr"),
                "webm_build": cfg!(feature = "assist-webm"),
                "recording": recording,
            });
            Some(Ok(report.to_string()))
        }
        "retention" => Some(Ok(
            "Previews stay in memory. Saved workflows and recordings stay local until deleted. \
             Use list recordings, delete recording ID or prune recordings DAYS. Pruning only \
             removes completed recordings older than the specified number of days after review."
                .into(),
        )),
        "prune recordings" => Some(Err(USAGE.into())),
        _ => {
            let raw = text.strip_prefix("prune recordings ")?;
            if readonly {
                return Some(Err("Cannot prune recordings in read-only mode.".into()));
            }
            let Ok(days) = raw.parse::<u32>() else {
                return Some(Err(USAGE.into()));
            };
            if days == 0 || raw.starts_with('+') {
                return Some(Err(USAGE.into()));
            }
            #[cfg(unix)]
            {
                Some(prune(root, days, review))
            }
            #[cfg(not(unix))]
            {
                let _ = (root, review);
                Some(Err(
                    "Private recording is unavailable on this platform.".into()
                ))
            }
        }
    }
}

const USAGE: &str = "Use prune recordings DAYS with a positive whole number of days.";

#[cfg(unix)]
fn prune(root: &Path, days: u32, review: &impl Fn(String) -> bool) -> Result<String, String> {
    use std::ffi::CString;
    use std::io::ErrorKind;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    use std::time::{Duration, SystemTime};

    const ACCESS: &str = "Cannot access private recordings.";
    const CHANGED: &str = "Recordings changed during review.";
    const EMPTY: &str = "No recordings are old enough to prune.";

    let dir = root.join("recordings");
    let lock = match super::record::lock_directory(&dir) {
        Ok(lock) => lock,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(EMPTY.into()),
        Err(_) => return Err(ACCESS.into()),
    };
    let directory = lock.0.metadata().map_err(|_| ACCESS)?;
    let check_directory = || {
        let current = dir.symlink_metadata().map_err(|_| CHANGED)?;
        if !current.is_dir()
            || current.dev() != directory.dev()
            || current.ino() != directory.ino()
            || current.uid() != directory.uid()
            || current.mode() & 0o077 != 0
        {
            return Err(CHANGED);
        }
        Ok(())
    };
    let age = Duration::from_secs(u64::from(days) * 86_400);
    let now = SystemTime::now();
    let snapshot = |name: &str| {
        let m = dir.join(name).symlink_metadata().map_err(|_| CHANGED)?;
        let eligible = m.is_file()
            && m.uid() == directory.uid()
            && m.mode() & 0o077 == 0
            && m.nlink() == 1
            && now
                .duration_since(m.modified().map_err(|_| ACCESS)?)
                .is_ok_and(|elapsed| elapsed > age);
        Ok::<_, &str>(eligible.then(|| (m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec())))
    };

    check_directory()?;
    let mut clips = Vec::new();
    for entry in dir.read_dir().map_err(|_| ACCESS)? {
        let name = entry.map_err(|_| ACCESS)?.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(stem) = name
            .strip_suffix(".gif")
            .or_else(|| name.strip_suffix(".webm"))
        else {
            continue;
        };
        if !uuid::Uuid::parse_str(stem)
            .is_ok_and(|u| u.get_version_num() == 4 && u.to_string() == stem)
        {
            continue;
        }
        if let Some(identity) = snapshot(name)? {
            clips.push((name.to_owned(), identity));
        }
    }
    let count = clips.len();
    if count == 0 {
        return Ok(EMPTY.into());
    }
    if !review(format!(
        "Permanently delete {count} local recordings older than {days} days?"
    )) {
        return Err("Deletion declined.".into());
    }

    // Check the entire reviewed set before deleting anything, then again at each unlink.
    let verify = |(name, identity): &(String, _)| {
        check_directory()?;
        if snapshot(name)? != Some(*identity) {
            return Err(CHANGED);
        }
        Ok(())
    };
    clips.iter().try_for_each(verify)?;
    for clip in &clips {
        super::check()?;
        verify(clip)?;
        let name = CString::new(clip.0.as_str()).map_err(|_| CHANGED)?;
        // SAFETY: The lock keeps the descriptor open. The canonical basename is NUL-terminated.
        if unsafe { libc::unlinkat(lock.0.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Err("Cannot remove recording.".into());
        }
    }
    Ok(format!("Deleted {count} recordings."))
}
