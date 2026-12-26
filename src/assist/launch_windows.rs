//! Assist can activate reviewed packaged apps or show a private standard folder.

use std::{path::Path, ptr};

use anyhow::{Result, ensure};
use windows::{
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE, HLOCAL, MAX_PATH},
        Security::{
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            *,
        },
        Storage::{FileSystem::*, Packaging::Appx::GetPackagesByPackageFamily},
        System::{
            Com::*,
            SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
        UI::Shell::*,
    },
    core::{GUID, HSTRING, Owned, PCWSTR, PWSTR},
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

// Review and activation use the same complete application user model ID.
// Never fall back to an executable, an app alias or the default handler.
const TARGETS: &[(&str, &str)] = &[
    (
        "calculator",
        "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
    ),
    ("camera", "Microsoft.WindowsCamera_8wekyb3d8bbwe!App"),
    (
        "music",
        "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
    ),
    ("notepad", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
    ("notes", "Microsoft.MicrosoftStickyNotes_8wekyb3d8bbwe!App"),
    ("spotify", "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
    ("teams", "MSTeams_8wekyb3d8bbwe!MSTeams"),
    ("whatsapp", "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"),
];

pub(super) fn destination(app: &str) -> Option<&'static str> {
    TARGETS
        .iter()
        .find(|&&(key, _)| key == app)
        .map(|&(_, id)| id)
}

fn registered(id: &str) -> bool {
    let Some((family, _)) = id.split_once('!') else {
        return false;
    };
    // A size query checks registration for this user without listing their apps.
    let mut count = 0;
    let mut length = 0;
    let status = unsafe {
        GetPackagesByPackageFamily(&HSTRING::from(family), &mut count, None, &mut length, None)
    };
    status == ERROR_INSUFFICIENT_BUFFER && count > 0
}

pub(super) fn installed() -> Result<Vec<&'static str>, String> {
    Ok(TARGETS
        .iter()
        .filter_map(|&(app, id)| registered(id).then_some(app))
        .collect())
}

pub fn available(app: &str) -> bool {
    destination(app).is_some_and(registered)
}

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|_| "Could not initialize the Windows shell.")?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub(super) fn activate(app: &str) -> Result<(), String> {
    let id = destination(app).ok_or("That app has no reviewed Windows activation target.")?;
    let _apartment = Apartment::enter()?;
    let manager: IApplicationActivationManager =
        unsafe { CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER) }
            .map_err(|_| "Windows app activation is unavailable.")?;
    let target = HSTRING::from(id);
    if !registered(id) {
        return Err("That packaged app is not registered for this user.".into());
    }
    if super::cancelled() {
        return Err("Assist stopped before activation.".into());
    }
    unsafe { manager.ActivateApplication(&target, PCWSTR::null(), AO_NOERRORUI) }
        .map(|_| ())
        .map_err(|_| "Windows could not activate the reviewed app.".into())
}

#[derive(PartialEq)]
pub(super) struct Folder {
    name: &'static str,
    known: GUID,
    path: String,
    identities: Vec<FILE_ID_INFO>,
}

pub(super) fn folder(app: &str) -> Option<Result<Folder, String>> {
    let (name, known) = match app {
        "desktop" => ("Desktop", FOLDERID_Desktop),
        "documents" => ("Documents", FOLDERID_Documents),
        "downloads" => ("Downloads", FOLDERID_Downloads),
        "pictures" => ("Pictures", FOLDERID_Pictures),
        "videos" => ("Videos", FOLDERID_Videos),
        _ => return None,
    };
    Some(Apartment::enter().and_then(|_apartment| {
        inspect(name, known)
            .map(|(folder, _)| folder)
            .map_err(|_| format!("Could not verify {name} as a private standard folder."))
    }))
}

impl Folder {
    pub(super) fn description(&self) -> String {
        format!("the standard {} folder in File Explorer", self.name)
    }

    pub(super) fn show(&self) -> Result<(), String> {
        let _apartment = Apartment::enter()?;
        // Keep every directory open without delete sharing through shell dispatch.
        let (current, _handles) =
            inspect(self.name, self.known).map_err(|_| "Could not recheck the standard folder.")?;
        if current != *self {
            return Err("The standard folder changed after review.".into());
        }
        let pidl = unsafe { ILCreateFromPathW(&HSTRING::from(self.path.as_str())) };
        if pidl.is_null() {
            return Err("Windows could not identify the standard folder.".into());
        }
        let mut path = [0u16; MAX_PATH as usize];
        let result = if !unsafe { SHGetPathFromIDListEx(pidl, &mut path, GPFIDL_DEFAULT) }.as_bool()
            || !self
                .path
                .encode_utf16()
                .eq(path.into_iter().take_while(|&c| c != 0))
        {
            Err("The shell folder does not match the reviewed folder.".into())
        } else if super::cancelled() {
            Err("Assist stopped before opening the folder.".into())
        } else {
            unsafe { SHOpenFolderAndSelectItems(pidl, None, 0) }
                .map_err(|_| "Windows could not show the standard folder.".into())
        };
        unsafe { ILFree(Some(pidl)) };
        result
    }
}

// The shell's configured path is not authority to visit an arbitrary location.
// Only allow the literal direct child of the process user's local profile.
fn inspect(name: &'static str, known: GUID) -> Result<(Folder, Vec<Owned<HANDLE>>)> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)? };
    let token = unsafe { Owned::new(token) };
    let mut profile = [0u16; MAX_PATH as usize];
    let mut length = profile.len() as u32;
    unsafe { GetUserProfileDirectoryW(*token, Some(PWSTR(profile.as_mut_ptr())), &mut length)? };
    ensure!((5..=MAX_PATH).contains(&length));
    let profile = String::from_utf16(&profile[..length as usize - 1])?;
    ensure!(profile.as_bytes()[0].is_ascii_alphabetic() && profile.get(1..3) == Some(":\\"));
    ensure!(profile[3..].split('\\').all(|part| {
        !part.is_empty()
            && !part.starts_with('.')
            && !part.ends_with([' ', '.'])
            && !part.contains(['/', ':'])
    }));
    ensure!(unsafe { GetDriveTypeW(&HSTRING::from(&profile[..3])) } == DRIVE_FIXED);
    let path = format!("{profile}\\{name}");
    ensure!(path.encode_utf16().count() < MAX_PATH as usize);
    // Do not probe a redirected location, including a network share.
    let configured = unsafe { SHGetKnownFolderPath(&known, KF_FLAG_DONT_VERIFY, Some(*token))? };
    let matches = unsafe { configured.as_wide() }
        .iter()
        .copied()
        .eq(path.encode_utf16());
    unsafe { CoTaskMemFree(Some(configured.0.cast())) };
    ensure!(matches);

    // GetTokenInformation places the SID directly after TOKEN_USER in this buffer.
    #[repr(C)]
    #[derive(Default)]
    struct User {
        info: TOKEN_USER,
        sid: SE_SID,
    }
    let mut user = User::default();
    unsafe {
        GetTokenInformation(
            *token,
            TokenUser,
            Some((&raw mut user).cast()),
            size_of::<User>() as u32,
            &mut length,
        )?;
    }
    let mut handles = Vec::new();
    let mut identities = Vec::new();
    let mut prefix = std::path::PathBuf::new();
    for component in Path::new(&path).components() {
        prefix.push(component);
        if !prefix.is_absolute() {
            continue;
        }
        let private = prefix.starts_with(&profile);
        let (handle, identity) = directory(&prefix, private)?;
        if private {
            check_private(*handle, user.info.User.Sid)?;
        }
        handles.push(handle);
        identities.push(identity);
    }
    Ok((
        Folder {
            name,
            known,
            path,
            identities,
        },
        handles,
    ))
}

fn directory(path: &Path, private: bool) -> Result<(Owned<HANDLE>, FILE_ID_INFO)> {
    let path = HSTRING::from(path);
    let access = FILE_READ_ATTRIBUTES.0 | if private { READ_CONTROL.0 } else { 0 };
    unsafe {
        let handle = Owned::new(CreateFileW(
            &path,
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )?);
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        GetFileInformationByHandle(*handle, &mut info)?;
        ensure!(info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0);
        ensure!(info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0);
        ensure!(!private || info.dwFileAttributes & FILE_ATTRIBUTE_HIDDEN.0 == 0);
        let mut resolved = [0u16; MAX_PATH as usize + 4];
        let length =
            GetFinalPathNameByHandleW(*handle, &mut resolved, FILE_NAME_NORMALIZED) as usize;
        ensure!(length < resolved.len());
        ensure!(
            resolved[..length]
                .iter()
                .copied()
                .eq(r"\\?\".encode_utf16().chain(path.iter().copied()))
        );
        let mut identity = FILE_ID_INFO::default();
        GetFileInformationByHandleEx(
            *handle,
            FileIdInfo,
            (&raw mut identity).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )?;
        ensure!(identity.FileId.Identifier != [0; 16]);
        Ok((handle, identity))
    }
}

// Reject null DACLs, unfamiliar grants and access by any other ordinary user.
// The descriptor owns the owner SID, ACL and all ACEs until this check returns.
fn check_private(handle: HANDLE, user: PSID) -> Result<()> {
    unsafe {
        let mut owner = PSID::default();
        let mut acl = ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut acl),
            None,
            Some(&mut descriptor),
        )
        .ok()?;
        let _descriptor = Owned::new(HLOCAL(descriptor.0));
        ensure!(!owner.0.is_null() && EqualSid(owner, user).is_ok());
        ensure!(!acl.is_null() && IsValidAcl(acl).as_bool());
        for index in 0..(*acl).AceCount {
            let mut entry = ptr::null_mut();
            GetAce(acl, u32::from(index), &mut entry)?;
            let header = *entry.cast::<ACE_HEADER>();
            if u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE {
                continue;
            }
            ensure!(u32::from(header.AceType) == ACCESS_ALLOWED_ACE_TYPE);
            let sid_offset = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
            ensure!(usize::from(header.AceSize) >= sid_offset + 8);
            let ace = entry.cast::<ACCESS_ALLOWED_ACE>();
            let sid = PSID((&raw mut (*ace).SidStart).cast());
            let count = *sid.0.cast::<u8>().add(1);
            ensure!(usize::from(header.AceSize) >= sid_offset + 8 + usize::from(count) * 4);
            ensure!(IsValidSid(sid).as_bool());
            ensure!(
                EqualSid(sid, user).is_ok()
                    || IsWellKnownSid(sid, WinLocalSystemSid).as_bool()
                    || IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool()
            );
        }
    }
    Ok(())
}
