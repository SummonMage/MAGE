//! One unpredictable, empty directory per leased request. Stop can only revoke
//! that generation. It cannot authorize input or signal a reused process ID.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[cfg(target_os = "linux")]
mod logind;

#[cfg(target_os = "linux")]
use logind::Watch as SeatWatch;

#[cfg(target_os = "linux")]
fn seat_watch() -> Result<Option<SeatWatch>, String> {
    let required = match std::env::var_os("MAGE_ASSIST_REQUIRE_LOGIND") {
        Some(value) if value == "1" => true,
        Some(_) => return Err("Set MAGE_ASSIST_REQUIRE_LOGIND to 1 or unset it.".into()),
        None => {
            matches!(
                std::env::var("XDG_SESSION_TYPE").as_deref(),
                Ok("x11" | "wayland")
            ) && std::env::var_os("XDG_SESSION_ID").is_some_and(|id| !id.is_empty())
                && Path::new("/run/systemd/seats").is_dir()
        }
    };
    required.then(SeatWatch::start).transpose()
}

#[cfg(windows)]
fn unlocked() -> bool {
    use windows::{Win32::System::RemoteDesktop::*, core::PWSTR};
    let mut data = PWSTR::null();
    let mut bytes = 0;
    // SAFETY: The query allocates a WTSINFOEXW. Check its size and level
    // before reading the union, then release the allocation exactly once.
    unsafe {
        if WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut data,
            &mut bytes,
        )
        .is_err()
            || data.is_null()
        {
            return false;
        }
        let valid = bytes as usize >= size_of::<WTSINFOEXW>() && {
            let info = &*data.0.cast::<WTSINFOEXW>();
            info.Level == 1 && {
                let session = &info.Data.WTSInfoExLevel1;
                session.SessionState == WTSActive
                    && session.SessionFlags == WTS_SESSIONSTATE_UNLOCK as i32
            }
        };
        WTSFreeMemory(data.0.cast());
        valid
    }
}

#[cfg(target_os = "macos")]
fn unlocked() -> bool {
    use core_foundation::{
        base::{CFType, TCFType},
        boolean::CFBoolean,
        dictionary::{CFDictionary, CFDictionaryRef},
        string::CFString,
    };
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
    }
    // SAFETY: The Copy API returns a retained dictionary or null. The
    // wrapper owns that reference and each property is checked at runtime.
    let session: CFDictionary<CFString, CFType> = unsafe {
        let raw = CGSessionCopyCurrentDictionary();
        if raw.is_null() {
            return false;
        }
        CFDictionary::wrap_under_create_rule(raw)
    };
    let flag = |key: &str| {
        session
            .find(CFString::new(key))
            .map(|v| v.downcast::<CFBoolean>().map(bool::from))
    };
    flag("kCGSessionOnConsoleKey") == Some(Some(true))
        && flag("kCGSessionLoginDoneKey") == Some(Some(true))
        // The lock key is absent on unlocked desktops.
        && matches!(flag("CGSSessionScreenIsLocked"), None | Some(Some(false)))
}

#[cfg(any(windows, target_os = "macos"))]
struct SeatWatch {
    _stop: std::sync::mpsc::Sender<()>,
    last: std::sync::Arc<Mutex<Option<std::time::Instant>>>,
}

#[cfg(any(windows, target_os = "macos"))]
fn seat_watch() -> Result<Option<SeatWatch>, String> {
    use std::{sync::mpsc, time::Instant};
    if !unlocked() {
        return Err("Assist requires an active, unlocked desktop.".into());
    }
    let (tx, stop) = mpsc::channel();
    let last = std::sync::Arc::new(Mutex::new(Some(Instant::now())));
    let state = last.clone();
    std::thread::Builder::new()
        .name("assist-seat".into())
        .spawn(move || {
            while stop.recv_timeout(std::time::Duration::from_millis(150))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                let active = unlocked();
                let mut sample = state.lock().unwrap();
                if !active
                    || !sample.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1))
                {
                    *sample = None;
                    break;
                }
                *sample = Some(Instant::now());
            }
        })
        .map_err(|_| "Cannot monitor the desktop session.")?;
    Ok(Some(SeatWatch { _stop: tx, last }))
}

#[cfg(any(windows, target_os = "macos"))]
impl SeatWatch {
    fn revoked(&self) -> bool {
        !self
            .last
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1))
    }
}

struct Generation {
    path: PathBuf,
    suspend_offset: i128,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    seat: Option<SeatWatch>,
}

struct Session {
    generation: Generation,
    owner: String,
    epoch: uuid::Uuid,
    active: bool,
}

static CURRENT: Mutex<Option<Session>> = Mutex::new(None);

/// Clipboard ownership can outlive its request, but not the desktop session.
/// Keep a separate seat subscription without holding the input lease.
#[cfg(target_os = "linux")]
pub(super) struct Offer {
    root: PathBuf,
    epoch: uuid::Uuid,
    suspend_offset: i128,
    seat: Option<SeatWatch>,
}

#[cfg(target_os = "linux")]
impl Offer {
    pub(super) fn new() -> Result<Self, String> {
        let root = crate::config::data_dir().join("assist");
        let seat = seat_watch()?;
        let suspend_offset = offset()?;
        // The admitted lifetime has already established a desktop epoch.
        let epoch = epoch(&root)?.ok_or("The Assist session is unavailable.")?;
        Ok(Self {
            root,
            epoch,
            suspend_offset,
            seat,
        })
    }

    pub(super) fn revoked(&self) -> bool {
        self.seat.as_ref().is_some_and(SeatWatch::revoked)
            || !offset().is_ok_and(|now| now.abs_diff(self.suspend_offset) < 10_000_000)
            || !epoch(&self.root).is_ok_and(|current| current == Some(self.epoch))
    }
}
pub(super) struct Lifetime(uuid::Uuid);

pub(super) fn check_root(root: &Path) -> Result<(), String> {
    let meta = root
        .symlink_metadata()
        .map_err(|_| "Cannot inspect the Assist data directory.")?;
    if !meta.is_dir() {
        return Err("Invalid Assist data directory.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: Reading the effective user ID takes no arguments.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return Err("The Assist data directory must be private and owned by you.".into());
        }
    }
    Ok(())
}

pub(super) fn paused(root: &Path) -> bool {
    !matches!(root.join("paused").symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

pub(super) fn pause(root: &Path) -> Result<(), String> {
    super::ensure_root(root)?;
    check_root(root)?;
    let marker = root.join("paused");
    match fs::create_dir(&marker) {
        Ok(()) => Ok(()),
        Err(_) if marker.symlink_metadata().is_ok_and(|m| m.is_dir()) => Ok(()),
        Err(_) => Err("Cannot pause Assist.".into()),
    }
}

pub(super) fn resume(root: &Path) -> Result<(), String> {
    // A paused owner must exit before its cancellation can be cleared.
    let _lease = super::lease(root)?;
    if paused(root) {
        rotate_epoch(root)?;
        fs::remove_dir(root.join("paused")).map_err(|_| "Cannot resume Assist.")?;
    }
    Ok(())
}

fn rotate_epoch(root: &Path) -> Result<uuid::Uuid, String> {
    use std::io::Write;
    let epoch = uuid::Uuid::new_v4();
    let tmp = root.join(format!(".epoch-{epoch}"));
    let mut file = fs::File::create_new(&tmp).map_err(|_| "Cannot create Assist epoch.")?;
    let written = file.write_all(epoch.as_bytes());
    drop(file);
    if written
        .and_then(|()| fs::rename(&tmp, root.join("epoch")))
        .is_err()
    {
        let _ = fs::remove_file(tmp);
        return Err("Cannot reset Assist state.".into());
    }
    Ok(epoch)
}

pub(super) fn epoch(root: &Path) -> Result<Option<uuid::Uuid>, String> {
    if paused(root) {
        return Err("Assist is paused. Use resume to start fresh.".into());
    }
    let path = root.join("epoch");
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_file() && m.len() == 16 => {}
        _ => return Err("Invalid Assist epoch.".into()),
    }
    let bytes = fs::read(path).map_err(|_| "Cannot read Assist epoch.")?;
    uuid::Uuid::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "Invalid Assist epoch.".into())
}

// Compare continuous and awake time, not wall time, so a clock adjustment
// cannot make a pre-sleep review valid again.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn offset() -> Result<i128, String> {
    fn nanos(clock: libc::clockid_t) -> Result<i128, String> {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: ts is writable for the duration of the syscall.
        if unsafe { libc::clock_gettime(clock, &mut ts) } != 0 {
            return Err("Could not check for suspension.".into());
        }
        Ok(i128::from(ts.tv_sec) * 1_000_000_000 + i128::from(ts.tv_nsec))
    }
    #[cfg(target_os = "linux")]
    let clocks = (libc::CLOCK_BOOTTIME, libc::CLOCK_MONOTONIC);
    #[cfg(target_os = "macos")]
    let clocks = (libc::CLOCK_MONOTONIC_RAW, libc::CLOCK_UPTIME_RAW);
    Ok(nanos(clocks.0)? - nanos(clocks.1)?)
}

#[cfg(windows)]
fn offset() -> Result<i128, String> {
    use windows_sys::Win32::System::WindowsProgramming::{
        QueryInterruptTimePrecise, QueryUnbiasedInterruptTimePrecise,
    };
    let (mut continuous, mut awake) = (0, 0);
    // SAFETY: Both APIs fill one writable 64-bit count in 100 ns units.
    unsafe {
        QueryInterruptTimePrecise(&mut continuous);
        QueryUnbiasedInterruptTimePrecise(&mut awake);
    }
    Ok((i128::from(continuous) - i128::from(awake)) * 100)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn offset() -> Result<i128, String> {
    Ok(0)
}

fn markers(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = vec![];
    for entry in fs::read_dir(root).map_err(|_| "No active Assist request.")? {
        let entry = entry.map_err(|_| "Could not inspect Assist requests.")?;
        let name = entry.file_name();
        if name
            .to_str()
            .and_then(|s| s.strip_prefix(".running-"))
            .is_some_and(|s| uuid::Uuid::try_parse(s).is_ok())
            && entry.file_type().is_ok_and(|t| t.is_dir())
        {
            paths.push(entry.path());
        }
    }
    Ok(paths)
}

impl Generation {
    // Called only while holding the process-independent lease.
    fn new(root: &Path) -> Result<Self, String> {
        for old in markers(root)? {
            if let Err(e) = fs::remove_dir(old)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err("Could not recover the interrupted Assist request.".into());
            }
        }
        let suspend_offset = offset()?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let seat = seat_watch()?;
        let path = root.join(format!(".running-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).map_err(|_| "Could not register the Assist request.")?;
        Ok(Self {
            path,
            suspend_offset,
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            seat,
        })
    }

    fn session_changed(&self, current: Result<i128, String>) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if self.seat.as_ref().is_some_and(SeatWatch::revoked) {
            return true;
        }
        !current.is_ok_and(|now| now.abs_diff(self.suspend_offset) < 10_000_000)
    }

    fn revoked(&self, current: Result<i128, String>) -> bool {
        self.session_changed(current)
            || paused(self.path.parent().unwrap())
            || !self.path.symlink_metadata().is_ok_and(|m| m.is_dir())
    }
}

impl Drop for Generation {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.path);
    }
}

impl Lifetime {
    pub(super) fn begin_owned(root: &Path, owner: &str) -> Result<Self, String> {
        // The lease serializes handoffs. Start a fresh watch before retiring the
        // old one so a lock between requests cannot revive a previous review.
        let previous = CURRENT.lock().unwrap().take();
        let disk = epoch(root)?;
        let generation = Generation::new(root)?;
        let reusable = previous.filter(|s| {
            !s.active
                && s.owner == owner
                && s.generation.path.parent() == Some(root)
                && Some(s.epoch) == disk
                && !s.generation.session_changed(offset())
        });
        let epoch = match reusable {
            Some(s) => s.epoch,
            None => rotate_epoch(root)?,
        };
        if generation.revoked(offset()) {
            return Err("The Assist session changed. Start a new request.".into());
        }
        *CURRENT.lock().unwrap() = Some(Session {
            generation,
            owner: owner.to_owned(),
            epoch,
            active: true,
        });
        Ok(Self(epoch))
    }

    pub(super) fn epoch(&self) -> Option<uuid::Uuid> {
        Some(self.0)
    }
}

impl Drop for Lifetime {
    fn drop(&mut self) {
        let mut current = CURRENT.lock().unwrap();
        let Some(s) = current.as_mut() else {
            return;
        };
        if s.generation.revoked(offset()) || fs::remove_dir(&s.generation.path).is_err() {
            *current = None;
        } else {
            // Keep the seat watch but not the stop marker between requests.
            s.active = false;
        }
    }
}

pub(super) fn interrupted() -> bool {
    let mut current = CURRENT.lock().unwrap();
    if current
        .as_ref()
        .is_some_and(|s| s.active && s.generation.revoked(offset()))
    {
        *current = None;
        return true;
    }
    false
}

pub(super) fn interrupt(root: &Path) -> Result<(), String> {
    if super::try_lease(root)?.is_some() {
        return Err("No active Assist request.".into());
    }
    let paths = markers(root)?;
    let [active] = paths.as_slice() else {
        return Err("No unique active Assist request.".into());
    };
    fs::remove_dir(active).map_err(|_| "Could not stop that Assist request.".into())
}

#[test]
fn pause_invalidates_review_and_rotates_session_only_after_release() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let lock = super::lease(&root).unwrap();
    let task = Generation::new(&root).unwrap();
    assert_eq!(epoch(&root).unwrap(), None);
    pause(&root).unwrap();
    assert!(task.revoked(offset()));
    assert!(resume(&root).is_err());
    assert!(epoch(&root).is_err());
    drop(task);
    drop(lock);
    resume(&root).unwrap();
    let first = epoch(&root).unwrap().unwrap();
    pause(&root).unwrap();
    resume(&root).unwrap();
    assert_ne!(first, epoch(&root).unwrap().unwrap());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn stale_stop_and_sleep_cannot_authorize_or_cancel_the_next_task() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let lock = super::lease(&root).unwrap();
    let old = Generation::new(&root).unwrap();
    assert!(!old.revoked(offset()));
    assert!(old.revoked(Ok(old.suspend_offset + 1_000_000_000)));
    assert!(old.revoked(Ok(old.suspend_offset - 10_000_000)));
    assert!(old.revoked(Err("clock unavailable".into())));
    let next = Generation::new(&root).unwrap();
    assert!(old.revoked(offset()));
    drop(old);
    assert!(!next.revoked(offset()));
    interrupt(&root).unwrap();
    assert!(next.revoked(offset()));
    drop(lock);
    assert!(interrupt(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}
