//! Assist asks NSWorkspace for a specific system application, never a URL handler.

use block2::RcBlock;
use objc2::{
    msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::{NSArray, NSBundle, NSError, NSHomeDirectoryForUser, NSURL, NSUserName};
use std::{
    ffi::c_void,
    fs::File,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

const FINDER: &str = "/System/Library/CoreServices/Finder.app";
const UNAVAILABLE: &str = "No safe private standard folder is available for this request.";

// The path shown for approval is the only bundle URL we will send. Do not
// search by bundle identifier or fall back to a copy under /Applications.
const TARGETS: &[(&str, &str, &str)] = &[
    (
        "calculator",
        "/System/Applications/Calculator.app",
        "com.apple.calculator",
    ),
    (
        "calendar",
        "/System/Applications/Calendar.app",
        "com.apple.iCal",
    ),
    (
        "camera",
        "/System/Applications/Photo Booth.app",
        "com.apple.PhotoBooth",
    ),
    ("files", FINDER, "com.apple.finder"),
    ("mail", "/System/Applications/Mail.app", "com.apple.mail"),
    ("music", "/System/Applications/Music.app", "com.apple.Music"),
    ("notes", "/System/Applications/Notes.app", "com.apple.Notes"),
    (
        "settings",
        "/System/Applications/System Settings.app",
        "com.apple.systempreferences",
    ),
    (
        "textedit",
        "/System/Applications/TextEdit.app",
        "com.apple.TextEdit",
    ),
];

fn target(app: &str) -> Option<(&'static str, &'static str)> {
    TARGETS.iter().find_map(|&(id, path, identifier)| {
        (app == id && super::action::app_id(id) == Some(id)).then_some((path, identifier))
    })
}

pub(super) fn destination(app: &str) -> Option<&'static str> {
    target(app).map(|(path, _)| path)
}

fn directory(path: &Path) -> Option<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_EVTONLY)
        .open(path)
        .ok()
}

fn application(app: &str) -> Option<Retained<NSURL>> {
    let (path, identifier) = target(app)?;
    let meta = directory(Path::new(path))?.metadata().ok()?;
    if meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return None;
    }
    let url = NSURL::from_directory_path(path)?;
    let bundle = NSBundle::bundleWithURL(&url)?;
    (bundle.bundleIdentifier()?.to_string() == identifier).then_some(url)
}

pub(super) fn installed() -> Result<Vec<&'static str>, String> {
    let mut apps: Vec<_> = TARGETS
        .iter()
        .map(|&(id, _, _)| id)
        .chain(super::action::FOLDERS.iter().copied())
        .filter(|id| available(id))
        .collect();
    apps.sort_unstable();
    Ok(apps)
}

pub fn available(app: &str) -> bool {
    if let Some(folder) = folder(app) {
        return folder.is_ok();
    }
    autoreleasepool(|_| application(app).is_some())
}

pub fn activate(app: &str) -> Result<(), String> {
    autoreleasepool(|_| {
        let url = application(app).ok_or("The system application is unavailable.")?;
        request(&url, None)
    })
}

fn request(app: &NSURL, folder: Option<&NSURL>) -> Result<(), String> {
    let workspace = AnyClass::get(c"NSWorkspace").ok_or("AppKit is unavailable.")?;
    let config = AnyClass::get(c"NSWorkspaceOpenConfiguration")
        .ok_or("Application launch configuration is unavailable.")?;
    let urls = folder.map(|url| NSArray::from_slice(&[url]));
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |running: *mut AnyObject, error: *mut NSError| {
        let _ = tx.send(!running.is_null() && error.is_null());
    });
    // SAFETY: These are the NSWorkspace macOS 14 launch selectors. AppKit
    // copies the completion block, which owns its sender and borrows no UI state.
    unsafe {
        let workspace: Retained<AnyObject> = msg_send![workspace, sharedWorkspace];
        let config: Retained<AnyObject> = msg_send![config, configuration];
        let _: () = msg_send![&*config, setAllowsRunningApplicationSubstitution: false];
        let _: () = msg_send![&*config, setPromptsUserIfNeeded: false];
        let _: () = msg_send![&*config, setAddsToRecentItems: false];
        if super::cancelled() {
            return Err("Stopped.".into());
        }
        if let Some(urls) = urls {
            let _: () = msg_send![&*workspace, openURLs: &*urls, withApplicationAtURL: app,
                configuration: &*config, completionHandler: &*done];
        } else {
            let _: () = msg_send![&*workspace, openApplicationAtURL: app,
                configuration: &*config, completionHandler: &*done];
        }
    }
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(true) => Ok(()),
        Ok(false) => Err("NSWorkspace could not open the reviewed destination.".into()),
        Err(_) => Err("NSWorkspace did not confirm the request. Check before retrying.".into()),
    }
}

// Darwin's default folder ACL can deny deletion. Permit such restrictions,
// but never accept a grant that could override the private Unix mode bits.
fn restrictive_acl(file: &File) -> bool {
    const ACL_FIRST_ENTRY: i32 = 0;
    const ACL_NEXT_ENTRY: i32 = -1;
    const ACL_EXTENDED_DENY: i32 = 2;
    unsafe extern "C" {
        fn acl_get_fd(fd: i32) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, id: i32, entry: *mut *mut c_void) -> i32;
        fn acl_get_tag_type(entry: *mut c_void, tag: *mut i32) -> i32;
        fn acl_free(acl: *mut c_void) -> i32;
    }
    // SAFETY: The descriptor stays open, each entry belongs to this ACL,
    // and the ACL is freed exactly once after the walk.
    unsafe {
        let acl = acl_get_fd(file.as_raw_fd());
        if acl.is_null() {
            return std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT);
        }
        let mut id = ACL_FIRST_ENTRY;
        let mut entry = std::ptr::null_mut();
        let restricted = loop {
            if acl_get_entry(acl, id, &mut entry) != 0 {
                // Darwin returns EINVAL at the end of a valid ACL.
                break std::io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL);
            }
            let mut tag = 0;
            if acl_get_tag_type(entry, &mut tag) != 0 || tag != ACL_EXTENDED_DENY {
                break false;
            }
            id = ACL_NEXT_ENTRY;
        };
        acl_free(acl);
        restricted
    }
}

pub(super) struct Folder {
    id: &'static str,
    path: PathBuf,
    directory: File,
    reference: Retained<NSURL>,
}

pub(super) fn folder(input: &str) -> Option<Result<Folder, String>> {
    let id = super::action::FOLDERS
        .iter()
        .copied()
        .find(|&id| id == input)?;
    Some(autoreleasepool(|_| {
        application("files").ok_or("Finder is unavailable.")?;
        Folder::resolve(id).ok_or_else(|| UNAVAILABLE.into())
    }))
}

impl Folder {
    fn resolve(id: &'static str) -> Option<Self> {
        let name = match id {
            "desktop" => "Desktop",
            "documents" => "Documents",
            "downloads" => "Downloads",
            "pictures" => "Pictures",
            "videos" => "Movies",
            _ => return None,
        };
        let user = NSUserName();
        let home = PathBuf::from(NSHomeDirectoryForUser(Some(&user))?.to_string());
        if home.parent()? != Path::new("/Users") || home.file_name()?.to_str()? != user.to_string()
        {
            return None;
        }
        let path = home.join(name);
        let parent = directory(&home)?;
        let directory = directory(&path)?;
        let base = parent.metadata().ok()?;
        let meta = directory.metadata().ok()?;
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        if uid == 0
            || base.uid() != uid
            || base.mode() & 0o022 != 0
            || meta.uid() != uid
            || meta.mode() & 0o077 != 0
            || meta.dev() != base.dev()
            || !restrictive_acl(&parent)
            || !restrictive_acl(&directory)
        {
            return None;
        }
        let reference = NSURL::from_directory_path(&path)?.fileReferenceURL()?;
        if !reference.isFileReferenceURL() || reference.filePathURL()?.to_file_path()? != path {
            return None;
        }
        Some(Self {
            id,
            path,
            directory,
            reference,
        })
    }

    pub(super) fn description(&self) -> String {
        format!("Show {:?} via {FINDER}: {:?}", self.id, self.path)
    }

    pub(super) fn show(self) -> Result<(), String> {
        autoreleasepool(|_| {
            let finder = application("files").ok_or("Finder is unavailable.")?;
            let current = Self::resolve(self.id).ok_or(UNAVAILABLE)?;
            let before = self.directory.metadata().map_err(|_| UNAVAILABLE)?;
            let after = current.directory.metadata().map_err(|_| UNAVAILABLE)?;
            if self.path != current.path
                || self.reference != current.reference
                || before.dev() != after.dev()
                || before.ino() != after.ino()
            {
                return Err("The reviewed folder changed.".into());
            }
            // Keep the original descriptor open and pass Finder the reviewed
            // file reference, not a path that could now name a replacement.
            request(&finder, Some(&self.reference))
        })
    }
}
