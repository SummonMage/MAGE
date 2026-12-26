use super::{Selection, Url};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
};

const UNAVAILABLE: &str = "Cannot read the Assist key from Windows Credential Manager.";

struct Credential(*mut CREDENTIALW);

impl Drop for Credential {
    fn drop(&mut self) {
        // CredReadW returns one allocation containing the record and its blob.
        unsafe { CredFree(self.0.cast()) }
    }
}

pub(super) fn lookup(endpoint: &Url, selection: &Selection) -> Result<String, String> {
    let profile = selection
        .profile
        .as_ref()
        .map(|id| format!("profile:{id}"))
        .unwrap_or_else(|| "default".into());
    // Credential targets are case-insensitive, but endpoint paths are not.
    let digest = hex::encode(Sha256::digest(endpoint.as_str().as_bytes()));
    let target: Vec<u16> = format!("mage-assist:{profile}:{digest}")
        .encode_utf16()
        .chain([0])
        .collect();
    crate::assist::check()?;
    let mut ptr = std::ptr::null_mut();
    // A generic credential is unique by target and type. CredReadW never opens a prompt.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) } == 0 || ptr.is_null() {
        return Err(UNAVAILABLE.into());
    }
    let credential = Credential(ptr);
    let record = unsafe { &*credential.0 };
    let len = record.CredentialBlobSize;
    if record.CredentialBlob.is_null()
        || !(2..=CRED_MAX_CREDENTIAL_BLOB_SIZE).contains(&len)
        || !len.is_multiple_of(2)
    {
        return Err(UNAVAILABLE.into());
    }
    // The blob is valid until CredFree. Read unaligned UTF-16LE bytes and accept only
    // graphic ASCII code units, without a terminator, whitespace or embedded NULs.
    let bytes = unsafe { std::slice::from_raw_parts(record.CredentialBlob, len as usize) };
    let key = bytes
        .chunks_exact(2)
        .map(|pair| (pair[1] == 0 && pair[0].is_ascii_graphic()).then_some(char::from(pair[0])))
        .collect::<Option<String>>()
        .ok_or(UNAVAILABLE)?;
    crate::assist::check()?;
    Ok(key)
}
